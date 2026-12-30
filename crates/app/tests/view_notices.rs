//! Ảnh kiểm tra và kiểm chứng bố cục cho Đợt 6 Việc 5:
//! - thẻ thời gian dùng máy khi chọn ngày khác
//! - pill mã đăng nhập có chữ hoa
//! - pill đang tải (1 file cắt giữa giữ đuôi, và nhiều file)
//! - pill tải xong
//! - thẻ hạn mức AI có dòng nhịp tuần (còn đủ, hết sớm màu hổ phách, và số lớn nhất vừa bề rộng thẻ).
//!
//! Đặt biến môi trường `PILUNE_OUT` là một thư mục thì ảnh PNG được ghi vào đó để soi bằng mắt.

use pilune::view::{self, Cx};
use pilune_core::app::{App, Pill};
use pilune_core::color::WARN;
use pilune_core::data::{ActiveDownload, DownloadDone, Quota, QuotaKind, QuotaSource, QuotaState, QuotaWindow, Tool};
use pilune_core::msg::{Action, Card, Msg, Place};
use pilune_core::sample::{self, NOW};
use pilune_core::widget::machine::{Do as MachineDo, UsageDay};
use pilune_core::widget::time::day_number;
use pilune_core::widget::{Do as WidgetDo, intern};
use pilune_ui::node::{Gesture, Kind, Node};
use pilune_ui::{Ink, Laid, layout, paint, sample_pic, save_png};

fn walk(n: &Node<Action>, l: &Laid, f: &mut impl FnMut(&Node<Action>, &Laid)) {
    f(n, l);
    if let Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) = &n.kind {
        k.iter().zip(&l.kids).for_each(|(c, l)| walk(c, l, f));
    }
}

fn collect_text(n: &Node<Action>) -> String {
    let mut out = String::new();
    fn rec(n: &Node<Action>, out: &mut String) {
        match &n.kind {
            Kind::Text(s, _) => {
                if !out.is_empty() {
                    out.push(' ');
                }
                out.push_str(s);
            }
            Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) => {
                for c in k {
                    rec(c, out);
                }
            }
            _ => {}
        }
    }
    rec(n, &mut out);
    out
}

fn look(name: &str, ink: &Ink, n: &Node<Action>, max_w: f32, max_h: f32) -> Laid {
    let laid = layout(ink, n, max_w, max_h);
    if let Ok(dir) = std::env::var("PILUNE_OUT") {
        let dir = std::path::Path::new(&dir);
        let _ = std::fs::create_dir_all(dir);
        save_png(&paint(ink, n, &laid, 1.0), &dir.join(format!("{name}.png"))).unwrap();
    }
    walk(n, &laid, &mut |node, l| {
        assert!(
            l.rect.x + l.rect.w <= laid.rect.w + 0.5,
            "{name}: {:?} thò ra ngang {:?} / {}",
            node.label,
            l.rect,
            laid.rect.w
        );
        assert!(
            l.rect.y + l.rect.h <= laid.rect.h + 0.5,
            "{name}: {:?} thò ra dọc {:?} / {}",
            node.label,
            l.rect,
            laid.rect.h
        );
        if !node.on.is_empty() && node.label.is_some() {
            assert!(
                l.rect.w >= 28.0 && l.rect.h >= 28.0,
                "{name}: vùng bấm {:?} nhỏ {:?}",
                node.label,
                l.rect
            );
        }
    });
    laid
}

fn base_app(ink: &Ink) -> App {
    let mut app = sample::app(&|name| sample_pic(ink, name));
    app.waiting = false;
    app
}

