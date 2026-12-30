//! Chỗ đặt khung trên màn hình (Việc 17).

use pilune::frames;
use pilune::view::{Cluster, Cx, LYRIC_W, lyric_room};
use pilune_core::app::{App, Open, Pill};
use pilune_core::config::{Edge, PillEdge, Shape};
use pilune_core::data::Sample;
use pilune_core::msg::{Action, Card, Menu, Page, Place, Tab};
use pilune_core::sample;
use pilune_ui::node::Key;
use pilune_ui::{Ink, RectF, sample_pic};

const W: f32 = 1920.0;

fn app(ink: &Ink) -> App {
    sample::app(&|name| sample_pic(ink, name))
}

fn cluster(app: &App, ink: &Ink, card: &Card) -> RectF {
    let (_, places) = frames::bar(&Cx::new(app, 0, ink), W);
    places.into_iter().find(|p| p.0 == frames::home(app, card)).unwrap().1
}

#[test]
fn cards_grow_from_their_cluster_and_stay_on_screen() {
    let ink = Ink::new().unwrap();
    let app = app(&ink);
    let cards = [
        Card::Machine(Tab::Cpu),
        Card::Machine(Tab::Clean),
        Card::Quota,
        Card::Tray,
        Card::Windows("vscode".into()),
    ];
    for card in cards {
        let anchor = cluster(&app, &ink, &card);
        let f = frames::pop(&Cx::new(&app, 0, &ink), &Place::Card(card.clone()), W, anchor).unwrap();
        assert_eq!(f.id, Key::of("card"), "mọi thẻ dùng chung một khung để trượt sang nhau");
        assert_eq!((f.from, f.into), (Some(anchor), Some(anchor)), "{card:?}");
        assert!(f.rect.x >= 14.0 && f.rect.x + f.rect.w <= W - 14.0, "{card:?} ra ngoài màn hình: {:?}", f.rect);
        assert!(f.rect.y >= anchor.y + anchor.h, "{card:?} đè lên thanh");
        assert!(!frames::is_clear(&f.fill));
    }
}

#[test]
fn panel_and_pill_share_one_frame_with_hover_actions() {
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    for shape in [Shape::Floating, Shape::Notch] {
        app.config.pill.shape = shape;
        app.open = None;
        let closed = frames::pill(&Cx::new(&app, 0, &ink), W);
        app.open = Some(Open { monitor: 0, place: Place::Panel(Page::Home), held: false });
        let open = frames::pill(&Cx::new(&app, 0, &ink), W);
        let other = frames::pill(&Cx::new(&app, 1, &ink), W);
        assert_eq!(closed[0].id, open[0].id);
        assert_ne!(closed[0].content.key, open[0].content.key, "đổi khoá gốc để mờ chéo");
        assert_eq!(open[0].enter, Some(Action::PillEnter));
        assert_eq!(open[0].leave, Some(Action::PillLeave));
        assert!((open[0].rect.w, open[0].rect.x) == (438.0, (W - 438.0) / 2.0));
        assert_eq!(other[0].rect, closed[0].rect, "màn hình kia vẫn là pill");
        assert_eq!(closed.len(), if shape == Shape::Notch { 3 } else { 1 });
    }
}

#[test]
fn clusters_make_room_when_the_pill_opens_up() {
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    for shape in [Shape::Floating, Shape::Notch] {
        app.config.pill.shape = shape;
        for w in [1366.0, 1536.0, W, 2560.0] {
            app.open = None;
            let closed = frames::bar(&Cx::new(&app, 0, &ink), w).1;
            for place in [Place::Panel(Page::Home), Place::Panel(Page::Todos), Place::Start] {
                app.open = Some(Open { monitor: 0, place: place.clone(), held: false });
                let pill = frames::pill(&Cx::new(&app, 0, &ink), w)[0].rect;
                let spread = frames::bar(&Cx::new(&app, 0, &ink), w).1;
                for (c, r) in &spread {
                    let clear = r.x + r.w <= pill.x - 8.0 || r.x >= pill.x + pill.w + 8.0;
                    assert!(clear, "{shape:?} {w} {place:?}: {c:?} bị che, {r:?} và {pill:?}");
                    assert!(r.x >= 0.0 && r.x + r.w <= w, "{shape:?} {w} {place:?}: {c:?} ra ngoài màn hình");
                }
                // Cụm sát pill và cụm trạng thái ở góc phải luôn còn chỗ.
                assert!(spread.iter().any(|p| p.0 == frames::home(&app, &Card::Tray)));
                if w >= W {
                    assert!(spread.iter().any(|p| p.0 == frames::home(&app, &Card::Quota)));
                    assert!(spread.iter().any(|p| p.0 == frames::home(&app, &Card::Windows(String::new()))));
                }
                assert_eq!(frames::bar(&Cx::new(&app, 1, &ink), w).1, closed, "màn hình kia đứng yên");
            }
        }
    }
}

#[test]
fn an_open_panel_keeps_every_cluster_on_a_full_hd_screen() {
    let ink = Ink::new().unwrap();
    let mut app = sample::coding(&|name| sample_pic(&ink, name));
    let names = |app: &App| frames::bar(&Cx::new(app, 0, &ink), W).1.iter().map(|p| p.0).collect::<Vec<_>>();
    let closed = names(&app);
    assert!(closed.contains(&frames::home(&app, &Card::GitHub)));
    app.open = Some(Open { monitor: 0, place: Place::Panel(Page::Home), held: false });
    assert_eq!(names(&app), closed);
}

#[test]
fn a_new_sample_only_changes_the_machine_cluster() {
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    let before = frames::bar(&Cx::new(&app, 0, &ink), W).0;
    app.sample = Sample { cpu: 100, ..app.sample };
    let after = frames::bar(&Cx::new(&app, 0, &ink), W).0;
    let changed: Vec<Key> = before.iter().zip(&after).filter(|(a, b)| a != b).map(|(a, _)| a.id).collect();
    assert_eq!(changed, [Key::at("cluster", "machine")]);
}

#[test]
fn same_kind_of_pill_keeps_its_key() {
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    let key = |app: &App| frames::pill(&Cx::new(app, 0, &ink), W)[0].content.key;
    let first = key(&app);
    if let Pill::Media(m) = &mut app.pill {
        m.title = "Clair de lune".into();
    }
    assert_eq!(first, key(&app), "đổi bài thì không dựng lại cả pill");
    app.pill = Pill::Date;
    assert_ne!(first, key(&app));
}

#[test]
fn menus_have_their_own_frame_and_do_not_grow_from_the_bar() {
    let ink = Ink::new().unwrap();
    let app = app(&ink);
    let anchor = RectF { x: 1890.0, y: 10.0, w: 20.0, h: 34.0 };
    let f = frames::pop(&Cx::new(&app, 0, &ink), &Place::Menu(Menu::Pill), W, anchor).unwrap();
    assert_eq!(f.id, Key::of("menu"));
    assert_eq!(f.from, None);
    assert!(f.rect.x + f.rect.w <= W - 14.0);
}

#[test]
fn machine_cluster_keeps_its_width_around_ten_percent() {
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    let mut at = |cpu, gpu| {
        app.sample = Sample { cpu, gpu: Some(gpu), ..app.sample };
        cluster(&app, &ink, &Card::Machine(Tab::Cpu))
    };
    assert_eq!(at(9, 3), at(10, 42));
}

