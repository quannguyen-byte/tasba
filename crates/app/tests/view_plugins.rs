//! Dựng ảnh từng trang thiết lập, cùng ba plugin kèm sẵn (`npm`, `crates-io`, `coin`) trên thanh và trong thẻ để soi bằng mắt.
//!
//! Đặt `PILUNE_OUT` là thư mục nhận ảnh PNG, thêm `PLUGIN_EN=1` để dựng cả bộ bằng tiếng Anh.

use std::collections::BTreeMap;

use pilune::view::{self, Cluster, Cx};
use pilune_core::app::App;
use pilune_core::data::{Clock, Unix};
use pilune_core::msg::{Action, Card};
use pilune_core::widget::site::Site;
use pilune_core::plugin::{IconRef, Now, Spec};
use pilune_core::sample;
use pilune_core::widget::{Glyph, Plugin, PluginState, intern};
use pilune_platform::plugins::BUNDLED;
use pilune_ui::node::{Kind, Node};
use pilune_ui::{Ink, Laid, layout, paint, sample_pic, save_png};

const NOW_UNIX: Unix = 1_798_192_800; // 2026-12-25 10:00:00 UTC
const NOW: Now = Now { unix: NOW_UNIX, tz: 7 * 3_600 };

fn bundled_spec(id: &str) -> Spec {
    let (_, src) = BUNDLED.iter().find(|(name, _)| *name == id).unwrap_or_else(|| panic!("thiếu plugin {id}"));
    Spec::parse(id, src).unwrap_or_else(|e| panic!("lỗi đọc {id}: {e}"))
}

fn npm_week_json() -> String {
    let counts = [
        2_810_000, 2_950_000, 3_120_000, 3_240_000, 3_090_000, 1_920_000, 1_780_000,
        3_150_000, 3_320_000, 3_480_000, 3_510_000, 3_290_000, 2_040_000, 1_890_000,
        3_410_000, 3_620_000, 3_750_000, 3_690_000, 3_450_000, 2_180_000, 2_010_000,
        3_580_000, 3_810_000, 3_940_000, 4_020_000, 3_790_000, 2_310_000, 2_190_000,
        3_860_000, 4_120_000,
    ];
    let rows: Vec<String> = counts
        .iter()
        .enumerate()
        .map(|(i, &n)| {
            let day = if i < 5 { format!("2026-11-{}", 26 + i) } else { format!("2026-12-{:02}", i - 4) };
            format!(r#"{{"day":"{day}","downloads":{n}}}"#)
        })
        .collect();
    format!(r#"{{"package":"react","downloads":[{}]}}"#, rows.join(","))
}

const NPM_PACKAGE_JSON: &str = r#"{
  "name": "react",
  "version": "19.1.0",
  "description": "React is a JavaScript library for building user interfaces."
}"#;

const CRATES_JSON: &str = r#"{
  "crate": {
    "id": "serde",
    "name": "serde",
    "description": "A generic serialization/deserialization framework",
    "downloads": 438200000,
    "recent_downloads": 46800000,
    "newest_version": "1.0.219",
    "updated_at": "2026-12-25T07:15:00Z"
  },
  "versions": [
    { "num": "1.0.219", "created_at": "2026-12-20T10:00:00Z", "downloads": 8420000 },
    { "num": "1.0.218", "created_at": "2026-11-28T09:00:00Z", "downloads": 11300000 },
    { "num": "1.0.217", "created_at": "2026-11-04T08:00:00Z", "downloads": 14750000 },
    { "num": "1.0.216", "created_at": "2026-10-15T12:00:00Z", "downloads": 9610000 },
    { "num": "1.0.215", "created_at": "2026-09-22T12:00:00Z", "downloads": 7120000 }
  ]
}"#;

fn wave_json(base: f64, slope: f64, amp: f64, freq: f64, cos: bool) -> String {
    let pts: Vec<String> = (0..28)
        .map(|i| {
            let phase = i as f64 * freq;
            let osc = if cos { phase.cos() } else { phase.sin() };
            format!("{:.2}", base + i as f64 * slope + osc * amp)
        })
        .collect();
    format!("[{}]", pts.join(","))
}

