//! Chụp cuộn: khung viền quanh vùng đã chọn và một bảng nhỏ cạnh vùng. Người dùng tự lăn chuột trong vùng,
//! một luồng riêng chụp liên tục và ghép thành ảnh dài.

use std::cell::RefCell;
use std::mem::size_of;
use std::rc::Rc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::time::{Duration, Instant};

use pilune_core::color::Color;
use pilune_core::data::{Bitmap, Rect, WindowId};
use pilune_platform::snap::{ExcludeGuard, ScrollStitch, Step, capture_region};
use pilune_ui::Ink;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CombineRgn, CreateRectRgn, CreateSolidBrush, DeleteObject, EndPaint, FillRect, InvalidateRect,
    PAINTSTRUCT, RGN_DIFF, SetWindowRgn,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, IDC_ARROW, IDC_HAND, LWA_ALPHA, LoadCursorW, MA_NOACTIVATE,
    PostMessageW, RegisterClassExW, SW_SHOWNOACTIVATE, SetCursor, SetLayeredWindowAttributes,
    SetWindowDisplayAffinity, ShowWindow, WDA_EXCLUDEFROMCAPTURE, WM_APP, WM_ERASEBKGND, WM_HOTKEY,
    WM_LBUTTONDOWN, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_PAINT, WM_SETCURSOR, WNDCLASSEXW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::w;

use crate::snap::{SnapOut, blit_bitmap};
use crate::view::snap::{self as snap_view, SCROLL_PREVIEW, ScrollCmd, ScrollHit, ScrollNote};

const PANEL_CLASS: windows::core::PCWSTR = w!("PiluneScrollPanel");
const FRAME_CLASS: windows::core::PCWSTR = w!("PiluneScrollFrame");
const CHANGED: u32 = WM_APP + 1;
const DONE: u32 = WM_APP + 2;
const ESC_KEY: i32 = 1;
/// Nhịp chụp: đủ dày để một lần lăn chuột vẫn còn phần chung giữa hai khung.
const TICK: Duration = Duration::from_millis(50);
/// Chờ lớp phủ chọn vùng biến mất trước khung đầu tiên.
const SETTLE: Duration = Duration::from_millis(220);

const RUN: u8 = 0;
const COPY: u8 = 1;
const SAVE: u8 = 2;
const CANCEL: u8 = 3;

#[derive(Default)]
struct Progress {
    size: (u32, u32),
    note: ScrollNote,
    preview: Option<Bitmap>,
    out: Option<Bitmap>,
}

struct State {
    panel: HWND,
    order: Arc<AtomicU8>,
    progress: Arc<Mutex<Progress>>,
    hovered: Option<ScrollCmd>,
    hit: Option<ScrollHit>,
    scale: f32,
    ink: Rc<Ink>,
    accent: Color,
    on_done: Rc<dyn Fn(SnapOut)>,
}

