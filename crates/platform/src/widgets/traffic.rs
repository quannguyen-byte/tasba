//! Nguồn tốc độ mạng, tổng đã nhận/gửi, IP trong mạng, router, DNS và tra địa chỉ ngoài khi bấm.

use pilune_core::{t, tf};
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use pilune_core::msg::{Emit, Event};
use pilune_core::widget::Data as WidgetData;
use pilune_core::widget::machine::{Data, NET_HISTORY, NetSample, PublicIp};
use serde_json::Value;
use windows::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_SUCCESS};
use windows::Win32::NetworkManagement::IpHelper::{
    GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses, GetIfEntry2,
    IF_TYPE_ETHERNET_CSMACD, IF_TYPE_IEEE80211, IP_ADAPTER_ADDRESSES_LH, MIB_IF_ROW2,
};
use windows::Win32::NetworkManagement::Ndis::{
    IfOperStatusUp, NET_LUID_LH, NdisPhysicalMediumNative802_11, NdisPhysicalMediumWirelessLan,
};
use windows::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN, SOCKET_ADDRESS};

use super::{Ctx, Source};
use crate::http;
use crate::worker::{PollHandle, Worker};

const PUBLIC_IP_URL: &str = "https://ipwho.is/";
const PUBLIC_IP_LIMIT: usize = 32_768;
const PUBLIC_IP_TIMEOUT: Duration = Duration::from_secs(8);

/// Liệt kê lại các bộ nối mạng 30 giây một lần, hoặc ngay khi bộ nối đang dùng mất mạng. Giữa hai lần đó chỉ đọc bộ đếm.
const ADAPTER_TICKS: u32 = 15;

struct TrafficSource {
    _poll: PollHandle,
}

impl Source for TrafficSource {}

pub(super) fn start(ctx: &Ctx) -> Box<dyn Source> {
    let emit = ctx.emit.clone();
    let mut prev: Option<(u64, Instant, u64, u64)> = None;
    let mut last: Option<NetSample> = None;
    // Cho phép biểu đồ 60 giây trôi về 0 sau khi tải xong, rồi ngừng gửi hẳn lúc rảnh.
    let mut trail: usize = 0;
    let mut known: Option<(u64, NetSample)> = None;
    let mut age = 0;

    let poll = ctx.worker.on_bar(1, move || {
        let now = Instant::now();
        age += 1;
        let quick = known.as_ref().filter(|_| age < ADAPTER_TICKS).and_then(|(luid, s)| {
            let (rx_total, tx_total) = read_counters(*luid)?;
            Some((*luid, NetSample { rx_total, tx_total, ..s.clone() }))
        });
        let (luid, mut sample) = quick.unwrap_or_else(|| {
            age = 0;
            known = read_adapter();
            known.clone().unwrap_or((0, NetSample::default()))
        });
        if luid != 0 {
            if let Some((prev_luid, t, rx, tx)) = prev.replace((luid, now, sample.rx_total, sample.tx_total))
                && prev_luid == luid
            {
                let secs = now.duration_since(t).as_secs_f64();
                sample.down = calc_rate(rx, sample.rx_total, secs);
                sample.up = calc_rate(tx, sample.tx_total, secs);
            }
        } else {
            prev = None;
        }

        if sample.down > 0 || sample.up > 0 {
            trail = NET_HISTORY;
        }
        let changed = last.as_ref() != Some(&sample);
        if changed || trail > 0 {
            if sample.down == 0 && sample.up == 0 {
                trail = trail.saturating_sub(1);
            }
            last = Some(sample.clone());
            emit(Event::Widget(WidgetData::Machine(Data::Net(sample))));
        }
    });
    Box::new(TrafficSource { _poll: poll })
}

pub(super) fn lookup_public_ip(worker: &Worker, emit: Emit) {
    worker.slow(move || {
        let res = match http::get(PUBLIC_IP_URL, PUBLIC_IP_LIMIT, PUBLIC_IP_TIMEOUT) {
            Ok(reply) if reply.status == 200 => parse_ipwho(&reply.body),
            Ok(reply) => Err(tf!("Máy chủ ipwho.is trả mã {}", "ipwho.is returned {}", reply.status)),
            Err(_) => Err(t!("Không kết nối được tới ipwho.is", "Cannot reach ipwho.is").into()),
        };
        emit(Event::Widget(WidgetData::Machine(Data::PublicIp(res))));
    });
}

