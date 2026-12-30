//! Ghi lịch sử mỗi phút trên nhịp chung của [`Worker`] (không giữ luồng riêng),
//! lưu file nhị phân gọn `%LOCALAPPDATA%\Pilune\task-history.bin`, ghi gộp 5 phút/lần và lúc thoát.

use std::collections::HashMap;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use pilune_core::msg::{Emit, Event};
use pilune_core::taskmgr::Data;
use pilune_core::taskmgr::history::{
    HistoryLoad, HistoryStore, MAX_TOP_APPS, RawHistorySample, SampleKind, TopApp,
    sanitize_app_name,
};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION;

use super::{CoreSampler, DiskSampler};
use crate::machine::ram;
use crate::procs::{
    GpuByPid, handle_exe_path, logical_cpus, open_proc, query_system_processes,
    read_file_description,
};
use crate::worker::{PollHandle, Worker};

/// Tên file nhị phân lịch sử nằm trong `%LOCALAPPDATA%\Pilune`.
pub const HISTORY_FILE_NAME: &str = "task-history.bin";
/// Số nhịp 2 giây của `worker.rs` cho một mẫu 60 giây.
pub const POLL_TICKS_PER_MINUTE: u32 = 30;
/// Ghi gộp xuống đĩa sau mỗi 5 mẫu (5 phút) và khi thoát hoặc ngủ máy.
pub const FLUSH_EVERY_SAMPLES: usize = 5;
const MAX_NAME_CACHE: usize = 256;

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn boot_unix(now: i64) -> i64 {
    // SAFETY: `GetTickCount64` không nhận tham số.
    let up_secs = unsafe { GetTickCount64() } / 1_000;
    now.saturating_sub(up_secs as i64)
}

struct MinuteSampler {
    buf: Vec<u64>,
    prev_cpu: HashMap<(u32, u64), u64>,
    prev_io: HashMap<(u32, u64), (u64, u64)>,
    prev_at: Option<Instant>,
    core_sampler: CoreSampler,
    disk_sampler: DiskSampler,
    gpu: Option<GpuByPid>,
    /// Ánh xạ `exe viết thường -> tên hiển thị ngắn` (chỉ đọc lười cho app lọt top 5, không lưu đường dẫn).
    name_cache: HashMap<String, String>,
    cpus: u64,
}

impl MinuteSampler {
    fn new() -> Self {
        let cpus = logical_cpus();
        Self {
            buf: Vec::with_capacity(65_536),
            prev_cpu: HashMap::with_capacity(512),
            prev_io: HashMap::with_capacity(512),
            prev_at: None,
            core_sampler: CoreSampler::new(cpus as usize),
            disk_sampler: DiskSampler::new(),
            gpu: GpuByPid::new(),
            name_cache: HashMap::with_capacity(64),
            cpus,
        }
    }

    fn display_name_for(&mut self, lower_exe: &str, raw_exe: &str, sample_pid: u32) -> String {
        if let Some(hit) = self.name_cache.get(lower_exe) {
            return hit.clone();
        }
        let resolved = if sample_pid > 4
            && let Some(h) = open_proc(PROCESS_QUERY_LIMITED_INFORMATION, sample_pid)
            && let Some(path) = handle_exe_path(HANDLE(h.as_raw_handle()))
            && let Some(desc) = read_file_description(&path)
        {
            sanitize_app_name(&desc)
        } else {
            sanitize_app_name(raw_exe)
        };
        if self.name_cache.len() >= MAX_NAME_CACHE {
            self.name_cache.clear();
        }
        self.name_cache.insert(lower_exe.to_string(), resolved.clone());
        resolved
    }

