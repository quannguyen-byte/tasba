//! Nguồn dữ liệu cho nhóm ngày giờ: múi giờ thế giới (tính DST qua Windows), theo dõi nghỉ mắt và lịch ICS.
//!
//! Không tạo luồng thường trực: dùng `Worker::every` và `worker::aside`.
//! Không ghi log, không ghi file cho địa chỉ lịch hay nội dung sự kiện.

use pilune_core::t;
use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use pilune_core::config::Config;
use pilune_core::data::Unix;
use pilune_core::msg::{Emit, Event};
use pilune_core::settings;
use pilune_core::widget::ics::{self, CalendarEvent, LocalDateTime};
use pilune_core::widget::{Data, time, zones};
use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::System::SystemInformation::{GetSystemTime, GetTickCount};
use windows::Win32::System::Time::{
    DYNAMIC_TIME_ZONE_INFORMATION, EnumDynamicTimeZoneInformation, FileTimeToSystemTime,
    SystemTimeToFileTime, SystemTimeToTzSpecificLocalTimeEx, TzSpecificLocalTimeToSystemTimeEx,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};

use super::{Ctx, Source};
use crate::http;
use crate::secrets;
use crate::worker::{self, PollHandle, Worker};

/// 15 phút tính lại độ lệch múi giờ một lần (450 nhịp 2 giây).
const ZONES_EVERY: u32 = 450;
/// 30 giây kiểm tra thời gian rời chuột phím một lần (15 nhịp 2 giây).
const BREAK_EVERY: u32 = 15;
const BREAK_AWAY_MS: u32 = 5 * 60 * 1_000;

/// Tải lịch ICS 15 phút một lần, tối đa 5 MB, hạn giờ 20 giây cho mỗi nguồn.
const CAL_INTERVAL: Duration = Duration::from_secs(15 * 60);
/// Nhịp 2 giây mà cách nhau quá chừng này thì máy vừa ngủ dậy, không phải luồng nền đang bận việc khác.
const CAL_RESUME_GAP: Duration = Duration::from_secs(60);
const CAL_LIMIT: usize = 5 * 1024 * 1024;
const CAL_TIMEOUT: Duration = Duration::from_secs(20);
/// Chênh lệch giữa gốc FILETIME (1/1/1601) và gốc Unix (1/1/1970) tính bằng giây.
const EPOCH_DIFF_SECS: i64 = 11_644_473_600;
const TICKS_PER_SEC: i64 = 10_000_000;

/// Bảng mọi múi giờ động trên Windows, đọc một lần duy nhất.
fn all_zones() -> &'static HashMap<String, DYNAMIC_TIME_ZONE_INFORMATION> {
    static MAP: OnceLock<HashMap<String, DYNAMIC_TIME_ZONE_INFORMATION>> = OnceLock::new();
    MAP.get_or_init(|| {
        let mut map = HashMap::new();
        let mut idx = 0u32;
        loop {
            let mut info = DYNAMIC_TIME_ZONE_INFORMATION::default();
            // SAFETY: `info` là vùng ghi hợp lệ do hàm khởi tạo và điền từng mục theo `idx`.
            let code = unsafe { EnumDynamicTimeZoneInformation(idx, &mut info) };
            if code != 0 {
                break;
            }
            let end = info.TimeZoneKeyName.iter().position(|&c| c == 0).unwrap_or(info.TimeZoneKeyName.len());
            let key = String::from_utf16_lossy(&info.TimeZoneKeyName[..end]);
            if !key.is_empty() {
                map.insert(key, info);
            }
            idx = idx.saturating_add(1);
        }
        map
    })
}

fn filetime_ticks(st: &SYSTEMTIME) -> Option<i64> {
    let mut ft = FILETIME::default();
    // SAFETY: `st` và `ft` đều là con trỏ hợp lệ sống qua lời gọi.
    unsafe { SystemTimeToFileTime(st, &mut ft).ok()? };
    Some(((u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime)) as i64)
}

