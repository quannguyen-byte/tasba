//! Theo dõi server: hỏi từng địa chỉ mỗi phút.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use pilune_core::config::SiteConfig;
use pilune_core::data::{Site, Unix};
use pilune_core::msg::{Emit, Event};
use windows::Networking::Connectivity::{NetworkConnectivityLevel, NetworkInformation};

use crate::http;
use crate::status::ComGuard;
use crate::worker::{PollHandle, Worker};

const INTERVAL: Duration = Duration::from_secs(60);
const TIMEOUT: Duration = Duration::from_secs(10);
const HISTORY_MAX: usize = 16;
/// Nhịp `Worker::every(1)` chạy mỗi 2 giây; khoảng trống từ 4 giây trở lên nghĩa là máy vừa hết khoá hoặc ngủ dậy.
const RESUME_GAP: Duration = Duration::from_secs(4);

pub struct Sites {
    dead: Arc<AtomicBool>,
    _poll: Option<PollHandle>,
}

impl Drop for Sites {
    fn drop(&mut self) {
        self.dead.store(true, Ordering::Release);
    }
}

impl Sites {
    /// Danh sách trống thì không tạo luồng hay nhịp nào, chỉ gửi `Event::Sites(vec![])` một lần.
    pub fn start(worker: &Worker, list: Vec<SiteConfig>, emit: Emit) -> Self {
        let dead = Arc::new(AtomicBool::new(false));
        if list.is_empty() {
            emit(Event::Sites(Vec::new()));
            return Self { dead, _poll: None };
        }
        let tracker = Tracker::new(&list);
        emit(Event::Sites(tracker.sites.clone()));
        let state = Arc::new(Mutex::new(tracker));
        let urls: Arc<[String]> = list.into_iter().map(|s| s.url).collect();
        let in_flight = Arc::new(AtomicBool::new(false));
        let mut schedule = Schedule::default();

        let dead_poll = dead.clone();
        let poll = worker.every(1, move || {
            if dead_poll.load(Ordering::Acquire) {
                return;
            }
            let now = Instant::now();
            let wall = SystemTime::now();
            if !schedule.should_probe(now, wall) {
                return;
            }
            if in_flight.swap(true, Ordering::AcqRel) {
                return;
            }
            schedule.mark_probed(now);
            let urls = urls.clone();
            let state = state.clone();
            let emit = emit.clone();
            let dead = dead_poll.clone();
            let busy = in_flight.clone();
            let spawned = thread::Builder::new().name("server".into()).spawn(move || {
                struct Reset(Arc<AtomicBool>);
                impl Drop for Reset {
                    fn drop(&mut self) {
                        self.0.store(false, Ordering::Release);
                    }
                }
                let _reset = Reset(busy);
                let results = probe_all(&urls);
                if dead.load(Ordering::Acquire) {
                    return;
                }
                // Chỉ hỏi trạng thái mạng Windows khi mọi địa chỉ đều hỏng cùng lúc.
                let online = !results.iter().all(Option::is_none) || windows_online();
                let snapshot = {
                    let mut tr = state.lock().unwrap();
                    tr.record(&results, unix_now(), online).then(|| tr.sites.clone())
                };
                if let Some(sites) = snapshot
                    && !dead.load(Ordering::Acquire)
                {
                    emit(Event::Sites(sites));
                }
            });
            if spawned.is_err() {
                in_flight.store(false, Ordering::Release);
            }
        });
        Self { dead, _poll: Some(poll) }
    }
}

#[derive(Default)]
struct Schedule {
    last_tick: Option<(Instant, SystemTime)>,
    last_probe: Option<Instant>,
}

impl Schedule {
    fn should_probe(&mut self, now: Instant, wall: SystemTime) -> bool {
        let resumed = self.last_tick.is_some_and(|(pi, pw)| {
            now.saturating_duration_since(pi) >= RESUME_GAP
                || wall.duration_since(pw).is_ok_and(|d| d >= RESUME_GAP)
        });
        self.last_tick = Some((now, wall));
        resumed || self.last_probe.is_none_or(|p| now.saturating_duration_since(p) >= INTERVAL)
    }

