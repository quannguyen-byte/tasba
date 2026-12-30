//! Nguồn tỷ giá tiền tệ từ jsDelivr (`@fawazahmed0/currency-api`).

use pilune_core::{t, tf};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pilune_core::config::{Config, MoneyConfig};
use pilune_core::data::Unix;
use pilune_core::msg::{Emit, Event};
use pilune_core::widget::online::{self, MoneyPoint, MoneyReport};
use pilune_core::widget::{Data, time};

use super::weather::{BusyGuard, Retry, load_json, save_json, unix_now};
use super::{Ctx, Source};
use crate::http;
use crate::worker::{self, PollHandle};

const INTERVAL_SECS: Unix = 86_400;
const TIMEOUT: Duration = Duration::from_secs(12);
const LIMIT: usize = 256 * 1024;

struct Inner {
    cfg: MoneyConfig,
    cached: Option<MoneyReport>,
    retry: Retry,
    dirty: bool,
}

struct Shared {
    inner: Mutex<Inner>,
    busy: Arc<AtomicBool>,
    dead: AtomicBool,
    cache_path: PathBuf,
    emit: Emit,
}

pub struct Money {
    shared: Arc<Shared>,
    _poll: PollHandle,
}

impl Drop for Money {
    fn drop(&mut self) {
        self.shared.dead.store(true, Ordering::Release);
    }
}

impl Money {
    pub fn start(ctx: &Ctx) -> Self {
        let cache_path = ctx.local.join("money.json");
        let cfg = ctx.config.currency.clone();
        let base_upper = sanitize_code(&cfg.from, "usd").to_ascii_uppercase();
        let target_upper = sanitize_code(&cfg.to, "vnd").to_ascii_uppercase();

        let mut cached = None;
        let mut last_ok = 0;
        if let Some(c) = load_json::<MoneyReport>(&cache_path)
            && c.base == base_upper
            && c.rates.contains_key(&target_upper)
        {
            (ctx.emit)(Event::Widget(Data::Online(online::Data::Money(Some(c.clone()), None))));
            if c.history.len() >= 10 {
                last_ok = c.read_at;
            }
            cached = Some(c);
        }

        let shared = Arc::new(Shared {
            inner: Mutex::new(Inner { cfg, cached, retry: Retry::new(INTERVAL_SECS, last_ok), dirty: false }),
            busy: Arc::new(AtomicBool::new(false)),
            dead: AtomicBool::new(false),
            cache_path,
            emit: ctx.emit.clone(),
        });

        let s = shared.clone();
        let poll = ctx.worker.every(30, move || {
            if s.dead.load(Ordering::Acquire) {
                return;
            }
            let due = {
                let st = s.inner.lock().unwrap();
                st.dirty || st.retry.due(unix_now())
            };
            if due {
                fetch_aside(&s);
            }
        });
        Self { shared, _poll: poll }
    }
}

impl Source for Money {
    fn config(&mut self, config: &Config) {
        let next = &config.currency;
        let should_fetch = {
            let mut st = self.shared.inner.lock().unwrap();
            if st.cfg == *next {
                return;
            }
            st.cfg = next.clone();
            st.dirty = true;
            st.retry.reset();
            true
        };
        if should_fetch {
            fetch_aside(&self.shared);
        }
    }
}

fn keep_codes(base_upper: &str, target_upper: &str) -> Vec<String> {
    let mut keep: Vec<String> = online::money::QUICK.iter().map(|&(c, _)| c.to_string()).collect();
    for code in [base_upper, target_upper] {
        if !keep.iter().any(|c| c == code) {
            keep.push(code.to_string());
        }
    }
    keep
}

