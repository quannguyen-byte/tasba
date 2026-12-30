//! Tạo và gửi chuỗi tin bấm chuột / phím về cửa sổ sở hữu icon khay.

use pilune_core::data::{Rect, TrayClick};
use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, HWND, LPARAM, WAIT_OBJECT_0, WPARAM};
use windows::Win32::System::SystemInformation::GetWindowsDirectoryW;
use windows::Win32::System::Threading::{
    GetProcessId, GetProcessTimes, OpenProcess, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
};
use windows::Win32::UI::Shell::{
    NIN_POPUPCLOSE, NIN_POPUPOPEN, NIN_SELECT, NINF_KEY, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, EnumWindows, GW_OWNER, GetWindow, GetWindowThreadProcessId,
    IsIconic, IsWindow, IsWindowVisible, PostMessageW, SW_RESTORE, SW_SHOWNORMAL,
    SetForegroundWindow, ShowWindow, WM_CLOSE, WM_CONTEXTMENU, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_USER,
};
use windows::core::{BOOL, PCWSTR, PWSTR, w};

/// Dựng danh sách `(wParam, lParam)` theo phiên bản giao thức khay của ứng dụng (0, 3 hoặc 4).
pub fn click_messages(
    version: u32,
    click: TrayClick,
    uid: u32,
    x: i16,
    y: i16,
) -> Vec<(usize, isize)> {
    use TrayClick::*;
    let events: &[u32] = match click {
        Left if version >= 3 => &[WM_LBUTTONDOWN, WM_LBUTTONUP, NIN_SELECT],
        Left | KeySelect if version < 3 => &[WM_LBUTTONDOWN, WM_LBUTTONUP],
        Right if version >= 3 => &[WM_RBUTTONDOWN, WM_RBUTTONUP, WM_CONTEXTMENU],
        Right | KeyMenu if version < 3 => &[WM_RBUTTONDOWN, WM_RBUTTONUP],
        Middle => &[WM_MBUTTONDOWN, WM_MBUTTONUP],
        Double => &[WM_LBUTTONDOWN, WM_LBUTTONUP, WM_LBUTTONDBLCLK, WM_LBUTTONUP],
        KeySelect => &[NIN_SELECT | NINF_KEY],
        KeyMenu => &[WM_CONTEXTMENU],
        HoverIn if version == 4 => &[NIN_POPUPOPEN],
        HoverOut if version == 4 => &[NIN_POPUPCLOSE],
        _ => &[],
    };
    events
        .iter()
        .map(|&e| {
            if version == 4 {
                (x as u16 as usize | ((y as u16 as usize) << 16), ((uid << 16) | e) as isize)
            } else {
                (uid as usize, e as isize)
            }
        })
        .collect()
}

/// Tâm của ô icon tính theo toạ độ màn hình.
pub fn click_point(at: Rect) -> (i16, i16) {
    let cx = at.x.saturating_add(at.w / 2).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
    let cy = at.y.saturating_add(at.h / 2).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
    (cx, cy)
}

/// Cấp quyền lên trước ngay trước khi gửi tin bấm cho icon thật, để menu của app đóng đúng khi bấm ra ngoài.
pub fn send_live_click(
    hwnd_raw: isize,
    callback: u32,
    version: u32,
    uid: u32,
    click: TrayClick,
    at: Rect,
) -> bool {
    if callback < WM_USER || hwnd_raw == 0 {
        return false;
    }
    let hwnd = HWND(hwnd_raw as _);
    // SAFETY: Kiểm tra HWND còn hợp lệ, lấy PID sở hữu, cấp quyền lên trước rồi gửi mã callback nguyên vẹn.
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() {
            return false;
        }
        let mut owner = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut owner));
        if owner == 0 {
            return false;
        }
        let (x, y) = click_point(at);
        let messages = click_messages(version, click, uid, x, y);
        if messages.is_empty() {
            return false;
        }
        if !matches!(click, TrayClick::HoverIn | TrayClick::HoverOut) {
            let _ = AllowSetForegroundWindow(owner);
        }
        messages
            .into_iter()
            .all(|(a, b)| PostMessageW(Some(hwnd), callback, WPARAM(a), LPARAM(b)).is_ok())
    }
}

/// Chỉ kích hoạt app fallback khi người dùng bấm chọn thật, bỏ qua sự kiện rê chuột.
pub fn should_open_fallback(click: TrayClick) -> bool {
    matches!(
        click,
        TrayClick::Left
            | TrayClick::Double
            | TrayClick::Right
            | TrayClick::KeySelect
            | TrayClick::KeyMenu
    )
}

struct FindWin {
    pid: u32,
    found: Option<HWND>,
}

