//! Nguồn dữ liệu và thao tác cho cửa sổ Trình quản lý tác vụ:
//! Tiến trình, Hiệu năng, Lịch sử (1 mẫu/phút trên `worker.rs`), Kết nối TCP/UDP, và Khởi động.

pub mod history;
pub mod net;
pub mod startup;

use pilune_core::{t, tf};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::net::Ipv4Addr;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use pilune_core::data::Pic;
use pilune_core::msg::{Emit, Event};
use pilune_core::procs::ProcKey;
use pilune_core::taskmgr::{
    CoreKind, CpuCore, CpuPerf, Data, DiskPerf, GpuPerf, NetPerf, Page, PerfSnapshot, PortProto,
    ProcInspect, ProcPort, ProcPriority, RamPerf, SigInfo, SummaryTick, TaskProc, WatchMode,
};
use windows::Wdk::System::SystemInformation::{
    NtQuerySystemInformation, SystemProcessorPerformanceInformation,
};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_BUFFER_OVERFLOW, ERROR_INSUFFICIENT_BUFFER,
    ERROR_SUCCESS, HANDLE, HWND, LPARAM, RECT,
};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{CombineRgn, CreateRectRgnIndirect, DeleteObject, HRGN, NULLREGION, RGN_DIFF};
use windows::Win32::NetworkManagement::IpHelper::{
    GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_MULTICAST,
    GetAdaptersAddresses, GetExtendedTcpTable, GetExtendedUdpTable, GetIfEntry2,
    GetPerTcpConnectionEStats, IP_ADAPTER_ADDRESSES_LH, MIB_IF_ROW2, MIB_TCP_STATE_ESTAB,
    MIB_TCP_STATE_LISTEN, MIB_TCP6ROW_OWNER_PID, MIB_TCP6TABLE_OWNER_PID, MIB_TCPROW_LH,
    MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID, MIB_UDP6ROW_OWNER_PID,
    MIB_UDP6TABLE_OWNER_PID, MIB_UDPROW_OWNER_PID, MIB_UDPTABLE_OWNER_PID,
    SetPerTcpConnectionEStats, TCP_ESTATS_DATA_ROD_v0, TCP_ESTATS_DATA_RW_v0,
    TCP_TABLE_OWNER_PID_ALL, TcpConnectionEstatsData, UDP_TABLE_OWNER_PID,
};
use windows::Win32::NetworkManagement::Ndis::{IfOperStatusUp, NET_LUID_LH};
use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6, SOCKADDR_IN, SOCKET_ADDRESS};
use windows::Win32::Security::Cryptography::{
    CERT_FIND_SUBJECT_CERT, CERT_INFO, CERT_NAME_SIMPLE_DISPLAY_TYPE,
    CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED, CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED,
    CERT_QUERY_FORMAT_FLAG_BINARY, CERT_QUERY_OBJECT_FILE, CMSG_SIGNER_INFO,
    CMSG_SIGNER_INFO_PARAM, CertCloseStore, CertFindCertificateInStore, CertFreeCertificateContext,
    CertGetNameStringW, CryptMsgClose, CryptMsgGetParam, CryptQueryObject, HCERTSTORE,
    PKCS_7_ASN_ENCODING, X509_ASN_ENCODING,
};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_GENERIC_READ, FILE_SHARE_READ, FILE_SHARE_WRITE,
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{DISK_PERFORMANCE, IOCTL_DISK_PERFORMANCE};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::Win32::System::Power::{
    CallNtPowerInformation, PROCESSOR_POWER_INFORMATION, ProcessorInformation,
};
use windows::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::System::SystemInformation::{
    FIRMWARE_TABLE_PROVIDER, GetLogicalProcessorInformationEx, GetSystemFirmwareTable,
    GetTickCount64, RelationProcessorCore, SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
};
use windows::Win32::System::Threading::{
    ABOVE_NORMAL_PRIORITY_CLASS, BELOW_NORMAL_PRIORITY_CLASS, GetPriorityClass,
    HIGH_PRIORITY_CLASS, IDLE_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS, OpenProcessToken,
    PROCESS_CREATION_FLAGS, PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SET_INFORMATION, PROCESS_VM_READ, SetPriorityClass,
};
use windows::Win32::System::WindowsProgramming::{
    DRIVE_FIXED, SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_HWNDPREV, GWL_EXSTYLE, GetClassNameW, GetLayeredWindowAttributes, GetWindow,
    GetWindowLongW, GetWindowRect, GetWindowTextLengthW, GetWindowThreadProcessId, IsHungAppWindow,
    IsIconic, IsWindowVisible, LWA_ALPHA, LWA_COLORKEY, WS_EX_APPWINDOW, WS_EX_LAYERED,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TRANSPARENT,
    WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, GUID, HSTRING, PCWSTR, s, w};

use crate::icons::{ComGuard, encode_wide_nul};
use crate::machine::{Adapter, ram};
use crate::procs::{
    EcoStore, ExeMeta, GpuByPid, ICON_BATCH, program_icon, handle_aumid, handle_exe_path, handle_is_critical, handle_is_eco,
    handle_start_time, is_in_windows_dir, kill_process, logical_cpus, nt_image_path, open_proc,
    query_system_processes, read_file_description, windows_dir,
};
use crate::worker::Worker;

const TICK_INTERVAL: Duration = Duration::from_secs(1);

// ---- Kiểm tra cửa sổ bị thu nhỏ hoặc bị che kín hoàn toàn ----

struct GdiRgn(HRGN);
impl Drop for GdiRgn {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: HRGN do `CreateRectRgnIndirect` cấp, chỉ giải phóng một lần.
            unsafe {
                let _ = DeleteObject(self.0.into());
            }
        }
    }
}

/// Trả `true` khi cửa sổ bị ẩn, thu nhỏ hoặc bị các cửa sổ đặc nằm trên che kín hoàn toàn.
pub fn is_minimized_or_occluded(hwnd: HWND) -> bool {
    if hwnd.0.is_null() {
        return true;
    }
    // SAFETY: Chỉ đọc trạng thái hiển thị, vị trí và danh sách Z-order của cửa sổ.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return true;
        }
        let mut target = RECT::default();
        if GetWindowRect(hwnd, &mut target).is_err()
            || target.right <= target.left
            || target.bottom <= target.top
        {
            return true;
        }
        let rem = GdiRgn(CreateRectRgnIndirect(&target));
        if rem.0.is_invalid() {
            return false;
        }
        let mut cur = GetWindow(hwnd, GW_HWNDPREV).unwrap_or_default();
        let mut steps = 0usize;
        while !cur.0.is_null() && steps < 256 {
            steps += 1;
            if IsWindowVisible(cur).as_bool() && !IsIconic(cur).as_bool() {
                let mut cloaked = 0u32;
                let is_cloaked = DwmGetWindowAttribute(
                    cur,
                    DWMWA_CLOAKED,
                    (&raw mut cloaked).cast(),
                    size_of::<u32>() as u32,
                )
                .is_ok()
                    && cloaked != 0;
                if !is_cloaked {
                    let ex = GetWindowLongW(cur, GWL_EXSTYLE) as u32;
                    // Lớp phủ trong suốt (kể cả pill của Pilune) có khung rất rộng mà không che gì.
                    let opaque = if ex & (WS_EX_TRANSPARENT.0 | WS_EX_NOREDIRECTIONBITMAP.0) != 0 {
                        false
                    } else if (ex & WS_EX_LAYERED.0) != 0 {
                        let mut alpha = 255u8;
                        let mut flags = Default::default();
                        GetLayeredWindowAttributes(cur, None, Some(&mut alpha), Some(&mut flags))
                            .is_ok()
                            && (flags.0 & LWA_COLORKEY.0) == 0
                            && ((flags.0 & LWA_ALPHA.0) == 0 || alpha == 255)
                    } else {
                        true
                    };
                    if opaque {
                        let mut r = RECT::default();
                        if GetWindowRect(cur, &mut r).is_ok()
                            && r.right > target.left
                            && r.left < target.right
                            && r.bottom > target.top
                            && r.top < target.bottom
                        {
                            let cover = GdiRgn(CreateRectRgnIndirect(&r));
                            if !cover.0.is_invalid()
                                && CombineRgn(Some(rem.0), Some(rem.0), Some(cover.0), RGN_DIFF)
                                    == NULLREGION
                            {
                                return true;
                            }
                        }
                    }
                }
            }
            cur = GetWindow(cur, GW_HWNDPREV).unwrap_or_default();
        }
    }
    false
}

// ---- Mức ưu tiên (5 mức an toàn, không có Realtime) ----

fn priority_from_win32(raw: u32) -> Option<ProcPriority> {
    match PROCESS_CREATION_FLAGS(raw) {
        IDLE_PRIORITY_CLASS => Some(ProcPriority::Idle),
        BELOW_NORMAL_PRIORITY_CLASS => Some(ProcPriority::BelowNormal),
        NORMAL_PRIORITY_CLASS => Some(ProcPriority::Normal),
        ABOVE_NORMAL_PRIORITY_CLASS => Some(ProcPriority::AboveNormal),
        HIGH_PRIORITY_CLASS => Some(ProcPriority::High),
        _ => None,
    }
}

fn priority_to_win32(p: ProcPriority) -> PROCESS_CREATION_FLAGS {
    match p {
        ProcPriority::Idle => IDLE_PRIORITY_CLASS,
        ProcPriority::BelowNormal => BELOW_NORMAL_PRIORITY_CLASS,
        ProcPriority::Normal => NORMAL_PRIORITY_CLASS,
        ProcPriority::AboveNormal => ABOVE_NORMAL_PRIORITY_CLASS,
        ProcPriority::High => HIGH_PRIORITY_CLASS,
    }
}

/// Đặt mức ưu tiên an toàn cho tiến trình sau khi kiểm tra đúng `(pid, start)` và không trọng yếu.
pub fn set_process_priority(
    pid: u32,
    expected_start: u64,
    priority: ProcPriority,
) -> Result<(), &'static str> {
    if pid <= 4 || pid == std::process::id() || expected_start == 0 {
        return Err(t!("không được đổi ưu tiên cho tiến trình này", "Cannot change priority for this process"));
    }
    let h = open_proc(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_INFORMATION, pid)
        .ok_or(t!("không đủ quyền truy cập tiến trình", "Process access denied"))?;
    let raw = HANDLE(h.as_raw_handle());
    if handle_is_critical(raw) || handle_start_time(raw) != Some(expected_start) {
        return Err(t!("tiến trình đã thay đổi hoặc là tiến trình hệ thống trọng yếu", "Process changed or is critical"));
    }
    // SAFETY: `raw` có quyền `PROCESS_SET_INFORMATION` và chỉ đặt 1 trong 5 mức ưu tiên an toàn.
    unsafe {
        SetPriorityClass(raw, priority_to_win32(priority))
            .map_err(|_| t!("không đổi được mức ưu tiên", "Cannot change priority"))
    }
}

