//! Thu nhỏ và đưa cửa sổ lên trước theo cú bấm, trên một luồng riêng.
//!
//! Mỗi cửa sổ mỗi lúc chỉ có một lệnh đang chờ app làm. Bấm dồn dập thì chỉ giữ ý muốn cuối cùng: app chậm không bị nghẽn
//! vì hàng chục lệnh, và không lệnh phục hồi nào tới muộn lúc cửa sổ đã phóng to rồi biến nó thành cửa sổ thường.
//! Chờ cửa sổ hết thu nhỏ rồi mới xin lên trước.

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use pilune_core::data::WindowId;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{INPUT, INPUT_MOUSE, SendInput};
use windows::Win32::UI::WindowsAndMessaging::*;

/// Sau một lệnh, trong chừng này còn phải hỏi app đã làm xong chưa rồi mới gửi lệnh kế.
const RECENT: Duration = Duration::from_millis(1_500);
/// App chậm tới đâu cũng chỉ chờ chừng này cho một ý muốn.
const PATIENCE: Duration = Duration::from_millis(1_500);
/// Mỗi lần hỏi app chờ tối đa chừng này, để cú bấm vào app khác không phải đợi.
const ASK_MS: u32 = 40;
const STEP: Duration = Duration::from_millis(8);
/// Windows từ chối phục hồi (app chạy quyền quản trị) hoặc app không làm sau chừng này thì chuyển kiểu Alt+Tab.
const REFUSED: Duration = Duration::from_millis(600);

struct Wish {
    window: WindowId,
    show: bool,
    since: Instant,
    /// Lúc gửi lệnh phục hồi cho chính ý muốn này.
    sent: Option<Instant>,
}

#[derive(Default)]
struct Queue {
    pending: Vec<Wish>,
    running: bool,
}

type Shared = Arc<(Mutex<Queue>, Condvar)>;

/// Người dùng muốn cửa sổ này lên trước (`show`) hay thu nhỏ. Không chờ app.
pub fn ask(window: WindowId, show: bool) {
    static WISHES: OnceLock<Shared> = OnceLock::new();
    let shared = WISHES.get_or_init(Shared::default);
    let mut queue = shared.0.lock().unwrap_or_else(|e| e.into_inner());
    put(&mut queue.pending, window, show);
    if queue.running {
        shared.1.notify_one();
    } else {
        let own = shared.clone();
        queue.running = thread::Builder::new().name("raise-window".into()).spawn(move || run(&own, bring)).is_ok();
    }
}

fn put(all: &mut Vec<Wish>, window: WindowId, show: bool) {
    all.retain(|w| w.window != window);
    all.push(Wish { window, show, since: Instant::now(), sent: None });
}

fn run(shared: &Shared, bring: fn(HWND)) {
    let mut told: HashMap<WindowId, Instant> = HashMap::new();
    loop {
        let mut wish = {
            let all = shared.0.lock().unwrap_or_else(|e| e.into_inner());
            // Sau RECENT không còn lệnh nào cần đối chiếu. Hạ cờ ngay dưới
            // khoá hàng đợi để cú bấm tới cùng lúc luôn có luồng xử lý.
            let (mut all, _) = shared.1.wait_timeout_while(all, RECENT, |q| q.pending.is_empty())
                .unwrap_or_else(|e| e.into_inner());
            if all.pending.is_empty() {
                all.running = false;
                return;
            }
            all.pending.remove(0)
        };
        told.retain(|_, at| at.elapsed() < RECENT);
        if !step(&mut wish, &mut told, bring) {
            let mut all = shared.0.lock().unwrap_or_else(|e| e.into_inner());
            // Có cú bấm mới cho cửa sổ này thì bỏ ý cũ.
            if all.pending.iter().all(|w| w.window != wish.window) {
                all.pending.push(wish);
            }
        }
    }
}

fn minimize(started: bool, fallback: impl FnOnce() -> bool) -> bool {
    started || fallback()
}

