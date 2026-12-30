//! Dựng ảnh mọi thẻ và cụm của các tiện ích mạng để soi bố cục bằng mắt.
//!
//! Đặt biến môi trường `PILUNE_OUT` là một thư mục thì ảnh được ghi vào đó.

use std::collections::BTreeMap;

use pilune::view::{self, Cluster, Cx};
use pilune_core::app::App;
use pilune_core::msg::{Action, Card};
use pilune_core::sample;
use pilune_core::widget::online::{
    AirQuality, CityHit, DayWeather, Forecast, HourWeather, MoneyPoint, MoneyReport, NewsItem, NewsReport,
    WeatherReport,
};
use pilune_core::widget::intern;
use pilune_ui::node::{Kind, Node};
use pilune_ui::{Ink, Laid, layout, paint, sample_pic, save_png};

fn walk(n: &Node<Action>, l: &Laid, f: &mut impl FnMut(&Node<Action>, &Laid)) {
    f(n, l);
    if let Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) = &n.kind {
        k.iter().zip(&l.kids).for_each(|(c, l)| walk(c, l, f));
    }
}

fn look(name: &str, ink: &Ink, n: &Node<Action>) -> Laid {
    let laid = layout(ink, n, 1200.0, 3000.0);
    if let Ok(dir) = std::env::var("PILUNE_OUT") {
        let _ = std::fs::create_dir_all(&dir);
        save_png(&paint(ink, n, &laid, 1.0), &std::path::Path::new(&dir).join(format!("{name}.png"))).unwrap();
    }
    walk(n, &laid, &mut |n, l| {
        assert!(l.rect.x + l.rect.w <= laid.rect.w + 0.5, "{name}: {:?} thò ra ngoài {:?}", n.label, l.rect);
        if !n.on.is_empty() && n.label.is_some() {
            assert!(l.rect.w >= 28.0 && l.rect.h >= 28.0, "{name}: vùng bấm {:?} nhỏ {:?}", n.label, l.rect);
        }
    });
    laid
}

