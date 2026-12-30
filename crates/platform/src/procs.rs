//! Đọc toàn bộ tiến trình bằng một lần gọi `NtQuerySystemInformation(SystemProcessInformation)`,
//! GPU theo tiến trình bằng PerfLib, kết thúc có kiểm tra PID+giờ khởi động, chế độ tiết kiệm (EcoQoS),
//! tìm app giữ file bằng Restart Manager, và chế độ nằm im cho giao diện Windows đã thay.

use pilune_core::{t, tf};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use pilune_core::data::{Pic, Unix};
use pilune_core::msg::{Emit, Event};
use pilune_core::procs::{Data, FileLockResult, RawProc, can_kill_proc};
use serde::{Deserialize, Serialize};
use windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation};
use windows::Win32::Foundation::{
    E_ACCESSDENIED, ERROR_ACCESS_DENIED, ERROR_INSUFFICIENT_BUFFER, ERROR_MORE_DATA,
    ERROR_NOT_ENOUGH_MEMORY, ERROR_SUCCESS, FILETIME, HANDLE, HWND, LPARAM, RECT,
    STATUS_INFO_LENGTH_MISMATCH, UNICODE_STRING, WIN32_ERROR,
};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Storage::FileSystem::{
    GetDriveTypeW, GetFileVersionInfoSizeW, GetFileVersionInfoW, QueryDosDeviceW, VerQueryValueW,
};
use windows::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
use windows::Win32::System::Performance::{
    PERF_COUNTER_IDENTIFIER, PERF_DATA_HEADER, PERF_MULTIPLE_INSTANCES, PerfAddCounters,
    PerfCloseQueryHandle, PerfOpenQueryHandle, PerfQueryCounterData,
};
use windows::Win32::System::RestartManager::{
    CCH_RM_SESSION_KEY, RM_PROCESS_INFO, RmEndSession, RmGetList, RmRegisterResources,
    RmStartSession,
};
use windows::Win32::System::SystemInformation::{
    GetSystemInfo, GetWindowsDirectoryW, SYSTEM_INFO,
};
use windows::Win32::System::Threading::{
    CreateEventW, INFINITE, SetEvent, GetPriorityClass, GetProcessInformation, GetProcessTimes,
    IDLE_PRIORITY_CLASS, IsProcessCritical, NORMAL_PRIORITY_CLASS, OpenProcess,
    PROCESS_CREATION_FLAGS, PROCESS_NAME_WIN32, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_INFORMATION, PROCESS_SYNCHRONIZE,
    PROCESS_TERMINATE, ProcessPowerThrottling, QueryFullProcessImageNameW, SetPriorityClass,
    SetProcessInformation, TerminateProcess, WaitForSingleObject,
};
use windows::Win32::System::WindowsProgramming::{DRIVE_REMOTE, SYSTEM_PROCESS_INFORMATION};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    CHILDID_SELF, DispatchMessageW, EVENT_OBJECT_CREATE, EVENT_OBJECT_SHOW, EnumWindows,
    GWL_EXSTYLE, GetClassNameW, MsgWaitForMultipleObjectsEx, MWMO_INPUTAVAILABLE, GetWindowLongW, GetWindowRect, GetWindowTextLengthW,
    GetWindowThreadProcessId, IsWindowVisible, MSG, OBJID_WINDOW, PM_REMOVE, PeekMessageW, QS_ALLINPUT,
    TranslateMessage, WINEVENT_OUTOFCONTEXT, WM_QUIT, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, GUID, PCWSTR, PWSTR, w};

use crate::icons::{self, ComGuard, encode_wide_nul};
use crate::worker::Worker;

/// Các tiến trình giao diện Windows mà Pilune thay thế (không bao giờ gồm `explorer.exe`).
pub const QUIET_TARGETS: &[&str] = &[
    "startmenuexperiencehost",
    "searchhost",
    "widgets",
    "widgetservice",
];

const TICK_INTERVAL: Duration = Duration::from_secs(1);
const ICON_PX: u32 = 32;
const FILETIME_UNIX_EPOCH_SECS: u64 = 11_644_473_600;
const NETWORK_LOCK_TIMEOUT: Duration = Duration::from_secs(5);
const LOCAL_LOCK_TIMEOUT: Duration = Duration::from_secs(8);

/// Khớp bố cục đầy đủ của `SYSTEM_PROCESS_INFORMATION` trên Windows 64-bit (phnt / WDK)
/// để lấy cả `WorkingSetPrivateSize`, `CreateTime`, `UserTime`, `KernelTime` và `InheritedFromUniqueProcessId`.
#[repr(C)]
struct SysProcInfo {
    next_entry_offset: u32,
    number_of_threads: u32,
    working_set_private_size: i64,
    hard_fault_count: u32,
    number_of_threads_high_watermark: u32,
    cycle_time: u64,
    create_time: i64,
    user_time: i64,
    kernel_time: i64,
    image_name: UNICODE_STRING,
    base_priority: i32,
    unique_process_id: HANDLE,
    inherited_from_unique_process_id: HANDLE,
    handle_count: u32,
    session_id: u32,
    unique_process_key: usize,
    peak_virtual_size: usize,
    virtual_size: usize,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
    private_page_count: usize,
    io_counters: [i64; 6],
}

const _: () = {
    assert!(size_of::<SysProcInfo>() == size_of::<SYSTEM_PROCESS_INFORMATION>());
    assert!(offset_of!(SysProcInfo, image_name) == offset_of!(SYSTEM_PROCESS_INFORMATION, ImageName));
    assert!(
        offset_of!(SysProcInfo, unique_process_id)
            == offset_of!(SYSTEM_PROCESS_INFORMATION, UniqueProcessId)
    );
    assert!(
        offset_of!(SysProcInfo, working_set_size)
            == offset_of!(SYSTEM_PROCESS_INFORMATION, WorkingSetSize)
    );
};

pub(crate) struct RawSampleRow {
    pub(crate) pid: u32,
    pub(crate) ppid: u32,
    pub(crate) start: u64,
    pub(crate) started_unix: Unix,
    pub(crate) exe: String,
    pub(crate) cpu_ticks: u64,
    pub(crate) ram: u64,
    pub(crate) threads: u32,
    pub(crate) handles: u32,
    pub(crate) disk_read: u64,
    pub(crate) disk_write: u64,
}

pub(crate) fn filetime_to_unix(ft: u64) -> Unix {
    let secs = ft / 10_000_000;
    secs.saturating_sub(FILETIME_UNIX_EPOCH_SECS) as Unix
}

pub(crate) fn logical_cpus() -> u64 {
    let mut info = SYSTEM_INFO::default();
    // SAFETY: `info` là struct hợp lệ trên stack.
    unsafe { GetSystemInfo(&mut info) };
    u64::from(info.dwNumberOfProcessors.max(1))
}

pub(crate) fn windows_dir() -> String {
    let mut buf = [0u16; 512];
    // SAFETY: Đọc thư mục Windows trực tiếp từ hệ điều hành vào bộ đệm cục bộ.
    let n = unsafe { GetWindowsDirectoryW(Some(&mut buf)) } as usize;
    if n > 0 && n < buf.len() {
        String::from_utf16_lossy(&buf[..n])
    } else {
        r"C:\Windows".into()
    }
}

