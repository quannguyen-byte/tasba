use super::{Item, Queue, Shell, now};
use crate::shell::TIMER_TERM as TIMER;
use pilune_core::t;
use pilune_core::term::{Cmd, Question, State, Tabs, shortcut};
use pilune_platform::{
    clips, system,
    term::{
        Session, Size,
        vt::{
            grid::{Dimensions, Scroll},
            index::{Column, Line, Point, Side},
            selection::{Selection, SelectionType},
            term::TermMode as Mode,
        },
    },
};
use pilune_ui::{
    Input, RectF, Win,
    grid::{Row, width},
};
use std::{
    cell::Cell,
    collections::HashMap,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use windows::{
    Win32::{
        Foundation::{ERROR_CANCELLED, HWND, POINT},
        UI::{
            Input::{KeyboardAndMouse::*, *},
            WindowsAndMessaging::*,
        },
    },
    core::HSTRING,
};
pub(super) enum Event {
    Cmd(Cmd),
    Blur,
    Raw(u64, u32, usize, isize, u8, i32, i32),
    Ready(u64, windows::core::Result<Session>),
    Dirty(u64),
    Paste(u64, String),
    Tick,
}
#[derive(Default)]
pub(super) struct Terminal {
    tabs: Tabs,
    gate: Rc<Gate>,
    win: Option<Win<Cmd>>,
    sessions: HashMap<u64, (Option<Session>, Arc<AtomicBool>)>,
    rows: Vec<Row>,
    monitor: usize,
    force: bool,
    scheduled: bool,
    esc: Option<u64>,
    high: Option<u16>,
    pending: Option<u16>,
    vt_sent: Option<u8>,
    answering: Option<u16>,
    selecting: bool,
}
fn ask(hwnd: HWND, s: &str) -> bool {
    // SAFETY: Hộp thoại cùng luồng UI, chuỗi sống qua lời gọi.
    unsafe {
        MessageBoxW(
            Some(hwnd),
            &HSTRING::from(s),
            &HSTRING::from(t!("Terminal của Tasba", "Tasba terminal")),
            MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2 | MB_TOPMOST | MB_SETFOREGROUND,
        ) == IDYES
    }
}
const RIGHT_ALT: u8 = 8;
fn vt_consumed(ch: u16, scan: u8, sent: &mut Option<u8>) -> bool {
    sent.take() == Some(scan) && ch <= 127
}
fn vt_key(vk: u16, mods: u8, mode: Mode, scan: u8, sent: &mut Option<u8>) -> String {
    // Windows báo AltGr thành Ctrl + Alt phải. Chờ chữ theo bố cục bàn phím.
    let printable = matches!(vk, 32 | 48..=57 | 65..=90);
    let text = if printable && mods & RIGHT_ALT != 0 && mods & 6 == 6 {
        String::new()
    } else {
        key(vk, mods & !RIGHT_ALT, mode)
    };
    // Chỉ bỏ WM_CHAR nếu chính phím này đã gửi chuỗi Kitty từ WM_KEYDOWN.
    *sent = (printable && !text.is_empty()).then_some(scan);
    text
}
fn key(vk: u16, mods: u8, mode: Mode) -> String {
    let m = 1 + mods;
    if mode.intersects(Mode::KITTY_KEYBOARD_PROTOCOL)
        && (mods & 6 != 0 || (mods != 0 && vk <= 27) || mode.contains(Mode::REPORT_ALL_KEYS_AS_ESC))
        && matches!(vk,8|9|13|27|32|48..=57|65..=90)
    {
        let code = match vk {
            8 => 127,
            65..=90 => vk + 32,
            _ => vk,
        };
        return format!("\x1b[{code};{m}u");
    }
    let end = match vk {
        37 => "D",
        38 => "A",
        39 => "C",
        40 => "B",
        36 => "H",
        35 => "F",
        112 => "P",
        113 => "Q",
        114 => "R",
        115 => "S",
        8 => return "\x7f".into(),
        9 => return if mods == 1 { "\x1b[Z" } else { "\t" }.into(),
        13 => return "\r".into(),
        27 => return "\x1b".into(),
        33 | 34 | 45 | 46 | 116..=123 => {
            let n = match vk {
                33 => 5,
                34 => 6,
                45 => 2,
                46 => 3,
                _ => [15, 17, 18, 19, 20, 21, 23, 24][(vk - 116) as usize],
            };
            return if mods == 0 {
                format!("\x1b[{n}~")
            } else {
                format!("\x1b[{n};{m}~")
            };
        }
        _ => return String::new(),
    };
    if mods != 0 {
        format!("\x1b[1;{m}{end}")
    } else if mode.contains(Mode::APP_CURSOR) || vk >= 112 {
        format!("\x1bO{end}")
    } else {
        format!("\x1b[{end}")
    }
}
fn win32_character(code: u16, scan: isize, vk: u16, state: u16, l: isize) -> String {
    // Windows có thể gộp nhiều lần lặp thành một WM_CHAR.
    let count = (l & 0xffff).max(1);
    format!("\x1b[{code};{scan};{vk};1;{state};{count}_")
}
fn vt_input(text: String, l: isize) -> String {
    let count = (l & 0xffff).max(1) as usize;
    if count == 1 { text } else { text.repeat(count) }
}
fn paste(s: &str, bracket: bool) -> String {
    let s = s.replace(['\x1b', '\0', '\u{9b}'], "");
    if bracket {
        format!("\x1b[200~{s}\x1b[201~")
    } else {
        s.replace("\r\n", "\r").replace('\n', "\r")
    }
}
fn url(s: &str, col: usize) -> Option<&str> {
    let at = s.char_indices().nth(col)?.0;
    let start = s[..at]
        .rfind(char::is_whitespace)
        .map_or(0, |i| i + s[i..].chars().next().unwrap().len_utf8());
    let link = s[start..]
        .split_whitespace()
        .next()?
        .trim_matches(['(', ')', '<', '>', '"']);
    (link.starts_with("https://") || link.starts_with("http://")).then_some(link)
}
// Kiểm ngay trong WndProc, trước khi đưa vào Queue và trước cả xử lý nút của Win.
#[derive(Default)]
struct Gate {
    tab: Cell<u64>,
    admin: Cell<bool>,
    scan: Cell<Option<(u8, bool)>>,
}
impl Gate {
    fn character(&self, scan: u8, ch: u16) -> bool {
        match self.scan.take() {
            // VK_PACKET truyền UTF-16, kể cả hai nửa emoji, nhưng không nhận mã điều khiển.
            Some((_, true)) => !matches!(ch, 0..=31 | 127..=159),
            Some((expected, false)) => expected == scan,
            None => false,
        }
    }
    fn allow(&self, hwnd: HWND, msg: u32, w: usize, l: isize) -> bool {
        if !self.admin.get() {
            return true;
        }
        let mut src = INPUT_MESSAGE_SOURCE::default();
        // SAFETY: Chỉ đọc nguồn của tin hiện tại và trạng thái hàng đợi bàn phím.
        unsafe {
            if GetForegroundWindow() != hwnd {
                self.scan.set(None);
                return false;
            }
            let scan = (l >> 16) as u8;
            if matches!(msg, WM_CHAR | WM_SYSCHAR) {
                // WM_CHAR do TranslateMessage tạo có thể không còn nguồn thiết bị.
                return self.character(scan, w as u16);
            }
            if GetCurrentInputMessageSource(&mut src).is_err() || src.originId == IMO_UNAVAILABLE {
                return false;
            }
            if matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP) {
                let vk = w as u16;
                if src.deviceType != IMDT_KEYBOARD || w > 255 {
                    return false;
                }
                // UniKey dùng VK_PACKET, Backspace hoặc Shift+Insert.
                if src.originId == IMO_INJECTED && !matches!(vk, 8 | 16 | 45 | 231) {
                    return false;
                }
                if matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN) {
                    if vk != VK_PACKET.0 && GetKeyState(vk.into()) >= 0 {
                        return false;
                    }
                    // Các phím bổ trợ không sinh WM_CHAR. Không để lại lượt nhận chữ
                    // cho phím không tạo ký tự như Shift, Ctrl, Alt hay phím mũi tên.
                    self.scan.set(match vk {
                        231 => Some((scan, true)),
                        32 | 48..=90 | 96..=111 | 186..=226 => Some((scan, false)),
                        _ => None,
                    });
                }
                true
            } else {
                src.originId != IMO_INJECTED
            }
        }
    }
}

