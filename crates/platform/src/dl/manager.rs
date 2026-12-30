//! Điều phối tiện ích Tải xuống: nối bộ tải Pilune, cầu nối hyperdownload và đọc clipboard khi mở thẻ.
//! Khi không có lượt tải và thẻ đang đóng: không có luồng nền, không có nhịp hỏi.

use pilune_core::{t, tf};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pilune_core::config::Config;
use pilune_core::data::DownloadDone;
use pilune_core::msg::{Emit, Event};
use pilune_core::widget::Data;
use pilune_core::widget::downloads::{
    Ask, Data as DlData, Item, ItemStatus, Origin, clipboard_link,
};
use windows::Win32::Foundation::HGLOBAL;
use windows::Win32::System::DataExchange::{
    CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW,
};
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::core::w;

use super::engine::{EngineConfig, Job, Phase, Snapshot};
use super::hyper::{self, Client as HyperClient, HyperDownload, HyperStatus};
use super::state::{self, STATE_EXT};
use crate::desktop;
use crate::downloads::downloads_folder;
use crate::http;
use crate::worker::{PollHandle, Worker};

const MAX_TORRENT_BYTES: usize = 10 * 1024 * 1024;
const MAX_CLIP_BYTES: usize = 16 * 1024;

struct LocalEntry {
    id: String,
    dir: PathBuf,
    snapshot: Snapshot,
    job: Option<Job>,
}

struct Inner {
    dir: PathBuf,
    via_hyper: bool,
    card_open: bool,
    next_id: u64,
    local: Vec<LocalEntry>,
    hyper_items: Vec<HyperDownload>,
    hyper_running: bool,
    seen_hyper_active: HashSet<String>,
    emitted_done: HashSet<String>,
    scanned_dir: Option<PathBuf>,
    last_snapshot: Option<(Vec<Item>, bool)>,
    rpc_override: Option<PathBuf>,
    read_clipboard: fn() -> Option<String>,
    engine_cfg: EngineConfig,
}

impl Inner {
    fn discover_hyper(&self) -> Option<HyperClient> {
        match &self.rpc_override {
            Some(path) => HyperClient::from_rpc_file(path).ok(),
            None => HyperClient::discover(),
        }
    }

    fn has_active_hyper(&self) -> bool {
        self.hyper_items
            .iter()
            .any(|h| matches!(h.status, HyperStatus::Active))
    }

    fn needs_hyper_poll(&self) -> bool {
        self.card_open || self.has_active_hyper()
    }

    fn build_items(&self) -> Vec<Item> {
        let mut out = Vec::with_capacity(self.local.len() + self.hyper_items.len());
        for entry in &self.local {
            let s = &entry.snapshot;
            let (status, path) = match &s.phase {
                Phase::Starting => (ItemStatus::Starting, None),
                Phase::Running => (ItemStatus::Running, None),
                Phase::Paused => (ItemStatus::Paused, None),
                Phase::Done(p) => (ItemStatus::Done, Some(p.to_string_lossy().into_owned())),
                Phase::Failed(err) => (ItemStatus::Failed(err.clone()), None),
                Phase::Cancelled => continue,
            };
            let eta_secs = if status == ItemStatus::Running && s.speed > 0 {
                s.total.map(|t| t.saturating_sub(s.done) / s.speed)
            } else {
                None
            };
            out.push(Item {
                id: entry.id.clone(),
                origin: Origin::Pilune,
                name: s.name.clone(),
                status,
                done: s.done,
                total: s.total,
                speed: s.speed,
                eta_secs,
                path,
                dir: entry.dir.to_string_lossy().into_owned(),
                seeding: false,
            });
        }
        for h in &self.hyper_items {
            let (status, seeding) = match &h.status {
                HyperStatus::Active => (ItemStatus::Running, false),
                HyperStatus::Seeding => (ItemStatus::Done, true),
                HyperStatus::Paused => (ItemStatus::Paused, false),
                HyperStatus::Complete => (ItemStatus::Done, false),
                HyperStatus::Error(err) => (ItemStatus::Failed(err.clone()), false),
                HyperStatus::Removed => continue,
            };
            out.push(Item {
                id: format!("hd:{}", h.gid),
                origin: Origin::HyperDownload,
                name: h.name.clone(),
                status,
                done: h.done,
                total: h.total,
                speed: h.speed,
                eta_secs: h.eta_secs,
                path: h.path.clone(),
                dir: h.dir.clone(),
                seeding,
            });
        }
        // Đang chạy / tạm dừng lên trên, xong / lỗi xuống dưới, giữ thứ tự ổn định trong từng nhóm.
        out.sort_by_key(|item| match item.status {
            ItemStatus::Starting | ItemStatus::Running => 0u8,
            ItemStatus::Paused => 1,
            ItemStatus::Failed(_) => 2,
            ItemStatus::Done => 3,
        });
        out
    }

