//! Động cơ tải file nhiều kết nối: tự tăng kết nối 4..=16, chia việc lại, ghi thẳng vào `.pilune-part`,
//! lưu trạng thái mỗi 2 giây và tải lại từ đầu khi file trên máy chủ thay đổi.

use pilune_core::{t, tf};
use std::fs::{self, File};
#[cfg(test)]
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::os::windows::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};



use super::name::{self, choose, rename_handle_unique, safe_child_path_with_budget, write_motw};
use super::net::{self, Probe};
use super::state::{
    self, FileId, PART_EXT, RegisteredDownload, STATE_VERSION, SavedState, Segment, crc32_update,
    default_registry_path, delete_by_handle, delete_verified_path, ensure_disk_space,
    initial_segments, lookup_download, open_part_no_follow, open_verified_part,
    part_path_from_state, register_download, state_path_for,
    steal_from, unregister_download, validate_segments,
};

const MAX_RETRIES: usize = 6;
const MAX_RESTARTS: usize = 3;
const READ_BUF_LEN: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    Starting,
    Running,
    Paused,
    Done(PathBuf),
    Failed(String),
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub url: String,
    pub name: String,
    pub phase: Phase,
    pub done: u64,
    pub total: Option<u64>,
    pub speed: u64,
    pub connections: u8,
    pub resumable: bool,
    pub part_path: Option<PathBuf>,
    pub state_path: Option<PathBuf>,
}

#[derive(Clone, Debug)]
pub struct EngineConfig {
    pub initial_conns: usize,
    pub max_conns: usize,
    pub min_chunk: u64,
    pub save_interval: Duration,
    pub scale_interval: Duration,
    pub free_space_override: Option<u64>,
    pub registry_path: Option<PathBuf>,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            initial_conns: 4,
            max_conns: 16,
            min_chunk: 64 * 1024,
            save_interval: Duration::from_secs(2),
            scale_interval: Duration::from_millis(600),
            free_space_override: None,
            registry_path: None,
        }
    }
}

impl EngineConfig {
    pub(crate) fn registry_file(&self) -> PathBuf {
        self.registry_path.clone().unwrap_or_else(default_registry_path)
    }
}

struct Shared {
    url: String,
    dir: PathBuf,
    cfg: EngineConfig,
    pause_req: AtomicBool,
    cancel_req: AtomicBool,
    abort_workers: AtomicBool,
    done_bytes: AtomicU64,
    active_conns: AtomicU8,
    state: Mutex<Inner>,
    on_update: Arc<dyn Fn(Snapshot) + Send + Sync>,
}

struct Inner {
    final_url: String,
    name: String,
    phase: Phase,
    total: Option<u64>,
    speed: u64,
    resumable: bool,
    etag: Option<String>,
    last_modified: Option<String>,
    part_path: Option<PathBuf>,
    state_path: Option<PathBuf>,
    part_file: Option<Arc<File>>,
    part_id: Option<FileId>,
    state_id: Option<FileId>,
    segments: Vec<Segment>,
    assigned: Vec<bool>,
    restart_requested: bool,
    worker_error: Option<String>,
}

impl Shared {
    fn snapshot(&self) -> Snapshot {
        let g = self.state.lock().unwrap();
        Snapshot {
            url: self.url.clone(),
            name: g.name.clone(),
            phase: g.phase.clone(),
            done: self.done_bytes.load(Ordering::Relaxed),
            total: g.total,
            speed: g.speed,
            connections: self.active_conns.load(Ordering::Relaxed),
            resumable: g.resumable,
            part_path: g.part_path.clone(),
            state_path: g.state_path.clone(),
        }
    }

    fn emit(&self) {
        (self.on_update)(self.snapshot());
    }

    fn save_state_now(&self) {
        let (part_file, part_path, part_id, expected_st_id, built) = {
            let g = self.state.lock().unwrap();
            let built = g.state_path.clone().map(|st_path| {
                (
                    st_path,
                    SavedState {
                        version: STATE_VERSION,
                        url: self.url.clone(),
                        final_url: g.final_url.clone(),
                        file_name: g.name.clone(),
                        total: g.total,
                        etag: g.etag.clone(),
                        last_modified: g.last_modified.clone(),
                        resumable: g.resumable,
                        segments: g.segments.clone(),
                    },
                )
            });
            (
                g.part_file.clone(),
                g.part_path.clone(),
                g.part_id,
                g.state_id,
                built,
            )
        };
        let Some((path, saved)) = built else {
            return;
        };
        // Đồng bộ dữ liệu `.pilune-part` xuống đĩa trước khi ghi mốc tiến độ `.pilune-part.json`.
        if let Some(pf) = &part_file
            && pf.sync_all().is_err()
        {
            return;
        }
        // Không thay JSON theo tên. ID hai tệp cố định, chỉ kho riêng quyết định tiến độ.
        if let (Some(pp), Some(pid), Some(sid)) = (part_path, part_id, expected_st_id)
            && state::check_file_id_no_follow(&path, sid)
        {
            let _ = register_download(&self.cfg.registry_file(), RegisteredDownload {
                part_path: pp.to_string_lossy().into_owned(),
                state_path: path.to_string_lossy().into_owned(),
                part_id: pid, state_id: sid, checkpoint: Some(saved),
            });
        }
    }

    fn check_space(&self, needed: u64) -> io::Result<()> {
        if let Some(fake_free) = self.cfg.free_space_override {
            if fake_free < needed {
                return Err(io::Error::new(
                    io::ErrorKind::StorageFull,
                    t!("Không đủ dung lượng trống trên ổ đĩa", "Not enough disk space"),
                ));
            }
            return Ok(());
        }
        ensure_disk_space(&self.dir, needed)
    }

    fn stopped(&self) -> bool {
        self.pause_req.load(Ordering::Acquire) || self.cancel_req.load(Ordering::Acquire)
    }
}

pub struct Job {
    shared: Arc<Shared>,
    handle: Option<JoinHandle<()>>,
}

impl Job {
    pub fn start(
        url: String,
        dir: PathBuf,
        cfg: EngineConfig,
        on_update: Arc<dyn Fn(Snapshot) + Send + Sync>,
    ) -> Self {
        let initial_name = choose(None, &url);
        let shared = Arc::new(Shared {
            url: url.clone(),
            dir,
            cfg,
            pause_req: AtomicBool::new(false),
            cancel_req: AtomicBool::new(false),
            abort_workers: AtomicBool::new(false),
            done_bytes: AtomicU64::new(0),
            active_conns: AtomicU8::new(0),
            state: Mutex::new(Inner {
                final_url: url,
                name: initial_name,
                phase: Phase::Starting,
                total: None,
                speed: 0,
                resumable: false,
                etag: None,
                last_modified: None,
                part_path: None,
                state_path: None,
                part_file: None,
                part_id: None,
                state_id: None,
                segments: Vec::new(),
                assigned: Vec::new(),
                restart_requested: false,
                worker_error: None,
            }),
            on_update,
        });
        let bg = shared.clone();
        let handle = thread::Builder::new()
            .name("pilune-download".into())
            .spawn(move || run_job(&bg, None))
            .ok();
        Self { shared, handle }
    }

