//! Khung nhấp nháy: sắp hết pin (phía trên thanh) và báo thức (cao hơn, có chuông). Không giành quyền gõ, bấm vào là tắt.

use std::cell::RefCell;
use std::collections::HashMap;
use std::mem::size_of;
use std::rc::Rc;
use std::sync::Once;
use std::time::{Duration, Instant};

use pilune_core::color::{Color, WHITE};
use pilune_core::data::{Bitmap, Rect};
use pilune_core::t;
use pilune_platform::status;
use pilune_ui::node::{Node, col, row, text};
use pilune_ui::{Ink, layout, paint};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, IDC_HAND, IsWindowVisible, KillTimer, LoadCursorW, MA_NOACTIVATE,
    RegisterClassExW, SW_HIDE, SW_SHOWNOACTIVATE, SetTimer, ShowWindow, WM_ERASEBKGND, WM_LBUTTONDOWN,
    WM_MOUSEACTIVATE, WM_PAINT, WM_TIMER, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::w;

use crate::snap::blit_bitmap;

/// Đổi màu mỗi nửa giây: đủ thấy, không chớp nhanh gây khó chịu mắt.
const BLINK_MS: u32 = 500;
const LASTS: Duration = Duration::from_secs(8);
/// Chuông báo thức kêu chừng này rồi im, khung vẫn nằm đó tới khi bấm.
const RINGS: Duration = Duration::from_secs(60);
/// Đang chơi game hoặc trình chiếu thì đợi, quá chừng này thì thôi vì lần nhắc sau cũng sắp tới.
const PATIENCE: Duration = Duration::from_secs(9 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Battery,
    Alarm,
}

struct State {
    kind: Kind,
    looks: [Bitmap; 2],
    asked: Instant,
    shown: Option<Instant>,
}

thread_local! {
    static ACTIVE: RefCell<HashMap<isize, State>> = RefCell::default();
}

/// Thả ra là đóng khung.
pub struct Flash {
    hwnd: HWND,
    lines: Vec<String>,
}

/// Một trong hai màu của khung. Cỡ hai ảnh luôn bằng nhau.
pub fn picture(kind: Kind, lines: &[String], lit: bool, ink: &Ink, scale: f32) -> Bitmap {
    let dark = Color::rgb(0x1c1c1e);
    let (bg, fg) = match (kind, lit) {
        (Kind::Battery, true) => (Color::rgb(0xdc2626), WHITE),
        (Kind::Battery, false) => (dark, Color::rgb(0xff6b6b)),
        (Kind::Alarm, true) => (Color::rgb(0xf2a33c), dark),
        (Kind::Alarm, false) => (dark, Color::rgb(0xf2a33c)),
    };
    let line = |s: &str, px: f32, weight: u32, h: f32| row([text(s, px, weight).color(fg)]).size(356.0, h).center();
    let mut rows: Vec<Node<()>> = vec![match kind {
        Kind::Battery => line(t!("Sắp hết pin", "Low battery"), 21.0, 700, 32.0),
        Kind::Alarm => line(t!("Báo thức", "Alarm"), 21.0, 700, 32.0),
    }];
    rows.extend(lines.iter().map(|l| {
        let short: String = l.chars().take(40).collect();
        line(&if short.len() < l.len() { short + "…" } else { short }, 15.0, 500, 24.0)
    }));
    if kind == Kind::Alarm {
        rows.push(line(t!("Bấm để tắt", "Click to stop"), 12.0, 500, 20.0));
    }
    let node = col(rows).gap(2.0).pad(12.0, 14.0, 12.0, 14.0).bg(bg);
    let mut bmp = paint(ink, &node, &layout(ink, &node, 600.0, 600.0), scale);
    for p in bmp.px.as_chunks_mut::<4>().0 {
        p[3] = 255;
    }
    bmp
}

fn busy() -> bool {
    // SAFETY: Chỉ hỏi Windows trạng thái hiện tại.
    unsafe { SHQueryUserNotificationState() }
        .is_ok_and(|s| s == QUNS_RUNNING_D3D_FULL_SCREEN || s == QUNS_PRESENTATION_MODE)
}

