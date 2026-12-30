//! Trả lời thẳng các câu hỏi taskbar lặp lại (`SHAppBarMessage`). Có app hỏi hàng trăm lần mỗi giây,
//! chuyển từng câu sang Explorer tốn nhiều CPU ở cả hai phía.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HANDLE;
use windows::Win32::UI::Shell::{
    ABM_GETAUTOHIDEBAR, ABM_GETAUTOHIDEBAREX, ABM_GETSTATE, ABM_GETTASKBARPOS, SHLockShared, SHUnlockShared,
};

const KEEP: Duration = Duration::from_millis(250);
/// `APPBARDATA` 40 byte, rồi mã lệnh, vùng nhớ chung và pid của app hỏi, mỗi mục 8 byte.
const LEN: usize = 64;
type Data = [u8; 40];

pub(super) struct Ask {
    msg: u32,
    data: Data,
    shared: HANDLE,
    pid: u32,
}

impl Ask {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != LEN {
            return None;
        }
        let int = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let shared = usize::from_le_bytes(bytes[48..56].try_into().unwrap());
        Some(Self { msg: int(40), data: bytes[..40].try_into().unwrap(), shared: HANDLE(shared as _), pid: int(56) })
    }

    fn cached(&self) -> bool {
        [ABM_GETSTATE, ABM_GETTASKBARPOS, ABM_GETAUTOHIDEBAR, ABM_GETAUTOHIDEBAREX].contains(&self.msg)
    }

    /// Chạy `f` trên vùng nhớ app gửi kèm để nhận kết quả.
    fn shared<T>(&self, f: impl FnOnce(*mut Data) -> T) -> Option<T> {
        // SAFETY: Shell của app hỏi cấp vùng này và chờ tới khi ta trả lời. Vùng dài ít nhất một
        // `APPBARDATA`, chỉ dùng khi khoá được, mở khoá trước khi trả lời.
        unsafe {
            let p = SHLockShared(self.shared, self.pid);
            if p.is_null() {
                return None;
            }
            let out = f(p.cast());
            let _ = SHUnlockShared(p);
            Some(out)
        }
    }
}

struct Answer {
    at: Instant,
    msg: u32,
    data: Data,
    result: isize,
    /// Dữ liệu trả qua vùng nhớ chung, chỉ có ở câu hỏi vị trí.
    out: Option<Data>,
}

/// `SHQueryUserNotificationState` hỏi Explorer bằng tin này. Bài thử bên dưới giữ mã này đúng.
pub(super) const ASK_BUSY: u32 = windows::Win32::UI::WindowsAndMessaging::WM_USER + 239;

/// Câu trả lời gần nhất cho [`ASK_BUSY`], chỉ dùng lại khi tham số giống hệt.
pub(super) struct Busy(Instant, (usize, isize), isize);

impl Busy {
    pub fn new(ask: (usize, isize), result: isize) -> Self {
        Self(Instant::now(), ask, result)
    }

    pub fn get(&self, ask: (usize, isize)) -> Option<isize> {
        (self.1 == ask && self.0.elapsed() < KEEP).then_some(self.2)
    }
}

#[derive(Default)]
pub(super) struct Cache(Vec<Answer>);

impl Cache {
    pub fn get(&self, ask: &Ask) -> Option<isize> {
        let hit = self.0.iter().find(|a| a.msg == ask.msg && a.data == ask.data && a.at.elapsed() < KEEP)?;
        if let Some(out) = hit.out {
            // SAFETY: `shared` chỉ đưa con trỏ còn khoá, không đòi căn địa chỉ vì ghi từng byte.
            ask.shared(|p| unsafe { p.write_unaligned(out) })?;
        }
        Some(hit.result)
    }

