#[cfg(test)]
#[test]
fn sweep_guard() {
    let mut s = State::default();
    assert!(!s.confirm(1));
    assert!(!s.confirm(3002));
    assert!(s.confirm(3003));
    assert!(!s.confirm(3004));
}

use crate::{
    app::App,
    config::{Edit, Value},
    msg::{Action, Effect, Page, Place},
};
use serde::Deserialize;
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub project_days: u32,
    pub ignored: Vec<String>,
    pub toggled: Vec<String>,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            project_days: 30,
            ignored: vec![],
            toggled: vec![],
        }
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Row {
    pub id: String,
    pub name: String,
    pub group: usize,
    pub note: String,
    pub default: bool,
    pub bytes: u64,
    pub files: u64,
    pub kept: u64,
    pub top: Vec<(u64, String)>,
    pub drives: std::collections::BTreeMap<String, u64>,
    pub pending: bool,
}
impl Row {
    pub fn checked(&self, c: &Config) -> bool {
        self.default ^ c.toggled.contains(&self.id)
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Do {
    Scan,
    Admin,
    Stop,
    Toggle(String),
    Group(usize),
    Details(String),
    Clean,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ask {
    Scan(u64, Config, Vec<String>),
    Admin(u64, Vec<String>),
    Clean(u64, Vec<String>, Option<String>),
    Stop,
    Forget,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Batch {
    pub generation: u64,
    pub rows: Vec<Row>,
    pub done: bool,
    pub progress: String,
    pub fraction: u8,
    pub freed: u64,
    pub kept: u64,
    pub error: bool,
    pub bin_changed: bool,
}
#[derive(Default)]
pub struct State {
    pub rows: Vec<Row>,
    pub details: String,
    pub busy: bool,
    pub cleaning: bool,
    pub until: Option<u64>,
    pub expires: Option<u64>,
    pub generation: u64,
    pub progress: String,
    pub fraction: u8,
    pub result: Option<(u64, u64)>,
    pub freed: u64,
    /// Người dùng bấm Dừng lúc đang quét.
    pub halted: bool,
    pub error: bool,
    pub bin_changed: bool,
    visible: bool,
    stale: bool,
    config: Config,
}
impl State {
    fn confirm(&mut self, now: u64) -> bool {
        if self.until.take().is_some_and(|end| now < end) {
            true
        } else {
            self.until = Some(now + 3000);
            false
        }
    }
    pub fn merge(&mut self, b: Batch) {
        if b.generation != self.generation || !self.busy {
            return;
        }
        for r in b.rows {
            self.rows.retain(|x| x.id != r.id);
            if r.pending || r.bytes > 0 {
                self.rows.push(r)
            }
        }
        self.rows
            .sort_by(|a, b| (a.group, &a.id).cmp(&(b.group, &b.id)));
        self.progress = b.progress;
        self.fraction = b.fraction;
        self.freed = b.freed;
        self.error |= b.error;
        self.bin_changed |= b.bin_changed;
        if b.done {
            self.busy = false;
            if self.cleaning {
                self.result = Some((b.freed, b.kept));
                self.rows.clear();
                self.cleaning = false;
            }
        }
    }
}
pub fn open() -> Action {
    Action::Open(Place::Panel(Page::Sweep))
}
impl App {
    pub(crate) fn sweep_after(&mut self, fx: &mut Vec<Effect>) {
        let show = self
            .open
            .as_ref()
            .is_some_and(|o| o.place == Place::Panel(Page::Sweep));
        let s = &mut self.sweep;
        if s.until.is_some_and(|t| t <= self.now) {
            s.until = None
        }
        if !show {
            if s.visible {
                s.visible = false;
                s.until = None;
                s.expires = Some(self.now + 60000);
                s.stale |= s.busy;
                s.busy = false;
                s.cleaning = false;
                s.rows.retain(|r| r.group != 1);
                fx.push(Effect::Sweep(Ask::Stop))
            }
            if s.expires.is_some_and(|t| t <= self.now) {
                *s = State {
                    generation: s.generation,
                    stale: true,
                    ..State::default()
                };
                fx.push(Effect::Sweep(Ask::Forget))
            }
            return;
        }
        s.visible = true;
        if let Some(p) = &self.coding.project {
            let len = s.rows.len();
            s.rows.retain(|r| {
                !r.id
                    .strip_prefix("repo:")
                    .is_some_and(|x| x.eq_ignore_ascii_case(&p.repo.path))
            });
            if s.rows.len() != len {
                s.until = None;
            }
        }
        let c = &self.config.cleanup;
        if s.config.toggled != c.toggled {
            s.until = None;
            s.config.toggled.clone_from(&c.toggled);
        }
        if s.config.ignored != c.ignored
            || s.config.project_days != c.project_days
            || s.generation == 0
            || s.stale
            || s.expires.take().is_some_and(|t| t <= self.now)
        {
            self.sweep_do(Do::Scan, fx)
        }
    }
    pub(crate) fn sweep_do(&mut self, d: Do, fx: &mut Vec<Effect>) {
        let s = &mut self.sweep;
        if !s.visible {
            return;
        }
        let c = &mut self.config.cleanup;
        if d != Do::Clean {
            s.until = None
        }
        let ask = match d {
            Do::Stop => {
                if s.cleaning {
                    s.result = Some((s.freed, 0));
                } else {
                    s.halted = true;
                }
                s.busy = false;
                s.cleaning = false;
                s.rows.clear();
                s.progress.clear();
                Ask::Stop
            }
            Do::Scan => {
                *s = State {
                    visible: true,
                    busy: true,
                    generation: s.generation + 1,
                    config: c.clone(),
                    ..State::default()
                };
                Ask::Scan(
                    s.generation,
                    c.clone(),
                    self.start.repos.iter().map(|r| r.path.clone()).collect(),
                )
            }
            _ if s.busy => return,
            Do::Admin => {
                s.rows.retain(|r| r.group != 1);
                s.result = None;
                s.halted = false;
                s.error = false;
                s.busy = true;
                s.generation += 1;
                Ask::Admin(s.generation, c.ignored.clone())
            }
            Do::Clean => {
                let ids: Vec<_> = s
                    .rows
                    .iter()
                    .filter(|r| r.checked(c) && !r.pending)
                    .map(|r| r.id.clone())
                    .collect();
                if ids.is_empty() || !s.confirm(self.now) {
                    return;
                }
                s.busy = true;
                s.cleaning = true;
                s.freed = 0;
                s.bin_changed = false;
                s.generation += 1;
                Ask::Clean(
                    s.generation,
                    ids,
                    self.coding.project.as_ref().map(|p| p.repo.path.clone()),
                )
            }
            Do::Details(id) => {
                s.details = if s.details == id { String::new() } else { id };
                return;
            }
            Do::Toggle(_) | Do::Group(_) => {
                let rows: Vec<_> = s
                    .rows
                    .iter()
                    .filter(|r| match &d {
                        Do::Toggle(id) => id == &r.id,
                        Do::Group(g) => *g == r.group,
                        _ => false,
                    })
                    .collect();
                let on = rows.iter().any(|r| !r.checked(c));
                for r in rows {
                    c.toggled.retain(|x| x != &r.id);
                    if on != r.default {
                        c.toggled.push(r.id.clone())
                    }
                }
                fx.push(Effect::EditConfig(Edit::Put(
                    "cleanup".into(),
                    "toggled".into(),
                    Value::List(c.toggled.clone()),
                )));
                return;
            }
        };
        fx.push(Effect::Sweep(ask))
    }
}

#[cfg(test)]
#[test]
fn sweep_lifetime() {
    use crate::msg::Msg;
    let mut app = App::new(Default::default(), Default::default());
    let mut fx = vec![];
    app.on(1, Msg::Do(0, open()));
    assert!(app.sweep.busy);
    let r = Row {
        id: "tmp".into(),
        default: true,
        bytes: 20,
        ..Default::default()
    };
    assert!(r.checked(&app.config.cleanup));
    app.sweep.merge(Batch {
        generation: 1,
        rows: vec![r.clone(), r.clone()],
        done: true,
        ..Default::default()
    });
    assert_eq!(app.sweep.rows.len(), 1);
    app.sweep_do(Do::Toggle("tmp".into()), &mut fx);
    assert!(!r.checked(&app.config.cleanup));
    app.sweep_do(Do::Toggle("tmp".into()), &mut fx);
    assert!(app.config.cleanup.toggled.is_empty());
    app.sweep_do(Do::Clean, &mut fx);
    assert!(app.sweep.until.is_some());
    app.open = None;
    app.sweep_after(&mut fx);
    assert!(app.sweep.until.is_none());
    assert!(matches!(fx.last(), Some(Effect::Sweep(Ask::Stop))));
    app.now += 60000;
    app.sweep_after(&mut fx);
    assert!(app.sweep.rows.is_empty());
    app.on(61001, Msg::Do(0, open()));
    app.sweep_do(Do::Stop, &mut fx);
    assert!(!app.sweep.busy && app.sweep.halted);
    // Dừng giữa lúc dọn vẫn báo phần đã lấy lại.
    app.sweep.rows = vec![r];
    app.sweep_do(Do::Clean, &mut fx);
    app.sweep_do(Do::Clean, &mut fx);
    assert!(app.sweep.cleaning);
    let generation = app.sweep.generation;
    app.sweep.merge(Batch {
        generation,
        freed: 7,
        bin_changed: true,
        ..Default::default()
    });
    assert!(app.sweep.bin_changed);
    app.sweep_do(Do::Stop, &mut fx);
    assert_eq!(app.sweep.result, Some((7, 0)));
    app.sweep_do(Do::Scan, &mut fx);
    assert!(!app.sweep.bin_changed);
}
