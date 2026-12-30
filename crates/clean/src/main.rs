#![cfg_attr(not(test), windows_subsystem = "windows")]
use std::ffi::c_void;
use pilune_platform::elevation::Ask;
use std::process::ExitCode;
use windows::{
    Win32::{
        Foundation::*,
        Security::*,
        Storage::FileSystem::*,
        System::{
            Environment::*, LibraryLoader::*, Memory::SetSystemFileCacheSize,
            RemoteDesktop::ProcessIdToSessionId,
            SystemInformation::{GetSystemDirectoryW, GetWindowsDirectoryW},
            Threading::*,
            WindowsProgramming::DRIVE_FIXED,
        },
        UI::WindowsAndMessaging::{
            GA_ROOT, GetAncestor, GetWindowThreadProcessId, IsWindow, IsWindowVisible, PostMessageW, WM_CLOSE,
        },
    },
    core::{BOOL, Error, PCWSTR, PWSTR, Result},
};

/// Các tiến trình hệ thống cốt lõi và chính Pilune: tuyệt đối không đóng hay buộc tắt bằng quyền cao.
const CRITICAL_PROCESSES: &[&str] = &[
    "csrss.exe",
    "wininit.exe",
    "winlogon.exe",
    "services.exe",
    "lsass.exe",
    "lsaiso.exe",
    "smss.exe",
    "svchost.exe",
    "dwm.exe",
    "fontdrvhost.exe",
    "sihost.exe",
    "taskhostw.exe",
    "ntoskrnl.exe",
    "system",
    "registry",
    "memory compression",
    "audiodg.exe",
    "ctfmon.exe",
    "runtimebroker.exe",
    "searchindexer.exe",
    "securityhealthservice.exe",
    "msmpeng.exe",
    "explorer.exe",
    "tasba.exe",
    "tasba-clean.exe",
    "pilune-helper.exe",
];

#[derive(Clone, Debug, PartialEq, Eq)]
enum Command {
    Zones(Vec<u8>),
    Close { hwnd: usize, pid: u32 },
    Kill { pid: u32, start: u64 },
}

fn parse_positive_u64(s: &str) -> Option<u64> {
    let bytes = s.as_bytes();
    if bytes.is_empty() || bytes[0] == b'0' || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    s.parse::<u64>().ok().filter(|&v| v > 0)
}

fn parse_command(args: &[&str]) -> Result<Command> {
    match args {
        [list] => {
            let mut selected = [false; 9];
            for token in list.split(',') {
                let [n @ b'2'..=b'8'] = token.as_bytes() else {
                    return Err(E_INVALIDARG.into());
                };
                if std::mem::replace(&mut selected[(n - b'0') as usize], true) {
                    return Err(E_INVALIDARG.into());
                }
            }
            let zones = (2..=8).filter(|&z| selected[z as usize]).collect();
            Ok(Command::Zones(zones))
        }
        ["--close", hwnd_s, pid_s] => {
            let hwnd = parse_positive_u64(hwnd_s)
                .and_then(|v| usize::try_from(v).ok())
                .ok_or_else(|| Error::from(E_INVALIDARG))?;
            let pid = parse_positive_u64(pid_s)
                .and_then(|v| u32::try_from(v).ok())
                .filter(|&p| p > 4)
                .ok_or_else(|| Error::from(E_INVALIDARG))?;
            Ok(Command::Close { hwnd, pid })
        }
        ["--kill", pid_s, start_s] => {
            let pid = parse_positive_u64(pid_s)
                .and_then(|v| u32::try_from(v).ok())
                .filter(|&p| p > 4)
                .ok_or_else(|| Error::from(E_INVALIDARG))?;
            let start = parse_positive_u64(start_s).ok_or_else(|| Error::from(E_INVALIDARG))?;
            Ok(Command::Kill { pid, start })
        }
        _ => Err(E_INVALIDARG.into()),
    }
}

