//! Nguồn Open-Meteo dùng chung cho thời tiết, không khí và mặt trời.

use pilune_core::{t, tf};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use pilune_core::config::{Config, WeatherConfig};
use pilune_core::data::Unix;
use pilune_core::msg::{Emit, Event};
use pilune_core::widget::Data;
use pilune_core::widget::online::{
    self, AirQuality, CityHit, DayWeather, Forecast, HourWeather, WeatherReport,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::{Ctx, Source};
use crate::http::{self, percent_encode};
use crate::worker::{self, PollHandle};

const INTERVAL_SECS: Unix = 30 * 60;
const OPEN_STALE_SECS: Unix = 10 * 60;
const RETRY_BASE_SECS: Unix = 60;
const TIMEOUT: Duration = Duration::from_secs(15);
const GEO_TIMEOUT: Duration = Duration::from_secs(10);
const FORECAST_LIMIT: usize = 512 * 1024;
const AIR_LIMIT: usize = 256 * 1024;
const GEO_LIMIT: usize = 128 * 1024;

static SEARCH_SEQ: AtomicU64 = AtomicU64::new(0);
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub(super) fn unix_now() -> Unix {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as Unix)
}

pub(super) fn load_json<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let bytes = fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub(super) fn save_json<T: Serialize>(path: &Path, val: &T) {
    let Ok(bytes) = serde_json::to_vec(val) else { return };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let n = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_added_extension(format!("{}.{n}.tmp", std::process::id()));
    if fs::write(&tmp, &bytes).is_ok() && fs::rename(&tmp, path).is_err() {
        let _ = fs::remove_file(&tmp);
    }
}

pub(super) struct BusyGuard(pub Arc<AtomicBool>);

impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Lịch thử lại khi mọi yêu cầu đều hỏng: 1, 2, 4, 8… phút (tối đa bằng khoảng thường), thành công thì về khoảng thường.
#[derive(Clone, Copy, Debug)]
pub(super) struct Retry {
    normal: Unix,
    next_at: Unix,
    fails: u32,
}

impl Retry {
    pub(super) fn new(normal: Unix, last_ok: Unix) -> Self {
        let next_at = if last_ok > 0 { last_ok.saturating_add(normal) } else { 0 };
        Self { normal, next_at, fails: 0 }
    }

    pub(super) fn due(&self, now: Unix) -> bool {
        now >= self.next_at
    }

    pub(super) fn ok(&mut self, now: Unix) {
        self.fails = 0;
        self.next_at = now.saturating_add(self.normal);
    }

    pub(super) fn fail(&mut self, now: Unix) {
        let delay = RETRY_BASE_SECS.saturating_mul(1_i64 << self.fails.min(20)).min(self.normal);
        self.fails = self.fails.saturating_add(1);
        self.next_at = now.saturating_add(delay);
    }

    pub(super) fn reset(&mut self) {
        self.fails = 0;
        self.next_at = 0;
    }
}

struct Inner {
    cfg: WeatherConfig,
    cached: Option<WeatherReport>,
    retry: Retry,
    dirty: bool,
}

impl Inner {
    fn refresh_on_open(&self, now: Unix) -> bool {
        !self.cfg.place.trim().is_empty()
            && (self.retry.fails == 0 || self.retry.due(now))
            && self.cached.as_ref().is_none_or(|c| now.saturating_sub(c.read_at) >= OPEN_STALE_SECS)
    }
}

struct Shared {
    inner: Mutex<Inner>,
    busy: Arc<AtomicBool>,
    dead: AtomicBool,
    cache_path: PathBuf,
    emit: Emit,
}

pub struct Weather {
    shared: Arc<Shared>,
    _poll: PollHandle,
}

impl Drop for Weather {
    fn drop(&mut self) {
        self.shared.dead.store(true, Ordering::Release);
    }
}

