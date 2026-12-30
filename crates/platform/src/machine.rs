//! Số liệu nhẹ trên Worker; PDH chỉ được nạp động bên trong --probe.
use crate::worker::{PollHandle, Worker};
use pilune_core::{
    data::{Amount, Detail, Gpu, Ram, Sample, TopApp},
    msg::{Emit, Event, Tab},
    widget::Glyph,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::{self, BufRead, Write},
    os::windows::process::CommandExt,
    process::{Child, Command, ExitCode, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use windows::{
    Wdk::Graphics::Direct3D::*,
    Win32::{
        Foundation::*,
        System::{
            LibraryLoader::*,
            Performance::*,
            SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
            Threading::GetSystemTimes,
        },
    },
    core::{PCWSTR, s, w},
};

fn percent((t, b): (u64, u64), (now, busy): (u64, u64)) -> Option<u8> {
    let elapsed = now.checked_sub(t)?;
    let work = busy.checked_sub(b)?;
    (elapsed > 0).then(|| (100.0 * work as f64 / elapsed as f64).round().min(100.) as u8)
}
fn top<'a>(values: impl IntoIterator<Item = (&'a str, f64)>, n: usize, bytes: bool) -> Vec<TopApp> {
    let mut grouped = HashMap::new();
    for (name, value) in values {
        if value > 0. {
            grouped.entry(name.to_lowercase()).or_insert((name, 0.)).1 += value;
        }
    }
    let mut all: Vec<_> = grouped.into_values().collect();
    all.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(b.0)));
    all.into_iter()
        .take(n)
        .map(|(name, x)| TopApp {
            name: name.into(),
            icon: None,
            amount: if bytes {
                Amount::Bytes(x as u64)
            } else {
                Amount::Percent(x.min(100.) as f32)
            },
        })
        .collect()
}

pub(crate) fn ram() -> Option<Ram> {
    let mut m = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: Đã đặt kích thước đúng với bộ đệm.
    unsafe { GlobalMemoryStatusEx(&mut m).ok()? };
    Some(Ram {
        total: m.ullTotalPhys,
        used: m.ullTotalPhys.checked_sub(m.ullAvailPhys)?,
        cached: 0,
        free: m.ullAvailPhys,
    })
}
fn times() -> Option<(u64, u64)> {
    let (mut i, mut k, mut u) = Default::default();
    // SAFETY: Ba FILETIME độc lập còn sống tới hết lời gọi.
    unsafe { GetSystemTimes(Some(&mut i), Some(&mut k), Some(&mut u)).ok()? }
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    let total = ticks(k) + ticks(u);
    Some((total, total.checked_sub(ticks(i))?))
}