fn units_digit_x(app: &mut App, ink: &Ink, cpu: u8) -> f32 {
    use pilune_ui::layout::layout;
    use pilune_ui::node::{Kind, Node};
    app.sample.cpu = cpu;
    let (frames, _) = frames::bar(&Cx::new(app, 0, ink), W);
    let cluster = frames.iter().find(|f| f.id == pilune_ui::node::Key::at("cluster", "machine")).unwrap();
    let laid = layout(ink, &cluster.content, cluster.rect.w, cluster.rect.h);
    let want = pilune_ui::node::Key::at("bar-CPU", 1);
    let mut x = None;
    fn walk<A>(n: &Node<A>, l: &pilune_ui::layout::Laid, f: &mut impl FnMut(&Node<A>, &pilune_ui::layout::Laid)) {
        f(n, l);
        if let Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) = &n.kind {
            k.iter().zip(&l.kids).for_each(|(c, cl)| walk(c, cl, f));
        }
    }
    walk(&cluster.content, &laid, &mut |n, l| {
        if n.key == Some(want) {
            x = Some(l.rect.x);
        }
    });
    x.expect("units digit layer")
}

#[test]
fn machine_percent_units_digit_has_the_same_x_for_single_and_double_digits() {
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    let x8 = units_digit_x(&mut app, &ink, 8);
    assert!((x8 - units_digit_x(&mut app, &ink, 18)).abs() < 0.01);
    assert!((x8 - units_digit_x(&mut app, &ink, 11)).abs() < 0.01);
    assert!((x8 - units_digit_x(&mut app, &ink, 88)).abs() < 0.01);
}

#[test]
fn a_full_load_is_not_cut_off() {
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    let mut at = |cpu| {
        app.sample.cpu = cpu;
        cluster(&app, &ink, &Card::Machine(Tab::Cpu)).w
    };
    assert!(at(100) > at(99), "100% needs room for a third digit");
}

#[test]
fn bar_shows_disk_busy_percent_on_the_machine_cluster() {
    use pilune_ui::layout::layout;
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    app.config.machine.show = vec!["disk".into()];
    app.widgets.machine.disk_busy = Some(55);
    let (frames, _) = frames::bar(&Cx::new(&app, 0, &ink), W);
    let cluster = frames.iter().find(|f| f.id == pilune_ui::node::Key::at("cluster", "machine")).unwrap();
    let laid = layout(&ink, &cluster.content, cluster.rect.w, cluster.rect.h);
    assert!(walk_contains_text(&cluster.content, &laid, "5", pilune_ui::node::Key::at("bar-Ổ đĩa", 1)));
    assert!(walk_contains_text(&cluster.content, &laid, "5", pilune_ui::node::Key::at("bar-Ổ đĩa", 2)));
}

fn walk_contains_text<A>(n: &pilune_ui::node::Node<A>, l: &pilune_ui::layout::Laid, ch: &str, key: pilune_ui::node::Key) -> bool {
    use pilune_ui::node::Kind;
    let mut hit = false;
    fn walk<A>(n: &pilune_ui::node::Node<A>, l: &pilune_ui::layout::Laid, key: pilune_ui::node::Key, ch: &str, hit: &mut bool) {
        if n.key == Some(key) && let Kind::Text(s, _) = &n.kind && s == ch {
            *hit = true;
        }
        if let Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) = &n.kind {
            k.iter().zip(&l.kids).for_each(|(c, cl)| walk(c, cl, key, ch, hit));
        }
    }
    walk(n, l, key, ch, &mut hit);
    hit
}

#[test]
fn an_open_card_stays_where_it_opened() {
    let card = |c| Place::Card(c);
    assert!(frames::same_spot(&card(Card::Machine(Tab::Cpu)), &card(Card::Machine(Tab::Clean))));
    assert!(!frames::same_spot(&card(Card::Machine(Tab::Cpu)), &card(Card::Quota)));
    assert!(!frames::same_spot(&card(Card::Windows("a".into())), &card(Card::Windows("b".into()))));
    assert!(!frames::same_spot(&card(Card::Widget("calendar")), &card(Card::Widget("weather"))));
    assert!(!frames::same_spot(&Place::Menu(Menu::Pill), &Place::Menu(Menu::Windows)));
}

/// Các ô của Dock trên màn hình: icon trong ô, và cả ô.
fn dock_icons(app: &App, ink: &Ink) -> (RectF, Vec<(RectF, f32)>) {
    let (frames, places) = frames::bar(&Cx::new(app, 0, ink), W);
    let cluster = places.iter().find(|p| p.0 == pilune::view::Cluster::Apps).unwrap().1;
    let dock = frames.iter().find(|f| f.id == Key::of("dock")).unwrap();
    let laid = pilune_ui::layout(ink, &dock.content, dock.rect.w, dock.rect.h);
    let mut out = vec![];
    fn walk(n: &pilune_ui::node::Node<Action>, l: &pilune_ui::Laid, x: f32, out: &mut Vec<(RectF, f32)>) {
        if let Some(z) = n.zoom {
            out.push((RectF { x: l.rect.x + x, ..l.rect }, z.by));
        }
        if let pilune_ui::node::Kind::Row(k) | pilune_ui::node::Kind::Col(k) | pilune_ui::node::Kind::Stack(k) = &n.kind {
            k.iter().zip(&l.kids).for_each(|(n, l)| walk(n, l, x, out));
        }
    }
    walk(&dock.content, &laid, dock.rect.x, &mut out);
    (cluster, out)
}

#[test]
fn dock_icons_grow_under_the_pointer_without_running_away() {
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    let pill = frames::pill(&Cx::new(&app, 0, &ink), W)[0].rect;
    app.dock = Some(pilune_core::dock::Dock { monitor: 0, x: None });
    let (rest, icons) = dock_icons(&app, &ink);
    assert!(icons.len() > 3 && icons.iter().all(|i| i.1 == 1.0));
    let middle = |r: &RectF| r.x + r.w * 0.5;
    for (i, (icon, _)) in icons.iter().enumerate() {
        app.dock = Some(pilune_core::dock::Dock { monitor: 0, x: Some(middle(icon).round() as i32) });
        let (cluster, grown) = dock_icons(&app, &ink);
        let (at, zoom) = &grown[i];
        assert!((middle(at) - middle(icon)).abs() < 1.0, "icon {i} chạy khỏi chuột: {icon:?} -> {at:?}");
        assert!((*zoom - 1.65).abs() < 0.01, "icon {i} phóng {zoom}");
        // Icon bên cạnh nhỏ dần đều hai phía và không đè lên nhau.
        for pair in grown.windows(2) {
            let half = |(r, z): &(RectF, f32)| (middle(r), 11.0 * z);
            let ((a, ra), (b, rb)) = (half(&pair[0]), half(&pair[1]));
            assert!(b - a > ra + rb, "hai icon đè nhau quanh icon {i}");
        }
        assert!(cluster.x > pill.x + pill.w, "cụm app chạm vào pill: {cluster:?}");
        assert!(cluster.w > rest.w);
    }
}