fn parse_ipwho(body: &[u8]) -> Result<PublicIp, String> {
    let v: Value = serde_json::from_slice(body).map_err(|_| t!("Phản hồi từ ipwho.is không hợp lệ", "Invalid ipwho.is response").to_string())?;
    if v["success"].as_bool() != Some(true) {
        let msg = v["message"].as_str().unwrap_or(t!("Không lấy được địa chỉ ngoài", "No external IP"));
        return Err(msg.to_string());
    }
    let ip = v["ip"].as_str().unwrap_or_default().trim().to_string();
    if ip.is_empty() {
        return Err(t!("Không thấy địa chỉ IP trong phản hồi", "No IP in response").into());
    }
    let isp = v["connection"]["isp"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| v["connection"]["org"].as_str().filter(|s| !s.trim().is_empty()))
        .unwrap_or_default()
        .trim()
        .to_string();
    let city = v["city"].as_str().unwrap_or_default().trim();
    let country = v["country"].as_str().unwrap_or_default().trim();
    let place = match (city.is_empty(), country.is_empty()) {
        (false, false) if !city.eq_ignore_ascii_case(country) => format!("{city}, {country}"),
        (false, _) => city.to_string(),
        (true, false) => country.to_string(),
        (true, true) => String::new(),
    };
    Ok(PublicIp { ip, isp, city: place })
}

fn calc_rate(old: u64, new: u64, secs: f64) -> u64 {
    if secs <= 0.0 || new < old {
        0
    } else {
        ((new - old) as f64 / secs).round() as u64
    }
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

fn read_adapter() -> Option<(u64, NetSample)> {
    let flags = GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST;
    let mut size = 16_384u32;
    let mut buf = vec![0u8; size as usize];
    for _ in 0..3 {
        // SAFETY: Truyền bộ đệm đúng kích thước `size` cho `GetAdaptersAddresses`.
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
        return None;
    }

    let mut best: Option<(u8, u64, u64, NetSample)> = None;
    let mut ptr = buf.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
    while !ptr.is_null() {
        // SAFETY: Con trỏ nằm trong vùng đệm hợp lệ do `GetAdaptersAddresses` ghi.
        let a = unsafe { &*ptr };
        ptr = a.Next;
        if a.OperStatus != IfOperStatusUp || a.FirstGatewayAddress.is_null() {
            continue;
        }
        let mut row = MIB_IF_ROW2 { InterfaceLuid: a.Luid, ..Default::default() };
        // SAFETY: `InterfaceLuid` hợp lệ từ adapter hiện tại.
        if unsafe { GetIfEntry2(&mut row) } != ERROR_SUCCESS {
            continue;
        }
        let rank = if a.IfType == IF_TYPE_ETHERNET_CSMACD {
            let bits = row.InterfaceAndOperStatusFlags._bitfield;
            let is_hw = (bits & 0x01) != 0;
            let is_filter = (bits & 0x02) != 0;
            let has_connector = (bits & 0x04) != 0;
            let not_connected = (bits & 0x10) != 0;
            let is_wireless = row.PhysicalMediumType == NdisPhysicalMediumNative802_11
                || row.PhysicalMediumType == NdisPhysicalMediumWirelessLan;
            if is_hw && !is_filter && has_connector && !not_connected && !is_wireless { 3 } else { 1 }
        } else if a.IfType == IF_TYPE_IEEE80211 {
            2
        } else {
            1
        };

        let mut ip = None;
        let mut u = a.FirstUnicastAddress;
        while !u.is_null() {
            // SAFETY: Con trỏ nút danh sách nằm trong vùng đệm `GetAdaptersAddresses`.
            let node = unsafe { &*u };
            if let Some(addr) = ipv4_of(&node.Address) {
                ip = Some(addr.to_string());
                break;
            }
            u = node.Next;
        }
        if ip.is_none() {
            continue;
        }

        let mut gateway = None;
        let mut g = a.FirstGatewayAddress;
        while !g.is_null() {
            // SAFETY: Con trỏ nút danh sách nằm trong vùng đệm `GetAdaptersAddresses`.
            let node = unsafe { &*g };
            if let Some(addr) = ipv4_of(&node.Address) {
                gateway = Some(addr.to_string());
                break;
            }
            g = node.Next;
        }

        let mut dns = Vec::new();
        let mut d = a.FirstDnsServerAddress;
        while !d.is_null() && dns.len() < 2 {
            // SAFETY: Con trỏ nút danh sách nằm trong vùng đệm `GetAdaptersAddresses`.
            let node = unsafe { &*d };
            if let Some(addr) = ipv4_of(&node.Address) {
                let s = addr.to_string();
                if !dns.contains(&s) {
                    dns.push(s);
                }
            }
            d = node.Next;
        }

        // SAFETY: Chuỗi UTF-16 kết thúc NUL nằm trong vùng đệm `GetAdaptersAddresses`.
        let adapter = unsafe {
            a.FriendlyName
                .to_string()
                .ok()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| a.Description.to_string().ok())
                .unwrap_or_default()
        };
        let total = row.InOctets.saturating_add(row.OutOctets);
        let luid = luid_value(a.Luid);
        let candidate = NetSample {
            down: 0,
            up: 0,
            rx_total: row.InOctets,
            tx_total: row.OutOctets,
            adapter,
            ip,
            gateway,
            dns,
        };
        if best.as_ref().is_none_or(|b| (rank, total) > (b.0, b.1)) {
            best = Some((rank, total, luid, candidate));
        }
    }
    best.map(|(_, _, luid, sample)| (luid, sample))
}

