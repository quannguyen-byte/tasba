//! Đọc và thay đổi worktree ở luồng nền.
use pilune_core::t;
use crate::{
    repos::{find_in_path, is_remote_or_wsl, run_hidden_with_timeout, tree_status},
    worker,
};
use pilune_core::{
    data::{TreeJob, Worktree},
    msg::{Emit, Event},
};
use std::os::windows::fs::MetadataExt;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

fn git(exe: &Path, root: &Path, args: &[&str]) -> Option<String> {
    git_within(exe, root, args, 10)
}

fn git_within(exe: &Path, root: &Path, args: &[&str], secs: u64) -> Option<String> {
    let data = run_hidden_with_timeout(
        exe,
        args,
        Some(root),
        &[
            ("GIT_OPTIONAL_LOCKS", "0"),
            ("GIT_TERMINAL_PROMPT", "0"),
            ("GIT_NO_LAZY_FETCH", "1"),
        ],
        crate::repos::git_timeout(secs),
        None,
    )?;
    String::from_utf8(data).ok()
}

fn list(exe: &Path, root: &Path) -> Option<Vec<Worktree>> {
    if is_remote_or_wsl(root) {
        return None;
    }
    let raw = git(exe, root, &["worktree", "list", "--porcelain", "-z"])?;
    raw.split("\0\0")
        .filter(|s| !s.is_empty())
        .enumerate()
        .map(|(i, record)| {
            let mut fields = record.split('\0');
            let path = fields.next()?.strip_prefix("worktree ")?.to_owned();
            let mut row = Worktree {
                path,
                block: (i == 0).then(|| t!("Thư mục chính", "Main worktree").into()),
                ..Default::default()
            };
            for field in fields {
                if let Some(head) = field.strip_prefix("HEAD ") {
                    row.head = head.into()
                }
                if let Some(branch) = field.strip_prefix("branch refs/heads/") {
                    row.branch = branch.into()
                }
                if field == "locked" || field.starts_with("locked ") {
                    row.block = Some(t!("Đang khoá", "Locked").into())
                }
                if field.starts_with("prunable ") {
                    row.block = Some(t!("Thiếu thư mục", "Folder missing").into())
                }
            }
            if row.branch.is_empty() {
                row.branch = t!("HEAD tách rời", "Detached HEAD").into();
                row.block = Some(t!("Không có nhánh", "No branch").into())
            }
            Some(row)
        })
        .collect()
}

fn base(exe: &Path, root: &Path) -> Option<String> {
    let remote = git(exe, root, &["symbolic-ref", "refs/remotes/origin/HEAD"]);
    let names = if let Some(name) = remote
        .as_deref()
        .and_then(|r| r.trim().strip_prefix("refs/remotes/origin/"))
    {
        vec![name]
    } else {
        vec!["main", "master"]
    };
    names
        .into_iter()
        .map(|s| format!("refs/heads/{s}"))
        .find(|s| git(exe, root, &["show-ref", "--verify", "--quiet", s]).is_some())
}

pub(crate) fn create(exe: &Path, root: &Path, name: &str) -> bool {
    let Some(main) = base(exe, root) else {
        return false;
    };
    if name.is_empty()
        || name.starts_with('-')
        || name.contains("@{")
        || git(exe, root, &["check-ref-format", "--branch", name]).is_none_or(|s| s.trim_end() != name)
    {
        return false;
    }
    let Some(rows) = list(exe, root) else {
        return false;
    };
    let Some(parent) = rows
        .iter()
        .skip(1)
        .chain(rows.first())
        .map(|r| Path::new(&r.path))
        .filter(|p| !is_remote_or_wsl(p) && p.is_dir())
        .find_map(Path::parent)
    else {
        return false;
    };
    let target = parent.join(name.replace('/', "-"));
    let Some(path) = target.to_str() else {
        return false;
    };
    !target.exists() && git(exe, root, &["worktree", "add", "-b", name, "--", path, &main]).is_some()
}

fn inside(dir: &Path, root: &Path) -> bool {
    let norm = |p: &Path| {
        p.to_string_lossy()
            .replace('/', "\\")
            .trim_start_matches(r"\\?\")
            .to_lowercase()
    };
    Path::new(&norm(dir)).starts_with(norm(root))
}

fn check(exe: &Path, root: &Path, row: &mut Worktree, main: Option<&str>, active: &[PathBuf]) -> Option<&'static str> {
    let path = Path::new(&row.path);
    if is_remote_or_wsl(path)
        || !path.is_dir()
        || fs::symlink_metadata(path).map_or(true, |m| m.file_attributes() & 0x400 != 0)
    {
        return Some(t!("Không đọc được thư mục", "Cannot read folder"));
    }
    if let Some((n, t)) = tree_status(exe, path) {
        row.dirty = Some(n);
        row.changed = t
    }
    let Some(main) = main else {
        return Some(t!("Chưa rõ nhánh chính", "Unknown main branch"));
    };
    if let Some(delta) = git(
        exe,
        root,
        &["rev-list", "--left-right", "--count", &format!("{}...{main}", row.head)],
    ) && let Some((a, b)) = delta.trim().split_once('\t')
        && let (Ok(a), Ok(b)) = (a.parse(), b.parse())
    {
        row.delta = Some((a, b));
        row.merged = a == 0 && format!("refs/heads/{}", row.branch) != main;
    }
    if format!("refs/heads/{}", row.branch) == main {
        return Some(t!("Nhánh chính", "Main branch"));
    }
    if row.block.is_some() {
        return None;
    }
    if row.dirty != Some(0) {
        return Some(if row.dirty.is_none() {
            t!("Chưa kiểm tra được file", "Files unchecked")
        } else {
            t!("Có file chưa commit", "Uncommitted files")
        });
    }
    if active.iter().any(|p| inside(p, path)) {
        return Some(t!("Có tiến trình hoặc agent đang chạy", "Process or agent running"));
    }
    if git(exe, path, &["stash", "list", "-1", "--format=%H"]).is_none_or(|s| !s.is_empty()) {
        return Some(t!("Chưa xác nhận sạch stash", "Stash not verified"));
    }
    if !row.merged
        && git(
            exe,
            root,
            &[
                "for-each-ref",
                "--count=1",
                "--format=%(refname)",
                "--contains",
                &row.head,
                "refs/remotes/",
            ],
        )
        .is_none_or(|s| s.trim().is_empty())
    {
        return Some(t!("Chưa gộp hoặc chưa xác nhận đã đẩy", "Merge or push unverified"));
    }
    None
}

