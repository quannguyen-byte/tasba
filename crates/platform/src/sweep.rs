#[cfg(test)]
#[test]
fn sweep_guard() {
    assert!(Root::new(std::path::Path::new("C:/"), false, &[]).is_none());
}

pub mod admin;
mod catalog;
mod guard;
#[cfg(test)]
mod tests;
mod volume;
use guard::*;
use pilune_core::{
    msg::{Emit, Event},
    sweep::{Ask, Batch, Config, Row},
};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, atomic::Ordering},
    time::{Duration, Instant},
};
#[derive(Clone)]
enum Kind {
    Files,
    Project(PathBuf, u32),
    Handler(&'static str),
    Bin(Option<Vec<Vec<u8>>>),
    Docker,
}
#[derive(Clone)]
struct Job {
    row: Row,
    roots: Vec<Root>,
    kind: Kind,
}
fn docker(delete: bool, c: &Cancel) -> Option<u64> {
    if ["DOCKER_HOST", "DOCKER_CONTEXT", "BUILDX_BUILDER"]
        .iter()
        .any(|k| std::env::var_os(k).is_some())
    {
        return None;
    }
    let exe = crate::repos::find_in_path("docker", &["exe"])?;
    let run = |args: &[&str]| {
        crate::repos::run_hidden_with_timeout(
            &exe,
            &[&["--host", "npipe:////./pipe/docker_engine"][..], args].concat(),
            None,
            &[],
            Duration::from_secs(25),
            Some(&|| stopped(c)),
        )
    };
    if delete {
        run(&["builder", "prune", "-f"])?;
    }
    let out = run(&["system", "df", "--format", "{{.Type}}|{{.Size}}"])?;
    let s = std::str::from_utf8(&out)
        .ok()?
        .lines()
        .find_map(|x| x.strip_prefix("Build Cache|"))?;
    let i = s.find(|x: char| x.is_ascii_alphabetic())?;
    let scale = match &s[i..] {
        "GB" => 1e9,
        "MB" => 1e6,
        "kB" => 1e3,
        "B" => 1.,
        _ => return None,
    };
    Some((s[..i].parse::<f64>().ok()? * scale) as u64)
}
/// Quyết định dọn Thùng rác: so khớp cả dung lượng lẫn danh sách mục lúc quét, khác thì dừng hẳn.
fn clean_bin_with<R, C>(
    expected: Option<&[Vec<u8>]>,
    scanned_bytes: u64,
    mut read_bytes: R,
    clean: C,
) -> (u64, u64, bool)
where
    R: FnMut() -> Option<u64>,
    C: FnOnce(&[Vec<u8>]) -> crate::widgets::bin::BinCleanOutcome,
{
    use crate::widgets::bin::BinCleanOutcome;
    let Some(before) = read_bytes() else {
        return (0, scanned_bytes, true);
    };
    if before != scanned_bytes {
        return (0, before.max(scanned_bytes), true);
    }
    let Some(items) = expected else {
        return (0, scanned_bytes, true);
    };
    if items.is_empty() {
        return (0, 0, false);
    }
    match clean(items) {
        BinCleanOutcome::Changed => (0, scanned_bytes, true),
        BinCleanOutcome::Failed => (0, scanned_bytes, false),
        BinCleanOutcome::Cleaned => {
            let after = read_bytes().unwrap_or(before);
            (before.saturating_sub(after), 0, false)
        }
    }
}
impl Job {
    fn run(&mut self, delete: bool, current: Option<&str>, c: &Cancel) -> (Row, bool) {
        let mut r = Row {
            pending: false,
            bytes: 0,
            kept: 0,
            files: 0,
            drives: Default::default(),
            top: vec![],
            ..self.row.clone()
        };
        let mut bin_changed = false;
        if stopped(c) {
            return (r, false);
        }
        let amount = match &mut self.kind {
            Kind::Handler(n) => volume::run(n, delete, c),
            Kind::Bin(snapshot) => {
                let size = || crate::widgets::bin::read_bin().map(|b| b.bytes);
                if !delete {
                    let before = size().unwrap_or(0);
                    *snapshot = crate::widgets::bin::snapshot_bin();
                    before
                } else if !stopped(c) {
                    let (freed, kept, changed) = clean_bin_with(
                        snapshot.as_deref(),
                        self.row.bytes,
                        size,
                        crate::widgets::bin::clean_bin_matching,
                    );
                    r.kept += kept;
                    bin_changed = changed;
                    freed
                } else {
                    0
                }
            }
            Kind::Docker => {
                let before = docker(false, c).unwrap_or(0);
                if !delete {
                    before
                } else if before > 0 && !stopped(c) {
                    before.saturating_sub(docker(true, c).unwrap_or(before))
                } else {
                    0
                }
            }
            _ => 0,
        };
        if amount > 0 {
            r.drives
                .insert(crate::widgets::disks::system_drive(), amount);
            r.bytes = amount
        }
        let live_procs = if delete && self.roots.iter().any(|rt| rt.guard_exe.is_some()) {
            Some(crate::clean::processes().ok())
        } else {
            None
        };
        self.roots.retain(|root| {
            if stopped(c) {
                return false;
            }
            if delete
                && let Some(exe) = root.guard_exe
                && catalog::process_running_conservative(
                    live_procs.as_ref().and_then(|p| p.as_deref()),
                    exe,
                )
            {
                return true;
            }
            if let Kind::Project(p, days) = &self.kind
                && delete
                && !catalog::project_ok(
                    p,
                    &root.path.file_name().unwrap_or_default().to_string_lossy(),
                    *days,
                    current,
                    c,
                )
            {
                return false;
            }
            let before = r.bytes;
            root.walk(delete, c, &mut r);
            r.bytes > before
        });
        self.row = r.clone();
        (r, bin_changed)
    }
}
#[derive(Default)]
struct Cache {
    jobs: Vec<Job>,
    admin: Option<admin::Link>,
}
#[derive(Default)]
pub struct Session {
    cancel: Cancel,
    cache: Arc<Mutex<Cache>>,
}
impl Drop for Session {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release)
    }
}
fn background() {
    // SAFETY: Mức ưu tiên thay đổi trên chính luồng nền ngắn hạn.
    unsafe {
        use windows::Win32::System::Threading::*;
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN);
    }
}
impl Session {
    pub fn ask(&mut self, a: Ask, emit: Emit, current: Option<String>) {
        self.cancel.store(true, Ordering::Release);
        if matches!(a, Ask::Forget | Ask::Scan(..)) {
            self.cache = Default::default()
        }
        if matches!(a, Ask::Stop | Ask::Forget) {
            self.cache.lock().unwrap().admin = None;
            return;
        }
        self.cancel = Default::default();
        let c = self.cancel.clone();
        let cache = self.cache.clone();
        crate::worker::aside(move || {
            background();
            let mut b = Batch::default();
            let mut last = Instant::now();
            let flush = |b: &mut Batch, last: &mut Instant, force: bool| {
                if force || last.elapsed() >= Duration::from_millis(200) {
                    if force {
                        std::thread::sleep(
                            Duration::from_millis(200).saturating_sub(last.elapsed()),
                        )
                    }
                    if !stopped(&c) {
                        emit(Event::Sweep(b.clone()))
                    }
                    b.rows.clear();
                    *last = Instant::now()
                }
            };
            match a {
                Ask::Scan(g, cfg, repos) => {
                    b.generation = g;
                    let mut jobs = catalog::list(&cfg, repos, current.as_deref(), &c);
                    b.rows = jobs.iter().map(|j| j.row.clone()).collect();
                    flush(&mut b, &mut last, true);
                    let (tx, rx) = std::sync::mpsc::channel();
                    let queue = Mutex::new(jobs.iter_mut());
                    std::thread::scope(|scope| {
                        let queue = &queue;
                        for _ in 0..2 {
                            let cancel = c.clone();
                            let out = tx.clone();
                            scope.spawn(move || {
                                background();
                                while !stopped(&cancel) {
                                    let Some(j) = queue.lock().unwrap().next() else {
                                        break;
                                    };
                                    let _ = out.send(j.run(false, None, &cancel).0);
                                }
                            });
                        }
                        drop(tx);
                        // Chỗ quét lâu không được giữ chân kết quả của các chỗ đã xong.
                        loop {
                            use std::sync::mpsc::RecvTimeoutError::*;
                            match rx.recv_timeout(Duration::from_millis(200)) {
                                Ok(r) => b.rows.push(r),
                                Err(Disconnected) => break,
                                Err(Timeout) if b.rows.is_empty() => continue,
                                Err(Timeout) => (),
                            }
                            flush(&mut b, &mut last, false)
                        }
                    });
                    if !stopped(&c) {
                        cache.lock().unwrap().jobs = jobs
                    }
                }
                Ask::Admin(g, skip) => {
                    b.generation = g;
                    if let Some(link) = admin::Link::start(&c) {
                        b.rows = link.rows();
                        if !skip.is_empty() && !admin::temp_allowed(&skip) {
                            b.rows.retain(|r| r.id != "admin9");
                        }
                        let mut state = cache.lock().unwrap();
                        if !stopped(&c) {
                            state.admin = Some(link)
                        }
                    } else {
                        b.error = true
                    }
                }
                Ask::Clean(g, ids, project) => {
                    b.generation = g;
                    let Cache { jobs, admin } = std::mem::take(&mut *cache.lock().unwrap());
                    for (i, mut j) in jobs
                        .into_iter()
                        .filter(|j| ids.contains(&j.row.id))
                        .enumerate()
                    {
                        b.fraction = (100 * i / ids.len().max(1)) as u8;
                        if stopped(&c) {
                            return;
                        }
                        b.progress = j.row.name.clone();
                        flush(&mut b, &mut last, i == 0);
                        let size = j.row.bytes;
                        let (r, bin_changed) = j.run(true, project.as_deref(), &c);
                        b.freed += r.bytes;
                        b.kept += size.saturating_sub(r.bytes).max(r.kept);
                        b.bin_changed |= bin_changed;
                    }
                    if let Some(mut link) = admin
                        && ids.iter().any(|x| x.starts_with("admin"))
                        && !stopped(&c)
                    {
                        b.progress = "Windows".into();
                        flush(&mut b, &mut last, false);
                        let expected: u64 = link
                            .rows()
                            .iter()
                            .filter(|r| ids.contains(&r.id))
                            .map(|r| r.bytes)
                            .sum();
                        let freed = link.clean(&ids, &c).unwrap_or(0);
                        b.freed += freed;
                        b.kept += expected.saturating_sub(freed)
                    }
                }
                _ => return,
            }
            b.done = true;
            flush(&mut b, &mut last, true)
        })
    }
}
