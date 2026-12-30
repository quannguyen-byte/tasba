//! Lấy màu trên màn hình: một cửa sổ vô hình phủ hết các màn để nhận chuột và phím, đọc các điểm ảnh quanh con trỏ.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Once;

use pilune_core::color::Color;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, GetDC, HBITMAP, HDC, HGDIOBJ, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{SetFocus, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_UP};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

/// Số điểm ảnh mỗi chiều của vùng được phóng to. Số lẻ để có điểm chính giữa.
pub const SIDE: usize = 17;

pub enum Pick {
    /// Con trỏ vừa tới đây (pixel thật), kèm vùng ảnh BGRA quanh nó, từ trên xuống.
    Move { x: i32, y: i32, area: Vec<u8> },
    /// Xong. `None` là người dùng bỏ.
    Done(Option<Color>),
}

/// Còn giữ thì còn đang lấy màu.
pub struct Picker {
    hwnd: HWND,
    back: HWND,
}

type Hear = Rc<dyn Fn(Pick)>;

thread_local! {
    static STATE: RefCell<Option<(Hear, Screen)>> = const { RefCell::new(None) };
}

/// Vùng nhớ dùng lại cho mỗi lần đọc màn hình.
struct Screen {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
}

impl Screen {
    fn new() -> windows::core::Result<Self> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: SIDE as i32,
                // Âm là hàng đầu nằm trên cùng.
                biHeight: -(SIDE as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        // SAFETY: `info` mô tả đúng ảnh 32 bit, `bits` do Windows cấp và sống cùng `bitmap`.
        unsafe {
            let dc = CreateCompatibleDC(None);
            let bitmap = match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(b) => b,
                Err(e) => {
                    let _ = DeleteDC(dc);
                    return Err(e);
                }
            };
            let old = SelectObject(dc, bitmap.into());
            Ok(Self { dc, bitmap, old, bits: bits.cast() })
        }
    }

    fn around(&self, x: i32, y: i32) -> Vec<u8> {
        let half = SIDE as i32 / 2;
        // SAFETY: Đọc màn hình vào ảnh của chính mình, rồi chép ra đúng số byte của ảnh đó.
        unsafe {
            // Phần nằm ngoài màn hình thì BitBlt không ghi, nên xoá trước.
            std::ptr::write_bytes(self.bits, 0, SIDE * SIDE * 4);
            let screen = GetDC(None);
            let _ = BitBlt(self.dc, 0, 0, SIDE as i32, SIDE as i32, Some(screen), x - half, y - half, SRCCOPY);
            ReleaseDC(None, screen);
            std::slice::from_raw_parts(self.bits, SIDE * SIDE * 4).to_vec()
        }
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        // SAFETY: Trả lại đúng những gì `new` đã tạo, mỗi thứ một lần.
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

/// Màu của điểm chính giữa.
pub fn middle(area: &[u8]) -> Color {
    let i = (SIDE * SIDE / 2) * 4;
    Color { r: area[i + 2], g: area[i + 1], b: area[i], a: 1.0 }
}

impl Picker {
    /// Bắt đầu lấy màu. Gọi trên luồng giao diện, `on` cũng chạy trên luồng đó.
    pub fn start(on: impl Fn(Pick) + 'static) -> windows::core::Result<Self> {
        static CLASS: Once = Once::new();
        // SAFETY: Lớp cửa sổ dùng chuỗi tĩnh và hàm xử lý sống hết tiến trình.
        unsafe {
            let instance = GetModuleHandleW(None)?.into();
            CLASS.call_once(|| {
                let class = WNDCLASSEXW {
                    cbSize: size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(window),
                    hInstance: instance,
                    hCursor: LoadCursorW(None, IDC_CROSS).unwrap_or_default(),
                    lpszClassName: w!("PilunePicker"),
                    ..Default::default()
                };
                RegisterClassExW(&class);
            });
            let back = GetForegroundWindow();
            let at = |i| GetSystemMetrics(i);
            // Không có mặt vẽ nào nên cửa sổ này không đổi màu của những gì nằm dưới.
            let hwnd = CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                w!("PilunePicker"),
                w!(""),
                WS_POPUP,
                at(SM_XVIRTUALSCREEN),
                at(SM_YVIRTUALSCREEN),
                at(SM_CXVIRTUALSCREEN),
                at(SM_CYVIRTUALSCREEN),
                None,
                None,
                Some(instance),
                None,
            )?;
            let picker = Self { hwnd, back };
            STATE.set(Some((Rc::new(on), Screen::new()?)));
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            let _ = SetFocus(Some(hwnd));
            look();
            Ok(picker)
        }
    }
}

impl Drop for Picker {
    fn drop(&mut self) {
        STATE.set(None);
        // SAFETY: Cửa sổ của chính luồng này. App cũ có thể đã đóng, khi đó Windows bỏ qua.
        unsafe {
            let _ = DestroyWindow(self.hwnd);
            let _ = SetForegroundWindow(self.back);
        }
    }
}

fn cursor() -> POINT {
    let mut p = POINT::default();
    // SAFETY: `p` là vùng ghi hợp lệ.
    let _ = unsafe { GetCursorPos(&mut p) };
    p
}

/// Đọc quanh con trỏ rồi báo ra ngoài.
fn look() -> Option<Color> {
    let p = cursor();
    let (on, area) = STATE.with_borrow(|s| s.as_ref().map(|(on, screen)| (on.clone(), screen.around(p.x, p.y))))?;
    let color = middle(&area);
    on(Pick::Move { x: p.x, y: p.y, area });
    Some(color)
}

fn done(color: Option<Color>) {
    // Lấy ra trước khi gọi, để mất quyền gõ ngay sau đó không báo lần nữa.
    if let Some((on, _)) = STATE.take() {
        on(Pick::Done(color));
    }
}

unsafe extern "system" fn window(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEMOVE => {
            look();
        }
        WM_LBUTTONDOWN => {
            let color = look();
            done(color);
        }
        WM_RBUTTONDOWN | WM_KILLFOCUS => done(None),
        WM_KEYDOWN => {
            let step = |dx, dy| {
                let p = cursor();
                // SAFETY: Chỉ dời con trỏ một điểm ảnh theo phím người dùng vừa nhấn.
                let _ = unsafe { SetCursorPos(p.x + dx, p.y + dy) };
            };
            let key = wp.0 as u16;
            match key {
                k if k == VK_ESCAPE.0 => done(None),
                k if k == VK_RETURN.0 => {
                    let color = look();
                    done(color);
                }
                k if k == VK_LEFT.0 => step(-1, 0),
                k if k == VK_RIGHT.0 => step(1, 0),
                k if k == VK_UP.0 => step(0, -1),
                k if k == VK_DOWN.0 => step(0, 1),
                _ => {}
            }
        }
        // SAFETY: Chuyển tiếp thông điệp khác cho Windows.
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_square_around_a_point_and_its_middle() {
        let screen = Screen::new().unwrap();
        let area = screen.around(200, 200);
        assert_eq!(area.len(), SIDE * SIDE * 4);
        let mut own = vec![0; SIDE * SIDE * 4];
        let i = (SIDE * (SIDE / 2) + SIDE / 2) * 4;
        own[i..i + 3].copy_from_slice(&[3, 2, 1]);
        assert_eq!(middle(&own), Color::rgb(0x010203));
    }
}
