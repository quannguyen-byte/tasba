use pilune::view::{self, Cx, billing::logo};
use pilune_core::{
    app::{App, Pill},
    data::Clock,
    lang,
    msg::{Action, Card, Event, Msg, Page},
    widget::{
        self,
        billing::{Do, Plan},
        services::SERVICES,
        time::{self, day_number},
    },
};
use pilune_ui::{
    Ink,
    icons::MONO,
    layout,
    node::{Len, Node, col, row, text},
    paint, save_png,
};
fn look(ink: &Ink, name: &str, node: Node<Action>) {
    let laid = layout(ink, &node, 1200., 3000.);
    assert!(laid.rect.h > 0.);
    let bitmap = paint(ink, &node, &laid, 1.);
    if let Ok(path) = std::env::var("PILUNE_OUT") {
        std::fs::create_dir_all(&path).unwrap();
        save_png(
            &bitmap,
            &std::path::Path::new(&path).join(format!("{name}.png")),
        )
        .unwrap();
    }
}
#[test]
fn subscriptions() {
    let ink = Ink::new().unwrap();
    assert!(MONO.windows(2).all(|p| p[0].0 < p[1].0));
    let grid = SERVICES
        .chunks(4)
        .map(|chunk| {
            row(chunk
                .iter()
                .map(|&(name, _, key, _)| {
                    if !key.is_empty() {
                        let glyph = pilune_ui::node::icon::<Action>(key, 24.)
                            .color(pilune_core::color::WHITE);
                        let bounds = layout(&ink, &glyph, 24., 24.);
                        assert!(
                            paint(&ink, &glyph, &bounds, 1.)
                                .px
                                .as_chunks::<4>()
                                .0
                                .iter()
                                .any(|px| px[3] > 128),
                            "{key}"
                        );
                        assert!(MONO.binary_search_by_key(&key, |p| p.0).is_ok(), "{key}")
                    }
                    row([logo(name, 30.), text(name, 14., 600)])
                        .gap(9.)
                        .w(Len::Px(205.))
                })
                .collect::<Vec<_>>())
        })
        .collect::<Vec<_>>();
    look(
        &ink,
        "logo",
        col(grid)
            .gap(8.)
            .pad(15., 15., 15., 15.)
            .bg(pilune_core::color::Color::rgb(0x22232A)),
    );
    for english in [false, true] {
        lang::set_english(english);
        let mut app = App::new(Default::default(), Default::default());
        app.config.pill.tiles = vec!["calendar".into(), "subscriptions".into()];
        let dn = day_number(2026, 12, 25) as i32;
        for (i, name) in [
            "Netflix",
            "Spotify",
            "YouTube Premium",
            "Claude",
            "Internet",
            "Một gói đăng ký có tên rất dài để kiểm tra việc hiển thị",
        ]
        .iter()
        .enumerate()
        {
            app.saved.widgets.time.plans.push(Plan {
                id: i as u32 + 1,
                name: name.to_string(),
                unit: if i == 3 { "USD" } else { "VND" }.into(),
                amount: Some(if i == 3 { 1999 } else { 99000 }),
                months: 1,
                anchor: if i == 5 { dn + 2 } else { dn },
                trial: None,
                paused: false,
                note: String::new(),
                lead: 3,
                warned: None,
                notified: None,
            });
        }
        let clock = Clock {
            year: 2026,
            month: 12,
            day: 25,
            hour: 14,
            minute: 5,
            weekday: 4,
            unix: 1798182300,
        };
        app.on(0, Msg::Event(Event::Clock(clock)));
        app.on(
            1,
            Msg::Event(Event::Widget(widget::Data::Time(time::Data::Quiet(false)))),
        );
        assert!(matches!(app.pill, Pill::Renewal(..)));
        let cx = Cx::new(&app, 0, &ink);
        let snap = |name: &str, n| {
            look(
                &ink,
                &format!("{name}{}", if english { "-en" } else { "" }),
                n,
            )
        };
        snap("pill", view::pill(&cx));
        snap("thanh", view::cluster(&cx, view::Cluster::Widget("subscriptions")));
        snap("calendar", view::card(&cx, &Card::Widget("calendar")));
        snap("list", view::card(&cx, &Card::Widget("subscriptions")));
        snap("today", view::panel(&cx, Page::Home));
        app.on(
            2,
            Msg::Do(
                0,
                Action::Widget(widget::Do::Time(time::Do::Billing(Do::Edit(None)))),
            ),
        );
        snap(
            "add",
            view::card(&Cx::new(&app, 0, &ink), &Card::Widget("subscriptions")),
        );
        let change = |app: &mut App, a| {
            app.on(
                3,
                Msg::Do(0, Action::Widget(widget::Do::Time(time::Do::Billing(a)))),
            );
        };
        change(&mut app, Do::Type(0, "spot".into()));
        snap(
            "search",
            view::card(&Cx::new(&app, 0, &ink), &Card::Widget("subscriptions")),
        );
        change(&mut app, Do::Pick(0, "Spotify".into()));
        change(&mut app, Do::Type(1, "59000".into()));
        change(&mut app, Do::Calendar(Some((4, dn.into()))));
        snap(
            "day",
            view::card(&Cx::new(&app, 0, &ink), &Card::Widget("subscriptions")),
        );
        change(&mut app, Do::Pick(4, "31/01/2027".into()));
        change(&mut app, Do::Save);
        let saved = app.saved.widgets.time.plans.last().unwrap();
        assert_eq!(saved.amount, Some(59000));
        assert_eq!(i64::from(saved.anchor), day_number(2027, 1, 31));
    }
}