/// Hàng app đứng yên thì vừa, icon phóng to thì rộng ra quá chỗ còn lại: không được mất cụm nào, không được đè lên nhau.
#[test]
fn no_cluster_disappears_or_overlaps_while_the_dock_is_zoomed() {
    use pilune_core::msg::Msg;
    let ink = Ink::new().unwrap();
    let sides: [(&[&str], &[&str]); 4] = [
        (&["project", "machine"], &["github", "apps"]),
        (&["project"], &["apps", "github"]),
        (&["apps", "project"], &["github"]),
        (&["wallpaper", "project", "apps", "machine"], &["github", "status"]),
    ];
    for shape in [Shape::Floating, Shape::Notch] {
        for edge in [PillEdge::Bar, PillEdge::Bottom] {
            for (left, right) in sides {
                let mut app = app(&ink);
                app.open = None;
                app.config.pill.shape = shape;
                app.config.pill.edge = edge;
                app.config.bar.left = left.iter().map(|s| s.to_string()).collect();
                app.config.bar.right = right.iter().map(|s| s.to_string()).collect();
                // Quét bề rộng màn hình để chỗ trống bên cạnh hàng app đi qua mọi mức, từ dư tới vừa khít.
                for w in (1240..1700).step_by(13).map(|w| w as f32) {
                    app.monitors[0].rect.w = w as i32;
                    app.dock = None;
                    let calm = frames::bar(&Cx::new(&app, 0, &ink), w).1;
                    let Some(apps) = calm.iter().find(|p| p.0 == Cluster::Apps).map(|p| p.1) else { continue };
                    let pill = frames::pill(&Cx::new(&app, 0, &ink), w)[0].rect;
                    for i in 0..=6 {
                        let x = apps.x + 8.0 + (apps.w - 16.0) * i as f32 / 6.0;
                        app.on(app.now, Msg::Do(0, Action::Dock(Some(x as i32))));
                        let zoomed = frames::bar(&Cx::new(&app, 0, &ink), w).1;
                        let at = format!("{shape:?} {edge:?} {left:?} {right:?} màn {w}, chuột {x}");
                        let names = |v: &[(Cluster, RectF)]| v.iter().map(|p| p.0).collect::<Vec<_>>();
                        assert_eq!(names(&zoomed), names(&calm), "{at}");
                        for two in zoomed.windows(2) {
                            let gap = two[1].1.x - two[0].1.x - two[0].1.w;
                            assert!(gap >= 5.9, "{at}: hai cụm cách nhau {gap}, {two:?}");
                        }
                        assert!(zoomed[0].1.x >= 7.9 && zoomed.last().unwrap().1.x + zoomed.last().unwrap().1.w <= w - 7.9, "{at}");
                        let hits = |r: &RectF| r.x < pill.x + pill.w && r.x + r.w > pill.x;
                        assert!(edge == PillEdge::Bottom || !zoomed.iter().any(|p| hits(&p.1)), "{at}: đè lên pill");
                    }
                }
            }
        }
    }
}

#[test]
fn previews_open_below_the_dock_and_keep_the_pointer() {
    let ink = Ink::new().unwrap();
    let app = app(&ink);
    let id = app.apps.iter().find(|a| a.windows.len() > 1).unwrap().id.clone();
    let place = Place::Card(Card::Windows(id));
    let f = frames::pop(&Cx::new(&app, 0, &ink), &place, W, cluster(&app, &ink, &Card::Windows("a".into()))).unwrap();
    assert_eq!((f.enter, f.leave), (Some(Action::PreviewEnter), Some(Action::PreviewLeave)));
    assert!(f.rect.w > 440.0, "hai cửa sổ xếp cạnh nhau: {:?}", f.rect);
    assert_eq!(f.rect.y, 64.0);
}

/// Thanh ở dưới là hình lật qua giữa màn hình: cùng cỡ, cùng chỗ theo chiều ngang, mọi thứ mở lên trên.
#[test]
fn a_bar_at_the_bottom_mirrors_the_one_on_top() {
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    let all = |app: &App| {
        let cx = Cx::new(app, 0, &ink);
        let (bar, places) = frames::bar(&cx, W);
        let mut out: Vec<(Key, RectF)> = bar.iter().chain(&frames::pill(&cx, W)).map(|f| (f.id, f.rect)).collect();
        for card in [Card::Machine(Tab::Cpu), Card::Windows("vscode".into())] {
            let anchor = places.iter().find(|p| p.0 == frames::home(app, &card)).unwrap().1;
            let f = frames::pop(&cx, &Place::Card(card), W, anchor).unwrap();
            out.push((f.id, f.rect));
        }
        out
    };
    let panel = Some(Open { monitor: 0, place: Place::Panel(Page::Home), held: true });
    for (shape, open) in [(Shape::Floating, None), (Shape::Floating, panel.clone()), (Shape::Notch, None), (Shape::Notch, panel)] {
        app.config.pill.shape = shape;
        app.open = open;
        app.config.bar.position = Edge::Top;
        let top = all(&app);
        app.config.bar.position = Edge::Bottom;
        let bottom = all(&app);
        assert_eq!(top.len(), bottom.len());
        for ((id, t), (_, b)) in top.iter().zip(&bottom) {
            assert_eq!((t.x, t.w, t.h), (b.x, b.w, b.h), "{id:?}");
            assert!((t.y + t.h + b.y - 1080.0).abs() < 0.01, "{id:?}: {t:?} và {b:?}");
        }
    }
}

/// Alt+Tab là thói quen của mắt: thanh ở đâu thì nó vẫn ở một chỗ, giữa mép trên màn hình.
#[test]
fn alt_tab_stays_on_top_wherever_the_bar_is() {
    let ink = Ink::new().unwrap();
    let mut app = sample::switch(&|name| sample_pic(&ink, name));
    let mut at = |edge| {
        app.config.bar.position = edge;
        frames::switch(&Cx::new(&app, 0, &ink), W).rect
    };
    let (top, bottom) = (at(Edge::Top), at(Edge::Bottom));
    assert_eq!(top.y, 10.0);
    assert_eq!(top, bottom);
}

/// Notch ở dưới là hình lật lại: dính đáy màn hình, bo hai góc trên, vai cong ở hai bên chân.
#[test]
fn the_notch_grows_out_of_the_edge_the_bar_is_on() {
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    app.config.pill.shape = Shape::Notch;
    app.config.bar.position = Edge::Bottom;
    let pill = frames::pill(&Cx::new(&app, 0, &ink), W);
    assert_eq!(pill.len(), 3);
    assert!(pill.iter().all(|f| f.rect.y + f.rect.h == 1080.0));
    assert_eq!(pill[0].radius, [13.0, 13.0, 0.0, 0.0]);
    app.open = Some(Open { monitor: 0, place: Place::Panel(Page::Home), held: true });
    let panel = &frames::pill(&Cx::new(&app, 0, &ink), W)[0];
    assert_eq!((panel.rect.y + panel.rect.h, panel.radius[2]), (1080.0, 0.0));
    let band = &frames::bar(&Cx::new(&app, 0, &ink), W).0[0];
    assert_eq!((band.rect.y, band.rect.h), (1048.0, 32.0));
    assert_eq!(frames::reserved(&app.config, app.bar_edge(0)), [(Edge::Bottom, 34.0)]);
    app.config.bar.position = Edge::Top;
    assert_eq!(frames::reserved(&app.config, app.bar_edge(0)), [(Edge::Top, 34.0)]);
}

