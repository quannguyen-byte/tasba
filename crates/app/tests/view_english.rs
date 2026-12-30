//! Cờ ngôn ngữ dùng chung cả tiến trình, nên mọi cảnh tiếng Anh nằm trong một bài riêng.
use pilune::view::{self, Cx, settings};
use pilune_core::lang;
use pilune_core::msg::{Action, Card, ControlPage, Msg, Page};
use pilune_core::sample;
use pilune_core::settings::{Settings, Tab};
use pilune_core::taskmgr::TaskMgrState;
use pilune_ui::node::{Kind, Node};
use pilune_ui::{Ink, Laid, layout, paint, sample_pic, save_png};

fn check(name: &str, n: &Node<Action>, l: &Laid, width: f32) {
    let r = l.rect;
    assert!(r.x >= -0.5 && r.x + r.w <= width + 0.5, "{name}: {:?} {r:?}", n.label);
    if !n.on.is_empty() && n.label.is_some() {
        assert!(r.w >= 27.99 && r.h >= 27.99, "{name}: {:?} {r:?}", n.label);
    }
    if let Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) = &n.kind {
        for (kid, laid) in k.iter().zip(&l.kids) {
            check(name, kid, laid, width);
        }
    }
}

fn labels<'a>(n: &'a Node<Action>, out: &mut Vec<&'a str>) {
    match &n.kind {
        Kind::Text(s, _) => out.push(s),
        Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) => {
            for child in k {
                labels(child, out);
            }
        }
        _ => {}
    }
}

#[test]
fn english_views_and_bilingual_search() {
    let ink = Ink::new().unwrap();
    let pic = |s: &str| sample_pic(&ink, s);
    let app = sample::app(&pic);
    let cx = Cx::new(&app, 0, &ink);
    for english in [false, true] {
        lang::set_english(english);
        for query in ["Màn hình", "Display"] {
            let mut start = sample::start(&pic);
            start.on(0, Msg::Do(0, Action::StartType(query.into())));
            let n = view::start(&Cx::new(&start, 0, &ink));
            let mut words = Vec::new();
            labels(&n, &mut words);
            let title = words.iter().find(|s| matches!(**s, "Màn hình" | "Display"));
            assert_eq!(title.copied(), Some(if english { "Display" } else { "Màn hình" }));
            assert!(!english || !words.contains(&"Màn hình"), "giao diện tiếng Anh còn chữ tiếng Việt");
        }
        for (query, tab, vi, en) in [
            ("Kính mờ", Tab::Glass, "Chất liệu nền", "Background"),
            ("Frosted glass", Tab::Glass, "Chất liệu nền", "Background"),
            ("Chiều cao thanh", Tab::Bar, "Chiều cao thanh", "Bar height"),
            ("transparent", Tab::Bar, "Độ đục nền thanh", "Bar background opacity"),
            ("trong suốt", Tab::Bar, "Độ đục nền thanh", "Bar background opacity"),
            ("Icon spacing", Tab::Apps, "Khoảng cách biểu tượng", "Icon spacing"),
            ("Độ đục nền thanh", Tab::Bar, "Độ đục nền thanh", "Bar background opacity"),
            ("Bar height", Tab::Bar, "Chiều cao thanh", "Bar height"),
            ("Lịch sử tác vụ", Tab::Privacy, "Ghi lịch sử tác vụ", "Record task history"),
            ("Record task history", Tab::Privacy, "Ghi lịch sử tác vụ", "Record task history"),
        ] {
            let hits = settings::search_index_hits(&cx, query);
            let want = if english { en } else { vi };
            assert!(hits.iter().any(|(page, name)| *page == tab && name == want), "{english} {query}");
        }
    }
    for (index, &(_, native)) in lang::LANGUAGES.iter().enumerate() {
        let choice = pilune_core::config::Language::Other(index as u8 + 2);
        lang::select(choice, || unreachable!());
        let mut selected = sample::app(&pic);
        selected.config.appearance.language = choice;
        let selected_cx = Cx::new(&selected, 0, &ink);
        for (cx_ref, language_menu) in [(&selected_cx, false), (&cx, true)] {
            for tab in [Tab::Language, Tab::Hello] {
                let settings = Settings { tab, advanced: true, language_menu, ..Settings::default() };
                let node = settings::settings(cx_ref, &settings);
                let mut words = Vec::new();
                labels(&node, &mut words);
                assert!(words.contains(&native), "{tab:?} menu={language_menu}");
                let laid = layout(&ink, &node, settings::SIZE.0, 2000.0);
                check(native, &node, &laid, laid.rect.w);
            }
        }
    }
    lang::set_english(true);
    let draw = |name: &str, n: Node<Action>, w| {
        let l = layout(&ink, &n, w, 2000.0);
        check(name, &n, &l, l.rect.w);
        if let Ok(dir) = std::env::var("PILUNE_OUT") {
            save_png(&paint(&ink, &n, &l, 1.0), &std::path::Path::new(&dir).join(format!("{name}.png"))).unwrap();
        }
    };
    draw("home", view::panel(&cx, Page::Home), 438.0);
    let clips = sample::coding(&pic);
    draw("clipboard", view::panel(&Cx::new(&clips, 0, &ink), Page::Clips), 438.0);
    draw("preview", view::card(&cx, &Card::Windows("vscode".into())), 600.0);
    draw("taskmgr", view::taskmgr::taskmgr(&cx, &TaskMgrState::default()), 1200.0);
    for tab in Tab::ALL_WITH_HELLO {
        let s = Settings { tab, hello: tab == Tab::Hello, ..Settings::default() };
        draw(&format!("settings-{tab:?}"), settings::settings(&cx, &s), settings::SIZE.0);
    }
    let start = sample::start(&pic);
    let cx = Cx::new(&start, 0, &ink);
    let frame = &pilune::frames::pill(&cx, 1920.0)[0];
    let start = view::start(&cx).fill(frame.fill.clone()).radius(frame.radius[0]);
    draw("start", start, view::start_width(&cx));
    use ControlPage::*;
    for page in [Main, Wifi, Bluetooth, Sound, Display, Power, Awake] {
        let app = sample::control(&pic, page);
        draw(&format!("cc-{page:?}"), view::control(&Cx::new(&app, 0, &ink), page), 440.0);
    }
}
