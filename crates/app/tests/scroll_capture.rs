//! Chụp cuộn thật trên một cửa sổ do test tự mở: cuộn, bấm Lưu, so ảnh ghép với trang gốc từng pixel.
//! Cần màn hình thật nên chỉ chạy khi gọi rõ: `cargo test -p pilune --test scroll_capture -- --ignored`.

use std::cell::{Cell, RefCell};
use std::mem::size_of;
use std::rc::Rc;
use std::time::{Duration, Instant};

use pilune::scroll::ScrollCapture;
use pilune::snap::SnapOut;
use pilune_core::color::Color;
use pilune_core::data::{Bitmap, Rect};
use pilune_ui::Ink;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, w};

const W: i32 = 560;
const H: i32 = 420;
const PAGE: i32 = 2600;

thread_local! {
    static CONTENT: RefCell<Option<Bitmap>> = const { RefCell::new(None) };
    static TOP: Cell<i32> = const { Cell::new(0) };
}

fn page() -> Bitmap {
    let (w, h) = (W as u32, PAGE as u32);
    let mut px = vec![255u8; (w * h * 4) as usize];
    let mut seed = 0x9E37_79B9u32;
    for line in 0..h / 20 {
        let mut x = 14;
        while x + 14 < w - (line * 37) % 200 {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let (gw, gh) = (3 + seed % 8, 5 + (seed >> 8) % 9);
            for y in 0..gh {
                for dx in 0..gw {
                    let i = (((line * 20 + 3 + y) * w + x + dx) * 4) as usize;
                    px[i..i + 4].copy_from_slice(&[(seed >> 16) as u8 / 2, 40, (seed >> 24) as u8 / 2, 255]);
                }
            }
            x += gw + 3 + (seed >> 12) % 6;
        }
    }
    Bitmap { w, h, px }
}

