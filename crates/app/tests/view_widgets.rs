//! Mặt chung của tiện ích: dựng mọi loại khối để soi bằng mắt, và kiểm tra những gì đo được.
//!
//! Đặt biến môi trường `PILUNE_OUT` là một thư mục thì ảnh được ghi vào đó.

use std::collections::HashMap;

use pilune::view::{self, Cluster, Cx};
use pilune_core::app::App;
use pilune_core::color::Color;
use pilune_core::config::Shape;
use pilune_core::msg::{Action, Card};
use pilune_core::sample;
use pilune_core::widget::*;
use pilune_ui::hit;
use pilune_ui::node::{Gesture, Kind, Node, icon};
use pilune_ui::{Ink, Laid, layout, paint, sample_pic, save_png};

const NO: Action = Action::Dismiss;

fn app(ink: &Ink) -> App {
    let mut app = sample::app(&|name| sample_pic(ink, name));
    let wave = |n: usize, k: f32| (0..n).map(|i| 0.5 + 0.4 * (i as f32 * k).sin()).collect::<Vec<_>>();
    let day = |i: i32| Day {
        day: (i.rem_euclid(31) + 1) as u8,
        sub: format!("{}/11", i.rem_euclid(30) + 1),
        dim: !(0..31).contains(&i),
        today: i == 23,
        picked: i == 11,
        dot: i % 5 == 0,
        action: NO,
    };
    let line = |t: &str, v: &str| Line::new(t, v);
    let faces = [
        (
            "block-1",
            Face {
                chip: vec![Bit::Number("41°".into()), Bit::Text("nhiều mây".into(), Tone::Muted), Bit::Line(wave(12, 0.7), Tone::Plain)],
                card: vec![
                    Block::Hero(Hero::new("41", "đợi 5 giờ 20 phút nữa").unit("ms").mark(Mark::Bars(3))),
                    Block::Tiles(vec![Tile::new("36°", "Cảm giác"), Tile::new("42° / 34°", "Hôm nay"), Tile::new("10%", "Mưa").note("lặng gió")]),
                    Block::Chart(Chart { points: wave(30, 0.5), bars: false, labels: ["12", "14", "16", "18"].map(String::from).into(), picked: None, actions: None }),
                    Block::Strip((0..6).map(|i| Cell { top: format!("{}h", 12 + i), mark: Some(Glyph::Icon("f-weather-sunny")), bottom: "41°".into(), on: i == 0 }).collect()),
                    Block::Section("Bảy ngày tới".into()),
                    Block::Lines(vec![
                        line("Hôm nay", "34° / 42°").track(Track::Span(0.4, 0.9)),
                        line("Thứ 6", "27° / 34°").track(Track::Span(0.0, 0.4)),
                    ]),
                    Block::Buttons(vec![Button::new("Dự báo đầy đủ", NO).main(), Button::new("Chép", NO)]),
                    Block::Note("Hà Nội. Số liệu từ Open-Meteo, đọc lúc 14:05, và câu này đủ dài để phải xuống một dòng nữa.".into()),
                ],
            },
        ),
        (
            "block-2",
            Face {
                chip: vec![Bit::Number("23".into()), Bit::Meter(0.6), Bit::Dots(vec![Tone::Good, Tone::Warn, Tone::Bad]), Bit::Bars(wave(5, 1.1))],
                card: vec![
                    Block::Choices(["Dài", "Nặng", "Tốc độ", "Diện tích", "Thể tích", "Dung lượng", "Nhiệt độ"].iter().enumerate().map(|(i, s)| Choice { label: s.to_string(), on: i == 1, action: NO }).collect()),
                    Block::Hero(Hero::new("12:37,6", "đang chạy").mark(Mark::Ring(0.62, "37".into()))),
                    Block::Field(Field { hint: "Việc mới, rồi Enter".into(), make: Action::TodoAdd }),
                    Block::Lines(vec![
                        line("Đặt vé tàu", "").end(End::Check(false, NO)),
                        Line { dim: true, ..line("Tưới cây", "").end(End::Check(true, NO)) },
                        line("Wi-Fi", "").end(End::Switch(true, NO)),
                        line("Bitcoin", "$64.000").under("BTC").mark(Glyph::Icon("i-rust")).tone(Tone::Good),
                        Line { spark: wave(14, 0.9), ..line("Ethereum", "−0,8%").under("ETH").tone(Tone::Bad).action(NO) },
                        line("Ghi chú", "").under("Bấm để chép").end(End::Remove(NO)),
                        line("Visual Studio Code", "6,1%").track(Track::Side(0.7)),
                        line("Bụi mịn", "8 µg/m³").track(Track::Under(0.3)),
                        line("Màu", "#4aa8ff").mark(Glyph::Swatch(Color::rgb(0x4aa8ff))),
                    ]),
                    Block::Heat((0..180).map(|i| (i * 7 % 11) as u32).collect()),
                    Block::Chart(Chart { points: wave(7, 1.3), bars: true, labels: ["T2", "T3", "T4", "T5", "T6", "T7", "CN"].map(String::from).into(), picked: None, actions: None }),
                ],
            },
        ),
        (
            "block-3",
            Face {
                chip: vec![],
                card: vec![
                    Block::Month(Month { title: "Tháng 12, 2026".into(), days: (-1..41).map(day).collect(), back: NO, next: NO }),
                    Block::Hero(Hero::new("17:14", "còn 10 giờ 40 phút nắng").mark(Mark::Arc(0.7))),
                    Block::Clock(17, 18),
                ],
            },
        ),
    ];
    for (id, face) in faces {
        app.widgets.plugins.push(Plugin {
            id: intern(id),
            name: "Tiện ích mẫu".into(),
            about: String::new(),
            group: String::new(),
            icon: Some(Glyph::Pic(sample_pic(ink, "k-calendar"))),
            bundled: true,
            hosts: vec![],
            command: String::new(),
            fields: vec![],
            steps: vec![],
            login: None,
            key_page: None,
            help: String::new(),
            state: PluginState::Off,
            face,
        });
    }
    app
}