    fn mark_probed(&mut self, now: Instant) {
        self.last_probe = Some(now);
    }
}

fn is_alive(status: u16) -> bool {
    (200..=399).contains(&status) || matches!(status, 401 | 403 | 405)
}

fn site_host(url: &str) -> String {
    http::parse_url(url).map(|u| u.host_display()).unwrap_or_else(|_| url.trim().to_string())
}

fn unix_now() -> Unix {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as Unix)
}

fn probe_one(url: &str) -> Option<u32> {
    let start = Instant::now();
    let reply = http::get(url, 0, TIMEOUT).ok()?;
    is_alive(reply.status).then(|| start.elapsed().as_millis().min(u32::MAX as u128) as u32)
}

fn probe_all(urls: &[String]) -> Vec<Option<u32>> {
    if urls.len() <= 1 {
        return urls.iter().map(|u| probe_one(u)).collect();
    }
    thread::scope(|scope| {
        let handles: Vec<_> = urls.iter().map(|u| scope.spawn(move || probe_one(u))).collect();
        handles.into_iter().map(|h| h.join().ok().flatten()).collect()
    })
}

fn windows_online() -> bool {
    let _com = ComGuard::init();
    let Ok(profile) = NetworkInformation::GetInternetConnectionProfile() else {
        return false;
    };
    matches!(profile.GetNetworkConnectivityLevel(), Ok(NetworkConnectivityLevel::InternetAccess))
}

struct Tracker {
    sites: Vec<Site>,
    first_fail: Vec<Option<Unix>>,
}

impl Tracker {
    fn new(list: &[SiteConfig]) -> Self {
        let sites = list
            .iter()
            .map(|c| Site {
                name: c.name.clone(),
                url: c.url.clone(),
                host: site_host(&c.url),
                history: Vec::new(),
                down: None,
            })
            .collect();
        Self { first_fail: vec![None; list.len()], sites }
    }