    /// Thực hiện đúng 1 lần gọi `NtQuerySystemInformation` và tính trung bình trên khoảng thời gian kể từ lần đọc trước.
    fn sample_once(&mut self, now_inst: Instant, ts: i64) -> Option<RawHistorySample> {
        let raw_rows = query_system_processes(&mut self.buf).ok()?;
        let (cpu_total_pct, _) = self.core_sampler.sample();
        let disks = self.disk_sampler.sample(now_inst);
        let (gpu_map, gpu_total) = self
            .gpu
            .as_mut()
            .map(|g| g.sample_with_total(now_inst))
            .unwrap_or_default();

        let prev = self.prev_at.replace(now_inst);
        let mut next_cpu: HashMap<(u32, u64), u64> = HashMap::with_capacity(raw_rows.len());
        let mut next_io: HashMap<(u32, u64), (u64, u64)> = HashMap::with_capacity(raw_rows.len());

        let Some(prev_inst) = prev else {
            // Nhịp đầu chỉ thiết lập mốc cơ sở để hiệu số sau 60 giây cho số liệu trung bình thật.
            for r in raw_rows {
                let k = (r.pid, r.start);
                next_cpu.insert(k, r.cpu_ticks);
                next_io.insert(k, (r.disk_read, r.disk_write));
            }
            self.prev_cpu = next_cpu;
            self.prev_io = next_io;
            return None;
        };

        let elapsed = now_inst.saturating_duration_since(prev_inst);
        let elapsed_100ns = (elapsed.as_nanos() / 100) as u64;
        let secs = elapsed.as_secs_f64();
        let denom = elapsed_100ns.saturating_mul(self.cpus);

        struct AppAgg {
            raw_exe: String,
            sample_pid: u32,
            cpu: f64,
            ram_kib: u64,
            disk_kbs: f64,
            gpu: f64,
        }
        let mut by_app: HashMap<String, AppAgg> = HashMap::with_capacity(128);
        let mut proc_disk_total_kbs = 0.0f64;

        for r in raw_rows {
            let k = (r.pid, r.start);
            let cpu = if denom > 0
                && let Some(&old) = self.prev_cpu.get(&k)
                && r.cpu_ticks >= old
            {
                (100.0 * (r.cpu_ticks - old) as f64) / denom as f64
            } else {
                0.0
            };
            next_cpu.insert(k, r.cpu_ticks);

            let disk_kbs = if secs > 0.0
                && let Some(&(old_r, old_w)) = self.prev_io.get(&k)
            {
                let d_bytes = r.disk_read.saturating_sub(old_r) + r.disk_write.saturating_sub(old_w);
                (d_bytes as f64 / 1024.0) / secs
            } else {
                0.0
            };
            next_io.insert(k, (r.disk_read, r.disk_write));
            proc_disk_total_kbs += disk_kbs;

            if r.pid == 0 {
                continue;
            }
            let lower_exe = r.exe.to_ascii_lowercase();
            let entry = by_app.entry(lower_exe).or_insert_with(|| AppAgg {
                raw_exe: r.exe.clone(),
                sample_pid: r.pid,
                cpu: 0.0,
                ram_kib: 0,
                disk_kbs: 0.0,
                gpu: 0.0,
            });
            entry.cpu += cpu;
            entry.ram_kib = entry.ram_kib.saturating_add(r.ram / 1024);
            entry.disk_kbs += disk_kbs;
            entry.gpu += f64::from(gpu_map.get(&r.pid).copied().unwrap_or(0.0));
        }

        self.prev_cpu = next_cpu;
        self.prev_io = next_io;

        // Trích top 5 mỗi loại theo giá trị giảm dần, chỉ giải tên hiển thị cho các app lọt top.
        let mut cpu_rank: Vec<(&str, &str, u32, u32)> = by_app
            .iter()
            .filter_map(|(k, a)| {
                let v = (a.cpu * 10.0).round().clamp(0.0, 1_000.0) as u32;
                (v > 0).then_some((k.as_str(), a.raw_exe.as_str(), a.sample_pid, v))
            })
            .collect();
        cpu_rank.sort_by(|a, b| b.3.cmp(&a.3).then_with(|| a.0.cmp(b.0)));
        cpu_rank.truncate(MAX_TOP_APPS);

        let mut ram_rank: Vec<(&str, &str, u32, u32)> = by_app
            .iter()
            .filter_map(|(k, a)| {
                let v = a.ram_kib.min(u64::from(u32::MAX)) as u32;
                (v > 0).then_some((k.as_str(), a.raw_exe.as_str(), a.sample_pid, v))
            })
            .collect();
        ram_rank.sort_by(|a, b| b.3.cmp(&a.3).then_with(|| a.0.cmp(b.0)));
        ram_rank.truncate(MAX_TOP_APPS);

        let mut disk_rank: Vec<(&str, &str, u32, u32)> = by_app
            .iter()
            .filter_map(|(k, a)| {
                let v = a.disk_kbs.round().min(f64::from(u32::MAX)) as u32;
                (v > 0).then_some((k.as_str(), a.raw_exe.as_str(), a.sample_pid, v))
            })
            .collect();
        disk_rank.sort_by(|a, b| b.3.cmp(&a.3).then_with(|| a.0.cmp(b.0)));
        disk_rank.truncate(MAX_TOP_APPS);

        let mut gpu_rank: Vec<(&str, &str, u32, u32)> = by_app
            .iter()
            .filter_map(|(k, a)| {
                let v = (a.gpu * 10.0).round().clamp(0.0, 1_000.0) as u32;
                (v > 0).then_some((k.as_str(), a.raw_exe.as_str(), a.sample_pid, v))
            })
            .collect();
        gpu_rank.sort_by(|a, b| b.3.cmp(&a.3).then_with(|| a.0.cmp(b.0)));
        gpu_rank.truncate(MAX_TOP_APPS);

        let to_top = |sampler: &mut Self, items: Vec<(String, String, u32, u32)>| -> Vec<TopApp> {
            items
                .into_iter()
                .map(|(low, raw, pid, val)| TopApp {
                    name: sampler.display_name_for(&low, &raw, pid),
                    value: val,
                })
                .collect()
        };
        let cpu_owned: Vec<_> = cpu_rank.into_iter().map(|(a, b, c, d)| (a.to_string(), b.to_string(), c, d)).collect();
        let ram_owned: Vec<_> = ram_rank.into_iter().map(|(a, b, c, d)| (a.to_string(), b.to_string(), c, d)).collect();
        let disk_owned: Vec<_> = disk_rank.into_iter().map(|(a, b, c, d)| (a.to_string(), b.to_string(), c, d)).collect();
        let gpu_owned: Vec<_> = gpu_rank.into_iter().map(|(a, b, c, d)| (a.to_string(), b.to_string(), c, d)).collect();

        let top_cpu = to_top(self, cpu_owned);
        let top_ram = to_top(self, ram_owned);
        let top_disk = to_top(self, disk_owned);
        let top_gpu = to_top(self, gpu_owned);

        let mem = ram().unwrap_or_default();
        let ram_pct_x10 = if mem.total > 0 {
            (((mem.used as f64 / mem.total as f64) * 1_000.0).round().clamp(0.0, 1_000.0)) as u16
        } else {
            0
        };
        let disk_bps_hw: u64 = disks
            .iter()
            .fold(0u64, |acc, d| acc.saturating_add(d.read_bps).saturating_add(d.write_bps));
        let disk_kbs = if disk_bps_hw > 0 {
            (disk_bps_hw / 1024).min(u64::from(u32::MAX)) as u32
        } else {
            proc_disk_total_kbs.round().min(f64::from(u32::MAX)) as u32
        };
        let disk_busy_x10 = disks
            .iter()
            .map(|d| (d.busy * 10.0).round().clamp(0.0, 1_000.0) as u16)
            .max()
            .unwrap_or(0);

        Some(RawHistorySample {
            ts,
            cpu_x10: u16::from(cpu_total_pct).saturating_mul(10).min(1_000),
            ram_pct_x10,
            ram_used_mb: (mem.used >> 20).min(u64::from(u32::MAX)) as u32,
            ram_total_mb: (mem.total >> 20).min(u64::from(u32::MAX)) as u32,
            disk_kbs,
            disk_busy_x10,
            gpu_x10: gpu_total.map(|g| u16::from(g).saturating_mul(10).min(1_000)),
            top_cpu,
            top_ram,
            top_disk,
            top_gpu,
        })
    }
}

