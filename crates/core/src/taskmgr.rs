//! Logic thuần cho cửa sổ Trình quản lý tác vụ: Tiến trình, Hiệu năng, Lịch sử, Kết nối, Khởi động.

pub mod history;

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet, VecDeque};

use self::history::{HistoryMetric, HistoryRange, HistoryStore};

use crate::app::App;
use crate::data::{MonitorId, Ms, Pic, Unix};
use crate::msg::{Card, Effect, Place, Sys, Tab};
use crate::procs::{ProcKey, can_kill_proc};
use crate::search;

/// Chiều cao cố định mỗi dòng bảng tiến trình (DIP), khớp vùng bấm >= 28 px.
pub const ROW_H: f32 = 34.0;
/// Độ dài đường biểu đồ 60 giây (mẫu mỗi giây).
pub const HISTORY_LEN: usize = 60;
/// Thứ tự dòng chỉ đổi lại sau ít nhất 3 giây để người dùng kịp bấm.
pub const REORDER_MS: Ms = 3_000;
/// Xác nhận kết thúc phải bấm lần hai trong 3 giây.
pub const KILL_CONFIRM_MS: Ms = 8_000;
/// Số dòng đệm thêm quanh khung nhìn của danh sách ảo.
pub const OVERSCAN_ROWS: usize = 3;
/// Cảnh báo tăng handle liên tục: vượt 5.000 handle và tăng đều trong ít nhất 10 phút.
pub const HANDLE_LEAK_MIN_COUNT: u32 = 5_000;
pub const HANDLE_LEAK_WINDOW_MS: Ms = 600_000;
const HANDLE_SAMPLE_STEP_MS: Ms = 60_000;
const HANDLE_WATCH_THRESHOLD: u32 = 1_000;

/// Năm trang của cửa sổ Trình quản lý tác vụ.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Page {
    #[default]
    Processes,
    Performance,
    History,
    Connections,
    Startup,
}

impl Page {
    pub const ALL: [Page; 5] = [
        Page::Processes,
        Page::Performance,
        Page::History,
        Page::Connections,
        Page::Startup,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Page::Processes => crate::t!("Tiến trình", "Processes"),
            Page::Performance => crate::t!("Hiệu năng", "Performance"),
            Page::History => crate::t!("Lịch sử", "History"),
            Page::Connections => crate::t!("Kết nối", "Connections"),
            Page::Startup => crate::t!("Khởi động", "Startup"),
        }
    }
}

/// Ba kiểu xem của trang Tiến trình.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ViewMode {
    /// Gộp theo app như thẻ Máy tính, bấm mở ra xem tiến trình con.
    #[default]
    Grouped,
    /// Cây cha con thật trên toàn hệ thống.
    Tree,
    /// Danh sách phẳng từng tiến trình.
    Flat,
}

impl ViewMode {
    pub const ALL: [ViewMode; 3] = [ViewMode::Grouped, ViewMode::Tree, ViewMode::Flat];