/// Làm một bước cho ý muốn này, không bước nào chờ quá `ASK_MS`. `true` là xong hoặc thôi.
fn step(wish: &mut Wish, told: &mut HashMap<WindowId, Instant>, bring: fn(HWND)) -> bool {
    let hwnd = HWND(wish.window as *mut c_void);
    // SAFETY: Chỉ đọc trạng thái và gửi lệnh không chờ tới cửa sổ, Windows bỏ qua nếu nó đã đóng.
    unsafe {
        if hwnd.0.is_null() || !IsWindow(Some(hwnd)).as_bool() {
            return true;
        }
        if told.contains_key(&wish.window) && wish.since.elapsed() < PATIENCE && !idle(hwnd) {
            return false;
        }
        let small = IsIconic(hwnd).as_bool();
        if !wish.show {
            if !small && minimize(ShowWindowAsync(hwnd, SW_MINIMIZE).as_bool(), || {
                PostMessageW(Some(hwnd), WM_SYSCOMMAND, WPARAM(SC_MINIMIZE as usize), LPARAM(0)).is_ok()
            }) {
                // Chỉ chờ lệnh mà Windows đã nhận. UIPI có thể từ chối cả hai cách.
                told.insert(wish.window, Instant::now());
            }
            return true;
        }
        if small {
            let refused = match wish.sent {
                None => {
                    wish.sent = Some(Instant::now());
                    told.insert(wish.window, Instant::now());
                    !ShowWindowAsync(hwnd, SW_RESTORE).as_bool()
                }
                Some(at) => at.elapsed() > REFUSED,
            };
            if refused {
                SwitchToThisWindow(hwnd, true);
                return true;
            }
            thread::sleep(STEP);
            return false;
        }
        told.insert(wish.window, Instant::now());
        bring(hwnd);
    }
    true
}

/// App đã làm hết việc trong hàng đợi của nó chưa. App treo hẳn, hoặc không cho hỏi, thì coi như xong để khỏi chờ vô ích.
fn idle(hwnd: HWND) -> bool {
    let asked = Instant::now();
    // SAFETY: `WM_NULL` không làm gì, chờ có hạn và bỏ ngay nếu app treo.
    let answered = unsafe { SendMessageTimeoutW(hwnd, WM_NULL, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG, ASK_MS, None) };
    answered.0 != 0 || asked.elapsed() < Duration::from_millis(u64::from(ASK_MS) / 2)
}