#[test]
fn an_auto_hiding_bar_leaves_a_thin_strip_and_takes_no_room() {
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    app.open = None;
    // Dải sát mép thay cho vùng nhận chuột ở chỗ trống của thanh nổi.
    let shown = frames::bar(&Cx::new(&app, 0, &ink), W).0.into_iter()
        .filter(|f| f.id != pilune_ui::node::Key::of("bar-space")).count();
    app.config.bar.auto_hide = pilune_core::config::AutoHide::Always;
    for (shape, edge) in [(Shape::Floating, Edge::Top), (Shape::Floating, Edge::Bottom), (Shape::Notch, Edge::Top), (Shape::Notch, Edge::Bottom)] {
        app.config.pill.shape = shape;
        app.config.bar.position = edge;
        assert!(frames::reserved(&app.config, app.bar_edge(0)).is_empty());
        let touches = |r: RectF| if edge == Edge::Top { r.y == 0.0 } else { r.y + r.h == 1080.0 };

        app.bar_up = None;
        let (hidden, places) = frames::bar(&Cx::new(&app, 0, &ink), W);
        assert_eq!(hidden.len(), 1);
        assert!(touches(hidden[0].rect) && (hidden[0].rect.w, hidden[0].rect.h) == (W, 2.0));
        assert_eq!(hidden[0].enter, Some(Action::BarNear(true)));
        assert!(places.len() >= 4, "thẻ mở bằng phím vẫn biết chảy ra từ cụm nào");

        app.bar_up = Some(0);
        let (up, same) = frames::bar(&Cx::new(&app, 0, &ink), W);
        assert_eq!(same, places, "hiện ra đúng chỗ cũ");
        assert_eq!(up.len(), shown + 1 + usize::from(shape == Shape::Notch));
        assert!(up.iter().all(|f| (&f.enter, &f.leave) == (&Some(Action::BarNear(true)), &Some(Action::BarNear(false)))));
        assert!(touches(up[0].rect) && places.iter().all(|p| p.1.h <= up[0].rect.h), "{:?}", up[0].rect);
        let off = |r: RectF| if edge == Edge::Top { r.y + r.h <= 0.0 } else { r.y >= 1080.0 };
        assert!(up[1..].iter().all(|f| f.from.is_some_and(off) && f.into.is_some_and(off)), "trượt ra từ mép");
        assert_eq!(frames::bar(&Cx::new(&app, 1, &ink), W).0.len(), 1, "màn hình kia vẫn ẩn");

        // Pill nằm giữa thanh thu lại còn một vạch, thanh hiện thì nó hiện theo.
        app.tucked = true;
        assert!(frames::pill(&Cx::new(&app, 0, &ink), W)[0].rect.h > 20.0);
        assert!(frames::pill(&Cx::new(&app, 1, &ink), W)[0].rect.h < 5.0);
        app.tucked = false;
    }
}

#[test]
fn clusters_follow_the_order_in_the_config() {
    use pilune::view::Cluster;
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    app.config.bar.left = ["progress", "apps", "machine"].map(String::from).into();
    app.config.bar.right = ["quota", "todos", "no-such-plugin"].map(String::from).into();
    let ids = |app: &App| frames::bar(&Cx::new(app, 0, &ink), W).1.into_iter().map(|p| p.0.id()).collect::<Vec<_>>();
    assert_eq!(ids(&app), ["progress", "apps", "machine", "quota", "todos", "status"]);
    // Cụm app ở bên trái vẫn phóng to quanh chuột và không chạm vào pill.
    let still = frames::bar(&Cx::new(&app, 0, &ink), W).1;
    let apps = still.iter().find(|p| p.0 == Cluster::Apps).unwrap().1;
    for x in [apps.x + 10.0, apps.x + apps.w * 0.5, apps.x + apps.w - 10.0] {
        app.dock = Some(pilune_core::dock::Dock { monitor: 0, x: Some(x as i32) });
        let now = frames::bar(&Cx::new(&app, 0, &ink), W).1;
        let at = now.iter().find(|p| p.0 == Cluster::Apps).unwrap().1;
        assert!(at.x <= apps.x + 0.01 && at.x + at.w >= apps.x + apps.w - 0.01, "{at:?}");
        assert!(at.w > apps.w + 5.0);
    }
}

/// Pill rộng ra cho lời bài hát thì không được làm mất cụm nào, kể cả khi hàng app đang phóng to.
#[test]
fn lyrics_take_only_the_free_space_beside_the_pill() {
    let ink = Ink::new().unwrap();
    for shape in [Shape::Floating, Shape::Notch] {
        let mut app = app(&ink);
        app.config.pill.shape = shape;
        let names = |w: f32, pointer: Option<f32>, pill: f32| {
            let cx = Cx { pointer, ..Cx::new(&app, 0, &ink) };
            pilune::view::bar(&cx, w, pill).into_iter().map(|p| p.0).collect::<Vec<_>>()
        };
        let mut widest = 0.0_f32;
        for w in [1280.0, 1536.0, 1920.0, 2560.0] {
            let room = lyric_room(&Cx::new(&app, 0, &ink), w);
            assert!(room >= LYRIC_W, "không hẹp hơn pill nhạc thường: {room}");
            for pointer in [None, Some(0.0), Some(60.0), Some(200.0)] {
                assert_eq!(names(w, pointer, room), names(w, pointer, LYRIC_W), "màn {w}, pill {room}: mất cụm");
            }
            widest = widest.max(room);
        }
        assert!(widest >= 400.0, "màn rộng thì pill phải rộng thêm được: {widest}");
    }
}

#[test]
fn small_changes_beside_the_pill_do_not_resize_it() {
    let first = frames::steady_room(LYRIC_W, 420.0);
    assert_eq!(first, 408.0);
    for room in [408.0, 412.0, 430.0, 456.0] {
        assert_eq!(frames::steady_room(first, room), first);
    }
    assert!(frames::steady_room(first, 400.0) < 400.0, "hết chỗ thì phải thu lại ngay");
    assert_eq!(frames::steady_room(first, 200.0), LYRIC_W);
}

#[test]
fn dock_zoom_with_app_groups_keeps_all_clusters_and_group_card_stays_on_screen() {
    use pilune_core::config::AppGroup;
    use pilune_core::msg::Msg;

    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    let g_apps: Vec<String> = app.apps.iter().take(4).map(|a| a.id.clone()).collect();
    let rest: Vec<String> = app.apps.iter().skip(4).map(|a| a.id.clone()).collect();
    app.config.apps.groups = vec![AppGroup { name: "Code".into(), apps: g_apps }];
    app.config.apps.order = std::iter::once("group:0".to_string()).chain(rest).collect();
    app.open = None;

    for w in (1280..1700).step_by(37).map(|w| w as f32) {
        app.monitors[0].rect.w = w as i32;
        app.dock = None;
        let calm = frames::bar(&Cx::new(&app, 0, &ink), w).1;
        let Some(apps_rect) = calm.iter().find(|p| p.0 == Cluster::Apps).map(|p| p.1) else { continue };
        let pill = frames::pill(&Cx::new(&app, 0, &ink), w)[0].rect;
        for i in 0..=4 {
            let x = apps_rect.x + 8.0 + (apps_rect.w - 16.0) * i as f32 / 4.0;
            app.on(app.now, Msg::Do(0, Action::Dock(Some(x as i32))));
            let zoomed = frames::bar(&Cx::new(&app, 0, &ink), w).1;
            let names = |v: &[(Cluster, RectF)]| v.iter().map(|p| p.0).collect::<Vec<_>>();
            assert_eq!(names(&zoomed), names(&calm), "màn {w}, chuột {x}: mất cụm khi có nhóm");
            for two in zoomed.windows(2) {
                assert!(two[1].1.x - two[0].1.x - two[0].1.w >= 5.9, "đè cụm khi có nhóm");
            }
            assert!(!zoomed.iter().any(|p| p.1.x < pill.x + pill.w && p.1.x + p.1.w > pill.x));
        }
    }

    // Thẻ hàng nhóm chảy ra từ cụm app, giữ trong màn hình và nhận PreviewEnter/Leave.
    app.monitors[0].rect.w = W as i32;
    app.dock = None;
    let anchor = cluster(&app, &ink, &Card::Group(0));
    let f = frames::pop(&Cx::new(&app, 0, &ink), &Place::Card(Card::Group(0)), W, anchor).unwrap();
    assert_eq!(f.id, Key::of("card"));
    assert_eq!((f.enter, f.leave), (Some(Action::PreviewEnter), Some(Action::PreviewLeave)));
    assert!(f.rect.x >= 14.0 && f.rect.x + f.rect.w <= W - 14.0);
    assert!(f.rect.y >= anchor.y + anchor.h);
    assert!(!frames::is_clear(&f.fill));
}

