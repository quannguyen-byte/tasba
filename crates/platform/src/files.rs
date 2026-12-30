//! Cấu hình chuyển vùng, trạng thái và nhật ký riêng từng máy.
use pilune_core::{t, tf};
use pilune_core::{
    config::{self, Config, Edit},
    data::Saved,
    msg::{Emit, Event},
};
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::windows::{
    ffi::{OsStrExt, OsStringExt},
    fs::OpenOptionsExt,
    io::{AsRawHandle, FromRawHandle, OwnedHandle},
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::{
    Win32::{
        Foundation::{ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
        Storage::FileSystem::*,
        System::{
            Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree},
            IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
            Threading::{CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects},
        },
        UI::Shell::{
            Common::COMDLG_FILTERSPEC,
            FOLDERID_LocalAppData, FOLDERID_RoamingAppData, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM,
            FOS_OVERWRITEPROMPT, FOS_PATHMUSTEXIST, FileOpenDialog, FileSaveDialog, IFileOpenDialog,
            IFileSaveDialog, KF_FLAG_DEFAULT, SHGetKnownFolderPath, SIGDN_FILESYSPATH,
        },
    },
    core::{GUID, PCWSTR, w},
};

static UNIQUE_SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_stamp() -> (u128, u32, u64) {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    (ms, std::process::id(), UNIQUE_SEQ.fetch_add(1, Ordering::Relaxed))
}

fn wide_nul(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

/// Khoá ghi độc quyền cho một file kho dữ liệu (dùng chung giữa nhiều luồng và nhiều phiên Windows cùng hồ sơ).
pub(crate) struct FileLock(#[allow(dead_code)] File);

pub(crate) fn lock_store(path: &Path) -> io::Result<FileLock> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let lock_path = path.with_added_extension("lock");
    let file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(lock_path)?;
    let mut ov = OVERLAPPED::default();
    // SAFETY: `file` đang mở hợp lệ suốt lời gọi khoá; `ov` nằm trên stack tới khi `LockFileEx` trả về.
    unsafe {
        LockFileEx(
            HANDLE(file.as_raw_handle()),
            LOCKFILE_EXCLUSIVE_LOCK,
            None,
            u32::MAX,
            u32::MAX,
            &mut ov,
        )
        .map_err(|e| io::Error::other(format!("LockFileEx: {e}")))?;
    }
    Ok(FileLock(file))
}

/// Tạo mới file tạm độc quyền trong cùng thư mục, ghi đủ, `sync_all` rồi đổi tên nguyên tử sang `path`.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    replace(path, bytes, None)
}

/// Khoá theo file đích và ghi nguyên tử an toàn (dùng cho các file cấu hình phụ như `themes.toml`).
pub fn write_atomic_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let _lock = lock_store(path)?;
    write_atomic(path, bytes)
}

/// Di chuyển file hỏng sang tên sao lưu không ghi đè bất kỳ bản `.broken` nào đã có trước đó.
pub(crate) fn quarantine_unique(path: &Path) -> io::Result<PathBuf> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("data");
    let ext = path.extension().and_then(|s| s.to_str());
    let src_w = wide_nul(path);
    for attempt in 0..128 {
        let name = if attempt == 0 {
            match ext {
                Some(e) => format!("{stem}.broken.{e}"),
                None => format!("{stem}.broken"),
            }
        } else {
            let (ms, pid, seq) = unique_stamp();
            match ext {
                Some(e) => format!("{stem}.broken-{ms}-{pid}-{seq}.{e}"),
                None => format!("{stem}.broken-{ms}-{pid}-{seq}"),
            }
        };
        let dst = dir.join(name);
        let dst_w = wide_nul(&dst);
        // SAFETY: Hai chuỗi UTF-16 kết thúc NUL sống hết lời gọi; cờ 0 cấm ghi đè file đích có sẵn.
        match unsafe { MoveFileExW(PCWSTR(src_w.as_ptr()), PCWSTR(dst_w.as_ptr()), MOVE_FILE_FLAGS(0)) } {
            Ok(()) => return Ok(dst),
            Err(e)
                if e.code() == ERROR_ALREADY_EXISTS.to_hresult()
                    || e.code() == ERROR_FILE_EXISTS.to_hresult() =>
            {
                continue;
            }
            Err(e) => return Err(io::Error::other(format!("MoveFileExW: {e}"))),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, t!("Không tạo được tên sao lưu file hỏng duy nhất", "No unique backup name for damaged file")))
}

fn create_unique_backup(dir: &Path, stem: &str, ext: &str, try_base_first: bool) -> io::Result<(PathBuf, File)> {
    let start = usize::from(!try_base_first);
    for attempt in start..129 {
        let name = if attempt == 0 {
            format!("{stem}.{ext}")
        } else {
            let (ms, pid, seq) = unique_stamp();
            format!("{stem}-{ms}-{pid}-{seq}.{ext}")
        };
        let candidate = dir.join(name);
        match File::create_new(&candidate) {
            Ok(f) => return Ok((candidate, f)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, t!("Không tạo được tên file sao lưu duy nhất", "No unique backup name")))
}

fn file_identity(path: &Path) -> Option<(u32, u32, u32)> {
    let f = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES.0)
        .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0)
        .open(path)
        .ok()?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: Handle còn mở hợp lệ và `info` đúng kích thước cấu trúc đầu ra.
    unsafe { GetFileInformationByHandle(HANDLE(f.as_raw_handle()), &mut info) }.ok()?;
    Some((info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow))
}

fn same_file_id(a: &Path, b: &Path) -> bool {
    matches!((file_identity(a), file_identity(b)), (Some(x), Some(y)) if x == y)
}

/// Tên thư mục dữ liệu của Pilune, bản gốc mà Tasba dựa trên.
const OLD_NAME: &str = "Pilune";

/// Lần chạy đầu sau khi đổi tên: chép dữ liệu của Pilune sang thư mục của Tasba, và nhận luôn việc chạy cùng Windows.
/// Gọi khi đã giữ khoá canh chừng, tức là Pilune không còn chạy và không còn ghi vào các file này.
pub(crate) fn adopt_old_data() {
    let mut copied = false;
    for id in [&FOLDERID_RoamingAppData, &FOLDERID_LocalAppData] {
        let new = folder(id);
        copied |= copy_once(&new.with_file_name(OLD_NAME), &new).unwrap_or(false);
    }
    if copied {
        let _ = crate::autostart::adopt_old();
    }
}

/// Chép vào thư mục tạm rồi mới đổi tên, nên không bao giờ có bản chép dở. Đã có thư mục mới thì không đụng tới.
/// Thư mục cũ chỉ bị đọc.
fn copy_once(old: &Path, new: &Path) -> io::Result<bool> {
    // Chỉ xoá được khi trống, có file bên trong thì Windows từ chối.
    let _ = fs::remove_dir(new);
    if new.exists() || !old.is_dir() {
        return Ok(false);
    }
    let part = new.with_extension(format!("copy-{}", std::process::id()));
    let done = copy_tree(old, &part, true).and_then(|()| fs::rename(&part, new));
    if done.is_err() {
        let _ = fs::remove_dir_all(&part);
    }
    done.map(|()| true)
}

fn copy_tree(from: &Path, to: &Path, top: bool) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name();
        let text = name.to_string_lossy();
        // Bộ cài đã tải là của Pilune. Khoá và nhật ký là của lần chạy cũ.
        if top && (text == "updates" || text.ends_with(".lock") || text.starts_with("pilune.log")) {
            continue;
        }
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_tree(&entry.path(), &to.join(&name), false)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), to.join(&name))?;
        }
    }
    Ok(())
}