fn is_in_windows_dir(exe: &str, windows_dir: &str) -> bool {
    let norm = |s: &str| {
        let s = s.strip_prefix(r"\\?\").unwrap_or(s);
        s.replace('/', "\\").trim_end_matches('\\').to_ascii_lowercase()
    };
    let win = norm(windows_dir);
    if win.is_empty() {
        return true;
    }
    let path = norm(exe);
    if path.is_empty() {
        return true;
    }
    path == win
        || path
            .strip_prefix(&win)
            .is_some_and(|rest| rest.starts_with('\\'))
}

fn is_protected_close_path(exe: &str) -> bool {
    let trimmed = exe.trim();
    if trimmed.is_empty() {
        return true;
    }
    let name = trimmed.rsplit(['\\', '/']).next().unwrap_or(trimmed);
    CRITICAL_PROCESSES
        .iter()
        .any(|bad| name.eq_ignore_ascii_case(bad))
}

fn is_protected_kill_path(exe: &str, windows_dir: &str) -> bool {
    is_protected_close_path(exe) || is_in_windows_dir(exe, windows_dir)
}

#[allow(clippy::too_many_arguments)]
fn verify_kill_policy(
    pid: u32,
    self_pid: u32,
    my_session: u32,
    target_session: u32,
    critical: bool,
    actual_start: u64,
    expected_start: u64,
    exe: &str,
    windows_dir: &str,
) -> Result<()> {
    if pid <= 4
        || pid == self_pid
        || my_session == 0
        || target_session != my_session
        || critical
        || expected_start == 0
        || actual_start != expected_start
        || is_protected_kill_path(exe, windows_dir)
    {
        return Err(E_ACCESSDENIED.into());
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn verify_close_policy(
    hwnd: usize,
    is_window: bool,
    is_root: bool,
    actual_pid: u32,
    expected_pid: u32,
    self_pid: u32,
    my_session: u32,
    target_session: u32,
    critical: bool,
    exe: &str,
) -> Result<()> {
    if hwnd == 0
        || !is_window
        || !is_root
        || expected_pid <= 4
        || expected_pid == self_pid
        || actual_pid != expected_pid
        || my_session == 0
        || target_session != my_session
        || critical
        || is_protected_close_path(exe)
    {
        return Err(E_ACCESSDENIED.into());
    }
    Ok(())
}

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0.0.is_null() {
            // SAFETY: Handle thuộc sở hữu riêng của OwnedHandle.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

fn windows_dir() -> Result<String> {
    let mut buf = [0u16; 32768];
    // SAFETY: GetWindowsDirectoryW đọc thư mục Windows trực tiếp từ hệ điều hành, không dùng biến môi trường.
    let n = unsafe { GetWindowsDirectoryW(Some(&mut buf)) } as usize;
    if n == 0 || n >= buf.len() {
        return Err(E_FAIL.into());
    }
    Ok(String::from_utf16_lossy(&buf[..n]))
}

fn session_of(pid: u32) -> Result<u32> {
    let mut session = 0u32;
    // SAFETY: `session` là biến hợp lệ trên stack.
    unsafe { ProcessIdToSessionId(pid, &mut session)? };
    Ok(session)
}

fn process_start_time(h: HANDLE) -> Result<u64> {
    let (mut c, mut e, mut k, mut u) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    // SAFETY: `h` là handle tiến trình còn sống có quyền PROCESS_QUERY_LIMITED_INFORMATION.
    unsafe { GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u)? };
    Ok((u64::from(c.dwHighDateTime) << 32) | u64::from(c.dwLowDateTime))
}

fn process_is_critical(h: HANDLE) -> Result<bool> {
    let mut crit = BOOL(0);
    // SAFETY: `h` còn sống và `crit` nằm trên stack.
    unsafe { IsProcessCritical(h, &mut crit)? };
    Ok(crit.as_bool())
}

fn process_exe_path(h: HANDLE) -> Result<String> {
    let mut buf = vec![0u16; 32768];
    let mut len = buf.len() as u32;
    // SAFETY: `buf` đủ `len` phần tử UTF-16 cho QueryFullProcessImageNameW.
    unsafe { QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len)? };
    Ok(String::from_utf16_lossy(&buf[..len as usize]))
}

fn current() -> HANDLE {
    // SAFETY: Handle giả của chính tiến trình, không cần đóng.
    unsafe { GetCurrentProcess() }
}

fn same_user(process: HANDLE) -> Result<bool> {
    let (me, other) = (pilune_platform::clean::owner(current())?, pilune_platform::clean::owner(process)?);
    // SAFETY: Hai bộ đệm giữ TOKEN_USER và SID còn sống trong hàm này.
    unsafe {
        Ok(EqualSid((*me.as_ptr().cast::<TOKEN_USER>()).User.Sid, (*other.as_ptr().cast::<TOKEN_USER>()).User.Sid).is_ok())
    }
}

fn close_window(hwnd_raw: usize, expected_pid: u32) -> Result<()> {
    let self_pid = std::process::id();
    let my_session = session_of(self_pid)?;
    let hwnd = HWND(hwnd_raw as *mut c_void);
    // SAFETY: Kiểm tra tính hợp lệ, cửa sổ gốc và PID hiện tại của HWND trước khi mở tiến trình.
    let (is_win, is_root, actual_pid) = unsafe {
        let is_win = IsWindow(Some(hwnd)).as_bool();
        // Cửa sổ ẩn không phải thứ người dùng bấm đóng được.
        let is_root = is_win && GetAncestor(hwnd, GA_ROOT) == hwnd && IsWindowVisible(hwnd).as_bool();
        let mut pid = 0u32;
        if is_win {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        (is_win, is_root, pid)
    };
    if !is_win || !is_root || actual_pid != expected_pid || expected_pid <= 4 || expected_pid == self_pid {
        return Err(E_ACCESSDENIED.into());
    }
    let target_session = session_of(expected_pid)?;
    // SAFETY: Mở tiến trình chỉ để kiểm tra danh tính và cờ tiến trình hệ thống trọng yếu.
    let proc_h = OwnedHandle(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, expected_pid)? });
    // Chỉ đóng app của chính người đang dùng, không đụng tới cửa sổ của Windows hay của tài khoản khác.
    if !same_user(proc_h.0)? {
        return Err(E_ACCESSDENIED.into());
    }
    let critical = process_is_critical(proc_h.0)?;
    let exe = process_exe_path(proc_h.0)?;
    verify_close_policy(
        hwnd_raw,
        is_win,
        is_root,
        actual_pid,
        expected_pid,
        self_pid,
        my_session,
        target_session,
        critical,
        &exe,
    )?;
    // Kiểm tra lại ngay trước khi gửi WM_CLOSE để tránh cửa sổ vừa đổi chủ.
    let mut recheck_pid = 0u32;
    // SAFETY: Đọc lại PID và gửi WM_CLOSE bất đồng bộ sau khi đã xác minh đầy đủ chính sách an toàn.
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() {
            return Err(E_ACCESSDENIED.into());
        }
        GetWindowThreadProcessId(hwnd, Some(&mut recheck_pid));
        if recheck_pid != expected_pid {
            return Err(E_ACCESSDENIED.into());
        }
        PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0))
    }
}

