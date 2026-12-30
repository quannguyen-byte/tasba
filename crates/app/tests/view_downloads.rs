//! Ảnh kiểm tra và kiểm chứng bố cục cho Đợt 6 Việc 10 (tiện ích Tải xuống `downloads`):
//! - thẻ có ba lượt ở ba trạng thái (đang tải, tạm dừng có nhãn hyperdownload, đã xong)
//! - thẻ trống (có sẵn gợi ý liên kết từ clipboard trong ô gõ)
//! - cụm trên thanh (icon và phần trăm khi có lượt tải; tự ẩn khi không có lượt tải).
//!
//! Đặt biến môi trường `PILUNE_OUT` là một thư mục thì ảnh PNG được ghi vào đó để soi bằng mắt.

use pilune::view::{self, Cluster, Cx};
use pilune_core::app::App;
use pilune_core::msg::{Action, Card};
use pilune_core::sample;
use pilune_core::widget::downloads::{Item, ItemStatus, Origin};
use pilune_core::widget::intern;
use pilune_ui::node::{Kind, Node};
use pilune_ui::{Ink, Laid, layout, paint, sample_pic, save_png};

fn walk(n: &Node<Action>, l: &Laid, f: &mut impl FnMut(&Node<Action>, &Laid)) {
    f(n, l);
    if let Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) = &n.kind {
        k.iter().zip(&l.kids).for_each(|(c, l)| walk(c, l, f));
    }
}

fn collect_text(n: &Node<Action>) -> String {
    let mut out = String::new();
    fn rec(n: &Node<Action>, out: &mut String) {
        match &n.kind {
            Kind::Text(s, _) => {
                if !out.is_empty() {
                    out.push(' ');
                }
                out.push_str(s);
            }
            Kind::Input { hint, live, .. } => {
                let s = live
                    .as_ref()
                    .filter(|l| !l.value.is_empty())
                    .map_or(hint.as_str(), |l| l.value.as_str());
                if !out.is_empty() {
                    out.push(' ');
                }
                out.push_str(s);
            }
            Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) => {
                for c in k {
                    rec(c, out);
                }
            }
            _ => {}
        }
    }
    rec(n, &mut out);
    out
}

fn look(name: &str, ink: &Ink, n: &Node<Action>, max_w: f32, max_h: f32) -> Laid {
    let laid = layout(ink, n, max_w, max_h);
    if let Ok(dir) = std::env::var("PILUNE_OUT") {
        let dir = std::path::Path::new(&dir);
        let _ = std::fs::create_dir_all(dir);
        save_png(&paint(ink, n, &laid, 1.0), &dir.join(format!("{name}.png"))).unwrap();
    }
    walk(n, &laid, &mut |node, l| {
        assert!(
            l.rect.x + l.rect.w <= laid.rect.w + 0.5,
            "{name}: {:?} thò ra ngang {:?} / {}",
            node.label,
            l.rect,
            laid.rect.w
        );
        assert!(
            l.rect.y + l.rect.h <= laid.rect.h + 0.5,
            "{name}: {:?} thò ra dọc {:?} / {}",
            node.label,
            l.rect,
            laid.rect.h
        );
        if !node.on.is_empty() && node.label.is_some() {
            assert!(
                l.rect.w >= 28.0 && l.rect.h >= 28.0,
                "{name}: vùng bấm {:?} nhỏ {:?}",
                node.label,
                l.rect
            );
        }
    });
    laid
}

fn base_app(ink: &Ink) -> App {
    let mut app = sample::app(&|name| sample_pic(ink, name));
    app.waiting = false;
    app
}