unsafe extern "system" fn enum_pid_window(h: HWND, l: LPARAM) -> BOOL {
    // SAFETY: Con trỏ tới `FindWin` nằm trên ngăn xếp trong suốt lời gọi đồng bộ `EnumWindows`.
    let ctx = unsafe { &mut *(l.0 as *mut FindWin) };
    let mut wpid = 0u32;
    // SAFETY: Chỉ đọc PID, trạng thái hiện và chủ sở hữu của cửa sổ do Windows truyền vào.
    unsafe {
        GetWindowThreadProcessId(h, Some(&mut wpid));
        if wpid == ctx.pid
            && IsWindowVisible(h).as_bool()
            && GetWindow(h, GW_OWNER).unwrap_or_default().0.is_null()
        {
            ctx.found = Some(h);
            return BOOL(0);
        }
    }
    BOOL(1)
}

/// Đưa cửa sổ đang mở của app chạy quyền quản trị lên trước; trả `false` nếu cần mở lại file chạy.
pub fn focus_pid_window(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let mut ctx = FindWin { pid, found: None };
    // SAFETY: Truyền con trỏ hợp lệ tới `ctx` sống hết thời gian `EnumWindows`.
    unsafe {
        let _ = AllowSetForegroundWindow(pid);
        let _ = EnumWindows(Some(enum_pid_window), LPARAM(std::ptr::from_mut(&mut ctx) as isize));
        if let Some(h) = ctx.found {
            if IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            }
            let _ = SetForegroundWindow(h);
            return true;
        }
    }
    false
}

/// Mở app theo đường dẫn file chạy đã lưu trong registry (chạy trên luồng khay để không chặn giao diện).
pub fn launch_fallback_path(path: &str) {
    if path.is_empty() {
        return;
    }
    let wide: Vec<u16> = path.encode_utf16().chain([0]).collect();
    // SAFETY: Chuỗi đường dẫn UTF-16 kết thúc NUL sống suốt lời gọi `ShellExecuteW`.
    unsafe {
        let _ = ShellExecuteW(None, w!("open"), PCWSTR(wide.as_ptr()), None, None, SW_SHOWNORMAL);
    }
}