/// Đưa cửa sổ đang hiện lên trước. Hộp thoại đang mở của app thì lên thay cho cửa sổ chính bị khoá.
fn bring(hwnd: HWND) {
    // SAFETY: Chỉ thao tác trên HWND còn hợp lệ bằng các API có tài liệu của user32.
    unsafe {
        let disabled = (GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_DISABLED.0) != 0;
        let popup = GetLastActivePopup(hwnd);
        let target = if disabled && !popup.0.is_null() && IsWindowVisible(popup).as_bool() { popup } else { hwnd };
        if GetForegroundWindow() == target {
            return;
        }
        // Một tin chuột rỗng để Pilune là bên gửi nhập liệu gần nhất, nếu không thì người dùng vừa rê chuột sang app khác là
        // Windows thu lại quyền đưa cửa sổ lên trước.
        let nudge = INPUT { r#type: INPUT_MOUSE, ..Default::default() };
        SendInput(&[nudge], size_of::<INPUT>() as i32);
        if !SetForegroundWindow(target).as_bool() && !IsIconic(target).as_bool() {
            SwitchToThisWindow(target, true);
            crate::apps::stop_flash(target);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn minimize_fallback_only_on_refusal() {
        assert!(minimize(true, || panic!()));
        assert!(minimize(false, || true));
        assert!(!minimize(false, || false));
    }

    use super::*;
    use std::cell::Cell;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::mpsc;
    use windows::Win32::Foundation::{GENERIC_ALL, LRESULT};
    use windows::Win32::System::StationsAndDesktops::{CreateDesktopW, DESKTOP_CONTROL_FLAGS, HDESK, SetThreadDesktop};
    use windows::core::{PCWSTR, w};

    static RESIZED: AtomicU32 = AtomicU32::new(0);
    thread_local! { static SLOW: Cell<u64> = const { Cell::new(0) }; }

    unsafe extern "system" fn slow_proc(h: HWND, m: u32, wp: WPARAM, l: LPARAM) -> LRESULT {
        if m == WM_SIZE {
            RESIZED.fetch_add(1, Ordering::Relaxed);
            thread::sleep(Duration::from_millis(SLOW.get()));
        }
        // SAFETY: Tin còn lại do Windows xử lý.
        unsafe { DefWindowProcW(h, m, wp, l) }
    }

    #[derive(Clone, Copy)]
    struct Desk(HDESK);
    // SAFETY: Handle desktop dùng được từ mọi luồng của tiến trình.
    unsafe impl Send for Desk {}

    fn state(w: WindowId) -> (bool, bool) {
        let h = HWND(w as *mut c_void);
        // SAFETY: Chỉ đọc trạng thái cửa sổ của test.
        unsafe { (IsIconic(h).as_bool(), IsZoomed(h).as_bool()) }
    }

    /// Cửa sổ phóng to của một app chậm, trên desktop riêng để không ai thấy và không cướp quyền gõ của ai.
    #[test]
    fn a_burst_of_clicks_ends_where_the_user_wants_and_stays_maximized() {
        // SAFETY: Desktop riêng của test, tự mất khi tiến trình thoát.
        let desk = Desk(unsafe {
            CreateDesktopW(w!("PiluneThuCuaSo"), PCWSTR::null(), None, DESKTOP_CONTROL_FLAGS(0), GENERIC_ALL.0, None).unwrap()
        });
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let desk = desk;
            SLOW.set(70);
            // SAFETY: Luồng mới chưa có cửa sổ nào nên đổi desktop được, cửa sổ và vòng tin đều của luồng này.
            unsafe {
                SetThreadDesktop(desk.0).unwrap();
                let class = WNDCLASSW { lpfnWndProc: Some(slow_proc), lpszClassName: w!("Pilune.Slow"), ..Default::default() };
                RegisterClassW(&class);
                let style = WS_OVERLAPPEDWINDOW | WS_VISIBLE | WS_MAXIMIZE;
                let h = CreateWindowExW(WINDOW_EX_STYLE(0), class.lpszClassName, w!(""), style, 0, 0, 300, 200, None, None, None, None).unwrap();
                let _ = ShowWindow(h, SW_SHOWMAXIMIZED);
                tx.send(h.0 as WindowId).unwrap();
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    DispatchMessageW(&msg);
                }
            }
        });
        let window = rx.recv_timeout(Duration::from_secs(15)).unwrap();
        assert_eq!(state(window), (false, true));

        let shared = Shared::default();
        let own = shared.clone();
        thread::spawn(move || {
            let desk = desk;
            // SAFETY: Như trên, luồng chưa có cửa sổ nào.
            unsafe { SetThreadDesktop(desk.0).unwrap() };
            run(&own, |_| {});
        });
        let put = |shared: &Shared, window, show| {
            put(&mut shared.0.lock().unwrap().pending, window, show);
            shared.1.notify_one();
        };
        let settle = |want: (bool, bool)| {
            let end = Instant::now() + Duration::from_secs(10);
            while state(window) != want && Instant::now() < end {
                thread::sleep(Duration::from_millis(10));
            }
            // Không được có lệnh nào tới muộn làm đổi trạng thái đã đúng.
            thread::sleep(Duration::from_millis(400));
            assert_eq!(state(window), want);
        };
        for clicks in [15, 16, 21] {
            RESIZED.store(0, Ordering::Relaxed);
            let from = state(window).0;
            for i in 0..clicks {
                put(&shared, window, if i % 2 == 0 { from } else { !from });
                // Bấm dồn khi cửa sổ còn đang xử lý lần thu/phóng đầu tiên.
                if i == 0 {
                    let end = Instant::now() + Duration::from_secs(10);
                    while RESIZED.load(Ordering::Relaxed) == 0 {
                        assert!(Instant::now() < end, "chưa nhận WM_SIZE");
                        thread::sleep(Duration::from_millis(1));
                    }
                }
            }
            let small = if clicks % 2 == 1 { !from } else { from };
            settle((small, !small));
            assert!(RESIZED.load(Ordering::Relaxed) < clicks, "app chậm không phải làm hết từng cú bấm");
        }
        // Cú bấm cuối để cửa sổ hiện ra thì nó phải phóng to như cũ.
        put(&shared, window, true);
        settle((false, true));
    }
}

#[test]
fn idle_thread_releases_queue() {
    let shared = Shared::default();
    shared.0.lock().unwrap().running = true;
    let own = shared.clone();
    let t = thread::spawn(move || run(&own, |_| {}));
    let end = Instant::now() + RECENT + Duration::from_secs(4);
    while !t.is_finished() {
        assert!(Instant::now() < end);
        thread::sleep(Duration::from_millis(20));
    }
    t.join().unwrap();
    assert!(!shared.0.lock().unwrap().running);
}
