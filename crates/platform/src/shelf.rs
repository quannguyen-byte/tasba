//! Lưu trữ `%LOCALAPPDATA%\Pilune\shelf.json`, đọc thông tin và icon thật của file trên Kệ file.

use pilune_core::t;
use std::collections::HashMap;
use std::fs;
use std::io;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};

use pilune_core::data::{Pic, ShelfItem};
use pilune_core::msg::{Emit, Event};
use pilune_core::shelf::{MAX_ITEMS, merge_paths, name_and_folder, remove_path, unique_paths};
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{DeleteObject, HBITMAP, HGDIOBJ};
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_FLAGS_AND_ATTRIBUTES,
};
use windows::Win32::UI::Shell::{
    ILFree, IShellItemImageFactory, SHCreateItemFromParsingName, SHFILEINFOW, SHGFI_ICON,
    SHGFI_LARGEICON, SHGFI_USEFILEATTRIBUTES, SHGetFileInfoW, SHOpenFolderAndSelectItems,
    SHParseDisplayName, SIIGBF_ICONONLY, SIIGBF_RESIZETOFIT, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, SW_SHOWNORMAL};
use windows::core::{HSTRING, PCWSTR, w};

use crate::icons::{ComGuard, encode_wide_nul, ensure_worker_com, from_hbitmap, from_hicon};
use crate::worker::Worker;
use crate::sort::scan;
use pilune_core::shelf::Preview;
use std::io::Read;

fn pdf_cover(path: &str) -> Option<Pic> {
    use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
    use windows::Storage::{StorageFile, Streams::{DataReader, InMemoryRandomAccessStream}};
    let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path)).ok()?.join().ok()?;
    let doc = PdfDocument::LoadFromFileAsync(&file).ok()?.join().ok()?;
    let page = doc.GetPage(0).ok()?;
    let size = page.Size().ok()?;
    let scale = 768. / size.Width.max(size.Height);
    let options = PdfPageRenderOptions::new().ok()?;
    options.SetDestinationWidth((size.Width * scale).clamp(1., 768.) as u32).ok()?;
    options.SetDestinationHeight((size.Height * scale).clamp(1., 768.) as u32).ok()?;
    let stream = InMemoryRandomAccessStream::new().ok()?;
    page.RenderWithOptionsToStreamAsync(&stream, &options).ok()?.join().ok()?;
    let len = u32::try_from(stream.Size().ok()?).ok()?;
    if len == 0 || len > 4 * 1024 * 1024 { return None; }
    let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0).ok()?).ok()?;
    if reader.LoadAsync(len).ok()?.join().ok()? != len { return None; }
    let mut bytes = vec![0; len as usize];
    reader.ReadBytes(&mut bytes).ok()?;
    crate::icons::decode_wic_bytes(&bytes, 768)
}

fn preview(path: &str) -> Option<Preview> {
    let file = Path::new(path);
    scan::drive_watchable(file).ok()?;
    let handle = scan::open_no_follow(file, 0, 7).ok()?;
    let stat = scan::file_info(&handle).ok()?;
    if stat.is_dir() || scan::is_reparse(stat.attrs) || scan::is_cloud_only(stat.attrs)
        || scan::drive_watchable(Path::new(&stat.final_path)).is_err() { return None; }
    let ext = file.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "txt" | "md" | "log" | "json" | "toml" | "yaml" | "yml" | "csv" | "rs" | "js"
        | "ts" | "tsx" | "jsx" | "py" | "go" | "java" | "c" | "cpp" | "h" | "cs" | "html"
        | "css" | "xml" | "sql" | "sh" | "ps1" => {
            let mut bytes = Vec::new();
            fs::File::open(file).ok()?.take(8192).read_to_end(&mut bytes).ok()?;
            let text = if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
                let decode = if bytes[0] == 0xff { u16::from_le_bytes } else { u16::from_be_bytes };
                let units = bytes[2..].as_chunks().0.iter().map(|pair| decode(*pair)).collect::<Vec<_>>();
                String::from_utf16_lossy(&units)
            } else {
                String::from_utf8_lossy(&bytes).into_owned()
            };
            if text.contains('\0') { return None; }
            let mut lines = text.trim_start_matches('\u{feff}').lines();
            let mut body = lines.by_ref().take(80).collect::<Vec<_>>().join("\n");
            if stat.size > bytes.len() as u64 || lines.next().is_some() { body.push('…'); }
            Some(Preview::Text(body))
        }
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "heic" | "bmp" | "tif" | "tiff"
        | "pdf" | "mp4" | "webm" | "mov" | "avi" | "mkv" | "wmv" => {
            ensure_worker_com();
            if ext == "pdf" && stat.size <= 64 * 1024 * 1024 && let Some(pic) = pdf_cover(path) {
                return Some(Preview::Image(pic));
            }
            if matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "heic" | "bmp" | "tif" | "tiff")
                && let Some(pic) = crate::icons::decode_wic_file(file, 768) {
                return Some(Preview::Image(pic));
            }
            let thumbnail = || {
                let wide = encode_wide_nul(path);
                // SAFETY: The worker owns COM and the returned bitmap until conversion.
                let bitmap = unsafe {
                    let factory: IShellItemImageFactory = SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).ok()?;
                    OwnedBitmap(factory.GetImage(SIZE { cx: 768, cy: 768 }, windows::Win32::UI::Shell::SIIGBF_THUMBNAILONLY).ok()?)
                };
                from_hbitmap(bitmap.0)
            };
            if matches!(ext.as_str(), "mp4" | "webm" | "mov" | "avi" | "mkv" | "wmv") {
                Some(Preview::Video(thumbnail()))
            } else {
                thumbnail().map(Preview::Image)
            }
        }
        _ => None,
    }
}

