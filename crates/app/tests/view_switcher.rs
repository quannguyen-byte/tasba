//! Alt+Tab: chỗ của từng phần so với mockup, và các trường hợp không có trong mockup.

use pilune::view::{self, Cx};
use pilune_core::app::App;
use pilune_core::config::AltTabStyle::{Icons, List, Previews};
use pilune_core::data::{AppWindow, MonitorInfo, Rect};
use pilune_core::msg::Action;
use pilune_core::sample;
use pilune_ui::node::{Kind, Node};
use pilune_ui::{Ink, Laid, RectF, layout, paint, sample_pic};

fn app(ink: &Ink) -> App {
    sample::switch(&|name| sample_pic(ink, name))
}

fn view(ink: &Ink, app: &App, w: f32) -> (Node<Action>, Laid) {
    let node = view::switch(&Cx::new(app, 0, ink), w);
    let laid = layout(ink, &node, w, f32::INFINITY);
    (node, laid)
}

/// Mọi nút kèm chỗ của nó, từ ngoài vào trong.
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

fn words(n: &Node<Action>, l: &Laid) -> Vec<(String, RectF)> {
    let text = |(n, r): &(&Node<Action>, RectF)| if let Kind::Text(s, _) = &n.kind { Some((s.clone(), *r)) } else { None };
    all(n, l).iter().filter_map(text).collect()
}

#[test]
fn one_caption_per_window_and_a_quiet_search_hint() {
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    let terminal = app.apps.iter_mut().find(|a| a.name == "Terminal").unwrap();
    terminal.windows[0].title = "TERMINAL — npm run dev".into();
    let (node, laid) = view(&ink, &app, 1792.0);
    let texts: Vec<_> = words(&node, &laid).into_iter().map(|w| w.0).collect();
    assert_eq!(texts.len(), 7, "{texts:?}");
    for label in ["TERMINAL — npm run dev", "Thêm trang đăng nhập · T3 Code", "Thu nhỏ", "Gõ để tìm cửa sổ"] {
        assert!(texts.iter().any(|t| t == label), "{texts:?}");
    }
    let live = all(&node, &laid).into_iter().filter(|(n, _)| matches!(n.kind, Kind::Window(_))).count();
    assert_eq!(live, 4);
    let bmp = paint(&ink, &node, &laid, 1.0);
    assert_eq!(bmp.w, laid.rect.w.ceil() as u32);
}

#[test]
fn forty_windows_fit_and_scroll() {
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    app.monitors[0].rect.h = 706;
    let long = "Một tiêu đề rất dài có emoji 🎉 ".repeat(8);
    app.apps[0].windows = (0..40)
        .map(|id| AppWindow { id, title: long.clone(), monitor: 0, minimized: id == 7, active: false, attention: false, used: 0 })
        .collect();
    let s = app.switch.as_mut().unwrap();
    (s.windows, s.picked) = ((0..40).collect(), 39);
    let (node, laid) = view(&ink, &app, 1366.0 - 28.0);
    assert!(laid.rect.w <= 1338.0 && laid.rect.h <= 706.0 - 24.0, "{:?}", laid.rect);
    let scroll = all(&node, &laid).into_iter().find(|(n, _)| n.scroll).expect("phải cuộn được").0;
    assert!(scroll.reveal.is_some());
    for (s, r) in words(&node, &laid) {
        assert!(r.w <= 1338.0, "'{s}' tràn ra ngoài");
    }
}

#[test]
fn few_windows_still_leave_room_for_the_hint() {
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    app.switch.as_mut().unwrap().windows = vec![21];
    app.switch.as_mut().unwrap().picked = 0;
    let (node, laid) = view(&ink, &app, 1892.0);
    let texts = words(&node, &laid);
    let find = |s: &str| texts.iter().find(|w| w.0 == s).unwrap().1;
    assert!(find("Gõ để tìm cửa sổ").w > 90.0);
    assert!(find("Màn hình nền").x + find("Màn hình nền").w <= laid.rect.w - 16.0);
}

#[test]
fn empty_filter_result() {
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    let s = app.switch.as_mut().unwrap();
    (s.windows, s.picked, s.filter) = (vec![], 0, "zzz".into());
    let (node, laid) = view(&ink, &app, 1892.0);
    let texts: Vec<String> = words(&node, &laid).into_iter().map(|w| w.0).collect();
    assert!(texts.contains(&"Không có cửa sổ nào khớp".to_string()) && texts.contains(&"zzz".to_string()), "{texts:?}");
}

#[test]
fn every_window_can_be_clicked_and_has_a_name() {
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    app.apps[0].windows[0].title = String::new();
    let (node, laid) = view(&ink, &app, 1892.0);
    let nodes = all(&node, &laid);
    let buttons: Vec<_> = nodes.iter().filter(|(n, _)| !n.on.is_empty()).collect();
    assert_eq!(buttons.len(), 5);
    assert!(buttons.iter().all(|(n, _)| n.hover.is_some() && n.press < 1. && n.key.is_some()));
    assert!(buttons.iter().all(|(n, r)| n.label.as_ref().is_some_and(|l| !l.is_empty()) && r.w >= 28.0));
}