    fn publish(&mut self, emit: &Emit) {
        let items = self.build_items();
        let next = (items.clone(), self.hyper_running);
        if self.last_snapshot.as_ref() != Some(&next) {
            self.last_snapshot = Some(next);
            emit(Event::Widget(Data::Downloads(DlData::Snapshot {
                items,
                hyper_running: self.hyper_running,
            })));
        }
    }
}

struct Shared {
    worker: Worker,
    emit: Emit,
    inner: Mutex<Inner>,
    poll: Mutex<Option<PollHandle>>,
    hyper_busy: AtomicBool,
}

impl Shared {
    fn sync_poll(self: &Arc<Self>) {
        let want = self.inner.lock().unwrap().needs_hyper_poll();
        let mut guard = self.poll.lock().unwrap();
        if want && guard.is_none() {
            let s = self.clone();
            *guard = Some(self.worker.every(1, move || poll_hyper(&s)));
        } else if !want && guard.is_some() {
            *guard = None;
        }
    }
}

pub struct Manager {
    shared: Arc<Shared>,
}

impl Manager {
    pub fn new(worker: Worker, emit: Emit, config: &Config) -> Self {
        Self::new_with(worker, emit, config, None, read_clipboard_text, EngineConfig::default())
    }

    fn new_with(
        worker: Worker,
        emit: Emit,
        config: &Config,
        rpc_override: Option<PathBuf>,
        read_clipboard: fn() -> Option<String>,
        engine_cfg: EngineConfig,
    ) -> Self {
        let dir = resolve_dir(&config.downloads.folder);
        Self {
            shared: Arc::new(Shared {
                worker,
                emit,
                inner: Mutex::new(Inner {
                    dir,
                    via_hyper: config.downloads.use_hyperdownload,
                    card_open: false,
                    next_id: 1,
                    local: Vec::new(),
                    hyper_items: Vec::new(),
                    hyper_running: false,
                    seen_hyper_active: HashSet::new(),
                    emitted_done: HashSet::new(),
                    scanned_dir: None,
                    last_snapshot: None,
                    rpc_override,
                    read_clipboard,
                    engine_cfg,
                }),
                poll: Mutex::new(None),
                hyper_busy: AtomicBool::new(false),
            }),
        }
    }

    /// Gọi khi thẻ `downloads` mở hoặc đóng. Thẻ đóng và không có lượt tải thì dừng hẳn mọi nhịp hỏi.
    pub fn want(&mut self, card_open: bool) {
        let just_opened = {
            let mut g = self.shared.inner.lock().unwrap();
            let was = g.card_open;
            g.card_open = card_open;
            card_open && !was
        };
        if just_opened {
            let s = self.shared.clone();
            self.shared.worker.run(move || {
                // Đọc liên kết đang có trong clipboard (chỉ đọc, không ghi, không tự tải).
                let clip_fn = s.inner.lock().unwrap().read_clipboard;
                let link = clip_fn().and_then(|t| clipboard_link(&t));
                if link.is_some() {
                    (s.emit)(Event::Widget(Data::Downloads(DlData::Clipboard(link))));
                }
                scan_saved_states(&s);
                poll_hyper(&s);
            });
        }
        self.shared.sync_poll();
    }

    pub fn config(&mut self, config: &Config) {
        let new_dir = resolve_dir(&config.downloads.folder);
        let mut g = self.shared.inner.lock().unwrap();
        let dir_changed = g.dir != new_dir;
        g.dir = new_dir;
        g.via_hyper = config.downloads.use_hyperdownload;
        let open = g.card_open;
        if dir_changed {
            g.scanned_dir = None;
        }
        drop(g);
        if dir_changed && open {
            let s = self.shared.clone();
            self.shared.worker.run(move || scan_saved_states(&s));
        }
    }

    pub fn ask(&mut self, what: Ask) {
        let s = self.shared.clone();
        match what {
            Ask::Start(url) => self.shared.worker.slow(move || start_download(&s, url)),
            Ask::Pause(id) => self.shared.worker.run(move || pause_download(&s, &id)),
            Ask::Resume(id) => self.shared.worker.slow(move || resume_download(&s, &id)),
            Ask::Cancel(id) => self.shared.worker.run(move || cancel_download(&s, &id)),
            Ask::OpenFolder => {
                let dir = self.shared.inner.lock().unwrap().dir.clone();
                self.shared.worker.run(move || {
                    let _ = fs::create_dir_all(&dir);
                    desktop::open_file(&dir);
                });
            }
        }
    }