    pub fn put(&mut self, ask: &Ask, result: isize) {
        // Lệnh đổi thanh làm mọi câu trả lời cũ có thể sai.
        if !ask.cached() {
            self.0.clear();
            return;
        }
        self.0.retain(|a| a.at.elapsed() < KEEP && (a.msg, a.data) != (ask.msg, ask.data));
        let mut out = None;
        if ask.msg == ABM_GETTASKBARPOS {
            // SAFETY: Như trên, chỉ đọc 40 byte Explorer vừa ghi.
            out = ask.shared(|p| unsafe { p.read_unaligned() });
            if result == 0 || out.is_none() {
                return;
            }
        }
        if self.0.len() < 16 {
            self.0.push(Answer { at: Instant::now(), msg: ask.msg, data: ask.data, result, out });
        }
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }
}

/// Số tin luồng khay đã nhận: icon, hỏi taskbar, hỏi taskbar trả lời thẳng, tin gửi kèm khác, tin chuyển tiếp.
static COUNTS: [AtomicU32; 5] = [const { AtomicU32::new(0) }; 5];

#[derive(Clone, Copy)]
pub(super) enum Seen { Icon, Ask, Hit, Other, Forward }

pub(super) fn seen(what: Seen) {
    COUNTS[what as usize].fetch_add(1, Ordering::Relaxed);
}

static KINDS: Mutex<BTreeMap<u32, u32>> = Mutex::new(BTreeMap::new());

pub(super) fn seen_message(m: u32) {
    if let Ok(mut kinds) = KINDS.lock() {
        *kinds.entry(m).or_default() += 1;
    }
}

/// Bốn mã tin tới cửa sổ khay nhiều nhất cùng số lần.
pub fn busiest() -> Vec<(u32, u32)> {
    let mut list: Vec<_> = KINDS.lock().map(|k| k.iter().map(|(m, n)| (*m, *n)).collect()).unwrap_or_default();
    list.sort_by_key(|&(_, n)| std::cmp::Reverse(n));
    list.truncate(4);
    list
}