#[test]
fn screen_time_card_renders_picked_day_with_clickable_bars() {
    let ink = Ink::new().unwrap();
    let mut app = base_app(&ink);
    let today = day_number(2026, 12, 24);
    let wed = today - 1; // Thứ Tư, 23 tháng 12

    let mut wed_hours = [0u32; 24];
    wed_hours[9] = 2_400;
    wed_hours[10] = 3_600;
    wed_hours[14] = 3_000;
    wed_hours[15] = 3_600;
    wed_hours[20] = 1_800;

    let mut today_hours = [0u32; 24];
    today_hours[11] = 2_700;

    app.saved.widgets.machine.usage = vec![
        UsageDay { day: today - 6, apps: vec![("Visual Studio Code".into(), 9_000)], hours: [0; 24] },
        UsageDay { day: today - 5, apps: vec![("Visual Studio Code".into(), 5_400)], hours: [0; 24] },
        UsageDay { day: today - 4, apps: vec![("Visual Studio Code".into(), 7_200)], hours: [0; 24] },
        UsageDay { day: today - 3, apps: vec![("Visual Studio Code".into(), 12_600)], hours: [0; 24] },
        UsageDay { day: today - 2, apps: vec![("Visual Studio Code".into(), 10_800)], hours: [0; 24] },
        UsageDay {
            day: wed,
            apps: vec![
                ("Visual Studio Code".into(), 7_200),
                ("Microsoft Edge".into(), 4_200),
                ("Terminal".into(), 2_400),
                ("T3 Code".into(), 600),
            ],
            hours: wed_hours,
        },
        UsageDay {
            day: today,
            apps: vec![("Visual Studio Code".into(), 2_700)],
            hours: today_hours,
        },
    ];

    let id = intern("screen_time");
    app.on(1_000, Msg::Do(0, Action::Open(Place::Card(Card::Widget(id)))));
    app.on(2_000, Msg::Do(0, Action::Widget(WidgetDo::Machine(MachineDo::PickUsageDay(wed)))));

    let card = view::card(&Cx::new(&app, 0, &ink), &Card::Widget(id));
    let laid = look("card-screen-time-other-day", &ink, &card, 500.0, 1200.0);
    assert_eq!(laid.rect.w, 380.0);
    let txt = collect_text(&card);
    assert!(txt.contains("Thứ Tư, 23 tháng 12"), "{txt}");
    assert!(txt.contains("4 giờ"), "{txt}");
    assert!(txt.contains("Microsoft Edge"), "{txt}");

    // Trỏ vào cột là đổi ngày, và thẻ cao bằng nhau ở mọi ngày để cột không chạy khỏi chuột.
    for day in [today, wed - 1] {
        let pick = Action::Widget(WidgetDo::Machine(MachineDo::PickUsageDay(day)));
        let mut found = false;
        walk(&card, &laid, &mut |n, _| found |= n.on.contains(&(Gesture::Enter, pick.clone())));
        assert!(found, "trỏ vào cột phải chọn ngày đó");
        app.on(3_000, Msg::Do(0, pick));
        let other = view::card(&Cx::new(&app, 0, &ink), &Card::Widget(id));
        let name = if day == today { "card-screen-time-today" } else { "card-screen-time-empty" };
        assert_eq!(look(name, &ink, &other, 500.0, 1200.0).rect.h, laid.rect.h, "{name}");
    }
}

#[test]
fn pill_alphanumeric_code_and_downloads_render_cleanly() {
    let ink = Ink::new().unwrap();

    // 1. Pill mã đăng nhập có chữ hoa.
    let mut app_code = base_app(&ink);
    app_code.pill = Pill::Code { app: "GitHub".into(), code: "7KQ2XM".into(), ends: 45_000 };
    let p_code = view::pill(&Cx::new(&app_code, 0, &ink));
    let l_code = look("pill-code-text", &ink, &p_code, 440.0, 100.0);
    assert!(l_code.rect.w <= 440.0 && l_code.rect.h == 34.0);
    let code_txt = collect_text(&p_code);
    assert!(code_txt.contains("7KQ 2XM"), "{code_txt}");

    // 2. Pill đang tải 1 file (tên dài, cắt giữa giữ đuôi).
    let mut app_dl = base_app(&ink);
    app_dl.pill = Pill::Download(vec![ActiveDownload {
        name: "ubuntu-24.04.1-desktop-amd64-release-final.iso".into(),
        bytes: 420 * 1_048_576,
        speed: 12_500_000,
    }]);
    let p_dl = view::pill(&Cx::new(&app_dl, 0, &ink));
    let l_dl = look("pill-downloading", &ink, &p_dl, 440.0, 100.0);
    assert!(l_dl.rect.w <= 440.0 && l_dl.rect.h == 34.0);
    let dl_txt = collect_text(&p_dl);
    assert!(dl_txt.contains(".iso") && dl_txt.contains("420 MB") && dl_txt.contains("MB/s"), "{dl_txt}");

    // 3. Pill đang tải nhiều file ("3 file" và tổng tốc độ).
    let mut app_multi = base_app(&ink);
    app_multi.pill = Pill::Download(vec![
        ActiveDownload { name: "a.zip".into(), bytes: 10_000_000, speed: 5_000_000 },
        ActiveDownload { name: "b.zip".into(), bytes: 20_000_000, speed: 7_500_000 },
        ActiveDownload { name: "c.zip".into(), bytes: 30_000_000, speed: 6_000_000 },
    ]);
    let p_multi = view::pill(&Cx::new(&app_multi, 0, &ink));
    let l_multi = look("pill-downloading-many", &ink, &p_multi, 440.0, 100.0);
    assert!(l_multi.rect.w <= 440.0 && l_multi.rect.h == 34.0);
    let multi_txt = collect_text(&p_multi);
    assert!(multi_txt.contains("3 file") && multi_txt.contains("MB/s"), "{multi_txt}");

    // 4. Pill tải xong.
    let mut app_done = base_app(&ink);
    app_done.pill = Pill::DownloadDone(DownloadDone {
        name: "ubuntu-24.04.1-desktop-amd64.iso".into(),
        path: r"C:\Users\demo\Downloads\ubuntu-24.04.1-desktop-amd64.iso".into(),
    });
    let p_done = view::pill(&Cx::new(&app_done, 0, &ink));
    let l_done = look("pill-downloaded", &ink, &p_done, 440.0, 100.0);
    assert!(l_done.rect.w <= 440.0 && l_done.rect.h == 34.0);
    let done_txt = collect_text(&p_done);
    assert!(done_txt.contains("Đã tải xong") && done_txt.contains(".iso"), "{done_txt}");
}