fn normalize_win_path(raw: &str) -> String {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix(r"\\?\")
        .or_else(|| trimmed.strip_prefix(r"\??\"))
        .unwrap_or(trimmed);
    stripped.replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

/// Kiểm tra đường dẫn file chạy có nằm trong thư mục Windows hay không (so không phân biệt hoa thường, giữ ranh giới `\`).
pub(crate) fn is_in_windows_dir(exe_path: &str, windows_dir: &str) -> bool {
    let path = normalize_win_path(exe_path);
    let win = normalize_win_path(windows_dir);
    if path.is_empty() || win.is_empty() {
        return false;
    }
    path == win
        || path
            .strip_prefix(&win)
            .is_some_and(|rest| rest.starts_with('\\'))
}

pub(crate) fn can_kill_process(
    pid: u32,
    self_pid: u32,
    exe_path: Option<&str>,
    windows_dir: &str,
    start_time: Option<u64>,
) -> bool {
    if pid == 0 || pid == self_pid || start_time.is_none() {
        return false;
    }
    let Some(path) = exe_path.map(str::trim).filter(|p| !p.is_empty()) else {
        return false;
    };
    !is_in_windows_dir(path, windows_dir)
}

/// Quyết định có gọi `TerminateProcess` sau khi chờ 2 giây hay không.
pub(crate) fn should_force_terminate(
    exited: bool,
    actual_pid: u32,
    expected_pid: u32,
    actual_start: Option<u64>,
    expected_start: u64,
    in_windows_dir: bool,
) -> bool {
    !exited
        && expected_pid != 0
        && actual_pid == expected_pid
        && actual_start == Some(expected_start)
        && !in_windows_dir
}

pub(crate) fn windows_dir() -> String {
    let mut buf = [0u16; 260];
    // SAFETY: Đọc đường dẫn thư mục Windows vào bộ đệm cục bộ cố định.
    let len = unsafe { GetWindowsDirectoryW(Some(&mut buf)) } as usize;
    if len > 0 && len <= buf.len() {
        String::from_utf16_lossy(&buf[..len])
    } else {
        r"C:\Windows".to_string()
    }
}

fn handle_start_time(h: HANDLE) -> Option<u64> {
    let (mut c, mut e, mut k, mut u) =
        (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    // SAFETY: `h` là handle tiến trình hợp lệ có quyền đọc thông tin tối thiểu.
    unsafe { GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u).ok()? };
    Some((u64::from(c.dwHighDateTime) << 32) | u64::from(c.dwLowDateTime))
}

fn handle_image_path(h: HANDLE) -> Option<String> {
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: `h` là handle tiến trình hợp lệ, `buf` đủ `len` ký tự UTF-16.
    unsafe {
        QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len)
            .ok()?;
    }
    Some(String::from_utf16_lossy(&buf[..len as usize]))
}

pub(crate) fn process_start_time(pid: u32) -> Option<u64> {
    if pid == 0 {
        return None;
    }
    // SAFETY: Mở tiến trình chỉ để đọc giờ khởi động và đóng handle ngay.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let t = handle_start_time(h);
        let _ = CloseHandle(h);
        t
    }
}

struct ClosePidWins {
    pid: u32,
    wins: Vec<HWND>,
}

unsafe extern "system" fn collect_pid_windows(h: HWND, l: LPARAM) -> BOOL {
    // SAFETY: `l` trỏ tới `ClosePidWins` sống trên ngăn xếp trong suốt `EnumWindows`.
    let ctx = unsafe { &mut *(l.0 as *mut ClosePidWins) };
    let mut wpid = 0u32;
    // SAFETY: Chỉ đọc PID sở hữu cửa sổ do Windows truyền vào.
    unsafe {
        GetWindowThreadProcessId(h, Some(&mut wpid));
        if wpid == ctx.pid && GetWindow(h, GW_OWNER).unwrap_or_default().0.is_null() {
            ctx.wins.push(h);
        }
    }
    BOOL(1)
}

/// Gửi `WM_CLOSE` cho cửa sổ của tiến trình trước; sau 2 giây còn chạy thì kiểm tra lại PID và giờ khởi động rồi tắt.
pub(crate) fn kill_process_verified(
    pid: u32,
    expected_start: u64,
    tray_hwnd: isize,
    win_dir: &str,
) -> bool {
    if pid == 0 || pid == std::process::id() {
        return false;
    }
    // SAFETY: Mở tiến trình với quyền đọc + chờ để kiểm tra danh tính trước khi gửi WM_CLOSE.
    let wait_h = match unsafe {
        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, false, pid)
    } {
        Ok(h) => h,
        Err(_) => return false,
    };
    let verified = {
        // SAFETY: `wait_h` là handle tiến trình đang mở.
        let actual_pid = unsafe { GetProcessId(wait_h) };
        let actual_start = handle_start_time(wait_h);
        let path = handle_image_path(wait_h);
        let in_win = path.as_deref().is_none_or(|p| is_in_windows_dir(p, win_dir));
        actual_pid == pid && actual_start == Some(expected_start) && !in_win
    };
    if !verified {
        // SAFETY: Đóng handle đã mở.
        unsafe {
            let _ = CloseHandle(wait_h);
        }
        return false;
    }

    let mut ctx = ClosePidWins { pid, wins: Vec::new() };
    // SAFETY: Thu thập cửa sổ thuộc `pid` rồi gửi `WM_CLOSE` bất đồng bộ.
    unsafe {
        let _ = EnumWindows(Some(collect_pid_windows), LPARAM(std::ptr::from_mut(&mut ctx) as isize));
        if tray_hwnd != 0 {
            let th = HWND(tray_hwnd as _);
            if IsWindow(Some(th)).as_bool() {
                let mut tpid = 0u32;
                GetWindowThreadProcessId(th, Some(&mut tpid));
                if tpid == pid && !ctx.wins.contains(&th) {
                    ctx.wins.push(th);
                }
            }
        }
        for w in ctx.wins {
            let _ = PostMessageW(Some(w), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }

    // Chờ tối đa 2 giây để ứng dụng tự đóng gọn.
    // SAFETY: `wait_h` còn sống và có quyền `PROCESS_SYNCHRONIZE`.
    let exited = unsafe { WaitForSingleObject(wait_h, 2_000) } == WAIT_OBJECT_0;
    // SAFETY: Đóng handle chờ trước khi mở lại handle có quyền kết thúc.
    unsafe {
        let _ = CloseHandle(wait_h);
    }
    if exited {
        return true;
    }

    // Sau 2 giây vẫn chạy: mở lại handle và kiểm tra lại PID + giờ khởi động + thư mục ngay trước khi tắt.
    // SAFETY: Mở tiến trình để xác minh lại lần cuối rồi gọi `TerminateProcess` nếu khớp hoàn toàn.
    unsafe {
        let Ok(term_h) = OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | PROCESS_SYNCHRONIZE,
            false,
            pid,
        ) else {
            return false;
        };
        let actual_pid = GetProcessId(term_h);
        let actual_start = handle_start_time(term_h);
        let path = handle_image_path(term_h);
        let in_win = path.as_deref().is_none_or(|p| is_in_windows_dir(p, win_dir));
        let ok = if should_force_terminate(false, actual_pid, pid, actual_start, expected_start, in_win) {
            let ended = TerminateProcess(term_h, 1).is_ok();
            if ended {
                let _ = WaitForSingleObject(term_h, 1_000);
            }
            ended
        } else {
            false
        };
        let _ = CloseHandle(term_h);
        ok
    }
}
