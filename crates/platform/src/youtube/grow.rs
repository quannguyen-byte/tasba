//! Tấm phủ cho cửa sổ YouTube bung ra từ nút và thu về nút như pill.
//!
//! Đổi cỡ thẳng cửa sổ trình duyệt thì trang phải dàn lại ở từng khung hình nên giật.
//! Tấm này vẽ hình thu nhỏ sống của nó bằng DWM, xong thì nhường chỗ cho cửa sổ thật.

use std::sync::Once;
use std::time::Instant;

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION, DWM_TNP_VISIBLE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND, DwmFlush, DwmQueryThumbnailSourceSize, DwmRegisterThumbnail, DwmSetWindowAttribute,
    DwmUnregisterThumbnail, DwmUpdateThumbnailProperties,
};
use windows::Win32::Graphics::Gdi::CreateSolidBrush;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, HWND_TOPMOST, MSG, PM_REMOVE, PeekMessageW,
    RegisterClassExW, SWP_NOACTIVATE, SWP_SHOWWINDOW, SetWindowPos, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{Result, w};

/// Nền tối của YouTube, để lúc trang chưa tải xong cũng không chớp trắng.
const DARK: COLORREF = COLORREF(0x000f_0f0f);

/// Chuyển động đo sẵn: đi từ 0 tới 1 theo số giây, và bao lâu thì coi là đứng yên.
pub struct Curve {
    pub at: Box<dyn Fn(f32) -> f32 + Send>,
    pub secs: f32,
}

pub(super) struct Cover {
    hwnd: HWND,
    thumb: Option<(isize, f32)>,
}

impl Cover {
    pub fn new() -> Result<Self> {
        static CLASS: Once = Once::new();
        // SAFETY: Lớp chỉ đăng ký một lần, cửa sổ thuộc luồng này và được huỷ ở `Drop`.
        unsafe {
            let module: HINSTANCE = GetModuleHandleW(None)?.into();
            CLASS.call_once(|| {
                RegisterClassExW(&WNDCLASSEXW {
                    cbSize: size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(proc),
                    hInstance: module,
                    hbrBackground: CreateSolidBrush(DARK),
                    lpszClassName: w!("TasbaYouTubeCover"),
                    ..Default::default()
                });
            });
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
                w!("TasbaYouTubeCover"),
                w!("Tasba YouTube"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(module),
                None,
            )?;
            let round = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&raw const round).cast(),
                size_of_val(&round) as u32,
            );
            Ok(Self { hwnd, thumb: None })
        }
    }

    /// Chiếu hình sống của `window` lên tấm này.
    pub fn mirror(&mut self, window: HWND) -> Result<()> {
        // SAFETY: `self.hwnd` là cửa sổ cấp cao của luồng này, DWM tự kiểm tra cửa sổ nguồn.
        unsafe {
            let id = DwmRegisterThumbnail(self.hwnd, window)?;
            let tall = DwmQueryThumbnailSourceSize(id).map_or(0.6, |s| s.cy as f32 / s.cx.max(1) as f32);
            self.thumb = Some((id, tall));
        }
        Ok(())
    }

    /// Đặt tấm vào khung này. Hình bên trong co theo bề ngang, phần dư phía dưới bị cắt.
    pub fn place(&self, r: RECT, opacity: u8) {
        let (w, h) = ((r.right - r.left).max(1), (r.bottom - r.top).max(1));
        // SAFETY: Cửa sổ và hình thu nhỏ còn sống tới `Drop`, `props` sống hết lời gọi.
        unsafe {
            if let Some((id, tall)) = self.thumb {
                let props = DWM_THUMBNAIL_PROPERTIES {
                    dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY,
                    rcDestination: RECT { left: 0, top: 0, right: w, bottom: (w as f32 * tall).round() as i32 },
                    opacity,
                    fVisible: true.into(),
                    ..Default::default()
                };
                let _ = DwmUpdateThumbnailProperties(id, &props);
            }
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), r.left, r.top, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
        pump();
    }

    /// Chạy từ khung `from` tới khung `to`, theo nhịp vẽ của màn hình.
    pub fn run(&self, from: RECT, to: RECT, curve: &Curve, opacity: impl Fn(f32) -> f32) {
        let start = Instant::now();
        loop {
            let t = start.elapsed().as_secs_f32();
            let done = t >= curve.secs;
            let p = if done { 1.0 } else { (curve.at)(t) };
            self.place(between(from, to, p), (opacity(p).clamp(0.0, 1.0) * 255.0) as u8);
            if done {
                return;
            }
            // SAFETY: Chỉ chờ khung hình kế tiếp.
            if unsafe { DwmFlush() }.is_err() {
                std::thread::sleep(std::time::Duration::from_millis(8));
            }
        }
    }
}

impl Drop for Cover {
    fn drop(&mut self) {
        // SAFETY: Cả hai do luồng này tạo và chỉ huỷ ở đây.
        unsafe {
            if let Some((id, _)) = self.thumb {
                let _ = DwmUnregisterThumbnail(id);
            }
            let _ = DestroyWindow(self.hwnd);
        }
        pump();
    }
}

/// Luồng này có cửa sổ nên phải nhận tin, không thì Windows coi là treo.
pub(super) fn pump() {
    let mut msg = MSG::default();
    // SAFETY: Chỉ lấy tin của luồng này.
    unsafe {
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            DispatchMessageW(&msg);
        }
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: Chuyển nguyên tin cho Windows.
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn between(a: RECT, b: RECT, p: f32) -> RECT {
    let mix = |a: i32, b: i32| (a as f32 + (b - a) as f32 * p).round() as i32;
    RECT { left: mix(a.left, b.left), top: mix(a.top, b.top), right: mix(a.right, b.right), bottom: mix(a.bottom, b.bottom) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grows_past_the_target_like_the_pill_then_lands_on_it() {
        let (a, b) = (RECT { left: 900, top: 1040, right: 1020, bottom: 1076 }, RECT { left: 480, top: 420, right: 1440, bottom: 1020 });
        assert_eq!(between(a, b, 0.0), a);
        assert_eq!(between(a, b, 1.0), b);
        assert!(between(a, b, 1.05).right > b.right);
    }
}