pub(crate) fn is_in_windows_dir(path: &str, win_dir: &str) -> bool {
    let norm = |s: &str| {
        s.strip_prefix(r"\\?\")
            .unwrap_or(s)
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase()
    };
    let win = norm(win_dir);
    let p = norm(path);
    if win.is_empty() || p.is_empty() {
        return false;
    }
    p == win || p.strip_prefix(&win).is_some_and(|rest| rest.starts_with('\\'))
}

pub(crate) fn query_system_processes(buf: &mut Vec<u64>) -> Result<Vec<RawSampleRow>, String> {
    if buf.len() < 65_536 {
        buf.resize(65_536, 0);
    }
    let mut needed = 0u32;
    for _ in 0..8 {
        let cap = (buf.len() * size_of::<u64>()).min(u32::MAX as usize) as u32;
        // SAFETY: `buf` căn hàng 8 byte và đủ `cap` byte cho `SystemProcessInformation`.
        let status = unsafe {
            NtQuerySystemInformation(
                SystemProcessInformation,
                buf.as_mut_ptr().cast(),
                cap,
                &mut needed,
            )
        };
        if status == STATUS_INFO_LENGTH_MISMATCH {
            let want = (needed as usize).max(cap as usize).saturating_add(65_536);
            buf.resize(want.div_ceil(size_of::<u64>()), 0);
            continue;
        }
        if status.is_err() {
            return Err(format!("NtQuerySystemInformation lỗi 0x{:08x}", status.0 as u32));
        }
        let byte_len = if needed > 0 {
            (needed as usize).min(buf.len() * size_of::<u64>())
        } else {
            buf.len() * size_of::<u64>()
        };
        let base = buf.as_ptr().cast::<u8>() as usize;
        let end = base.saturating_add(byte_len);

        let mut rows = Vec::with_capacity(256);
        let mut offset = 0usize;
        while offset.saturating_add(size_of::<SysProcInfo>()) <= byte_len {
            // SAFETY: Đã kiểm tra biên `offset + size_of::<SysProcInfo>() <= byte_len`; dùng `read_unaligned` để an toàn với mọi `next_entry_offset`.
            let entry = unsafe {
                buf.as_ptr()
                    .cast::<u8>()
                    .add(offset)
                    .cast::<SysProcInfo>()
                    .read_unaligned()
            };
            let pid = entry.unique_process_id.0 as usize as u32;
            let ppid = entry.inherited_from_unique_process_id.0 as usize as u32;
            let start = entry.create_time.max(0) as u64;
            let cpu_ticks = (entry.user_time.max(0) as u64)
                .saturating_add(entry.kernel_time.max(0) as u64);
            let ram = if entry.working_set_private_size > 0 {
                entry.working_set_private_size as u64
            } else {
                entry.working_set_size as u64
            };
            let exe = if !entry.image_name.Buffer.is_null() && entry.image_name.Length > 0 {
                let ptr = entry.image_name.Buffer.0 as usize;
                let bytes = usize::from(entry.image_name.Length);
                if ptr >= base && ptr.saturating_add(bytes) <= end && bytes.is_multiple_of(2) {
                    // SAFETY: Con trỏ và độ dài nằm gọn trong `buf` đang sống, số byte chẵn cho UTF-16.
                    let slice =
                        unsafe { std::slice::from_raw_parts(entry.image_name.Buffer.0, bytes / 2) };
                    String::from_utf16_lossy(slice)
                        .trim_end_matches('\0')
                        .to_string()
                } else {
                    String::new()
                }
            } else if pid == 4 {
                "System".to_string()
            } else {
                String::new()
            };

            // PID 0 là phần CPU đang rảnh, không phải tiến trình, nên không đưa vào danh sách.
            if pid != 0 {
                rows.push(RawSampleRow {
                    pid,
                    ppid,
                    start,
                    started_unix: if start > 0 { filetime_to_unix(start) } else { 0 },
                    exe,
                    cpu_ticks,
                    ram,
                    threads: entry.number_of_threads,
                    handles: entry.handle_count,
                    disk_read: entry.io_counters[3].max(0) as u64,
                    disk_write: entry.io_counters[4].max(0) as u64,
                });
            }

            if entry.next_entry_offset == 0 {
                break;
            }
            let next = offset.saturating_add(entry.next_entry_offset as usize);
            if next <= offset {
                break;
            }
            offset = next;
        }
        return Ok(rows);
    }
    Err("NtQuerySystemInformation vượt số lần mở rộng bộ đệm".into())
}

// ---- GPU theo tiến trình bằng PerfLib (không nạp PDH, trả sạch tài nguyên khi đóng tab) ----

pub(crate) struct GpuByPid {
    query: usize,
    buf: Vec<u64>,
    prev: HashMap<u32, u64>,
    next: HashMap<u32, u64>,
    last_time: Option<Instant>,
}

impl Drop for GpuByPid {
    fn drop(&mut self) {
        // SAFETY: Mỗi `GpuByPid` giữ một handle PerfLib duy nhất.
        unsafe {
            PerfCloseQueryHandle(HANDLE(self.query as _));
        }
    }
}

impl GpuByPid {
    pub(crate) fn new() -> Option<Self> {
        #[repr(C)]
        struct Request {
            counter: PERF_COUNTER_IDENTIFIER,
            name: [u16; 4],
        }
        let mut req = Request {
            counter: PERF_COUNTER_IDENTIFIER {
                CounterSetGuid: GUID::from_u128(0x978c167d_4764_4d9c_9824_14747351dc81),
                CounterId: 2,
                InstanceId: u32::MAX,
                Size: size_of::<Request>() as u32,
                ..Default::default()
            },
            name: [42, 0, 0, 0],
        };
        let mut q = HANDLE::default();
        // SAFETY: Tên '*' kết thúc NUL nằm ngay sau header, kích thước đúng `size_of::<Request>()`.
        unsafe {
            if PerfOpenQueryHandle(None, &mut q) != 0 {
                return None;
            }
            let this = Self {
                query: q.0 as usize,
                buf: vec![0; 16_384],
                prev: HashMap::new(),
                next: HashMap::new(),
                last_time: None,
            };
            if PerfAddCounters(q, (&raw mut req).cast(), size_of::<Request>() as u32) != 0
                || req.counter.Status != 0
            {
                return None;
            }
            Some(this)
        }
    }

    pub(crate) fn sample(&mut self, now: Instant) -> HashMap<u32, f32> {
        self.sample_with_total(now).0
    }

    pub(crate) fn sample_with_total(&mut self, now: Instant) -> (HashMap<u32, f32>, Option<u8>) {
        let mut bytes = 0u32;
        loop {
            // SAFETY: Bộ đệm `u64` căn hàng 8 byte đủ cho các header của PerfLib.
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
                    return (HashMap::new(), None);
                }
                self.buf.resize((bytes as usize).div_ceil(8), 0);
                continue;
            }
            if code != 0 {
                return (HashMap::new(), None);
            }
            break;
        }
        let elapsed_100ns = self
            .last_time
            .replace(now)
            .map(|t| (now.saturating_duration_since(t).as_nanos() / 100) as u64)
            .unwrap_or(0);

        let Some(payload) = self.buf.get(..bytes as usize / 8) else {
            return (HashMap::new(), None);
        };
        let Some(mut words) = payload.get(size_of::<PERF_DATA_HEADER>() / 8..) else {
            return (HashMap::new(), None);
        };
        if words.first().copied() != Some((PERF_MULTIPLE_INSTANCES.0 as u64) << 32) {
            return (HashMap::new(), None);
        }
        let Some(&count_word) = words.get(2) else {
            return (HashMap::new(), None);
        };
        let count = count_word >> 32;
        if count > words.len() as u64 / 3 {
            return (HashMap::new(), None);
        }
        let Some(rest) = words.get(3..) else {
            return (HashMap::new(), None);
        };
        words = rest;

        self.next.clear();
        self.next.reserve(count as usize);
        let mut by_pid_engine: HashMap<(u32, &[u16]), u64> = HashMap::new();
        let mut by_engine: HashMap<&[u16], u64> = HashMap::new();

        for _ in 0..count {
            let Some(&header) = words.first() else {
                break;
            };
            let size = header as u32 as usize / 8;
            let (Some(name), Some(data)) = (words.get(1..size), words.get(size..)) else {
                break;
            };
            let Some(&d0) = data.first() else {
                break;
            };
            if d0 as u32 != 8 {
                break;
            }
            let Some(&value) = data.get(1) else {
                break;
            };
            let id = (header >> 32) as u32;
            if elapsed_100ns > 0
                && let Some(&old) = self.prev.get(&id)
                && value > old
            {
                // SAFETY: `name` nằm trong `self.buf` căn hàng 8 byte nên hợp lệ khi đọc dạng `&[u16]`.
                let text = unsafe {
                    std::slice::from_raw_parts(name.as_ptr().cast::<u16>(), name.len() * 4)
                };
                if let Some(nul_trimmed) = text.split(|&c| c == 0).next()
                    && let Some(after_pid) = nul_trimmed.strip_prefix(&[112, 105, 100, 95])
                    && let Some(sep) = after_pid.iter().position(|&c| c == 95)
                    && let Some(pid) = parse_u16_digits(&after_pid[..sep])
                {
                    let eng = &after_pid[sep + 1..];
                    let delta = value - old;
                    *by_pid_engine.entry((pid, eng)).or_default() += delta;
                    *by_engine.entry(eng).or_default() += delta;
                }
            }
            self.next.insert(id, value);
            let step = (d0 >> 32) as usize / 8;
            let Some(next_words) = data.get(step..) else {
                break;
            };
            words = next_words;
        }
        std::mem::swap(&mut self.prev, &mut self.next);

        let mut out: HashMap<u32, f32> = HashMap::new();
        let mut total_gpu: Option<u8> = None;
        if elapsed_100ns > 0 {
            for ((pid, _), delta) in by_pid_engine {
                let pct = ((100.0 * delta as f64) / elapsed_100ns as f64).clamp(0.0, 100.0) as f32;
                let entry = out.entry(pid).or_default();
                if pct > *entry {
                    *entry = pct;
                }
            }
            let peak = by_engine.into_values().max().unwrap_or(0);
            total_gpu = Some(((100.0 * peak as f64) / elapsed_100ns as f64).round().clamp(0.0, 100.0) as u8);
        }
        (out, total_gpu)
    }
}

fn parse_u16_digits(slice: &[u16]) -> Option<u32> {
    if slice.is_empty() {
        return None;
    }
    let mut val = 0u32;
    for &ch in slice {
        if !(48..=57).contains(&ch) {
            return None;
        }
        val = val.checked_mul(10)?.checked_add(u32::from(ch - 48))?;
    }
    Some(val)
}

// ---- Cửa sổ nhìn thấy được (phân nhóm Ứng dụng) ----