#[test]
fn downloads_card_three_states_empty_and_bar_cluster_render_cleanly() {
    let ink = Ink::new().unwrap();
    let id = intern("downloads");

    // 1. Thẻ trống (chưa có lượt tải) và thanh tự ẩn cụm `downloads`.
    let mut empty_app = base_app(&ink);
    empty_app.config.bar.right.push("downloads".into());
    empty_app.widgets.downloads.draft = "https://releases.ubuntu.com/24.04/ubuntu.iso".into();
    empty_app.widgets.downloads.draft_turn = 1;
    let cx_empty = Cx::new(&empty_app, 0, &ink);
    let empty_card = view::card(&cx_empty, &Card::Widget(id));
    let laid_empty = look("downloads-card-empty", &ink, &empty_card, 500.0, 1200.0);
    assert_eq!(laid_empty.rect.w, 380.0);
    let empty_txt = collect_text(&empty_card);
    assert!(empty_txt.contains("Chưa có lượt tải nào"), "{empty_txt}");
    assert!(empty_txt.contains("https://releases.ubuntu.com/24.04/ubuntu.iso"), "{empty_txt}");

    let bar_empty = view::bar(&cx_empty, 1920.0, 220.0);
    assert!(
        !bar_empty.iter().any(|(c, _)| *c == Cluster::Widget(id)),
        "không có lượt tải thì cụm downloads phải ẩn trên thanh"
    );

    // 2. Thẻ có ba lượt ở ba trạng thái (đang tải, tạm dừng qua hyperdownload, đã xong) và cụm trên thanh.
    let mut app = base_app(&ink);
    app.config.bar.right.push("downloads".into());
    app.widgets.downloads.hyper_running = true;
    app.widgets.downloads.items = vec![
        Item {
            id: "p-1".into(),
            origin: Origin::Pilune,
            name: "ubuntu-24.04.1-desktop-amd64.iso".into(),
            status: ItemStatus::Running,
            done: 620 * 1_048_576,
            total: Some(1_024 * 1_048_576),
            speed: 14_800_000,
            eta_secs: Some(28),
            path: None,
            dir: r"C:\Users\demo\Downloads".into(),
            seeding: false,
        },
        Item {
            id: "hd:8000000000000002".into(),
            origin: Origin::HyperDownload,
            name: "fedora-workstation-live-41.iso".into(),
            status: ItemStatus::Paused,
            done: 350 * 1_048_576,
            total: Some(1_024 * 1_048_576),
            speed: 0,
            eta_secs: None,
            path: None,
            dir: r"C:\Users\demo\Downloads".into(),
            seeding: false,
        },
        Item {
            id: "p-2".into(),
            origin: Origin::Pilune,
            name: "bao-cao-thang-12.pdf".into(),
            status: ItemStatus::Done,
            done: 18 * 1_048_576,
            total: Some(18 * 1_048_576),
            speed: 0,
            eta_secs: None,
            path: Some(r"C:\Users\demo\Downloads\bao-cao-thang-12.pdf".into()),
            dir: r"C:\Users\demo\Downloads".into(),
            seeding: false,
        },
    ];

    let cx = Cx::new(&app, 0, &ink);
    let card = view::card(&cx, &Card::Widget(id));
    let laid_card = look("downloads-three-states", &ink, &card, 500.0, 1200.0);
    assert_eq!(laid_card.rect.w, 380.0);
    let txt = collect_text(&card);
    assert!(txt.contains("ubuntu-24.04.1-desktop-amd64.iso"), "{txt}");
    assert!(txt.contains("hyperdownload"), "{txt}");
    assert!(txt.contains("Tạm dừng"), "{txt}");
    assert!(txt.contains("Đã xong"), "{txt}");
    assert!(txt.contains("còn 28 giây"), "{txt}");

    // Cụm trên thanh hiện icon và phần trăm tổng (620+350)/(1024+1024) = 47%.
    let bar_active = view::bar(&cx, 1920.0, 220.0);
    assert!(
        bar_active.iter().any(|(c, _)| *c == Cluster::Widget(id)),
        "có lượt tải thì cụm downloads phải hiện trên thanh"
    );
    let cluster = view::cluster(&cx, Cluster::Widget(id));
    let laid_cluster = look("downloads-bar-cluster", &ink, &cluster, 400.0, 100.0);
    assert!(laid_cluster.rect.w > 50.0 && laid_cluster.rect.h == 34.0);
    let cluster_txt = collect_text(&cluster);
    assert!(cluster_txt.replace(' ', "").contains("47%"), "{cluster_txt}");
}
