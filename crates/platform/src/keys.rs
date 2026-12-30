//! Phím Pilune giành từ Windows: Win, `Win`+số, Alt+Tab. Mọi phím khác đi qua nguyên vẹn.
//!
//! Hook chỉ chuyển phím cho [`Machine`] rồi gửi kết quả qua kênh, vì Windows sẽ lặng lẽ bỏ hook nào trả lời chậm.
//! Trạng thái Win, Alt, Shift, Ctrl luôn đọc từ Windows lúc phím tới, không tự nhớ: khoá máy, đổi desktop hay app quyền
//! quản trị lên trước đều làm mất tin nhả phím.
use std::{
    cell::RefCell,
    io,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
};

use pilune_core::msg::Hot;
use pilune_core::snap::Shortcut;
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
    System::{LibraryLoader::GetModuleHandleW, SystemInformation::GetTickCount64, Threading::GetCurrentThreadId},
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

/// Ngưỡng trả lời của luồng giao diện (1 giây) trước khi hook nhường `Ctrl+Shift+Esc` cho Windows.
const UI_ALIVE_MS: u64 = 1_000;
/// Chỉ gửi ping kiểm tra luồng giao diện nếu lần trả lời gần nhất đã cũ hơn mốc này.
const UI_PING_GAP_MS: u64 = 400;

#[derive(Debug)]
struct Shared {
    last_pong: AtomicU64,
    admin_key: HeldKey,
}

/// Nhịp sống của luồng giao diện để hook biết nó còn trả lời hay đã treo.
#[derive(Clone, Debug)]
pub struct UiHealth {
    shared: Arc<Shared>,
    ping_hwnd: isize,
    ping_msg: u32,
    foreground: Option<isize>,
}

impl UiHealth {
    pub fn new(ping_hwnd: isize, ping_msg: u32) -> Self {
        Self {
            shared: Arc::new(Shared { last_pong: AtomicU64::new(now()), admin_key: HeldKey::default() }),
            ping_hwnd,
            ping_msg,
            foreground: None,
        }
    }

    #[cfg(test)]
    fn with_pong(last_pong: u64) -> Self {
        let health = Self::new(0, 0);
        health.shared.last_pong.store(last_pong, Ordering::Release);
        health
    }

    pub(crate) fn for_helper(hwnd: isize) -> Self {
        Self { foreground: Some(hwnd), ..Self::new(0, 0) }
    }

    pub fn pong(&self) {
        self.shared.last_pong.store(now(), Ordering::Release);
    }

    pub(crate) fn admin_down(&self, vk: u8) {
        self.shared.admin_key.press(vk, now());
    }

    pub(crate) fn admin_up(&self, vk: u8) {
        self.shared.admin_key.consume(vk, false, now());
    }

    pub(crate) fn admin_held(&self, vk: u8) -> bool {
        self.shared.admin_key.0.load(Ordering::Acquire) as u8 == vk
    }

    pub(crate) fn reset_admin_key(&self) {
        self.shared.admin_key.0.store(0, Ordering::Release);
    }

    pub fn alive_at(&self, at_ms: u64) -> bool {
        // Trợ thủ nhận nhịp sống qua pipe, chậm hơn một nhịp.
        let limit = if self.foreground.is_some() { UI_ALIVE_MS * 3 / 2 } else { UI_ALIVE_MS };
        at_ms.saturating_sub(self.shared.last_pong.load(Ordering::Acquire)) <= limit
    }

    /// Giao diện vừa trả lời, chưa cần hỏi lại.
    pub(crate) fn just_ponged(&self) -> bool {
        now().saturating_sub(self.shared.last_pong.load(Ordering::Acquire)) < UI_PING_GAP_MS
    }

    pub(crate) fn heartbeat(&self) -> u64 {
        self.maybe_ping(now());
        self.shared.last_pong.load(Ordering::Acquire)
    }

    fn maybe_ping(&self, at_ms: u64) {
        if self.ping_hwnd == 0 || self.ping_msg == 0 {
            return;
        }
        let last = self.shared.last_pong.load(Ordering::Acquire);
        if at_ms.saturating_sub(last) >= UI_PING_GAP_MS {
            // SAFETY: `PostMessageW` không chặn hook; nếu cửa sổ đã đóng thì Windows bỏ qua.
            unsafe {
                let _ = PostMessageW(Some(HWND(self.ping_hwnd as _)), self.ping_msg, WPARAM(0), LPARAM(0));
            }
        }
    }
}

/// Phím chưa có chức năng. Bấm kèm Win hoặc Alt để Windows không mở Start hay thanh menu.
const MASK: VIRTUAL_KEY = VIRTUAL_KEY(0xe8);
/// Nhịp kiểm tra Windows có lặng lẽ bỏ hook hay không.
const CHECK_MS: u32 = 6_000;
/// Nhịp xem Alt còn giữ không, chỉ chạy trong lúc đang chọn cửa sổ.
const CHOOSING_MS: u32 = 250;
/// Hook báo vòng lặp của luồng phím rằng vừa bắt đầu hoặc thôi chọn cửa sổ.
const WM_CHOOSING: u32 = WM_APP + 1;
/// Giữ Win lâu hơn thì là đang nghĩ tới một tổ hợp, không phải bấm mở Start.
const TAP_MS: u64 = 500;
/// Giữ phím thì Windows lặp lại tin nhấn. Cách nhau lâu hơn thì là lần nhấn mới, tin nhả đã mất.
/// Windows cho chỉnh thời gian chờ trước khi lặp tới 2 giây.
const REPEAT_MS: u64 = 2_100;

// Windows chỉ lặp phím vừa nhấn. Gộp mã phím và mốc cuối để hook không phải chờ luồng pipe.
#[derive(Debug, Default)]
struct HeldKey(AtomicU64);

impl HeldKey {
    fn press(&self, vk: u8, ms: u64) {
        self.0.store(ms << 8 | u64::from(vk), Ordering::Release);
    }

    fn consume(&self, vk: u8, down: bool, ms: u64) -> bool {
        let held = self.0.load(Ordering::Acquire);
        if held == 0 || held as u8 != vk {
            return false;
        }
        // Chỉ dùng thời hạn khi mất tin nhả. Mỗi tin lặp thật gia hạn lần giữ này.
        let active = ms.saturating_sub(held >> 8) <= REPEAT_MS;
        let next = if down && active { ms << 8 | u64::from(vk) } else { 0 };
        self.0.compare_exchange(held, next, Ordering::AcqRel, Ordering::Acquire).is_ok() && active
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KeyEvent {
    Hot(Hot),
    Down(Hot, u8),
    Up(u8),
}

/// Những phím người dùng cho Pilune nhận. `numbers` là `Win`+số khi taskbar bị ẩn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Want {
    pub terminal: u16,
    pub win: bool,
    pub disable_game_win: bool,
    pub tab: bool,
    pub win_a: bool,
    pub win_b: bool,
    pub win_v: bool,
    pub win_n: bool,
    pub win_s: bool,
    pub win_x: bool,
    pub ctrl_shift_esc: bool,
    pub volume: bool,
    pub numbers: bool,
    pub prtsc: bool,
    pub snap: Option<Shortcut>,
    /// Phím chụp thứ hai. Không gửi sang trợ thủ, nên app quản trị ở trước thì chỉ phím đầu chạy.
    pub snap_more: Option<Shortcut>,
    pub chat: Option<Shortcut>,
}

impl Want {
    pub fn any(self) -> bool {
        self.terminal != 0
            || self.win
            || self.disable_game_win
            || self.tab
            || self.win_a
            || self.win_b
            || self.win_v
            || self.win_n
            || self.win_s
            || self.win_x
            || self.ctrl_shift_esc
            || self.volume
            || self.numbers
            || self.prtsc
            || self.snap.is_some()
            || self.snap_more.is_some()
            || self.chat.is_some()
    }
}

/// Các phím phụ đang giữ lúc một phím tới, không tính chính phím đó.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Mods {
    win: bool,
    alt: bool,
    shift: bool,
    ctrl: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Mask {
    #[default]
    No,
    /// Gửi phím che.
    Key,
    /// Gửi phím che rồi nhả Win thay cho tin nhả vừa chặn.
    KeyThenWinUp,
}

/// Phải làm gì với một phím.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Out {
    block: bool,
    hot: Option<Hot>,
    mask: Mask,
    /// Trước hết chốt lần chọn cũ, vì tin nhả Alt đã mất.
    commit: bool,
}

const PASS: Out = Out { block: false, hot: None, mask: Mask::No, commit: false };
const BLOCK: Out = Out { block: true, ..PASS };

fn block(hot: Hot) -> Out {
    Out { hot: Some(hot), ..BLOCK }
}

enum WinTap {
    Pass,
    Start,
    Ignore,
}

/// Máy trạng thái thuần, không gọi Windows.
struct Machine {
    want: Want,
    /// Lúc bắt đầu nhấn Win, và tới giờ có còn là một lần bấm riêng hay không.
    win: Option<(u64, WinTap)>,
    /// Đang giữ Alt để chọn cửa sổ.
    choosing: bool,
    /// Đã nhường lượt Alt này cho Windows do phím che bị từ chối.
    alt_pass: bool,
    /// Alt vật lý vừa đến nhưng Windows chưa cập nhật trạng thái phím.
    alt_at: [Option<u64>; 2],
    /// Phím nào đang giữ và lần nhấn đó đã chặn hay đã cho qua. Quyết định một lần lúc nhấn: tin lặp và tin nhả theo
    /// đúng quyết định đó, dù lúc ấy bảng đã mở hay đã đóng. Nếu không, app nhận tin nhấn mà không có tin nhả.
    eaten: Keyset,
    passed: Keyset,
    /// Thời điểm nhấn gần nhất của từng mã phím.
    last: [u64; 256],
    last_vk: VIRTUAL_KEY,
}

/// Mỗi phím một bit.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Keyset([u64; 4]);

impl Keyset {
    fn at(vk: VIRTUAL_KEY) -> (usize, u64) {
        (usize::from(vk.0 >> 6) & 3, 1 << (vk.0 & 63))
    }
    fn any_pressed(&self, pressed: impl Fn(VIRTUAL_KEY) -> bool) -> bool {
        (0..256).map(VIRTUAL_KEY).any(|vk| self.has(vk) && pressed(vk))
    }
    fn has(&self, vk: VIRTUAL_KEY) -> bool {
        let (i, bit) = Self::at(vk);
        self.0[i] & bit != 0
    }
    /// Trả trạng thái trước đó.
    fn set(&mut self, vk: VIRTUAL_KEY, on: bool) -> bool {
        let (i, bit) = Self::at(vk);
        let was = self.0[i] & bit != 0;
        if on { self.0[i] |= bit } else { self.0[i] &= !bit }
        was
    }
}

fn is_win(vk: VIRTUAL_KEY) -> bool {
    matches!(vk, VK_LWIN | VK_RWIN)
}