struct Inner {
    path: PathBuf,
    store: HistoryStore,
    loaded: bool,
    dirty: usize,
    poll: Option<PollHandle>,
    sampler: Option<MinuteSampler>,
}

impl Inner {
    fn ensure_loaded(&mut self) {
        if !self.loaded {
            self.store = load_file(&self.path);
            self.loaded = true;
        }
    }

    fn flush_locked(&mut self, ts: i64) {
        if self.dirty == 0 {
            return;
        }
        self.store.compact_and_prune(ts);
        if save_file_atomic(&self.path, &mut self.store).is_ok() {
            self.dirty = 0;
        }
    }
}

#[derive(Clone)]
pub struct HistoryRecorder {
    worker: Worker,
    inner: Arc<Mutex<Inner>>,
    emit: Emit,
    watching: Arc<std::sync::atomic::AtomicBool>,
}

impl HistoryRecorder {
    pub fn start(worker: &Worker, path: PathBuf, enabled: bool, emit: Emit) -> Self {
        let rec = Self {
            worker: worker.clone(),
            inner: Arc::new(Mutex::new(Inner {
                path,
                store: HistoryStore::new(),
                loaded: false,
                dirty: 0,
                poll: None,
                sampler: None,
            })),
            emit,
            watching: Arc::default(),
        };
        if enabled {
            rec.set_enabled(true);
        }
        rec
    }