// GPU Engine, bộ đếm 2: cộng thời gian từng engine theo đơn vị 100 ns.
#[derive(Default)]
struct EngineTimes {
    active: HashMap<u32, u64>,
    // Phần lớn engine bằng 0. Chỉ tra danh sách này khi bộ đếm bắt đầu tăng.
    zero: Vec<u32>,
}
impl EngineTimes {
    fn insert(&mut self, id: u32, v: u64) {
        if v == 0 {
            self.zero.push(id);
        } else {
            self.active.insert(id, v);
        }
    }
    fn get(&self, id: &u32) -> Option<&u64> {
        self.active.get(id).or_else(|| self.zero.contains(id).then_some(&0))
    }
    fn clear(&mut self) {
        self.active.clear();
        self.zero.clear();
    }
}
struct Engines {
    query: usize,
    buf: Vec<u64>,
    prev: EngineTimes,
    next: EngineTimes,
    time: Option<u64>,
}
impl Drop for Engines {
    fn drop(&mut self) {
        // SAFETY: Một handle PerfLib duy nhất cho mỗi bộ đọc.
        unsafe {
            PerfCloseQueryHandle(HANDLE(self.query as _));
        }
    }
}
impl Engines {
    fn new() -> Option<Self> {
        #[repr(C)]
        struct Request {
            counter: PERF_COUNTER_IDENTIFIER,
            name: [u16; 4],
        }
        let mut request = Request {
            counter: PERF_COUNTER_IDENTIFIER {
                CounterSetGuid: windows::core::GUID::from_u128(
                    0x978c167d_4764_4d9c_9824_14747351dc81,
                ),
                CounterId: 2,
                InstanceId: u32::MAX,
                Size: size_of::<Request>() as u32,
                ..Default::default()
            },
            name: [42, 0, 0, 0],
        };
        let mut q = HANDLE::default();
        // SAFETY: Tên '*' kết thúc NUL nằm ngay sau header, kích thước gồm cả phần căn hàng.
        unsafe {
            if PerfOpenQueryHandle(None, &mut q) != 0 {
                return None;
            }
            let this = Self {
                query: q.0 as usize,
                buf: vec![0; 16384],
                prev: EngineTimes::default(),
                next: EngineTimes::default(),
                time: None,
            };
            if PerfAddCounters(q, (&raw mut request).cast(), size_of::<Request>() as u32) != 0
                || request.counter.Status != 0
            {
                return None;
            }
            Some(this)
        }
    }
    pub(crate) fn sample(&mut self, now: u64) -> Option<u8> {
        let mut bytes = 0;
        loop {
            // SAFETY: Bộ đệm u64 căn hàng đủ cho mọi header của PerfLib.
            let code = unsafe {
                PerfQueryCounterData(
                    HANDLE(self.query as _),
                    Some(self.buf.as_mut_ptr().cast()),
                    (self.buf.len() * 8) as u32,
                    &mut bytes,
                )
            };
            if code == ERROR_NOT_ENOUGH_MEMORY.0
                || code == ERROR_MORE_DATA.0
                || code == ERROR_INSUFFICIENT_BUFFER.0
            {
                if bytes as usize <= self.buf.len() * 8 {
                    return None;
                }
                self.buf.resize((bytes as usize).div_ceil(8), 0);
                continue;
            }
            if code != 0 {
                return None;
            }
            break;
        }
        // Các khối PERF_* của Windows được căn theo 8 byte. Không đọc vượt dwTotalSize.
        let payload = self.buf.get(..bytes as usize / 8)?;
        let mut words = payload.get(size_of::<PERF_DATA_HEADER>() / 8..)?;
        // PERF_COUNTER_HEADER (status, type), tiếp theo là PERF_MULTI_INSTANCES.
        if *words.first()? != (PERF_MULTIPLE_INSTANCES.0 as u64) << 32 {
            return None;
        }
        let count = words.get(2)? >> 32;
        if count > words.len() as u64 / 3 {
            return None;
        }
        words = words.get(3..)?;
        self.next.clear();
        let mut sums = HashMap::<&[u16], u64>::new();
        for _ in 0..count {
            // PERF_INSTANCE_HEADER gồm kích thước và ID, sau tên là PERF_COUNTER_DATA.
            let header = *words.first()?;
            let size = header as u32 as usize / 8;
            let [counter, value, ..] = words.get(size..)? else { return None };
            let stride = (*counter >> 32) as usize / 8;
            if size == 0 || *counter as u32 != 8 || stride < 2 {
                return None;
            }
            let value = *value;
            let id = (header >> 32) as u32;
            if value > 0 && let Some(&old) = self.prev.get(&id)
                && value > old
            {
                // Chỉ tách tên khi bộ đếm tăng. Phần lớn engine đang nghỉ.
                let name = words.get(1..size)?;
                // SAFETY: u64 căn hàng cho u16, đọc đúng số byte trong tên, không thay đổi bộ đệm.
                let text = unsafe {
                    std::slice::from_raw_parts(name.as_ptr().cast::<u16>(), name.len() * 4)
                };
                // pid_N_luid_... : cùng bộ máy trên cùng GPU có chung hậu tố.
                let key = text
                    .split(|c| *c == 0)
                    .next()?
                    .splitn(3, |c| *c == 95)
                    .nth(2)?;
                *sums.entry(key).or_default() += value - old;
            }
            self.next.insert(id, value);
            words = words.get(size + stride..)?;
        }
        std::mem::swap(&mut self.prev, &mut self.next);
        percent(
            (self.time.replace(now)?, 0),
            (now, sums.into_values().max().unwrap_or(0)),
        )
    }
}

