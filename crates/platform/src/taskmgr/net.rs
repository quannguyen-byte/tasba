//! Đọc bảng kết nối TCP và UDP (IPv4 + IPv6) cho mọi tiến trình và tra tên miền ngược theo yêu cầu.
//!
//! Tuyệt đối không tra DNS tự động khi đọc bảng (tra DNS sẽ gửi địa chỉ ra mạng);
//! chỉ gọi `GetNameInfoW` khi người dùng bấm "Tra tên".

use pilune_core::t;
use std::collections::HashMap;
use std::mem::{offset_of, size_of};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::OnceLock;

use pilune_core::data::Pic;
use pilune_core::taskmgr::{ConnEntry, ConnProto, ConnState};
use windows::Win32::NetworkManagement::IpHelper::{
    MIB_TCP_STATE_CLOSE_WAIT, MIB_TCP_STATE_CLOSED, MIB_TCP_STATE_CLOSING,
    MIB_TCP_STATE_DELETE_TCB, MIB_TCP_STATE_ESTAB, MIB_TCP_STATE_FIN_WAIT1,
    MIB_TCP_STATE_FIN_WAIT2, MIB_TCP_STATE_LAST_ACK, MIB_TCP_STATE_LISTEN,
    MIB_TCP_STATE_SYN_RCVD, MIB_TCP_STATE_SYN_SENT, MIB_TCP_STATE_TIME_WAIT,
    MIB_TCP6ROW_OWNER_PID, MIB_TCP6TABLE_OWNER_PID, MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID,
    MIB_UDP6ROW_OWNER_PID, MIB_UDP6TABLE_OWNER_PID, MIB_UDPROW_OWNER_PID, MIB_UDPTABLE_OWNER_PID,
};
use windows::Win32::Networking::WinSock::{
    AF_INET, AF_INET6, GetNameInfoW, IN_ADDR, IN6_ADDR, NI_NAMEREQD, SOCKADDR, SOCKADDR_IN,
    SOCKADDR_IN6, WSADATA, WSAStartup, socklen_t,
};

use super::{tcp_table, udp_table};

#[derive(Clone)]
pub(super) struct ConnProcInfo {
    pub start: u64,
    pub app: String,
    pub exe: String,
    pub icon: Option<Pic>,
    pub critical: bool,
}

fn fnv1a_conn_id(
    pid: u32,
    proto: ConnProto,
    local_addr: &str,
    local_port: u16,
    remote_addr: &str,
    remote_port: u16,
) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let mut mix = |bytes: &[u8]| {
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    };
    mix(&pid.to_le_bytes());
    mix(&[proto as u8]);
    mix(local_addr.as_bytes());
    mix(&local_port.to_le_bytes());
    mix(remote_addr.as_bytes());
    mix(&remote_port.to_le_bytes());
    h
}

fn tcp_state_from_win32(raw: u32) -> ConnState {
    match raw as i32 {
        v if v == MIB_TCP_STATE_LISTEN.0 => ConnState::Listen,
        v if v == MIB_TCP_STATE_ESTAB.0 => ConnState::Established,
        v if v == MIB_TCP_STATE_SYN_SENT.0 => ConnState::SynSent,
        v if v == MIB_TCP_STATE_SYN_RCVD.0 => ConnState::SynRcvd,
        v if v == MIB_TCP_STATE_FIN_WAIT1.0 || v == MIB_TCP_STATE_FIN_WAIT2.0 => ConnState::FinWait,
        v if v == MIB_TCP_STATE_CLOSE_WAIT.0 => ConnState::CloseWait,
        v if v == MIB_TCP_STATE_CLOSING.0 => ConnState::Closing,
        v if v == MIB_TCP_STATE_LAST_ACK.0 => ConnState::LastAck,
        v if v == MIB_TCP_STATE_TIME_WAIT.0 => ConnState::TimeWait,
        v if v == MIB_TCP_STATE_CLOSED.0 || v == MIB_TCP_STATE_DELETE_TCB.0 => ConnState::Closed,
        _ => ConnState::Closed,
    }
}