#[test]
fn old_data_is_copied_once_and_left_alone() {
    let root = std::env::temp_dir().join(format!("tasba-adopt-{}", std::process::id()));
    let (old, new) = (root.join("Pilune"), root.join("Tasba"));
    assert!(!copy_once(&old, &new).unwrap(), "không có gì để chép");
    fs::create_dir_all(&new).unwrap();
    fs::create_dir_all(old.join("wallpapers")).unwrap();
    fs::create_dir_all(old.join("updates")).unwrap();
    for (file, text) in [
        ("pinned-clips.bin", "ghim"), ("state.json", "cu"), ("wallpapers/a.jpg", "anh"),
        ("updates/Pilune-Setup.exe", "x"), ("pinned-clips.bin.lock", ""), ("pilune.log", "x"),
    ] {
        fs::write(old.join(file), text).unwrap();
    }
    assert!(copy_once(&old, &new).unwrap());
    assert_eq!(fs::read_to_string(new.join("pinned-clips.bin")).unwrap(), "ghim");
    assert_eq!(fs::read_to_string(new.join("wallpapers/a.jpg")).unwrap(), "anh");
    for gone in ["updates", "pinned-clips.bin.lock", "pilune.log"] {
        assert!(!new.join(gone).exists(), "{gone}");
        assert!(old.join(gone).exists(), "{gone}");
    }
    fs::write(new.join("state.json"), "moi").unwrap();
    assert!(!copy_once(&old, &new).unwrap(), "dữ liệu mới hơn không bị ghi đè");
    assert_eq!(fs::read_to_string(new.join("state.json")).unwrap(), "moi");
    assert_eq!(fs::read_to_string(old.join("state.json")).unwrap(), "cu");
    assert_eq!(fs::read_dir(&root).unwrap().count(), 2, "không còn thư mục tạm");
    fs::remove_dir_all(&root).unwrap();
}

fn folder(id: &GUID) -> PathBuf {
    // SAFETY: Shell cấp chuỗi kết thúc NUL, sao chép trước khi giải phóng.
    unsafe {
        let ptr = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None)
            .expect("Không tìm thấy thư mục dữ liệu");
        let path = OsString::from_wide(ptr.as_wide());
        CoTaskMemFree(Some(ptr.0.cast()));
        PathBuf::from(path).join("Tasba")
    }
}

/// Thư mục riêng của từng người dùng. Thư mục con đứng trước thư mục cha.
const USER_FOLDERS: [&str; 3] = ["LOCALAPPDATA", "APPDATA", "USERPROFILE"];

/// Mã của app không có AppUserModelID là đường dẫn exe viết thường. Trong file, phần đầu được thay bằng tên biến
/// để không ghi tên người dùng và chép sang máy khác vẫn chạy.
fn portable(id: &str) -> String {
    USER_FOLDERS
        .iter()
        .find_map(|name| {
            let folder = std::env::var(name).ok()?.to_lowercase();
            let rest = id.strip_prefix(&folder)?;
            rest.starts_with('\\').then(|| format!("%{name}%{rest}"))
        })
        .unwrap_or_else(|| id.into())
}

fn local(id: &str) -> String {
    USER_FOLDERS
        .iter()
        .find_map(|name| {
            let rest = id.strip_prefix(&format!("%{name}%"))?;
            Some(std::env::var(name).ok()?.to_lowercase() + rest)
        })
        .unwrap_or_else(|| id.into())
}

fn parse(text: &str) -> Result<Config, String> {
    let mut config = config::parse(text)?;
    for id in config
        .apps
        .pinned
        .iter_mut()
        .chain(&mut config.start.pinned)
        .flatten()
        .chain(&mut config.apps.order)
        .chain(&mut config.apps.hidden)
    {
        *id = local(id);
    }
    for id in &mut config.start.hidden {
        *id = local(id);
    }
    if !config.apps.icons.is_empty() {
        config.apps.icons = config
            .apps
            .icons
            .into_iter()
            .map(|(k, v)| (local(&k), v))
            .collect();
    }
    Ok(config)
}

struct Shared {
    path: PathBuf,
    local: PathBuf,
    current: Mutex<Config>,
    log_lock: Mutex<()>,
    emit: Emit,
}

#[derive(Default)]
struct ConfigQueue {
    pending: Vec<Edit>,
    writer: Option<JoinHandle<()>>,
}

pub struct Files {
    data: Arc<Shared>,
    config_created: bool,
    stop: Arc<OwnedHandle>,
    watcher: Option<JoinHandle<()>>,
    writer: Option<JoinHandle<()>>,
    edits: Arc<Mutex<ConfigQueue>>,
    tx: Option<mpsc::Sender<Saved>>,
}

impl Files {
    pub fn local_dir() -> PathBuf {
        folder(&FOLDERID_LocalAppData)
    }

    pub(crate) fn config_dir() -> PathBuf {
        folder(&FOLDERID_RoamingAppData)
    }

    pub fn open(emit: Emit) -> (Self, Config, Saved) {
        Self::open_in(
            emit,
            folder(&FOLDERID_RoamingAppData),
            Self::local_dir(),
        )
    }

    fn open_in(emit: Emit, roaming: PathBuf, local: PathBuf) -> (Self, Config, Saved) {
        let _ = fs::create_dir_all(&local);
        let path = roaming.join("config.toml");
        let _ = fs::create_dir_all(&roaming);
        let config_created = if let Ok(mut file) = File::create_new(&path) {
            file.write_all(config::DEFAULT.as_bytes()).is_ok()
        } else {
            false
        };
        let data = Arc::new(Shared {
            path,
            local,
            current: Mutex::default(),
            log_lock: Mutex::new(()),
            emit,
        });
        let state = data.local.join("state.json");
        let loaded = read_state(&state, &*data.emit);
        let state_writable = loaded.is_ok();
        let saved = loaded.unwrap_or_default();
        let (tx, rx) = mpsc::channel();
        let out = data.clone();
        let initial = saved.clone();
        let writer = thread::Builder::new().name("write-state".into()).spawn(move || {
            write_state(out, state, initial, state_writable, rx)
        }).expect("Không tạo được luồng ghi-trang-thai");
        let stop = Arc::new(signal().expect("Không tạo được tín hiệu dừng"));
        let end = stop.clone();
        let input = data.clone();
        let (started, ready) = mpsc::channel();
        let watcher = thread::Builder::new().name("config-change".into()).spawn(move || {
            if let Err(e) = watch(&input, &roaming, &end, started) {
                input.log("config", &e.to_string());
            }
        }).expect("Không tạo được luồng doi-cau-hinh");
        // Đọc lần đầu sau khi Windows đã bắt đầu theo dõi, kể cả khi vừa mở đã lưu.
        let _ = ready.recv();
        data.reload(false);
        let config = data.current.lock().unwrap().clone();
        (
            Self {
                data,
                config_created,
                stop,
                watcher: Some(watcher),
                writer: Some(writer),
                edits: Arc::default(),
                tx: Some(tx),
            },
            config,
            saved,
        )
    }

    /// `true` khi lần mở này vừa tạo mới file `config.toml` (lần chạy đầu).
    pub fn config_created(&self) -> bool {
        self.config_created
    }

    pub fn config_path(&self) -> &Path {
        &self.data.path
    }
    /// `%LOCALAPPDATA%\Pilune`.
    pub fn local(&self) -> &Path {
        &self.data.local
    }
    pub fn save(&self, s: &Saved) {
        let _ = self.tx.as_ref().unwrap().send(s.clone());
    }
    pub fn log(&self, source: &str, error: &str) {
        self.data.log(source, error);
    }