// Metadata-only, fully shared handles let Windows resolve same-volume moves without scanning.
#[derive(Clone)]
struct Tracked {
    file: Arc<fs::File>,
    id: pilune_core::sort::FileId,
    modified: u64,
    size: u64,
}

/// Long or accented account names make Windows and apps hand out short names such as `NGUYNV~1`.
pub fn long_path(path: &str) -> String {
    use windows::Win32::Storage::FileSystem::GetLongPathNameW;
    if !path.contains('~') { return path.to_owned(); }
    let mut buf = vec![0; 32768];
    let wide = encode_wide_nul(path);
    // SAFETY: `wide` ends with NUL and both buffers outlive the call.
    let len = unsafe { GetLongPathNameW(PCWSTR(wide.as_ptr()), Some(&mut buf)) } as usize;
    if len == 0 || len >= buf.len() { return path.to_owned(); }
    String::from_utf16_lossy(&buf[..len])
}

fn stamp(stat: &scan::FileStat) -> u64 {
    let ft = stat.modified_ft;
    (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime)
}

/// External drives often report themselves as fixed, and any open handle makes Windows refuse to eject them.
fn on_external_drive(path: &Path) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{BusType1394, BusTypeSd, BusTypeUsb};
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::Win32::System::Ioctl::{IOCTL_STORAGE_QUERY_PROPERTY, STORAGE_DEVICE_DESCRIPTOR, STORAGE_PROPERTY_QUERY};
    use std::os::windows::fs::OpenOptionsExt;
    let Some(letter) = path.to_str().and_then(|p| p.chars().next()) else { return true };
    let Ok(volume) = fs::OpenOptions::new().access_mode(0).share_mode(7).open(format!(r"\\.\{letter}:")) else { return false };
    // The default query asks for the device descriptor.
    let query = STORAGE_PROPERTY_QUERY::default();
    let mut info = STORAGE_DEVICE_DESCRIPTOR::default();
    // SAFETY: Both buffers match the sizes passed and the volume handle stays open during the call.
    let read = unsafe {
        DeviceIoControl(HANDLE(volume.as_raw_handle()), IOCTL_STORAGE_QUERY_PROPERTY,
            Some((&raw const query).cast()), size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            Some((&raw mut info).cast()), size_of::<STORAGE_DEVICE_DESCRIPTOR>() as u32, Some(&mut 0), None)
    };
    read.is_ok() && [BusTypeUsb, BusType1394, BusTypeSd].contains(&info.BusType)
}

fn track(path: &str) -> Option<Tracked> {
    let p = Path::new(path);
    scan::drive_watchable(p).ok()?;
    if on_external_drive(p) { return None; }
    let file = scan::open_no_follow(p, 0, 7).ok()?;
    let stat = scan::file_info(&file).ok()?;
    if scan::is_reparse(stat.attrs) || scan::is_cloud_only(stat.attrs)
        || !stat.final_path.eq_ignore_ascii_case(path) { return None; }
    Some(Tracked { file: Arc::new(file), id: stat.file_id, modified: stamp(&stat), size: stat.size })
}

fn relocated(file: &fs::File, old: &str) -> Option<String> {
    let stat = scan::file_info(file).ok()?;
    let path = stat.final_path;
    if path == old || path.to_ascii_lowercase().contains("\\$recycle.bin\\") { return None; }
    let candidate = track(&path)?;
    (scan::file_info_no_path(&candidate.file).ok()?.file_id == stat.file_id).then_some(path)
}

mod moves;

const ICON_PX: u32 = 48;

struct OwnedBitmap(HBITMAP);

impl Drop for OwnedBitmap {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            // SAFETY: HBITMAP thuộc quyền sở hữu riêng của `OwnedBitmap`.
            unsafe {
                let _ = DeleteObject(HGDIOBJ(self.0.0));
            }
        }
    }
}

#[derive(Default)]
struct Inner {
    paths: Vec<String>,
    icons: HashMap<String, Option<Pic>>,
    tracked: HashMap<String, Tracked>,
    missing: Vec<String>,
    signatures: HashMap<String, (moves::Signature, Option<std::time::Instant>)>,
    candidates: moves::Candidates,
    move_pending: bool,
    /// Tăng mỗi lần danh sách đổi, để bản đọc dở của danh sách cũ không ghi đè lên giao diện.
    turn: u64,
    writable: bool,
    retry_until: Option<std::time::Instant>,
    dirty: bool,
    saving: bool,
    alternate: Option<PathBuf>,
    notified_error: bool,
    retrying: bool,
}