fn handle_is_elevated(h: HANDLE) -> bool {
    let mut tok = HANDLE::default();
    // SAFETY: Mở token chỉ đọc của tiến trình; đóng ngay bằng `OwnedHandle`.
    let Ok(()) = (unsafe { OpenProcessToken(h, TOKEN_QUERY, &mut tok) }) else {
        return false;
    };
    // SAFETY: `tok` vừa được mở thành công từ `OpenProcessToken`, chuyển quyền đóng cho `OwnedHandle`.
    let _guard = unsafe { OwnedHandle::from_raw_handle(tok.0) };
    let mut elev = TOKEN_ELEVATION::default();
    let mut ret = 0u32;
    // SAFETY: `elev` khớp kích thước `TOKEN_ELEVATION`.
    unsafe {
        GetTokenInformation(
            tok,
            TokenElevation,
            Some((&raw mut elev).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret,
        )
        .is_ok()
            && elev.TokenIsElevated != 0
    }
}

// ---- Cửa sổ hiển thị và phát hiện cửa sổ treo trong một lượt EnumWindows ----

struct WindowScan {
    visible: HashSet<u32>,
    hung: HashSet<u32>,
}

unsafe extern "system" fn scan_window_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` trỏ tới `WindowScan` sống suốt lời gọi đồng bộ `EnumWindows`.
    let scan = unsafe { &mut *(lparam.0 as *mut WindowScan) };
    // SAFETY: Chỉ đọc thuộc tính hiển thị và `IsHungAppWindow` của cửa sổ cấp cao.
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
        let target_pid = if class_name == "ApplicationFrameWindow" {
            crate::apps::find_uwp_child(hwnd, pid).map_or(pid, |(_, cpid)| cpid)
        } else {
            pid
        };
        scan.visible.insert(target_pid);
        if IsHungAppWindow(hwnd).as_bool() {
            scan.hung.insert(target_pid);
        }
    }
    BOOL(1)
}

fn scan_windows() -> WindowScan {
    let mut scan = WindowScan { visible: HashSet::new(), hung: HashSet::new() };
    // SAFETY: `scan` nằm trên stack suốt lời gọi `EnumWindows`.
    unsafe {
        let _ = EnumWindows(Some(scan_window_proc), LPARAM((&raw mut scan) as isize));
    }
    scan
}

// ---- Bảng cổng TCP/UDP theo PID và kiểm tra GetPerTcpConnectionEStats ----

pub(super) fn tcp_table<T: Copy>(af: u32, offset: usize) -> Vec<T> {
    let mut size = 0u32;
    // SAFETY: Hỏi kích thước bộ đệm cần cho `GetExtendedTcpTable`.
    if unsafe { GetExtendedTcpTable(None, &mut size, false, af, TCP_TABLE_OWNER_PID_ALL, 0) }
        != ERROR_INSUFFICIENT_BUFFER.0
        || size == 0
    {
        return Vec::new();
    }
    for _ in 0..3 {
        let mut buf = vec![0u32; (size as usize).div_ceil(4) + 16];
        let mut cap = (buf.len() * 4) as u32;
        // SAFETY: `buf` căn 4 byte và đủ `cap` byte.
        let err = unsafe {
            GetExtendedTcpTable(
                Some(buf.as_mut_ptr().cast()),
                &mut cap,
                false,
                af,
                TCP_TABLE_OWNER_PID_ALL,
                0,
            )
        };
        if err == 0 {
            let n = (buf[0] as usize).min((cap as usize).saturating_sub(offset) / size_of::<T>());
            // SAFETY: Đã kiểm tra kích thước `cap` chứa đủ `n` phần tử `T` sau `offset`.
            return unsafe {
                std::slice::from_raw_parts(buf.as_ptr().cast::<u8>().add(offset).cast::<T>(), n)
            }
            .to_vec();
        }
        if err != ERROR_INSUFFICIENT_BUFFER.0 {
            return Vec::new();
        }
        size = cap;
    }
    Vec::new()
}

pub(super) fn udp_table<T: Copy>(af: u32, offset: usize) -> Vec<T> {
    let mut size = 0u32;
    // SAFETY: Hỏi kích thước bộ đệm cần cho `GetExtendedUdpTable`.
    if unsafe { GetExtendedUdpTable(None, &mut size, false, af, UDP_TABLE_OWNER_PID, 0) }
        != ERROR_INSUFFICIENT_BUFFER.0
        || size == 0
    {
        return Vec::new();
    }
    for _ in 0..3 {
        let mut buf = vec![0u32; (size as usize).div_ceil(4) + 16];
        let mut cap = (buf.len() * 4) as u32;
        // SAFETY: `buf` căn 4 byte và đủ `cap` byte.
        let err = unsafe {
            GetExtendedUdpTable(
                Some(buf.as_mut_ptr().cast()),
                &mut cap,
                false,
                af,
                UDP_TABLE_OWNER_PID,
                0,
            )
        };
        if err == 0 {
            let n = (buf[0] as usize).min((cap as usize).saturating_sub(offset) / size_of::<T>());
            // SAFETY: Đã kiểm tra kích thước `cap` chứa đủ `n` phần tử `T` sau `offset`.
            return unsafe {
                std::slice::from_raw_parts(buf.as_ptr().cast::<u8>().add(offset).cast::<T>(), n)
            }
            .to_vec();
        }
        if err != ERROR_INSUFFICIENT_BUFFER.0 {
            return Vec::new();
        }
        size = cap;
    }
    Vec::new()
}

fn read_open_ports(need_estab: bool) -> (HashMap<u32, Vec<ProcPort>>, Vec<MIB_TCPROW_OWNER_PID>) {
    let mut map: HashMap<u32, Vec<ProcPort>> = HashMap::new();
    let tcp4 = tcp_table::<MIB_TCPROW_OWNER_PID>(
        u32::from(AF_INET.0),
        offset_of!(MIB_TCPTABLE_OWNER_PID, table),
    );
    let tcp6 = tcp_table::<MIB_TCP6ROW_OWNER_PID>(
        u32::from(AF_INET6.0),
        offset_of!(MIB_TCP6TABLE_OWNER_PID, table),
    );
    let udp4 = udp_table::<MIB_UDPROW_OWNER_PID>(
        u32::from(AF_INET.0),
        offset_of!(MIB_UDPTABLE_OWNER_PID, table),
    );
    let udp6 = udp_table::<MIB_UDP6ROW_OWNER_PID>(
        u32::from(AF_INET6.0),
        offset_of!(MIB_UDP6TABLE_OWNER_PID, table),
    );

    let listen = MIB_TCP_STATE_LISTEN.0 as u32;
    let mut push = |pid: u32, proto: PortProto, raw_port: u32| {
        let port = u16::from_be(raw_port as u16);
        if pid > 0 && port > 0 {
            let list = map.entry(pid).or_default();
            let entry = ProcPort { proto, port };
            if !list.contains(&entry) {
                list.push(entry);
            }
        }
    };
    for r in &tcp4 {
        if r.dwState == listen {
            push(r.dwOwningPid, PortProto::Tcp, r.dwLocalPort);
        }
    }
    for r in &tcp6 {
        if r.dwState == listen {
            push(r.dwOwningPid, PortProto::Tcp, r.dwLocalPort);
        }
    }
    for r in &udp4 {
        push(r.dwOwningPid, PortProto::Udp, r.dwLocalPort);
    }
    for r in &udp6 {
        push(r.dwOwningPid, PortProto::Udp, r.dwLocalPort);
    }
    for list in map.values_mut() {
        list.sort_unstable();
    }
    (map, if need_estab { tcp4 } else { Vec::new() })
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct TcpConnKey {
    pid: u32,
    laddr: u32,
    lport: u32,
    raddr: u32,
    rport: u32,
}

fn to_mib_row(r: &MIB_TCPROW_OWNER_PID) -> MIB_TCPROW_LH {
    let mut row = MIB_TCPROW_LH::default();
    row.Anonymous.dwState = r.dwState;
    row.dwLocalAddr = r.dwLocalAddr;
    row.dwLocalPort = r.dwLocalPort;
    row.dwRemoteAddr = r.dwRemoteAddr;
    row.dwRemotePort = r.dwRemotePort;
    row
}

/// Kiểm tra quyền gọi `SetPerTcpConnectionEStats` (Windows đòi quyền Quản trị; thiếu quyền trả `Err(ERROR_ACCESS_DENIED)`).
pub fn probe_tcp_estats_support() -> Result<bool, u32> {
    let rows = tcp_table::<MIB_TCPROW_OWNER_PID>(
        u32::from(AF_INET.0),
        offset_of!(MIB_TCPTABLE_OWNER_PID, table),
    );
    let estab = MIB_TCP_STATE_ESTAB.0 as u32;
    let Some(sample) = rows.iter().find(|r| r.dwState == estab) else {
        // Không có kết nối TCP ESTABLISHED nào: thử trên một hàng TCP trống để kiểm tra quyền quản trị của API.
        let mut row = MIB_TCPROW_LH::default();
        row.Anonymous.dwState = estab;
        let rw = TCP_ESTATS_DATA_RW_v0 { EnableCollection: 1 };
        // SAFETY: Truyền đúng kích thước `TCP_ESTATS_DATA_RW_v0`.
        let code = unsafe {
            let bytes = std::slice::from_raw_parts(
                (&raw const rw).cast::<u8>(),
                size_of::<TCP_ESTATS_DATA_RW_v0>(),
            );
            SetPerTcpConnectionEStats(&row, TcpConnectionEstatsData, bytes, 0, 0)
        };
        return if code == ERROR_ACCESS_DENIED.0 {
            Err(code)
        } else {
            Ok(code == 0)
        };
    };
    let row = to_mib_row(sample);
    let rw = TCP_ESTATS_DATA_RW_v0 { EnableCollection: 1 };
    // SAFETY: Truyền đúng kích thước `TCP_ESTATS_DATA_RW_v0` cho kết nối đang sống.
    let code = unsafe {
        let bytes = std::slice::from_raw_parts(
            (&raw const rw).cast::<u8>(),
            size_of::<TCP_ESTATS_DATA_RW_v0>(),
        );
        SetPerTcpConnectionEStats(&row, TcpConnectionEstatsData, bytes, 0, 0)
    };
    if code == 0 {
        Ok(true)
    } else {
        Err(code)
    }
}

struct PerProcNet {
    supported: bool,
    enabled: HashSet<TcpConnKey>,
    prev_bytes: HashMap<TcpConnKey, u64>,
}

impl PerProcNet {
    fn new() -> Self {
        let supported = probe_tcp_estats_support().unwrap_or(false);
        Self { supported, enabled: HashSet::new(), prev_bytes: HashMap::new() }
    }

    fn sample(&mut self, tcp4: &[MIB_TCPROW_OWNER_PID], secs: f64) -> HashMap<u32, u64> {
        let mut out: HashMap<u32, u64> = HashMap::new();
        if !self.supported || secs <= 0.0 {
            return out;
        }
        let estab = MIB_TCP_STATE_ESTAB.0 as u32;
        let mut alive = HashSet::new();
        let rw = TCP_ESTATS_DATA_RW_v0 { EnableCollection: 1 };
        // SAFETY: Lát cắt byte trỏ tới `rw` sống suốt hàm.
        let rw_bytes = unsafe {
            std::slice::from_raw_parts(
                (&raw const rw).cast::<u8>(),
                size_of::<TCP_ESTATS_DATA_RW_v0>(),
            )
        };

        for r in tcp4.iter().filter(|r| r.dwState == estab && r.dwOwningPid > 0) {
            let key = TcpConnKey {
                pid: r.dwOwningPid,
                laddr: r.dwLocalAddr,
                lport: r.dwLocalPort,
                raddr: r.dwRemoteAddr,
                rport: r.dwRemotePort,
            };
            alive.insert(key);
            let row = to_mib_row(r);
            if !self.enabled.contains(&key) {
                // SAFETY: Kích hoạt đếm byte trên kết nối TCP hiện có.
                let code = unsafe {
                    SetPerTcpConnectionEStats(&row, TcpConnectionEstatsData, rw_bytes, 0, 0)
                };
                if code == ERROR_ACCESS_DENIED.0 {
                    self.supported = false;
                    return HashMap::new();
                }
                if code == 0 {
                    self.enabled.insert(key);
                } else {
                    continue;
                }
            }
            let mut rod = TCP_ESTATS_DATA_ROD_v0::default();
            // SAFETY: Bộ đệm đầu ra khớp đúng kích thước `TCP_ESTATS_DATA_ROD_v0`.
            let code = unsafe {
                let rod_bytes = std::slice::from_raw_parts_mut(
                    (&raw mut rod).cast::<u8>(),
                    size_of::<TCP_ESTATS_DATA_ROD_v0>(),
                );
                GetPerTcpConnectionEStats(
                    &row,
                    TcpConnectionEstatsData,
                    None,
                    0,
                    None,
                    0,
                    Some(rod_bytes),
                    0,
                )
            };
            if code == 0 {
                let total = rod.DataBytesIn.saturating_add(rod.DataBytesOut);
                if let Some(old) = self.prev_bytes.insert(key, total)
                    && total > old
                {
                    let rate = ((total - old) as f64 / secs).round() as u64;
                    *out.entry(r.dwOwningPid).or_default() += rate;
                }
            }
        }
        self.enabled.retain(|k| alive.contains(k));
        self.prev_bytes.retain(|k, _| alive.contains(k));
        out
    }
}

// ---- CPU từng nhân + phân biệt nhân mạnh (P) và nhân tiết kiệm (E) + xung nhịp ----

fn read_cpu_name() -> String {
    let mut buf = [0u16; 128];
    let mut bytes = (buf.len() * 2) as u32;
    // SAFETY: Đọc chuỗi tên CPU từ registry HKLM vào bộ đệm cục bộ.
    let ok = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0"),
            w!("ProcessorNameString"),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    } == ERROR_SUCCESS;
    if !ok {
        return "CPU".into();
    }
    let len = (bytes as usize / 2).min(buf.len());
    let end = buf[..len].iter().position(|&c| c == 0).unwrap_or(len);
    String::from_utf16_lossy(&buf[..end]).trim().to_string()
}

/// Đọc lớp hiệu năng (`EfficiencyClass`) của từng luồng CPU để phân biệt P-core và E-core trên chip lai.
fn read_core_kinds(total_logical: usize) -> (Vec<CoreKind>, bool) {
    let mut needed = 0u32;
    // SAFETY: Hỏi kích thước bộ đệm cho `GetLogicalProcessorInformationEx`.
    let _ = unsafe { GetLogicalProcessorInformationEx(RelationProcessorCore, None, &mut needed) };
    if needed == 0 {
        return (vec![CoreKind::Standard; total_logical], false);
    }
    let mut buf = vec![0u8; needed as usize];
    // SAFETY: `buf` đủ `needed` byte.
    let ok = unsafe {
        GetLogicalProcessorInformationEx(
            RelationProcessorCore,
            Some(buf.as_mut_ptr().cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>()),
            &mut needed,
        )
    }
    .is_ok();
    if !ok {
        return (vec![CoreKind::Standard; total_logical], false);
    }

    let mut classes: Vec<Option<u8>> = vec![None; total_logical];
    let mut offset = 0usize;
    let limit = (needed as usize).min(buf.len());
    while offset + size_of::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>() <= limit {
        // SAFETY: Kiểm tra biên rồi đọc header không cần căn lề bằng `read_unaligned`.
        let info = unsafe {
            buf.as_ptr()
                .add(offset)
                .cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>()
                .read_unaligned()
        };
        let sz = info.Size as usize;
        if sz == 0 || offset + sz > limit {
            break;
        }
        if info.Relationship == RelationProcessorCore {
            // SAFETY: Đã kiểm tra `Relationship == RelationProcessorCore`.
            let proc_rel = unsafe { info.Anonymous.Processor };
            let eff = proc_rel.EfficiencyClass;
            let mask = proc_rel.GroupMask[0].Mask;
            let group_base = usize::from(proc_rel.GroupMask[0].Group) * 64;
            for bit in 0..usize::BITS as usize {
                if (mask & (1usize << bit)) != 0 {
                    let idx = group_base + bit;
                    if idx < classes.len() {
                        classes[idx] = Some(eff);
                    }
                }
            }
        }
        offset += sz;
    }

    let min_c = classes.iter().flatten().copied().min();
    let max_c = classes.iter().flatten().copied().max();
    if let (Some(lo), Some(hi)) = (min_c, max_c)
        && hi > lo
    {
        let kinds = classes
            .into_iter()
            .map(|c| match c {
                Some(v) if v == hi => CoreKind::Performance,
                Some(_) => CoreKind::Efficiency,
                None => CoreKind::Standard,
            })
            .collect();
        return (kinds, true);
    }
    (vec![CoreKind::Standard; total_logical], false)
}

fn read_cpu_mhz(count: usize) -> (u32, u32) {
    if count == 0 {
        return (0, 0);
    }
    let mut out = vec![PROCESSOR_POWER_INFORMATION::default(); count];
    // SAFETY: `out` đủ chỗ cho `count` phần tử `PROCESSOR_POWER_INFORMATION`.
    let status = unsafe {
        CallNtPowerInformation(
            ProcessorInformation,
            None,
            0,
            Some(out.as_mut_ptr().cast()),
            (out.len() * size_of::<PROCESSOR_POWER_INFORMATION>()) as u32,
        )
    };
    if status.is_err() {
        return (0, 0);
    }
    let mut cur_sum = 0u64;
    let mut max_val = 0u32;
    let mut cur_n = 0u64;
    for p in &out {
        if p.CurrentMhz > 0 {
            cur_sum += u64::from(p.CurrentMhz);
            cur_n += 1;
        }
        max_val = max_val.max(p.MaxMhz);
    }
    let cur = cur_sum.checked_div(cur_n).map_or(max_val, |v| v as u32);
    (cur, max_val)
}

pub(super) struct CoreSampler {
    kinds: Vec<CoreKind>,
    has_hybrid: bool,
    prev: Vec<(i64, i64, i64)>,
}

impl CoreSampler {
    pub(super) fn new(logical: usize) -> Self {
        let (kinds, has_hybrid) = read_core_kinds(logical);
        Self { kinds, has_hybrid, prev: Vec::new() }
    }

    pub(super) fn sample(&mut self) -> (u8, Vec<CpuCore>) {
        let n = self.kinds.len().max(1);
        let mut buf = vec![SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION::default(); n];
        let mut ret = 0u32;
        // SAFETY: `buf` đủ kích thước cho toàn bộ luồng CPU logic.
        let status = unsafe {
            NtQuerySystemInformation(
                SystemProcessorPerformanceInformation,
                buf.as_mut_ptr().cast(),
                (buf.len() * size_of::<SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION>()) as u32,
                &mut ret,
            )
        };
        if status.is_err() {
            return (0, Vec::new());
        }
        let got = (ret as usize / size_of::<SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION>()).min(buf.len());
        let mut cores = Vec::with_capacity(got);
        let mut total_busy = 0i128;
        let mut total_span = 0i128;

        for (i, item) in buf[..got].iter().enumerate() {
            let cur = (item.IdleTime, item.KernelTime, item.UserTime);
            let usage = if let Some(&(pi, pk, pu)) = self.prev.get(i) {
                // KernelTime đã bao gồm IdleTime theo quy ước của Windows.
                let di = (cur.0 - pi).max(0) as i128;
                let dk = (cur.1 - pk).max(0) as i128;
                let du = (cur.2 - pu).max(0) as i128;
                let span = dk + du;
                let busy = (span - di).max(0);
                total_busy += busy;
                total_span += span;
                if span > 0 {
                    ((100.0 * busy as f64) / span as f64).round().clamp(0.0, 100.0) as u8
                } else {
                    0
                }
            } else {
                0
            };
            let kind = self.kinds.get(i).copied().unwrap_or(CoreKind::Standard);
            cores.push(CpuCore { id: i as u16, usage, kind });
        }
        self.prev = buf[..got].iter().map(|x| (x.IdleTime, x.KernelTime, x.UserTime)).collect();
        let total_pct = if total_span > 0 {
            ((100.0 * total_busy as f64) / total_span as f64).round().clamp(0.0, 100.0) as u8
        } else {
            0
        };
        (total_pct, cores)
    }
}

// ---- RAM: tốc độ và số khe từ SMBIOS (GetSystemFirmwareTable 'RSMB', không cần WMI hay quyền quản trị) ----

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct RamHardware {
    pub speed_mts: u32,
    pub slots_used: u16,
    pub slots_total: u16,
    pub mem_type: String,
}

fn smbios_mem_type(code: u8) -> &'static str {
    match code {
        0x18 => "DDR3",
        0x1A => "DDR4",
        0x1E => "LPDDR4",
        0x22 => "DDR5",
        0x23 => "LPDDR5",
        0x1D => "LPDDR3",
        _ => "",
    }
}

pub(crate) fn parse_smbios_ram(raw: &[u8]) -> RamHardware {
    // Tiêu đề RawSMBIOSData: 8 byte đầu gồm phiên bản và `Length: u32` ở byte 4..8.
    if raw.len() < 8 {
        return RamHardware::default();
    }
    let table_len = u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]) as usize;
    let table = raw.get(8..8 + table_len.min(raw.len() - 8)).unwrap_or(&[]);

    let mut out = RamHardware::default();
    let mut type17_count = 0u16;
    let mut pos = 0usize;
    while pos + 4 <= table.len() {
        let kind = table[pos];
        let len = usize::from(table[pos + 1]);
        if len < 4 || pos + len > table.len() {
            break;
        }
        let body = &table[pos..pos + len];
        if kind == 16 && len >= 15 {
            // Physical Memory Array (Type 16): offset 0x0D là NumberOfMemoryDevices (u16).
            let devs = u16::from_le_bytes([body[0x0D], body[0x0E]]);
            out.slots_total = out.slots_total.saturating_add(devs);
        } else if kind == 17 && len >= 21 {
            type17_count = type17_count.saturating_add(1);
            // Memory Device (Type 17): offset 0x0C là Size (u16, 0 = trống, 0xFFFF = không rõ).
            let sz = u16::from_le_bytes([body[0x0C], body[0x0D]]);
            let ext_sz = if len >= 32 {
                u32::from_le_bytes([body[0x1C], body[0x1D], body[0x1E], body[0x1F]])
            } else {
                0
            };
            let populated = (sz > 0 && sz != 0xFFFF) || ext_sz > 0;
            if populated {
                out.slots_used = out.slots_used.saturating_add(1);
                if out.mem_type.is_empty() && len > 0x12 {
                    let t = smbios_mem_type(body[0x12]);
                    if !t.is_empty() {
                        out.mem_type = t.into();
                    }
                }
                let speed = if len >= 23 {
                    u32::from(u16::from_le_bytes([body[0x15], body[0x16]]))
                } else {
                    0
                };
                let cfg_speed = if len >= 34 {
                    u32::from(u16::from_le_bytes([body[0x20], body[0x21]]))
                } else {
                    0
                };
                let pick = if cfg_speed > 0 && cfg_speed != 0xFFFF {
                    cfg_speed
                } else if speed > 0 && speed != 0xFFFF {
                    speed
                } else {
                    0
                };
                if pick > out.speed_mts {
                    out.speed_mts = pick;
                }
            }
        }
        // Nhảy qua phần chuỗi kết thúc bằng hai byte 0 liên tiếp.
        let mut next = pos + len;
        while next + 1 < table.len() {
            if table[next] == 0 && table[next + 1] == 0 {
                next += 2;
                break;
            }
            next += 1;
        }
        if next <= pos {
            break;
        }
        pos = next;
    }
    if out.slots_total == 0 {
        out.slots_total = type17_count.max(out.slots_used);
    }
    out
}

fn read_ram_hardware() -> RamHardware {
    let sig = FIRMWARE_TABLE_PROVIDER(u32::from_be_bytes(*b"RSMB"));
    // SAFETY: Hỏi kích thước bảng SMBIOS trước rồi cấp phát đúng cỡ.
    let size = unsafe { GetSystemFirmwareTable(sig, 0, None) };
    if size == 0 || size > 4 * 1024 * 1024 {
        return RamHardware::default();
    }
    let mut buf = vec![0u8; size as usize];
    // SAFETY: `buf` đủ `size` byte.
    let got = unsafe { GetSystemFirmwareTable(sig, 0, Some(&mut buf)) };
    if got == 0 {
        return RamHardware::default();
    }
    buf.truncate(got as usize);
    parse_smbios_ram(&buf)
}

fn read_perf_info() -> Option<PERFORMANCE_INFORMATION> {
    let mut pi = PERFORMANCE_INFORMATION {
        cb: size_of::<PERFORMANCE_INFORMATION>() as u32,
        ..Default::default()
    };
    // SAFETY: Đã đặt `cb` khớp kích thước `PERFORMANCE_INFORMATION`.
    unsafe { GetPerformanceInfo(&mut pi, pi.cb).ok()? };
    Some(pi)
}

// ---- Ổ đĩa: tốc độ đọc/ghi, bận %, độ trễ trung bình (ms), dung lượng trống ----

struct FileHandle(HANDLE);
impl Drop for FileHandle {
    fn drop(&mut self) {
        // SAFETY: Handle mở từ `CreateFileW`, chỉ đóng một lần.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

#[derive(Clone)]
struct DiskSampleRaw {
    id: u32,
    letters: Vec<String>,
    free: u64,
    total: u64,
    read_bytes: i64,
    write_bytes: i64,
    read_time: i64,
    write_time: i64,
    read_count: u32,
    write_count: u32,
    idle_time: i64,
    query_time: i64,
}

pub(super) struct DiskSampler {
    prev: HashMap<u32, (Instant, DiskSampleRaw)>,
    space_cache: HashMap<String, (u64, u64)>,
    tick: u32,
}

impl DiskSampler {
    pub(super) fn new() -> Self {
        Self { prev: HashMap::new(), space_cache: HashMap::new(), tick: 0 }
    }

    pub(super) fn sample(&mut self, now: Instant) -> Vec<DiskPerf> {
        let refresh_space = self.tick.is_multiple_of(10);
        self.tick = self.tick.wrapping_add(1);

        // SAFETY: Trả mặt nạ bit 26 ký tự ổ đĩa.
        let mask = unsafe { GetLogicalDrives() };
        let mut by_dev: HashMap<u32, DiskSampleRaw> = HashMap::new();

        for i in 0..26u8 {
            if (mask & (1 << i)) == 0 {
                continue;
            }
            let letter = format!("{}:", (b'A' + i) as char);
            let root = HSTRING::from(format!("{letter}\\"));
            // SAFETY: `root` là chuỗi UTF-16 kết thúc NUL.
            if unsafe { GetDriveTypeW(&root) } != DRIVE_FIXED {
                continue;
            }
            if refresh_space || !self.space_cache.contains_key(&letter) {
                let (mut free, mut total) = (0u64, 0u64);
                // SAFETY: Con trỏ đầu ra hợp lệ.
                if unsafe { GetDiskFreeSpaceExW(&root, Some(&mut free), Some(&mut total), None) }
                    .is_ok()
                {
                    self.space_cache.insert(letter.clone(), (free, total));
                }
            }
            let (free, total) = self.space_cache.get(&letter).copied().unwrap_or((0, 0));

            let device = HSTRING::from(format!(r"\\.\{letter}"));
            // SAFETY: Mở thiết bị với `dwDesiredAccess = 0` để gọi `IOCTL_DISK_PERFORMANCE` không cần quyền quản trị.
            let Ok(h) = (unsafe {
                CreateFileW(
                    &device,
                    0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    None,
                    OPEN_EXISTING,
                    FILE_FLAGS_AND_ATTRIBUTES(0),
                    None,
                )
            }) else {
                continue;
            };
            let h = FileHandle(h);
            let mut perf = DISK_PERFORMANCE::default();
            let mut returned = 0u32;
            // SAFETY: Bộ đệm khớp kích thước `DISK_PERFORMANCE`.
            let ok = unsafe {
                DeviceIoControl(
                    h.0,
                    IOCTL_DISK_PERFORMANCE,
                    None,
                    0,
                    Some((&raw mut perf).cast()),
                    size_of::<DISK_PERFORMANCE>() as u32,
                    Some(&mut returned),
                    None,
                )
            }
            .is_ok();
            if !ok || (returned as usize) < size_of::<DISK_PERFORMANCE>() {
                continue;
            }

            let entry = by_dev.entry(perf.StorageDeviceNumber).or_insert_with(|| DiskSampleRaw {
                id: perf.StorageDeviceNumber,
                letters: Vec::new(),
                free: 0,
                total: 0,
                read_bytes: perf.BytesRead,
                write_bytes: perf.BytesWritten,
                read_time: perf.ReadTime,
                write_time: perf.WriteTime,
                read_count: perf.ReadCount,
                write_count: perf.WriteCount,
                idle_time: perf.IdleTime,
                query_time: perf.QueryTime,
            });
            entry.letters.push(letter);
            entry.free = entry.free.saturating_add(free);
            entry.total = entry.total.saturating_add(total);
        }

        let mut list: Vec<DiskSampleRaw> = by_dev.into_values().collect();
        list.sort_by_key(|d| d.id);

        let mut out = Vec::with_capacity(list.len());
        let mut next_prev = HashMap::with_capacity(list.len());
        for cur in list {
            let (mut read_bps, mut write_bps, mut busy, mut latency_ms) = (0u64, 0u64, 0.0f32, 0.0f32);
            if let Some((t_old, old)) = self.prev.get(&cur.id) {
                let secs = now.saturating_duration_since(*t_old).as_secs_f64();
                if secs > 0.0 {
                    let dr = (cur.read_bytes - old.read_bytes).max(0) as u64;
                    let dw = (cur.write_bytes - old.write_bytes).max(0) as u64;
                    read_bps = (dr as f64 / secs).round() as u64;
                    write_bps = (dw as f64 / secs).round() as u64;
                    let dq = cur.query_time.saturating_sub(old.query_time);
                    if dq > 0 {
                        let di = cur.idle_time.saturating_sub(old.idle_time).clamp(0, dq);
                        busy = ((1.0 - di as f64 / dq as f64) * 100.0).clamp(0.0, 100.0) as f32;
                    }
                    let d_ops = cur.read_count.wrapping_sub(old.read_count) as u64
                        + cur.write_count.wrapping_sub(old.write_count) as u64;
                    let d_time = (cur.read_time - old.read_time).max(0) as u64
                        + (cur.write_time - old.write_time).max(0) as u64;
                    if d_ops > 0 {
                        // `ReadTime` và `WriteTime` có đơn vị 100 ns -> chia 10.000 ra ms.
                        latency_ms = ((d_time as f64 / d_ops as f64) / 10_000.0) as f32;
                    }
                }
            }
            let name = tf!("Ổ đĩa {} ({})", "Disk {} ({})", cur.id, cur.letters.join(" "));
            out.push(DiskPerf {
                id: cur.id,
                name,
                letters: cur.letters.clone(),
                read_bps,
                write_bps,
                busy,
                latency_ms,
                free: cur.free,
                total: cur.total,
            });
            next_prev.insert(cur.id, (now, cur));
        }
        self.prev = next_prev;
        out
    }
}

// ---- Từng card mạng đang hoạt động ----

#[derive(Clone)]
struct NetAdapterStatic {
    luid: u64,
    name: String,
    desc: String,
    ipv4: String,
    gateway: String,
    dns: Vec<String>,
}

fn ipv4_of(sa: &SOCKET_ADDRESS) -> Option<Ipv4Addr> {
    if sa.lpSockaddr.is_null() || (sa.iSockaddrLength as usize) < size_of::<SOCKADDR_IN>() {
        return None;
    }
    // SAFETY: Đã kiểm tra khác null và đủ kích thước `SOCKADDR_IN`.
    unsafe {
        if (*sa.lpSockaddr).sa_family != AF_INET {
            return None;
        }
        let sin = &*(sa.lpSockaddr.cast::<SOCKADDR_IN>());
        let addr = Ipv4Addr::from(sin.sin_addr.S_un.S_addr.to_ne_bytes());
        (!addr.is_unspecified() && !addr.is_loopback() && !addr.is_link_local()).then_some(addr)
    }
}

fn enumerate_active_nets() -> Vec<NetAdapterStatic> {
    let flags = GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST;
    let mut size = 16_384u32;
    let mut buf = vec![0u8; size as usize];
    for _ in 0..3 {
        // SAFETY: Truyền bộ đệm đủ `size` byte cho `GetAdaptersAddresses`.
        let rc = unsafe {
            GetAdaptersAddresses(
                AF_INET.0 as u32,
                flags,
                None,
                Some(buf.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>()),
                &mut size,
            )
        };
        if rc == ERROR_SUCCESS.0 {
            break;
        }
        if rc == ERROR_BUFFER_OVERFLOW.0 {
            buf.resize(size as usize, 0);
            continue;
        }
        return Vec::new();
    }

    let mut out = Vec::new();
    let mut ptr = buf.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
    while !ptr.is_null() {
        // SAFETY: Con trỏ nằm trong `buf`.
        let a = unsafe { &*ptr };
        ptr = a.Next;
        if a.OperStatus != IfOperStatusUp {
            continue;
        }
        let mut ip = String::new();
        let mut u = a.FirstUnicastAddress;
        while !u.is_null() {
            // SAFETY: Nút nằm trong `buf`.
            let node = unsafe { &*u };
            if let Some(addr) = ipv4_of(&node.Address) {
                ip = addr.to_string();
                break;
            }
            u = node.Next;
        }
        if ip.is_empty() {
            continue;
        }
        let mut gateway = String::new();
        let mut g = a.FirstGatewayAddress;
        while !g.is_null() {
            // SAFETY: Nút nằm trong `buf`.
            let node = unsafe { &*g };
            if let Some(addr) = ipv4_of(&node.Address) {
                gateway = addr.to_string();
                break;
            }
            g = node.Next;
        }
        let mut dns = Vec::new();
        let mut d = a.FirstDnsServerAddress;
        while !d.is_null() && dns.len() < 2 {
            // SAFETY: Nút nằm trong `buf`.
            let node = unsafe { &*d };
            if let Some(addr) = ipv4_of(&node.Address) {
                let s = addr.to_string();
                if !dns.contains(&s) {
                    dns.push(s);
                }
            }
            d = node.Next;
        }
        // SAFETY: Chuỗi UTF-16 kết thúc NUL nằm trong `buf`.
        let name = unsafe { a.FriendlyName.to_string().unwrap_or_default() };
        // SAFETY: Chuỗi UTF-16 kết thúc NUL nằm trong `buf`.
        let desc = unsafe { a.Description.to_string().unwrap_or_default() };
        // SAFETY: `Value` là toàn bộ 64 bit của union `NET_LUID_LH`.
        let luid = unsafe { a.Luid.Value };
        out.push(NetAdapterStatic { luid, name, desc, ipv4: ip, gateway, dns });
    }
    out
}

struct NetSampler {
    adapters: Vec<NetAdapterStatic>,
    prev: HashMap<u64, (Instant, u64, u64)>,
    tick: u32,
}

impl NetSampler {
    fn new() -> Self {
        Self { adapters: Vec::new(), prev: HashMap::new(), tick: 0 }
    }

    fn sample(&mut self, now: Instant) -> Vec<NetPerf> {
        if self.tick.is_multiple_of(15) || self.adapters.is_empty() {
            self.adapters = enumerate_active_nets();
        }
        self.tick = self.tick.wrapping_add(1);

        let mut out = Vec::with_capacity(self.adapters.len());
        let mut next_prev = HashMap::with_capacity(self.adapters.len());
        for a in &self.adapters {
            let mut row = MIB_IF_ROW2 {
                InterfaceLuid: NET_LUID_LH { Value: a.luid },
                ..Default::default()
            };
            // SAFETY: `row` hợp lệ trên stack.
            if unsafe { GetIfEntry2(&mut row) } != ERROR_SUCCESS || row.OperStatus != IfOperStatusUp {
                continue;
            }
            let (mut recv_bps, mut sent_bps) = (0u64, 0u64);
            if let Some(&(t_old, rx_old, tx_old)) = self.prev.get(&a.luid) {
                let secs = now.saturating_duration_since(t_old).as_secs_f64();
                if secs > 0.0 {
                    recv_bps = ((row.InOctets.saturating_sub(rx_old)) as f64 / secs).round() as u64;
                    sent_bps = ((row.OutOctets.saturating_sub(tx_old)) as f64 / secs).round() as u64;
                }
            }
            next_prev.insert(a.luid, (now, row.InOctets, row.OutOctets));
            out.push(NetPerf {
                luid: a.luid,
                name: a.name.clone(),
                desc: a.desc.clone(),
                recv_bps,
                sent_bps,
                rx_total: row.InOctets,
                tx_total: row.OutOctets,
                link_bps: row.ReceiveLinkSpeed.max(row.TransmitLinkSpeed),
                ipv4: a.ipv4.clone(),
                gateway: a.gateway.clone(),
                dns: a.dns.clone(),
            });
        }
        self.prev = next_prev;
        out
    }
}

// ---- Chữ ký số Authenticode và dòng lệnh (đọc lười trên luồng nền khi chọn) ----

fn extract_pkcs7_signer(path: &str, embedded: bool) -> Option<String> {
    let wide = encode_wide_nul(path);
    let mut store = HCERTSTORE::default();
    let mut msg: *mut c_void = std::ptr::null_mut();
    let content_flag = if embedded {
        CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED
    } else {
        CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED
    };
    // SAFETY: Đọc chữ ký PKCS#7 chỉ đọc từ file PE hoặc file `.cat`.
    let ok = unsafe {
        CryptQueryObject(
            CERT_QUERY_OBJECT_FILE,
            wide.as_ptr().cast(),
            content_flag,
            CERT_QUERY_FORMAT_FLAG_BINARY,
            0,
            None,
            None,
            None,
            Some(&mut store),
            Some(&mut msg),
            None,
        )
        .is_ok()
    };
    if !ok || store.is_invalid() || msg.is_null() {
        return None;
    }

    struct Cleanup(HCERTSTORE, *mut c_void);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            // SAFETY: Đóng store và msg do `CryptQueryObject` cấp.
            unsafe {
                let _ = CertCloseStore(Some(self.0), 0);
                let _ = CryptMsgClose(Some(self.1));
            }
        }
    }
    let _guard = Cleanup(store, msg);

    let mut needed = 0u32;
    // SAFETY: Hỏi kích thước `CMSG_SIGNER_INFO`.
    if unsafe { CryptMsgGetParam(msg, CMSG_SIGNER_INFO_PARAM, 0, None, &mut needed) }.is_err()
        || needed < size_of::<CMSG_SIGNER_INFO>() as u32
    {
        return None;
    }
    let mut buf = vec![0u8; needed as usize];
    // SAFETY: `buf` đủ `needed` byte.
    if unsafe {
        CryptMsgGetParam(
            msg,
            CMSG_SIGNER_INFO_PARAM,
            0,
            Some(buf.as_mut_ptr().cast()),
            &mut needed,
        )
    }
    .is_err()
    {
        return None;
    }
    // SAFETY: `buf` chứa `CMSG_SIGNER_INFO` hợp lệ vừa ghi bởi `CryptMsgGetParam`.
    let signer = unsafe { &*(buf.as_ptr().cast::<CMSG_SIGNER_INFO>()) };
    let cert_info = CERT_INFO {
        Issuer: signer.Issuer,
        SerialNumber: signer.SerialNumber,
        ..Default::default()
    };
    // SAFETY: Tra chứng thư người ký trong `store` vừa mở.
    let cert = unsafe {
        CertFindCertificateInStore(
            store,
            X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
            0,
            CERT_FIND_SUBJECT_CERT,
            Some((&raw const cert_info).cast()),
            None,
        )
    };
    if cert.is_null() {
        return None;
    }
    let mut name_buf = [0u16; 256];
    // SAFETY: Đọc tên hiển thị đơn giản của người ký rồi giải phóng context chứng thư.
    let len = unsafe {
        let n = CertGetNameStringW(
            cert,
            CERT_NAME_SIMPLE_DISPLAY_TYPE,
            0,
            None,
            Some(&mut name_buf),
        );
        let _ = CertFreeCertificateContext(Some(cert));
        n
    };
    if len <= 1 {
        return None;
    }
    let end = (len as usize - 1).min(name_buf.len());
    let name = String::from_utf16_lossy(&name_buf[..end]).trim().to_string();
    (!name.is_empty()).then_some(name)
}

/// Kiểm tra chữ ký số cục bộ (`WinVerifyTrust` không truy cập mạng, có dự phòng catalog cho file Windows).
pub fn read_file_signature(path: &str) -> SigInfo {
    if path.is_empty() || !std::path::Path::new(path).is_file() {
        return SigInfo::Unknown;
    }
    // 1. Thử chữ ký nhúng trực tiếp trong PE trước.
    if let Some(signer) = extract_pkcs7_signer(path, true) {
        return if verify_trust_local(path, None) {
            SigInfo::Signed(signer)
        } else {
            SigInfo::Unsigned
        };
    }
    // 2. Nhiều file gốc của Windows được ký qua danh mục (.cat): tra catalog cục bộ bằng wintrust.dll.
    if let Some(cat_path) = find_catalog_for_file(path)
        && let Some(signer) = extract_pkcs7_signer(&cat_path, false)
    {
        return if verify_trust_local(path, Some(&cat_path)) {
            SigInfo::Signed(signer)
        } else {
            SigInfo::Unsigned
        };
    }
    SigInfo::Unsigned
}

#[cfg(test)]
thread_local! { static DLL_REFS: std::cell::Cell<i32> = const { std::cell::Cell::new(0) }; }

/// `wintrust.dll` chỉ nằm trong bộ nhớ khi đang xem chữ ký.
struct WinTrust(windows::Win32::Foundation::HMODULE);
impl WinTrust {
    fn load() -> Option<Self> {
        // SAFETY: Chỉ nạp đúng thư viện của Windows từ System32.
        let dll = unsafe { LoadLibraryExW(w!("wintrust.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }.ok()?;
        #[cfg(test)]
        DLL_REFS.set(DLL_REFS.get() + 1);
        Some(Self(dll))
    }
}
impl Drop for WinTrust {
    fn drop(&mut self) {
        // SAFETY: Trả đúng một tham chiếu đã nạp, mọi hàm lấy từ thư viện đã gọi xong.
        let _ = unsafe { windows::Win32::Foundation::FreeLibrary(self.0) };
        #[cfg(test)]
        DLL_REFS.set(DLL_REFS.get() - 1);
    }
}

fn find_catalog_for_file(path: &str) -> Option<String> {
    type Acquire2 = unsafe extern "system" fn(*mut isize, *const GUID, PCWSTR, *const c_void, u32) -> BOOL;
    type Release = unsafe extern "system" fn(isize, u32) -> BOOL;
    type CalcHash2 = unsafe extern "system" fn(isize, HANDLE, *mut u32, *mut u8, u32) -> BOOL;
    type EnumCat = unsafe extern "system" fn(isize, *const u8, u32, u32, *mut isize) -> isize;
    type ReleaseCat = unsafe extern "system" fn(isize, isize, u32) -> BOOL;
    type CatInfoFn = unsafe extern "system" fn(isize, *mut CatalogInfo, u32) -> BOOL;

    #[repr(C)]
    struct CatalogInfo {
        cb_struct: u32,
        wsz_catalog_file: [u16; 260],
    }

    let wide = encode_wide_nul(path);
    // SAFETY: Mở file chỉ đọc để tính băm SHA-256 cho Windows Catalog.
    let Ok(file) = (unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            FILE_GENERIC_READ.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
    }) else {
        return None;
    };
    let file = FileHandle(file);

    let dll = WinTrust::load()?;
    // SAFETY: Các hàm đúng chữ ký của `wintrust.dll`, thư viện còn nạp tới hết hàm này.
    unsafe {
        macro_rules! sym {
            ($name:literal, $ty:ty) => {
                std::mem::transmute::<unsafe extern "system" fn() -> isize, $ty>(GetProcAddress(
                    dll.0,
                    s!($name),
                )?)
            };
        }
        let acquire = sym!("CryptCATAdminAcquireContext2", Acquire2);
        let release = sym!("CryptCATAdminReleaseContext", Release);
        let calc_hash = sym!("CryptCATAdminCalcHashFromFileHandle2", CalcHash2);
        let enum_cat = sym!("CryptCATAdminEnumCatalogFromHash", EnumCat);
        let release_cat = sym!("CryptCATAdminReleaseCatalogContext", ReleaseCat);
        let cat_info = sym!("CryptCATCatalogInfoFromContext", CatInfoFn);

        let mut admin = 0isize;
        if !acquire(&mut admin, std::ptr::null(), w!("SHA256"), std::ptr::null(), 0).as_bool() {
            return None;
        }
        let mut hash_len = 0u32;
        let _ = calc_hash(admin, file.0, &mut hash_len, std::ptr::null_mut(), 0);
        if hash_len == 0 || hash_len > 128 {
            let _ = release(admin, 0);
            return None;
        }
        let mut hash = vec![0u8; hash_len as usize];
        if !calc_hash(admin, file.0, &mut hash_len, hash.as_mut_ptr(), 0).as_bool() {
            let _ = release(admin, 0);
            return None;
        }
        let cat_ctx = enum_cat(admin, hash.as_ptr(), hash_len, 0, std::ptr::null_mut());
        let found = if cat_ctx != 0 {
            let mut info = CatalogInfo {
                cb_struct: size_of::<CatalogInfo>() as u32,
                wsz_catalog_file: [0u16; 260],
            };
            let ok = cat_info(cat_ctx, &mut info, 0).as_bool();
            let _ = release_cat(admin, cat_ctx, 0);
            if ok {
                let end = info
                    .wsz_catalog_file
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(info.wsz_catalog_file.len());
                Some(String::from_utf16_lossy(&info.wsz_catalog_file[..end]))
            } else {
                None
            }
        } else {
            None
        };
        let _ = release(admin, 0);
        found
    }
}

fn verify_trust_local(file_path: &str, cat_path: Option<&str>) -> bool {
    // Kiểm tra chữ ký số cục bộ không kết nối mạng (`WTD_REVOCATION_CHECK_NONE | WTD_CACHE_ONLY_URL_RETRIEVAL`).
    type WinVerifyTrustFn = unsafe extern "system" fn(HWND, *mut GUID, *mut c_void) -> i32;
    const WTD_UI_NONE: u32 = 2;
    const WTD_REVOKE_NONE: u32 = 0;
    const WTD_CHOICE_FILE: u32 = 1;
    const WTD_STATEACTION_VERIFY: u32 = 1;
    const WTD_STATEACTION_CLOSE: u32 = 2;
    const WTD_PROV_FLAGS: u32 = 0x0000_0010 | 0x0000_1000; // WTD_REVOCATION_CHECK_NONE | WTD_CACHE_ONLY_URL_RETRIEVAL

    #[repr(C)]
    struct WinTrustFileInfo {
        cb_struct: u32,
        pcwsz_file_path: PCWSTR,
        h_file: HANDLE,
        pg_known_subject: *const GUID,
    }
    #[repr(C)]
    struct WinTrustData {
        cb_struct: u32,
        p_policy_callback_data: *mut c_void,
        p_sip_client_data: *mut c_void,
        dw_ui_choice: u32,
        fdw_revocation_checks: u32,
        dw_union_choice: u32,
        p_info: *mut c_void,
        dw_state_action: u32,
        h_wvt_state_data: HANDLE,
        pwsz_url_reference: PCWSTR,
        dw_prov_flags: u32,
        dw_ui_context: u32,
        p_signature_settings: *mut c_void,
    }

    let mut action_guid = GUID::from_u128(0x00aa_c56b_cd44_11d0_8cc2_00c0_4fc2_95ee);
    let file_w = encode_wide_nul(file_path);
    let cat_w = cat_path.map(encode_wide_nul);

    let Some(dll) = WinTrust::load() else { return false };
    // SAFETY: Gọi `WinVerifyTrust` cục bộ với con trỏ struct sống suốt lời gọi rồi đóng state data ngay.
    unsafe {
        let Some(addr) = GetProcAddress(dll.0, s!("WinVerifyTrust")) else {
            return false;
        };
        let verify: WinVerifyTrustFn = std::mem::transmute(addr);

        let mut file_info = WinTrustFileInfo {
            cb_struct: size_of::<WinTrustFileInfo>() as u32,
            pcwsz_file_path: PCWSTR(file_w.as_ptr()),
            h_file: HANDLE::default(),
            pg_known_subject: std::ptr::null(),
        };
        let (choice, ptr): (u32, *mut c_void) = if let Some(ref cat_buf) = cat_w {
            // Với file ký qua catalog, kiểm tra chữ ký số của chính file `.cat` cục bộ.
            file_info.pcwsz_file_path = PCWSTR(cat_buf.as_ptr());
            (WTD_CHOICE_FILE, (&raw mut file_info).cast())
        } else {
            (WTD_CHOICE_FILE, (&raw mut file_info).cast())
        };
        let mut data = WinTrustData {
            cb_struct: size_of::<WinTrustData>() as u32,
            p_policy_callback_data: std::ptr::null_mut(),
            p_sip_client_data: std::ptr::null_mut(),
            dw_ui_choice: WTD_UI_NONE,
            fdw_revocation_checks: WTD_REVOKE_NONE,
            dw_union_choice: choice,
            p_info: ptr,
            dw_state_action: WTD_STATEACTION_VERIFY,
            h_wvt_state_data: HANDLE::default(),
            pwsz_url_reference: PCWSTR::null(),
            dw_prov_flags: WTD_PROV_FLAGS,
            dw_ui_context: 0,
            p_signature_settings: std::ptr::null_mut(),
        };
        let rc = verify(HWND::default(), &mut action_guid, (&raw mut data).cast());
        data.dw_state_action = WTD_STATEACTION_CLOSE;
        let _ = verify(HWND::default(), &mut action_guid, (&raw mut data).cast());
        rc == 0
    }
}

pub fn read_cmdline(pid: u32, expected_start: u64) -> Option<String> {
    if pid <= 4 || expected_start == 0 {
        return None;
    }
    let h = open_proc(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, pid)?;
    let raw = HANDLE(h.as_raw_handle());
    if handle_start_time(raw) != Some(expected_start) {
        return None;
    }
    let (cmd, _) = crate::dev::read_peb(raw, true)?;
    (!cmd.is_empty()).then_some(cmd)
}

// ---- Nguồn theo dõi 1 giây/lần trên một luồng duy nhất ----

struct WatchCtrl {
    mode: WatchMode,
    generation: u64,
    sig_cache: HashMap<String, SigInfo>,
    refresh_now: bool,
    dirty_meta: HashSet<(u32, u64)>,
    /// Luồng đọc còn sống. Luồng tự hạ cờ trong cùng lần giữ khoá mà nó thấy `Off`, nên không bao giờ có hai luồng.
    running: bool,
}

pub struct TaskMgr {
    worker: Worker,
    emit: Emit,
    eco: Arc<EcoStore>,
    ctrl: Arc<(Mutex<WatchCtrl>, Condvar)>,
    history: history::HistoryRecorder,
}

impl TaskMgr {
    pub fn start(worker: &Worker, local_dir: PathBuf, history_enabled: bool, emit: Emit) -> Self {
        let hist_path = local_dir.join(history::HISTORY_FILE_NAME);
        let history = history::HistoryRecorder::start(worker, hist_path, history_enabled, emit.clone());
        Self {
            worker: worker.clone(),
            emit,
            eco: Arc::new(EcoStore::default()),
            ctrl: Arc::new((
                Mutex::new(WatchCtrl {
                    mode: WatchMode::Off,
                    generation: 0,
                    sig_cache: HashMap::new(),
                    refresh_now: false,
                    dirty_meta: HashSet::new(),
                    running: false,
                }),
                Condvar::new(),
            )),
            history,
        }
    }

    pub fn set_history_enabled(&self, enabled: bool) {
        self.history.set_enabled(enabled);
    }

    pub fn watch_history(&self, on: bool) {
        self.history.watch(on);
    }

    pub fn load_history(&self) {
        let hist = self.history.clone();
        let emit = self.emit.clone();
        self.worker.run(move || {
            let _ = program_icon();
            emit(Event::TaskMgr(Data::History(Box::new(hist.snapshot()))));
        });
    }

    pub fn clear_history(&self) {
        let hist = self.history.clone();
        let emit = self.emit.clone();
        self.worker.run(move || {
            hist.clear();
            emit(Event::TaskMgr(Data::History(Box::new(
                pilune_core::taskmgr::history::HistoryStore::new(),
            ))));
            emit(Event::Say(t!("Đã xoá lịch sử tác vụ", "Task history cleared").into()));
        });
    }

    pub fn on_suspend(&self) {
        self.history.on_suspend();
    }

    pub fn on_resume(&self) {
        self.history.on_resume();
    }

    pub fn resolve_host(&self, ip: String) {
        let emit = self.emit.clone();
        self.worker.run(move || {
            let host = net::resolve_host(&ip);
            emit(Event::TaskMgr(Data::HostResolved { ip, host }));
        });
    }

    pub fn load_startup(&self) {
        let emit = self.emit.clone();
        self.worker.slow(move || {
            let _com = ComGuard::init();
            let mut list = startup::list_all();
            for item in &mut list {
                if item.icon.is_none() {
                    item.icon = program_icon();
                }
            }
            emit(Event::TaskMgr(Data::Startup(list)));
        });
    }

    pub fn delete_startup(&self, ids: Vec<String>) {
        let emit = self.emit.clone();
        crate::worker::aside(move || {
            let failed = startup::delete_items(&ids);
            emit(Event::TaskMgr(Data::StartupDeleted { ids, failed }));
            if failed > 0 {
                emit(Event::Say(pilune_core::tf!(
                    "Chưa xoá được {failed} mục khởi động. Kiểm tra lại file và quyền truy cập.",
                    "Could not remove {failed} startup item(s). Check files and permissions."
                )));
            }
        });
    }

    pub fn toggle_startup(&self, id: String, enable: bool) {
        let emit = self.emit.clone();
        crate::worker::aside(move || match startup::toggle_item(&id, enable) {
            Ok(()) => {
                emit(Event::TaskMgr(Data::StartupToggled { id, enabled: enable, ok: true }));
            }
            Err(msg) => {
                emit(Event::TaskMgr(Data::StartupToggled { id, enabled: !enable, ok: false }));
                emit(Event::Say(msg));
            }
        });
    }

    pub fn watch(&self, mode: WatchMode) {
        let mut st = self.ctrl.0.lock().unwrap();
        if st.mode == mode {
            return;
        }
        st.mode = mode;
        match mode {
            WatchMode::Off => {
                // Không chờ luồng: lần đọc đầu còn lấy icon của mấy trăm app, chờ là đứng giao diện.
                self.ctrl.1.notify_all();
                st.dirty_meta.clear();
                st.generation = st.generation.wrapping_add(1);
                st.sig_cache = HashMap::new();
            }
            WatchMode::Paused => {
                self.ctrl.1.notify_all();
            }
            WatchMode::Active { .. } => {
                st.refresh_now = true;
                if !st.running {
                    let ctrl = self.ctrl.clone();
                    let emit = self.emit.clone();
                    let eco = self.eco.clone();
                    st.running = thread::Builder::new()
                        .name("task-manager".into())
                        .spawn(move || run_watch(ctrl, emit, eco))
                        .is_ok();
                } else {
                    self.ctrl.1.notify_all();
                }
            }
        }
    }

    pub fn inspect(&self, seq: u32, pid: u32, start: u64, path: String) {
        let emit = self.emit.clone();
        let ctrl = self.ctrl.clone();
        let generation = ctrl.0.lock().unwrap().generation;
        self.worker.run(move || {
            // Cửa sổ đã đóng thì thôi, kể cả khi một cửa sổ mới vừa mở lại.
            let valid = |s: &WatchCtrl| s.generation == generation && s.mode != WatchMode::Off;
            let low = path.to_ascii_lowercase();
            let hit = {
                let state = ctrl.0.lock().unwrap();
                if !valid(&state) { return; }
                state.sig_cache.get(&low).cloned()
            };
            let cmdline = read_cmdline(pid, start);
            let signature = hit.unwrap_or_else(|| {
                let sig = read_file_signature(&path);
                // Cùng khoá với watch, không giữ khoá trong lúc Windows tra chữ ký.
                let mut state = ctrl.0.lock().unwrap();
                if valid(&state) && !low.is_empty() {
                    if state.sig_cache.len() >= 64 { state.sig_cache.clear(); }
                    state.sig_cache.insert(low, sig.clone());
                }
                sig
            });
            if !valid(&ctrl.0.lock().unwrap()) { return; }
            emit(Event::TaskMgr(Data::Inspected {
                seq,
                info: ProcInspect { key: ProcKey { pid, start }, cmdline, signature },
            }));
        });
    }

    pub fn copy_cmdline(&self, pid: u32, start: u64) {
        let emit = self.emit.clone();
        self.worker.run(move || {
            let cmdline = read_cmdline(pid, start);
            emit(Event::TaskMgr(Data::CmdlineCopied { key: ProcKey { pid, start }, cmdline }));
        });
    }

    pub fn kill(&self, targets: Vec<ProcKey>) {
        let emit = self.emit.clone();
        let ctrl = self.ctrl.clone();
        crate::worker::aside(move || {
            let mut failed = 0usize;
            for key in targets {
                if !kill_process(key.pid, key.start) {
                    failed += 1;
                }
            }
            wake_watch(&ctrl, None);
            if failed > 0 {
                emit(Event::Say(if failed == 1 {
                    t!("Không kết thúc được tiến trình", "Could not end process").into()
                } else {
                    tf!("Không kết thúc được {failed} tiến trình", "Could not end {failed} processes")
                }));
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
                wake_watch(&ctrl, Some((pid, start)));
            }
        });
    }

    pub fn priority(&self, pid: u32, start: u64, priority: ProcPriority) {
        let emit = self.emit.clone();
        let ctrl = self.ctrl.clone();
        self.worker.run(move || {
            if let Err(msg) = set_process_priority(pid, start, priority) {
                emit(Event::Say(msg.into()));
            } else {
                wake_watch(&ctrl, Some((pid, start)));
            }
        });
    }
}

impl Drop for TaskMgr {
    fn drop(&mut self) {
        self.watch(WatchMode::Off);
        self.history.flush();
    }
}

fn wake_watch(ctrl: &Arc<(Mutex<WatchCtrl>, Condvar)>, dirty: Option<(u32, u64)>) {
    let mut st = ctrl.0.lock().unwrap();
    if let Some(k) = dirty {
        st.dirty_meta.insert(k);
    }
    if matches!(st.mode, WatchMode::Active { .. }) {
        st.refresh_now = true;
        ctrl.1.notify_all();
    }
}

struct PidMeta {
    path: String,
    lower_path: String,
    display_name: String,
    icon: Option<Pic>,
    icon_resolved: bool,
    aumid: Option<String>,
    critical: bool,
    in_windows: bool,
    eco: bool,
    elevated: bool,
    priority: Option<ProcPriority>,
}

impl PidMeta {
    fn resolve_icon(&mut self, exes: &mut HashMap<String, ExeMeta>, left: &mut usize) {
        if !self.icon_resolved && let Some(em) = exes.get_mut(&self.lower_path) {
            em.resolve(left, &self.path, self.aumid.as_deref());
            if let Some(pic) = &em.icon {
                self.icon = pic.clone();
                self.icon_resolved = true;
            }
        }
    }
}

struct TaskWatcher {
    buf: Vec<u64>,
    gpu: Option<GpuByPid>,
    gpu_adapters: Vec<Adapter>,
    prev_cpu: HashMap<(u32, u64), u64>,
    next_cpu: HashMap<(u32, u64), u64>,
    prev_io: HashMap<(u32, u64), (u64, u64)>,
    next_io: HashMap<(u32, u64), (u64, u64)>,
    alive: HashSet<(u32, u64)>,
    prev_at: Option<Instant>,
    pid_meta: HashMap<(u32, u64), PidMeta>,
    exe_meta: HashMap<String, ExeMeta>,
    ports_cache: HashMap<u32, Vec<ProcPort>>,
    tick_seq: u32,
    core_sampler: CoreSampler,
    disk_sampler: DiskSampler,
    net_sampler: NetSampler,
    per_proc_net: PerProcNet,
    cpu_name: String,
    ram_hw: RamHardware,
    win_dir: String,
    cpus: u64,
    self_pid: u32,
    start_instant: Instant,
}

impl TaskWatcher {
    fn new() -> Self {
        let cpus = logical_cpus();
        Self {
            buf: Vec::with_capacity(65_536),
            gpu: GpuByPid::new(),
            gpu_adapters: Vec::new(),
            prev_cpu: HashMap::with_capacity(512),
            next_cpu: HashMap::with_capacity(512),
            prev_io: HashMap::with_capacity(512),
            next_io: HashMap::with_capacity(512),
            alive: HashSet::with_capacity(512),
            prev_at: None,
            pid_meta: HashMap::with_capacity(512),
            exe_meta: HashMap::with_capacity(256),
            ports_cache: HashMap::new(),
            tick_seq: 0,
            core_sampler: CoreSampler::new(cpus as usize),
            disk_sampler: DiskSampler::new(),
            net_sampler: NetSampler::new(),
            per_proc_net: PerProcNet::new(),
            cpu_name: read_cpu_name(),
            ram_hw: read_ram_hardware(),
            win_dir: windows_dir(),
            cpus,
            self_pid: std::process::id(),
            start_instant: Instant::now(),
        }
    }

    fn read_once(
        &mut self,
        eco_store: &EcoStore,
        perf_page: bool,
        dirty: &HashSet<(u32, u64)>,
    ) -> Option<Data> {
        let now = Instant::now();
        let raw_rows = query_system_processes(&mut self.buf).ok()?;
        let (gpu_map, gpu_total_fast) = self
            .gpu
            .as_mut()
            .map(|g| g.sample_with_total(now))
            .unwrap_or_default();
        let win_scan = scan_windows();

        let refresh_ports = self.per_proc_net.supported || self.tick_seq.is_multiple_of(2);
        let tcp4 = if refresh_ports {
            let (pm, t4) = read_open_ports(self.per_proc_net.supported);
            self.ports_cache = pm;
            t4
        } else {
            Vec::new()
        };
        self.tick_seq = self.tick_seq.wrapping_add(1);

        let elapsed = self
            .prev_at
            .replace(now)
            .map(|t| now.saturating_duration_since(t))
            .unwrap_or(Duration::ZERO);
        let elapsed_100ns = (elapsed.as_nanos() / 100) as u64;
        let secs = elapsed.as_secs_f64();
        let denom = elapsed_100ns.saturating_mul(self.cpus);

        let net_by_pid = self.per_proc_net.sample(&tcp4, secs);
        let net_supported = self.per_proc_net.supported;

        self.alive.clear();
        self.next_cpu.clear();
        self.next_io.clear();
        let mut out: Vec<TaskProc> = Vec::with_capacity(raw_rows.len());
        let mut pending = Vec::new();

        for r in raw_rows {
            let key = (r.pid, r.start);
            self.alive.insert(key);
            let cpu = if denom > 0
                && let Some(&old) = self.prev_cpu.get(&key)
                && r.cpu_ticks >= old
            {
                ((100.0 * (r.cpu_ticks - old) as f64) / denom as f64).clamp(0.0, 100.0) as f32
            } else {
                0.0
            };
            self.next_cpu.insert(key, r.cpu_ticks);

            let (disk_read_bps, disk_write_bps) = if secs > 0.0
                && let Some(&(old_r, old_w)) = self.prev_io.get(&key)
            {
                (
                    ((r.disk_read.saturating_sub(old_r)) as f64 / secs).round() as u64,
                    ((r.disk_write.saturating_sub(old_w)) as f64 / secs).round() as u64,
                )
            } else {
                (0, 0)
            };
            self.next_io.insert(key, (r.disk_read, r.disk_write));

            // Chỉ mở handle đúng 1 lần khi thấy `(pid, start)` mới, hoặc khi người dùng vừa đổi Eco/Ưu tiên.
            if r.pid > 4 {
                let need_refresh = dirty.contains(&key);
                if let Some(meta) = self.pid_meta.get_mut(&key) {
                    if need_refresh
                        && let Some(h) = open_proc(PROCESS_QUERY_LIMITED_INFORMATION, r.pid)
                    {
                        let raw = HANDLE(h.as_raw_handle());
                        meta.eco = handle_is_eco(raw);
                        // SAFETY: Đọc lớp ưu tiên của handle còn sống.
                        meta.priority = priority_from_win32(unsafe { GetPriorityClass(raw) });
                    }
                } else {
                    let (path, aumid, critical, eco, elevated, priority) =
                        if let Some(h) = open_proc(PROCESS_QUERY_LIMITED_INFORMATION, r.pid) {
                            let raw = HANDLE(h.as_raw_handle());
                            let path = handle_exe_path(raw)
                                .or_else(|| nt_image_path(r.pid))
                                .unwrap_or_default();
                            let critical = handle_is_critical(raw);
                            let eco = handle_is_eco(raw);
                            let elevated = handle_is_elevated(raw);
                            // SAFETY: Đọc lớp ưu tiên của handle còn sống.
                            let priority = priority_from_win32(unsafe { GetPriorityClass(raw) });
                            let aumid = handle_aumid(raw);
                            (path, aumid, critical, eco, elevated, priority)
                        } else {
                            (nt_image_path(r.pid).unwrap_or_default(), None, false, false, false, None)
                        };
                    let in_windows = path.is_empty() || is_in_windows_dir(&path, &self.win_dir);
                    let lower_path = path.to_ascii_lowercase();
                    let (display_name, icon, icon_resolved) = if !lower_path.is_empty() {
                        let em = self.exe_meta.entry(lower_path.clone()).or_insert_with(|| ExeMeta {
                            desc: read_file_description(&path),
                            icon: None,
                        });
                        let name = em.desc.clone().unwrap_or_else(|| r.exe.clone());
                        (name, em.icon.clone().flatten(), em.icon.is_some())
                    } else {
                        (r.exe.clone(), None, true)
                    };
                    self.pid_meta.insert(
                        key,
                        PidMeta {
                            path,
                            lower_path,
                            display_name,
                            icon,
                            icon_resolved,
                            aumid,
                            critical,
                            in_windows,
                            eco,
                            elevated,
                            priority,
                        },
                    );
                }
            }

            let meta = self.pid_meta.get(&key);
            if meta.is_some_and(|m| !m.icon_resolved) {
                pending.push(out.len());
            }
            let path = meta.map_or_else(String::new, |m| m.path.clone());
            let name = meta.map_or_else(|| r.exe.clone(), |m| m.display_name.clone());
            let icon = meta.and_then(|m| m.icon.clone()).or_else(program_icon);
            let critical = meta.is_some_and(|m| m.critical);
            let in_windows = r.pid <= 4 || meta.is_none_or(|m| m.in_windows);
            let eco = meta.is_some_and(|m| m.eco);
            let elevated = meta.is_some_and(|m| m.elevated);
            let priority = meta.and_then(|m| m.priority);
            let ports = self.ports_cache.get(&r.pid).cloned().unwrap_or_default();

            out.push(TaskProc {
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
                disk_read_bps,
                disk_write_bps,
                disk_read_total: r.disk_read,
                disk_write_total: r.disk_write,
                net_bps: net_by_pid.get(&r.pid).copied().unwrap_or(0),
                gpu: gpu_map.get(&r.pid).copied().unwrap_or(0.0),
                threads: r.threads,
                handles: r.handles,
                has_window: win_scan.visible.contains(&r.pid),
                hung: win_scan.hung.contains(&r.pid),
                in_windows,
                critical,
                eco,
                elevated,
                priority,
                ports,
            });
        }

        // Không cấp phát hoặc sắp xếp lại danh sách khi đã tra hết các exe.
        pending.sort_unstable_by(|&a, &b| {
            out[b].has_window.cmp(&out[a].has_window)
                .then_with(|| out[b].cpu.total_cmp(&out[a].cpu))
                .then_with(|| out[b].ram.cmp(&out[a].ram))
        });
        let mut left = ICON_BATCH;
        for idx in pending {
            let proc = &mut out[idx];
            if let Some(meta) = self.pid_meta.get_mut(&(proc.pid, proc.start)) {
                meta.resolve_icon(&mut self.exe_meta, &mut left);
                if meta.icon.is_some() {
                    proc.icon = meta.icon.clone();
                }
            }
        }

        std::mem::swap(&mut self.prev_cpu, &mut self.next_cpu);
        std::mem::swap(&mut self.prev_io, &mut self.next_io);
        let alive = &self.alive;
        self.pid_meta.retain(|k, _| alive.contains(k));
        crate::procs::trim_exes(&mut self.exe_meta, self.pid_meta.values().map(|m| m.lower_path.clone()));
        eco_store.prune(alive);

        // Số liệu hệ thống cho 5 ô đầu trang và trang Hiệu năng.
        let (cpu_pct, cores) = self.core_sampler.sample();
        let mem = ram().unwrap_or_default();
        let disks = self.disk_sampler.sample(now);
        let nets = self.net_sampler.sample(now);

        let disk_bps = disks
            .iter()
            .fold(0u64, |acc, d| acc.saturating_add(d.read_bps).saturating_add(d.write_bps));
        let disk_busy = disks
            .iter()
            .map(|d| d.busy.round().clamp(0.0, 100.0) as u8)
            .max()
            .unwrap_or(0);
        let net_bps = nets
            .iter()
            .fold(0u64, |acc, n| acc.saturating_add(n.recv_bps).saturating_add(n.sent_bps));

        // Chỉ truy vấn KMT chi tiết cho từng GPU khi đang ở trang Hiệu năng để trang Tiến trình nhẹ < 8 ms.
        let (gpu_summary, perf) = if perf_page {
            let pi = read_perf_info();
            let page_size = pi.map_or(4096u64, |p| p.PageSize as u64);
            let standby = pi
                .map(|p| (p.SystemCache as u64).saturating_mul(page_size))
                .unwrap_or(0)
                .min(mem.free);
            let free = mem.free.saturating_sub(standby);
            if self.gpu_adapters.is_empty() {
                self.gpu_adapters = Adapter::enumerate();
                let t = (self.start_instant.elapsed().as_nanos() / 100) as u64;
                for a in &mut self.gpu_adapters {
                    a.sample(t);
                }
            }
            let t = (self.start_instant.elapsed().as_nanos() / 100) as u64;
            let mut gpus = Vec::with_capacity(self.gpu_adapters.len());
            let mut peak_gpu = gpu_total_fast;
            for a in &mut self.gpu_adapters {
                let busy = a.sample(t);
                let detail = a.detail(&[]);
                let usage = detail.percent.or(busy).unwrap_or(0);
                peak_gpu = Some(peak_gpu.map_or(usage, |p| p.max(usage)));
                gpus.push(GpuPerf {
                    name: detail.name,
                    usage,
                    mem_used: detail.mem_used,
                    mem_total: detail.mem_total,
                    temp: detail.temp,
                });
            }
            let (mhz, max_mhz) = read_cpu_mhz(self.cpus as usize);
            // SAFETY: Không có tham số.
            let uptime_secs = unsafe { GetTickCount64() } / 1_000;
            let total_threads: u32 = out.iter().map(|p| p.threads).sum();
            let total_handles: u32 = out.iter().map(|p| p.handles).sum();
            let perf_snap = PerfSnapshot {
                cpu: CpuPerf {
                    name: self.cpu_name.clone(),
                    usage: cpu_pct,
                    mhz,
                    max_mhz,
                    cores,
                    has_hybrid: self.core_sampler.has_hybrid,
                    processes: pi.map_or(out.len() as u32, |p| p.ProcessCount),
                    threads: pi.map_or(total_threads, |p| p.ThreadCount),
                    handles: pi.map_or(total_handles, |p| p.HandleCount),
                    uptime_secs,
                    temp: None,
                },
                ram: RamPerf {
                    total: mem.total,
                    used: mem.used,
                    standby,
                    free,
                    commit_used: pi.map_or(0, |p| (p.CommitTotal as u64).saturating_mul(page_size)),
                    commit_limit: pi.map_or(0, |p| (p.CommitLimit as u64).saturating_mul(page_size)),
                    speed_mts: self.ram_hw.speed_mts,
                    slots_used: self.ram_hw.slots_used,
                    slots_total: self.ram_hw.slots_total,
                    mem_type: self.ram_hw.mem_type.clone(),
                },
                disks,
                nets,
                gpus,
            };
            (peak_gpu, Some(Box::new(perf_snap)))
        } else {
            self.gpu_adapters.clear();
            (gpu_total_fast, None)
        };

        let summary = SummaryTick {
            cpu: cpu_pct,
            ram_pct: mem.percent(),
            ram_used: mem.used,
            ram_total: mem.total,
            disk_bps,
            disk_busy,
            net_bps,
            gpu: gpu_summary,
        };

        Some(Data::Snapshot {
            self_pid: self.self_pid,
            net_supported,
            summary,
            list: out,
            perf,
        })
    }

    fn read_connections_once(&mut self) -> Option<Data> {
        let raw_rows = query_system_processes(&mut self.buf).ok()?;
        let mut proc_map: HashMap<u32, net::ConnProcInfo> = HashMap::with_capacity(raw_rows.len());
        for r in raw_rows {
            let key = (r.pid, r.start);
            if r.pid > 4 && !self.pid_meta.contains_key(&key) {
                let (path, aumid, critical, eco, elevated, priority) =
                    if let Some(h) = open_proc(PROCESS_QUERY_LIMITED_INFORMATION, r.pid) {
                        let raw = HANDLE(h.as_raw_handle());
                        let path = handle_exe_path(raw)
                            .or_else(|| nt_image_path(r.pid))
                            .unwrap_or_default();
                        let critical = handle_is_critical(raw);
                        let eco = handle_is_eco(raw);
                        let elevated = handle_is_elevated(raw);
                        // SAFETY: Đọc lớp ưu tiên của handle còn sống.
                        let priority = priority_from_win32(unsafe { GetPriorityClass(raw) });
                        let aumid = handle_aumid(raw);
                        (path, aumid, critical, eco, elevated, priority)
                    } else {
                        (nt_image_path(r.pid).unwrap_or_default(), None, false, false, false, None)
                    };
                let in_windows = path.is_empty() || is_in_windows_dir(&path, &self.win_dir);
                let lower_path = path.to_ascii_lowercase();
                let (display_name, icon, icon_resolved) = if !lower_path.is_empty() {
                    let em = self.exe_meta.entry(lower_path.clone()).or_insert_with(|| ExeMeta {
                        desc: read_file_description(&path),
                        icon: None,
                    });
                    let name = em.desc.clone().unwrap_or_else(|| r.exe.clone());
                    let ic = em.icon.clone().flatten();
                    (name, ic, em.icon.is_some())
                } else {
                    (r.exe.clone(), None, true)
                };
                self.pid_meta.insert(
                    key,
                    PidMeta {
                        path,
                        lower_path,
                        display_name,
                        icon,
                        icon_resolved,
                        aumid,
                        critical,
                        in_windows,
                        eco,
                        elevated,
                        priority,
                    },
                );
            }
            let meta = self.pid_meta.get(&key);
            let app = meta.map_or_else(|| r.exe.clone(), |m| m.display_name.clone());
            let icon = meta.and_then(|m| m.icon.clone());
            let critical = meta.is_some_and(|m| m.critical);
            proc_map.insert(
                r.pid,
                net::ConnProcInfo { start: r.start, app, exe: r.exe, icon, critical },
            );
        }
        self.pid_meta.retain(|&(pid, start), _| proc_map.get(&pid).is_some_and(|p| p.start == start));
        crate::procs::trim_exes(&mut self.exe_meta, self.pid_meta.values().map(|m| m.lower_path.clone()));
        // Chỉ tra những tiến trình thực sự có kết nối, kể cả khi mở thẳng trang này.
        let mut list = net::read_connections(&proc_map);
        let mut left = ICON_BATCH;
        for conn in list.iter_mut().filter(|c| c.icon.is_none()) {
            if let Some(meta) = self.pid_meta.get_mut(&(conn.pid, conn.start)) {
                meta.resolve_icon(&mut self.exe_meta, &mut left);
                conn.icon = meta.icon.clone().or_else(program_icon);
            } else {
                conn.icon = program_icon();
            }
        }
        Some(Data::Connections { self_pid: self.self_pid, list })
    }
}

fn run_watch(ctrl: Arc<(Mutex<WatchCtrl>, Condvar)>, emit: Emit, eco: Arc<EcoStore>) {
    let _com = ComGuard::init();
    let mut watcher = TaskWatcher::new();
    // Khởi động mốc đầu cho CPU, ổ đĩa, mạng và GPU để mẫu đầu tiên gửi lên có số thật.
    let _ = watcher.read_once(&eco, false, &HashSet::new());

    {
        let mut st = ctrl.0.lock().unwrap();
        if st.mode == WatchMode::Off {
            st.running = false;
            return;
        }
        let (mut st, _) = ctrl
            .1
            .wait_timeout_while(st, Duration::from_millis(160), |s| {
                matches!(s.mode, WatchMode::Active { .. }) && !s.refresh_now
            })
            .unwrap();
        if st.mode == WatchMode::Off {
            st.running = false;
            return;
        }
    }

    loop {
        let (page, dirty) = {
            let mut st = ctrl.0.lock().unwrap();
            loop {
                match st.mode {
                    WatchMode::Off => {
                        st.running = false;
                        return;
                    }
                    WatchMode::Paused => {
                        // Tạm dừng khi thu nhỏ / bị che kín / đang ở trang tĩnh: ngủ hẳn trên Condvar, tốn 0% CPU.
                        watcher.gpu_adapters.clear();
                        st = ctrl.1.wait(st).unwrap();
                    }
                    WatchMode::Active { page } => {
                        st.refresh_now = false;
                        break (page, std::mem::take(&mut st.dirty_meta));
                    }
                }
            }
        };

        let tick_start = Instant::now();
        let data = match page {
            Page::Processes => watcher.read_once(&eco, false, &dirty),
            Page::Performance => watcher.read_once(&eco, true, &dirty),
            Page::Connections => watcher.read_connections_once(),
            Page::History | Page::Startup => None,
        };
        if let Some(data) = data {
            let still_active = matches!(ctrl.0.lock().unwrap().mode, WatchMode::Active { .. });
            if still_active {
                emit(Event::TaskMgr(data));
            }
        }

        let wait = TICK_INTERVAL.saturating_sub(tick_start.elapsed());
        let st = ctrl.0.lock().unwrap();
        // Đổi sang tạm dừng hay tắt thì dậy ngay, đầu vòng lặp xử lý.
        let _ = ctrl
            .1
            .wait_timeout_while(st, wait, |s| {
                matches!(s.mode, WatchMode::Active { .. }) && !s.refresh_now
            })
            .unwrap();
    }
    // Thoát khỏi hàm là toàn bộ `watcher` (bộ đệm, PerfLib, adapter, cache icon/meta) được trả sạch.
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::os::windows::process::CommandExt;
    use std::process::{Child, Command, Stdio};
    use windows::Win32::System::Threading::CREATE_NO_WINDOW;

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
    #[ignore = "đo chi phí đọc riêng thông tin trang Hiệu năng"]
    fn measure_perf_info() {
        use windows::Win32::System::{Threading::GetCurrentThread, WindowsProgramming::QueryThreadCycleTime};
        fn cycles() -> u64 {
            let mut n = 0;
            // SAFETY: Chỉ đọc bộ đếm luồng thử.
            unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut n).unwrap() };
            n
        }
        for _ in 0..5 {
            for perf_page in [true, false] {
                let start = cycles();
                for _ in 0..100 {
                    let info = std::hint::black_box(perf_page).then(read_perf_info).flatten();
                    assert_eq!(info.is_some(), perf_page);
                }
                eprintln!("perf_page={perf_page} cycles={}", cycles() - start);
            }
        }
    }

    #[test]
    fn signature_cache_is_bounded_and_close_cancels_queued_inspection() {
        let worker = Worker::start();
        let task = TaskMgr::start(&worker, std::env::temp_dir().join(format!("pilune-{}", std::process::id())), false, Arc::new(|_| {}));
        task.watch(WatchMode::Paused);
        let drain = || {
            let (tx, rx) = std::sync::mpsc::channel();
            worker.run(move || tx.send(()).unwrap());
            rx.recv_timeout(Duration::from_secs(15)).unwrap();
        };
        for n in 0..100 {
            task.inspect(n, 0, 0, format!("missing-{n}.exe"));
        }
        drain();
        let peak = task.ctrl.0.lock().unwrap().sig_cache.len();
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        worker.run(move || { let _ = rx.recv(); });
        task.inspect(101, 0, 0, "late.exe".into());
        task.watch(WatchMode::Off);
        task.watch(WatchMode::Paused);
        drop(tx);
        drain();
        let left = task.ctrl.0.lock().unwrap().sig_cache.len();
        println!("100 đường dẫn: {peak}, sau đóng: {left}");
        assert!((1..=64).contains(&peak));
        assert_eq!(left, 0);
    }

    #[test]
    #[ignore = "đo nạp thư viện và handle trên luồng thử"]
    fn measure_cold_taskmgr() {
        use windows::Win32::System::Threading::*;
        let mark = |name: &str| {
            let [count, keys, events, _] = crate::catalog::measure_shell::counts();
            // SAFETY: Đọc bộ đếm của chính tiến trình thử.
            let gdi = unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) };
            let kib = crate::snap::process_memory_bytes().0 / 1024;
            println!("{name} {kib} KiB {count} handle {gdi} GDI {keys} Key {events} Event");
        };
        mark("trước");
        let _com = ComGuard::init();
        mark("COM");
        let _ = program_icon();
        mark("icon");
        let mut w = TaskWatcher::new();
        mark("khởi tạo");
        let mut buf = vec![];
        let rows = query_system_processes(&mut buf).unwrap();
        for row in &rows {
            if let Some(h) = open_proc(PROCESS_QUERY_LIMITED_INFORMATION, row.pid) {
                let h = HANDLE(h.as_raw_handle());
                let _ = handle_is_elevated(h);
                let _ = handle_aumid(h);
                if let Some(path) = handle_exe_path(h) { let _ = read_file_description(&path); }
            }
        }
        drop((rows, buf));
        mark("mô tả");
        let _ = read_open_ports(false);
        let _ = w.net_sampler.sample(Instant::now());
        mark("mạng");
        let _ = w.disk_sampler.sample(Instant::now());
        mark("đĩa");
        if let Some(gpu) = &mut w.gpu {
            let _ = gpu.sample_with_total(Instant::now());
        }
        mark("GPU");
        let _ = scan_windows();
        mark("cửa sổ");
        let mut icons = HashMap::new();
        let mut left = ICON_BATCH;
        for row in query_system_processes(&mut vec![]).unwrap() {
            if let Some(h) = open_proc(PROCESS_QUERY_LIMITED_INFORMATION, row.pid) {
                let h = HANDLE(h.as_raw_handle());
                if let Some(path) = handle_exe_path(h) {
                    let em = icons.entry(path.to_ascii_lowercase()).or_insert(ExeMeta { desc: None, icon: None });
                    em.resolve(&mut left, &path, handle_aumid(h).as_deref());
                }
            }
            if left == 0 { break; }
        }
        drop(icons);
        mark("lô icon");
        for i in 1..=50 {
            let data = w.read_once(&EcoStore::default(), false, &HashSet::new()).unwrap();
            drop(data);
            if [1, 10, 50].contains(&i) { mark(&i.to_string()); }
        }
        // Chỉ theo dõi ảnh riêng của phiên, bỏ qua icon chung dùng suốt tiến trình.
        let pics: Vec<_> = w.exe_meta.values()
            .filter_map(|em| em.icon.as_ref()?.as_ref())
            .map(|pic| Arc::downgrade(&pic.0))
            .collect();
        drop(w);
        drop(_com);
        let remaining = pics.iter().filter(|p| p.strong_count() > 0).count();
        println!("icon còn giữ {remaining}/{}", pics.len());
        assert_eq!(remaining, 0);
        drop(pics);
        mark("đóng");
        let cmd = std::env::var("SystemRoot").unwrap() + r"\System32\cmd.exe";
        std::hint::black_box(read_file_signature(&cmd));
        mark("chữ ký đầu");
        for _ in 1..50 { std::hint::black_box(read_file_signature(&cmd)); }
        mark("chữ ký");
        assert_eq!(DLL_REFS.get(), 0);
    }

    #[test]
    fn icon_batch_remembers_misses_and_shares_the_system_bitmap() {
        let shared = program_icon().expect("Windows phải có icon chương trình");
        assert_eq!(program_icon().as_ref(), Some(&shared));
        let mut exes: Vec<_> = (0..145).map(|_| ExeMeta { desc: None, icon: None }).collect();
        for expected in [24, 24, 24, 24, 24, 24, 1, 0] {
            let mut left = ICON_BATCH;
            for exe in &mut exes {
                exe.resolve(&mut left, "", None);
            }
            assert_eq!(ICON_BATCH - left, expected);
        }
        assert!(exes.iter().all(|e| matches!(e.icon, Some(None))));
    }

    #[test]
    fn smbios_parser_extracts_speed_slots_and_type() {
        // Tạo bảng SMBIOS giả gồm Type 16 (4 khe) + 2 thanh Type 17 DDR5 5600 MT/s + 2 khe trống.
        let mut table = Vec::new();
        // Type 16 (len 23): offset 0x0D = 4 khe.
        let mut t16 = vec![0u8; 23];
        t16[0] = 16;
        t16[1] = 23;
        t16[0x0D] = 4;
        table.extend_from_slice(&t16);
        table.extend_from_slice(&[0, 0]);

        for populated in [true, true, false, false] {
            let mut t17 = vec![0u8; 36];
            t17[0] = 17;
            t17[1] = 36;
            if populated {
                t17[0x0C..0x0E].copy_from_slice(&16_384u16.to_le_bytes()); // 16 GB
                t17[0x12] = 0x22; // DDR5
                t17[0x15..0x17].copy_from_slice(&5600u16.to_le_bytes());
                t17[0x20..0x22].copy_from_slice(&5600u16.to_le_bytes());
            }
            table.extend_from_slice(&t17);
            table.extend_from_slice(&[0, 0]);
        }

        let mut raw = vec![0u8; 8];
        raw[4..8].copy_from_slice(&(table.len() as u32).to_le_bytes());
        raw.extend_from_slice(&table);

        let hw = parse_smbios_ram(&raw);
        assert_eq!(hw.slots_total, 4);
        assert_eq!(hw.slots_used, 2);
        assert_eq!(hw.speed_mts, 5600);
        assert_eq!(hw.mem_type, "DDR5");
    }

    #[test]
    fn reads_live_snapshot_perf_ports_and_lazy_inspect_safely() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let listen_port = listener.local_addr().unwrap().port();

        let _com = ComGuard::init();
        let eco = EcoStore::default();
        let mut w = TaskWatcher::new();
        let _ = w.read_once(&eco, true, &HashSet::new());
        std::thread::sleep(Duration::from_millis(120));
        let Some(Data::Snapshot { self_pid, list, perf, .. }) =
            w.read_once(&eco, true, &HashSet::new())
        else {
            panic!("phải đọc được Snapshot");
        };
        drop(listener);

        let me = list.iter().find(|p| p.pid == self_pid).expect("phải thấy chính tiến trình test");
        assert!(me.handles > 0 && me.threads > 0 && me.ram > 0);
        assert!(
            me.ports.iter().any(|p| p.proto == PortProto::Tcp && p.port == listen_port),
            "phải thấy cổng TCP test đang mở"
        );

        let perf = perf.expect("perf_page=true phải trả về PerfSnapshot");
        assert!(!perf.cpu.cores.is_empty());
        assert!(perf.ram.total > 0);
        assert!(!perf.disks.is_empty());

        // Đọc lười dòng lệnh của chính mình và chữ ký số của cmd.exe (không in đường dẫn riêng tư).
        let cmd = read_cmdline(self_pid, me.start);
        assert!(cmd.is_some_and(|s| !s.is_empty()));
        let sig = read_file_signature(r"C:\Windows\System32\cmd.exe");
        assert!(
            matches!(sig, SigInfo::Signed(ref s) if s.to_ascii_lowercase().contains("microsoft")),
            "cmd.exe phải có chữ ký số Microsoft: {sig:?}"
        );
    }

    #[test]
    fn priority_sets_all_five_safe_levels_on_spawned_child_and_blocks_wrong_start() {
        let guard = spawn_idle_child();
        let pid = guard.0.id();
        let start = child_start(pid);

        assert!(set_process_priority(std::process::id(), child_start(std::process::id()), ProcPriority::High).is_err());
        assert!(set_process_priority(4, 1, ProcPriority::Idle).is_err());
        assert!(set_process_priority(pid, start.wrapping_add(1), ProcPriority::BelowNormal).is_err());

        for prio in ProcPriority::ALL {
            set_process_priority(pid, start, prio).expect("đặt mức ưu tiên trên tiến trình con thử nghiệm phải thành công");
            let h = open_proc(PROCESS_QUERY_LIMITED_INFORMATION, pid).unwrap();
            // SAFETY: Đọc lại lớp ưu tiên vừa đặt.
            let got = priority_from_win32(unsafe { GetPriorityClass(HANDLE(h.as_raw_handle())) });
            assert_eq!(got, Some(prio));
        }
    }

    #[test]
    fn probe_tcp_estats_reports_privilege_status_and_measure_read_latency() {
        use windows::Win32::System::ProcessStatus::{
            GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX2,
        };
        use windows::Win32::System::Threading::GetCurrentProcess;

        let estats = probe_tcp_estats_support();
        let ram_mb = || -> f64 {
            let mut m = PROCESS_MEMORY_COUNTERS_EX2::default();
            // SAFETY: Đọc PrivateWorkingSetSize của tiến trình test.
            unsafe {
                let _ = GetProcessMemoryInfo(
                    GetCurrentProcess(),
                    (&raw mut m).cast::<PROCESS_MEMORY_COUNTERS>(),
                    size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32,
                );
            }
            m.PrivateWorkingSetSize as f64 / 1_048_576.0
        };

        let _com = ComGuard::init();
        let eco = EcoStore::default();
        let ram_before = ram_mb();
        let mut w = TaskWatcher::new();
        // Làm nóng đủ để nạp xong toàn bộ cache icon top.
        for _ in 0..8 {
            let _ = w.read_once(&eco, false, &HashSet::new());
        }
        let ram_open = ram_mb();

        // Đo chi tiết từng bước thành phần trong một nhịp đọc ổn định.
        let t_nt = Instant::now();
        let nt_rows = query_system_processes(&mut w.buf).unwrap();
        let d_nt = t_nt.elapsed().as_secs_f64() * 1_000.0;

        let t_gpu = Instant::now();
        let _ = w.gpu.as_mut().map(|g| g.sample_with_total(Instant::now()));
        let d_gpu = t_gpu.elapsed().as_secs_f64() * 1_000.0;

        let t_win = Instant::now();
        let _ = scan_windows();
        let d_win = t_win.elapsed().as_secs_f64() * 1_000.0;

        let t_port = Instant::now();
        let _ = read_open_ports(false);
        let d_port = t_port.elapsed().as_secs_f64() * 1_000.0;

        let t_disk = Instant::now();
        let _ = w.disk_sampler.sample(Instant::now());
        let d_disk = t_disk.elapsed().as_secs_f64() * 1_000.0;

        let t_net = Instant::now();
        let _ = w.net_sampler.sample(Instant::now());
        let d_net = t_net.elapsed().as_secs_f64() * 1_000.0;

        let t_core = Instant::now();
        let _ = w.core_sampler.sample();
        let d_core = t_core.elapsed().as_secs_f64() * 1_000.0;

        println!(
            "DO_TAC_VU_PARTS: n={} nt={d_nt:.2}ms gpu={d_gpu:.2}ms win={d_win:.2}ms port={d_port:.2}ms disk={d_disk:.2}ms net={d_net:.2}ms core={d_core:.2}ms",
            nt_rows.len()
        );

        let mut proc_count = 0usize;
        let mut warm_ms = Vec::with_capacity(8);
        for _ in 0..8 {
            let t0 = Instant::now();
            if let Some(Data::Snapshot { list, .. }) = w.read_once(&eco, false, &HashSet::new()) {
                proc_count = list.len();
            }
            warm_ms.push(t0.elapsed().as_secs_f64() * 1_000.0);
        }
        warm_ms.sort_by(f64::total_cmp);

        let mut perf_ms = Vec::with_capacity(4);
        for _ in 0..4 {
            let t0 = Instant::now();
            let _ = w.read_once(&eco, true, &HashSet::new());
            perf_ms.push(t0.elapsed().as_secs_f64() * 1_000.0);
        }
        perf_ms.sort_by(f64::total_cmp);

        drop(w);
        let ram_after = ram_mb();

        println!(
            "DO_TAC_VU_PLATFORM: so_tien_trinh={proc_count} estats={estats:?} warm_proc_ms_med={:.2} warm_proc_ms_max={:.2} perf_ms_med={:.2} ram_truoc={ram_before:.1}MB ram_mo={ram_open:.1}MB ram_dong={ram_after:.1}MB",
            warm_ms[warm_ms.len() / 2],
            warm_ms[warm_ms.len() - 1],
            perf_ms[perf_ms.len() / 2],
        );
        assert!(proc_count > 10);
    }
}