impl Weather {
    pub fn start(ctx: &Ctx) -> Self {
        let cache_path = ctx.local.join("weather.json");
        let cfg = ctx.config.weather.clone();
        let mut cached = None;
        let mut last_ok = 0;

        if !cfg.place.trim().is_empty()
            && let Some(c) = load_json::<WeatherReport>(&cache_path)
            && same_place(&c, &cfg)
        {
            last_ok = c.read_at;
            (ctx.emit)(Event::Widget(Data::Online(online::Data::Weather(Some(Box::new(c.clone())), None))));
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
        let poll = ctx.worker.every(15, move || {
            if s.dead.load(Ordering::Acquire) {
                return;
            }
            let due = {
                let st = s.inner.lock().unwrap();
                !st.cfg.place.trim().is_empty() && (st.dirty || st.retry.due(unix_now()))
            };
            if due {
                fetch_aside(&s);
            }
        });
        Self { shared, _poll: poll }
    }
}

impl Source for Weather {
    fn open(&mut self, on: bool) {
        if !on || self.shared.dead.load(Ordering::Acquire) {
            return;
        }
        let stale = self.shared.inner.lock().unwrap().refresh_on_open(unix_now());
        if stale {
            fetch_aside(&self.shared);
        }
    }

    fn config(&mut self, config: &Config) {
        let next = &config.weather;
        let should_fetch = {
            let mut st = self.shared.inner.lock().unwrap();
            if st.cfg == *next {
                return;
            }
            st.cfg = next.clone();
            if next.place.trim().is_empty() {
                st.cached = None;
                st.dirty = false;
                st.retry.reset();
                drop(st);
                (self.shared.emit)(Event::Widget(Data::Online(online::Data::Weather(None, None))));
                return;
            }
            if st.cached.as_ref().is_some_and(|c| !same_place(c, next)) {
                st.cached = None;
            }
            st.dirty = true;
            st.retry.reset();
            true
        };
        if should_fetch {
            fetch_aside(&self.shared);
        }
    }
}

fn same_place(rep: &WeatherReport, cfg: &WeatherConfig) -> bool {
    (rep.lat - cfg.latitude).abs() < 0.01 && (rep.lon - cfg.longitude).abs() < 0.01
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
                if st.cfg.place.trim().is_empty() {
                    st.dirty = false;
                    return;
                }
                st.dirty = false;
                let prev = st.cached.clone().filter(|c| same_place(c, &st.cfg));
                (st.cfg.clone(), prev)
            };

            let (report, err, ok) = fetch_weather(&cfg, prev);
            if s.dead.load(Ordering::Acquire) {
                return;
            }

            let again = {
                let mut st = s.inner.lock().unwrap();
                if same_place_cfg(&st.cfg, &cfg) {
                    let now = unix_now();
                    if ok {
                        st.retry.ok(now);
                    } else {
                        st.retry.fail(now);
                    }
                    if let Some(ref rep) = report {
                        st.cached = Some(rep.clone());
                        if !rep.stale {
                            save_json(&s.cache_path, rep);
                        }
                    }
                    let dirty = st.dirty;
                    drop(st);
                    (s.emit)(Event::Widget(Data::Online(online::Data::Weather(report.map(Box::new), err))));
                    dirty
                } else {
                    true
                }
            };
            if !again {
                break;
            }
        }
    });
}

fn same_place_cfg(a: &WeatherConfig, b: &WeatherConfig) -> bool {
    a.place == b.place && (a.latitude - b.latitude).abs() < 1e-6 && (a.longitude - b.longitude).abs() < 1e-6
}

fn fetch_weather(cfg: &WeatherConfig, prev: Option<WeatherReport>) -> (Option<WeatherReport>, Option<String>, bool) {
    let lat = cfg.latitude;
    let lon = cfg.longitude;
    let forecast_url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={lat:.4}&longitude={lon:.4}&timezone=auto\
         &current=temperature_2m,apparent_temperature,relative_humidity_2m,weather_code,is_day,\
         wind_speed_10m,wind_direction_10m,wind_gusts_10m,surface_pressure,cloud_cover\
         &hourly=temperature_2m,weather_code,precipitation_probability,visibility,uv_index,is_day\
         &daily=weather_code,temperature_2m_max,temperature_2m_min,precipitation_probability_max,sunrise,sunset,uv_index_max\
         &forecast_days=7&timeformat=unixtime"
    );
    let air_url = format!(
        "https://air-quality-api.open-meteo.com/v1/air-quality?latitude={lat:.4}&longitude={lon:.4}&timezone=auto\
         &current=us_aqi,pm2_5,pm10,ozone,nitrogen_dioxide,sulphur_dioxide,carbon_monoxide\
         &hourly=us_aqi&forecast_days=2&timeformat=unixtime"
    );

    let fc_res = get_ok(&forecast_url, FORECAST_LIMIT, TIMEOUT).and_then(|b| parse_forecast(&b));
    let air_res = get_ok(&air_url, AIR_LIMIT, TIMEOUT).and_then(|b| parse_air(&b));

    combine_weather(cfg, prev, fc_res, air_res)
}

