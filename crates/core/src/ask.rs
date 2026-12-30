use crate::msg::Effect;
use std::sync::Arc;

pub const CLAUDE_CODE_MODELS: &[&str] = &["fable", "opus", "sonnet", "haiku"];

pub fn valid_cli_model_name(name: &str) -> Result<(), &'static str> {
    let name = name.trim();
    let plain = name.bytes().all(|b| {
        b.is_ascii_alphanumeric()
            || matches!(b, b'.' | b'/' | b'_' | b':' | b'@' | b'[' | b']' | b'-')
    });
    if name.is_empty() || !name.as_bytes()[0].is_ascii_alphanumeric() || name.len() > 100 || !plain {
        return Err(crate::t!("Tên model không hợp lệ.", "The model name is not valid."));
    }
    Ok(())
}

#[test]
fn ask_ai_model_names() {
    for bad in ["-c", "/cmd", "a b", "x&dir", "a|b", "a%PATH%", "a!b", "a^b", "a\nb", "x\"y", &"a".repeat(101)] {
        assert!(valid_cli_model_name(bad).is_err());
    }
    for good in ["opus", "model-5.1", "vendor/model_2"] {
        assert!(valid_cli_model_name(good).is_ok());
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Do {
    Draft(String),
    Send,
    Stop,
    New,
    Link(String),
    Copy(String),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub id: u64,
    pub messages: Vec<(bool, String)>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Update {
    pub id: u64,
    pub text: String,
    pub done: bool,
    pub error: Option<&'static str>,
}
#[derive(Default)]
pub struct Chat {
    pub draft: String,
    pub refill: u32,
    pub busy: bool,
    pub error: Option<&'static str>,
    pub blocks: Vec<Arc<Block>>,
    id: u64,
    history: Vec<(bool, String)>,
    tail: String,
    stable: usize,
}
impl Chat {
    pub fn reset(&mut self, fx: &mut Vec<Effect>) {
        self.act(Do::Stop, fx);
        *self = Self {
            id: self.id,
            refill: self.refill.wrapping_add(1),
            ..Self::default()
        };
    }
    pub fn act(&mut self, a: Do, fx: &mut Vec<Effect>) {
        match a {
            Do::Draft(s) => self.draft = s,
            Do::New => self.reset(fx),
            Do::Stop if self.busy => {
                self.busy = false;
                fx.push(Effect::Chat(None));
            }
            Do::Send if !self.busy && !self.draft.trim().is_empty() => {
                let q = self.draft.trim().to_owned();
                if q.len() > 16384 {
                    self.error = Some(crate::t!("Câu hỏi quá dài, bạn hãy rút gọn lại.", "Please shorten your question"));
                    return;
                }
                self.draft.clear();
                self.refill = self.refill.wrapping_add(1);
                self.error = None;
                self.busy = true;
                self.id += 1;
                self.blocks.push(Arc::new(Block::Question(q.clone())));
                self.stable = self.blocks.len();
                self.tail.clear();
                if self.history.last().is_some_and(|(_, s)| s.is_empty()) {
                    self.history.pop();
                    self.history.pop();
                }
                self.history.push((true, q));
                fx.push(Effect::Chat(Some(Request {
                    id: self.id,
                    messages: self.history.clone(),
                })));
                self.history.push((false, String::new()));
            }
            Do::Link(s) if url(&s) => fx.push(Effect::OpenUrl(s)),
            Do::Copy(s) => fx.push(Effect::Copy(s)),
            _ => {}
        }
    }
    pub fn update(&mut self, u: Update) {
        if !self.busy || self.id != u.id {
            return;
        }
        if let Some((_, s)) = self.history.last_mut() {
            s.push_str(&u.text);
        }
        if !u.text.is_empty() {
            self.tail.push_str(&u.text);
            self.blocks.truncate(self.stable);
            let mut rest = self.tail.as_str();
            while !rest.is_empty() {
                let (b, next, closed) = block(rest);
                if let Some(b) = b {
                    self.blocks.push(Arc::new(b))
                }
                if !closed {
                    break;
                }
                rest = next;
                self.stable = self.blocks.len();
            }
            self.tail.drain(..self.tail.len() - rest.len());
        }
        self.error = u.error;
        self.busy = !u.done;
    }
}

#[derive(Debug)]
pub enum Block {
    Question(String),
    Code(String),
    Table(Vec<String>),
    Line(bool, Vec<Span>),
    Formula(String),
}
#[derive(Debug)]
pub enum Span {
    Plain(String),
    Bold(String),
    Italic(String),
    Code(String),
    Link(String, String),
    Math(String),
}
fn url(s: &str) -> bool {
    ["https://", "http://"].iter().any(|p| {
        s.strip_prefix(p)
            .is_some_and(|t| !t.starts_with('/') && !t.is_empty())
    }) && !s
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
}
fn block(s: &str) -> (Option<Block>, &str, bool) {
    let (line, next, closed) = s
        .split_once('\n')
        .map_or((s, "", false), |(l, n)| (l, n, true));
    let t = line.trim();
    if t.is_empty() {
        return (None, next, closed);
    }
    if t.starts_with("```") || t.starts_with("~~~") {
        let fence = &t[..3];
        if let Some((body, end)) = next
            .strip_prefix(fence)
            .map(|e| ("", e))
            .or_else(|| next.split_once(&format!("\n{fence}")))
        {
            return (Some(Block::Code(body.into())), end, true);
        }
        return (Some(Block::Code(next.into())), "", false);
    }
    for (l, r) in [("$$", "$$"), (r"\[", r"\]")] {
        if let Some(rest) = s.trim_start().strip_prefix(l) {
            if let Some((body, end)) = rest.split_once(r) {
                return (Some(Block::Formula(format!("{l}{body}{r}"))), end, true);
            }
            return (
                Some(Block::Line(false, vec![Span::Plain(s.into())])),
                "",
                false,
            );
        }
    }
    if t.contains('|') && t.trim_matches('|').contains('|') {
        let cells: Vec<_> = t
            .trim_matches('|')
            .split('|')
            .map(|c| c.trim().to_owned())
            .collect();
        if cells.len() <= 8 {
            let rule = cells
                .iter()
                .all(|c| c.contains("---") && c.trim_matches([':', '-']).is_empty());
            return ((!rule).then_some(Block::Table(cells)), next, closed);
        }
    }
    let head = t.trim_start_matches('#');
    let heading = head.len() < t.len() && head.starts_with(' ');
    let list = t.strip_prefix("- ").or_else(|| t.strip_prefix("* "));
    let body = if heading {
        head.trim().into()
    } else if let Some(item) = list {
        format!("• {item}")
    } else {
        t.to_string()
    };
    (Some(Block::Line(heading, markdown(&body))), next, closed)
}
fn markdown(mut s: &str) -> Vec<Span> {
    let mut out = vec![];
    let mut plain = String::new();
    while !s.is_empty() {
        let mut matched = None;
        for (l, r, make) in [
            ("`", "`", Span::Code as fn(String) -> Span),
            ("**", "**", Span::Bold),
            ("__", "__", Span::Bold),
            ("*", "*", Span::Italic),
            ("_", "_", Span::Italic),
            ("$$", "$$", Span::Math),
            ("$", "$", Span::Math),
            (r"\(", r"\)", Span::Math),
            (r"\[", r"\]", Span::Math),
        ] {
            if let Some((v, end)) = s.strip_prefix(l).and_then(|a| a.split_once(r))
                && !v.is_empty()
            {
                matched = Some((
                    make(if matches!(l, "$" | "$$" | r"\(" | r"\[") {
                        format!("{l}{v}{r}")
                    } else {
                        v.into()
                    }),
                    end,
                ));
                break;
            }
        }
        if let Some((name, tail)) = s.strip_prefix('[').and_then(|x| x.split_once("]("))
            && let Some((href, end)) = tail.split_once(')')
            && url(href)
        {
            matched = Some((Span::Link(name.into(), href.into()), end))
        }
        if let Some((span, end)) = matched {
            if !plain.is_empty() {
                out.push(Span::Plain(std::mem::take(&mut plain)))
            }
            out.push(span);
            s = end;
        } else {
            let c = s.chars().next().unwrap();
            plain.push(c);
            s = &s[c.len_utf8()..];
        }
    }
    if !plain.is_empty() {
        out.push(Span::Plain(plain))
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{app::App, msg::*};
    #[test]
    fn off() {
        let mut app = App::new(Default::default(), Default::default());
        assert!(!app.config.chat.enabled);
        for a in [Action::Hot(Hot::Chat), Action::Chat(Do::Send)] {
            let fx = app.on(1, Msg::Do(0, a));
            assert!(app.open.is_none() && !fx.iter().any(|f| matches!(f, Effect::Chat(_))));
        }
    }
    #[test]
    fn ask_ai_close_cancels_and_ignores_late_send() {
        let mut app = App::new(Default::default(), Default::default());
        app.config.chat.enabled = true;
        app.on(1, Msg::Do(0, Action::Hot(Hot::Chat)));
        app.chat.draft = "hello".into();
        app.on(2, Msg::Do(0, Action::Chat(Do::Send)));
        let fx = app.on(3, Msg::Do(0, Action::Hot(Hot::Chat)));
        assert!(app.chat.busy && !fx.contains(&Effect::Chat(None)), "a plain answer keeps going");
        app.on(3, Msg::Do(0, Action::Hot(Hot::Chat)));
        app.config.chat.run_commands = true;
        let fx = app.on(3, Msg::Do(0, Action::Hot(Hot::Chat)));
        assert!(fx.contains(&Effect::Chat(None)));
        app.chat.draft = "late".into();
        app.on(4, Msg::Do(0, Action::Chat(Do::Send)));
        assert!(!app.chat.busy);
    }

    #[test]
    fn ask_ai_long_quoted_prompt_stays_in_history() {
        let prompt = r#""quoted" %PATH% !x! & | $() "#.repeat(500);
        let mut chat = Chat { draft: prompt.clone(), ..Default::default() };
        let mut fx = vec![];
        chat.act(Do::Send, &mut fx);
        assert!(matches!(&fx[..], [Effect::Chat(Some(req))] if req.messages[0].1 == prompt.trim()));
    }

    #[test]
    fn conversation() {
        let mut app = App::new(Default::default(), Default::default());
        app.config.chat.enabled = true;
        app.config.pill.edge = crate::config::PillEdge::Bottom;
        app.config.pill.reserve_space = false;
        app.on(1, Msg::Do(0, Action::StartButton));
        app.on(2, Msg::Do(0, Action::StartType("đạo hàm".into())));
        let i = app.start.found.len() - 1;
        assert!(matches!(app.start.found[i], crate::search::Found::Chat(_)));
        app.on(3, Msg::Do(0, Action::StartRun(i)));
        assert!(matches!(app.open.as_ref().unwrap().place, Place::Chat));
        assert_eq!(app.chat.draft, "đạo hàm");
        app.on(65000, Msg::Event(Event::Wake));
        assert!(!app.pill_tucked(0));
        let mut fx = vec![];
        let c = &mut app.chat;
        c.act(Do::Send, &mut fx);
        let update = |text: &str| Update {
            id: 1,
            text: text.into(),
            done: false,
            error: None,
        };
        c.update(update("đầu\ncu"));
        let saved = c.blocks[1].clone();
        c.update(update("ối"));
        assert!(Arc::ptr_eq(&saved, &c.blocks[1]));
        c.act(Do::Stop, &mut fx);
        c.act(Do::Draft("tiếp".into()), &mut fx);
        c.act(Do::Send, &mut fx);
        c.update(update("cũ"));
        assert!(
            matches!(&fx[..],[Effect::Chat(Some(_)),Effect::Chat(None),Effect::Chat(Some(req))] if req.messages.len()==3 && req.messages[1].1=="đầu\ncuối")
        );
        assert_eq!(c.blocks.len(), 4);
        let fx = app.on(66000, Msg::Event(Event::Config(Box::default())));
        assert!(fx.contains(&Effect::Chat(None)));
        assert!(app.open.is_none() && app.chat.blocks.is_empty());
    }
    #[test]
    fn broken() {
        for raw in [
            "**chưa",
            "[x](file:///x)",
            "[x](javascript:alert)",
            "$ệ",
            "~~~",
            "[🐈](https://",
            "```rs\nạ",
        ] {
            assert!(!markdown(raw).is_empty());
        }
        assert!(!url("file:///C:/x") && url("https://example.org"));
    }
}