fn coin_json() -> String {
    let btc = wave_json(92_400.0, 145.0, 980.0, 0.65, false);
    let eth = wave_json(3_520.0, -4.0, 48.0, 0.8, true);
    let sol = wave_json(176.0, 0.55, 4.2, 0.5, false);
    format!(
        r#"[
  {{
    "id": "bitcoin",
    "symbol": "btc",
    "name": "Bitcoin",
    "current_price": 96420.0,
    "price_change_percentage_24h": 2.45,
    "high_24h": 97250.0,
    "low_24h": 93800.0,
    "market_cap": 1910000000000,
    "sparkline_in_7d": {{ "price": {btc} }}
  }},
  {{
    "id": "ethereum",
    "symbol": "eth",
    "name": "Ethereum",
    "current_price": 3412.0,
    "price_change_percentage_24h": -0.82,
    "high_24h": 3510.0,
    "low_24h": 3360.0,
    "market_cap": 411000000000,
    "sparkline_in_7d": {{ "price": {eth} }}
  }},
  {{
    "id": "solana",
    "symbol": "sol",
    "name": "Solana",
    "current_price": 189.40,
    "price_change_percentage_24h": 4.18,
    "high_24h": 192.0,
    "low_24h": 179.5,
    "market_cap": 91200000000,
    "sparkline_in_7d": {{ "price": {sol} }}
  }}
]"#
    )
}

fn make_plugin(id: &str, entries: &[(&str, &str)], state: PluginState) -> Plugin {
    let spec = bundled_spec(id);
    let cfg = BTreeMap::new();
    let (fields, _) = spec.effective_fields(&cfg, &BTreeMap::new());
    let icon = match spec.icon_ref() {
        IconRef::Builtin(name) => Some(Glyph::Icon(intern(name))),
        _ => None,
    };
    let face = if matches!(state, PluginState::Ok(_)) {
        spec.render_json(entries, &cfg, NOW).unwrap()
    } else {
        Default::default()
    };
    Plugin {
        id: intern(id),
        name: spec.name.clone(),
        about: spec.about.clone(),
        group: spec.group.clone(),
        icon,
        bundled: true,
        hosts: spec.hosts(&cfg),
        command: spec.command_display(),
        fields,
        steps: spec.steps.clone(),
        login: spec.login.as_ref().map(|l| (l.field.clone(), pilune_core::widget::LoginState::Ready)),
        key_page: spec.key_page.clone(),
        help: spec.help.clone(),
        state,
        face,
    }
}

fn sample_app(ink: &Ink) -> App {
    let app = sample::app(&|name| sample_pic(ink, name));
    pilune_core::lang::set_english(std::env::var_os("PLUGIN_EN").is_some());
    app
}

