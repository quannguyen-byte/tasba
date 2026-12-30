//! Dự án: các repo dùng gần nhất, trạng thái git, và mở bằng công cụ.

use pilune_core::t;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::io::{self, Read};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, Weak, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use pilune_core::data::{Change, Project, Repo, Unix};
use pilune_core::msg::{Emit, Event, RepoIn};
use rusqlite::{Connection, OpenFlags, types::ValueRef};
use windows::Win32::Foundation::{ERROR_SUCCESS, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Storage::FileSystem::{
    FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
    FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification,
    GetDriveTypeW,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegGetValueW,
};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::{
    BELOW_NORMAL_PRIORITY_CLASS, CREATE_NO_WINDOW, CREATE_SUSPENDED, CreateEventW, INFINITE,
    SetEvent, WaitForMultipleObjects,
};
use windows::Win32::System::WindowsProgramming::DRIVE_REMOTE;
use windows::core::{HSTRING, PCWSTR};

use crate::worker::{PollHandle, Worker};

const MAX_REPOS: usize = 40;
const STATUS_LIMIT: usize = 8;
/// Số worktree được xét khi tìm dự án đang làm. Một repo có thể có vài chục worktree bỏ đó.
const WORKTREE_LIMIT: usize = 4;
// Thử tích hợp chạy nhiều git thật cùng lúc. Bài kiểm tra quá hạn truyền riêng 250 ms.
pub(crate) const fn git_timeout(seconds: u64) -> Duration {
    Duration::from_secs(if cfg!(test) && seconds < 30 { 30 } else { seconds })
}
const GIT_TIMEOUT: Duration = git_timeout(3);
const PROJECT_TIMEOUT: Duration = git_timeout(5);
const MIN_REFRESH_GAP: Duration = Duration::from_secs(5);
const MAX_OUTPUT_BYTES: u64 = 8 * 1024 * 1024;
const MAX_STDERR_BYTES: u64 = 64 * 1024;
const CANCEL_POLL_MS: u64 = 20;
const MAX_CHANGES: usize = 6;
const MAX_UNTRACKED_BYTES: u64 = 1024 * 1024;
const WATCH_DEBOUNCE_MS: u32 = 2_000;
/// 30 giây theo nhịp 2 giây chung.
const PROJECT_POLL_TICKS: u32 = 15;
/// Đếm lại commit mỗi 5 phút, và khi dự án đang làm vừa đổi, cách nhau ít nhất 20 giây.
const COMMIT_POLL_TICKS: u32 = 150;
const COMMIT_GAP: Duration = Duration::from_secs(120);
/// Giữa hai lượt so hết mọi dự án, chỉ đọc dự án đang làm và dự án vừa có thay đổi trong `.git`.
const FULL_SCAN_GAP: Duration = Duration::from_secs(300);
/// Bằng số ngày của lưới 27 tuần trong thẻ GitHub.
const COMMIT_DAYS: usize = 27 * 7;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReadReason {
    Watch,
    Look,
}

struct State {
    folders: Vec<String>,
    emit: Emit,
    last: Option<Instant>,
    running: bool,
    repos: Vec<Repo>,
    active_path: Option<String>,
    /// Lần gần nhất đã so hết mọi dự án để chọn dự án đang làm.
    scanned: Option<SystemTime>,
    look_project: bool,
    look_changes: bool,
    project_running: bool,
    project_pending: Option<ReadReason>,
    /// `None` là chưa gửi lần nào.
    last_project: Option<Option<Project>>,
    poll: Option<PollHandle>,
    watcher: Option<GitWatcher>,
    commits: Commits,
}

/// Đếm commit của người dùng cho cụm GitHub. Tắt thì không chạy `git log`.
#[derive(Default)]
struct Commits {
    poll: Option<PollHandle>,
    running: bool,
    last: Option<Instant>,
    sent: Option<pilune_core::data::LocalCommits>,
}

pub struct Repos {
    worker: Worker,
    state: Arc<Mutex<State>>,
}

impl Drop for Repos {
    fn drop(&mut self) {
        let (poll, commits, watcher) = {
            let mut st = self.state.lock().unwrap();
            (st.poll.take(), st.commits.poll.take(), st.watcher.take())
        };
        drop((poll, commits));
        drop(watcher);
    }
}

impl Repos {
    /// `folders` là các thư mục chứa dự án trong cấu hình. Trống thì tìm từ lịch sử của VS Code và T3 Code.
    pub fn start(worker: &Worker, folders: Vec<String>, emit: Emit) -> Self {
        let this = Self {
            worker: worker.clone(),
            state: Arc::new(Mutex::new(State {
                folders,
                emit,
                last: None,
                running: false,
                repos: Vec::new(),
                active_path: None,
                scanned: None,
                look_project: false,
                look_changes: false,
                project_running: false,
                project_pending: None,
                last_project: None,
                poll: None,
                watcher: None,
                commits: Commits::default(),
            })),
        };
        this.refresh();
        this
    }

    /// Có cần đếm commit mỗi ngày không: chỉ khi GitHub đang bật.
    pub fn count_commits(&self, on: bool) {
        let old = self.state.lock().unwrap().commits.poll.take();
        drop(old);
        if on {
            let weak = Arc::downgrade(&self.state);
            let poll = self.worker.every(COMMIT_POLL_TICKS, move || trigger_commits(&weak));
            self.state.lock().unwrap().commits.poll = Some(poll);
        }
    }

    /// Nơi nào đang hiện dự án: `project` thì giữ `Event::Project` luôn mới, `changes` thì kèm danh sách file.
    pub fn look(&self, project: bool, changes: bool) {
        let (trigger_now, old_poll) = {
            let mut st = self.state.lock().unwrap();
            let was_open = st.look_project || st.look_changes;
            let need_changes = changes && !st.look_changes;
            st.look_project = project;
            st.look_changes = changes;
            let now_open = project || changes;
            if !now_open {
                (false, st.poll.take())
            } else if !was_open {
                let weak = Arc::downgrade(&self.state);
                st.poll = Some(self.worker.every(PROJECT_POLL_TICKS, move || {
                    trigger_project_read(&weak, ReadReason::Look);
                }));
                (false, None)
            } else {
                (need_changes, None)
            }
        };
        drop(old_poll);
        if trigger_now {
            trigger_project_read(&Arc::downgrade(&self.state), ReadReason::Look);
        }
    }

    /// Đọc lại ở luồng nền, gửi `Event::Repos` và cập nhật dự án đang làm.
    pub fn refresh(&self) {
        self.refresh_at(Instant::now());
    }

    fn refresh_at(&self, now: Instant) {
        let folders = {
            let mut st = self.state.lock().unwrap();
            if st.running || st.last.is_some_and(|t| now.saturating_duration_since(t) < MIN_REFRESH_GAP) {
                return;
            }
            st.running = true;
            st.last = Some(now);
            st.folders.clone()
        };

        let weak = Arc::downgrade(&self.state);
        self.worker.slow(move || {
            if weak.strong_count() == 0 {
                return;
            }
            let cancel = || weak.strong_count() == 0;
            let (repos, worktrees, active) = load_repos(&folders, &cancel);
            let Some(arc) = weak.upgrade() else {
                return;
            };
            let has_repos = !repos.is_empty();
            let (emit, open) = {
                let mut st = arc.lock().unwrap();
                st.running = false;
                st.last = Some(Instant::now());
                st.repos = [worktrees, repos.clone()].concat();
                (st.emit.clone(), st.look_project || st.look_changes)
            };
            emit(Event::Repos(repos));
            trigger_commits(&weak);
            if has_repos && open {
                // Đang có thẻ mở: để luồng đọc của thẻ làm, không ghi đè danh sách file nó vừa đọc.
                trigger_project_read(&weak, ReadReason::Look);
            } else if has_repos && active.is_none() {
                // Có repo mà không đọc được cái nào: máy đang bận, `git` quá hạn. Đọc lại một lần với hạn dài hơn.
                trigger_project_read(&weak, ReadReason::Watch);
            } else {
                apply_project_result(&weak, active.map(|repo| Project { repo, changes: Vec::new() }), false);
            }
        });
    }
}

fn trigger_project_read(weak: &Weak<Mutex<State>>, reason: ReadReason) {
    let Some(arc) = weak.upgrade() else { return };
    {
        let mut st = arc.lock().unwrap();
        if st.repos.is_empty() {
            return;
        }
        if st.project_running {
            if st.project_pending != Some(ReadReason::Look) {
                st.project_pending = Some(reason);
            }
            return;
        }
        st.project_running = true;
    }

    let weak = Arc::downgrade(&arc);
    let spawned = thread::Builder::new().name("git".into()).spawn(move || {
        let mut reason = reason;
        loop {
            let Some(arc) = weak.upgrade() else { return };
            let next_work = {
                let st = arc.lock().unwrap();
                if reason == ReadReason::Look && !st.look_project && !st.look_changes {
                    None
                } else {
                    Some((st.repos.clone(), st.active_path.clone()))
                }
            };
            if let Some((repos, active_path)) = next_work {
                let cancel = || weak.strong_count() == 0;
                let project = run_project_read(&arc, &repos, active_path.as_deref(), reason, &cancel);
                apply_project_result(&weak, project, reason == ReadReason::Look);
            }

            let Some(arc) = weak.upgrade() else { return };
            let mut st = arc.lock().unwrap();
            match st.project_pending.take() {
                Some(next) => reason = next,
                None => {
                    st.project_running = false;
                    return;
                }
            }
        }
    });
    if spawned.is_err() {
        arc.lock().unwrap().project_running = false;
    }
}

fn run_project_read(
    arc: &Arc<Mutex<State>>,
    repos: &[Repo],
    active_path: Option<&str>,
    reason: ReadReason,
    cancel: &dyn Fn() -> bool,
) -> Option<Project> {
    let git = find_in_path("git", &["exe"])?;
    let (repo, parsed) = match reason {
        ReadReason::Watch => {
            if let Some(path) = active_path
                && let Some(found) = read_repo_parsed(&git, Path::new(path), PROJECT_TIMEOUT, Some(cancel))
            {
                found
            } else {
                pick_active_parsed(&git, repos, Some(cancel))?
            }
        }
        ReadReason::Look => {
            let now = SystemTime::now();
            let last = arc.lock().unwrap().scanned.filter(|t| now.duration_since(*t).is_ok_and(|d| d < FULL_SCAN_GAP));
            let quick = active_path.zip(last).and_then(|(path, last)| {
                pick_active_parsed(&git, &worth_reading(repos, path, last), Some(cancel))
            });
            match quick {
                Some(found) => found,
                None => {
                    let found = pick_active_parsed(&git, repos, Some(cancel))?;
                    arc.lock().unwrap().scanned = Some(now);
                    found
                }
            }
        }
    };
    let want_changes = arc.lock().unwrap().look_changes;
    let changes = if want_changes {
        read_changes_for(&git, Path::new(&repo.path), &parsed, PROJECT_TIMEOUT, Some(cancel))
    } else {
        Vec::new()
    };
    Some(Project { repo, changes })
}

fn apply_project_result(weak: &Weak<Mutex<State>>, mut project: Option<Project>, only_if_open: bool) {
    if let Some(p) = &mut project
        && let Some(name) = main_repo_name(Path::new(&p.repo.path))
    {
        p.repo.name = name;
    }
    let Some(arc) = weak.upgrade() else { return };
    let desired_path = project.as_ref().map(|p| p.repo.path.clone());
    let desired_watch = project.as_ref().and_then(|p| {
        let repo_path = Path::new(&p.repo.path);
        let gd = git_dir_of(repo_path)?;
        (!is_remote_or_wsl(repo_path) && !is_remote_or_wsl(&gd)).then_some(gd)
    });

    let (emit_event, old_watcher, need_watch) = {
        let mut st = arc.lock().unwrap();
        if only_if_open && !st.look_project && !st.look_changes {
            return;
        }
        st.active_path = desired_path.clone();
        let watch_changed = st.watcher.as_ref().map(|w| &w.dir) != desired_watch.as_ref();
        let old_watcher = if watch_changed { st.watcher.take() } else { None };
        let need_watch = if watch_changed { desired_watch } else { None };
        let emit_event = if st.last_project.as_ref() != Some(&project) {
            st.last_project = Some(project.clone());
            Some((st.emit.clone(), project))
        } else {
            None
        };
        (emit_event, old_watcher, need_watch)
    };

    // Dừng watcher cũ ngoài khoá để tránh khoá chéo khi join luồng.
    drop(old_watcher);
    if let Some(dir) = need_watch {
        let weak_watch = weak.clone();
        if let Some(watcher) = GitWatcher::start(&dir, WATCH_DEBOUNCE_MS, move || {
            trigger_project_read(&weak_watch, ReadReason::Watch);
        }) {
            let extra = {
                let mut st = arc.lock().unwrap();
                if st.active_path == desired_path {
                    st.watcher.replace(watcher)
                } else {
                    Some(watcher)
                }
            };
            drop(extra);
        }
    }
    if let Some((emit, project)) = emit_event {
        emit(Event::Project(project));
        trigger_commits(weak);
    }
}

fn trigger_commits(weak: &Weak<Mutex<State>>) {
    let Some(arc) = weak.upgrade() else { return };
    let repos: Vec<PathBuf> = {
        let mut st = arc.lock().unwrap();
        let c = &st.commits;
        if c.poll.is_none() || c.running || st.repos.is_empty() || c.last.is_some_and(|t| t.elapsed() < COMMIT_GAP) {
            return;
        }
        st.commits.running = true;
        st.repos.iter().map(|r| PathBuf::from(&r.path)).collect()
    };
    let weak = Arc::downgrade(&arc);
    let spawned = thread::Builder::new().name("count-commits".into()).spawn(move || {
        let cancel = || weak.strong_count() == 0;
        let days = find_in_path("git", &["exe"]).map(|git| commit_days(&git, &repos, &cancel));
        let Some(arc) = weak.upgrade() else { return };
        let mut st = arc.lock().unwrap();
        st.commits.running = false;
        st.commits.last = Some(Instant::now());
        if let Some(days) = days.filter(|d| st.commits.sent.as_ref() != Some(d)) {
            st.commits.sent = Some(days.clone());
            let emit = st.emit.clone();
            drop(st);
            emit(Event::Commits(days));
        }
    });
    if spawned.is_err() {
        arc.lock().unwrap().commits.running = false;
    }
}

/// Commit của người dùng theo ngày trên máy này, ở mọi nhánh, không tính commit gộp. Phần tử cuối là hôm nay.
fn commit_days(git: &Path, repos: &[PathBuf], cancel: &dyn Fn() -> bool) -> pilune_core::data::LocalCommits {
    // SAFETY: hàm chỉ trả giờ hiện tại, không nhận con trỏ.
    let t = unsafe { GetLocalTime() };
    let number = |y, m, d| pilune_core::widget::time::day_number(y, m, d);
    let today = number(i32::from(t.wYear), t.wMonth as u8, t.wDay as u8);
    let mut stats = pilune_core::data::LocalCommits {
        days: vec![0; COMMIT_DAYS], last_day: Some(today), ..Default::default()
    };
    // Các worktree của một kho dùng chung lịch sử: mỗi kho chỉ đếm một lần, mỗi commit cũng vậy.
    let (mut stores, mut seen) = (HashSet::new(), HashSet::new());
    for repo in repos {
        if cancel() {
            break;
        }
        let Some(dir) = git_dir_of(repo) else { continue };
        let store = match dir.parent() {
            Some(p) if p.file_name().is_some_and(|n| n == "worktrees") => p.parent().unwrap_or(p).to_path_buf(),
            _ => dir,
        };
        if !stores.insert(store.to_string_lossy().replace('/', "\\").to_lowercase()) {
            continue;
        }
        let read = |args: &[&str]| run_hidden_output(git, args, Some(repo), &[], PROJECT_TIMEOUT, Some(cancel));
        let Some(mail) = read(&["config", "user.email"]).filter(|o| o.code == Some(0)) else { continue };
        let mail = String::from_utf8_lossy(&mail.stdout).trim().to_string();
        if mail.is_empty() {
            continue;
        }
        let (since, author) = (format!("--since={COMMIT_DAYS} days ago"), format!("--author=<{mail}>"));
        let Some(log) = read(&[
            "log", "--branches", "--remotes", "--no-merges", "--fixed-strings", &since, &author,
            "--date=format-local:%Y %m %d", "--format=%H %ad",
        ]) else {
            continue;
        };
        let mut counts = [0_u32; COMMIT_DAYS];
        for line in String::from_utf8_lossy(&log.stdout).lines() {
            let mut p = line.split(' ');
            let (Some(id), Some(y), Some(m), Some(d)) = (p.next(), p.next(), p.next(), p.next()) else { continue };
            let (Ok(y), Ok(m), Ok(d)) = (y.parse(), m.parse(), d.parse()) else { continue };
            let back = today - number(y, m, d);
            if (0..COMMIT_DAYS as i64).contains(&back) && seen.insert(id.to_string()) {
                stats.days[COMMIT_DAYS - 1 - back as usize] += 1;
                counts[back as usize] += 1;
            }
        }
        let Some(name) = store.parent().and_then(Path::file_name) else { continue };
        for (back, n) in counts.into_iter().enumerate().filter(|(_, n)| *n != 0) {
            let top = stats.top.entry(today - back as i64).or_default();
            top.push((name.to_string_lossy().into_owned(), n));
            top.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            top.truncate(2);
        }
    }
    stats
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct OpenPlan {
    exe: PathBuf,
    args: Vec<String>,
    cwd: Option<PathBuf>,
    hide_window: bool,
}

/// `t3`: T3 Code đang bật, nên `RepoIn::Default` mở T3 Code.
pub fn open(path: &str, how: RepoIn, t3: bool) -> io::Result<()> {
    let plan = resolve_open_plan(path, how, t3)?;
    let mut cmd = Command::new(&plan.exe);
    cmd.args(&plan.args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(cwd) = &plan.cwd {
        cmd.current_dir(cwd);
    }
    if plan.hide_window {
        cmd.creation_flags(CREATE_NO_WINDOW.0);
    }
    cmd.spawn().map(|_| ())
}

fn resolve_open_plan(path: &str, how: RepoIn, t3: bool) -> io::Result<OpenPlan> {
    if path.is_empty() || !Path::new(path).is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            t!("thư mục dự án không tồn tại", "Project folder missing"),
        ));
    }
    match how {
        RepoIn::Default if t3 => {
            if let Some(exe) = find_t3() {
                return Ok(OpenPlan {
                    exe,
                    args: vec!["app".into(), path.into()],
                    cwd: None,
                    hide_window: true,
                });
            }
            resolve_code_plan(path)
        }
        RepoIn::Default | RepoIn::Code => resolve_code_plan(path),
        RepoIn::Terminal => resolve_terminal_plan(path),
    }
}

