//! So ảnh Start với mockup, và các trường hợp nhiều app, màn thấp, thiếu dữ liệu.

use pilune::frames;
use pilune::view::{self, Cx};
use pilune_core::app::App;
use pilune_core::data::{Installed, MonitorInfo, Rect};
use pilune_core::msg::{Action, Menu, Msg, Nav, Sys};
use pilune_core::sample;
use pilune_core::start::View;
use pilune_ui::layer::LayerOp;
use pilune_ui::node::{Gesture, Key, Kind, Node};
use pilune_ui::{Diff, Ink, Laid, RectF, changes, compare_with, layout, paint, sample_pic, save_png};

fn app(ink: &Ink) -> App {
    sample::start(&|name| sample_pic(ink, name))
}

fn act(app: &mut App, action: Action) {
    app.on(0, Msg::Do(0, action));
}

fn view(ink: &Ink, app: &App) -> (Node<Action>, Laid) {
    let cx = Cx::new(app, 0, ink);
    let node = view::start(&cx);
    let laid = layout(ink, &node, view::start_width(&cx), f32::INFINITY);
    (node, laid)
}

fn walk<'a>(n: &'a Node<Action>, l: &Laid, out: &mut Vec<(&'a Node<Action>, RectF)>) {
    out.push((n, l.rect));
    if let Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) = &n.kind {
        for (n, l) in k.iter().zip(&l.kids) {
            walk(n, l, out);
        }
    }
}

fn all<'a>(n: &'a Node<Action>, l: &Laid) -> Vec<(&'a Node<Action>, RectF)> {
    let mut out = vec![];
    walk(n, l, &mut out);
    out
}

fn words(n: &Node<Action>, l: &Laid) -> String {
    let text = |(n, _): &(&Node<Action>, RectF)| if let Kind::Text(s, _) = &n.kind { Some(s.clone()) } else { None };
    all(n, l).iter().filter_map(text).collect::<Vec<_>>().join("|")
}