fn unix_to_systemtime(unix: Unix) -> Option<SYSTEMTIME> {
    let ticks = unix.checked_add(EPOCH_DIFF_SECS)?.checked_mul(TICKS_PER_SEC)?;
    if ticks < 0 {
        return None;
    }
    let u = ticks as u64;
    let ft = FILETIME { dwLowDateTime: u as u32, dwHighDateTime: (u >> 32) as u32 };
    let mut st = SYSTEMTIME::default();
    // SAFETY: `ft` và `st` đều hợp lệ suốt lời gọi.
    unsafe { FileTimeToSystemTime(&ft, &mut st).ok()? };
    Some(st)
}

fn systemtime_to_unix(st: &SYSTEMTIME) -> Option<Unix> {
    Some(filetime_ticks(st)?.div_euclid(TICKS_PER_SEC) - EPOCH_DIFF_SECS)
}

fn utc_now_systemtime() -> SYSTEMTIME {
    // SAFETY: Không có điều kiện đầu vào; Windows trả về giờ UTC hiện tại.
    unsafe { GetSystemTime() }
}

/// Độ lệch phút so với UTC của giờ địa phương trên máy tại thời điểm `utc`.
pub(crate) fn local_offset_at(utc: &SYSTEMTIME) -> Option<i16> {
    let mut local = SYSTEMTIME::default();
    // SAFETY: `None` yêu cầu Windows dùng múi giờ hiện tại của máy; cả hai con trỏ hợp lệ.
    unsafe { SystemTimeToTzSpecificLocalTimeEx(None, utc, &mut local).ok()? };
    let diff = (filetime_ticks(&local)? - filetime_ticks(utc)?) / 600_000_000;
    i16::try_from(diff).ok()
}

/// Tính độ lệch phút so với UTC của một mã múi giờ Windows tại thời điểm UTC cho trước (có tính giờ mùa hè).
pub(crate) fn zone_offset_at(tz_key: &str, utc: &SYSTEMTIME) -> Option<i16> {
    let info = all_zones().get(tz_key)?;
    let mut local = SYSTEMTIME::default();
    // SAFETY: `info`, `utc` và `local` đều là con trỏ hợp lệ sống suốt lời gọi.
    unsafe { SystemTimeToTzSpecificLocalTimeEx(Some(info), utc, &mut local).ok()? };
    let diff = (filetime_ticks(&local)? - filetime_ticks(utc)?) / 600_000_000;
    i16::try_from(diff).ok()
}

/// Đổi ngày giờ địa phương thuộc múi giờ Windows `win_tz` (`None` là giờ máy) sang `Unix`, có tính DST.
pub(crate) fn tz_local_to_unix(win_tz: Option<&str>, dt: LocalDateTime) -> Option<Unix> {
    if win_tz == Some("UTC") {
        let dn = time::day_number(dt.year, dt.month, dt.day);
        return Some(
            dn * 86_400 + i64::from(dt.hour) * 3_600 + i64::from(dt.minute) * 60 + i64::from(dt.second),
        );
    }
    let st = SYSTEMTIME {
        wYear: u16::try_from(dt.year).ok()?,
        wMonth: u16::from(dt.month),
        wDay: u16::from(dt.day),
        wHour: u16::from(dt.hour),
        wMinute: u16::from(dt.minute),
        wSecond: u16::from(dt.second),
        ..Default::default()
    };
    let tz_ptr = match win_tz {
        Some(key) => Some(all_zones().get(key)? as *const DYNAMIC_TIME_ZONE_INFORMATION),
        None => None,
    };
    let mut utc = SYSTEMTIME::default();
    // SAFETY: `tz_ptr` trỏ tới bảng tĩnh sống suốt tiến trình (hoặc `None`), `st` và `utc` hợp lệ.
    unsafe { TzSpecificLocalTimeToSystemTimeEx(tz_ptr, &st, &mut utc).ok()? };
    systemtime_to_unix(&utc)
}

