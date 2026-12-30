//! Chỗ mỗi cửa sổ bay về khi thu nhỏ và bay ra khi mở lại. Windows tự vẽ hiệu ứng đó, chỉ hỏi các cửa sổ đã gọi
//! `RegisterShellHookWindow` (`HSHELL_GETMINRECT`) xem ô đích ở đâu, và lấy câu trả lời cuối cùng. Taskbar gốc đang ẩn
//! đăng ký trước nên Pilune trả lời sau nó. Có luồng riêng vì Windows chỉ chờ trong chốc lát.

use std::{
    cell::RefCell,
    collections::HashMap,
    mem::size_of,
    sync::{Arc, Mutex, Once, OnceLock, mpsc},
    thread::{self, JoinHandle},
};

use pilune_core::data::{Rect, WindowId};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
        UI::WindowsAndMessaging::*,
    },
    core::{PCWSTR, w},
};

const CLASS: PCWSTR = w!("Pilune.Landing");
/// Explorer mở lại thì đăng ký sau Pilune, nên chờ nó xong rồi đăng ký lại để vẫn là câu trả lời cuối.
const AGAIN_MS: u32 = 3_000;

type Spots = Arc<Mutex<HashMap<WindowId, Rect>>>;

thread_local! { static SPOTS: RefCell<Option<Spots>> = const { RefCell::new(None) }; }

fn messages() -> (u32, u32) {
    static IDS: OnceLock<(u32, u32)> = OnceLock::new();
    // SAFETY: Đăng ký hai tên tin tĩnh của Windows.
    *IDS.get_or_init(|| unsafe { (RegisterWindowMessageW(w!("SHELLHOOK")), RegisterWindowMessageW(w!("TaskbarCreated"))) })
}

pub struct Landing {
    spots: Spots,
    thread: Option<(u32, JoinHandle<()>)>,
    #[cfg(test)]
    hwnd: isize,
}

impl Landing {
    pub fn start() -> Self {
        let spots = Spots::default();
        let (tx, rx) = mpsc::sync_channel(1);
        let shared = spots.clone();
        let thread = thread::Builder::new().name("test-window".into()).spawn(move || run(shared, tx)).ok();
        let (tid, _hwnd) = rx.recv().unwrap_or_default();
        Self {
            spots,
            thread: thread.map(|t| (tid, t)),
            #[cfg(test)]
            hwnd: _hwnd,
        }
    }

    /// Ô của từng cửa sổ, pixel thật trên màn hình. Cửa sổ không có ở đây thì để taskbar gốc trả lời.
    pub fn set(&self, spots: HashMap<WindowId, Rect>) {
        if let Ok(mut now) = self.spots.lock()
            && *now != spots
        {
            *now = spots;
        }
    }
}

impl Drop for Landing {
    fn drop(&mut self) {
        if let Some((tid, thread)) = self.thread.take() {
            // SAFETY: Nhờ vòng tin của luồng do chính đối tượng này mở tự thoát.
            unsafe {
                let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
            }
            let _ = thread.join();
        }
    }
}

fn run(spots: Spots, ready: mpsc::SyncSender<(u32, isize)>) {
    SPOTS.set(Some(spots));
    let hwnd = create();
    // SAFETY: Chỉ đọc số của luồng hiện tại.
    let _ = ready.send((unsafe { GetCurrentThreadId() }, hwnd.0 as isize));
    if hwnd.is_invalid() {
        return;
    }
    let mut msg = MSG::default();
    // SAFETY: Vòng tin chuẩn của cửa sổ do luồng này tạo, huỷ cửa sổ trước khi luồng kết thúc.
    unsafe {
        let _ = RegisterShellHookWindow(hwnd);
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            DispatchMessageW(&msg);
        }
        let _ = DeregisterShellHookWindow(hwnd);
        let _ = DestroyWindow(hwnd);
    }
}