unsafe extern "system" fn collect_window_pid(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` trỏ tới `HashSet<u32>` sống suốt lời gọi đồng bộ `EnumWindows`.
    let pids = unsafe { &mut *(lparam.0 as *mut HashSet<u32>) };
    // SAFETY: Chỉ đọc thuộc tính hiển thị, kích thước và lớp của cửa sổ cấp cao.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if (ex & WS_EX_TOOLWINDOW.0) != 0 {
            return BOOL(1);
        }
        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
        {
            return BOOL(1);
        }
        let mut rc = RECT::default();
        if GetWindowRect(hwnd, &mut rc).is_err() || rc.right <= rc.left || rc.bottom <= rc.top {
            return BOOL(1);
        }
        if GetWindowTextLengthW(hwnd) <= 0 && (ex & WS_EX_APPWINDOW.0) == 0 {
            return BOOL(1);
        }
        let mut cls = [0u16; 64];
        let cls_len = GetClassNameW(hwnd, &mut cls);
        let class_name = if cls_len > 0 {
            String::from_utf16_lossy(&cls[..cls_len as usize])
        } else {
            String::new()
        };
        if matches!(
            class_name.as_str(),
            "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
        ) {
            return BOOL(1);
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return BOOL(1);
        }
        if class_name == "ApplicationFrameWindow"
            && let Some((_, child_pid)) = crate::apps::find_uwp_child(hwnd, pid)
        {
            pids.insert(child_pid);
            return BOOL(1);
        }
        pids.insert(pid);
    }
    BOOL(1)
}

fn visible_window_pids() -> HashSet<u32> {
    let mut pids = HashSet::new();
    // SAFETY: `pids` nằm trên stack suốt lời gọi đồng bộ `EnumWindows`.
    unsafe {
        let _ = EnumWindows(Some(collect_window_pid), LPARAM((&raw mut pids) as isize));
    }
    pids
}

// ---- Đọc thông tin từng tiến trình (đường dẫn, FileDescription, icon thật, critical, eco) ----

pub(crate) fn open_proc(rights: windows::Win32::System::Threading::PROCESS_ACCESS_RIGHTS, pid: u32) -> Option<OwnedHandle> {
    // SAFETY: Handle tiến trình thuộc quyền sở hữu duy nhất của `OwnedHandle`.
    unsafe { OpenProcess(rights, false, pid).ok().map(|h| OwnedHandle::from_raw_handle(h.0)) }
}

pub(crate) fn handle_start_time(h: HANDLE) -> Option<u64> {
    let (mut c, mut e, mut k, mut u) =
        (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    // SAFETY: `h` còn sống và bốn `FILETIME` hợp lệ trên stack.
    unsafe { GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u).ok()? };
    Some((u64::from(c.dwHighDateTime) << 32) | u64::from(c.dwLowDateTime))
}

pub(crate) fn handle_is_critical(h: HANDLE) -> bool {
    let mut crit = BOOL(0);
    // SAFETY: `h` còn sống và `crit` hợp lệ trên stack.
    unsafe { IsProcessCritical(h, &mut crit).is_ok() && crit.as_bool() }
}

pub(crate) fn handle_is_eco(h: HANDLE) -> bool {
    // `NtQueryInformationProcess(ProcessPowerThrottlingState = 77)` hỗ trợ đọc trạng thái EcoQoS trực tiếp trong 1 lời gọi.
    const PROCESS_POWER_THROTTLING_STATE_CLASS: i32 = 77;
    let mut nt_state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ..Default::default()
    };
    let size = size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32;
    let mut ret = 0u32;
    // SAFETY: `nt_state` cùng bố cục `PROCESS_POWER_THROTTLING_STATE` theo `ntpsapi.h` của Windows.
    let status = unsafe {
        windows::Wdk::System::Threading::NtQueryInformationProcess(
            h,
            windows::Wdk::System::Threading::PROCESSINFOCLASS(PROCESS_POWER_THROTTLING_STATE_CLASS),
            (&raw mut nt_state).cast(),
            size,
            &mut ret,
        )
    };
    if status.is_ok() {
        return (nt_state.ControlMask & PROCESS_POWER_THROTTLING_EXECUTION_SPEED) != 0
            && (nt_state.StateMask & PROCESS_POWER_THROTTLING_EXECUTION_SPEED) != 0;
    }
    let mut state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ..Default::default()
    };
    // SAFETY: Dự phòng qua `GetProcessInformation` với struct đã đặt `Version` và đúng kích thước.
    unsafe {
        GetProcessInformation(h, ProcessPowerThrottling, (&raw mut state).cast(), size).is_ok()
            && (state.ControlMask & PROCESS_POWER_THROTTLING_EXECUTION_SPEED) != 0
            && (state.StateMask & PROCESS_POWER_THROTTLING_EXECUTION_SPEED) != 0
    }
}

pub(crate) fn handle_exe_path(h: HANDLE) -> Option<String> {
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: `buf` đủ `len` phần tử UTF-16 cho `QueryFullProcessImageNameW`.
    unsafe {
        QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len)
            .ok()?;
    }
    (len > 0).then(|| String::from_utf16_lossy(&buf[..len as usize]))
}

pub(crate) fn handle_aumid(h: HANDLE) -> Option<String> {
    let mut len = 0u32;
    // SAFETY: Hỏi độ dài AUMID trước rồi cấp phát đúng cỡ.
    unsafe {
        match GetApplicationUserModelId(h, &mut len, None) {
            WIN32_ERROR(122) if len > 1 => {
                let mut buf = vec![0u16; len as usize];
                if GetApplicationUserModelId(h, &mut len, Some(PWSTR(buf.as_mut_ptr())))
                    == ERROR_SUCCESS
                {
                    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                    let s = String::from_utf16_lossy(&buf[..end]);
                    (!s.is_empty()).then_some(s)
                } else {
                    None
                }
            }
            _ => None,
        }
    }
}

/// Đọc đường dẫn ảnh của tiến trình không mở được bằng `OpenProcess` (như dịch vụ Windows).
pub(crate) fn nt_image_path(pid: u32) -> Option<String> {
    #[repr(C)]
    struct ProcImgId {
        pid: *mut c_void,
        name: UNICODE_STRING,
    }
    const SYSTEM_PROCESS_ID_INFORMATION: i32 = 88;
    let mut buf = vec![0u16; 1024];
    let mut info = ProcImgId {
        pid: pid as usize as *mut c_void,
        name: UNICODE_STRING {
            Length: 0,
            MaximumLength: (buf.len() * 2) as u16,
            Buffer: PWSTR(buf.as_mut_ptr()),
        },
    };
    // SAFETY: `info.name.Buffer` trỏ tới `buf` sống hết lời gọi và đúng cỡ `MaximumLength`.
    let status = unsafe {
        NtQuerySystemInformation(
            windows::Wdk::System::SystemInformation::SYSTEM_INFORMATION_CLASS(
                SYSTEM_PROCESS_ID_INFORMATION,
            ),
            (&raw mut info).cast(),
            size_of::<ProcImgId>() as u32,
            std::ptr::null_mut(),
        )
    };
    if status.is_err() || info.name.Length == 0 {
        return None;
    }
    let slice = buf.get(..usize::from(info.name.Length) / 2)?;
    let device_path = String::from_utf16_lossy(slice);
    ('A'..='Z').find_map(|letter| {
        let drive = format!("{letter}:");
        let wide = encode_wide_nul(&drive);
        let mut dev = [0u16; 260];
        // SAFETY: `wide` kết thúc NUL và `dev` là mảng cục bộ có độ dài rõ ràng.
        let len = unsafe { QueryDosDeviceW(PCWSTR(wide.as_ptr()), Some(&mut dev)) } as usize;
        let dev_name =
            String::from_utf16_lossy(dev.get(..len)?.split(|&c| c == 0).next()?);
        let rest = device_path
            .strip_prefix(&dev_name)
            .filter(|r| !dev_name.is_empty() && r.starts_with('\\'))?;
        Some(format!("{drive}{rest}"))
    })
}

/// Đọc đúng trường `FileDescription` của file exe; trống thì trả `None` để rơi về tên file.
pub(crate) fn read_file_description(path: &str) -> Option<String> {
    if path.is_empty() {
        return None;
    }
    let wide = encode_wide_nul(path);
    // SAFETY: Đọc tài nguyên phiên bản chỉ đọc của file exe.
    unsafe {
        let size = GetFileVersionInfoSizeW(PCWSTR(wide.as_ptr()), None);
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        if GetFileVersionInfoW(PCWSTR(wide.as_ptr()), None, size, buf.as_mut_ptr().cast()).is_err() {
            return None;
        }
        let mut langs: Vec<(u16, u16)> = Vec::new();
        let mut ptr: *mut c_void = std::ptr::null_mut();
        let mut len = 0u32;
        if VerQueryValueW(
            buf.as_ptr().cast(),
            w!(r"\VarFileInfo\Translation"),
            &mut ptr,
            &mut len,
        )
        .as_bool()
            && !ptr.is_null()
            && len >= 4
        {
            let words = std::slice::from_raw_parts(ptr as *const u16, (len as usize / 4) * 2);
            for pair in words.as_chunks::<2>().0 {
                langs.push((pair[0], pair[1]));
            }
        }
        langs.push((0x0409, 0x04B0));
        langs.push((0x0409, 0x04E4));

        for &(lang, cp) in &langs {
            let query = encode_wide_nul(&format!(r"\StringFileInfo\{lang:04x}{cp:04x}\FileDescription"));
            let mut v_ptr: *mut c_void = std::ptr::null_mut();
            let mut v_len = 0u32;
            if VerQueryValueW(buf.as_ptr().cast(), PCWSTR(query.as_ptr()), &mut v_ptr, &mut v_len)
                .as_bool()
                && !v_ptr.is_null()
                && v_len > 0
            {
                let raw = std::slice::from_raw_parts(v_ptr as *const u16, v_len as usize);
                let end = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
                let text = String::from_utf16_lossy(&raw[..end]).trim().to_string();
                if !text.is_empty() {
                    return Some(text);
                }
            }
        }
    }
    None
}

// ---- Chế độ tiết kiệm (EcoQoS + IDLE_PRIORITY_CLASS) ----

fn set_throttling(h: HANDLE, on: bool) -> Result<(), &'static str> {
    let state = if on {
        PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
            StateMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        }
    } else {
        PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: 0,
            StateMask: 0,
        }
    };
    // SAFETY: `h` có quyền `PROCESS_SET_INFORMATION` và `state` đúng bố cục `PROCESS_POWER_THROTTLING_STATE`.
    unsafe {
        SetProcessInformation(
            h,
            ProcessPowerThrottling,
            (&raw const state).cast(),
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
        .map_err(|_| t!("không đổi được chế độ tiết kiệm", "Could not change efficiency mode"))
    }
}

/// Ghi nhớ lớp ưu tiên ban đầu của từng `(pid, start)` để trả về đúng ưu tiên cũ khi tắt chế độ tiết kiệm.
#[derive(Default)]
pub struct EcoStore {
    saved: Mutex<HashMap<(u32, u64), u32>>,
}

impl EcoStore {
    pub fn set(&self, pid: u32, expected_start: u64, on: bool) -> Result<(), &'static str> {
        if pid <= 4 || pid == std::process::id() || expected_start == 0 {
            return Err(t!("không được đổi chế độ tiết kiệm cho tiến trình này", "Cannot change efficiency mode for this process"));
        }
        let h = open_proc(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_INFORMATION, pid)
            .ok_or(t!("không đủ quyền truy cập tiến trình", "Process access denied"))?;
        let raw = HANDLE(h.as_raw_handle());
        if handle_is_critical(raw) || handle_start_time(raw) != Some(expected_start) {
            return Err(t!("tiến trình đã thay đổi hoặc là tiến trình hệ thống trọng yếu", "Process changed or is critical"));
        }

        if on {
            // SAFETY: `raw` còn sống và có quyền truy vấn ưu tiên.
            let old_prio = unsafe { GetPriorityClass(raw) };
            let remember = if old_prio == 0 || old_prio == IDLE_PRIORITY_CLASS.0 {
                NORMAL_PRIORITY_CLASS.0
            } else {
                old_prio
            };
            self.saved.lock().unwrap().entry((pid, expected_start)).or_insert(remember);
            set_throttling(raw, true)?;
            // SAFETY: `raw` có quyền `PROCESS_SET_INFORMATION`, đặt ưu tiên thấp cho chế độ tiết kiệm.
            unsafe {
                SetPriorityClass(raw, IDLE_PRIORITY_CLASS)
                    .map_err(|_| t!("không đặt được ưu tiên tiết kiệm", "Could not set low priority"))?;
            }
        } else {
            let restore = self
                .saved
                .lock()
                .unwrap()
                .remove(&(pid, expected_start))
                .unwrap_or(NORMAL_PRIORITY_CLASS.0);
            set_throttling(raw, false)?;
            // SAFETY: Trả lại đúng lớp ưu tiên đã lưu trước khi bật chế độ tiết kiệm.
            unsafe {
                SetPriorityClass(raw, PROCESS_CREATION_FLAGS(restore))
                    .map_err(|_| t!("không trả được ưu tiên cũ", "Could not restore priority"))?;
            }
        }
        Ok(())
    }

    pub(crate) fn prune(&self, alive: &HashSet<(u32, u64)>) {
        self.saved.lock().unwrap().retain(|k, _| alive.contains(k));
    }
}

// ---- Kết thúc tiến trình có kiểm tra PID + giờ khởi động ----

/// Kết thúc tiến trình `pid` khi và chỉ khi giờ khởi động khớp `expected_start` và không vi phạm luật bảo vệ.
/// Nếu bị từ chối quyền thì chuyển sang `pilune-clean --kill`.
pub fn kill_process(pid: u32, expected_start: u64) -> bool {
    let self_pid = std::process::id();
    if pid <= 4 || pid == self_pid || expected_start == 0 {
        return false;
    }
    // SAFETY: Mở tiến trình để kiểm tra danh tính và giờ khởi động ngay trước khi tắt.
    let opened = unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | PROCESS_SYNCHRONIZE,
            false,
            pid,
        )
    };
    match opened {
        Ok(raw_h) => {
            // SAFETY: Handle vừa mở thuộc sở hữu riêng của `OwnedHandle`.
            let _guard = unsafe { OwnedHandle::from_raw_handle(raw_h.0) };
            let critical = handle_is_critical(raw_h);
            let exe = handle_exe_path(raw_h)
                .or_else(|| nt_image_path(pid))
                .unwrap_or_default();
            if handle_start_time(raw_h) != Some(expected_start)
                || !can_kill_proc(pid, self_pid, critical, &exe)
            {
                return false;
            }
            // SAFETY: Đã kiểm tra đúng PID, đúng giờ khởi động và không nằm trong danh sách bảo vệ.
            let ok = unsafe { TerminateProcess(raw_h, 1).is_ok() };
            if ok {
                // SAFETY: Chờ tiến trình thoát hẳn để lần đọc ngay sau đó phản ánh đúng.
                unsafe { WaitForSingleObject(raw_h, 1_500) };
            }
            ok
        }
        Err(e)
            if e.code() == ERROR_ACCESS_DENIED.to_hresult() || e.code() == E_ACCESSDENIED =>
        {
            if let Some(h) = open_proc(PROCESS_QUERY_LIMITED_INFORMATION, pid) {
                let raw = HANDLE(h.as_raw_handle());
                let exe = handle_exe_path(raw)
                    .or_else(|| nt_image_path(pid))
                    .unwrap_or_default();
                if handle_start_time(raw) != Some(expected_start)
                    || !can_kill_proc(pid, self_pid, handle_is_critical(raw), &exe)
                {
                    return false;
                }
            }
            crate::clean::force_kill(pid, expected_start).is_ok()
        }
        Err(_) => false,
    }
}

// ---- "File đang bị giữ" bằng Restart Manager ----

/// Kiểm tra đường dẫn có nằm trên mạng (UNC hoặc ổ mạng `DRIVE_REMOTE`) hay không.
pub fn is_network_path(path: &str) -> bool {
    let trimmed = path.trim();
    if trimmed.get(..8).is_some_and(|s| s.eq_ignore_ascii_case(r"\\?\UNC\")) {
        return true;
    }
    if trimmed.starts_with(r"\\") && !trimmed.starts_with(r"\\?\") && !trimmed.starts_with(r"\\.\")
    {
        return true;
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let root = encode_wide_nul(&format!("{}:\\", bytes[0] as char));
        // SAFETY: `root` kết thúc bằng NUL.
        return unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) } == DRIVE_REMOTE;
    }
    false
}

struct RmSession(u32);
impl Drop for RmSession {
    fn drop(&mut self) {
        // SAFETY: Đóng đúng phiên Restart Manager do `RmStartSession` mở.
        unsafe {
            let _ = RmEndSession(self.0);
        }
    }
}

static QUERIES: AtomicUsize = AtomicUsize::new(0);
struct QuerySlot<'a>(&'a AtomicUsize);

impl<'a> QuerySlot<'a> {
    fn take(count: &'a AtomicUsize) -> Option<Self> {
        count.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| (n < 2).then_some(n + 1)).ok()?;
        Some(Self(count))
    }
}

impl Drop for QuerySlot<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

fn busy_query() -> FileLockResult {
    FileLockResult::Error(t!("Đang bận, thử lại sau", "Busy. Try later").into())
}

/// Tìm các tiến trình đang giữ `path` bằng Restart Manager. Chạy trên luồng riêng có hạn giờ `timeout`.
pub fn file_lockers(path: &str, timeout: Duration) -> FileLockResult {
    let Some(slot) = QuerySlot::take(&QUERIES) else { return busy_query() };
    query_with_slot(path, timeout, slot)
}

fn query_with_slot(path: &str, timeout: Duration, slot: QuerySlot<'static>) -> FileLockResult {
    let path = path.trim().to_string();
    if path.is_empty() {
        return FileLockResult::NotFound;
    }
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let spawned = thread::Builder::new().name("file-lock".into()).spawn(move || {
        let _com = ComGuard::init();
        // Hết hạn chờ ở luồng ngoài vẫn phải giữ chỗ cho tới khi tra xong.
        let _slot = slot;
        let res = query_file_lockers_sync(&path);
        let _ = tx.send(res);
    });
    if spawned.is_err() {
        return FileLockResult::Error(t!("không tạo được luồng kiểm tra file", "Cannot start file check").into());
    }
    match rx.recv_timeout(timeout) {
        Ok(res) => res,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => FileLockResult::TimedOut,
        Err(_) => FileLockResult::Error(t!("không nhận được kết quả kiểm tra file", "No file check result").into()),
    }
}

fn locker_verified(start: u64, live: Option<u64>) -> Option<bool> {
    match live {
        Some(t) if t != start => None,
        Some(t) => Some(t != 0),
        None => Some(false),
    }
}

fn query_file_lockers_sync(path: &str) -> FileLockResult {
    if !Path::new(path).exists() {
        return FileLockResult::NotFound;
    }
    let mut session = 0u32;
    let mut key = [0u16; (CCH_RM_SESSION_KEY + 1) as usize];
    // SAFETY: `key` có đủ `CCH_RM_SESSION_KEY + 1` ký tự UTF-16 để nhận khoá phiên.
    let rc = unsafe { RmStartSession(&mut session, Some(0), PWSTR(key.as_mut_ptr())) };
    if rc != ERROR_SUCCESS {
        return FileLockResult::Error(tf!("RmStartSession lỗi {}", "RmStartSession error {}", rc.0));
    }
    let _guard = RmSession(session);

    let wide = encode_wide_nul(path);
    let files = [PCWSTR(wide.as_ptr())];
    // SAFETY: `files` chứa con trỏ UTF-16 kết thúc bằng NUL sống suốt lời gọi.
    let rc = unsafe { RmRegisterResources(session, Some(&files), None, None) };
    if rc != ERROR_SUCCESS {
        return FileLockResult::Error(tf!("RmRegisterResources lỗi {}", "RmRegisterResources error {}", rc.0));
    }

    let mut needed = 0u32;
    let mut count = 0u32;
    let mut reboot = 0u32;
    let mut infos: Vec<RM_PROCESS_INFO> = Vec::new();
    for _ in 0..4 {
        let ptr = if count == 0 {
            None
        } else {
            Some(infos.as_mut_ptr())
        };
        // SAFETY: `infos` có ít nhất `count` phần tử đã khởi tạo hợp lệ khi `ptr.is_some()`.
        let rc = unsafe { RmGetList(session, &mut needed, &mut count, ptr, &mut reboot) };
        if rc == ERROR_MORE_DATA {
            infos.resize(needed as usize, RM_PROCESS_INFO::default());
            count = needed;
            continue;
        }
        if rc != ERROR_SUCCESS {
            return FileLockResult::Error(tf!("RmGetList lỗi {}", "RmGetList error {}", rc.0));
        }
        infos.truncate(count as usize);
        break;
    }

    if infos.is_empty() {
        return FileLockResult::Found(Vec::new());
    }

    // Đọc thêm thông tin RAM / luồng một lần để hiển thị đầy đủ phần chi tiết khi bấm vào app đang giữ file.
    let mut sys_buf = Vec::new();
    let sys_map: HashMap<u32, RawSampleRow> = query_system_processes(&mut sys_buf)
        .unwrap_or_default()
        .into_iter()
        .map(|r| (r.pid, r))
        .collect();
    let win_dir = windows_dir();
    let visible = visible_window_pids();

    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(infos.len());
    for info in infos {
        let pid = info.Process.dwProcessId;
        let rm_start = (u64::from(info.Process.ProcessStartTime.dwHighDateTime) << 32)
            | u64::from(info.Process.ProcessStartTime.dwLowDateTime);
        if !seen.insert((pid, rm_start)) {
            continue;
        }
        let rm_name_end = info
            .strAppName
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(info.strAppName.len());
        let rm_name = String::from_utf16_lossy(&info.strAppName[..rm_name_end])
            .trim()
            .to_string();

        let (path, critical, eco, aumid, live_start) =
            if let Some(h) = open_proc(PROCESS_QUERY_LIMITED_INFORMATION, pid) {
                let raw = HANDLE(h.as_raw_handle());
                (
                    handle_exe_path(raw)
                        .or_else(|| nt_image_path(pid))
                        .unwrap_or_default(),
                    handle_is_critical(raw),
                    handle_is_eco(raw),
                    handle_aumid(raw),
                    handle_start_time(raw),
                )
            } else {
                (nt_image_path(pid).unwrap_or_default(), false, false, None, None)
            };

        let Some(verified) = locker_verified(rm_start, live_start) else { continue };
        let start = rm_start;
        let sample = sys_map.get(&pid).filter(|s| s.start == start);
        let exe = sample
            .map(|s| s.exe.clone())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                Path::new(&path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(String::from)
            })
            .unwrap_or_else(|| rm_name.clone());
        let name = read_file_description(&path)
            .or_else(|| (!rm_name.is_empty()).then_some(rm_name))
            .unwrap_or_else(|| exe.clone());
        let id = aumid.as_deref().unwrap_or(&path);
        let icon = (!id.is_empty()).then(|| icons::icon_for_app(id, (!path.is_empty()).then_some(path.as_str()), None, ICON_PX)).flatten().or_else(program_icon);

        out.push(RawProc {
            pid,
            ppid: sample.map_or(0, |s| s.ppid),
            start,
            started_unix: if verified { filetime_to_unix(start) } else { 0 },
            name,
            exe,
            in_windows: pid <= 4 || path.is_empty() || is_in_windows_dir(&path, &win_dir),
            path,
            icon,
            cpu: 0.0,
            ram: sample.map_or(0, |s| s.ram),
            gpu: 0.0,
            threads: sample.map_or(0, |s| s.threads),
            has_window: visible.contains(&pid),
            critical,
            eco,
        });
    }
    FileLockResult::Found(out)
}

// ---- Nguồn theo dõi 1 giây/lần (chỉ tồn tại khi tab Tiến trình đang mở) ----

struct WatchCtrl {
    active: bool,
    refresh_now: bool,
    thread: Option<JoinHandle<()>>,
}

pub struct Procs {
    worker: Worker,
    emit: Emit,
    eco: Arc<EcoStore>,
    ctrl: Arc<(Mutex<WatchCtrl>, Condvar)>,
}

impl Procs {
    pub fn start(worker: &Worker, emit: Emit) -> Self {
        Self {
            worker: worker.clone(),
            emit,
            eco: Arc::new(EcoStore::default()),
            ctrl: Arc::new((
                Mutex::new(WatchCtrl { active: false, refresh_now: false, thread: None }),
                Condvar::new(),
            )),
        }
    }

    /// Mở tab thì mới bắt đầu đọc mỗi giây một lần; đóng tab là dừng luồng và trả sạch bộ nhớ đệm.
    pub fn watch(&self, on: bool) {
        let mut st = self.ctrl.0.lock().unwrap();
        if st.active == on {
            return;
        }
        st.active = on;
        if on {
            // Đợi luồng cũ kết thúc hẳn (nếu vừa đóng ngay trước đó) để không có 2 luồng cùng đọc.
            let old = st.thread.take();
            drop(st);
            if let Some(handle) = old {
                let _ = handle.join();
            }
            let mut st = self.ctrl.0.lock().unwrap();
            if !st.active {
                return;
            }
            let ctrl = self.ctrl.clone();
            let emit = self.emit.clone();
            let eco = self.eco.clone();
            st.thread = thread::Builder::new()
                .name("processes".into())
                .spawn(move || run_watch(ctrl, emit, eco))
                .ok();
        } else {
            self.ctrl.1.notify_all();
            let handle = st.thread.take();
            drop(st);
            if let Some(handle) = handle {
                let _ = handle.join();
            }
        }
    }

    pub fn kill(&self, pid: u32, start: u64) {
        let emit = self.emit.clone();
        let ctrl = self.ctrl.clone();
        // Tiến trình quyền quản trị phải chờ người dùng trả lời UAC, không chạy trên hàng đợi chung.
        crate::worker::aside(move || {
            if kill_process(pid, start) {
                wake_watch(&ctrl);
            } else {
                emit(Event::Say(t!("Không kết thúc được tiến trình", "Could not end process").into()));
            }
        });
    }

    pub fn eco(&self, pid: u32, start: u64, on: bool) {
        let eco = self.eco.clone();
        let emit = self.emit.clone();
        let ctrl = self.ctrl.clone();
        self.worker.run(move || {
            if let Err(msg) = eco.set(pid, start, on) {
                emit(Event::Say(msg.into()));
            } else {
                wake_watch(&ctrl);
            }
        });
    }

    pub fn file_lock(&self, seq: u32, path: String) {
        let emit = self.emit.clone();
        let Some(slot) = QuerySlot::take(&QUERIES) else {
            emit(Event::Procs(Data::FileLock { seq, self_pid: std::process::id(), result: busy_query() }));
            return;
        };
        let _ = thread::Builder::new().name("file-lock-ui".into()).spawn(move || {
            let timeout = if is_network_path(&path) { NETWORK_LOCK_TIMEOUT } else { LOCAL_LOCK_TIMEOUT };
            let result = query_with_slot(&path, timeout, slot);
            emit(Event::Procs(Data::FileLock {
                seq,
                self_pid: std::process::id(),
                result,
            }));
        });
    }
}

impl Drop for Procs {
    fn drop(&mut self) {
        self.watch(false);
    }
}

fn wake_watch(ctrl: &Arc<(Mutex<WatchCtrl>, Condvar)>) {
    let mut st = ctrl.0.lock().unwrap();
    if st.active {
        st.refresh_now = true;
        ctrl.1.notify_all();
    }
}

struct PidMeta {
    path: String,
    aumid: Option<String>,
    critical: bool,
    in_windows: bool,
    eco: bool,
}

pub(crate) struct ExeMeta {
    pub(crate) desc: Option<String>,
    /// `None` là chưa tra icon; `Some(opt)` là đã tra (có hoặc không có icon thật).
    pub(crate) icon: Option<Option<Pic>>,
}

static PROGRAM_ICON: std::sync::OnceLock<Option<Pic>> = std::sync::OnceLock::new();

/// Chỉ gọi từ luồng nền. Dùng chung cả bộ đệm điểm ảnh lẫn kết quả tra thất bại.
pub fn program_icon() -> Option<Pic> {
    PROGRAM_ICON.get_or_init(|| {
        icons::plain_icon(&format!(r"{}\System32\svchost.exe", windows_dir()), ICON_PX)
    }).clone()
}

/// Giao diện chỉ đọc ảnh đã nạp, không gọi Shell khi vẽ.
pub fn cached_program_icon() -> Option<&'static Pic> {
    PROGRAM_ICON.get().and_then(Option::as_ref)
}

pub(crate) const ICON_BATCH: usize = 24;

impl ExeMeta {
    /// Hết lượt thì để trống trong đệm để nhịp sau làm tiếp.
    pub(crate) fn resolve(&mut self, left: &mut usize, path: &str, aumid: Option<&str>) {
        if self.icon.is_none() && *left > 0 {
            *left -= 1;
            self.icon = Some(icons::icon_for_app(aumid.unwrap_or(path), Some(path), None, ICON_PX));
        }
    }
}

pub(crate) fn trim_exes<T>(cache: &mut HashMap<String, T>, live: impl Iterator<Item = String>) {
    // Chừa chỗ cho app mở lại ngay. Không dựng tập đường dẫn ở mỗi nhịp.
    if cache.len() > live.size_hint().0 + 64 {
        let active: HashSet<_> = live.collect();
        cache.retain(|path, _| active.contains(path));
    }
}

#[test]
fn ram_exes_follow_running_processes() {
    let mut cache = HashMap::new();
    for n in 0..500 {
        cache.insert(n.to_string(), ());
        trim_exes(&mut cache, [n.to_string()].into_iter());
    }
    assert!(cache.len() <= 65, "{}", cache.len());
    assert!(cache.contains_key("499"));
}

struct WatcherState {
    buf: Vec<u64>,
    gpu: Option<GpuByPid>,
    prev_cpu: HashMap<(u32, u64), u64>,
    prev_at: Option<Instant>,
    pid_meta: HashMap<(u32, u64), PidMeta>,
    exe_meta: HashMap<String, ExeMeta>,
    win_dir: String,
    cpus: u64,
    self_pid: u32,
    tick_seq: u32,
}

impl WatcherState {
    fn new() -> Self {
        Self {
            buf: Vec::with_capacity(65_536),
            gpu: GpuByPid::new(),
            prev_cpu: HashMap::new(),
            prev_at: None,
            pid_meta: HashMap::new(),
            exe_meta: HashMap::new(),
            win_dir: windows_dir(),
            cpus: logical_cpus(),
            self_pid: std::process::id(),
            tick_seq: 0,
        }
    }

    fn read_once(&mut self, eco_store: &EcoStore, refresh_eco: bool) -> Option<Vec<RawProc>> {
        self.tick_seq = self.tick_seq.wrapping_add(1);
        let probe_eco = refresh_eco || self.tick_seq.is_multiple_of(3);
        let now = Instant::now();
        let raw_rows = query_system_processes(&mut self.buf).ok()?;
        let gpu_map = self
            .gpu
            .as_mut()
            .map(|g| g.sample(now))
            .unwrap_or_default();
        let visible = visible_window_pids();

        let elapsed_100ns = self
            .prev_at
            .replace(now)
            .map(|t| (now.saturating_duration_since(t).as_nanos() / 100) as u64)
            .unwrap_or(0);
        let denom = elapsed_100ns.saturating_mul(self.cpus);

        let mut alive: HashSet<(u32, u64)> = HashSet::with_capacity(raw_rows.len());
        let mut next_cpu: HashMap<(u32, u64), u64> = HashMap::with_capacity(raw_rows.len());
        let mut out: Vec<RawProc> = Vec::with_capacity(raw_rows.len());
        let mut pending = Vec::new();

        for r in raw_rows {
            let key = (r.pid, r.start);
            alive.insert(key);
            let cpu = if denom > 0
                && let Some(&old) = self.prev_cpu.get(&key)
                && r.cpu_ticks >= old
            {
                ((100.0 * (r.cpu_ticks - old) as f64) / denom as f64).clamp(0.0, 100.0) as f32
            } else {
                0.0
            };
            next_cpu.insert(key, r.cpu_ticks);

            if r.pid > 4 {
                if let Some(meta) = self.pid_meta.get_mut(&key) {
                    if probe_eco
                        && let Some(h) = open_proc(PROCESS_QUERY_LIMITED_INFORMATION, r.pid)
                    {
                        meta.eco = handle_is_eco(HANDLE(h.as_raw_handle()));
                    }
                } else if let Some(h) = open_proc(PROCESS_QUERY_LIMITED_INFORMATION, r.pid) {
                    let raw = HANDLE(h.as_raw_handle());
                    let eco = handle_is_eco(raw);
                    let path = handle_exe_path(raw)
                        .or_else(|| nt_image_path(r.pid))
                        .unwrap_or_default();
                    let critical = handle_is_critical(raw);
                    let aumid = handle_aumid(raw);
                    let in_windows = path.is_empty() || is_in_windows_dir(&path, &self.win_dir);
                    self.pid_meta
                        .insert(key, PidMeta { path, aumid, critical, in_windows, eco });
                } else {
                    let path = nt_image_path(r.pid).unwrap_or_default();
                    let in_windows = path.is_empty() || is_in_windows_dir(&path, &self.win_dir);
                    self.pid_meta.insert(
                        key,
                        PidMeta { path, aumid: None, critical: false, in_windows, eco: false },
                    );
                }
            }

            let meta = self.pid_meta.get(&key);
            let path = meta.map_or_else(String::new, |m| m.path.clone());
            let critical = meta.is_some_and(|m| m.critical);
            let in_windows = r.pid <= 4 || meta.is_none_or(|m| m.in_windows);
            let eco = meta.is_some_and(|m| m.eco);

            let lower_path = path.to_ascii_lowercase();
            let (name, icon) = if !lower_path.is_empty() {
                let em = self.exe_meta.entry(lower_path).or_insert_with(|| ExeMeta {
                    desc: read_file_description(&path),
                    icon: None,
                });
                let name = em.desc.clone().unwrap_or_else(|| r.exe.clone());
                if em.icon.is_none() {
                    pending.push(out.len());
                }
                (name, em.icon.clone().flatten().or_else(program_icon))
            } else {
                (r.exe.clone(), program_icon())
            };

            out.push(RawProc {
                pid: r.pid,
                ppid: r.ppid,
                start: r.start,
                started_unix: r.started_unix,
                name,
                exe: r.exe,
                path,
                icon,
                cpu,
                ram: r.ram,
                gpu: gpu_map.get(&r.pid).copied().unwrap_or(0.0),
                threads: r.threads,
                has_window: visible.contains(&r.pid),
                in_windows,
                critical,
                eco,
            });
        }

        // Chỉ xếp các dòng chưa tra, ưu tiên cửa sổ đang hiện.
        pending.sort_unstable_by(|&a, &b| {
            out[b]
                .has_window
                .cmp(&out[a].has_window)
                .then_with(|| out[b].cpu.total_cmp(&out[a].cpu))
                .then_with(|| out[b].ram.cmp(&out[a].ram))
        });
        let mut left = ICON_BATCH;
        for idx in pending {
            let proc = &mut out[idx];
            let Some(em) = self.exe_meta.get_mut(&proc.path.to_ascii_lowercase()) else { continue };
            let id = self.pid_meta.get(&(proc.pid, proc.start)).and_then(|m| m.aumid.as_deref());
            em.resolve(&mut left, &proc.path, id);
            if let Some(Some(pic)) = &em.icon {
                proc.icon = Some(pic.clone());
            }
        }

        self.prev_cpu = next_cpu;
        self.pid_meta.retain(|k, _| alive.contains(k));
        trim_exes(&mut self.exe_meta, self.pid_meta.values().map(|m| m.path.to_ascii_lowercase()));
        eco_store.prune(&alive);
        Some(out)
    }
}

fn run_watch(ctrl: Arc<(Mutex<WatchCtrl>, Condvar)>, emit: Emit, eco: Arc<EcoStore>) {
    let _com = ComGuard::init();
    let mut state = WatcherState::new();
    // Khởi động mốc đầu cho CPU và GPU để nhịp gửi đầu tiên đã có số liệu thật.
    let _ = state.read_once(&eco, true);
    let mut force_eco;
    {
        let mut st = ctrl.0.lock().unwrap();
        if !st.active {
            return;
        }
        let (guard, _) = ctrl
            .1
            .wait_timeout_while(st, Duration::from_millis(160), |s| s.active && !s.refresh_now)
            .unwrap();
        st = guard;
        if !st.active {
            return;
        }
        force_eco = std::mem::take(&mut st.refresh_now);
    }

    loop {
        let tick_start = Instant::now();
        if let Some(list) = state.read_once(&eco, force_eco) {
            let still_active = ctrl.0.lock().unwrap().active;
            if !still_active {
                break;
            }
            emit(Event::Procs(Data::Snapshot { self_pid: state.self_pid, list }));
        }
        let wait = TICK_INTERVAL.saturating_sub(tick_start.elapsed());
        let mut st = ctrl.0.lock().unwrap();
        if !st.active {
            break;
        }
        if !st.refresh_now {
            let (guard, _) = ctrl
                .1
                .wait_timeout_while(st, wait, |s| s.active && !s.refresh_now)
                .unwrap();
            st = guard;
        }
        if !st.active {
            break;
        }
        force_eco = std::mem::take(&mut st.refresh_now);
    }
    // `state` (bộ đệm NtQuerySystemInformation, PerfLib query, cache icon/meta) tự giải phóng sạch ở đây.
}

/// Đọc một ảnh chụp đầy đủ phục vụ kiểm thử và đo thời gian một lần đọc.
pub fn query_processes_raw() -> Result<Vec<RawProc>, String> {
    let mut buf = Vec::with_capacity(65_536);
    let rows = query_system_processes(&mut buf)?;
    let win_dir = windows_dir();
    Ok(rows
        .into_iter()
        .map(|r| {
            let (path, critical, eco) = if r.pid > 4 {
                if let Some(h) = open_proc(PROCESS_QUERY_LIMITED_INFORMATION, r.pid) {
                    let raw = HANDLE(h.as_raw_handle());
                    (
                        handle_exe_path(raw)
                            .or_else(|| nt_image_path(r.pid))
                            .unwrap_or_default(),
                        handle_is_critical(raw),
                        handle_is_eco(raw),
                    )
                } else {
                    (nt_image_path(r.pid).unwrap_or_default(), false, false)
                }
            } else {
                (String::new(), false, false)
            };
            let in_windows = r.pid <= 4 || path.is_empty() || is_in_windows_dir(&path, &win_dir);
            RawProc {
                pid: r.pid,
                ppid: r.ppid,
                start: r.start,
                started_unix: r.started_unix,
                name: r.exe.clone(),
                exe: r.exe,
                path,
                icon: None,
                cpu: 0.0,
                ram: r.ram,
                gpu: 0.0,
                threads: r.threads,
                has_window: false,
                in_windows,
                critical,
                eco,
            }
        })
        .collect())
}

// ---- Cho phần Windows đã thay nằm im (chỉ dùng sự kiện, không quét định kỳ, trả nguyên trạng khi tắt / thoát / --restore) ----

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct QuietRecord {
    pid: u32,
    start: u64,
    priority: u32,
}

fn is_quiet_target_name(exe: &str, targets: &[&str]) -> bool {
    let leaf = exe.trim().rsplit(['\\', '/']).next().unwrap_or(exe);
    let lower = leaf.to_ascii_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    // Tuyệt đối không bao giờ đụng `explorer.exe`.
    stem != "explorer" && targets.contains(&stem)
}

fn save_quiet_records(path: &Path, records: &[QuietRecord]) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(bytes) = serde_json::to_vec(records) {
        let tmp = path.with_added_extension(format!("{}.tmp", std::process::id()));
        if std::fs::write(&tmp, &bytes).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        } else {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

fn apply_quiet_to_pid(
    pid: u32,
    expected_start: Option<u64>,
    applied: &mut HashMap<(u32, u64), u32>,
) -> bool {
    if pid <= 4 || pid == std::process::id() {
        return false;
    }
    let Some(h) = open_proc(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_INFORMATION, pid)
    else {
        return false;
    };
    let raw = HANDLE(h.as_raw_handle());
    if handle_is_critical(raw) {
        return false;
    }
    let Some(start) = handle_start_time(raw) else {
        return false;
    };
    if expected_start.is_some_and(|s| s != start) || applied.contains_key(&(pid, start)) {
        return false;
    }
    // SAFETY: Đọc lớp ưu tiên ban đầu của tiến trình đích.
    let old_prio = unsafe { GetPriorityClass(raw) };
    let remember = if old_prio == 0 || old_prio == IDLE_PRIORITY_CLASS.0 {
        NORMAL_PRIORITY_CLASS.0
    } else {
        old_prio
    };
    if set_throttling(raw, true).is_err() {
        return false;
    }
    // SAFETY: Đặt ưu tiên IDLE cho tiến trình giao diện Windows đã thay.
    if unsafe { SetPriorityClass(raw, IDLE_PRIORITY_CLASS) }.is_err() {
        let _ = set_throttling(raw, false);
        return false;
    }
    applied.insert((pid, start), remember);
    true
}

fn restore_quiet_pid(pid: u32, expected_start: u64, priority: u32) {
    if pid <= 4 || pid == std::process::id() || expected_start == 0 {
        return;
    }
    let Some(h) = open_proc(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_INFORMATION, pid)
    else {
        return;
    };
    let raw = HANDLE(h.as_raw_handle());
    if handle_start_time(raw) != Some(expected_start) {
        return;
    }
    let _ = set_throttling(raw, false);
    let prio = if priority == 0 { NORMAL_PRIORITY_CLASS.0 } else { priority };
    // SAFETY: Trả lại đúng ưu tiên cũ sau khi đã khớp PID và giờ khởi động.
    unsafe {
        let _ = SetPriorityClass(raw, PROCESS_CREATION_FLAGS(prio));
    }
}

fn restore_from_state_file(path: &Path) -> usize {
    let Ok(bytes) = std::fs::read(path) else {
        return 0;
    };
    let records: Vec<QuietRecord> = serde_json::from_slice(&bytes).unwrap_or_default();
    let count = records.len();
    for rec in records {
        restore_quiet_pid(rec.pid, rec.start, rec.priority);
    }
    let _ = std::fs::remove_file(path);
    count
}

struct QuietHookState {
    targets: &'static [&'static str],
    state_path: PathBuf,
    seen_pids: HashSet<u32>,
    applied: HashMap<(u32, u64), u32>,
}

thread_local! {
    static QUIET_TLS: RefCell<Option<QuietHookState>> = const { RefCell::new(None) };
}

unsafe extern "system" fn quiet_win_event_proc(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if id_object != OBJID_WINDOW.0 || id_child != CHILDID_SELF as i32 || hwnd.0.is_null() {
        return;
    }
    let mut pid = 0u32;
    // SAFETY: Chỉ đọc PID của cửa sổ vừa phát sự kiện.
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid <= 4 {
        return;
    }
    QUIET_TLS.with(|slot| {
        let Ok(mut guard) = slot.try_borrow_mut() else {
            return;
        };
        let Some(st) = guard.as_mut() else {
            return;
        };
        if !st.seen_pids.insert(pid) {
            return;
        }
        // Chỉ khi gặp PID hoàn toàn mới mới tra tên file exe.
        let Some(h) = open_proc(PROCESS_QUERY_LIMITED_INFORMATION, pid) else {
            return;
        };
        let Some(exe_path) = handle_exe_path(HANDLE(h.as_raw_handle())) else {
            return;
        };
        if !is_quiet_target_name(&exe_path, st.targets) {
            return;
        }
        if apply_quiet_to_pid(pid, None, &mut st.applied) {
            let recs: Vec<QuietRecord> = st
                .applied
                .iter()
                .map(|(&(p, s), &prio)| QuietRecord { pid: p, start: s, priority: prio })
                .collect();
            save_quiet_records(&st.state_path, &recs);
        }
    });
}

/// Giữ các tiến trình giao diện Windows đã thay ở chế độ tiết kiệm bằng sự kiện (không quét định kỳ).
/// `Drop` luôn trả mọi tiến trình đã chạm về ưu tiên cũ và xoá file trạng thái.
pub struct QuietWindows {
    stop: Option<Arc<OwnedHandle>>,
    handle: Option<JoinHandle<()>>,
}

fn quiet_stop() -> Option<Arc<OwnedHandle>> {
    // SAFETY: Sự kiện riêng, đóng đúng một lần sau khi cả hai luồng thả nó.
    unsafe { Some(Arc::new(OwnedHandle::from_raw_handle(CreateEventW(None, true, false, None).ok()?.0))) }
}

fn quiet_messages(stop: &OwnedHandle) {
    let handles = [HANDLE(stop.as_raw_handle())];
    let mut msg = MSG::default();
    // SAFETY: Giữ sự kiện sống, chỉ lấy và phát tin của chính luồng này.
    unsafe {
        while MsgWaitForMultipleObjectsEx(Some(&handles), INFINITE, QS_ALLINPUT, MWMO_INPUTAVAILABLE).0 == 1 {
            if PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

#[test]
fn quiet_late_stop() {
    for delay in [2100, 0] {
        let stop = quiet_stop().unwrap();
        let worker = stop.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let guard = QuietWindows {
            stop: Some(stop),
            handle: Some(thread::spawn(move || {
                thread::sleep(Duration::from_millis(delay));
                quiet_messages(&worker);
                tx.send(()).unwrap();
            })),
        };
        thread::sleep(Duration::from_millis(30));
        let join = thread::spawn(move || drop(guard));
        rx.recv_timeout(Duration::from_secs(4)).unwrap();
        join.join().unwrap();
    }
}

impl QuietWindows {
    pub fn start(state_path: PathBuf) -> Self {
        Self::start_with_targets(state_path, QUIET_TARGETS)
    }

    fn start_with_targets(state_path: PathBuf, targets: &'static [&'static str]) -> Self {
        let Some(stop) = quiet_stop() else {
            return Self { stop: None, handle: None };
        };
        let worker = stop.clone();
        let handle = thread::Builder::new()
            .name("quiet".into())
            .spawn(move || {
                let mut applied = HashMap::new();
                let mut seen_pids = HashSet::new();

                // Đặt một lần cho các tiến trình đích đang chạy sẵn lúc bật công tắc.
                let mut buf = Vec::new();
                if let Ok(list) = query_system_processes(&mut buf) {
                    for p in list {
                        seen_pids.insert(p.pid);
                        if is_quiet_target_name(&p.exe, targets) {
                            let _ = apply_quiet_to_pid(p.pid, Some(p.start), &mut applied);
                        }
                    }
                }
                if !applied.is_empty() {
                    let recs: Vec<QuietRecord> = applied
                        .iter()
                        .map(|(&(p, s), &prio)| QuietRecord { pid: p, start: s, priority: prio })
                        .collect();
                    save_quiet_records(&state_path, &recs);
                }

                QUIET_TLS.set(Some(QuietHookState {
                    targets,
                    state_path: state_path.clone(),
                    seen_pids,
                    applied,
                }));

                // SAFETY: Hook ngoài ngữ cảnh (`WINEVENT_OUTOFCONTEXT`), chỉ nghe trên vòng tin của luồng này và gỡ trước khi thoát.
                let hook = unsafe {
                    SetWinEventHook(
                        EVENT_OBJECT_CREATE,
                        EVENT_OBJECT_SHOW,
                        None,
                        Some(quiet_win_event_proc),
                        0,
                        0,
                        WINEVENT_OUTOFCONTEXT,
                    )
                };

                quiet_messages(&worker);
                // SAFETY: Gỡ hook của luồng này trước khi trả ưu tiên.
                unsafe {
                    if !hook.is_invalid() {
                        let _ = UnhookWinEvent(hook);
                    }
                }

                if let Some(st) = QUIET_TLS.take() {
                    for ((pid, start), prio) in st.applied {
                        restore_quiet_pid(pid, start, prio);
                    }
                    let _ = std::fs::remove_file(&st.state_path);
                }
            })
            .ok();
        Self { stop: Some(stop), handle }
    }
}

impl Drop for QuietWindows {
    fn drop(&mut self) {
        if let Some(stop) = &self.stop {
            // SAFETY: Sự kiện còn sống đến sau join, kể cả khi chưa có hàng tin.
            unsafe { let _ = SetEvent(HANDLE(stop.as_raw_handle())); }
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

pub fn quiet_state_path(local_dir: &Path) -> PathBuf {
    local_dir.join("asleep.json")
}

/// Gọi từ `--restore`: trả lại mọi tiến trình đã lưu trong `asleep.json` và dọn EcoQoS còn sót ở 4 tiến trình đích.
pub fn restore_quiet_windows() {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let path = quiet_state_path(&PathBuf::from(local).join("Tasba"));
        let _ = restore_from_state_file(&path);
    }
    let mut buf = Vec::new();
    if let Ok(list) = query_system_processes(&mut buf) {
        for p in list {
            if is_quiet_target_name(&p.exe, QUIET_TARGETS)
                && let Some(h) =
                    open_proc(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_INFORMATION, p.pid)
            {
                let raw = HANDLE(h.as_raw_handle());
                if handle_start_time(raw) == Some(p.start) && handle_is_eco(raw) {
                    let _ = set_throttling(raw, false);
                    // SAFETY: Trả về ưu tiên bình thường nếu còn bị đặt ở `IDLE_PRIORITY_CLASS`.
                    unsafe {
                        if GetPriorityClass(raw) == IDLE_PRIORITY_CLASS.0 {
                            let _ = SetPriorityClass(raw, NORMAL_PRIORITY_CLASS);
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::OpenOptions;
    use std::io::Write;
    use std::os::windows::process::CommandExt;
    use std::process::{Child, Command, Stdio};
    use std::sync::mpsc;
    use windows::Win32::System::Threading::{BELOW_NORMAL_PRIORITY_CLASS, CREATE_NO_WINDOW};

    struct ChildGuard(Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn spawn_idle_child() -> ChildGuard {
        let child = Command::new("cmd.exe")
            .args(["/C", "ping -n 30 127.0.0.1 >nul"])
            .creation_flags(CREATE_NO_WINDOW.0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("tạo tiến trình con thử nghiệm");
        ChildGuard(child)
    }

    fn child_start(pid: u32) -> u64 {
        let h = open_proc(PROCESS_QUERY_LIMITED_INFORMATION, pid).unwrap();
        handle_start_time(HANDLE(h.as_raw_handle())).unwrap()
    }

    #[test]
    fn nt_query_system_information_reads_self_accurately() {
        let list = query_processes_raw().expect("đọc SystemProcessInformation phải thành công");
        assert!(list.iter().all(|r| r.pid != 0), "phần CPU rảnh không phải tiến trình");
        let me_pid = std::process::id();
        let me = list.iter().find(|p| p.pid == me_pid).expect("phải thấy chính tiến trình test");
        assert_eq!(me.start, child_start(me_pid));
        assert!(me.threads >= 1);
        assert!(me.ram > 0);
        assert!(!me.exe.is_empty());
    }

    #[test]
    fn kill_checks_start_time_and_blocks_self_and_pid4_on_spawned_child() {
        let mut guard = spawn_idle_child();
        let pid = guard.0.id();
        let start = child_start(pid);

        assert!(!kill_process(std::process::id(), child_start(std::process::id())));
        assert!(!kill_process(4, 1));
        // Sai giờ khởi động -> từ chối, tiến trình con vẫn sống.
        assert!(!kill_process(pid, start.wrapping_add(1)));
        assert!(guard.0.try_wait().unwrap().is_none());

        // Đúng PID và giờ khởi động -> tắt thành công.
        assert!(kill_process(pid, start));
        let deadline = Instant::now() + Duration::from_secs(2);
        while guard.0.try_wait().unwrap().is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(guard.0.try_wait().unwrap().is_some());
    }

    #[test]
    fn eco_mode_toggles_throttling_and_restores_original_priority() {
        let guard = spawn_idle_child();
        let pid = guard.0.id();
        let start = child_start(pid);

        // Đặt ưu tiên ban đầu là BELOW_NORMAL để chứng minh khi tắt trả lại đúng ưu tiên cũ.
        let h = open_proc(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_INFORMATION, pid).unwrap();
        let raw_h = HANDLE(h.as_raw_handle());
        // SAFETY: Đặt ưu tiên cho tiến trình con thử nghiệm.
        unsafe { SetPriorityClass(raw_h, BELOW_NORMAL_PRIORITY_CLASS).unwrap() };
        // SAFETY: Đọc ưu tiên hiện tại của tiến trình con.
        assert_eq!(unsafe { GetPriorityClass(raw_h) }, BELOW_NORMAL_PRIORITY_CLASS.0);

        let store = EcoStore::default();
        // Sai giờ khởi động phải bị từ chối.
        assert!(store.set(pid, start.wrapping_add(1), true).is_err());

        store.set(pid, start, true).expect("bật chế độ tiết kiệm phải thành công");
        // SAFETY: Đọc lại ưu tiên và ProcessPowerThrottling sau khi bật.
        unsafe {
            assert_eq!(GetPriorityClass(raw_h), IDLE_PRIORITY_CLASS.0);
            assert!(handle_is_eco(raw_h));
        }

        store.set(pid, start, false).expect("tắt chế độ tiết kiệm phải thành công");
        // SAFETY: Kiểm tra trả về đúng ưu tiên BELOW_NORMAL cũ và tắt throttling.
        unsafe {
            assert_eq!(GetPriorityClass(raw_h), BELOW_NORMAL_PRIORITY_CLASS.0);
            assert!(!handle_is_eco(raw_h));
        }
    }

    #[test]
    fn restart_manager_finds_test_holding_open_file_and_detects_network_paths() {
        assert!(is_network_path(r"\\server\share\doc.txt"));
        assert!(is_network_path(r"\\?\UNC\server\share\doc.txt"));
        assert!(!is_network_path(r"C:\Windows\notepad.exe"));

        let missing = std::env::temp_dir().join(format!("pilune-missing-{}.tmp", std::process::id()));
        assert_eq!(file_lockers(&missing.to_string_lossy(), Duration::from_secs(3)), FileLockResult::NotFound);

        let path = std::env::temp_dir().join(format!("pilune-rm-lock-{}.tmp", std::process::id()));
        let mut f = OpenOptions::new().create(true).truncate(true).read(true).write(true).open(&path).unwrap();
        f.write_all(b"lock-test").unwrap();
        f.flush().unwrap();

        let res = file_lockers(&path.to_string_lossy(), Duration::from_secs(5));
        drop(f);
        let _ = std::fs::remove_file(&path);

        match res {
            FileLockResult::Found(list) => {
                assert!(
                    list.iter().any(|p| p.pid == std::process::id()),
                    "phải tìm thấy chính tiến trình test đang giữ file: {list:?}"
                );
            }
            other => panic!("kết quả Restart Manager bất ngờ: {other:?}"),
        }
    }

    #[test]
    fn watch_streams_snapshots_and_stops_cleanly() {
        let worker = Worker::start();
        let (tx, rx) = mpsc::channel();
        let emit: Emit = Arc::new(move |ev| {
            let _ = tx.send(ev);
        });
        let procs = Procs::start(&worker, emit);
        procs.watch(true);
        // Không đo tốc độ Shell nạp icon thật. Nhịp một giây được kiểm riêng.
        assert_eq!(TICK_INTERVAL, Duration::from_secs(1));
        let first = rx.recv_timeout(Duration::from_secs(30)).expect("nhận snapshot đầu tiên");
        assert!(matches!(first, Event::Procs(Data::Snapshot { ref list, .. }) if !list.is_empty()));
        let second = rx.recv_timeout(Duration::from_secs(30)).expect("nhận snapshot thứ hai sau 1 giây");
        assert!(matches!(second, Event::Procs(Data::Snapshot { ref list, .. }) if !list.is_empty()));
        procs.watch(false);
        let state = procs.ctrl.0.lock().unwrap();
        assert!(!state.active && state.thread.is_none());
        assert_eq!(Arc::strong_count(&procs.ctrl), 1);
    }

    #[test]
    fn quiet_targets_exclude_explorer_and_restore_from_state_file_works_on_child() {
        assert!(QUIET_TARGETS.contains(&"startmenuexperiencehost"));
        assert!(QUIET_TARGETS.contains(&"searchhost"));
        assert!(QUIET_TARGETS.contains(&"widgets"));
        assert!(QUIET_TARGETS.contains(&"widgetservice"));
        assert!(!is_quiet_target_name(r"C:\Windows\explorer.exe", QUIET_TARGETS));
        assert!(is_quiet_target_name(r"C:\Windows\SystemApps\SearchHost.exe", QUIET_TARGETS));

        // Kiểm tra lưu và khôi phục trạng thái nằm im trên tiến trình con do chính test mở.
        let guard = spawn_idle_child();
        let pid = guard.0.id();
        let start = child_start(pid);
        let h = open_proc(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_INFORMATION, pid).unwrap();
        let raw_h = HANDLE(h.as_raw_handle());
        // SAFETY: Đặt ưu tiên mẫu trên tiến trình con thử nghiệm.
        unsafe { SetPriorityClass(raw_h, BELOW_NORMAL_PRIORITY_CLASS).unwrap() };

        let mut applied = HashMap::new();
        assert!(apply_quiet_to_pid(pid, Some(start), &mut applied));
        // SAFETY: Kiểm tra đã bật EcoQoS và IDLE_PRIORITY_CLASS trên tiến trình con.
        unsafe {
            assert_eq!(GetPriorityClass(raw_h), IDLE_PRIORITY_CLASS.0);
            assert!(handle_is_eco(raw_h));
        }

        let state_file = std::env::temp_dir().join(format!("pilune-asleep-test-{}.json", std::process::id()));
        let recs: Vec<QuietRecord> = applied
            .iter()
            .map(|(&(p, s), &prio)| QuietRecord { pid: p, start: s, priority: prio })
            .collect();
        save_quiet_records(&state_file, &recs);
        assert!(state_file.is_file());

        assert_eq!(restore_from_state_file(&state_file), 1);
        assert!(!state_file.exists());
        // SAFETY: Kiểm tra trả về đúng ưu tiên cũ và tắt EcoQoS sau khi khôi phục.
        unsafe {
            assert_eq!(GetPriorityClass(raw_h), BELOW_NORMAL_PRIORITY_CLASS.0);
            assert!(!handle_is_eco(raw_h));
        }
    }

    #[test]
    fn measure_read_latency_cpu_and_memory_return() {
        use windows::Win32::System::ProcessStatus::{
            GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX2,
        };
        use windows::Win32::System::Threading::GetCurrentProcess;

        let proc_cpu_100ns = || -> u64 {
            let (mut c, mut e, mut k, mut u) =
                (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
            // SAFETY: Đọc thời gian CPU của chính tiến trình test.
            unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u).unwrap() };
            let t = |f: FILETIME| (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime);
            t(k) + t(u)
        };
        let proc_ram_mb = || -> f64 {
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

        // 1. Đo thuần 1 lần gọi NtQuerySystemInformation(SystemProcessInformation) qua 20 lần.
        let mut buf = Vec::with_capacity(65_536);
        let mut nt_us = Vec::with_capacity(20);
        let mut proc_count = 0usize;
        for _ in 0..20 {
            let t0 = Instant::now();
            let rows = query_system_processes(&mut buf).unwrap();
            nt_us.push(t0.elapsed().as_micros());
            proc_count = rows.len();
        }
        nt_us.sort_unstable();

        // 2. Đo đầy đủ WatcherState::read_once (nhịp đầu làm nóng cache vs nhịp ổn định).
        let _com = ComGuard::init();
        let eco = EcoStore::default();
        let mut ws = WatcherState::new();
        let t_cold = Instant::now();
        let first_list = ws.read_once(&eco, true).unwrap();
        let cold_ms = t_cold.elapsed().as_secs_f64() * 1_000.0;

        // Khởi động thêm 3 nhịp để nạp xong icon top.
        for _ in 0..3 {
            let _ = ws.read_once(&eco, false);
        }
        let mut warm_ms = Vec::with_capacity(6);
        for _ in 0..6 {
            let t0 = Instant::now();
            let _ = ws.read_once(&eco, false);
            warm_ms.push(t0.elapsed().as_secs_f64() * 1_000.0);
        }
        warm_ms.sort_by(f64::total_cmp);
        drop(ws);

        // 3. Đo CPU và RAM khi tab Tiến trình đang mở chạy thật 6 giây (1 lần/giây) rồi đóng.
        let ram_before = proc_ram_mb();
        let worker = Worker::start();
        let (tx, rx) = mpsc::channel();
        let emit: Emit = Arc::new(move |ev| {
            let _ = tx.send(ev);
        });
        let procs = Procs::start(&worker, emit);
        procs.watch(true);
        // Chờ 2 snapshot đầu qua giai đoạn làm nóng icon.
        let _ = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let _ = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        let ram_open = proc_ram_mb();

        let wall0 = Instant::now();
        let cpu0 = proc_cpu_100ns();
        let mut ticks = 0usize;
        while wall0.elapsed() < Duration::from_secs(5) {
            if rx.recv_timeout(Duration::from_secs(2)).is_ok() {
                ticks += 1;
            }
        }
        let wall_s = wall0.elapsed().as_secs_f64();
        let cpu_ms = (proc_cpu_100ns().saturating_sub(cpu0)) as f64 / 10_000.0;
        let cpus = logical_cpus() as f64;
        let cpu_total_pct = (cpu_ms / (wall_s * 1_000.0 * cpus)) * 100.0;
        let cpu_one_core_pct = (cpu_ms / (wall_s * 1_000.0)) * 100.0;
        procs.watch(false);
        let ram_after = proc_ram_mb();

        // 4. Đọc chỉ-đọc (không chạm) số lượng và RAM của 4 tiến trình Windows đích để báo cáo.
        let mut quiet_found = 0usize;
        let mut quiet_ram_mb = 0.0f64;
        for p in &first_list {
            if is_quiet_target_name(&p.exe, QUIET_TARGETS) {
                quiet_found += 1;
                quiet_ram_mb += p.ram as f64 / 1_048_576.0;
            }
        }

        println!(
            "DO_PROCS: so_tien_trinh={proc_count} nt_us_min={} nt_us_med={} nt_us_max={} cold_ms={cold_ms:.2} warm_ms_med={:.2} warm_ms_max={:.2} ticks={ticks} wall_s={wall_s:.2} cpu_ms={cpu_ms:.1} cpu_toan_may={cpu_total_pct:.3}% cpu_1_luong={cpu_one_core_pct:.2}% ram_truoc={ram_before:.1}MB ram_mo={ram_open:.1}MB ram_dong={ram_after:.1}MB quiet_count={quiet_found} quiet_ram={quiet_ram_mb:.1}MB",
            nt_us[0],
            nt_us[nt_us.len() / 2],
            nt_us[nt_us.len() - 1],
            warm_ms[warm_ms.len() / 2],
            warm_ms[warm_ms.len() - 1],
        );
        assert!(ticks >= 3);
    }
}

#[cfg(test)]
mod regression {
    use super::*;

    #[test]
    fn locker_identity() {
        assert_eq!(locker_verified(5, Some(6)), None);
        assert_eq!(locker_verified(5, None), Some(false));
        assert_eq!(locker_verified(5, Some(5)), Some(true));
    }

    #[test]
    fn bounded_queries() {
        let count = AtomicUsize::new(0);
        let a = QuerySlot::take(&count).unwrap();
        let _b = QuerySlot::take(&count).unwrap();
        assert!(QuerySlot::take(&count).is_none());
        drop(a);
        assert!(QuerySlot::take(&count).is_some());
    }

    #[test]
    fn unicode_path() {
        assert_eq!(is_network_path(r"D:\abcdế.txt"), is_network_path(r"D:\abcde.txt"));
    }

}