fn is_alt(vk: VIRTUAL_KEY) -> bool {
    matches!(vk, VK_MENU | VK_LMENU | VK_RMENU)
}

fn is_modifier(vk: VIRTUAL_KEY) -> bool {
    is_win(vk)
        || is_alt(vk)
        || matches!(vk, VK_SHIFT | VK_LSHIFT | VK_RSHIFT | VK_CONTROL | VK_LCONTROL | VK_RCONTROL | VK_CAPITAL | VK_NUMLOCK)
}

/// Phím số ở hàng chính, đếm từ 0.
fn digit(vk: VIRTUAL_KEY) -> Option<usize> {
    (0x31..=0x39).contains(&vk.0).then(|| usize::from(vk.0 - 0x31))
}

fn volume_key(vk: VIRTUAL_KEY) -> Option<Hot> {
    match vk {
        VK_VOLUME_UP => Some(Hot::VolumeUp),
        VK_VOLUME_DOWN => Some(Hot::VolumeDown),
        VK_VOLUME_MUTE => Some(Hot::VolumeMute),
        _ => None,
    }
}

fn return_on_failure(hot: Hot) -> bool {
    matches!(
        hot,
        Hot::VolumeUp | Hot::VolumeDown | Hot::VolumeMute | Hot::Clips | Hot::Notices | Hot::Search
            | Hot::Quick | Hot::TaskManager | Hot::Tray | Hot::Control | Hot::Number(_) | Hot::NewWindow(_)
            | Hot::Terminal | Hot::Snap | Hot::Chat
    )
}

impl Machine {
    fn new(want: Want) -> Self {
        Self {
            want,
            win: None,
            choosing: false,
            alt_pass: false,
            alt_at: [None; 2],
            eaten: Keyset::default(),
            passed: Keyset::default(),
            last: [0; 256],
            last_vk: VIRTUAL_KEY(0),
        }
    }

    /// `full` cho biết app đang dùng có chiếm trọn màn hình không, `audio` cho biết máy có nơi phát tiếng không,
    /// `ui_alive` cho biết luồng giao diện có trả lời trong 1 giây gần nhất không, `char` đổi phím thành chữ.
    #[allow(clippy::too_many_arguments)]
    fn on(
        &mut self,
        vk: VIRTUAL_KEY,
        down: bool,
        ms: u64,
        mods: Mods,
        full: impl FnOnce() -> bool,
        audio: impl FnOnce() -> bool,
        ui_alive: impl FnOnce() -> bool,
        char: impl FnOnce() -> Option<char>,
    ) -> Out {
        let last = &mut self.last[usize::from(vk.0 & 255)];
        // Phím đã cho qua vẫn thuộc app khi Win xen vào. Phím đã chặn có thể mất tin nhả
        // khi đổi desktop, nên vẫn nhận tổ hợp mới sau một phím khác.
        let repeat = down && (self.passed.has(vk) || self.last_vk == vk) && ms.saturating_sub(*last) <= REPEAT_MS;
        if down {
            *last = ms;
            self.last_vk = vk;
        }
        if is_alt(vk) {
            let side = usize::from(vk == VK_RMENU);
            let was_down = self.alt_at[side].is_some();
            self.alt_at[side] = down.then_some(ms);
            // Nhấn Alt mới, hoặc nhả Alt: lần giữ trước đã hết.
            if !down || (!was_down && !self.choosing) {
                self.alt_pass = false;
            }
            if down {
                self.spoil();
            } else if std::mem::take(&mut self.choosing) {
                return Out { hot: Some(Hot::Commit), ..PASS };
            }
            return PASS;
        }
        // Tin nhả Alt đã mất: chốt như thể vừa thả, phím này thì xét như thường.
        let mut mods = mods;
        if vk == VK_TAB && mods.alt {
            // Windows đã thấy Alt, mất cờ từ đây là dấu hiệu đã nhả.
            self.alt_at = [None; 2];
        } else if vk == VK_TAB && self.want.tab {
            mods.alt = self.alt_at.iter().flatten().any(|&at| ms.saturating_sub(at) <= 200);
        }
        let lost = self.choosing && !mods.alt;
        if lost {
            self.alt_at = [None; 2];
            self.choosing = false;
            self.alt_pass = false;
        }
        let out = if is_win(vk) {
            if down { self.win_down(repeat, ms, mods, full) } else { self.win_up(ms) }
        } else {
            if down {
                self.spoil();
            }
            if is_modifier(vk) { PASS } else { self.plain(vk, down, repeat, mods, audio, ui_alive, char) }
        };
        Out { commit: lost, ..out }
    }

    /// Phím thường.
    #[allow(clippy::too_many_arguments)]
    fn plain(
        &mut self,
        vk: VIRTUAL_KEY,
        down: bool,
        repeat: bool,
        mods: Mods,
        audio: impl FnOnce() -> bool,
        ui_alive: impl FnOnce() -> bool,
        char: impl FnOnce() -> Option<char>,
    ) -> Out {
        if !down {
            self.passed.set(vk, false);
            return if self.eaten.set(vk, false) { BLOCK } else { PASS };
        }
        if repeat {
            if self.passed.has(vk) {
                return PASS;
            }
            // Giữ Tab hay mũi tên thì vẫn đi tiếp, miễn là bảng còn mở. Giữ phím tăng/giảm âm lượng thì lặp lại.
            // Phím khác chỉ tính một lần: giữ Del hay tắt tiếng không được lặp liên tục.
            let walks = matches!(vk, VK_TAB | VK_LEFT | VK_UP | VK_RIGHT | VK_DOWN | VK_BACK);
            let vol_repeat = !self.choosing && matches!(vk, VK_VOLUME_UP | VK_VOLUME_DOWN);
            if self.eaten.has(vk) {
                if vol_repeat {
                    if !audio() {
                        self.give_back(vk);
                        return PASS;
                    }
                    return volume_key(vk).map_or(BLOCK, block);
                }
                if !(self.choosing && walks) {
                    return BLOCK;
                }
            }
        }
        // Lần nhấn mới. Còn dấu của lần trước nghĩa là tin nhả đã mất.
        // Windows owns layout cycling and IME switching even with a conflicting
        // custom shortcut or while our Alt+Tab overlay is on screen.
        let out = if vk == VK_SPACE && (mods.win || (mods.ctrl && !mods.alt)) {
            PASS
        } else if self.choosing {
            self.choose(vk, mods, char)
        } else {
            self.first(vk, mods, audio, ui_alive)
        };
        self.eaten.set(vk, out.block);
        self.passed.set(vk, !out.block);
        out
    }

    /// Lần nhấn mới khi chưa chọn cửa sổ.
    fn first(
        &mut self,
        vk: VIRTUAL_KEY,
        mods: Mods,
        audio: impl FnOnce() -> bool,
        ui_alive: impl FnOnce() -> bool,
    ) -> Out {
        if vk == VK_ESCAPE
            && self.want.ctrl_shift_esc
            && mods == (Mods { ctrl: true, shift: true, ..Mods::default() })
        {
            // Giao diện treo thì trả cho Windows.
            return if ui_alive() { block(Hot::TaskManager) } else { PASS };
        }
        // Phím người dùng tự đặt thắng phím có sẵn.
        for (shortcut, hot) in [
            (self.want.snap, Hot::Snap),
            (self.want.snap_more, Hot::Snap),
            (self.want.chat, Hot::Chat),
        ] {
            if let Some(sc) = shortcut
                && vk.0 == sc.vk
                && mods
                    == (Mods {
                        win: sc.win,
                        alt: sc.alt,
                        shift: sc.shift,
                        ctrl: sc.ctrl,
                    })
            {
                return if mods.win || mods.alt {
                    Out {
                        mask: Mask::Key,
                        ..block(hot)
                    }
                } else {
                    block(hot)
                };
            }
        }
        if mods == (Mods { win: true, ..Mods::default() }) {
            if self.want.numbers
                && let Some(n) = digit(vk)
            {
                return Out { mask: Mask::Key, ..block(Hot::Number(n)) };
            }
            if self.want.terminal != 0 && vk.0 == self.want.terminal {
                return Out { mask: Mask::Key, ..block(Hot::Terminal) };
            }
            let hot = match vk {
                VK_A if self.want.win_a => Some(Hot::Control),
                VK_B if self.want.win_b => Some(Hot::Tray),
                VK_V if self.want.win_v => Some(Hot::Clips),
                VK_N if self.want.win_n => Some(Hot::Notices),
                VK_S | VK_Q if self.want.win_s => Some(Hot::Search),
                VK_X if self.want.win_x => Some(Hot::Quick),
                _ => None,
            };
            return hot.map_or(PASS, |hot| Out { mask: Mask::Key, ..block(hot) });
        }
        if mods == (Mods { win: true, shift: true, ..Mods::default() })
            && self.want.numbers
            && let Some(n) = digit(vk)
        {
            return Out { mask: Mask::Key, ..block(Hot::NewWindow(n)) };
        }
        if let Some(hot) = volume_key(vk)
            && self.want.volume
            && mods == Mods::default()
            && audio()
        {
            return block(hot);
        }
        if self.want.prtsc && vk == VK_SNAPSHOT && mods == Mods::default() {
            return block(Hot::Snap);
        }
        if vk == VK_TAB
            && self.want.tab
            && mods.alt
            && !mods.ctrl
            && !mods.win
            && !self.alt_pass
        {
            self.choosing = true;
            return Out {
                mask: Mask::Key,
                ..block(Hot::Switch { back: mods.shift })
            };
        }
        PASS
    }

    fn win_down(&mut self, repeat: bool, ms: u64, mods: Mods, full: impl FnOnce() -> bool) -> Out {
        if self.win.is_none() || !repeat {
            let alone = !mods.alt && !mods.shift && !mods.ctrl && !self.choosing;
            let tap = if !alone {
                WinTap::Pass
            } else if self.want.disable_game_win && full() {
                WinTap::Ignore
            } else if self.want.win {
                WinTap::Start
            } else {
                WinTap::Pass
            };
            self.win = Some((ms, tap));
        }
        PASS
    }

    fn win_up(&mut self, ms: u64) -> Out {
        match self.win.take() {
            Some((_, WinTap::Ignore)) => Out { mask: Mask::KeyThenWinUp, ..BLOCK },
            Some((since, WinTap::Start)) if ms.saturating_sub(since) <= TAP_MS => {
                Out { mask: Mask::KeyThenWinUp, ..block(Hot::Win) }
            }
            _ => PASS,
        }
    }

    /// Có phím hay nút chuột khác bấm kèm, nên Win không còn là một lần bấm riêng.
    fn spoil(&mut self) {
        if let Some(win) = &mut self.win {
            win.1 = WinTap::Pass;
        }
    }