    /// Như [`Self::log`], dùng được từ luồng khác.
    pub fn logger(&self) -> impl Fn(&str, &str) + Send + 'static {
        let data = self.data.clone();
        move |source, error| data.log(source, error)
    }

    pub fn edit(&self, e: &Edit) {
        let mut queue = self.edits.lock().unwrap();
        // Mỗi lệnh chỉ sửa một phần cấu hình. Giữ lệnh mới nhất cho từng khoá.
        // Không gộp hai lần sửa nằm hai bên mốc đặt lại hoặc hoàn tác.
        let boundary = queue.pending.iter().rposition(|item| matches!(item, Edit::Page(..) | Edit::Change(..))).map_or(0, |i| i + 1);
        let mut index = 0;
        queue.pending.retain(|prev| {
            index += 1;
            if index <= boundary {
                return true;
            }
            match (prev, e) {
                (Edit::Put(a, b, _), Edit::Put(c, d, _)) => (a, b) != (c, d),
                (Edit::AppIcon(a, _), Edit::AppIcon(b, _)) => a != b,
                _ => std::mem::discriminant(prev) != std::mem::discriminant(e),
            }
        });
        queue.pending.push(e.clone());
        if queue.writer.is_some() {
            return;
        }
        let edits = self.edits.clone();
        let output = self.data.clone();
        queue.writer = Some(thread::Builder::new().name("write-config".into()).spawn(move || {
            let mut changed = false;
            loop {
                let mut queue = edits.lock().unwrap();
                if queue.pending.is_empty() {
                    if changed {
                        drop(queue);
                        output.tell();
                        changed = false;
                        continue;
                    }
                    // Hạ cờ dưới cùng khoá với bên thêm lệnh để không bỏ sót lần sửa cuối.
                    queue.writer = None;
                    return;
                }
                let batch = std::mem::take(&mut queue.pending);
                drop(queue);
                for edit in batch {
                    match output.edit(|_| edit.clone()) {
                        Some(new) => changed |= new,
                        None => (output.emit)(Event::Say(t!("Không lưu được cấu hình", "Could not save settings").into())),
                    }
                }
            }
        }).expect("Không tạo được luồng ghi-cau-hinh"));
    }

    pub(crate) fn editor(&self) -> impl FnOnce(&dyn Fn(&Config) -> Edit) -> bool + Send + 'static {
        let data = self.data.clone();
        move |make_edit| match data.edit(make_edit) {
            Some(changed) => {
                if changed {
                    data.tell();
                }
                true
            }
            None => false,
        }
    }

    /// Xuất cấu hình hiện tại ra file `.pilune` tại `dest`, bỏ thông tin riêng của máy.
    pub fn export_to(&self, dest: &Path) -> Result<config::ExportReport, String> {
        self.data.export_to(dest)
    }

    /// Nhập cấu hình từ file `.pilune` tại `src`: kiểm tra, sao lưu bản cũ và áp dụng ngay.
    pub fn import_from(&self, src: &Path) -> Result<Config, String> {
        self.data.import_from(src)
    }

    /// Trả bộ thực thi xuất cấu hình dùng được trên luồng nền (không khoá giao diện).
    pub fn exporter(&self) -> impl FnOnce(&Path) -> Result<config::ExportReport, String> + Send + 'static {
        let data = self.data.clone();
        move |dest| data.export_to(dest)
    }

    /// Trả bộ thực thi nhập cấu hình dùng được trên luồng nền (không khoá giao diện).
    pub fn resetter(&self) -> impl FnOnce() -> Result<Config,String> + Send + 'static {
        let data=self.data.clone();
        move || data.apply_text(config::DEFAULT.to_owned(),None)
    }

    pub fn importer(&self) -> impl FnOnce(&Path) -> Result<Config, String> + Send + 'static {
        let data = self.data.clone();
        move |src| data.import_from(src)
    }
}

/// Cửa sổ chủ ẩn cùng luồng giữ hộp thoại hệ thống trên các khung luôn nổi.
/// Không mượn cửa sổ giao diện vì nó có thể biến mất khi mất tiêu điểm.
pub(crate) fn with_dialog_owner<T>(show: impl FnOnce(Option<windows::Win32::Foundation::HWND>) -> T) -> T {
    use windows::Win32::UI::WindowsAndMessaging::*;
    // SAFETY: Lớp STATIC của hệ thống. Tạo và huỷ cửa sổ trên cùng luồng gọi Show.
    unsafe {
        let owner = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW, w!("STATIC"), w!("Tasba"), WS_POPUP,
            0, 0, 0, 0, None, None, None, None,
        ).ok();
        let result = show(owner);
        if let Some(hwnd) = owner {
            let _ = DestroyWindow(hwnd);
        }
        result
    }
}

/// Mở hộp thoại lưu file `.pilune` của Windows. Chạy ngoài luồng giao diện.
pub fn pick_export_file() -> Option<PathBuf> {
    let _com = crate::icons::ComGuard::init();
    // SAFETY: COM STA đã khởi tạo; chuỗi bộ lọc sống suốt lời gọi SetFileTypes và Show; PWSTR giải phóng bằng CoTaskMemFree.
    unsafe {
        let dialog: IFileSaveDialog =
            CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let _ = dialog.SetTitle(t!(w!("Xuất cấu hình Tasba"), w!("Export Tasba settings")));
        if let Ok(opts) = dialog.GetOptions() {
            let _ = dialog.SetOptions(opts | FOS_OVERWRITEPROMPT | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST);
        }
        let specs = [COMDLG_FILTERSPEC {
            pszName: t!(w!("Cấu hình Tasba (*.pilune)"), w!("Tasba settings (*.pilune)")),
            pszSpec: w!("*.pilune"),
        }];
        let _ = dialog.SetFileTypes(&specs);
        let _ = dialog.SetDefaultExtension(w!("pilune"));
        let _ = dialog.SetFileName(w!("tasba.pilune"));
        with_dialog_owner(|owner| dialog.Show(owner)).ok()?;
        let item = dialog.GetResult().ok()?;
        let raw = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = raw.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(raw.0.cast()));
        path
    }
}

/// Mở hộp thoại chọn file `.pilune` để nhập cấu hình. Chạy ngoài luồng giao diện.
pub fn pick_import_file() -> Option<PathBuf> {
    let _com = crate::icons::ComGuard::init();
    // SAFETY: COM STA đã khởi tạo; chuỗi bộ lọc sống suốt lời gọi SetFileTypes và Show; PWSTR giải phóng bằng CoTaskMemFree.
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let _ = dialog.SetTitle(t!(w!("Nhập cấu hình Tasba"), w!("Import Tasba settings")));
        if let Ok(opts) = dialog.GetOptions() {
            let _ = dialog.SetOptions(opts | FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM);
        }
        let specs = [COMDLG_FILTERSPEC {
            pszName: t!(w!("Cấu hình Tasba (*.pilune)"), w!("Tasba settings (*.pilune)")),
            pszSpec: w!("*.pilune"),
        }];
        let _ = dialog.SetFileTypes(&specs);
        with_dialog_owner(|owner| dialog.Show(owner)).ok()?;
        let item = dialog.GetResult().ok()?;
        let raw = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = raw.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(raw.0.cast()));
        path
    }
}

impl Shared {
    /// Báo cho app cấu hình đang dùng.
    fn tell(&self) {
        let current = self.current.lock().unwrap().clone();
        (self.emit)(Event::Config(Box::new(current)));
    }