pub(crate) struct Adapter {
    handle: u32,
    luid: LUID,
    name: String,
    nodes: Vec<Option<(u64, u64)>>,
    segments: u32,
    busy: Option<u8>,
}
impl Drop for Adapter {
    fn drop(&mut self) {
        // SAFETY: Mỗi handle do EnumAdapters2 cấp chỉ có một chủ.
        unsafe {
            let _ = D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER {
                hAdapter: self.handle,
            });
        }
    }
}
impl Adapter {
    pub(crate) fn enumerate() -> Vec<Self> {
        let mut list = D3DKMT_ENUMADAPTERS2::default();
        // SAFETY: Hỏi số lượng trước, giữ nguyên vùng nhớ khi Windows điền danh sách.
        unsafe {
            if D3DKMTEnumAdapters2(&mut list).is_err() {
                return vec![];
            }
            let mut entries = vec![D3DKMT_ADAPTERINFO::default(); list.NumAdapters as usize];
            list.pAdapters = entries.as_mut_ptr();
            if D3DKMTEnumAdapters2(&mut list).is_err() {
                return vec![];
            }
            entries
                .into_iter()
                .take(list.NumAdapters as usize)
                .filter_map(|entry| {
                    let mut a = Self {
                        handle: entry.hAdapter,
                        luid: entry.AdapterLuid,
                        name: String::new(),
                        nodes: vec![],
                        segments: 0,
                        busy: None,
                    };
                    // Màn hình ảo (Parsec, Spacedesk) mượn tên của card thật, để lại thì một card hiện hai lần.
                    const INDIRECT_DISPLAY: u32 = 1 << 6;
                    let kind: Option<D3DKMT_ADAPTERTYPE> = a.info(KMTQAITYPE_ADAPTERTYPE);
                    if kind.is_some_and(|k| k.Anonymous.Value & INDIRECT_DISPLAY != 0) {
                        return None;
                    }
                    let info = a
                        .stats(D3DKMT_QUERYSTATISTICS_ADAPTER, 0)?
                        .AdapterInformation;
                    if info.NodeCount == 0 {
                        return None;
                    }
                    let reg: D3DKMT_ADAPTERREGISTRYINFO = a
                        .info(KMTQAITYPE_ADAPTERREGISTRYINFO_RENDER)
                        .or_else(|| a.info(KMTQAITYPE_ADAPTERREGISTRYINFO))?;
                    a.name = String::from_utf16_lossy(reg.AdapterString.split(|x| *x == 0).next()?);
                    if a.name.contains("Microsoft Basic Render") {
                        return None;
                    }
                    a.nodes.resize(info.NodeCount as usize, None);
                    a.segments = info.NbSegments;
                    Some(a)
                })
                .collect()
        }
    }
    fn stats(
        &self,
        kind: D3DKMT_QUERYSTATISTICS_TYPE,
        index: u32,
    ) -> Option<D3DKMT_QUERYSTATISTICS_RESULT> {
        let mut q = D3DKMT_QUERYSTATISTICS {
            Type: kind,
            AdapterLuid: self.luid,
            ..Default::default()
        };
        if kind == D3DKMT_QUERYSTATISTICS_NODE {
            q.Anonymous.QueryNode = D3DKMT_QUERYSTATISTICS_QUERY_NODE { NodeId: index }
        }
        if kind == D3DKMT_QUERYSTATISTICS_SEGMENT {
            q.Anonymous.QuerySegment = D3DKMT_QUERYSTATISTICS_QUERY_SEGMENT { SegmentId: index }
        }
        // SAFETY: Dùng con trỏ khả biến cho kết quả Windows ghi vào cùng cấu trúc.
        unsafe { D3DKMTQueryStatistics(&raw mut q).ok().ok()? }
        Some(q.QueryResult)
    }
    unsafe fn info<T: Default>(&self, kind: KMTQUERYADAPTERINFOTYPE) -> Option<T> {
        let mut data = T::default();
        let mut q = D3DKMT_QUERYADAPTERINFO {
            hAdapter: self.handle,
            Type: kind,
            pPrivateDriverData: (&raw mut data).cast(),
            PrivateDriverDataSize: size_of::<T>() as u32,
        };
        // SAFETY: Hai nơi gọi nội bộ truyền đúng kiểu dữ liệu tương ứng với lớp KMT.
        unsafe { D3DKMTQueryAdapterInfo(&mut q).ok().ok()? }
        Some(data)
    }
    pub(crate) fn sample(&mut self, now: u64) -> Option<u8> {
        self.busy = None;
        for i in 0..self.nodes.len() {
            let Some(result) = self.stats(D3DKMT_QUERYSTATISTICS_NODE, i as u32) else {
                self.nodes[i] = None;
                continue;
            };
            // SAFETY: Truy vấn NODE thành công, RunningTime có đơn vị 100 ns.
            let running = unsafe { result.NodeInformation.GlobalInformation.RunningTime };
            let Ok(work) = u64::try_from(running) else {
                continue;
            };
            let current = (now, work);
            if let Some(prev) = self.nodes[i].replace(current) {
                self.busy = self.busy.max(percent(prev, current))
            }
        }
        self.busy
    }
    pub(crate) fn detail(&self, screens: &[crate::screens::Screen]) -> Gpu {
        let monitors = screens
            .iter()
            .enumerate()
            .filter(|(_, s)| s.adapter == (self.luid.LowPart, self.luid.HighPart))
            .map(|(i, _)| i)
            .collect();
        // SAFETY: ADAPTERPERFDATA trả đúng cấu trúc D3DKMT_ADAPTER_PERFDATA.
        let perf: Option<D3DKMT_ADAPTER_PERFDATA> =
            unsafe { self.info(KMTQAITYPE_ADAPTERPERFDATA) };
        let awake =
            perf.is_none_or(|p| p.PowerStateOverride != 0) || self.busy.is_some_and(|b| b > 0);
        let mut gpu = Gpu {
            name: self.name.clone(),
            monitors,
            percent: if awake { self.busy } else { None },
            mem_used: 0,
            mem_total: 0,
            temp: perf
                .filter(|p| awake && p.Temperature > 0)
                .and_then(|p| u8::try_from(p.Temperature / 10).ok()),
        };
        if awake {
            for i in 0..self.segments {
                if let Some(result) = self.stats(D3DKMT_QUERYSTATISTICS_SEGMENT, i) {
                    // SAFETY: Truy vấn SEGMENT đã thành công.
                    let seg = unsafe { result.SegmentInformation };
                    if seg.Aperture == 0 {
                        gpu.mem_used += seg.BytesResident;
                        gpu.mem_total += seg.CommitLimit
                    }
                }
            }
        }
        gpu
    }
}

