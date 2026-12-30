//! Dọn phần thuộc người dùng trước khi xin quyền cho các vùng hệ thống.
use crate::elevation::{Ask, Handle};
use pilune_core::{
    data::{Cleaned, Zone},
    msg::{Emit, Event},
};
use std::{
    collections::HashSet,
    io,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        Media::Audio::*,
        Security::{Authorization::*, *},
        Storage::FileSystem::*,
        System::{
            Com::*, Diagnostics::ToolHelp::*, ProcessStatus::EmptyWorkingSet, TaskScheduler::*,
            Threading::*, Variant::VARIANT,
        },
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::{BOOL, BSTR, Error, Interface, PCWSTR, PWSTR, Result, w},
};

pub(crate) fn processes() -> Result<Vec<(u32, String)>> {
    // SAFETY: Snapshot chỉ đọc, dwSize khớp cấu trúc và handle được đóng cả khi lỗi.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?;
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut list = vec![];
        let mut result = Process32FirstW(snapshot, &mut entry);
        while result.is_ok() {
            let name = entry
                .szExeFile
                .split(|x| *x == 0)
                .next()
                .unwrap_or_default();
            list.push((entry.th32ProcessID, String::from_utf16_lossy(name)));
            result = Process32NextW(snapshot, &mut entry);
        }
        CloseHandle(snapshot)?;
        if let Err(e) = result
            && e.code() != ERROR_NO_MORE_FILES.to_hresult()
        {
            return Err(e);
        }
        Ok(list)
    }
}
fn skip_process(pid: u32, name: &str, protected: &HashSet<u32>, skip: &[String]) -> bool {
    protected.contains(&pid)
        || pid == std::process::id()
        || name.eq_ignore_ascii_case("tasba.exe")
        || name.eq_ignore_ascii_case("tasba-clean.exe")
        || skip.iter().any(|s| s.to_lowercase() == name.to_lowercase())
}
pub(crate) fn com<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    // SAFETY: Cân bằng số lần khởi tạo thành công trên cùng luồng; không giải phóng COM của bên gọi.
    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        if hr != RPC_E_CHANGED_MODE {
            hr.ok()?
        }
        let result = f();
        if hr.is_ok() {
            CoUninitialize()
        }
        result
    }
}
fn playing() -> Result<HashSet<u32>> {
    // SAFETY: Các interface chỉ sống trong apartment này; chỉ số lấy theo Count.
    unsafe {
        let devices: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER)?;
        let endpoints = devices.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        let mut active = HashSet::new();
        for i in 0..endpoints.GetCount()? {
            let manager: IAudioSessionManager2 = endpoints.Item(i)?.Activate(CLSCTX_ALL, None)?;
            let sessions = manager.GetSessionEnumerator()?;
            for j in 0..sessions.GetCount()? {
                let session = sessions.GetSession(j)?;
                if session.GetState()? == AudioSessionStateActive {
                    active.insert(session.cast::<IAudioSessionControl2>()?.GetProcessId()?);
                }
            }
        }
        Ok(active)
    }
}
fn window_pid(window: HWND) -> u32 {
    let mut pid = 0;
    // SAFETY: HWND có thể đã đóng, khi đó giữ PID 0.
    unsafe {
        GetWindowThreadProcessId(window, Some(&mut pid));
    }
    pid
}
unsafe extern "system" fn fullscreen(hwnd: HWND, param: LPARAM) -> BOOL {
    // SAFETY: EnumWindows chạy đồng bộ và param trỏ đến tập PID độc quyền của trim.
    unsafe {
        let mut rect = RECT::default();
        let mut m = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if IsWindowVisible(hwnd).as_bool()
            && !IsIconic(hwnd).as_bool()
            && GetWindowRect(hwnd, &mut rect).is_ok()
            && GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL), &mut m).as_bool()
            && rect.left <= m.rcMonitor.left
            && rect.top <= m.rcMonitor.top
            && rect.right >= m.rcMonitor.right
            && rect.bottom >= m.rcMonitor.bottom
        {
            (*(param.0 as *mut HashSet<u32>)).insert(window_pid(hwnd));
        }
        BOOL(1)
    }
}
pub fn owner(process: HANDLE) -> Result<Vec<usize>> {
    // SAFETY: Vùng nhớ căn hàng con trỏ chứa TOKEN_USER cùng SID; giữ nguyên địa chỉ khi trả Vec.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(process, TOKEN_QUERY, &mut token)?;
        let mut bytes = 0;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut bytes);
        let mut buf = vec![0usize; (bytes as usize).div_ceil(size_of::<usize>())];
        let result = GetTokenInformation(
            token,
            TokenUser,
            Some(buf.as_mut_ptr().cast()),
            bytes,
            &mut bytes,
        );
        CloseHandle(token)?;
        result?;
        if (bytes as usize) < size_of::<TOKEN_USER>() {
            return Err(E_FAIL.into());
        }
        Ok(buf)
    }
}

