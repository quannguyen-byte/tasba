//! Trạng thái phiên khi không dùng T3 Code.
mod config;
pub(crate) mod pipe;
#[cfg(test)]
mod tests;

use pilune_core::t;
use crate::{
    repos::find_in_path,
    worker::{PollHandle, Worker},
};
use pilune_core::{
    data::{Agent, AgentState, Hooked, Tool, Unix},
    msg::{Emit, Event},
};
use serde::{Deserialize, Serialize};
use std::{
    env,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const TOOLS: [(Tool, &str, &str); 2] = [
    (Tool::Claude, "claude", "Claude"),
    (Tool::Codex, "codex", "Codex"),
];
const EVENTS: [&str; 6] = [
    "UserPromptSubmit",
    "PermissionRequest",
    "PostToolUse",
    "Stop",
    "SubagentStart",
    "SubagentStop",
];

#[derive(Deserialize)]
struct Input {
    hook_event_name: String,
    session_id: String,
    cwd: String,
    agent_id: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Message {
    tool: String,
    event: String,
    id: String,
    project: String,
    child: bool,
}

fn message(tool: &str, bytes: &[u8]) -> Option<Vec<u8>> {
    let input: Input = serde_json::from_slice(bytes).ok()?;
    let event = input.hook_event_name;
    if !EVENTS.contains(&event.as_str()) {
        return None;
    }
    let child = input.agent_id.is_some();
    if event.starts_with("Subagent") && !child {
        return None;
    }
    let id = input.agent_id.unwrap_or(input.session_id);
    let project = Path::new(&input.cwd).file_name()?.to_str()?.to_owned();
    serde_json::to_vec(&Message {
        tool: tool.into(),
        event,
        id,
        project,
        child,
    })
    .ok()
}

fn agent(bytes: &[u8], now: Unix) -> Option<Agent> {
    let m: Message = serde_json::from_slice(bytes).ok()?;
    let (tool, key, name) = TOOLS.into_iter().find(|t| t.1 == m.tool)?;
    if m.id.is_empty() || m.id.len() > 256 || m.project.contains(['\\', '/']) {
        return None;
    }
    let state = match m.event.as_str() {
        "UserPromptSubmit" | "SubagentStart" | "PostToolUse" => AgentState::Running,
        "Stop" | "SubagentStop" => AgentState::Done,
        "PermissionRequest" => AgentState::WaitingCommand,
        _ => return None,
    };
    Some(Agent {
        id: format!("{key}:{}", m.id),
        title: m.project.clone(),
        project: m.project,
        tool,
        name: name.into(),
        state,
        since: now,
        child: m.child,
    })
}

fn now() -> Unix {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as Unix
}

#[derive(Default)]
struct State {
    hooks: Vec<Hooked>,
    sessions: Vec<(Agent, Unix)>,
    last: Option<Option<Vec<Agent>>>,
}

impl State {
    fn publish(&mut self, emit: &Emit, now: Unix) {
        self.sessions.retain(|(a, seen)| {
            self.hooks.iter().any(|h| h.on && h.tool == a.tool)
                // Đóng cửa sổ lệnh giữa chừng thì không có tin kết thúc, nên phiên im quá lâu phải tự rời đi.
                && now.saturating_sub(*seen) < if a.state == AgentState::WaitingCommand { 4 * 3600 } else { 1800 }
        });
        let next = self
            .hooks
            .iter()
            .any(|h| h.on)
            .then(|| self.sessions.iter().map(|(a, _)| a.clone()).collect());
        if self.last.as_ref() != Some(&next) {
            self.last = Some(next.clone());
            emit(Event::Agents(next));
        }
    }
    fn receive(&mut self, mut a: Agent, emit: &Emit) {
        let time = a.since;
        if let Some((old, seen)) = self.sessions.iter_mut().find(|(old, _)| old.id == a.id) {
            if old.state == a.state {
                a.since = old.since;
            }
            *old = a;
            *seen = time;
        } else {
            self.sessions.push((a, time));
        }
        self.publish(emit, time);
    }
}

pub struct Hooks {
    worker: Worker,
    emit: Emit,
    state: Option<Arc<Mutex<State>>>,
    server: Arc<Mutex<Option<pipe::Server>>>,
    _poll: Option<PollHandle>,
}

impl Hooks {
    pub fn start(worker: &Worker, on: bool, emit: Emit) -> Self {
        let state = on.then(|| Arc::new(Mutex::new(State::default())));
        let poll = state.as_ref().map(|state| {
            let weak = Arc::downgrade(state);
            let emit = emit.clone();
            worker.every(15, move || {
                if let Some(s) = weak.upgrade() {
                    let mut st = s.lock().unwrap();
                    if st.last.is_some() {
                        st.publish(&emit, now());
                    }
                }
            })
        });
        let hooks = Self {
            worker: worker.clone(),
            emit,
            state,
            server: Default::default(),
            _poll: poll,
        };
        if on {
            hooks.refresh(None)
        } else {
            (hooks.emit)(Event::Hooks(vec![]));
        }
        hooks
    }

    pub fn set(&self, tool: Tool, on: bool) {
        self.refresh(Some((tool, on)))
    }

    fn refresh(&self, change: Option<(Tool, bool)>) {
        let Some(state) = &self.state else { return };
        let weak = Arc::downgrade(state);
        let server = Arc::downgrade(&self.server);
        let emit = self.emit.clone();
        self.worker.slow(move || {
            if weak.strong_count() == 0 {
                return;
            }
            let mut hooks = Vec::new();
            let exe = env::current_exe().ok();
            let mut error = false;
            for (tool, key, _) in TOOLS {
                let Some(path) = location(tool) else { continue };
                let desired = change.filter(|c| c.0 == tool).map(|c| c.1);
                if desired.is_none()
                    && !path.parent().is_some_and(Path::is_dir)
                    && find_in_path(key, &["exe", "cmd", "bat", "ps1"]).is_none()
                {
                    continue;
                }
                let on = match exe
                    .as_deref()
                    .and_then(Path::to_str)
                    .map(|x| config::update(&path, key, x, desired))
                {
                    Some(Ok(on)) => on,
                    _ => {
                        error = true;
                        false
                    }
                };
                hooks.push(Hooked { tool, on });
            }
            let (Some(state), Some(server)) = (weak.upgrade(), server.upgrade()) else {
                return;
            };
            let mut listener = server.lock().unwrap();
            if !hooks.iter().any(|h| h.on) {
                *listener = None;
            } else if listener.is_none() {
                let send = emit.clone();
                *listener = pipe::name()
                    .and_then(|name| {
                        pipe::listen(&name, move |bytes| {
                            if let (Some(state), Some(a)) = (weak.upgrade(), agent(bytes, now())) {
                                state.lock().unwrap().receive(a, &send);
                            }
                        })
                    })
                    .ok();
                if listener.is_none() {
                    emit(Event::Say(
                        t!("Không mở được kênh nhận trạng thái agent.", "Cannot open agent status channel").into(),
                    ));
                }
            }
            let mut st = state.lock().unwrap();
            if error {
                emit(Event::Say(
                    t!("Không đọc hoặc ghi được cấu hình hook. Hãy kiểm tra tệp JSON.", "Cannot read or save hooks. Check the JSON file").into(),
                ));
            }
            if st.last.is_none() || st.hooks != hooks || error {
                st.hooks = hooks;
                emit(Event::Hooks(st.hooks.clone()));
            }
            st.publish(&emit, now());
        });
    }
}

fn location(tool: Tool) -> Option<PathBuf> {
    let (var, dir, file) = match tool {
        Tool::Claude => ("CLAUDE_CONFIG_DIR", ".claude", "settings.json"),
        Tool::Codex => ("CODEX_HOME", ".codex", "hooks.json"),
        _ => return None,
    };
    let root = env::var_os(var)
        .map(PathBuf::from)
        .or_else(|| env::home_dir().map(|p| p.join(dir)))?;
    root.is_absolute().then(|| root.join(file))
}

/// Các cặp `(tên công cụ, đường dẫn file cấu hình)` mà Pilune hỗ trợ gắn hook.
pub(crate) fn configured_files() -> Vec<(String, PathBuf)> {
    TOOLS
        .into_iter()
        .filter_map(|(tool, key, _)| location(tool).map(|path| (key.to_owned(), path)))
        .collect()
}

/// Nếu file đã có hook của Pilune thì sửa đường dẫn sang `exe`; chưa bật thì giữ nguyên.
pub(crate) fn relink_file(path: &Path, key: &str, exe: &Path) -> std::io::Result<bool> {
    let exe = exe.to_str().ok_or(std::io::ErrorKind::InvalidInput)?;
    config::update(path, key, exe, None)
}

/// Gỡ hook của Pilune khỏi file cấu hình nếu đang bật.
pub(crate) fn remove_file(path: &Path, key: &str) -> std::io::Result<bool> {
    config::update(path, key, "", Some(false))
}

#[cfg(test)]
pub(crate) fn relink_or_enable_for_test(path: &Path, key: &str, exe: &Path) {
    config::update(path, key, exe.to_str().unwrap(), Some(true)).unwrap();
}

/// Tiến trình --hook luôn thoát thành công, kể cả khi công cụ không đóng stdin.
pub fn relay(tool: &str) -> ExitCode {
    relay_to(tool, pipe::name)
}

fn relay_to(
    tool: &str,
    name: impl FnOnce() -> windows::core::Result<String> + Send + 'static,
) -> ExitCode {
    relay_wait(tool, name, |rx, limit| { let _ = rx.recv_timeout(limit); })
}

fn relay_wait(
    tool: &str,
    name: impl FnOnce() -> windows::core::Result<String> + Send + 'static,
    wait: impl FnOnce(mpsc::Receiver<()>, Duration),
) -> ExitCode {
    if TOOLS.iter().any(|t| t.1 == tool) {
        let tool = tool.to_owned();
        let (tx, rx) = mpsc::channel();
        let _ = thread::Builder::new().name("hook-send".into()).spawn(move || {
            if let Ok(name) = name() {
                pipe::send(&name, &tool, std::io::stdin());
            }
            let _ = tx.send(());
        });
        wait(rx, Duration::from_millis(85));
    }
    ExitCode::SUCCESS
}