fn create() -> HWND {
    static CLASS_ONCE: Once = Once::new();
    // SAFETY: Cửa sổ ẩn cấp cao, vì cửa sổ chỉ nhận tin không được nghe `TaskbarCreated` và shell hook.
    unsafe {
        let Ok(inst) = GetModuleHandleW(None) else { return HWND::default() };
        CLASS_ONCE.call_once(|| {
            let wc = WNDCLASSW { lpfnWndProc: Some(wnd_proc), hInstance: inst.into(), lpszClassName: CLASS, ..Default::default() };
            RegisterClassW(&wc);
        });
        let ex = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        CreateWindowExW(ex, CLASS, w!(""), WS_POPUP, 0, 0, 0, 0, None, None, Some(inst.into()), None).unwrap_or_default()
    }
}

/// `SHELLHOOKINFO::rc` khai là `RECT` nhưng Windows ghi và đọc bốn số 16 bit.
fn short(r: Rect) -> Option<[i16; 4]> {
    let [l, t, r, b] = [r.x, r.y, r.x + r.w, r.y + r.h].map(|v| i16::try_from(v).ok());
    Some([l?, t?, r?, b?])
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let (hook, created) = messages();
    if msg == hook && w.0 as u32 == HSHELL_GETMINRECT && l.0 != 0 {
        let info = l.0 as *mut u8;
        // SAFETY: Với `HSHELL_GETMINRECT`, `lparam` là `SHELLHOOKINFO` ghi được, sống tới khi hàm này trả về.
        let window = unsafe { info.cast::<WindowId>().read_unaligned() };
        let spot = SPOTS.with_borrow(|s| s.as_ref()?.lock().ok()?.get(&window).copied()).and_then(short);
        if let Some(spot) = spot {
            // SAFETY: Như trên, khung chữ nhật nằm ngay sau `hwnd`.
            unsafe { info.add(size_of::<HWND>()).cast::<[i16; 4]>().write_unaligned(spot) };
            return LRESULT(1);
        }
    } else if msg == created {
        // SAFETY: Hẹn giờ trên cửa sổ của chính luồng này.
        unsafe {
            SetTimer(Some(hwnd), 1, AGAIN_MS, None);
        }
    } else if msg == WM_TIMER {
        // SAFETY: Đăng ký lại cửa sổ của chính luồng này để đứng sau Explorer vừa mở lại.
        unsafe {
            let _ = KillTimer(Some(hwnd), 1);
            let _ = DeregisterShellHookWindow(hwnd);
            let _ = RegisterShellHookWindow(hwnd);
        }
        return LRESULT(0);
    }
    // SAFETY: Tin khác do Windows xử lý, kể cả tin gốc mà nó đổi thành `SHELLHOOK`.
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_known_window_lands_on_its_icon_and_others_keep_the_taskbars_answer() {
        let landing = Landing::start();
        landing.set(HashMap::from([(77, Rect { x: -30, y: 1040, w: 22, h: 22 }), (88, Rect { x: 40_000, y: 0, w: 22, h: 22 })]));
        // Cùng dáng với khối Windows đưa: `hwnd` rồi bốn số 16 bit do taskbar gốc điền sẵn.
        let ask = |window: WindowId| {
            let mut info = [window, 0];
            let old = [1i16, 2, 3, 4];
            // SAFETY: `info` đủ 16 byte và sống suốt lời gọi đồng bộ trong cùng tiến trình.
            unsafe {
                info.as_mut_ptr().add(1).cast::<[i16; 4]>().write_unaligned(old);
                let l = LPARAM(info.as_mut_ptr() as isize);
                let to = HWND(landing.hwnd as _);
                let took = SendMessageW(to, messages().0, Some(WPARAM(HSHELL_GETMINRECT as usize)), Some(l)).0;
                (took, info.as_ptr().add(1).cast::<[i16; 4]>().read_unaligned())
            }
        };
        assert_eq!(ask(77), (1, [-30, 1040, -8, 1062]));
        assert_eq!(ask(5), (0, [1, 2, 3, 4]), "cửa sổ lạ thì giữ câu trả lời của taskbar gốc");
        assert_eq!(ask(88), (0, [1, 2, 3, 4]), "ngoài tầm 16 bit thì thôi");
    }
}