pub struct Shelf {
    worker: Worker,
    store: PathBuf,
    emit: Emit,
    inner: Arc<Mutex<Inner>>,
    save_cv: Arc<Condvar>,
    watch: Option<crate::worker::PollHandle>,
    preview_token: Option<Arc<()>>,
}

fn read_shelf(path: &Path, emit: &dyn Fn(Event)) -> io::Result<Vec<String>> {
    crate::files::read_merged(path, emit, |mut old: Vec<String>, new| {
        merge_paths(&mut old, &new);
        old
    })
}

impl Shelf {
    pub fn start(worker: &Worker, store: PathBuf, emit: Emit) -> Self {
        let loaded = read_shelf(&store, &*emit);
        let writable = loaded.is_ok();
        let mut paths = loaded.unwrap_or_default();
        paths = unique_paths(&paths);
        paths.truncate(MAX_ITEMS);
        let shelf = Self {
            worker: worker.clone(),
            store,
            emit,
            inner: Arc::new(Mutex::new(Inner {
                paths,
                writable,
                retry_until: Some(std::time::Instant::now() + std::time::Duration::from_secs(30)),
                ..Inner::default()
            })),
            save_cv: Arc::new(Condvar::new()),
            watch: None,
            preview_token: None,
        };
        if !writable { shelf.save(); }
        shelf.schedule_sync();
        shelf
    }

    pub fn add(&self, incoming: Vec<String>) {
        {
            let mut st = self.inner.lock().unwrap();
            if merge_paths(&mut st.paths, &incoming) == 0 {
                return;
            }
            st.dirty = true;
            st.turn += 1;
        }
        self.save();
        self.schedule_sync();
    }

    pub fn remove(&self, path: String) {
        {
            let mut st = self.inner.lock().unwrap();
            if !remove_path(&mut st.paths, &path) {
                return;
            }
            let key = path.trim().to_lowercase();
            st.icons.remove(&key);
            st.tracked.retain(|p, _| p.to_lowercase() != key);
            st.missing.retain(|p| p.to_lowercase() != key);
            st.signatures.retain(|p, _| p.to_lowercase() != key);
            st.dirty = true;
            st.turn += 1;
        }
        self.save();
        self.schedule_sync();
    }

    pub fn clear(&self) {
        {
            let mut st = self.inner.lock().unwrap();
            st.paths.clear();
            st.icons.clear();
            st.tracked.clear();
            st.missing.clear();
            st.signatures.clear();
            st.candidates = Default::default();
            st.dirty = true;
            st.turn += 1;
        }
        (self.emit)(Event::Shelf(Vec::new(), vec![]));
        self.save();
    }

    /// Ghi danh sách hiện tại ở luồng nền; nếu lỗi thì giữ cờ bẩn để thử lại và xả đồng bộ khi thoát.
    fn save(&self) {
        let (inner, save_cv, store, emit) = (
            self.inner.clone(),
            self.save_cv.clone(),
            self.store.clone(),
            self.emit.clone(),
        );
        self.worker.run(move || {
            flush_save(&inner, &save_cv, &store, &emit, false);
            let mut st = inner.lock().unwrap();
            if (!st.dirty && st.writable) || st.retrying { return; }
            st.retrying = true;
            drop(st);
            let weak = Arc::downgrade(&inner);
            crate::worker::aside(move || loop {
                std::thread::sleep(std::time::Duration::from_secs(2));
                let Some(inner) = weak.upgrade() else { return };
                flush_save(&inner, &save_cv, &store, &emit, false);
                let mut st = inner.lock().unwrap();
                if !st.dirty && (st.writable || st.retry_until.is_none_or(|end| std::time::Instant::now() >= end)) {
                    st.retrying = false;
                    return;
                }
            });
        });
    }

    pub fn cancel_preview(&mut self) {
        self.preview_token = None;
    }

    pub fn preview(&mut self, id: u64, path: String) {
        // A newer request or closing the panel invalidates queued and in-flight work.
        let token = Arc::downgrade(self.preview_token.insert(Arc::new(())));
        let emit = self.emit.clone();
        self.worker.slow(move || {
            if token.upgrade().is_none() { return; }
            let body = preview(&path).unwrap_or(Preview::Unavailable);
            if token.upgrade().is_some() { emit(Event::FilePreview(id, body)); }
        });
    }

    pub fn show(&mut self) {
        self.refresh();
        let inner = self.inner.clone();
        let emit = self.emit.clone();
        let store = self.store.clone();
        let cv = self.save_cv.clone();
        self.watch = Some(self.worker.every(1, move || {
            let (handles, missing) = {
                let st = inner.lock().unwrap();
                if st.move_pending { return; }
                (st.tracked.clone(), st.missing.clone())
            };
            if handles.iter().any(|(p, f)| moves::deleting(f) || !Path::new(p).exists() || scan::file_info(&f.file).is_ok_and(|s|
                s.final_path != *p || s.size != f.size || stamp(&s) != f.modified))
                || missing.iter().any(|p| scan::drive_watchable(Path::new(p)).is_ok() && Path::new(p).exists()) {
                sync_items(&inner, &emit);
                flush_save(&inner, &cv, &store, &emit, false);
            }
        }));
    }