/// Chỉ có số đếm, không có tên app hay nội dung tin.
pub fn counts() -> [u32; 5] {
    COUNTS.each_ref().map(|c| c.load(Ordering::Relaxed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::sync::mpsc;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::DataExchange::COPYDATASTRUCT;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::StationsAndDesktops::{CreateDesktopW, SetThreadDesktop};
    use windows::Win32::UI::Shell::*;
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::w;

    // Explorer giả: đếm số lần bị hỏi, trả vị trí riêng cho mỗi lần.
    thread_local!(static STATE: RefCell<(Cache, u32)> = RefCell::default());

    static BUSY_ASKS: Mutex<Vec<(usize, isize)>> = Mutex::new(Vec::new());

    unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if m == ASK_BUSY {
            BUSY_ASKS.lock().unwrap().push((w.0, l.0));
            return LRESULT(QUNS_ACCEPTS_NOTIFICATIONS.0 as isize);
        }
        if m == WM_COPYDATA {
            // SAFETY: Chỉ dùng cửa sổ và desktop của bài thử, dữ liệu sống tới khi lời gọi trả về.
            let c = unsafe { &*(l.0 as *const COPYDATASTRUCT) };
            assert_eq!(c.dwData, 0);
            // SAFETY: Chỉ dùng cửa sổ và desktop của bài thử, dữ liệu sống tới khi lời gọi trả về.
            let ask = Ask::parse(unsafe { std::slice::from_raw_parts(c.lpData.cast::<u8>(), c.cbData as usize) }).unwrap();
            assert_eq!(ask.pid, std::process::id());
            return LRESULT(STATE.with_borrow_mut(|(cache, asked)| {
                if let Some(r) = cache.get(&ask) { return r; }
                *asked += 1;
                if ask.msg == ABM_GETTASKBARPOS {
                    // SAFETY: Chỉ dùng cửa sổ và desktop của bài thử, dữ liệu sống tới khi lời gọi trả về.
                    ask.shared(|p| unsafe { (&mut *p)[20..24].copy_from_slice(&(100 + *asked).to_le_bytes()) }).unwrap();
                }
                let r = 10 + *asked as isize;
                cache.put(&ask, r);
                r
            }));
        }
        // SAFETY: Chỉ dùng cửa sổ và desktop của bài thử, dữ liệu sống tới khi lời gọi trả về.
        unsafe { DefWindowProcW(h, m, w, l) }
    }

    #[test]
    fn repeats_are_answered_here_until_the_bar_changes() {
        // SAFETY: Chỉ dùng cửa sổ và desktop của bài thử, dữ liệu sống tới khi lời gọi trả về.
        let desk = unsafe { CreateDesktopW(w!("PiluneCheckAppBar"), None, None, Default::default(), 0x1ff, None).unwrap() };
        let raw = desk.0 as usize;
        let (tx, rx) = mpsc::channel();
        // SAFETY: Chỉ dùng cửa sổ và desktop của bài thử, dữ liệu sống tới khi lời gọi trả về.
        let host = std::thread::spawn(move || unsafe {
            SetThreadDesktop(windows::Win32::System::StationsAndDesktops::HDESK(raw as _)).unwrap();
            let inst = GetModuleHandleW(None).unwrap().into();
            let wc = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: inst, lpszClassName: w!("Shell_TrayWnd"), ..Default::default() };
            RegisterClassW(&wc);
            let h = CreateWindowExW(WS_EX_TOOLWINDOW, w!("Shell_TrayWnd"), None, WS_POPUP, 1, 2, 3, 4, None, None, Some(inst), None).unwrap();
            tx.send(h.0 as usize).unwrap();
            let mut m = MSG::default();
            while GetMessageW(&mut m, None, 0, 0).0 > 0 { DispatchMessageW(&m); }
            STATE.with_borrow(|s| s.1)
        });
        let h = rx.recv().unwrap();
        // SAFETY: Chỉ dùng cửa sổ và desktop của bài thử, dữ liệu sống tới khi lời gọi trả về.
        std::thread::spawn(move || unsafe {
            SetThreadDesktop(windows::Win32::System::StationsAndDesktops::HDESK(raw as _)).unwrap();
            let ask = |msg, edge| {
                let mut d = APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, uEdge: edge, ..Default::default() };
                (SHAppBarMessage(msg, &mut d), d.rc.top)
            };
            assert_eq!(ask(ABM_GETSTATE, 0).0, 11);
            assert_eq!(ask(ABM_GETSTATE, 0).0, 11);
            // Vị trí đi qua vùng nhớ chung, mỗi lần hỏi là một vùng mới.
            assert_eq!(ask(ABM_GETTASKBARPOS, 0), (12, 102));
            assert_eq!(ask(ABM_GETTASKBARPOS, 0), (12, 102));
            // Mép khác là câu hỏi khác.
            assert_eq!(ask(ABM_GETAUTOHIDEBAR, 1).0, 13);
            assert_eq!(ask(ABM_GETAUTOHIDEBAR, 2).0, 14);
            assert_eq!(ask(ABM_GETAUTOHIDEBAR, 1).0, 13);
            // Lệnh đổi thanh luôn tới Explorer và bỏ mọi câu trả lời cũ.
            assert_eq!(ask(ABM_SETSTATE, 0).0, 15);
            assert_eq!(ask(ABM_GETSTATE, 0).0, 16);
            std::thread::sleep(KEEP);
            assert_eq!(ask(ABM_GETSTATE, 0).0, 17);
            // Hai lần hỏi phải tới đây với tham số như nhau thì mới nhớ được câu trả lời.
            let _ = (SHQueryUserNotificationState(), SHQueryUserNotificationState());
            let asks = BUSY_ASKS.lock().unwrap().clone();
            assert!(asks.len() == 2 && asks[0] == asks[1], "{asks:x?}");
            let busy = Busy::new(asks[0], 5);
            assert_eq!(busy.get(asks[1]), Some(5));
            assert_eq!(busy.get((asks[0].0 + 1, 0)), None);
            PostMessageW(Some(HWND(h as _)), WM_QUIT, WPARAM(0), LPARAM(0)).unwrap();
        }).join().unwrap();
        assert_eq!(host.join().unwrap(), 7);
    }
}