thread_local! {
    static ACTIVE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// Phiên chụp cuộn đang mở. Thả ra là dừng luồng chụp và đóng cả hai cửa sổ.
pub struct ScrollCapture {
    panel: HWND,
    frame: HWND,
    order: Arc<AtomicU8>,
    _own: ExcludeGuard,
}

/// Chỗ đặt bảng: bên phải vùng, rồi bên trái, cuối cùng là góc dưới phải bên trong màn hình.
fn panel_at(region: Rect, screen: Rect, w: i32, h: i32, gap: i32) -> (i32, i32) {
    let y = (region.y + region.h - h).clamp(screen.y + gap, (screen.y + screen.h - h - gap).max(screen.y + gap));
    let right = region.x + region.w + gap;
    if right + w + gap <= screen.x + screen.w {
        return (right, y);
    }
    let left = region.x - gap - w;
    if left >= screen.x + gap {
        return (left, y);
    }
    ((screen.x + screen.w - w - gap).max(screen.x + gap), y)
}

impl ScrollCapture {
    /// `own` là các cửa sổ khác của Pilune: chúng cũng được ẩn khỏi ảnh trong suốt phiên.
    pub fn start(
        region: Rect,
        screen: Rect,
        scale: f32,
        own: &[WindowId],
        ink: Rc<Ink>,
        accent: Color,
        on_done: impl Fn(SnapOut) + 'static,
    ) -> windows::core::Result<Self> {
        static CLASS: Once = Once::new();
        let scale = scale.max(1.0);
        let px = |v: f32| (v * scale).round() as i32;
        let (first, hit) = snap_view::scroll_panel(&Default::default(), ScrollNote::default(), None, None, &ink, accent, scale);
        let (pw, ph) = (first.w as i32, first.h as i32);
        let (x, y) = panel_at(region, screen, pw, ph, px(12.0));
        let t = px(3.0).max(2);
        let guard = ExcludeGuard::enter(own);

        // SAFETY: Hai lớp cửa sổ đăng ký một lần. Mọi cửa sổ và vùng GDI thuộc luồng giao diện hiện tại.
        unsafe {
            let hinst = GetModuleHandleW(None)?.into();
            CLASS.call_once(|| {
                for (name, proc) in [(PANEL_CLASS, panel_proc as unsafe extern "system" fn(_, _, _, _) -> _), (FRAME_CLASS, frame_proc)] {
                    let wc = WNDCLASSEXW {
                        cbSize: size_of::<WNDCLASSEXW>() as u32,
                        lpfnWndProc: Some(proc),
                        hInstance: hinst,
                        hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                        lpszClassName: name,
                        ..Default::default()
                    };
                    RegisterClassExW(&wc);
                }
            });
            let style = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            let panel = CreateWindowExW(
                style, PANEL_CLASS, w!("Tasba Scroll"), WS_POPUP, x, y, pw, ph, None, None, Some(hinst), None,
            )?;
            // Viền nằm ngoài vùng chụp và để chuột đi xuyên qua, nên lăn chuột vẫn tới app bên dưới.
            let (fw, fh) = (region.w + 2 * t, region.h + 2 * t);
            let frame = match CreateWindowExW(
                style | WS_EX_LAYERED | WS_EX_TRANSPARENT, FRAME_CLASS, w!("Tasba Scroll Frame"), WS_POPUP,
                region.x - t, region.y - t, fw, fh, None, None, Some(hinst), None,
            ) {
                Ok(f) => f,
                Err(e) => {
                    let _ = DestroyWindow(panel);
                    return Err(e);
                }
            };
            let _ = SetLayeredWindowAttributes(frame, COLORREF(0), 255, LWA_ALPHA);
            let ring = CreateRectRgn(0, 0, fw, fh);
            let hole = CreateRectRgn(t, t, fw - t, fh - t);
            CombineRgn(Some(ring), Some(ring), Some(hole), RGN_DIFF);
            let _ = DeleteObject(hole.into());
            // Từ đây Windows giữ `ring`.
            SetWindowRgn(frame, Some(ring), false);
            let corner = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                panel, DWMWA_WINDOW_CORNER_PREFERENCE, (&raw const corner).cast(), size_of_val(&corner) as u32,
            );
            for hwnd in [panel, frame] {
                let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
            }
            let _ = RegisterHotKey(Some(panel), ESC_KEY, MOD_NOREPEAT, u32::from(VK_ESCAPE.0));

            let order = Arc::new(AtomicU8::new(RUN));
            let progress = Arc::new(Mutex::new(Progress::default()));
            ACTIVE.set(Some(State {
                panel,
                order: order.clone(),
                progress: progress.clone(),
                hovered: None,
                hit: Some(hit),
                scale,
                ink,
                accent,
                on_done: Rc::new(on_done),
            }));
            let _ = ShowWindow(frame, SW_SHOWNOACTIVATE);
            let _ = ShowWindow(panel, SW_SHOWNOACTIVATE);

            let (post_to, thread_order) = (panel.0 as isize, order.clone());
            std::thread::spawn(move || work(region, scale, post_to, &thread_order, &progress));
            Ok(Self { panel, frame, order, _own: guard })
        }
    }
}