#[derive(Default)]
struct Outcome {
    done: bool,
    failed: bool,
}

impl Outcome {
    fn record(&mut self, ok: bool) {
        self.done |= ok;
        self.failed |= !ok;
    }
}

/// Trả về `true` khi có ít nhất một app nhả bộ nhớ. App nào không cho thì bỏ qua, lần dọn nào cũng có vài app như thế.
fn trim(skip: &[String]) -> Result<bool> {
    let mut any = false;
    let mut protected = playing()?;
    let list = processes()?;
    // SAFETY: Các SID nằm trong bộ đệm token còn sống; xác định lại tên trên cùng handle trước khi dọn.
    unsafe {
        let me = owner(GetCurrentProcess())?;
        EnumWindows(Some(fullscreen), LPARAM((&raw mut protected) as isize))?;
        protected.insert(window_pid(GetForegroundWindow()));
        let mut excluded = skip.to_vec();
        excluded.extend(
            list.iter()
                .filter(|(pid, _)| protected.contains(pid))
                .map(|(_, name)| name.clone()),
        );
        let mut path = vec![0; 32768];
        for (pid, name) in list {
            if skip_process(pid, &name, &protected, &excluded) {
                continue;
            }
            let Ok(p) = OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA,
                false,
                pid,
            ) else {
                continue;
            };
            let mut size = path.len() as u32;
            if let Ok(user) = owner(p)
                && EqualSid(
                    (*(me.as_ptr().cast::<TOKEN_USER>())).User.Sid,
                    (*(user.as_ptr().cast::<TOKEN_USER>())).User.Sid,
                )
                .is_ok()
                && QueryFullProcessImageNameW(
                    p,
                    PROCESS_NAME_WIN32,
                    PWSTR(path.as_mut_ptr()),
                    &mut size,
                )
                .is_ok()
                && String::from_utf16_lossy(&path[..size as usize])
                    .rsplit('\\')
                    .next()
                    == Some(&name)
                && window_pid(GetForegroundWindow()) != pid
            {
                any |= EmptyWorkingSet(p).is_ok();
            }
            CloseHandle(p)?;
        }
        Ok(any)
    }
}