/// Tổng byte đã nhận và đã gửi của một bộ nối còn đang nối mạng.
fn read_counters(luid: u64) -> Option<(u64, u64)> {
    let mut row = MIB_IF_ROW2 { InterfaceLuid: NET_LUID_LH { Value: luid }, ..Default::default() };
    // SAFETY: `row` đúng kích thước và chỉ được ghi trong lời gọi.
    let ok = unsafe { GetIfEntry2(&mut row) } == ERROR_SUCCESS && row.OperStatus == IfOperStatusUp;
    ok.then_some((row.InOctets, row.OutOctets))
}

fn luid_value(luid: NET_LUID_LH) -> u64 {
    // SAFETY: `Value` là toàn bộ 64 bit của union `NET_LUID_LH`.
    unsafe { luid.Value }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_ipwho_extracts_ip_isp_and_city() {
        let json = br#"{
            "success": true,
            "ip": "203.0.113.7",
            "city": "Hanoi",
            "country": "Vietnam",
            "connection": { "isp": "VNPT Corp", "org": "VNPT" }
        }"#;
        let got = parse_ipwho(json).unwrap();
        assert_eq!(got, PublicIp { ip: "203.0.113.7".into(), isp: "VNPT Corp".into(), city: "Hanoi, Vietnam".into() });

        let fail = br#"{"success": false, "message": "rate limit"}"#;
        assert!(parse_ipwho(fail).is_err());
        assert!(parse_ipwho(b"not-json").is_err());
    }

    #[test]
    fn rate_handles_normal_and_counter_reset() {
        assert_eq!(calc_rate(1_000, 5_000, 2.0), 2_000);
        assert_eq!(calc_rate(5_000, 1_000, 2.0), 0);
        assert_eq!(calc_rate(0, 100, 0.0), 0);
    }

    #[test]
    fn reads_network_adapter_without_panicking() {
        if let Some((luid, sample)) = read_adapter() {
            assert_ne!(luid, 0);
            assert!(sample.ip.is_some());
            let (rx, tx) = read_counters(luid).unwrap();
            assert!(rx >= sample.rx_total && tx >= sample.tx_total);
        }
    }
}

#[test]
#[ignore = "Đo riêng chi phí lấy mẫu mạng"]
fn perf_poll_traffic() {
    crate::worker::measure_poll("Card mạng", 2, 100, read_adapter);
    if let Some((luid, _)) = read_adapter() {
        crate::worker::measure_poll("Lưu lượng", 28, 5000, || read_counters(luid));
    }
}