    #[cfg(test)]
    fn is_polling_hyper(&self) -> bool {
        self.shared.poll.lock().unwrap().is_some()
    }
}

impl Drop for Manager {
    fn drop(&mut self) {
        *self.shared.poll.lock().unwrap() = None;
        // Tạm dừng các lượt tải cục bộ đang chạy để lưu `.pilune-part.json` trước khi đóng.
        let jobs: Vec<Job> = {
            let mut g = self.shared.inner.lock().unwrap();
            g.local.iter_mut().filter_map(|e| e.job.take()).collect()
        };
        for job in jobs {
            job.pause();
            drop(job);
        }
    }
}

fn resolve_dir(configured: &str) -> PathBuf {
    let trimmed = configured.trim();
    if !trimmed.is_empty() {
        return PathBuf::from(trimmed);
    }
    downloads_folder().unwrap_or_else(std::env::temp_dir)
}

fn scan_saved_states(shared: &Arc<Shared>) {
    let (dir, reg_path) = {
        let mut g = shared.inner.lock().unwrap();
        if g.scanned_dir.as_ref() == Some(&g.dir) {
            return;
        }
        g.scanned_dir = Some(g.dir.clone());
        (g.dir.clone(), g.engine_cfg.registry_file())
    };
    let Ok(entries) = fs::read_dir(&dir) else {
        return;
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if !name_str.ends_with(STATE_EXT) {
            continue;
        }
        let Some(part_path) = state::part_path_from_state(&path) else { continue };
        if let Some(reg) = state::lookup_download(&reg_path, &path)
            && part_path.to_string_lossy().eq_ignore_ascii_case(&reg.part_path)
            && state::check_file_id_no_follow(&part_path, reg.part_id)
            && let Ok(saved) = reg.progress(&path)
        {
            found.push((path, Some(part_path), saved));
        } else if fs::symlink_metadata(&part_path).is_ok_and(|m| m.is_file())
            && let Ok(mut saved) = state::load(&path)
            && http::parse_url(&saved.url).is_ok()
        {
            // Cặp cũ chỉ cho phép tải mới sau khi bấm, không nhận quyền ghi hay xoá.
            saved.file_name = tf!("Tải lại từ đầu · {}", "Restart · {}", saved.file_name);
            saved.segments.clear();
            saved.resumable = false;
            found.push((path, None, saved));
        }
    }
    if found.is_empty() {
        return;
    }
    let mut g = shared.inner.lock().unwrap();
    for (state_path, part_path, saved) in found {
        if g.local
            .iter()
            .any(|e| e.snapshot.state_path.as_ref() == Some(&state_path))
        {
            continue;
        }
        let id = format!("p-{}", g.next_id);
        g.next_id += 1;
        let done = saved.done_bytes();
        g.local.push(LocalEntry {
            id,
            dir: dir.clone(),
            snapshot: Snapshot {
                url: saved.url,
                name: saved.file_name,
                phase: Phase::Paused,
                done,
                total: saved.total,
                speed: 0,
                connections: 0,
                resumable: saved.resumable,
                part_path,
                state_path: Some(state_path),
            },
            job: None,
        });
    }
    g.publish(&shared.emit);
}

fn poll_hyper(shared: &Arc<Shared>) {
    if shared.hyper_busy.swap(true, Ordering::AcqRel) {
        return;
    }
    let client = shared.inner.lock().unwrap().discover_hyper();
    let result = client.and_then(|c| c.list().ok());

    let mut finished_events = Vec::new();
    {
        let mut g = shared.inner.lock().unwrap();
        match result {
            Some(list) => {
                g.hyper_running = true;
                // Chỉ bỏ ID sau khi đã đọc được danh sách mới từ HyperDownload.
                let live: HashSet<_> = list.iter().map(|item| item.gid.as_str()).collect();
                g.seen_hyper_active.retain(|k| k.strip_prefix("hd:").is_some_and(|id| live.contains(id)));
                g.emitted_done.retain(|k| k.strip_prefix("hd:").is_none_or(|id| live.contains(id)));
                for item in &list {
                    let key = format!("hd:{}", item.gid);
                    match item.status {
                        HyperStatus::Active => {
                            g.seen_hyper_active.insert(key);
                        }
                        HyperStatus::Complete | HyperStatus::Seeding
                            if g.seen_hyper_active.remove(&key) && !g.emitted_done.contains(&key) =>
                        {
                            g.emitted_done.insert(key);
                            let path = item.path.clone().unwrap_or_else(|| item.dir.clone());
                            finished_events.push(DownloadDone { name: item.name.clone(), path });
                        }
                        _ => {}
                    }
                }
                g.hyper_items = list;
            }
            None => {
                g.hyper_running = false;
                g.hyper_items.clear();
            }
        }
        g.publish(&shared.emit);
    }
    shared.hyper_busy.store(false, Ordering::Release);
    for done in finished_events {
        (shared.emit)(Event::Widget(Data::Downloads(DlData::Finished(done))));
    }
    shared.sync_poll();
}