fn kill_process(pid: u32, expected_start: u64) -> Result<()> {
    let self_pid = std::process::id();
    if pid <= 4 || pid == self_pid || expected_start == 0 {
        return Err(E_ACCESSDENIED.into());
    }
    let my_session = session_of(self_pid)?;
    let target_session = session_of(pid)?;
    let win_dir = windows_dir()?;
    // SAFETY: Mở tiến trình để kiểm tra giờ khởi động, cờ critical và đường dẫn trước khi quyết định tắt.
    let proc_h = OwnedHandle(unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | PROCESS_SYNCHRONIZE,
            false,
            pid,
        )?
    });
    let actual_start = process_start_time(proc_h.0)?;
    let critical = process_is_critical(proc_h.0)?;
    let exe = process_exe_path(proc_h.0)?;
    verify_kill_policy(
        pid,
        self_pid,
        my_session,
        target_session,
        critical,
        actual_start,
        expected_start,
        &exe,
        &win_dir,
    )?;
    if process_start_time(proc_h.0)? != expected_start {
        return Err(E_ACCESSDENIED.into());
    }
    // SAFETY: Đã xác minh đúng PID, đúng giờ khởi động, cùng phiên đăng nhập và không phải tiến trình hệ thống.
    unsafe {
        TerminateProcess(proc_h.0, 1)?;
        WaitForSingleObject(proc_h.0, 2_000);
    }
    Ok(())
}