fn resolve_code_plan(path: &str) -> io::Result<OpenPlan> {
    let exe = find_code().ok_or_else(|| {
        io::Error::new(io::ErrorKind::NotFound, t!("không tìm thấy VS Code trên máy", "VS Code not found"))
    })?;
    Ok(OpenPlan {
        exe,
        args: vec![path.into()],
        cwd: None,
        hide_window: true,
    })
}

fn resolve_terminal_plan(path: &str) -> io::Result<OpenPlan> {
    if let Some(wt) = find_wt() {
        return Ok(OpenPlan {
            exe: wt,
            args: vec!["-d".into(), path.into()],
            cwd: None,
            hide_window: true,
        });
    }
    let ps = find_powershell().ok_or_else(|| {
        io::Error::new(io::ErrorKind::NotFound, t!("không tìm thấy PowerShell trên máy", "PowerShell not found"))
    })?;
    Ok(OpenPlan {
        exe: ps,
        args: vec!["-NoExit".into()],
        cwd: Some(PathBuf::from(path)),
        // PowerShell là cửa sổ terminal cần mở ra cho người dùng.
        hide_window: false,
    })
}

pub(crate) fn find_t3() -> Option<PathBuf> {
    if let Some(path) = env::home_dir().map(|h| h.join(".t3/bin/t3.cmd"))
        && file_exists(&path)
    {
        return Some(path);
    }
    find_in_path("t3", &["exe", "cmd"])
}