#[derive(Default)]
struct Watch {
    tab: Option<Tab>,
    child: Option<Child>,
    data: Arc<Mutex<Value>>,
}
impl Watch {
    fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.data = Default::default();
    }
    /// `ready` chạy khi có số liệu đầu tiên.
    fn open(&mut self, ready: impl Fn() + Send + 'static) -> io::Result<()> {
        let mut child = Command::new(std::env::current_exe()?)
            .arg("--probe")
            .creation_flags(0x08000000)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let stdout = child.stdout.take().unwrap();
        self.child = Some(child);
        let data = self.data.clone();
        std::thread::Builder::new().name("machine-details".into()).spawn(move || {
            for line in io::BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Ok(value) = serde_json::from_str(&line) {
                    let first = std::mem::replace(&mut *data.lock().unwrap(), value).is_null();
                    if first {
                        ready();
                    }
                }
            }
        }).expect("Không tạo được luồng chi-tiet-may");
        Ok(())
    }
}
impl Drop for Watch {
    fn drop(&mut self) {
        self.stop()
    }
}

/// Trạng thái đọc, dùng chung giữa nhịp 2 giây và lần đọc ngay khi mở thẻ.
struct Reader {
    emit: Emit,
    watch: Arc<Mutex<Watch>>,
    start: Instant,
    previous: Option<(u64, u64)>,
    last: Option<Sample>,
    engines: Option<Option<Engines>>,
    cards: Vec<Adapter>,
    known: Known,
}
impl Reader {
    fn now(&self) -> u64 {
        (self.start.elapsed().as_nanos() / 100) as u64
    }
    fn watched(&self) -> (Option<Tab>, Value) {
        let w = self.watch.lock().unwrap();
        let data = w.data.lock().unwrap().clone();
        (w.tab, data)
    }
    /// Mức bận của GPU là hiệu hai lần đọc, nên lần đầu đọc hai lần cách nhau 120 ms.
    fn sample_cards(&mut self) -> Option<u8> {
        if self.cards.is_empty() {
            self.cards = Adapter::enumerate();
            let now = self.now();
            for card in &mut self.cards {
                card.sample(now);
            }
            std::thread::sleep(Duration::from_millis(120));
        }
        let now = self.now();
        self.cards.iter_mut().filter_map(|a| a.sample(now)).max()
    }
    fn tick(&mut self) {
        let (Some(mut ram), Some(current)) = (ram(), times()) else {
            return;
        };
        let cpu = self
            .previous
            .replace(current)
            .and_then(|p| percent(p, current))
            .unwrap_or_default();
        let now = self.now();
        let (tab, data) = self.watched();
        // Đọc gộp khi đóng thẻ: truy vấn KMT từng node tốn hơn 20 ms trên máy thử.
        let fast = self.engines.get_or_insert_with(Engines::new);
        let gpu = fast.as_mut().and_then(|e| e.sample(now));
        let fallback = fast.is_none() || (gpu.is_none() && self.last.is_some());
        let gpu = if tab == Some(Tab::Gpu) || fallback {
            let peak = self.sample_cards();
            gpu.or(peak)
        } else {
            self.cards.clear();
            gpu
        };
        ram.cached = data["standby"].as_u64().unwrap_or_default().min(ram.free);
        ram.free -= ram.cached;
        let sample = Sample { cpu, gpu, ram };
        if self.last != Some(sample) {
            self.last = Some(sample);
            (self.emit)(Event::Sample(sample))
        }
        if let Some(tab) = tab {
            (self.emit)(Event::Detail(detail(tab, &data, &self.cards, &mut self.known)))
        }
    }
    /// Gửi ngay phần chi tiết của ô vừa mở, không chờ nhịp sau.
    fn show(&mut self) {
        let (Some(tab), data) = self.watched() else {
            return;
        };
        if tab == Tab::Gpu {
            self.sample_cards();
        } else if data.is_null() {
            return;
        }
        (self.emit)(Event::Detail(detail(tab, &data, &self.cards, &mut self.known)))
    }
}

