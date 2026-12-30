//! Đo thời gian dựng một khung của Start. Chạy tay: `cargo test --release -p pilune --test latency -- --ignored --nocapture`.

use std::time::Instant;

use pilune::frames;
use pilune::view::Cx;
use pilune_core::data::Installed;
use pilune_core::msg::{Action, Event, Msg, Nav};
use pilune_core::sample;
use pilune_core::start::View;
use pilune_ui::{Ui, Win, sample_pic};

#[test]
#[ignore = "chỉ để đo, cần bản release"]
fn frame_times() {
    let ui = Ui::new().unwrap();
    let ink = ui.ink().clone();
    let mut app = sample::start(&|name| sample_pic(&ink, name));
    let icons: Vec<_> = app.start.icons.values().cloned().collect();
    let apps = (0..300).map(|i| Installed {
        id: format!("a{i}"),
        name: format!("{} Ứng dụng số {i}", (b'A' + (i % 26) as u8) as char),
        exe: String::new(),
        since: None,
        loose: false,
    });
    app.on(0, Msg::Event(Event::Installed(apps.collect())));
    let win: Win<Action> = Win::new(&ui, false, |_| {}).unwrap();
    win.origin(0, 0, 1.0);
    win.visible(true);
    app.on(0, Msg::Do(0, Action::Dismiss));
    win.set(frames::pill(&Cx::new(&app, 0, &ink), 1920.0));
    let batch = |from: usize| (from..from + 50).map(|i| (format!("a{i}"), icons[i % icons.len()].clone())).collect();
    let steps = [
        ("mở Start", Msg::Do(0, Action::StartButton)),
        ("đóng Start", Msg::Do(0, Action::StartButton)),
        ("mở lần hai", Msg::Do(0, Action::StartButton)),
        ("mở trang", Msg::Do(0, Action::StartGo(View::All))),
        ("50 icon tới", Msg::Event(Event::Icons(batch(0)))),
        ("50 icon nữa", Msg::Event(Event::Icons(batch(50)))),
        ("mũi tên", Msg::Do(0, Action::StartNav(Nav::Down))),
        ("mũi tên", Msg::Do(0, Action::StartNav(Nav::Down))),
        ("tới chữ T", Msg::Do(0, Action::StartLetter('T'))),
        ("gõ a", Msg::Do(0, Action::StartType("a".into()))),
        ("gõ ap", Msg::Do(0, Action::StartType("ap".into()))),
        ("xoá", Msg::Do(0, Action::StartType(String::new()))),
    ];
    for (name, msg) in steps {
        let t = Instant::now();
        app.on(0, msg);
        let core = t.elapsed();
        let frames = frames::pill(&Cx::new(&app, 0, &ink), 1920.0);
        let view = t.elapsed();
        win.set(frames);
        println!("{name:14} lõi {:5.1} | dựng cây {:5.1} | vẽ {:6.1} ms", ms(core), ms(view - core), ms(t.elapsed() - view));
    }
}

fn ms(d: std::time::Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

#[test]
#[ignore = "chỉ để đo, cần bản release"]
fn drag_times() {
    use pilune_core::data::Volume;
    use pilune_core::msg::{Card, ControlPage, Place};
    let ui = Ui::new().unwrap();
    let ink = ui.ink().clone();
    let mut app = sample::control(&|name| sample_pic(&ink, name), ControlPage::Main);
    let win: Win<Action> = Win::new(&ui, false, |_| {}).unwrap();
    win.origin(0, 0, 1.0);
    win.visible(true);
    let place = Place::Card(Card::Control(ControlPage::Main));
    let anchor = pilune_ui::RectF { x: 1700.0, y: 10.0, w: 200.0, h: 34.0 };
    let (mut bar, mut pill, mut pop, mut set) = (0.0, 0.0, 0.0, 0.0);
    for v in 0..100u8 {
        app.volume = Volume { level: v, muted: false };
        let cx = Cx::new(&app, 0, &ink);
        let t = Instant::now();
        let _ = frames::bar(&cx, 1920.0);
        bar += ms(t.elapsed());
        let t = Instant::now();
        let _ = frames::pill(&cx, 1920.0);
        pill += ms(t.elapsed());
        let t = Instant::now();
        let f = frames::pop(&cx, &place, 1920.0, anchor);
        pop += ms(t.elapsed());
        let t = Instant::now();
        win.set(f.into_iter().collect());
        set += ms(t.elapsed());
    }
    println!("mỗi bước kéo: thanh {:.2}, pill {:.2}, thẻ {:.2}, đưa lên cửa sổ {:.2} ms", bar / 100.0, pill / 100.0, pop / 100.0, set / 100.0);
}