    /// Đang chọn cửa sổ: mọi phím thường là của bảng.
    fn choose(&mut self, vk: VIRTUAL_KEY, mods: Mods, char: impl FnOnce() -> Option<char>) -> Out {
        let hot = match vk {
            VK_TAB => Some(Hot::Switch { back: mods.shift }),
            VK_LEFT | VK_UP => Some(Hot::Switch { back: true }),
            VK_RIGHT | VK_DOWN => Some(Hot::Switch { back: false }),
            VK_ESCAPE | VK_RETURN => {
                self.choosing = false;
                Some(if vk == VK_ESCAPE { Hot::Cancel } else { Hot::Commit })
            }
            VK_BACK => Some(Hot::Erase),
            VK_DELETE => Some(Hot::Close),
            _ if digit(vk).is_some() && !mods.shift => digit(vk).map(Hot::Jump),
            _ if (0x61..=0x69).contains(&vk.0) => Some(Hot::Jump(usize::from(vk.0 - 0x61))),
            _ => char().filter(|c| !c.is_control()).map(Hot::Type),
        };
        Out { hot, ..BLOCK }
    }

    /// Windows không nhận phím che: trả phím về cho Windows, coi như Pilune chưa giành.
    fn give_back(&mut self, vk: VIRTUAL_KEY) {
        if self.eaten.set(vk, false) {
            self.passed.set(vk, true);
        }
        if vk == VK_TAB && self.choosing {
            // Đã nhường lượt Alt này cho Windows, kể cả khi Tab được nhấn lại.
            self.alt_pass = true;
        }
        self.choosing = false;
    }

    /// Còn chờ tin nhả của phím nào không.
    #[cfg(test)]
    fn busy(&self) -> bool {
        self.choosing || self.win.is_some() || self.eaten != Keyset::default()
    }

    /// Chuột bấm lúc này sẽ làm Win không còn là một lần bấm riêng.
    fn cares_about_clicks(&self, ms: u64) -> bool {
        match &self.win {
            Some((since, WinTap::Start)) => ms.saturating_sub(*since) <= TAP_MS,
            _ => false,
        }
    }
}

fn pressed(vk: VIRTUAL_KEY) -> bool {
    // SAFETY: mã phím ảo hợp lệ, chỉ đọc bit cao.
    unsafe { GetAsyncKeyState(vk.0.into()) < 0 }
}

/// Gửi phím che, và nhả `win_up` nếu có. Trả `false` khi Windows không nhận.
fn send(win_up: Option<VIRTUAL_KEY>) -> bool {
    let input = |vk, flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, dwFlags: flags, ..Default::default() } },
    };
    let keys = [
        input(MASK, KEYBD_EVENT_FLAGS(0)),
        input(MASK, KEYEVENTF_KEYUP),
        input(win_up.unwrap_or(MASK), KEYEVENTF_KEYUP | KEYEVENTF_EXTENDEDKEY),
    ];
    let n = if win_up.is_some() { 3 } else { 2 };
    // SAFETY: mỗi INPUT chứa KEYBDINPUT, đúng kích thước, không giữ mượn TLS khi gọi lại hook.
    unsafe {
        let sent = SendInput(&keys[..n], size_of::<INPUT>() as i32) as usize;
        if sent == 1 {
            // Phím che đã nhấn mà chưa nhả.
            let _ = SendInput(&keys[1..2], size_of::<INPUT>() as i32);
        }
        sent == n
    }
}

/// Chữ của phím theo bàn phím đang dùng, bỏ qua Alt đang giữ.
fn letter(k: &KBDLLHOOKSTRUCT) -> Option<char> {
    let mut state = [0u8; 256];
    if pressed(VK_SHIFT) {
        state[usize::from(VK_SHIFT.0)] = 0x80;
    }
    let mut out = [0u16; 4];
    // SAFETY: Mảng trạng thái đủ 256 phần tử. Cờ 4: không đổi trạng thái phím dấu của Windows.
    unsafe {
        let layout = GetKeyboardLayout(GetWindowThreadProcessId(GetForegroundWindow(), None));
        let n = ToUnicodeEx(k.vkCode, k.scanCode, &state, &mut out, 4, Some(layout));
        (n == 1).then(|| char::from_u32(out[0].into())).flatten()
    }
}

struct State {
    machine: Machine,
    /// Mốc của phím gần nhất hook nhận được.
    seen: u32,
    tx: mpsc::SyncSender<KeyEvent>,
    /// Chốt hoặc huỷ chưa gửi được vì kênh đầy, sẽ gửi lại. Mất nó thì bảng Alt+Tab không bao giờ đóng.
    owed: Option<Hot>,
    /// Không còn ai nhận phím nữa: trả mọi phím về cho Windows.
    dead: bool,
    /// Chỉ gắn khi vừa nhấn Win, để biết có bấm chuột kèm hay không.
    mouse: Option<Hook>,
    /// Kiểm tra luồng giao diện còn trả lời trong 1 giây gần nhất hay không (chỉ dùng cho `Ctrl+Shift+Esc`).
    health: Option<UiHealth>,
}
thread_local! {static STATE: RefCell<Option<State>> = const { RefCell::new(None) };}

impl State {
    fn tell(&mut self, hot: Hot) {
        // Tin còn nợ phải tới trước, nếu không nó sẽ đóng nhầm lần chọn mới.
        if let Some(owed) = self.owed.take() {
            self.push(owed);
        }
        if self.owed.is_none() {
            self.push(hot);
        }
    }

    fn push(&mut self, hot: Hot) {
        match self.tx.try_send(KeyEvent::Hot(hot)) {
            Ok(()) => {}
            Err(mpsc::TrySendError::Full(_)) => {
                if matches!(hot, Hot::Commit | Hot::Cancel) {
                    self.owed = Some(hot);
                }
            }
            Err(mpsc::TrySendError::Disconnected(_)) => {
                self.dead = true;
                self.machine.choosing = false;
            }
        }
    }

    /// Gửi phím qua kênh. Với âm lượng và lệnh một lần, hàng chờ đầy hoặc bên nhận đóng thì trả `false` để nhường lại cho Windows.
    fn deliver(&mut self, vk: VIRTUAL_KEY, out: Out) -> bool {
        if let Some(hot) = out.hot {
            if return_on_failure(hot) {
                let event = if self.health.as_ref().is_some_and(|h| h.foreground.is_some())
                    && !matches!(hot, Hot::VolumeUp | Hot::VolumeDown | Hot::VolumeMute)
                {
                    KeyEvent::Down(hot, vk.0 as u8)
                } else {
                    KeyEvent::Hot(hot)
                };
                if !self.try_send_now(event) {
                    self.machine.give_back(vk);
                    return false;
                }
                if let (Some(h), KeyEvent::Down(_, key)) = (&self.health, event) {
                    h.admin_down(key);
                }
            } else {
                self.tell(hot);
            }
        }
        out.block
    }

    fn release_admin(&mut self, vk: u8) {
        // Không gửi ký tự nhập khi chọn cửa sổ, chỉ báo nhả chính phím tắt đã gửi.
        if let Some(h) = &self.health && h.foreground.is_some() && h.admin_held(vk) {
            h.reset_admin_key();
            let _ = self.try_send_now(KeyEvent::Up(vk));
        }
    }

    fn try_send_now(&mut self, hot: KeyEvent) -> bool {
        if let Some(owed) = self.owed.take() {
            self.push(owed);
        }
        if self.owed.is_some() || self.dead {
            return false;
        }
        match self.tx.try_send(hot) {
            Ok(()) => true,
            Err(mpsc::TrySendError::Full(_)) => false,
            Err(mpsc::TrySendError::Disconnected(_)) => {
                self.dead = true;
                self.machine.choosing = false;
                false
            }
        }
    }

    /// Còn việc phải xem lại theo nhịp hay không.
    fn waiting(&self) -> bool {
        self.machine.choosing || self.owed.is_some()
    }
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with_borrow_mut(|s| s.as_mut().map(f))
}

fn now() -> u64 {
    // SAFETY: Không có tham số.
    unsafe { GetTickCount64() }
}

/// Keys sent by software go straight to Windows, except volume: keyboard software turns a volume knob into such keys,
/// and Windows would then show its own volume bar next to ours. Pilune never sends volume keys itself.
fn skips_injected(vk: VIRTUAL_KEY, injected: bool) -> bool {
    injected && volume_key(vk).is_none()
}

/// Trả `true` là chặn phím.
fn handle(k: &KBDLLHOOKSTRUCT, down: bool) -> bool {
    let vk = VIRTUAL_KEY(k.vkCode as u16);
    let before = with(|s| s.waiting());
    let Some(out) = with(|s| {
        s.seen = k.time;
        if s.dead || skips_injected(vk, k.flags.contains(LLKHF_INJECTED)) {
            return PASS;
        }
        let at = now();
        // Bảng vừa lên trước: hook thường nhận phần còn lại, kể cả khi Win đã nhả.
        if let Some(h) = &s.health && h.foreground.is_none() && h.shared.admin_key.consume(vk.0 as u8, down, at) {
            s.machine.spoil();
            return BLOCK;
        }
        if let Some(h) = &s.health && let Some(hwnd) = h.foreground {
            // SAFETY: So sánh với cửa sổ đã kiểm tra quyền, không truy cập bộ nhớ của app.
            // Đang chọn cửa sổ thì bảng của Pilune ở trước thay cho app đó.
            if !h.alive_at(at) || !s.machine.choosing && unsafe { GetForegroundWindow() }.0 as isize != hwnd {
                return PASS;
            }
        }
        if down
            && s.machine.want.ctrl_shift_esc
            && matches!(vk, VK_CONTROL | VK_LCONTROL | VK_RCONTROL | VK_SHIFT | VK_LSHIFT | VK_RSHIFT)
            && let Some(health) = &s.health
        {
            health.maybe_ping(at);
        }
        let mods = Mods {
            win: pressed(VK_LWIN) || pressed(VK_RWIN),
            alt: k.flags.contains(LLKHF_ALTDOWN) || pressed(VK_MENU),
            shift: pressed(VK_SHIFT),
            ctrl: pressed(VK_CONTROL),
        };
        let health = s.health.as_ref();
        let out = s.machine.on(
            vk,
            down,
            at,
            mods,
            crate::apps::foreground_is_fullscreen,
            // Trợ thủ quyền quản trị không theo dõi loa, Pilune đã xét trước khi gửi cấu hình sang.
            || health.is_some_and(|h| h.foreground.is_some()) || crate::status::has_audio_output(),
            || health.is_some_and(|h| h.alive_at(at)),
            || if health.is_some_and(|h| h.foreground.is_some()) { None } else { letter(k) },
        );
        if !down && out.block {
            s.release_admin(vk.0 as u8);
        }
        // Báo ngay, vì phím mới có thể bị trả lại ở dưới.
        if out.commit {
            s.tell(Hot::Commit);
        }
        out
    }) else {
        return false;
    };
    // Không giữ mượn khi gửi phím, vì hook được gọi lại ngay bên trong.
    let masked = match out.mask {
        Mask::No => true,
        Mask::Key => send(None),
        Mask::KeyThenWinUp => send(Some(vk)),
    };
    if !masked {
        with(|s| s.machine.give_back(vk));
        return false;
    }
    let block = with(|s| s.deliver(vk, out)).unwrap_or(false);
    watch_clicks(vk);
    if before != with(|s| s.waiting()) {
        // SAFETY: gửi vào hàng đợi của chính luồng này.
        let _ = unsafe { PostThreadMessageW(GetCurrentThreadId(), WM_CHOOSING, WPARAM(0), LPARAM(0)) };
    }
    block
}