/// Đổi `Unix` sang `(day_number, hour, minute)` theo giờ địa phương của máy (có tính DST).
fn unix_to_local_host(unix: Unix) -> (i64, u8, u8) {
    if let Some(utc) = unix_to_systemtime(unix) {
        let mut local = SYSTEMTIME::default();
        // SAFETY: `None` dùng múi giờ hiện tại của máy; `utc` và `local` hợp lệ.
        if unsafe { SystemTimeToTzSpecificLocalTimeEx(None, &utc, &mut local) }.is_ok() {
            let dn = time::day_number(i32::from(local.wYear), local.wMonth as u8, local.wDay as u8);
            return (dn, local.wHour as u8, local.wMinute as u8);
        }
    }
    let day = unix.div_euclid(86_400);
    let rem = unix.rem_euclid(86_400);
    (day, (rem / 3_600) as u8, ((rem % 3_600) / 60) as u8)
}

fn emit_zone_offsets(names: &[String], emit: &Emit) {
    let utc = utc_now_systemtime();
    let local = local_offset_at(&utc).unwrap_or(420);
    let offset = |c: &zones::City| zone_offset_at(c.tz, &utc).unwrap_or(c.offset);
    // Danh sách chọn trong Cài đặt cần giờ của mọi nơi; tên trong cấu hình có thể viết khác đi một chút.
    let known = zones::CITIES.iter().map(|c| (c.name.to_string(), offset(c)));
    let written = names.iter().filter_map(|n| Some((n.clone(), offset(zones::find(n)?))));
    let cities = known.chain(written).collect();
    emit(Event::Widget(Data::Time(time::Data::ZoneOffsets { local, cities })));
}

pub(super) fn read_zones(ctx: &Ctx) {
    let (emit, names) = (ctx.emit.clone(), ctx.config.world_clock.places.clone());
    ctx.worker.run(move || emit_zone_offsets(&names, &emit));
}

struct ZonesSource {
    worker: Worker,
    emit: Emit,
    names: Arc<Mutex<Vec<String>>>,
    _poll: PollHandle,
}

impl Source for ZonesSource {
    fn config(&mut self, config: &Config) {
        let next = config.world_clock.places.clone();
        let mut cur = self.names.lock().unwrap();
        if *cur == next {
            return;
        }
        *cur = next.clone();
        drop(cur);
        let emit = self.emit.clone();
        self.worker.run(move || emit_zone_offsets(&next, &emit));
    }
}

pub fn start_zones(ctx: &Ctx) -> Box<dyn Source> {
    let names = Arc::new(Mutex::new(ctx.config.world_clock.places.clone()));
    let n = names.clone();
    let emit = ctx.emit.clone();
    let poll = ctx.worker.every(ZONES_EVERY, move || {
        let list = n.lock().unwrap().clone();
        emit_zone_offsets(&list, &emit);
    });
    Box::new(ZonesSource { worker: ctx.worker.clone(), emit: ctx.emit.clone(), names, _poll: poll })
}

// ---- Nghỉ mắt ----

fn still_ms() -> u32 {
    let mut info = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    // SAFETY: `info` có kích thước đúng và chỉ được ghi trong lời gọi.
    unsafe { if GetLastInputInfo(&mut info).as_bool() { GetTickCount().wrapping_sub(info.dwTime) } else { 0 } }
}

struct BreaksSource {
    _poll: PollHandle,
}

impl Source for BreaksSource {}