    /// Ghi một thay đổi. `None` là không ghi được, `Some(true)` là cấu hình đang dùng đã khác.
    fn edit(&self, make_edit: impl FnOnce(&Config) -> Edit) -> Option<bool> {
        let mut current = self.current.lock().unwrap();
        let path = &self.path;
        let _lock = match lock_store(path) {
            Ok(l) => l,
            Err(err) => {
                self.log("config", &err.to_string());
                return None;
            }
        };
        let Ok(src) = fs::read_to_string(path) else {
            return None;
        };
        // edit giữ cả khoá lạ, nên phải kiểm tra ngữ nghĩa trước khi ghi.
        if src.trim().is_empty() {
            return None;
        }
        let Ok(old) = parse(&src) else { return None };
        let edit = make_edit(&old);
        let e = &edit;
        let pins = match e {
            Edit::PinnedApps(ids) => Some(Edit::PinnedApps(ids.iter().map(|id| portable(id)).collect())),
            Edit::AppOrder(ids) => Some(Edit::AppOrder(ids.iter().map(|id| portable(id)).collect())),
            Edit::HiddenApps(ids) => Some(Edit::HiddenApps(ids.iter().map(|id| portable(id)).collect())),
            Edit::AppIcon(id, file) => Some(Edit::AppIcon(portable(id), file.clone())),
            Edit::StartPins(ids) => Some(Edit::StartPins(ids.iter().map(|id| portable(id)).collect())),
            Edit::StartHidden(ids) => Some(Edit::StartHidden(ids.iter().map(|id| portable(id)).collect())),
            _ => None,
        };
        let text = match config::edit(&src, pins.as_ref().unwrap_or(e)) {
            Ok(text) => text,
            Err(why) => {
                self.log("config", &why);
                return None;
            }
        };
        let Ok(new) = parse(&text) else {
            return None;
        };
        if text != src
            && let Err(err) = replace(path, text.as_bytes(), Some(&src))
        {
            self.log("config", &err.to_string());
            return None;
        }
        // Nếu người dùng vừa sửa mục khác, để luồng theo dõi gửi cả bản mới.
        let changed = old == *current && new != *current;
        if changed {
            *current = new;
        }
        Some(changed)
    }

    fn export_to(&self, dest: &Path) -> Result<config::ExportReport, String> {
        let _guard = self.current.lock().unwrap();
        let src = fs::read_to_string(&self.path).map_err(|e| tf!("Không đọc được file cấu hình: {e}", "Could not read settings: {e}"))?;
        let report = config::export_portable(&src)?;
        write_atomic(dest, report.toml.as_bytes()).map_err(|e| tf!("Không ghi được file xuất: {e}", "Could not export file: {e}"))?;
        Ok(report)
    }

    fn import_from(&self, src: &Path) -> Result<Config, String> {
        let text = fs::read_to_string(src).map_err(|e| tf!("Không đọc được file nhập: {e}", "Could not read import file: {e}"))?;
        if text.trim().is_empty() {
            return Err(t!("File cấu hình trống.", "Empty settings file").into());
        }
        self.apply_text(config::imported_chat_defaults(text)?,Some(src))
    }

    fn apply_text(&self,mut text:String,source:Option<&Path>)->Result<Config,String>{
        let mut current = self.current.lock().unwrap();
        let _lock = lock_store(&self.path)
            .map_err(|e| tf!("Không khoá được file cấu hình trước khi nhập: {e}", "Could not lock settings for import: {e}"))?;
        let previous = if self.path.exists() {
            Some(fs::read(&self.path)
                .map_err(|e| tf!("Không đọc được bản cấu hình cũ để sao lưu: {e}", "Could not read settings for backup: {e}"))?)
        } else { None };
        if source.is_none() {
            use config::Language;
            // An external edit may have reached disk before the watcher runs.
            let active = previous.as_deref()
                .and_then(|bytes| std::str::from_utf8(bytes).ok())
                .and_then(|input| parse(input).ok())
                .map_or(current.appearance.language, |cfg| cfg.appearance.language);
            let language = match active {
                Language::Vi => "vi",
                Language::En => "en",
                Language::Auto => "auto",
                Language::Other(i) => pilune_core::lang::LANGUAGES.get(i.saturating_sub(2) as usize).map_or("auto", |l| l.0),
            };
            text = config::edit(&text, &Edit::Put("appearance".into(), "language".into(), config::Value::Text(language.into())))?;
        }
        let cfg = parse(&text)?;
        if let Some(old_bytes) = previous {
            let dir = self.path.parent().unwrap_or_else(|| Path::new("."));
            let default_backup = dir.join("config.before-import.toml");
            let try_default = source.is_none_or(|src|!same_file_id(src, &default_backup));
            let (backup_path, mut backup_file) =
                create_unique_backup(dir, "config.before-import", "toml", try_default)
                    .map_err(|e| tf!("Không tạo được file sao lưu bản cũ: {e}", "Could not create backup: {e}"))?;
            let backup_res = (|| -> io::Result<()> {
                backup_file.write_all(&old_bytes)?;
                backup_file.sync_all()
            })();
            if let Err(e) = backup_res {
                drop(backup_file);
                let _ = fs::remove_file(&backup_path);
                return Err(tf!("Không ghi được bản sao lưu cấu hình cũ: {e}", "Could not back up settings: {e}"));
            }
        }
        replace(&self.path, text.as_bytes(), None)
            .map_err(|e| tf!("Không ghi được file cấu hình mới: {e}", "Could not save new settings: {e}"))?;
        *current = cfg.clone();
        drop(_lock);
        drop(current);
        (self.emit)(Event::Config(Box::new(cfg.clone())));
        Ok(cfg)
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        drop(self.tx.take());
        let config_writer = self.edits.lock().unwrap().writer.take();
        // SAFETY: tín hiệu còn sống đến khi luồng theo dõi kết thúc.
        unsafe {
            let _ = SetEvent(HANDLE(self.stop.as_raw_handle()));
        }
        for handle in [self.watcher.take(), self.writer.take(), config_writer]
            .into_iter()
            .flatten()
        {
            let _ = handle.join();
        }
    }
}

impl Shared {
    fn reload(&self, notify: bool) {
        let mut current = self.current.lock().unwrap();
        let text = match fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(e) => {
                drop(current);
                if !notify || e.kind() != io::ErrorKind::NotFound {
                    self.log("config", &e.to_string());
                }
                if !notify {
                    let event = if e.kind() == io::ErrorKind::InvalidData {
                        Event::ConfigError(t!("cần mã hoá UTF-8", "UTF-8 required").into())
                    } else {
                        Event::Say(tf!("Không đọc được cấu hình: {e}", "Could not read settings: {e}"))
                    };
                    (self.emit)(event);
                }
                return;
            }
        };
        // Trình soạn thảo có thể vừa cắt file về 0 byte và chưa ghi nội dung mới.
        if text.trim().is_empty() {
            drop(current);
            if !notify {
                (self.emit)(Event::ConfigError(t!("file trống", "empty file").into()));
            }
            return;
        }
        let event = match parse(&text) {
            Ok(cfg) if cfg != *current => {
                *current = cfg.clone();
                notify.then(|| Event::Config(Box::new(cfg)))
            }
            Ok(_) => None,
            Err(err) => {
                self.log("config", &err);
                Some(Event::ConfigError(err))
            }
        };
        drop(current);
        if let Some(e) = event {
            (self.emit)(e);
        }
    }

    fn log(&self, source: &str, error: &str) {
        let _guard = self.log_lock.lock().unwrap();
        let path = self.local.join("tasba.log");
        let line = format!("[{source}] {error}\n");
        if fs::metadata(&path).is_ok_and(|m| m.len() + line.len() as u64 > 1024 * 1024) {
            let _ = fs::rename(&path, self.local.join("tasba.log.1"));
        }
        if let Ok(mut f) = OpenOptions::new().append(true).create(true).open(path) {
            let _ = f.write_all(line.as_bytes());
        }
    }
}