    pub fn resume(
        state_path: PathBuf,
        cfg: EngineConfig,
        on_update: Arc<dyn Fn(Snapshot) + Send + Sync>,
    ) -> io::Result<Self> {
        let reg = lookup_download(&cfg.registry_file(), &state_path).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                t!("Lượt tải không có trong kho xác thực của Tasba", "Download missing from Tasba records"),
            )
        })?;
        let saved = reg.progress(&state_path)?;
        let part_path = part_path_from_state(&state_path)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, t!("đường dẫn trạng thái sai", "Invalid state path")))?;
        if !part_path.to_string_lossy().eq_ignore_ascii_case(&reg.part_path) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                t!("Đường dẫn file dở không khớp kho xác thực", "Partial file does not match record"),
            ));
        }
        let part_file = Arc::new(open_verified_part(&part_path, reg.part_id)?);
        let dir = state_path
            .parent()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, t!("thiếu thư mục đích", "No target folder")))?
            .to_path_buf();
        let done = saved.done_bytes();
        let seg_count = saved.segments.len();
        let shared = Arc::new(Shared {
            url: saved.url.clone(),
            dir,
            cfg,
            pause_req: AtomicBool::new(false),
            cancel_req: AtomicBool::new(false),
            abort_workers: AtomicBool::new(false),
            done_bytes: AtomicU64::new(done),
            active_conns: AtomicU8::new(0),
            state: Mutex::new(Inner {
                final_url: saved.final_url.clone(),
                name: saved.file_name.clone(),
                phase: Phase::Starting,
                total: saved.total,
                speed: 0,
                resumable: saved.resumable,
                etag: saved.etag.clone(),
                last_modified: saved.last_modified.clone(),
                part_path: Some(part_path),
                state_path: Some(state_path),
                part_file: Some(part_file),
                part_id: Some(reg.part_id),
                state_id: Some(reg.state_id),
                segments: saved.segments.clone(),
                assigned: vec![false; seg_count],
                restart_requested: false,
                worker_error: None,
            }),
            on_update,
        });
        let bg = shared.clone();
        let handle = thread::Builder::new()
            .name("pilune-download".into())
            .spawn(move || run_job(&bg, Some(saved)))
            .ok();
        Ok(Self { shared, handle })
    }

    pub fn snapshot(&self) -> Snapshot {
        self.shared.snapshot()
    }

    pub fn pause(&self) {
        self.shared.pause_req.store(true, Ordering::Release);
        self.shared.abort_workers.store(true, Ordering::Release);
    }

    pub fn cancel(&self) {
        self.shared.cancel_req.store(true, Ordering::Release);
        self.shared.abort_workers.store(true, Ordering::Release);
    }

    pub fn wait(mut self) -> Snapshot {
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        if self.shared.cancel_req.load(Ordering::Acquire)
            && matches!(self.shared.snapshot().phase, Phase::Paused | Phase::Failed(_)) {
            finish_cancel(&self.shared);
        }
        self.shared.snapshot()
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.shared.pause_req.store(true, Ordering::Release);
        self.shared.abort_workers.store(true, Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn allocate_part_path(
    dir: &Path,
    safe_name: &str,
    reg_path: &Path,
    url: &str,
) -> io::Result<(PathBuf, PathBuf, Arc<File>, FileId, FileId)> {
    const MAX_PART_UTF16: usize = 200;
    for n in 0..10_000u32 {
        let part_name = name::numbered_name(safe_name, n, PART_EXT);
        let part = safe_child_path_with_budget(dir, &part_name, MAX_PART_UTF16)?;
        let st = state_path_for(&part);

        let (part_file, part_id) = match open_part_no_follow(&part, true) {
            Ok(v) => v,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };

        let (mut st_file, state_id) = match open_part_no_follow(&st, true) {
            Ok(pair) => pair,
            Err(e) => {
                let _ = delete_by_handle(&part_file);
                if e.kind() == io::ErrorKind::AlreadyExists { continue; }
                return Err(e);
            }
        };
        let initial = SavedState {
            version: STATE_VERSION, url: url.into(), final_url: url.into(), file_name: part_name.trim_end_matches(PART_EXT).into(),
            total: None, etag: None, last_modified: None, resumable: false, segments: vec![],
        };
        let result = (|| -> io::Result<()> {
            st_file.write_all(&serde_json::to_vec(&initial)?)?;
            st_file.sync_all()?;
            register_download(reg_path, RegisteredDownload {
                part_path: part.to_string_lossy().into_owned(),
                state_path: st.to_string_lossy().into_owned(),
                part_id, state_id, checkpoint: Some(initial),
            })
        })();
        if let Err(e) = result {
            let _ = delete_by_handle(&st_file);
            let _ = delete_by_handle(&part_file);
            return Err(e);
        }
        return Ok((part, st, Arc::new(part_file), part_id, state_id));
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, t!("không tạo được file tạm", "Cannot create temp file")))
}

fn is_strong_etag(etag: &str) -> bool {
    let t = etag.trim();
    t.len() >= 2 && t.starts_with('"') && t.ends_with('"')
}

/// Chỉ nối các đoạn khi có cùng ETag mạnh và kích thước.
fn can_resume_validators(
    old_etag: Option<&str>,
    old_lm: Option<&str>,
    old_total: Option<u64>,
    new_etag: Option<&str>,
    new_lm: Option<&str>,
    new_total: Option<u64>,
) -> bool {
    old_total.is_some() && old_total == new_total
        && old_etag.is_some_and(is_strong_etag) && old_etag == new_etag
        && !matches!((old_lm, new_lm), (Some(a), Some(b)) if a != b)
}

fn validator_changed(
    old_etag: Option<&str>,
    old_lm: Option<&str>,
    old_total: Option<u64>,
    new_etag: Option<&str>,
    new_lm: Option<&str>,
    new_total: Option<u64>,
) -> bool {
    !can_resume_validators(old_etag, old_lm, old_total, new_etag, new_lm, new_total)
}

/// Kiểm tra độ dài, độ phủ không chồng lấn và dấu kiểm CRC32 từng đoạn đã ghi trên chính handle `.pilune-part`.
fn verify_part_integrity(part_file: &File, prev: &SavedState, shared: &Shared) -> bool {
    let Some(total) = prev.total else {
        return false;
    };
    if total == 0 || validate_segments(&prev.segments, prev.total).is_err() {
        return false;
    }
    let Ok(meta) = part_file.metadata() else {
        return false;
    };
    if meta.len() != total {
        return false;
    }
    let mut buf = vec![0u8; READ_BUF_LEN];
    for seg in &prev.segments {
        if seg.cursor == seg.start {
            continue;
        }
        let Some(expected_crc) = seg.crc32 else {
            return false;
        };
        let mut crc = 0u32;
        let mut pos = seg.start;
        while pos < seg.cursor {
            if shared.stopped() { return false; }
            let want = (seg.cursor - pos).min(buf.len() as u64) as usize;
            let Ok(n) = part_file.seek_read(&mut buf[..want], pos) else {
                return false;
            };
            if n == 0 {
                return false;
            }
            crc = crc32_update(crc, &buf[..n]);
            pos += n as u64;
        }
        if crc != expected_crc {
            return false;
        }
    }
    true
}

fn run_job(shared: &Arc<Shared>, mut resumed: Option<SavedState>) {
    if let Err(e) = fs::create_dir_all(&shared.dir) {
        fail(shared, &e.to_string());
        return;
    }
    shared.emit();

    let mut restarts = 0usize;
    loop {
        if shared.cancel_req.load(Ordering::Acquire) {
            finish_cancel(shared);
            return;
        }
        if shared.pause_req.load(Ordering::Acquire) {
            finish_pause(shared);
            return;
        }

        let (mut probe, open_200) = match net::probe_stream(&shared.url, &shared.abort_workers) {
            Ok(p) => p,
            Err(_) if shared.cancel_req.load(Ordering::Acquire) => {
                finish_cancel(shared);
                return;
            }
            Err(_) if shared.pause_req.load(Ordering::Acquire) => {
                finish_pause(shared);
                return;
            }
            Err(e) => {
                fail(shared, &e.to_string());
                return;
            }
        };

        if restarts > 0 || !probe.etag.as_deref().is_some_and(is_strong_etag) {
            probe.resumable = false;
        }
        let can_continue = resumed.take().filter(|prev| {
            let part_file = shared.state.lock().unwrap().part_file.clone();
            let Some(pf) = part_file else {
                return false;
            };
            prev.resumable
                && probe.resumable
                && !prev.segments.is_empty()
                && can_resume_validators(
                    prev.etag.as_deref(),
                    prev.last_modified.as_deref(),
                    prev.total,
                    probe.etag.as_deref(),
                    probe.last_modified.as_deref(),
                    probe.total,
                )
                && verify_part_integrity(&pf, prev, shared)
        });

        if shared.stopped() { continue; }
        let fresh_setup = can_continue.is_none();
        if fresh_setup
            && let Some(total) = probe.total
            && let Err(e) = shared.check_space(total)
        {
            fail(shared, &e.to_string());
            return;
        }

        let part_file = match prepare_state(shared, &probe, can_continue) {
            Ok(pf) => pf,
            Err(e) => {
                fail(shared, &e.to_string());
                return;
            }
        };

        // File 0 byte: hoàn tất ngay.
        if probe.total == Some(0) {
            finalize_done(shared);
            return;
        }

        shared.abort_workers.store(false, Ordering::Release);
        {
            let mut g = shared.state.lock().unwrap();
            g.phase = Phase::Running;
            g.restart_requested = false;
            g.worker_error = None;
        }
        shared.save_state_now();
        shared.emit();

        let outcome = if probe.resumable && probe.total.is_some() {
            drop(open_200);
            run_ranged(shared, &part_file)
        } else {
            run_single(shared, &part_file, open_200)
        };

        match outcome {
            RunOutcome::Done => {
                finalize_done(shared);
                return;
            }
            RunOutcome::Paused => {
                finish_pause(shared);
                return;
            }
            RunOutcome::Cancelled => {
                finish_cancel(shared);
                return;
            }
            RunOutcome::Restart => {
                restarts += 1;
                if restarts > MAX_RESTARTS {
                    fail(shared, t!("File trên máy chủ thay đổi liên tục", "Server file keeps changing"));
                    return;
                }
                shared.abort_workers.store(false, Ordering::Release);
                continue;
            }
            RunOutcome::Failed(msg) => {
                fail(shared, &msg);
                return;
            }
        }
    }
}

fn prepare_state(
    shared: &Shared,
    probe: &Probe,
    resumed: Option<SavedState>,
) -> io::Result<Arc<File>> {
    let mut g = shared.state.lock().unwrap();
    let part_file = match g.part_file.clone() {
        Some(pf) => pf,
        None => {
            let safe_name = choose(probe.content_disposition.as_deref(), &probe.final_url);
            g.name = safe_name.clone();
            let (p, s, pf, pid, sid) =
                allocate_part_path(&shared.dir, &safe_name, &shared.cfg.registry_file(), &shared.url)?;
            g.part_path = Some(p);
            g.state_path = Some(s);
            g.part_file = Some(pf.clone());
            g.part_id = Some(pid);
            g.state_id = Some(sid);
            pf
        }
    };

    g.final_url = probe.final_url.clone();
    g.etag = probe.etag.clone();
    g.last_modified = probe.last_modified.clone();
    g.total = probe.total;
    g.resumable = probe.resumable;

    if let Some(prev) = resumed {
        let done = prev.done_bytes();
        g.segments = prev.segments;
        g.assigned = vec![false; g.segments.len()];
        shared.done_bytes.store(done, Ordering::Release);
    } else {
        // Bắt đầu mới (hoặc tải lại từ đầu khi file máy chủ đổi): cắt sạch chính handle đã giữ, không mở lại theo tên.
        part_file.set_len(0)?;
        if let Some(total) = probe.total
            && probe.resumable
            && total > 0
        {
            part_file.set_len(total)?;
        }

        g.segments = match (probe.resumable, probe.total) {
            (true, Some(total)) if total > 0 => {
                initial_segments(total, shared.cfg.initial_conns, shared.cfg.min_chunk)
            }
            _ => Vec::new(),
        };
        g.assigned = vec![false; g.segments.len()];
        shared.done_bytes.store(0, Ordering::Release);
    }
    Ok(part_file)
}

enum RunOutcome {
    Done,
    Paused,
    Cancelled,
    Restart,
    Failed(String),
}

fn run_ranged(shared: &Arc<Shared>, part_file: &Arc<File>) -> RunOutcome {
    let initial = {
        let g = shared.state.lock().unwrap();
        let open_segs = g.segments.iter().filter(|s| s.remaining() > 0).count();
        open_segs.clamp(1, shared.cfg.initial_conns.max(1)).min(shared.cfg.max_conns.max(1))
    };

    let mut workers: Vec<JoinHandle<()>> = Vec::new();
    for _ in 0..initial {
        workers.push(spawn_worker(shared, part_file));
    }

    let mut last_save = Instant::now();
    let mut last_scale = Instant::now();
    let mut prev_speed_bytes = shared.done_bytes.load(Ordering::Relaxed);
    let mut prev_speed_at = Instant::now();
    let mut baseline_speed: Option<u64> = None;
    let mut scaling_active = shared.cfg.max_conns > initial;
    let mut last_emitted_done = u64::MAX;

    loop {
        thread::sleep(Duration::from_millis(120));

        let now = Instant::now();
        let cur_done = shared.done_bytes.load(Ordering::Relaxed);
        let dt = now.saturating_duration_since(prev_speed_at);
        let speed = if dt.as_millis() >= 200 {
            let delta = cur_done.saturating_sub(prev_speed_bytes);
            let s = (u128::from(delta) * 1_000 / dt.as_millis()) as u64;
            prev_speed_bytes = cur_done;
            prev_speed_at = now;
            s
        } else {
            shared.state.lock().unwrap().speed
        };

        let (all_done, restart, err) = {
            let mut g = shared.state.lock().unwrap();
            g.speed = speed;
            let done_ok = !g.segments.is_empty() && g.segments.iter().all(|s| s.remaining() == 0);
            (done_ok, g.restart_requested, g.worker_error.clone())
        };

        if cur_done != last_emitted_done {
            last_emitted_done = cur_done;
            shared.emit();
        }

        if shared.cancel_req.load(Ordering::Acquire) {
            shared.abort_workers.store(true, Ordering::Release);
            break;
        }
        if shared.pause_req.load(Ordering::Acquire) {
            shared.abort_workers.store(true, Ordering::Release);
            break;
        }
        if restart || err.is_some() || all_done {
            break;
        }

        if last_save.elapsed() >= shared.cfg.save_interval {
            shared.save_state_now();
            last_save = now;
        }

        // Thêm từng kết nối khi tổng tốc độ còn tăng, tối đa `max_conns` (16).
        let active = shared.active_conns.load(Ordering::Relaxed) as usize;
        if scaling_active
            && active < shared.cfg.max_conns
            && last_scale.elapsed() >= shared.cfg.scale_interval
            && speed > 0
        {
            let should_add = match baseline_speed {
                None => true,
                Some(prev) => speed > prev.saturating_add(prev / 20),
            };
            if should_add {
                let has_work = {
                    let g = shared.state.lock().unwrap();
                    g.segments
                        .iter()
                        .any(|s| s.remaining() >= shared.cfg.min_chunk.saturating_mul(2))
                };
                if has_work {
                    baseline_speed = Some(speed);
                    workers.push(spawn_worker(shared, part_file));
                    last_scale = now;
                } else {
                    scaling_active = false;
                }
            } else {
                scaling_active = false;
            }
        }

        if workers.iter().all(JoinHandle::is_finished) {
            break;
        }
    }

    for h in workers {
        let _ = h.join();
    }

    if shared.cancel_req.load(Ordering::Acquire) {
        return RunOutcome::Cancelled;
    }
    if shared.pause_req.load(Ordering::Acquire) {
        return RunOutcome::Paused;
    }
    let g = shared.state.lock().unwrap();
    if g.restart_requested {
        return RunOutcome::Restart;
    }
    if let Some(err) = &g.worker_error {
        return RunOutcome::Failed(err.clone());
    }
    let total = g.total.unwrap_or(0);
    let done = shared.done_bytes.load(Ordering::Relaxed);
    let actual_len = part_file.metadata().map(|m| m.len()).unwrap_or(u64::MAX);
    if validate_segments(&g.segments, g.total).is_ok()
        && g.segments.iter().all(|s| s.remaining() == 0)
        && done == total
        && actual_len == total
    {
        if let Err(e) = part_file.sync_all() {
            return RunOutcome::Failed(tf!("Không đồng bộ được dữ liệu ra ổ đĩa: {e}", "Cannot sync to disk: {e}"));
        }
        RunOutcome::Done
    } else {
        RunOutcome::Failed(t!("Chưa tải đủ dữ liệu", "Download incomplete").into())
    }
}

fn spawn_worker(shared: &Arc<Shared>, part_file: &Arc<File>) -> JoinHandle<()> {
    let s = shared.clone();
    let f = part_file.clone();
    s.active_conns.fetch_add(1, Ordering::AcqRel);
    thread::Builder::new()
        .name("pilune-download-part".into())
        .spawn(move || {
            worker_loop(&s, &f);
            s.active_conns.fetch_sub(1, Ordering::AcqRel);
        })
        .expect("không tạo được luồng tải")
}

fn claim_segment(shared: &Shared) -> Option<usize> {
    let mut g = shared.state.lock().unwrap();
    // Ưu tiên phần chưa ai giữ còn dữ liệu.
    if let Some((idx, _)) = g
        .segments
        .iter()
        .enumerate()
        .find(|(i, s)| !g.assigned[*i] && s.remaining() > 0)
    {
        g.assigned[idx] = true;
        return Some(idx);
    }
    // Hết phần rời thì chia đôi phần còn nhiều nhất đang chạy để làm giúp.
    let new_idx = steal_from(&mut g.segments, shared.cfg.min_chunk)?;
    g.assigned.push(true);
    Some(new_idx)
}

fn release_segment(shared: &Shared, idx: usize) {
    let mut g = shared.state.lock().unwrap();
    if let Some(slot) = g.assigned.get_mut(idx) {
        *slot = false;
    }
}

fn worker_loop(shared: &Shared, file: &File) {
    let mut buf = vec![0u8; READ_BUF_LEN];

    while !shared.abort_workers.load(Ordering::Acquire) {
        let Some(seg_idx) = claim_segment(shared) else {
            return;
        };
        let mut retries = 0usize;
        loop {
            if shared.abort_workers.load(Ordering::Acquire) {
                release_segment(shared, seg_idx);
                return;
            }
            let (url, cursor, end, old_etag, old_lm, old_total) = {
                let g = shared.state.lock().unwrap();
                let seg = &g.segments[seg_idx];
                (
                    g.final_url.clone(),
                    seg.cursor,
                    seg.end,
                    g.etag.clone(),
                    g.last_modified.clone(),
                    g.total,
                )
            };
            if cursor >= end {
                break;
            }

            let resp = match net::open_stream(&url, Some((cursor, end - 1)), &shared.abort_workers) {
                Ok(r) => r,
                Err(_) if shared.abort_workers.load(Ordering::Acquire) => {
                    release_segment(shared, seg_idx);
                    return;
                }
                Err(e) => {
                    retries += 1;
                    if retries > MAX_RETRIES {
                        release_segment(shared, seg_idx);
                        set_worker_error(shared, &e.to_string());
                        return;
                    }
                    thread::sleep(Duration::from_millis(80 * retries as u64));
                    continue;
                }
            };

            // Máy chủ đổi file giữa chừng (ETag, Last-Modified, tổng dung lượng, hoặc không còn trả 206).
            let cr_total = resp.content_range.and_then(|r| r.total);
            if resp.status != 206
                || validator_changed(
                    old_etag.as_deref(),
                    old_lm.as_deref(),
                    old_total,
                    resp.etag.as_deref(),
                    resp.last_modified.as_deref(),
                    cr_total,
                )
            {
                release_segment(shared, seg_idx);
                let mut g = shared.state.lock().unwrap();
                g.restart_requested = true;
                shared.abort_workers.store(true, Ordering::Release);
                return;
            }

            let Some(cr) = resp.content_range else {
                release_segment(shared, seg_idx);
                set_worker_error(shared, t!("Phản hồi 206 thiếu Content-Range", "206 missing Content-Range"));
                return;
            };
            if cr.start != cursor {
                release_segment(shared, seg_idx);
                set_worker_error(shared, t!("Content-Range trả về lệch vị trí", "Wrong Content-Range offset"));
                return;
            }

            let expected_resp_len = cr.end - cr.start + 1;
            if let Some(cl) = resp.content_length
                && cl != expected_resp_len
            {
                release_segment(shared, seg_idx);
                set_worker_error(shared, t!("Content-Length không khớp Content-Range", "Content-Length and Content-Range differ"));
                return;
            }

            let mut resp = resp;
            let mut progressed = false;
            let mut stream_err = false;
            loop {
                let (cur_pos, cur_end) = {
                    let g = shared.state.lock().unwrap();
                    let seg = &g.segments[seg_idx];
                    (seg.cursor, seg.end)
                };
                if cur_pos >= cur_end {
                    break;
                }
                let want = (cur_end - cur_pos).min(buf.len() as u64) as usize;
                match resp.read_chunk(&mut buf[..want], &shared.abort_workers) {
                    Ok(0) => break,
                    Ok(n) => {
                        // Kiểm tra lại biên `end` phòng trường hợp luồng khác vừa chia giúp nửa sau.
                        let write_len = {
                            let g = shared.state.lock().unwrap();
                            let rem = g.segments[seg_idx].end.saturating_sub(cur_pos);
                            (n as u64).min(rem) as usize
                        };
                        if write_len == 0 {
                            break;
                        }
                        if let Err(e) = write_all_at(file, &buf[..write_len], cur_pos) {
                            release_segment(shared, seg_idx);
                            set_worker_error(shared, &e.to_string());
                            return;
                        }
                        {
                            let mut g = shared.state.lock().unwrap();
                            let seg = &mut g.segments[seg_idx];
                            seg.crc32 = Some(crc32_update(seg.crc32.unwrap_or(0), &buf[..write_len]));
                            seg.cursor = cur_pos + write_len as u64;
                        }
                        shared.done_bytes.fetch_add(write_len as u64, Ordering::Relaxed);
                        progressed = true;
                    }
                    Err(_) if shared.abort_workers.load(Ordering::Acquire) => {
                        release_segment(shared, seg_idx);
                        return;
                    }
                    Err(_) => {
                        stream_err = true;
                        break;
                    }
                }
            }

            let remaining = shared.state.lock().unwrap().segments[seg_idx].remaining();
            if remaining == 0 {
                break;
            }
            if shared.abort_workers.load(Ordering::Acquire) {
                release_segment(shared, seg_idx);
                return;
            }
            if progressed && !stream_err {
                retries = 1;
            } else {
                retries += 1;
            }
            if retries > MAX_RETRIES {
                release_segment(shared, seg_idx);
                set_worker_error(shared, t!("Kết nối bị ngắt giữa chừng nhiều lần", "Connection keeps dropping"));
                return;
            }
            thread::sleep(Duration::from_millis(80 * retries as u64));
        }
        release_segment(shared, seg_idx);
    }
}

fn write_all_at(file: &File, mut data: &[u8], mut offset: u64) -> io::Result<()> {
    while !data.is_empty() {
        let written = file.seek_write(data, offset)?;
        if written == 0 {
            return Err(io::Error::new(io::ErrorKind::WriteZero, t!("không ghi được ra ổ đĩa", "Disk write failed")));
        }
        data = &data[written..];
        offset += written as u64;
    }
    Ok(())
}

fn run_single(shared: &Arc<Shared>, part_file: &Arc<File>, existing: Option<net::StreamResp>) -> RunOutcome {
    shared.active_conns.store(1, Ordering::Release);
    let result = run_single_inner(shared, part_file, existing);
    shared.active_conns.store(0, Ordering::Release);
    result
}

fn run_single_inner(shared: &Arc<Shared>, file: &File, existing: Option<net::StreamResp>) -> RunOutcome {
    let url = shared.state.lock().unwrap().final_url.clone();
    let mut resp = match existing {
        Some(r) => r,
        None => match net::open_stream(&url, None, &shared.abort_workers) {
            Ok(r) => r,
            Err(_) if shared.cancel_req.load(Ordering::Acquire) => return RunOutcome::Cancelled,
            Err(_) if shared.pause_req.load(Ordering::Acquire) => return RunOutcome::Paused,
            Err(e) => return RunOutcome::Failed(e.to_string()),
        },
    };
    if resp.status != 200 {
        return RunOutcome::Failed(tf!("máy chủ trả mã HTTP {}", "HTTP {}", resp.status));
    }
    let expected = resp.content_length;
    if let Some(total) = expected {
        if let Err(e) = shared.check_space(total) {
            return RunOutcome::Failed(e.to_string());
        }
        shared.state.lock().unwrap().total = Some(total);
    }

    if let Err(e) = file.set_len(0) {
        return RunOutcome::Failed(e.to_string());
    }

    let mut buf = vec![0u8; READ_BUF_LEN];
    let mut offset = 0u64;
    let mut last_at = Instant::now();
    let mut last_bytes = 0u64;
    let mut last_save = Instant::now();

    loop {
        match resp.read_chunk(&mut buf, &shared.abort_workers) {
            Ok(0) => break,
            Ok(n) => {
                if let Some(exp) = expected
                    && offset.saturating_add(n as u64) > exp
                {
                    return RunOutcome::Failed(t!("Máy chủ gửi thừa dữ liệu so với Content-Length", "Data exceeds Content-Length").into());
                }
                if let Err(e) = write_all_at(file, &buf[..n], offset) {
                    return RunOutcome::Failed(e.to_string());
                }
                offset += n as u64;
                shared.done_bytes.store(offset, Ordering::Relaxed);
                let dt = last_at.elapsed();
                if dt.as_millis() >= 200 {
                    let delta = offset.saturating_sub(last_bytes);
                    let speed = (u128::from(delta) * 1_000 / dt.as_millis()) as u64;
                    shared.state.lock().unwrap().speed = speed;
                    last_bytes = offset;
                    last_at = Instant::now();
                    shared.emit();
                }
                if last_save.elapsed() >= shared.cfg.save_interval {
                    shared.save_state_now();
                    last_save = Instant::now();
                }
            }
            Err(_) if shared.cancel_req.load(Ordering::Acquire) => return RunOutcome::Cancelled,
            Err(_) if shared.pause_req.load(Ordering::Acquire) => return RunOutcome::Paused,
            Err(e) => return RunOutcome::Failed(e.to_string()),
        }
    }

    if let Some(exp) = expected
        && offset != exp
    {
        return RunOutcome::Failed(tf!("Thiếu dữ liệu so với Content-Length ({offset}/{exp})", "Short of Content-Length ({offset}/{exp})"));
    }
    if let Err(e) = file.sync_all() {
        return RunOutcome::Failed(tf!("Không đồng bộ được dữ liệu ra ổ đĩa: {e}", "Cannot sync to disk: {e}"));
    }
    if expected.is_none() {
        shared.state.lock().unwrap().total = Some(offset);
    }
    RunOutcome::Done
}

fn set_worker_error(shared: &Shared, msg: &str) {
    let mut g = shared.state.lock().unwrap();
    if g.worker_error.is_none() {
        g.worker_error = Some(msg.to_string());
    }
    shared.abort_workers.store(true, Ordering::Release);
}

fn finalize_done(shared: &Shared) {
    let (file_name, final_url, part_file, state_path, state_id) = {
        let g = shared.state.lock().unwrap();
        (
            g.name.clone(),
            g.final_url.clone(),
            g.part_file.clone(),
            g.state_path.clone(),
            g.state_id,
        )
    };
    let Some(pf) = part_file else {
        fail(shared, t!("Thiếu handle file tạm để hoàn tất", "Missing temporary file handle"));
        return;
    };
    if let Err(e) = pf.sync_all() {
        fail(shared, &e.to_string());
        return;
    }
    match rename_handle_unique(&pf, &shared.dir, &file_name) {
        Ok(dest) => {
            // Bỏ handle file trước khi gắn MOTW và dọn file trạng thái đã xác minh danh tính.
            {
                let mut g = shared.state.lock().unwrap();
                g.part_file = None;
                g.part_id = None;
                g.state_id = None;
            }
            drop(pf);
            if let Some(st) = &state_path {
                if let Some(sid) = state_id {
                    let _ = delete_verified_path(st, sid);
                }
                unregister_download(&shared.cfg.registry_file(), st);
            }
            // FAT32/exFAT không có ADS: bỏ qua lỗi gắn Zone.Identifier để không hỏng lượt tải.
            let _ = write_motw(&dest, &final_url);
            let final_name = dest
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or(file_name);
            let mut g = shared.state.lock().unwrap();
            g.name = final_name;
            g.speed = 0;
            g.part_path = None;
            g.state_path = None;
            g.phase = Phase::Done(dest);
            drop(g);
            shared.emit();
        }
        Err(e) => fail(shared, &e.to_string()),
    }
}

fn finish_pause(shared: &Shared) {
    shared.save_state_now();
    let part_file = {
        let mut g = shared.state.lock().unwrap();
        g.speed = 0;
        g.phase = Phase::Paused;
        g.part_file.take()
    };
    drop(part_file);
    shared.emit();
}

fn finish_cancel(shared: &Shared) {
    let (part_file, part_path, part_id, st, state_id) = {
        let mut g = shared.state.lock().unwrap();
        g.speed = 0;
        g.phase = Phase::Cancelled;
        (
            g.part_file.take(),
            g.part_path.take(),
            g.part_id.take(),
            g.state_path.take(),
            g.state_id.take(),
        )
    };
    if let Some(pf) = part_file {
        let _ = delete_by_handle(&pf);
        drop(pf);
    } else if let (Some(pp), Some(pid)) = (part_path, part_id) {
        let _ = delete_verified_path(&pp, pid);
    }
    if let Some(st_path) = st {
        if let Some(sid) = state_id {
            let _ = delete_verified_path(&st_path, sid);
        }
        unregister_download(&shared.cfg.registry_file(), &st_path);
    }
    shared.emit();
}

fn fail(shared: &Shared, msg: &str) {
    if !shared.stopped() {
        shared.save_state_now();
    }
    let part_file = {
        let mut g = shared.state.lock().unwrap();
        g.speed = 0;
        g.phase = Phase::Failed(msg.to_string());
        g.part_file.take()
    };
    drop(part_file);
    shared.emit();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, File};
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::path::Path;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
    use std::thread;
    use std::time::Instant;

    use windows::Win32::Security::Cryptography::{
        BCRYPT_ALG_HANDLE, BCRYPT_HASH_HANDLE, BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS,
        BCRYPT_SHA256_ALGORITHM, BCryptCloseAlgorithmProvider, BCryptCreateHash,
        BCryptDestroyHash, BCryptFinishHash, BCryptHashData, BCryptOpenAlgorithmProvider,
    };
    use windows::core::PCWSTR;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new() -> Self {
            static ID: AtomicUsize = AtomicUsize::new(0);
            let p = std::env::temp_dir().join(format!(
                "pilune-dl-eng-{}-{}",
                std::process::id(),
                ID.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&p);
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// SHA-256 phần cứng qua BCrypt để kiểm chứng file 64 MB nhanh ngay cả ở bản debug.
    fn sha256_reader(mut r: impl Read) -> [u8; 32] {
        let mut alg = BCRYPT_ALG_HANDLE::default();
        let mut hash = BCRYPT_HASH_HANDLE::default();
        let mut out = [0u8; 32];
        // SAFETY: Khởi tạo và giải phóng handle BCrypt cục bộ theo cặp khớp nhau.
        unsafe {
            assert!(
                BCryptOpenAlgorithmProvider(
                    &mut alg,
                    BCRYPT_SHA256_ALGORITHM,
                    PCWSTR::null(),
                    BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS(0),
                )
                .is_ok()
            );
            assert!(BCryptCreateHash(alg, &mut hash, None, None, 0).is_ok());
            let mut buf = vec![0u8; 256 * 1024];
            loop {
                let n = r.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                assert!(BCryptHashData(hash, &buf[..n], 0).is_ok());
            }
            assert!(BCryptFinishHash(hash, &mut out, 0).is_ok());
            let _ = BCryptDestroyHash(hash);
            let _ = BCryptCloseAlgorithmProvider(alg, 0);
        }
        out
    }

    fn sha256_file(path: &Path) -> [u8; 32] {
        sha256_reader(File::open(path).unwrap())
    }

    /// Sinh dữ liệu giả định tính theo vị trí byte để kiểm tra file 64 MB mà không tốn RAM lớn cho nguồn.
    fn fill_pattern(seed: u64, offset: u64, out: &mut [u8]) {
        for (i, b) in out.iter_mut().enumerate() {
            let pos = offset + i as u64;
            let mixed = pos.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ seed.wrapping_mul(0xBF58_476D_1CE4_E5B9);
            *b = (mixed ^ (mixed >> 29) ^ (mixed >> 53)) as u8;
        }
    }

    fn sha256_pattern(seed: u64, total: u64) -> [u8; 32] {
        struct PatternReader {
            seed: u64,
            pos: u64,
            total: u64,
        }
        impl Read for PatternReader {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                let left = self.total.saturating_sub(self.pos);
                if left == 0 {
                    return Ok(0);
                }
                let n = (buf.len() as u64).min(left) as usize;
                fill_pattern(self.seed, self.pos, &mut buf[..n]);
                self.pos += n as u64;
                Ok(n)
            }
        }
        sha256_reader(PatternReader { seed, pos: 0, total })
    }

    #[derive(Clone)]
    struct MockCfg {
        total: u64,
        seed: Arc<AtomicU64>,
        etag: Arc<Mutex<String>>,
        last_modified: Arc<Mutex<String>>,
        disposition: Option<String>,
        support_range: bool,
        /// Giới hạn tốc độ mỗi kết nối (byte/giây), 0 là không giới hạn.
        rate_per_conn: u64,
        /// Số lần ngắt kết nối sớm giữa chừng ở các lượt đọc thật (sau lượt hỏi `0-0`).
        drop_after_bytes: Arc<Mutex<Option<(usize, u64)>>>,
        /// Đổi `seed` và `etag` sau `N` yêu cầu Range thật.
        mutate_after_reqs: Arc<Mutex<Option<(usize, u64, String)>>>,
        /// Trả `Content-Length` sai lệch (+delta byte lớn hơn dữ liệu gửi thật).
        bogus_cl_extra: u64,
        /// Số bước chuyển hướng trước khi tới `/file`.
        redirects: usize,
        range_reqs: Arc<AtomicUsize>,
        total_bytes_served: Arc<AtomicU64>,
    }

    impl MockCfg {
        fn new(total: u64) -> Self {
            Self {
                total,
                seed: Arc::new(AtomicU64::new(1)),
                etag: Arc::new(Mutex::new("\"v1\"".into())),
                last_modified: Arc::new(Mutex::new("Fri, 25 Dec 2026 00:00:00 GMT".into())),
                disposition: None,
                support_range: true,
                rate_per_conn: 0,
                drop_after_bytes: Arc::new(Mutex::new(None)),
                mutate_after_reqs: Arc::new(Mutex::new(None)),
                bogus_cl_extra: 0,
                redirects: 0,
                range_reqs: Arc::new(AtomicUsize::new(0)),
                total_bytes_served: Arc::new(AtomicU64::new(0)),
            }
        }
    }

    struct MockServer {
        port: u16,
        stop: Arc<AtomicBool>,
        handle: Option<thread::JoinHandle<()>>,
    }

    impl MockServer {
        fn start(cfg: MockCfg) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            listener.set_nonblocking(true).unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let stop_bg = stop.clone();
            let handle = thread::spawn(move || {
                while !stop_bg.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let cfg = cfg.clone();
                            let stop_conn = stop_bg.clone();
                            thread::spawn(move || handle_conn(stream, cfg, stop_conn));
                        }
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            });
            Self { port, stop, handle: Some(handle) }
        }

        fn url(&self, path: &str) -> String {
            format!("http://127.0.0.1:{}{path}", self.port)
        }
    }

    impl Drop for MockServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }

    fn handle_conn(mut stream: TcpStream, cfg: MockCfg, stop: Arc<AtomicBool>) {
        // Socket chấp nhận từ listener non-blocking trên Windows kế thừa non-blocking -> đặt lại blocking.
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut req_line = String::new();
        if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
            return;
        }
        let path = req_line.split_whitespace().nth(1).unwrap_or("/").to_string();
        let mut range_hdr = None;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" || line == "\n" {
                break;
            }
            if let Some((k, v)) = line.split_once(':')
                && k.trim().eq_ignore_ascii_case("range")
            {
                range_hdr = Some(v.trim().to_string());
            }
        }

        if let Some(rest) = path.strip_prefix("/hop/")
            && let Ok(n) = rest.parse::<usize>()
        {
            let next = if n + 1 < cfg.redirects { format!("/hop/{}", n + 1) } else { "/file.bin".into() };
            let resp = format!("HTTP/1.1 302 Found\r\nLocation: {next}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            let _ = stream.write_all(resp.as_bytes());
            return;
        }

        let is_probe = range_hdr.as_deref() == Some("bytes=0-0");
        if !is_probe && range_hdr.is_some() {
            let count = cfg.range_reqs.fetch_add(1, Ordering::SeqCst) + 1;
            let mut mut_guard = cfg.mutate_after_reqs.lock().unwrap();
            if let Some((at, new_seed, new_etag)) = mut_guard.as_ref()
                && count >= *at
            {
                cfg.seed.store(*new_seed, Ordering::SeqCst);
                *cfg.etag.lock().unwrap() = new_etag.clone();
                *mut_guard = None;
            }
        }

        let seed = cfg.seed.load(Ordering::SeqCst);
        let etag = cfg.etag.lock().unwrap().clone();
        let lm = cfg.last_modified.lock().unwrap().clone();
        let disp = cfg
            .disposition
            .as_ref()
            .map(|d| format!("Content-Disposition: {d}\r\n"))
            .unwrap_or_default();

        let (start, end_incl, status_line, range_line) = if cfg.support_range
            && let Some(r) = range_hdr.as_deref().and_then(|s| s.strip_prefix("bytes="))
            && let Some((a, b)) = r.split_once('-')
            && let Ok(s) = a.parse::<u64>()
        {
            let e = b.parse::<u64>().unwrap_or(cfg.total - 1).min(cfg.total - 1);
            (
                s,
                e,
                "HTTP/1.1 206 Partial Content",
                format!("Content-Range: bytes {s}-{e}/{}\r\nAccept-Ranges: bytes\r\n", cfg.total),
            )
        } else {
            (0, cfg.total.saturating_sub(1), "HTTP/1.1 200 OK", String::new())
        };

        let real_len = if cfg.total == 0 { 0 } else { end_incl - start + 1 };
        let declared_len = if is_probe && cfg.support_range {
            real_len
        } else {
            real_len + cfg.bogus_cl_extra
        };
        let head = format!(
            "{status_line}\r\n{range_line}Content-Length: {declared_len}\r\nETag: {etag}\r\nLast-Modified: {lm}\r\n{disp}Connection: close\r\n\r\n"
        );
        if stream.write_all(head.as_bytes()).is_err() {
            return;
        }

        let drop_limit = if !is_probe {
            let mut g = cfg.drop_after_bytes.lock().unwrap();
            if let Some((left, limit)) = *g {
                if left > 1 {
                    *g = Some((left - 1, limit));
                } else {
                    *g = None;
                }
                Some(limit)
            } else {
                None
            }
        } else {
            None
        };

        let mut sent = 0u64;
        let mut buf = vec![0u8; 32 * 1024];
        let started = Instant::now();
        while sent < real_len && !stop.load(Ordering::Relaxed) {
            if let Some(lim) = drop_limit
                && sent >= lim
            {
                break;
            }
            let mut take = (real_len - sent).min(buf.len() as u64);
            if let Some(lim) = drop_limit {
                take = take.min(lim.saturating_sub(sent));
            }
            let take = take as usize;
            if take == 0 {
                break;
            }
            fill_pattern(seed, start + sent, &mut buf[..take]);
            if stream.write_all(&buf[..take]).is_err() {
                break;
            }
            sent += take as u64;
            cfg.total_bytes_served.fetch_add(take as u64, Ordering::Relaxed);
            if cfg.rate_per_conn > 0 {
                let want = Duration::from_secs_f64(sent as f64 / cfg.rate_per_conn as f64);
                let elapsed = started.elapsed();
                if want > elapsed {
                    thread::sleep(want - elapsed);
                }
            }
        }
    }

    fn noop() -> Arc<dyn Fn(Snapshot) + Send + Sync> {
        Arc::new(|_| {})
    }

    #[test]
    fn downloads_64mb_with_range_and_matches_sha256_and_motw() {
        let dir = TempDir::new();
        let total = 64 * 1024 * 1024;
        let cfg = MockCfg::new(total);
        let srv = MockServer::start(cfg);
        let job = Job::start(srv.url("/big.bin"), dir.0.clone(), EngineConfig::default(), noop());
        let snap = job.wait();
        let Phase::Done(path) = snap.phase else { panic!("phải xong: {snap:?}") };
        assert_eq!(fs::metadata(&path).unwrap().len(), total);
        assert_eq!(sha256_file(&path), sha256_pattern(1, total));
        assert!(!dir.0.join("big.bin.pilune-part").exists());
        assert!(!dir.0.join("big.bin.pilune-part.json").exists());
        let zone = fs::read_to_string(format!("{}:Zone.Identifier", path.display())).unwrap();
        assert!(zone.contains("ZoneId=3"));
    }

    #[test]
    fn falls_back_to_single_connection_without_range() {
        let dir = TempDir::new();
        let total = 2 * 1024 * 1024;
        let mut cfg = MockCfg::new(total);
        cfg.support_range = false;
        let srv = MockServer::start(cfg);
        let job = Job::start(srv.url("/single.bin"), dir.0.clone(), EngineConfig::default(), noop());
        let snap = job.wait();
        let Phase::Done(path) = snap.phase else { panic!("phải xong: {snap:?}") };
        assert!(!snap.resumable);
        assert_eq!(sha256_file(&path), sha256_pattern(1, total));
    }

    #[test]
    fn recovers_from_mid_transfer_disconnect() {
        let dir = TempDir::new();
        let total = 2 * 1024 * 1024;
        let mut cfg = MockCfg::new(total);
        cfg.drop_after_bytes = Arc::new(Mutex::new(Some((2, 128 * 1024))));
        let srv = MockServer::start(cfg);
        let job = Job::start(srv.url("/flaky.bin"), dir.0.clone(), EngineConfig::default(), noop());
        let snap = job.wait();
        let Phase::Done(path) = snap.phase else { panic!("phải tự nối lại sau khi đứt: {snap:?}") };
        assert_eq!(sha256_file(&path), sha256_pattern(1, total));
    }

    #[test]
    fn restarts_cleanly_when_server_file_changes_mid_download() {
        let dir = TempDir::new();
        let total = 2 * 1024 * 1024;
        let mut cfg = MockCfg::new(total);
        cfg.mutate_after_reqs = Arc::new(Mutex::new(Some((2, 2, "\"v2\"".into()))));
        let srv = MockServer::start(cfg);
        let job = Job::start(srv.url("/mutating.bin"), dir.0.clone(), EngineConfig::default(), noop());
        let snap = job.wait();
        let Phase::Done(path) = snap.phase else { panic!("phải tải lại bản mới: {snap:?}") };
        assert_eq!(sha256_file(&path), sha256_pattern(2, total), "không được trộn bản cũ và bản mới");
    }

    #[test]
    fn fails_on_wrong_content_length() {
        let dir = TempDir::new();
        let total = 512 * 1024;
        let mut cfg = MockCfg::new(total);
        cfg.support_range = false;
        cfg.bogus_cl_extra = 4096;
        let srv = MockServer::start(cfg);
        let job = Job::start(srv.url("/bad-cl.bin"), dir.0.clone(), EngineConfig::default(), noop());
        let snap = job.wait();
        assert!(matches!(snap.phase, Phase::Failed(_)), "Content-Length sai phải báo lỗi: {snap:?}");
        assert!(!dir.0.join("bad-cl.bin").exists());
    }

    #[test]
    fn follows_up_to_ten_redirects_and_rejects_eleven() {
        let dir = TempDir::new();
        let mut cfg_ok = MockCfg::new(256 * 1024);
        cfg_ok.redirects = 10;
        let srv_ok = MockServer::start(cfg_ok);
        let snap = Job::start(srv_ok.url("/hop/0"), dir.0.clone(), EngineConfig::default(), noop()).wait();
        let Phase::Done(path) = snap.phase else { panic!("10 chuyển hướng phải đạt: {snap:?}") };
        assert_eq!(sha256_file(&path), sha256_pattern(1, 256 * 1024));

        let mut cfg_too_many = MockCfg::new(256 * 1024);
        cfg_too_many.redirects = 11;
        let srv_bad = MockServer::start(cfg_too_many);
        let snap_bad = Job::start(srv_bad.url("/hop/0"), dir.0.clone(), EngineConfig::default(), noop()).wait();
        assert!(matches!(snap_bad.phase, Phase::Failed(_)), "11 chuyển hướng phải lỗi: {snap_bad:?}");
    }

    #[test]
    fn multiple_connections_beat_single_connection_on_throttled_server() {
        let dir = TempDir::new();
        let total = 1_536 * 1024;
        let mut cfg = MockCfg::new(total);
        cfg.rate_per_conn = 512 * 1024;
        let srv = MockServer::start(cfg);

        let t1 = Instant::now();
        let one_cfg = EngineConfig { initial_conns: 1, max_conns: 1, ..EngineConfig::default() };
        let snap1 = Job::start(srv.url("/one.bin"), dir.0.clone(), one_cfg, noop()).wait();
        let d1 = t1.elapsed();
        assert!(matches!(snap1.phase, Phase::Done(_)));

        let t4 = Instant::now();
        let multi_cfg = EngineConfig {
            initial_conns: 4,
            max_conns: 16,
            scale_interval: Duration::from_millis(250),
            ..EngineConfig::default()
        };
        let job_multi = Job::start(srv.url("/multi.bin"), dir.0.clone(), multi_cfg, noop());
        let snap4 = job_multi.wait();
        let d4 = t4.elapsed();
        let Phase::Done(path) = snap4.phase else { panic!("{snap4:?}") };
        assert_eq!(sha256_file(&path), sha256_pattern(1, total));
        assert!(d4 * 2 < d1, "nhiều kết nối ({d4:?}) phải nhanh hơn rõ rệt so với 1 kết nối ({d1:?})");
    }

    #[test]
    fn pauses_saves_state_and_resumes_after_restart() {
        let dir = TempDir::new();
        let total = 2 * 1024 * 1024;
        let cfg = MockCfg { rate_per_conn: 300 * 1024, ..MockCfg::new(total) };
        let served = cfg.total_bytes_served.clone();
        let srv = MockServer::start(cfg);

        let eng_cfg = EngineConfig { save_interval: Duration::from_millis(150), ..EngineConfig::default() };
        let job = Job::start(srv.url("/resume.bin"), dir.0.clone(), eng_cfg.clone(), noop());
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if job.snapshot().done >= 256 * 1024 {
                break;
            }
            thread::sleep(Duration::from_millis(40));
        }
        job.pause();
        let paused = job.wait();
        assert_eq!(paused.phase, Phase::Paused);
        assert!(paused.done > 0 && paused.done < total, "done={}", paused.done);
        let state_path = paused.state_path.clone().expect("phải có file trạng thái");
        assert!(state_path.exists());
        assert!(paused.part_path.as_ref().unwrap().exists());

        let before_resume = served.load(Ordering::Relaxed);
        let resumed = Job::resume(state_path, eng_cfg, noop()).unwrap().wait();
        let Phase::Done(path) = resumed.phase else { panic!("phải tải tiếp xong: {resumed:?}") };
        assert_eq!(sha256_file(&path), sha256_pattern(1, total));
        let after_resume = served.load(Ordering::Relaxed) - before_resume;
        assert!(
            after_resume < total,
            "tải tiếp không được tải lại từ đầu toàn bộ: served_after={after_resume}, total={total}"
        );
    }

    #[test]
    fn rejects_download_before_starting_when_disk_space_is_insufficient() {
        let dir = TempDir::new();
        let total = 256 * 1024;
        let srv = MockServer::start(MockCfg::new(total));
        let eng_cfg = EngineConfig { free_space_override: Some(1024), ..EngineConfig::default() };
        let snap = Job::start(srv.url("/no-space.bin"), dir.0.clone(), eng_cfg, noop()).wait();
        assert!(matches!(snap.phase, Phase::Failed(_)), "hết ổ đĩa phải báo trước: {snap:?}");
        assert!(!dir.0.join("no-space.bin.pilune-part").exists());
    }

    #[test]
    fn resume_restarts_from_scratch_when_last_modified_changed_while_paused() {
        let dir = TempDir::new();
        let total = 1024 * 1024;
        let cfg = MockCfg { rate_per_conn: 256 * 1024, ..MockCfg::new(total) };
        let seed_ref = cfg.seed.clone();
        let lm_ref = cfg.last_modified.clone();
        let srv = MockServer::start(cfg);

        let eng_cfg = EngineConfig { save_interval: Duration::from_millis(100), ..EngineConfig::default() };
        let job = Job::start(srv.url("/lm.bin"), dir.0.clone(), eng_cfg.clone(), noop());
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if job.snapshot().done >= 128 * 1024 {
                break;
            }
            thread::sleep(Duration::from_millis(30));
        }
        job.pause();
        let paused = job.wait();
        let state_path = paused.state_path.expect("phải có file trạng thái");

        // Đổi Last-Modified và nội dung trên máy chủ trong lúc đang tạm dừng (giữ nguyên ETag).
        seed_ref.store(9, Ordering::SeqCst);
        *lm_ref.lock().unwrap() = "Sat, 26 Dec 2026 00:00:00 GMT".into();

        let resumed = Job::resume(state_path, eng_cfg, noop()).unwrap().wait();
        let Phase::Done(path) = resumed.phase else { panic!("phải tải lại bản mới: {resumed:?}") };
        assert_eq!(sha256_file(&path), sha256_pattern(9, total));
    }

    #[test]
    fn cancel_removes_temp_and_state_files() {
        let dir = TempDir::new();
        let total = 2 * 1024 * 1024;
        let cfg = MockCfg { rate_per_conn: 200 * 1024, ..MockCfg::new(total) };
        let srv = MockServer::start(cfg);

        let job = Job::start(srv.url("/cancel.bin"), dir.0.clone(), EngineConfig::default(), noop());
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if job.snapshot().done > 0 {
                break;
            }
            thread::sleep(Duration::from_millis(30));
        }
        job.cancel();
        let cancelled = job.wait();
        assert_eq!(cancelled.phase, Phase::Cancelled);
        assert!(!dir.0.join("cancel.bin.pilune-part").exists());
        assert!(!dir.0.join("cancel.bin.pilune-part.json").exists());
        assert!(!dir.0.join("cancel.bin").exists());
    }

    #[test]
    fn truncated_part_file_on_resume_does_not_publish_corrupt_file() {
        let dir = TempDir::new();
        let total = 512 * 1024;
        let cfg = MockCfg { rate_per_conn: 200 * 1024, ..MockCfg::new(total) };
        let srv = MockServer::start(cfg);
        let eng_cfg = EngineConfig { save_interval: Duration::from_millis(80), ..EngineConfig::default() };

        let job = Job::start(srv.url("/trunc.bin"), dir.0.clone(), eng_cfg.clone(), noop());
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if job.snapshot().done >= 128 * 1024 {
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
        job.pause();
        let paused = job.wait();
        let part_path = paused.part_path.expect("phải có file dở");
        let state_path = paused.state_path.expect("phải có file trạng thái");

        // Rút ngắn file dở nhưng giữ nguyên JSON: tải tiếp phải phát hiện và tải lại bản nguyên vẹn.
        OpenOptions::new().write(true).open(&part_path).unwrap().set_len(128).unwrap();

        let resumed = Job::resume(state_path, eng_cfg, noop()).unwrap().wait();
        let Phase::Done(path) = resumed.phase else { panic!("phải tải xong: {resumed:?}") };
        assert_eq!(sha256_file(&path), sha256_pattern(1, total), "file công bố không được bị lỗ hổng dữ liệu");
    }

    #[test]
    fn replaced_part_file_is_not_overwritten_on_resume() {
        let dir = TempDir::new();
        let total = 512 * 1024;
        let cfg = MockCfg { rate_per_conn: 200 * 1024, ..MockCfg::new(total) };
        let srv = MockServer::start(cfg);
        let eng_cfg = EngineConfig { save_interval: Duration::from_millis(80), ..EngineConfig::default() };

        let job = Job::start(srv.url("/swap.bin"), dir.0.clone(), eng_cfg.clone(), noop());
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if job.snapshot().done >= 64 * 1024 {
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
        job.pause();
        let paused = job.wait();
        let part_path = paused.part_path.expect("phải có file dở");
        let state_path = paused.state_path.expect("phải có file trạng thái");

        // Di chuyển file dở đi và đặt tài liệu khác vào đúng đường dẫn đó.
        let moved = dir.0.join("moved.tmp");
        fs::rename(&part_path, &moved).unwrap();
        let user_data = b"TAI-LIEU-QUAN-TRONG-KHONG-DUOC-GHI-DE";
        fs::write(&part_path, user_data).unwrap();

        let res = Job::resume(state_path, eng_cfg, noop());
        if let Ok(j) = res {
            let _ = j.wait();
        }
        assert_eq!(
            fs::read(&part_path).unwrap(),
            user_data,
            "tiếp tục tải không được ghi đè hoặc cắt file bị thay thế"
        );
    }

    #[test]
    fn concurrent_same_name_downloads_do_not_corrupt_each_other() {
        let dir = TempDir::new();
        let total = 256 * 1024;
        let cfg1 = MockCfg::new(total);
        let cfg2 = MockCfg { seed: Arc::new(AtomicU64::new(7)), ..MockCfg::new(total) };
        let srv1 = MockServer::start(cfg1);
        let srv2 = MockServer::start(cfg2);

        let j1 = Job::start(srv1.url("/same.bin"), dir.0.clone(), EngineConfig::default(), noop());
        let j2 = Job::start(srv2.url("/same.bin"), dir.0.clone(), EngineConfig::default(), noop());
        let s1 = j1.wait();
        let s2 = j2.wait();
        let Phase::Done(p1) = s1.phase else { panic!("j1 phải xong: {s1:?}") };
        let Phase::Done(p2) = s2.phase else { panic!("j2 phải xong: {s2:?}") };
        assert_ne!(p1, p2);
        assert_eq!(sha256_file(&p1), sha256_pattern(1, total));
        assert_eq!(sha256_file(&p2), sha256_pattern(7, total));
    }

    #[test]
    fn allocate_part_path_is_exclusive_and_never_truncates_existing() {
        let dir = TempDir::new();
        let reg = dir.0.join("reg.json");
        let existing = dir.0.join("doc.pdf.pilune-part");
        fs::write(&existing, b"EXISTING-DATA").unwrap();
        let (p1, s1, f1, _, _) = allocate_part_path(&dir.0, "doc.pdf", &reg, "https://example.com/doc.pdf").unwrap();
        let (p2, s2, f2, _, _) = allocate_part_path(&dir.0, "doc.pdf", &reg, "https://example.com/doc.pdf").unwrap();
        assert_ne!(p1, existing);
        assert_ne!(p2, existing);
        assert_ne!(p1, p2);
        assert_ne!(s1, s2);
        assert_eq!(fs::read(&existing).unwrap(), b"EXISTING-DATA");
        drop((f1, f2));
    }

    #[test]
    fn cancel_after_pause_cleans_owned_pair() {
        let dir = TempDir::new();
        let srv = MockServer::start(MockCfg { rate_per_conn: 128 * 1024, ..MockCfg::new(2 * 1024 * 1024) });
        let job = Job::start(srv.url("/pause.bin"), dir.0.clone(), EngineConfig::default(), noop());
        let end = Instant::now() + Duration::from_secs(8);
        while job.snapshot().part_path.is_none() && Instant::now() < end { thread::sleep(Duration::from_millis(20)); }
        job.pause();
        while job.snapshot().phase != Phase::Paused && Instant::now() < end { thread::sleep(Duration::from_millis(20)); }
        let paused = job.snapshot();
        assert_eq!(paused.phase, Phase::Paused);
        job.cancel();
        assert_eq!(job.wait().phase, Phase::Cancelled);
        assert!(!paused.part_path.unwrap().exists() && !paused.state_path.unwrap().exists());
    }

    #[test]
    fn resume_requires_matching_strong_validator() {
        assert!(!can_resume_validators(None, None, Some(100), None, None, Some(100)));
        assert!(!can_resume_validators(Some("W/\"1\""), None, Some(100), Some("W/\"1\""), None, Some(100)));
        assert!(!can_resume_validators(Some("\"v1\""), None, Some(100), None, None, Some(100)));
        assert!(can_resume_validators(Some("\"v1\""), None, Some(100), Some("\"v1\""), None, Some(100)));
        assert!(!can_resume_validators(None, Some("Fri, 25 Dec 2026 00:00:00 GMT"), Some(100), None, Some("Fri, 25 Dec 2026 00:00:00 GMT"), Some(100)));
    }
}