fn find_code() -> Option<PathBuf> {
    // Ưu tiên đăng ký App Paths của Windows trước (mở thẳng Code.exe, không bật cửa sổ đen).
    if let Some(exe) = app_path_from_registry("Code.exe") {
        return Some(exe);
    }
    let found = find_in_path("code", &["exe", "cmd"])?;
    // Nếu PATH trỏ vào `bin\code.cmd`, thử lấy `..\Code.exe` cùng gói để tránh qua cmd.exe.
    if found
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd"))
        && let Some(gui) = found.parent().and_then(Path::parent).map(|p| p.join("Code.exe"))
        && file_exists(&gui)
    {
        return Some(gui);
    }
    Some(found)
}

fn find_wt() -> Option<PathBuf> {
    if let Some(exe) = app_path_from_registry("wt.exe") {
        return Some(exe);
    }
    if let Some(local) = env::var_os("LOCALAPPDATA") {
        let alias = PathBuf::from(local).join("Microsoft/WindowsApps/wt.exe");
        if file_exists(&alias) {
            return Some(alias);
        }
    }
    find_in_path("wt", &["exe"])
}

pub(crate) fn find_powershell() -> Option<PathBuf> {
    if let Some(pwsh) = find_in_path("pwsh", &["exe"]) {
        return Some(pwsh);
    }
    if let Some(ps) = find_in_path("powershell", &["exe"]) {
        return Some(ps);
    }
    let root = env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let fallback = root.join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    file_exists(&fallback).then_some(fallback)
}

fn app_path_from_registry(app_exe: &str) -> Option<PathBuf> {
    let subkey = format!(r"Software\Microsoft\Windows\CurrentVersion\App Paths\{app_exe}");
    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        if let Some(val) = read_reg_string(root, &subkey) {
            let trimmed = val.trim().trim_matches('"');
            if !trimmed.is_empty() {
                let path = PathBuf::from(trimmed);
                if file_exists(&path) {
                    return Some(path);
                }
            }
        }
    }
    None
}

fn read_reg_string(root: HKEY, subkey: &str) -> Option<String> {
    let subkey_w = HSTRING::from(subkey);
    let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ;
    let mut size = 0u32;
    // SAFETY: Đọc kích thước chuỗi đăng ký chỉ đọc; subkey_w sống hết lời gọi.
    let err = unsafe { RegGetValueW(root, &subkey_w, PCWSTR::null(), flags, None, None, Some(&mut size)) };
    if err != ERROR_SUCCESS || size < 2 {
        return None;
    }
    let mut buf = vec![0u16; (size as usize).div_ceil(2)];
    // SAFETY: buf đủ lớn để chứa đúng `size` byte dữ liệu UTF-16 từ RegGetValueW.
    let err = unsafe {
        RegGetValueW(
            root,
            &subkey_w,
            PCWSTR::null(),
            flags,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if err != ERROR_SUCCESS {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..end]))
}

pub(crate) fn file_exists(path: &Path) -> bool {
    // App Execution Alias (như wt.exe) có thể cần symlink_metadata.
    fs::metadata(path)
        .map(|m| m.is_file())
        .unwrap_or_else(|_| fs::symlink_metadata(path).is_ok_and(|m| !m.is_dir()))
}

pub(crate) fn find_in_path(name: &str, exts: &[&str]) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var).filter(|d| d.is_absolute()) {
        for ext in exts {
            let candidate = dir.join(format!("{name}.{ext}"));
            if file_exists(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

// ---- Tìm repo và trạng thái git ----

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct GitStatus {
    branch: String,
    dirty: u32,
    ahead: u32,
}

fn load_repos(
    folders: &[String],
    cancelled: &dyn Fn() -> bool,
) -> (Vec<Repo>, Vec<Repo>, Option<Repo>) {
    let mut candidates: Vec<(PathBuf, Unix)> = Vec::new();
    if folders.is_empty() {
        if let Some(vscdb) = vscode_db_path() {
            for p in read_vscode_history(&vscdb) {
                candidates.push((p, 0));
            }
        }
        if let Some(t3db) = t3_db_path() {
            candidates.extend(read_t3_projects(&t3db));
        }
    } else {
        let roots: Vec<PathBuf> = folders.iter().filter_map(|s| expand_folder(s)).collect();
        for p in scan_folders(&roots) {
            candidates.push((p, 0));
        }
    }

    // Lọc trùng theo đường dẫn gốc (giữ riêng từng worktree), tính thời điểm dùng gần nhất.
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut repos: Vec<Repo> = Vec::new();
    for (dir, hint_ts) in candidates {
        if !is_git_repo(&dir) {
            continue;
        }
        let clean = normalize_repo_path(&dir);
        let key = clean.to_lowercase();
        if let Some(&idx) = seen.get(&key) {
            repos[idx].used = repos[idx].used.max(hint_ts);
            continue;
        }
        let Some(name) = Path::new(&clean)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
        else {
            continue;
        };
        let used = repo_used_time(Path::new(&clean)).max(hint_ts);
        seen.insert(key, repos.len());
        repos.push(Repo {
            path: clean,
            name,
            branch: String::new(),
            dirty: 0,
            ahead: 0,
            used,
        });
    }

    repos.sort_by_key(|a| std::cmp::Reverse(a.used));
    repos.truncate(MAX_REPOS);

    // Agent hay làm trong worktree riêng, mà worktree không nằm trong danh sách dự án của công cụ nào.
    let mut worktrees: Vec<Repo> = vec![];
    for dir in repos.iter().flat_map(|r| linked_worktrees(Path::new(&r.path))) {
        let path = normalize_repo_path(&dir);
        if !seen.contains_key(&path.to_lowercase()) {
            let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            worktrees.push(Repo { used: repo_used_time(&dir), path, name, branch: String::new(), dirty: 0, ahead: 0 });
        }
    }
    worktrees.sort_by_key(|r| Reverse(r.used));
    worktrees.truncate(WORKTREE_LIMIT);

    let mut best: Option<(SystemTime, Repo)> = None;
    if let Some(git) = find_in_path("git", &["exe"]) {
        for repo in worktrees.iter_mut().chain(repos.iter_mut().take(STATUS_LIMIT)) {
            if cancelled() {
                break;
            }
            let path = Path::new(&repo.path);
            if let Some(parsed) = read_git_status_z(&git, path, GIT_TIMEOUT, Some(cancelled)) {
                repo.branch = parsed.status.branch.clone();
                repo.dirty = parsed.status.dirty;
                repo.ahead = parsed.status.ahead;
                let active_at = repo_active_time(path, &parsed.entries);
                repo.used = repo.used.max(system_time_to_unix(active_at));
                if best.as_ref().is_none_or(|(t, _)| active_at > *t) {
                    best = Some((active_at, repo.clone()));
                }
            }
        }
    }
    repos.sort_by_key(|a| Reverse(a.used));
    (repos, worktrees, best.map(|(_, r)| r))
}

fn expand_folder(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix("~/").or_else(|| trimmed.strip_prefix(r"~\")) {
        return env::home_dir().map(|h| h.join(rest));
    }
    if trimmed == "~" {
        return env::home_dir();
    }
    Some(PathBuf::from(trimmed))
}

fn is_git_repo(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    // Worktree dùng file `.git`, repo thường dùng thư mục `.git`.
    let dot_git = dir.join(".git");
    dot_git.is_dir() || dot_git.is_file()
}

/// Tìm thư mục git thật của một repo hoặc worktree (đọc `gitdir:` khi `.git` là file).
pub(crate) fn git_dir_of(repo: &Path) -> Option<PathBuf> {
    let dot_git = repo.join(".git");
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    if dot_git.is_file() {
        let text = fs::read_to_string(&dot_git).ok()?;
        let line = text.lines().next()?.trim();
        let target = line.strip_prefix("gitdir:")?.trim();
        if target.is_empty() {
            return None;
        }
        let path = PathBuf::from(target);
        return Some(if path.is_absolute() { path } else { repo.join(path) });
    }
    None
}

/// Các worktree khác của một repo, theo sổ của chính git trong `.git/worktrees`.
fn linked_worktrees(repo: &Path) -> Vec<PathBuf> {
    let Ok(list) = fs::read_dir(repo.join(".git").join("worktrees")) else {
        return vec![];
    };
    list.flatten()
        .filter_map(|e| {
            let dot_git = fs::read_to_string(e.path().join("gitdir")).ok()?;
            let dir = Path::new(dot_git.trim()).parent()?.to_path_buf();
            is_git_repo(&dir).then_some(dir)
        })
        .collect()
}

/// Tên repo gốc của một worktree. Thư mục của worktree thường mang tên nhánh, đứng một mình thì không biết là dự án nào.
fn main_repo_name(worktree: &Path) -> Option<String> {
    let list = git_dir_of(worktree)?.parent()?.to_path_buf();
    if list.file_name()? != "worktrees" {
        return None;
    }
    Some(list.parent()?.parent()?.file_name()?.to_string_lossy().into_owned())
}

fn scan_folders(folders: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for root in folders {
        if root.is_dir() {
            scan_dir(root, 0, &mut out);
        }
    }
    out
}

fn scan_dir(dir: &Path, depth: u8, out: &mut Vec<PathBuf>) {
    if is_git_repo(dir) {
        out.push(dir.to_path_buf());
        return;
    }
    if depth >= 2 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_dir() {
            continue;
        }
        if entry.file_name() == ".git" {
            continue;
        }
        scan_dir(&entry.path(), depth + 1, out);
    }
}

fn normalize_repo_path(path: &Path) -> String {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let s = resolved.to_string_lossy();
    let stripped = if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else {
        s.strip_prefix(r"\\?\").unwrap_or(&s).to_string()
    };
    if stripped.len() > 3 {
        stripped.trim_end_matches(['\\', '/']).to_string()
    } else {
        stripped
    }
}

fn system_time_to_unix(t: SystemTime) -> Unix {
    t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as Unix)
}

fn modified_unix(path: &Path) -> Unix {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .map(system_time_to_unix)
        .unwrap_or(0)
}

fn repo_used_time(repo: &Path) -> Unix {
    let mut latest = modified_unix(repo).max(modified_unix(&repo.join(".git")));
    if let Some(gd) = git_dir_of(repo) {
        for name in ["index", "HEAD", "FETCH_HEAD", "logs/HEAD"] {
            latest = latest.max(modified_unix(&gd.join(name)));
        }
    }
    latest
}

fn vscode_db_path() -> Option<PathBuf> {
    let appdata = env::var_os("APPDATA")?;
    let path = PathBuf::from(appdata).join(r"Code\User\globalStorage\state.vscdb");
    path.is_file().then_some(path)
}

fn t3_db_path() -> Option<PathBuf> {
    let path = env::home_dir()?.join(".t3/userdata/statev2.sqlite");
    path.is_file().then_some(path)
}

fn read_vscode_history(db_path: &Path) -> Vec<PathBuf> {
    let Ok(db) = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY) else {
        return Vec::new();
    };
    let _ = db.busy_timeout(Duration::from_millis(50));
    let raw: Option<String> = db
        .query_row(
            "SELECT value FROM ItemTable WHERE key = 'history.recentlyOpenedPathsList'",
            [],
            |row| match row.get_ref(0)? {
                ValueRef::Text(b) | ValueRef::Blob(b) => {
                    Ok(String::from_utf8(b.to_vec()).unwrap_or_default())
                }
                _ => Ok(String::new()),
            },
        )
        .ok();
    let Some(text) = raw else {
        return Vec::new();
    };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    let Some(entries) = json.get("entries").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries {
        let Some(uri) = entry.get("folderUri").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(path) = parse_local_file_uri(uri) else {
            continue;
        };
        if is_git_repo(&path) {
            out.push(path);
        }
    }
    out
}

/// Chỉ nhận `file:///C:/...` cục bộ, bỏ qua mọi `vscode-remote://`, `vscode-vfs://`, UNC `file://server/...`.
fn parse_local_file_uri(uri: &str) -> Option<PathBuf> {
    if uri.len() < 10 || !uri.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("file:///")) {
        return None;
    }
    let rest = &uri[8..];
    if rest.starts_with('/') || rest.starts_with('\\') {
        return None;
    }
    let decoded = percent_decode(rest)?;
    let bytes = decoded.as_bytes();
    // Phải bắt đầu bằng ổ đĩa Windows `X:` theo sau là `/`, `\` hoặc hết chuỗi.
    if bytes.len() < 2
        || !bytes[0].is_ascii_alphabetic()
        || bytes[1] != b':'
        || (bytes.len() > 2 && bytes[2] != b'/' && bytes[2] != b'\\')
    {
        return None;
    }
    let mut win_path = decoded.replace('/', "\\");
    if win_path.len() == 2 {
        win_path.push('\\');
    }
    Some(PathBuf::from(win_path))
}

fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_val(bytes[i + 1])?;
            let lo = hex_val(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn read_t3_projects(db_path: &Path) -> Vec<(PathBuf, Unix)> {
    let Ok(db) = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY) else {
        return Vec::new();
    };
    let _ = db.busy_timeout(Duration::from_millis(50));
    let mut stmt = db
        .prepare(
            "SELECT workspace_root, coalesce(unixepoch(updated_at), 0)
             FROM projection_projects
             WHERE deleted_at IS NULL AND archived_at IS NULL
             ORDER BY updated_at DESC",
        )
        .or_else(|_| {
            db.prepare(
                "SELECT workspace_root, coalesce(unixepoch(updated_at), 0)
                 FROM projection_projects
                 WHERE deleted_at IS NULL
                 ORDER BY updated_at DESC",
            )
        });
    let Ok(ref mut stmt) = stmt else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Unix>(1)?))) else {
        return Vec::new();
    };
    rows.flatten()
        .filter_map(|(root, ts)| {
            let path = PathBuf::from(root);
            is_git_repo(&path).then_some((path, ts))
        })
        .collect()
}