impl Drop for ScrollCapture {
    fn drop(&mut self) {
        self.order.store(CANCEL, Ordering::Relaxed);
        ACTIVE.set(None);
        // SAFETY: Hai cửa sổ thuộc luồng giao diện hiện tại; phím Esc được trả lại cho các app khác.
        unsafe {
            let _ = UnregisterHotKey(Some(self.panel), ESC_KEY);
            let _ = DestroyWindow(self.frame);
            let _ = DestroyWindow(self.panel);
        }
    }
}

fn post(panel: isize, msg: u32) {
    // SAFETY: Chỉ xếp một thông điệp không kèm con trỏ; cửa sổ đã đóng thì Windows trả lỗi.
    unsafe {
        let _ = PostMessageW(Some(HWND(panel as _)), msg, WPARAM(0), LPARAM(0));
    }
}

fn work(region: Rect, scale: f32, panel: isize, order: &AtomicU8, progress: &Mutex<Progress>) {
    let (tw, th) = ((SCROLL_PREVIEW.0 * scale) as u32, (SCROLL_PREVIEW.1 * scale) as u32);
    let mut stitch = ScrollStitch::new();
    let mut full = false;
    std::thread::sleep(SETTLE);
    while order.load(Ordering::Relaxed) == RUN {
        let started = Instant::now();
        if let Some(s) = stitch.as_mut().filter(|_| !full) {
            let step = capture_region(region).map_or(Step::Lost, |shot| s.push(shot));
            full = step == Step::Full;
            let note = match step {
                Step::Grew => ScrollNote::Going,
                Step::Lost => ScrollNote::Lost,
                Step::Full => ScrollNote::Full,
                Step::Still => ScrollNote::Going,
            };
            let mut p = progress.lock().unwrap();
            if step == Step::Grew || p.note != note {
                p.note = note;
                p.size = s.size();
                if step == Step::Grew {
                    p.preview = s.tail(tw, th);
                }
                drop(p);
                post(panel, CHANGED);
            }
        }
        std::thread::sleep(TICK.saturating_sub(started.elapsed()).max(Duration::from_millis(5)));
    }
    if order.load(Ordering::Relaxed) != CANCEL {
        progress.lock().unwrap().out = stitch.take().and_then(ScrollStitch::finish);
    }
    post(panel, DONE);
}

/// Gửi lệnh cho luồng chụp. Lệnh đầu tiên thắng, bấm thêm không đổi gì.
fn ask(cmd: ScrollCmd) {
    ACTIVE.with_borrow(|slot| {
        let Some(st) = slot.as_ref() else { return };
        let order = match cmd {
            ScrollCmd::Copy => COPY,
            ScrollCmd::Save => SAVE,
            ScrollCmd::Cancel => CANCEL,
        };
        let _ = st.order.compare_exchange(RUN, order, Ordering::Relaxed, Ordering::Relaxed);
    });
}