pub fn start_breaks(ctx: &Ctx) -> Box<dyn Source> {
    let emit = ctx.emit.clone();
    let mut last_tick = Instant::now();
    let mut resting = 0;
    let poll = ctx.worker.every(BREAK_EVERY, move || {
        let now = Instant::now();
        let gap = now.saturating_duration_since(last_tick);
        last_tick = now;
        let idle = still_ms();
        // Khoảng trống >= 5 phút nghĩa là máy vừa ngủ hoặc khoá màn hình đủ lâu để tính là đã nghỉ.
        let away_ms = if gap >= Duration::from_millis(u64::from(BREAK_AWAY_MS)) {
            gap.as_millis().min(u32::MAX as u128) as u32
        } else {
            idle
        };
        // Chỉ báo lúc bắt đầu nghỉ và lúc trở lại, không đánh thức giao diện suốt thời gian vắng mặt.
        let was = std::mem::replace(&mut resting, if away_ms >= BREAK_AWAY_MS { away_ms } else { 0 });
        if (was == 0) != (resting == 0) || gap >= Duration::from_millis(u64::from(BREAK_AWAY_MS)) {
            emit(Event::Widget(Data::Time(time::Data::BreakIdle(was.max(resting)))));
        }
    });
    Box::new(BreaksSource { _poll: poll })
}

// ---- Tải ICS ----

pub(crate) enum FetchReply {
    NotModified,
    Ok { body: Vec<u8>, etag: Option<String> },
}

/// Hỏi file lịch, kèm `etag` của lần trước để khỏi tải lại khi chưa có gì mới.
pub(crate) fn fetch_ics(url: &str, etag: Option<&str>, limit: usize, timeout: Duration) -> io::Result<FetchReply> {
    let since: Vec<(&str, &str)> = etag.map(|t| ("If-None-Match", t)).into_iter().collect();
    let reply = http::send("GET", url, &since, None, limit, timeout, http::Redirects::Follow)?;
    match reply.status {
        304 => Ok(FetchReply::NotModified),
        200..=299 => Ok(FetchReply::Ok { body: reply.body, etag: reply.etag }),
        _ => Err(io::Error::other(t!("máy chủ lịch báo lỗi", "Calendar server error"))),
    }
}

// ---- Nguồn lịch ICS ----

#[derive(Default)]
struct CachedFeed {
    /// Địa chỉ và ngày lúc đọc. Khác đi thì phải tải lại từ đầu, vì lịch lặp chỉ được trải quanh ngày đó.
    url: String,
    day: i64,
    etag: Option<String>,
    events: Vec<CalendarEvent>,
}

#[derive(Default)]
struct CalShared {
    names: Vec<String>,
    cache: HashMap<String, CachedFeed>,
    dirty: bool,
    /// Lần đọc trước có lịch nào lỗi không.
    failed: bool,
}

fn today_day_host() -> i64 {
    let utc = utc_now_systemtime();
    let mut local = SYSTEMTIME::default();
    // SAFETY: `None` dùng múi giờ hiện tại của máy; `utc` và `local` hợp lệ.
    if unsafe { SystemTimeToTzSpecificLocalTimeEx(None, &utc, &mut local) }.is_ok() {
        time::day_number(i32::from(local.wYear), local.wMonth as u8, local.wDay as u8)
    } else {
        time::day_number(i32::from(utc.wYear), utc.wMonth as u8, utc.wDay as u8)
    }
}