fn sample_online(ink: &Ink) -> App {
    let mut app = sample::app(&|name| sample_pic(ink, name));
    app.config.weather.place = "Hà Nội".into();
    app.config.weather.latitude = 21.0245;
    app.config.weather.longitude = 105.8412;

    // 14:00 ngày 24/12/2026 GMT+7 (NOW = 14:05 = 1_798_095_900).
    let base = sample::NOW - 5 * 60;
    let midnight = sample::NOW - (14 * 3_600 + 5 * 60);
    let temps_24: [f32; 24] = [
        21.0, 22.0, 21.5, 20.5, 19.0, 18.0, 17.2, 16.5, 16.0, 15.5, 15.0, 14.6, 14.3, 14.1, 14.0, 14.5, 15.8, 17.5,
        19.2, 20.8, 22.1, 22.6, 22.0, 21.2,
    ];
    let rains_24: [u8; 24] = [
        10, 10, 15, 20, 35, 60, 75, 50, 30, 15, 10, 5, 5, 0, 0, 5, 10, 10, 15, 20, 25, 20, 15, 10,
    ];
    let codes_24: [u8; 24] = [
        1, 1, 2, 2, 3, 61, 63, 61, 51, 3, 2, 1, 0, 0, 0, 1, 1, 1, 2, 2, 1, 1, 1, 2,
    ];
    let hourly = (0..24)
        .map(|i| {
            let h = (14 + i) % 24;
            HourWeather {
                time: base + (i as i64) * 3_600,
                temp: temps_24[i],
                code: codes_24[i],
                is_day: (6..18).contains(&h),
                rain_prob: rains_24[i],
            }
        })
        .collect();

    let daily_spec: [(u8, f32, f32, u8, f32); 7] = [
        (1, 14.0, 22.0, 20, 4.8),
        (61, 15.0, 20.0, 70, 3.1),
        (2, 13.0, 19.0, 15, 4.2),
        (63, 12.0, 21.0, 80, 5.7),
        (0, 14.0, 18.0, 0, 2.5),
        (2, 15.0, 23.0, 10, 5.1),
        (1, 16.0, 24.0, 0, 6.0),
    ];
    let daily = daily_spec
        .iter()
        .enumerate()
        .map(|(i, &(code, lo, hi, rain, uv))| {
            let d = midnight + (i as i64) * 86_400;
            DayWeather {
                time: d,
                code,
                temp_min: lo,
                temp_max: hi,
                rain_prob: rain,
                sunrise: d + 6 * 3_600 + 30 * 60 + (i as i64) * 15,
                sunset: d + 17 * 3_600 + 22 * 60 + (i as i64) * 35,
                uv_max: uv,
            }
        })
        .collect();

    app.widgets.online.weather = Some(WeatherReport {
        lat: 21.0245,
        lon: 105.8412,
        utc_offset: 7 * 3_600,
        read_at: sample::NOW - 300,
        stale: false,
        forecast: Some(Forecast {
            temp: 21.4,
            feels_like: 20.1,
            humidity: 68,
            code: 1,
            is_day: true,
            wind_speed: 12.0,
            wind_dir: 60,
            wind_gusts: 21.0,
            pressure: 1018.0,
            visibility_m: 10_000.0,
            cloud_cover: 35,
            uv: 4.2,
            rain_prob: 20,
            hourly,
            daily,
        }),
        air: Some(AirQuality {
            us_aqi: 42,
            pm2_5: 8.4,
            pm10: 14.2,
            ozone: 61.0,
            no2: 9.0,
            so2: 2.5,
            co: 210.0,
            hourly: [42, 44, 46, 55, 48, 45, 43, 40, 38, 37, 36, 39]
                .iter()
                .enumerate()
                .map(|(i, &v)| (base + (i as i64) * 3_600, v))
                .collect(),
        }),
    });

    let mut rates = BTreeMap::new();
    for (k, v) in [
        ("USD", 1.0),
        ("VND", 26_345.0),
        ("EUR", 0.92),
        ("JPY", 156.4),
        ("KRW", 1_385.0),
        ("CNY", 7.24),
        ("GBP", 0.78),
        ("SGD", 1.34),
        ("THB", 34.2),
        ("XAU", 0.000274),
    ] {
        rates.insert(k.into(), v);
    }
    let hist_vnd = [26_010.0, 26_080.0, 26_120.0, 26_050.0, 26_190.0, 26_240.0, 26_210.0, 26_290.0, 26_320.0, 26_345.0];
    let hist_dates = [
        "2026-11-24", "2026-11-27", "2026-12-01", "2026-12-04", "2026-12-07", "2026-12-11", "2026-12-14", "2026-12-17",
        "2026-12-21", "2026-12-24",
    ];
    let history = hist_dates
        .iter()
        .zip(hist_vnd)
        .map(|(&d, vnd)| {
            let mut r = rates.clone();
            r.insert("VND".into(), vnd);
            MoneyPoint { date: d.into(), rates: r }
        })
        .collect();
    app.widgets.online.money = Some(MoneyReport {
        base: "USD".into(),
        date: "2026-12-24".into(),
        read_at: sample::NOW - 1_800,
        stale: false,
        rates,
        history,
    });

    app.widgets.online.news = Some(NewsReport {
        read_at: sample::NOW - 240,
        stale: false,
        items: vec![
            NewsItem {
                title: "Rust 1.92 rút ngắn thời gian biên dịch trên Windows".into(),
                url: "https://blog.rust-lang.org/2026/12/24".into(),
                source: "Rust Blog".into(),
                published: sample::NOW - 18 * 60,
            },
            NewsItem {
                title: "DirectComposition và cách giảm tải cho DWM khi vẽ cửa sổ nổi".into(),
                url: "https://news.example.com/dwm".into(),
                source: "Hacker News".into(),
                published: sample::NOW - 55 * 60,
            },
            NewsItem {
                title: "Trình duyệt viết hoàn toàn từ đầu bằng Go ra bản thử nghiệm".into(),
                url: "https://news.example.com/browser".into(),
                source: "Hacker News".into(),
                published: sample::NOW - 2 * 3_600,
            },
            NewsItem {
                title: "Bản đồ thời tiết mở tăng độ phân giải dự báo theo giờ tại Đông Nam Á".into(),
                url: "https://open-meteo.com/news".into(),
                source: "Open-Meteo".into(),
                published: sample::NOW - 4 * 3_600,
            },
            NewsItem {
                title: "SQLite bổ sung chế độ ghi đồng thời mới cho ứng dụng máy tính".into(),
                url: "https://sqlite.org/news".into(),
                source: "SQLite".into(),
                published: sample::NOW - 6 * 3_600,
            },
            NewsItem {
                title: "Cách hoạt động của bộ phông chữ biến thiên trong DirectWrite".into(),
                url: "https://news.example.com/dwrite".into(),
                source: "Hacker News".into(),
                published: sample::NOW - 9 * 3_600,
            },
            NewsItem {
                title: "Phân tích bộ nhớ các thanh công cụ thay thế taskbar trên Windows 11".into(),
                url: "https://news.example.com/taskbar".into(),
                source: "Lobsters".into(),
                published: sample::NOW - 14 * 3_600,
            },
            NewsItem {
                title: "Tổng hợp các cải tiến WinHTTP về nén gzip và quản lý kết nối".into(),
                url: "https://news.example.com/winhttp".into(),
                source: "Microsoft Dev".into(),
                published: sample::NOW - 26 * 3_600,
            },
        ],
    });

    app
}