#[test]
fn app_menu_with_many_windows_fits_screen_and_scrolls() {
    use std::collections::HashMap;
    use pilune_core::data::{AppWindow, Bitmap, MonitorInfo, Rect};
    use pilune_ui::{hit, layout, paint, save_png};

    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    let target = app.apps.iter_mut().find(|a| a.id == "vscode").expect("có app vscode");
    target.windows = (1..=8)
        .map(|i| AppWindow {
            id: 900 + i,
            title: format!("Cửa sổ làm việc số {i} - Tasba"),
            active: i == 1,
            minimized: false,
            monitor: 0,
            attention: false,
            used: (100 - i) as u64,
        })
        .collect();
    app.menu_no_kill = false;

    let cases = [
        (1366, 768, 1.0_f32, Edge::Top, "menu-app-1366x768-100-top"),
        (1366, 768, 1.5_f32, Edge::Top, "menu-app-1366x768-150-top"),
        (1366, 768, 1.5_f32, Edge::Bottom, "menu-app-1366x768-150-bottom"),
        (1366, 768, 2.0_f32, Edge::Top, "menu-app-1366x768-200-top"),
        (1366, 768, 2.0_f32, Edge::Bottom, "menu-app-1366x768-200-bottom"),
    ];

    for (sw, sh, scale, edge, name) in cases {
        app.config.bar.position = edge;
        app.monitors[0] = MonitorInfo { rect: Rect { x: 0, y: 0, w: sw, h: sh }, scale, hz: 60 };
        let logical_w = sw as f32 / scale;
        let logical_h = sh as f32 / scale;
        let cx = Cx::new(&app, 0, &ink);
        let (bar_frames, places) = frames::bar(&cx, logical_w);
        let anchor = places
            .iter()
            .find(|p| p.0 == Cluster::Apps)
            .map(|p| p.1)
            .unwrap_or(RectF { x: 80.0, y: 8.0, w: 40.0, h: 36.0 });
        let f = frames::pop(&cx, &Place::Menu(Menu::App("vscode".into())), logical_w, anchor).unwrap();

        if let Ok(dir) = std::env::var("PILUNE_OUT") {
            let out_dir = std::path::Path::new(&dir);
            std::fs::create_dir_all(out_dir).unwrap();
            let mut canvas = Bitmap {
                w: sw as u32,
                h: sh as u32,
                px: [0x1c, 0x1a, 0x18, 0xff].repeat((sw * sh) as usize),
            };
            let blit = |dst: &mut Bitmap, fr: &pilune_ui::Frame<Action>| {
                let mut node = fr.content.clone();
                if node.fill.is_none() && !frames::is_clear(&fr.fill) {
                    node.fill = Some(fr.fill.clone());
                }
                if node.radius == 0.0 {
                    node.radius = fr.radius[0].max(fr.radius[2]);
                }
                let laid = layout(&ink, &node, fr.rect.w, fr.rect.h);
                let bmp = paint(&ink, &node, &laid, scale);
                let ox = (fr.rect.x * scale).round() as i32;
                let oy = (fr.rect.y * scale).round() as i32;
                for sy in 0..bmp.h {
                    let dy = oy + sy as i32;
                    if dy < 0 || dy >= sh {
                        continue;
                    }
                    for sx in 0..bmp.w {
                        let dx = ox + sx as i32;
                        if dx < 0 || dx >= sw {
                            continue;
                        }
                        let si = ((sy * bmp.w + sx) * 4) as usize;
                        let di = ((dy as u32 * dst.w + dx as u32) * 4) as usize;
                        let sa = bmp.px[si + 3] as u32;
                        let inv = 255 - sa;
                        for c in 0..3 {
                            let v = bmp.px[si + c] as u32 + (dst.px[di + c] as u32 * inv + 127) / 255;
                            dst.px[di + c] = v.min(255) as u8;
                        }
                        dst.px[di + 3] = 255;
                    }
                }
            };
            for bf in &bar_frames {
                blit(&mut canvas, bf);
            }
            blit(&mut canvas, &f);
            save_png(&canvas, &out_dir.join(format!("{name}.png"))).unwrap();
        }

        assert!(
            f.rect.y >= 13.5 && f.rect.y + f.rect.h <= logical_h - 13.5,
            "{name}: menu tràn dọc ra ngoài màn hình: rect={:?} trong 0..{logical_h}",
            f.rect
        );
        if scale >= 1.5 {
            let laid = layout(&ink, &f.content, f.rect.w, f.rect.h);
            let h0 = hit::build(&f.content, &laid, (f.rect.x, f.rect.y), &HashMap::new());
            let scroll = h0
                .targets
                .iter()
                .find_map(|t| t.scroll_key.filter(|_| t.scroll_max > 0.0).map(|k| (k, t.scroll_max)))
                .unwrap_or_else(|| panic!("{name}: menu dài phải có vùng cuộn"));
            let mut at_end = HashMap::new();
            at_end.insert(scroll.0, scroll.1);
            let h_end = hit::build(&f.content, &laid, (f.rect.x, f.rect.y), &at_end);
            let close_all = h_end
                .targets
                .iter()
                .find(|t| t.label.as_deref() == Some("Đóng tất cả cửa sổ"))
                .unwrap_or_else(|| panic!("{name}: cuộn xuống cuối vẫn không bấm được Đóng tất cả cửa sổ"));
            assert!(
                close_all.rect.y >= f.rect.y && close_all.rect.y + close_all.rect.h <= f.rect.y + f.rect.h + 0.5,
                "{name}: nút Đóng tất cả cửa sổ nằm ngoài khung sau khi cuộn: {:?} vs {:?}",
                close_all.rect,
                f.rect
            );
        }
    }
}

#[test]
fn desktop_corner_reaches_both_edges_and_can_be_disabled() {
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    for edge in [Edge::Top, Edge::Bottom] {
        app.config.bar.position = edge;
        let cx = Cx::new(&app, 0, &ink);
        let frames = frames::bar(&cx, W).0;
        let corner = frames.iter().find(|f| f.id == Key::of("desktop-corner")).unwrap();
        assert_eq!(corner.rect.x + corner.rect.w, W);
        assert!(corner.rect.y == 0.0 || corner.rect.y + corner.rect.h == cx.screen_h());
        assert!(!corner.content.on.is_empty());
        assert!(corner.content.hover.is_some());
        assert!(matches!(&corner.content.kind, pilune_ui::node::Kind::Row(kids) if kids.is_empty()));
    }
    app.config.bar.desktop_corner = false;
    assert!(frames::bar(&Cx::new(&app, 0, &ink), W).0.iter().all(|f| f.id != Key::of("desktop-corner")));
}