fn emit_notice(shared: &Shared, msg: impl Into<String>) {
    (shared.emit)(Event::Widget(Data::Downloads(DlData::Notice(msg.into()))));
}

fn start_download(shared: &Arc<Shared>, raw_url: String) {
    let input = raw_url.trim().trim_matches('"').to_string();
    if input.is_empty() {
        return;
    }

    let (dir, via_hyper, client, engine_cfg) = {
        let g = shared.inner.lock().unwrap();
        (g.dir.clone(), g.via_hyper, g.discover_hyper(), g.engine_cfg.clone())
    };
    let dir_str = dir.to_string_lossy().into_owned();
    let dir_opt = (!dir_str.is_empty()).then_some(dir_str.as_str());

    if hyper::is_magnet(&input) || hyper::is_torrent_target(&input) {
        let Some(client) = client else {
            emit_notice(shared, t!("Liên kết magnet và .torrent cần hyperdownload đang chạy (chưa hỗ trợ tải trực tiếp).", "Magnet and .torrent links require hyperdownload to be running"));
            return;
        };
        let res = if hyper::is_magnet(&input) {
            client.add_uri(&input, dir_opt)
        } else {
            send_torrent(&client, &input, dir_opt)
        };
        match res {
            Ok(_) => {
                poll_hyper(shared);
                shared.sync_poll();
            }
            Err(_) => {
                emit_notice(shared, t!("Không gửi được torrent tới hyperdownload. Hãy kiểm tra hyperdownload đang chạy.", "Could not send torrent. Check that hyperdownload is running"));
            }
        }
        return;
    }

    if http::parse_url(&input).is_err() {
        emit_notice(shared, t!("Liên kết không hợp lệ. Chỉ hỗ trợ http, https, magnet hoặc .torrent.", "Invalid link. Use http, https, magnet or .torrent"));
        return;
    }

    if via_hyper
        && let Some(client) = client
        && client.add_uri(&input, dir_opt).is_ok()
    {
        poll_hyper(shared);
        shared.sync_poll();
        return;
    }

    // Tải bằng bộ tải nhiều kết nối của Pilune.
    let id = {
        let mut g = shared.inner.lock().unwrap();
        let id = format!("p-{}", g.next_id);
        g.next_id += 1;
        id
    };
    let cb = make_job_callback(shared, &id);
    let job = Job::start(input, dir.clone(), engine_cfg, cb);
    let snap = job.snapshot();
    {
        let mut g = shared.inner.lock().unwrap();
        g.local.push(LocalEntry { id, dir, snapshot: snap, job: Some(job) });
        g.publish(&shared.emit);
    }
}

fn send_torrent(client: &HyperClient, target: &str, dir: Option<&str>) -> std::io::Result<String> {
    let is_http = target.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("http://"))
        || target.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("https://"));
    if is_http {
        let reply = http::get(target, MAX_TORRENT_BYTES, Duration::from_secs(15))?;
        if !(200..300).contains(&reply.status) {
            return Err(std::io::Error::other(format!("HTTP {}", reply.status)));
        }
        let hint = super::name::from_url(target);
        client.add_torrent(&reply.body, hint.as_deref(), dir)
    } else {
        let p = Path::new(target);
        let meta = fs::metadata(p)?;
        if meta.len() as usize > MAX_TORRENT_BYTES {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, t!("file torrent quá lớn", "Torrent too large")));
        }
        let bytes = fs::read(p)?;
        let hint = p.file_name().map(|s| s.to_string_lossy().into_owned());
        client.add_torrent(&bytes, hint.as_deref(), dir)
    }
}