fn replace(path: &Path, bytes: &[u8], expected: Option<&str>) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut created = None;
    for _ in 0..64 {
        let seq = UNIQUE_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = path.with_added_extension(format!("{}.{}.tmp", std::process::id(), seq));
        match File::create_new(&candidate) {
            Ok(file) => {
                created = Some((candidate, file));
                break;
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    let Some((tmp, mut file)) = created else {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, t!("Không tạo được file tạm duy nhất", "No unique temporary file name")));
    };
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        if let Some(src) = expected
            && fs::read_to_string(path)? != src
        {
            return Err(io::Error::other(t!("Cấu hình vừa thay đổi", "Settings just changed")));
        }
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

fn read_json<T: serde::de::DeserializeOwned + Default>(path: &Path, emit: &dyn Fn(Event)) -> io::Result<T> {
    match fs::read(path) {
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(value) => Ok(value),
            Err(_) => {
                let backup = quarantine_unique(path)?;
                let name = backup.file_name().unwrap_or_default().to_string_lossy();
                emit(Event::Say(tf!("Đã lưu dữ liệu hỏng vào {name}", "Damaged data saved as {name}")));
                Ok(T::default())
            }
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e),
    }
}

pub(crate) fn backups(path: &Path) -> Vec<PathBuf> {
    let Some(dir) = path.parent() else { return vec![] };
    let prefix = format!("{}.new-", path.file_stem().unwrap_or_default().to_string_lossy());
    let mut paths: Vec<_> = fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|entry| {
        let p = entry.path();
        let suffix = p.file_stem()?.to_str()?.strip_prefix(&prefix)?;
        (p.extension() == path.extension() && entry.file_type().ok()?.is_file()
            && suffix.split('-').count() == 3 && suffix.split('-').all(|s| s.parse::<u64>().is_ok()))
            .then_some(p)
    }).collect();
    paths.sort();
    paths
}

pub(crate) fn read_merged<T: serde::de::DeserializeOwned + Default + serde::Serialize>(
    path: &Path, emit: &dyn Fn(Event), merge: impl Fn(T, T) -> T,
) -> io::Result<T> {
    let mut value = read_json(path, emit)?;
    for alt in backups(path) {
        let Ok(extra) = fs::read(&alt).and_then(|b| serde_json::from_slice(&b).map_err(io::Error::other)) else { continue };
        value = merge(value, extra);
        write_atomic(path, &serde_json::to_vec(&value).map_err(io::Error::other)?)?;
        let _ = fs::remove_file(alt);
    }
    Ok(value)
}

fn read_state(path: &Path, emit: &dyn Fn(Event)) -> io::Result<Saved> {
    let mut saved = read_merged(path, emit, |old, mut new: Saved| {
        new.recover(old);
        new.recovered = false;
        new
    })?;
    saved.uses.retain(|u| u.id.len() == 16 && u.id.bytes().all(|b| b.is_ascii_hexdigit()));
    Ok(saved)
}

pub(crate) fn separate_store(path: &Path, emit: &Emit) -> io::Result<PathBuf> {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("json");
    let (new, _) = create_unique_backup(path.parent().unwrap_or(Path::new(".")), &format!("{stem}.new"), ext, false)?;
    emit(Event::Say(tf!("Không đọc được {stem}, ghi riêng vào {}", "Could not read {stem}, saved to {}", new.file_name().unwrap_or_default().to_string_lossy())));
    Ok(new)
}

fn write_state(
    data: Arc<Shared>,
    mut path: PathBuf,
    mut last: Saved,
    mut writable: bool,
    rx: mpsc::Receiver<Saved>,
) {
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut recovered = None;
    let mut unsaved: Option<Saved> = None;
    let mut notified_error = false;
    let mut flush_one = |writable: &mut bool, closing: bool, mut pending: Saved, last: &mut Saved, unsaved: &mut Option<Saved>, notified_error: &mut bool| {
        if pending == *last && unsaved.is_none() && *writable {
            return;
        }
        let before = pending.clone();
        let attempt = (|| -> io::Result<()> {
            if !*writable {
                match read_state(&path, &*data.emit) {
                    Ok(old) => {
                        (data.emit)(Event::Recovered(Box::new(old.clone())));
                        recovered = Some(old);
                    }
                    Err(_) if pending == Saved::default() => return Ok(()),
                    Err(e) if !closing && Instant::now() < deadline => return Err(e),
                    Err(_) => path = separate_store(&path, &data.emit)?,
                }
                *writable = true;
            }
            if pending.recovered {
                recovered = None;
            } else if let Some(old) = &recovered {
                pending.recover(old.clone());
            }
            if before == Saved::default() && recovered.is_some() { return Ok(()); }
            write_atomic(&path, &serde_json::to_vec(&pending).map_err(io::Error::other)?)
        })();
        match attempt {
            Ok(()) => {
                *last = pending;
                *unsaved = None;
                *notified_error = false;
            }
            Err(e) => {
                data.log("state", &e.to_string());
                *unsaved = Some(before);
                if !*notified_error {
                    *notified_error = true;
                    (data.emit)(Event::Say(t!("Không lưu được trạng thái, sẽ thử lại", "Save failed. Retrying").into()));
                }
            }
        }
    };

    loop {
        let next = if unsaved.is_some() || (!writable && Instant::now() < deadline) {
            match rx.recv_timeout(Duration::from_secs(2)) {
                Ok(s) => Some(s),
                Err(mpsc::RecvTimeoutError::Timeout) => Some(unsaved.clone().unwrap_or_default()),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match rx.recv() {
                Ok(s) => Some(s),
                Err(_) => break,
            }
        };
        let Some(mut pending) = next else {
            continue;
        };
        let end = Instant::now() + Duration::from_millis(250);
        while let Some(left) = end.checked_duration_since(Instant::now()) {
            match rx.recv_timeout(left) {
                Ok(s) => pending = s,
                Err(mpsc::RecvTimeoutError::Timeout) => break,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    flush_one(&mut writable, true, pending, &mut last, &mut unsaved, &mut notified_error);
                    return;
                }
            }
        }
        flush_one(&mut writable, false, pending, &mut last, &mut unsaved, &mut notified_error);
    }

    if let Some(pending) = unsaved.take() {
        flush_one(&mut writable, true, pending, &mut last, &mut unsaved, &mut notified_error);
    }
}

fn signal() -> io::Result<OwnedHandle> {
    // SAFETY: sự kiện không tên, chuyển quyền đóng handle duy nhất cho OwnedHandle.
    unsafe {
        Ok(OwnedHandle::from_raw_handle(
            CreateEventW(None, true, false, None)?.0,
        ))
    }
}

fn config_changed(mut words: &[u32]) -> bool {
    // FILE_NOTIFY_INFORMATION có ba DWORD rồi tới tên UTF-16 không có NUL.
    while let [next, _, len, tail @ ..] = words {
        const NAME: &str = "config.toml";
        if *len as usize == NAME.len() * 2 && size_of_val(tail) >= *len as usize {
            // SAFETY: DWORD căn đủ cho u16, mọi mẫu bit hợp lệ, chiều dài đã kiểm tra.
            let name =
                unsafe { std::slice::from_raw_parts(tail.as_ptr().cast::<u16>(), NAME.len()) };
            if String::from_utf16_lossy(name).eq_ignore_ascii_case(NAME) {
                return true;
            }
        }
        if *next == 0 {
            return false;
        }
        if *next < 12 || *next as usize > size_of_val(words) {
            return true;
        }
        words = &words[*next as usize / 4..];
    }
    // Windows trả 0 byte nếu bộ đệm tràn.
    true
}

