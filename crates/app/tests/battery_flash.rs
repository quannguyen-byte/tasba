//! Khung báo sắp hết pin. Đặt `PILUNE_OUT` để xuất PNG; bài hiện cửa sổ thật chỉ chạy với `--ignored`.

use std::time::{Duration, Instant};

use pilune::flash::{Flash, Kind, picture};
use pilune_core::data::Rect;
use pilune_ui::{Ink, save_png};
use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, GetForegroundWindow, MSG, PM_REMOVE, PeekMessageW};

fn lines() -> Vec<String> {
    vec!["ATK N9 Ultra còn 9%".into(), "UGREEN BLE Mouse còn 5%".into()]
}

#[test]
fn both_looks_have_the_same_size_and_differ() {
    let ink = Ink::new().unwrap();
    for scale in [1.0, 1.5] {
        for (kind, name, lines) in [(Kind::Battery, "battery", lines()), (Kind::Alarm, "alarm", vec!["13:30 · OB".into(), "14:00 · gọi lại khách về hồ sơ đang chờ ngân hàng duyệt".into()])] {
        let [a, b] = [true, false].map(|lit| picture(kind, &lines, lit, &ink, scale));
        assert_eq!((a.w, a.h), (b.w, b.h));
        assert_ne!(a.px, b.px);
        if let Some(dir) = std::env::var_os("PILUNE_OUT") {
            save_png(&a, &std::path::Path::new(&dir).join(format!("flash-{name}-{scale}.png"))).unwrap();
        }
        }
    }
}

#[test]
#[ignore = "hiện cửa sổ thật 8 giây"]
fn blinks_then_hides_without_taking_the_keyboard() {
    // SAFETY: Chỉ hỏi cửa sổ đang giữ quyền gõ.
    let front = || unsafe { GetForegroundWindow() };
    let before = front();
    let flash = Flash::start(Kind::Battery, lines(), Rect { x: 0, y: 0, w: 1920, h: 1080 }, 1.0, &Ink::new().unwrap()).unwrap();
    let (start, mut msg, mut seen) = (Instant::now(), MSG::default(), None);
    while start.elapsed() < Duration::from_secs(10) {
        // SAFETY: Xử lý thông điệp của cửa sổ thuộc luồng test.
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
        }
        if flash.visible() { seen = Some(start.elapsed()); }
        if start.elapsed() < Duration::from_millis(300) { assert_eq!(front(), before); }
        std::thread::sleep(Duration::from_millis(10));
    }
    let last = seen.expect("khung phải hiện");
    assert!((7..=9).contains(&last.as_secs()), "tự tắt sau 8 giây, đo được {last:?}");
}

#[test]
#[ignore = "hiện báo thức thật và kêu 3 giây"]
fn alarm_shows_rings_and_stops_on_click() {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW, WM_LBUTTONDOWN};
    use windows::core::w;
    let screen = Rect { x: 0, y: 0, w: 1920, h: 1080 };
    let alarm = Flash::start(Kind::Alarm, vec!["00:00 · thử báo thức".into()], screen, 1.0, &Ink::new().unwrap()).unwrap();
    assert!(alarm.visible());
    assert_eq!(alarm.unread().len(), 1);
    let (start, mut msg, mut clicked) = (Instant::now(), MSG::default(), false);
    while start.elapsed() < Duration::from_millis(3_500) {
        // SAFETY: Chỉ tìm và gửi một cú bấm giả tới cửa sổ của chính luồng test.
        unsafe {
            if !clicked && start.elapsed() > Duration::from_secs(3) {
                let hwnd = FindWindowW(w!("PiluneFlash"), None).unwrap();
                PostMessageW(Some(hwnd), WM_LBUTTONDOWN, WPARAM(0), LPARAM(0)).unwrap();
                clicked = true;
            }
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!alarm.visible() && alarm.unread().is_empty());
}