use crate::{
    frames,
    view::{Cluster, Cx},
};
use pilune_core::{
    app::{App, Open, Pill},
    config::{self, Edge, FontWeight, Shape, UiSize},
    data::{Timer, TimerKind},
    msg::{Page, Place},
    sample,
};
use pilune_ui::{Ink, Ui, Win, node::Key, sample_pic};

fn reporter(ink: &Ink) -> App {
    let mut a = sample::app(&|name| sample_pic(ink, name));
    a.config = config::parse(
        r#"
[bar]
position = "top"
other_screens = true
left = ["wallpaper", "project"]
right = ["apps", "github", "quota", "machine"]
height = 34
icon_size = 22
[appearance]
theme = "smoke"
size = "large"
[pill]
shape = "floating"
edge = "bar"
"#,
    )
    .unwrap();
    a.themes[0] = a.themes[0].with(&pilune_core::look::Look::resolve(&a.config, &[]));
    a.pill = Pill::Date;
    a.waiting = false;
    a.clock.day = 28;
    a.clock.weekday = 0;
    a
}

#[test]
fn right_only_config_has_one_dock() {
    let ink = Ink::new().unwrap();
    let mut a = reporter(&ink);
    a.config = config::parse("[bar]\nright = ['apps','machine','apps','machine']").unwrap();
    assert_eq!(a.config.bar.right, ["apps", "machine"]);
    let (bar, places) = frames::bar(&Cx::new(&a, 0, &ink), 2560.);
    assert_eq!(
        bar.iter().filter(|f| f.id == Key::of("dock")).count(),
        1,
        "{places:?}"
    );
    assert!(
        places
            .iter()
            .any(|(c, r)| *c == Cluster::Apps && r.x > 1280.)
    );
}

#[test]
fn bar_layout_matrix() {
    let ink = Ink::new().unwrap();
    let mut a = reporter(&ink);
    let few = a.apps[..2].to_vec();
    let mut many = a.apps.clone();
    for i in 0..35 {
        let mut extra = many[0].clone();
        extra.windows[0].id += 100 + i;
        extra.id = format!("extra{i}");
        many.push(extra);
    }
    for size in [
        UiSize::Small,
        UiSize::Medium,
        UiSize::Large,
        UiSize::ExtraLarge,
    ] {
        a.config.appearance.size = size;
        for dpi in [1., 1.25, 1.5, 1.75, 2.] {
            for width in [1280, 1920, 2560, 3840] {
                a.monitors[0].rect.w = width;
                a.monitors[0].scale = dpi * size.factor();
                for apps in [&few, &many] {
                    a.apps.clone_from(apps);
                    check_sizes(&mut a, &ink);
                }
            }
        }
    }
}

fn check_sizes(a: &mut App, ink: &Ink) {
    for shape in [Shape::Floating, Shape::Notch] {
        a.config.pill.shape = shape;
        for edge in [Edge::Top, Edge::Bottom] {
            a.config.bar.position = edge;
            for (height, icon, spacing) in [
                (30, 16, 6), (50, 32, 18), (34, 22, 9), (30, 32, 18), (50, 16, 18), (50, 32, 6),
            ] {
                a.config.bar.icon_spacing = spacing;
                a.config.bar.height = height;
                a.config.bar.icon_size = icon;
                for _ in 0..2 {
                    check_states(a, ink);
                    let b = &mut a.config.bar;
                    std::mem::swap(&mut b.left, &mut b.right);
                }
            }
        }
    }
}