fn repaint(hwnd: HWND) {
    // SAFETY: Yêu cầu vẽ lại vùng khách không xoá nền.
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

fn at(lp: LPARAM) -> Option<ScrollCmd> {
    let (x, y) = ((lp.0 as i32) as i16, ((lp.0 >> 16) as i32) as i16);
    ACTIVE.with_borrow(|slot| slot.as_ref()?.hit.as_ref()?.hit_at(i32::from(x), i32::from(y)))
}

unsafe extern "system" fn panel_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            // SAFETY: Vẽ cả bảng bằng một ảnh dựng sẵn giữa `BeginPaint` và `EndPaint`.
            unsafe {
                let hdc = BeginPaint(hwnd, &mut ps);
                ACTIVE.with_borrow_mut(|slot| {
                    let Some(st) = slot.as_mut() else { return };
                    let p = st.progress.lock().unwrap();
                    let (bmp, hit) =
                        snap_view::scroll_panel(&p.size, p.note, p.preview.as_ref(), st.hovered, &st.ink, st.accent, st.scale);
                    drop(p);
                    st.hit = Some(hit);
                    blit_bitmap(hdc, 0, 0, &bmp);
                });
                let _ = EndPaint(hwnd, &ps);
            }
            return LRESULT(0);
        }
        CHANGED => {
            repaint(hwnd);
            return LRESULT(0);
        }
        DONE => {
            let done = ACTIVE.with_borrow(|slot| {
                let st = slot.as_ref().filter(|st| st.panel == hwnd)?;
                let out = match (st.order.load(Ordering::Relaxed), st.progress.lock().unwrap().out.take()) {
                    (COPY, Some(b)) => SnapOut::Copy(b),
                    (SAVE, Some(b)) => SnapOut::Save(b),
                    _ => SnapOut::Cancel,
                };
                Some((st.on_done.clone(), out))
            });
            if let Some((f, out)) = done {
                f(out);
            }
            return LRESULT(0);
        }
        WM_HOTKEY => {
            ask(ScrollCmd::Cancel);
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            if let Some(cmd) = at(lp) {
                ask(cmd);
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let next = at(lp);
            let changed = ACTIVE.with_borrow_mut(|slot| {
                slot.as_mut().is_some_and(|st| std::mem::replace(&mut st.hovered, next) != next)
            });
            if changed {
                repaint(hwnd);
            }
            return LRESULT(0);
        }
        WM_SETCURSOR => {
            let hand = ACTIVE.with_borrow(|slot| slot.as_ref().is_some_and(|st| st.hovered.is_some()));
            // SAFETY: Đặt con trỏ chuẩn của Windows theo nút đang trỏ.
            unsafe {
                if let Ok(cur) = LoadCursorW(None, if hand { IDC_HAND } else { IDC_ARROW }) {
                    SetCursor(Some(cur));
                }
            }
            return LRESULT(1);
        }
        _ => {}
    }
    // SAFETY: Chuyển tiếp thông điệp khác cho Windows.
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

unsafe extern "system" fn frame_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_PAINT {
        let accent = ACTIVE.with_borrow(|slot| slot.as_ref().map(|st| st.accent)).unwrap_or(Color::rgb(0x8ab4ff));
        let mut ps = PAINTSTRUCT::default();
        // SAFETY: Tô kín viền bằng màu nhấn rồi trả lại chổi ngay.
        unsafe {
            let hdc = BeginPaint(hwnd, &mut ps);
            let brush = CreateSolidBrush(COLORREF(
                u32::from(accent.r) | u32::from(accent.g) << 8 | u32::from(accent.b) << 16,
            ));
            FillRect(hdc, &ps.rcPaint, brush);
            let _ = DeleteObject(brush.into());
            let _ = EndPaint(hwnd, &ps);
        }
        return LRESULT(0);
    }
    // SAFETY: Chuyển tiếp thông điệp khác cho Windows.
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_stays_on_screen_and_off_the_region_when_it_fits() {
        let screen = Rect { x: -1920, y: 0, w: 1920, h: 1080 };
        let inside = |(x, y): (i32, i32)| x >= -1920 && x + 300 <= 0 && y >= 0 && y + 260 <= 1080;
        let right = panel_at(Rect { x: -1800, y: 100, w: 800, h: 800 }, screen, 300, 260, 12);
        assert_eq!(right, (-988, 640));
        let left = panel_at(Rect { x: -900, y: 0, w: 900, h: 200 }, screen, 300, 260, 12);
        assert_eq!(left, (-1212, 12));
        assert!(inside(panel_at(screen, screen, 300, 260, 12)));
    }
}