pub fn helper() -> io::Result<PathBuf> {
    Ok(std::env::current_exe()?.with_file_name("tasba-clean.exe"))
}
fn wide(p: &Path) -> Vec<u16> {
    p.as_os_str().encode_wide().chain([0]).collect()
}
pub(crate) fn launch(path: &Path, args: &str) -> Result<HANDLE> {
    let exe = wide(path);
    let params = wide(Path::new(args));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(exe.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    // SAFETY: Chuỗi tồn tại suốt ShellExecuteExW; chỉ chờ tiến trình vừa tạo.
    unsafe {
        ShellExecuteExW(&mut info)?;
        Ok(info.hProcess)
    }
}
fn elevate(path: &Path, args: &str) -> Result<()> {
    let process = launch(path, args)?;
    // SAFETY: Tiến trình vừa tạo, đóng handle sau khi chờ.
    unsafe {
        let mut code = 1;
        let wait = WaitForSingleObject(process, INFINITE);
        let result = GetExitCodeProcess(process, &mut code);
        CloseHandle(process)?;
        result?;
        if wait != WAIT_OBJECT_0 || code != 0 {
            return Err(E_FAIL.into());
        }
        Ok(())
    }
}

pub(crate) fn scheduler() -> Result<(ITaskService, ITaskFolder)> {
    // SAFETY: COM đã khởi tạo; các VARIANT rỗng chọn máy và tài khoản hiện tại.
    unsafe {
        let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        let v = VARIANT::default();
        service.Connect(&v, &v, &v, &v)?;
        let folder = service.GetFolder(&BSTR::from("\\"))?;
        Ok((service, folder))
    }
}
/// Hỏi quyền rồi chạy `pilune-clean` một lần.
fn run_helper(args: &str) -> Result<()> {
    let path = helper().map_err(|_| Error::from(E_FAIL))?;
    com(|| elevate(&path, args))
}

/// Đóng lần lượt các cửa sổ (kèm PID) chạy bằng quyền quản trị rồi chờ chúng đóng thật.
/// Trả về câu cần báo khi không đóng được. Người dùng từ chối cấp quyền thì thôi, không báo.
/// Có trợ thủ quyền quản trị thì nhờ nó, không thì Windows hỏi quyền.
pub fn close_windows(list: &[(isize, u32)], admin: Option<&Handle>) -> Option<&'static str> {
    for &(w, pid) in list {
        // Đóng cửa sổ trước có thể đã kéo theo cả app, khỏi hỏi quyền thêm lần nữa.
        if !crate::apps::is_open(w, pid) {
            continue;
        }
        let closed = match admin.and_then(|a| a.ask(Ask::Close(w, pid))) {
            Some(ok) => ok.then_some(()).ok_or_else(|| E_ACCESSDENIED.into()),
            None => close_window(w, pid),
        };
        match closed {
            Ok(()) => {}
            Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => return None,
            Err(_) => return Some(pilune_core::t!("Không đóng được app chạy bằng quyền quản trị", "Could not close the elevated app")),
        }
        let start = std::time::Instant::now();
        while crate::apps::is_open(w, pid) {
            if start.elapsed() > Duration::from_secs(8) {
                return Some(pilune_core::t!("App chưa đóng, có thể đang chờ bạn trả lời", "Still open. The app may be waiting for your answer"));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    None
}

/// Nhờ `pilune-clean` gửi `WM_CLOSE` tới cửa sổ chạy bằng quyền quản trị.
fn close_window(hwnd: isize, pid: u32) -> Result<()> {
    if hwnd == 0 || pid <= 4 || pid == std::process::id() {
        return Err(E_INVALIDARG.into());
    }
    let args = format!("--close {} {}", hwnd as usize, pid);
    run_helper(&args)
}

/// Nhờ `pilune-clean` buộc tắt tiến trình chạy bằng quyền quản trị sau khi khớp PID và giờ khởi động. Luôn hỏi quyền.
pub fn force_kill(pid: u32, start: u64) -> Result<()> {
    if pid <= 4 || pid == std::process::id() || start == 0 {
        return Err(E_INVALIDARG.into());
    }
    run_helper(&format!("--kill {pid} {start}"))
}

pub fn clean(zones: &[Zone], skip: &[String], admin: Option<&Handle>, emit: Emit) {
    static GENERATION: AtomicU64 = AtomicU64::new(0);
    let id = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    let used = || crate::machine::ram().map(|r| r.used as i64);
    let before = used();
    let mut outcome = Outcome::default();
    if zones.contains(&Zone::AppMemory) {
        outcome.record(com(|| trim(skip)).unwrap_or(false));
    }
    let deep: Vec<u8> =
        Zone::ALL.into_iter().filter(|z| z.needs_admin() && zones.contains(z)).map(|z| z as u8).collect();
    if !deep.is_empty() {
        outcome.record(admin.and_then(|a| a.ask(Ask::Zones(deep.clone()))).unwrap_or_else(|| {
            run_helper(&deep.iter().map(u8::to_string).collect::<Vec<_>>().join(",")).is_ok()
        }));
    }
    if !outcome.done {
        emit(Event::CleanFailed);
        return;
    }
    let delta = move || before.zip(used()).map(|(a, b)| a - b).unwrap_or_default();
    let mut report = Cleaned {
        at: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64,
        freed: delta(),
        freed_after: None,
    };
    emit(if outcome.failed { Event::CleanPartial(report) } else { Event::Cleaned(report) });
    std::thread::Builder::new().name("measure-after-clean".into()).spawn(move || {
        std::thread::sleep(Duration::from_secs(60));
        if GENERATION.load(Ordering::SeqCst) == id {
            report.freed_after = Some(delta());
            emit(Event::Cleaned(report));
        }
    }).expect("Không tạo được luồng do-sau-don");
}

fn trusted(sid: PSID) -> Result<bool> {
    if sid.0.is_null() {
        return Ok(false);
    }
    // SAFETY: SID do Windows trả về trong security descriptor còn sống.
    unsafe {
        if IsWellKnownSid(sid, WinBuiltinAdministratorsSid).as_bool()
            || IsWellKnownSid(sid, WinLocalSystemSid).as_bool()
        {
            return Ok(true);
        }
        let mut text = PWSTR::null();
        ConvertSidToStringSidW(sid, &mut text)?;
        let result = text.to_string();
        let _ = LocalFree(Some(HLOCAL(text.0.cast())));
        // SID dịch vụ Windows Modules Installer (TrustedInstaller).
        Ok(result? == "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464")
    }
}

fn protected_path(path: &Path) -> Result<()> {
    let name = wide(path);
    let mut owner = PSID::default();
    let mut acl = std::ptr::null_mut();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: Owner và DACL nằm trong descriptor, chỉ giải phóng sau khi duyệt xong.
    unsafe {
        GetNamedSecurityInfoW(
            PCWSTR(name.as_ptr()),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            Some(&mut acl),
            None,
            &mut descriptor,
        )
        .ok()?;
        let result = (|| {
            if acl.is_null() || !trusted(owner)? {
                return Err(E_ACCESSDENIED.into());
            }
            let writes = FILE_WRITE_DATA.0
                | FILE_APPEND_DATA.0
                | FILE_WRITE_EA.0
                | FILE_WRITE_ATTRIBUTES.0
                | FILE_DELETE_CHILD.0
                | DELETE.0
                | WRITE_DAC.0
                | WRITE_OWNER.0
                | GENERIC_ALL.0
                | GENERIC_WRITE.0;
            for index in 0..(*acl).AceCount {
                let mut ptr = std::ptr::null_mut();
                GetAce(acl, u32::from(index), &mut ptr)?;
                let header = &*ptr.cast::<ACE_HEADER>();
                if header.AceFlags & INHERIT_ONLY_ACE.0 as u8 != 0 || header.AceType == 1 {
                    continue;
                }
                // Chỉ chấp nhận ACE cho phép thông thường; loại khác chưa chứng minh được an toàn.
                if header.AceType != 0
                    || usize::from(header.AceSize) < size_of::<ACCESS_ALLOWED_ACE>()
                {
                    return Err(E_ACCESSDENIED.into());
                }
                let ace = ptr.cast::<ACCESS_ALLOWED_ACE>();
                if (*ace).Mask & writes != 0 && !trusted(PSID((&raw mut (*ace).SidStart).cast()))? {
                    return Err(E_ACCESSDENIED.into());
                }
            }
            Ok(())
        })();
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));
        result
    }
}

pub(crate) fn program_files() -> io::Result<PathBuf> {
    // SAFETY: Lấy thư mục hệ thống của Windows, không tin biến môi trường của bên gọi.
    let root = unsafe {
        let path = SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, None)?;
        let value = path.to_string();
        CoTaskMemFree(Some(path.0.cast()));
        PathBuf::from(value.map_err(io::Error::other)?)
    };
    Ok(root)
}