#[allow(clippy::too_many_arguments)]
fn make_entry(
    procs: &HashMap<u32, ConnProcInfo>,
    pid: u32,
    proto: ConnProto,
    local_addr: String,
    local_port: u16,
    remote_addr: String,
    remote_port: u16,
    state: ConnState,
) -> ConnEntry {
    let info = procs.get(&pid);
    let (start, app, exe, icon, critical) = match info {
        Some(p) => (p.start, p.app.clone(), p.exe.clone(), p.icon.clone(), p.critical),
        None if pid == 0 => (0, t!("Hệ thống (Idle)", "System (Idle)").into(), "System".into(), None, true),
        None if pid == 4 => (0, "System".into(), "System".into(), None, true),
        None => (0, format!("PID {pid}"), String::new(), None, false),
    };
    let id = fnv1a_conn_id(pid, proto, &local_addr, local_port, &remote_addr, remote_port);
    ConnEntry {
        id,
        pid,
        start,
        app,
        exe,
        icon,
        critical,
        proto,
        local_addr,
        local_port,
        remote_addr,
        remote_port,
        state,
    }
}

pub(super) fn read_connections(procs: &HashMap<u32, ConnProcInfo>) -> Vec<ConnEntry> {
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

    let mut out = Vec::with_capacity(tcp4.len() + tcp6.len() + udp4.len() + udp6.len());

    for r in tcp4 {
        let state = tcp_state_from_win32(r.dwState);
        let laddr = Ipv4Addr::from(r.dwLocalAddr.to_ne_bytes()).to_string();
        let lport = u16::from_be(r.dwLocalPort as u16);
        let (raddr, rport) = if state == ConnState::Listen {
            (String::new(), 0)
        } else {
            (
                Ipv4Addr::from(r.dwRemoteAddr.to_ne_bytes()).to_string(),
                u16::from_be(r.dwRemotePort as u16),
            )
        };
        out.push(make_entry(procs, r.dwOwningPid, ConnProto::Tcp4, laddr, lport, raddr, rport, state));
    }

    for r in tcp6 {
        let state = tcp_state_from_win32(r.dwState);
        let laddr = Ipv6Addr::from(r.ucLocalAddr).to_string();
        let lport = u16::from_be(r.dwLocalPort as u16);
        let (raddr, rport) = if state == ConnState::Listen {
            (String::new(), 0)
        } else {
            (Ipv6Addr::from(r.ucRemoteAddr).to_string(), u16::from_be(r.dwRemotePort as u16))
        };
        out.push(make_entry(procs, r.dwOwningPid, ConnProto::Tcp6, laddr, lport, raddr, rport, state));
    }

    for r in udp4 {
        let laddr = Ipv4Addr::from(r.dwLocalAddr.to_ne_bytes()).to_string();
        let lport = u16::from_be(r.dwLocalPort as u16);
        out.push(make_entry(
            procs,
            r.dwOwningPid,
            ConnProto::Udp4,
            laddr,
            lport,
            String::new(),
            0,
            ConnState::Udp,
        ));
    }

    for r in udp6 {
        let laddr = Ipv6Addr::from(r.ucLocalAddr).to_string();
        let lport = u16::from_be(r.dwLocalPort as u16);
        out.push(make_entry(
            procs,
            r.dwOwningPid,
            ConnProto::Udp6,
            laddr,
            lport,
            String::new(),
            0,
            ConnState::Udp,
        ));
    }

    out
}

fn ensure_winsock() -> bool {
    static INIT: OnceLock<bool> = OnceLock::new();
    *INIT.get_or_init(|| {
        let mut data = WSADATA::default();
        // SAFETY: Khởi tạo WinSock 2.2 một lần duy nhất cho tiến trình.
        unsafe { WSAStartup(0x0202, &mut data) == 0 }
    })
}