fn walk(n: &Node<Action>, l: &Laid, f: &mut impl FnMut(&Node<Action>, &Laid)) {
    f(n, l);
    if let Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) = &n.kind {
        k.iter().zip(&l.kids).for_each(|(c, l)| walk(c, l, f));
    }
}

fn look(name: &str, ink: &Ink, n: &Node<Action>) -> Laid {
    let laid = layout(ink, n, 1200.0, 3000.0);
    if let Ok(dir) = std::env::var("PILUNE_OUT") {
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

#[test]
fn every_block_draws_inside_the_card() {
    let ink = Ink::new().unwrap();
    let app = app(&ink);
    let cx = Cx::new(&app, 0, &ink);
    for id in ["block-1", "block-2", "block-3", "progress"] {
        let card = view::card(&cx, &Card::Widget(intern(id)));
        let laid = look(id, &ink, &card);
        assert_eq!(laid.rect.w, 380.0, "{id}");
        look(&format!("chip-{id}"), &ink, &view::cluster(&cx, Cluster::Widget(intern(id))));
    }
}

#[test]
fn every_widget_icon_exists() {
    let ink = Ink::new().unwrap();
    let mut missing: Vec<&str> = ALL.iter().map(|i| i.icon).collect();
    missing.retain(|n| paint(&ink, &icon::<Action>(n, 17.0), &layout(&ink, &icon::<Action>(n, 17.0), 40.0, 40.0), 1.0).px.iter().all(|&v| v == 0));
    assert!(missing.is_empty(), "không có hình: {missing:?}");
    let sky: Vec<Node<Action>> = [
        "clear-day", "clear-night", "partly-cloudy-day", "partly-cloudy-night", "cloudy", "overcast", "fog", "drizzle", "rain",
        "snow", "sleet", "thunderstorms", "wind", "sunrise", "sunset", "moon-new", "moon-waxing-crescent", "moon-first-quarter",
        "moon-waxing-gibbous", "moon-full", "moon-waning-gibbous", "moon-last-quarter", "moon-waning-crescent",
    ]
    .iter()
    .map(|n| {
        let n: &'static str = format!("k-w-{n}").leak();
        pilune_ui::node::col([icon(n, 40.0), icon(n, 22.0), icon(n, 17.0)])
    })
    .collect();
    look("bau-troi", &ink, &pilune_ui::node::row(sky).gap(6.0).bg(Color::rgb(0x1a1a20)));
}

/// Mọi tiện ích có sẵn phải có tên icon thật và một cụm không trống.
#[test]
fn every_built_in_widget_has_a_cluster() {
    let ink = Ink::new().unwrap();
    let app = app(&ink);
    let cx = Cx::new(&app, 0, &ink);
    for i in ALL.iter().skip(6) {
        if app.face(i.id).is_none() {
            continue;
        }
        let laid = look(&format!("built-in-{}", i.id), &ink, &view::cluster(&cx, Cluster::Widget(i.id)));
        assert!(laid.rect.w > 36.0, "{}", i.id);
        if i.page.is_none() {
            look(&format!("card-{}", i.id), &ink, &view::card(&cx, &Card::Widget(i.id)));
        }
    }
}

/// Cụm nào trên thanh bấm vào cũng phải mở được thứ gì đó, ở cả hai dáng.
#[test]
fn every_cluster_on_the_bar_opens_something_when_clicked() {
    let ink = Ink::new().unwrap();
    let mut app = sample::coding(&|name| sample_pic(&ink, name));
    for shape in [Shape::Floating, Shape::Notch] {
        app.config.pill.shape = shape;
        let cx = Cx::new(&app, 0, &ink);
        let drawn = [Cluster::Machine, Cluster::Quota, Cluster::Apps, Cluster::Status, Cluster::Project, Cluster::GitHub, Cluster::Walls];
        let widgets = ALL.iter().filter(|i| app.face(i.id).is_some()).map(|i| Cluster::of(i.id));
        for c in drawn.into_iter().chain(widgets) {
            let n = view::cluster(&cx, c);
            let laid = layout(&ink, &n, 1920.0, 100.0);
            let tree = hit::build(&n, &laid, (0.0, 0.0), &HashMap::new());
            let xs: Vec<f32> = (0..laid.rect.w as usize).step_by(4).map(|x| x as f32).collect();
            let opens = |x: f32| {
                hit::at(&tree, x, laid.rect.h * 0.5).is_some_and(|t| t.on.iter().any(|(g, _)| *g == Gesture::Click))
            };
            let hits = xs.iter().filter(|x| opens(**x)).count();
            assert!(hits * 10 >= xs.len() * 6, "{} ở dáng {shape:?}: chỉ bấm được {hits}/{} chỗ", c.id(), xs.len());
        }
    }
}

#[test]
fn keys_admin_settings() {
    use pilune_core::settings::{Settings, Tab};
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    let s = Settings { tab: Tab::Start, advanced: true, ..Default::default() };
    for (on, name) in [(false, "shortcuts"), (true, "keys-not-running")] {
        app.config.permissions.admin = on;
        app.admin_keys_failed = on;
        let f = pilune::frames::settings(&Cx::new(&app, 0, &ink), &s);
        look(name, &ink, &f.content.fill(f.fill));
    }
}

#[test]
fn the_bar_page_shows_what_is_picked_found_and_hidden() {
    use pilune_core::msg::{Msg, Sorted};
    use pilune_core::settings::{Do, code};
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    let run = |app: &mut App, what: Do| {
        app.on(app.now + 1, Msg::Do(0, Action::Settings(what)));
    };
    let shot = |app: &App, name: &str| {
        let f = pilune::frames::settings(&Cx::new(app, 0, &ink), app.settings.as_ref().unwrap());
        look(&format!("settings-bar-{name}"), &ink, &f.content.fill(f.fill))
    };
    run(&mut app, Do::Widgets);
    run(&mut app, Do::Pick(Some(intern("machine"))));
    shot(&app, "picked");
    run(&mut app, Do::Pick(None));
    let menu = |id| view::menu(&Cx::new(&app, 0, &ink), &pilune_core::msg::Menu::Cluster(intern(id)));
    look("menu-chip", &ink, &menu("machine"));
    look("menu-wallpaper", &ink, &menu("wallpaper"));
    look("menu-ai", &ink, &menu("quota"));
    // Nhiều cụm hơn chỗ trống: mô hình vẫn vừa khung và nói rõ cụm nào đang ẩn.
    for id in ["device_batteries", "calendar", "world_clock", "timer", "network", "disks", "todos", "notes", "weather"] {
        run(&mut app, Do::Place(intern(id), Some(pilune_core::settings::Side::Left)));
    }
    shot(&app, "no-room");
    run(&mut app, Do::Query("battery".into()));
    shot(&app, "search");
    run(&mut app, Do::Query("qqqq".into()));
    shot(&app, "not-found");
    run(&mut app, Do::Query(String::new()));
    let step = |app: &mut App, step| run(app, Do::Sort { id: code("machine"), step, bar: false });
    step(&mut app, Sorted::Start);
    step(&mut app, Sorted::Near(code("apps"), true));
    shot(&app, "dragging");
}

#[test]
fn a_carried_cluster_keeps_its_frame_and_leaves_a_gap() {
    use pilune_core::msg::{Msg, Sorted};
    use pilune_core::settings::{Do, LEFT_END, code};
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    app.config.bar.left = vec!["machine".into()];
    app.config.bar.right = vec!["apps".into(), "disks".into()];
    let draggable = |app: &App| pilune::frames::bar(&Cx::new(app, 0, &ink), 1920.0).0.iter()
        .filter(|f| f.content.sort.is_some()).count();
    assert!(draggable(&app) >= 3);
    app.config.bar.locked = true;
    assert_eq!(draggable(&app), 0);
    app.config.bar.locked = false;
    let bar = |app: &App| pilune::frames::bar(&Cx::new(app, 0, &ink), 1920.0).0;
    let find = |frames: &[pilune_ui::Frame<Action>], id: &str| {
        frames.iter().find(|f| f.content.sort.as_ref().is_some_and(|s| s.id == code(id))).map(|f| (f.rect, f.opacity))
    };
    let step = |app: &mut App, id: &str, step| {
        app.on(app.now + 1, Msg::Do(0, Action::Settings(Do::Sort { id: code(id), step, bar: true })));
    };
    let before = bar(&app);
    let gap = find(&before, "apps").unwrap().0;
    // Kéo Ổ đĩa vào trước hàng app: hàng app dạt ra đúng một cụm.
    step(&mut app, "disks", Sorted::Start);
    step(&mut app, "disks", Sorted::Near(code("apps"), false));
    let moved = bar(&app);
    let (disk, apps) = (find(&moved, "disks").unwrap().0, find(&moved, "apps").unwrap().0);
    assert_eq!(disk.x, gap.x);
    assert!((apps.x - (disk.x + disk.w + 6.0)).abs() < 1.0);
    step(&mut app, "disks", Sorted::Cancel);

    // Kéo cụm cuối cùng của bên trái ra ngoài: khung vẫn còn, mờ đi, và bên trái có chỗ để thả về.
    step(&mut app, "machine", Sorted::Start);
    step(&mut app, "machine", Sorted::Away);
    let out = bar(&app);
    assert_eq!(find(&out, "machine").unwrap().1, 0.5);
    assert!(out.iter().any(|f| f.content.sort.as_ref().is_some_and(|s| s.id == LEFT_END)));
    // Màn hình khác không có cụm nào đang bay.
    let other = pilune::frames::bar(&Cx::new(&app, 1, &ink), 1920.0).0;
    assert!(find(&other, "machine").is_none());
    step(&mut app, "machine", Sorted::Near(LEFT_END, false));
    assert_eq!(find(&bar(&app), "machine").unwrap().1, 1.0);
}

#[test]
fn a_cluster_returns_to_the_empty_right_side_next_to_the_pill() {
    use pilune_core::msg::{Msg, Sorted};
    use pilune_core::settings::{Do, RIGHT_END, code};
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    app.config.bar.left = vec!["machine".into()];
    app.config.bar.right = vec!["disks".into()];
    let step = |app: &mut App, step| {
        app.on(app.now + 1, Msg::Do(0, Action::Settings(Do::Sort { id: code("disks"), step, bar: true })));
    };
    let home = |app: &App, id: u64| {
        let frames = pilune::frames::bar(&Cx::new(app, 0, &ink), 1920.0).0;
        frames.iter().find(|f| f.content.sort.as_ref().is_some_and(|s| s.id == id)).map(|f| f.rect.x)
    };
    let before = home(&app, code("disks")).unwrap();
    step(&mut app, Sorted::Start);
    assert_eq!(home(&app, RIGHT_END), None);
    step(&mut app, Sorted::Near(code("machine"), true));
    // Only Status is left, resting in its corner. The way back starts where the cluster was.
    assert!((home(&app, RIGHT_END).unwrap() - before).abs() < 1.0);
    step(&mut app, Sorted::Near(RIGHT_END, false));
    step(&mut app, Sorted::Drop);
    assert_eq!((home(&app, code("disks")), app.config.bar.right.len()), (Some(before), 1));
}

#[test]
fn every_settings_page_fits_its_window() {
    use pilune_core::settings::{Settings, Tab};
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    app.widgets.plugins[0].fields = vec![
        PluginField { detail: String::new(), key: "a".into(), name: "Khoá API".into(), hint: "sk_live_…".into(), secret: true, value: "1".into() },
        PluginField { detail: String::new(), key: "b".into(), name: "Tên gói".into(), hint: "react".into(), secret: false, value: String::new() },
    ];
    app.widgets.plugins[0].hosts = vec!["api.example.com".into()];
    for tab in Tab::ALL {
        for plugin in [None, Some(intern("block-1"))] {
            if plugin.is_some() && tab != Tab::Plugins {
                continue;
            }
            let s = Settings { tab, plugin, ..Settings::default() };
            let f = pilune::frames::settings(&Cx::new(&app, 0, &ink), &s);
            let n = f.content.fill(f.fill);
            let laid = look(&format!("cai-dat-{tab:?}{}", plugin.unwrap_or("")), &ink, &n);
            assert_eq!((laid.rect.w, laid.rect.h), view::settings::SIZE, "{tab:?}");
        }
    }
}

#[test]
fn long_settings_pages_split_offscreen_groups() {
    use pilune_core::settings::{Settings, Tab};
    let ink = Ink::new().unwrap();
    let app = app(&ink);
    for tab in Tab::ALL_WITH_HELLO {
        let s = Settings { tab, advanced: true, ..Settings::default() };
        let n = view::settings::settings(&Cx::new(&app, 0, &ink), &s);
        let laid = layout(&ink, &n, 1200., 3000.);
        let mut far = 0;
        walk(&n, &laid, &mut |node, l| {
            if node.scroll && l.rect.w > 600. && let Kind::Col(rows) = &node.kind {
                for (row, pos) in rows.iter().zip(&l.kids) {
                    if pos.rect.y >= l.rect.y + 2. * l.rect.h {
                        assert!(row.key.is_some(), "{tab:?}");
                        far += 1;
                    }
                }
            }
        });
        if matches!(tab, Tab::Look | Tab::Widgets) {
            assert!(far > 0, "{tab:?}");
        }
    }
}

/// Nút Claude và các nút trang web đứng vừa bên phải pill trên màn hình 1920, kể cả khi pill đang rộng.
#[test]
fn the_claude_button_and_the_sites_fit_a_full_hd_bar() {
    let ink = Ink::new().unwrap();
    let mut app = sample::app(&|name| sample_pic(&ink, name));
    app.config.bar.right = ["claude", "facebook", "tiktok"].map(String::from).into();
    let cx = Cx::new(&app, 0, &ink);
    for pill in [180.0, 288.0] {
        let shown: Vec<_> = view::bar(&cx, 1920.0, pill).into_iter().collect();
        for (c, r) in &shown {
            println!("pill {pill}: {c:?} x={:.0} w={:.0}", r.x, r.w);
        }
        for id in ["claude", "facebook", "tiktok"] {
            // Chỉ có icon, không có chữ tên.
            assert!(shown.iter().any(|(c, r)| *c == Cluster::Widget(id) && r.w < 60.0), "{id} với pill {pill}");
        }
    }
}