pub(crate) fn checked_path(exe: PathBuf) -> io::Result<PathBuf> {
    use std::os::windows::fs::MetadataExt;
    let root = program_files()?;
    let denied = || io::Error::from(io::ErrorKind::PermissionDenied);
    if !exe.starts_with(&root)
        || !exe.is_file()
        || exe.to_str().is_none_or(|s| s.contains(['%', '$']))
    {
        return Err(denied());
    }
    let mut current = root.clone();
    protected_path(&current)?;
    for part in exe.strip_prefix(&root).map_err(|_| denied())?.components() {
        if !matches!(part, std::path::Component::Normal(_)) {
            return Err(denied());
        }
        current.push(part);
        if std::fs::symlink_metadata(&current)?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0
            != 0
        {
            return Err(denied());
        }
        protected_path(&current)?;
    }
    if !exe.canonicalize()?.starts_with(root.canonicalize()?) {
        return Err(denied());
    }
    Ok(exe)
}

/// Mỗi tài khoản một tác vụ, để nhiều người dùng chung máy không ghi đè lên nhau.
fn task_name(sid: &str) -> BSTR {
    BSTR::from(format!("Pilune Helper {sid}"))
}

pub(crate) fn installed_path() -> io::Result<PathBuf> {
    Ok(program_files()?.join("Pilune Helper").join("pilune-helper.exe"))
}