/// Số đo không khí cũ còn được giữ bao lâu khi chỉ nguồn này lỗi.
const AIR_KEEP: Unix = 3 * 3600;

fn combine_weather(
    cfg: &WeatherConfig,
    prev: Option<WeatherReport>,
    fc_res: Result<(i32, Forecast), String>,
    air_res: Result<AirQuality, String>,
) -> (Option<WeatherReport>, Option<String>, bool) {
    let (lat, lon) = (cfg.latitude, cfg.longitude);
    let now = unix_now();
    match (fc_res, air_res) {
        (Ok((offset, fc)), Ok(air)) => (
            Some(WeatherReport {
                lat,
                lon,
                utc_offset: offset,
                read_at: now,
                stale: false,
                forecast: Some(fc),
                air: Some(air),
            }),
            None,
            true,
        ),
        (Ok((offset, fc)), Err(_)) => (
            Some(WeatherReport {
                lat,
                lon,
                utc_offset: offset,
                read_at: now,
                stale: false,
                forecast: Some(fc),
                // Số cũ chỉ còn dùng được trong vài giờ, không đóng dấu mới cho nó mãi.
                air: prev.and_then(|p| p.air).filter(|a| a.hourly.first().is_some_and(|h| now - h.0 < AIR_KEEP)),
            }),
            None,
            true,
        ),
        (Err(_), Ok(air)) => match prev {
            // Dự báo vẫn là bản cũ nên giữ giờ đọc cũ và thử lại sớm.
            Some(old) if old.forecast.is_some() => {
                (Some(WeatherReport { air: Some(air), stale: true, ..old }), None, false)
            }
            _ => (
                Some(WeatherReport { lat, lon, utc_offset: 0, read_at: now, stale: false, forecast: None, air: Some(air) }),
                None,
                false,
            ),
        },
        (Err(e), Err(_)) => match prev {
            Some(mut old) => {
                old.stale = true;
                (Some(old), None, false)
            }
            None => (None, Some(e), false),
        },
    }
}

pub fn search_city(emit: &Emit, query: String) {
    let seq = SEARCH_SEQ.fetch_add(1, Ordering::AcqRel) + 1;
    let emit = emit.clone();
    worker::aside(move || {
        let url = format!(
            "https://geocoding-api.open-meteo.com/v1/search?name={}&count=5&language=vi",
            percent_encode(&query)
        );
        let res = get_ok(&url, GEO_LIMIT, GEO_TIMEOUT).and_then(|b| parse_geocoding(&b));
        if SEARCH_SEQ.load(Ordering::Acquire) == seq {
            emit(Event::Widget(Data::Online(online::Data::Cities(res))));
        }
    });
}

fn get_ok(url: &str, limit: usize, timeout: Duration) -> Result<Vec<u8>, String> {
    let reply = http::get(url, limit, timeout).map_err(|e| e.to_string())?;
    if (200..=299).contains(&reply.status) {
        Ok(reply.body)
    } else {
        Err(tf!("mã HTTP {}", "HTTP {}", reply.status))
    }
}

#[derive(serde::Deserialize)]
struct RawForecast {
    #[serde(default)]
    utc_offset_seconds: i32,
    current: RawCurrent,
    #[serde(default)]
    hourly: RawHourly,
    #[serde(default)]
    daily: RawDaily,
}

#[derive(serde::Deserialize)]
struct RawCurrent {
    #[serde(default)]
    time: Unix,
    #[serde(default)]
    temperature_2m: f32,
    #[serde(default)]
    apparent_temperature: f32,
    #[serde(default)]
    relative_humidity_2m: f32,
    #[serde(default)]
    weather_code: u8,
    #[serde(default)]
    is_day: u8,
    #[serde(default)]
    wind_speed_10m: f32,
    #[serde(default)]
    wind_direction_10m: f32,
    #[serde(default)]
    wind_gusts_10m: f32,
    #[serde(default)]
    surface_pressure: f32,
    #[serde(default)]
    cloud_cover: f32,
}