    pub fn watch(&self, on: bool) {
        self.watching.store(on, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn set_enabled(&self, enabled: bool) {
        let mut st = self.inner.lock().unwrap();
        if !enabled {
            // Tắt công tắc là dừng PollHandle ngay và giải phóng toàn bộ bộ đệm đo.
            st.poll = None;
            st.sampler = None;
            st.flush_locked(now_unix());
            return;
        }
        if st.poll.is_some() {
            return;
        }
        st.ensure_loaded();
        let inner = self.inner.clone();
        let emit = self.emit.clone();
        let watching = self.watching.clone();
        // Dùng nhịp chung 2 giây × 30 = 60 giây của `worker.rs`, không tạo luồng riêng.
        let handle = self.worker.every(POLL_TICKS_PER_MINUTE, move || {
            let now_i = Instant::now();
            let ts = now_unix();
            let boot = boot_unix(ts);
            let mut guard = inner.lock().unwrap();
            if guard.poll.is_none() {
                return;
            }
            let sampler = guard.sampler.get_or_insert_with(MinuteSampler::new);
            let Some(sample) = sampler.sample_once(now_i, ts) else {
                return;
            };
            guard.ensure_loaded();
            guard.store.push_sample(sample, Some(boot));
            guard.dirty += 1;
            if guard.dirty >= FLUSH_EVERY_SAMPLES {
                guard.flush_locked(ts);
            }
            let Some(snap) = watched_snapshot(&guard.store, watching.load(std::sync::atomic::Ordering::Relaxed)) else {
                return;
            };
            drop(guard);
            emit(Event::TaskMgr(Data::History(Box::new(snap))));
        });
        st.poll = Some(handle);
    }

    pub fn is_enabled(&self) -> bool {
        self.inner.lock().unwrap().poll.is_some()
    }

    pub fn snapshot(&self) -> HistoryStore {
        let mut st = self.inner.lock().unwrap();
        st.ensure_loaded();
        st.store.clone()
    }

    pub fn push_sample_now(&self, sample: RawHistorySample, boot: Option<i64>) {
        let mut st = self.inner.lock().unwrap();
        st.ensure_loaded();
        let ts = sample.ts;
        st.store.push_sample(sample, boot);
        st.dirty += 1;
        if st.dirty >= FLUSH_EVERY_SAMPLES {
            st.flush_locked(ts);
        }
    }

    pub fn on_suspend(&self) {
        let mut st = self.inner.lock().unwrap();
        if st.poll.is_none() && !st.loaded {
            return;
        }
        st.ensure_loaded();
        let ts = now_unix();
        st.store.mark_event(ts, SampleKind::Sleep);
        st.dirty += 1;
        st.flush_locked(ts);
    }

    pub fn on_resume(&self) {
        let mut st = self.inner.lock().unwrap();
        // Đặt lại mốc Instant của sampler để lần đọc sau khi máy tỉnh tính hiệu số sạch.
        if let Some(sampler) = &mut st.sampler {
            sampler.prev_at = None;
        }
    }

    pub fn clear(&self) {
        let mut st = self.inner.lock().unwrap();
        st.store.clear();
        st.loaded = true;
        st.dirty = 0;
        let _ = std::fs::remove_file(&st.path);
        let _ = std::fs::remove_file(tmp_path(&st.path));
    }

    pub fn flush(&self) {
        let mut st = self.inner.lock().unwrap();
        st.flush_locked(now_unix());
    }

    pub fn path(&self) -> PathBuf {
        self.inner.lock().unwrap().path.clone()
    }
}

impl Drop for HistoryRecorder {
    fn drop(&mut self) {
        // Chỉ dừng PollHandle và ghi nốt khi bản gốc cuối cùng (ngoài closure của worker) bị thả.
        let last_owner = {
            let st = self.inner.lock().unwrap();
            let expected = if st.poll.is_some() { 2 } else { 1 };
            Arc::strong_count(&self.inner) <= expected
        };
        if last_owner {
            let mut st = self.inner.lock().unwrap();
            st.poll = None;
            st.sampler = None;
            st.flush_locked(now_unix());
        }
    }
}

fn tmp_path(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".tmp");
    PathBuf::from(os)
}

pub fn load_file(path: &Path) -> HistoryStore {
    let Ok(bytes) = std::fs::read(path) else {
        return HistoryStore::new();
    };
    match HistoryStore::decode(&bytes) {
        HistoryLoad::Loaded(store) => store,
        HistoryLoad::Reset => HistoryStore::new(),
    }
}

pub fn save_file_atomic(path: &Path, store: &mut HistoryStore) -> std::io::Result<usize> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let bytes = store.encode();
    let tmp = tmp_path(path);
    std::fs::write(&tmp, &bytes)?;
    std::fs::rename(&tmp, path)?;
    Ok(bytes.len())
}