pub(crate) fn checked_installed() -> io::Result<PathBuf> {
    checked_path(installed_path()?)
}

/// Cài hoặc gỡ trợ thủ phím, Windows hỏi quyền một lần. `helper` là `pilune-clean.exe` dùng để làm việc đó.
pub fn configure_helper(enable: bool, helper: &Path) -> io::Result<()> {
    let mode = if enable { "--install-helper" } else { "--remove-helper" };
    let sid = crate::hooks::pipe::user()?;
    com(|| elevate(helper, &format!("{mode} {sid}")))?;
    Ok(())
}

pub(crate) fn start_helper() -> io::Result<()> {
    checked_installed()?;
    let name = task_name(&crate::hooks::pipe::user()?);
    com(|| {
        // SAFETY: Tác vụ cố định, không truyền tham số.
        unsafe { scheduler()?.1.GetTask(&name)?.Run(&VARIANT::default()).map(|_| ()) }
    })?;
    Ok(())
}

pub(crate) fn helper_installed() -> bool {
    let Ok(name) = crate::hooks::pipe::user().map(|sid| task_name(&sid)) else { return false };
    com(|| {
        // SAFETY: Chỉ tra tác vụ cố định trong apartment hiện tại.
        unsafe { scheduler()?.1.GetTask(&name).map(|_| ()) }
    }).is_ok()
}

/// Mở file của chính chương trình đang chạy và giữ nó, không cho ghi, đổi tên hay xoá.
/// Thư mục người dùng thì chương trình nào cũng ghi được: file có thể bị đổi tên rồi thay bằng file khác ngay khi đang chạy,
/// nên phải đối chiếu file vừa mở với file mà Windows đã nạp vào bộ nhớ.
fn own_image() -> io::Result<std::fs::File> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    let file = std::fs::File::options().read(true).share_mode(FILE_SHARE_READ.0).open(std::env::current_exe()?)?;
    let (mut opened, mut loaded) = (vec![0u16; 32768], vec![0u16; 32768]);
    // SAFETY: Hai bộ đệm sống suốt lời gọi, handle và module là của chính tiến trình này.
    let (a, b) = unsafe {
        let base = windows::Win32::System::LibraryLoader::GetModuleHandleW(None)?;
        // Giữ cách viết 8.3 như tên ảnh đã nạp, không mở lại đường dẫn để đối chiếu.
        let flags = GETFINALPATHNAMEBYHANDLE_FLAGS(VOLUME_NAME_NT.0 | FILE_NAME_OPENED.0);
        (
            GetFinalPathNameByHandleW(HANDLE(file.as_raw_handle()), &mut opened, flags) as usize,
            windows::Win32::System::ProcessStatus::GetMappedFileNameW(GetCurrentProcess(), base.0, &mut loaded) as usize,
        )
    };
    // Windows giữ tên lúc nạp y như bên gọi viết, có thể khác hoa thường.
    let same = |x: &[u16], y: &[u16]| String::from_utf16_lossy(x).to_lowercase() == String::from_utf16_lossy(y).to_lowercase();
    if a == 0 || a >= opened.len() || b == 0 || b >= loaded.len() || !same(&opened[..a], &loaded[..b]) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(file)
}