fn watch_clicks(vk: VIRTUAL_KEY) {
    let wanted = with(|s| s.machine.cares_about_clicks(now())).unwrap_or_default();
    let on = with(|s| s.mouse.is_some()).unwrap_or_default();
    if wanted && !on && is_win(vk) {
        let hook = Hook::install(WH_MOUSE_LL, mouse).ok();
        with(|s| {
            if hook.is_none() {
                s.machine.spoil();
            }
            s.mouse = hook;
        });
    } else if !wanted && on {
        drop(with(|s| s.mouse.take()));
    }
}

unsafe extern "system" fn keyboard(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: WH_KEYBOARD_LL gửi KBDLLHOOKSTRUCT còn hiệu lực trong HC_ACTION.
        let k = unsafe { *(l.0 as *const KBDLLHOOKSTRUCT) };
        if handle(&k, matches!(w.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN)) {
            return LRESULT(1);
        }
    }
    // SAFETY: chuyển nguyên tin không chặn cho hook sau.
    unsafe { CallNextHookEx(None, code, w, l) }
}

fn spoils_win(msg: u32, flags: u32) -> bool {
    flags & LLMHF_INJECTED == 0 && matches!(
        msg,
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN | WM_MOUSEWHEEL | WM_MOUSEHWHEEL
    )
}

unsafe extern "system" fn mouse(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: WH_MOUSE_LL cung cấp MSLLHOOKSTRUCT hợp lệ trong HC_ACTION.
        let click = spoils_win(w.0 as u32, unsafe { (*(l.0 as *const MSLLHOOKSTRUCT)).flags });
        let done = with(|s| {
            if click {
                s.machine.spoil();
            }
            if s.machine.cares_about_clicks(now()) { None } else { s.mouse.take() }
        });
        // Gỡ hook ngay trong chính nó là hợp lệ, miễn là không còn giữ mượn.
        drop(done);
    }
    // SAFETY: chuột luôn đi tiếp.
    unsafe { CallNextHookEx(None, code, w, l) }
}

struct Hook(HHOOK);
impl Hook {
    fn install(
        kind: WINDOWS_HOOK_ID,
        callback: unsafe extern "system" fn(i32, WPARAM, LPARAM) -> LRESULT,
    ) -> io::Result<Self> {
        // SAFETY: callback tĩnh đúng loại, luồng hiện tại có hàng đợi tin.
        unsafe { Ok(Self(SetWindowsHookExW(kind, Some(callback), Some(GetModuleHandleW(None)?.into()), 0)?)) }
    }
}
impl Drop for Hook {
    fn drop(&mut self) {
        // SAFETY: handle do luồng này gắn và chỉ gỡ một lần.
        unsafe {
            let _ = UnhookWindowsHookEx(self.0);
        }
    }
}

fn last_input() -> Option<u32> {
    let mut info = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, ..Default::default() };
    // SAFETY: kích thước và vùng ghi đúng kiểu LASTINPUTINFO.
    unsafe { GetLastInputInfo(&mut info) }.as_bool().then_some(info.dwTime)
}

fn cursor() -> POINT {
    let mut at = POINT::default();
    // SAFETY: at là vùng ghi hợp lệ.
    let _ = unsafe { GetCursorPos(&mut at) };
    at
}

/// Xem hook còn sống không, và gắn lại khi Windows đã bỏ nó.
struct Watchdog {
    hook: Option<Hook>,
    previous: u32,
    mouse: POINT,
}

impl Watchdog {
    fn check(&mut self) {
        let Some(now) = last_input() else { return };
        // Mốc này tính cả chuột. Chuột vừa di chuyển thì chưa biết có phím nào bị lỡ không, chờ nhịp sau.
        let at = cursor();
        if std::mem::replace(&mut self.mouse, at) != at {
            self.previous = now;
            return;
        }
        let missed = with(|s| self.previous != now && now.wrapping_sub(s.seen) as i32 > 0).unwrap_or_default();
        if missed {
            if with(|s| s.machine.eaten.any_pressed(pressed)).unwrap_or(false)
                || [VK_LWIN, VK_RWIN, VK_SHIFT, VK_CONTROL, VK_MENU].into_iter().any(pressed)
            {
                return;
            }
            // Không phím nào đang giữ, nên mọi thứ máy trạng thái còn chờ đều là tin nhả đã mất.
            with(|s| {
                let want = s.machine.want;
                if std::mem::replace(&mut s.machine, Machine::new(want)).choosing {
                    s.tell(Hot::Commit);
                }
            });
            // Gắn thành công rồi mới bỏ hook cũ.
            let Ok(new) = Hook::install(WH_KEYBOARD_LL, keyboard) else { return };
            self.hook = Some(new);
        }
        self.previous = now;
    }
}

/// Alt đã thả mà hook không thấy, ví dụ khi hộp thoại xin quyền quản trị hiện lên: chốt ngay, không để bảng treo.
fn release_choosing() {
    let held = pressed(VK_MENU);
    with(|s| {
        if let Some(hot) = s.owed.take() {
            s.push(hot);
        }
        if !held && std::mem::take(&mut s.machine.choosing) {
            s.machine.alt_pass = false;
            s.machine.alt_at = [None; 2];
            s.tell(Hot::Commit);
        }
    });
}

const WM_REFRESH_KEYS: u32 = WM_APP + 2;

fn refresh_keys(message: u32, event: u32) -> bool {
    // RESUMESUSPEND có thể theo ngay sau RESUMEAUTOMATIC của cùng một lần thức.
    matches!((message, event),
        (WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC) | (WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK))
}

unsafe extern "system" fn wake_proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: Chỉ báo cho vòng tin cùng luồng, không gỡ hook trong callback lồng.
    unsafe {
        if refresh_keys(msg, w.0 as u32) {
            let _ = PostThreadMessageW(GetCurrentThreadId(), WM_REFRESH_KEYS, WPARAM(0), LPARAM(0));
        }
        DefWindowProcW(h, msg, w, l)
    }
}

struct WakeWindow(HWND);

impl WakeWindow {
    fn listen() -> windows::core::Result<Self> {
        use windows::Win32::System::RemoteDesktop::{WTSRegisterSessionNotification, NOTIFY_FOR_THIS_SESSION};
        // SAFETY: Lớp riêng có callback tĩnh. Cửa sổ ẩn cấp cao mới nhận được tin nguồn.
        unsafe {
            let class = windows::core::w!("Pilune.Keys.Wake");
            let instance = GetModuleHandleW(None)?.into();
            let _ = RegisterClassW(&WNDCLASSW {
                hInstance: instance, lpfnWndProc: Some(wake_proc), lpszClassName: class, ..Default::default()
            });
            let h = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, class, None,
                WS_POPUP, 0, 0, 0, 0, None, None, Some(instance), None)?;
            let _ = WTSRegisterSessionNotification(h, NOTIFY_FOR_THIS_SESSION);
            Ok(Self(h))
        }
    }
}

impl Drop for WakeWindow {
    fn drop(&mut self) {
        // SAFETY: Luồng tạo cửa sổ tự huỷ đăng ký và đóng cửa sổ.
        unsafe {
            let _ = windows::Win32::System::RemoteDesktop::WTSUnRegisterSessionNotification(self.0);
            let _ = DestroyWindow(self.0);
        }
    }
}

pub struct Keys {
    id: u32,
    hook: Option<JoinHandle<()>>,
    dispatch: Option<JoinHandle<()>>,
}

impl Keys {
    /// `on` chạy trên luồng riêng, không phải trong hook.
    pub fn start(want: Want, on: impl Fn(Hot) + Send + 'static) -> io::Result<Self> {
        Self::start_with_health(want, None, on)
    }

    pub fn start_with_health(
        want: Want,
        health: Option<UiHealth>,
        on: impl Fn(Hot) + Send + 'static,
    ) -> io::Result<Self> {
        Self::start_events(want, health, move |event| {
            if let KeyEvent::Hot(hot) = event {
                on(hot);
            }
        })
    }

    pub(crate) fn start_events(
        want: Want,
        health: Option<UiHealth>,
        on: impl Fn(KeyEvent) + Send + 'static,
    ) -> io::Result<Self> {
        if !want.any() {
            return Ok(Self { id: 0, hook: None, dispatch: None });
        }
        // Kênh có sẵn chỗ, nên gửi từ hook không phải cấp phát.
        let (tx, rx) = mpsc::sync_channel(64);
        let dispatch = thread::Builder::new().name("keys-send".into()).spawn(move || rx.into_iter().for_each(on))?;
        let (ready, start) = mpsc::sync_channel(1);
        let hook = thread::Builder::new().name("keys".into()).spawn(move || {
            let mut msg = MSG::default();
            // SAFETY: tạo hàng đợi trước khi báo sẵn sàng, msg còn sống trên luồng này.
            let id = unsafe {
                let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
                GetCurrentThreadId()
            };
            let _wake = WakeWindow::listen().ok();
            let previous = last_input().unwrap_or_default();
            STATE.set(Some(State {
                machine: Machine::new(want),
                seen: previous,
                tx,
                owed: None,
                dead: false,
                mouse: None,
                health,
            }));
            let mut watchdog = match Hook::install(WH_KEYBOARD_LL, keyboard) {
                Ok(hook) => Watchdog { hook: Some(hook), previous, mouse: cursor() },
                Err(e) => {
                    let _ = ready.send(Err(e));
                    return;
                }
            };
            if ready.send(Ok(id)).is_err() {
                return;
            }
            // SAFETY: hẹn giờ gắn với luồng này, tự mất khi luồng thoát.
            let check = unsafe { SetCoalescableTimer(None, 0, CHECK_MS, None, 100) };
            let mut choosing = 0;
            // SAFETY: msg là vùng ghi hợp lệ, GetMessageW phân phối hook trong khi chờ.
            while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
                if !msg.hwnd.is_invalid() {
                    // SAFETY: Tin lấy từ hàng đợi của chính luồng này.
                    unsafe { DispatchMessageW(&msg); }
                    continue;
                }
                match msg.message {
                    WM_REFRESH_KEYS => {
                        with(|s| {
                            if let Some(h) = &s.health {
                                h.reset_admin_key();
                            }
                        });
                        drop(watchdog.hook.take());
                        watchdog.hook = Hook::install(WH_KEYBOARD_LL, keyboard).ok();
                        watchdog.previous = last_input().unwrap_or_default();
                        watchdog.mouse = cursor();
                    }
                    WM_TIMER if msg.wParam.0 == check => watchdog.check(),
                    WM_TIMER => release_choosing(),
                    WM_CHOOSING => {}
                    _ => continue,
                }
                let on = with(|s| s.waiting()).unwrap_or_default();
                // SAFETY: hẹn giờ của chính luồng này.
                unsafe {
                    if on && choosing == 0 {
                        choosing = SetTimer(None, 0, CHOOSING_MS, None);
                    } else if !on && choosing != 0 {
                        let _ = KillTimer(None, std::mem::take(&mut choosing));
                    }
                }
            }
            drop(watchdog);
            // Đổi cấu hình giữa lúc đang chọn cửa sổ: người thay thế không biết bảng còn mở, nên đóng bảng trước khi đi.
            // Hook đã gỡ, nên ở đây được phép chờ kênh có chỗ.
            if let Some(s) = STATE.take()
                && s.waiting()
            {
                let _ = s.tx.send(KeyEvent::Hot(Hot::Cancel));
            }
        })?;
        let id = start.recv().map_err(|_| io::Error::other("Luồng phím đã dừng"))??;
        Ok(Self { id, hook: Some(hook), dispatch: Some(dispatch) })
    }
}