fn make_job_callback(shared: &Arc<Shared>, id: &str) -> Arc<dyn Fn(Snapshot) + Send + Sync> {
    let s = shared.clone();
    let entry_id = id.to_string();
    Arc::new(move |snap| {
        let mut done_notice = None;
        {
            let mut g = s.inner.lock().unwrap();
            let done_key = entry_id.clone();
            if let Phase::Done(path) = &snap.phase
                && g.emitted_done.insert(done_key)
            {
                done_notice = Some(DownloadDone {
                    name: snap.name.clone(),
                    path: path.to_string_lossy().into_owned(),
                });
            }
            if let Some(entry) = g.local.iter_mut().find(|e| e.id == entry_id) {
                // Giữ nguyên `entry.job` ở đây để không gọi `join()` ngay trên chính luồng của `Job`.
                entry.snapshot = snap;
            }
            g.publish(&s.emit);
        }
        if let Some(done) = done_notice {
            (s.emit)(Event::Widget(Data::Downloads(DlData::Finished(done))));
        }
    })
}

fn pause_download(shared: &Arc<Shared>, id: &str) {
    if let Some(gid) = id.strip_prefix("hd:") {
        let client = shared.inner.lock().unwrap().discover_hyper();
        if let Some(c) = client
            && c.pause(gid).is_ok()
        {
            poll_hyper(shared);
        }
        return;
    }
    let g = shared.inner.lock().unwrap();
    if let Some(entry) = g.local.iter().find(|e| e.id == id)
        && let Some(job) = &entry.job
    {
        job.pause();
    }
}

fn resume_download(shared: &Arc<Shared>, id: &str) {
    if let Some(gid) = id.strip_prefix("hd:") {
        let client = shared.inner.lock().unwrap().discover_hyper();
        if let Some(c) = client
            && c.unpause(gid).is_ok()
        {
            poll_hyper(shared);
            shared.sync_poll();
        }
        return;
    }

    let (old_job, state_path, url, dir, cfg) = {
        let mut g = shared.inner.lock().unwrap();
        let cfg = g.engine_cfg.clone();
        let Some(entry) = g.local.iter_mut().find(|e| e.id == id) else {
            return;
        };
        if matches!(entry.snapshot.phase, Phase::Starting | Phase::Running | Phase::Done(_)) {
            return;
        }
        (
            entry.job.take(),
            entry.snapshot.part_path.as_ref().and(entry.snapshot.state_path.clone()),
            entry.snapshot.url.clone(),
            entry.dir.clone(),
            cfg,
        )
    };
    // Đợi luồng cũ thoát hẳn trước khi mở lại cùng file `.pilune-part`.
    drop(old_job);

    let cb = make_job_callback(shared, id);
    let started = match state_path {
        Some(st) if st.exists() => match Job::resume(st, cfg.clone(), cb.clone()) {
            Ok(j) => j,
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                emit_notice(
                    shared,
                    t!("File tải dở đã bị thay thế hoặc không thuộc lượt tải này, không tiếp tục để tránh ghi đè.", "Partial file changed or belongs to another download. Stopped to avoid overwriting it"),
                );
                return;
            }
            Err(_) => Job::start(url, dir, cfg, cb),
        },
        _ => Job::start(url, dir, cfg, cb),
    };
    let snap = started.snapshot();
    let mut g = shared.inner.lock().unwrap();
    if let Some(entry) = g.local.iter_mut().find(|e| e.id == id) {
        entry.snapshot = snap;
        entry.job = Some(started);
    }
    g.publish(&shared.emit);
}

fn cancel_download(shared: &Arc<Shared>, id: &str) {
    if let Some(gid) = id.strip_prefix("hd:") {
        let (client, finished) = {
            let g = shared.inner.lock().unwrap();
            let fin = g
                .hyper_items
                .iter()
                .find(|h| h.gid == gid)
                .is_some_and(|h| matches!(h.status, HyperStatus::Complete | HyperStatus::Error(_) | HyperStatus::Removed));
            (g.discover_hyper(), fin)
        };
        if let Some(c) = client
            && c.remove(gid, finished).is_ok()
        {
            poll_hyper(shared);
        }
        return;
    }

    let (removed, reg_path) = {
        let mut g = shared.inner.lock().unwrap();
        let Some(pos) = g.local.iter().position(|e| e.id == id) else {
            return;
        };
        let entry = g.local.remove(pos);
        g.emitted_done.remove(id);
        let reg = g.engine_cfg.registry_file();
        g.publish(&shared.emit);
        (entry, reg)
    };
    if let Some(job) = removed.job {
        // Luồng `Job` tự xoá đúng handle nó sở hữu trong `finish_cancel`; không chạy lượt xoá lần hai theo snapshot cũ.
        job.cancel();
        let _ = job.wait();
        return;
    }
    if removed.snapshot.part_path.is_some()
        && let Some(st) = removed.snapshot.state_path
        && let Some(reg) = state::lookup_download(&reg_path, &st)
    {
        if let Some(part) = removed.snapshot.part_path
            && part.to_string_lossy().eq_ignore_ascii_case(&reg.part_path)
        {
            let _ = state::delete_verified_path(&part, reg.part_id);
        }
        let _ = state::delete_verified_path(&st, reg.state_id);
        state::unregister_download(&reg_path, &st);
    }
}

