use crate::{
    data::{Agent, AgentState, Ms},
    msg::Sorted,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Busy,
    Wait,
    Done,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cmd {
    New,
    Admin,
    Answer(u64, bool),
    Close,
    Next,
    Copy,
    Paste,
    Select(u64),
    Sort(u64, Sorted),
    Pin,
    Hide,
    Toggle,
}
pub fn shortcut(vk: u16, ctrl: bool, shift: bool, alt: bool) -> Option<Cmd> {
    // `Shift+Insert` cũng là cách vài bộ gõ tiếng Việt gửi chữ có dấu.
    match (vk, ctrl, shift) {
        (45, false, true) if !alt => return Some(Cmd::Paste),
        (45, true, false) if !alt => return Some(Cmd::Copy),
        _ if !ctrl || alt => return None,
        _ => {}
    }
    Some(match (vk, shift) {
        (65, true) => Cmd::Admin,
        (84, true) => Cmd::New,
        (87, true) => Cmd::Close,
        (67, true) => Cmd::Copy,
        (86, false) => Cmd::Paste,
        (9, false) => Cmd::Next,
        _ => return None,
    })
}
#[derive(Debug, Clone)]
pub enum Question {
    Close,
    Paste(String),
}
#[derive(Debug, Clone)]
pub struct Tab {
    pub id: u64,
    pub dir: String,
    pub title: String,
    pub admin: bool,
    pub shell: &'static str,
    pub state: Option<State>,
    pub seen: Option<Ms>,
    hook: Option<(String, i64, AgentState)>,
}
#[derive(Default, Debug, Clone)]
pub struct Tabs {
    pub list: Vec<Tab>,
    pub active: u64,
    pub question: Option<Question>,
    pub visible: bool,
    pub pinned: bool,
    serial: u64,
    drag: Option<usize>,
}
impl Tabs {
    pub fn add(&mut self, dir: String) -> u64 {
        self.question = None;
        self.serial += 1;
        self.list.push(Tab {
            id: self.serial,
            dir,
            title: String::new(),
            admin: false,
            shell: "PowerShell",
            state: None,
            seen: None,
            hook: None,
        });
        self.visible = true;
        self.active = self.serial;
        self.active
    }
    pub fn get(&mut self, id: u64) -> Option<&mut Tab> {
        self.list.iter_mut().find(|t| t.id == id)
    }
    pub fn show(&mut self, id: u64, now: Ms) {
        if let Some(tab) = self.get(id) {
            if tab.state.is_some() {
                tab.seen.get_or_insert(now);
            }
            self.visible = true;
            if self.active != id {
                self.question = None;
            }
            self.active = id;
        }
    }
    pub fn signal(&mut self, id: u64, state: State, now: Ms) {
        let seen = (self.visible && id == self.active).then_some(now);
        if let Some(t) = self.get(id) {
            t.state = Some(state);
            t.seen = seen
        }
    }
    pub fn agents(&mut self, agents: &[Agent], now: Ms) {
        for a in agents.iter().filter(|a| !a.project.is_empty() && !a.child) {
            let mut hits = self.list.iter().filter(|t| {
                t.dir
                    .trim_end_matches(['\\', '/'])
                    .rsplit(['\\', '/'])
                    .next()
                    .is_some_and(|name| name.eq_ignore_ascii_case(&a.project))
            });
            let Some(t) = hits.next() else { continue };
            if hits.next().is_some()
                || t.hook.as_ref().is_some_and(|(key, time, state)| {
                    *time > a.since || (*time == a.since && key == &a.id && *state == a.state)
                })
            {
                continue;
            }
            let id = t.id;
            self.get(id).unwrap().hook = Some((a.id.clone(), a.since, a.state));
            self.signal(
                id,
                match a.state {
                    AgentState::Running => State::Busy,
                    AgentState::Done => State::Done,
                    _ => State::Wait,
                },
                now,
            );
        }
    }
    pub fn alert(&self) -> Option<u64> {
        self.list
            .iter()
            .find(|t| t.state == Some(State::Wait) && t.seen.is_none())
            .map(|t| t.id)
    }
    pub fn busy(&self) -> bool {
        self.list
            .iter()
            .any(|t| matches!(t.state, Some(State::Busy | State::Wait)))
    }
    pub fn answer(&mut self, id: u64, yes: bool) -> Option<Question> {
        if !self.visible || id != self.active {
            return None;
        }
        self.question.take().filter(|_| yes)
    }
    pub fn hide(&mut self) {
        self.visible = false;
        self.question = None;
    }
    pub fn next(&mut self, now: Ms) {
        if let Some(i) = self.list.iter().position(|t| t.id == self.active) {
            self.show(self.list[(i + 1) % self.list.len()].id, now)
        }
    }
    pub fn close(&mut self, id: u64, now: Ms) {
        let Some(i) = self.list.iter().position(|t| t.id == id) else {
            return;
        };
        if self.active == id {
            self.question = None;
        }
        self.list.remove(i);
        self.drag = None;
        if self.list.is_empty() {
            self.active = 0;
            self.visible = false
        } else if id == self.active {
            self.active = self.list[i.min(self.list.len() - 1)].id;
            if self.visible {
                self.show(self.active, now);
            }
        }
    }
    pub fn sort(&mut self, id: u64, how: Sorted) {
        let Some(i) = self.list.iter().position(|t| t.id == id) else {
            return;
        };
        match how {
            Sorted::Start => self.drag = Some(i),
            Sorted::Near(other, after) if other != id => {
                if let Some(j) = self.list.iter().position(|t| t.id == other) {
                    let t = self.list.remove(i);
                    self.list
                        .insert(j - usize::from(i < j) + usize::from(after), t);
                }
            }
            Sorted::Cancel => {
                if let Some(j) = self.drag.take() {
                    let t = self.list.remove(i);
                    self.list.insert(j, t)
                }
            }
            Sorted::Drop => self.drag = None,
            _ => {}
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unseen_wait_and_completion() {
        let mut tabs = Tabs::default();
        let a = tabs.add("a".into());
        let b = tabs.add("b".into());
        tabs.signal(a, State::Wait, 10);
        assert_eq!(tabs.alert(), Some(a));
        tabs.show(a, 11);
        assert_eq!(tabs.alert(), None);
        tabs.signal(a, State::Done, 12);
        assert_eq!(tabs.list[0].seen, Some(12));
        tabs.sort(a, Sorted::Start);
        tabs.sort(a, Sorted::Near(b, true));
        assert_eq!(tabs.list[0].id, b);
        tabs.sort(a, Sorted::Cancel);
        assert_eq!(tabs.list[0].id, a);
        tabs.next(13);
        assert_eq!(tabs.active, b);
        tabs.close(b, 14);
        assert_eq!(tabs.active, a);
    }
    #[test]
    fn hidden_close_preserves_alert() {
        let mut tabs = Tabs::default();
        let a = tabs.add("a".into());
        let b = tabs.add("b".into());
        tabs.visible = false;
        tabs.signal(a, State::Wait, 1);
        tabs.close(b, 2);
        assert_eq!(tabs.alert(), Some(a));
    }
    #[test]
    fn hook_can_change_twice_in_one_second() {
        let mut tabs = Tabs::default();
        let id = tabs.add(r"C:\demo".into());
        let mut a = Agent {
            id: "a".into(),
            title: String::new(),
            project: "demo".into(),
            tool: crate::data::Tool::Other,
            name: String::new(),
            state: AgentState::Running,
            since: 10,
            child: false,
        };
        tabs.agents(std::slice::from_ref(&a), 0);
        tabs.visible = false;
        a.state = AgentState::WaitingInput;
        tabs.agents(&[a], 1);
        assert_eq!(tabs.alert(), Some(id));
    }
    #[test]
    fn question_lifetime() {
        let mut tabs = Tabs::default();
        let a = tabs.add(String::new());
        let b = tabs.add(String::new());
        tabs.question = Some(Question::Close);
        assert!(tabs.answer(a, true).is_none());
        tabs.show(a, 0);
        assert!(tabs.question.is_none());
        tabs.question = Some(Question::Paste("abc".into()));
        tabs.close(b, 0);
        assert!(matches!(tabs.answer(a, true), Some(Question::Paste(s)) if s == "abc"));
        tabs.question = Some(Question::Close);
        assert!(tabs.answer(a, false).is_none());
        assert!(tabs.question.is_none());
        tabs.question = Some(Question::Close);
        tabs.hide();
        assert!(tabs.question.is_none());
        tabs.show(a, 0);
        tabs.question = Some(Question::Close);
        tabs.close(a, 0);
        assert!(tabs.question.is_none());
    }
    #[test]
    fn keys() {
        assert_eq!(shortcut(65, true, true, false), Some(Cmd::Admin));
        assert_eq!(shortcut(84, true, true, false), Some(Cmd::New));
        assert_eq!(shortcut(84, true, false, false), None);
        assert_eq!(shortcut(13, false, true, false), None);
        assert_eq!(shortcut(9, true, false, false), Some(Cmd::Next));
        assert_eq!(shortcut(45, false, true, false), Some(Cmd::Paste));
        assert_eq!(shortcut(45, false, false, false), None);
    }
}