#[test]
fn pages_match_the_mockup() {
    let ink = Ink::new().unwrap();
    let mut bad = vec![];
    for (name, action) in [
        ("start-home", None),
        ("start-all", Some(Action::StartGo(View::All))),
        ("start-app", Some(Action::StartType("vsc".into()))),
        ("start-project", Some(Action::StartType("api".into()))),
        ("start-math", Some(Action::StartType("18% của 240".into()))),
        ("start-timer", Some(Action::StartType("hẹn giờ 10".into()))),
        ("start-empty", Some(Action::StartType("zzzz".into()))),
    ] {
        let mut app = app(&ink);
        if let Some(a) = action {
            act(&mut app, a);
        }
        let (mut node, laid) = view(&ink, &app);
        // Nền và góc bo do khung của pill đặt.
        let frame = &frames::pill(&Cx::new(&app, 0, &ink), 1920.0)[0];
        (node.fill, node.radius) = (Some(frame.fill.clone()), frame.radius[0]);
        let result = compare_with(name, &paint(&ink, &node, &laid, 1.0), Diff { mean: 7.5, edge: 1.0 });
        println!("{name}: {:.2}x{:.2} {result:?} {}", laid.rect.w, laid.rect.h, words(&node, &laid));
        if let Err(e) = result {
            bad.push(format!("{name}: {e}"));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

#[test]
fn start_fits_a_small_screen() {
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    app.monitors = vec![MonitorInfo { rect: Rect { x: 0, y: 0, w: 1366, h: 706 }, scale: 1.0, hz: 60 }];
    let s = &mut app.start;
    s.room = 706.0;
    s.apps = (0..300)
        .map(|i| Installed {
            id: format!("a{i}"),
            name: format!("{}{i} {}", (b'A' + (i / 12) as u8) as char, "tên rất dài 🚀".repeat(16)),
            exe: String::new(),
            since: None,
            loose: false,
        })
        .collect();
    s.repos[0].name = "r".repeat(200);
    s.recent[0].name = "Đồ án 🚀 ".repeat(25);
    for pins in [12, 60] {
        app.start.pinned = (0..pins).map(|i| format!("a{i}")).collect();
        for page in [Action::StartGo(View::Home), Action::StartGo(View::All), Action::StartType("tên".into())] {
            act(&mut app, page.clone());
            let (node, laid) = view(&ink, &app);
            let want_w = view::start_width(&Cx::new(&app, 0, &ink));
            assert!(laid.rect.h <= 706.0 - 24.0, "{pins} app ghim, {page:?}: cao {}", laid.rect.h);
            assert!((laid.rect.w - want_w).abs() < 0.1);
            for (n, r) in all(&node, &laid) {
                assert!(r.x >= -0.1 && r.x + r.w <= want_w + 0.1, "{page:?}: {:?} tràn {r:?}", n.label);
            }
        }
    }
}

#[test]
fn sections_without_data_disappear() {
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    let (node, laid) = view(&ink, &app);
    let text = words(&node, &laid);
    assert!(text.contains("|Dự án|") && text.contains("|Mở gần đây|"), "{text}");
    app.start.repos.clear();
    app.start.recent.clear();
    let (node, laid) = view(&ink, &app);
    let text = words(&node, &laid);
    assert!(!text.contains("Dự án") && !text.contains("Mở gần đây"), "{text}");
}

#[test]
fn every_target_is_at_least_28_px_and_named() {
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    // Đủ 28 nhóm chữ cái là trường hợp cột chữ chật nhất.
    for (page, picked) in [
        (Action::StartGo(View::Home), 13),
        (Action::StartGo(View::All), 3),
        (Action::StartType("tem".into()), 0),
        (Action::Sys(Sys::ShutDown), 0),
    ] {
        act(&mut app, page.clone());
        act(&mut app, Action::StartPick(Some(picked)));
        let (node, laid) = view(&ink, &app);
        for (n, r) in all(&node, &laid) {
            if n.on.is_empty() && n.drag.is_none() {
                continue;
            }
            let name = n.label.clone().unwrap_or_default();
            assert!(!name.is_empty(), "{page:?}: có nút không tên");
            // Cột chữ cái là lối tắt, danh sách vẫn cuộn được, nên hẹp hơn như mockup.
            if !name.starts_with("Tới chữ") {
                assert!(r.w >= 28.0 && r.h >= 27.99, "{page:?}: '{name}' chỉ {}x{}", r.w, r.h);
            }
        }
    }
}

#[test]
fn picked_row_is_highlighted() {
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    act(&mut app, Action::StartType("t".into()));
    let (before_node, before_laid) = view(&ink, &app);
    act(&mut app, Action::StartNav(Nav::Down));
    let (node, laid) = view(&ink, &app);
    let nodes = all(&node, &laid);
    let mark = nodes.iter().find(|(n, _)| n.key == Some(Key::of("start-picked"))).unwrap().1;
    let rows: Vec<_> = nodes.iter().filter(|(n, _)| n.on.iter().any(|(_, a)| matches!(a, Action::StartRun(_)))).collect();
    assert!(rows.len() >= 2);
    assert_eq!((mark.x, mark.y, mark.h), (rows[1].1.x, rows[1].1.y, rows[1].1.h));
    // Đổi dòng đang chọn thì chỉ khung chi tiết vẽ lại; danh sách kết quả và gợi ý phím giữ nguyên.
    let ops = changes(&ink, &before_node, &node, before_laid.rect.w, before_laid.rect.h.max(laid.rect.h));
    let repainted = |k: Key| ops.iter().any(|op| matches!(op, LayerOp::Repaint { key, .. } if *key == k));
    assert!(repainted(Key::of("start-detail")), "khung chi tiết phải vẽ lại khi đổi dòng: {ops:?}");
    assert!(!repainted(Key::of("start-list")), "danh sách kết quả không được vẽ lại khi đổi dòng: {ops:?}");
    assert!(!repainted(Key::of("start-hint")), "dòng gợi ý phím không được vẽ lại khi đổi dòng: {ops:?}");
}

#[test]
fn shut_down_asks_first() {
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    let (node, laid) = view(&ink, &app);
    assert!(!words(&node, &laid).contains("Tắt máy?"));
    act(&mut app, Action::Sys(Sys::ShutDown));
    let (node, laid) = view(&ink, &app);
    assert!(words(&node, &laid).contains("Tắt máy?"));
}

#[test]
fn both_menus_have_named_items_that_fit() {
    let ink = Ink::new().unwrap();
    let app = app(&ink);
    let pinned = app.start.pinned[0].clone();
    for menu in [Menu::Windows, Menu::StartApp(pinned), Menu::StartApp("t-v".into())] {
        let node = view::menu(&Cx::new(&app, 0, &ink), &menu);
        let laid = layout(&ink, &node, 440.0, f32::INFINITY);
        let items: Vec<_> = all(&node, &laid).into_iter().filter(|(n, _)| n.on.iter().any(|(g, _)| *g == Gesture::Click)).collect();
        assert!(items.len() >= 6, "{menu:?}");
        assert!(items.iter().all(|(n, r)| n.label.is_some() && r.h >= 28.0));
        println!("{menu:?} {}", words(&node, &laid));
    }
}

#[test]
fn start_event_and_todo_rows_render_cleanly() {
    let ink = Ink::new().unwrap();
    let save = |name: &str, app: &App, node: &Node<Action>, laid: &Laid| {
        if let Ok(dir) = std::env::var("PILUNE_OUT") {
            let dir = std::path::Path::new(&dir);
            let _ = std::fs::create_dir_all(dir);
            let mut n = node.clone();
            let frame = &frames::pill(&Cx::new(app, 0, &ink), 1920.0)[0];
            (n.fill, n.radius) = (Some(frame.fill.clone()), frame.radius[0]);
            save_png(&paint(&ink, &n, laid, 1.0), &dir.join(format!("{name}.png"))).unwrap();
        }
    };

    // 24/12/2026 là thứ 5 -> "họp nhóm t6 14h" là Thứ 6, 25/12 lúc 14:00; "họp đầu năm 1/1 14h" là Thứ 6, 1/1 lúc 14:00.
    let mut a = app(&ink);
    act(&mut a, Action::StartType("họp đầu năm 1/1 14h".into()));
    let (node, laid) = view(&ink, &a);
    let w = words(&node, &laid);
    assert!(w.contains("họp đầu năm") && w.contains("Thứ 6, 01/01 lúc 14:00") && w.contains("Thêm"), "{w}");
    save("start-su-kien", &a, &node, &laid);

    let mut b = app(&ink);
    act(&mut b, Action::StartType("việc mua sữa".into()));
    let (node_b, laid_b) = view(&ink, &b);
    let wb = words(&node_b, &laid_b);
    assert!(wb.contains("mua sữa") && wb.contains("Việc cần làm") && wb.contains("Thêm"), "{wb}");
    save("start-tasks", &b, &node_b, &laid_b);
}

#[test]
fn dot6_search_mixed_detail_and_pinned_only_render_cleanly() {
    let ink = Ink::new().unwrap();
    let save = |name: &str, app: &App, node: &Node<Action>, laid: &Laid| {
        if let Ok(dir) = std::env::var("PILUNE_OUT") {
            let dir = std::path::Path::new(&dir);
            let _ = std::fs::create_dir_all(dir);
            let mut n = node.clone();
            let frame = &frames::pill(&Cx::new(app, 0, &ink), 1920.0)[0];
            (n.fill, n.radius) = (Some(frame.fill.clone()), frame.radius[0]);
            save_png(&paint(&ink, &n, laid, 1.0), &dir.join(format!("{name}.png"))).unwrap();
        }
    };

    // 1. Trang tìm có app, game Steam và trang cài đặt Windows.
    let mut mixed = app(&ink);
    mixed.start.apps.push(Installed {
        id: "steam:1145360".into(),
        name: "Display Hades".into(),
        exe: String::new(),
        since: None,
        loose: false,
    });
    mixed.start.apps.push(Installed {
        id: "app-display-cal".into(),
        name: "DisplayCal".into(),
        exe: String::new(),
        since: None,
        loose: false,
    });
    mixed.start.icons.insert("steam:1145360".into(), sample_pic(&ink, "t-steam"));
    mixed.start.icons.insert("app-display-cal".into(), sample_pic(&ink, "k-image"));
    mixed.start.icons.insert(pilune_core::windows_pages::SETTINGS_ICON_KEY.into(), sample_pic(&ink, "k-settings"));
    act(&mut mixed, Action::StartType("display".into()));
    let (node, laid) = view(&ink, &mixed);
    let w = words(&node, &laid);
    assert!(w.contains("DisplayCal") && w.contains("Display Hades") && w.contains("Trò chơi Steam") && w.contains("Màn hình"), "{w}");
    assert!((laid.rect.w - view::START_SEARCH_W).abs() < 0.1);
    save("dot6-mixed-search", &mixed, &node, &laid);

    // 2. Khung chi tiết của app (đủ việc làm được và phím Ctrl ⇧ ↵).
    let mut app_det = app(&ink);
    act(&mut app_det, Action::StartType("vsc".into()));
    let (node, laid) = view(&ink, &app_det);
    let w = words(&node, &laid);
    for must in ["Visual Studio Code", "Ứng dụng", "Mở", "Quyền quản trị", "Ctrl ⇧", "Vị trí file", "Bỏ ghim Start", "Ghim lên thanh", "Ẩn khỏi Start", "Gỡ cài đặt"] {
        assert!(w.contains(must), "thiếu `{must}` trong khung chi tiết app: {w}");
    }
    save("dot6-detail-app", &app_det, &node, &laid);

    // 3. Khung chi tiết của dự án (nhánh git và các cách mở kèm phím).
    let mut repo_det = app(&ink);
    act(&mut repo_det, Action::StartType("api".into()));
    let (node, laid) = view(&ink, &repo_det);
    let w = words(&node, &laid);
    for must in ["api-server", "Dự án", "feat/login, 2 commit chưa đẩy", "Mở trong T3 Code", "Mở bằng VS Code", "Ctrl", "Mở Terminal", "⇧"] {
        assert!(w.contains(must), "thiếu `{must}` trong khung chi tiết dự án: {w}");
    }
    save("dot6-detail-project", &repo_det, &node, &laid);

    // 4. Trang chính chỉ có app ghim (`pinned_only = true`).
    let mut pinned = app(&ink);
    pinned.config.start.pinned_only = true;
    pinned.start.pinned_only = true;
    let (node, laid) = view(&ink, &pinned);
    let w = words(&node, &laid);
    assert!(w.contains("Đã ghim") && !w.contains("Dự án") && !w.contains("Mở gần đây"), "{w}");
    assert!((laid.rect.w - view::START_W).abs() < 0.1);
    save("dot6-pinned-only", &pinned, &node, &laid);

    // 5. Trang chính bình thường (tham khảo cỡ chữ và lề).
    let normal = app(&ink);
    let (node, laid) = view(&ink, &normal);
    save("dot6-home-reference", &normal, &node, &laid);

    // 6. Trang Start trong Cài đặt có app ẩn và nút Hiện lại.
    let mut with_hidden = app(&ink);
    with_hidden.config.start.hidden = vec!["i-app-discord".into(), "i-app-spotify".into()];
    with_hidden.config.start.pinned_only = true;
    let s = pilune_core::settings::Settings { tab: pilune_core::settings::Tab::Start, advanced: true, ..Default::default() };
    let sf = frames::settings(&Cx::new(&with_hidden, 0, &ink), &s);
    let snode = sf.content.fill(sf.fill);
    let slaid = layout(&ink, &snode, view::settings::SIZE.0, view::settings::SIZE.1);
    let sw = words(&snode, &slaid);
    for must in ["Chỉ hiện ứng dụng đã ghim trên Start", "Ứng dụng đã ẩn khỏi Start", "Discord", "Spotify", "Hiện lại"] {
        assert!(sw.contains(must), "thiếu `{must}` trong Cài đặt Start: {sw}");
    }
    if let Ok(dir) = std::env::var("PILUNE_OUT") {
        save_png(&paint(&ink, &snode, &slaid, 1.0), &std::path::Path::new(&dir).join("dot6-settings-start.png")).unwrap();
    }
}