/// Chỉ đọc văn bản đang có trong clipboard Windows (không bao giờ ghi hay xoá clipboard; tôn trọng cờ riêng tư).
fn read_clipboard_text() -> Option<String> {
    // SAFETY: Mở và đóng clipboard trên cùng luồng worker, chỉ đọc định dạng `CF_UNICODETEXT`.
    unsafe {
        let exclude = RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing"));
        let ignore = RegisterClipboardFormatW(w!("Clipboard Viewer Ignore"));
        let history = RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory"));
        OpenClipboard(None).ok()?;
        let out = (|| {
            if (exclude != 0 && IsClipboardFormatAvailable(exclude).is_ok())
                || (ignore != 0 && IsClipboardFormatAvailable(ignore).is_ok())
            {
                return None;
            }
            if history != 0
                && IsClipboardFormatAvailable(history).is_ok()
                && let Some(bytes) = read_clip_global(history, 16)
                && bytes.len() >= 4
                && u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) == 0
            {
                return None;
            }
            if IsClipboardFormatAvailable(u32::from(CF_UNICODETEXT.0)).is_err() {
                return None;
            }
            let bytes = read_clip_global(u32::from(CF_UNICODETEXT.0), MAX_CLIP_BYTES)?;
            let u16s: Vec<u16> = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&c| u16::from_le_bytes(c))
                .take_while(|&c| c != 0)
                .collect();
            Some(String::from_utf16_lossy(&u16s))
        })();
        let _ = CloseClipboard();
        out
    }
}