#[test]
fn quota_card_shows_weekly_pace_amber_early_runout_and_fits_max_numbers() {
    let ink = Ink::new().unwrap();
    let mut app = base_app(&ink);
    const DAY: i64 = 86_400;
    const HOUR: i64 = 3_600;

    // Claude: còn 76% trong đúng 4 ngày -> còn khoảng 19% mỗi ngày tới lúc đó.
    // Codex: đã dùng 60% trong 1 ngày 18 giờ (42h) -> còn 40% => hết sau 28h = 1 ngày 4 giờ nếu giữ nhịp này (màu hổ phách).
    // Antigravity: thử số lớn nhất: còn 100% trong 1 ngày (-> 100% mỗi ngày) và dự báo 6 ngày 23 giờ.
    app.quotas = vec![
        Quota {
            tool: Tool::Claude,
            account: String::new(),
            plan: Some("Max".into()),
            windows: vec![
                QuotaWindow { kind: QuotaKind::Week, used: 24, resets_at: Some(NOW + 4 * DAY) },
                QuotaWindow { kind: QuotaKind::FiveHours, used: 62, resets_at: Some(NOW + 4_200) },
            ],
            source: QuotaSource::Tool,
            state: QuotaState::Ok,
            read_at: NOW - 180,
        },
        Quota {
            tool: Tool::Codex,
            account: String::new(),
            plan: Some("Plus".into()),
            windows: vec![
                QuotaWindow { kind: QuotaKind::Week, used: 60, resets_at: Some(NOW + 7 * DAY - 42 * HOUR) },
                QuotaWindow { kind: QuotaKind::FiveHours, used: 31, resets_at: Some(NOW + 11_100) },
            ],
            source: QuotaSource::Tool,
            state: QuotaState::Ok,
            read_at: NOW - 180,
        },
        Quota {
            tool: Tool::Antigravity,
            account: String::new(),
            plan: Some("Pro".into()),
            windows: vec![QuotaWindow { kind: QuotaKind::Week, used: 0, resets_at: Some(NOW + DAY) }],
            source: QuotaSource::Tool,
            state: QuotaState::Ok,
            read_at: NOW - 180,
        },
    ];

    let card = view::card(&Cx::new(&app, 0, &ink), &Card::Quota);
    let laid = look("card-quota-pace", &ink, &card, 500.0, 1200.0);
    assert_eq!(laid.rect.w, 380.0);
    let txt = collect_text(&card);
    assert!(txt.contains("còn khoảng 19% mỗi ngày tới lúc đó"), "{txt}");
    assert!(txt.contains("hết sau 1 ngày 4 giờ nếu giữ nhịp này"), "{txt}");
    assert!(txt.contains("còn khoảng 100% mỗi ngày tới lúc đó"), "{txt}");
    // Khoảng 5 giờ giữ nguyên câu hiện có.
    assert!(txt.contains("làm mới sau 3 giờ 5 phút"), "{txt}");

    // Dòng hết sớm phải dùng màu hổ phách (WARN) và không bị tràn bề rộng thẻ (350 px bên trong).
    let mut found_amber = false;
    walk(&card, &laid, &mut |n, l| {
        if let Kind::Text(s, st) = &n.kind
            && s.contains("nếu giữ nhịp này")
        {
            assert_eq!(n.color, Some(WARN), "dòng hết sớm phải màu hổ phách");
            let natural = layout(&ink, &Node::<Action>::new(Kind::Text(s.clone(), *st)), f32::INFINITY, 40.0).rect.w;
            assert!(natural <= 347.0, "dòng '{s}' rộng {natural} vượt bề rộng thẻ");
            assert!(l.rect.w <= 350.0);
            found_amber = true;
        }
    });
    assert!(found_amber, "không tìm thấy dòng dự báo hết sớm màu hổ phách");

    // Thử với số lớn nhất cho trường hợp hết sớm (23 giờ 59 phút / 6 ngày 23 giờ) không tràn bề rộng thẻ.
    app.quotas[1].windows[0] = QuotaWindow {
        kind: QuotaKind::Week,
        used: 71,
        resets_at: Some(NOW + 7 * DAY - 58 * HOUR - 40 * 60),
    };
    let card_max = view::card(&Cx::new(&app, 0, &ink), &Card::Quota);
    let laid_max = look("card-quota-pace-large", &ink, &card_max, 500.0, 1200.0);
    assert_eq!(laid_max.rect.w, 380.0);
    walk(&card_max, &laid_max, &mut |n, _| {
        if let Kind::Text(s, st) = &n.kind
            && (s.contains("nếu giữ nhịp này") || s.contains("mỗi ngày tới lúc đó"))
        {
            let natural = layout(&ink, &Node::<Action>::new(Kind::Text(s.clone(), *st)), f32::INFINITY, 40.0).rect.w;
            assert!(natural <= 347.0, "dòng '{s}' rộng {natural} vượt bề rộng thẻ");
        }
    });
}
