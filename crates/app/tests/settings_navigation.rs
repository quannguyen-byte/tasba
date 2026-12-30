use pilune::view::{Cx, settings};
use pilune_core::{
    config::{Value, edit},
    msg::{Action, Effect, Msg},
    settings::{Do, nav::Category},
};
use pilune_core::{
    lang, sample,
    settings::{Settings, Tab},
};
use pilune_ui::{Ink, layout, paint, sample_pic, save_png};
use pilune_ui::{
    Laid, hit,
    node::{Kind, Node},
};
use std::time::Instant;

fn check(node: &Node<Action>, laid: &Laid, width: f32, height: f32, clipped: bool) {
    let r = laid.rect;
    assert!(r.x >= -0.5 && r.x + r.w <= width + 0.5, "{:?} {r:?}", node.label);
    if !clipped
        && r.x < 216.
        && let Kind::Text(label, style) = &node.kind
    {
        let text = pilune_ui::text::shape(label, *style, 1000.).unwrap();
        assert!(text.width <= r.w + 0.5 && text.height <= r.h + 0.5, "{label} {r:?}");
    }
    if !clipped {
        assert!(r.y >= -0.5 && r.y + r.h <= height + 0.5, "{:?} {r:?}", node.label);
    }
    if let Kind::Col(k) | Kind::Row(k) | Kind::Stack(k) = &node.kind {
        for (kid, pos) in k.iter().zip(&laid.kids) {
            check(kid, pos, width, height, clipped || node.scroll);
        }
    }
}

fn keyboard(tab: Tab, node: &Node<Action>, laid: &Laid) {
    let tree = hit::build(node, laid, (0., 0.), &Default::default());
    let mut cursor = hit::next_tab(&tree, None, false);
    let mut prev = None;
    for category in Category::ALL {
        let open = category == tab.page().category && category.pages().nth(1).is_some();
        for page in std::iter::once(category.first()).chain(category.pages().filter(|_| open)) {
            if prev.is_none() && tree.targets[cursor.unwrap()].is_input {
                cursor = hit::next_tab(&tree, cursor, false);
            }
            assert_eq!(hit::activate(&tree, cursor.unwrap()), Some(Action::Settings(Do::Open(page))));
            if prev.is_some() {
                assert_eq!(hit::next_arrow(&tree, prev, hit::Dir::Down), cursor);
            }
            prev = cursor;
            cursor = hit::next_tab(&tree, cursor, false);
        }
    }
}

