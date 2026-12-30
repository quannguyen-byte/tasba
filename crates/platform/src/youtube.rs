//! Cửa sổ xem YouTube: một cửa sổ Cốc Cốc kiểu app, có hồ sơ riêng nên không lẫn vào các tab đang mở.
//! Máy không có Cốc Cốc thì dùng Edge.
//!
//! Bấm lần đầu thì mở ngay cạnh nút, bấm nữa thì ẩn, bấm nữa thì hiện lại đúng chỗ đang xem.

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::Duration;

use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSessionManager as SessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as PlaybackStatus,
};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, GW_OWNER, GetClassNameW, GetSystemMetrics, GetWindow, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId,
    HWND_MESSAGE, IsIconic, IsWindowVisible, IsZoomed, PostMessageW, SM_CYVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_HIDE, SW_SHOW,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos,
    ShowWindow, WM_CLOSE,
};
use windows::core::{BOOL, Error, HSTRING, Result, w};

mod grow;
use grow::Cover;
pub use grow::Curve;

const HOME: &str = "https://www.youtube.com/";

/// Cỡ cửa sổ lúc mở, trước khi nhân tỉ lệ màn hình.
const SIZE: (i32, i32) = (960, 600);

/// Cỡ của khung lúc còn nằm trong nút.
const BUTTON: (i32, i32) = (120, 36);

/// Kiểu chuyển động của pill. Không có thì cửa sổ hiện và ẩn ngay.
pub struct Feel {
    pub open: Curve,
    pub close: Curve,
}