#[derive(Default, serde::Deserialize)]
struct RawHourly {
    #[serde(default)]
    time: Vec<Unix>,
    #[serde(default)]
    temperature_2m: Vec<Option<f32>>,
    #[serde(default)]
    weather_code: Vec<Option<u8>>,
    #[serde(default)]
    precipitation_probability: Vec<Option<u8>>,
    #[serde(default)]
    visibility: Vec<Option<f32>>,
    #[serde(default)]
    uv_index: Vec<Option<f32>>,
    #[serde(default)]
    is_day: Vec<Option<u8>>,
}

#[derive(Default, serde::Deserialize)]
struct RawDaily {
    #[serde(default)]
    time: Vec<Unix>,
    #[serde(default)]
    weather_code: Vec<Option<u8>>,
    #[serde(default)]
    temperature_2m_max: Vec<Option<f32>>,
    #[serde(default)]
    temperature_2m_min: Vec<Option<f32>>,
    #[serde(default)]
    precipitation_probability_max: Vec<Option<u8>>,
    #[serde(default)]
    sunrise: Vec<Option<Unix>>,
    #[serde(default)]
    sunset: Vec<Option<Unix>>,
    #[serde(default)]
    uv_index_max: Vec<Option<f32>>,
}

pub fn parse_forecast(bytes: &[u8]) -> Result<(i32, Forecast), String> {
    let raw: RawForecast = serde_json::from_slice(bytes).map_err(|_| t!("dữ liệu thời tiết không hợp lệ", "Invalid weather data").to_string())?;
    let cur = &raw.current;
    let start = raw
        .hourly
        .time
        .iter()
        .rposition(|&t| t <= cur.time)
        .unwrap_or(0);

    let visibility_m = raw.hourly.visibility.get(start).and_then(|v| *v).unwrap_or(10_000.0);
    let uv = raw.hourly.uv_index.get(start).and_then(|v| *v).unwrap_or(0.0);
    let rain_prob = raw
        .hourly
        .precipitation_probability
        .get(start)
        .and_then(|v| *v)
        .or_else(|| raw.daily.precipitation_probability_max.first().and_then(|v| *v))
        .unwrap_or(0);

    let hourly: Vec<HourWeather> = (start..raw.hourly.time.len())
        .take(24)
        .filter_map(|i| {
            let temp = raw.hourly.temperature_2m.get(i).and_then(|v| *v)?;
            Some(HourWeather {
                time: raw.hourly.time[i],
                temp,
                code: raw.hourly.weather_code.get(i).and_then(|v| *v).unwrap_or(cur.weather_code),
                is_day: raw.hourly.is_day.get(i).and_then(|v| *v).is_none_or(|d| d != 0),
                rain_prob: raw.hourly.precipitation_probability.get(i).and_then(|v| *v).unwrap_or(0),
            })
        })
        .collect();

    let daily: Vec<DayWeather> = (0..raw.daily.time.len().min(7))
        .filter_map(|i| {
            let temp_max = raw.daily.temperature_2m_max.get(i).and_then(|v| *v)?;
            let temp_min = raw.daily.temperature_2m_min.get(i).and_then(|v| *v)?;
            Some(DayWeather {
                time: raw.daily.time[i],
                code: raw.daily.weather_code.get(i).and_then(|v| *v).unwrap_or(cur.weather_code),
                temp_min,
                temp_max,
                rain_prob: raw.daily.precipitation_probability_max.get(i).and_then(|v| *v).unwrap_or(0),
                sunrise: raw.daily.sunrise.get(i).and_then(|v| *v).unwrap_or(0),
                sunset: raw.daily.sunset.get(i).and_then(|v| *v).unwrap_or(0),
                uv_max: raw.daily.uv_index_max.get(i).and_then(|v| *v).unwrap_or(0.0),
            })
        })
        .collect();

    Ok((
        raw.utc_offset_seconds,
        Forecast {
            temp: cur.temperature_2m,
            feels_like: cur.apparent_temperature,
            humidity: cur.relative_humidity_2m.round().clamp(0.0, 100.0) as u8,
            code: cur.weather_code,
            is_day: cur.is_day != 0,
            wind_speed: cur.wind_speed_10m,
            wind_dir: cur.wind_direction_10m.round().clamp(0.0, 360.0) as u16,
            wind_gusts: cur.wind_gusts_10m,
            pressure: cur.surface_pressure,
            visibility_m,
            cloud_cover: cur.cloud_cover.round().clamp(0.0, 100.0) as u8,
            uv,
            rain_prob,
            hourly,
            daily,
        },
    ))
}