pub struct Machine {
    state: Arc<Mutex<Watch>>,
    worker: Worker,
    reader: Arc<Mutex<Reader>>,
    _poll: PollHandle,
}
impl Machine {
    pub fn start(worker: &Worker, emit: Emit) -> Self {
        let state = Arc::new(Mutex::new(Watch::default()));
        let reader = Arc::new(Mutex::new(Reader {
            emit,
            watch: state.clone(),
            start: Instant::now(),
            previous: None,
            last: None,
            engines: None,
            cards: Vec::new(),
            known: Known::new(),
        }));
        let each = reader.clone();
        let poll = worker.on_bar(1, move || each.lock().unwrap().tick());
        Self { state, worker: worker.clone(), reader, _poll: poll }
    }
    pub fn watch(&self, tab: Option<Tab>) {
        let mut w = self.state.lock().unwrap();
        w.tab = tab;
        if tab.is_none() {
            return w.stop();
        }
        let show = {
            let (worker, reader) = (self.worker.clone(), self.reader.clone());
            move || {
                let reader = reader.clone();
                worker.run(move || reader.lock().unwrap().show())
            }
        };
        if w.child.is_none() {
            let _ = w.open(show.clone());
        }
        show();
    }
}

/// Tên hiển thị và icon đã tra, theo tên exe.
type Known = HashMap<String, Option<(String, Option<Glyph>)>>;