fn refresh_calendars(shared: &Arc<Mutex<CalShared>>, dead: &Arc<AtomicBool>, emit: &Emit) {
    let (names, forced) = {
        let mut st = shared.lock().unwrap();
        let forced = std::mem::take(&mut st.dirty);
        let names = st.names.clone();
        st.cache.retain(|k, _| names.contains(k));
        (names, forced)
    };

    if names.is_empty() {
        if !dead.load(Ordering::Acquire) {
            emit(Event::Widget(Data::Time(time::Data::Calendar { events: Vec::new(), failed: false })));
        }
        return;
    }

    let today = today_day_host();
    let mut failed = false;
    let mut updates: Vec<(String, CachedFeed)> = Vec::new();

    for name in names {
        if dead.load(Ordering::Acquire) {
            return;
        }
        let Some(url) = secrets::get(settings::CALENDARS, &name) else {
            failed = true;
            continue;
        };
        let etag = {
            let st = shared.lock().unwrap();
            st.cache.get(&name).filter(|c| c.url == url && c.day == today).and_then(|c| c.etag.clone())
        };
        match fetch_ics(&url, etag.as_deref(), CAL_LIMIT, CAL_TIMEOUT) {
            Ok(FetchReply::NotModified) => {}
            Ok(FetchReply::Ok { body, etag }) => {
                let text = String::from_utf8_lossy(&body);
                let events = ics::parse_and_expand(&text, &name, today, &tz_local_to_unix, &unix_to_local_host);
                updates.push((name, CachedFeed { url, day: today, etag, events }));
            }
            Err(_) => {
                failed = true;
            }
        }
    }

    if dead.load(Ordering::Acquire) {
        return;
    }

    let merged: Vec<CalendarEvent> = {
        let mut st = shared.lock().unwrap();
        // Máy chủ báo không có gì mới thì giao diện cũng không cần dựng lại.
        if !forced && updates.is_empty() && st.failed == failed {
            return;
        }
        st.failed = failed;
        for (name, feed) in updates {
            if st.names.contains(&name) {
                st.cache.insert(name, feed);
            }
        }
        let mut all: Vec<CalendarEvent> = st
            .names
            .iter()
            .filter_map(|n| st.cache.get(n))
            .flat_map(|c| c.events.iter().cloned())
            .collect();
        all.sort_by(|a, b| {
            a.start_unix
                .cmp(&b.start_unix)
                .then_with(|| b.all_day.cmp(&a.all_day))
                .then_with(|| a.title.cmp(&b.title))
        });
        all
    };

    if !dead.load(Ordering::Acquire) {
        emit(Event::Widget(Data::Time(time::Data::Calendar { events: merged, failed })));
    }
}

struct CalendarSource {
    shared: Arc<Mutex<CalShared>>,
    dead: Arc<AtomicBool>,
    _poll: PollHandle,
}

impl Drop for CalendarSource {
    fn drop(&mut self) {
        self.dead.store(true, Ordering::Release);
    }
}

impl Source for CalendarSource {
    fn config(&mut self, config: &Config) {
        let mut st = self.shared.lock().unwrap();
        if st.names != config.calendar.sources {
            st.names = config.calendar.sources.clone();
            st.dirty = true;
        }
    }

    fn secret(&mut self, owner: &str) {
        if owner == settings::CALENDARS {
            self.shared.lock().unwrap().dirty = true;
        }
    }
}

