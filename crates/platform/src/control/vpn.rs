//! Bật tắt một đường hầm WireGuard đã cài sẵn thành dịch vụ Windows, và xem IP đang ra ở nước nào.
//!
//! Pilune không giữ khoá hay cấu hình: script cài đặt để chúng ở nơi chỉ quản trị viên đọc được, rồi cho riêng tài khoản
//! này quyền chạy và dừng đúng một dịch vụ.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use pilune_core::data::Vpn;
use pilune_core::msg::{ControlPage, Emit, Event};
use pilune_core::t;
use windows::Win32::System::Services::{
    CloseServiceHandle, ControlService, OpenSCManagerW, OpenServiceW, QueryServiceStatus, SC_HANDLE, SC_MANAGER_CONNECT,
    SERVICE_CONTROL_STOP, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START, SERVICE_STATUS, SERVICE_STOP,
    SERVICE_STOPPED, StartServiceW,
};
use windows::core::{PCWSTR, w};

use crate::http;

/// Tên dịch vụ của đường hầm WireGuard đã cài sẵn.
const SERVICE: PCWSTR = w!("WireGuardTunnel$pilune-usa");
/// Trả về vài dòng chữ, trong đó `loc=` là mã nước của IP vừa hỏi. Không gửi gì ngoài lần truy cập.
const WHERE: &str = "https://www.cloudflare.com/cdn-cgi/trace";
const LOOK: Duration = Duration::from_secs(2);
const PROBE: Duration = Duration::from_secs(60);
const RETRY: Duration = Duration::from_secs(4);
/// Hỏi hụt chừng này lần liền thì coi như VPN không ra được mạng.
const MISSES: u8 = 3;

enum Order {
    Set(bool),
    Watch(bool),
}

pub struct Tunnel(Sender<Order>);

impl Tunnel {
    pub fn start(emit: Emit) -> Self {
        let (tx, rx) = channel();
        std::thread::spawn(move || run(&rx, &emit));
        Self(tx)
    }

    pub fn watch(&self, page: Option<ControlPage>) {
        let _ = self.0.send(Order::Watch(page == Some(ControlPage::Main)));
    }