fn fetch_aside(shared: &Arc<Shared>) {
    if shared.busy.swap(true, Ordering::AcqRel) {
        return;
    }
    let s = shared.clone();
    worker::aside(move || {
        let _guard = BusyGuard(s.busy.clone());
        for _ in 0..3 {
            if s.dead.load(Ordering::Acquire) {
                return;
            }
            let (cfg, prev) = {
                let mut st = s.inner.lock().unwrap();
                st.dirty = false;
                (st.cfg.clone(), st.cached.clone())
            };

            let base = sanitize_code(&cfg.from, "usd");
            let base_upper = base.to_ascii_uppercase();
            let target_upper = sanitize_code(&cfg.to, "vnd").to_ascii_uppercase();
            let keep = keep_codes(&base_upper, &target_upper);
            let prev = prev.filter(|p| p.base == base_upper);

            let latest_url = format!(
                "https://cdn.jsdelivr.net/npm/@fawazahmed0/currency-api@latest/v1/currencies/{base}.json"
            );
            let latest = get_ok(&latest_url).and_then(|b| parse_currency(&base, &b, &keep));

            if s.dead.load(Ordering::Acquire) {
                return;
            }

            let Ok((latest_date, latest_rates)) = latest else {
                let err = latest.unwrap_err();
                let stale = prev.map(|mut p| {
                    p.stale = true;
                    p
                });
                let emit_err = stale.is_none().then_some(err);
                let again = {
                    let mut st = s.inner.lock().unwrap();
                    if st.cfg == cfg {
                        st.retry.fail(unix_now());
                        let dirty = st.dirty;
                        drop(st);
                        (s.emit)(Event::Widget(Data::Online(online::Data::Money(stale, emit_err))));
                        dirty
                    } else {
                        true
                    }
                };
                if again {
                    continue;
                }
                break;
            };

            let dates = history_dates(&latest_date);
            let mut by_date: BTreeMap<String, BTreeMap<String, f64>> = BTreeMap::new();
            if let Some(old) = &prev {
                for pt in &old.history {
                    if dates.contains(&pt.date) && pt.rates.contains_key(&target_upper) {
                        by_date.insert(pt.date.clone(), pt.rates.clone());
                    }
                }
            }
            by_date.insert(latest_date.clone(), latest_rates.clone());

            let build_report = |map: &BTreeMap<String, BTreeMap<String, f64>>| MoneyReport {
                base: base_upper.clone(),
                date: latest_date.clone(),
                read_at: unix_now(),
                stale: false,
                rates: latest_rates.clone(),
                history: dates
                    .iter()
                    .filter_map(|d| Some(MoneyPoint { date: d.clone(), rates: map.get(d)?.clone() }))
                    .collect(),
            };

            // Gửi ngay bản mới nhất để thanh và thẻ hiện nhanh, rồi mới tải các ngày còn thiếu.
            let initial = build_report(&by_date);
            save_json(&s.cache_path, &initial);
            {
                let mut st = s.inner.lock().unwrap();
                st.retry.ok(unix_now());
                st.cached = Some(initial.clone());
            }
            (s.emit)(Event::Widget(Data::Online(online::Data::Money(Some(initial), None))));

            let mut added = false;
            for d in &dates {
                if by_date.contains_key(d) {
                    continue;
                }
                if s.dead.load(Ordering::Acquire) || s.inner.lock().unwrap().dirty {
                    break;
                }
                let url = format!(
                    "https://cdn.jsdelivr.net/npm/@fawazahmed0/currency-api@{d}/v1/currencies/{base}.json"
                );
                if let Ok(body) = get_ok(&url)
                    && let Ok((_, rates)) = parse_currency(&base, &body, &keep)
                {
                    by_date.insert(d.clone(), rates);
                    added = true;
                }
            }

            if s.dead.load(Ordering::Acquire) {
                return;
            }
            if added {
                let full = build_report(&by_date);
                save_json(&s.cache_path, &full);
                let mut st = s.inner.lock().unwrap();
                st.cached = Some(full.clone());
                drop(st);
                (s.emit)(Event::Widget(Data::Online(online::Data::Money(Some(full), None))));
            }

            if !s.inner.lock().unwrap().dirty {
                break;
            }
        }
    });
}

fn get_ok(url: &str) -> Result<Vec<u8>, String> {
    let reply = http::get(url, LIMIT, TIMEOUT).map_err(|e| e.to_string())?;
    if (200..=299).contains(&reply.status) {
        Ok(reply.body)
    } else {
        Err(tf!("mã HTTP {}", "HTTP {}", reply.status))
    }
}

/// Chỉ nhận mã chữ và số dài 1 tới 10 ký tự để tránh ghép chuỗi lạ vào URL.
pub fn sanitize_code(raw: &str, fallback: &str) -> String {
    let s = raw.trim().to_ascii_lowercase();
    if !s.is_empty() && s.len() <= 10 && s.bytes().all(|b| b.is_ascii_alphanumeric()) {
        s
    } else {
        fallback.to_ascii_lowercase()
    }
}

/// Chia 30 ngày kết thúc tại `latest_iso` (`YYYY-MM-DD`) thành 10 mốc tăng dần.
pub fn history_dates(latest_iso: &str) -> Vec<String> {
    let Some(end_day) = parse_iso_day(latest_iso) else {
        return vec![latest_iso.to_string()];
    };
    (0..10)
        .map(|i| {
            let offset = (30 * (9 - i) + 4) / 9;
            let (y, m, d) = time::date_of(end_day - i64::from(offset));
            format!("{y:04}-{m:02}-{d:02}")
        })
        .collect()
}

fn parse_iso_day(iso: &str) -> Option<i64> {
    let mut parts = iso.split('-');
    let y: i32 = parts.next()?.parse().ok()?;
    let m: u8 = parts.next()?.parse().ok()?;
    let d: u8 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    Some(time::day_number(y, m, d))
}

