//! Menu chuột phải của app khay, mở từ thẻ khay. Thẻ mất quyền gõ vì app phải lên trước mới mở được menu, nên cần biết
//! menu còn mở hay người dùng đã sang chỗ khác.

use pilune_core::data::Ms;
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWL_EXSTYLE, GetForegroundWindow, GetWindowLongW, GetWindowRect, GetWindowThreadProcessId,
    IsWindowVisible, WS_EX_TOPMOST,
};
use windows::core::BOOL;

/// App chậm tới mấy cũng mở menu trong chừng này.
const OPEN_MS: Ms = 1_500;
/// App lên trước bằng cửa sổ thật của nó: chờ chừng này xem có phải nó sắp mở menu không.
const WINDOW_MS: Ms = 600;
/// Menu đóng rồi thì chờ thêm, vì mục vừa chọn có thể mở cửa sổ của app.
const GONE_MS: Ms = 300;

/// Cửa sổ đang ở trước.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Front {
    pub hwnd: isize,
    pub pid: u32,
    /// App đó đang có cửa sổ nổi trên cùng. Menu của Windows cũng là một cửa sổ như vậy.
    pub popup: bool,
    /// App khay thường dùng một cửa sổ ẩn để nhận tin, menu đóng rồi thì cửa sổ đó vẫn ở trước.
    pub visible: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Wait,
    /// Menu đã đóng: thẻ lấy lại quyền gõ.
    Back,
    /// Người dùng đã sang chỗ khác, hoặc app vừa mở cửa sổ của nó.
    Leave,
}

#[derive(Clone, Debug)]
pub struct MenuWatch {
    before: Vec<(u32, isize)>,
    since: Ms,
    pid: Option<u32>,
    /// Lần cuối thấy menu còn mở.
    seen: Option<Ms>,
}

impl MenuWatch {
    pub fn new(now: Ms) -> Self {
        let mut ctx = Popup { pid: None, before: &[], visible: Vec::new(), found: false };
        enumerate(&mut ctx);
        Self { since: now, pid: None, seen: None, before: ctx.visible }
    }

    pub fn opened(mut self, now: Ms) -> Self {
        self.since = now;
        self
    }

    fn has_new_popup(&self, pid: u32) -> bool {
        let mut ctx = Popup { pid: Some(pid), before: &self.before, visible: Vec::new(), found: false };
        enumerate(&mut ctx);
        ctx.found
    }

    pub fn step(&mut self, now: Ms, front: Option<Front>) -> Step {
        // Đang chuyển từ cửa sổ này sang cửa sổ khác thì Windows chưa có cửa sổ nào ở trước.
        let Some(front) = front else { return Step::Wait };
        let waited = now.saturating_sub(self.since);
        if *self.pid.get_or_insert(front.pid) != front.pid {
            return Step::Leave;
        }
        if front.popup {
            self.seen = Some(now);
            return Step::Wait;
        }
        if front.visible {
            return if self.seen.is_some() || waited >= WINDOW_MS { Step::Leave } else { Step::Wait };
        }
        let closed = self.seen.map_or(waited >= OPEN_MS, |at| now.saturating_sub(at) >= GONE_MS);
        if closed { Step::Back } else { Step::Wait }
    }
}

struct Popup<'a> {
    pid: Option<u32>,
    before: &'a [(u32, isize)],
    visible: Vec<(u32, isize)>,
    found: bool,
}

unsafe extern "system" fn enum_popup(h: HWND, l: LPARAM) -> BOOL {
    // SAFETY: Con trỏ tới `Popup` nằm trên ngăn xếp trong suốt lời gọi đồng bộ `EnumWindows`.
    let ctx = unsafe { &mut *(l.0 as *mut Popup) };
    let (mut pid, mut r) = (0u32, RECT::default());
    // SAFETY: Chỉ đọc trạng thái của cửa sổ do Windows truyền vào.
    unsafe {
        GetWindowThreadProcessId(h, Some(&mut pid));
        if ctx.pid.is_none_or(|wanted| pid == wanted)
            && IsWindowVisible(h).as_bool()
            && GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0
            && GetWindowRect(h, &mut r).is_ok()
            && r.right > r.left
            && r.bottom > r.top
        {
            let key = (pid, h.0 as isize);
            if ctx.pid.is_none() {
                ctx.visible.push(key);
            } else {
                ctx.found = !ctx.before.contains(&key);
            }
        }
    }
    BOOL::from(!ctx.found)
}