unsafe extern "system" fn page_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: Cửa sổ của test chỉ vẽ `CONTENT` của chính luồng này.
    unsafe {
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                CONTENT.with_borrow(|c| {
                    let c = c.as_ref().unwrap();
                    let info = BITMAPINFO {
                        bmiHeader: BITMAPINFOHEADER {
                            biSize: size_of::<BITMAPINFOHEADER>() as u32,
                            biWidth: W,
                            biHeight: -H,
                            biPlanes: 1,
                            biBitCount: 32,
                            biCompression: BI_RGB.0,
                            ..Default::default()
                        },
                        ..Default::default()
                    };
                    let from = (TOP.get() * W * 4) as usize;
                    SetDIBitsToDevice(hdc, 0, 0, W as u32, H as u32, 0, 0, 0, H as u32, c.px[from..].as_ptr().cast(), &info, DIB_RGB_COLORS);
                });
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let step = -((wp.0 >> 16) as i16 as i32) * 90 / 120;
                TOP.set((TOP.get() + step).clamp(0, PAGE - H));
                let _ = InvalidateRect(Some(hwnd), None, false);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

fn pump(time: Duration) {
    let end = Instant::now() + time;
    let mut msg = MSG::default();
    while Instant::now() < end {
        // SAFETY: Xử lý thông điệp của các cửa sổ thuộc luồng test.
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        std::thread::sleep(Duration::from_millis(4));
    }
}

unsafe extern "system" fn find_panel(hwnd: HWND, out: LPARAM) -> BOOL {
    let mut name = [0u16; 64];
    // SAFETY: `out` trỏ tới `HWND` trên stack của người gọi; `name` đủ chỗ cho tên lớp.
    unsafe {
        let n = GetClassNameW(hwnd, &mut name) as usize;
        if String::from_utf16_lossy(&name[..n]) == "PiluneScrollPanel" {
            *(out.0 as *mut HWND) = hwnd;
        }
    }
    BOOL(1)
}

#[test]
#[ignore = "mở cửa sổ và chụp màn hình thật"]
fn scrolls_a_real_window_and_saves_the_whole_page() {
    let content = page();
    let want = Bitmap { w: content.w, h: content.h, px: content.px.clone() };
    CONTENT.set(Some(content));
    let (x, y) = (260, 160);
    // SAFETY: Đăng ký và mở một cửa sổ nổi của test, không giành quyền gõ.
    let win = unsafe {
        let hinst = GetModuleHandleW(None).unwrap().into();
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(page_proc),
            hInstance: hinst,
            lpszClassName: w!("PiluneScrollTestPage"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let win = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, w!("PiluneScrollTestPage"), w!("Tasba scroll test"),
            WS_POPUP, x, y, W, H, None, None, Some(hinst), None,
        )
        .unwrap();
        let _ = ShowWindow(win, SW_SHOWNOACTIVATE);
        win
    };
    pump(Duration::from_millis(300));
    // SAFETY: Chỉ đọc cửa sổ đang giữ quyền gõ.
    let front = unsafe { GetForegroundWindow() };

    let got: Rc<RefCell<Option<SnapOut>>> = Rc::default();
    let sink = got.clone();
    let region = Rect { x, y, w: W, h: H };
    let screen = Rect { x: 0, y: 0, w: 1920, h: 1080 };
    let run = ScrollCapture::start(region, screen, 1.0, &[], Ink::new().unwrap(), Color::rgb(0x8ab4ff), move |out| {
        *sink.borrow_mut() = Some(out);
    })
    .unwrap();
    pump(Duration::from_millis(600));

    let mut panel = HWND::default();
    // SAFETY: `panel` sống hết lời gọi đồng bộ `EnumThreadWindows`.
    unsafe {
        let _ = EnumThreadWindows(windows::Win32::System::Threading::GetCurrentThreadId(), Some(find_panel), LPARAM((&raw mut panel) as isize));
    }
    assert!(!panel.0.is_null(), "phải có bảng chụp cuộn");
    let mut r = RECT::default();
    // SAFETY: Chỉ đọc khung và cửa sổ nằm dưới một điểm.
    unsafe {
        GetWindowRect(panel, &mut r).unwrap();
        assert!(r.left >= x + W, "bảng nằm ngoài vùng chụp");
        let over = WindowFromPoint(windows::Win32::Foundation::POINT { x: x + 1, y: y + H / 2 });
        assert_eq!(over, win, "chuột trong vùng phải tới được app bên dưới");
        assert_eq!(GetForegroundWindow(), front, "bảng không được giành quyền gõ");
    }

    for _ in 0..(PAGE - H) / 90 + 2 {
        // SAFETY: Gửi một nấc lăn chuột xuống cho cửa sổ của test.
        unsafe { SendMessageW(win, WM_MOUSEWHEEL, Some(WPARAM(((-120i16 as u16 as usize) << 16) & 0xffff_0000)), Some(LPARAM(0))) };
        pump(Duration::from_millis(130));
    }
    assert_eq!(TOP.get(), PAGE - H);
    pump(Duration::from_millis(400));

    // Nút Lưu nằm giữa hàng nút ở đáy bảng.
    let at = LPARAM((((r.bottom - r.top - 26) << 16) | ((r.right - r.left) / 2)) as isize);
    // SAFETY: Gửi cú bấm thẳng tới bảng của chính luồng này.
    unsafe { SendMessageW(panel, WM_LBUTTONDOWN, Some(WPARAM(1)), Some(at)) };
    let end = Instant::now() + Duration::from_secs(8);
    while got.borrow().is_none() && Instant::now() < end {
        pump(Duration::from_millis(30));
    }
    drop(run);
    // SAFETY: Đóng cửa sổ của test.
    unsafe {
        assert!(!IsWindow(Some(panel)).as_bool(), "bảng phải đóng khi xong");
        let _ = DestroyWindow(win);
    }
    let Some(SnapOut::Save(out)) = got.take() else { panic!("bấm Lưu phải trả ảnh để lưu") };
    assert_eq!((out.w, out.h), (want.w, want.h));
    let wrong = out.px.as_chunks::<4>().0.iter().zip(want.px.as_chunks::<4>().0).filter(|(a, b)| a != b).count();
    assert_eq!(wrong, 0, "ảnh ghép khác trang gốc");
}