fn watch(
    data: &Shared,
    dir: &Path,
    stop: &OwnedHandle,
    started: mpsc::Sender<()>,
) -> io::Result<()> {
    let file = OpenOptions::new()
        .access_mode(FILE_LIST_DIRECTORY.0)
        .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED).0)
        .open(dir)?;
    let handle = HANDLE(file.as_raw_handle());
    let ready = signal()?;
    let events = [HANDLE(stop.as_raw_handle()), HANDLE(ready.as_raw_handle())];
    let mut buf = [0u32; 1024];
    let mut timeout = INFINITE;
    let mut started = Some(started);
    loop {
        let mut op = OVERLAPPED {
            hEvent: events[1],
            ..Default::default()
        };
        // SAFETY: bộ đệm căn theo DWORD và op còn sống tới khi nhận kết quả, kể cả lúc hủy.
        unsafe {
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
        if let Some(tx) = started.take() {
            let _ = tx.send(());
        }
        let mut count = 0;
        // SAFETY: các handle còn mở, luôn chờ I/O hoàn tất trước khi dùng lại bộ đệm.
        let result = unsafe {
            let r = WaitForMultipleObjects(&events, false, timeout);
            if r.0 != WAIT_OBJECT_0.0 + 1 {
                let _ = CancelIoEx(handle, Some(&op));
            }
            let done = GetOverlappedResult(handle, &op, &mut count, true);
            if r == WAIT_OBJECT_0 {
                return Ok(());
            }
            if r != WAIT_TIMEOUT {
                done?;
                if r.0 != WAIT_OBJECT_0.0 + 1 {
                    return Err(io::Error::other("Không chờ được thay đổi cấu hình"));
                }
            }
            r
        };
        if result == WAIT_TIMEOUT && count == 0 {
            data.reload(true);
            timeout = INFINITE;
        } else if config_changed(&buf[..(count as usize).div_ceil(4)]) {
            timeout = 200;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pilune_core::data::Todo;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            static ID: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "pilune-{}-{}-{:?}",
                std::process::id(),
                ID.fetch_add(1, Ordering::Relaxed),
                std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
        fn open(&self) -> (Files, Config, Saved, mpsc::Receiver<Event>) {
            let (tx, rx) = mpsc::channel();
            let (f, c, s) = Files::open_in(
                Arc::new(move |e| {
                    let _ = tx.send(e);
                }),
                self.0.join("roam"),
                self.0.clone(),
            );
            (f, c, s, rx)
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }
    fn next(rx: &mpsc::Receiver<Event>) -> Event {
        rx.recv_timeout(Duration::from_secs(4)).unwrap()
    }
    fn quiet(rx: &mpsc::Receiver<Event>) {
        assert!(matches!(
            rx.recv_timeout(Duration::from_millis(450)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));
    }

    #[test]
    #[ignore = "Đo riêng số luồng trong tiến trình thử"]
    fn perf_startup_files() {
        let start = Instant::now();
        let stores: Vec<_> = (0..6).map(|_| Temp::new()).collect();
        let files: Vec<_> = stores.iter().map(Temp::open).collect();
        let named = files.iter().flat_map(|(f, ..)| [&f.writer, &f.watcher])
            .flatten().filter(|t| t.thread().name().is_some()).count();
        eprintln!("Luồng có tên: {named}/12");
        eprintln!("Mở sáu kho {:?}", start.elapsed());
        std::hint::black_box(&files);
        thread::sleep(Duration::from_secs(2));
    }

    #[test]
    fn startup_reports_quarantined_state() {
        for bytes in [b"".as_slice(), b"{"] {
            let dir = Temp::new();
            fs::write(dir.0.join("state.json"), bytes).unwrap();
            let (_files, _, saved, rx) = dir.open();
            assert_eq!(saved, Saved::default());
            assert_eq!(fs::read(dir.0.join("state.broken.json")).unwrap(), bytes);
            assert!(matches!(rx.try_recv(), Ok(Event::Say(msg)) if msg.contains("state.broken.json")));
        }
    }

    #[test]
    fn startup_reports_unavailable_settings_directory() {
        let dir = Temp::new();
        let roam = dir.0.join("roam");
        fs::write(&roam, b"existing file").unwrap();
        let (files, config, _, rx) = dir.open();
        assert!(!files.config_created());
        assert_eq!(config, Config::default());
        assert_eq!(fs::read(roam).unwrap(), b"existing file");
        assert!(matches!(rx.try_recv(), Ok(Event::Say(msg)) if !msg.is_empty()));
    }

    #[test]
    fn startup_reports_locked_settings_without_replacing_them() {
        let dir = Temp::new();
        let roam = dir.0.join("roam");
        fs::create_dir(&roam).unwrap();
        let path = roam.join("config.toml");
        let original = "[t3code]\nenabled=true";
        fs::write(&path, original).unwrap();
        let lock = OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
        let (_files, config, _, rx) = dir.open();
        drop(lock);
        assert_eq!(config, Config::default());
        assert_eq!(fs::read_to_string(path).unwrap(), original);
        assert!(matches!(rx.try_recv(), Ok(Event::Say(msg)) if !msg.is_empty()));
    }

    #[test]
    fn startup_reports_empty_settings_without_replacing_them() {
        check_startup_error(b"");
    }

    #[test]
    fn startup_reports_invalid_encoding_without_replacing_settings() {
        check_startup_error(b"\xff\xfe[\x00");
    }

    fn check_startup_error(bytes: &[u8]) {
        let dir = Temp::new();
        let roam = dir.0.join("roam");
        fs::create_dir(&roam).unwrap();
        let path = roam.join("config.toml");
        fs::write(&path, bytes).unwrap();
        let (_files, config, _, rx) = dir.open();
        assert_eq!(config, Config::default());
        assert_eq!(fs::read(path).unwrap(), bytes);
        assert!(matches!(rx.try_recv(), Ok(Event::ConfigError(msg)) if !msg.is_empty()));
    }

    #[test]
    fn create_burst_replace_and_edit() {
        let dir = Temp::new();
        let (f, c, _, rx) = dir.open();
        let p = f.config_path();
        assert_eq!(fs::read_to_string(p).unwrap(), config::DEFAULT);
        assert_eq!(c, Config::default());
        fs::write(p, "[").unwrap();
        thread::sleep(Duration::from_millis(60));
        fs::write(p, "[t3code]\nenabled=true").unwrap();
        assert!(matches!(next(&rx),Event::Config(c) if c.t3code.enabled));
        quiet(&rx);
        let tmp = p.with_extension("new");
        fs::write(&tmp, "# giữ\n[pill]\nshape='notch'").unwrap();
        fs::rename(tmp, p).unwrap();
        assert!(matches!(next(&rx),Event::Config(c) if c.pill.shape==config::Shape::Notch));
        f.data.edit(|_| Edit::AutoClean(true));
        let text = fs::read_to_string(p).unwrap();
        assert!(text.contains("# giữ") && config::parse(&text).unwrap().ram.auto);
        quiet(&rx);
    }
    #[test]
    fn pinned_paths_in_the_file_do_not_name_the_user() {
        let dir = Temp::new();
        let (f, _, _, rx) = dir.open();
        let home = std::env::var("LOCALAPPDATA").unwrap().to_lowercase();
        let ids = vec![format!("{home}\\programs\\a\\a.exe"), "c:\\tools\\b.exe".into(), "Some.App_id!App".into()];
        f.data.edit(|_| Edit::PinnedApps(ids.clone()));
        let text = fs::read_to_string(f.config_path()).unwrap();
        assert!(!text.to_lowercase().contains(&home) && text.contains("%LOCALAPPDATA%"), "{text}");
        assert_eq!(parse(&text).unwrap().apps.pinned, Some(ids.clone()));
        f.data.edit(|_| Edit::AppOrder(ids.clone()));
        f.data.edit(|_| Edit::HiddenApps(vec![ids[0].clone()]));
        f.data.edit(|_| Edit::AppIcon(ids[0].clone(), Some("abc.png".into())));
        let text = fs::read_to_string(f.config_path()).unwrap();
        assert!(!text.to_lowercase().contains(&home), "{text}");
        let cfg = parse(&text).unwrap();
        assert_eq!(cfg.apps.order, ids);
        assert_eq!(cfg.apps.hidden, vec![ids[0].clone()]);
        assert_eq!(cfg.apps.icons.get(&ids[0]).map(String::as_str), Some("abc.png"));
        // Bản đang giữ trùng với file, nên không báo như người dùng vừa sửa.
        quiet(&rx);
    }
    #[test]
    fn bad_or_missing_keeps_last_good() {
        let dir = Temp::new();
        let (f, _, _, rx) = dir.open();
        let p = f.config_path();
        let good = "[t3code]\nenabled=true";
        fs::write(p, good).unwrap();
        assert!(matches!(next(&rx), Event::Config(_)));
        let bad = "[t3code]\nenabled=7";
        fs::write(p, bad).unwrap();
        let error = config::parse(bad).unwrap_err();
        assert!(matches!(next(&rx),Event::ConfigError(e) if e==error));
        assert!(
            fs::read_to_string(dir.0.join("tasba.log"))
                .unwrap()
                .contains(&error)
        );
        f.data.edit(|_| Edit::AutoClean(true));
        assert_eq!(fs::read_to_string(p).unwrap(), bad);
        fs::remove_file(p).unwrap();
        f.data.edit(|_| Edit::AutoClean(true));
        quiet(&rx);
        assert!(!p.exists());
        fs::write(p, good).unwrap();
        quiet(&rx);
    }
    #[test]
    fn save_batches_skips_and_flushes() {
        let dir = Temp::new();
        let p = dir.0.join("state.json");
        fs::write(&p, "{").unwrap();
        let (f, _, mut s, _) = dir.open();
        assert_eq!(s, Saved::default());
        assert_eq!(fs::read(dir.0.join("state.broken.json")).unwrap(), b"{");
        s.todos.push(Todo {
            id: 1,
            text: String::new(),
            done: false,
        });
        f.save(&s);
        s.todos[0].done = true;
        f.save(&s);
        assert!(!p.exists());
        thread::sleep(Duration::from_millis(600));
        assert_eq!(
            serde_json::from_slice::<Saved>(&fs::read(&p).unwrap()).unwrap(),
            s
        );
        let before = fs::metadata(&p).unwrap().modified().unwrap();
        f.save(&s);
        drop(f);
        assert_eq!(before, fs::metadata(&p).unwrap().modified().unwrap());
        let (f, _, loaded, _) = dir.open();
        assert_eq!(loaded, s);
        f.save(&Saved::default());
        drop(f);
        assert_eq!(dir.open().2, Saved::default());
    }
    /// Đổi liền nhiều thứ thì bản cấu hình gửi về sau cùng phải có đủ cả, không phải bản ghi dở ở giữa.
    #[test]
    fn quick_edits_end_with_a_config_that_has_all_of_them() {
        let dir = Temp::new();
        let (f, _, _, rx) = dir.open();
        for i in 0..20 {
            f.edit(&Edit::Put("start".into(), "alt_tab_delay".into(), config::Value::Int(i)));
            f.edit(&Edit::AutoClean(i % 2 == 0));
        }
        f.edit(&Edit::AutoClean(true));
        let mut last = None;
        while let Ok(e) = rx.recv_timeout(Duration::from_millis(1_500)) {
            if let Event::Config(c) = e {
                last = Some(*c);
            }
        }
        let last = last.expect("phải báo cấu hình mới");
        assert_eq!((last.start.alt_tab_delay, last.ram.auto), (19, true));
        assert_eq!(last, parse(&fs::read_to_string(f.config_path()).unwrap()).unwrap());
    }

    #[test]
    fn edit_during_external_change_keeps_external_settings() {
        let dir = Temp::new();
        let (f, _, _, rx) = dir.open();
        fs::write(f.config_path(), "[t3code]\nenabled=true").unwrap();
        f.data.edit(|_| Edit::AutoClean(true));
        assert!(matches!(next(&rx),Event::Config(c) if c.t3code.enabled && c.ram.auto));
        quiet(&rx);
    }
    #[test]
    fn incomplete_write_is_not_replaced() {
        let dir = Temp::new();
        let (f, _, _, rx) = dir.open();
        let path = f.config_path();
        fs::write(path, "[t3code]\nenabled=true").unwrap();
        assert!(matches!(next(&rx), Event::Config(_)));
        fs::write(path, "").unwrap();
        f.data.edit(|_| Edit::AutoClean(true));
        assert_eq!(fs::metadata(path).unwrap().len(), 0);
        quiet(&rx);
    }
    #[test]
    fn invalid_at_open_and_unrelated_write() {
        let dir = Temp::new();
        let roam = dir.0.join("roam");
        fs::create_dir(&roam).unwrap();
        fs::write(roam.join("config.toml"), "[").unwrap();
        let (_f, c, _, rx) = dir.open();
        assert_eq!(c, Config::default());
        assert!(matches!(next(&rx), Event::ConfigError(_)));
        fs::write(roam.join("other"), "abc").unwrap();
        quiet(&rx);
    }
    #[test]
    fn rotates_log() {
        let dir = Temp::new();
        let (f, _, _, _) = dir.open();
        let log = dir.0.join("tasba.log");
        fs::write(&log, vec![0; 1024 * 1024]).unwrap();
        f.log("test", "ok");
        assert!(fs::read_to_string(log).unwrap().trim().ends_with("ok"));
        assert_eq!(
            fs::metadata(dir.0.join("tasba.log.1")).unwrap().len(),
            1024 * 1024
        );
    }

    #[test]
    fn reports_whether_config_was_just_created() {
        let dir = Temp::new();
        let (first, _, _, _) = dir.open();
        assert!(first.config_created(), "lần mở đầu vừa tạo config.toml");
        drop(first);
        let (second, _, _, _) = dir.open();
        assert!(!second.config_created(), "lần mở sau không còn là lần đầu");
    }

    #[test]
    fn reset_preserves_previous_config(){
        let dir=Temp::new();
        let (f,_,_,_rx)=dir.open();
        let old="[appearance]\nlanguage=\"en\"\n[calendar]\nlunar=false\n";
        fs::write(f.config_path(),old).unwrap();
        let reset=f.resetter()().unwrap();
        assert!(reset.calendar.lunar);
        assert_eq!(reset.appearance.language,config::Language::En);
        assert_eq!(fs::read_to_string(f.config_path().with_file_name("config.before-import.toml")).unwrap(),old);
    }

    #[test]
    fn export_and_import_backup_old_config_and_reject_invalid_file() {
        let dir = Temp::new();
        let (f, _, _, rx) = dir.open();
        let original = "\
[appearance]
size = \"large\"

[mail]
accounts = [\"an@gmail.com\"]

[wallpaper]
folder = \"D:\\\\Anh\\\\Nen\"
";
        fs::write(f.config_path(), original).unwrap();
        assert!(matches!(next(&rx), Event::Config(c) if c.appearance.size == config::UiSize::Large));

        // 1. Xuất ra file `.pilune`: bỏ email và đường dẫn riêng, giữ cài đặt chung.
        let exported_path = dir.0.join("new-computer.pilune");
        let report = f.export_to(&exported_path).expect("xuất phải thành công");
        let exported_text = fs::read_to_string(&exported_path).unwrap();
        assert!(!exported_text.contains("gmail.com"));
        assert!(!exported_text.contains("D:\\Anh\\Nen"));
        assert_eq!(config::parse(&exported_text).unwrap().appearance.size, config::UiSize::Large);
        assert!(report.stripped.len() >= 2, "{:?}", report.stripped);

        // 2. File nhập lỗi -> từ chối, không sửa config.toml và không tạo bản sao lưu.
        let bad_path = dir.0.join("broken.pilune");
        fs::write(&bad_path, "[appearance]\nsize = \"sai_co\"\n").unwrap();
        let err = f.import_from(&bad_path).unwrap_err();
        assert!(err.contains("dòng"), "{err}");
        let backup_path = f.config_path().with_file_name("config.before-import.toml");
        assert!(!backup_path.exists(), "file lỗi không được ghi đè hay sao lưu");
        assert_eq!(fs::read_to_string(f.config_path()).unwrap(), original);

        // 3. File nhập hợp lệ -> giữ bản cũ thành config.before-import.toml và áp dụng ngay.
        let good_path = dir.0.join("import.pilune");
        let incoming = "[appearance]\nsize = \"extra_large\"\nglass = true\n";
        fs::write(&good_path, incoming).unwrap();
        let cfg = f.import_from(&good_path).expect("nhập hợp lệ phải thành công");
        assert_eq!(cfg.appearance.size, config::UiSize::ExtraLarge);
        assert!(cfg.appearance.glass);
        assert_eq!(fs::read_to_string(&backup_path).unwrap(), original, "phải giữ đúng bản cũ");
        assert_eq!(fs::read_to_string(f.config_path()).unwrap(), incoming);
        assert!(matches!(next(&rx), Event::Config(c) if c.appearance.size == config::UiSize::ExtraLarge && c.appearance.glass));
    }

    #[test]
    fn v37_history() {
        let mut new = Saved::default();
        new.widgets.tools.notes.push("b".into());
        let mut old = Saved::default();
        old.widgets.tools.notes.push("a".into());
        new.recover(old);
        assert_eq!(new.widgets.tools.notes.len(), 2);
        let mut saved = Saved::default();
        let mut previous = Saved::default();
        for s in [&mut saved, &mut previous] {
            s.code.push(pilune_core::data::CodeDay { day: 3, apps: vec![("A".into(), 12)] });
        }
        previous.code.push(pilune_core::data::CodeDay { day: 2, apps: vec![] });
        saved.recover(previous);
        assert_eq!(saved.code.len(), 2);
        assert_eq!(saved.code[1].apps[0].1, 24);
    }

    #[test]
    fn locked_state_at_open_is_not_overwritten() {
        let dir = Temp::new();
        let p = dir.0.join("state.json");
        let original = Saved {
            todos: vec![Todo { id: 1, text: "quan trong".into(), done: false }],
            ..Saved::default()
        };
        fs::write(&p, serde_json::to_vec(&original).unwrap()).unwrap();
        let lock = OpenOptions::new().read(true).write(true).share_mode(0).open(&p).unwrap();
        let (f, _, loaded, _) = dir.open();
        assert_eq!(loaded, Saved::default());
        drop(lock);
        let mut replacement = Saved::default();
        replacement.todos.push(Todo { id: 2, text: "new".into(), done: false });
        f.save(&replacement);
        drop(f);
        let on_disk: Saved = serde_json::from_slice(&fs::read(&p).unwrap()).unwrap();
        assert_eq!(on_disk.todos, [original.todos, replacement.todos].concat());
    }

    #[test]
    fn locked_state_uses_one_separate_file() {
        let dir = Temp::new();
        let p = dir.0.join("state.json");
        fs::write(&p, b"old").unwrap();
        let lock = OpenOptions::new().read(true).share_mode(0).open(&p).unwrap();
        let (f, _, mut saved, rx) = dir.open();
        saved.todos.push(Todo { id: 1, text: "mới".into(), done: false });
        f.save(&saved);
        drop(f);
        drop(lock);
        assert_eq!(fs::read(p).unwrap(), b"old");
        let alt = fs::read_dir(&dir.0).unwrap().flatten().find(|e| e.file_name().to_string_lossy().starts_with("state.new-")).unwrap();
        assert_eq!(read_json::<Saved>(&alt.path(), &|_| {}).unwrap(), saved);
        assert_eq!(dir.open().2.todos, saved.todos);
        assert_eq!(rx.try_iter().filter(|e| matches!(e, Event::Say(_))).count(), 1);
    }

    #[test]
    fn corrupt_state_quarantine_keeps_prior_backup() {
        let dir = Temp::new();
        let p = dir.0.join("state.json");
        let prior = dir.0.join("state.broken.json");
        fs::write(&prior, b"old-backup").unwrap();
        fs::write(&p, b"{broken").unwrap();
        let (_f, _, _, _) = dir.open();
        assert_eq!(fs::read(&prior).unwrap(), b"old-backup");
        let has_new_backup = fs::read_dir(&dir.0)
            .unwrap()
            .flatten()
            .any(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                n.starts_with("state.broken-") && n.ends_with(".json") && fs::read(e.path()).ok().as_deref() == Some(b"{broken")
            });
        assert!(has_new_backup, "bản hỏng mới phải được cách ly dưới tên duy nhất");
    }

    #[test]
    fn state_write_retries_after_temporary_lock() {
        let dir = Temp::new();
        let p = dir.0.join("state.json");
        let (f, _, mut s, _) = dir.open();
        fs::write(&p, serde_json::to_vec(&s).unwrap()).unwrap();
        // Giữ mở không chia sẻ xoá để lượt rename đầu thất bại.
        let lock = OpenOptions::new().read(true).share_mode(1).open(&p).unwrap();
        s.todos.push(Todo { id: 9, text: "khong mat".into(), done: false });
        f.save(&s);
        thread::sleep(Duration::from_millis(450));
        drop(lock);
        drop(f);
        let on_disk: Saved = serde_json::from_slice(&fs::read(&p).unwrap()).unwrap();
        assert_eq!(on_disk.todos.len(), 1);
        assert_eq!(on_disk.todos[0].text, "khong mat");
    }

    #[test]
    fn import_from_backup_does_not_overwrite_source_or_prior_backup() {
        let dir = Temp::new();
        let (f, _, _, _) = dir.open();
        let backup = f.config_path().with_file_name("config.before-import.toml");
        let wanted = "[appearance]\nsize = \"small\"\n";
        fs::write(&backup, wanted).unwrap();
        fs::write(f.config_path(), "[appearance]\nsize = \"large\"\n").unwrap();
        let cfg = f.import_from(&backup).expect("nhập từ bản sao phải đạt");
        assert_eq!(cfg.appearance.size, config::UiSize::Small);
        assert_eq!(fs::read_to_string(&backup).unwrap(), wanted, "không được ghi đè chính file nguồn đang nhập");
        let has_unique_backup = fs::read_dir(f.config_path().parent().unwrap())
            .unwrap()
            .flatten()
            .any(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                n.starts_with("config.before-import-") && n.ends_with(".toml")
            });
        assert!(has_unique_backup, "bản cũ phải được lưu dưới tên sao lưu duy nhất");
    }

    #[test]
    fn config_writer_restarts_after_draining() {
        let dir = Temp::new();
        let (f, _, _, _rx) = dir.open();
        for enabled in [true, false, true] {
            f.edit(&Edit::Put("t3code".into(), "enabled".into(), config::Value::Bool(enabled)));
            let end = Instant::now() + Duration::from_secs(5);
            while f.edits.lock().unwrap().writer.is_some() {
                assert!(Instant::now() < end);
                thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(parse(&fs::read_to_string(f.config_path()).unwrap()).unwrap().t3code.enabled, enabled);
        }
    }

    #[test]
    fn config_queue_keeps_last_edit_per_key() {
        let dir = Temp::new();
        let (f, _, _, _) = dir.open();
        let guard = f.data.current.lock().unwrap();
        f.edit(&Edit::AutoClean(false));
        f.edit(&Edit::AutoClean(true));
        f.edit(&Edit::Put("t3code".into(), "enabled".into(), config::Value::Bool(true)));
        drop(guard);
        drop(f);
        let cfg = parse(&fs::read_to_string(dir.0.join("roam/config.toml")).unwrap()).unwrap();
        assert!(cfg.ram.auto && cfg.t3code.enabled);
    }
}
