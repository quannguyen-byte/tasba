use pilune::view::{Cx, panel::panel};
use pilune_core::{
    msg::{Action, Page},
    sample,
    settings::{Settings, Tab},
    sweep::Row,
    widget::machine::Drive,
};
use pilune_ui::{Ink, layout, node::Node, paint, sample_pic, save_png};
#[test]
fn sweep_images() {
    let ink = Ink::new().unwrap();
    let mut app = sample::coding(&|n| sample_pic(&ink, n));
    app.widgets.machine.drives = vec![Drive {
        letter: "C:".into(),
        label: String::new(),
        total: 256 << 30,
        free: 70 << 30,
        system: true,
    }];
    let save = |name: &str, node: Node<Action>| {
        let laid = layout(&ink, &node, 1200., 2000.);
        if name != "settings" {
            assert_eq!(laid.rect.w, 438.)
        }
        if let Ok(dir) = std::env::var("PILUNE_OUT") {
            save_png(
                &paint(&ink, &node, &laid, 1.),
                &std::path::Path::new(&dir).join(format!("cleanup-{name}.png")),
            )
            .unwrap()
        }
    };
    for (group, name, mb, default) in [
        (0, "File tạm của bạn", 2530, true),
        (0, "Ảnh thu nhỏ", 226, true),
        (0, "Thùng rác", 520, false),
        (2, "Cargo", 3800, false),
        (2, "VS Code", 860, true),
        (3, "Edge", 1500, true),
        (4, "demo", 462, false),
    ] {
        app.sweep.rows.push(Row {
            id: name.into(),
            group,
            name: name.into(),
            bytes: mb << 20,
            default,
            note: match name {
                "Thùng rác" => "Mất hẳn · Tất cả ổ đĩa",
                "Edge" => "An toàn · Đóng Edge để dọn được nhiều hơn",
                _ if default => "An toàn · App tạo lại",
                _ => "Tải lại · Cache công cụ",
            }
            .into(),
            drives: [("C:".into(), mb << 20)].into(),
            top: vec![(mb << 20, r"C:\Demo\Cache".into())],
            ..Default::default()
        })
    }
    for name in [
        "scan", "ket-qua", "detail", "confirm", "cleaning", "done", "clean",
    ] {
        let s = &mut app.sweep;
        s.busy = matches!(name, "scan" | "cleaning");
        s.cleaning = name == "cleaning";
        s.progress = "Ảnh thu nhỏ".into();
        s.fraction = 52;
        s.details = if name == "detail" {
            "File tạm của bạn".into()
        } else {
            String::new()
        };
        s.until = (name == "confirm").then_some(3000);
        s.result = (name == "done").then_some((5 << 30, 120 << 20));
        if matches!(name, "done" | "clean") {
            s.rows.clear()
        }
        for r in &mut s.rows {
            r.pending = name == "scan" && r.group > 0
        }
        save(name, panel(&Cx::new(&app, 0, &ink), Page::Sweep))
    }
    let f = pilune::frames::settings(
        &Cx::new(&app, 0, &ink),
        &Settings {
            tab: Tab::Memory,
            ..Default::default()
        },
    );
    save("settings", f.content.fill(f.fill))
}