fn watched_snapshot(store: &HistoryStore, watching: bool) -> Option<HistoryStore> {
    watching.then(|| store.clone())
}

#[test]
fn perf_history() {
    let store = HistoryStore::new();
    assert_eq!((0..5).filter_map(|_| watched_snapshot(&store, false)).count(), 0);
    assert!(watched_snapshot(&store, true).is_some());
}

#[cfg(test)]
mod tests {
    use super::*;
    use pilune_core::taskmgr::history::{MAX_FILE_BYTES, SampleKind, TopApp};

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!(
                "pilune-hist-test-{tag}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
        fn file(&self) -> PathBuf {
            self.0.join(HISTORY_FILE_NAME)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn fake_sample(ts: i64, cpu_x10: u16) -> RawHistorySample {
        RawHistorySample {
            ts,
            cpu_x10,
            ram_pct_x10: 520,
            ram_used_mb: 16_000,
            ram_total_mb: 32_768,
            disk_kbs: 800,
            disk_busy_x10: 60,
            gpu_x10: Some(120),
            top_cpu: vec![TopApp { name: "Code.exe".into(), value: u32::from(cpu_x10) / 2 }],
            top_ram: vec![TopApp { name: "Code.exe".into(), value: 900_000 }],
            top_disk: vec![TopApp { name: "Code.exe".into(), value: 400 }],
            top_gpu: vec![TopApp { name: "msedge.exe".into(), value: 90 }],
        }
    }

    #[test]
    fn batches_every_5_samples_flushes_on_exit_and_recovers_corrupt_file() {
        let dir = TempDir::new("batch");
        let file = dir.file();
        let w = Worker::start();
        let emit: Emit = Arc::new(|_| {});

        // Tắt ghi -> không giữ PollHandle.
        let rec_off = HistoryRecorder::start(&w, file.clone(), false, emit.clone());
        assert!(!rec_off.is_enabled());
        drop(rec_off);

        // Ghi 4 mẫu -> chưa ghi xuống đĩa (gom 5 phút 1 lần).
        let rec = HistoryRecorder::start(&w, file.clone(), true, emit.clone());
        assert!(rec.is_enabled());
        let base = now_unix() - 1_200;
        for m in 0..4i64 {
            rec.push_sample_now(fake_sample(base + m * 60, 200), None);
        }
        assert!(!file.exists(), "chưa đủ 5 mẫu chưa được ghi xuống đĩa");

        // Mẫu thứ 5 -> ghi gộp xuống đĩa.
        rec.push_sample_now(fake_sample(base + 240, 350), None);
        assert!(file.exists(), "đủ 5 mẫu phải tự ghi xuống đĩa");
        assert_eq!(load_file(&file).records.len(), 5);

        // Mẫu thứ 6 rồi Drop -> phải ghi nốt lúc thoát.
        rec.push_sample_now(fake_sample(base + 300, 410), None);
        drop(rec);
        assert_eq!(load_file(&file).records.len(), 6);

        // Ghi đè rác làm hỏng file -> nạp lại không panic, tự khởi tạo kho rỗng.
        std::fs::write(&file, b"corrupted-midway-bytes").unwrap();
        assert!(load_file(&file).is_empty());

        // Bấm Xoá lịch sử -> xoá sạch file và bộ nhớ.
        let rec2 = HistoryRecorder::start(&w, file.clone(), true, emit);
        rec2.push_sample_now(fake_sample(now_unix() - 120, 300), None);
        rec2.on_suspend();
        assert!(load_file(&file).records.iter().any(|r| r.kind == SampleKind::Sleep));
        rec2.clear();
        assert!(!file.exists());
        assert!(rec2.snapshot().is_empty());
        // Tắt công tắc -> dừng PollHandle hẳn.
        rec2.set_enabled(false);
        assert!(!rec2.is_enabled());
    }

    #[test]
    fn measure_history_recorder_cpu_ram_and_30day_file_size() {
        use std::mem::size_of;
        use windows::Win32::System::ProcessStatus::{
            GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX2,
        };
        use windows::Win32::System::Threading::GetCurrentProcess;

        let ram_mb = || -> f64 {
            let mut m = PROCESS_MEMORY_COUNTERS_EX2::default();
            // SAFETY: Đọc PrivateWorkingSetSize của chính tiến trình test.
            unsafe {
                let _ = GetProcessMemoryInfo(
                    GetCurrentProcess(),
                    (&raw mut m).cast::<PROCESS_MEMORY_COUNTERS>(),
                    size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32,
                );
            }
            m.PrivateWorkingSetSize as f64 / 1_048_576.0
        };

        let ram_before = ram_mb();
        let mut sampler = MinuteSampler::new();
        let t_now = now_unix();
        assert!(sampler.sample_once(Instant::now(), t_now).is_none());
        std::thread::sleep(std::time::Duration::from_millis(120));

        let mut times_ms = Vec::with_capacity(5);
        let mut last_sample = None;
        for i in 0..5i64 {
            let t0 = Instant::now();
            last_sample = sampler.sample_once(Instant::now(), t_now + (i + 1) * 60);
            times_ms.push(t0.elapsed().as_secs_f64() * 1_000.0);
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let ram_active = ram_mb();
        drop(sampler);
        let ram_after = ram_mb();

        let sample = last_sample.expect("phải lấy được mẫu thật");
        assert!(sample.ram_total_mb > 0);
        assert!(!sample.top_ram.is_empty());

        times_ms.sort_by(f64::total_cmp);
        let med_ms = times_ms[times_ms.len() / 2];
        let est_cpu_pct = (med_ms / 60_000.0) * 100.0;

        // Đo thêm dung lượng file đầy 30 ngày: 29 ngày khung 10 phút (4.176 mẫu) + 24 giờ mỗi phút (1.440 mẫu) = 5.616 mẫu.
        let dir = TempDir::new("size30d");
        let file = dir.file();
        let mut full = HistoryStore::new();
        full.names = (0..40).map(|i| format!("app_{i:02}.exe")).collect();
        let top_refs = |k: usize| -> Vec<pilune_core::taskmgr::history::TopAppRef> {
            (0..5)
                .map(|j| pilune_core::taskmgr::history::TopAppRef {
                    name_id: ((k + j) % 40) as u16,
                    value: 120 + j as u32 * 40,
                })
                .collect()
        };
        let end_ts = now_unix();
        let mut t = end_ts - 30 * 86_400 + 600;
        let mut k = 0usize;
        while t < end_ts - 24 * 3_600 {
            full.records.push(pilune_core::taskmgr::history::HistoryRecord {
                ts: t,
                kind: SampleKind::Normal,
                span_mins: 10,
                cpu_x10: 320,
                ram_pct_x10: 580,
                ram_used_mb: 18_000,
                ram_total_mb: 32_768,
                disk_kbs: 3_200,
                disk_busy_x10: 110,
                gpu_x10: Some(190),
                top_cpu: top_refs(k),
                top_ram: top_refs(k + 1),
                top_disk: top_refs(k + 2),
                top_gpu: top_refs(k + 3),
            });
            t += 600;
            k += 1;
        }
        t = end_ts - 24 * 3_600;
        while t <= end_ts {
            full.records.push(pilune_core::taskmgr::history::HistoryRecord {
                ts: t,
                kind: SampleKind::Normal,
                span_mins: 1,
                cpu_x10: 260,
                ram_pct_x10: 560,
                ram_used_mb: 17_500,
                ram_total_mb: 32_768,
                disk_kbs: 900,
                disk_busy_x10: 60,
                gpu_x10: Some(140),
                top_cpu: top_refs(k),
                top_ram: top_refs(k + 1),
                top_disk: top_refs(k + 2),
                top_gpu: top_refs(k + 3),
            });
            t += 60;
            k += 1;
        }
        full.compact_and_prune(end_ts);
        let file_bytes = save_file_atomic(&file, &mut full).unwrap();
        assert!(file_bytes < MAX_FILE_BYTES);

        println!(
            "DO_LICH_SU: sample_med={med_ms:.2}ms cpu_tb_60s={est_cpu_pct:.4}% ram_truoc={ram_before:.1}MB ram_ghi={ram_active:.1}MB ram_tat={ram_after:.1}MB file_30_ngay_kb={:.1}KB so_mau={}",
            file_bytes as f64 / 1024.0,
            full.records.len()
        );
    }
}