unsafe fn read_clip_global(fmt: u32, max: usize) -> Option<Vec<u8>> {
    // SAFETY: Người gọi đã giữ `OpenClipboard` thành công trên cùng luồng; kiểm tra `GlobalSize` trước khi đọc.
    unsafe {
        let g = HGLOBAL(GetClipboardData(fmt).ok()?.0);
        let size = GlobalSize(g);
        if size == 0 || size > max {
            return None;
        }
        let ptr = GlobalLock(g).cast::<u8>();
        if ptr.is_null() {
            return None;
        }
        let out = std::slice::from_raw_parts(ptr, size).to_vec();
        let _ = GlobalUnlock(g);
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc;
    use std::thread;
    use std::time::Instant;

    use serde_json::{Value, json};

    struct TempDir(PathBuf);
    impl TempDir {
        fn new() -> Self {
            static ID: AtomicUsize = AtomicUsize::new(0);
            let p = std::env::temp_dir().join(format!(
                "pilune-dl-mgr-{}-{}",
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

    fn wait_for(
        rx: &mpsc::Receiver<Event>,
        limit: Duration,
        mut pred: impl FnMut(&Event) -> bool,
    ) -> Option<Event> {
        let end = Instant::now() + limit;
        while let Some(left) = end.checked_duration_since(Instant::now()) {
            match rx.recv_timeout(left) {
                Ok(ev) if pred(&ev) => return Some(ev),
                Ok(_) => {}
                Err(_) => return None,
            }
        }
        None
    }

    fn fake_clip() -> Option<String> {
        Some("https://example.com/archive.zip".into())
    }

    #[test]
    fn idle_manager_does_not_poll_and_magnet_without_hyperdownload_explains_clearly() {
        let dir = TempDir::new();
        let missing_rpc = dir.0.join("missing.json");
        let (tx, rx) = mpsc::channel();
        let emit: Emit = Arc::new(move |ev| {
            let _ = tx.send(ev);
        });
        let worker = Worker::start();
        let mut cfg = Config::default();
        cfg.downloads.folder = dir.0.to_string_lossy().into_owned();

        let mut mgr = Manager::new_with(
            worker,
            emit,
            &cfg,
            Some(missing_rpc),
            fake_clip,
            EngineConfig::default(),
        );
        assert!(!mgr.is_polling_hyper(), "chưa mở thẻ và không có lượt tải thì không được bật nhịp hỏi");

        // Mở thẻ: điền sẵn liên kết từ clipboard (không tự tải) và bật nhịp hỏi khi thẻ mở.
        mgr.want(true);
        assert!(mgr.is_polling_hyper());
        let clip_ev = wait_for(&rx, Duration::from_secs(2), |ev| {
            matches!(ev, Event::Widget(Data::Downloads(DlData::Clipboard(Some(u)))) if u == "https://example.com/archive.zip")
        });
        assert!(clip_ev.is_some(), "mở thẻ phải gợi ý liên kết clipboard");

        // Gửi magnet khi không có hyperdownload -> báo rõ chưa hỗ trợ.
        mgr.ask(Ask::Start("magnet:?xt=urn:btih:0123456789abcdef".into()));
        let notice = wait_for(&rx, Duration::from_secs(2), |ev| {
            matches!(ev, Event::Widget(Data::Downloads(DlData::Notice(m))) if m.contains("hyperdownload"))
        });
        assert!(notice.is_some(), "không có hyperdownload phải báo rõ cho magnet");

        // Đóng thẻ khi không có lượt tải -> tắt hẳn nhịp hỏi.
        mgr.want(false);
        assert!(!mgr.is_polling_hyper(), "đóng thẻ lúc rảnh phải dừng hẳn nhịp hỏi hyperdownload");
    }

    #[test]
    fn routes_regular_link_to_mock_hyperdownload_when_enabled() {
        let dir = TempDir::new();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        let added = Arc::new(Mutex::new(Vec::<String>::new()));
        let added_bg = added.clone();

        let srv = thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                let Ok((mut s, _)) = listener.accept() else {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                };
                let _ = s.set_nonblocking(false);
                let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                let mut head_end = None;
                let mut cl = 0usize;
                while let Ok(n) = s.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if head_end.is_none()
                        && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        head_end = Some(pos + 4);
                        cl = String::from_utf8_lossy(&raw[..pos])
                            .lines()
                            .find_map(|l| {
                                let (k, v) = l.split_once(':')?;
                                k.trim().eq_ignore_ascii_case("content-length").then(|| v.trim().parse().ok())?
                            })
                            .unwrap_or(0);
                    }
                    if let Some(e) = head_end
                        && raw.len() >= e + cl
                    {
                        break;
                    }
                }
                let Some(e) = head_end else { continue };
                let body: Value = serde_json::from_slice(&raw[e..e + cl]).unwrap_or(Value::Null);
                let id = body.get("id").cloned().unwrap_or(Value::Null);
                let method = body.get("method").and_then(Value::as_str).unwrap_or("");
                let params = body.get("params").and_then(Value::as_array).cloned().unwrap_or_default();
                let result = match method {
                    "aria2.addUri" => {
                        if let Some(u) = params.get(1).and_then(Value::as_array).and_then(|a| a.first()).and_then(Value::as_str) {
                            added_bg.lock().unwrap().push(u.to_string());
                        }
                        json!("0000000000000009")
                    }
                    "hd.state" => {
                        let list = if added_bg.lock().unwrap().is_empty() {
                            vec![]
                        } else {
                            vec![json!({
                                "gid": "0000000000000009",
                                "status": "active",
                                "totalLength": "1000",
                                "completedLength": "200",
                                "downloadSpeed": "100",
                                "dir": "C:\\Downloads",
                                "files": [{ "path": "C:\\Downloads\\via-hd.zip" }],
                                "hdKind": "http"
                            })]
                        };
                        json!({ "downloads": list })
                    }
                    _ => json!("OK"),
                };
                let payload = serde_json::to_vec(&json!({ "jsonrpc": "2.0", "id": id, "result": result })).unwrap();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len()
                );
                let _ = s.write_all(resp.as_bytes());
                let _ = s.write_all(&payload);
            }
        });

        let rpc_path = dir.0.join("rpc.json");
        fs::write(&rpc_path, format!(r#"{{"port": {port}, "token": "mock-tok"}}"#)).unwrap();

        let (tx, rx) = mpsc::channel();
        let emit: Emit = Arc::new(move |ev| {
            let _ = tx.send(ev);
        });
        let worker = Worker::start();
        let mut cfg = Config::default();
        cfg.downloads.folder = dir.0.to_string_lossy().into_owned();
        cfg.downloads.use_hyperdownload = true;

        let mut mgr = Manager::new_with(
            worker,
            emit,
            &cfg,
            Some(rpc_path),
            || None,
            EngineConfig::default(),
        );
        mgr.ask(Ask::Start("http://127.0.0.1:9/via-hd.zip".into()));
        let seen = wait_for(&rx, Duration::from_secs(3), |ev| {
            matches!(ev, Event::Widget(Data::Downloads(DlData::Snapshot { items, hyper_running: true }))
                if items.iter().any(|i| i.origin == Origin::HyperDownload && i.name == "via-hd.zip"))
        });
        assert!(seen.is_some(), "bật use_hyperdownload phải giao liên kết thường cho hyperdownload");
        // The snapshot goes out just before the poll starts.
        let end = std::time::Instant::now() + Duration::from_secs(3);
        while !mgr.is_polling_hyper() && std::time::Instant::now() < end { thread::sleep(Duration::from_millis(5)); }
        assert!(mgr.is_polling_hyper(), "đang có lượt tải hyperdownload phải duy trì nhịp hỏi dù thẻ đóng");

        drop(mgr);
        stop.store(true, Ordering::Relaxed);
        let _ = srv.join();
    }

    #[test]
    fn legacy_restart_and_cancel_never_delete_unverified_files() {
        let dir = TempDir::new();
        let reg_path = dir.0.join("priv-reg.json");
        let missing_rpc = dir.0.join("no-rpc.json");

        // 1. Cặp .pilune-part và .pilune-part.json lạ đặt sẵn trong thư mục tải: không có trong kho riêng -> chỉ tải lại.
        let fake_part = dir.0.join("forged.bin.pilune-part");
        let fake_st = state::state_path_for(&fake_part);
        fs::write(&fake_part, b"victim-file").unwrap();
        let fake_saved = state::SavedState {
            version: state::STATE_VERSION,
            url: "https://example.com/forged.bin".into(),
            final_url: "https://example.com/forged.bin".into(),
            file_name: "forged.bin".into(),
            total: Some(11),
            etag: Some("\"v1\"".into()),
            last_modified: None,
            resumable: true,
            segments: vec![state::Segment { start: 0, end: 11, cursor: 5, crc32: None }],
        };
        state::save_atomic(&fake_st, &fake_saved).unwrap();

        // 2. Cặp đã đăng ký hợp lệ, nhưng sau đó file .pilune-part bị thay bằng tài liệu của người dùng -> Huỷ không được xoá.
        let real_part = dir.0.join("real.bin.pilune-part");
        let real_st = state::state_path_for(&real_part);
        let (pf, part_id) = state::open_part_no_follow(&real_part, true).unwrap();
        drop(pf);
        let st_id = state::save_atomic(&real_st, &fake_saved).unwrap();
        state::register_download(
            &reg_path,
            state::RegisteredDownload {
                part_path: real_part.to_string_lossy().into_owned(),
                state_path: real_st.to_string_lossy().into_owned(),
                part_id,
                state_id: st_id,
                checkpoint: None,
            },
        )
        .unwrap();

        let (tx, rx) = mpsc::channel();
        let emit: Emit = Arc::new(move |ev| {
            let _ = tx.send(ev);
        });
        let worker = Worker::start();
        let mut cfg = Config::default();
        cfg.downloads.folder = dir.0.to_string_lossy().into_owned();
        let eng_cfg = EngineConfig { registry_path: Some(reg_path), ..EngineConfig::default() };

        let mut mgr = Manager::new_with(worker, emit, &cfg, Some(missing_rpc), || None, eng_cfg);
        mgr.want(true);
        let snap_ev = wait_for(&rx, Duration::from_secs(3), |ev| {
            matches!(ev, Event::Widget(Data::Downloads(DlData::Snapshot { items, .. })) if !items.is_empty())
        })
        .expect("phải hiện cả lượt cũ");
        let id = match snap_ev {
            Event::Widget(Data::Downloads(DlData::Snapshot { items, .. })) => {
                assert_eq!(items.len(), 2);
                assert!(items.iter().any(|i| i.name.starts_with("Tải lại từ đầu")));
                items.iter().find(|i| !i.name.starts_with("Tải lại từ đầu")).unwrap().id.clone()
            }
            _ => unreachable!(),
        };

        // Thay thế real.bin.pilune-part bằng tài liệu khác rồi bấm Huỷ.
        let moved = dir.0.join("real-old.tmp");
        fs::rename(&real_part, &moved).unwrap();
        fs::write(&real_part, b"USER-DOCUMENT").unwrap();
        mgr.ask(Ask::Cancel(id));
        let _ = wait_for(&rx, Duration::from_secs(2), |ev| {
            matches!(ev, Event::Widget(Data::Downloads(DlData::Snapshot { items, .. })) if items.len() == 1)
        });
        thread::sleep(Duration::from_millis(150));
        assert_eq!(fs::read(&real_part).unwrap(), b"USER-DOCUMENT", "Thôi không được xoá tệp thay thế");
        assert_eq!(fs::read(&fake_part).unwrap(), b"victim-file");
    }
}