fn answer_key(id: u64, msg: u32, vk: u16, mods: u8) -> Option<Cmd> {
    if msg != WM_KEYDOWN {
        return None;
    }
    match vk {
        13 | 27 => Some(Cmd::Answer(id, vk == 13)),
        9 if mods == 4 => Some(Cmd::Next),
        _ => None,
    }
}

fn input(q: &Queue, gate: &Gate, hwnd: HWND, msg: u32, w: usize, l: isize) -> bool {
    if !matches!(
        msg,
        WM_KEYDOWN
            | WM_KEYUP
            | WM_SYSKEYDOWN
            | WM_SYSKEYUP
            | WM_CHAR
            | WM_SYSCHAR
            | WM_MOUSEWHEEL
            | WM_LBUTTONDOWN
            | WM_LBUTTONUP
            | WM_MOUSEMOVE
    ) {
        return false;
    }
    if msg == WM_MOUSEMOVE && w & 1 == 0 {
        return false;
    }
    if !gate.allow(hwnd, msg, w, l) {
        return true;
    }
    let mut p = POINT::default();
    // SAFETY: Chỉ đọc vị trí và trạng thái phím của luồng UI.
    let mods = unsafe {
        let _ = GetCursorPos(&mut p);
        let down = |k: VIRTUAL_KEY| u8::from(GetKeyState(i32::from(k.0)) < 0);
        down(VK_SHIFT) | down(VK_MENU) << 1 | down(VK_CONTROL) << 2 | (down(VK_RMENU) * RIGHT_ALT)
    };
    q.push(Item::Term(Event::Raw(
        gate.tab.get(),
        msg,
        w,
        l,
        mods,
        p.x,
        p.y,
    )));
    !matches!(msg, WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP)
}
impl Shell {
    pub(super) fn term_config_changed(&mut self) {
        self.term.force = true;
        if !self.app.config.terminal.enabled {
            self.term.tabs.visible = false;
        }
        self.term_refresh();
    }
    pub(super) fn term_agents(&mut self, a: &[pilune_core::data::Agent]) {
        if !self.term.tabs.list.is_empty() {
            self.term.tabs.agents(a, now());
            self.term_refresh();
        }
    }
    pub(super) fn terminal_quit(&self) -> bool {
        !self.term.tabs.busy()
            || ask(
                self.term.win.as_ref().map_or(self.host, Win::hwnd),
                t!(
                    "Vẫn còn lệnh đang chạy. Thoát Tasba và dừng lệnh?",
                    "A command is running. Exit Tasba and stop it?"
                ),
            )
    }
    pub(super) fn term_tick(&mut self) {
        self.timer(TIMER, None);
        self.term.scheduled = false;
        self.queue.push(Item::Term(Event::Tick));
    }
    pub(super) fn term_open(&mut self, dir: String) {
        self.term_start(dir, self.app.config.terminal.admin);
    }
    fn term_start(&mut self, dir: String, admin: bool) {
        let shell = self.app.config.terminal.shell.clone();
        let id = self.term.tabs.add(dir.clone());
        let tab = self.term.tabs.get(id).unwrap();
        tab.admin = admin;
        tab.shell = match shell.as_str() {
            "cmd" => "cmd",
            "git-bash" => "Git Bash",
            "wsl" => "WSL",
            _ => "PowerShell",
        };
        let q = self.queue.clone();
        let flag = Arc::new(AtomicBool::new(false));
        let pending = Arc::downgrade(&flag);
        self.term.sessions.insert(id, (None, flag));
        let start = move || {
            let live = pending.clone();
            let wake = q.clone();
            let notify = move || {
                if let Some(flag) = live.upgrade()
                    && !flag.swap(true, Ordering::AcqRel)
                {
                    wake.push(Item::Term(Event::Dirty(id)))
                }
            };
            let p = if admin {
                Session::admin(&shell, &dir, Size(100, 30), notify, || {
                    pending.upgrade().is_none()
                })
            } else {
                pilune_platform::term::shell(&shell)
                    .or_else(|| pilune_platform::term::shell(""))
                    .ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))
                    .and_then(|cmd| Session::open(&cmd, &dir, Size(100, 30), notify))
            };
            q.push(Item::Term(Event::Ready(id, p)));
        };
        if admin {
            // Không để hộp UAC giữ hàng đợi chung của clipboard và các phiên khác.
            pilune_platform::worker::aside(start);
        } else {
            self.worker.slow(start);
        }
        self.term.monitor = self.cursor_monitor();
        self.term.force = true;
    }
    fn term_close(&mut self, id: u64) {
        if let Some((Some(p), _)) = self.term.sessions.remove(&id) {
            if self.term.tabs.get(id).is_some_and(|t| t.admin) {
                drop(p); // Báo dừng ngay, không chờ trợ thủ trên luồng giao diện.
            } else {
                self.worker.slow(move || drop(p));
            }
        }
        self.term.tabs.close(id, now());
        self.term.force = true;
    }
    pub(super) fn term_event(&mut self, e: Event) {
        let id = self.term.tabs.active;
        if matches!(e, Event::Cmd(_)) && !self.app.config.terminal.enabled {
            return;
        }
        match e {
            Event::Cmd(Cmd::Toggle) if self.term.tabs.visible => self.term.tabs.visible = false,
            Event::Cmd(Cmd::Toggle) if id == 0 => return self.term_event(Event::Cmd(Cmd::New)),
            Event::Cmd(c @ (Cmd::New | Cmd::Admin)) => {
                let dir = self
                    .app
                    .coding
                    .project
                    .as_ref()
                    .map(|p| p.repo.path.clone())
                    .unwrap_or_default();
                self.term_start(dir, c == Cmd::Admin || self.app.config.terminal.admin);
            }
            Event::Cmd(Cmd::Select(_) | Cmd::Toggle) => {
                let id = if let Event::Cmd(Cmd::Select(i)) = e {
                    i
                } else {
                    id
                };
                self.term.tabs.show(id, now());
                self.term.monitor = self.cursor_monitor();
                self.term.force = true;
                if let Some(win) = &self.term.win {
                    win.focus()
                }
            }
            Event::Cmd(Cmd::Hide) => self.term.tabs.visible = false,
            Event::Blur => {
                // SAFETY: Hộp xác nhận đã đóng có thể trả tiêu điểm về terminal trước khi xử lý tin.
                let active = unsafe { GetForegroundWindow() };
                // Hộp UAC tạm lấy tiêu điểm trong lúc tab quản trị đang mở.
                let opening = self.term.tabs.get(id).is_some_and(|t| t.admin)
                    && self
                        .term
                        .sessions
                        .get(&id)
                        .is_some_and(|(p, _)| p.is_none());
                if !opening
                    && !self.term.tabs.pinned
                    && !self.term.win.as_ref().is_some_and(|w| w.hwnd() == active)
                {
                    self.term.tabs.visible = false
                }
            }
            Event::Cmd(Cmd::Close) => {
                if self
                    .term
                    .tabs
                    .get(id)
                    .is_some_and(|t| matches!(t.state, Some(State::Busy | State::Wait)))
                {
                    self.term.tabs.question = Some(Question::Close);
                } else {
                    self.term_close(id)
                }
            }
            Event::Cmd(Cmd::Answer(i, yes)) => match self.term.tabs.answer(i, yes) {
                Some(Question::Close) => self.term_close(i),
                Some(Question::Paste(s)) => self.term_paste(i, &s),
                None => {}
            },
            Event::Cmd(Cmd::Next) => {
                self.term.tabs.next(now());
                self.term.force = true
            }
            Event::Cmd(Cmd::Sort(i, s)) => self.term.tabs.sort(i, s),
            Event::Cmd(Cmd::Pin) => self.term.tabs.pinned ^= true,
            Event::Cmd(Cmd::Copy) => {
                if let Some((Some(p), _)) = self.term.sessions.get(&id) {
                    let text = p.screen.lock().unwrap().term.selection_to_string();
                    if let Some(s) = text {
                        clips::terminal_copy(self.host, s);
                    }
                }
            }
            Event::Cmd(Cmd::Paste) => {
                let q = self.queue.clone();
                let host = self.host.0 as isize;
                self.worker.slow(move || {
                    if let Some(s) = clips::terminal_paste(HWND(host as _)) {
                        q.push(Item::Term(Event::Paste(id, s)))
                    }
                });
            }
            Event::Paste(i, s)
                if i == id && self.term.tabs.visible && self.term.tabs.question.is_none() =>
            {
                // App nhận dán theo khối (như Claude Code) không chạy từng dòng nên khỏi hỏi.
                if s.contains(['\r', '\n']) && !self.term_bracket(i) {
                    self.term.tabs.question = Some(Question::Paste(s));
                } else {
                    self.term_paste(i, &s);
                }
            }
            Event::Paste(..) => {}
            Event::Ready(i, result) => {
                if let Some(slot) = self.term.sessions.get_mut(&i) {
                    match result {
                        Ok(p) => {
                            slot.0 = Some(p);
                            self.term.force = true;
                            self.term_event(Event::Dirty(i));
                        }
                        Err(error) => {
                            self.term_close(i);
                            let text = if error.code() == ERROR_CANCELLED.to_hresult() {
                                t!("Đã huỷ mở tab quản trị", "Administrator tab cancelled")
                            } else {
                                t!("Không mở được terminal", "Could not open terminal")
                            };
                            (self.emit)(pilune_core::msg::Event::Say(text.into()));
                        }
                    }
                }
            }
            Event::Dirty(i) => {
                if let Some((Some(p), flag)) = self.term.sessions.get(&i) {
                    flag.store(false, Ordering::Release);
                    let mut s = p.screen.lock().unwrap();
                    if s.closed {
                        drop(s);
                        self.term_close(i);
                        self.term_refresh();
                        return;
                    }
                    if let Some(t) = self.term.tabs.get(i) {
                        t.title.clone_from(&s.title);
                        if t.state == Some(State::Busy) && s.state.is_none() {
                            let line = s.line(s.term.grid().cursor.point.line.0);
                            let prompt = line.trim_end();
                            if (prompt.ends_with('>')
                                && (prompt.starts_with("PS ")
                                    || prompt.as_bytes().get(1) == Some(&b':')))
                                || prompt.ends_with(" $")
                                || prompt.ends_with(" #")
                                || prompt == "$"
                            {
                                s.state = Some(State::Done);
                            }
                        }
                    }
                    if let Some(state) = s.state.take() {
                        self.term.tabs.signal(i, state, now())
                    }
                    let clip = s.clipboard.take();
                    drop(s);
                    if let Some(text) = clip {
                        clips::terminal_copy(self.host, text);
                    }
                }
            }
            Event::Tick => {
                self.term_draw();
                return;
            }
            Event::Raw(i, msg, w, l, mods, x, y) if i == id => {
                self.term_input(msg, w, l, mods, (x, y))
            }
            Event::Raw(..) => {}
        }
        self.term_refresh();
    }
    fn term_bracket(&self, id: u64) -> bool {
        matches!(self.term.sessions.get(&id), Some((Some(p), _))
            if p.screen.lock().unwrap().term.mode().contains(Mode::BRACKETED_PASTE))
    }
    fn term_paste(&self, id: u64, text: &str) {
        if let Some((Some(p), _)) = self.term.sessions.get(&id) {
            p.write(paste(text, self.term_bracket(id)));
        }
    }
    pub(super) fn term_refresh(&mut self) {
        let id = self.term.tabs.active;
        if self.term.gate.tab.replace(id) != id
            || !self.term.tabs.visible
            || self.term.tabs.question.is_some()
        {
            self.term
                .gate
                .admin
                .set(self.term.tabs.get(id).is_some_and(|t| t.admin));
            self.term.gate.scan.set(None);
            self.term.esc = None;
            self.term.high = None;
            self.term.pending = None;
            self.term.vt_sent = None;
            self.term.selecting = false;
        }
        self.app.terminal_alert = self
            .term
            .tabs
            .alert()
            .filter(|_| self.app.config.terminal.enabled);
        if !self.term.tabs.visible {
            self.term.tabs.hide();
            self.term.win = None;
            self.term.rows.clear();
            return;
        }
        if !self.term.scheduled {
            self.timer(TIMER, Some(16));
            self.term.scheduled = true;
        }
    }
    fn term_rect(&self) -> (RectF, Size, f32, f32) {
        let m = &self.monitors[self.term.monitor].screen.info;
        let size = self.app.config.terminal.font_size as f32;
        let h = (size * 1.45).ceil();
        let w = (m.rect.w as f32 / m.scale * 0.8).floor();
        let height = (m.rect.h as f32 / m.scale * self.app.config.terminal.height).floor();
        let cols = ((w - 24.) / width(&self.app.config.terminal.font, size)).max(2.) as usize;
        let lines = ((height - 56.) / h).max(1.) as usize;
        let edge = self.app.bar_edge(self.term.monitor);
        let edge = if edge.vertical() { self.app.config.pill_at(edge) } else { edge };
        let bar = self.app.config.bar_height_reserved();
        let height = (lines as f32 * h + 56.).max(match self.term.tabs.question {
            Some(Question::Paste(_)) => 224.,
            Some(Question::Close) => 156.,
            None => 0.,
        });
        let r = RectF {
            x: ((m.rect.w as f32 / m.scale - w) * 0.5).floor(),
            y: if edge == pilune_core::config::Edge::Bottom {
                m.rect.h as f32 / m.scale - bar - height
            } else {
                bar
            },
            w,
            h: height,
        };
        (r, Size(cols, lines), h, size)
    }
    fn term_draw(&mut self) {
        if !self.term.tabs.visible || self.monitors.is_empty() {
            return;
        }
        if self.term.monitor >= self.monitors.len() {
            self.term.monitor = 0;
        }
        let (r, dims, h, size) = self.term_rect();
        let idx = self.term.monitor;
        let info = &self.monitors[idx].screen.info;
        let fresh = self.term.win.is_none();
        if fresh {
            let q = self.queue.clone();
            let Ok(win) = Win::new(&self.ui, true, move |input| {
                let e = match input {
                    Input::Do(c) => Event::Cmd(c),
                    Input::FocusLost => Event::Blur,
                    Input::Close => Event::Cmd(Cmd::Hide),
                    _ => return,
                };
                q.push(Item::Term(e));
            }) else {
                return;
            };
            let q = self.queue.clone();
            let gate = self.term.gate.clone();
            let hwnd = win.hwnd();
            win.raw_input(move |m, w, l| input(&q, &gate, hwnd, m, w, l));
            self.term.win = Some(win);
        }
        let id = self.term.tabs.active;
        if let Some((Some(p), _)) = self.term.sessions.get(&id) {
            let resize = {
                let s = p.screen.lock().unwrap();
                s.term.columns() != dims.0 || s.term.screen_lines() != dims.1
            };
            if resize {
                let _ = p.resize(dims);
            }
            let mut s = p.screen.lock().unwrap();
            crate::view::term::update(
                &mut self.term.rows,
                &mut s,
                &self.app.config.terminal.font,
                size,
                self.term.force || resize,
            );
            self.term.force = false;
        } else {
            self.term.rows.clear();
        }
        let t = now();
        let mut frame = crate::view::term::frame(
            &self.term.tabs,
            &self.term.rows,
            self.cx(idx).theme(),
            r,
            h,
            t,
        );
        if self.cx(idx).below() || (self.app.bar_edge(idx).vertical() && self.cx(idx).for_pill().below()) {
            let from = RectF {
                y: r.y + r.h + 32.,
                h: 1.,
                ..r
            };
            frame.from = Some(from);
            frame.into = Some(from);
        }
        let win = self.term.win.as_ref().unwrap();
        win.origin(info.rect.x, info.rect.y, info.scale);
        win.set(vec![frame]);
        if fresh {
            win.visible(true);
            win.focus();
        }
        if self.term.tabs.list.iter().any(|tab| {
            tab.state == Some(State::Busy)
                || tab.state == Some(State::Done)
                    && tab.seen.is_some_and(|at| t.saturating_sub(at) < 1300)
        }) {
            self.timer(TIMER, Some(140));
        }
    }
    fn term_input(&mut self, msg: u32, w: usize, l: isize, mods: u8, pos: (i32, i32)) {
        if !self.term.tabs.visible || self.term.monitor >= self.monitors.len() {
            return;
        }
        let id = self.term.tabs.active;
        // Giữ cả lần lặp và nhả Enter/Esc khỏi vỏ, kể cả khi vừa đóng tab.
        let vk = w as u16;
        if self.term.answering == Some(vk) && matches!(msg, WM_KEYDOWN | WM_KEYUP) {
            if msg == WM_KEYUP {
                self.term.answering = None;
                return;
            }
            if l & (1 << 30) != 0 {
                return;
            }
            self.term.answering = None;
        }
        if self.term.tabs.question.is_some() {
            if let Some(cmd) = answer_key(id, msg, vk, mods) {
                self.term.answering = Some(vk);
                self.term_event(Event::Cmd(cmd));
            }
            return;
        }
        let Some((Some(p), _)) = self.term.sessions.get(&id) else {
            return;
        };
        let ctrl = mods & 4 != 0;
        let shift = mods & 1 != 0;
        let alt = mods & 2 != 0;
        let mut s = p.screen.lock().unwrap();
        let mode = *s.term.mode();
        if matches!(
            msg,
            WM_LBUTTONDOWN | WM_LBUTTONUP | WM_MOUSEMOVE | WM_MOUSEWHEEL
        ) {
            let (r, dims, h, size) = self.term_rect();
            let info = &self.monitors[self.term.monitor].screen.info;
            let x = (pos.0 - info.rect.x) as f32 / info.scale - r.x - 12.;
            let y = (pos.1 - info.rect.y) as f32 / info.scale - r.y - 48.;
            if y < 0. || x < 0. || x >= r.w - 24. || y >= r.h - 56. {
                return;
            }
            let col = ((x / width(&self.app.config.terminal.font, size)) as usize).min(dims.0 - 1);
            let row = ((y / h) as usize).min(dims.1 - 1);
            let point = Point::new(
                Line(row as i32 - s.term.grid().display_offset() as i32),
                Column(col),
            );
            let delta = (w >> 16) as i16;
            if ctrl && msg == WM_LBUTTONDOWN {
                let text = s.line(point.line.0);
                if let Some(link) = url(&text, col) {
                    let link = link.to_owned();
                    self.worker.slow(move || {
                        let _ = system::open_url(&link);
                    });
                }
            } else if mode.intersects(Mode::MOUSE_MODE) && !shift {
                let button = match msg {
                    WM_MOUSEWHEEL if delta > 0 => 64,
                    WM_MOUSEWHEEL => 65,
                    WM_MOUSEMOVE if mode.intersects(Mode::MOUSE_DRAG | Mode::MOUSE_MOTION) => 32,
                    WM_MOUSEMOVE => return,
                    _ => 0,
                };
                let up = msg == WM_LBUTTONUP;
                if mode.contains(Mode::SGR_MOUSE) {
                    p.write(format!(
                        "\x1b[<{button};{};{}{}",
                        col + 1,
                        row + 1,
                        if up { 'm' } else { 'M' }
                    ))
                } else if col < 223 && row < 223 {
                    p.write(format!(
                        "\x1b[M{}{}{}",
                        (32 + if up { 3 } else { button }) as u8 as char,
                        (33 + col) as u8 as char,
                        (33 + row) as u8 as char
                    ))
                }
            } else if msg == WM_MOUSEWHEEL {
                s.term
                    .scroll_display(Scroll::Delta(if delta > 0 { 3 } else { -3 }));
            } else if msg == WM_LBUTTONDOWN {
                self.term.selecting = true;
                s.term.selection = Some(Selection::new(SelectionType::Simple, point, Side::Left));
            } else if self.term.selecting {
                if let Some(sel) = s.term.selection.as_mut() {
                    sel.update(point, Side::Right)
                }
                if msg == WM_LBUTTONUP {
                    self.term.selecting = false
                }
            }
            self.term.force = true;
            return;
        }
        let down = matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN);
        let character = matches!(msg, WM_CHAR | WM_SYSCHAR);
        // Bộ gõ gửi chữ có dấu bằng phím giả `VK_PACKET`, chữ thật tới ngay sau đó trong `WM_CHAR`.
        if !character && vk == 231 {
            self.term.vt_sent = None;
            return;
        }
        if !character && let Some(c) = shortcut(vk, ctrl, shift, alt) {
            drop(s);
            if down {
                self.term_event(Event::Cmd(c))
            }
            return;
        }
        if down {
            let last = self.term.esc.take();
            if vk == 27 {
                if last.is_some_and(|t| now().saturating_sub(t) < 500) {
                    self.term.tabs.visible = false;
                    return;
                }
                self.term.esc = Some(now());
            }
            if vk == 13 && !shift {
                self.term.tabs.signal(id, State::Busy, now())
            }
        }
        let scan = (l >> 16) & 255;
        let state = (if shift { 16 } else { 0 })
            | (if ctrl { 8 } else { 0 })
            | (if alt { 2 } else { 0 })
            | if l & (1 << 24) != 0 { 256 } else { 0 };
        let text = if character {
            if matches!(vk, 1 | 3 | 20 | 22 | 23)
                && ctrl
                && shortcut(vk + 64, ctrl, shift, alt).is_some()
                || matches!(vk, 8 | 9 | 13 | 27)
            {
                return;
            }
            if s.win32 {
                let code = self.term.pending.take().unwrap_or_default();
                win32_character(code, scan, vk, state, l)
            } else {
                if vt_consumed(vk, scan as u8, &mut self.term.vt_sent) {
                    return;
                }
                if (0xd800..=0xdbff).contains(&vk) {
                    self.term.high = Some(vk);
                    return;
                }
                let mut text = String::from_utf16_lossy(
                    &self
                        .term
                        .high
                        .take()
                        .into_iter()
                        .chain([vk])
                        .collect::<Vec<_>>(),
                );
                if alt && !ctrl {
                    text.insert(0, '\x1b')
                }
                text
            }
        } else if s.win32 {
            let ch = if matches!(vk, 8 | 9 | 13 | 27) { vk } else { 0 };
            if down && matches!(vk,32|48..=90|96..=111|186..=226) {
                self.term.pending = Some(vk);
                return;
            }
            format!(
                "\x1b[{vk};{scan};{ch};{};{state};{}_",
                down as u8,
                l & 65535
            )
        } else if down {
            vt_key(vk, mods, mode, scan as u8, &mut self.term.vt_sent)
        } else {
            return;
        };
        if !text.is_empty() {
            s.term.scroll_display(Scroll::Bottom);
            s.term.selection = None;
            p.write(if s.win32 { text } else { vt_input(text, l) });
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn kitty_keeps_altgr_text_distinct_from_ctrl_alt_shortcuts() {
        let mode = Mode::DISAMBIGUATE_ESC_CODES;
        // AltGr+Q sinh @ trên bàn phím Đức.
        let mut sent = None;
        assert!(vt_key(81, 6 | RIGHT_ALT, mode, 16, &mut sent).is_empty());
        assert!(!vt_consumed('@' as u16, 16, &mut sent));
        assert_eq!(vt_key(81, 6, mode, 16, &mut sent), "\x1b[113;7u");
        assert!(vt_consumed(17, 16, &mut sent));
        assert!(!vt_consumed(17, 16, &mut sent));
    }

    #[test]
    fn kitty_never_drops_numpad_or_punctuation_without_a_key_sequence() {
        let mode = Mode::REPORT_ALL_KEYS_AS_ESC;
        for (vk, scan, ch) in [(97, 79, '1'), (110, 83, '.'), (188, 51, ',')] {
            let mut sent = Some(16);
            let text = vt_key(vk, 0, mode, scan, &mut sent);
            assert!(!text.is_empty() || !vt_consumed(ch as u16, scan, &mut sent));
        }
    }

    #[test]
    fn vt_keeps_repeated_vietnamese_characters_and_backspaces() {
        assert_eq!(vt_input("ệ".into(), 3), "ệệệ");
        assert_eq!(vt_input(key(8, 0, Mode::empty()), (1 << 30) | 2), "\x7f\x7f");
        assert_eq!(vt_input("ế".into(), 0), "ế");
    }

    #[test]
    fn win32_keeps_the_repeat_count_of_translated_characters() {
        let l = (30 << 16) | (1 << 30) | 4;
        assert_eq!(win32_character(65, 30, 97, 0, l), "\x1b[65;30;97;1;0;4_");
        assert_eq!(win32_character(0, 0, 7879, 0, 1), "\x1b[0;0;7879;1;0;1_");
    }

    #[test]
    fn admin_characters_need_a_key() {
        let gate = Gate::default();
        assert!(!gate.character(0, 65));
        gate.scan.set(Some((30, false)));
        assert!(!gate.character(31, 65));
        gate.scan.set(Some((30, false)));
        assert!(gate.character(30, 65));
        assert!(!gate.character(30, 65));
        gate.scan.set(Some((0, true)));
        assert!(gate.character(0, 'ệ' as u16));
        gate.scan.set(Some((0, true)));
        assert!(!gate.character(0, 13));
    }
    #[test]
    fn question_keys() {
        assert_eq!(answer_key(7, WM_KEYDOWN, 13, 0), Some(Cmd::Answer(7, true)));
        assert_eq!(
            answer_key(7, WM_KEYDOWN, 27, 0),
            Some(Cmd::Answer(7, false))
        );
        assert_eq!(answer_key(7, WM_KEYDOWN, 9, 4), Some(Cmd::Next));
        for msg in [WM_CHAR, WM_KEYUP, WM_SYSCHAR, WM_SYSKEYDOWN] {
            assert_eq!(answer_key(7, msg, 13, 0), None);
        }
        assert_eq!(answer_key(7, WM_KEYDOWN, 65, 0), None);
    }
    #[test]
    fn input_modes() {
        assert_eq!(key(13, 1, Mode::DISAMBIGUATE_ESC_CODES), "\x1b[13;2u");
        assert_eq!(key(38, 0, Mode::APP_CURSOR), "\x1bOA");
        assert_eq!(paste("a\x1b[201~b", true), "\x1b[200~a[201~b\x1b[201~");
        assert_eq!(
            url("x https://example.com/a y", 6),
            Some("https://example.com/a")
        );
        assert_eq!(url("file:///x", 1), None);
    }
}