fn detail(tab: Tab, v: &Value, cards: &[Adapter], known: &mut Known) -> Detail {
    let mut apps = |key: &str, n, bytes| {
        let names = crate::clean::processes().unwrap_or_default();
        let mut list = top(
            names
                .iter()
                .filter_map(|(pid, name)| Some((name.as_str(), v[key][pid.to_string()].as_f64()?))),
            n,
            bytes,
        );
        trim_known(known, list.iter().map(|app| app.name.to_lowercase()));
        for app in &mut list {
            let found = known.entry(app.name.to_lowercase()).or_insert_with(|| {
                let pid = names.iter().find(|(_, name)| *name == app.name)?.0;
                Some(crate::busy::describe(pid, &app.name))
            });
            if let Some((name, icon)) = found {
                (app.name, app.icon) = (name.clone(), icon.clone());
            }
        }
        list
    };
    match tab {
        Tab::Ram => Detail::Ram {
            top: apps("ram", 4, true),
        },
        Tab::Cpu => Detail::Cpu {
            cores: v["cores"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|x| x.as_u64().map(|v| v as u8))
                .collect(),
            mhz: v["mhz"].as_u64().unwrap_or_default() as u32,
            temp: v["temp"].as_u64().map(|t| t as u8),
            top: apps("cpu", 4, false),
        },
        Tab::Gpu => {
            let screens = crate::screens::screens().unwrap_or_default();
            Detail::Gpu {
                gpus: cards.iter().map(|c| c.detail(&screens)).collect(),
                top: apps("gpu", 3, false),
            }
        }
        Tab::Clean => Detail::Clean {
            sizes: [
                "apps", "cache", "dirty", "modified", "standby", "low", "registry", "combine",
            ]
            .map(|k| v[k].as_u64()),
        },
        Tab::Procs => Detail::Ram { top: vec![] },
    }
}

// Liên kết tĩnh dù chỉ gọi từ --probe cũng khiến Windows nạp PDH khi mở thanh.
type Open = unsafe extern "system" fn(PCWSTR, usize, *mut PDH_HQUERY) -> u32;
type Add = unsafe extern "system" fn(PDH_HQUERY, PCWSTR, usize, *mut PDH_HCOUNTER) -> u32;
type Collect = unsafe extern "system" fn(PDH_HQUERY) -> u32;
type Array = unsafe extern "system" fn(
    PDH_HCOUNTER,
    PDH_FMT,
    *mut u32,
    *mut u32,
    *mut PDH_FMT_COUNTERVALUE_ITEM_W,
) -> u32;
type Close = unsafe extern "system" fn(PDH_HQUERY) -> u32;