pub fn start_calendar(ctx: &Ctx) -> Box<dyn Source> {
    let shared = Arc::new(Mutex::new(CalShared {
        names: ctx.config.calendar.sources.clone(),
        cache: HashMap::new(),
        dirty: true,
        failed: false,
    }));
    let dead = Arc::new(AtomicBool::new(false));
    let in_flight = Arc::new(AtomicBool::new(false));

    let s = shared.clone();
    let d = dead.clone();
    let emit = ctx.emit.clone();
    let mut last_tick: Option<Instant> = None;
    let mut last_fetch: Option<Instant> = None;

    let poll = ctx.worker.every(1, move || {
        if d.load(Ordering::Acquire) {
            return;
        }
        let now = Instant::now();
        let resumed = last_tick.is_some_and(|p| now.saturating_duration_since(p) >= CAL_RESUME_GAP);
        last_tick = Some(now);
        let dirty = s.lock().unwrap().dirty;
        let due = dirty || resumed || last_fetch.is_none_or(|p| now.saturating_duration_since(p) >= CAL_INTERVAL);
        if !due || in_flight.swap(true, Ordering::AcqRel) {
            return;
        }
        last_fetch = Some(now);
        let s = s.clone();
        let d = d.clone();
        let emit = emit.clone();
        let busy = in_flight.clone();
        worker::aside(move || {
            struct Reset(Arc<AtomicBool>);
            impl Drop for Reset {
                fn drop(&mut self) {
                    self.0.store(false, Ordering::Release);
                }
            }
            let _reset = Reset(busy);
            refresh_calendars(&s, &d, &emit);
        });
    });

    Box::new(CalendarSource { shared, dead, _poll: poll })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pilune_core::widget::zones;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn fetch_ics_sends_etag_handles_304_and_enforces_size_limit() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            for i in 0..3 {
                let Ok((mut s, _)) = listener.accept() else { break };
                let mut buf = [0u8; 2048];
                let n = s.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                if i == 0 {
                    let resp = "HTTP/1.1 200 OK\r\nETag: \"v1\"\r\nContent-Length: 15\r\nConnection: close\r\n\r\nBEGIN:VCALENDAR";
                    let _ = s.write_all(resp.as_bytes());
                } else if i == 1 {
                    let resp = if req.contains("If-None-Match: \"v1\"") {
                        "HTTP/1.1 304 Not Modified\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n"
                    } else {
                        "HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\nbad"
                    };
                    let _ = s.write_all(resp.as_bytes());
                } else {
                    let resp = "HTTP/1.1 200 OK\r\nContent-Length: 20\r\nConnection: close\r\n\r\n01234567890123456789";
                    let _ = s.write_all(resp.as_bytes());
                }
            }
        });
        let url = format!("http://127.0.0.1:{port}/cal.ics");
        let r1 = fetch_ics(&url, None, 1024, Duration::from_secs(3)).unwrap();
        let FetchReply::Ok { body, etag } = r1 else { panic!("phải trả 200") };
        assert_eq!(body, b"BEGIN:VCALENDAR");
        assert_eq!(etag.as_deref(), Some("\"v1\""));

        let r2 = fetch_ics(&url, etag.as_deref(), 1024, Duration::from_secs(3)).unwrap();
        assert!(matches!(r2, FetchReply::NotModified));

        let r3 = fetch_ics(&url, None, 10, Duration::from_secs(3));
        assert!(r3.is_err(), "vượt giới hạn byte phải báo lỗi");
    }

    #[test]
    fn every_city_timezone_resolves_and_handles_dst_on_windows() {
        let winter = SYSTEMTIME { wYear: 2026, wMonth: 1, wDay: 15, wHour: 12, ..Default::default() };
        let summer = SYSTEMTIME { wYear: 2026, wMonth: 7, wDay: 15, wHour: 12, ..Default::default() };

        assert_eq!(zone_offset_at("GMT Standard Time", &winter), Some(0));
        assert_eq!(zone_offset_at("GMT Standard Time", &summer), Some(60));
        assert_eq!(zone_offset_at("Pacific Standard Time", &winter), Some(-480));
        assert_eq!(zone_offset_at("Pacific Standard Time", &summer), Some(-420));
        assert_eq!(zone_offset_at("SE Asia Standard Time", &winter), Some(420));
        assert_eq!(zone_offset_at("Tokyo Standard Time", &summer), Some(540));

        // Đổi giờ địa phương ở Mỹ (có DST) sang Unix.
        let win_u = tz_local_to_unix(
            Some("Pacific Standard Time"),
            LocalDateTime { year: 2026, month: 1, day: 15, hour: 9, minute: 0, second: 0 },
        )
        .unwrap();
        let sum_u = tz_local_to_unix(
            Some("Pacific Standard Time"),
            LocalDateTime { year: 2026, month: 7, day: 15, hour: 9, minute: 0, second: 0 },
        )
        .unwrap();
        // 09:00 PST (UTC-8) là 17:00 UTC; 09:00 PDT (UTC-7) là 16:00 UTC.
        assert_eq!(win_u.rem_euclid(86_400), 17 * 3_600);
        assert_eq!(sum_u.rem_euclid(86_400), 16 * 3_600);

        assert!(!zones::CITIES.is_empty());
        for city in zones::CITIES {
            assert!(
                zone_offset_at(city.tz, &winter).is_some(),
                "mã múi giờ Windows không hợp lệ cho {}: {}",
                city.name,
                city.tz
            );
        }
    }
}