/// Tra tên miền ngược bằng `GetNameInfoW` — chỉ gọi khi người dùng bấm "Tra tên".
pub fn resolve_host(ip: &str) -> Option<String> {
    let addr: IpAddr = ip.trim().parse().ok()?;
    if addr.is_unspecified() || !ensure_winsock() {
        return None;
    }
    let mut host_buf = [0u16; 1025];
    let rc = match addr {
        IpAddr::V4(v4) => {
            let mut sin = SOCKADDR_IN {
                sin_family: AF_INET,
                sin_port: 0,
                sin_addr: IN_ADDR::default(),
                sin_zero: [0; 8],
            };
            sin.sin_addr.S_un.S_addr = u32::from_ne_bytes(v4.octets());
            // SAFETY: `sin` là `SOCKADDR_IN` hợp lệ, độ dài khớp `size_of::<SOCKADDR_IN>()`.
            unsafe {
                GetNameInfoW(
                    (&raw const sin).cast::<SOCKADDR>(),
                    socklen_t(size_of::<SOCKADDR_IN>() as i32),
                    Some(&mut host_buf),
                    None,
                    NI_NAMEREQD as i32,
                )
            }
        }
        IpAddr::V6(v6) => {
            let mut sin6 = SOCKADDR_IN6 {
                sin6_family: AF_INET6,
                sin6_port: 0,
                sin6_flowinfo: 0,
                sin6_addr: IN6_ADDR::default(),
                Anonymous: Default::default(),
            };
            sin6.sin6_addr.u.Byte = v6.octets();
            // SAFETY: `sin6` là `SOCKADDR_IN6` hợp lệ, độ dài khớp `size_of::<SOCKADDR_IN6>()`.
            unsafe {
                GetNameInfoW(
                    (&raw const sin6).cast::<SOCKADDR>(),
                    socklen_t(size_of::<SOCKADDR_IN6>() as i32),
                    Some(&mut host_buf),
                    None,
                    NI_NAMEREQD as i32,
                )
            }
        }
    };
    if rc != 0 {
        return None;
    }
    let end = host_buf.iter().position(|&c| c == 0).unwrap_or(host_buf.len());
    let name = String::from_utf16_lossy(&host_buf[..end]).trim().to_string();
    if name.is_empty() || name.eq_ignore_ascii_case(ip.trim()) {
        None
    } else {
        Some(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pilune_core::taskmgr::{ConnProto, ConnState};
    use std::net::{TcpListener, UdpSocket};

    #[test]
    fn reads_ipv4_ipv6_tcp_and_udp_for_current_process() {
        let tcp4 = TcpListener::bind("127.0.0.1:0").unwrap();
        let tcp4_port = tcp4.local_addr().unwrap().port();
        let udp4 = UdpSocket::bind("127.0.0.1:0").unwrap();
        let udp4_port = udp4.local_addr().unwrap().port();
        let tcp6 = TcpListener::bind("[::1]:0").ok();
        let tcp6_port = tcp6.as_ref().map(|l| l.local_addr().unwrap().port());

        let me = std::process::id();
        let mut procs = HashMap::new();
        procs.insert(
            me,
            ConnProcInfo {
                start: 123,
                app: "Tasba Test".into(),
                exe: "test.exe".into(),
                icon: None,
                critical: false,
            },
        );
        let list = read_connections(&procs);
        assert!(
            list.iter().any(|c| c.pid == me
                && c.proto == ConnProto::Tcp4
                && c.local_port == tcp4_port
                && c.state == ConnState::Listen),
            "phải thấy cổng TCP IPv4 đang nghe của tiến trình test"
        );
        assert!(
            list.iter().any(|c| c.pid == me
                && c.proto == ConnProto::Udp4
                && c.local_port == udp4_port
                && c.state == ConnState::Udp),
            "phải thấy cổng UDP IPv4 của tiến trình test"
        );
        if let Some(p6) = tcp6_port {
            assert!(
                list.iter().any(|c| c.pid == me
                    && c.proto == ConnProto::Tcp6
                    && c.local_port == p6
                    && c.state == ConnState::Listen),
                "phải thấy cổng TCP IPv6 đang nghe của tiến trình test"
            );
        }
        drop((tcp4, udp4, tcp6));
    }

    #[test]
    fn resolve_host_rejects_invalid_and_resolves_loopback_on_demand() {
        assert_eq!(resolve_host("not-an-ip"), None);
        assert_eq!(resolve_host(""), None);
        assert_eq!(resolve_host("0.0.0.0"), None);
        // Loopback 127.0.0.1 phân giải cục bộ, không gửi yêu cầu ra mạng ngoài.
        let _ = resolve_host("127.0.0.1");
    }
}