/// Mở, ẩn hoặc hiện lại cửa sổ. `home` là thư mục chứa hồ sơ riêng của nó, `at` là chỗ vừa bấm.
pub fn toggle(home: &Path, at: (i32, i32), feel: Option<&Feel>) -> Result<()> {
    // Đang mở hoặc đang thu thì bỏ qua lần bấm này, kẻo mở hai cái.
    static BUSY: Mutex<()> = Mutex::new(());
    let Ok(_busy) = BUSY.try_lock() else { return Ok(()) };
    let Some((exe, profile)) = chosen(home) else { return crate::system::open_url(HOME) };
    if profile != home
        && let Some(old) = browser(home).and_then(window)
    {
        // Bản trước mở bằng Edge. Đóng nó để không còn một cửa sổ ẩn chạy ngầm mãi.
        // SAFETY: Chỉ gửi lệnh đóng tới cửa sổ mang hồ sơ của Tasba.
        unsafe {
            let _ = PostMessageW(Some(old), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
    let Some(hwnd) = browser(&profile).and_then(window) else { return open(&exe, &profile, at, feel) };
    // SAFETY: Chỉ đọc trạng thái hiện.
    let hidden = !unsafe { IsWindowVisible(hwnd) }.as_bool();
    if hidden || crate::taskmgr::is_minimized_or_occluded(hwnd) {
        if hidden
            && let Some(feel) = feel
            && plain(hwnd)
        {
            unfold(hwnd, at, feel)?;
        }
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
    let folded = match feel {
        Some(feel) if plain(hwnd) => fold(hwnd, at, feel),
        _ => Ok(()),
    };
    // SAFETY: Như trên, chỉ đổi trạng thái hiện.
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
    paused.and(folded)
}

/// Không phóng to và không toàn màn hình. Hai kiểu kia mà dời đi dời lại thì mất trạng thái của chúng.
fn plain(hwnd: HWND) -> bool {
    // SAFETY: Chỉ đọc trạng thái cửa sổ.
    let odd = unsafe { IsZoomed(hwnd).as_bool() || IsIconic(hwnd).as_bool() };
    let r = seen(hwnd);
    !odd && monitor((r.left + r.right) / 2, (r.top + r.bottom) / 2).is_some_and(|(info, _)| {
        let m = info.rcMonitor;
        r.left > m.left || r.top > m.top || r.right < m.right || r.bottom < m.bottom
    })
}

/// Cửa sổ đang ẩn: đưa nó ra ngoài màn hình để lấy hình, bung hình từ nút, rồi đặt cửa sổ thật vào chỗ.
fn unfold(hwnd: HWND, at: (i32, i32), feel: &Feel) -> Result<()> {
    let (home, look) = (frame(hwnd), seen(hwnd));
    let mut cover = Cover::new()?;
    shift(hwnd, away(home));
    // SAFETY: Hiện mà không lấy tiêu điểm, cửa sổ đang nằm ngoài màn hình.
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
    let mirrored = cover.mirror(hwnd);
    if mirrored.is_ok() {
        cover.run(button(at), look, &feel.open, |p| p * 2.5);
    }
    shift(hwnd, home);
    crate::apps::activate(hwnd.0 as isize);
    settle(80);
    mirrored
}

/// Cửa sổ đang hiện: phủ hình lên đúng chỗ, đưa cửa sổ thật ra ngoài, rồi thu hình về nút.
fn fold(hwnd: HWND, at: (i32, i32), feel: &Feel) -> Result<()> {
    let (home, look) = (frame(hwnd), seen(hwnd));
    let mut cover = Cover::new()?;
    cover.mirror(hwnd)?;
    cover.place(look, 255);
    settle(30);
    shift(hwnd, away(home));
    cover.run(look, button(at), &feel.close, |p| (1.0 - p) * 2.5);
    // SAFETY: Ẩn trước rồi mới trả về chỗ cũ, để lần sau hiện đúng chỗ người dùng đã đặt.
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
    shift(hwnd, home);
    Ok(())
}

fn settle(ms: u64) {
    grow::pump();
    std::thread::sleep(Duration::from_millis(ms));
}

fn shift(hwnd: HWND, r: RECT) {
    // SAFETY: Chỉ đổi khung một cửa sổ còn sống.
    unsafe {
        let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

/// Cùng cột nhưng dưới mọi màn hình, nên thường vẫn thuộc màn hình cũ và không bị đổi tỉ lệ.
fn away(r: RECT) -> RECT {
    // SAFETY: Chỉ đọc khung của toàn bộ màn hình.
    let floor = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) + GetSystemMetrics(SM_CYVIRTUALSCREEN) } + 200;
    RECT { top: floor, bottom: floor + r.bottom - r.top, ..r }
}

fn frame(hwnd: HWND) -> RECT {
    let mut r = RECT::default();
    // SAFETY: Chỉ đọc khung cửa sổ.
    unsafe {
        let _ = GetWindowRect(hwnd, &mut r);
    }
    r
}

/// Khung nhìn thấy, không gồm viền kéo trong suốt của Windows.
fn seen(hwnd: HWND) -> RECT {
    let mut r = RECT::default();
    // SAFETY: Bộ đệm đúng cỡ RECT.
    let ok = unsafe {
        DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, (&raw mut r).cast(), size_of::<RECT>() as u32)
    };
    if ok.is_ok() && r.right > r.left { r } else { frame(hwnd) }
}

fn button(at: (i32, i32)) -> RECT {
    let scale = monitor(at.0, at.1).map_or(1.0, |(_, scale)| scale);
    let (w, h) = ((BUTTON.0 as f32 * scale) as i32, (BUTTON.1 as f32 * scale) as i32);
    RECT { left: at.0 - w / 2, top: at.1 - h / 2, right: at.0 + w / 2, bottom: at.1 + h / 2 }
}

/// Tình trạng cửa sổ, để thử trên máy thật.
#[doc(hidden)]
pub fn state(home: &Path) -> String {
    let Some((exe, profile)) = chosen(home) else { return "no Coc Coc or Edge".into() };
    let state = match browser(&profile).map(window) {
        None => "no browser".into(),
        Some(None) => "no window".into(),
        Some(Some(hwnd)) => {
            let mut r = RECT::default();
            // SAFETY: Chỉ đọc trạng thái và khung cửa sổ.
            let shown = unsafe {
                let _ = GetWindowRect(hwnd, &mut r);
                IsWindowVisible(hwnd).as_bool()
            };
            format!("{} {},{},{},{}", if shown { "shown" } else { "hidden" }, r.left, r.top, r.right, r.bottom)
        }
    };
    format!("{state} ({})", exe.display())
}

fn open(exe: &Path, profile: &Path, at: (i32, i32), feel: Option<&Feel>) -> Result<()> {
    let (work, scale) = monitor(at.0, at.1).map_or((RECT { left: 0, top: 0, right: 1280, bottom: 720 }, 1.0), |(i, s)| (i.rcWork, s));
    let r = beside(at, work, scale);
    let dip = |v: i32| (v as f32 / scale).round() as i32;
    let mut run = Command::new(exe);
    run.arg(format!("--app={HOME}")).arg(format!("--user-data-dir={}", profile.display()));
    run.args(["--no-first-run", "--no-default-browser-check", "--disable-background-mode", "--disable-sync"]);
    run.arg(format!("--window-size={},{}", dip(r.right - r.left), dip(r.bottom - r.top)));
    run.arg(format!("--window-position={},{}", dip(r.left), dip(r.top)));
    run.spawn().map(drop).map_err(Error::from)?;
    // Trình duyệt cần vài giây. Tấm phủ bung ra ngay để biết là đã bấm, rồi che tới khi trang hiện.
    let cover = feel.and_then(|feel| {
        let cover = Cover::new().ok()?;
        cover.run(button(at), r, &feel.open, |_| 0.0);
        Some(cover)
    });
    for _ in 0..160 {
        settle(50);
        if let Some(hwnd) = browser(profile).and_then(window) {
            // Tham số vị trí của Chromium lệch khi hai màn hình khác tỉ lệ, nên đặt lại bằng pixel thật.
            let (outer, inner) = (frame(hwnd), seen(hwnd));
            shift(
                hwnd,
                RECT {
                    left: r.left - (inner.left - outer.left),
                    top: r.top - (inner.top - outer.top),
                    right: r.right + (outer.right - inner.right),
                    bottom: r.bottom + (outer.bottom - inner.bottom),
                },
            );
            if cover.is_some() {
                // Chờ khung hình đầu tiên của trang để không chớp trắng.
                (0..8).for_each(|_| settle(50));
            }
            crate::apps::activate(hwnd.0 as isize);
            return Ok(());
        }
    }
    Ok(())
}

/// Màn hình có điểm này và tỉ lệ của nó.
fn monitor(x: i32, y: i32) -> Option<(MONITORINFO, f32)> {
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let (mut dpi, mut same) = (96, 96);
    // SAFETY: Chỉ đọc thông tin màn hình vào biến cục bộ.
    unsafe {
        let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        GetMonitorInfoW(monitor, &mut info).as_bool().then_some(())?;
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut same);
    }
    Some((info, dpi as f32 / 96.0))
}

/// Khung cửa sổ ngay trên chỗ bấm, hoặc ngay dưới khi bấm ở nửa trên màn hình, không ra ngoài vùng làm việc.
fn beside((x, y): (i32, i32), work: RECT, scale: f32) -> RECT {
    let px = |v: i32| (v as f32 * scale).round() as i32;
    let (gap, away) = (px(8), px(40));
    let w = px(SIZE.0).min(work.right - work.left - 2 * gap);
    let h = px(SIZE.1).min(work.bottom - work.top - 2 * gap);
    let top = if y < (work.top + work.bottom) / 2 { y + away } else { y - away - h };
    let left = (x - w / 2).min(work.right - gap - w).max(work.left + gap);
    let top = top.min(work.bottom - gap - h).max(work.top + gap);
    RECT { left, top, right: left + w, bottom: top + h }
}

/// Trình duyệt sẽ dùng và hồ sơ của nó. Hai trình duyệt không dùng chung một hồ sơ được.
fn chosen(home: &Path) -> Option<(PathBuf, PathBuf)> {
    let find = |tail: &str| {
        ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
            .iter()
            .filter_map(std::env::var_os)
            .map(|root| Path::new(&root).join(tail))
            .find(|path| path.is_file())
    };
    find(r"CocCoc\Browser\Application\browser.exe")
        .map(|exe| (exe, home.with_file_name("youtube-coccoc")))
        .or_else(|| find(r"Microsoft\Edge\Application\msedge.exe").map(|exe| (exe, home.to_path_buf())))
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

/// Dừng đúng video trong cửa sổ này. Trình duyệt thường ngày cũng báo cùng tên app nên phải so cả tên video.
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
    let source = source.to_lowercase();
    ["coccoc", "msedge"].iter().any(|b| source.contains(b)) && !song.trim().is_empty() && window.contains(song.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pauses_only_the_video_in_its_own_window() {
        let window = "(3) Bài hát mới - YouTube";
        assert!(plays_in("MSEdge", "Bài hát mới", window));
        assert!(plays_in("CocCoc", "Bài hát mới", window));
        assert!(!plays_in("MSEdge", "Video khác", window));
        assert!(!plays_in("MSEdge", " ", window));
        assert!(!plays_in("Chrome", "Bài hát mới", window));
    }

    #[test]
    fn opens_beside_the_button_and_inside_the_screen() {
        let work = RECT { left: 0, top: 0, right: 1920, bottom: 1032 };
        // Nút ở thanh dưới, sát góc phải.
        assert_eq!(beside((1800, 1060), work, 1.0), RECT { left: 952, top: 420, right: 1912, bottom: 1020 });
        // Thanh trên, màn hình bên trái tỉ lệ 150%.
        let left = RECT { left: -2560, top: 60, right: 0, bottom: 1440 };
        assert_eq!(beside((-1280, 30), left, 1.5), RECT { left: -2000, top: 90, right: -560, bottom: 990 });
        // Màn hình nhỏ hơn cửa sổ.
        let small = RECT { left: 0, top: 0, right: 800, bottom: 500 };
        assert_eq!(beside((400, 490), small, 1.0), RECT { left: 8, top: 8, right: 792, bottom: 492 });
    }
}