fn isolate() -> Result<()> {
    // SAFETY: Chạy trước khi tạo luồng; bảng biến do Windows cấp, trả lại ngay sau khi chép.
    unsafe {
        SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)?;
        // Không tin biến môi trường phía gọi đặt: thay bằng bộ biến của hệ thống. Windows từ chối bảng rỗng.
        let mut env = std::ptr::null_mut();
        CreateEnvironmentBlock(&mut env, None, false)?;
        let set = SetEnvironmentStringsW(PCWSTR(env.cast())).ok();
        let _ = DestroyEnvironmentBlock(env);
        set?;
        let mut dir = [0; 32768];
        let n = GetSystemDirectoryW(Some(&mut dir)) as usize;
        if n == 0 || n >= dir.len() {
            return Err(E_FAIL.into());
        }
        SetCurrentDirectoryW(PCWSTR(dir.as_ptr())).ok()
    }
}

fn privileged(name: PCWSTR, run: impl FnOnce() -> Result<()>) -> Result<()> {
    // SAFETY: Token riêng của helper, chỉ điều chỉnh một quyền, đóng cả khi có lỗi.
    unsafe {
        let mut luid = LUID::default();
        LookupPrivilegeValueW(None, name, &mut luid)?;
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES, &mut token)?;
        let adjust = |attr| {
            let state = TOKEN_PRIVILEGES {
                PrivilegeCount: 1,
                Privileges: [LUID_AND_ATTRIBUTES {
                    Luid: luid,
                    Attributes: attr,
                }],
            };
            AdjustTokenPrivileges(token, false, Some(&state), 0, None, None)?;
            GetLastError().ok()
        };
        let result = adjust(SE_PRIVILEGE_ENABLED).and_then(|_| {
            let result = run();
            adjust(TOKEN_PRIVILEGES_ATTRIBUTES(0))?;
            result
        });
        CloseHandle(token)?;
        result
    }
}

// Chỉ mở thiết bị đĩa cố định theo GUID Windows trả về, không đọc file.
fn flush_volumes() -> Result<()> {
    // SAFETY: Bộ đệm đủ cho tên volume; bỏ dấu gạch cuối khi mở thiết bị, đóng từng handle.
    unsafe {
        let mut buf = [0; 128];
        let find = FindFirstVolumeW(&mut buf)?;
        let result = (|| {
            loop {
                if GetDriveTypeW(PCWSTR(buf.as_ptr())) == DRIVE_FIXED {
                    let end = buf
                        .iter()
                        .position(|&x| x == 0)
                        .ok_or(Error::from(E_FAIL))?;
                    if end == 0 || buf[end - 1] != 92 {
                        return Err(E_FAIL.into());
                    }
                    buf[end - 1] = 0;
                    let disk = CreateFileW(
                        PCWSTR(buf.as_ptr()),
                        GENERIC_WRITE.0,
                        FILE_SHARE_READ | FILE_SHARE_WRITE,
                        None,
                        OPEN_EXISTING,
                        FILE_FLAGS_AND_ATTRIBUTES(0),
                        None,
                    )?;
                    let flushed = FlushFileBuffers(disk);
                    CloseHandle(disk)?;
                    flushed?;
                }
                if let Err(e) = FindNextVolumeW(find, &mut buf) {
                    return if e.code() == ERROR_NO_MORE_FILES.to_hresult() {
                        Ok(())
                    } else {
                        Err(e)
                    };
                }
            }
        })();
        FindVolumeClose(find)?;
        result
    }
}