    pub fn hide(&mut self) {
        self.watch = None;
    }

    pub fn refresh(&self) {
        let st = self.inner.lock().unwrap();
        let reload = st.dirty || !st.writable;
        drop(st);
        if reload {
            self.save();
        }
        self.schedule_sync();
    }

    fn schedule_sync(&self) {
        let inner = self.inner.clone();
        let emit = self.emit.clone();
        let store = self.store.clone();
        let cv = self.save_cv.clone();
        self.worker.run(move || {
            sync_items(&inner, &emit);
            if inner.lock().unwrap().dirty { flush_save(&inner, &cv, &store, &emit, false); }
        });
    }
}

fn sync_items(inner: &Mutex<Inner>, emit: &Emit) {
    ensure_worker_com();
    let (turn, snapshot, candidates, mut previous) = {
        let st = inner.lock().unwrap();
        let known = |p: &String| st.icons.get(&p.to_lowercase()).cloned().flatten();
        (st.turn, st.paths.iter().map(|p| (p.clone(), known(p), st.tracked.get(p).cloned())).collect::<Vec<_>>(), st.candidates.clone(), st.signatures.clone())
    };

    let mut updated_icons = Vec::new();
    let mut items = Vec::with_capacity(snapshot.len());
    let mut tracked = HashMap::new();
    let mut signatures = HashMap::new();
    let mut changes = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (old, cached_icon, handle) in snapshot {
        let pending = handle.as_ref().is_some_and(moves::deleting);
        let signature = previous.remove(&old).filter(|(_, lost)| lost.is_none_or(|t| t.elapsed().as_secs() < 20));
        let path = handle.as_ref().and_then(|f| relocated(&f.file, &old))
            .or_else(|| signature.as_ref().and_then(|(sig, _)| candidates.resolve(&old, sig, pending)))
            .unwrap_or_else(|| if handle.is_none() { long_path(&old) } else { old.clone() });
        if path != old { changes.push((old.clone(), path.clone())); }
        if !seen.insert(path.to_lowercase()) { continue; }
        let current = track(&path);
        // Atomic saves can preserve both length and timestamp while replacing the file.
        let unchanged = handle.as_ref().zip(current.as_ref()).is_some_and(|(a, b)|
            a.id == b.id && a.modified == b.modified && a.size == b.size);
        if let Some(file) = current {
            let sig = if unchanged { signature.map(|(sig, _)| sig) } else { moves::signature(&path, &file) };
            if let Some(sig) = sig { signatures.insert(path.clone(), (sig, None)); }
            if path == old && handle.is_some() && !unchanged {
                changes.push((old.clone(), path.clone()));
            }
            tracked.insert(path.clone(), file);
        } else if let Some((sig, lost)) = signature {
            signatures.insert(old.clone(), (sig, Some(lost.unwrap_or_else(std::time::Instant::now))));
        }
        let (name, folder) = name_and_folder(&path);
        let (exists, size) = match fs::metadata(&path) {
            Ok(_) if pending && path == old && !tracked.contains_key(&path) => (false, None),
            Ok(meta) => (true, meta.is_file().then_some(meta.len())),
            Err(_) => (false, None),
        };
        let icon = if !exists {
            updated_icons.push((path.to_lowercase(), None));
            None
        } else if unchanged && path == old && let Some(cached) = cached_icon {
            Some(cached)
        } else {
            let loaded = file_icon_in_com(&path, ICON_PX);
            updated_icons.push((path.to_lowercase(), loaded.clone()));
            loaded
        };
        items.push(ShelfItem { path, name, folder, size, exists, icon });
    }

    {
        let mut st = inner.lock().unwrap();
        if st.turn != turn { return; }
        st.tracked = tracked;
        st.signatures = signatures;
        st.missing = items.iter().filter(|item| !item.exists).map(|item| item.path.clone()).collect();
        if st.paths.iter().ne(items.iter().map(|item| &item.path)) {
            st.paths = items.iter().map(|item| item.path.clone()).collect();
            st.turn += 1;
            st.dirty = true;
        }
        let keep: std::collections::HashSet<String> =
            st.paths.iter().map(|p| p.to_lowercase()).collect();
        for (k, v) in updated_icons {
            if keep.contains(&k) {
                st.icons.insert(k, v);
            }
        }
        st.icons.retain(|k, _| keep.contains(k));
    }
    emit(Event::Shelf(items, changes));
}

impl Drop for Shelf {
    fn drop(&mut self) {
        flush_save(&self.inner, &self.save_cv, &self.store, &self.emit, true);
    }
}