fn app(ink: &Ink) -> App {
    let mut app = sample_app(ink);
    app.clock = Clock { unix: NOW_UNIX, year: 2026, month: 12, day: 25, weekday: 4, hour: 17, minute: 0 };
    app.clock_at = 0;
    let npm_week = npm_week_json();
    let coin = coin_json();
    app.widgets.plugins.push(make_plugin(
        "npm",
        &[("week", &npm_week), ("subscriptions", NPM_PACKAGE_JSON)],
        PluginState::Ok(NOW_UNIX - 120),
    ));
    app.widgets.plugins.push(make_plugin(
        "crates-io",
        &[("crate", CRATES_JSON)],
        PluginState::Ok(NOW_UNIX - 300),
    ));
    app.widgets.plugins.push(make_plugin(
        "coin",
        &[("price", &coin)],
        PluginState::Ok(NOW_UNIX - 60),
    ));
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
    let bmp = paint(ink, n, &laid, 1.0);
    assert!(bmp.px.iter().any(|&v| v != 0), "{name}: ảnh trống hoàn toàn");
    if let Ok(dir) = std::env::var("PILUNE_OUT") {
        std::fs::create_dir_all(&dir).unwrap();
        save_png(&bmp, &std::path::Path::new(&dir).join(format!("{name}.png"))).unwrap();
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
fn bundled_plugins_render_chips_and_cards_cleanly() {
    let ink = Ink::new().unwrap();
    let app = app(&ink);
    let cx = Cx::new(&app, 0, &ink);
    for id in ["npm", "crates-io", "coin"] {
        let wid = intern(id);
        let card = view::card(&cx, &Card::Widget(wid));
        let laid = look(&format!("card-plugin-{id}"), &ink, &card);
        assert_eq!(laid.rect.w, 380.0, "{id}");
        assert!(laid.rect.h > 180.0, "{id}: thẻ quá thấp {:?}", laid.rect);

        let chip = view::cluster(&cx, Cluster::Widget(wid));
        let chip_laid = look(&format!("chip-plugin-{id}"), &ink, &chip);
        assert!(chip_laid.rect.w > 60.0, "{id}: cụm quá hẹp {:?}", chip_laid.rect);
    }
}

#[test]
fn plugin_setup_and_failed_states_draw_cleanly_with_builtin_icon() {
    let ink = Ink::new().unwrap();
    let mut app = sample_app(&ink);
    app.clock = Clock { unix: NOW_UNIX, year: 2026, month: 12, day: 25, weekday: 4, hour: 17, minute: 0 };
    app.widgets.plugins.push(make_plugin("npm", &[], PluginState::NeedsSetup));
    let coin = coin_json();
    let mut failed = make_plugin("coin", &[("price", &coin)], PluginState::Ok(NOW_UNIX - 60));
    failed.state = PluginState::Failed(pilune_core::t!("Đã hỏi quá nhiều lần, hãy thử lại sau", "Too many requests. Try again later").into());
    app.widgets.plugins.push(failed);
    let cx = Cx::new(&app, 0, &ink);
    look("chip-plugin-npm-setup", &ink, &view::cluster(&cx, Cluster::Widget(intern("npm"))));
    look("card-plugin-npm-setup", &ink, &view::card(&cx, &Card::Widget(intern("npm"))));
    look("card-plugin-coin-error", &ink, &view::card(&cx, &Card::Widget(intern("coin"))));
}

#[test]
fn account_settings() {
    use pilune_core::settings::{Settings, Tab};
    use pilune_core::widget::LoginState;
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    for (name, state, key) in [
        ("locked", LoginState::Ready, false),
        ("wait", LoginState::Waiting, false),
        ("done", LoginState::Connected, false),
        ("key", LoginState::Ready, true),
    ] {
        let mut dub = make_plugin("dub", &[], PluginState::Off);
        dub.login = Some(("key".into(), state));
        app.widgets.plugins = vec![dub];
        let s = Settings { tab: Tab::Plugins, plugin: Some("dub"), show_key: key, ..Settings::default() };
        let frame = pilune::frames::settings(&Cx::new(&app, 0, &ink), &s);
        let laid = look(&format!("dub-{name}"), &ink, &frame.content.fill(frame.fill));
        assert_eq!((laid.rect.w, laid.rect.h), view::settings::SIZE);
    }
}

fn check_buttons(name: &str, n: &Node<Action>, laid: &Laid) {
    use pilune_ui::hit::{at, build, rect_contains};
    let tree = build(n, laid, (0., 0.), &Default::default());
    let mut offsets = vec![std::collections::HashMap::new()];
    for scroll in &tree.targets {
        if let Some(key) = scroll.scroll_key && scroll.scroll_max > 0.0 {
            let steps = (scroll.scroll_max / (scroll.rect.h * 0.75)).ceil() as usize;
            for i in 1..=steps {
                offsets.push([(key, scroll.scroll_max * i as f32 / steps as f32)].into());
            }
        }
    }
    let mut count = 0;
    for offset in offsets {
        let tree = build(n, laid, (0., 0.), &offset);
        for t in &tree.targets {
            let Some(label) = &t.label else { continue };
            let (x, y) = (t.rect.x + t.rect.w * 0.5, t.rect.y + t.rect.h * 0.5);
            if !t.is_clickable() || !rect_contains(laid.rect, x, y)
                || t.clip.is_some_and(|clip| !rect_contains(clip, x, y)) { continue; }
            assert_eq!(at(&tree, x, y).map(|h| h.id), Some(t.id), "{name}: {label}");
            count += 1;
        }
    }
    assert!(count > 0, "{name}");
}

#[test]
fn setup_pages() {
    use pilune_core::settings::{Settings, Slot, Tab};
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    app.widgets.plugins = BUNDLED.iter().map(|(id, _)| {
        let spec = bundled_spec(id);
        let missing = spec.effective_fields(&BTreeMap::new(), &BTreeMap::new()).1;
        make_plugin(id, &[], if missing { PluginState::NeedsSetup } else { PluginState::Off })
    }).collect();
    let render = |app: &App, name: &str, s: &Settings| {
        let frame = pilune::frames::settings(&Cx::new(app, 0, &ink), s);
        let n = frame.content.fill(frame.fill);
        let laid = look(name, &ink, &n);
        check_buttons(name, &n, &laid);
    };
    let mut s = Settings { tab: Tab::Plugins, ..Settings::default() };
    render(&app, "kho", &s);
    for &(id, _) in BUNDLED {
        s.plugin = Some(id);
        s.show_key = false;
        render(&app, id, &s);
        if bundled_spec(id).login.is_some() {
            s.show_key = true;
            render(&app, &format!("{id}-api"), &s);
        }
    }
    s.plugin = Some("stripe");
    s.editing = Some(Slot::Secret("stripe", "key".into()));
    s.text = "rk_live_fake_secret".into();
    render(&app, "enter-key", &s);
    s.stage_field("key", "rk_live_fake_secret");
    s.plugin_form.result = Some(Err(pilune_core::t!("Thiếu quyền đọc, hãy kiểm tra quyền đã chọn", "Read access denied. Check the permissions").into()));
    render(&app, "error", &s);
    s.plugin_form.result = Some(Ok(pilune_core::t!("850 USD · 12 đơn", "$850 · 12 orders").into()));
    s.plugin_form.draft.clear();
    let stripe = app.widgets.plugins.iter_mut().find(|p| p.id == "stripe").unwrap();
    stripe.fields[0].value = "••••••••".into();
    render(&app, "success", &s);
    for (name, state) in [
        ("wait", pilune_core::widget::LoginState::Waiting),
        ("connections", pilune_core::widget::LoginState::Connected),
        ("sign-out", pilune_core::widget::LoginState::SigningOut),
        ("machine-session", pilune_core::widget::LoginState::Local { tool: "vercel", connected: false }),
        ("connected", pilune_core::widget::LoginState::Local { tool: "vercel", connected: true }),
    ] {
        let id = if name == "machine-session" || name == "connected" { "vercel" } else { "dub" };
        let p = app.widgets.plugins.iter_mut().find(|p| p.id == id).unwrap();
        p.login = Some(("key".into(), state));
        let s = Settings { tab: Tab::Plugins, plugin: Some(id), ..Settings::default() };
        render(&app, name, &s);
    }
}

#[test]
fn old_check_cannot_clear_a_new_draft_when_reopening_the_same_plugin() {
    use pilune_core::msg::{Event, Msg};
    use pilune_core::settings::Do;
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    app.widgets.plugins.push(make_plugin("youtube", &[], PluginState::NeedsSetup));
    let run = |app: &mut App, action| app.on(10, Msg::Do(0, Action::Settings(action)));
    let check = |app: &mut App, channel| {
        run(app, Do::Plugin(Some("youtube")));
        app.settings.as_mut().unwrap().stage_field("channel", channel);
        run(app, Do::CheckPlugin);
        app.settings.as_ref().unwrap().plugin_form.checking.unwrap()
    };
    let old = check(&mut app, "@one");
    run(&mut app, Do::Plugin(None));
    let new = check(&mut app, "@two");
    app.on(11, Msg::Event(Event::PluginChecked("youtube", old, Default::default(), Ok("42".into()))));
    let form = &app.settings.as_ref().unwrap().plugin_form;
    assert_eq!(form.checking, Some(new));
    assert_eq!(form.draft["channel"], "@two");
}

#[test]
fn setup_click_and_failed_check_keep_the_draft_private() {
    use pilune_core::msg::{Effect, Event, Msg};
    use pilune_core::settings::{Ask, Do, Slot, Tab};
    use pilune_ui::node::Gesture;
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    app.widgets.plugins.push(make_plugin("youtube", &[], PluginState::NeedsSetup));
    let cx = Cx::new(&app, 0, &ink);
    let open = Action::Settings(Do::Plugin(Some("youtube")));
    for (n, open) in [
        (view::cluster(&cx, Cluster::Widget("youtube")), &Action::Site(Site::YouTube)),
        (view::card(&cx, &Card::Widget("youtube")), &open),
    ] {
        let laid = layout(&ink, &n, 800., 600.);
        let tree = pilune_ui::hit::build(&n, &laid, (0., 0.), &Default::default());
        assert!(tree.targets.iter().any(|t| t.gesture(Gesture::Click) == Some(open)));
    }
    assert!(app.on(0, Msg::Do(0, Action::Site(Site::YouTube))).contains(&Effect::Site(Site::YouTube)));
    app.on(1, Msg::Do(0, open));
    assert_eq!(app.settings.as_ref().unwrap().tab, Tab::Plugins);
    let run = |app: &mut App, action| app.on(2, Msg::Do(0, Action::Settings(action)));
    run(&mut app, Do::Edit(Some(Slot::Secret("youtube", "key".into()))));
    run(&mut app, Do::Typing("  demo-key\r\n".into()));
    run(&mut app, Do::Edit(Some(Slot::Text("plugin.youtube".into(), "channel".into()))));
    run(&mut app, Do::Typing("https://youtube.com/@demo/videos".into()));
    let fx = run(&mut app, Do::CheckPlugin);
    assert!(!fx.iter().any(|f| matches!(f, Effect::EditConfig(_))));
    let req = fx.iter().find_map(|f| match f {
        Effect::Settings(Ask::CheckPlugin(c)) => Some(c),
        _ => None,
    }).unwrap();
    assert_eq!(req.secrets["key"], "demo-key");
    assert_eq!(req.public["channel"], "@demo");
    assert!(!req.public.contains_key("key"));
    let fx = app.on(3, Msg::Event(Event::PluginChecked(req.id, req.turn, req.public.clone(), Err("error".into()))));
    assert!(!fx.iter().any(|f| matches!(f, Effect::EditConfig(_))));
    assert_eq!(app.settings.as_ref().unwrap().plugin_form.draft["key"], "demo-key");
    run(&mut app, Do::CheckPlugin);
    let next = app.settings.as_ref().unwrap().plugin_form.checking.unwrap();
    let fx = app.on(4, Msg::Event(Event::PluginChecked(req.id, next, req.public.clone(), Ok("42".into()))));
    assert!(fx.iter().any(|f| matches!(f, Effect::EditConfig(_))));
    assert!(app.settings.as_ref().unwrap().plugin_form.draft.is_empty());

    let mut custom = make_plugin("youtube", &[], PluginState::NeedsSetup);
    custom.bundled = false;
    custom.id = "demo";
    app.widgets.plugins.push(custom.clone());
    run(&mut app, Do::Plugin(Some("demo")));
    app.settings.as_mut().unwrap().stage_field("key", "draft");
    custom.fields[0].secret = false;
    app.on(5, Msg::Event(Event::Plugins(vec![custom])));
    assert!(app.settings.as_ref().unwrap().plugin_form.draft.is_empty());
}