// Nguồn ABI: phnt/ntexapi.h, SYSTEM_INFORMATION_CLASS, SYSTEM_MEMORY_LIST_COMMAND, MEMORY_COMBINE_INFORMATION.
#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtSetSystemInformation(class: u32, data: *mut std::ffi::c_void, len: u32) -> NTSTATUS;
}
#[repr(C)]
#[derive(Default)]
struct Combine {
    handle: usize,
    pages: usize,
}

fn run(zone: u8) -> Result<()> {
    // SAFETY: Mỗi lớp nhận đúng kiểu và kích thước trong suốt lời gọi đồng bộ.
    unsafe {
        match zone {
            2 => privileged(SE_INCREASE_QUOTA_NAME, || {
                SetSystemFileCacheSize(usize::MAX, usize::MAX, 0)
            }),
            3 => flush_volumes(),
            4..=6 => privileged(SE_PROF_SINGLE_PROCESS_NAME, || {
                let mut command = u32::from(zone) - 1;
                NtSetSystemInformation(80, (&raw mut command).cast(), 4).ok()
            }),
            7 => NtSetSystemInformation(155, std::ptr::null_mut(), 0).ok(),
            8 => privileged(SE_PROF_SINGLE_PROCESS_NAME, || {
                let mut data = Combine::default();
                NtSetSystemInformation(130, (&raw mut data).cast(), size_of::<Combine>() as u32)
                    .ok()
            }),
            _ => Err(E_INVALIDARG.into()),
        }
    }
}