fn flush_save(inner: &Mutex<Inner>, save_cv: &Condvar, store: &Path, emit: &Emit, closing: bool) {
    loop {
        let mut st = inner.lock().unwrap();
        while st.saving {
            st = save_cv.wait(st).unwrap();
        }
        if !st.dirty && (st.writable || closing) { return; }
        st.saving = true;
        let retry_read = !st.writable;
        drop(st);
        let result = (|| -> io::Result<u64> {
            if retry_read {
                let (mut old, alternate) = match read_shelf(store, &**emit) {
                    Ok(paths) => (unique_paths(&paths), None),
                    Err(e) => {
                        let st = inner.lock().unwrap();
                        if !st.dirty || st.paths.is_empty() { return Ok(st.turn); }
                        if !closing && st.retry_until.is_some_and(|end| std::time::Instant::now() < end) {
                            return Err(e);
                        }
                        drop(st);
                        (vec![], Some(crate::files::separate_store(store, emit)?))
                    }
                };
                let mut st = inner.lock().unwrap();
                merge_paths(&mut old, &st.paths);
                old.truncate(MAX_ITEMS);
                st.paths = old;
                st.alternate = alternate;
                st.writable = true;
                st.turn += 1;
            }
            let st = inner.lock().unwrap();
            if !st.dirty { return Ok(st.turn); }
            let (paths, turn, alt) = (st.paths.clone(), st.turn, st.alternate.clone());
            drop(st);
            let bytes = serde_json::to_vec(&paths).map_err(io::Error::other)?;
            crate::files::write_atomic(alt.as_deref().unwrap_or(store), &bytes)?;
            Ok(turn)
        })();
        let mut st = inner.lock().unwrap();
        if retry_read && st.writable && !closing {
            drop(st);
            sync_items(inner, emit);
            st = inner.lock().unwrap();
        }
        st.saving = false;
        save_cv.notify_all();
        match result {
            Ok(turn) => {
                st.notified_error = false;
                st.dirty = st.turn != turn;
                if !st.dirty { return; }
            }
            Err(_) => {
                let notify = !std::mem::replace(&mut st.notified_error, true);
                drop(st);
                if notify { emit(Event::Say(t!("Không lưu được Kệ file, sẽ thử lại", "File shelf save failed. Retrying").into())); }
                return;
            }
        }
    }
}

/// Mở thư mục chứa file trong Explorer và chọn sẵn file đó. File không còn thì mở thư mục cha nếu còn.
pub fn reveal(path: &str) -> io::Result<()> {
    let _com = ComGuard::init();
    let wide = encode_wide_nul(path);
    let mut pidl = std::ptr::null_mut();
    // SAFETY: `wide` kết thúc bằng NUL, `pidl` được giải phóng bằng `ILFree` ngay sau lời gọi.
    let parsed = unsafe { SHParseDisplayName(PCWSTR(wide.as_ptr()), None, &mut pidl, 0, None) };
    if parsed.is_ok() && !pidl.is_null() {
        // SAFETY: `pidl` là PIDL đầy đủ hợp lệ do `SHParseDisplayName` cấp phát.
        let opened = unsafe { SHOpenFolderAndSelectItems(pidl, None, 0) };
        // SAFETY: Giải phóng đúng con trỏ do `SHParseDisplayName` cấp.
        unsafe { ILFree(Some(pidl)) };
        if opened.is_ok() {
            return Ok(());
        }
    }
    if let Some(parent) = Path::new(path).parent()
        && parent.is_dir()
    {
        let dir = HSTRING::from(parent);
        // SAFETY: Các chuỗi sống hết lời gọi `ShellExecuteW`.
        let r = unsafe { ShellExecuteW(None, w!("open"), &dir, PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL) };
        if r.0 as usize > 32 {
            return Ok(());
        }
    }
    Err(io::Error::new(io::ErrorKind::NotFound, t!("không tìm thấy thư mục chứa file", "Parent folder missing")))
}

/// Lấy icon thật của một file hoặc thư mục đang tồn tại trên đĩa.
pub fn file_icon(path: &str, px: u32) -> Option<Pic> {
    let _com = ComGuard::init();
    file_icon_in_com(path, px)
}

/// Lấy icon thật của Windows cho loại file theo đuôi (ví dụ `".pdf"`, `".jpg"`) hoặc thư mục (`"__dir__"`),
/// không cần file thật tồn tại trên ổ đĩa.
pub fn type_icon(key: &str) -> Option<Pic> {
    let _com = ComGuard::init();
    type_icon_in_com(key)
}

/// Lấy hàng loạt icon loại file/thư mục trong cùng một phiên COM.
pub fn load_type_icons(keys: &[String]) -> HashMap<String, Pic> {
    let _com = ComGuard::init();
    let mut out = HashMap::with_capacity(keys.len());
    for k in keys {
        if let Some(p) = type_icon_in_com(k) {
            out.insert(k.clone(), p);
        }
    }
    out
}