    pub fn set(&self, on: bool) {
        let _ = self.0.send(Order::Set(on));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Service {
    Missing,
    Stopped,
    Pending,
    Running,
}

struct Handle(SC_HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: Handle mở thành công, chỉ đóng một lần.
        unsafe {
            let _ = CloseServiceHandle(self.0);
        }
    }
}

fn open(access: u32) -> windows::core::Result<Handle> {
    // SAFETY: Tên dịch vụ là hằng kết thúc NUL; hai handle được đóng khi rời phạm vi.
    unsafe {
        let manager = Handle(OpenSCManagerW(None, None, SC_MANAGER_CONNECT)?);
        Ok(Handle(OpenServiceW(manager.0, SERVICE, access)?))
    }
}

fn query() -> Service {
    let Ok(service) = open(SERVICE_QUERY_STATUS) else { return Service::Missing };
    let mut status = SERVICE_STATUS::default();
    // SAFETY: Bộ đệm đúng kiểu, chỉ đọc sau khi Windows điền thành công.
    if unsafe { QueryServiceStatus(service.0, &mut status) }.is_err() {
        return Service::Missing;
    }
    match status.dwCurrentState {
        SERVICE_RUNNING => Service::Running,
        SERVICE_STOPPED => Service::Stopped,
        _ => Service::Pending,
    }
}

fn change(on: bool) -> windows::core::Result<()> {
    // SAFETY: Dịch vụ vừa mở đúng quyền cần dùng, bộ đệm trạng thái sống suốt lời gọi.
    unsafe {
        if on {
            StartServiceW(open(SERVICE_START)?.0, None)
        } else {
            ControlService(open(SERVICE_STOP)?.0, SERVICE_CONTROL_STOP, &mut SERVICE_STATUS::default())
        }
    }
}

fn country(body: &str) -> Option<String> {
    let code = body.lines().find_map(|l| l.strip_prefix("loc="))?.trim();
    (code.len() == 2 && code.bytes().all(|b| b.is_ascii_uppercase())).then(|| code.into())
}

fn probe() -> Option<String> {
    let reply = http::get(WHERE, 4096, Duration::from_secs(5)).ok()?;
    (reply.status == 200).then(|| country(&String::from_utf8_lossy(&reply.body)))?
}

#[derive(Default)]
struct State {
    watched: bool,
    /// Đang bật, nên tự dừng là chuyện phải báo.
    wanted: bool,
    at: Option<String>,
    misses: u8,
    due: Option<Instant>,
}

impl State {
    /// Trạng thái để hiện và câu cần báo. `ask` chỉ được gọi khi tới lúc hỏi IP.
    fn step(&mut self, service: Service, now: Instant, ask: impl FnOnce() -> Option<String>) -> (Vpn, Option<&'static str>) {
        if service != Service::Running {
            (self.at, self.misses, self.due) = (None, 0, None);
        }
        let mut say = None;
        let shown = match service {
            Service::Pending => Vpn::Busy,
            Service::Missing | Service::Stopped => {
                if std::mem::take(&mut self.wanted) {
                    say = Some(t!("VPN USA đã ngắt", "VPN USA disconnected"));
                }
                if service == Service::Missing { Vpn::Missing } else { Vpn::Off }
            }
            Service::Running => {
                self.wanted = true;
                if self.due.is_none_or(|due| now >= due) {
                    let at = ask();
                    self.due = Some(now + if at.is_some() { PROBE } else { RETRY });
                    if at.is_some() {
                        (self.at, self.misses) = (at, 0);
                    } else {
                        self.misses = self.misses.saturating_add(1);
                        if self.misses == MISSES {
                            self.at = None;
                            say = Some(t!("VPN USA đang bật nhưng không ra được mạng", "VPN USA is on but has no internet"));
                        }
                    }
                }
                match &self.at {
                    Some(at) => Vpn::On(at.clone()),
                    None if self.misses >= MISSES => Vpn::Stuck,
                    None => Vpn::Busy,
                }
            }
        };
        (shown, say)
    }
}

fn run(orders: &Receiver<Order>, emit: &Emit) {
    let mut state = State::default();
    let mut told = None;
    loop {
        let (shown, say) = state.step(query(), Instant::now(), probe);
        let idle = matches!(shown, Vpn::Missing | Vpn::Off) && !state.watched;
        if told.as_ref() != Some(&shown) {
            emit(Event::Vpn(shown.clone()));
            told = Some(shown);
        }
        if let Some(say) = say {
            emit(Event::Say(say.into()));
        }
        // Đang tắt và không ai xem thì ngủ hẳn, không hỏi Windows theo nhịp.
        let order = if idle {
            orders.recv().map_err(|_| RecvTimeoutError::Disconnected)
        } else {
            orders.recv_timeout(LOOK)
        };
        match order {
            Ok(Order::Watch(on)) => state.watched = on,
            Ok(Order::Set(on)) => {
                state.wanted = false;
                let done = change(on);
                // Giao diện đã đổi trước khi biết kết quả, nên lần nào cũng báo lại.
                told = None;
                if done.is_err() {
                    let why = if query() == Service::Missing {
                        t!("Chưa cài cấu hình VPN USA", "VPN USA is not set up yet")
                    } else {
                        t!("Không đổi được VPN USA", "Could not change VPN USA")
                    };
                    emit(Event::Say(why.into()));
                } else {
                    state.wanted = on;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_country_and_rejects_anything_else() {
        assert_eq!(country("fl=1\nip=1.2.3.4\nloc=US\ntls=x\n").as_deref(), Some("US"));
        for bad in ["", "loc=", "loc=<html>", "loc=usa", "ip=US"] {
            assert_eq!(country(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_tunnel_goes_from_busy_to_a_country_and_reports_drops_once() {
        let mut s = State::default();
        let t0 = Instant::now();
        let at = |n| t0 + Duration::from_secs(n);
        let us = || Some("US".to_string());
        let never = || -> Option<String> { panic!("chưa tới lúc hỏi") };
        assert_eq!(s.step(Service::Missing, t0, never), (Vpn::Missing, None));
        assert_eq!(s.step(Service::Stopped, t0, never), (Vpn::Off, None));
        assert_eq!(s.step(Service::Pending, t0, never), (Vpn::Busy, None));
        assert_eq!(s.step(Service::Running, t0, || None), (Vpn::Busy, None));
        assert_eq!(s.step(Service::Running, at(4), us), (Vpn::On("US".into()), None));
        assert_eq!(s.step(Service::Running, at(10), never), (Vpn::On("US".into()), None));
        // Hụt một hai lần thì giữ nguyên, ba lần mới báo và chỉ báo một lần.
        assert_eq!(s.step(Service::Running, at(70), || None).0, Vpn::On("US".into()));
        assert_eq!(s.step(Service::Running, at(75), || None).0, Vpn::On("US".into()));
        let (shown, say) = s.step(Service::Running, at(80), || None);
        assert!(shown == Vpn::Stuck && say.is_some());
        assert_eq!(s.step(Service::Running, at(85), || None), (Vpn::Stuck, None));
        assert_eq!(s.step(Service::Running, at(90), us), (Vpn::On("US".into()), None));
        assert!(s.step(Service::Stopped, at(91), never).1.is_some(), "tự ngắt thì báo");
        assert_eq!(s.step(Service::Stopped, at(92), never), (Vpn::Off, None));
        // Tự tay tắt thì `wanted` đã được bỏ trước.
        s.step(Service::Running, at(100), us);
        s.wanted = false;
        assert_eq!(s.step(Service::Stopped, at(101), never), (Vpn::Off, None));
    }

    #[test]
    #[ignore = "cần mạng"]
    fn asks_the_real_country() {
        println!("REAL {:?} {:?}", query(), probe());
        assert!(probe().is_some());
    }
}