#[test]
fn own_image_refuses_a_swapped_file() {
    use std::{fs, process::Command};
    if let Some(dir) = std::env::var_os("PILUNE_TEST_IMAGE").map(PathBuf::from) {
        own_image().unwrap();
        fs::write(dir.join("running"), []).unwrap();
        while !dir.join("tiep").exists() {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(own_image().is_err(), "file đã bị tráo mà vẫn nhận");
        return;
    }
    let dir = std::env::temp_dir().join(format!("pilune-swap-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let exe = dir.join("a.exe");
    fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
    let mut child = Command::new(&exe)
        .args(["--exact", "clean::own_image_refuses_a_swapped_file"])
        .env("PILUNE_TEST_IMAGE", &dir)
        .spawn()
        .unwrap();
    while !dir.join("running").exists() && child.try_wait().unwrap().is_none() {
        std::thread::sleep(Duration::from_millis(10));
    }
    fs::rename(&exe, dir.join("b.exe")).unwrap();
    fs::write(&exe, b"file khac").unwrap();
    fs::write(dir.join("tiep"), []).unwrap();
    let ok = child.wait().unwrap().success();
    fs::remove_dir_all(&dir).unwrap();
    assert!(ok);
}

/// Xoá file chương trình. Trợ thủ còn đang chạy thì đổi tên để nhường chỗ, Windows xoá nốt khi khởi động lại.
fn remove_running(path: &Path) -> io::Result<()> {
    for _ in 0..20 {
        if std::fs::remove_file(path).is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let old = path.with_extension(format!("old-{}", std::process::id()));
    std::fs::rename(path, &old)?;
    // SAFETY: Đường dẫn nằm trong thư mục chỉ quản trị ghi được, không có đích đổi tên.
    unsafe { MoveFileExW(PCWSTR(wide(&old).as_ptr()), None, MOVEFILE_DELAY_UNTIL_REBOOT)? };
    Ok(())
}

fn can_remove_helper(sid: &str, names: Option<&[String]>) -> bool {
    let own = format!("Pilune Helper {sid}");
    names.is_some_and(|names| names.iter().all(|name| {
        !name.starts_with("Pilune Helper ") || *name == own
    }))
}

fn task_names(folder: &ITaskFolder) -> Result<Vec<String>> {
    // SAFETY: Đọc cả tác vụ ẩn trong cùng apartment. Thiếu bất kỳ tên nào thì giữ file.
    unsafe {
        let tasks = folder.GetTasks(TASK_ENUM_HIDDEN.0)?;
        (1..=tasks.Count()?)
            .map(|i| {
                let name = tasks.get_Item(&VARIANT::from(i))?.Name()?;
                String::from_utf16(&name).map_err(|_| Error::from(E_INVALIDARG))
            })
            .collect()
    }
}

#[test]
fn regression_shared_helper() {
    let own = "S-1-5-21-1";
    assert!(can_remove_helper(own, Some(&[])));
    assert!(can_remove_helper(own, Some(&["Pilune Helper S-1-5-21-1".into(), "Other".into()])));
    assert!(!can_remove_helper(own, Some(&["Pilune Helper S-1-5-21-10".into()])));
    assert!(!can_remove_helper(own, None));
}

pub fn setup_helper(enable: bool, caller: &str) -> io::Result<()> {
    use std::os::windows::fs::MetadataExt;
    // Quản trị viên khác duyệt hộ thì tác vụ sẽ mang quyền sai người, nên không cài. Gỡ thì ai có quyền cũng gỡ được.
    let valid = caller.starts_with("S-1-") && caller.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'S' | b'-'));
    if !crate::clips::is_self_elevated() || !valid || enable && crate::hooks::pipe::user()? != caller {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let sid = caller.to_owned();
    // Giữ file của chính mình ngay từ đầu, trước mọi việc có thể kéo dài.
    let src = if enable { Some(own_image()?) } else { None };
    // Bật lại hay cập nhật cũng gỡ bản cũ trước, để tác vụ và file luôn do lần này tạo ra.
    let remove = com(|| {
        let (_, folder) = scheduler()?;
        // SAFETY: Chỉ xoá tác vụ do Pilune đăng ký. Chưa có thì thôi.
        if let Err(e) = unsafe { folder.DeleteTask(&task_name(&sid), 0) }
            && e.code() != ERROR_FILE_NOT_FOUND.to_hresult()
        {
            return Err(e);
        }
        Ok(enable || can_remove_helper(&sid, task_names(&folder).ok().as_deref()))
    })?;
    if !remove {
        return Ok(());
    }
    let path = installed_path()?;
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    protected_path(&program_files()?)?;
    if !dir.try_exists()? {
        if !enable {
            return Ok(());
        }
        std::fs::create_dir(dir)?;
    }
    if std::fs::symlink_metadata(dir)?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    protected_path(dir)?;
    if path.try_exists()? {
        checked_installed()?;
        remove_running(&path)?;
    }
    let Some(mut src) = src else { return Ok(()) };

    // Không ghi đè liên kết. Tệp mới thừa hưởng ACL của thư mục.
    let mut dst = std::fs::File::create_new(&path)?;
    let result = (|| -> io::Result<()> {
        std::io::copy(&mut src, &mut dst)?;
        drop(dst);
        let exe = checked_installed()?;
        com(|| {
            // SAFETY: Không trigger, không biến thay thế, chỉ dùng SID vừa đối chiếu.
            unsafe {
                let (service, folder) = scheduler()?;
                let task = service.NewTask(0)?;
                let principal = task.Principal()?;
                principal.SetUserId(&BSTR::from(sid.as_str()))?;
                principal.SetRunLevel(TASK_RUNLEVEL_HIGHEST)?;
                principal.SetLogonType(TASK_LOGON_INTERACTIVE_TOKEN)?;
                let settings = task.Settings()?;
                settings.SetDisallowStartIfOnBatteries(VARIANT_FALSE)?;
                settings.SetStopIfGoingOnBatteries(VARIANT_FALSE)?;
                settings.SetExecutionTimeLimit(&BSTR::from("PT0S"))?;
                // Trợ thủ cũ có thể còn đang thoát, bản mới tự chờ tới lượt.
                settings.SetMultipleInstances(TASK_INSTANCES_PARALLEL)?;
                settings.SetPriority(4)?;
                let action: IExecAction = task.Actions()?.Create(TASK_ACTION_EXEC)?.cast()?;
                action.SetPath(&BSTR::from(exe.to_str().ok_or(E_INVALIDARG)?))?;
                action.SetArguments(&BSTR::from("--serve"))?;
                let v = VARIANT::default();
                let acl = format!("D:P(A;;FA;;;BA)(A;;FA;;;SY)(A;;FRFX;;;{sid})");
                folder.RegisterTaskDefinition(&task_name(&sid), &task,
                    TASK_CREATE.0 | TASK_DONT_ADD_PRINCIPAL_ACE.0,
                    &VARIANT::from(sid.as_str()), &v, TASK_LOGON_INTERACTIVE_TOKEN, &VARIANT::from(acl.as_str()))?;
                Ok(())
            }
        })?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(path);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exclusions() {
        let protected = HashSet::from([1, 2, 3]);
        for pid in 1..=3 {
            assert!(skip_process(pid, "app.exe", &protected, &[]));
        }
        assert!(skip_process(4, "TASBA.exe", &protected, &[]));
        assert!(skip_process(4, "A.exe", &protected, &["a.EXE".into()]));
        assert!(!skip_process(4, "b.exe", &protected, &[]));
        assert!(close_window(0, 100).is_err());
        assert!(close_window(10, 4).is_err());
        assert!(close_window(10, std::process::id()).is_err());
        assert!(force_kill(4, 100).is_err());
        assert!(force_kill(std::process::id(), 100).is_err());
        assert!(force_kill(100, 0).is_err());
    }
}

#[cfg(test)]
mod regression {
    use super::*;
    #[test]
    fn clean_outcomes() {
        let mut outcome = Outcome::default();
        outcome.record(false);
        assert!(!outcome.done);
        outcome.record(true);
        assert!(outcome.done && outcome.failed);
        let mut ok = Outcome::default();
        ok.record(true);
        assert!(ok.done && !ok.failed);
    }
}

#[test]
fn helper_refuses_unprotected_executable() {
    assert!(checked_path(std::env::current_exe().unwrap()).is_err());
}