fn main() -> ExitCode {
    if isolate().is_err() {
        return ExitCode::FAILURE;
    }
    let raw: Vec<_> = std::env::args_os().skip(1).collect();
    let Some(strs) = raw.iter().map(|s| s.to_str()).collect::<Option<Vec<&str>>>() else {
        return ExitCode::FAILURE;
    };
    if let ["--terminal", name, pid] = strs.as_slice() {
        return if pilune_platform::term::serve_admin(name, pid).is_ok() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    if strs.as_slice() == ["--serve"] {
        return match pilune_platform::elevation::serve(|ask| match ask {
            Ask::Close(hwnd, pid) => close_window(hwnd as usize, pid).is_ok(),
            Ask::Zones(zones) => zones.into_iter().all(|z| run(z).is_ok()),
        }) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => ExitCode::from(3),
            Err(_) => ExitCode::FAILURE,
        };
    }
    if let [mode @ ("--install-helper" | "--remove-helper"), sid] = strs.as_slice() {
        return if pilune_platform::clean::setup_helper(*mode == "--install-helper", sid).is_ok() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    if let ["--clean", name, pid] = strs.as_slice() {
        return if pilune_platform::sweep::admin::serve(name, pid).is_some() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    if let ["--startup", name, pid] = strs.as_slice() {
        return if pilune_platform::taskmgr::startup::serve_admin(name, pid).is_some() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    let done = parse_command(&strs).and_then(|cmd| match cmd {
        Command::Zones(zones) => zones.into_iter().try_for_each(run),
        Command::Close { hwnd, pid } => close_window(hwnd, pid),
        Command::Kill { pid, start } => kill_process(pid, start),
    });
    if done.is_ok()
    {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_before_any_action() {
        for args in [
            vec![],
            vec!["2", "3"],
            vec!["2,9"],
            vec!["1"],
            vec![""],
            vec!["2,"],
            vec!["2,2"],
            vec!["02"],
            vec!["-2"],
            vec!["2, 3"],
            vec!["2,3/a"],
            vec!["--close"],
            vec!["--close", "100"],
            vec!["--close", "100", "200", "300"],
            vec!["--close", "0", "200"],
            vec!["--close", "0100", "200"],
            vec!["--close", "100", "0"],
            vec!["--close", "100", "4"],
            vec!["--close", "100", "0200"],
            vec!["--close", "+100", "200"],
            vec!["--close", "-100", "200"],
            vec!["--close", "0x64", "200"],
            vec!["--close", "100 ", "200"],
            vec!["--kill"],
            vec!["--kill", "200"],
            vec!["--kill", "200", "300", "400"],
            vec!["--kill", "0", "300"],
            vec!["--kill", "4", "300"],
            vec!["--kill", "0200", "300"],
            vec!["--kill", "200", "0"],
            vec!["--kill", "200", "0300"],
            vec!["--kill", "+200", "300"],
            vec!["--kill", "200", "-300"],
            vec!["--kill", "4294967296", "300"],
            vec!["--kill", "200", "abc"],
            vec!["--other", "100", "200"],
            vec!["--task", "--terminal", "abc", "123"],
            vec!["--terminal", "abc", "123"],
            vec!["-dong", "100", "200"],
            vec!["--task", "--clean","abc","123"],
            vec!["--task", "--startup","abc","123"],
            vec!["--task"],
            vec!["--task", "--kill", "200", "300"],
            vec!["--task", "--task", "2"],
            vec!["2", "--task"],
        ] {
            assert!(parse_command(&args).is_err(), "phải từ chối {args:?}");
        }
    }

    #[test]
    fn ordered_and_valid_close_and_kill_commands() {
        assert_eq!(parse_command(&["8,2,6"]).unwrap(), Command::Zones(vec![2, 6, 8]));
        assert_eq!(
            parse_command(&["--close", "65536", "4321"]).unwrap(),
            Command::Close { hwnd: 65536, pid: 4321 }
        );
        assert_eq!(
            parse_command(&["--kill", "4321", "133500000000000000"]).unwrap(),
            Command::Kill { pid: 4321, start: 133_500_000_000_000_000 }
        );
    }

    #[test]
    fn rejects_critical_and_windows_paths() {
        for bad in [
            r"C:\Windows\System32\csrss.exe",
            r"C:\Windows\System32\lsass.exe",
            r"C:\Windows\System32\winlogon.exe",
            r"C:\Windows\System32\dwm.exe",
            r"C:\Windows\System32\svchost.exe",
            r"C:\Windows\System32\services.exe",
            r"C:\Windows\System32\smss.exe",
            r"C:\Windows\System32\wininit.exe",
            r"C:\Windows\explorer.exe",
            r"C:\Program Files\Tasba\tasba.exe",
            r"C:\Program Files\Tasba\tasba-clean.exe",
        ] {
            assert!(is_protected_close_path(bad), "phải chặn đóng {bad}");
            assert!(is_protected_kill_path(bad, r"C:\Windows"), "phải chặn buộc tắt {bad}");
        }
        // Đóng nhẹ cho phép cửa sổ quyền quản trị trong Windows (như cmd, regedit), nhưng buộc tắt phải chặn.
        assert!(!is_protected_close_path(r"C:\Windows\System32\cmd.exe"));
        assert!(is_protected_kill_path(r"C:\Windows\System32\cmd.exe", r"C:\Windows"));
        assert!(is_protected_kill_path(r"c:\windows\regedit.exe", r"C:\Windows\"));
        assert!(!is_protected_kill_path(r"C:\WindowsBackup\app.exe", r"C:\Windows"));
        assert!(!is_protected_kill_path(r"C:\Program Files\App\app.exe", r"C:\Windows"));
    }

    #[test]
    fn policy_rejects_every_unsafe_close_and_kill_case() {
        let ok_app = r"C:\Program Files\Tool\tool.exe";
        assert!(verify_close_policy(1234, true, true, 500, 500, 999, 1, 1, false, ok_app).is_ok());
        assert!(verify_close_policy(0, true, true, 500, 500, 999, 1, 1, false, ok_app).is_err());
        assert!(verify_close_policy(1234, false, true, 500, 500, 999, 1, 1, false, ok_app).is_err());
        assert!(verify_close_policy(1234, true, false, 500, 500, 999, 1, 1, false, ok_app).is_err());
        assert!(verify_close_policy(1234, true, true, 501, 500, 999, 1, 1, false, ok_app).is_err());
        assert!(verify_close_policy(1234, true, true, 999, 999, 999, 1, 1, false, ok_app).is_err());
        assert!(verify_close_policy(1234, true, true, 4, 4, 999, 1, 1, false, ok_app).is_err());
        assert!(verify_close_policy(1234, true, true, 500, 500, 999, 1, 0, false, ok_app).is_err());
        assert!(verify_close_policy(1234, true, true, 500, 500, 999, 1, 2, false, ok_app).is_err());
        assert!(verify_close_policy(1234, true, true, 500, 500, 999, 1, 1, true, ok_app).is_err());
        assert!(verify_close_policy(1234, true, true, 500, 500, 999, 1, 1, false, r"C:\Windows\explorer.exe").is_err());

        assert!(verify_kill_policy(500, 999, 1, 1, false, 777, 777, ok_app, r"C:\Windows").is_ok());
        assert!(verify_kill_policy(4, 999, 1, 1, false, 777, 777, ok_app, r"C:\Windows").is_err());
        assert!(verify_kill_policy(999, 999, 1, 1, false, 777, 777, ok_app, r"C:\Windows").is_err());
        assert!(verify_kill_policy(500, 999, 1, 0, false, 777, 777, ok_app, r"C:\Windows").is_err());
        assert!(verify_kill_policy(500, 999, 1, 2, false, 777, 777, ok_app, r"C:\Windows").is_err());
        assert!(verify_kill_policy(500, 999, 1, 1, true, 777, 777, ok_app, r"C:\Windows").is_err());
        assert!(verify_kill_policy(500, 999, 1, 1, false, 778, 777, ok_app, r"C:\Windows").is_err());
        assert!(verify_kill_policy(500, 999, 1, 1, false, 777, 0, ok_app, r"C:\Windows").is_err());
        assert!(verify_kill_policy(500, 999, 1, 1, false, 777, 777, r"C:\Windows\System32\cmd.exe", r"C:\Windows").is_err());
        assert!(verify_kill_policy(500, 999, 1, 1, false, 777, 777, r"C:\Windows\explorer.exe", r"C:\Windows").is_err());
    }

    #[test]
    fn live_close_and_kill_reject_invalid_targets_and_wrong_start_time() {
        use std::os::windows::process::CommandExt;

        let self_pid = std::process::id();
        assert!(close_window(0, self_pid).is_err());
        assert!(close_window(12345, self_pid).is_err());
        assert!(kill_process(self_pid, 1).is_err());
        assert!(kill_process(4, 1).is_err());

        // Tự mở một tiến trình ẩn không cửa sổ trong thư mục Windows để kiểm tra từ chối cả sai giờ khởi động
        // lẫn từ chối tiến trình nằm trong thư mục Windows, rồi tự dọn sạch.
        let mut child = std::process::Command::new("cmd.exe")
            .args(["/c", "ping", "-n", "15", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW.0)
            .spawn()
            .expect("tạo tiến trình thử");
        let pid = child.id();
        // SAFETY: Mở tiến trình con vừa tự tạo để đọc giờ khởi động thật.
        let h = OwnedHandle(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).unwrap() });
        let real_start = process_start_time(h.0).unwrap();
        // Sai giờ khởi động -> từ chối.
        assert!(kill_process(pid, real_start.saturating_add(1)).is_err());
        // Đúng giờ khởi động nhưng là cmd.exe trong thư mục Windows -> vẫn phải từ chối.
        assert!(kill_process(pid, real_start).is_err());
        // Tiến trình con vẫn còn sống cho tới khi chính bài test dọn.
        assert!(child.try_wait().unwrap().is_none());
        let _ = child.kill();
        let _ = child.wait();
    }
}