pub fn parse_currency(base: &str, bytes: &[u8], keep: &[String]) -> Result<(String, BTreeMap<String, f64>), String> {
    let v: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|_| t!("dữ liệu tỷ giá không hợp lệ", "Invalid exchange rates").to_string())?;
    let date = v.get("date").and_then(|d| d.as_str()).unwrap_or("").to_string();
    let base_low = base.to_ascii_lowercase();
    let table = v
        .get(&base_low)
        .and_then(|o| o.as_object())
        .ok_or_else(|| t!("thiếu bảng tỷ giá", "Rates missing").to_string())?;

    let mut rates = BTreeMap::new();
    let base_up = base_low.to_ascii_uppercase();
    rates.insert(base_up, 1.0);
    for code in keep {
        let low = code.to_ascii_lowercase();
        if let Some(val) = table.get(&low).and_then(|x| x.as_f64())
            && val.is_finite()
            && val > 0.0
        {
            rates.insert(code.to_ascii_uppercase(), val);
        }
    }
    Ok((date, rates))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_ten_dates_over_thirty_days_and_sanitizes_codes() {
        assert_eq!(sanitize_code(" usd ", "usd"), "usd");
        assert_eq!(sanitize_code("XAU", "usd"), "xau");
        assert_eq!(sanitize_code("../bad", "usd"), "usd");

        let dates = history_dates("2026-12-24");
        assert_eq!(dates.len(), 10);
        assert_eq!(dates.first().map(String::as_str), Some("2026-11-24"));
        assert_eq!(dates.last().map(String::as_str), Some("2026-12-24"));
        assert!(dates.windows(2).all(|w| w[0] < w[1]), "ngày phải tăng dần");
    }

    #[test]
    fn parses_currency_api_json_and_keeps_requested_codes() {
        let json = br#"{"date":"2026-12-24","usd":{"vnd":26345.5,"eur":0.92,"xau":0.000277,"unused":123.0}}"#;
        let keep = ["USD", "VND", "EUR", "XAU"].map(String::from);
        let (date, rates) = parse_currency("usd", json, &keep).unwrap();
        assert_eq!(date, "2026-12-24");
        assert_eq!(rates.get("USD"), Some(&1.0));
        assert_eq!(rates.get("VND"), Some(&26345.5));
        assert_eq!(rates.get("XAU"), Some(&0.000277));
        assert!(!rates.contains_key("UNUSED"));
    }

    #[test]
    fn restores_matching_local_cache_on_start() {
        use std::sync::mpsc;

        let dir = std::env::temp_dir().join(format!("pilune-money-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut rates = BTreeMap::new();
        rates.insert("USD".into(), 1.0);
        rates.insert("VND".into(), 26_345.0);
        let history = (0..10)
            .map(|i| MoneyPoint { date: format!("2026-12-{:02}", 15 + i), rates: rates.clone() })
            .collect();
        let rep = MoneyReport {
            base: "USD".into(),
            date: "2026-12-24".into(),
            read_at: unix_now(),
            stale: false,
            rates,
            history,
        };
        save_json(&dir.join("money.json"), &rep);

        let (tx, rx) = mpsc::channel();
        let ctx = Ctx {
            worker: crate::worker::Worker::start(),
            emit: Arc::new(move |ev| {
                let _ = tx.send(ev);
            }),
            local: dir.clone(),
            config: Config::default(),
        };
        let _m = Money::start(&ctx);
        let ev = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(matches!(ev, Event::Widget(Data::Online(online::Data::Money(Some(r), None))) if r.rates.get("VND") == Some(&26_345.0)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "gọi mạng thật tới jsDelivr currency-api"]
    fn live_currency_api_smoke() {
        let keep = keep_codes("USD", "VND");
        let body = get_ok("https://cdn.jsdelivr.net/npm/@fawazahmed0/currency-api@latest/v1/currencies/usd.json").unwrap();
        let (date, rates) = parse_currency("usd", &body, &keep).unwrap();
        assert!(!date.is_empty());
        assert!(rates.get("VND").is_some_and(|&v| v > 10_000.0));
        assert!(rates.get("XAU").is_some_and(|&v| v > 0.0));

        let dates = history_dates(&date);
        let old_url = format!(
            "https://cdn.jsdelivr.net/npm/@fawazahmed0/currency-api@{}/v1/currencies/usd.json",
            dates[0]
        );
        let old_body = get_ok(&old_url).unwrap();
        let (_, old_rates) = parse_currency("usd", &old_body, &keep).unwrap();
        assert!(old_rates.contains_key("VND"));
    }
}