fn type_icon_in_com(key: &str) -> Option<Pic> {
    let (sample, attrs) = if key == pilune_core::sort::ICON_DIR {
        ("folder".to_string(), FILE_ATTRIBUTE_DIRECTORY)
    } else if key.starts_with('.') && key.len() > 1 {
        (format!("a{key}"), FILE_ATTRIBUTE_NORMAL)
    } else {
        ("file".to_string(), FILE_ATTRIBUTE_NORMAL)
    };
    let wide = encode_wide_nul(&sample);
    let mut sfi = SHFILEINFOW::default();
    // SAFETY: `wide` kết thúc bằng NUL, `sfi` hợp lệ; cờ `SHGFI_USEFILEATTRIBUTES` không chạm đĩa, `hIcon` được huỷ ngay sau khi sao chép.
    let got = unsafe {
        SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            attrs,
            Some(&mut sfi),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON | SHGFI_USEFILEATTRIBUTES,
        )
    };
    if got != 0 && !sfi.hIcon.0.is_null() {
        let pic = from_hicon(sfi.hIcon.0 as isize);
        // SAFETY: `SHGFI_ICON` giao quyền huỷ `hIcon` cho người gọi.
        unsafe {
            let _ = DestroyIcon(sfi.hIcon);
        }
        return pic;
    }
    None
}