#[derive(serde::Deserialize)]
struct RawAir {
    current: RawAirCurrent,
    #[serde(default)]
    hourly: RawAirHourly,
}

#[derive(serde::Deserialize)]
struct RawAirCurrent {
    #[serde(default)]
    time: Unix,
    #[serde(default)]
    us_aqi: Option<f32>,
    #[serde(default)]
    pm2_5: Option<f32>,
    #[serde(default)]
    pm10: Option<f32>,
    #[serde(default)]
    ozone: Option<f32>,
    #[serde(default)]
    nitrogen_dioxide: Option<f32>,
    #[serde(default)]
    sulphur_dioxide: Option<f32>,
    #[serde(default)]
    carbon_monoxide: Option<f32>,
}

#[derive(Default, serde::Deserialize)]
struct RawAirHourly {
    #[serde(default)]
    time: Vec<Unix>,
    #[serde(default)]
    us_aqi: Vec<Option<f32>>,
}

pub fn parse_air(bytes: &[u8]) -> Result<AirQuality, String> {
    let raw: RawAir = serde_json::from_slice(bytes).map_err(|_| t!("dữ liệu không khí không hợp lệ", "Invalid air quality data").to_string())?;
    let cur = &raw.current;
    let start = raw
        .hourly
        .time
        .iter()
        .rposition(|&t| t <= cur.time)
        .unwrap_or(0);
    let hourly: Vec<(Unix, u16)> = (start..raw.hourly.time.len())
        .filter_map(|i| {
            let v = raw.hourly.us_aqi.get(i).and_then(|v| *v)?;
            Some((raw.hourly.time[i], v.round().clamp(0.0, 500.0) as u16))
        })
        .take(12)
        .collect();
    let us_aqi = cur
        .us_aqi
        .map(|v| v.round().clamp(0.0, 500.0) as u16)
        .or_else(|| hourly.first().filter(|h| h.0 <= cur.time).map(|h| h.1))
        .ok_or_else(|| t!("chưa có số đo không khí", "No air quality reading").to_string())?;
    Ok(AirQuality {
        us_aqi,
        pm2_5: cur.pm2_5.unwrap_or(0.0),
        pm10: cur.pm10.unwrap_or(0.0),
        ozone: cur.ozone.unwrap_or(0.0),
        no2: cur.nitrogen_dioxide.unwrap_or(0.0),
        so2: cur.sulphur_dioxide.unwrap_or(0.0),
        co: cur.carbon_monoxide.unwrap_or(0.0),
        hourly,
    })
}

#[derive(serde::Deserialize)]
struct RawGeo {
    #[serde(default)]
    results: Vec<RawGeoHit>,
}

#[derive(serde::Deserialize)]
struct RawGeoHit {
    name: String,
    #[serde(default)]
    admin1: String,
    #[serde(default)]
    country: String,
    latitude: f64,
    longitude: f64,
}