#[test]
fn render_desktop_corner() {
    use pilune_ui::{layout, paint, save_png, node::{row, stack}};
    let Some(dir) = std::env::var_os("PILUNE_31") else { return };
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    for (edge, name) in [(Edge::Top, "top"), (Edge::Bottom, "bottom")] {
        app.config.bar.position = edge;
        let cx = Cx::new(&app, 0, &ink);
        let (frames, places) = frames::bar(&cx, W);
        let r = places.iter().find(|p| p.0 == Cluster::Status).unwrap().1;
        let f = frames.into_iter().find(|f| f.id == Key::of("desktop-corner")).unwrap();
        let top = if cx.below() { cx.screen_h() - 60.0 } else { 0.0 };
        let scene = stack([
            row([pilune::view::cluster(&cx, Cluster::Status)]).pad(0., r.y - top, 0., 0.),
            row([f.content]).pad(f.rect.x - r.x, f.rect.y - top, 0., 0.),
        ]).size(W - r.x, 60.).bg(cx.theme().deep);
        let laid = layout(&ink, &scene, W, 60.);
        for pct in [100, 150] {
            let path = std::path::Path::new(&dir).join(format!("01-{name}-{pct}.png"));
            save_png(&paint(&ink, &scene, &laid, pct as f32 / 100.), &path).unwrap();
        }
    }
}

#[test]
fn switch_close_only_on_hover_keeps_picker_open() {
    use pilune_core::msg::{Effect, Msg};
    use pilune_ui::{layout, paint, save_png};
    let ink = Ink::new().unwrap();
    fn close_target(node: &pilune_ui::node::Node<Action>, id: isize) -> bool {
        use pilune_ui::node::Kind;
        node.on.iter().any(|(_, a)| *a == Action::WindowClose(id)) || match &node.kind {
            Kind::Col(v) | Kind::Row(v) | Kind::Stack(v) => v.iter().any(|n| close_target(n, id)),
            _ => false,
        }
    }
    let mut app = sample::switch(&|name| sample_pic(&ink, name));
    let id = app.switch.as_ref().unwrap().windows[0];
    for (edge, name) in [(Edge::Top, "top"), (Edge::Bottom, "bottom")] {
        app.config.bar.position = edge;
        app.on(1, Msg::Do(0, Action::SwitchHover(Some(id))));
        let cx = Cx::new(&app, 0, &ink);
        let f = frames::switch(&cx, W);
        assert_eq!(f.rect.y, 10.);
        let node = pilune::view::switch(&cx, W - 28.);
        let laid = layout(&ink, &node, W, 800.);
        assert!(close_target(&node, id));
        if let Some(dir) = std::env::var_os("PILUNE_31") {
            for pct in [100, 150] {
                let path = std::path::Path::new(&dir).join(format!("02-{name}-{pct}.png"));
                save_png(&paint(&ink, &node, &laid, pct as f32 / 100.), &path).unwrap();
            }
        }
        assert!(app.on(2, Msg::Do(0, Action::WindowClose(id))).contains(&Effect::CloseWindow(id)));
        assert!(app.switch.is_some());
        app.on(3, Msg::Do(0, Action::SwitchHover(None)));
        assert!(!close_target(&pilune::view::switch(&Cx::new(&app, 0, &ink), W), id));
    }
}

#[test]
fn dragging_over_app_opens_previews() {
    use pilune_core::msg::{Event, Msg};
    use pilune_ui::{layout, paint, save_png};
    let ink = Ink::new().unwrap();
    for (edge, name) in [(Edge::Top, "top"), (Edge::Bottom, "bottom")] {
        let mut app = app(&ink);
        app.config.bar.position = edge;
        let a = app.apps.iter_mut().find(|a| a.id == "vscode").unwrap();
        let mut second = a.windows[0].clone();
        second.id = 999;
        a.windows = vec![a.windows[0].clone(), second];
        let now = app.now;
        app.on(now, Msg::Do(0, Action::DragApp("vscode".into())));
        app.on(now + 500, Msg::Event(Event::Wake));
        assert_eq!(app.previewing(), Some("vscode"));
        let card = Card::Windows("vscode".into());
        let anchor = cluster(&app, &ink, &card);
        let cx = Cx::new(&app, 0, &ink);
        let f = frames::pop(&cx, &Place::Card(card), W, anchor).unwrap();
        let node = f.content.fill(f.fill);
        let laid = layout(&ink, &node, f.rect.w, f.rect.h);
        if let Some(dir) = std::env::var_os("PILUNE_31") {
            for pct in [100, 150] {
                let path = std::path::Path::new(&dir).join(format!("03-{name}-{pct}.png"));
                save_png(&paint(&ink, &node, &laid, pct as f32 / 100.), &path).unwrap();
            }
        }
    }
}

