//! Cửa sổ xem YouTube: một cửa sổ Edge kiểu app, có hồ sơ riêng nên không lẫn với trình duyệt đang dùng.
//!
//! Bấm lần đầu thì mở, bấm nữa thì ẩn, bấm nữa thì hiện lại đúng chỗ đang xem.

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSessionManager as SessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as PlaybackStatus,
};
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, GW_OWNER, GetClassNameW, GetWindow, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId,
    HWND_MESSAGE, IsWindowVisible, SW_HIDE, SW_SHOW, ShowWindow,
};
use windows::core::{BOOL, Error, HSTRING, Result, w};

const HOME: &str = "https://www.youtube.com/";

/// Mở, ẩn hoặc hiện lại cửa sổ. `profile` là thư mục hồ sơ riêng của nó.
pub fn toggle(profile: &Path) -> Result<()> {
    let Some(hwnd) = browser(profile).and_then(window) else { return open(profile) };
    if crate::taskmgr::is_minimized_or_occluded(hwnd) {
        // SAFETY: Chỉ hiện một cửa sổ còn sống, handle cũ thì Windows bỏ qua.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
        // Lo cả việc bung ra khi đang thu nhỏ lẫn đưa lên trước.
        crate::apps::activate(hwnd.0 as isize);
        return Ok(());
    }
    // Dừng trước khi ẩn, vì ẩn rồi thì video vẫn chạy và vẫn kêu.
    let paused = pause(&title(hwnd));
    // SAFETY: Như trên, chỉ đổi trạng thái hiện.
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
    paused
}

/// Tình trạng cửa sổ, để thử trên máy thật.
#[doc(hidden)]
pub fn state(profile: &Path) -> &'static str {
    match browser(profile).map(window) {
        None => "no browser",
        Some(None) => "no window",
        // SAFETY: Chỉ đọc trạng thái hiện.
        Some(Some(hwnd)) if unsafe { IsWindowVisible(hwnd) }.as_bool() => "shown",
        Some(Some(_)) => "hidden",
    }
}

fn open(profile: &Path) -> Result<()> {
    // Edge cần vài giây mới có cửa sổ. Bấm thêm trong lúc chờ thì không mở cái thứ hai.
    static OPENED: Mutex<Option<Instant>> = Mutex::new(None);
    let mut opened = OPENED.lock().unwrap();
    if opened.is_some_and(|at| at.elapsed() < Duration::from_secs(4)) {
        return Ok(());
    }
    *opened = Some(Instant::now());
    let Some(edge) = edge() else { return crate::system::open_url(HOME) };
    let first = !profile.exists();
    let mut run = Command::new(edge);
    run.arg(format!("--app={HOME}")).arg(format!("--user-data-dir={}", profile.display()));
    run.args(["--no-first-run", "--no-default-browser-check", "--disable-background-mode", "--disable-sync"]);
    if first {
        // Từ lần sau Edge tự nhớ cỡ và chỗ người dùng đã đặt.
        run.arg("--window-size=1100,700");
    }
    run.spawn().map(drop).map_err(Error::from)
}

fn edge() -> Option<PathBuf> {
    ["ProgramFiles(x86)", "ProgramFiles", "LOCALAPPDATA"]
        .iter()
        .filter_map(std::env::var_os)
        .map(|root| Path::new(&root).join(r"Microsoft\Edge\Application\msedge.exe"))
        .find(|path| path.is_file())
}

/// Tiến trình đang giữ hồ sơ này. Trình duyệt nhân Chromium luôn có một cửa sổ ẩn mang tên thư mục hồ sơ
/// để lần mở sau tìm ra, nên cách này đúng cả khi Tasba vừa khởi động lại.
fn browser(profile: &Path) -> Option<u32> {
    let name = HSTRING::from(profile.as_os_str());
    let mut pid = 0;
    // SAFETY: Chuỗi sống suốt lời gọi, `pid` là biến cục bộ.
    unsafe {
        let hwnd = FindWindowExW(Some(HWND_MESSAGE), None, w!("Chrome_MessageWindow"), &name).ok()?;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    (pid != 0).then_some(pid)
}

struct Search {
    pid: u32,
    found: Option<HWND>,
}

fn window(pid: u32) -> Option<HWND> {
    let mut search = Search { pid, found: None };
    // SAFETY: `search` sống suốt lời gọi đồng bộ. Hàm gọi lại trả về sai để dừng sớm nên bỏ qua lỗi.
    unsafe {
        let _ = EnumWindows(Some(look), LPARAM((&raw mut search) as isize));
    }
    search.found
}

unsafe extern "system" fn look(hwnd: HWND, data: LPARAM) -> BOOL {
    // SAFETY: `data` trỏ tới `Search` trên ngăn xếp của `window`, các hàm khác chỉ đọc cửa sổ.
    unsafe {
        let search = &mut *(data.0 as *mut Search);
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid != search.pid || GetWindow(hwnd, GW_OWNER).is_ok_and(|owner| !owner.is_invalid()) {
            return true.into();
        }
        let mut class = [0u16; 32];
        let len = GetClassNameW(hwnd, &mut class) as usize;
        let mut r = RECT::default();
        let sized = GetWindowRect(hwnd, &mut r).is_ok() && r.right - r.left > 100 && r.bottom - r.top > 20;
        if String::from_utf16_lossy(&class[..len]) == "Chrome_WidgetWin_1" && sized && !title(hwnd).is_empty() {
            search.found = Some(HWND(hwnd.0.cast::<c_void>()));
            return false.into();
        }
    }
    true.into()
}

fn title(hwnd: HWND) -> String {
    let mut text = [0u16; 512];
    // SAFETY: Bộ đệm cục bộ, Windows không ghi quá độ dài của nó.
    let len = unsafe { GetWindowTextW(hwnd, &mut text) }.max(0) as usize;
    String::from_utf16_lossy(&text[..len])
}

/// Dừng đúng video trong cửa sổ này. Edge thường ngày cũng báo cùng tên app nên phải so cả tên video.
fn pause(window: &str) -> Result<()> {
    // SAFETY: Luồng này chỉ dùng cho việc này. Đã khởi tạo rồi thì báo lỗi vô hại.
    unsafe {
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    }
    for session in SessionManager::RequestAsync()?.join()?.GetSessions()? {
        let playing = session.GetPlaybackInfo().and_then(|i| i.PlaybackStatus()).is_ok_and(|s| s == PlaybackStatus::Playing);
        let source = session.SourceAppUserModelId().map(|s| s.to_string_lossy()).unwrap_or_default();
        if !playing {
            continue;
        }
        let song = session.TryGetMediaPropertiesAsync().and_then(|op| op.join()).and_then(|p| p.Title());
        if song.is_ok_and(|song| plays_in(&source, &song.to_string_lossy(), window)) {
            session.TryPauseAsync()?.join()?;
        }
    }
    Ok(())
}

fn plays_in(source: &str, song: &str, window: &str) -> bool {
    source.to_lowercase().contains("msedge") && !song.trim().is_empty() && window.contains(song.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pauses_only_the_video_in_its_own_window() {
        let window = "(3) Bài hát mới - YouTube";
        assert!(plays_in("MSEdge", "Bài hát mới", window));
        assert!(!plays_in("MSEdge", "Video khác", window));
        assert!(!plays_in("MSEdge", " ", window));
        assert!(!plays_in("Chrome", "Bài hát mới", window));
    }
}