impl Drop for Keys {
    fn drop(&mut self) {
        if self.id != 0 {
            // SAFETY: chỉ gửi mã tin, không truyền con trỏ giữa các luồng.
            unsafe {
                let _ = PostThreadMessageW(self.id, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
        for handle in [self.hook.take(), self.dispatch.take()].into_iter().flatten() {
            if handle.thread().id() != thread::current().id() {
                let _ = handle.join();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn regression_helper_reports_only_the_shortcut_release() {
        let (tx, rx) = mpsc::sync_channel(4);
        let mut s = State {
            machine: Machine::new(ALL), seen: 0, tx, owed: None, dead: false, mouse: None,
            health: Some(UiHealth::for_helper(1)),
        };
        assert!(s.deliver(VK_V, block(Hot::Clips)));
        assert_eq!(rx.try_recv(), Ok(KeyEvent::Down(Hot::Clips, b'V')));
        s.release_admin(b'A');
        s.release_admin(b'V');
        s.release_admin(b'V');
        assert_eq!(rx.try_recv(), Ok(KeyEvent::Up(b'V')));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn regression_second_press() {
        let held = HeldKey::default();
        held.press(b'V', 10);
        assert!(held.consume(b'V', false, 50));
        assert!(!held.consume(b'V', true, 110));
    }

    #[test]
    fn regression_long_hold() {
        let held = HeldKey::default();
        held.press(b'V', 10);
        assert!(!held.consume(VK_LWIN.0 as u8, false, 40));
        assert!(!held.consume(b'A', true, 100));
        for ms in [1010, 2010, 3010, 4010] {
            assert!(held.consume(b'V', true, ms));
        }
        assert!(held.consume(b'V', false, 4020));
        assert!(!held.consume(b'V', true, 4030));
    }

    #[test]
    fn regression_lost_admin_release() {
        let health = UiHealth::new(0, 0);
        let hook = health.clone();
        health.admin_down(b'V');
        health.reset_admin_key();
        assert!(!hook.shared.admin_key.consume(b'V', true, now()));
        health.shared.admin_key.press(b'V', 10);
        assert!(!hook.shared.admin_key.consume(b'V', true, 11 + REPEAT_MS));
    }

    #[test]
    fn wake_hook_once_per_event() {
        assert!(refresh_keys(WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC));
        assert!(!refresh_keys(WM_POWERBROADCAST, PBT_APMRESUMESUSPEND));
        assert!(refresh_keys(WM_WTSSESSION_CHANGE, 8));
        assert!(!refresh_keys(WM_WTSSESSION_CHANGE, 7));
    }

    use super::*;

    const ALL: Want = Want {
        terminal: 192,
        disable_game_win: false,
        win: true,
        tab: true,
        win_a: true,
        win_b: true,
        win_v: true,
        win_n: true,
        win_s: true,
        win_x: true,
        ctrl_shift_esc: true,
        volume: true,
        numbers: true,
        prtsc: false,
        snap: None,
        snap_more: None,
        chat: None,
    };
    #[test]
    fn watchdog_waits_for_eaten_keys() {
        let mut b = Board::new(ALL);
        b.down(VK_LWIN);
        b.down(VK_V);
        b.up(VK_LWIN);
        assert!(b.m.eaten.any_pressed(|k| k == VK_V));
        assert!(!b.m.eaten.any_pressed(|_| false));
        assert_eq!(b.up(VK_V), BLOCK);
    }

    #[test]
    fn synthetic_click_does_not_spoil_win() {
        for msg in [WM_LBUTTONDOWN, WM_MOUSEWHEEL] {
            assert!(!spoils_win(msg, LLMHF_INJECTED));
            assert!(spoils_win(msg, 0));
        }
    }

    #[test]
    fn passed_repeat_after_win() {
        let mut b = Board::new(ALL);
        assert_eq!(b.down(VK_V), PASS);
        b.down(VK_LWIN);
        assert_eq!(b.down(VK_V), PASS);
        assert_eq!(b.up(VK_V), PASS);
    }

    #[test]
    fn missed_release_expires_per_key() {
        let mut b = Board::new(ALL);
        assert_eq!(b.down(VK_V), PASS);
        b.ms += REPEAT_MS + 1;
        b.down(VK_LWIN);
        assert_eq!(b.hot(VK_V), Some(Hot::Clips));
    }

    #[test]
    #[ignore = "đo phần logic, không cài hook"]
    fn cpu_input() {
        use windows::Win32::System::{Threading::GetCurrentThread, WindowsProgramming::QueryThreadCycleTime};
        fn cycles() -> u64 {
            let mut n = 0;
            // SAFETY: Đọc bộ đếm của chính luồng này.
            unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut n).unwrap() };
            n
        }
        let mut m = Machine::new(ALL);
        let start = cycles();
        for i in 0..10000 {
            std::hint::black_box(m.on(E, i % 2 == 0, i, Mods::default(), || false, || true, || true, || None));
        }
        eprintln!("key {}", (cycles() - start) / 10000);
        let start = cycles();
        for i in 0..10000 {
            if spoils_win(std::hint::black_box(WM_MOUSEMOVE), 0) { m.spoil(); }
            std::hint::black_box(m.cares_about_clicks(i));
        }
        eprintln!("mouse {}", (cycles() - start) / 10000);
    }

    #[test]
    fn full_queue_returns_shortcut() {
        let (tx, _rx) = mpsc::sync_channel(0);
        let mut s = State { machine: Machine::new(ALL), seen: 0, tx, owed: None, dead: false, mouse: None, health: None };
        let mods = Mods { win: true, ..Mods::default() };
        let out = s.machine.on(VK_V, true, 100, mods, || false, || true, || true, || None);
        assert_eq!(out.hot, Some(Hot::Clips));
        assert!(!s.deliver(VK_V, out));
        assert_eq!(s.machine.on(VK_V, false, 120, mods, || false, || true, || true, || None), PASS);
    }

    const E: VIRTUAL_KEY = VIRTUAL_KEY(0x45);
    const ONE: VIRTUAL_KEY = VIRTUAL_KEY(0x31);

    /// Bàn phím giả: tự nhớ phím phụ nào đang giữ thật.
    struct Board {
        m: Machine,
        mods: Mods,
        ms: u64,
        full: bool,
        audio: bool,
        ui_alive: bool,
    }

    impl Board {
        fn new(want: Want) -> Self {
            Self { m: Machine::new(want), mods: Mods::default(), ms: 10_000, full: false, audio: true, ui_alive: true }
        }
        fn key(&mut self, vk: VIRTUAL_KEY, down: bool) -> Out {
            self.ms += 20;
            let full = self.full;
            let audio = self.audio;
            let ui_alive = self.ui_alive;
            let out = self.m.on(vk, down, self.ms, self.mods, || full, || audio, || ui_alive, || Some('e'));
            match vk {
                VK_LWIN | VK_RWIN => self.mods.win = down,
                VK_LMENU => self.mods.alt = down,
                VK_LSHIFT => self.mods.shift = down,
                VK_LCONTROL => self.mods.ctrl = down,
                _ => {}
            }
            out
        }
        fn down(&mut self, vk: VIRTUAL_KEY) -> Out {
            self.key(vk, true)
        }
        fn up(&mut self, vk: VIRTUAL_KEY) -> Out {
            self.key(vk, false)
        }
        fn hot(&mut self, vk: VIRTUAL_KEY) -> Option<Hot> {
            let out = self.down(vk);
            assert!(out.block, "{vk:?} lọt tới app");
            assert!(self.up(vk).block, "tin nhả của {vk:?} lọt tới app");
            out.hot
        }
        fn idle(&self) {
            assert!(!self.m.busy(), "còn chờ phím dù đã thả hết");
        }
    }

    const NEXT: Option<Hot> = Some(Hot::Switch { back: false });
    const PREV: Option<Hot> = Some(Hot::Switch { back: true });

    #[test]
    fn win_tap() {
        for vk in [VK_LWIN, VK_RWIN] {
            let mut b = Board::new(ALL);
            assert_eq!(b.down(vk), PASS);
            assert_eq!(b.up(vk), Out { mask: Mask::KeyThenWinUp, ..block(Hot::Win) });
            b.idle();
        }
    }

    /// Phím mở overlay của Steam (`Shift+Tab` mặc định, `Shift+\\` do người dùng đặt), Xbox và Discord phải tới game.
    #[test]
    fn overlay_shortcuts_reach_the_game() {
        let want = Want {
            prtsc: true,
            disable_game_win: true,
            snap: Some(Shortcut { ctrl: false, alt: true, shift: false, win: false, vk: 0x43 }),
            ..ALL
        };
        let backslash = VK_OEM_5;
        let backquote = VK_OEM_3;
        let mut b = Board::new(want);
        b.full = true;
        let combos = |b: &mut Board, when: &str| {
            for (held, vk) in [(VK_LSHIFT, VK_TAB), (VK_LSHIFT, backslash), (VK_LSHIFT, backquote), (VK_LWIN, VIRTUAL_KEY(0x47))] {
                assert!(!b.down(held).block, "{when}");
                // Giữ phím thì Windows lặp lại tin nhấn.
                for _ in 0..3 {
                    let out = b.down(vk);
                    assert!(!out.block && out.hot.is_none(), "{when}: {vk:?}");
                }
                assert_eq!(b.up(vk), PASS, "{when}: nhả {vk:?}");
                b.up(held);
            }
        };
        combos(&mut b, "vừa vào game");
        // Rời game rồi quay lại bằng Alt+Tab.
        b.down(VK_LMENU);
        b.down(VK_TAB);
        b.up(VK_TAB);
        b.up(VK_LMENU);
        combos(&mut b, "sau Alt+Tab");
        // Tin nhả Alt mất, ví dụ lúc đổi desktop: bảng chọn đóng ngay ở phím kế tiếp.
        b.down(VK_LMENU);
        b.down(VK_TAB);
        b.mods.alt = false;
        b.ms += 1_000;
        combos(&mut b, "mất tin nhả Alt");
    }

    #[test]
    fn keyboard_language_shortcuts_go_to_windows_even_with_conflicts() {
        for modifier in [VK_LWIN, VK_RWIN, VK_LCONTROL] {
            let win = modifier != VK_LCONTROL;
            let mut b = Board::new(Want {
                terminal: VK_SPACE.0,
                chat: Some(Shortcut { win, ctrl: !win, shift: false, alt: false, vk: VK_SPACE.0 }),
                ..ALL
            });
            assert_eq!(b.down(modifier), PASS);
            for _ in 0..3 {
                assert_eq!(b.down(VK_SPACE), PASS);
                assert_eq!(b.down(VK_SPACE), PASS);
                assert_eq!(b.up(VK_SPACE), PASS);
            }
            assert_eq!(b.up(modifier), PASS);
            b.idle();
        }
        for modifier in [VK_LMENU, VK_LCONTROL] {
            let mut b = Board::new(ALL);
            assert_eq!(b.down(modifier), PASS);
            assert_eq!(b.down(VK_LSHIFT), PASS);
            assert_eq!(b.up(VK_LSHIFT), PASS);
            assert_eq!(b.up(modifier), PASS);
            b.idle();
        }
    }

    #[test]
    fn win_held_too_long() {
        for (wait, tap) in [(TAP_MS - 20, true), (TAP_MS, false)] {
            let mut b = Board::new(ALL);
            b.down(VK_LWIN);
            b.ms += wait;
            assert_eq!(b.up(VK_LWIN) != PASS, tap, "giữ thêm {wait} ms");
        }
        // Giữ lâu thì Windows lặp lại tin nhấn, vẫn là một lần giữ.
        let mut b = Board::new(ALL);
        for _ in 0..40 {
            b.down(VK_LWIN);
        }
        assert_eq!(b.up(VK_LWIN), PASS);
    }

    #[test]
    fn win_with_key_or_click_is_not_a_tap() {
        for vk in [E, VK_TAB, VK_LSHIFT, VK_LCONTROL, VK_LMENU, VIRTUAL_KEY(0x4c)] {
            let mut b = Board::new(ALL);
            b.down(VK_LWIN);
            assert_eq!((b.down(vk), b.up(vk)), (PASS, PASS), "{vk:?}");
            assert_eq!(b.up(VK_LWIN), PASS, "{vk:?}");
            b.idle();
        }
        let mut b = Board::new(ALL);
        b.down(VK_LSHIFT);
        b.down(VK_LWIN);
        assert_eq!(b.up(VK_LWIN), PASS);
        b.up(VK_LSHIFT);
        b.down(VK_LWIN);
        assert!(b.m.cares_about_clicks(b.ms));
        b.m.spoil();
        assert!(!b.m.cares_about_clicks(b.ms));
        assert_eq!(b.up(VK_LWIN), PASS);
    }

    #[test]
    fn win_number_still_works_and_is_not_a_tap() {
        for n in 0..9 {
            let vk = VIRTUAL_KEY(0x31 + n);
            let mut b = Board::new(Want { numbers: true, ..Want::default() });
            b.down(VK_LWIN);
            let out = Out { mask: Mask::Key, ..block(Hot::Number(n.into())) };
            assert_eq!(b.down(vk), out);
            assert_eq!(b.down(vk), BLOCK);
            // Thả Win trước, phím số vẫn không được lọt vào app.
            assert_eq!(b.up(VK_LWIN), PASS);
            assert_eq!(b.down(vk), BLOCK);
            assert_eq!(b.up(vk), BLOCK);
            b.idle();
            assert_eq!(b.down(vk), PASS);
            b.up(vk);
            // Tin nhả của phím số mất ở desktop khác: lần gõ sau vẫn tới app.
            b.down(VK_LWIN);
            assert_eq!(b.down(vk), out);
            b.up(VK_LWIN);
            b.ms += 20_000;
            assert_eq!((b.down(vk), b.up(vk)), (PASS, PASS));
            b.idle();
            // Mất tin nhả rồi bấm lại ngay: nhấn Win xen giữa nên đó là lần nhấn mới, không phải tin lặp.
            b.down(VK_LWIN);
            assert_eq!(b.down(vk), out);
            b.up(VK_LWIN);
            b.down(VK_LWIN);
            assert_eq!(b.down(vk), out);
            b.up(vk);
            b.up(VK_LWIN);
            b.idle();
        }
        for vk in [VK_LCONTROL, VK_LMENU] {
            let mut b = Board::new(ALL);
            b.down(VK_LWIN);
            b.down(vk);
            assert_eq!(b.down(ONE), PASS);
        }
        assert_eq!(Board::new(ALL).down(ONE), PASS);
    }

    #[test]
    fn alt_tab_walks_and_commits_on_release() {
        let mut b = Board::new(ALL);
        assert_eq!(b.down(VK_LMENU), PASS);
        assert_eq!(b.down(VK_TAB), Out { hot: NEXT, mask: Mask::Key, ..BLOCK });
        // Giữ Tab thì đi tiếp.
        assert_eq!(b.down(VK_TAB), Out { hot: NEXT, ..BLOCK });
        assert_eq!(b.up(VK_TAB), BLOCK);
        assert_eq!(b.down(VK_LSHIFT), PASS);
        assert_eq!(b.hot(VK_TAB), PREV);
        assert_eq!(b.up(VK_LSHIFT), PASS);
        assert_eq!(b.up(VK_LMENU), Out { hot: Some(Hot::Commit), ..PASS });
        b.idle();
        // Thả Alt trước Tab: tin nhả Tab vẫn bị chặn.
        b.down(VK_LMENU);
        b.down(VK_TAB);
        b.up(VK_LMENU);
        assert_eq!(b.up(VK_TAB), BLOCK);
        b.idle();
    }

    #[test]
    fn keys_while_choosing_do_not_leak() {
        let mut b = Board::new(ALL);
        b.down(VK_LMENU);
        b.hot(VK_TAB);
        for (vk, hot) in [
            (VK_LEFT, PREV),
            (VK_UP, PREV),
            (VK_RIGHT, NEXT),
            (VK_DOWN, NEXT),
            (ONE, Some(Hot::Jump(0))),
            (VIRTUAL_KEY(0x39), Some(Hot::Jump(8))),
            (VK_NUMPAD3, Some(Hot::Jump(2))),
            (VK_BACK, Some(Hot::Erase)),
            (VK_DELETE, Some(Hot::Close)),
            (E, Some(Hot::Type('e'))),
        ] {
            assert_eq!(b.hot(vk), hot, "{vk:?}");
        }
        assert_eq!(b.down(VK_LCONTROL), PASS);
        b.up(VK_LCONTROL);
        // Giữ Del chỉ đóng một cửa sổ, giữ mũi tên thì đi tiếp.
        assert_eq!((b.down(VK_DELETE).hot, b.down(VK_DELETE)), (Some(Hot::Close), BLOCK));
        b.up(VK_DELETE);
        assert_eq!((b.down(VK_LEFT).hot, b.down(VK_LEFT).hot), (PREV, PREV));
        b.up(VK_LEFT);
        // Thả Alt khi còn giữ một chữ: chữ đó không được lọt.
        b.down(E);
        b.up(VK_LMENU);
        assert_eq!(b.up(E), BLOCK);
        b.idle();
    }

    #[test]
    fn a_held_key_keeps_its_owner() {
        // Đang giữ E trong app rồi mới Alt+Tab: E là của app tới lúc nhả.
        let mut b = Board::new(ALL);
        assert_eq!(b.down(E), PASS);
        b.down(VK_LMENU);
        assert_eq!(b.down(E), PASS);
        b.hot(VK_TAB);
        assert_eq!(b.up(E), PASS);
        assert_eq!(b.hot(E), Some(Hot::Type('e')));
        b.up(VK_LMENU);
        b.idle();
        // Phím bấm trong bảng rồi giữ tiếp sau khi chốt hay huỷ: không được lọt vào app.
        for vk in [VK_DELETE, VK_TAB, VK_BACK, VK_RETURN, VK_ESCAPE, E, ONE] {
            for release_lost in [false, true] {
                let mut b = Board::new(ALL);
                b.down(VK_LMENU);
                b.hot(VK_TAB);
                assert!(b.down(vk).block);
                if release_lost {
                    b.mods.alt = false;
                } else {
                    b.up(VK_LMENU);
                }
                for _ in 0..3 {
                    assert!(b.down(vk).block, "{vk:?} lọt khi giữ tiếp");
                }
                assert_eq!(b.up(vk), BLOCK, "{vk:?}");
                assert_eq!((b.down(vk), b.up(vk)), (PASS, PASS));
                b.idle();
            }
        }
    }

    #[test]
    fn a_full_channel_never_loses_the_end() {
        let (tx, rx) = mpsc::sync_channel(1);
        let state = |tx| State { machine: Machine::new(ALL), seen: 0, tx, owed: None, dead: false, mouse: None, health: None };
        let mut s = state(tx);
        s.tell(Hot::Switch { back: false });
        s.tell(Hot::Switch { back: false });
        assert!(!s.waiting(), "phím lặp bị bỏ thì thôi");
        s.tell(Hot::Commit);
        assert!(s.waiting());
        assert_eq!(rx.try_recv(), Ok(KeyEvent::Hot(Hot::Switch { back: false })));
        // Kênh vừa có chỗ mà người dùng đã Alt+Tab lần nữa: lần chốt cũ phải tới trước.
        s.tell(Hot::Switch { back: true });
        assert_eq!(rx.try_recv(), Ok(KeyEvent::Hot(Hot::Commit)));
        s.tell(Hot::Switch { back: true });
        assert_eq!(rx.try_recv(), Ok(KeyEvent::Hot(Hot::Switch { back: true })));
        assert!(!s.waiting());
        // Bên nhận đã chết thì thôi giành phím.
        drop(rx);
        s.machine.choosing = true;
        s.tell(Hot::Switch { back: false });
        assert!(s.dead && !s.waiting());
    }

    #[test]
    fn escape_cancels_then_alt_release_does_nothing() {
        for (vk, hot) in [(VK_ESCAPE, Hot::Cancel), (VK_RETURN, Hot::Commit)] {
            let mut b = Board::new(ALL);
            b.down(VK_LMENU);
            b.hot(VK_TAB);
            assert_eq!(b.hot(vk), Some(hot));
            assert_eq!(b.up(VK_LMENU), PASS);
            b.idle();
        }
    }

    #[test]
    fn lost_alt_release_commits_once() {
        let mut b = Board::new(ALL);
        b.down(VK_LMENU);
        b.hot(VK_TAB);
        // Hộp thoại quyền quản trị nuốt mất tin nhả.
        b.mods.alt = false;
        assert_eq!(b.down(E), Out { commit: true, ..PASS });
        assert_eq!(b.up(E), PASS);
        assert_eq!(b.down(VK_TAB), PASS);
        b.up(VK_TAB);
        b.idle();
        // Phím tới sau cũng là phím của Pilune: cả hai việc đều phải làm.
        b.down(VK_LMENU);
        b.hot(VK_TAB);
        b.mods = Mods { win: true, ..Mods::default() };
        assert_eq!(b.down(ONE), Out { commit: true, mask: Mask::Key, ..block(Hot::Number(0)) });
    }

    #[test]
    fn lost_win_release_does_not_open_start() {
        let mut b = Board::new(ALL);
        // Win+L: khoá máy, cả hai tin nhả đều mất.
        b.down(VK_LWIN);
        b.down(VIRTUAL_KEY(0x4c));
        b.mods.win = false;
        b.ms += 60_000;
        assert_eq!(b.down(E), PASS);
        assert_eq!(b.up(E), PASS);
        // Lần bấm Win sau đó vẫn mở được Start.
        b.down(VK_LWIN);
        assert_eq!(b.up(VK_LWIN).hot, Some(Hot::Win));
        b.idle();
    }

    #[test]
    fn ctrl_or_win_with_alt_tab_pass() {
        for vk in [VK_LCONTROL, VK_LWIN] {
            let mut b = Board::new(ALL);
            b.down(vk);
            b.down(VK_LMENU);
            assert_eq!(b.down(VK_TAB), PASS, "{vk:?}");
        }
        let mut b = Board::new(ALL);
        assert_eq!((b.down(VK_TAB), b.up(VK_TAB)), (PASS, PASS));
    }

    #[test]
    fn fullscreen_shortcuts() {
        for disable in [false, true] {
            let want = Want { disable_game_win: disable, ..ALL };
            let mut b = Board::new(want);
            b.full = true;
            b.down(VK_LWIN);
            b.full = false;
            let tap = b.up(VK_LWIN);
            assert_eq!(tap, Out { mask: Mask::KeyThenWinUp, hot: (!disable).then_some(Hot::Win), ..BLOCK });
            b.down(VK_LWIN);
            assert_eq!(b.up(VK_LWIN).hot, Some(Hot::Win));
            b.full = true;
            for vk in [VK_A, VK_B, VK_N, VK_V, VK_S, VK_Q, VK_X, VIRTUAL_KEY(192)]
                .into_iter().chain((0x31..=0x39).map(VIRTUAL_KEY))
            {
                let mut normal = Board::new(ALL);
                normal.down(VK_LWIN);
                b.down(VK_LWIN);
                assert_eq!(b.hot(vk), normal.hot(vk));
                assert_eq!(b.up(VK_LWIN), PASS);
            }
            b.down(VK_LWIN);
            // Bấm chuột trong game lúc lỡ chạm Win: đã tắt Win thì vẫn phải che, không để Windows mở Start.
            assert_eq!(b.m.cares_about_clicks(b.ms), !disable);
            if disable {
                assert_eq!(b.up(VK_LWIN), Out { mask: Mask::KeyThenWinUp, ..BLOCK });
            } else {
                b.m.spoil();
                assert_eq!(b.up(VK_LWIN), PASS);
            }
            b.down(VK_LMENU);
            assert_eq!(b.hot(VK_TAB), NEXT);
            assert_eq!(b.up(VK_LMENU).hot, Some(Hot::Commit));
            b.down(VK_LCONTROL);
            b.down(VK_LSHIFT);
            assert_eq!(b.hot(VK_ESCAPE), Some(Hot::TaskManager));
            b.up(VK_LCONTROL);
            assert_eq!((b.down(VK_TAB), b.up(VK_TAB)), (PASS, PASS));
            b.up(VK_LSHIFT);
            for vk in [VK_TAB, VK_A, VK_S, VIRTUAL_KEY(0x57), VIRTUAL_KEY(0x44)] {
                assert_eq!((b.down(vk), b.up(vk)), (PASS, PASS));
            }
            b.idle();
        }
    }

    #[test]
    fn alt_held_before_fullscreen() {
        let mut b = Board::new(ALL);
        b.down(VK_LMENU);
        b.ms += 5000;
        b.full = true;
        assert_eq!(b.hot(VK_TAB), NEXT);
        assert_eq!(b.up(VK_LMENU).hot, Some(Hot::Commit));
        b.idle();
    }

    #[test]
    fn turned_off_keys_pass() {
        let mut b = Board::new(Want::default());
        b.down(VK_LWIN);
        assert_eq!(b.up(VK_LWIN), PASS);
        b.down(VK_LMENU);
        assert_eq!(b.down(VK_TAB), PASS);
        b.up(VK_TAB);
        b.up(VK_LMENU);
        b.down(VK_LWIN);
        assert_eq!((b.down(VK_A), b.up(VK_A)), (PASS, PASS));
        assert_eq!((b.down(VK_B), b.up(VK_B)), (PASS, PASS));
        b.up(VK_LWIN);
        for vk in [VK_VOLUME_UP, VK_VOLUME_DOWN, VK_VOLUME_MUTE] {
            assert_eq!((b.down(vk), b.up(vk)), (PASS, PASS));
        }
    }

    #[test]
    fn first_tab_uses_recent_physical_alt_only() {
        for alt in [VK_LMENU, VK_RMENU] {
            let mut b = Board::new(ALL);
            b.down(alt);
            b.mods.alt = false;
            let out = b.down(VK_TAB);
            assert!(out.block);
            assert_eq!(out.hot, Some(Hot::Switch { back: false }));
            assert_eq!(b.up(VK_TAB), BLOCK);
            assert_eq!(b.up(alt).hot, Some(Hot::Commit));
            assert_eq!(b.down(VK_TAB), PASS);
        }
        let mut b = Board::new(ALL);
        b.down(VK_LMENU);
        b.mods.alt = false;
        b.ms += 500;
        assert_eq!(b.down(VK_TAB), PASS);
    }

    #[test]
    fn a_refused_mask_gives_the_key_back() {
        let mut b = Board::new(ALL);
        b.down(VK_LMENU);
        b.down(VK_TAB);
        b.m.give_back(VK_TAB);
        assert_eq!(b.up(VK_TAB), PASS);
        assert_eq!(b.down(VK_TAB), PASS);
        assert_eq!(b.up(VK_TAB), PASS);
        assert_eq!(b.up(VK_LMENU), PASS);
        b.idle();
    }

    #[test]
    fn terminal_key_does_not_toggle_on_repeat() {
        let mut b = Board::new(ALL);
        assert_eq!(b.down(VK_LWIN), PASS);
        assert_eq!(b.down(VK_OEM_3).hot, Some(Hot::Terminal));
        assert_eq!(b.down(VK_OEM_3), BLOCK);
        assert_eq!(b.up(VK_OEM_3), BLOCK);
        assert_eq!(b.up(VK_LWIN), PASS);
    }

    #[test]
    fn win_a_and_win_b_eat_without_opening_start_and_respect_mods_and_fullscreen() {
        for (vk, hot) in [(VK_A, Hot::Control), (VK_B, Hot::Tray)] {
            let mut b = Board::new(ALL);
            assert_eq!(b.down(VK_LWIN), PASS);
            let want = Out { mask: Mask::Key, ..block(hot) };
            assert_eq!(b.down(vk), want, "{vk:?}");
            // Giữ phím không lặp bật tắt liên tục, và không lọt sang app.
            assert_eq!(b.down(vk), BLOCK);
            // Thả Win trước rồi mới thả A/B: không mở Start, không lọt tin nhả.
            assert_eq!(b.up(VK_LWIN), PASS);
            assert_eq!(b.down(vk), BLOCK);
            assert_eq!(b.up(vk), BLOCK);
            b.idle();
            // Nhấn bình thường sau đó vẫn tới app.
            assert_eq!((b.down(vk), b.up(vk)), (PASS, PASS));

            // Kèm Ctrl, Alt hoặc Shift -> trả cho Windows.
            for m in [VK_LCONTROL, VK_LMENU, VK_LSHIFT] {
                let mut b = Board::new(ALL);
                b.down(VK_LWIN);
                b.down(m);
                assert_eq!((b.down(vk), b.up(vk)), (PASS, PASS), "{vk:?}+{m:?}");
                assert_eq!(b.up(m), PASS);
                assert_eq!(b.up(VK_LWIN), PASS);
                b.idle();
            }

            // Toàn màn hình vẫn nhận tổ hợp.
            let mut b = Board::new(ALL);
            b.full = true;
            b.down(VK_LWIN);
            assert_eq!((b.down(vk), b.up(vk)), (want, BLOCK), "fullscreen {vk:?}");
            assert_eq!(b.up(VK_LWIN), PASS);
            b.idle();
        }
    }

    #[test]
    fn volume_keys_repeat_ignore_fullscreen_respect_mods_audio_and_full_channel() {
        // Tăng / giảm: nhấn, giữ lặp, thả đều bị nuốt. Toàn màn hình vẫn nhận.
        for (vk, hot) in [(VK_VOLUME_UP, Hot::VolumeUp), (VK_VOLUME_DOWN, Hot::VolumeDown)] {
            let mut b = Board::new(ALL);
            b.full = true;
            assert_eq!(b.down(vk), block(hot));
            assert_eq!(b.down(vk), block(hot), "giữ {vk:?} phải lặp");
            assert_eq!(b.up(vk), BLOCK);
            b.idle();
        }
        // Tắt tiếng: chỉ gửi một lần khi giữ, toàn màn hình vẫn nhận.
        let mut b = Board::new(ALL);
        b.full = true;
        assert_eq!(b.down(VK_VOLUME_MUTE), block(Hot::VolumeMute));
        assert_eq!(b.down(VK_VOLUME_MUTE), BLOCK);
        assert_eq!(b.up(VK_VOLUME_MUTE), BLOCK);
        b.idle();

        // Kèm Ctrl/Alt/Shift/Win -> trả cho Windows.
        for m in [VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN] {
            for vk in [VK_VOLUME_UP, VK_VOLUME_DOWN, VK_VOLUME_MUTE] {
                let mut b = Board::new(ALL);
                b.down(m);
                assert_eq!((b.down(vk), b.up(vk)), (PASS, PASS), "{vk:?}+{m:?}");
                b.up(m);
                b.idle();
            }
        }

        // Không có nơi phát tiếng -> trả cho Windows.
        let mut b = Board::new(ALL);
        b.audio = false;
        for vk in [VK_VOLUME_UP, VK_VOLUME_DOWN, VK_VOLUME_MUTE] {
            assert_eq!((b.down(vk), b.up(vk)), (PASS, PASS), "no audio {vk:?}");
        }
        b.idle();

        // Hàng chờ đầy -> trả phím âm lượng về Windows, kể cả tin nhả sau đó.
        let (tx, rx) = mpsc::sync_channel(1);
        let mut s = State { machine: Machine::new(ALL), seen: 0, tx, owed: None, dead: false, mouse: None, health: None };
        let out1 = s.machine.on(VK_VOLUME_UP, true, 100, Mods::default(), || false, || true, || true, || None);
        assert!(s.deliver(VK_VOLUME_UP, out1));
        let out2 = s.machine.on(VK_VOLUME_UP, true, 120, Mods::default(), || false, || true, || true, || None);
        assert!(!s.deliver(VK_VOLUME_UP, out2), "hàng chờ đầy phải trả phím về Windows");
        let up = s.machine.on(VK_VOLUME_UP, false, 140, Mods::default(), || false, || true, || true, || None);
        assert_eq!(up, PASS, "tin nhả sau khi trả về Windows cũng phải đi qua");
        assert_eq!(rx.try_recv(), Ok(KeyEvent::Hot(Hot::VolumeUp)));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn volume_keys_sent_by_a_knob_are_handled_like_real_ones() {
        for vk in [VK_VOLUME_UP, VK_VOLUME_DOWN, VK_VOLUME_MUTE] {
            assert!(!skips_injected(vk, true));
        }
        assert!(skips_injected(VK_TAB, true));
        assert!(!skips_injected(VK_TAB, false));
    }

    #[test]
    fn empty_want_skips_installing_hook() {
        assert!(!Want::default().any());
        assert!(Want { win_a: true, ..Want::default() }.any());
        // Không cài hook thật khi Want rỗng.
        let keys = Keys::start(Want::default(), |_| {}).unwrap();
        assert_eq!(keys.id, 0);
        assert!(keys.hook.is_none());
    }

    #[test]
    fn windows_own_shortcuts_go_to_pilune_only_when_wanted() {
        for (vk, hot) in [
            (VK_V, Hot::Clips),
            (VK_N, Hot::Notices),
            (VK_S, Hot::Search),
            (VK_Q, Hot::Search),
            (VK_X, Hot::Quick),
        ] {
            let mut b = Board::new(ALL);
            b.down(VK_LWIN);
            assert_eq!(b.down(vk), Out { mask: Mask::Key, ..block(hot) }, "{vk:?}");
            assert_eq!(b.up(vk), BLOCK);
            assert_eq!(b.up(VK_LWIN), PASS, "không được mở thêm Start");
            b.idle();
            // Tắt trong Cài đặt thì Windows nhận như cũ.
            let mut off = Board::new(Want { win: true, ..Want::default() });
            off.down(VK_LWIN);
            assert_eq!((off.down(vk), off.up(vk)), (PASS, PASS), "{vk:?}");
        }
        // Win+Shift+số mở thêm cửa sổ của app đó.
        let mut b = Board::new(ALL);
        b.down(VK_LWIN);
        b.down(VK_LSHIFT);
        assert_eq!(b.down(VIRTUAL_KEY(0x32)), Out { mask: Mask::Key, ..block(Hot::NewWindow(1)) });
        // Phím người dùng tự đặt thắng phím có sẵn.
        let mut own = Board::new(Want { chat: pilune_core::snap::parse_shortcut("Win+N"), ..ALL });
        own.down(VK_LWIN);
        assert_eq!(own.down(VK_N), Out { mask: Mask::Key, ..block(Hot::Chat) });
    }

    #[test]
    fn chat_shortcut_is_optional() {
        let mut off = Board::new(Want::default());
        let c = VIRTUAL_KEY(0x43);
        off.down(VK_LMENU);
        assert_eq!(off.down(c), PASS);
        let mut on = Board::new(Want {
            chat: pilune_core::snap::parse_shortcut("Alt+C"),
            ..Want::default()
        });
        on.down(VK_LMENU);
        assert_eq!(
            on.down(c),
            Out {
                mask: Mask::Key,
                ..block(Hot::Chat)
            }
        );
        assert_eq!(on.down(c), BLOCK);
        assert_eq!(on.up(c), BLOCK);
        on.up(VK_LMENU);
        on.idle();
    }

    #[test]
    fn print_screen_and_custom_snap_shortcut_trigger_hot_snap() {
        // Khi prtsc tắt, Print Screen đi qua nguyên vẹn.
        let mut off = Board::new(ALL);
        assert_eq!((off.down(VK_SNAPSHOT), off.up(VK_SNAPSHOT)), (PASS, PASS));
        off.idle();

        // Khi prtsc bật, nhấn Print Screen riêng lẻ chặn và gửi Hot::Snap.
        let mut on = Board::new(Want { prtsc: true, ..Want::default() });
        assert_eq!(on.down(VK_SNAPSHOT), block(Hot::Snap));
        assert_eq!(on.down(VK_SNAPSHOT), BLOCK);
        assert_eq!(on.up(VK_SNAPSHOT), BLOCK);
        on.idle();

        // Alt+PrintScreen vẫn đi qua cho Windows.
        on.down(VK_LMENU);
        assert_eq!((on.down(VK_SNAPSHOT), on.up(VK_SNAPSHOT)), (PASS, PASS));
        on.up(VK_LMENU);
        on.idle();

        // Phím tắt tuỳ chỉnh Ctrl+Shift+S.
        let sc = pilune_core::snap::parse_shortcut("Ctrl+Shift+S").unwrap();
        let mut custom = Board::new(Want { snap: Some(sc), ..Want::default() });
        let s = VIRTUAL_KEY(0x53);
        assert_eq!((custom.down(s), custom.up(s)), (PASS, PASS));
        custom.down(VK_LCONTROL);
        custom.down(VK_LSHIFT);
        assert_eq!(custom.down(s), block(Hot::Snap));
        assert_eq!(custom.up(s), BLOCK);
        custom.up(VK_LSHIFT);
        custom.up(VK_LCONTROL);
        custom.idle();

        // Phím tắt có Win kèm Mask::Key để không bật Start.
        let sc_win = pilune_core::snap::parse_shortcut("Win+Shift+S").unwrap();
        let mut with_win = Board::new(Want { snap: Some(sc_win), ..Want::default() });
        with_win.down(VK_LWIN);
        with_win.down(VK_LSHIFT);
        assert_eq!(with_win.down(s), Out { mask: Mask::Key, ..block(Hot::Snap) });

        // Win+S để chụp thắng Win+S tìm kiếm, Win+Q vẫn tìm kiếm.
        let [snap, snap_more] = pilune_core::snap::parse_shortcuts("Win+S, Win+Alt+S");
        let press = |keys: &[VIRTUAL_KEY]| {
            let mut b = Board::new(Want { snap, snap_more, win_s: true, ..Want::default() });
            keys.iter().map(|&k| b.down(k)).last().unwrap().hot
        };
        assert_eq!(press(&[VK_LWIN, VK_S]), Some(Hot::Snap));
        assert_eq!(press(&[VK_LWIN, VK_LMENU, VK_S]), Some(Hot::Snap));
        assert_eq!(press(&[VK_LWIN, VK_Q]), Some(Hot::Search));
        assert_eq!(with_win.up(s), BLOCK);
        with_win.up(VK_LSHIFT);
        with_win.up(VK_LWIN);
        with_win.idle();
    }

    #[test]
    fn ctrl_shift_esc_safety_hung_ui_full_queue_fullscreen_and_normal() {
        // 1. Bình thường (giao diện trả lời trong 1 giây, không toàn màn hình): chặn và gửi Hot::TaskManager.
        let mut b = Board::new(ALL);
        b.down(VK_LCONTROL);
        b.down(VK_LSHIFT);
        assert_eq!(b.down(VK_ESCAPE), block(Hot::TaskManager));
        assert_eq!(b.down(VK_ESCAPE), BLOCK, "giữ phím không lặp");
        assert_eq!(b.up(VK_ESCAPE), BLOCK);
        b.up(VK_LSHIFT);
        b.up(VK_LCONTROL);
        b.idle();

        // 2. Luồng giao diện treo (> 1 giây chưa trả lời) -> trả phím cho Windows.
        let mut hung = Board::new(ALL);
        hung.ui_alive = false;
        hung.down(VK_LCONTROL);
        hung.down(VK_LSHIFT);
        assert_eq!((hung.down(VK_ESCAPE), hung.up(VK_ESCAPE)), (PASS, PASS));
        hung.up(VK_LSHIFT);
        hung.up(VK_LCONTROL);
        hung.idle();

        // Kiểm tra ngưỡng 1 giây của UiHealth.
        let h = UiHealth::with_pong(10_000);
        assert!(h.alive_at(10_500));
        assert!(h.alive_at(11_000));
        assert!(!h.alive_at(11_001));

        // 3. Toàn màn hình, giao diện còn phản hồi.
        let mut fs = Board::new(ALL);
        fs.full = true;
        fs.down(VK_LCONTROL);
        fs.down(VK_LSHIFT);
        assert_eq!((fs.down(VK_ESCAPE), fs.up(VK_ESCAPE)), (block(Hot::TaskManager), BLOCK));
        fs.up(VK_LSHIFT);
        fs.up(VK_LCONTROL);
        fs.idle();

        // 4. Hàng đợi đầy -> trả phím cho Windows (kể cả tin nhả).
        let (tx, _rx) = mpsc::sync_channel(0);
        let mut s = State { machine: Machine::new(ALL), seen: 0, tx, owed: None, dead: false, mouse: None, health: None };
        let mods = Mods { ctrl: true, shift: true, ..Mods::default() };
        let out = s.machine.on(VK_ESCAPE, true, 100, mods, || false, || true, || true, || None);
        assert_eq!(out.hot, Some(Hot::TaskManager));
        assert!(!s.deliver(VK_ESCAPE, out), "hàng đợi đầy phải trả phím cho Windows");
        assert_eq!(s.machine.on(VK_ESCAPE, false, 120, mods, || false, || true, || true, || None), PASS);

        // 5. Tắt trong cấu hình -> trả phím cho Windows.
        let mut off = Board::new(Want { ctrl_shift_esc: false, ..ALL });
        off.down(VK_LCONTROL);
        off.down(VK_LSHIFT);
        assert_eq!((off.down(VK_ESCAPE), off.up(VK_ESCAPE)), (PASS, PASS));
        off.up(VK_LSHIFT);
        off.up(VK_LCONTROL);
        off.idle();

        // 6. Thêm Alt hoặc thiếu Shift -> trả phím cho Windows.
        let mut alt = Board::new(ALL);
        alt.down(VK_LCONTROL);
        alt.down(VK_LSHIFT);
        alt.down(VK_LMENU);
        assert_eq!((alt.down(VK_ESCAPE), alt.up(VK_ESCAPE)), (PASS, PASS));
    }
}
