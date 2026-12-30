//! Theo dõi nhiều thư mục trên một luồng duy nhất bằng `ReadDirectoryChangesW` bất đồng bộ, không hỏi vòng.

use pilune_core::{t, tf};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::{
    fs::OpenOptionsExt,
    io::{AsRawHandle, FromRawHandle, OwnedHandle},
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use pilune_core::msg::{Emit, Event};
use pilune_core::sort::{Batch, FileId, Folder, group_together, normalize_path};
use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Storage::FileSystem::{
    FILE_ACTION, FILE_ACTION_ADDED, FILE_ACTION_MODIFIED, FILE_ACTION_REMOVED,
    FILE_ACTION_RENAMED_NEW_NAME, FILE_ACTION_RENAMED_OLD_NAME, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY, FILE_NOTIFY_CHANGE_FILE_NAME,
    FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE, FILE_READ_ATTRIBUTES,
    ReadDirectoryChangesW,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Threading::{
    CreateEventW, INFINITE, ResetEvent, SetEvent, WaitForMultipleObjects,
};

use super::exec::{ExecOpts, Trash, execute_plan};
use super::journal::JournalStore;
use super::scan::{
    Protected, SHARE_ALL, build_plan_for_entries, check_folder_with, drive_watchable, file_info,
    is_always_ignored, is_in_use_write, is_unfinished_ext, open_no_follow, scan_entries,
    strip_extended, to_extended,
};

/// Ngưỡng số file tới cùng lúc để gộp thành một lần xếp.
const BATCH_THRESHOLD: usize = 20;
/// Giới hạn `WaitForMultipleObjects` trừ 1 event dừng.
pub(super) const MAX_WATCHED_FOLDERS: usize = 63;

#[derive(Clone, Copy, Debug)]
pub(crate) struct WatchPace {
    #[cfg(test)]
    pub on_chunk: Option<fn()>,
    pub settle: Duration,
    pub settle_renamed: Duration,
    pub batch_max: Duration,
    pub retry_base: Duration,
    pub retry_max: Duration,
}

impl Default for WatchPace {
    fn default() -> Self {
        Self {
            #[cfg(test)]
            on_chunk: None,
            settle: Duration::from_secs(5),
            settle_renamed: Duration::from_secs(1),
            batch_max: Duration::from_secs(30),
            retry_base: Duration::from_secs(5),
            retry_max: Duration::from_secs(600),
        }
    }
}

pub(crate) struct WatchHandle {
    stop_flag: Arc<AtomicBool>,
    stop_event: OwnedHandle,
    thread: Option<JoinHandle<()>>,
}

impl Drop for WatchHandle {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        // SAFETY: `stop_event` là handle event hợp lệ còn sống đến khi `thread.join()` kết thúc.
        unsafe {
            let _ = SetEvent(HANDLE(self.stop_event.as_raw_handle()));
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn create_event() -> io::Result<OwnedHandle> {
    // SAFETY: Tạo event manual-reset không tên, giao quyền sở hữu duy nhất cho `OwnedHandle`.
    unsafe {
        Ok(OwnedHandle::from_raw_handle(
            CreateEventW(None, true, false, None)?.0,
        ))
    }
}

struct NotifyRec {
    action: FILE_ACTION,
    name: String,
}

fn parse_notify(mut words: &[u32]) -> Vec<NotifyRec> {
    let mut out = Vec::new();
    while let [next, action, len_bytes, tail @ ..] = words {
        let byte_len = *len_bytes as usize;
        if byte_len >= 2 && byte_len.is_multiple_of(2) && size_of_val(tail) >= byte_len {
            let u16_len = byte_len / 2;
            // SAFETY: `tail` căn theo DWORD (đủ cho `u16`) và đã kiểm tra `byte_len <= size_of_val(tail)`.
            let slice = unsafe { std::slice::from_raw_parts(tail.as_ptr().cast::<u16>(), u16_len) };
            out.push(NotifyRec {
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

#[derive(Clone, Debug)]
struct Arrival {
    name: String,
    since: Instant,
    first_seen: Instant,
    renamed: bool,
    size: u64,
    modified: i64,
    failures: u32,
    retry_at: Option<Instant>,
}

impl Arrival {
    fn due(&self, pace: &WatchPace) -> Instant {
        if let Some(r) = self.retry_at {
            return r;
        }
        let wait = if self.renamed { pace.settle_renamed } else { pace.settle };
        self.since + wait
    }
}

/// Bộ đệm I/O cố định trên heap để địa chỉ `buf` và `overlapped` không bao giờ dịch chuyển khi `ReadDirectoryChangesW` đang chờ.
struct IoSlot {
    dir_handle: File,
    event: OwnedHandle,
    overlapped: OVERLAPPED,
    buf: [u32; 4096],
    pending: bool,
}

impl IoSlot {
    fn from_dir(dir_handle: File) -> io::Result<Box<Self>> {
        let event = create_event()?;
        let h_event = HANDLE(event.as_raw_handle());
        Ok(Box::new(Self {
            dir_handle,
            event,
            overlapped: OVERLAPPED { hEvent: h_event, ..Default::default() },
            buf: [0u32; 4096],
            pending: false,
        }))
    }

    fn open_dir(dir: &Path) -> io::Result<File> {
        OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY.0)
            .share_mode(SHARE_ALL)
            .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED).0)
            .open(to_extended(dir))
    }

    fn arm(&mut self) -> io::Result<()> {
        if self.pending {
            return Ok(());
        }
        let h_dir = HANDLE(self.dir_handle.as_raw_handle());
        let h_ev = HANDLE(self.event.as_raw_handle());
        // SAFETY: `self` nằm cố định trong `Box`; `buf` căn theo DWORD và `overlapped` sống tới khi `cancel()` hoặc `finish()`.
        unsafe {
            let _ = ResetEvent(h_ev);
            self.overlapped = OVERLAPPED { hEvent: h_ev, ..Default::default() };
            ReadDirectoryChangesW(
                h_dir,
                self.buf.as_mut_ptr().cast(),
                size_of_val(&self.buf) as u32,
                false,
                FILE_NOTIFY_CHANGE_FILE_NAME
                    | FILE_NOTIFY_CHANGE_LAST_WRITE
                    | FILE_NOTIFY_CHANGE_SIZE,
                None,
                Some(&mut self.overlapped),
                None,
            )
            .map_err(io::Error::from)?;
        }
        self.pending = true;
        Ok(())
    }

    fn take_records(&mut self) -> io::Result<Option<Vec<NotifyRec>>> {
        if !self.pending {
            return Ok(None);
        }
        self.pending = false;
        let mut count = 0u32;
        let h_dir = HANDLE(self.dir_handle.as_raw_handle());
        // SAFETY: Event I/O vừa báo hiệu xong, đọc số byte hợp lệ đã ghi vào `self.buf`.
        unsafe { GetOverlappedResult(h_dir, &self.overlapped, &mut count, true) }
            .map_err(io::Error::from)?;
        if count == 0 {
            return Ok(None);
        }
        Ok(Some(parse_notify(&self.buf[..(count as usize).div_ceil(4)])))
    }

    fn cancel(&mut self) {
        if self.pending {
            let h_dir = HANDLE(self.dir_handle.as_raw_handle());
            let mut count = 0u32;
            // SAFETY: Huỷ I/O đang chờ và đợi hoàn tất trước khi giải phóng `Box<IoSlot>`.
            unsafe {
                let _ = CancelIoEx(h_dir, Some(&self.overlapped));
                let _ = GetOverlappedResult(h_dir, &self.overlapped, &mut count, true);
            }
            self.pending = false;
        }
    }
}

impl Drop for IoSlot {
    fn drop(&mut self) {
        self.cancel();
    }
}

struct WatchedFolder {
    folder: Folder,
    real_root: PathBuf,
    io: Box<IoSlot>,
    /// Tên (chữ thường) các file có sẵn khi bật theo dõi hoặc do người dùng tự đặt lại -> luôn để yên.
    known: HashSet<String>,
    /// Các file Pilune đã từng xếp ra khỏi thư mục này (tên chữ thường -> danh sách FileId và dấu size/mtime).
    sorted_out_ids: HashMap<String, HashSet<FileId>>,
    sorted_out_stamps: HashMap<String, HashSet<(u64, i64)>>,
    pending_rename_old: Option<String>,
    waiting: HashMap<String, Arrival>,
}

struct WatchCtx {
    ignore: Vec<String>,
    home_dir: String,
    store: JournalStore,
    move_lock: Arc<Mutex<()>>,
    trash: Arc<dyn Trash>,
    pace: WatchPace,
    emit: Emit,
}

impl WatchedFolder {
    fn snapshot_existing(root: &Path) -> HashSet<String> {
        let mut set = HashSet::new();
        if let Ok(rd) = fs::read_dir(to_extended(root)) {
            for e in rd.flatten() {
                if let Ok(name) = e.file_name().into_string() {
                    let lower = name.to_lowercase();
                    if !is_unfinished_ext(&lower) {
                        set.insert(lower);
                    }
                }
            }
        }
        set
    }

    fn seed_sorted_out(&mut self, store: &JournalStore) {
        let (history, _) = store.load_all();
        let root_lower = normalize_path(&strip_extended(&self.real_root)).to_lowercase();
        for run in history {
            if !normalize_path(&run.folder).to_lowercase().eq(&root_lower) {
                continue;
            }
            for m in run.moves {
                if run.undo_of.is_some() {
                    // File vừa được hoàn tác về lại thư mục -> đưa thẳng vào `known` để không xếp lại.
                    if let Some(leaf) = m.to.rsplit_once(['\\', '/']).map(|(_, n)| n) {
                        self.known.insert(leaf.to_lowercase());
                    }
                } else if let Some(leaf) = m.from.rsplit_once(['\\', '/']).map(|(_, n)| n) {
                    let key = leaf.to_lowercase();
                    self.sorted_out_ids.entry(key.clone()).or_default().insert(m.file_id);
                    self.sorted_out_stamps
                        .entry(key)
                        .or_default()
                        .insert((m.size, m.modified));
                }
            }
        }
    }

    fn note_sorted(&mut self, moves: &[pilune_core::sort::MoveRecord]) {
        for m in moves {
            if let Some(leaf) = m.from.rsplit_once(['\\', '/']).map(|(_, n)| n) {
                let key = leaf.to_lowercase();
                self.waiting.remove(&key);
                self.known.remove(&key);
                self.sorted_out_ids.entry(key.clone()).or_default().insert(m.file_id);
                self.sorted_out_stamps
                    .entry(key)
                    .or_default()
                    .insert((m.size, m.modified));
            }
        }
    }

    fn was_put_back(&self, key: &str, fid: FileId, size: u64, modified: i64) -> bool {
        self.sorted_out_ids
            .get(key)
            .is_some_and(|ids| ids.contains(&fid))
            || self
                .sorted_out_stamps
                .get(key)
                .is_some_and(|stamps| stamps.contains(&(size, modified)))
    }

    fn apply_records(&mut self, recs: &[NotifyRec], ignore: &[String], now: Instant) {
        for rec in recs {
            match rec.action {
                FILE_ACTION_RENAMED_OLD_NAME => {
                    self.pending_rename_old = Some(rec.name.clone());
                }
                FILE_ACTION_RENAMED_NEW_NAME => {
                    let old = self.pending_rename_old.take();
                    self.on_renamed(old.as_deref(), &rec.name, ignore, now);
                }
                FILE_ACTION_ADDED | FILE_ACTION_MODIFIED => {
                    self.pending_rename_old = None;
                    self.on_touch(&rec.name, false, ignore, now);
                }
                FILE_ACTION_REMOVED => {
                    self.pending_rename_old = None;
                    let key = rec.name.to_lowercase();
                    self.waiting.remove(&key);
                    self.known.remove(&key);
                }
                _ => {}
            }
        }
    }

    fn on_renamed(&mut self, old: Option<&str>, new_name: &str, ignore: &[String], now: Instant) {
        let new_key = new_name.to_lowercase();
        if let Some(old_name) = old {
            let old_key = old_name.to_lowercase();
            self.waiting.remove(&old_key);
            if self.known.remove(&old_key) && !is_unfinished_ext(&old_key) {
                // Người dùng tự đổi tên một file có sẵn -> giữ nó yên.
                self.known.insert(new_key);
                return;
            }
        }
        self.on_touch(new_name, true, ignore, now);
    }

    fn on_touch(&mut self, name: &str, renamed: bool, ignore: &[String], now: Instant) {
        let key = name.to_lowercase();
        if self.known.contains(&key) || is_unfinished_ext(&key) {
            return;
        }
        let path = self.real_root.join(name);
        let Ok(f) = open_no_follow(&path, FILE_READ_ATTRIBUTES.0, SHARE_ALL) else {
            return;
        };
        let Ok(st) = file_info(&f) else {
            return;
        };
        let empty = HashSet::new();
        if is_always_ignored(name, st.attrs, &empty, ignore) {
            return;
        }
        if st.is_dir() {
            return;
        }
        // Nếu người dùng tự đặt lại file Pilune từng xếp ra ngoài -> ghi vào `known`, không xếp lại nữa.
        if self.was_put_back(&key, st.file_id, st.size, st.modified) {
            self.waiting.remove(&key);
            self.known.insert(key);
            return;
        }

        if let Some(cur) = self.waiting.get_mut(&key) {
            if cur.size != st.size || cur.modified != st.modified {
                cur.size = st.size;
                cur.modified = st.modified;
                cur.since = now;
                cur.retry_at = None;
            }
            if renamed {
                cur.renamed = true;
                cur.since = now;
            }
        } else {
            self.waiting.insert(
                key,
                Arrival {
                    name: name.to_string(),
                    since: now,
                    first_seen: now,
                    renamed,
                    size: st.size,
                    modified: st.modified,
                    failures: 0,
                    retry_at: None,
                },
            );
        }
    }

    fn on_overflow(&mut self, ignore: &[String], now: Instant) {
        if let Ok(rd) = fs::read_dir(to_extended(&self.real_root)) {
            for e in rd.flatten() {
                if let Ok(name) = e.file_name().into_string() {
                    self.on_touch(&name, false, ignore, now);
                }
            }
        }
    }

    fn next_deadline(&self, pace: &WatchPace) -> Option<Instant> {
        let mut earliest: Option<Instant> = None;
        let fresh_count = self.waiting.values().filter(|a| a.failures == 0).count();
        let batch_cap = (fresh_count >= BATCH_THRESHOLD)
            .then(|| self.waiting.values().filter(|a| a.failures == 0).map(|a| a.first_seen + pace.batch_max).min())
            .flatten();

        for a in self.waiting.values() {
            let d = a.due(pace);
            earliest = Some(earliest.map_or(d, |e| e.min(d)));
        }
        if let Some(cap) = batch_cap {
            earliest = Some(earliest.map_or(cap, |e| e.min(cap)));
        }
        earliest
    }

    fn process_due(&mut self, now: Instant, ctx: &WatchCtx, stop: &AtomicBool) {
        let WatchCtx { ignore, home_dir, store, move_lock, trash, pace, emit } = ctx;
        if self.waiting.is_empty() || stop.load(Ordering::Acquire) {
            return;
        }
        // Dọn các file không còn tồn tại hoặc bị đổi kích thước ngay trước khi xếp.
        let mut removed = Vec::new();
        for (key, arr) in &mut self.waiting {
            let path = self.real_root.join(&arr.name);
            let Ok(f) = open_no_follow(&path, FILE_READ_ATTRIBUTES.0, SHARE_ALL) else {
                removed.push(key.clone());
                continue;
            };
            let Ok(st) = file_info(&f) else {
                removed.push(key.clone());
                continue;
            };
            if st.size != arr.size || st.modified != arr.modified {
                arr.size = st.size;
                arr.modified = st.modified;
                arr.since = now;
            }
        }
        for key in removed {
            self.waiting.remove(&key);
        }
        if self.waiting.is_empty() {
            return;
        }

        // Gộp lô: từ 20 file mới trở lên thì chờ các file còn lại ổn định, tối đa `batch_max` (30 giây).
        let fresh: Vec<&Arrival> = self.waiting.values().filter(|a| a.failures == 0).collect();
        if fresh.len() >= BATCH_THRESHOLD {
            let any_settling = fresh.iter().any(|a| now < a.due(pace));
            let oldest_first = fresh.iter().map(|a| a.first_seen).min().unwrap_or(now);
            if any_settling && now.saturating_duration_since(oldest_first) < pace.batch_max {
                return;
            }
        }

        // Quét toàn thư mục một lần để nhận diện đầy đủ nhóm đi chung và file tải dở nằm cạnh.
        let Ok(all_entries) = scan_entries(&self.real_root, &self.folder, ignore, None) else {
            return;
        };
        let together = group_together(&all_entries);

        // Kiểm tra nhóm: chỉ xếp khi mọi file đang chờ trong cùng nhóm đều đã quá hạn đứng yên và không ai mở để ghi.
        let mut ready_names: HashSet<String> = HashSet::new();
        let mut busy_keys: Vec<String> = Vec::new();

        // Map leader_lower -> các thành viên có mặt trong `all_entries`.
        let mut group_members: HashMap<String, Vec<String>> = HashMap::new();
        for e in &all_entries {
            let lead = together.get(&e.name).unwrap_or(&e.name).to_lowercase();
            group_members.entry(lead).or_default().push(e.name.to_lowercase());
        }

        // Lọc các nhóm có ít nhất một file trong `waiting`.
        let mut checked_groups = HashSet::new();
        let wait_keys: Vec<String> = self.waiting.keys().cloned().collect();
        for key in wait_keys {
            let Some(arr) = self.waiting.get(&key) else { continue };
            let lead_lower = together
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(&arr.name))
                .map_or_else(|| key.clone(), |(_, v)| v.to_lowercase());
            if !checked_groups.insert(lead_lower.clone()) {
                continue;
            }
            if self.known.contains(&lead_lower) {
                self.waiting.remove(&key);
                continue;
            }
            let members = group_members.get(&lead_lower).cloned().unwrap_or_else(|| vec![key.clone()]);
            let mut all_settled = true;
            let mut any_in_use = false;
            for mk in &members {
                if let Some(a) = self.waiting.get(mk) {
                    if now < a.due(pace) {
                        all_settled = false;
                        break;
                    }
                    let path = self.real_root.join(&a.name);
                    if is_in_use_write(&path) {
                        any_in_use = true;
                        busy_keys.push(mk.clone());
                    }
                }
            }
            if all_settled && !any_in_use {
                for mk in members {
                    ready_names.insert(mk);
                }
            }
        }

        for key in busy_keys {
            schedule_retry(&mut self.waiting, &key, now, pace);
        }
        if ready_names.is_empty() {
            return;
        }

        let selected_entries: Vec<_> = all_entries
            .into_iter()
            .filter(|e| ready_names.contains(&e.name.to_lowercase()))
            .collect();
        if selected_entries.is_empty() {
            return;
        }

        let _guard = loop {
            if stop.load(Ordering::Acquire) {
                return;
            }
            match move_lock.try_lock() {
                Ok(guard) => break guard,
                Err(std::sync::TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(10)),
                Err(std::sync::TryLockError::Poisoned(_)) => return,
            }
        };
        // Cập nhật thêm danh sách file người dùng vừa hoàn tác trong lúc chờ.
        self.seed_sorted_out(store);
        let filtered_entries: Vec<_> = selected_entries
            .into_iter()
            .filter(|e| {
                let k = e.name.to_lowercase();
                if self.known.contains(&k) || self.was_put_back(&k, e.file_id, e.size, e.modified) {
                    self.waiting.remove(&k);
                    self.known.insert(k);
                    false
                } else {
                    true
                }
            })
            .collect();
        if filtered_entries.is_empty() {
            return;
        }

        let p = build_plan_for_entries(&self.real_root, &self.folder, &filtered_entries, home_dir);
        // File không khớp luật nào thì thôi chờ nữa (đưa vào `known`).
        for u in &p.unmatched {
            let k = u.to_lowercase();
            self.waiting.remove(&k);
            self.known.insert(k);
        }
        if p.items.is_empty() {
            for s in &p.skipped {
                schedule_retry(&mut self.waiting, &s.name.to_lowercase(), now, pace);
            }
            return;
        }
        let ids: Vec<String> = p.items.iter().map(|i| i.id.clone()).collect();
        let opts = ExecOpts {
            stop: Some(stop),
            #[cfg(test)]
            force_cross_drive: pace.on_chunk.is_some(),
            #[cfg(test)]
            on_chunk: pace.on_chunk,
            ..Default::default()
        };
        match execute_plan(&p, &ids, true, store, trash.as_ref(), opts) {
            Ok(entry) => {
                self.note_sorted(&entry.moves);
                for s in &entry.skipped {
                    schedule_retry(&mut self.waiting, &s.name.to_lowercase(), now, pace);
                }
                if !entry.moves.is_empty() {
                    let (history, _) = store.load_all();
                    emit(Event::Sort(Batch::Applied {
                        generation: 0,
                        entry,
                        auto: true,
                        history,
                    }));
                }
            }
            Err(_) => {
                for item in &p.items {
                    schedule_retry(&mut self.waiting, &item.source.to_lowercase(), now, pace);
                }
            }
        }
    }
}

fn schedule_retry(waiting: &mut HashMap<String, Arrival>, key: &str, now: Instant, pace: &WatchPace) {
    if let Some(a) = waiting.get_mut(key) {
        a.failures = a.failures.saturating_add(1);
        let shift = a.failures.saturating_sub(1).min(16);
        let delay = pace.retry_base.saturating_mul(1u32 << shift).min(pace.retry_max);
        a.retry_at = Some(now + delay);
    }
}

impl WatchHandle {
    /// Khởi chạy MỘT luồng theo dõi duy nhất cho mọi thư mục bật `watch = true`.
    /// Không có thư mục nào cần theo dõi thì trả về `None` và không tạo luồng nào.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start(
        folders: Vec<Folder>,
        ignore: Vec<String>,
        home_dir: String,
        store: JournalStore,
        move_lock: Arc<Mutex<()>>,
        trash: Arc<dyn Trash>,
        prot: Protected,
        pace: WatchPace,
        emit: Emit,
        stop_flag: Arc<AtomicBool>,
    ) -> Option<Self> {
        let mut opened: Vec<(Folder, PathBuf, File)> = Vec::new();
        for f in folders.into_iter().filter(|f| f.watch) {
            if stop_flag.load(Ordering::Acquire) {
                return None;
            }
            if opened.len() >= MAX_WATCHED_FOLDERS {
                emit(Event::Sort(Batch::WatchNotice {
                    folder: f.path,
                    message: Some(t!("Đã đạt giới hạn 63 thư mục theo dõi cùng lúc", "Limit of 63 watched folders reached").into()),
                }));
                continue;
            }
            if let Err(msg) = drive_watchable(Path::new(&f.path)) {
                emit(Event::Sort(Batch::WatchNotice { folder: f.path, message: Some(msg) }));
                continue;
            }
            let real_root = match check_folder_with(Path::new(&f.path), &prot) {
                Ok(r) => r,
                Err(msg) => {
                    emit(Event::Sort(Batch::WatchNotice { folder: f.path, message: Some(msg) }));
                    continue;
                }
            };
            let dir_handle = match IoSlot::open_dir(&real_root) {
                Ok(h) => h,
                Err(e) => {
                    emit(Event::Sort(Batch::WatchNotice {
                        folder: f.path,
                        message: Some(tf!("Không mở được theo dõi thư mục: {e}", "Cannot watch folder: {e}")),
                    }));
                    continue;
                }
            };
            opened.push((f, real_root, dir_handle));
        }

        if opened.is_empty() {
            return None;
        }

        let stop_event = create_event().ok()?;
        let stop_thread_event = stop_event.try_clone().ok()?;
        let stop_thread_flag = stop_flag.clone();
        let (ready_tx, ready_rx) = mpsc::channel();

        let thread = thread::Builder::new()
            .name("sort-watch".into())
            .spawn(move || {
                let _com = crate::icons::ComGuard::init();
                let mut active = Vec::with_capacity(opened.len());
                for (folder, real_root, dir_handle) in opened {
                    if stop_thread_flag.load(Ordering::Acquire) {
                        return;
                    }
                    let Ok(io) = IoSlot::from_dir(dir_handle) else {
                        continue;
                    };
                    let known = WatchedFolder::snapshot_existing(&real_root);
                    let mut wf = WatchedFolder {
                        folder,
                        real_root,
                        io,
                        known,
                        sorted_out_ids: HashMap::new(),
                        sorted_out_stamps: HashMap::new(),
                        pending_rename_old: None,
                        waiting: HashMap::new(),
                    };
                    wf.seed_sorted_out(&store);
                    active.push(wf);
                }
                let ctx = WatchCtx {
                    ignore,
                    home_dir,
                    store,
                    move_lock,
                    trash,
                    pace,
                    emit,
                };
                run_loop(active, &ctx, stop_thread_flag, stop_thread_event, ready_tx);
            })
            .ok()?;

        let _ = ready_rx.recv_timeout(Duration::from_secs(2));
        Some(Self { stop_flag, stop_event, thread: Some(thread) })
    }
}

fn run_loop(
    mut folders: Vec<WatchedFolder>,
    ctx: &WatchCtx,
    stop_flag: Arc<AtomicBool>,
    stop_event: OwnedHandle,
    ready: mpsc::Sender<()>,
) {
    let mut ready = Some(ready);
    loop {
        if stop_flag.load(Ordering::Acquire) {
            break;
        }
        // Đặt lại `ReadDirectoryChangesW` cho mọi thư mục chưa có yêu cầu I/O chờ.
        let mut i = 0;
        while i < folders.len() {
            if let Err(e) = folders[i].io.arm() {
                (ctx.emit)(Event::Sort(Batch::WatchNotice {
                    folder: folders[i].folder.path.clone(),
                    message: Some(tf!("Mất theo dõi thư mục: {e}", "Watch stopped: {e}")),
                }));
                folders.remove(i);
            } else {
                i += 1;
            }
        }
        if let Some(tx) = ready.take() {
            for wf in &folders {
                (ctx.emit)(Event::Sort(Batch::WatchNotice { folder: wf.folder.path.clone(), message: None }));
            }
            let _ = tx.send(());
        }
        if folders.is_empty() {
            break;
        }

        let mut handles = Vec::with_capacity(1 + folders.len());
        handles.push(HANDLE(stop_event.as_raw_handle()));
        for wf in &folders {
            handles.push(HANDLE(wf.io.event.as_raw_handle()));
        }

        let now = Instant::now();
        let next_due = folders.iter().filter_map(|wf| wf.next_deadline(&ctx.pace)).min();
        let timeout_ms = match next_due {
            None => INFINITE,
            Some(due) => due
                .saturating_duration_since(now)
                .as_millis()
                .min(u32::MAX as u128) as u32,
        };

        // SAFETY: Mọi handle trong `handles` còn mở và sống suốt lời gọi `WaitForMultipleObjects`.
        let wait = unsafe { WaitForMultipleObjects(&handles, false, timeout_ms) };
        if wait == WAIT_OBJECT_0 || stop_flag.load(Ordering::Acquire) {
            break;
        }
        let now = Instant::now();
        if wait == WAIT_TIMEOUT {
            for wf in &mut folders {
                wf.process_due(now, ctx, &stop_flag);
            }
        } else if wait.0 > WAIT_OBJECT_0.0 && (wait.0 - WAIT_OBJECT_0.0) as usize <= folders.len() {
            let idx = (wait.0 - WAIT_OBJECT_0.0) as usize - 1;
            match folders[idx].io.take_records() {
                Ok(Some(recs)) => folders[idx].apply_records(&recs, &ctx.ignore, now),
                Ok(None) => folders[idx].on_overflow(&ctx.ignore, now),
                Err(e) => {
                    (ctx.emit)(Event::Sort(Batch::WatchNotice {
                        folder: folders[idx].folder.path.clone(),
                        message: Some(tf!("Mất theo dõi thư mục: {e}", "Watch stopped: {e}")),
                    }));
                    folders.remove(idx);
                    continue;
                }
            }
            folders[idx].process_due(now, ctx, &stop_flag);
        } else {
            break;
        }
    }

    // Huỷ sạch toàn bộ I/O đang chờ trước khi thả `folders` và các `Box<IoSlot>`.
    for wf in &mut folders {
        wf.io.cancel();
    }
}