pub(crate) fn inspect(exe: &Path, root: &Path, active: &[PathBuf], cancel: &dyn Fn() -> bool) -> Option<Vec<Worktree>> {
    let mut rows = list(exe, root)?;
    let main = base(exe, root);
    for row in &mut rows {
        if cancel() {
            return None;
        }
        if let Some(reason) = check(exe, root, row, main.as_deref(), active) {
            row.block = Some(reason.into())
        }
    }
    Some(rows)
}

pub(crate) fn remove(exe: &Path, root: &Path, expected: &Worktree, active: &[PathBuf]) -> bool {
    let Some(mut row) = list(exe, root).and_then(|rows| rows.into_iter().find(|r| r.path == expected.path)) else {
        return false;
    };
    row.block.is_none()
        && row.head == expected.head
        && row.branch == expected.branch
        && check(exe, root, &mut row, base(exe, root).as_deref(), active).is_none()
        && (!expected.merged || row.merged)
        // Thư mục có node_modules hay target thì xoá lâu, ngắt giữa chừng là để lại một nửa.
        && git_within(exe, root, &["worktree", "remove", "--", &row.path], 300).is_some()
}

fn size(path: &Path, cancel: &dyn Fn() -> bool) -> Option<u64> {
    let mut stack = vec![path.to_owned()];
    let mut bytes = 0u64;
    while let Some(dir) = stack.pop() {
        if cancel() || fs::symlink_metadata(&dir).ok()?.file_attributes() & 0x400 != 0 {
            return None;
        }
        for e in fs::read_dir(dir).ok()? {
            if cancel() {
                return None;
            }
            let e = e.ok()?;
            if e.file_name() == ".git" {
                continue;
            }
            let m = e.metadata().ok()?;
            if m.file_attributes() & 0x400 != 0 {
                continue;
            }
            if m.is_dir() {
                stack.push(e.path())
            } else {
                bytes = bytes.saturating_add(m.len())
            }
        }
    }
    Some(bytes)
}

pub fn counts(paths: Vec<String>, emit: Emit) {
    worker::aside(move || {
        let Some(exe) = find_in_path("git", &["exe"]) else {
            return;
        };
        let counts = paths
            .iter()
            .filter_map(|p| Some((p.clone(), list(&exe, Path::new(p))?.len())))
            .collect();
        emit(Event::TreeCounts(paths, counts));
    });
}

#[derive(Default)]
pub struct Browser(Arc<AtomicU64>);
impl Browser {
    pub fn run(&self, seq: u64, root: Option<String>, job: TreeJob, t3: bool, emit: Emit) {
        self.0.store(seq, Ordering::Release);
        let Some(root) = root else { return };
        let current = self.0.clone();
        worker::aside(move || {
            let cancel = || current.load(Ordering::Acquire) != seq;
            let root = Path::new(&root);
            let Some(exe) = find_in_path("git", &["exe"]) else {
                emit(Event::Trees(seq, vec![], true));
                return;
            };
            let Some(primary) = list(&exe, root).and_then(|v| v.into_iter().next()) else {
                emit(Event::Trees(seq, vec![], true));
                return;
            };
            let root = Path::new(&primary.path);
            if is_remote_or_wsl(root) {
                emit(Event::Trees(seq, vec![], true));
                return;
            }
            let active = || {
                let mut dirs = crate::dev::process_dirs()?;
                if t3 {
                    dirs.extend(crate::agents::working_dirs()?)
                }
                Some(dirs)
            };
            let ok = match job {
                TreeJob::Read => true,
                TreeJob::Create(name) => create(&exe, root, &name),
                TreeJob::Remove(rows) => rows
                    .iter()
                    .all(|r| active().is_some_and(|dirs| remove(&exe, root, r, &dirs))),
            };
            let dirs = active();
            let Some(mut rows) = inspect(&exe, root, dirs.as_deref().unwrap_or_default(), &cancel) else {
                if !cancel() {
                    emit(Event::Trees(seq, vec![], true))
                }
                return;
            };
            if dirs.is_none() {
                for r in &mut rows {
                    r.block.get_or_insert(t!("Chưa kiểm tra được tiến trình", "Processes unchecked").into());
                }
            }
            let paths: Vec<_> = rows
                .iter()
                .filter(|r| r.dirty.is_some())
                .map(|r| r.path.clone())
                .collect();
            emit(Event::Trees(seq, rows, !ok));
            for path in paths {
                if cancel() {
                    break;
                }
                if let Some(n) = size(Path::new(&path), &cancel) {
                    emit(Event::TreeSize(seq, path, n))
                }
            }
        });
    }
}