fn enumerate(ctx: &mut Popup<'_>) {
    // SAFETY: `ctx` sống suốt lời gọi đồng bộ. Hàm trả lỗi khi dừng giữa chừng, nên không xem kết quả.
    let _ = unsafe { EnumWindows(Some(enum_popup), LPARAM((ctx as *mut Popup) as isize)) };
}

pub fn front(watch: &MenuWatch) -> Option<Front> {
    let mut pid = 0u32;
    // SAFETY: Chỉ đọc cửa sổ đang ở trước.
    let (hwnd, visible) = unsafe {
        let hwnd = GetForegroundWindow();
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        (hwnd, IsWindowVisible(hwnd).as_bool())
    };
    (pid != 0).then(|| Front { hwnd: hwnd.0 as isize, pid, popup: watch.has_new_popup(pid), visible })
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, SW_SHOWNOACTIVATE, ShowWindow, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
    };
    use windows::core::w;

    fn at(pid: u32, popup: bool, visible: bool) -> Option<Front> {
        Some(Front { hwnd: 1, pid, popup, visible })
    }

    #[test]
    fn the_card_waits_for_the_menu_and_takes_the_focus_back_when_it_closes() {
        // Cửa sổ ẩn lên trước, menu mở chậm, người dùng xem một lúc rồi bấm Esc.
        let mut w = MenuWatch::new(0);
        assert_eq!(w.step(0, None), Step::Wait);
        assert_eq!(w.step(100, at(7, false, false)), Step::Wait);
        assert_eq!(w.step(900, at(7, true, false)), Step::Wait);
        assert_eq!(w.step(60_000, at(7, true, false)), Step::Wait);
        assert_eq!(w.step(60_100, at(7, false, false)), Step::Wait);
        assert_eq!(w.step(60_300, at(7, false, false)), Step::Back);

        // App không mở menu nào.
        let mut w = MenuWatch::new(0);
        assert_eq!(w.step(1_499, at(7, false, false)), Step::Wait);
        assert_eq!(w.step(1_500, at(7, false, false)), Step::Back);
    }

    #[test]
    fn the_card_leaves_when_the_user_or_the_app_moves_on() {
        // Bấm sang app khác lúc menu đang mở.
        let mut w = MenuWatch::new(0);
        assert_eq!(w.step(100, at(7, true, false)), Step::Wait);
        assert_eq!(w.step(200, at(8, false, true)), Step::Leave);

        // Chọn "Cài đặt" trong menu thì app mở cửa sổ của nó.
        let mut w = MenuWatch::new(0);
        assert_eq!(w.step(100, at(7, true, false)), Step::Wait);
        assert_eq!(w.step(200, at(7, false, true)), Step::Leave);

        // App lên trước bằng cửa sổ thật rồi mới mở menu.
        let mut w = MenuWatch::new(0);
        assert_eq!(w.step(100, at(7, false, true)), Step::Wait);
        assert_eq!(w.step(300, at(7, true, true)), Step::Wait);
        let mut w = MenuWatch::new(0);
        assert_eq!(w.step(600, at(7, false, true)), Step::Leave);
    }

    #[test]
    fn a_floating_window_of_the_app_counts_as_its_menu() {
        let before = MenuWatch::new(0);
        // SAFETY: Cửa sổ 2 px ngoài màn hình của chính luồng này, không nhận tiêu điểm, huỷ ngay sau khi đo.
        unsafe {
            let style = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            let h = CreateWindowExW(style, w!("STATIC"), None, WS_POPUP, -30_000, -30_000, 2, 2, None, None, None, None)
                .unwrap();
            assert!(!before.has_new_popup(std::process::id()), "chưa hiện thì chưa tính");
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            assert!(before.has_new_popup(std::process::id()));
            let watch = MenuWatch::new(0);
            assert!(!watch.has_new_popup(std::process::id()));
            DestroyWindow(h).unwrap();
        }
        assert!(!before.has_new_popup(std::process::id()));
    }
}
