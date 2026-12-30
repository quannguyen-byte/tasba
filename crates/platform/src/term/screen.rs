pub use alacritty_terminal as vt;
use std::sync::mpsc::{self, Receiver, Sender};
use vt::{
    event::{Event, EventListener},
    grid::Dimensions,
    index::{Column, Line, Point},
    term::{Config, Osc52, Term},
    vte::ansi::Processor,
};

#[derive(Clone, Copy)]
pub struct Size(pub usize, pub usize);
impl Dimensions for Size {
    fn columns(&self) -> usize {
        self.0
    }
    fn screen_lines(&self) -> usize {
        self.1
    }
    fn total_lines(&self) -> usize {
        self.1
    }
}
pub use pilune_core::term::State;
pub struct Events(Sender<Event>);
impl EventListener for Events {
    fn send_event(&self, e: Event) {
        let _ = self.0.send(e);
    }
}
pub struct Screen {
    pub term: Term<Events>,
    pub title: String,
    pub state: Option<State>,
    pub closed: bool,
    pub clipboard: Option<String>,
    pub win32: bool,
    pub(super) parser: Processor,
    events: Receiver<Event>,
    seq: Vec<u8>,
    overflow: bool,
}
impl Screen {
    pub fn new(size: Size) -> Self {
        let (tx, events) = mpsc::channel();
        let config = Config {
            kitty_keyboard: true,
            osc52: Osc52::OnlyCopy,
            scrolling_history: 10000,
            ..Default::default()
        };
        Self {
            term: Term::new(config, &size, Events(tx)),
            title: String::new(),
            state: None,
            closed: false,
            clipboard: None,
            win32: false,
            parser: Processor::default(),
            events,
            seq: Vec::new(),
            overflow: false,
        }
    }
    pub fn line(&self, y: i32) -> String {
        self.term.bounds_to_string(
            Point::new(Line(y), Column(0)),
            Point::new(Line(y), self.term.last_column()),
        )
    }
    fn events(&mut self, replies: &mut String) {
        for e in self.events.try_iter() {
            match e {
                Event::Title(t) => {
                    self.title = t
                        .chars()
                        .filter(|c| {
                            !c.is_control()
                                && !matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
                        })
                        .take(64)
                        .collect()
                }
                Event::ResetTitle => self.title.clear(),
                Event::ClipboardStore(_, s) => self.clipboard = Some(s),
                Event::PtyWrite(s) => replies.push_str(&s),
                Event::Bell => self.state = Some(State::Wait),
                _ => {}
            }
        }
    }
    fn dispatch(&mut self, replies: &mut String) {
        let seq = &self.seq;
        if let Some(osc) = seq.strip_prefix(b"\x1b]") {
            let mut parts = osc.split(|&b| matches!(b, b';' | 7 | 27));
            let code = parts.next().unwrap_or_default();
            let sub = parts.next();
            self.state = match (code, sub) {
                (b"9", Some(b"4")) => match parts.next() {
                    Some(b"0") => Some(State::Done),
                    Some(b"2" | b"4") => Some(State::Wait),
                    Some(b"1" | b"3") => Some(State::Busy),
                    _ => self.state,
                },
                (b"9" | b"777" | b"99" | b"7501", _) => Some(State::Wait),
                (b"133", Some(b"C")) => Some(State::Busy),
                (b"133", Some(b"D" | b"A")) => Some(State::Done),
                _ => self.state,
            };
        } else if seq == b"\x1b[?9001h" || seq == b"\x1b[?9001l" {
            self.win32 = seq.ends_with(b"h");
        }
        self.parser.advance(&mut self.term, seq);
        self.events(replies);
    }
    // Chỉ chuyển chuỗi đầy đủ cho VTE, bỏ cả phần đuôi khi vượt hạn mức.
    pub fn feed(&mut self, mut data: &[u8]) -> String {
        let mut replies = String::new();
        while !data.is_empty() {
            if self.seq.is_empty() {
                let n = data.iter().position(|&b| b == 27).unwrap_or(data.len());
                self.parser.advance(&mut self.term, &data[..n]);
                self.events(&mut replies);
                if n == data.len() {
                    break;
                }
                self.seq.push(27);
                data = &data[n + 1..];
                continue;
            }
            let b = data[0];
            data = &data[1..];
            if matches!(b, 24 | 26) {
                self.seq.clear();
                self.overflow = false;
                continue;
            }
            let prev = *self.seq.last().unwrap();
            if b == 27 && !matches!(self.seq.get(1), Some(b']' | b'P' | b'_' | b'^' | b'X')) {
                self.seq.truncate(1);
                self.overflow = false;
                continue;
            }
            if self.seq.len() >= 65536 {
                self.overflow = true;
                *self.seq.last_mut().unwrap() = b;
            } else {
                self.seq.push(b)
            }
            let end = match self.seq[1] {
                b']' | b'P' | b'_' | b'^' | b'X' => {
                    (prev == 27 && b == b'\\') || (self.seq[1] == b']' && b == 7)
                }
                b'[' => self.seq.len() > 2 && (64..=126).contains(&b),
                _ => b >= 48,
            };
            if end {
                if !self.overflow {
                    self.dispatch(&mut replies)
                }
                self.seq.clear();
                self.overflow = false;
            }
        }
        replies
    }
}