pub fn parse_geocoding(bytes: &[u8]) -> Result<Vec<CityHit>, String> {
    let raw: RawGeo = serde_json::from_slice(bytes).map_err(|_| t!("dữ liệu địa điểm không hợp lệ", "Invalid location data").to_string())?;
    Ok(raw
        .results
        .into_iter()
        .take(5)
        .map(|r| CityHit { name: r.name, region: r.admin1, country: r.country, lat: r.latitude, lon: r.longitude })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_pc_partial_refresh_cannot_retimestamp_old_measurements() {
        let old = WeatherReport {
            read_at: 1,
            air: Some(AirQuality::default()),
            forecast: Some(Forecast::default()),
            ..Default::default()
        };
        let cfg = WeatherConfig::default();
        let (rep, _, _) = combine_weather(&cfg, Some(old.clone()), Ok((0, Forecast::default())), Err("offline".into()));
        assert!(rep.unwrap().air.is_none());
        let (rep, _, ok) = combine_weather(&cfg, Some(old), Err("offline".into()), Ok(AirQuality::default()));
        let rep = rep.unwrap();
        assert!(rep.forecast.is_some() && rep.air.is_some() && rep.stale && !ok);
        assert_eq!(rep.read_at, 1);
    }

    #[test]
    fn other_pc_no_aqi_is_not_good_air() {
        assert!(parse_air(br#"{"current":{"time":100,"us_aqi":null}}"#).is_err());
    }

    #[test]
    fn other_pc_future_aqi_is_not_a_current_reading() {
        assert!(parse_air(br#"{"current":{"time":3600},"hourly":{"time":[3600,7200],"us_aqi":[null,12]}}"#).is_err());
    }

    #[test]
    fn encodes_vietnamese_city_names_for_query() {
        assert_eq!(percent_encode("Ha Noi"), "Ha%20Noi");
        assert_eq!(percent_encode("Hà Nội"), "H%C3%A0%20N%E1%BB%99i");
        assert_eq!(percent_encode("TP.HCM-1_a~"), "TP.HCM-1_a~");
    }

    #[test]
    fn parses_open_meteo_forecast_and_handles_nulls() {
        let json = br#"{
            "utc_offset_seconds": 25200,
            "current": {
                "time": 1798166700,
                "temperature_2m": 16.5,
                "apparent_temperature": 13.1,
                "relative_humidity_2m": 52,
                "weather_code": 3,
                "is_day": 1,
                "wind_speed_10m": 17.7,
                "wind_direction_10m": 5,
                "wind_gusts_10m": 35.3,
                "surface_pressure": 1025.2,
                "cloud_cover": 100
            },
            "hourly": {
                "time": [1798160400, 1798164000, 1798167600],
                "temperature_2m": [15.0, 16.2, 17.1],
                "weather_code": [3, 3, 1],
                "precipitation_probability": [10, 25, 40],
                "visibility": [8000.0, 9500.0, null],
                "uv_index": [1.5, 3.2, 4.0],
                "is_day": [1, 1, 1]
            },
            "daily": {
                "time": [1798131600, 1798218000],
                "weather_code": [51, 1],
                "temperature_2m_max": [19.5, 17.4],
                "temperature_2m_min": [13.0, 10.3],
                "precipitation_probability_max": [61, 0],
                "sunrise": [1798155040, 1798241466],
                "sunset": [1798194125, 1798280557],
                "uv_index_max": [3.15, 4.15]
            }
        }"#;
        let (offset, fc) = parse_forecast(json).unwrap();
        assert_eq!(offset, 25200);
        assert_eq!(fc.temp, 16.5);
        assert_eq!(fc.humidity, 52);
        assert!(fc.is_day);
        assert_eq!(fc.visibility_m, 9500.0);
        assert_eq!(fc.uv, 3.2);
        assert_eq!(fc.rain_prob, 25);
        assert_eq!(fc.hourly.len(), 2);
        assert_eq!(fc.hourly[0].time, 1_798_164_000);
        assert_eq!(fc.daily.len(), 2);
        assert_eq!(fc.daily[0].sunrise, 1_798_155_040);
    }

    #[test]
    fn parses_open_meteo_air_quality_and_geocoding() {
        let air_json = br#"{
            "current": {
                "time": 1798164000,
                "us_aqi": 88,
                "pm2_5": 10.7,
                "pm10": 14.2,
                "ozone": 47.0,
                "nitrogen_dioxide": 11.0,
                "sulphur_dioxide": 31.8,
                "carbon_monoxide": 818.0
            },
            "hourly": {
                "time": [1798160400, 1798164000, 1798167600, 1798171200],
                "us_aqi": [90, 88, null, 82]
            }
        }"#;
        let air = parse_air(air_json).unwrap();
        assert_eq!(air.us_aqi, 88);
        assert_eq!(air.pm2_5, 10.7);
        assert_eq!(air.hourly, vec![(1_798_164_000, 88), (1_798_171_200, 82)]);

        let geo_json = r#"{"results":[
            {"name":"Hà Nội","admin1":"Hà Nội","country":"Việt Nam","latitude":21.0245,"longitude":105.84117},
            {"name":"Đà Nẵng","country":"Việt Nam","latitude":16.0678,"longitude":108.2208}
        ]}"#
        .as_bytes();
        let hits = parse_geocoding(geo_json).unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].name, "Hà Nội");
        assert_eq!(hits[1].region, "");
    }

    #[test]
    fn reopening_offline_respects_retry_delay() {
        let mut st = Inner {
            cfg: WeatherConfig { place: "Hanoi".into(), latitude: 21.0, longitude: 105.8 },
            cached: None,
            retry: Retry::new(INTERVAL_SECS, 0),
            dirty: false,
        };
        assert!(st.refresh_on_open(1000));
        st.retry.fail(1000);
        assert_eq!((1001..1060).filter(|&t| st.refresh_on_open(t)).count(), 0);
        assert!(st.refresh_on_open(1060));
        st.retry.fail(1060);
        assert!(!st.refresh_on_open(1179));
        assert!(st.refresh_on_open(1180));
    }

    #[test]
    fn restores_matching_local_cache_on_start() {
        use std::sync::mpsc;

        let dir = std::env::temp_dir().join(format!("pilune-weather-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let cfg = Config {
            weather: WeatherConfig { place: "Hà Nội".into(), latitude: 21.0245, longitude: 105.8412 },
            ..Default::default()
        };
        let rep = WeatherReport {
            lat: 21.0245,
            lon: 105.8412,
            utc_offset: 25_200,
            read_at: unix_now(),
            stale: false,
            forecast: Some(Forecast { temp: 22.0, ..Forecast::default() }),
            air: None,
        };
        save_json(&dir.join("weather.json"), &rep);

        let (tx, rx) = mpsc::channel();
        let ctx = Ctx {
            worker: crate::worker::Worker::start(),
            emit: Arc::new(move |ev| {
                let _ = tx.send(ev);
            }),
            local: dir.clone(),
            config: cfg,
        };
        let _w = Weather::start(&ctx);
        let ev = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(matches!(ev, Event::Widget(Data::Online(online::Data::Weather(Some(r), None))) if r.forecast.as_ref().unwrap().temp == 22.0));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn retry_backs_off_exponentially_caps_at_normal_and_resets_on_ok() {
        let mut r = Retry::new(900, 0);
        assert!(r.due(1_000));

        let mut t = 1_000;
        let expected = [60, 120, 240, 480, 900, 900];
        for delay in expected {
            r.fail(t);
            assert!(!r.due(t + delay - 1), "chưa tới hạn {delay}s");
            assert!(r.due(t + delay), "phải tới hạn ở {delay}s");
            t += delay;
        }

        // Thành công: quay lại khoảng thường và lần lỗi sau bắt đầu lại từ 60s.
        r.ok(t);
        assert!(!r.due(t + 899));
        assert!(r.due(t + 900));
        r.fail(t + 900);
        assert!(!r.due(t + 959));
        assert!(r.due(t + 960));
    }

    #[test]
    #[ignore = "gọi mạng thật tới Open-Meteo bằng toạ độ Hà Nội"]
    fn live_open_meteo_smoke() {
        let cfg = WeatherConfig { place: "Hà Nội".into(), latitude: 21.0285, longitude: 105.8542 };
        let (rep, err, ok) = fetch_weather(&cfg, None);
        assert!(ok);
        assert!(err.is_none(), "{err:?}");
        let rep = rep.expect("phải có dữ liệu thời tiết");
        assert!(rep.forecast.as_ref().is_some_and(|f| !f.hourly.is_empty() && f.daily.len() == 7));
        assert!(rep.air.as_ref().is_some_and(|a| !a.hourly.is_empty()));

        let geo_url = format!(
            "https://geocoding-api.open-meteo.com/v1/search?name={}&count=5&language=vi",
            percent_encode("Hà Nội")
        );
        let hits = parse_geocoding(&get_ok(&geo_url, GEO_LIMIT, GEO_TIMEOUT).unwrap()).unwrap();
        assert!(!hits.is_empty());
    }
}
