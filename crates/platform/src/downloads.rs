//! Theo dõi thư mục Tải về (`FOLDERID_Downloads`) bằng `ReadDirectoryChangesW`, không quét định kỳ.
//! Không in hay ghi tên file vào nhật ký.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io;
use std::os::windows::{
    ffi::OsStringExt,
    fs::OpenOptionsExt,
    io::{AsRawHandle, FromRawHandle, OwnedHandle},
};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use pilune_core::data::{ActiveDownload, DownloadDone};
use pilune_core::msg::{Emit, Event};
use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Storage::FileSystem::{
    FILE_ACTION, FILE_ACTION_ADDED, FILE_ACTION_MODIFIED, FILE_ACTION_REMOVED,
    FILE_ACTION_RENAMED_NEW_NAME, FILE_ACTION_RENAMED_OLD_NAME, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY, FILE_NOTIFY_CHANGE_FILE_NAME,
    FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE, ReadDirectoryChangesW,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Threading::{
    CreateEventW, INFINITE, ResetEvent, SetEvent, WaitForMultipleObjects,
};
use windows::Win32::UI::Shell::{FOLDERID_Downloads, KF_FLAG_DEFAULT, SHGetKnownFolderPath};

/// Chu kỳ cập nhật dung lượng và tốc độ chỉ trong lúc có file đang tải.
const TICK_INTERVAL: Duration = Duration::from_secs(1);
/// File đứng yên từng này thời gian thì thôi hiện trên pill và ngừng chờ chu kỳ.
const STALL_AFTER: Duration = Duration::from_secs(10);
/// File đích vừa được cập nhật trong khoảng này khi file tạm biến mất (ví dụ Firefox ghi đè).
const RECENT_DONE_WINDOW: Duration = Duration::from_secs(5);

pub struct Downloads {
    stop: Option<OwnedHandle>,
    thread: Option<JoinHandle<()>>,
}

impl Downloads {
    pub fn start(emit: Emit) -> Self {
        let Some(dir) = downloads_folder() else {
            return Self { stop: None, thread: None };
        };
        Self::start_in(dir, emit, TICK_INTERVAL, STALL_AFTER)
    }

    fn start_in(dir: PathBuf, emit: Emit, tick: Duration, stall: Duration) -> Self {
        let Ok(stop) = create_event() else {
            return Self { stop: None, thread: None };
        };
        let Ok(stop_thread) = stop.try_clone() else {
            return Self { stop: None, thread: None };
        };
        let (tx, rx) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("downloads".into())
            .spawn(move || {
                let _ = watch(&dir, &stop_thread, &emit, tick, stall, tx);
            })
            .ok();
        if thread.is_some() {
            let _ = rx.recv_timeout(Duration::from_secs(2));
        }
        Self { stop: Some(stop), thread }
    }
}

impl Drop for Downloads {
    fn drop(&mut self) {
        if let Some(stop) = &self.stop {
            // SAFETY: `stop` là event handle hợp lệ còn sống suốt lời gọi `SetEvent`.
            unsafe {
                let _ = SetEvent(HANDLE(stop.as_raw_handle()));
            }
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

pub(crate) fn downloads_folder() -> Option<PathBuf> {
    // SAFETY: `SHGetKnownFolderPath` cấp chuỗi UTF-16 bằng CoTaskMem, sao chép xong giải phóng ngay.
    unsafe {
        let ptr = SHGetKnownFolderPath(&FOLDERID_Downloads, KF_FLAG_DEFAULT, None).ok()?;
        let path = OsString::from_wide(ptr.as_wide());
        CoTaskMemFree(Some(ptr.0.cast()));
        Some(PathBuf::from(path))
    }
}

fn create_event() -> io::Result<OwnedHandle> {
    // SAFETY: Event không tên manual-reset, giao quyền sở hữu duy nhất cho `OwnedHandle`.
    unsafe {
        Ok(OwnedHandle::from_raw_handle(
            CreateEventW(None, true, false, None)?.0,
        ))
    }
}

/// Đuôi file tạm của trình duyệt nhân Chromium (`.crdownload`) và Firefox (`.part`).
/// Trả về tên file gốc khi khớp.
fn strip_temp_ext(name: &str) -> Option<String> {
    for ext in [".crdownload", ".part"] {
        if let Some(prefix_len) = name.len().checked_sub(ext.len())
            && name.is_char_boundary(prefix_len)
            && name[prefix_len..].eq_ignore_ascii_case(ext)
        {
            let stem = &name[..prefix_len];
            if !stem.is_empty() {
                return Some(stem.to_string());
            }
        }
    }
    None
}

struct NotifyRecord {
    action: FILE_ACTION,
    name: String,
}

fn parse_notify_records(mut words: &[u32]) -> Vec<NotifyRecord> {
    let mut out = Vec::new();
    // FILE_NOTIFY_INFORMATION: NextEntryOffset (u32), Action (u32), FileNameLength (u32, byte), FileName ([u16]).
    while let [next, action, len_bytes, tail @ ..] = words {
        let byte_len = *len_bytes as usize;
        if byte_len >= 2 && byte_len.is_multiple_of(2) && size_of_val(tail) >= byte_len {
            let u16_len = byte_len / 2;
            // SAFETY: `tail` căn theo DWORD (đủ cho `u16`) và đã kiểm tra `byte_len <= size_of_val(tail)`.
            let slice = unsafe { std::slice::from_raw_parts(tail.as_ptr().cast::<u16>(), u16_len) };
            out.push(NotifyRecord {
                action: FILE_ACTION(*action),
                name: String::from_utf16_lossy(slice),
            });
        }
        if *next == 0 {
            break;
        }
        let step = *next as usize;
        if step < 12 || step > size_of_val(words) || !step.is_multiple_of(4) {
            break;
        }
        words = &words[step / 4..];
    }
    out
}

fn file_len(path: &Path) -> Option<u64> {
    let meta = fs::metadata(path).ok()?;
    meta.is_file().then_some(meta.len())
}

fn recently_finished_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() || meta.len() == 0 {
        return false;
    }
    meta.modified()
        .ok()
        .and_then(|m| SystemTime::now().duration_since(m).ok())
        .is_some_and(|age| age <= RECENT_DONE_WINDOW)
}

struct Entry {
    temp_name: String,
    display_name: String,
    bytes: u64,
    prev_bytes: u64,
    prev_at: Instant,
    speed: u64,
    growing: bool,
    last_growth: Instant,
}

struct Tracker<'a> {
    dir: &'a Path,
    emit: &'a Emit,
    stall: Duration,
    entries: HashMap<String, Entry>,
    pending_rename_old: Option<String>,
    last_emitted: Vec<ActiveDownload>,
}

impl<'a> Tracker<'a> {
    fn new(dir: &'a Path, emit: &'a Emit, stall: Duration) -> Self {
        Self {
            dir,
            emit,
            stall,
            entries: HashMap::new(),
            pending_rename_old: None,
            last_emitted: Vec::new(),
        }
    }

    fn is_idle(&self) -> bool {
        self.entries.is_empty()
    }

    /// Trả `true` khi vừa có file mới bắt đầu lớn dần hoặc danh sách hiển thị cần gửi ngay.
    fn apply_records(&mut self, records: &[NotifyRecord], now: Instant) -> bool {
        let mut flush_now = false;
        for rec in records {
            match rec.action {
                FILE_ACTION_ADDED | FILE_ACTION_MODIFIED => {
                    self.pending_rename_old = None;
                    if self.on_touch(&rec.name, now) {
                        flush_now = true;
                    }
                }
                FILE_ACTION_REMOVED => {
                    self.pending_rename_old = None;
                    if self.on_removed(&rec.name) {
                        flush_now = true;
                    }
                }
                FILE_ACTION_RENAMED_OLD_NAME => {
                    self.pending_rename_old = Some(rec.name.clone());
                }
                FILE_ACTION_RENAMED_NEW_NAME => {
                    if let Some(old) = self.pending_rename_old.take() {
                        if self.on_renamed(&old, &rec.name, now) {
                            flush_now = true;
                        }
                    } else if self.on_touch(&rec.name, now) {
                        flush_now = true;
                    }
                }
                _ => {}
            }
        }
        if flush_now {
            self.emit_active();
        }
        flush_now
    }

    fn on_touch(&mut self, temp_name: &str, now: Instant) -> bool {
        let Some(display_name) = strip_temp_ext(temp_name) else {
            return false;
        };
        let Some(len) = file_len(&self.dir.join(temp_name)) else {
            return false;
        };
        let key = temp_name.to_lowercase();
        if let Some(entry) = self.entries.get_mut(&key) {
            if len > entry.bytes {
                let was_growing = entry.growing;
                entry.bytes = len;
                entry.growing = true;
                entry.last_growth = now;
                return !was_growing;
            }
            return false;
        }
        self.entries.insert(
            key,
            Entry {
                temp_name: temp_name.to_string(),
                display_name,
                bytes: len,
                prev_bytes: len,
                prev_at: now,
                speed: 0,
                growing: false,
                last_growth: now,
            },
        );
        false
    }

    fn on_renamed(&mut self, old_name: &str, new_name: &str, now: Instant) -> bool {
        let Some(old_stem) = strip_temp_ext(old_name) else {
            return false;
        };
        let old_key = old_name.to_lowercase();
        let existing = self.entries.remove(&old_key);

        // Đổi từ tên tạm này sang tên tạm khác (ví dụ `Unconfirmed 123.crdownload` -> `a.zip.crdownload`).
        if let Some(new_display) = strip_temp_ext(new_name) {
            let new_len = file_len(&self.dir.join(new_name)).unwrap_or_else(|| existing.as_ref().map_or(0, |e| e.bytes));
            let mut entry = existing.unwrap_or(Entry {
                temp_name: new_name.to_string(),
                display_name: new_display.clone(),
                bytes: new_len,
                prev_bytes: new_len,
                prev_at: now,
                speed: 0,
                growing: false,
                last_growth: now,
            });
            entry.temp_name = new_name.to_string();
            entry.display_name = new_display;
            if new_len > entry.bytes {
                entry.bytes = new_len;
                entry.growing = true;
                entry.last_growth = now;
            }
            let growing = entry.growing;
            self.entries.insert(new_name.to_lowercase(), entry);
            return growing;
        }

        // Đổi từ file tạm sang file thật -> tải xong!
        let final_path = self.dir.join(new_name);
        if final_path.is_file() {
            let final_name = if new_name.is_empty() { old_stem } else { new_name.to_string() };
            (self.emit)(Event::DownloadDone(DownloadDone {
                name: final_name,
                path: final_path.to_string_lossy().into_owned(),
            }));
        }
        true
    }

    fn on_removed(&mut self, name: &str) -> bool {
        let Some(base_name) = strip_temp_ext(name) else {
            return false;
        };
        let removed = self.entries.remove(&name.to_lowercase());
        // Firefox đôi khi xoá `.part` sau khi ghi xong vào file đích cùng tên; huỷ tải thì file đích không còn hoặc 0 byte.
        let final_path = self.dir.join(&base_name);
        if removed.is_some() && recently_finished_file(&final_path) {
            (self.emit)(Event::DownloadDone(DownloadDone {
                name: base_name,
                path: final_path.to_string_lossy().into_owned(),
            }));
        }
        removed.is_some()
    }

    fn tick(&mut self, now: Instant) {
        let keys: Vec<String> = self.entries.keys().cloned().collect();
        let mut to_remove = Vec::new();

        for key in keys {
            let Some(entry) = self.entries.get_mut(&key) else {
                continue;
            };
            let temp_path = self.dir.join(&entry.temp_name);
            match file_len(&temp_path) {
                None => {
                    let final_path = self.dir.join(&entry.display_name);
                    if recently_finished_file(&final_path) {
                        (self.emit)(Event::DownloadDone(DownloadDone {
                            name: entry.display_name.clone(),
                            path: final_path.to_string_lossy().into_owned(),
                        }));
                    }
                    to_remove.push(key);
                }
                Some(len) => {
                    if len > entry.bytes {
                        entry.bytes = len;
                        entry.growing = true;
                        entry.last_growth = now;
                    }
                    let dt = now.saturating_duration_since(entry.prev_at);
                    if dt.as_millis() >= 100 {
                        let delta = entry.bytes.saturating_sub(entry.prev_bytes);
                        entry.speed = (u128::from(delta) * 1_000 / dt.as_millis()) as u64;
                        entry.prev_bytes = entry.bytes;
                        entry.prev_at = now;
                    }
                    // Đứng yên quá ngưỡng (10 giây): bỏ khỏi danh sách theo dõi để thôi hiện và thôi chờ chu kỳ.
                    if now.saturating_duration_since(entry.last_growth) >= self.stall {
                        to_remove.push(key);
                    }
                }
            }
        }

        for key in to_remove {
            self.entries.remove(&key);
        }
        self.emit_active();
    }

    fn emit_active(&mut self) {
        let mut active: Vec<ActiveDownload> = self
            .entries
            .values()
            .filter(|e| e.growing)
            .map(|e| ActiveDownload {
                name: e.display_name.clone(),
                bytes: e.bytes,
                speed: e.speed,
            })
            .collect();
        active.sort_by(|a, b| a.name.cmp(&b.name));
        if active != self.last_emitted {
            self.last_emitted = active.clone();
            (self.emit)(Event::Downloads(active));
        }
    }
}

fn watch(
    dir: &Path,
    stop: &OwnedHandle,
    emit: &Emit,
    tick: Duration,
    stall: Duration,
    started: mpsc::Sender<()>,
) -> io::Result<()> {
    let file = OpenOptions::new()
        .access_mode(FILE_LIST_DIRECTORY.0)
        .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED).0)
        .open(dir)?;
    let handle = HANDLE(file.as_raw_handle());
    let ready = create_event()?;
    let events = [HANDLE(stop.as_raw_handle()), HANDLE(ready.as_raw_handle())];
    let mut buf = [0u32; 4096];
    let mut op = OVERLAPPED { hEvent: events[1], ..Default::default() };
    let mut pending_io = false;
    let mut started = Some(started);
    let mut tracker = Tracker::new(dir, emit, stall);
    let mut next_tick: Option<Instant> = None;

    loop {
        if !pending_io {
            // SAFETY: `events[1]` là event hợp lệ còn sống; `buf` căn theo DWORD và `op` sống tới khi I/O hoàn tất.
            unsafe {
                let _ = ResetEvent(events[1]);
                op = OVERLAPPED { hEvent: events[1], ..Default::default() };
                ReadDirectoryChangesW(
                    handle,
                    buf.as_mut_ptr().cast(),
                    size_of_val(&buf) as u32,
                    false,
                    FILE_NOTIFY_CHANGE_FILE_NAME
                        | FILE_NOTIFY_CHANGE_LAST_WRITE
                        | FILE_NOTIFY_CHANGE_SIZE,
                    None,
                    Some(&mut op),
                    None,
                )?;
            }
            pending_io = true;
        }
        if let Some(tx) = started.take() {
            let _ = tx.send(());
        }

        let timeout = if tracker.is_idle() {
            next_tick = None;
            INFINITE
        } else {
            let target = *next_tick.get_or_insert_with(|| Instant::now() + tick);
            target
                .saturating_duration_since(Instant::now())
                .as_millis()
                .min(u32::MAX as u128) as u32
        };

        // SAFETY: Mọi handle trong `events` còn mở suốt lời gọi `WaitForMultipleObjects`.
        let r = unsafe { WaitForMultipleObjects(&events, false, timeout) };
        if r == WAIT_OBJECT_0 {
            if pending_io {
                let mut count = 0;
                // SAFETY: Huỷ I/O và đợi hoàn tất trước khi giải phóng `buf` và `op` khỏi stack.
                unsafe {
                    let _ = CancelIoEx(handle, Some(&op));
                    let _ = GetOverlappedResult(handle, &op, &mut count, true);
                }
            }
            return Ok(());
        } else if r.0 == WAIT_OBJECT_0.0 + 1 {
            pending_io = false;
            let mut count = 0;
            // SAFETY: I/O vừa báo hiệu hoàn tất qua `events[1]`; lấy số byte hợp lệ đã ghi vào `buf`.
            unsafe {
                GetOverlappedResult(handle, &op, &mut count, true)?;
            }
            let now = Instant::now();
            if count == 0 {
                // Tràn bộ đệm thông báo của Windows: kiểm tra lại các file đang theo dõi.
                if !tracker.is_idle() {
                    tracker.tick(now);
                }
            } else {
                let records = parse_notify_records(&buf[..(count as usize).div_ceil(4)]);
                let flushed = tracker.apply_records(&records, now);
                if tracker.is_idle() {
                    next_tick = None;
                } else if flushed || next_tick.is_none() {
                    next_tick = Some(now + tick);
                }
            }
        } else if r == WAIT_TIMEOUT {
            let now = Instant::now();
            tracker.tick(now);
            next_tick = (!tracker.is_idle()).then_some(now + tick);
        } else {
            if pending_io {
                let mut count = 0;
                // SAFETY: Huỷ I/O và đợi hoàn tất trước khi thoát lỗi.
                unsafe {
                    let _ = CancelIoEx(handle, Some(&op));
                    let _ = GetOverlappedResult(handle, &op, &mut count, true);
                }
            }
            return Err(io::Error::other("Không chờ được thay đổi thư mục Tải về"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TempDir(PathBuf);
    impl TempDir {
        fn new() -> Self {
            static ID: AtomicUsize = AtomicUsize::new(0);
            let p = std::env::temp_dir().join(format!(
                "pilune-downloads-{}-{}",
                std::process::id(),
                ID.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&p);
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn wait_until(rx: &mpsc::Receiver<Event>, limit: Duration, mut pred: impl FnMut(&Event) -> bool) -> Option<Event> {
        let end = Instant::now() + limit;
        while let Some(left) = end.checked_duration_since(Instant::now()) {
            match rx.recv_timeout(left) {
                Ok(ev) if pred(&ev) => return Some(ev),
                Ok(_) => {}
                Err(_) => return None,
            }
        }
        None
    }

    #[test]
    fn strip_temp_ext_accepts_chromium_and_firefox_only() {
        assert_eq!(strip_temp_ext("ubuntu.iso.crdownload").as_deref(), Some("ubuntu.iso"));
        assert_eq!(strip_temp_ext("BAO-CAO.PDF.CRDOWNLOAD").as_deref(), Some("BAO-CAO.PDF"));
        assert_eq!(strip_temp_ext("archive.tar.gz.part").as_deref(), Some("archive.tar.gz"));
        assert_eq!(strip_temp_ext(".crdownload"), None);
        assert_eq!(strip_temp_ext(".part"), None);
        assert_eq!(strip_temp_ext("document.pdf"), None);
    }

    #[test]
    fn watches_growing_chromium_and_firefox_downloads_and_completes_on_rename() {
        let dir = TempDir::new();
        let (tx, rx) = mpsc::channel();
        let emit: Emit = Arc::new(move |ev| {
            let _ = tx.send(ev);
        });
        let _watch = Downloads::start_in(
            dir.0.clone(),
            emit,
            Duration::from_millis(120),
            Duration::from_millis(800),
        );

        // 1. File `.crdownload` lớn dần rồi đổi tên thành file đích -> hiện tiến độ rồi báo tải xong.
        let cr = dir.0.join("setup.exe.crdownload");
        let mut f = fs::File::create(&cr).unwrap();
        f.write_all(&vec![1u8; 4096]).unwrap();
        f.flush().unwrap();
        thread::sleep(Duration::from_millis(80));
        f.write_all(&vec![2u8; 8192]).unwrap();
        f.flush().unwrap();
        drop(f);

        let ev = wait_until(&rx, Duration::from_secs(3), |e| {
            matches!(e, Event::Downloads(list) if list.iter().any(|d| d.name == "setup.exe" && d.bytes >= 12_288))
        });
        assert!(ev.is_some(), "phải báo file .crdownload đang lớn dần");

        let final_cr = dir.0.join("setup.exe");
        fs::rename(&cr, &final_cr).unwrap();
        let done = wait_until(&rx, Duration::from_secs(3), |e| {
            matches!(e, Event::DownloadDone(d) if d.name == "setup.exe" && Path::new(&d.path) == final_cr)
        });
        assert!(done.is_some(), "đổi tên xong phải gửi Event::DownloadDone");

        // 2. File `.part` của Firefox: lớn dần rồi hoàn tất.
        let part = dir.0.join("tailieu.pdf.part");
        let mut fp = fs::File::create(&part).unwrap();
        fp.write_all(&vec![3u8; 2048]).unwrap();
        fp.flush().unwrap();
        thread::sleep(Duration::from_millis(80));
        fp.write_all(&vec![4u8; 6144]).unwrap();
        fp.flush().unwrap();
        drop(fp);

        let ev_ff = wait_until(&rx, Duration::from_secs(3), |e| {
            matches!(e, Event::Downloads(list) if list.iter().any(|d| d.name == "tailieu.pdf" && d.bytes >= 8192))
        });
        assert!(ev_ff.is_some(), "phải báo file .part đang lớn dần");

        let final_ff = dir.0.join("tailieu.pdf");
        fs::rename(&part, &final_ff).unwrap();
        let done_ff = wait_until(&rx, Duration::from_secs(3), |e| {
            matches!(e, Event::DownloadDone(d) if d.name == "tailieu.pdf" && Path::new(&d.path) == final_ff)
        });
        assert!(done_ff.is_some(), "hoàn tất .part phải gửi Event::DownloadDone");
    }

    #[test]
    fn cancelled_download_stays_silent_and_stalled_download_hides() {
        let dir = TempDir::new();
        let (tx, rx) = mpsc::channel();
        let emit: Emit = Arc::new(move |ev| {
            let _ = tx.send(ev);
        });
        let _watch = Downloads::start_in(
            dir.0.clone(),
            emit,
            Duration::from_millis(100),
            Duration::from_millis(450),
        );

        // 1. Huỷ tải (xoá file tạm, không có file đích): thôi hiện và im lặng (không gửi DownloadDone).
        let cancel_tmp = dir.0.join("cancelled.zip.crdownload");
        let mut f = fs::File::create(&cancel_tmp).unwrap();
        f.write_all(&vec![1u8; 4096]).unwrap();
        f.flush().unwrap();
        thread::sleep(Duration::from_millis(60));
        f.write_all(&vec![2u8; 4096]).unwrap();
        f.flush().unwrap();
        drop(f);

        assert!(
            wait_until(&rx, Duration::from_secs(3), |e| {
                matches!(e, Event::Downloads(list) if list.iter().any(|d| d.name == "cancelled.zip"))
            })
            .is_some()
        );

        fs::remove_file(&cancel_tmp).unwrap();
        let cleared = wait_until(&rx, Duration::from_secs(3), |e| {
            matches!(e, Event::Downloads(list) if list.is_empty())
        });
        assert!(cleared.is_some(), "huỷ tải phải xoá khỏi danh sách đang tải");
        // Đảm bảo không phát sinh DownloadDone.
        let unexpected_done = wait_until(&rx, Duration::from_millis(250), |e| matches!(e, Event::DownloadDone(_)));
        assert!(unexpected_done.is_none(), "huỷ tải phải im lặng");

        // 2. File đứng yên quá hạn (`stall`): tự ẩn khỏi danh sách đang tải.
        let stall_tmp = dir.0.join("idle.iso.crdownload");
        let mut fs_file = fs::File::create(&stall_tmp).unwrap();
        fs_file.write_all(&vec![5u8; 4096]).unwrap();
        fs_file.flush().unwrap();
        thread::sleep(Duration::from_millis(60));
        fs_file.write_all(&vec![6u8; 4096]).unwrap();
        fs_file.flush().unwrap();
        drop(fs_file);

        assert!(
            wait_until(&rx, Duration::from_secs(3), |e| {
                matches!(e, Event::Downloads(list) if list.iter().any(|d| d.name == "idle.iso"))
            })
            .is_some()
        );

        let hidden = wait_until(&rx, Duration::from_secs(3), |e| {
            matches!(e, Event::Downloads(list) if list.is_empty())
        });
        assert!(hidden.is_some(), "file đứng yên quá ngưỡng phải thôi hiện");
    }

    #[test]
    fn watches_multiple_concurrent_downloads_with_total_speed() {
        let dir = TempDir::new();
        let (tx, rx) = mpsc::channel();
        let emit: Emit = Arc::new(move |ev| {
            let _ = tx.send(ev);
        });
        let _watch = Downloads::start_in(
            dir.0.clone(),
            emit,
            Duration::from_millis(120),
            Duration::from_millis(1_500),
        );

        let names = ["one.zip.crdownload", "two.iso.crdownload", "ba.pdf.part"];
        let mut files: Vec<fs::File> = names
            .iter()
            .map(|n| {
                let mut f = fs::File::create(dir.0.join(n)).unwrap();
                f.write_all(&vec![1u8; 4096]).unwrap();
                f.flush().unwrap();
                f
            })
            .collect();
        thread::sleep(Duration::from_millis(100));
        for f in &mut files {
            f.write_all(&vec![2u8; 16_384]).unwrap();
            f.flush().unwrap();
        }
        drop(files);

        let ev = wait_until(&rx, Duration::from_secs(3), |e| {
            matches!(e, Event::Downloads(list) if list.len() == 3 && list.iter().map(|d| d.speed).sum::<u64>() > 0)
        });
        assert!(ev.is_some(), "phải báo đủ 3 file đang tải cùng tổng tốc độ > 0");
    }
}