#[test]
fn settings_navigation() {
    let ink = Ink::new().unwrap();
    let mut app = sample::app(&|s| sample_pic(&ink, s));
    let output = std::env::var_os("PILUNE_SETTINGS_OUT").map(std::path::PathBuf::from);
    if let Some(dir) = &output {
        std::fs::create_dir_all(dir).unwrap();
        let cx = Cx::new(&app, 0, &ink);
        for tab in [Tab::Hello, Tab::Bar] {
            let state = Settings { tab, ..Settings::default() };
            let mut times = Vec::new();
            for _ in 0..101 {
                let start = Instant::now();
                let node = settings::settings(&cx, &state);
                std::hint::black_box(layout(&ink, &node, 900., 640.));
                times.push(start.elapsed());
            }
            times.sort();
            eprintln!("{tab:?} median {:?}, p95 {:?}", times[50], times[95]);
        }
    }
    let deadlines = app.wake_deadlines(0);
    for tab in Tab::ALL_WITH_HELLO {
        app.settings = Some(Settings { tab, ..Settings::default() });
        assert_eq!(app.wake_deadlines(0), deadlines);
    }
    app.settings = None;
    let mut failed = Vec::new();
    for (lang, english) in [("vi", false), ("en", true)] {
        lang::set_english(english);
        let dark = app.themes[0].clone();
        for (variant, scale) in [("dark", 1.0), ("light", 1.0), ("compact", 660. / 900.)] {
            let height = 1080;
            app.themes[0] = dark.clone();
            if variant == "light" {
                let mut cfg = app.config.clone();
                cfg.appearance.background_top = "#e0ebff".into();
                cfg.appearance.background_bottom = "#d8dfea".into();
                app.themes[0] = dark.with(&pilune_core::look::Look::resolve(&cfg, &[]));
            }
            app.monitors[0].rect.h = height;
            app.monitors[0].scale = 1.;
            let cx = Cx::new(&app, 0, &ink);
            let (w, h) = settings::window_size(&cx);
            let mut side_row_h = None;
            for tab in Tab::ALL_WITH_HELLO {
                let state = Settings { tab, ..Settings::default() };
                let node = settings::settings(&cx, &state);
                let laid = layout(&ink, &node, w, h);
                assert_eq!((laid.rect.w, laid.rect.h), (w, h));
                let nav_laid = &laid.kids[0].kids[2];
                for item in &nav_laid.kids {
                    let expected = *side_row_h.get_or_insert(item.rect.h);
                    assert!((item.rect.h - expected).abs() < 0.01, "sidebar row height changed on {tab:?}: {} vs {expected}", item.rect.h);
                }
                if let Some(dir) = &output {
                    save_png(&paint(&ink, &node, &laid, scale), &dir.join(format!("{lang}-{variant}-{tab:?}.png"))).unwrap();
                }
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    check(&node, &laid, w, h, false);
                    keyboard(tab, &node, &laid);
                }));
                if result.is_err() { failed.push((lang,variant,tab)); }
            }
        }
    }

    lang::set_english(false);
    // Smaller windows scroll the sidebar without shrinking rows and keep the active row revealed.
    app.monitors[0].scale = 1.;
    app.monitors[0].rect.h = 496;
    {
        let cx = Cx::new(&app, 0, &ink);
        let (w, h) = settings::window_size(&cx);
        assert_eq!(h, 440.);
        let state = Settings { tab: Tab::About, ..Settings::default() };
        let node = settings::settings(&cx, &state);
        let laid = layout(&ink, &node, w, h);
        let Kind::Row(top) = &node.kind else { panic!() };
        let Kind::Col(side_kids) = &top[0].kind else { panic!() };
        assert!(side_kids[2].scroll && side_kids[2].reveal.is_some());
        for item in &laid.kids[0].kids[2].kids {
            assert!((item.rect.h - 31.).abs() < 0.01);
        }
    }
    app.monitors[0].rect.h = 1080;
    app.on(1, Msg::Do(0, Action::Settings(Do::Open(Tab::Music))));
    let fx = app.on(2, Msg::Do(0, Action::Settings(Do::Put("music".into(), "lyrics".into(), Value::Bool(false)))));
    let src = "[music]\nlyrics = true\n";
    let apply = |input: &str, fx: &[Effect]| {
        fx.iter()
            .find_map(|effect| match effect {
                Effect::EditConfig(e) => Some(edit(input, e).unwrap()),
                _ => None,
            })
            .unwrap()
    };
    let changed = apply(src, &fx);
    app.config = pilune_core::config::parse(&changed).unwrap();
    app.on(3, Msg::Do(0, Action::Settings(Do::Open(Tab::Hello))));
    let cx = Cx::new(&app, 0, &ink);
    let state = app.settings.as_ref().unwrap();
    let node = settings::settings(&cx, state);
    let mut laid = layout(&ink, &node, 900., 640.);
    // Show the bottom of Overview, where history follows the quick controls.
    fn scroll_to_end(laid: &mut Laid) {
        fn shift(laid: &mut Laid, offset: f32) {
            laid.rect.y -= offset;
            for child in &mut laid.kids { shift(child, offset); }
        }
        let last = laid.kids.last().unwrap().rect;
        let offset = (last.y + last.h + 16. - laid.rect.y - laid.rect.h).max(0.);
        for child in &mut laid.kids { shift(child, offset); }
    }
    scroll_to_end(&mut laid.kids[1].kids[1]);
    let tree = hit::build(&node, &laid, (0., 0.), &Default::default());
    let undo = hit::focusables(&tree)
        .into_iter()
        .filter_map(|i| hit::activate(&tree, i))
        .find(|a| matches!(a, Action::Settings(Do::UndoChange(_))))
        .unwrap();
    if let Some(dir) = &output {
        save_png(&paint(&ink, &node, &laid, 1.), &dir.join("recent.png")).unwrap();
        let search = Settings { find: "nhac".into(), ..Settings::default() };
        let results = settings::settings(&cx, &search);
        let laid = layout(&ink, &results, 900., 640.);
        save_png(&paint(&ink, &results, &laid, 1.), &dir.join("search.png")).unwrap();
    }
    assert!(failed.is_empty(), "{failed:?}");
    assert_eq!(apply(&changed, &app.on(4, Msg::Do(0, undo))), src);
}