    fn record(&mut self, results: &[Option<u32>], now: Unix, online: bool) -> bool {
        if results.len() != self.sites.len() || (!online && results.iter().all(Option::is_none)) {
            return false;
        }
        let before = self.sites.clone();
        for ((site, first), &res) in self.sites.iter_mut().zip(&mut self.first_fail).zip(results) {
            if site.history.len() == HISTORY_MAX {
                site.history.remove(0);
            }
            site.history.push(res);
            if res.is_some() {
                *first = None;
                site.down = None;
            } else if first.is_none() {
                *first = Some(now);
            } else if site.down.is_none() {
                site.down = *first;
            }
        }
        self.sites != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;

    fn cfg(name: &str, url: &str) -> SiteConfig {
        SiteConfig { name: name.into(), url: url.into() }
    }

    #[test]
    fn alive_codes_and_host_extraction() {
        for code in [200, 204, 301, 302, 399, 401, 403, 405] {
            assert!(is_alive(code), "{code} phải là sống");
        }
        for code in [199, 400, 404, 429, 500, 502, 503] {
            assert!(!is_alive(code), "{code} không phải là sống");
        }
        assert_eq!(site_host("https://api.web-app.dev/health"), "api.web-app.dev");
        assert_eq!(site_host("http://api.web-app.dev:8080/v1"), "api.web-app.dev:8080");
        assert_eq!(site_host("https://api.web-app.dev:443/"), "api.web-app.dev:443");
    }

    #[test]
    fn state_sequence_alive_fail_once_fail_twice_and_recover() {
        let mut tr = Tracker::new(&[cfg("api", "https://api.web-app.dev/health")]);
        assert!(tr.record(&[Some(45)], 100, true));
        assert_eq!(tr.sites[0].history, [Some(45)]);
        assert_eq!(tr.sites[0].down, None);

        // Hỏng lần đầu: chưa đặt `down`.
        assert!(tr.record(&[None], 160, true));
        assert_eq!(tr.sites[0].history, [Some(45), None]);
        assert_eq!(tr.sites[0].down, None);

        // Hỏng lần thứ hai liên tiếp: đặt `down` bằng giờ lần hỏng đầu.
        assert!(tr.record(&[None], 220, true));
        assert_eq!(tr.sites[0].history, [Some(45), None, None]);
        assert_eq!(tr.sites[0].down, Some(160));

        // Hỏng tiếp vẫn giữ mốc hỏng đầu.
        assert!(tr.record(&[None], 280, true));
        assert_eq!(tr.sites[0].down, Some(160));

        // Sống lại: xoá `down`.
        assert!(tr.record(&[Some(32)], 340, true));
        assert_eq!(tr.sites[0].down, None);
        assert_eq!(tr.sites[0].history.last(), Some(&Some(32)));

        // Giới hạn 16 lần gần nhất.
        for i in 0..20u32 {
            tr.record(&[Some(10 + i)], 400 + i64::from(i) * 60, true);
        }
        assert_eq!(tr.sites[0].history.len(), 16);
        assert_eq!(tr.sites[0].history[15], Some(29));
    }

    #[test]
    fn offline_all_failed_records_nothing() {
        let mut tr = Tracker::new(&[cfg("a", "https://a.test"), cfg("b", "https://b.test")]);
        assert!(tr.record(&[Some(20), Some(30)], 10, true));
        let before = tr.sites.clone();
        assert!(!tr.record(&[None, None], 70, false));
        assert_eq!(tr.sites, before);
    }

    #[test]
    fn schedule_probes_immediately_after_unlock_gap() {
        let t0 = Instant::now();
        let w0 = UNIX_EPOCH + Duration::from_secs(10_000);
        let mut s = Schedule::default();
        assert!(s.should_probe(t0, w0));
        s.mark_probed(t0);
        assert!(!s.should_probe(t0 + Duration::from_secs(2), w0 + Duration::from_secs(2)));
        // Hết khoá sau 8 giây (chưa đủ 60 giây) vẫn phải hỏi lại ngay.
        assert!(s.should_probe(t0 + Duration::from_secs(10), w0 + Duration::from_secs(10)));
    }

    #[test]
    fn empty_list_emits_once_and_live_probe_matches_order() {
        let w = Worker::start();
        let (tx, rx) = mpsc::channel();
        let _s = Sites::start(&w, vec![], Arc::new(move |ev| { let _ = tx.send(ev); }));
        let ev = rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(matches!(ev, Event::Sites(list) if list.is_empty()));

        let l1 = TcpListener::bind("127.0.0.1:0").unwrap();
        let l2 = TcpListener::bind("127.0.0.1:0").unwrap();
        let p1 = l1.local_addr().unwrap().port();
        let p2 = l2.local_addr().unwrap().port();
        for (l, resp) in [
            (l1, "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n"),
            (l2, "HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\n\r\n"),
        ] {
            thread::spawn(move || {
                if let Ok((mut s, _)) = l.accept() {
                    let mut buf = [0u8; 512];
                    let _ = s.read(&mut buf);
                    let _ = s.write_all(resp.as_bytes());
                }
            });
        }
        let (tx, rx) = mpsc::channel();
        let _live = Sites::start(
            &w,
            vec![cfg("one", &format!("http://127.0.0.1:{p1}/")), cfg("two", &format!("http://127.0.0.1:{p2}/"))],
            Arc::new(move |ev| { let _ = tx.send(ev); }),
        );
        let mut got = None;
        for _ in 0..4 {
            if let Ok(Event::Sites(list)) = rx.recv_timeout(Duration::from_secs(4))
                && list.len() == 2
                && !list[0].history.is_empty()
            {
                got = Some(list);
                break;
            }
        }
        let list = got.expect("phải nhận kết quả hỏi server");
        assert_eq!(list[0].name, "one");
        assert_eq!(list[0].host, format!("127.0.0.1:{p1}"));
        assert!(list[0].history[0].is_some());
        assert_eq!(list[1].name, "two");
        assert_eq!(list[1].history[0], None);
    }
}