// ---- Chạy tiến trình ẩn có giới hạn thời gian và dọn cả cây tiến trình qua Job Object ----

pub(crate) struct Output {
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

fn run_hidden_inner(
    exe: &Path,
    args: &[&str],
    cwd: Option<&Path>,
    envs: &[(&str, &str)],
    timeout: Duration,
    cancel: Option<&dyn Fn() -> bool>,
    capture_stderr: bool,
) -> Option<Output> {
    if cancel.is_some_and(|c| c()) {
        return None;
    }
    let job = crate::quota::job()?;
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .creation_flags((CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS | CREATE_SUSPENDED).0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(if capture_stderr { Stdio::piped() } else { Stdio::null() });
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    for &(k, v) in envs {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().ok()?;
    let started = Instant::now();
    if crate::quota::attach(&job, &child).is_none() {
        drop(job);
        let _ = child.kill();
        let _ = child.wait();
        return None;
    }

    let stdout = child.stdout.take()?;
    let stderr_reader = child.stderr.take().and_then(|err| {
        thread::Builder::new()
            .name("git-errors".into())
            .spawn(move || {
                let mut buf = Vec::new();
                let _ = err.take(MAX_STDERR_BYTES).read_to_end(&mut buf);
                buf
            })
            .ok()
    });
    let (tx, rx) = mpsc::sync_channel(1);
    let reader = thread::Builder::new()
        .name("git-read".into())
        .spawn(move || {
            let mut buf = Vec::new();
            let res = stdout
                .take(MAX_OUTPUT_BYTES + 1)
                .read_to_end(&mut buf)
                .ok()
                .filter(|&n| n as u64 <= MAX_OUTPUT_BYTES)
                .map(|_| buf);
            let _ = tx.send(res);
        })
        .ok()?;

    let out = loop {
        if cancel.is_some_and(|c| c()) {
            break None;
        }
        let Some(left) = timeout.checked_sub(started.elapsed()) else {
            break None;
        };
        let step = if cancel.is_some() {
            left.min(Duration::from_millis(CANCEL_POLL_MS))
        } else {
            left
        };
        match rx.recv_timeout(step) {
            Ok(data) => break data,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break None,
        }
    };

    let Some(stdout_bytes) = out else {
        // Đóng Job Object để huỷ ngay cả tiến trình con lẫn tiến trình cháu.
        drop(job);
        let _ = child.wait();
        let _ = reader.join();
        if let Some(r) = stderr_reader {
            let _ = r.join();
        }
        return None;
    };

    let status = loop {
        if let Ok(Some(st)) = child.try_wait() {
            break Some(st);
        }
        if cancel.is_some_and(|c| c()) || started.elapsed() >= timeout {
            break None;
        }
        thread::sleep(Duration::from_millis(10));
    };
    drop(job);
    let _ = child.wait();
    let _ = reader.join();
    let stderr_bytes = stderr_reader.and_then(|r| r.join().ok()).unwrap_or_default();
    status.map(|s| Output {
        code: s.code(),
        stdout: stdout_bytes,
        stderr: stderr_bytes,
    })
}

pub(crate) fn run_hidden_output(
    exe: &Path,
    args: &[&str],
    cwd: Option<&Path>,
    envs: &[(&str, &str)],
    timeout: Duration,
    cancel: Option<&dyn Fn() -> bool>,
) -> Option<Output> {
    run_hidden_inner(exe, args, cwd, envs, timeout, cancel, true)
}

pub(crate) fn run_hidden_with_timeout(
    exe: &Path,
    args: &[&str],
    cwd: Option<&Path>,
    envs: &[(&str, &str)],
    timeout: Duration,
    cancel: Option<&dyn Fn() -> bool>,
) -> Option<Vec<u8>> {
    let out = run_hidden_inner(exe, args, cwd, envs, timeout, cancel, false)?;
    (out.code == Some(0)).then_some(out.stdout)
}

// ---- Dự án đang làm, danh sách file thay đổi và theo dõi thư mục .git ----

struct StatusFile {
    path: String,
    untracked: bool,
    deleted: bool,
    worktree_modified: bool,
}

struct ParsedStatus {
    status: GitStatus,
    initial: bool,
    entries: Vec<StatusFile>,
}

fn parse_porcelain_v2_z(bytes: &[u8]) -> ParsedStatus {
    let mut oid = String::new();
    let mut head = String::new();
    let mut ahead = 0u32;
    let mut dirty = 0u32;
    let mut initial = false;
    let mut entries = Vec::new();

    let mut parts = bytes.split(|&b| b == 0);
    while let Some(rec) = parts.next() {
        if rec.is_empty() {
            continue;
        }
        let text = String::from_utf8_lossy(rec);
        if let Some(rest) = text.strip_prefix("# branch.oid ") {
            oid = rest.trim().to_string();
            if oid == "(initial)" {
                initial = true;
            }
        } else if let Some(rest) = text.strip_prefix("# branch.head ") {
            head = rest.trim().to_string();
        } else if let Some(rest) = text.strip_prefix("# branch.ab ") {
            if let Some(plus) = rest.split_whitespace().next().and_then(|s| s.strip_prefix('+')) {
                ahead = plus.parse().unwrap_or(0);
            }
        } else if text.starts_with("1 ") {
            let mut cols = text.splitn(9, ' ');
            let _ = cols.next();
            let xy = cols.next().unwrap_or("").as_bytes();
            let Some(path) = cols.nth(6) else { continue };
            dirty = dirty.saturating_add(1);
            entries.push(StatusFile {
                path: path.to_string(),
                untracked: false,
                deleted: xy.get(1) == Some(&b'D')
                    || (xy.first() == Some(&b'D') && xy.get(1) == Some(&b'.')),
                worktree_modified: xy.get(1) == Some(&b'M'),
            });
        } else if text.starts_with("2 ") {
            let mut cols = text.splitn(10, ' ');
            let _ = cols.next();
            let xy = cols.next().unwrap_or("").as_bytes();
            let Some(path) = cols.nth(7) else { continue };
            // Với `-z`, bản ghi đổi tên luôn có thêm đường dẫn cũ sau byte NUL kế tiếp.
            let _orig = parts.next();
            dirty = dirty.saturating_add(1);
            entries.push(StatusFile {
                path: path.to_string(),
                untracked: false,
                deleted: xy.get(1) == Some(&b'D'),
                worktree_modified: xy.get(1) == Some(&b'M'),
            });
        } else if text.starts_with("u ") {
            let Some(path) = text.splitn(11, ' ').nth(10) else { continue };
            dirty = dirty.saturating_add(1);
            entries.push(StatusFile {
                path: path.to_string(),
                untracked: false,
                deleted: false,
                worktree_modified: true,
            });
        } else if let Some(path) = text.strip_prefix("? ") {
            dirty = dirty.saturating_add(1);
            entries.push(StatusFile {
                path: path.to_string(),
                untracked: true,
                deleted: false,
                worktree_modified: false,
            });
        }
    }

    let branch = if head == "(detached)" {
        if oid.is_empty() || oid == "(initial)" {
            String::new()
        } else {
            oid.chars().take(7).collect()
        }
    } else {
        head
    };

    ParsedStatus {
        status: GitStatus { branch, dirty, ahead },
        initial,
        entries,
    }
}

fn read_git_status_z(
    git_exe: &Path,
    repo: &Path,
    timeout: Duration,
    cancel: Option<&dyn Fn() -> bool>,
) -> Option<ParsedStatus> {
    let bytes = run_hidden_with_timeout(
        git_exe,
        &["--no-optional-locks", "status", "--porcelain=v2", "-z", "--branch"],
        Some(repo),
        &[("GIT_OPTIONAL_LOCKS", "0")],
        timeout,
        cancel,
    )?;
    Some(parse_porcelain_v2_z(&bytes))
}

fn parse_numstat_z(bytes: &[u8]) -> HashMap<String, (u32, u32)> {
    let mut map = HashMap::new();
    let mut parts = bytes.split(|&b| b == 0);
    while let Some(rec) = parts.next() {
        if rec.is_empty() {
            continue;
        }
        let text = String::from_utf8_lossy(rec);
        let mut cols = text.splitn(3, '\t');
        let (Some(a), Some(r), Some(path_part)) = (cols.next(), cols.next(), cols.next()) else {
            continue;
        };
        let added = a.parse::<u32>().unwrap_or(0);
        let removed = r.parse::<u32>().unwrap_or(0);
        let path = if path_part.is_empty() {
            // Đổi tên/chép trong `--numstat -z`: rỗng rồi lần lượt là đường dẫn cũ và mới.
            let _old = parts.next();
            let Some(new_path) = parts.next() else { break };
            String::from_utf8_lossy(new_path).into_owned()
        } else {
            path_part.to_string()
        };
        map.insert(path, (added, removed));
    }
    map
}

fn count_text_lines(path: &Path) -> u32 {
    let Ok(meta) = fs::metadata(path) else { return 0 };
    if !meta.is_file() || meta.len() == 0 || meta.len() >= MAX_UNTRACKED_BYTES {
        return 0;
    }
    let Ok(file) = fs::File::open(path) else { return 0 };
    let mut buf = Vec::with_capacity(meta.len() as usize);
    if file.take(MAX_UNTRACKED_BYTES).read_to_end(&mut buf).is_err()
        || buf.is_empty()
        || buf.len() as u64 >= MAX_UNTRACKED_BYTES
    {
        return 0;
    }
    if buf.contains(&0) || std::str::from_utf8(&buf).is_err() {
        return 0;
    }
    let newlines = buf.iter().filter(|&&b| b == b'\n').count() as u32;
    if buf.last() == Some(&b'\n') { newlines } else { newlines + 1 }
}

fn read_changes_for(
    git_exe: &Path,
    repo: &Path,
    parsed: &ParsedStatus,
    timeout: Duration,
    cancel: Option<&dyn Fn() -> bool>,
) -> Vec<Change> {
    if parsed.entries.is_empty() {
        return Vec::new();
    }
    let diff_args: &[&str] = if parsed.initial {
        &["--no-optional-locks", "diff", "--numstat", "-z", "--cached"]
    } else {
        &["--no-optional-locks", "diff", "--numstat", "-z", "HEAD"]
    };
    let stats = run_hidden_with_timeout(
        git_exe,
        diff_args,
        Some(repo),
        &[("GIT_OPTIONAL_LOCKS", "0")],
        timeout,
        cancel,
    )
    .map(|b| parse_numstat_z(&b))
    .unwrap_or_default();

    let mut ranked: Vec<(Option<SystemTime>, Change)> = parsed
        .entries
        .iter()
        .map(|entry| {
            let full = repo.join(&entry.path);
            let (added, removed) = if entry.untracked
                || (parsed.initial && entry.worktree_modified && !entry.deleted)
            {
                (count_text_lines(&full), 0)
            } else {
                stats.get(&entry.path).copied().unwrap_or((0, 0))
            };
            let mtime = (!entry.deleted).then(|| modified_time(&full)).flatten();
            (mtime, Change { path: entry.path.clone(), added, removed })
        })
        .collect();

    ranked.sort_by(|(ta, ca), (tb, cb)| Reverse(*ta).cmp(&Reverse(*tb)).then_with(|| ca.path.cmp(&cb.path)));
    ranked.truncate(MAX_CHANGES);
    ranked.into_iter().map(|(_, c)| c).collect()
}

fn modified_time(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|m| m.modified()).ok()
}

pub(crate) fn tree_status(git: &Path, repo: &Path) -> Option<(usize, Unix)> {
    let bytes = run_hidden_with_timeout(
        git,
        &[
            "--no-optional-locks",
            "status",
            "--porcelain=v2",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ],
        Some(repo),
        &[],
        PROJECT_TIMEOUT,
        None,
    )?;
    let parsed = parse_porcelain_v2_z(&bytes);
    let dirty = parsed.entries.len().max(usize::from(!bytes.is_empty()));
    Some((dirty, system_time_to_unix(repo_active_time(repo, &parsed.entries))))
}

fn repo_active_time(repo: &Path, entries: &[StatusFile]) -> SystemTime {
    let mut latest = UNIX_EPOCH;
    if let Some(gd) = git_dir_of(repo) {
        for name in ["index", "HEAD", "logs/HEAD"] {
            if let Some(t) = modified_time(&gd.join(name)) {
                latest = latest.max(t);
            }
        }
    }
    for entry in entries.iter().filter(|e| !e.deleted).take(500) {
        if let Some(t) = modified_time(&repo.join(&entry.path)) {
            latest = latest.max(t);
        }
    }
    latest
}

fn read_repo_parsed(
    git_exe: &Path,
    repo: &Path,
    timeout: Duration,
    cancel: Option<&dyn Fn() -> bool>,
) -> Option<(Repo, ParsedStatus)> {
    let parsed = read_git_status_z(git_exe, repo, timeout, cancel)?;
    let clean = normalize_repo_path(repo);
    let name = Path::new(&clean)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())?;
    let active_at = repo_active_time(repo, &parsed.entries);
    let info = Repo {
        path: clean,
        name,
        branch: parsed.status.branch.clone(),
        dirty: parsed.status.dirty,
        ahead: parsed.status.ahead,
        used: system_time_to_unix(active_at),
    };
    Some((info, parsed))
}

/// Dự án đang làm, cộng những dự án có `.git` đổi sau lượt so đầy đủ gần nhất.
fn worth_reading(repos: &[Repo], active: &str, since: SystemTime) -> Vec<Repo> {
    let read = |r: &&Repo| r.path == active || repo_active_time(Path::new(&r.path), &[]) > since;
    repos.iter().filter(read).cloned().collect()
}

fn pick_active_parsed(
    git_exe: &Path,
    repos: &[Repo],
    cancel: Option<&dyn Fn() -> bool>,
) -> Option<(Repo, ParsedStatus)> {
    let mut best: Option<(SystemTime, Repo, ParsedStatus)> = None;
    for r in repos.iter().take(STATUS_LIMIT + WORKTREE_LIMIT) {
        if cancel.is_some_and(|c| c()) {
            break;
        }
        let path = Path::new(&r.path);
        let Some(parsed) = read_git_status_z(git_exe, path, PROJECT_TIMEOUT, cancel) else {
            continue;
        };
        let active_at = repo_active_time(path, &parsed.entries);
        let mut repo = r.clone();
        repo.branch = parsed.status.branch.clone();
        repo.dirty = parsed.status.dirty;
        repo.ahead = parsed.status.ahead;
        repo.used = repo.used.max(system_time_to_unix(active_at));
        if best.as_ref().is_none_or(|(t, _, _)| active_at > *t) {
            best = Some((active_at, repo, parsed));
        }
    }
    best.map(|(_, r, p)| (r, p))
}

#[cfg(test)]
fn read_project_at(
    git_exe: &Path,
    repo: &Path,
    want_changes: bool,
    cancel: Option<&dyn Fn() -> bool>,
) -> Option<Project> {
    let (info, parsed) = read_repo_parsed(git_exe, repo, PROJECT_TIMEOUT, cancel)?;
    let changes = if want_changes {
        read_changes_for(git_exe, repo, &parsed, PROJECT_TIMEOUT, cancel)
    } else {
        Vec::new()
    };
    Some(Project { repo: info, changes })
}

#[cfg(test)]
fn pick_active_project(
    git_exe: &Path,
    repos: &[Repo],
    want_changes: bool,
    cancel: Option<&dyn Fn() -> bool>,
) -> Option<Project> {
    let (repo, parsed) = pick_active_parsed(git_exe, repos, cancel)?;
    let changes = if want_changes {
        read_changes_for(git_exe, Path::new(&repo.path), &parsed, PROJECT_TIMEOUT, cancel)
    } else {
        Vec::new()
    };
    Some(Project { repo, changes })
}

pub(crate) fn is_remote_or_wsl(path: &Path) -> bool {
    let s = path.to_string_lossy();
    let s = s.strip_prefix(r"\\?\").unwrap_or(&s);
    if s.starts_with(r"\\") || s.starts_with("UNC\\") || s.starts_with("//") {
        return true;
    }
    let b = s.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        let root = HSTRING::from(format!("{}:\\", (b[0] as char).to_ascii_uppercase()));
        // SAFETY: `root` là chuỗi gốc ổ đĩa kết thúc NUL hợp lệ.
        return unsafe { GetDriveTypeW(&root) == DRIVE_REMOTE };
    }
    false
}

struct ChangeHandle(HANDLE);

impl Drop for ChangeHandle {
    fn drop(&mut self) {
        // SAFETY: Handle được tạo bởi FindFirstChangeNotificationW, chỉ đóng một lần.
        unsafe {
            let _ = FindCloseChangeNotification(self.0);
        }
    }
}

struct GitWatcher {
    dir: PathBuf,
    stop: Arc<OwnedHandle>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Drop for GitWatcher {
    fn drop(&mut self) {
        // SAFETY: `stop` là sự kiện hợp lệ còn sống đến khi luồng kết thúc.
        unsafe {
            let _ = SetEvent(HANDLE(self.stop.as_raw_handle()));
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl GitWatcher {
    fn start(
        dir: &Path,
        debounce_ms: u32,
        mut on_change: impl FnMut() + Send + 'static,
    ) -> Option<Self> {
        // SAFETY: Tạo sự kiện vô danh reset thủ công, chuyển quyền đóng duy nhất cho OwnedHandle.
        let stop = Arc::new(unsafe {
            OwnedHandle::from_raw_handle(CreateEventW(None, true, false, None).ok()?.0)
        });
        let stop_bg = stop.clone();
        let watch_dir = dir.to_path_buf();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("git-watch".into())
            .spawn(move || {
                let dir_w = HSTRING::from(watch_dir.as_os_str());
                let filter = FILE_NOTIFY_CHANGE_FILE_NAME
                    | FILE_NOTIFY_CHANGE_LAST_WRITE
                    | FILE_NOTIFY_CHANGE_SIZE;
                // SAFETY: `dir_w` là chuỗi UTF-16 hợp lệ kết thúc NUL.
                let Ok(raw) = (unsafe { FindFirstChangeNotificationW(&dir_w, true, filter) }) else {
                    let _ = ready_tx.send(false);
                    return;
                };
                let change = ChangeHandle(raw);
                let _ = ready_tx.send(true);

                let handles = [HANDLE(stop_bg.as_raw_handle()), change.0];
                let mut timeout = INFINITE;
                loop {
                    // SAFETY: Cả hai handle còn sống suốt lời gọi WaitForMultipleObjects.
                    let r = unsafe { WaitForMultipleObjects(&handles, false, timeout) };
                    if r == WAIT_OBJECT_0 {
                        break;
                    } else if r.0 == WAIT_OBJECT_0.0 + 1 {
                        // SAFETY: `change.0` là handle theo dõi hợp lệ.
                        if unsafe { FindNextChangeNotification(change.0) }.is_err() {
                            break;
                        }
                        timeout = debounce_ms;
                    } else if r == WAIT_TIMEOUT {
                        timeout = INFINITE;
                        on_change();
                    } else {
                        break;
                    }
                }
            })
            .ok()?;

        if !ready_rx.recv().unwrap_or(false) {
            let _ = thread.join();
            return None;
        }
        Some(Self {
            dir: dir.to_path_buf(),
            stop,
            thread: Some(thread),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let n = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "pilune-repos-test-{}-{}-{n}",
                std::process::id(),
                tag
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("tạo thư mục tạm thất bại");
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn make_fake_repo(dir: &Path) {
        fs::create_dir_all(dir.join(".git")).expect("tạo .git giả thất bại");
    }

    fn make_fake_worktree(dir: &Path, gitdir: &Path) {
        fs::create_dir_all(dir).expect("tạo thư mục worktree thất bại");
        fs::write(dir.join(".git"), format!("gitdir: {}\n", gitdir.display()))
            .expect("ghi file .git giả thất bại");
    }

    #[test]
    fn finds_repos_two_levels_deep() {
        let tmp = TempDir::new("depth");
        let root = &tmp.0;

        // Cấp 1: repo thường và worktree (file .git).
        let r1 = root.join("project-1");
        make_fake_repo(&r1);
        let wt = root.join("side-branch");
        make_fake_worktree(&wt, &r1.join(".git"));

        // Cấp 2: repo nằm trong thư mục nhóm.
        let r2 = root.join("group").join("project-2");
        make_fake_repo(&r2);

        // Cấp 3: quá sâu, phải bỏ qua.
        let r3 = root.join("group").join("deep").join("project-3");
        make_fake_repo(&r3);

        // Không phải repo.
        fs::create_dir_all(root.join("not-a-repo")).unwrap();

        let found = scan_folders(&[root.clone(), root.join("missing")]);
        let names: Vec<String> = found
            .iter()
            .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .collect();

        assert!(names.contains(&"project-1".to_string()), "thiếu repo cấp 1");
        assert!(names.contains(&"side-branch".to_string()), "thiếu worktree cấp 1");
        assert!(names.contains(&"project-2".to_string()), "thiếu repo cấp 2");
        assert!(!names.contains(&"project-3".to_string()), "không được quét quá 2 cấp");
        assert!(!names.contains(&"not-a-repo".to_string()));
        assert_eq!(names.len(), 3);
    }

    #[test]
    fn finds_worktrees_and_calls_them_by_the_main_repo() {
        let tmp = TempDir::new("worktree");
        let (main, work, gone) = (tmp.0.join("projects"), tmp.0.join("trees/bug-fix"), tmp.0.join("trees/deleted"));
        make_fake_repo(&main);
        for dir in [&work, &gone] {
            let book = main.join(".git/worktrees").join(dir.file_name().unwrap());
            fs::create_dir_all(&book).unwrap();
            // git ghi đường dẫn bằng dấu `/` và xuống dòng ở cuối.
            fs::write(book.join("gitdir"), format!("{}/.git\n", dir.display().to_string().replace('\\', "/"))).unwrap();
        }
        make_fake_worktree(&work, &main.join(".git/worktrees/bug-fix"));

        let found: Vec<_> = linked_worktrees(&main).iter().map(|p| normalize_repo_path(p)).collect();
        assert_eq!(found, [normalize_repo_path(&work)], "worktree đã xoá thư mục thì bỏ qua");
        assert_eq!(main_repo_name(&work).as_deref(), Some("projects"));
        assert_eq!(main_repo_name(&main), None);
    }

    #[test]
    fn reads_branch_dirty_and_ahead() {
        // Nhánh thường có remote, 4 file bẩn (sửa, đổi tên, xung đột, chưa theo dõi) + 1 file bị bỏ qua.
        let normal = b"\
# branch.oid 1a2b3c4d5e6f7890abcdef1234567890abcdef12\0\
# branch.head feat/start\0\
# branch.upstream origin/feat/start\0\
# branch.ab +3 -1\0\
1 .M N... 100644 100644 100644 aaa bbb src/a.rs\0\
2 R. N... 100644 100644 100644 aaa bbb R100 src/new.rs\0src/old.rs\0\
u UU N... 100644 100644 100644 100644 aaa bbb ccc src/conflict.rs\0\
? untracked.txt\0\
! ignored.log\0";
        assert_eq!(
            parse_porcelain_v2_z(normal).status,
            GitStatus {
                branch: "feat/start".into(),
                dirty: 4,
                ahead: 3,
            }
        );

        // Nhánh rời (detached HEAD): hiện mã commit ngắn 7 ký tự.
        let detached = b"\
# branch.oid 9f8e7d6c5b4a3210fedcba9876543210fedcba98\0\
# branch.head (detached)\0\
1 M. N... 100644 100644 100644 aaa bbb lib.rs\0";
        assert_eq!(
            parse_porcelain_v2_z(detached).status,
            GitStatus {
                branch: "9f8e7d6".into(),
                dirty: 1,
                ahead: 0,
            }
        );

        // Chưa có remote (không có branch.upstream và branch.ab).
        let no_remote = b"# branch.oid (initial)\0# branch.head main\0? README.md\0";
        assert_eq!(
            parse_porcelain_v2_z(no_remote).status,
            GitStatus {
                branch: "main".into(),
                dirty: 1,
                ahead: 0,
            }
        );
    }

    #[test]
    fn slow_git_is_skipped() {
        let tmp = TempDir::new("slow-git");
        let repo = tmp.0.join("slow-repo");
        make_fake_repo(&repo);

        // Script giả lập git chạy treo quá hạn mức.
        let fake_git = tmp.0.join("slow-git.cmd");
        fs::write(
            &fake_git,
            "@echo off\r\npowershell.exe -NoProfile -NonInteractive -Command \"Start-Sleep -Seconds 10\"\r\n",
        )
        .unwrap();

        let started = Instant::now();
        let status = read_git_status_z(&fake_git, &repo, Duration::from_millis(250), None);
        let elapsed = started.elapsed();

        assert!(status.is_none(), "git quá hạn phải bị bỏ qua");
        assert!(
            elapsed < Duration::from_secs(3),
            "quá lâu mới huỷ tiến trình chậm: {elapsed:?}"
        );
    }

    #[test]
    fn vscode_history_reader_ignores_remote_folders() {
        let tmp = TempDir::new("vscode");
        let local_repo = tmp.0.join("du an viet");
        make_fake_repo(&local_repo);
        let non_repo = tmp.0.join("plain-folder");
        fs::create_dir_all(&non_repo).unwrap();

        let db_path = tmp.0.join("state.vscdb");
        let conn = Connection::open(&db_path).unwrap();
        conn.execute(
            "CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB)",
            [],
        )
        .unwrap();

        let encoded_local = format!(
            "file:///{}",
            local_repo
                .to_string_lossy()
                .replace('\\', "/")
                .replace(':', "%3A")
                .replace(' ', "%20")
        );
        let encoded_non_repo = format!(
            "file:///{}",
            non_repo
                .to_string_lossy()
                .replace('\\', "/")
                .replace(':', "%3A")
        );

        let payload = serde_json::json!({
            "entries": [
                { "folderUri": "vscode-remote://ssh-remote+box/home/dev/app" },
                { "folderUri": "vscode-remote://wsl+Ubuntu/home/dev/proj" },
                { "folderUri": "vscode-vfs://github/owner/repo" },
                { "folderUri": "file://server/share/remote-repo" },
                { "fileUri": format!("{encoded_local}/README.md") },
                { "folderUri": encoded_local },
                { "folderUri": encoded_non_repo },
                { "folderUri": "file:///C%3A/khong-ton-tai-pilune-xyz" }
            ]
        });
        conn.execute(
            "INSERT INTO ItemTable (key, value) VALUES (?1, ?2)",
            ("history.recentlyOpenedPathsList", payload.to_string()),
        )
        .unwrap();
        drop(conn);

        let dirs = read_vscode_history(&db_path);
        assert_eq!(dirs.len(), 1, "chỉ giữ thư mục cục bộ còn tồn tại và là git repo");
        assert_eq!(
            dirs[0].file_name().map(|n| n.to_string_lossy().into_owned()),
            Some("du an viet".to_string())
        );
    }

    #[test]
    fn t3_projects_reader_ignores_deleted_and_non_repos() {
        let tmp = TempDir::new("t3");
        let active = tmp.0.join("t3-repo");
        let deleted = tmp.0.join("t3-deleted");
        let plain = tmp.0.join("t3-plain");
        make_fake_repo(&active);
        make_fake_repo(&deleted);
        fs::create_dir_all(&plain).unwrap();

        let db_path = tmp.0.join("statev2.sqlite");
        let conn = Connection::open(&db_path).unwrap();
        conn.execute(
            "CREATE TABLE projection_projects (
                project_id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                workspace_root TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                deleted_at TEXT,
                archived_at TEXT
            )",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO projection_projects VALUES ('p1', 'active', ?1, '2026-12-24T10:00:00Z', NULL, NULL)",
            [active.to_string_lossy().as_ref()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO projection_projects VALUES ('p2', 'deleted', ?1, '2026-12-24T11:00:00Z', '2026-12-24T12:00:00Z', NULL)",
            [deleted.to_string_lossy().as_ref()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO projection_projects VALUES ('p3', 'plain', ?1, '2026-12-24T11:00:00Z', NULL, NULL)",
            [plain.to_string_lossy().as_ref()],
        )
        .unwrap();
        drop(conn);

        let projects = read_t3_projects(&db_path);
        assert_eq!(projects.len(), 1);
        assert_eq!(
            projects[0].0.file_name().map(|n| n.to_string_lossy().into_owned()),
            Some("t3-repo".to_string())
        );
        assert!(projects[0].1 > 0);
    }

    #[test]
    fn open_plan_rejects_missing_dir_and_builds_terminal_args() {
        assert!(resolve_open_plan(r"C:\khong-ton-tai-pilune-xyz", RepoIn::Code, false).is_err());

        let tmp = TempDir::new("open-plan");
        let dir = tmp.0.to_string_lossy().into_owned();
        // Chỉ kiểm tra lập kế hoạch lệnh, không gọi `open` thật.
        let term = resolve_open_plan(&dir, RepoIn::Terminal, false).expect("phải tìm được wt hoặc PowerShell");
        if term.exe.file_name().is_some_and(|n| n.eq_ignore_ascii_case("wt.exe")) {
            assert_eq!(term.args, vec!["-d", dir.as_str()]);
            assert!(term.hide_window);
        } else {
            assert_eq!(term.cwd.as_deref(), Some(tmp.0.as_path()));
            assert!(!term.hide_window);
        }

        if let Ok(code_plan) = resolve_open_plan(&dir, RepoIn::Code, false) {
            assert_eq!(code_plan.args, vec![dir.as_str()]);
            assert!(code_plan.hide_window);
            let default_no_t3 = resolve_open_plan(&dir, RepoIn::Default, false).unwrap();
            assert_eq!(default_no_t3, code_plan);
        }
        if find_t3().is_some() {
            let default_t3 = resolve_open_plan(&dir, RepoIn::Default, true).unwrap();
            assert_eq!(default_t3.args, vec!["app", dir.as_str()]);
            assert!(default_t3.hide_window);
        }
    }

    #[test]
    fn refresh_throttles_within_five_seconds() {
        let tmp = TempDir::new("throttle");
        let r1 = tmp.0.join("project-a");
        make_fake_repo(&r1);

        let worker = Worker::start();
        let (tx, rx) = mpsc::channel();
        let emit: Emit = Arc::new(move |ev| {
            let _ = tx.send(ev);
        });

        let repos = Repos::start(&worker, vec![tmp.0.to_string_lossy().into_owned()], emit);
        let first = rx.recv_timeout(Duration::from_secs(75)).expect("phải gửi lần đầu");
        assert!(matches!(first, Event::Repos(ref list) if list.len() == 1));
        // Thư mục giả không phải repo thật: phải nói rõ là không có dự án, để dự án của cấu hình cũ biến mất.
        assert!(matches!(rx.recv_timeout(Duration::from_secs(75)), Ok(Event::Project(None))));

        // Đồng hồ giả sát hai phía của mốc 5 giây. Chặn hàng đợi để kiểm tra
        // trạng thái ngay khi yêu cầu được nhận, không đo tốc độ thực thi git.
        let last = repos.state.lock().unwrap().last.unwrap();
        let (release, gate) = mpsc::channel::<()>();
        worker.slow(move || { let _ = gate.recv(); });
        repos.refresh_at(last + Duration::from_millis(4999));
        assert!(!repos.state.lock().unwrap().running);
        assert!(rx.try_recv().is_err());
        repos.refresh_at(last + Duration::from_secs(5));
        assert!(repos.state.lock().unwrap().running);
        drop(repos);
        drop(release);
    }

    fn clear_readonly(dir: &Path) {
        if let Ok(entries) = fs::read_dir(dir) {
            for e in entries.flatten() {
                let p = e.path();
                if let Ok(meta) = fs::symlink_metadata(&p) {
                    if meta.is_dir() {
                        clear_readonly(&p);
                    } else if meta.permissions().readonly() {
                        let mut perm = meta.permissions();
                        #[allow(clippy::permissions_set_readonly_false)]
                        perm.set_readonly(false);
                        let _ = fs::set_permissions(&p, perm);
                    }
                }
            }
        }
    }

    fn git_ok(git: &Path, repo: &Path, args: &[&str]) {
        let out = Command::new(git)
            .args(args)
            .current_dir(repo)
            .creation_flags(CREATE_NO_WINDOW.0)
            .output()
            .expect("chạy git thất bại");
        assert!(out.status.success(), "git {:?} lỗi: {}", args, String::from_utf8_lossy(&out.stderr));
    }

    fn init_real_repo(git: &Path, repo: &Path) {
        fs::create_dir_all(repo).unwrap();
        git_ok(git, repo, &["init", "-b", "main"]);
        git_ok(git, repo, &["config", "user.email", "test@example.com"]);
        git_ok(git, repo, &["config", "user.name", "Tester"]);
    }

    #[test]
    fn worktree_guards() {
        use crate::worktrees::{create, inspect, remove};
        let git = find_in_path("git", &["exe"]).unwrap();
        let tmp = TempDir::new("trees");
        let repo = tmp.0.join("example");
        fs::create_dir_all(&repo).unwrap();
        let run = |dir: &Path, args: &[&str]| {
            assert!(run_hidden_with_timeout(&git, args, Some(dir), &[], git_timeout(8), None).is_some());
        };
        run(&repo, &["init", "-b", "main"]);
        run(&repo, &["config", "user.email", "test@example.com"]);
        run(&repo, &["config", "user.name", "Tester"]);
        run(&repo, &["commit", "--allow-empty", "-m", "base"]);
        assert!(!create(&git, &repo, "--bad"));
        assert!(create(&git, &repo, "feature"));
        let row = || inspect(&git, &repo, &[], &|| false).unwrap().remove(1);
        let clean = row();
        assert!(clean.block.is_none() && clean.merged);
        let tree = Path::new(&clean.path);
        assert!(
            inspect(&git, &repo, &[tree.join("sub")], &|| false).unwrap()[1]
                .block
                .is_some()
        );
        fs::write(tree.join("new"), "one").unwrap();
        assert!(!remove(&git, &repo, &clean, &[]));
        assert_eq!(row().dirty, Some(1));
        run(tree, &["add", "new"]);
        assert!(row().block.is_some());
        run(tree, &["commit", "-m", "feature"]);
        assert!(row().block.is_some());
        run(&repo, &["init", "--bare", "../remote.git"]);
        run(&repo, &["remote", "add", "origin", "../remote.git"]);
        run(&repo, &["push", "origin", "feature"]);
        assert!(row().block.is_none());
        assert!(!remove(&git, &repo, &clean, &[]));
        run(&repo, &["remote", "remove", "origin"]);
        run(&repo, &["merge", "--squash", "feature"]);
        run(&repo, &["commit", "-m", "squash"]);
        assert!(!row().merged && row().block.is_some());
        run(&repo, &["merge", "--no-ff", "feature", "-m", "merged"]);
        assert!(row().merged && row().block.is_none());
        fs::write(tree.join("new"), "two").unwrap();
        assert!(row().block.is_some());
        run(tree, &["stash"]);
        assert!(row().block.is_some());
        run(tree, &["stash", "drop"]);
        run(&repo, &["worktree", "lock", &clean.path]);
        assert!(row().block.is_some());
        run(&repo, &["worktree", "unlock", &clean.path]);
        assert!(remove(&git, &repo, &row(), &[]));
        run(&repo, &["show-ref", "--verify", "refs/heads/feature"]);
        assert!(create(&git, &repo, "lost"));
        fs::rename(&row().path, tmp.0.join("moved")).unwrap();
        assert!(row().block.is_some());
    }

    #[test]
    fn reads_real_repo_unborn_rename_binary_and_vietnamese() {
        let Some(git) = find_in_path("git", &["exe"]) else { return };
        let tmp = TempDir::new("real-changes");
        let repo = tmp.0.join("real-project");
        init_real_repo(&git, &repo);

        // 1. Repo chưa có commit nào: file chưa theo dõi có dấu, file đã stage, file nhị phân.
        fs::write(repo.join("ghi chú mới.txt"), "dòng 1\ndòng 2\ndòng 3\n").unwrap();
        fs::write(repo.join("đã thêm.txt"), "a\nb\n").unwrap();
        fs::write(repo.join("ảnh.bin"), [0u8, 1, 2, 3]).unwrap();
        git_ok(&git, &repo, &["add", "đã thêm.txt"]);

        let unborn = read_project_at(&git, &repo, true, None).expect("repo chưa commit phải đọc được");
        assert_eq!(unborn.repo.branch, "main");
        assert_eq!(unborn.repo.dirty, 3);
        let find_c = |p: &pilune_core::data::Project, name: &str| {
            p.changes.iter().find(|c| c.path == name).cloned()
        };
        assert_eq!(
            find_c(&unborn, "ghi chú mới.txt"),
            Some(pilune_core::data::Change { path: "ghi chú mới.txt".into(), added: 3, removed: 0 })
        );
        assert_eq!(
            find_c(&unborn, "đã thêm.txt"),
            Some(pilune_core::data::Change { path: "đã thêm.txt".into(), added: 2, removed: 0 })
        );
        assert_eq!(
            find_c(&unborn, "ảnh.bin"),
            Some(pilune_core::data::Change { path: "ảnh.bin".into(), added: 0, removed: 0 })
        );

        // 2. Sau khi commit: đổi tên file có dấu cách, thêm file nhị phân, thêm file chữ mới và file > 1 MB.
        git_ok(&git, &repo, &["add", "ghi chú mới.txt"]);
        git_ok(&git, &repo, &["commit", "-m", "dau tien"]);
        let _ = fs::remove_file(repo.join("ảnh.bin"));

        git_ok(&git, &repo, &["mv", "ghi chú mới.txt", "tên có dấu cách.txt"]);
        fs::write(repo.join("tên có dấu cách.txt"), "dòng 1\ndòng 2\ndòng 3\ndòng 4\n").unwrap();
        fs::write(repo.join("nhị phân.dat"), [0u8, 255, 1, 2]).unwrap();
        git_ok(&git, &repo, &["add", "nhị phân.dat"]);
        fs::write(repo.join("chưa theo dõi.txt"), "x\ny\nz\nw").unwrap();
        fs::write(repo.join("too-big.txt"), vec![b'a'; 1024 * 1024 + 10]).unwrap();

        let after = read_project_at(&git, &repo, true, None).expect("phải đọc được thay đổi");
        assert_eq!(after.repo.dirty, 4);
        assert_eq!(
            find_c(&after, "tên có dấu cách.txt"),
            Some(pilune_core::data::Change { path: "tên có dấu cách.txt".into(), added: 1, removed: 0 })
        );
        assert_eq!(
            find_c(&after, "nhị phân.dat"),
            Some(pilune_core::data::Change { path: "nhị phân.dat".into(), added: 0, removed: 0 })
        );
        assert_eq!(
            find_c(&after, "chưa theo dõi.txt"),
            Some(pilune_core::data::Change { path: "chưa theo dõi.txt".into(), added: 4, removed: 0 })
        );
        assert_eq!(
            find_c(&after, "too-big.txt"),
            Some(pilune_core::data::Change { path: "too-big.txt".into(), added: 0, removed: 0 })
        );
        clear_readonly(&tmp.0);
    }

    #[test]
    fn selects_most_recently_modified_project() {
        let Some(git) = find_in_path("git", &["exe"]) else { return };
        let tmp = TempDir::new("pick-active");
        let r1 = tmp.0.join("old-project");
        let r2 = tmp.0.join("new-project");
        init_real_repo(&git, &r1);
        init_real_repo(&git, &r2);
        fs::write(r1.join("a.txt"), "1\n").unwrap();
        git_ok(&git, &r1, &["add", "."]);
        git_ok(&git, &r1, &["commit", "-m", "c1"]);
        thread::sleep(Duration::from_millis(40));
        fs::write(r2.join("b.txt"), "2\n").unwrap();
        git_ok(&git, &r2, &["add", "."]);
        git_ok(&git, &r2, &["commit", "-m", "c2"]);

        let list = vec![
            Repo { path: r1.to_string_lossy().into_owned(), name: "old-project".into(), branch: String::new(), dirty: 0, ahead: 0, used: 0 },
            Repo { path: r2.to_string_lossy().into_owned(), name: "new-project".into(), branch: String::new(), dirty: 0, ahead: 0, used: 0 },
        ];
        let p = pick_active_project(&git, &list, false, None).expect("phải chọn được dự án");
        assert_eq!(p.repo.name, "new-project");

        // Sửa file chưa commit trong `old-project`: phải chuyển sang `old-project`.
        thread::sleep(Duration::from_millis(40));
        fs::write(r1.join("a.txt"), "1\nsua\n").unwrap();
        let p = pick_active_project(&git, &list, true, None).expect("phải chuyển sang dự án vừa sửa");
        assert_eq!(p.repo.name, "old-project");
        assert_eq!(p.changes.len(), 1);
        assert_eq!(p.changes[0].path, "a.txt");
        clear_readonly(&tmp.0);
    }

    #[test]
    fn detects_remote_and_wsl_paths() {
        assert!(!is_remote_or_wsl(Path::new(r"C:\code\pilune")));
        assert!(is_remote_or_wsl(Path::new(r"\\wsl$\Ubuntu\home\dev\app")));
        assert!(is_remote_or_wsl(Path::new(r"\\wsl.localhost\Ubuntu\home\dev\app")));
        assert!(is_remote_or_wsl(Path::new(r"\\server\share\repo")));
        assert!(is_remote_or_wsl(Path::new(r"\\?\UNC\server\share\repo")));
    }

    #[test]
    fn between_full_scans_only_the_active_and_touched_repos_are_read() {
        let tmp = TempDir::new("light-scan");
        let repos: Vec<Repo> = ["a", "b", "c"].iter().map(|n| {
            let dir = tmp.0.join(n);
            make_fake_repo(&dir);
            fs::write(dir.join(".git/index"), "x").unwrap();
            Repo { path: dir.to_string_lossy().into_owned(), name: (*n).into(), branch: String::new(), dirty: 0, ahead: 0, used: 0 }
        }).collect();
        let names = |list: Vec<Repo>| list.into_iter().map(|r| r.name).collect::<Vec<_>>();
        let later = SystemTime::now() + Duration::from_secs(60);
        assert_eq!(names(worth_reading(&repos, &repos[1].path, later)), ["b"]);
        let index = fs::File::options().write(true).open(Path::new(&repos[2].path).join(".git/index")).unwrap();
        index.set_modified(later + Duration::from_secs(5)).unwrap();
        assert_eq!(names(worth_reading(&repos, &repos[1].path, later)), ["b", "c"]);
    }

    #[test]
    #[ignore = "đo CPU của tiến trình cha mỗi lần gọi git"]
    fn measure_hidden_git_cost() {
        use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
        let cpu = || {
            let mut t = [windows::Win32::Foundation::FILETIME::default(); 4];
            let [a, b, k, u] = &mut t;
            // SAFETY: Bốn con trỏ hợp lệ, handle giả của chính tiến trình.
            unsafe { GetProcessTimes(GetCurrentProcess(), a, b, k, u).unwrap() };
            [t[2], t[3]].iter().map(|f| (u64::from(f.dwHighDateTime) << 32 | u64::from(f.dwLowDateTime)) / 10_000).sum::<u64>()
        };
        let git = find_in_path("git", &["exe"]).unwrap();
        let (c, t) = (cpu(), Instant::now());
        for _ in 0..20 {
            assert!(run_hidden_with_timeout(&git, &["--version"], None, &[], GIT_TIMEOUT, None).is_some());
        }
        println!("20 lần git: {} ms CPU của Tasba, {} ms đồng hồ", cpu() - c, t.elapsed().as_millis());
    }

    #[test]
    fn git_watcher_debounces_changes() {
        let tmp = TempDir::new("watch-git");
        let git_dir = tmp.0.join(".git");
        fs::create_dir_all(&git_dir).unwrap();
        let (tx, rx) = mpsc::channel();
        let watcher = GitWatcher::start(&git_dir, 150, move || {
            let _ = tx.send(());
        })
        .expect("phải theo dõi được thư mục cục bộ");
        thread::sleep(Duration::from_millis(30));
        for i in 0..4 {
            fs::write(git_dir.join("index"), format!("v{i}")).unwrap();
            thread::sleep(Duration::from_millis(15));
        }
        rx.recv_timeout(Duration::from_secs(2)).expect("phải nhận 1 lần sau khi gom");
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err(), "phải gom thành 1 lần duy nhất");
        drop(watcher);
    }

    #[test]
    fn startup_and_look_emit_project_then_changes() {
        let Some(git) = find_in_path("git", &["exe"]) else { return };
        let tmp = TempDir::new("look-e2e");
        let repo = tmp.0.join("project-look");
        init_real_repo(&git, &repo);
        fs::write(repo.join("hello.rs"), "fn main() {}\n").unwrap();

        let worker = Worker::start();
        let (tx, rx) = mpsc::channel();
        let repos = Repos::start(
            &worker,
            vec![tmp.0.to_string_lossy().into_owned()],
            Arc::new(move |ev| {
                let _ = tx.send(ev);
            }),
        );

        // Khởi động phải gửi Event::Repos và Event::Project (chưa có changes).
        let mut saw_project = false;
        for _ in 0..2 {
            if let Ok(Event::Project(Some(p))) = rx.recv_timeout(Duration::from_secs(5)) {
                assert_eq!(p.repo.name, "project-look");
                assert_eq!(p.repo.dirty, 1);
                assert!(p.changes.is_empty());
                saw_project = true;
            }
        }
        assert!(saw_project, "khởi động phải gửi Event::Project");

        // Mở thẻ Git -> phải gửi Event::Project kèm danh sách file.
        repos.look(true, true);
        let ev = rx.recv_timeout(Duration::from_secs(5)).expect("look(true, true) phải gửi changes");
        assert!(matches!(ev, Event::Project(Some(p)) if p.changes.len() == 1 && p.changes[0].path == "hello.rs"));
        repos.look(false, false);
        drop(repos);
        clear_readonly(&tmp.0);
    }

    #[test]
    fn commits_are_counted_once_per_store_for_this_user_only() {
        let Some(git) = find_in_path("git", &["exe"]) else { return };
        let tmp = TempDir::new("count-commits");
        let (repo, tree) = (tmp.0.join("repo"), tmp.0.join("tree"));
        init_real_repo(&git, &repo);
        let commit = |dir: &Path, who: &str, when: &str| {
            let date = format!("--date={when}");
            git_ok(&git, dir, &["commit", "--allow-empty", "-m", "x", &date, &format!("--author=A <{who}>")]);
        };
        commit(&repo, "test@example.com", "now");
        commit(&repo, "nguoi-khac@example.com", "now");
        commit(&repo, "test@example.com", "2 days ago");
        // Nhánh khác, chưa gộp, trong một worktree của cùng kho.
        git_ok(&git, &repo, &["worktree", "add", "-b", "other", tree.to_str().unwrap()]);
        commit(&tree, "test@example.com", "now");

        let days = commit_days(&git, &[repo.clone(), tree, tmp.0.join("missing")], &|| false);
        assert_eq!(days.days.len(), COMMIT_DAYS);
        assert_eq!(days.days[COMMIT_DAYS - 3..], [1, 0, 2]);
        assert_eq!(days.top[&days.last_day.unwrap()], [("repo".into(), 2)]);
        clear_readonly(&tmp.0);
    }

    #[test]
    fn unreadable_repo_returns_none_cleanly() {
        let Some(git) = find_in_path("git", &["exe"]) else { return };
        let tmp = TempDir::new("broken-repo");
        let bad = tmp.0.join("broken");
        make_fake_repo(&bad);
        assert!(read_project_at(&git, &bad, true, None).is_none());
    }
}