struct Counters {
    query: PDH_HQUERY,
    handles: Vec<PDH_HCOUNTER>,
    collect: Collect,
    array: Array,
    close: Close,
}
impl Drop for Counters {
    fn drop(&mut self) {
        // SAFETY: Query do Open cấp, đóng cả các counter thuộc query.
        unsafe {
            (self.close)(self.query);
        }
    }
}
impl Counters {
    fn new() -> Option<Self> {
        // SAFETY: ABI theo pdh.h; giữ module System32 đến khi tiến trình con thoát.
        unsafe {
            let dll = LoadLibraryExW(w!("pdh.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
            macro_rules! get {
                ($name:literal,$t:ty) => {
                    std::mem::transmute::<unsafe extern "system" fn() -> isize, $t>(GetProcAddress(
                        dll,
                        s!($name),
                    )?)
                };
            }
            let open = get!("PdhOpenQueryW", Open);
            let add = get!("PdhAddEnglishCounterW", Add);
            let collect = get!("PdhCollectQueryData", Collect);
            let array = get!("PdhGetFormattedCounterArrayW", Array);
            let close = get!("PdhCloseQuery", Close);
            let mut query = PDH_HQUERY::default();
            if open(PCWSTR::null(), 0, &mut query) != 0 {
                return None;
            }
            let handles = [
                r"\Processor(*)\% Processor Time",
                r"\Processor Information(_Total)\Processor Frequency",
                r"\Thermal Zone Information(*)\Temperature",
                r"\Memory\Standby Cache Core Bytes",
                r"\Memory\Standby Cache Normal Priority Bytes",
                r"\Memory\Standby Cache Reserve Bytes",
                r"\Memory\Modified Page List Bytes",
                r"\Memory\System Cache Resident Bytes",
                r"\Cache\Dirty Pages",
                r"\Process(*)\ID Process",
                r"\Process(*)\% Processor Time",
                r"\Process(*)\Working Set - Private",
                r"\GPU Engine(*)\Utilization Percentage",
            ]
            .iter()
            .map(|path| {
                let name: Vec<_> = path.encode_utf16().chain([0]).collect();
                let mut handle = PDH_HCOUNTER::default();
                if add(query, PCWSTR(name.as_ptr()), 0, &mut handle) != 0 {
                    return PDH_HCOUNTER::default();
                }
                handle
            })
            .collect();
            Some(Self {
                query,
                handles,
                collect,
                array,
                close,
            })
        }
    }
    fn read(&self, index: usize) -> HashMap<String, f64> {
        let h = self.handles[index];
        let mut values = HashMap::new();
        if h.0.is_null() {
            return values;
        }
        let (mut bytes, mut count) = (0, 0);
        let size = size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>();
        // SAFETY: PDH báo số byte; mảng căn đúng hàng chứa cả các chuỗi tên.
        unsafe {
            let format = PDH_FMT(PDH_FMT_DOUBLE.0 | 0x8000); // PDH_FMT_NOCAP100 trong pdh.h
            if (self.array)(h, format, &mut bytes, &mut count, std::ptr::null_mut())
                != PDH_MORE_DATA
            {
                return values;
            }
            let mut buf =
                vec![PDH_FMT_COUNTERVALUE_ITEM_W::default(); (bytes as usize).div_ceil(size)];
            if (self.array)(h, format, &mut bytes, &mut count, buf.as_mut_ptr()) == 0 {
                for item in buf.iter().take(count as usize) {
                    if item.FmtValue.CStatus <= 1 {
                        let name = if item.szName.is_null() {
                            String::new()
                        } else {
                            item.szName.to_string().unwrap_or_default()
                        };
                        values.insert(name, item.FmtValue.Anonymous.doubleValue);
                    }
                }
            }
        }
        values
    }
    fn sample(&self) -> Option<Value> {
        // SAFETY: Query còn sống và chỉ được đọc trên luồng Worker.
        if unsafe { (self.collect)(self.query) } != 0 {
            return None;
        }
        let scalar = |i| self.read(i).into_values().next().map(|x| x.round() as u64);
        let mut cores: Vec<_> = self
            .read(0)
            .into_iter()
            .filter_map(|(s, v)| Some((s.parse::<u32>().ok()?, v.round() as u8)))
            .collect();
        cores.sort_unstable();
        let temp = self
            .read(2)
            .into_iter()
            .filter(|(s, _)| s.to_ascii_uppercase().contains("CPU"))
            .map(|(_, t)| (t - 273.15).round() as u8)
            .filter(|t| *t > 0 && *t < 150)
            .max();
        let low = scalar(5);
        let standby = [scalar(3), scalar(4), low].into_iter().sum::<Option<u64>>();
        let ids = self.read(9);
        let by_pid = |index, scale: f64| {
            self.read(index)
                .into_iter()
                .filter_map(|(name, v)| {
                    if name == "_Total" {
                        return None;
                    }
                    let pid = *ids.get(&name)? as u32;
                    (pid != 0 && v > 0.).then_some((pid, v / scale))
                })
                .collect::<HashMap<_, _>>()
        };
        let ram = by_pid(11, 1.);
        let cpu = by_pid(10, cores.len().max(1) as f64);
        let mut gpu = HashMap::<u32, f64>::new();
        for (k, v) in self.read(12) {
            if let Some(pid) = k
                .strip_prefix("pid_")
                .and_then(|s| s.split('_').next()?.parse().ok())
            {
                let peak = gpu.entry(pid).or_default();
                *peak = peak.max(v);
            }
        }
        let mut system = Default::default();
        // SAFETY: Windows ghi vào một SYSTEM_INFO hợp lệ.
        unsafe { windows::Win32::System::SystemInformation::GetSystemInfo(&mut system) }
        Some(json!({
            "cores": cores.into_iter().map(|(_,v)|v).collect::<Vec<_>>(),
            "mhz": scalar(1), "temp": temp,
            "standby": standby, "low": low, "modified": scalar(6), "cache": scalar(7),
            "dirty": scalar(8).map(|x|x*u64::from(system.dwPageSize)),
            "apps": ram.values().sum::<f64>() as u64,
            "cpu": cpu, "gpu": gpu, "ram": ram
        }))
    }
}

pub fn probe() -> ExitCode {
    let Some(c) = Counters::new() else {
        return ExitCode::FAILURE;
    };
    // Số phần trăm là hiệu hai lần đọc: đọc trước một lần để dòng đầu tiên đã đủ số.
    c.sample();
    std::thread::sleep(Duration::from_millis(300));
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let worker = Worker::start();
    let _poll = worker.every(1, move || {
        let _ = tx.try_send(());
    });
    while rx.recv().is_ok() {
        let Some(v) = c.sample() else {
            return ExitCode::FAILURE;
        };
        let mut out = io::stdout().lock();
        if writeln!(out, "{v}").and_then(|_| out.flush()).is_err() {
            break;
        }
    }
    ExitCode::SUCCESS
}

fn trim_known(known: &mut Known, top: impl Iterator<Item = String>) {
    if known.len() > 64 {
        let top: Vec<_> = top.collect();
        known.retain(|name, _| top.contains(name));
    }
}

#[test]
fn perf_known() {
    let mut known: Known = (0..250).map(|i| (i.to_string(), None)).collect();
    trim_known(&mut known, ["1".into(), "8".into()].into_iter());
    assert_eq!(known.len(), 2);
    assert!(known.contains_key("1") && known.contains_key("8"));
}

#[test]
#[ignore]
fn perf_poll_machine() {
    let mut reader = Reader {
        emit: Arc::new(|_| {}), watch: Arc::new(Mutex::new(Watch::default())),
        start: Instant::now(), previous: None, last: None, engines: None,
        cards: Vec::new(), known: Known::new(),
    };
    crate::worker::measure_poll("machine", 30, 360, || reader.tick());
    crate::worker::measure_poll("CPU + RAM", 30, 360, || (times(), ram()));
    crate::worker::measure_poll("KMT", 30, 30, || reader.sample_cards());
}

#[test]
fn perf_poll_zero() {
    let mut times = EngineTimes::default();
    for id in 0..500 {
        times.insert(id, 0);
    }
    times.insert(550, 42);
    assert_eq!(times.get(&300), Some(&0));
    assert_eq!(times.get(&550), Some(&42));
    assert_eq!(times.get(&501), None);
    assert_eq!(times.active.len(), 1);
    times.clear();
    assert_eq!(times.get(&300), None);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn closed_card_does_not_load_pdh() {
        // SAFETY: Chỉ tra handle đã nạp, không mở DLL hay thay đổi refcount.
        let loaded = || unsafe { GetModuleHandleW(w!("pdh.dll")).is_ok() };
        assert!(!loaded());
        let worker = Worker::start();
        let (tx, rx) = std::sync::mpsc::channel();
        let machine = Machine::start(
            &worker,
            Arc::new(move |e| {
                if matches!(e, Event::Sample(_)) {
                    let _ = tx.send(());
                }
            }),
        );
        rx.recv_timeout(std::time::Duration::from_secs(8)).unwrap();
        assert!(!loaded());
        assert!(machine.state.lock().unwrap().child.is_none());
    }
    #[test]
    fn deltas() {
        assert_eq!(percent((100, 30), (200, 55)), Some(25));
        assert_eq!(percent((100, 30), (0, 0)), None);
        assert_eq!(percent((100, 30), (120, 0)), None);
        assert_eq!(percent((100, 30), (100, 30)), None);
    }
    #[test]
    fn grouped() {
        let apps = top(
            [
                ("A.exe", 4.),
                ("b.exe", 6.),
                ("a.exe", 5.),
                ("c", 2.),
                ("d", 3.),
                ("e", 1.),
            ],
            4,
            true,
        );
        assert_eq!(apps.len(), 4);
        assert_eq!(apps[0].amount, Amount::Bytes(9));
        assert_eq!(apps[3].name, "c");
    }
}