fn file_icon_in_com(path: &str, px: u32) -> Option<Pic> {
    if path.is_empty() || px == 0 || !Path::new(path).exists() {
        return None;
    }
    let wide = encode_wide_nul(path);
    // SAFETY: COM STA đã khởi tạo trên luồng hiện tại; `wide` kết thúc bằng NUL.
    if let Ok(factory) = unsafe { SHCreateItemFromParsingName::<_, _, IShellItemImageFactory>(PCWSTR(wide.as_ptr()), None) } {
        let size = SIZE { cx: px as i32, cy: px as i32 };
        // SAFETY: `factory` hợp lệ trên luồng hiện tại; HBITMAP trả về được dọn bởi `OwnedBitmap`.
        let hbm = unsafe {
            factory
                .GetImage(size, SIIGBF_ICONONLY)
                .or_else(|_| factory.GetImage(size, SIIGBF_RESIZETOFIT))
        };
        if let Ok(hbm) = hbm {
            let owned = OwnedBitmap(hbm);
            if let Some(pic) = from_hbitmap(owned.0) {
                return Some(pic);
            }
        }
    }

    let mut sfi = SHFILEINFOW::default();
    // SAFETY: `wide` kết thúc bằng NUL, `sfi` hợp lệ; nếu có `hIcon` thì huỷ ngay sau khi sao chép sang `Pic`.
    let got = unsafe {
        SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut sfi),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        )
    };
    if got != 0 && !sfi.hIcon.0.is_null() {
        let pic = from_hicon(sfi.hIcon.0 as isize);
        // SAFETY: `SHGFI_ICON` giao quyền huỷ `hIcon` cho người gọi.
        unsafe {
            let _ = DestroyIcon(sfi.hIcon);
        }
        return pic;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use pilune_core::msg::Event;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::time::Duration;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new() -> Self {
            static ID: AtomicUsize = AtomicUsize::new(0);
            let p = PathBuf::from(long_path(std::env::temp_dir().to_str().unwrap())).join(format!(
                "pilune-shelf-{}-{}",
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

    fn recv_shelf(rx: &mpsc::Receiver<Event>) -> Vec<ShelfItem> {
        let ev = rx.recv_timeout(Duration::from_secs(5)).expect("chờ Event::Shelf");
        match ev {
            Event::Shelf(items, _) => items,
            other => panic!("tin bất ngờ: {other:?}"),
        }
    }

    #[test]
    fn short_names_are_previewed_and_followed_by_their_long_name() {
        use windows::Win32::Storage::FileSystem::GetShortPathNameW;
        let dir = TempDir::new();
        let file = dir.0.join("a long file name.txt");
        fs::write(&file, "hello").unwrap();
        let long = file.to_str().unwrap().to_owned();
        let mut buf = [0; 1024];
        // SAFETY: The path ends with NUL and the buffer outlives the call.
        let n = unsafe { GetShortPathNameW(PCWSTR(encode_wide_nul(&long).as_ptr()), Some(&mut buf)) } as usize;
        let short = String::from_utf16_lossy(&buf[..n]);
        // Short names can be turned off for a drive.
        if !short.contains('~') { return; }
        assert!(matches!(preview(&short), Some(Preview::Text(text)) if text == "hello"));
        let worker = Worker::start();
        let (tx, rx) = mpsc::channel();
        let shelf = Shelf::start(&worker, dir.0.join("shelf.json"), Arc::new(move |ev| { let _ = tx.send(ev); }));
        recv_shelf(&rx);
        shelf.add(vec![short]);
        assert_eq!(recv_shelf(&rx)[0].path, long);
        let moved = dir.0.join("renamed.txt");
        fs::rename(&file, &moved).unwrap();
        shelf.refresh();
        assert_eq!(recv_shelf(&rx)[0].path, moved.to_str().unwrap());
    }

    #[test]
    fn shelf_persists_loads_icons_detects_missing_and_clears() {
        let dir = TempDir::new();
        let store = dir.0.join("shelf.json");
        let file_a = dir.0.join("document.txt");
        fs::write(&file_a, b"xin chao pilune").unwrap();
        let missing = dir.0.join("deleted.pdf");
        let path_a = file_a.to_string_lossy().into_owned();
        let path_missing = missing.to_string_lossy().into_owned();

        let worker = Worker::start();
        let (tx, rx) = mpsc::channel();
        let emit: Emit = Arc::new(move |ev| {
            let _ = tx.send(ev);
        });

        let shelf = Shelf::start(&worker, store.clone(), emit.clone());
        assert!(recv_shelf(&rx).is_empty());

        shelf.add(vec![path_a.clone(), path_missing.clone()]);
        let items = recv_shelf(&rx);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].name, "document.txt");
        assert!(items[0].exists);
        assert_eq!(items[0].size, Some(15));
        assert!(items[0].icon.is_some(), "file thật phải lấy được icon");
        assert_eq!(items[1].name, "deleted.pdf");
        assert!(!items[1].exists);
        assert_eq!(items[1].size, None);

        // Xoá file A trên đĩa rồi refresh -> dòng chuyển sang không còn.
        fs::remove_file(&file_a).unwrap();
        shelf.refresh();
        let refreshed = recv_shelf(&rx);
        assert!(!refreshed[0].exists);
        assert_eq!(refreshed[0].size, None);

        // Khởi tạo lại Shelf từ cùng file shelf.json -> khôi phục đủ danh sách đường dẫn.
        let shelf2 = Shelf::start(&worker, store.clone(), emit);
        let loaded = recv_shelf(&rx);
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].path, path_a);

        // Bỏ 1 mục rồi bỏ hết.
        shelf2.remove(path_a);
        let after_rem = recv_shelf(&rx);
        assert_eq!(after_rem.len(), 1);
        assert_eq!(after_rem[0].path, path_missing);

        shelf2.clear();
        assert!(recv_shelf(&rx).is_empty());
        // Ổ đĩa được ghi ở luồng nền, theo thứ tự hàng đợi.
        let (done, wait) = mpsc::channel();
        worker.run(move || _ = done.send(()));
        wait.recv_timeout(Duration::from_secs(5)).unwrap();
        let saved: Vec<String> = serde_json::from_slice(&fs::read(&store).unwrap()).unwrap();
        assert!(saved.is_empty());
    }

    #[test]
    fn shelf_tracks_live_move_even_when_old_name_is_reused() {
        let dir = TempDir::new();
        let store = dir.0.join("shelf.json");
        let src = dir.0.join("old.txt");
        let dest = dir.0.join("moved").join("mới.txt");
        fs::create_dir(dest.parent().unwrap()).unwrap();
        fs::write(&src, "original").unwrap();
        let worker = Worker::start();
        let (tx, rx) = mpsc::channel();
        let mut shelf = Shelf::start(&worker, store.clone(), Arc::new(move |e| { let _ = tx.send(e); }));
        assert!(recv_shelf(&rx).is_empty());
        shelf.add(vec![src.to_str().unwrap().into()]);
        assert!(recv_shelf(&rx)[0].exists);
        shelf.show();
        assert!(recv_shelf(&rx)[0].exists);
        fs::rename(&src, &dest).unwrap();
        fs::write(&src, "replacement").unwrap();
        let moved = recv_shelf(&rx);
        assert_eq!(moved[0].path, dest.to_str().unwrap());
        assert_eq!(moved[0].size, Some(8));
        shelf.hide();
        drop(shelf);
        let saved: Vec<PathBuf> = serde_json::from_slice(&fs::read(store).unwrap()).unwrap();
        assert_eq!(saved, [dest]);
        assert_eq!(fs::read_to_string(src).unwrap(), "replacement");
    }

    #[test]
    fn shelf_rapid_preview_skips_superseded_and_closed_requests() {
        let dir = TempDir::new();
        let worker = Worker::start();
        let (tx, rx) = mpsc::channel();
        let mut shelf = Shelf::start(&worker, dir.0.join("shelf.json"), Arc::new(move |e| { let _ = tx.send(e); }));
        assert!(recv_shelf(&rx).is_empty());
        let file = dir.0.join("sample.txt");
        fs::write(&file, "latest").unwrap();
        for close in [false, true] {
            let (release, blocked) = mpsc::channel();
            worker.slow(move || { let _ = blocked.recv_timeout(Duration::from_secs(5)); });
            for id in 1..=50 { shelf.preview(id, file.to_string_lossy().into_owned()); }
            if close { shelf.cancel_preview(); }
            let (done, wait) = mpsc::channel();
            worker.slow(move || { let _ = done.send(()); });
            release.send(()).unwrap();
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
            if !close {
                assert!(matches!(rx.try_recv(), Ok(Event::FilePreview(50, Preview::Text(t))) if t == "latest"));
            }
            assert!(rx.try_recv().is_err());
        }
    }

    #[test]
    fn shelf_preview_renders_pdf_first_page() {
        let dir = TempDir::new();
        let path = dir.0.join("page.pdf");
        let mut pdf = String::from("%PDF-1.4\n");
        let mut offsets = String::new();
        for (i, obj) in [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 600] /Resources << >> >>",
        ].iter().enumerate() {
            offsets.push_str(&format!("{:010} 00000 n \n", pdf.len()));
            pdf.push_str(&format!("{} 0 obj\n{obj}\nendobj\n", i + 1));
        }
        let start = pdf.len();
        pdf.push_str(&format!("xref\n0 4\n0000000000 65535 f \n{offsets}trailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n"));
        fs::write(&path, pdf).unwrap();
        ensure_worker_com();
        let image = pdf_cover(path.to_str().unwrap()).expect("PDF page");
        assert_eq!((image.0.w, image.0.h), (384, 768));
    }

    #[test]
    #[ignore = "requires a Windows MP4 thumbnail handler and repository media"]
    fn shelf_preview_local_video() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap().join("docs").join("media").join("pilune.mp4");
        assert!(matches!(preview(path.to_str().unwrap()), Some(Preview::Video(Some(_)))));
    }

    #[test]
    fn shelf_preview_bounded_text_image_and_binary() {
        ensure_worker_com();
        let dir = TempDir::new();
        let file = dir.0.join("code.rs");
        fs::write(&file, "Việt Nam\n".repeat(2000)).unwrap();
        let Some(Preview::Text(s)) = preview(file.to_str().unwrap()) else { panic!("text") };
        assert_eq!(s.lines().count(), 80);
        assert!(s.starts_with("Việt Nam"));
        fs::write(&file, [0, 1, 2]).unwrap();
        assert!(preview(file.to_str().unwrap()).is_none());
        let image = dir.0.join("sample.png");
        let png = crate::icons::encode_png_wic(&pilune_core::data::Bitmap { w: 2, h: 1, px: vec![255; 8] }).unwrap();
        fs::write(&image, png).unwrap();
        assert!(matches!(preview(image.to_str().unwrap()), Some(Preview::Image(_))));
    }

    #[test]
    fn v37_shelf_backup() {
        let dir = TempDir::new();
        let store = dir.0.join("shelf.json");
        let alt = dir.0.join("shelf.new-1-2-3.json");
        fs::write(&store, br#"["a","b"]"#).unwrap();
        fs::write(&alt, br#"["B","c"]"#).unwrap();
        assert_eq!(read_shelf(&store, &|_| {}).unwrap(), ["B", "c", "a"]);
        assert!(!alt.exists());
        assert_eq!(read_shelf(&store, &|_| {}).unwrap(), ["B", "c", "a"]);
    }

    #[test]
    fn v37_refresh_unlocks_shelf() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = TempDir::new();
        let path = dir.0.join("shelf.json");
        let paths = vec![dir.0.join("a.txt")];
        fs::write(&path, serde_json::to_vec(&paths).unwrap()).unwrap();
        let lock = fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
        let worker = Worker::start();
        let (tx, rx) = mpsc::channel();
        let shelf = Shelf::start(&worker, path, Arc::new(move |e| { let _ = tx.send(e); }));
        assert!(recv_shelf(&rx).is_empty());
        drop(lock);
        shelf.refresh();
        assert_eq!(recv_shelf(&rx).len(), 1);
    }

    #[test]
    fn locked_shelf_at_start_is_not_overwritten() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = TempDir::new();
        let store = dir.0.join("shelf.json");
        let original = vec![dir.0.join("keep.txt").to_string_lossy().into_owned()];
        fs::write(&store, serde_json::to_vec(&original).unwrap()).unwrap();

        let lock = fs::OpenOptions::new().read(true).write(true).share_mode(0).open(&store).unwrap();
        let worker = Worker::start();
        let (tx, _rx) = mpsc::channel();
        let emit: Emit = Arc::new(move |ev| {
            let _ = tx.send(ev);
        });
        let shelf = Shelf::start(&worker, store.clone(), emit);
        drop(lock);
        shelf.add(vec![dir.0.join("new.txt").to_string_lossy().into_owned()]);
        drop(shelf);
        let (done, wait) = mpsc::channel();
        worker.run(move || _ = done.send(()));
        wait.recv_timeout(Duration::from_secs(5)).unwrap();

        let on_disk: Vec<String> = serde_json::from_slice(&fs::read(&store).unwrap()).unwrap();
        assert!(on_disk.contains(&original[0]) && on_disk.len() == 2);
    }

    #[test]
    fn shelf_drop_flushes_pending_save_while_worker_busy() {
        let dir = TempDir::new();
        let store = dir.0.join("shelf.json");
        let file_a = dir.0.join("just-added.txt");
        fs::write(&file_a, b"ok").unwrap();
        let path_a = file_a.to_string_lossy().into_owned();

        let worker = Worker::start();
        let (tx, _rx) = mpsc::channel();
        let emit: Emit = Arc::new(move |ev| {
            let _ = tx.send(ev);
        });
        let shelf = Shelf::start(&worker, store.clone(), emit);
        let (started_tx, started_rx) = mpsc::channel();
        worker.run(move || {
            let _ = started_tx.send(());
            std::thread::sleep(Duration::from_millis(400));
        });
        started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        shelf.add(vec![path_a.clone()]);
        drop(shelf);
        let saved: Vec<String> = serde_json::from_slice(&fs::read(&store).unwrap()).unwrap();
        assert_eq!(saved, vec![path_a]);
    }
}