impl Flash {
    pub fn start(kind: Kind, lines: Vec<String>, screen: Rect, scale: f32, ink: &Rc<Ink>) -> windows::core::Result<Self> {
        static CLASS: Once = Once::new();
        let scale = scale.max(1.0);
        let looks = [true, false].map(|lit| picture(kind, &lines, lit, ink, scale));
        let (w, h) = (looks[0].w as i32, looks[0].h as i32);
        let x = screen.x + (screen.w - w) / 2;
        let y = match kind {
            Kind::Battery => screen.y + screen.h - h - (110.0 * scale) as i32,
            Kind::Alarm => screen.y + screen.h / 4,
        };
        // SAFETY: Lớp đăng ký một lần, cửa sổ và đồng hồ thuộc luồng giao diện hiện tại.
        unsafe {
            let hinst = GetModuleHandleW(None)?.into();
            CLASS.call_once(|| {
                let wc = WNDCLASSEXW {
                    cbSize: size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(proc),
                    hInstance: hinst,
                    hCursor: LoadCursorW(None, IDC_HAND).unwrap_or_default(),
                    lpszClassName: w!("PiluneFlash"),
                    ..Default::default()
                };
                RegisterClassExW(&wc);
            });
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, w!("PiluneFlash"), w!("Tasba Flash"),
                WS_POPUP, x, y, w, h, None, None, Some(hinst), None,
            )?;
            let corner = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, (&raw const corner).cast(), size_of_val(&corner) as u32,
            );
            let st = State { kind, looks, asked: Instant::now(), shown: None };
            ACTIVE.with_borrow_mut(|all| all.insert(hwnd.0 as isize, st));
            if kind == Kind::Alarm {
                status::ring(true);
            }
            step(hwnd);
            SetTimer(Some(hwnd), 1, BLINK_MS, None);
            Ok(Self { hwnd, lines })
        }
    }

    pub fn visible(&self) -> bool {
        // SAFETY: Chỉ hỏi trạng thái cửa sổ.
        unsafe { IsWindowVisible(self.hwnd) }.as_bool()
    }

    /// Các dòng chưa được bấm tắt, để báo thức sau không làm mất báo thức trước.
    pub fn unread(&self) -> &[String] {
        if self.visible() { &self.lines } else { &[] }
    }
}

impl Drop for Flash {
    fn drop(&mut self) {
        forget(self.hwnd);
        // SAFETY: Cửa sổ thuộc luồng giao diện hiện tại; đồng hồ của nó mất theo.
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

/// Bỏ trạng thái của khung. Khung báo thức còn trạng thái thì chuông mới còn kêu.
fn forget(hwnd: HWND) {
    let old = ACTIVE.with_borrow_mut(|all| all.remove(&(hwnd.0 as isize)));
    if old.is_some_and(|st| st.kind == Kind::Alarm) {
        status::ring(false);
    }
}

/// Hiện khi máy rảnh, đổi màu, rồi ẩn khi hết giờ. Cửa sổ ẩn được thả ở lần nhắc sau.
fn step(hwnd: HWND) {
    enum Next { Show, Paint, Hide, Wait, Hush }
    let next = ACTIVE.with_borrow_mut(|all| {
        let Some(st) = all.get_mut(&(hwnd.0 as isize)) else { return Next::Wait };
        let alarm = st.kind == Kind::Alarm;
        match st.shown {
            Some(at) if alarm && at.elapsed() >= RINGS => Next::Hush,
            Some(_) if alarm => Next::Paint,
            Some(at) if at.elapsed() >= LASTS => Next::Hide,
            Some(_) => Next::Paint,
            None if !alarm && st.asked.elapsed() >= PATIENCE => Next::Hide,
            None if !alarm && busy() => Next::Wait,
            None => {
                st.shown = Some(Instant::now());
                Next::Show
            }
        }
    });
    // SAFETY: Cửa sổ thuộc luồng giao diện hiện tại.
    unsafe {
        match next {
            Next::Show => { let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE); }
            Next::Paint => { let _ = InvalidateRect(Some(hwnd), None, false); }
            Next::Hide => close(hwnd),
            Next::Hush => {
                status::ring(false);
                let _ = KillTimer(Some(hwnd), 1);
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            Next::Wait => {}
        }
    }
}

fn close(hwnd: HWND) {
    forget(hwnd);
    // SAFETY: Cửa sổ và đồng hồ số 1 thuộc luồng giao diện hiện tại.
    unsafe {
        let _ = KillTimer(Some(hwnd), 1);
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_TIMER => {
            step(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            close(hwnd);
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            // SAFETY: Vẽ một ảnh dựng sẵn giữa `BeginPaint` và `EndPaint`.
            unsafe {
                let hdc = BeginPaint(hwnd, &mut ps);
                ACTIVE.with_borrow(|all| {
                    if let Some(st) = all.get(&(hwnd.0 as isize)) {
                        let ms = st.shown.map_or(0, |at| at.elapsed().as_millis());
                        let ms = if st.kind == Kind::Alarm && ms >= RINGS.as_millis() { 0 } else { ms };
                        blit_bitmap(hdc, 0, 0, &st.looks[(ms / u128::from(BLINK_MS)) as usize % 2]);
                    }
                });
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        // SAFETY: Chuyển tiếp đúng các tham số Windows vừa trao.
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}