#[test]
fn online_widget_cards_and_chips_fit_cleanly() {
    let ink = Ink::new().unwrap();
    let mut app = sample_online(&ink);

    // Thời tiết: 3 trang con + cụm trên thanh.
    for (tab, suffix) in [(0, "now"), (1, "hourly"), (2, "seven-days")] {
        app.widgets.tab.insert("weather", tab);
        let cx = Cx::new(&app, 0, &ink);
        let laid = look(&format!("network-weather-{suffix}"), &ink, &view::card(&cx, &Card::Widget(intern("weather"))));
        assert_eq!(laid.rect.w, 380.0);
        if tab == 0 {
            let chip = look("chip-weather", &ink, &view::cluster(&cx, Cluster::Widget(intern("weather"))));
            assert!(chip.rect.w > 40.0);
        }
    }

    // Không khí, mặt trời, tỷ giá, tin tức.
    for (id, file) in [
        ("air_quality", "air"),
        ("sun", "sun"),
        ("currency", "currency"),
        ("news", "news"),
    ] {
        let cx = Cx::new(&app, 0, &ink);
        let laid = look(&format!("network-{file}"), &ink, &view::card(&cx, &Card::Widget(intern(id))));
        assert_eq!(laid.rect.w, 380.0, "{id}");
        let chip = look(&format!("chip-{file}"), &ink, &view::cluster(&cx, Cluster::Widget(intern(id))));
        assert!(chip.rect.w > 40.0, "{id}");
    }

    // Trạng thái chưa chọn thành phố và có kết quả tìm kiếm.
    app.config.weather.place.clear();
    app.widgets.online.city_hits = vec![
        CityHit { name: "Hà Nội".into(), region: "Hà Nội".into(), country: "Việt Nam".into(), lat: 21.0245, lon: 105.8412 },
        CityHit { name: "Thành phố Hồ Chí Minh".into(), region: "Hồ Chí Minh".into(), country: "Việt Nam".into(), lat: 10.8231, lon: 106.6297 },
        CityHit { name: "Đà Nẵng".into(), region: "".into(), country: "Việt Nam".into(), lat: 16.0544, lon: 108.2022 },
    ];
    let cx = Cx::new(&app, 0, &ink);
    let picker = look("network-pick-place", &ink, &view::card(&cx, &Card::Widget(intern("weather"))));
    assert_eq!(picker.rect.w, 380.0);
}