fn check_states(a: &mut App, ink: &Ink) {
    for state in 0..7 {
        a.pill = match state {
            1 => Pill::Media(a.media.clone().unwrap()),
            2 => Pill::Timer(Timer {
                kind: TimerKind::Timer,
                ends_at: sample::NOW + 48,
                total: 60,
            }),
            3 => Pill::Notice(a.notices[0].clone()),
            _ => Pill::Date,
        };
        a.open = match state {
            4 => Some(Place::Chat),
            5 => Some(Place::Start),
            6 => Some(Place::Panel(Page::Home)),
            _ => None,
        }
        .map(|place| Open {
            monitor: 0,
            place,
            held: false,
        });
        a.dock = None;
        if state == 0 && a.config.bar.icon_spacing != 9 {
            let cx = Cx::new(a, 0, ink);
            let (_, places) = frames::bar(&cx, cx.screen_w());
            if let Some((_, r)) = places.iter().find(|p| p.0 == Cluster::Apps) {
                a.dock = Some(pilune_core::dock::Dock { monitor: 0, x: Some((r.x + r.w * 0.5) as i32) });
            }
        }
        let cx = Cx::new(a, 0, ink);
        let w = cx.screen_w();
        let (bar, places) = frames::bar(&cx, w);
        let pill = frames::pill(&cx, w);
        for (i, f) in bar.iter().enumerate() {
            assert!(bar[..i].iter().all(|g| g.id != f.id));
        }
        assert_eq!(places.iter().filter(|p| p.0 == Cluster::Status).count(), 1);
        let apps = places.iter().find(|p| p.0 == Cluster::Apps);
        let dock = bar.iter().find(|f| f.id == Key::of("dock"));
        assert_eq!(
            dock.map(|f| (f.rect.x, f.rect.w)),
            apps.map(|p| (p.1.x, p.1.w))
        );
        for (i, (c, r)) in places.iter().enumerate() {
            assert!(
                bar.iter()
                    .any(|f| f.id == Key::at("cluster", c.id()) && f.rect == *r)
            );
            for other in places[..i]
                .iter()
                .map(|p| p.1)
                .chain(pill.iter().map(|f| f.rect))
            {
                assert!(
                    r.x + r.w <= other.x || other.x + other.w <= r.x,
                    "{w} {state} {c:?} {r:?} {other:?}"
                );
            }
        }
    }
}

#[test]
fn same_windows_follow_layout_changes() {
    use windows::{
        Win32::System::StationsAndDesktops::{CreateDesktopW, SetThreadDesktop},
        core::HSTRING,
    };
    let name = HSTRING::from(format!("PiluneOverlap{}", std::process::id()));
    // SAFETY: This test thread has no windows yet. The desktop lives until process exit.
    unsafe {
        let desk = CreateDesktopW(&name, None, None, Default::default(), 0x1ff, None).unwrap();
        SetThreadDesktop(desk).unwrap();
    }
    let ui = Ui::new().unwrap();
    let bar = Win::new(&ui, false, |_| {}).unwrap();
    let pill = Win::new(&ui, false, |_| {}).unwrap();
    bar.compact_overlay(true);
    let mut a = reporter(ui.ink());
    for (width, dpi, x) in [(3840, 1.25, 0), (1920, 1., -1920)] {
        for weight in [FontWeight::Regular, FontWeight::Bold, FontWeight::Light] {
            ui.set_weight_shift(weight.delta());
            for size in [
                UiSize::Medium,
                UiSize::Large,
                UiSize::ExtraLarge,
                UiSize::Small,
            ] {
                let scale = dpi * size.factor();
                ui.set_ui_scale(size.factor());
                a.config.appearance.size = size;
                a.monitors[0].scale = scale;
                a.monitors[0].rect.w = width;
                a.monitors[0].rect.x = x;
                for win in [&bar, &pill] {
                    win.origin(x, 0, scale);
                }
                for shape in [Shape::Floating, Shape::Notch] {
                    a.config.pill.shape = shape;
                    let mut previous = Vec::new();
                    for swap in 0..2 {
                        let cx = Cx::new(&a, 0, ui.ink());
                        let w = cx.screen_w();
                        let (frames, places) = frames::bar(&cx, w);
                        let main = frames::pill(&cx, w);
                        let crossing = super::crosses_pill(&previous, &frames, w);
                        previous = frames.clone();
                        if swap == 0 || crossing {
                            bar.set_slide(frames, 0);
                        } else {
                            bar.set(frames);
                        }
                        if swap == 1 {
                            assert!(
                                bar.settled(),
                                "dock should not slide across the center pill"
                            );
                        }
                        pill.set(main);
                        let center = pill.rect_of(Key::of("pill")).unwrap();
                        for &(c, r) in &places {
                            assert_eq!(bar.rect_of(Key::at("cluster", c.id())), Some(r));
                            assert!(r.x + r.w <= center.x || r.x >= center.x + center.w);
                        }
                        let dock = bar.rect_of(Key::of("dock")).unwrap();
                        let apps = bar.rect_of(Key::at("cluster", "apps")).unwrap();
                        assert_eq!((apps.x, apps.w), (dock.x, dock.w));
                        let b = &mut a.config.bar;
                        std::mem::swap(&mut b.left, &mut b.right);
                    }
                }
            }
        }
    }
}