    pub fn label(self) -> &'static str {
        match self {
            ViewMode::Grouped => crate::t!("Theo app", "By app"),
            ViewMode::Tree => crate::t!("Cây", "Tree"),
            ViewMode::Flat => crate::t!("Danh sách", "List"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SortCol {
    Name,
    #[default]
    Cpu,
    Ram,
    Disk,
    Net,
    Gpu,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SortDir {
    #[default]
    Desc,
    Asc,
}

impl SortDir {
    pub fn flip(self) -> Self {
        match self {
            SortDir::Desc => SortDir::Asc,
            SortDir::Asc => SortDir::Desc,
        }
    }
}

/// Năm mức ưu tiên an toàn (cố ý không có Thời gian thực / Realtime).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ProcPriority {
    Idle,
    BelowNormal,
    Normal,
    AboveNormal,
    High,
}

impl ProcPriority {
    pub const ALL: [ProcPriority; 5] = [
        ProcPriority::Idle,
        ProcPriority::BelowNormal,
        ProcPriority::Normal,
        ProcPriority::AboveNormal,
        ProcPriority::High,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ProcPriority::Idle => crate::t!("Thấp", "Low"),
            ProcPriority::BelowNormal => crate::t!("Dưới thường", "Below normal"),
            ProcPriority::Normal => crate::t!("Thường", "Normal"),
            ProcPriority::AboveNormal => crate::t!("Trên thường", "Above normal"),
            ProcPriority::High => crate::t!("Cao", "High"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PortProto {
    Tcp,
    Udp,
}

impl PortProto {
    pub fn label(self) -> &'static str {
        match self {
            PortProto::Tcp => "TCP",
            PortProto::Udp => "UDP",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ProcPort {
    pub proto: PortProto,
    pub port: u16,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SigInfo {
    Signed(String),
    Unsigned,
    #[default]
    Unknown,
}

/// Thông tin nặng đọc lười trên luồng nền khi người dùng chọn một dòng.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcInspect {
    pub key: ProcKey,
    pub cmdline: Option<String>,
    pub signature: SigInfo,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum InspectState {
    #[default]
    Idle,
    Loading(ProcKey),
    Ready(ProcInspect),
}

/// Một tiến trình do `platform` đọc trong lần chụp 1 giây.
#[derive(Clone, Debug, PartialEq)]
pub struct TaskProc {
    pub pid: u32,
    pub ppid: u32,
    pub start: u64,
    pub started_unix: Unix,
    pub name: String,
    pub exe: String,
    pub path: String,
    pub icon: Option<Pic>,
    pub cpu: f32,
    pub ram: u64,
    pub disk_read_bps: u64,
    pub disk_write_bps: u64,
    pub disk_read_total: u64,
    pub disk_write_total: u64,
    pub net_bps: u64,
    pub gpu: f32,
    pub threads: u32,
    pub handles: u32,
    pub has_window: bool,
    pub hung: bool,
    pub in_windows: bool,
    pub critical: bool,
    pub eco: bool,
    pub elevated: bool,
    pub priority: Option<ProcPriority>,
    pub ports: Vec<ProcPort>,
}

impl TaskProc {
    pub fn key(&self) -> ProcKey {
        ProcKey { pid: self.pid, start: self.start }
    }

    pub fn disk_bps(&self) -> u64 {
        self.disk_read_bps.saturating_add(self.disk_write_bps)
    }

    pub fn display_name(&self) -> &str {
        if self.name.is_empty() { &self.exe } else { &self.name }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CoreKind {
    #[default]
    Standard,
    Performance,
    Efficiency,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CpuCore {
    pub id: u16,
    pub usage: u8,
    pub kind: CoreKind,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CpuPerf {
    pub name: String,
    pub usage: u8,
    pub mhz: u32,
    pub max_mhz: u32,
    pub cores: Vec<CpuCore>,
    pub has_hybrid: bool,
    pub processes: u32,
    pub threads: u32,
    pub handles: u32,
    pub uptime_secs: u64,
    pub temp: Option<u8>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RamPerf {
    pub total: u64,
    pub used: u64,
    pub standby: u64,
    pub free: u64,
    pub commit_used: u64,
    pub commit_limit: u64,
    pub speed_mts: u32,
    pub slots_used: u16,
    pub slots_total: u16,
    pub mem_type: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DiskPerf {
    pub id: u32,
    pub name: String,
    pub letters: Vec<String>,
    pub read_bps: u64,
    pub write_bps: u64,
    pub busy: f32,
    pub latency_ms: f32,
    pub free: u64,
    pub total: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NetPerf {
    pub luid: u64,
    pub name: String,
    pub desc: String,
    pub recv_bps: u64,
    pub sent_bps: u64,
    pub rx_total: u64,
    pub tx_total: u64,
    pub link_bps: u64,
    pub ipv4: String,
    pub gateway: String,
    pub dns: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GpuPerf {
    pub name: String,
    pub usage: u8,
    pub mem_used: u64,
    pub mem_total: u64,
    pub temp: Option<u8>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PerfSnapshot {
    pub cpu: CpuPerf,
    pub ram: RamPerf,
    pub disks: Vec<DiskPerf>,
    pub nets: Vec<NetPerf>,
    pub gpus: Vec<GpuPerf>,
}

/// Năm số liệu tổng hợp trên dải đầu trang Tiến trình.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SummaryTick {
    pub cpu: u8,
    pub ram_pct: u8,
    pub ram_used: u64,
    pub ram_total: u64,
    pub disk_bps: u64,
    pub disk_busy: u8,
    pub net_bps: u64,
    pub gpu: Option<u8>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PerfTarget {
    #[default]
    Cpu,
    Ram,
    Disk(usize),
    Net(usize),
    Gpu(usize),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Badges {
    pub hung: bool,
    pub eco: bool,
    pub elevated: bool,
    pub handle_leak: bool,
}

/// Một dòng phẳng sẵn sàng cho danh sách ảo.
#[derive(Clone, Debug, PartialEq)]
pub struct VisibleRow {
    pub key: ProcKey,
    pub row_id: u64,
    pub depth: u8,
    pub has_children: bool,
    pub expanded: bool,
    pub group_count: usize,
    pub name: String,
    pub exe: String,
    pub icon: Option<Pic>,
    pub cpu: f32,
    pub ram: u64,
    pub disk_bps: u64,
    pub net_bps: u64,
    pub gpu: f32,
    pub badges: Badges,
    pub can_kill: bool,
    pub selected: bool,
    pub active: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VirtualWindow {
    pub start: usize,
    pub end: usize,
    pub total: usize,
    pub total_h: f32,
    pub viewport_h: f32,
    pub scroll_px: f32,
    pub max_scroll: f32,
    pub thumb_h: f32,
    pub thumb_y: f32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfirmKill {
    pub targets: Vec<ProcKey>,
    pub skipped_protected: usize,
    pub tree: bool,
    pub until: Ms,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextSub {
    Priority,
    Copy,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextMenu {
    pub target: ProcKey,
    pub anchor_row: usize,
    pub sub: Option<ContextSub>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyField {
    Name,
    Pid,
    Path,
    Cmdline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConnProto {
    Tcp4,
    Tcp6,
    Udp4,
    Udp6,
}

impl ConnProto {
    pub fn label(self) -> &'static str {
        match self {
            ConnProto::Tcp4 => "TCP",
            ConnProto::Tcp6 => "TCP6",
            ConnProto::Udp4 => "UDP",
            ConnProto::Udp6 => "UDP6",
        }
    }

    pub fn is_v6(self) -> bool {
        matches!(self, ConnProto::Tcp6 | ConnProto::Udp6)
    }

}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConnState {
    Listen,
    Established,
    SynSent,
    SynRcvd,
    FinWait,
    CloseWait,
    Closing,
    LastAck,
    TimeWait,
    Closed,
    Udp,
}

impl ConnState {
    pub fn label(self) -> &'static str {
        match self {
            ConnState::Listen => crate::t!("Đang nghe", "Listening"),
            ConnState::Established => crate::t!("Đang nối", "Established"),
            ConnState::SynSent => crate::t!("Đang gọi", "Connecting"),
            ConnState::SynRcvd => crate::t!("Đang nhận", "Receiving"),
            ConnState::FinWait | ConnState::Closing | ConnState::LastAck => crate::t!("Đang đóng", "Closing"),
            ConnState::CloseWait => crate::t!("Chờ đóng", "Close wait"),
            ConnState::TimeWait => crate::t!("Chờ xong", "Time wait"),
            ConnState::Closed => crate::t!("Đã đóng", "Closed"),
            ConnState::Udp => crate::t!("Đang nghe", "Listening"),
        }
    }

    pub fn is_listening(self) -> bool {
        matches!(self, ConnState::Listen | ConnState::Udp)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ConnFilter {
    #[default]
    All,
    Listen,
    Established,
}

impl ConnFilter {
    pub const ALL: [ConnFilter; 3] = [ConnFilter::All, ConnFilter::Listen, ConnFilter::Established];

    pub fn label(self) -> &'static str {
        match self {
            ConnFilter::All => crate::t!("Tất cả", "All"),
            ConnFilter::Listen => crate::t!("Đang nghe", "Listening"),
            ConnFilter::Established => crate::t!("Đang nối", "Established"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ConnSortCol {
    #[default]
    App,
    Proto,
    Local,
    Remote,
    State,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DnsLookup {
    Pending,
    Resolved(String),
    NotFound,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ConnEntry {
    pub id: u64,
    pub pid: u32,
    pub start: u64,
    pub app: String,
    pub exe: String,
    pub icon: Option<Pic>,
    pub critical: bool,
    pub proto: ConnProto,
    pub local_addr: String,
    pub local_port: u16,
    pub remote_addr: String,
    pub remote_port: u16,
    pub state: ConnState,
}

impl ConnEntry {
    pub fn key(&self) -> ProcKey {
        ProcKey { pid: self.pid, start: self.start }
    }

    pub fn local_endpoint(&self) -> String {
        if self.proto.is_v6() {
            format!("[{}]:{}", self.local_addr, self.local_port)
        } else {
            format!("{}:{}", self.local_addr, self.local_port)
        }
    }

    pub fn has_remote(&self) -> bool {
        !self.remote_addr.is_empty()
            && self.remote_addr != "0.0.0.0"
            && self.remote_addr != "::"
            && self.remote_port > 0
    }

    pub fn remote_endpoint(&self) -> String {
        if !self.has_remote() {
            return "*".into();
        }
        if self.proto.is_v6() {
            format!("[{}]:{}", self.remote_addr, self.remote_port)
        } else {
            format!("{}:{}", self.remote_addr, self.remote_port)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnContextMenu {
    pub id: u64,
    pub anchor_row: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StartupSource {
    UserRun,
    MachineRun,
    MachineRun32,
    UserFolder,
    CommonFolder,
    StoreApp,
    ScheduledTask,
}

impl StartupSource {
    pub fn label(self) -> &'static str {
        match self {
            StartupSource::UserRun => crate::t!("Registry (Người dùng)", "Registry (user)"),
            StartupSource::MachineRun => crate::t!("Registry (Máy)", "Registry (machine)"),
            StartupSource::MachineRun32 => crate::t!("Registry (Máy 32-bit)", "Registry (32-bit machine)"),
            StartupSource::UserFolder => crate::t!("Thư mục Startup", "Startup folder"),
            StartupSource::CommonFolder => crate::t!("Thư mục Startup (Máy)", "Startup folder (machine)"),
            StartupSource::StoreApp => crate::t!("Ứng dụng Store", "Store apps"),
            StartupSource::ScheduledTask => crate::t!("Tác vụ lên lịch", "Scheduled tasks"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum StartupFilter {
    #[default]
    All,
    Enabled,
    Disabled,
}

impl StartupFilter {
    pub const ALL: [StartupFilter; 3] = [
        StartupFilter::All,
        StartupFilter::Enabled,
        StartupFilter::Disabled,
    ];

    pub fn label(self) -> &'static str {
        match self {
            StartupFilter::All => crate::t!("Tất cả", "All"),
            StartupFilter::Enabled => crate::t!("Đang bật", "Enabled"),
            StartupFilter::Disabled => crate::t!("Đang tắt", "Disabled"),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct StartupItem {
    /// Khoá định danh ổn định để khớp dòng và đối chiếu mã số khi bật tắt qua `pilune-clean`.
    pub id: String,
    pub row_id: u64,
    pub name: String,
    pub source: StartupSource,
    /// Đường dẫn file đích để mở vị trí file (không dùng cho việc ghi registry từ ngoài).
    pub path: String,
    pub icon: Option<Pic>,
    pub enabled: bool,
    pub missing: bool,
    /// Đã xác nhận mất file trên ổ còn truy cập được và nguồn hỗ trợ xoá.
    pub deletable: bool,
    pub needs_admin: bool,
    pub policy_locked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartupContextMenu {
    pub row_id: u64,
    pub anchor_row: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WatchMode {
    #[default]
    Off,
    Paused,
    Active { page: Page },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Data {
    Snapshot {
        self_pid: u32,
        net_supported: bool,
        summary: SummaryTick,
        list: Vec<TaskProc>,
        perf: Option<Box<PerfSnapshot>>,
    },
    Inspected {
        seq: u32,
        info: ProcInspect,
    },
    CmdlineCopied {
        key: ProcKey,
        cmdline: Option<String>,
    },
    History(Box<HistoryStore>),
    Connections {
        self_pid: u32,
        list: Vec<ConnEntry>,
    },
    HostResolved {
        ip: String,
        host: Option<String>,
    },
    Startup(Vec<StartupItem>),
    StartupDeleted { ids: Vec<String>, failed: usize },
    StartupToggled {
        id: String,
        enabled: bool,
        ok: bool,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Do {
    Open { select: Option<ProcKey> },
    OpenFromCard,
    ToggleHotkey { foreground: bool },
    Close,
    Minimize,
    SetPaused(bool),
    WindowMoved(i32, i32),
    Page(Page),
    ViewMode(ViewMode),
    Sort(SortCol),
    Query(String),
    ClearQuery,
    ToggleExpand(ProcKey),
    RowClick { key: ProcKey, ctrl: bool, shift: bool },
    MoveCursor { delta: isize, shift: bool },
    ExpandActive(bool),
    ToggleDetail,
    CloseDetail,
    OpenContextMenu { key: ProcKey, row_idx: usize },
    ContextSub(Option<ContextSub>),
    CloseContextMenu,
    KillSelected,
    KillTree(ProcKey),
    ConfirmKillNow,
    CancelKill,
    Eco(ProcKey, bool),
    Priority(ProcKey, ProcPriority),
    Reveal(String),
    Copy(ProcKey, CopyField),
    SearchWeb(ProcKey),
    HoverTable(bool),
    SetFreeze(bool),
    ScrollSteps(i32),
    ScrollTo(f32),
    SetViewport(f32),
    PerfSelect(PerfTarget),
    ToggleHeaderMenu,
    OpenWindowsTaskMgr,
    Escape,

    // Trang Lịch sử.
    HistoryRange(HistoryRange),
    HistoryMetric(HistoryMetric),
    HistoryPick(Unix),
    ClearHistory,

    // Trang Kết nối.
    ConnFilter(ConnFilter),
    ConnSort(ConnSortCol),
    ConnQuery(String),
    ConnClearQuery,
    ConnSelect(u64),
    ConnContextMenu { id: u64, row_idx: usize },
    ConnKill(u64),
    ConnOpenLocalhost(u16),
    ConnCopyAddr(String),
    ConnResolve(String),

    // Trang Khởi động.
    StartupFilter(StartupFilter),
    StartupQuery(String),
    StartupClearQuery,
    StartupRefresh,
    StartupToggle(String),
    StartupDelete(Vec<String>),
    StartupDeleteNow,
    StartupDeleteCancel,
    StartupContextMenu { row_id: u64, anchor_row: usize },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ask {
    Watch(WatchMode),
    Inspect { seq: u32, pid: u32, start: u64, path: String },
    CopyCmdline { pid: u32, start: u64 },
    Kill(Vec<ProcKey>),
    Eco { pid: u32, start: u64, on: bool },
    Priority { pid: u32, start: u64, priority: ProcPriority },
    Minimize,
    FocusSearch,
    LoadHistory,
    ClearHistory,
    ResolveHost(String),
    LoadStartup,
    DeleteStartup(Vec<String>),
    ToggleStartup { id: String, enable: bool },
}

#[derive(Clone, Debug, Default, PartialEq)]
struct HandleTrend {
    samples: VecDeque<(Ms, u32)>,
    leaking: bool,
}

impl HandleTrend {
    fn push(&mut self, now: Ms, handles: u32) {
        if let Some(&(last_ms, _)) = self.samples.back()
            && now.saturating_sub(last_ms) < HANDLE_SAMPLE_STEP_MS
        {
            return;
        }
        self.samples.push_back((now, handles));
        while self.samples.len() > 12 {
            self.samples.pop_front();
        }
        self.leaking = self.evaluate(now, handles);
    }

    fn evaluate(&self, now: Ms, handles: u32) -> bool {
        if handles <= HANDLE_LEAK_MIN_COUNT || self.samples.len() < 10 {
            return false;
        }
        let Some(&(first_ms, first_h)) = self.samples.front() else {
            return false;
        };
        if now.saturating_sub(first_ms) < HANDLE_LEAK_WINDOW_MS || handles <= first_h {
            return false;
        }
        let mut drops = 0usize;
        let mut rises = 0usize;
        for pair in self.samples.make_contiguous_view() {
            if pair.1 > pair.0 {
                rises += 1;
            } else if pair.1 < pair.0 {
                drops += 1;
            }
        }
        let steps = self.samples.len().saturating_sub(1);
        drops == 0 && rises * 5 >= steps * 4
    }
}

trait PairIter {
    fn make_contiguous_view(&self) -> Vec<(u32, u32)>;
}

impl PairIter for VecDeque<(Ms, u32)> {
    fn make_contiguous_view(&self) -> Vec<(u32, u32)> {
        let mut out = Vec::with_capacity(self.len().saturating_sub(1));
        for i in 1..self.len() {
            out.push((self[i - 1].1, self[i].1));
        }
        out
    }
}

#[derive(Clone, Debug, PartialEq)]
struct PendingSnapshot {
    now: Ms,
    self_pid: u32,
    net_supported: bool,
    summary: SummaryTick,
    list: Vec<TaskProc>,
    perf: Option<PerfSnapshot>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TaskMgrState {
    pub monitor: MonitorId,
    pub page: Page,
    pub view: ViewMode,
    pub sort: SortCol,
    pub sort_dir: SortDir,
    pub query: String,
    pub query_turn: u32,
    pub loaded: bool,
    pub paused: bool,
    pub net_supported: bool,
    pub self_pid: u32,

    pub summary: SummaryTick,
    pub cpu_hist: VecDeque<f32>,
    pub ram_hist: VecDeque<f32>,
    pub disk_hist: VecDeque<f32>,
    pub net_hist: VecDeque<f32>,
    pub gpu_hist: VecDeque<f32>,

    pub perf: PerfSnapshot,
    pub perf_target: PerfTarget,
    pub disk_hists: HashMap<u32, VecDeque<f32>>,
    pub net_hists: HashMap<u64, VecDeque<f32>>,
    pub gpu_hists: Vec<VecDeque<f32>>,

    pub procs: Vec<TaskProc>,
    pub expanded: HashSet<ProcKey>,
    /// Trong chế độ Cây, mặc định mở sẵn toàn cây; chỉ lưu các nút người dùng đã bấm gập.
    pub tree_collapsed: HashSet<ProcKey>,
    pub selected: HashSet<ProcKey>,
    pub active: Option<ProcKey>,
    pub anchor: Option<ProcKey>,
    pub detail_open: bool,
    pub inspect: InspectState,
    pub context_menu: Option<ContextMenu>,
    /// Chỗ con trỏ lúc bấm phải, theo toạ độ cửa sổ, để menu mở ngay cạnh con trỏ.
    pub menu_at: Option<(f32, f32)>,
    pub header_menu: bool,
    pub confirm_kill: Option<ConfirmKill>,

    pub hovered: bool,
    pub frozen: bool,
    pub scroll_px: f32,
    pub viewport_h: f32,

    visible: Vec<VisibleRow>,
    order: Vec<ProcKey>,
    last_reorder: Ms,
    inspect_seq: u32,
    handle_trends: HashMap<ProcKey, HandleTrend>,
    deferred: Option<PendingSnapshot>,

    // Trang Lịch sử.
    pub history: HistoryStore,
    pub history_loaded: bool,
    pub history_range: HistoryRange,
    pub history_metric: HistoryMetric,
    pub history_selected_ts: Option<Unix>,

    // Trang Kết nối.
    pub connections: Vec<ConnEntry>,
    pub conn_loaded: bool,
    pub conn_filter: ConnFilter,
    pub conn_sort: ConnSortCol,
    pub conn_sort_dir: SortDir,
    pub conn_query: String,
    pub conn_query_turn: u32,
    pub conn_selected: Option<u64>,
    pub conn_menu: Option<ConnContextMenu>,
    pub conn_scroll_px: f32,
    pub dns_cache: HashMap<String, DnsLookup>,
    conn_visible: Vec<usize>,

    // Trang Khởi động.
    pub startup: Vec<StartupItem>,
    pub startup_loaded: bool,
    pub startup_filter: StartupFilter,
    pub startup_query: String,
    pub startup_query_turn: u32,
    pub startup_busy: HashSet<String>,
    pub startup_confirm: Option<Vec<String>>,
    pub startup_menu: Option<StartupContextMenu>,
    pub startup_scroll_px: f32,
    startup_visible: Vec<usize>,
}

impl Default for TaskMgrState {
    fn default() -> Self {
        Self::new(0)
    }
}

fn push_hist(buf: &mut VecDeque<f32>, value: f32) {
    if buf.len() >= HISTORY_LEN {
        buf.pop_front();
    }
    buf.push_back(if value.is_finite() { value.max(0.0) } else { 0.0 });
}

fn row_id_of(key: ProcKey, depth: u8) -> u64 {
    ((key.pid as u64) << 32) ^ key.start.rotate_left(17) ^ u64::from(depth)
}

fn same_app_proc(a: &TaskProc, b: &TaskProc) -> bool {
    if !a.path.is_empty() && !b.path.is_empty() {
        a.path.chars().count() == b.path.chars().count()
            && a.path.chars().zip(b.path.chars()).all(|(x, y)| {
                (matches!(x, '\\' | '/') && matches!(y, '\\' | '/'))
                    || x.to_lowercase().eq(y.to_lowercase())
            })
    } else {
        !a.exe.is_empty() && a.exe.eq_ignore_ascii_case(&b.exe)
    }
}

fn cmp_ascii_ci(a: &str, b: &str) -> Ordering {
    for (ca, cb) in a.chars().zip(b.chars()) {
        let ord = ca.to_ascii_lowercase().cmp(&cb.to_ascii_lowercase());
        if ord != Ordering::Equal {
            return ord;
        }
    }
    a.len().cmp(&b.len())
}

#[derive(Clone, Debug)]
enum QueryFilter {
    None,
    Port(String),
    Text(String),
}

impl QueryFilter {
    fn parse(raw: &str) -> Self {
        let q = raw.trim();
        if q.is_empty() {
            return Self::None;
        }
        if let Some(rest) = q.strip_prefix(':') {
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            if !digits.is_empty() {
                return Self::Port(digits);
            }
        }
        Self::Text(search::bare(q))
    }

    fn is_active(&self) -> bool {
        !matches!(self, Self::None)
    }

    fn matches(&self, p: &TaskProc) -> bool {
        match self {
            Self::None => true,
            Self::Port(want) => {
                if let Ok(exact) = want.parse::<u16>()
                    && p.ports.iter().any(|pp| pp.port == exact)
                {
                    return true;
                }
                p.ports.iter().any(|pp| pp.port.to_string().starts_with(want))
            }
            Self::Text(q) => {
                if q.bytes().all(|b| b.is_ascii_digit()) && p.pid.to_string().contains(q.as_str()) {
                    return true;
                }
                search::bare(p.display_name()).contains(q.as_str())
                    || search::bare(&p.exe).contains(q.as_str())
                    || (!p.path.is_empty() && search::bare(&p.path).contains(q.as_str()))
            }
        }
    }
}

struct SortMetrics<'a> {
    key: ProcKey,
    name: &'a str,
    cpu: f32,
    ram: u64,
    disk_bps: u64,
    net_bps: u64,
    gpu: f32,
}

fn cmp_metrics(a: &SortMetrics<'_>, b: &SortMetrics<'_>, col: SortCol, dir: SortDir) -> Ordering {
    let base = match col {
        SortCol::Name => cmp_ascii_ci(a.name, b.name),
        SortCol::Cpu => a.cpu.total_cmp(&b.cpu),
        SortCol::Ram => a.ram.cmp(&b.ram),
        SortCol::Disk => a.disk_bps.cmp(&b.disk_bps),
        SortCol::Net => a.net_bps.cmp(&b.net_bps),
        SortCol::Gpu => a.gpu.total_cmp(&b.gpu),
    };
    let ordered = match dir {
        SortDir::Asc => base,
        SortDir::Desc => base.reverse(),
    };
    ordered
        .then_with(|| cmp_ascii_ci(a.name, b.name))
        .then_with(|| a.key.pid.cmp(&b.key.pid))
}

/// Dựng bản đồ cha hợp lệ (không vòng lặp, không cha đã chết, không cha PID tái sử dụng).
fn build_parent_forest(procs: &[TaskProc], same_app_only: bool) -> Vec<Option<usize>> {
    let mut by_pid: HashMap<u32, usize> = HashMap::with_capacity(procs.len());
    for (i, p) in procs.iter().enumerate() {
        by_pid.entry(p.pid).or_insert(i);
    }

    let mut parent_of: Vec<Option<usize>> = Vec::with_capacity(procs.len());
    for p in procs {
        let valid = if p.ppid == 0 || p.ppid == p.pid {
            None
        } else if let Some(&pi) = by_pid.get(&p.ppid) {
            let parent = &procs[pi];
            // Cha khởi động sau con nghĩa là PID đã được Windows cấp lại cho tiến trình khác.
            if (parent.start > 0 && p.start > 0 && parent.start > p.start)
                || (same_app_only && !same_app_proc(parent, p))
            {
                None
            } else {
                Some(pi)
            }
        } else {
            None
        };
        parent_of.push(valid);
    }

    // Phá mọi vòng lặp cha con: chọn nút khởi động sớm nhất trong vòng làm gốc cố định.
    let mut state = vec![0u8; procs.len()]; // 0: chưa thăm, 1: đang thăm, 2: xong
    for i in 0..procs.len() {
        if state[i] != 0 {
            continue;
        }
        let mut path: Vec<usize> = Vec::new();
        let mut cur = Some(i);
        while let Some(u) = cur {
            if state[u] == 2 {
                break;
            }
            if state[u] == 1 {
                if let Some(pos) = path.iter().position(|&x| x == u) {
                    let chosen = path[pos..]
                        .iter()
                        .copied()
                        .min_by_key(|&k| (procs[k].start, procs[k].pid))
                        .unwrap_or(u);
                    parent_of[chosen] = None;
                }
                break;
            }
            state[u] = 1;
            path.push(u);
            cur = parent_of[u];
        }
        for node in path {
            state[node] = 2;
        }
    }
    parent_of
}

fn find_root(idx: usize, parent_of: &[Option<usize>]) -> usize {
    let mut cur = idx;
    while let Some(p) = parent_of[cur] {
        cur = p;
    }
    cur
}

pub(crate) fn virtual_window_for(total: usize, scroll_px: f32, viewport_h: f32) -> VirtualWindow {
    let vh = viewport_h.max(ROW_H);
    let total_h = total as f32 * ROW_H;
    let max_scroll = (total_h - vh).max(0.0);
    let scroll_px = scroll_px.clamp(0.0, max_scroll);
    let full_visible = (vh / ROW_H).floor().max(1.0) as usize;
    let ceil_visible = (vh / ROW_H).ceil().max(1.0) as usize;
    let start = if max_scroll <= 0.0 || total <= full_visible {
        0
    } else if (scroll_px - max_scroll).abs() < 0.5 {
        total.saturating_sub(full_visible)
    } else {
        ((scroll_px / ROW_H).floor() as usize).min(total.saturating_sub(1))
    };
    let end = (start + ceil_visible + OVERSCAN_ROWS).min(total);
    let thumb_h = if total_h <= vh {
        vh
    } else {
        ((vh / total_h) * vh).clamp(24.0, vh)
    };
    let thumb_y = if max_scroll <= 0.0 {
        0.0
    } else {
        (scroll_px / max_scroll) * (vh - thumb_h)
    };
    VirtualWindow {
        start,
        end,
        total,
        total_h,
        viewport_h: vh,
        scroll_px,
        max_scroll,
        thumb_h,
        thumb_y,
    }
}

impl TaskMgrState {
    pub fn new(monitor: MonitorId) -> Self {
        Self {
            monitor,
            page: Page::Processes,
            view: ViewMode::Grouped,
            sort: SortCol::Cpu,
            sort_dir: SortDir::Desc,
            query: String::new(),
            query_turn: 0,
            loaded: false,
            paused: false,
            net_supported: false,
            self_pid: 0,
            summary: SummaryTick::default(),
            cpu_hist: VecDeque::with_capacity(HISTORY_LEN),
            ram_hist: VecDeque::with_capacity(HISTORY_LEN),
            disk_hist: VecDeque::with_capacity(HISTORY_LEN),
            net_hist: VecDeque::with_capacity(HISTORY_LEN),
            gpu_hist: VecDeque::with_capacity(HISTORY_LEN),
            perf: PerfSnapshot::default(),
            perf_target: PerfTarget::Cpu,
            disk_hists: HashMap::new(),
            net_hists: HashMap::new(),
            gpu_hists: Vec::new(),
            procs: Vec::new(),
            expanded: HashSet::new(),
            tree_collapsed: HashSet::new(),
            selected: HashSet::new(),
            active: None,
            anchor: None,
            detail_open: false,
            inspect: InspectState::Idle,
            context_menu: None,
            menu_at: None,
            header_menu: false,
            confirm_kill: None,
            hovered: false,
            frozen: false,
            scroll_px: 0.0,
            viewport_h: 408.0,
            visible: Vec::new(),
            order: Vec::new(),
            last_reorder: 0,
            inspect_seq: 0,
            handle_trends: HashMap::new(),
            deferred: None,
            history: HistoryStore::new(),
            history_loaded: false,
            history_range: HistoryRange::Hour1,
            history_metric: HistoryMetric::Cpu,
            history_selected_ts: None,
            connections: Vec::new(),
            conn_loaded: false,
            conn_filter: ConnFilter::All,
            conn_sort: ConnSortCol::App,
            conn_sort_dir: SortDir::Asc,
            conn_query: String::new(),
            conn_query_turn: 0,
            conn_selected: None,
            conn_menu: None,
            conn_scroll_px: 0.0,
            dns_cache: HashMap::new(),
            conn_visible: Vec::new(),
            startup: Vec::new(),
            startup_loaded: false,
            startup_filter: StartupFilter::All,
            startup_query: String::new(),
            startup_query_turn: 0,
            startup_busy: HashSet::new(),
            startup_confirm: None,
            startup_menu: None,
            startup_scroll_px: 0.0,
            startup_visible: Vec::new(),
        }
    }

    pub fn watch_mode(&self, away: bool) -> WatchMode {
        if away || self.paused || matches!(self.page, Page::History | Page::Startup) {
            WatchMode::Paused
        } else {
            WatchMode::Active { page: self.page }
        }
    }

    pub fn conn_rows(&self) -> &[usize] {
        &self.conn_visible
    }

    pub fn startup_rows(&self) -> &[usize] {
        &self.startup_visible
    }

    pub fn find_conn(&self, id: u64) -> Option<&ConnEntry> {
        self.connections.iter().find(|c| c.id == id)
    }

    pub fn can_delete_startup(&self, item: &StartupItem) -> bool {
        item.deletable && !item.policy_locked && !self.startup_busy.contains(&item.id)
    }

    pub fn find_startup_by_row(&self, row_id: u64) -> Option<&StartupItem> {
        self.startup.iter().find(|s| s.row_id == row_id)
    }

    pub fn page_virtual_window(&self, viewport_h: f32) -> VirtualWindow {
        match self.page {
            Page::Processes => self.virtual_window(viewport_h),
            Page::Connections => virtual_window_for(self.conn_visible.len(), self.conn_scroll_px, viewport_h),
            Page::Startup => virtual_window_for(self.startup_visible.len(), self.startup_scroll_px, viewport_h),
            Page::Performance | Page::History => virtual_window_for(0, 0.0, viewport_h),
        }
    }

    pub fn rows(&self) -> &[VisibleRow] {
        &self.visible
    }

    pub fn virtual_window(&self, viewport_h: f32) -> VirtualWindow {
        let total = self.visible.len();
        let vh = viewport_h.max(ROW_H);
        let total_h = total as f32 * ROW_H;
        let max_scroll = (total_h - vh).max(0.0);
        let scroll_px = self.scroll_px.clamp(0.0, max_scroll);
        let full_visible = (vh / ROW_H).floor().max(1.0) as usize;
        let ceil_visible = (vh / ROW_H).ceil().max(1.0) as usize;
        let start = if max_scroll <= 0.0 || total <= full_visible {
            0
        } else if (scroll_px - max_scroll).abs() < 0.5 {
            total.saturating_sub(full_visible)
        } else {
            ((scroll_px / ROW_H).floor() as usize).min(total.saturating_sub(1))
        };
        let end = (start + ceil_visible + OVERSCAN_ROWS).min(total);
        let thumb_h = if total_h <= vh {
            vh
        } else {
            ((vh / total_h) * vh).clamp(24.0, vh)
        };
        let thumb_y = if max_scroll <= 0.0 {
            0.0
        } else {
            (scroll_px / max_scroll) * (vh - thumb_h)
        };
        VirtualWindow {
            start,
            end,
            total,
            total_h,
            viewport_h: vh,
            scroll_px,
            max_scroll,
            thumb_h,
            thumb_y,
        }
    }

    pub fn find_proc(&self, key: ProcKey) -> Option<&TaskProc> {
        self.procs.iter().find(|p| p.key() == key)
    }

    pub fn parent_proc(&self, proc: &TaskProc) -> Option<&TaskProc> {
        if proc.ppid == 0 || proc.ppid == proc.pid {
            return None;
        }
        self.procs
            .iter()
            .find(|p| p.pid == proc.ppid && (p.start == 0 || proc.start == 0 || p.start <= proc.start))
    }

    pub fn is_handle_leaking(&self, key: ProcKey) -> bool {
        self.handle_trends.get(&key).is_some_and(|t| t.leaking)
    }

    /// Trả về `(các tiến trình có thể kết thúc trong cây, số tiến trình được bảo vệ đã bỏ qua)`.
    pub fn kill_tree_targets(&self, root: ProcKey) -> (Vec<ProcKey>, usize) {
        let Some(root_idx) = self.procs.iter().position(|p| p.key() == root) else {
            return (Vec::new(), 0);
        };
        let parent_of = build_parent_forest(&self.procs, false);
        let mut children: Vec<Vec<usize>> = vec![Vec::new(); self.procs.len()];
        for (i, p) in parent_of.iter().enumerate() {
            if let Some(pi) = *p {
                children[pi].push(i);
            }
        }
        let mut stack = vec![root_idx];
        let mut seen = HashSet::from([root_idx]);
        let mut killable = Vec::new();
        let mut skipped = 0usize;
        while let Some(u) = stack.pop() {
            let p = &self.procs[u];
            if can_kill_proc(p.pid, self.self_pid, p.critical, &p.exe) {
                killable.push(p.key());
            } else {
                skipped += 1;
            }
            for &ch in &children[u] {
                if seen.insert(ch) {
                    stack.push(ch);
                }
            }
        }
        (killable, skipped)
    }

    pub fn on_data(&mut self, now: Ms, data: Data, fx: &mut Vec<Effect>) {
        match data {
            Data::Snapshot {
                self_pid,
                net_supported,
                summary,
                list,
                perf,
            } => {
                let perf = perf.map(|b| *b);
                if self.frozen || self.context_menu.is_some() || self.header_menu {
                    self.deferred = Some(PendingSnapshot {
                        now,
                        self_pid,
                        net_supported,
                        summary,
                        list,
                        perf,
                    });
                    return;
                }
                self.deferred = None;
                self.apply_snapshot(now, self_pid, net_supported, summary, list, perf, fx);
            }
            Data::Inspected { seq, info } => {
                if seq == self.inspect_seq && self.active == Some(info.key) {
                    self.inspect = InspectState::Ready(info);
                }
            }
            Data::CmdlineCopied { key, cmdline } => {
                if let Some(cmd) = cmdline {
                    if !cmd.is_empty() {
                        fx.push(Effect::Copy(cmd.clone()));
                    }
                    if let InspectState::Ready(ref mut info) = self.inspect
                        && info.key == key
                        && info.cmdline.is_none()
                    {
                        info.cmdline = Some(cmd);
                    }
                }
            }
            Data::History(store) => {
                self.history = *store;
                self.history_loaded = true;
                if let Some(sel) = self.history_selected_ts {
                    if !self.history.records.iter().any(|r| r.ts == sel) {
                        self.history_selected_ts = self.history.records.last().map(|r| r.ts);
                    }
                } else {
                    self.history_selected_ts = self.history.records.last().map(|r| r.ts);
                }
            }
            Data::Connections { self_pid, list } => {
                self.self_pid = self_pid;
                // Giữ các dòng dưới menu, trừ khi chính kết nối đó đã mất.
                if self.header_menu || self.conn_menu.as_ref().is_some_and(|m| list.iter().any(|c| c.id == m.id)) {
                    return;
                }
                self.connections = list;
                self.conn_loaded = true;
                if self.conn_menu.as_ref().is_some_and(|m| !self.connections.iter().any(|c| c.id == m.id)) {
                    self.conn_menu = None;
                }
                if self.conn_selected.is_some_and(|id| !self.connections.iter().any(|c| c.id == id)) {
                    self.conn_selected = None;
                }
                self.rebuild_connections();
            }
            Data::HostResolved { ip, host } => {
                self.dns_cache.insert(
                    ip,
                    match host {
                        Some(h) if !h.is_empty() => DnsLookup::Resolved(h),
                        _ => DnsLookup::NotFound,
                    },
                );
                if !self.conn_query.trim().is_empty() {
                    self.rebuild_connections();
                }
            }
            Data::Startup(list) => {
                self.startup = list;
                self.startup_loaded = true;
                if self.startup_menu.as_ref().is_some_and(|m| !self.startup.iter().any(|s| s.row_id == m.row_id)) {
                    self.startup_menu = None;
                }
                self.rebuild_startup();
            }
            Data::StartupDeleted { ids, .. } => {
                for id in ids {
                    self.startup_busy.remove(&id);
                }
                fx.push(Effect::TaskMgr(Ask::LoadStartup));
            }
            Data::StartupToggled { id, enabled, ok } => {
                self.startup_busy.remove(&id);
                if ok
                    && let Some(item) = self.startup.iter_mut().find(|s| s.id == id)
                {
                    item.enabled = enabled;
                    self.rebuild_startup();
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_snapshot(
        &mut self,
        now: Ms,
        self_pid: u32,
        net_supported: bool,
        summary: SummaryTick,
        list: Vec<TaskProc>,
        perf: Option<PerfSnapshot>,
        fx: &mut Vec<Effect>,
    ) {
        self.self_pid = self_pid;
        self.net_supported = net_supported;
        if !net_supported && self.sort == SortCol::Net {
            self.sort = SortCol::Cpu;
        }
        self.loaded = true;
        self.summary = summary;

        push_hist(&mut self.cpu_hist, f32::from(summary.cpu));
        push_hist(&mut self.ram_hist, f32::from(summary.ram_pct));
        push_hist(&mut self.disk_hist, summary.disk_bps as f32);
        push_hist(&mut self.net_hist, summary.net_bps as f32);
        if let Some(g) = summary.gpu {
            push_hist(&mut self.gpu_hist, f32::from(g));
        }

        if let Some(p) = perf {
            for d in &p.disks {
                push_hist(
                    self.disk_hists.entry(d.id).or_insert_with(|| VecDeque::with_capacity(HISTORY_LEN)),
                    d.busy,
                );
            }
            let disk_ids: HashSet<u32> = p.disks.iter().map(|d| d.id).collect();
            self.disk_hists.retain(|id, _| disk_ids.contains(id));

            for n in &p.nets {
                push_hist(
                    self.net_hists.entry(n.luid).or_insert_with(|| VecDeque::with_capacity(HISTORY_LEN)),
                    n.recv_bps.saturating_add(n.sent_bps) as f32,
                );
            }
            let net_ids: HashSet<u64> = p.nets.iter().map(|n| n.luid).collect();
            self.net_hists.retain(|id, _| net_ids.contains(id));

            if self.gpu_hists.len() != p.gpus.len() {
                self.gpu_hists.resize_with(p.gpus.len(), || VecDeque::with_capacity(HISTORY_LEN));
            }
            for (i, g) in p.gpus.iter().enumerate() {
                push_hist(&mut self.gpu_hists[i], f32::from(g.usage));
            }
            self.perf = p;
            self.clamp_perf_target();
        }

        // Cập nhật theo dõi rò rỉ handle cho tiến trình có từ 1.000 handle trở lên.
        let mut alive: HashSet<ProcKey> = HashSet::with_capacity(list.len());
        for proc in &list {
            let k = proc.key();
            alive.insert(k);
            if proc.handles >= HANDLE_WATCH_THRESHOLD {
                self.handle_trends.entry(k).or_default().push(now, proc.handles);
            }
        }
        self.handle_trends.retain(|k, _| alive.contains(k));

        self.procs = list;
        self.expanded.retain(|k| alive.contains(k));
        self.tree_collapsed.retain(|k| alive.contains(k));
        self.selected.retain(|k| alive.contains(k));
        if self.active.is_some_and(|k| !alive.contains(&k)) {
            self.active = None;
            self.inspect = InspectState::Idle;
        }
        if self.anchor.is_some_and(|k| !alive.contains(&k)) {
            self.anchor = self.active;
        }
        if self.context_menu.as_ref().is_some_and(|m| !alive.contains(&m.target)) {
            self.context_menu = None;
        }

        let force_reorder = self.order.is_empty()
            || (!self.hovered && now.saturating_sub(self.last_reorder) >= REORDER_MS);
        self.rebuild_visible(now, force_reorder);

        // Nếu đang mở khung chi tiết cho một dòng vừa chọn từ thẻ Máy tính chưa có dữ liệu chi tiết.
        if self.detail_open
            && let Some(active) = self.active
            && matches!(self.inspect, InspectState::Idle)
        {
            self.request_inspect(active, fx);
        }
    }

    fn clamp_perf_target(&mut self) {
        match self.perf_target {
            PerfTarget::Disk(i) if i >= self.perf.disks.len() => self.perf_target = PerfTarget::Cpu,
            PerfTarget::Net(i) if i >= self.perf.nets.len() => self.perf_target = PerfTarget::Cpu,
            PerfTarget::Gpu(i) if i >= self.perf.gpus.len() => self.perf_target = PerfTarget::Cpu,
            _ => {}
        }
    }

    fn request_inspect(&mut self, key: ProcKey, fx: &mut Vec<Effect>) {
        let Some((pid, start, path)) = self.find_proc(key).map(|p| (p.pid, p.start, p.path.clone())) else {
            self.inspect = InspectState::Idle;
            return;
        };
        if let InspectState::Ready(ref info) = self.inspect
            && info.key == key
        {
            return;
        }
        self.inspect_seq = self.inspect_seq.wrapping_add(1);
        self.inspect = InspectState::Loading(key);
        fx.push(Effect::TaskMgr(Ask::Inspect {
            seq: self.inspect_seq,
            pid,
            start,
            path,
        }));
    }

    pub fn on_do(&mut self, now: Ms, web_template: &str, what: Do, fx: &mut Vec<Effect>) {
        match what {
            Do::Open { .. }
            | Do::OpenFromCard
            | Do::ToggleHotkey { .. }
            | Do::Close
            | Do::Minimize
            | Do::SetPaused(_)
            | Do::WindowMoved(..)
            | Do::OpenWindowsTaskMgr => {}
            Do::Page(page) => {
                if self.page != page {
                    self.page = page;
                    self.startup_confirm = None;
                    self.context_menu = None;
                    self.conn_menu = None;
                    self.startup_menu = None;
                    self.header_menu = false;
                    self.confirm_kill = None;
                    match page {
                        Page::History => fx.push(Effect::TaskMgr(Ask::LoadHistory)),
                        Page::Startup => fx.push(Effect::TaskMgr(Ask::LoadStartup)),
                        _ => {}
                    }
                }
            }
            Do::ViewMode(mode) => {
                if self.view != mode {
                    self.view = mode;
                    self.order.clear();
                    self.context_menu = None;
                    self.scroll_px = 0.0;
                    self.rebuild_visible(now, true);
                }
            }
            Do::Sort(col) => {
                if col == SortCol::Net && !self.net_supported {
                    self.page = Page::Performance;
                    if !self.perf.nets.is_empty() {
                        self.perf_target = PerfTarget::Net(0);
                    }
                    return;
                }
                if self.sort == col {
                    self.sort_dir = self.sort_dir.flip();
                } else {
                    self.sort = col;
                    self.sort_dir = if col == SortCol::Name { SortDir::Asc } else { SortDir::Desc };
                }
                self.order.clear();
                self.rebuild_visible(now, true);
            }
            Do::Query(text) => {
                self.query = text;
                self.scroll_px = 0.0;
                self.context_menu = None;
                self.rebuild_visible(now, true);
            }
            Do::ClearQuery => {
                self.query.clear();
                self.query_turn = self.query_turn.wrapping_add(1);
                self.scroll_px = 0.0;
                self.rebuild_visible(now, true);
            }
            Do::ToggleExpand(key) => {
                match self.view {
                    ViewMode::Grouped => {
                        if !self.expanded.remove(&key) {
                            self.expanded.insert(key);
                        }
                    }
                    ViewMode::Tree => {
                        if !self.tree_collapsed.remove(&key) {
                            self.tree_collapsed.insert(key);
                        }
                    }
                    ViewMode::Flat => return,
                }
                self.rebuild_visible(now, false);
            }
            Do::RowClick { key, ctrl, shift } => {
                self.context_menu = None;
                self.header_menu = false;
                self.confirm_kill = None;
                if shift {
                    let anchor = self.anchor.unwrap_or(key);
                    self.select_range(anchor, key);
                    self.active = Some(key);
                } else if ctrl {
                    if self.selected.remove(&key) {
                        // Chi tiết và nút Kết thúc phải cùng trỏ vào lựa chọn còn lại.
                        self.active = self.visible.iter().map(|r| r.key).find(|k| self.selected.contains(k));
                    } else {
                        self.selected.insert(key);
                        self.active = Some(key);
                    }
                    self.anchor = Some(key);
                } else {
                    self.selected.clear();
                    self.selected.insert(key);
                    self.active = Some(key);
                    self.anchor = Some(key);
                }
                self.sync_row_selection();
                if self.detail_open
                    && let Some(active) = self.active
                {
                    self.request_inspect(active, fx);
                }
            }
            Do::MoveCursor { delta, shift } => {
                if self.visible.is_empty() {
                    return;
                }
                self.context_menu = None;
                self.confirm_kill = None;
                let cur_idx = self
                    .active
                    .and_then(|k| self.visible.iter().position(|r| r.key == k));
                let next_idx = match cur_idx {
                    Some(i) => {
                        let moved = i as isize + delta;
                        moved.clamp(0, self.visible.len() as isize - 1) as usize
                    }
                    None => if delta < 0 { self.visible.len() - 1 } else { 0 },
                };
                let next_key = self.visible[next_idx].key;
                if shift {
                    let anchor = self.anchor.unwrap_or(next_key);
                    self.anchor = Some(anchor);
                    self.select_range(anchor, next_key);
                } else {
                    self.selected.clear();
                    self.selected.insert(next_key);
                    self.anchor = Some(next_key);
                }
                self.active = Some(next_key);
                self.sync_row_selection();
                self.ensure_index_visible(next_idx);
                if self.detail_open {
                    self.request_inspect(next_key, fx);
                }
            }
            Do::ExpandActive(open) => {
                let Some(key) = self.active else { return };
                match self.view {
                    ViewMode::Grouped => {
                        if open { self.expanded.insert(key); } else { self.expanded.remove(&key); }
                    }
                    ViewMode::Tree => {
                        if open { self.tree_collapsed.remove(&key); } else { self.tree_collapsed.insert(key); }
                    }
                    ViewMode::Flat => return,
                }
                self.rebuild_visible(now, false);
            }
            Do::ToggleDetail => {
                self.context_menu = None;
                if self.detail_open {
                    self.detail_open = false;
                } else {
                    if self.active.is_none()
                        && let Some(first) = self.visible.first()
                    {
                        self.active = Some(first.key);
                        self.selected.insert(first.key);
                        self.anchor = Some(first.key);
                        self.sync_row_selection();
                    }
                    self.detail_open = true;
                    if let Some(key) = self.active {
                        self.request_inspect(key, fx);
                    }
                }
            }
            Do::CloseDetail => {
                self.detail_open = false;
            }
            Do::OpenContextMenu { key, row_idx } => {
                self.header_menu = false;
                if !self.selected.contains(&key) {
                    self.selected.clear();
                    self.selected.insert(key);
                    self.anchor = Some(key);
                }
                self.active = Some(key);
                self.sync_row_selection();
                self.context_menu = Some(ContextMenu { target: key, anchor_row: row_idx, sub: None });
            }
            Do::ContextSub(sub) => {
                if let Some(m) = &mut self.context_menu {
                    m.sub = if m.sub == sub { None } else { sub };
                }
            }
            Do::CloseContextMenu => {
                self.context_menu = None;
                self.conn_menu = None;
                self.startup_menu = None;
                self.header_menu = false;
            }
            Do::KillSelected => {
                self.context_menu = None;
                let mut candidates: Vec<ProcKey> = self.selected.iter().copied().collect();
                // Dòng gốc Theo app đại diện cho cả nhóm, kể cả khi đang thu gọn.
                // Dùng cùng cách nhóm với giao diện để loại app khác và phiên độc lập.
                if self.view == ViewMode::Grouped && !candidates.is_empty() {
                    let parents = build_parent_forest(&self.procs, true);
                    for (i, proc) in self.procs.iter().enumerate() {
                        let root = find_root(i, &parents);
                        if root != i && self.selected.contains(&self.procs[root].key()) {
                            candidates.push(proc.key());
                        }
                    }
                }
                candidates.sort_unstable();
                candidates.dedup();
                let mut targets = Vec::new();
                let mut skipped = 0usize;
                for key in candidates {
                    if let Some(p) = self.find_proc(key) {
                        if can_kill_proc(p.pid, self.self_pid, p.critical, &p.exe) {
                            targets.push(key);
                        } else {
                            skipped += 1;
                        }
                    }
                }
                if targets.is_empty() && skipped == 0 {
                    self.confirm_kill = None;
                    return;
                }
                if let Some(existing) = &self.confirm_kill
                    && !existing.tree
                    && !targets.is_empty()
                    && existing.targets == targets
                    && now < existing.until
                {
                    let to_kill = targets;
                    self.confirm_kill = None;
                    fx.push(Effect::TaskMgr(Ask::Kill(to_kill)));
                } else {
                    self.confirm_kill = Some(ConfirmKill {
                        targets,
                        skipped_protected: skipped,
                        tree: false,
                        until: now.saturating_add(KILL_CONFIRM_MS),
                    });
                }
            }
            Do::KillTree(root) => {
                self.context_menu = None;
                let (mut targets, skipped) = self.kill_tree_targets(root);
                targets.sort_unstable();
                if targets.is_empty() && skipped == 0 {
                    self.confirm_kill = None;
                    return;
                }
                if let Some(existing) = &self.confirm_kill
                    && existing.tree
                    && !targets.is_empty()
                    && existing.targets == targets
                    && now < existing.until
                {
                    let to_kill = targets;
                    self.confirm_kill = None;
                    fx.push(Effect::TaskMgr(Ask::Kill(to_kill)));
                } else {
                    self.confirm_kill = Some(ConfirmKill {
                        targets,
                        skipped_protected: skipped,
                        tree: true,
                        until: now.saturating_add(KILL_CONFIRM_MS),
                    });
                }
            }
            Do::ConfirmKillNow => {
                if let Some(conf) = self.confirm_kill.take()
                    && !conf.targets.is_empty()
                {
                    fx.push(Effect::TaskMgr(Ask::Kill(conf.targets)));
                }
            }
            Do::CancelKill => {
                self.confirm_kill = None;
            }
            Do::Eco(key, on) => {
                self.context_menu = None;
                let Some(p) = self.find_proc(key) else { return };
                if p.pid <= 4 || p.pid == self.self_pid || p.critical {
                    return;
                }
                fx.push(Effect::TaskMgr(Ask::Eco { pid: p.pid, start: p.start, on }));
            }
            Do::Priority(key, priority) => {
                self.context_menu = None;
                let Some(p) = self.find_proc(key) else { return };
                if p.pid <= 4 || p.pid == self.self_pid || p.critical {
                    return;
                }
                fx.push(Effect::TaskMgr(Ask::Priority { pid: p.pid, start: p.start, priority }));
            }
            Do::Reveal(path) => {
                self.context_menu = None;
                self.startup_menu = None;
                if !path.is_empty() {
                    fx.push(Effect::RevealFile(path));
                }
            }
            Do::Copy(key, field) => {
                self.context_menu = None;
                let Some(p) = self.find_proc(key) else { return };
                match field {
                    CopyField::Name => fx.push(Effect::Copy(p.display_name().to_string())),
                    CopyField::Pid => fx.push(Effect::Copy(p.pid.to_string())),
                    CopyField::Path => {
                        if !p.path.is_empty() {
                            fx.push(Effect::Copy(p.path.clone()));
                        }
                    }
                    CopyField::Cmdline => {
                        if let InspectState::Ready(ref info) = self.inspect
                            && info.key == key
                            && let Some(ref cmd) = info.cmdline
                        {
                            fx.push(Effect::Copy(cmd.clone()));
                        } else {
                            fx.push(Effect::TaskMgr(Ask::CopyCmdline { pid: p.pid, start: p.start }));
                        }
                    }
                }
            }
            Do::SearchWeb(key) => {
                self.context_menu = None;
                let Some(p) = self.find_proc(key) else { return };
                let q = if p.exe.is_empty() {
                    p.display_name().to_string()
                } else {
                    format!("{} {}", p.exe, p.display_name())
                };
                fx.push(Effect::OpenUrl(search::web_url(web_template, &q)));
            }
            Do::HoverTable(on) => {
                self.hovered = on;
            }
            Do::SetFreeze(on) => {
                if self.frozen == on {
                    return;
                }
                self.frozen = on;
                if !on && self.context_menu.is_none() && !self.header_menu
                    && let Some(pending) = self.deferred.take()
                {
                    self.apply_snapshot(
                        pending.now,
                        pending.self_pid,
                        pending.net_supported,
                        pending.summary,
                        pending.list,
                        pending.perf,
                        fx,
                    );
                }
            }
            Do::ScrollSteps(steps) => {
                let delta = -(steps as f32) * ROW_H * 3.0;
                self.set_active_scroll(self.active_scroll() + delta);
            }
            Do::ScrollTo(px) => {
                self.set_active_scroll(px);
            }
            Do::SetViewport(h) => {
                self.viewport_h = h.max(ROW_H);
                self.set_scroll(self.scroll_px);
                self.clamp_extra_scrolls();
            }
            Do::PerfSelect(target) => {
                self.perf_target = target;
            }
            Do::ToggleHeaderMenu => {
                self.header_menu = !self.header_menu;
                self.context_menu = None;
            }
            Do::Escape => {
                if self.context_menu.take().is_some()
                    || self.conn_menu.take().is_some()
                    || self.startup_menu.take().is_some()
                    || self.header_menu
                {
                    self.header_menu = false;
                } else if self.startup_confirm.take().is_some() || self.confirm_kill.take().is_some() {
                } else if self.page == Page::Processes && self.detail_open {
                    self.detail_open = false;
                } else if self.page == Page::Processes && !self.query.is_empty() {
                    self.query.clear();
                    self.query_turn = self.query_turn.wrapping_add(1);
                    self.rebuild_visible(now, true);
                } else if self.page == Page::Connections && !self.conn_query.is_empty() {
                    self.conn_query.clear();
                    self.conn_query_turn = self.conn_query_turn.wrapping_add(1);
                    self.rebuild_connections();
                } else if self.page == Page::Startup && !self.startup_query.is_empty() {
                    self.startup_query.clear();
                    self.startup_query_turn = self.startup_query_turn.wrapping_add(1);
                    self.rebuild_startup();
                }
            }
            Do::HistoryRange(range) => {
                if self.history_range != range {
                    self.history_range = range;
                    self.history_selected_ts = None;
                }
            }
            Do::HistoryMetric(metric) => {
                self.history_metric = metric;
            }
            Do::HistoryPick(ts) => {
                self.history_selected_ts = Some(ts);
            }
            Do::ClearHistory => {
                self.history.clear();
                self.history_selected_ts = None;
                fx.push(Effect::TaskMgr(Ask::ClearHistory));
            }
            Do::ConnFilter(filter) => {
                if self.conn_filter != filter {
                    self.conn_filter = filter;
                    self.conn_scroll_px = 0.0;
                    self.conn_menu = None;
                    self.rebuild_connections();
                }
            }
            Do::ConnSort(col) => {
                if self.conn_sort == col {
                    self.conn_sort_dir = self.conn_sort_dir.flip();
                } else {
                    self.conn_sort = col;
                    self.conn_sort_dir = SortDir::Asc;
                }
                self.rebuild_connections();
            }
            Do::ConnQuery(q) => {
                self.conn_query = q;
                self.conn_scroll_px = 0.0;
                self.conn_menu = None;
                self.rebuild_connections();
            }
            Do::ConnClearQuery => {
                self.conn_query.clear();
                self.conn_query_turn = self.conn_query_turn.wrapping_add(1);
                self.conn_scroll_px = 0.0;
                self.rebuild_connections();
            }
            Do::ConnSelect(id) => {
                self.conn_menu = None;
                self.header_menu = false;
                self.confirm_kill = None;
                self.conn_selected = Some(id);
            }
            Do::ConnContextMenu { id, row_idx } => {
                self.header_menu = false;
                self.conn_selected = Some(id);
                self.conn_menu = Some(ConnContextMenu { id, anchor_row: row_idx });
            }
            Do::ConnKill(id) => {
                self.conn_menu = None;
                let Some(c) = self.find_conn(id) else { return };
                if !can_kill_proc(c.pid, self.self_pid, c.critical, &c.exe) {
                    self.confirm_kill = Some(ConfirmKill {
                        targets: vec![],
                        skipped_protected: 1,
                        tree: false,
                        until: now.saturating_add(KILL_CONFIRM_MS),
                    });
                    return;
                }
                let target = c.key();
                if let Some(existing) = &self.confirm_kill
                    && !existing.tree
                    && existing.targets == [target]
                    && now < existing.until
                {
                    self.confirm_kill = None;
                    fx.push(Effect::TaskMgr(Ask::Kill(vec![target])));
                } else {
                    self.confirm_kill = Some(ConfirmKill {
                        targets: vec![target],
                        skipped_protected: 0,
                        tree: false,
                        until: now.saturating_add(KILL_CONFIRM_MS),
                    });
                }
            }
            Do::ConnOpenLocalhost(port) => {
                self.conn_menu = None;
                if port > 0 {
                    fx.push(Effect::OpenUrl(format!("http://localhost:{port}")));
                }
            }
            Do::ConnCopyAddr(addr) => {
                self.conn_menu = None;
                if !addr.is_empty() {
                    fx.push(Effect::Copy(addr));
                }
            }
            Do::ConnResolve(ip) => {
                self.conn_menu = None;
                if ip.is_empty() || ip == "0.0.0.0" || ip == "::" {
                    return;
                }
                if !matches!(self.dns_cache.get(&ip), Some(DnsLookup::Pending)) {
                    self.dns_cache.insert(ip.clone(), DnsLookup::Pending);
                    fx.push(Effect::TaskMgr(Ask::ResolveHost(ip)));
                }
            }
            Do::StartupFilter(filter) => {
                if self.startup_filter != filter {
                    self.startup_filter = filter;
                    self.startup_scroll_px = 0.0;
                    self.startup_menu = None;
                    self.rebuild_startup();
                }
            }
            Do::StartupQuery(q) => {
                self.startup_query = q;
                self.startup_scroll_px = 0.0;
                self.startup_menu = None;
                self.rebuild_startup();
            }
            Do::StartupClearQuery => {
                self.startup_query.clear();
                self.startup_query_turn = self.startup_query_turn.wrapping_add(1);
                self.startup_scroll_px = 0.0;
                self.rebuild_startup();
            }
            Do::StartupDelete(ids) => {
                self.startup_menu = None;
                let ids: HashSet<_> = ids.into_iter().collect();
                let selected: Vec<_> = self.startup_rows().iter()
                    .map(|&i| &self.startup[i])
                    .filter(|s| ids.contains(&s.id) && self.can_delete_startup(s))
                    .map(|s| s.id.clone()).collect();
                self.startup_confirm = (!selected.is_empty() && self.page == Page::Startup).then_some(selected);
            }
            Do::StartupDeleteCancel => self.startup_confirm = None,
            Do::StartupDeleteNow => {
                if let Some(ids) = self.startup_confirm.take() {
                    self.startup_busy.extend(ids.iter().cloned());
                    fx.push(Effect::TaskMgr(Ask::DeleteStartup(ids)));
                }
            }
            Do::StartupRefresh => {
                self.startup_confirm = None;
                self.startup_menu = None;
                fx.push(Effect::TaskMgr(Ask::LoadStartup));
            }
            Do::StartupToggle(id) => {
                self.startup_confirm = None;
                self.startup_menu = None;
                if self.startup_busy.contains(&id) {
                    return;
                }
                let Some(item) = self.startup.iter().find(|s| s.id == id) else { return };
                if item.policy_locked {
                    return;
                }
                let enable = !item.enabled;
                self.startup_busy.insert(id.clone());
                fx.push(Effect::TaskMgr(Ask::ToggleStartup { id, enable }));
            }
            Do::StartupContextMenu { row_id, anchor_row } => {
                self.header_menu = false;
                self.startup_menu = Some(StartupContextMenu { row_id, anchor_row });
            }
        }
    }

    fn active_scroll(&self) -> f32 {
        match self.page {
            Page::Processes => self.scroll_px,
            Page::Connections => self.conn_scroll_px,
            Page::Startup => self.startup_scroll_px,
            Page::Performance | Page::History => 0.0,
        }
    }

    fn set_active_scroll(&mut self, to: f32) {
        match self.page {
            Page::Processes => self.set_scroll(to),
            Page::Connections => {
                let max = (self.conn_visible.len() as f32 * ROW_H - self.viewport_h).max(0.0);
                self.conn_scroll_px = to.clamp(0.0, max);
            }
            Page::Startup => {
                let max = (self.startup_visible.len() as f32 * ROW_H - self.viewport_h).max(0.0);
                self.startup_scroll_px = to.clamp(0.0, max);
            }
            Page::Performance | Page::History => {}
        }
    }

    fn clamp_extra_scrolls(&mut self) {
        let conn_max = (self.conn_visible.len() as f32 * ROW_H - self.viewport_h).max(0.0);
        self.conn_scroll_px = self.conn_scroll_px.clamp(0.0, conn_max);
        let st_max = (self.startup_visible.len() as f32 * ROW_H - self.viewport_h).max(0.0);
        self.startup_scroll_px = self.startup_scroll_px.clamp(0.0, st_max);
    }

    fn rebuild_connections(&mut self) {
        let raw_q = self.conn_query.trim();
        let port_q = raw_q.strip_prefix(':').map(str::trim).filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()));
        let bare_q = (!raw_q.is_empty()).then(|| search::bare(raw_q));
        let lower_q = raw_q.to_ascii_lowercase();

        let mut idx: Vec<usize> = (0..self.connections.len())
            .filter(|&i| {
                let c = &self.connections[i];
                let state_ok = match self.conn_filter {
                    ConnFilter::All => true,
                    ConnFilter::Listen => c.state.is_listening(),
                    ConnFilter::Established => c.state == ConnState::Established,
                };
                if !state_ok {
                    return false;
                }
                if let Some(pq) = port_q {
                    let exact = pq.parse::<u16>().ok();
                    return exact == Some(c.local_port)
                        || (c.has_remote() && exact == Some(c.remote_port))
                        || c.local_port.to_string().starts_with(pq)
                        || (c.has_remote() && c.remote_port.to_string().starts_with(pq));
                }
                if let Some(ref bq) = bare_q {
                    if c.local_addr.to_ascii_lowercase().contains(&lower_q)
                        || (c.has_remote() && c.remote_addr.to_ascii_lowercase().contains(&lower_q))
                        || c.local_port.to_string().contains(&lower_q)
                        || (c.has_remote() && c.remote_port.to_string().contains(&lower_q))
                        || c.pid.to_string().contains(&lower_q)
                        || search::bare(&c.app).contains(bq.as_str())
                        || search::bare(&c.exe).contains(bq.as_str())
                        || c.proto.label().to_ascii_lowercase().contains(&lower_q)
                    {
                        return true;
                    }
                    if let Some(DnsLookup::Resolved(host)) = self.dns_cache.get(&c.remote_addr)
                        && host.to_ascii_lowercase().contains(&lower_q)
                    {
                        return true;
                    }
                    return false;
                }
                true
            })
            .collect();

        let col = self.conn_sort;
        let dir = self.conn_sort_dir;
        let conns = &self.connections;
        idx.sort_by(|&a, &b| {
            let ca = &conns[a];
            let cb = &conns[b];
            let base = match col {
                ConnSortCol::App => cmp_ascii_ci(&ca.app, &cb.app),
                ConnSortCol::Proto => ca.proto.label().cmp(cb.proto.label()),
                ConnSortCol::Local => ca.local_port.cmp(&cb.local_port).then_with(|| ca.local_addr.cmp(&cb.local_addr)),
                ConnSortCol::Remote => ca.remote_addr.cmp(&cb.remote_addr).then_with(|| ca.remote_port.cmp(&cb.remote_port)),
                ConnSortCol::State => ca.state.label().cmp(cb.state.label()),
            };
            let ord = match dir {
                SortDir::Asc => base,
                SortDir::Desc => base.reverse(),
            };
            ord.then_with(|| ca.local_port.cmp(&cb.local_port)).then_with(|| ca.id.cmp(&cb.id))
        });
        self.conn_visible = idx;
        self.clamp_extra_scrolls();
    }

    fn rebuild_startup(&mut self) {
        self.startup_confirm = None;
        let raw_q = self.startup_query.trim();
        let bare_q = (!raw_q.is_empty()).then(|| search::bare(raw_q));
        let mut idx: Vec<usize> = (0..self.startup.len())
            .filter(|&i| {
                let s = &self.startup[i];
                let ok = match self.startup_filter {
                    StartupFilter::All => true,
                    StartupFilter::Enabled => s.enabled,
                    StartupFilter::Disabled => !s.enabled,
                };
                if !ok {
                    return false;
                }
                if let Some(ref bq) = bare_q {
                    return search::bare(&s.name).contains(bq.as_str())
                        || search::bare(s.source.label()).contains(bq.as_str())
                        || (!s.path.is_empty() && search::bare(&s.path).contains(bq.as_str()));
                }
                true
            })
            .collect();

        let list = &self.startup;
        idx.sort_by(|&a, &b| {
            let sa = &list[a];
            let sb = &list[b];
            sb.enabled
                .cmp(&sa.enabled)
                .then_with(|| cmp_ascii_ci(&sa.name, &sb.name))
                .then_with(|| sa.row_id.cmp(&sb.row_id))
        });
        self.startup_visible = idx;
        self.clamp_extra_scrolls();
    }

    fn set_scroll(&mut self, to: f32) {
        let total_h = self.visible.len() as f32 * ROW_H;
        let max_scroll = (total_h - self.viewport_h).max(0.0);
        self.scroll_px = to.clamp(0.0, max_scroll);
    }

    fn ensure_index_visible(&mut self, idx: usize) {
        let top = idx as f32 * ROW_H;
        let bottom = top + ROW_H;
        if top < self.scroll_px {
            self.set_scroll(top);
        } else if bottom > self.scroll_px + self.viewport_h {
            self.set_scroll(bottom - self.viewport_h);
        }
    }

    fn select_range(&mut self, a: ProcKey, b: ProcKey) {
        let Some(ia) = self.visible.iter().position(|r| r.key == a) else {
            self.selected.insert(b);
            return;
        };
        let Some(ib) = self.visible.iter().position(|r| r.key == b) else {
            return;
        };
        let (lo, hi) = if ia <= ib { (ia, ib) } else { (ib, ia) };
        self.selected.clear();
        for row in &self.visible[lo..=hi] {
            self.selected.insert(row.key);
        }
    }

    fn sync_row_selection(&mut self) {
        for r in &mut self.visible {
            r.selected = self.selected.contains(&r.key);
            r.active = self.active == Some(r.key);
        }
    }

    fn badges_for(&self, p: &TaskProc) -> Badges {
        Badges {
            hung: p.hung,
            eco: p.eco,
            elevated: p.elevated,
            handle_leak: self.is_handle_leaking(p.key()),
        }
    }

    fn rebuild_visible(&mut self, now: Ms, force_reorder: bool) {
        let filter = QueryFilter::parse(&self.query);
        let filtering = filter.is_active();
        let should_reorder = force_reorder || self.order.is_empty();

        let out = match self.view {
            ViewMode::Flat => self.build_flat(&filter, now, should_reorder),
            ViewMode::Grouped => self.build_grouped(&filter, filtering, now, should_reorder),
            ViewMode::Tree => self.build_tree(&filter, filtering, now, should_reorder),
        };
        self.visible = out;
        self.set_scroll(self.scroll_px);
    }

    fn make_proc_row(&self, p: &TaskProc, depth: u8, has_children: bool, expanded: bool, group_count: usize) -> VisibleRow {
        let key = p.key();
        VisibleRow {
            key,
            row_id: row_id_of(key, depth),
            depth,
            has_children,
            expanded,
            group_count,
            name: p.display_name().to_string(),
            exe: p.exe.clone(),
            icon: p.icon.clone(),
            cpu: p.cpu.clamp(0.0, 100.0),
            ram: p.ram,
            disk_bps: p.disk_bps(),
            net_bps: p.net_bps,
            gpu: p.gpu.clamp(0.0, 100.0),
            badges: self.badges_for(p),
            can_kill: can_kill_proc(p.pid, self.self_pid, p.critical, &p.exe),
            selected: self.selected.contains(&key),
            active: self.active == Some(key),
        }
    }

    fn build_flat(&mut self, filter: &QueryFilter, now: Ms, should_reorder: bool) -> Vec<VisibleRow> {
        let mut idx: Vec<usize> = (0..self.procs.len())
            .filter(|&i| filter.matches(&self.procs[i]))
            .collect();
        let (sort, dir) = (self.sort, self.sort_dir);
        let procs = &self.procs;
        let metrics_of = |i: usize| {
            let p = &procs[i];
            SortMetrics {
                key: p.key(),
                name: p.display_name(),
                cpu: p.cpu,
                ram: p.ram,
                disk_bps: p.disk_bps(),
                net_bps: p.net_bps,
                gpu: p.gpu,
            }
        };
        let keys: Vec<ProcKey> = procs.iter().map(TaskProc::key).collect();
        let mut order_work = std::mem::take(&mut self.order);
        if should_reorder {
            idx.sort_by(|&a, &b| cmp_metrics(&metrics_of(a), &metrics_of(b), sort, dir));
            order_work = idx.iter().map(|&i| keys[i]).collect();
            self.last_reorder = now;
        } else {
            let mut by_key: HashMap<ProcKey, usize> = HashMap::with_capacity(idx.len());
            for &i in &idx {
                by_key.insert(keys[i], i);
            }
            let mut kept = Vec::with_capacity(idx.len());
            for k in &order_work {
                if let Some(i) = by_key.remove(k) {
                    kept.push(i);
                }
            }
            let mut newcomers: Vec<usize> = by_key.into_values().collect();
            newcomers.sort_by(|&a, &b| cmp_metrics(&metrics_of(a), &metrics_of(b), sort, dir));
            kept.extend(newcomers);
            order_work = kept.iter().map(|&i| keys[i]).collect();
            idx = kept;
        }
        self.order = order_work;

        idx.into_iter()
            .map(|i| self.make_proc_row(&self.procs[i], 0, false, false, 1))
            .collect()
    }

    fn build_grouped(&mut self, filter: &QueryFilter, filtering: bool, now: Ms, should_reorder: bool) -> Vec<VisibleRow> {
        let parent_of = build_parent_forest(&self.procs, true);
        let mut members: HashMap<usize, Vec<usize>> = HashMap::new();
        for i in 0..self.procs.len() {
            let root = find_root(i, &parent_of);
            members.entry(root).or_default().push(i);
        }

        struct GroupAgg {
            root: usize,
            children: Vec<usize>,
            cpu: f32,
            ram: u64,
            disk_bps: u64,
            net_bps: u64,
            gpu: f32,
            badges: Badges,
        }

        let mut groups: Vec<GroupAgg> = Vec::with_capacity(members.len());
        for (root, list) in members {
            let matches_any = !filtering || list.iter().any(|&i| filter.matches(&self.procs[i]));
            if !matches_any {
                continue;
            }
            let mut cpu = 0.0f32;
            let mut ram = 0u64;
            let mut disk_bps = 0u64;
            let mut net_bps = 0u64;
            let mut gpu = 0.0f32;
            let mut badges = Badges::default();
            let mut children = Vec::new();
            for &i in &list {
                let p = &self.procs[i];
                cpu += p.cpu.clamp(0.0, 100.0);
                ram = ram.saturating_add(p.ram);
                disk_bps = disk_bps.saturating_add(p.disk_bps());
                net_bps = net_bps.saturating_add(p.net_bps);
                gpu += p.gpu.clamp(0.0, 100.0);
                let b = self.badges_for(p);
                badges.hung |= b.hung;
                badges.eco |= b.eco;
                badges.elevated |= b.elevated;
                badges.handle_leak |= b.handle_leak;
                if i != root {
                    children.push(i);
                }
            }
            groups.push(GroupAgg {
                root,
                children,
                cpu: cpu.clamp(0.0, 100.0),
                ram,
                disk_bps,
                net_bps,
                gpu: gpu.clamp(0.0, 100.0),
                badges,
            });
        }

        let (sort, dir) = (self.sort, self.sort_dir);
        let procs = &self.procs;
        let mut group_idx: Vec<usize> = (0..groups.len()).collect();
        let g_metrics = |gi: usize| {
            let g = &groups[gi];
            let p = &procs[g.root];
            SortMetrics {
                key: p.key(),
                name: p.display_name(),
                cpu: g.cpu,
                ram: g.ram,
                disk_bps: g.disk_bps,
                net_bps: g.net_bps,
                gpu: g.gpu,
            }
        };
        let mut order_work = std::mem::take(&mut self.order);
        if should_reorder {
            group_idx.sort_by(|&a, &b| cmp_metrics(&g_metrics(a), &g_metrics(b), sort, dir));
            order_work = group_idx.iter().map(|&gi| procs[groups[gi].root].key()).collect();
            self.last_reorder = now;
        } else {
            let mut by_key: HashMap<ProcKey, usize> = HashMap::with_capacity(group_idx.len());
            for &gi in &group_idx {
                by_key.insert(procs[groups[gi].root].key(), gi);
            }
            let mut kept = Vec::with_capacity(group_idx.len());
            for k in &order_work {
                if let Some(gi) = by_key.remove(k) {
                    kept.push(gi);
                }
            }
            let mut newcomers: Vec<usize> = by_key.into_values().collect();
            newcomers.sort_by(|&a, &b| cmp_metrics(&g_metrics(a), &g_metrics(b), sort, dir));
            kept.extend(newcomers);
            order_work = kept.iter().map(|&gi| procs[groups[gi].root].key()).collect();
            group_idx = kept;
        }
        self.order = order_work;

        let mut out = Vec::with_capacity(group_idx.len());
        for gi in group_idx {
            let g = &mut groups[gi];
            let root_p = &self.procs[g.root];
            let root_key = root_p.key();
            let has_children = !g.children.is_empty();
            let child_matched = filtering && g.children.iter().any(|&ci| filter.matches(&self.procs[ci]));
            let expanded = has_children && (self.expanded.contains(&root_key) || child_matched);
            out.push(VisibleRow {
                key: root_key,
                row_id: row_id_of(root_key, 0),
                depth: 0,
                has_children,
                expanded,
                group_count: 1 + g.children.len(),
                name: root_p.display_name().to_string(),
                exe: root_p.exe.clone(),
                icon: root_p.icon.clone(),
                cpu: g.cpu,
                ram: g.ram,
                disk_bps: g.disk_bps,
                net_bps: g.net_bps,
                gpu: g.gpu,
                badges: g.badges,
                can_kill: can_kill_proc(root_p.pid, self.self_pid, root_p.critical, &root_p.exe),
                selected: self.selected.contains(&root_key),
                active: self.active == Some(root_key),
            });
            if expanded {
                let procs = &self.procs;
                g.children.sort_by(|&a, &b| {
                    let pa = &procs[a];
                    let pb = &procs[b];
                    let ma = SortMetrics {
                        key: pa.key(),
                        name: pa.display_name(),
                        cpu: pa.cpu,
                        ram: pa.ram,
                        disk_bps: pa.disk_bps(),
                        net_bps: pa.net_bps,
                        gpu: pa.gpu,
                    };
                    let mb = SortMetrics {
                        key: pb.key(),
                        name: pb.display_name(),
                        cpu: pb.cpu,
                        ram: pb.ram,
                        disk_bps: pb.disk_bps(),
                        net_bps: pb.net_bps,
                        gpu: pb.gpu,
                    };
                    cmp_metrics(&ma, &mb, sort, dir)
                });
                for &ci in &g.children {
                    if filtering && !filter.matches(&self.procs[ci]) {
                        continue;
                    }
                    out.push(self.make_proc_row(&self.procs[ci], 1, false, false, 1));
                }
            }
        }
        out
    }

    fn build_tree(&mut self, filter: &QueryFilter, filtering: bool, now: Ms, should_reorder: bool) -> Vec<VisibleRow> {
        let parent_of = build_parent_forest(&self.procs, false);
        let mut children: Vec<Vec<usize>> = vec![Vec::new(); self.procs.len()];
        let mut roots = Vec::new();
        for (i, p) in parent_of.iter().enumerate() {
            match *p {
                Some(pi) => children[pi].push(i),
                None => roots.push(i),
            }
        }

        // Khi đang lọc, giữ nút khớp và mọi tổ tiên của nó.
        let keep: Vec<bool> = if filtering {
            let mut k = vec![false; self.procs.len()];
            for (i, proc_item) in self.procs.iter().enumerate() {
                if filter.matches(proc_item) {
                    let mut cur = Some(i);
                    while let Some(u) = cur {
                        if k[u] {
                            break;
                        }
                        k[u] = true;
                        cur = parent_of[u];
                    }
                }
            }
            k
        } else {
            vec![true; self.procs.len()]
        };

        roots.retain(|&i| keep[i]);
        for list in &mut children {
            list.retain(|&i| keep[i]);
        }

        let (sort, dir) = (self.sort, self.sort_dir);
        let keys: Vec<ProcKey> = self.procs.iter().map(TaskProc::key).collect();
        let mut order_work = std::mem::take(&mut self.order);
        let procs = &self.procs;
        let cmp_idx = |a: usize, b: usize| {
            let pa = &procs[a];
            let pb = &procs[b];
            let ma = SortMetrics {
                key: pa.key(),
                name: pa.display_name(),
                cpu: pa.cpu,
                ram: pa.ram,
                disk_bps: pa.disk_bps(),
                net_bps: pa.net_bps,
                gpu: pa.gpu,
            };
            let mb = SortMetrics {
                key: pb.key(),
                name: pb.display_name(),
                cpu: pb.cpu,
                ram: pb.ram,
                disk_bps: pb.disk_bps(),
                net_bps: pb.net_bps,
                gpu: pb.gpu,
            };
            cmp_metrics(&ma, &mb, sort, dir)
        };
        if should_reorder {
            roots.sort_by(|&a, &b| cmp_idx(a, b));
            order_work = roots.iter().map(|&i| keys[i]).collect();
            self.last_reorder = now;
        } else {
            let mut by_key: HashMap<ProcKey, usize> = HashMap::with_capacity(roots.len());
            for &i in &roots {
                by_key.insert(keys[i], i);
            }
            let mut kept = Vec::with_capacity(roots.len());
            for k in &order_work {
                if let Some(i) = by_key.remove(k) {
                    kept.push(i);
                }
            }
            let mut newcomers: Vec<usize> = by_key.into_values().collect();
            newcomers.sort_by(|&a, &b| cmp_idx(a, b));
            kept.extend(newcomers);
            order_work = kept.iter().map(|&i| keys[i]).collect();
            roots = kept;
        }
        self.order = order_work;
        for list in &mut children {
            if list.len() > 1 {
                list.sort_by(|&a, &b| cmp_idx(a, b));
            }
        }

        let mut out = Vec::with_capacity(self.procs.len());
        let mut stack: Vec<(usize, u8)> = Vec::with_capacity(roots.len());
        for &r in roots.iter().rev() {
            stack.push((r, 0));
        }
        while let Some((idx, depth)) = stack.pop() {
            let p = &self.procs[idx];
            let has_children = !children[idx].is_empty();
            let expanded = has_children && (filtering || !self.tree_collapsed.contains(&p.key()));
            out.push(self.make_proc_row(p, depth.min(8), has_children, expanded, 1));
            if expanded {
                for &ch in children[idx].iter().rev() {
                    stack.push((ch, depth.saturating_add(1)));
                }
            }
        }
        out
    }

    pub fn tick(&mut self, now: Ms) {
        if self.confirm_kill.as_ref().is_some_and(|c| now >= c.until) {
            self.confirm_kill = None;
        }
    }

    pub fn next_wake(&self) -> Option<Ms> {
        self.confirm_kill.as_ref().map(|c| c.until)
    }
}

impl App {
    pub(crate) fn taskmgr_open(&mut self, mon: MonitorId, select: Option<ProcKey>, fx: &mut Vec<Effect>) {
        let created = self.taskmgr.is_none();
        let tm = self.taskmgr.get_or_insert_with(|| TaskMgrState::new(mon));
        tm.monitor = mon;
        tm.paused = false;
        if let Some(key) = select {
            tm.page = Page::Processes;
            tm.selected.clear();
            tm.selected.insert(key);
            tm.active = Some(key);
            tm.anchor = Some(key);
            tm.detail_open = true;
            tm.inspect = InspectState::Idle;
            if tm.loaded {
                tm.sync_row_selection();
                tm.request_inspect(key, fx);
            }
        }
        self.taskmgr_up = true;
        if created || select.is_some() {
            self.taskmgr_watch_sync(fx);
        }
    }

    pub(crate) fn taskmgr_do(&mut self, now: Ms, mon: MonitorId, what: Do, fx: &mut Vec<Effect>) {
        match what {
            Do::Open { select } => self.taskmgr_open(mon, select, fx),
            Do::OpenFromCard => {
                let picked = self.procs.selected;
                if matches!(self.open.as_ref().map(|o| &o.place), Some(Place::Card(Card::Machine(Tab::Procs)))) {
                    self.set_open(None, fx);
                }
                self.taskmgr_open(mon, picked, fx);
            }
            Do::ToggleHotkey { foreground } => {
                if self.taskmgr.is_some() && foreground {
                    if let Some(tm) = &mut self.taskmgr {
                        tm.paused = true;
                    }
                    fx.push(Effect::TaskMgr(Ask::Minimize));
                    self.taskmgr_watch_sync(fx);
                } else {
                    self.taskmgr_open(mon, None, fx);
                }
            }
            Do::Close => {
                self.taskmgr = None;
                self.taskmgr_up = false;
                fx.push(Effect::TaskMgr(Ask::Watch(WatchMode::Off)));
            }
            Do::Minimize => {
                if let Some(tm) = &mut self.taskmgr {
                    tm.paused = true;
                }
                fx.push(Effect::TaskMgr(Ask::Minimize));
                self.taskmgr_watch_sync(fx);
            }
            Do::SetPaused(paused) => {
                if let Some(tm) = &mut self.taskmgr
                    && tm.paused != paused
                {
                    tm.paused = paused;
                    self.taskmgr_watch_sync(fx);
                }
            }
            Do::WindowMoved(x, y) => {
                if self.saved.taskmgr_pos != Some((x, y)) {
                    self.saved.taskmgr_pos = Some((x, y));
                    fx.push(Effect::Save(Box::new(self.saved.clone())));
                }
            }
            Do::OpenWindowsTaskMgr => {
                if let Some(tm) = &mut self.taskmgr {
                    tm.header_menu = false;
                }
                fx.push(Effect::Sys(Sys::TaskManager));
            }
            Do::ClearHistory => {
                if let Some(tm) = &mut self.taskmgr {
                    tm.history.clear();
                    tm.history_selected_ts = None;
                }
                fx.push(Effect::TaskMgr(Ask::ClearHistory));
            }
            other => {
                let prev_mode = self.taskmgr.as_ref().map(|tm| tm.watch_mode(self.away));
                let web = self.config.start.web_search.clone();
                if let Some(tm) = &mut self.taskmgr {
                    tm.on_do(now, &web, other, fx);
                }
                let next_mode = self.taskmgr.as_ref().map(|tm| tm.watch_mode(self.away));
                if prev_mode != next_mode {
                    self.taskmgr_watch_sync(fx);
                }
            }
        }
    }

    pub(crate) fn taskmgr_watch_sync(&self, fx: &mut Vec<Effect>) {
        let mode = self
            .taskmgr
            .as_ref()
            .map_or(WatchMode::Off, |tm| tm.watch_mode(self.away));
        fx.push(Effect::TaskMgr(Ask::Watch(mode)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::data::Saved;
    use crate::msg::{Action, Card, Hot, Msg, Place, Sys};

    const MB: u64 = 1 << 20;

    fn mk_proc(pid: u32, ppid: u32, start: u64, name: &str, exe: &str) -> TaskProc {
        TaskProc {
            pid,
            ppid,
            start,
            started_unix: 1_700_000_000,
            name: name.into(),
            exe: exe.into(),
            path: format!(r"C:\Apps\{exe}"),
            icon: None,
            cpu: 1.0,
            ram: 50 * MB,
            disk_read_bps: 0,
            disk_write_bps: 0,
            disk_read_total: 0,
            disk_write_total: 0,
            net_bps: 0,
            gpu: 0.0,
            threads: 4,
            handles: 100,
            has_window: false,
            hung: false,
            in_windows: false,
            critical: false,
            eco: false,
            elevated: false,
            priority: Some(ProcPriority::Normal),
            ports: Vec::new(),
        }
    }

    fn snap(list: Vec<TaskProc>, net_supported: bool) -> Data {
        Data::Snapshot {
            self_pid: 99999,
            net_supported,
            summary: SummaryTick {
                cpu: 24,
                ram_pct: 55,
                ram_used: 16 * (1 << 30),
                ram_total: 32 * (1 << 30),
                disk_bps: 4 * MB,
                disk_busy: 12,
                net_bps: 2 * MB,
                gpu: Some(15),
            },
            list,
            perf: None,
        }
    }

    #[test]
    fn three_view_modes_grouped_tree_flat_work_and_expand() {
        let mut p1 = mk_proc(100, 1, 1000, "Visual Studio Code", "Code.exe");
        p1.cpu = 5.0;
        p1.ram = 300 * MB;
        p1.has_window = true;
        let mut p2 = mk_proc(101, 100, 1100, "Visual Studio Code", "Code.exe");
        p2.cpu = 3.0;
        p2.ram = 200 * MB;
        let mut p3 = mk_proc(102, 100, 1200, "Node.js", "node.exe");
        p3.cpu = 8.0;
        p3.ram = 150 * MB;

        let mut tm = TaskMgrState::new(0);
        let mut fx = Vec::new();
        tm.on_data(1_000, snap(vec![p1.clone(), p2.clone(), p3.clone()], true), &mut fx);

        // 1. Theo app (mặc định): 100 và 101 cùng Code.exe gộp thành 1 dòng (tổng CPU 8%, RAM 500 MB), 102 là dòng riêng.
        assert_eq!(tm.view, ViewMode::Grouped);
        assert_eq!(tm.rows().len(), 2);
        let code_row = tm.rows().iter().find(|r| r.key == p1.key()).unwrap();
        assert_eq!(code_row.group_count, 2);
        assert!((code_row.cpu - 8.0).abs() < 0.01);
        assert_eq!(code_row.ram, 500 * MB);
        assert!(code_row.has_children);

        // Mở rộng nhóm Code.exe -> hiện thêm con 101 ở độ sâu 1.
        tm.on_do(1_100, "", Do::ToggleExpand(p1.key()), &mut fx);
        assert_eq!(tm.rows().len(), 3);
        let child_row = tm.rows().iter().find(|r| r.key == p2.key()).unwrap();
        assert_eq!(child_row.depth, 1);

        // 2. Cây: 100 là cha của cả 101 (Code.exe) lẫn 102 (node.exe).
        tm.on_do(1_200, "", Do::ViewMode(ViewMode::Tree), &mut fx);
        let root_tree = tm.rows().iter().find(|r| r.key == p1.key()).unwrap();
        assert_eq!(root_tree.depth, 0);
        assert!(root_tree.has_children);
        assert!(tm.rows().iter().any(|r| r.key == p3.key() && r.depth == 1));

        // 3. Danh sách phẳng: đủ cả 3 tiến trình ở depth 0.
        tm.on_do(1_300, "", Do::ViewMode(ViewMode::Flat), &mut fx);
        assert_eq!(tm.rows().len(), 3);
        assert!(tm.rows().iter().all(|r| r.depth == 0 && !r.has_children));
    }

    #[test]
    fn tree_handles_cycles_dead_parents_and_reused_pids_safely() {
        // Vòng lặp 10 -> 11 -> 10, cha đã chết 20 (ppid 9999 không tồn tại), và PID tái sử dụng (cha 30 sinh SAU con 31).
        let a = mk_proc(10, 11, 1000, "CycleA", "a.exe");
        let b = mk_proc(11, 10, 1100, "CycleB", "b.exe");
        let orphan = mk_proc(20, 9999, 1200, "Orphan", "orphan.exe");
        let reused_parent = mk_proc(30, 1, 5000, "Reused", "new.exe");
        let old_child = mk_proc(31, 30, 2000, "OldChild", "old.exe");

        let mut tm = TaskMgrState::new(0);
        let mut fx = Vec::new();
        tm.on_do(1_000, "", Do::ViewMode(ViewMode::Tree), &mut fx);
        tm.on_data(
            1_000,
            snap(vec![a.clone(), b.clone(), orphan.clone(), reused_parent.clone(), old_child.clone()], false),
            &mut fx,
        );

        // Không được treo vòng lặp vô hạn; mọi nút phải xuất hiện đúng 1 lần.
        assert_eq!(tm.rows().len(), 5);
        // `old_child` có start 2000 < `reused_parent` start 5000 nên phải là gốc (depth 0), không phải con của 30.
        let child_row = tm.rows().iter().find(|r| r.key == old_child.key()).unwrap();
        assert_eq!(child_row.depth, 0);
        // `orphan` cha đã chết cũng ở depth 0.
        let orphan_row = tm.rows().iter().find(|r| r.key == orphan.key()).unwrap();
        assert_eq!(orphan_row.depth, 0);
    }

    #[test]
    fn sorting_and_direction_flip_work_across_all_columns() {
        let mut a = mk_proc(1, 0, 100, "Alpha", "a.exe");
        a.cpu = 10.0;
        a.ram = 900 * MB;
        a.disk_read_bps = 100;
        a.net_bps = 500;
        a.gpu = 2.0;

        let mut b = mk_proc(2, 0, 100, "Beta", "b.exe");
        b.cpu = 40.0;
        b.ram = 100 * MB;
        b.disk_write_bps = 9_000;
        b.net_bps = 200;
        b.gpu = 35.0;

        let mut tm = TaskMgrState::new(0);
        let mut fx = Vec::new();
        tm.on_do(1_000, "", Do::ViewMode(ViewMode::Flat), &mut fx);
        tm.on_data(1_000, snap(vec![a.clone(), b.clone()], true), &mut fx);

        // Mặc định CPU giảm dần: Beta trước.
        assert_eq!(tm.rows()[0].key, b.key());
        // Bấm CPU lần nữa: đảo chiều tăng dần -> Alpha trước.
        tm.on_do(1_100, "", Do::Sort(SortCol::Cpu), &mut fx);
        assert_eq!(tm.sort_dir, SortDir::Asc);
        assert_eq!(tm.rows()[0].key, a.key());

        // Đổi cột sang RAM -> giảm dần: Alpha trước.
        tm.on_do(1_200, "", Do::Sort(SortCol::Ram), &mut fx);
        assert_eq!(tm.sort_dir, SortDir::Desc);
        assert_eq!(tm.rows()[0].key, a.key());

        // Ổ đĩa -> Beta trước.
        tm.on_do(1_300, "", Do::Sort(SortCol::Disk), &mut fx);
        assert_eq!(tm.rows()[0].key, b.key());

        // Mạng -> Alpha trước.
        tm.on_do(1_400, "", Do::Sort(SortCol::Net), &mut fx);
        assert_eq!(tm.rows()[0].key, a.key());

        // GPU -> Beta trước.
        tm.on_do(1_500, "", Do::Sort(SortCol::Gpu), &mut fx);
        assert_eq!(tm.rows()[0].key, b.key());

        // Tên -> tăng dần mặc định: Alpha trước, bấm nữa đảo chiều Beta trước.
        tm.on_do(1_600, "", Do::Sort(SortCol::Name), &mut fx);
        assert_eq!(tm.sort_dir, SortDir::Asc);
        assert_eq!(tm.rows()[0].key, a.key());
        tm.on_do(1_700, "", Do::Sort(SortCol::Name), &mut fx);
        assert_eq!(tm.sort_dir, SortDir::Desc);
        assert_eq!(tm.rows()[0].key, b.key());
    }

    #[test]
    fn search_matches_diacritics_pid_path_and_port() {
        let mut p1 = mk_proc(4120, 0, 100, "Trình duyệt Web", "browser.exe");
        p1.path = r"D:\PhanMem\Browser\browser.exe".into();
        let mut p2 = mk_proc(8080, 0, 100, "Vite Dev Server", "node.exe");
        p2.path = r"C:\Dev\web\node.exe".into();
        p2.ports = vec![
            ProcPort { proto: PortProto::Tcp, port: 5173 },
            ProcPort { proto: PortProto::Udp, port: 5353 },
        ];

        let mut tm = TaskMgrState::new(0);
        let mut fx = Vec::new();
        tm.on_do(1_000, "", Do::ViewMode(ViewMode::Flat), &mut fx);
        tm.on_data(1_000, snap(vec![p1.clone(), p2.clone()], false), &mut fx);

        // Không dấu vẫn khớp "Trình duyệt".
        tm.on_do(1_100, "", Do::Query("trinh duyet".into()), &mut fx);
        assert_eq!(tm.rows().len(), 1);
        assert_eq!(tm.rows()[0].key, p1.key());

        // Tìm theo PID.
        tm.on_do(1_200, "", Do::Query("4120".into()), &mut fx);
        assert_eq!(tm.rows().len(), 1);
        assert_eq!(tm.rows()[0].key, p1.key());

        // Tìm theo đường dẫn.
        tm.on_do(1_300, "", Do::Query("phanmem".into()), &mut fx);
        assert_eq!(tm.rows().len(), 1);
        assert_eq!(tm.rows()[0].key, p1.key());

        // Tìm theo cổng `:5173`.
        tm.on_do(1_400, "", Do::Query(":5173".into()), &mut fx);
        assert_eq!(tm.rows().len(), 1);
        assert_eq!(tm.rows()[0].key, p2.key());

        // Cổng không ai giữ -> rỗng.
        tm.on_do(1_500, "", Do::Query(":9999".into()), &mut fx);
        assert!(tm.rows().is_empty());
    }

    #[test]
    fn grouped_keyboard_selection_survives_ticks_and_ends_only_app_members() {
        let mut tm = TaskMgrState::new(0);
        let mut fx = Vec::new();
        let mut root = mk_proc(10, 0, 100, "App", "app.exe");
        root.cpu = 70.0;
        let child = mk_proc(11, 10, 200, "App", "app.exe");
        let grandchild = mk_proc(12, 11, 300, "App", "app.exe");
        let other = mk_proc(13, 10, 400, "Other", "other.exe");
        let mut list = vec![root.clone(), child.clone(), grandchild.clone(), other.clone()];
        tm.on_data(0, snap(list.clone(), false), &mut fx);
        tm.on_do(1, "", Do::MoveCursor { delta: 1, shift: false }, &mut fx);
        assert_eq!(tm.active, Some(root.key()));
        tm.on_do(2, "", Do::ExpandActive(true), &mut fx);
        assert_eq!(tm.rows().len(), 4);
        tm.on_do(3, "", Do::ExpandActive(false), &mut fx);
        assert_eq!(tm.rows().len(), 2);
        tm.on_do(4, "", Do::MoveCursor { delta: 1, shift: true }, &mut fx);
        let selected = HashSet::from([root.key(), other.key()]);
        assert_eq!(tm.selected, selected);
        tm.on_do(5, "", Do::OpenContextMenu { key: root.key(), row_idx: 0 }, &mut fx);
        list[3].cpu = 99.0;
        for tick in 1..=5 {
            tm.on_data(tick * 1000, snap(list.clone(), false), &mut fx);
            assert_eq!(tm.rows()[0].key, root.key());
            assert_eq!(tm.selected, selected);
        }
        tm.on_do(5100, "", Do::Escape, &mut fx);
        assert!(tm.context_menu.is_none());
        tm.on_data(6000, snap(list, false), &mut fx);
        assert_eq!(tm.rows()[0].key, other.key());
        assert_eq!(tm.selected, selected);
        tm.on_do(6100, "", Do::MoveCursor { delta: -1, shift: false }, &mut fx);
        assert_eq!(tm.active, Some(other.key()));
        tm.on_do(6200, "", Do::MoveCursor { delta: 1, shift: false }, &mut fx);
        tm.on_do(6300, "", Do::ToggleDetail, &mut fx);
        assert!(tm.detail_open);
        tm.on_do(6400, "", Do::Escape, &mut fx);
        assert!(!tm.detail_open);
        fx.clear();
        tm.on_do(6500, "", Do::KillSelected, &mut fx);
        assert!(fx.is_empty());
        assert_eq!(tm.confirm_kill.as_ref().unwrap().targets, [root.key(), child.key(), grandchild.key()]);
        tm.on_do(6600, "", Do::Escape, &mut fx);
        assert!(tm.confirm_kill.is_none());
        tm.on_do(6700, "", Do::KillTree(root.key()), &mut fx);
        assert_eq!(tm.confirm_kill.as_ref().unwrap().targets.len(), 4);
        tm.on_do(6800, "", Do::MoveCursor { delta: -1, shift: false }, &mut fx);
        assert!(tm.confirm_kill.is_none());
        tm.on_do(6900, "", Do::ConfirmKillNow, &mut fx);
        assert!(fx.is_empty());
    }

    #[test]
    fn multi_select_ctrl_shift_and_double_delete_and_tree_kill_safety() {
        let mut root = mk_proc(10, 0, 100, "App", "app.exe");
        root.cpu = 50.0;
        let mut child_ok = mk_proc(11, 10, 200, "Worker", "worker.exe");
        child_ok.cpu = 30.0;
        let mut child_prot = mk_proc(12, 10, 250, "Desktop Window Manager", "dwm.exe");
        child_prot.cpu = 20.0;
        child_prot.critical = true;
        let mut other = mk_proc(20, 0, 300, "Other", "other.exe");
        other.cpu = 10.0;

        let mut tm = TaskMgrState::new(0);
        let mut fx = Vec::new();
        tm.on_do(1_000, "", Do::ViewMode(ViewMode::Flat), &mut fx);
        tm.on_data(
            1_000,
            snap(vec![root.clone(), child_ok.clone(), child_prot.clone(), other.clone()], false),
            &mut fx,
        );

        // Chọn dòng đầu, Shift+bấm dòng thứ 4 -> chọn cả 4.
        tm.on_do(1_100, "", Do::RowClick { key: root.key(), ctrl: false, shift: false }, &mut fx);
        tm.on_do(1_200, "", Do::RowClick { key: other.key(), ctrl: false, shift: true }, &mut fx);
        assert_eq!(tm.selected.len(), 4);

        // Ctrl+bấm dòng `other` -> bỏ chọn `other`, còn 3.
        tm.on_do(1_300, "", Do::RowClick { key: other.key(), ctrl: true, shift: false }, &mut fx);
        assert_eq!(tm.selected.len(), 3);
        assert!(!tm.selected.contains(&other.key()));

        // Bấm Delete lần 1: tạo xác nhận (bỏ qua dwm.exe được bảo vệ -> 2 mục tắt, 1 mục bỏ qua), chưa gửi Kill.
        tm.on_do(1_400, "", Do::KillSelected, &mut fx);
        assert!(fx.is_empty());
        let conf = tm.confirm_kill.as_ref().expect("phải hiện xác nhận");
        assert_eq!(conf.targets.len(), 2);
        assert_eq!(conf.skipped_protected, 1);

        // Hết 3 giây -> huỷ xác nhận.
        tm.tick(1_400 + KILL_CONFIRM_MS);
        assert!(tm.confirm_kill.is_none());

        // Bấm Delete hai lần trong 3 giây -> phát Effect::TaskMgr(Ask::Kill(..)) không có dwm.
        tm.on_do(5_000, "", Do::KillSelected, &mut fx);
        assert!(fx.is_empty());
        tm.on_do(6_500, "", Do::KillSelected, &mut fx);
        assert!(matches!(
            fx.last(),
            Some(Effect::TaskMgr(Ask::Kill(list))) if list.len() == 2 && !list.contains(&child_prot.key())
        ));
        fx.clear();

        // Kết thúc cả cây của `root`: đếm đủ 2 tiến trình tắt được và bỏ qua 1 tiến trình được bảo vệ (dwm).
        tm.on_do(7_000, "", Do::KillTree(root.key()), &mut fx);
        let tree_conf = tm.confirm_kill.as_ref().unwrap();
        assert!(tree_conf.tree);
        assert_eq!(tree_conf.targets.len(), 2);
        assert_eq!(tree_conf.skipped_protected, 1);
        tm.on_do(7_500, "", Do::ConfirmKillNow, &mut fx);
        assert!(matches!(
            fx.last(),
            Some(Effect::TaskMgr(Ask::Kill(list))) if list.len() == 2 && !list.contains(&child_prot.key())
        ));
    }

    #[test]
    fn delete_after_ctrl_deselect_does_not_target_the_unselected_row() {
        let mut tm = TaskMgrState::new(0);
        let mut fx = Vec::new();
        let p = mk_proc(10, 0, 100, "A", "a.exe");
        tm.on_data(0, snap(vec![p.clone()], false), &mut fx);
        for ctrl in [false, true] {
            tm.on_do(1, "", Do::RowClick { key: p.key(), ctrl, shift: false }, &mut fx);
        }
        assert!(tm.selected.is_empty());
        assert_eq!(tm.active, None);
        tm.on_do(2, "", Do::KillSelected, &mut fx);
        assert!(tm.confirm_kill.is_none());
        assert!(fx.is_empty());
    }

    #[test]
    fn releasing_ctrl_does_not_move_rows_under_a_menu() {
        let mut tm = TaskMgrState::new(0);
        let mut fx = Vec::new();
        let mut a = mk_proc(10, 0, 100, "A", "a.exe");
        let b = mk_proc(11, 0, 200, "B", "b.exe");
        a.cpu = 20.0;
        tm.on_data(0, snap(vec![a.clone(), b.clone()], false), &mut fx);
        tm.on_do(1, "", Do::SetFreeze(true), &mut fx);
        tm.on_do(2, "", Do::OpenContextMenu { key: a.key(), row_idx: 0 }, &mut fx);
        a.cpu = 0.0;
        tm.on_data(5000, snap(vec![a.clone(), b], false), &mut fx);
        tm.on_do(5100, "", Do::SetFreeze(false), &mut fx);
        assert_eq!(tm.rows()[0].key, a.key());
    }

    #[test]
    fn ctrl_freeze_holds_list_steady_and_applies_deferred_on_release() {
        let mut p1 = mk_proc(1, 0, 100, "One", "one.exe");
        p1.cpu = 10.0;
        let mut p2 = mk_proc(2, 0, 100, "Two", "two.exe");
        p2.cpu = 5.0;

        let mut tm = TaskMgrState::new(0);
        let mut fx = Vec::new();
        tm.on_do(1_000, "", Do::ViewMode(ViewMode::Flat), &mut fx);
        tm.on_data(1_000, snap(vec![p1.clone(), p2.clone()], false), &mut fx);
        assert_eq!(tm.rows()[0].key, p1.key());

        // Giữ Ctrl -> danh sách đóng băng dù có snapshot mới sau hơn 3 giây với p2 vượt lên.
        tm.on_do(1_200, "", Do::SetFreeze(true), &mut fx);
        let mut p2_hot = p2.clone();
        p2_hot.cpu = 95.0;
        tm.on_data(6_000, snap(vec![p1.clone(), p2_hot], false), &mut fx);
        assert_eq!(tm.rows()[0].key, p1.key());
        assert!((tm.rows()[1].cpu - 5.0).abs() < 0.01, "khi giữ Ctrl danh sách phải đứng yên hoàn toàn");

        // Thả Ctrl -> áp snapshot đã đệm ngay.
        tm.on_do(6_200, "", Do::SetFreeze(false), &mut fx);
        assert_eq!(tm.rows()[0].key, p2.key());
        assert!((tm.rows()[0].cpu - 95.0).abs() < 0.01);
    }

    #[test]
    fn hover_and_3s_hold_prevent_row_jumping() {
        let mut p1 = mk_proc(1, 0, 100, "One", "one.exe");
        p1.cpu = 20.0;
        let mut p2 = mk_proc(2, 0, 100, "Two", "two.exe");
        p2.cpu = 10.0;

        let mut tm = TaskMgrState::new(0);
        let mut fx = Vec::new();
        tm.on_do(1_000, "", Do::ViewMode(ViewMode::Flat), &mut fx);
        tm.on_data(1_000, snap(vec![p1.clone(), p2.clone()], false), &mut fx);
        assert_eq!(tm.rows()[0].key, p1.key());

        // Trong vòng 3 giây -> số đổi tại chỗ nhưng thứ tự giữ nguyên.
        p2.cpu = 80.0;
        tm.on_data(2_500, snap(vec![p1.clone(), p2.clone()], false), &mut fx);
        assert_eq!(tm.rows()[0].key, p1.key());
        assert!((tm.rows()[1].cpu - 80.0).abs() < 0.01);

        // Quá 3 giây nhưng chuột đang ở trên bảng -> vẫn giữ thứ tự.
        tm.on_do(3_000, "", Do::HoverTable(true), &mut fx);
        tm.on_data(5_000, snap(vec![p1.clone(), p2.clone()], false), &mut fx);
        assert_eq!(tm.rows()[0].key, p1.key());

        // Rời chuột -> nhịp kế tiếp xếp lại đúng.
        tm.on_do(5_500, "", Do::HoverTable(false), &mut fx);
        tm.on_data(6_000, snap(vec![p1.clone(), p2.clone()], false), &mut fx);
        assert_eq!(tm.rows()[0].key, p2.key());
    }

    #[test]
    fn handle_leak_badge_triggers_after_10_minutes_steady_growth_over_5000() {
        let mut tm = TaskMgrState::new(0);
        let mut fx = Vec::new();
        let mut p = mk_proc(500, 0, 100, "Leaky", "leaky.exe");

        // Tăng đều mỗi phút từ 2.000 lên 6.000 trong 11 phút.
        for minute in 0..=10u64 {
            p.handles = 2_000 + (minute as u32) * 400;
            tm.on_data(1_000 + minute * 60_000, snap(vec![p.clone()], false), &mut fx);
            if minute < 10 {
                assert!(!tm.is_handle_leaking(p.key()), "chưa đủ 10 phút ở phút {minute}");
            }
        }
        assert!(tm.is_handle_leaking(p.key()), "đủ 10 phút tăng đều và > 5.000 handle phải bật cảnh báo");
    }

    #[test]
    fn virtual_window_handles_2000_rows_and_scrolls_to_exact_end() {
        let list: Vec<TaskProc> = (0..2_000u32)
            .map(|i| {
                let mut p = mk_proc(1000 + i, 0, 100 + u64::from(i), &format!("Proc {i:04}"), "p.exe");
                p.cpu = (2_000 - i) as f32 / 20.0;
                p
            })
            .collect();
        let mut tm = TaskMgrState::new(0);
        let mut fx = Vec::new();
        tm.on_do(1_000, "", Do::ViewMode(ViewMode::Flat), &mut fx);
        tm.on_data(1_000, snap(list, false), &mut fx);

        let vw = tm.virtual_window(408.0); // 12 dòng * 34 px
        assert_eq!(vw.total, 2_000);
        assert_eq!(vw.total_h, 2_000.0 * ROW_H);
        assert_eq!(vw.start, 0);
        assert_eq!(vw.end, 12 + OVERSCAN_ROWS);
        assert!(vw.thumb_h >= 24.0 && vw.thumb_h < 408.0);
        assert_eq!(vw.thumb_y, 0.0);

        // Cuộn tới cuối danh sách -> hiện đúng dòng cuối 1999 và thanh cuộn chạm đáy.
        tm.on_do(1_100, "", Do::ScrollTo(999_999.0), &mut fx);
        let vw_end = tm.virtual_window(408.0);
        assert_eq!(vw_end.scroll_px, vw_end.max_scroll);
        assert_eq!(vw_end.end, 2_000);
        assert_eq!(vw_end.start, 2_000 - 12);
        assert!((vw_end.thumb_y + vw_end.thumb_h - 408.0).abs() < 0.5);
    }

    #[test]
    fn entry_points_start_search_sys_taskmgr_and_hotkey_work() {
        let mut app = App::new(Config::default(), Saved::default());

        // Start: gõ "task manager", "tiến trình", "tác vụ", "quản lý tác vụ" đều ra Setting::TaskManager.
        let src = search::Source {
            apps: &[],
            repos: &[],
            pinned: &[],
            hidden: &[],
            uses: &[],
            plugins: &[],
            now: 1_700_000_000,
            clock: Default::default(),
        };
        for q in ["task manager", "tiến trình", "tác vụ", "quản lý tác vụ", "quan ly tac vu"] {
            let found = search::find(q, &src);
            assert!(
                found.contains(&search::Found::Setting(search::Setting::TaskManager)),
                "từ khoá `{q}` phải tìm thấy Trình quản lý tác vụ: {found:?}"
            );
        }

        // Win+X / Sys::TaskManager mở cửa sổ mới thay vì taskmgr.exe.
        let fx = app.on(100, Msg::Do(0, Action::Sys(Sys::TaskManager)));
        assert!(app.taskmgr.is_some());
        assert!(!fx.contains(&Effect::Sys(Sys::TaskManager)));
        assert!(fx.contains(&Effect::TaskMgr(Ask::Watch(WatchMode::Active { page: Page::Processes }))));

        // Đóng cửa sổ -> giải phóng trạng thái và ngừng theo dõi hoàn toàn.
        let fx_close = app.on(200, Msg::Do(0, Action::TaskMgr(Do::Close)));
        assert!(app.taskmgr.is_none());
        assert!(fx_close.contains(&Effect::TaskMgr(Ask::Watch(WatchMode::Off))));

        // Phím Ctrl+Shift+Esc mở, bấm lần nữa khi đang ở trước thì thu nhỏ.
        let fx_hot = app.on(300, Msg::Do(0, Action::Hot(Hot::TaskManager)));
        assert!(app.taskmgr.is_some());
        assert!(app.taskmgr_up);
        assert!(fx_hot.contains(&Effect::TaskMgr(Ask::Watch(WatchMode::Active { page: Page::Processes }))));

        let fx_min = app.on(400, Msg::Do(0, Action::TaskMgr(Do::ToggleHotkey { foreground: true })));
        assert!(fx_min.contains(&Effect::TaskMgr(Ask::Minimize)));

        // Menu "Mở Task Manager của Windows" phát Effect::Sys(Sys::TaskManager).
        let fx_win = app.on(500, Msg::Do(0, Action::TaskMgr(Do::OpenWindowsTaskMgr)));
        assert!(fx_win.contains(&Effect::Sys(Sys::TaskManager)));

        // Mở rộng từ thẻ Tiến trình giữ đúng dòng đang chọn và đóng thẻ.
        app.on(600, Msg::Do(0, Action::TaskMgr(Do::Close)));
        app.on(650, Msg::Do(0, Action::Open(Place::Card(Card::Machine(Tab::Procs)))));
        let picked = ProcKey { pid: 4120, start: 10_000 };
        app.procs.selected = Some(picked);
        app.on(700, Msg::Do(0, Action::TaskMgr(Do::OpenFromCard)));
        assert_eq!(app.open, None);
        let tm = app.taskmgr.as_ref().unwrap();
        assert_eq!(tm.active, Some(picked));
        assert!(tm.selected.contains(&picked));
        assert!(tm.detail_open);
    }

    #[test]
    fn config_ctrl_shift_esc_defaults_true_and_preserves_old_configs() {
        assert!(Config::default().keys.ctrl_shift_esc);
        assert!(crate::config::parse("").unwrap().keys.ctrl_shift_esc);
        assert!(crate::config::parse("[keys]\nwin_a = false\n").unwrap().keys.ctrl_shift_esc);
        assert!(crate::config::parse(crate::config::DEFAULT).unwrap().keys.ctrl_shift_esc);
        assert!(crate::config::DEFAULT.contains("ctrl_shift_esc = true"));
        assert!(!crate::config::parse("[keys]\nctrl_shift_esc = false\n").unwrap().keys.ctrl_shift_esc);
    }

    #[test]
    fn connections_filter_search_sort_context_actions_and_manual_dns_only() {
        let mut tm = TaskMgrState::new(0);
        let mut fx = Vec::new();
        tm.on_do(100, "", Do::Page(Page::Connections), &mut fx);

        let c_listen = ConnEntry {
            id: 1,
            pid: 4120,
            start: 1000,
            app: "Vite Dev".into(),
            exe: "node.exe".into(),
            icon: None,
            critical: false,
            proto: ConnProto::Tcp4,
            local_addr: "127.0.0.1".into(),
            local_port: 5173,
            remote_addr: "0.0.0.0".into(),
            remote_port: 0,
            state: ConnState::Listen,
        };
        let c_estab = ConnEntry {
            id: 2,
            pid: 5100,
            start: 2000,
            app: "Trình duyệt".into(),
            exe: "msedge.exe".into(),
            icon: None,
            critical: false,
            proto: ConnProto::Tcp6,
            local_addr: "::1".into(),
            local_port: 54321,
            remote_addr: "2606:4700:4700::1111".into(),
            remote_port: 443,
            state: ConnState::Established,
        };
        let c_udp = ConnEntry {
            id: 3,
            pid: 880,
            start: 3000,
            app: "System Protected".into(),
            exe: "svchost.exe".into(),
            icon: None,
            critical: true,
            proto: ConnProto::Udp4,
            local_addr: "0.0.0.0".into(),
            local_port: 5353,
            remote_addr: String::new(),
            remote_port: 0,
            state: ConnState::Udp,
        };

        // Nạp kết nối KHÔNG bao giờ được tự phát yêu cầu tra tên miền.
        tm.on_data(
            200,
            Data::Connections {
                self_pid: 99999,
                list: vec![c_listen.clone(), c_estab.clone(), c_udp.clone()],
            },
            &mut fx,
        );
        assert!(!fx.iter().any(|e| matches!(e, Effect::TaskMgr(Ask::ResolveHost(_)))));
        assert_eq!(tm.conn_rows().len(), 3);

        // Kết nối mới không đẩy dòng đang mở menu xuống dưới.
        let first = tm.connections[tm.conn_rows()[0]].id;
        tm.on_do(201, "", Do::ConnContextMenu { id: first, row_idx: 0 }, &mut fx);
        let mut added = c_listen.clone();
        added.id = 4;
        added.app = "000".into();
        tm.on_data(1201, Data::Connections {
            self_pid: 99999, list: vec![added, c_listen.clone(), c_estab.clone(), c_udp.clone()],
        }, &mut fx);
        assert_eq!(tm.connections[tm.conn_rows()[0]].id, first);
        tm.on_do(1202, "", Do::Escape, &mut fx);
        tm.on_data(2201, Data::Connections {
            self_pid: 99999, list: vec![c_listen.clone(), c_estab, c_udp],
        }, &mut fx);

        // Lọc "Đang nghe" -> TCP Listen + UDP.
        tm.on_do(210, "", Do::ConnFilter(ConnFilter::Listen), &mut fx);
        assert_eq!(tm.conn_rows().len(), 2);

        // Lọc "Đang nối" -> chỉ TCP Established.
        tm.on_do(220, "", Do::ConnFilter(ConnFilter::Established), &mut fx);
        assert_eq!(tm.conn_rows().len(), 1);
        assert_eq!(tm.connections[tm.conn_rows()[0]].id, 2);

        // Lọc "Tất cả", tìm theo cổng, địa chỉ IPv6, tên không dấu.
        tm.on_do(230, "", Do::ConnFilter(ConnFilter::All), &mut fx);
        tm.on_do(240, "", Do::ConnQuery(":5173".into()), &mut fx);
        assert_eq!(tm.conn_rows().len(), 1);
        assert_eq!(tm.connections[tm.conn_rows()[0]].id, 1);

        tm.on_do(250, "", Do::ConnQuery("2606:4700".into()), &mut fx);
        assert_eq!(tm.conn_rows().len(), 1);
        assert_eq!(tm.connections[tm.conn_rows()[0]].id, 2);

        tm.on_do(260, "", Do::ConnQuery("trinh duyet".into()), &mut fx);
        assert_eq!(tm.conn_rows().len(), 1);
        assert_eq!(tm.connections[tm.conn_rows()[0]].id, 2);
        tm.on_do(265, "", Do::ConnClearQuery, &mut fx);

        // Bấm "Mở http://localhost:5173" phát Effect::OpenUrl.
        fx.clear();
        tm.on_do(270, "", Do::ConnOpenLocalhost(5173), &mut fx);
        assert!(fx.contains(&Effect::OpenUrl("http://localhost:5173".into())));

        // Bấm "Tra tên" mới phát Ask::ResolveHost, nhận kết quả cập nhật dns_cache.
        fx.clear();
        tm.on_do(280, "", Do::ConnResolve("2606:4700:4700::1111".into()), &mut fx);
        assert!(fx.contains(&Effect::TaskMgr(Ask::ResolveHost("2606:4700:4700::1111".into()))));
        assert_eq!(tm.dns_cache.get("2606:4700:4700::1111"), Some(&DnsLookup::Pending));
        tm.on_data(
            290,
            Data::HostResolved {
                ip: "2606:4700:4700::1111".into(),
                host: Some("one.one.one.one".into()),
            },
            &mut fx,
        );
        assert_eq!(
            tm.dns_cache.get("2606:4700:4700::1111"),
            Some(&DnsLookup::Resolved("one.one.one.one".into()))
        );

        // Kết thúc tiến trình từ trang Kết nối phải tuân luật cũ (chặn tiến trình trọng yếu, đòi xác nhận).
        fx.clear();
        tm.on_do(300, "", Do::ConnKill(3), &mut fx); // critical svchost -> chặn.
        assert!(tm.confirm_kill.as_ref().is_some_and(|c| c.targets.is_empty() && c.skipped_protected == 1) && fx.is_empty());

        tm.on_do(310, "", Do::ConnKill(1), &mut fx); // lần 1 -> hiện xác nhận.
        assert!(tm.confirm_kill.is_some());
        assert!(fx.is_empty());
        tm.on_do(320, "", Do::ConfirmKillNow, &mut fx);
        assert!(fx.contains(&Effect::TaskMgr(Ask::Kill(vec![c_listen.key()]))));
    }

    #[test]
    fn startup_filter_search_toggle_policy_lock_and_confirm_delete() {
        let mut tm = TaskMgrState::new(0);
        let mut fx = Vec::new();
        tm.on_do(100, "", Do::Page(Page::Startup), &mut fx);
        assert!(fx.contains(&Effect::TaskMgr(Ask::LoadStartup)));
        assert_eq!(tm.watch_mode(false), WatchMode::Paused);

        let items = vec![
            StartupItem {
                id: "hkcu:run:Discord".into(),
                row_id: 1,
                name: "Discord".into(),
                source: StartupSource::UserRun,
                path: r"C:\Apps\Discord\Update.exe".into(),
                icon: None,
                enabled: true,
                missing: false,
                deletable: false,
                needs_admin: false,
                policy_locked: false,
            },
            StartupItem {
                id: "hklm:run32:OldTool".into(),
                row_id: 2,
                name: "Công cụ cũ".into(),
                source: StartupSource::MachineRun32,
                path: r"C:\Missing\old.exe".into(),
                icon: None,
                enabled: false,
                missing: true,
                deletable: true,
                needs_admin: true,
                policy_locked: false,
            },
            StartupItem {
                id: "store:Locked:Task1".into(),
                row_id: 3,
                name: "Store Policy App".into(),
                source: StartupSource::StoreApp,
                path: String::new(),
                icon: None,
                enabled: true,
                missing: false,
                deletable: false,
                needs_admin: false,
                policy_locked: true,
            },
        ];
        tm.on_data(150, Data::Startup(items), &mut fx);
        assert_eq!(tm.startup_rows().len(), 3);

        // Lọc Đang tắt.
        tm.on_do(160, "", Do::StartupFilter(StartupFilter::Disabled), &mut fx);
        assert_eq!(tm.startup_rows().len(), 1);
        assert!(tm.startup[tm.startup_rows()[0]].missing);

        // Tìm không dấu.
        tm.on_do(170, "", Do::StartupFilter(StartupFilter::All), &mut fx);
        tm.on_do(180, "", Do::StartupQuery("cong cu cu".into()), &mut fx);
        assert_eq!(tm.startup_rows().len(), 1);
        assert_eq!(tm.startup[tm.startup_rows()[0]].id, "hklm:run32:OldTool");
        tm.on_do(185, "", Do::StartupClearQuery, &mut fx);

        let old = "hklm:run32:OldTool".to_string();
        tm.on_do(186, "", Do::StartupDelete(vec!["hkcu:run:Discord".into(), "store:Locked:Task1".into()]), &mut fx);
        assert!(tm.startup_confirm.is_none());
        let ask = Do::StartupDelete(tm.startup.iter().map(|s| s.id.clone()).collect());
        for cancel in [
            Do::Escape, Do::StartupDeleteCancel, Do::StartupQuery("old".into()),
            Do::StartupClearQuery, Do::StartupFilter(StartupFilter::Disabled), Do::Page(Page::Processes),
        ] {
            tm.on_do(186, "", ask.clone(), &mut fx);
            assert_eq!(tm.startup_confirm, Some(vec![old.clone()]));
            tm.on_do(187, "", cancel, &mut fx);
            assert!(tm.startup_confirm.is_none());
        }
        tm.on_do(188, "", Do::Page(Page::Startup), &mut fx);
        tm.on_do(189, "", ask, &mut fx);
        fx.clear();
        tm.on_do(190, "", Do::StartupDeleteNow, &mut fx);
        assert_eq!(fx, vec![Effect::TaskMgr(Ask::DeleteStartup(vec![old.clone()]))]);
        tm.on_data(191, Data::StartupDeleted { ids: vec![old], failed: 1 }, &mut fx);
        assert!(fx.contains(&Effect::TaskMgr(Ask::LoadStartup)));

        // Bật tắt mục hợp lệ phát Ask::ToggleStartup; mục policy_locked bị bỏ qua.
        fx.clear();
        tm.on_do(200, "", Do::StartupToggle("store:Locked:Task1".into()), &mut fx);
        assert!(fx.is_empty());

        tm.on_do(210, "", Do::StartupToggle("hkcu:run:Discord".into()), &mut fx);
        assert!(fx.contains(&Effect::TaskMgr(Ask::ToggleStartup {
            id: "hkcu:run:Discord".into(),
            enable: false,
        })));
        assert!(tm.startup_busy.contains("hkcu:run:Discord"));

        tm.on_data(
            250,
            Data::StartupToggled { id: "hkcu:run:Discord".into(), enabled: false, ok: true },
            &mut fx,
        );
        assert!(!tm.startup_busy.contains("hkcu:run:Discord"));
        assert!(!tm.startup.iter().find(|s| s.id == "hkcu:run:Discord").unwrap().enabled);
    }

    #[test]
    fn history_page_clear_works_even_when_window_closed_and_config_defaults_true() {
        let mut app = App::new(Config::default(), Saved::default());
        assert!(app.config.task_manager.history);
        assert!(crate::config::parse("").unwrap().task_manager.history);
        assert!(crate::config::parse(crate::config::DEFAULT).unwrap().task_manager.history);
        assert!(crate::config::DEFAULT.contains("[task_manager]"));
        assert!(crate::config::DEFAULT.contains("history = true"));
        assert!(!crate::config::parse("[task_manager]\nhistory = false\n").unwrap().task_manager.history);

        // Xoá lịch sử từ Cài đặt -> Riêng tư khi cửa sổ Trình quản lý tác vụ đang đóng vẫn phải phát Ask::ClearHistory.
        assert!(app.taskmgr.is_none());
        let fx = app.on(100, Msg::Do(0, Action::TaskMgr(Do::ClearHistory)));
        assert!(fx.contains(&Effect::TaskMgr(Ask::ClearHistory)));

        // Mở trang Lịch sử -> yêu cầu LoadHistory và tạm dừng vòng 1 giây.
        app.on(200, Msg::Do(0, Action::TaskMgr(Do::Open { select: None })));
        let fx_hist = app.on(210, Msg::Do(0, Action::TaskMgr(Do::Page(Page::History))));
        assert!(fx_hist.contains(&Effect::TaskMgr(Ask::LoadHistory)));
        assert!(fx_hist.contains(&Effect::TaskMgr(Ask::Watch(WatchMode::Paused))));
    }
}