#[test]
fn panels_fit_the_monitor_at_each_scale() {
    let ink = Ink::new().unwrap();
    for (w, h) in [(1366, 768), (1920, 1080), (3440, 1440), (3840, 2160)] {
        for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
            for count in [2, 5, 9, 16, 40] {
                let app = scene(&ink, count, w, h, scale);
                let frame = pilune::frames::switch(&Cx::new(&app, 0, &ink), w as f32 / scale);
                let r = frame.rect;
                assert!(r.x >= 0.0 && r.x + r.w <= w as f32 / scale);
                assert!(r.y + r.h <= h as f32 / scale - 10.0, "{w}x{h} at {scale}, {count}: {r:?}");
            }
        }
    }
}

fn scene(ink: &Ink, count: usize, w: i32, h: i32, scale: f32) -> App {
    let mut app = app(ink);
    app.monitors = vec![MonitorInfo { rect: Rect { x: 0, y: 0, w, h }, scale, hz: 60 }];
    let s = app.switch.as_mut().unwrap();
    let originals = s.windows.clone();
    s.windows.clear();
    for i in 0..count {
        let src = originals[i % originals.len()];
        let entry = app.apps.iter_mut().find(|a| a.windows.iter().any(|w| w.id == src)).unwrap();
        let mut window = entry.windows.iter().find(|w| w.id == src).unwrap().clone();
        window.id = 100 + i as isize;
        if i >= originals.len() {
            window.title = format!("{} · {}", window.title, i + 1);
            window.minimized = false;
        }
        s.windows.push(window.id);
        entry.windows.push(window);
    }
    app
}

#[test]
fn readable_previews() {
    let ink = Ink::new().unwrap();
    for (count, min) in [(2, 280.0), (5, 280.0), (9, 280.0), (16, 240.0), (40, 195.0)] {
        let app = scene(&ink, count, 1920, 1080, 1.0);
        let (node, laid) = view(&ink, &app, 1892.0);
        for (n, r) in all(&node, &laid) {
            if matches!(n.kind, Kind::Window(_)) {
                assert!(r.w >= min, "{count}: {r:?}");
                assert_eq!(n.opacity, 1.0);
            }
        }
    }
}

#[test]
fn styles_fit_and_keep_the_selection_reachable() {
    let ink = Ink::new().unwrap();
    for style in [Previews, Icons, List] {
        for size in [60, 100, 160] {
            for count in [2, 9, 40] {
                for (w, h) in [(1366, 768), (1920, 1080)] {
                    let mut app = scene(&ink, count, w, h, 1.0);
                    let c = &mut app.config.start;
                    c.alt_tab_style = style;
                    c.alt_tab_size = size;
                    c.alt_tab_hints = true;
                    c.alt_tab_dim = 40;
                    c.alt_tab_titles = false;
                    let s = app.switch.as_mut().unwrap();
                    s.picked = count - 1;
                    let last = s.windows[s.picked];
                    let (n, l) = view(&ink, &app, w as f32 - 128.0);
                    let nodes = all(&n, &l);
                    assert!(l.rect.w <= w as f32 - 128.0 && l.rect.h <= h as f32 - 20.0);
                    assert_eq!(nodes.iter().any(|(n, _)| matches!(n.kind, Kind::Window(_))), style == Previews);
                    let cells: Vec<_> = nodes.iter().filter(|(n, _)| n.on.iter().any(|(_, a)| matches!(a, Action::SwitchClick(_)))).collect();
                    assert_eq!(cells.len(), count);
                    let (pick, r) = cells[count - 1];
                    assert!(pick.on.iter().any(|(_, a)| *a == Action::SwitchClick(last)));
                    assert_eq!(pick.opacity, 1.0);
                    assert!((cells[0].0.opacity - 0.6).abs() < 0.001);
                    assert!(r.x >= 0.0 && r.x + r.w <= l.rect.w);
                    if let Some((scroll, _)) = nodes.iter().find(|(n, _)| n.scroll) {
                        assert_eq!(Some(scroll.reveal.as_ref().unwrap().key), pick.key);
                    } else {
                        assert!(r.y + r.h <= l.rect.h);
                    }
                    let labels = words(&n, &l);
                    assert!(labels.iter().any(|(s, _)| Some(s) == pick.label.as_ref()));
                    assert!(labels.iter().any(|(s, _)| s == "Del"));
                }
            }
        }
    }
}

#[test]
#[ignore = "Export sample panels to PILUNE_SWITCH_IMAGES"]
fn render_switcher() {
    fn pictures(ink: &Ink, node: &mut Node<Action>) {
        match &mut node.kind {
            Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) => {
                for child in k {
                    pictures(ink, child);
                }
            }
            Kind::Window(id) => {
                let names = ["cole", "gogh", "agapanthus", "bierstadt", "pourville", "pissarro"];
                let name = names[*id as usize % names.len()];
                node.kind = Kind::Pic(sample_pic(ink, &format!("{name}-small")));
            }
            _ => {}
        }
    }
    let dir = std::path::PathBuf::from(std::env::var_os("PILUNE_SWITCH_IMAGES").unwrap());
    std::fs::create_dir_all(&dir).unwrap();
    let ink = Ink::new().unwrap();
    for (style, size, file) in [
        (Previews, 60, "previews-60"), (Previews, 100, "previews-100"), (Previews, 160, "previews-160"),
        (Icons, 100, "icons-100"), (List, 100, "list-100"),
    ] {
        let mut app = scene(&ink, 9, 1920, 1080, 1.0);
        app.config.start.alt_tab_style = style;
        app.config.start.alt_tab_size = size;
        let (mut node, laid) = view(&ink, &app, 1792.0);
        pictures(&ink, &mut node);
        pilune_ui::save_png(&paint(&ink, &node, &laid, 1.0), &dir.join(format!("{file}.png"))).unwrap();
    }
}