#[test]
fn per_monitor_bar_choices() {
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    app.config = pilune_core::config::parse(r#"[bar]
hidden_screens = ["2"]
hidden_clusters = ["1:machine"]
apps_per_screen = true
notices_on = "active"
"#).unwrap();
    assert!(app.config.bar.enabled_on(0));
    assert!(!app.config.bar.enabled_on(1));
    assert!(app.config.bar.enabled_on(2));
    assert!(!app.config.bar.cluster_on(0, "machine"));
    assert!(app.config.bar.cluster_on(2, "machine"));
    for w in app.apps.iter_mut().flat_map(|a| &mut a.windows) {
        w.monitor = 2;
    }
    assert!(app.slots_on(0).iter().all(|s| !s.running()));
    assert!(app.slots_on(2).iter().any(|s| s.running()));
    assert!(app.notice_on(2));
    assert!(!app.notice_on(0));
    // Màn hình chính không có thanh thì thông báo hiện ở màn hình đầu tiên có thanh.
    app.config.bar.notices_on = pilune_core::config::NoticeScreen::Main;
    app.monitors = vec![app.monitors[0].clone(); 3];
    app.config.bar.hidden_screens = vec!["1".into(), "2".into()];
    assert!(!app.notice_on(0) && !app.notice_on(1) && app.notice_on(2));
    app.config.bar.hidden_screens = vec!["2".into()];
    if let Some(dir) = std::env::var_os("PILUNE_31") {
        for (edge, name) in [(Edge::Top, "top"), (Edge::Bottom, "bottom")] {
            app.config.bar.position = edge;
            let cx = Cx::new(&app, 2, &ink);
            let dock = frames::bar(&cx, W).0.into_iter().find(|f| f.id == Key::of("dock")).unwrap();
            let node = dock.content.bg(cx.theme().deep);
            let laid = pilune_ui::layout(&ink, &node, W, 100.);
            for pct in [100, 150] {
                let path = std::path::Path::new(&dir).join(format!("04-{name}-{pct}.png"));
                pilune_ui::save_png(&pilune_ui::paint(&ink, &node, &laid, pct as f32 / 100.), &path).unwrap();
            }
        }
    }
}

#[test]
fn preview_controls_target_only_matching_media_session() {
    use pilune_core::data::MediaKey;
    use pilune_core::msg::{Effect, Event, Msg};
    use pilune_ui::{layout, paint, save_png};
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    app.on(1, Msg::Event(Event::MediaApps(vec![("MSEdge".into(), false), ("VSCODE".into(), true), ("Spotify.exe".into(), true), ("Chrome".into(), false)])));
    assert_eq!(app.media_status(r"C:\Apps\msedge.exe"), Some(false));
    assert_eq!(app.media_status(r"C:\Apps\Spotify.exe"), Some(true));
    assert_eq!(app.media_status(r"C:\Apps\chrome.exe"), Some(false));
    let fx = app.on(2, Msg::Do(0, Action::AppMedia("vscode".into(), MediaKey::Next)));
    assert!(fx.contains(&Effect::AppMedia("VSCODE".into(), MediaKey::Next)));
    assert!(!fx.contains(&Effect::Media(MediaKey::Next)));
    for (edge, name) in [(Edge::Top, "top"), (Edge::Bottom, "bottom")] {
        app.config.bar.position = edge;
        let card = Card::Windows("vscode".into());
        let anchor = cluster(&app, &ink, &card);
        let cx = Cx::new(&app, 0, &ink);
        let f = frames::pop(&cx, &Place::Card(card), W, anchor).unwrap();
        let node = f.content.fill(f.fill);
        let laid = layout(&ink, &node, f.rect.w, f.rect.h);
        if let Some(dir) = std::env::var_os("PILUNE_31") {
            for pct in [100, 150] {
                let path = std::path::Path::new(&dir).join(format!("05-{name}-{pct}.png"));
                save_png(&paint(&ink, &node, &laid, pct as f32 / 100.), &path).unwrap();
            }
        }
    }
}

#[test]
fn settings_scroll_grip() {
    use pilune_core::settings::{Settings, Tab};
    use pilune_ui::{layout, paint, save_png};
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    let s = Settings { tab: Tab::Look, hello: false, ..Settings::default() };
    for (edge, name) in [(Edge::Top, "top"), (Edge::Bottom, "bottom")] {
        app.config.bar.position = edge;
        let f = frames::settings(&Cx::new(&app, 0, &ink), &s);
        let node = f.content.fill(f.fill);
        let laid = layout(&ink, &node, f.rect.w, f.rect.h);
        let tree = pilune_ui::hit::build(&node, &laid, (0., 0.), &Default::default());
        assert!(tree.targets.iter().any(|t| t.scroll_key.is_some() && t.scroll_max > 0.));
        if let Some(dir) = std::env::var_os("PILUNE_31") {
            for pct in [100, 150] {
                let path = std::path::Path::new(&dir).join(format!("07-{name}-{pct}.png"));
                save_png(&paint(&ink, &node, &laid, pct as f32 / 100.), &path).unwrap();
            }
        }
    }
}

#[test]
fn floating_gap_and_shadow_follow_config() {
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    app.config.pill.shape = Shape::Floating;
    app.config.bar.gap = 18;
    app.config.bar.shadow = 0;
    let cx = Cx::new(&app, 0, &ink);
    let (frames, places) = frames::bar(&cx, W);
    assert_eq!(places[0].1.y, 18.);
    assert_eq!(frames::pill(&cx, W)[0].rect.y, 18.);
    assert!(frames.iter().all(|f| f.shadow == pilune_ui::Shadow::None));
    assert_eq!(app.config.bar_height_reserved(), app.bar_height() + 22.);
}

#[test]
fn empty_bar_space_yields_to_apps_on_both_edges() {
    use pilune_core::config::{AutoHide, FullscreenBar};
    use pilune_core::msg::{Event, Msg};
    use pilune_ui::{Ui, Win};
    use windows::Win32::Foundation::{POINT, RECT};
    use windows::Win32::Graphics::Gdi::{CreateRectRgn, DeleteObject, GetWindowRgn, PtInRegion};
    use windows::Win32::System::StationsAndDesktops::{CreateDesktopW, SetThreadDesktop};
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::w;

    // SAFETY: All test windows live on this private, non-input desktop.
    let desktop = unsafe {
        let d = CreateDesktopW(w!("PiluneBarGaps"), None, None, Default::default(), 0x1ff, None).unwrap();
        SetThreadDesktop(d).unwrap();
        d.0 as usize
    };
    let (tx, rx) = std::sync::mpsc::channel();
    let (stop, until) = std::sync::mpsc::channel::<()>();
    let other = std::thread::spawn(move || {
        // SAFETY: Same hidden desktop, distinct UI thread, no activation.
        unsafe {
            SetThreadDesktop(windows::Win32::System::StationsAndDesktops::HDESK(desktop as _)).unwrap();
            let app = CreateWindowExW(WS_EX_NOACTIVATE, w!("STATIC"), None, WS_POPUP | WS_VISIBLE,
                0, 0, 800, 600, None, None, None, None).unwrap();
            tx.send(app.0 as usize).unwrap();
            let _ = until.recv();
            DestroyWindow(app).unwrap();
        }
    });
    let behind = rx.recv().unwrap();
    let ui = Ui::new().unwrap();
    ui.reduced_motion(true);
    let mut app = app(ui.ink());
    app.open = None;
    let bar = Win::new(&ui, false, |_| {}).unwrap();
    bar.desktop_strip(frames::desktop_spaces()).unwrap();
    bar.compact_overlay(true);
    bar.drag_room(320.);
    let pill = Win::new(&ui, false, |_| {}).unwrap();
    let inside = |win: &Win<Action>, x, y| {
        let mut r = RECT::default();
        // SAFETY: Query a live window; the region copy is ours.
        unsafe {
            GetWindowRect(win.hwnd(), &mut r).unwrap();
            let shape = CreateRectRgn(0, 0, 0, 0);
            assert_ne!(GetWindowRgn(win.hwnd(), shape).0, 0);
            let yes = PtInRegion(shape, x - r.left, y - r.top).as_bool();
            let _ = DeleteObject(shape.into());
            yes
        }
    };
    let mut clock = 0;
    for (index, scale) in [1., 1.25, 1.5, 2.].into_iter().enumerate() {
        let mon = index % 2;
        app.monitors.resize(2, app.monitors[0].clone());
        app.fullscreen = vec![false; 2];
        let info = &mut app.monitors[mon];
        info.scale = scale;
        info.rect.w = (W * scale) as i32;
        info.rect.h = (1080. * scale) as i32;
        info.rect.x = if mon == 0 { 0 } else { -info.rect.w };
        let screen = info.rect;
        for edge in [Edge::Top, Edge::Bottom] {
            app.config.bar.position = edge;
            let below = edge == Edge::Bottom;
            app.config.pill.edge = if below { PillEdge::Top } else { PillEdge::Bottom };
            // Map the outer bar gap onto the other thread's window.
            let x = 399;
            let y = if below { 500 - screen.h } else { 100 };
            bar.origin(x, y, scale);
            pill.origin(x, y, scale);
            let outer = if below { 499 } else { 100 };
            let middle = if below { 480 } else { 120 };
            for shape in [Shape::Floating, Shape::Notch] {
                app.config.pill.shape = shape;
                for mode in [AutoHide::Never, AutoHide::Always, AutoHide::Maximized, AutoHide::Touching] {
                    app.config.bar.auto_hide = mode;
                    clock += 1000;
                    app.on(clock, Msg::Event(Event::BarWindows(vec![(mon, true, screen)])));
                    app.on(clock + 200, Msg::Event(Event::Wake));
                    for up in [false, true, false] {
                        app.bar_up = up.then_some(mon);
                        let tucked = !up && mode != AutoHide::Never;
                        assert_eq!(app.bar_tucked(mon), tucked, "{mode:?} {mon}");
                        let (frames, clusters) = frames::bar(&Cx::new(&app, mon, ui.ink()), W);
                        let dock = clusters.iter().find(|(c, _)| *c == Cluster::Apps).map(|p| p.1);
                        bar.clip_to_cluster(frames::dock_clip(&clusters));
                        if mode != AutoHide::Never {
                            assert_eq!(frames::near_bar(&frames, 1., (outer - y) as f32 / scale), up);
                            assert_eq!(frames::near_bar(&frames, 1., (middle - y) as f32 / scale), up);
                        }
                        bar.set_slide(frames, 0);
                        bar.visible(true);
                        let band = shape == Shape::Notch && !tucked;
                        for py in [outer, middle] {
                            // SAFETY: Read-only query on the private desktop.
                            let hit = unsafe { WindowFromPoint(POINT { x: 400, y: py }) };
                            assert_eq!(hit.0 as usize, if band || tucked && py == outer { bar.hwnd().0 as usize } else { behind },
                                "{shape:?} {edge:?} {mode:?} {up} {scale} {py} host {} clusters {clusters:?}", bar.hwnd().0 as usize);
                        }
                        if let Some(r) = dock.filter(|_| !tucked) {
                            let px = x + ((r.x + r.w / 2.) * scale) as i32;
                            assert!(inside(&bar, px, outer));
                            let beyond = if below { r.y - 6. } else { r.y + r.h + 6. };
                            assert!(!inside(&bar, px, y + (beyond * scale) as i32));
                            if mode == AutoHide::Never && shape == Shape::Floating && up {
                                app.dock = Some(pilune_core::dock::Dock { monitor: mon, x: Some((r.x + r.w / 2.) as i32) });
                                let (zoom, places) = frames::bar(&Cx::new(&app, mon, ui.ink()), W);
                                bar.clip_to_cluster(frames::dock_clip(&places));
                                bar.set(zoom);
                                assert!(inside(&bar, px, y + (beyond * scale) as i32), "zoom {edge:?} {scale}");
                                app.dock = None;
                            }
                        }
                    }
                }
                app.fullscreen[mon] = true;
                for policy in [FullscreenBar::Hidden, FullscreenBar::EdgeTouch] {
                    app.config.bar.fullscreen = policy;
                    bar.visible(false);
                    bar.set(vec![]);
                    // SAFETY: Queries a point on the private desktop.
                    assert_eq!(unsafe { WindowFromPoint(POINT { x: 400, y: outer }) }.0 as usize, behind);
                    if policy == FullscreenBar::EdgeTouch {
                        bar.set(frames::bar(&Cx::new(&app, mon, ui.ink()), W).0);
                        bar.visible(true);
                        assert_eq!(inside(&bar, 400, middle), shape == Shape::Notch);
                    }
                }
                app.fullscreen[mon] = false;
                bar.visible(false);
                for tucked in [true, false] {
                    app.tucked = tucked;
                    let frames = frames::pill(&Cx::new(&app, mon, ui.ink()), W);
                    let r = frames[0].rect;
                    pill.set(frames);
                    pill.visible(true);
                    let py = y + ((r.y + r.h / 2.) * scale) as i32;
                    assert!(inside(&pill, x + screen.w / 2, py));
                    assert!(!inside(&pill, x + 4, py));
                    pill.visible(false);
                }
            }
        }
    }
    drop(stop);
    other.join().unwrap();
}


#[test]
fn side_bar_popups_reveal_and_slide_point_inwards() {
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    for edge in [Edge::Left, Edge::Right] {
        app.config.bar.position = edge;
        app.config.bar.auto_hide = pilune_core::config::AutoHide::Always;
        app.bar_up = Some(0);
        let cx = Cx::new(&app, 0, &ink);
        let w = cx.screen_w();
        let (frames, places) = frames::bar(&cx, w);
        let reveal = frames::tucked_strip(&cx, w);
        assert_eq!(reveal.rect.w, 2.);
        assert_eq!(reveal.rect.h, cx.screen_h());
        assert_eq!(reveal.rect.x, if edge == Edge::Left { 0. } else { w - 2. });
        assert!(frames.iter().filter_map(|f| f.from).any(|r| r.x + r.w < 0. || r.x > w));
        let anchor = places.iter().find(|p| p.0 == Cluster::Apps).unwrap().1;
        for place in [Place::Card(Card::Machine(Tab::Cpu)), Place::Menu(Menu::Windows), Place::Card(Card::Windows(String::new()))] {
            let r = frames::pop(&cx, &place, w, anchor).unwrap().rect;
            assert!(r.y >= 0. && r.y + r.h <= cx.screen_h());
            assert!(if edge == Edge::Left { r.x > anchor.x + anchor.w } else { r.x + r.w < anchor.x });
        }
    }
}

#[test]
fn side_bar_empty_lists_accept_drops_at_the_middle() {
    use pilune_core::msg::{Msg, Sorted};
    use pilune_core::settings::{Do, LEFT_END, RIGHT_END, code};
    let ink = Ink::new().unwrap();
    for edge in [Edge::Left, Edge::Right] {
        let mut app = app(&ink);
        app.config.bar.position = edge;
        app.config.bar.left = vec!["machine".into()];
        app.config.bar.right = vec!["disks".into()];
        let render = |app: &App| frames::bar(&Cx::new(app, 0, &ink), W).0;
        app.config.bar.locked = true;
        assert!(render(&app).iter().all(|f| f.content.sort.is_none()));
        app.config.bar.locked = false;
        let step = |app: &mut App, step| {
            app.on(0, Msg::Do(0, Action::Settings(Do::Sort { id: code("disks"), step, bar: true })));
        };
        step(&mut app, Sorted::Start);
        step(&mut app, Sorted::Near(code("machine"), true));
        let zone = |app: &App, id| render(app).into_iter().find(|f| f.content.sort.as_ref().is_some_and(|s| s.id == id)).unwrap().rect;
        assert_eq!(zone(&app, RIGHT_END).y, 540.);
        step(&mut app, Sorted::Near(RIGHT_END, false));
        assert_eq!(app.config.bar.right, ["disks"]);
        step(&mut app, Sorted::Drop);
        app.config.bar.left.clear();
        step(&mut app, Sorted::Start);
        let upper = zone(&app, LEFT_END);
        assert_eq!(upper.y + upper.h, 540.);
    }
}

#[test]
fn side_bar_short_displays_keep_start_and_overflow_at_all_scales() {
    use pilune_core::config::AppAlignment;
    let ink = Ink::new().unwrap();
    let mut app = app(&ink);
    app.config.bar.left = vec!["machine".into(), "music".into()];
    app.config.bar.right = vec!["apps".into()];
    app.config.bar.width = 40;
    for scale in [1., 1.25, 1.5, 2.] {
        app.monitors[0].scale = scale;
        app.monitors[0].rect.h = 800;
        for shape in [Shape::Notch, Shape::Floating] {
            app.config.pill.shape = shape;
            for alignment in [AppAlignment::Start, AppAlignment::Center, AppAlignment::End] {
                app.config.bar.app_alignment = Some(alignment);
                for edge in [Edge::Left, Edge::Right] {
                    app.config.bar.position = edge;
                    let cx = Cx::new(&app, 0, &ink);
                    let (_, places) = frames::bar(&cx, cx.screen_w());
                    assert!(places.iter().any(|p| p.0 == Cluster::Apps));
                    assert!(places.iter().any(|p| p.0 == Cluster::Status));
                    assert!(places.windows(2).all(|p| p[0].1.y + p[0].1.h <= p[1].1.y + 0.01));
                    assert!(places.iter().all(|(_, r)| r.y >= 0. && r.y + r.h <= cx.screen_h()));
                    let cap = pilune::view::apps_limit(&cx, cx.screen_w(), 0.);
                    let total = app.slots_on(0).len();
                    let apps = places.iter().find(|p| p.0 == Cluster::Apps).unwrap().1;
                    assert!(apps.h >= 32. * (cap + 1 + usize::from(cap < total)) as f32);
                    let pill = frames::pill(&cx, cx.screen_w());
                    assert!(pill.iter().all(|f| f.rect.x >= 40. && f.rect.x + f.rect.w <= cx.screen_w() - 40.));
                }
            }
        }
    }
}
