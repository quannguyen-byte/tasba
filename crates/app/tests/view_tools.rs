//! Dựng ảnh bốn tiện ích đồ nghề (`units`, `notes`, `color_picker`, `dev_tools`) với dữ liệu mẫu để soi bố cục.
//!
//! Đặt biến môi trường `PILUNE_OUT` là một thư mục thì ảnh PNG được ghi vào đó.

use pilune::view::{self, Cluster, Cx};
use pilune_core::app::App;
use pilune_core::color::Color;
use pilune_core::msg::{Action, Card, Event, Msg};
use pilune_core::sample;
use pilune_core::widget::tools::Do as ToolsDo;
use pilune_core::widget::{Data, Do as WidgetDo, intern};
use pilune_ui::node::{Kind, Node};
use pilune_ui::{Ink, Laid, layout, paint, sample_pic, save_png};

fn base_app(ink: &Ink) -> App {
    sample::app(&|name| sample_pic(ink, name))
}

fn walk(n: &Node<Action>, l: &Laid, f: &mut impl FnMut(&Node<Action>, &Laid)) {
    f(n, l);
    if let Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) = &n.kind {
        k.iter().zip(&l.kids).for_each(|(c, l)| walk(c, l, f));
    }
}

fn look(name: &str, ink: &Ink, n: &Node<Action>) -> Laid {
    let laid = layout(ink, n, 1200.0, 3000.0);
    if let Ok(dir) = std::env::var("PILUNE_OUT") {
        let dir = std::path::Path::new(&dir);
        std::fs::create_dir_all(dir).unwrap();
        save_png(&paint(ink, n, &laid, 1.0), &dir.join(format!("{name}.png"))).unwrap();
    }
    walk(n, &laid, &mut |n, l| {
        assert!(l.rect.x + l.rect.w <= laid.rect.w + 0.5, "{name}: {:?} thò ra ngoài {:?}", n.label, l.rect);
        if !n.on.is_empty() && n.label.is_some() {
            assert!(l.rect.w >= 28.0 && l.rect.h >= 28.0, "{name}: vùng bấm {:?} nhỏ {:?}", n.label, l.rect);
        }
    });
    laid
}

fn draw_card(name: &str, ink: &Ink, app: &App, id: &'static str) -> Laid {
    let cx = Cx::new(app, 0, ink);
    let card = view::card(&cx, &Card::Widget(intern(id)));
    let laid = look(name, ink, &card);
    assert_eq!(laid.rect.w, 380.0, "{name}");
    laid
}

fn draw_chip(name: &str, ink: &Ink, app: &App, id: &'static str) -> Laid {
    let cx = Cx::new(app, 0, ink);
    let chip = view::cluster(&cx, Cluster::Widget(intern(id)));
    let laid = look(name, ink, &chip);
    assert!(laid.rect.w > 36.0, "{name}: rộng {}", laid.rect.w);
    laid
}

#[test]
fn units_renders_all_ten_categories() {
    let ink = Ink::new().unwrap();
    let mut app = base_app(&ink);

    // Mặc định: 1 km = 0,6214 mi.
    draw_chip("chip-units", &ink, &app, "unit_converter");
    draw_card("card-units-long", &ink, &app, "unit_converter");

    // Kiểm tra mọi nhóm (0..10) không có nút bấm quá nhỏ hay chữ tràn.
    for cat in 0..10 {
        app.on(10 + cat as u64, Msg::Do(0, Action::Widget(WidgetDo::Tab("unit_converter", cat))));
        let name = format!("card-units-group-{cat}");
        let laid = draw_card(&name, &ink, &app, "unit_converter");
        assert!(laid.rect.h < 950.0, "{name} quá cao: {}", laid.rect.h);
    }

    // Dữ liệu mẫu cụ thể từ mô tả: "1,5 GB", "72 F", "16 px".
    app.on(100, Msg::Do(0, Action::Widget(WidgetDo::Tools(ToolsDo::UnitInput("1,5 GB".into())))));
    draw_card("card-units-storage", &ink, &app, "unit_converter");

    app.on(110, Msg::Do(0, Action::Widget(WidgetDo::Tools(ToolsDo::UnitInput("72 F".into())))));
    draw_card("card-units-temperature", &ink, &app, "unit_converter");

    app.on(120, Msg::Do(0, Action::Widget(WidgetDo::Tools(ToolsDo::UnitInput("16 px".into())))));
    draw_card("card-units-css", &ink, &app, "unit_converter");
}

#[test]
fn notes_renders_empty_and_with_samples() {
    let ink = Ink::new().unwrap();
    let mut app = base_app(&ink);

    draw_chip("chip-notes-empty", &ink, &app, "notes");
    draw_card("card-notes-empty", &ink, &app, "notes");

    for (i, text) in [
        "Ý tưởng\nGóc đọc sách cạnh cửa sổ",
        "Bảo tàng đóng cửa lúc 18 giờ ngày chủ nhật",
        "Tàu đi Huế chạy lúc 08:40, sân ga số 4",
    ]
    .into_iter()
    .enumerate()
    {
        app.on(10 + i as u64, Msg::Do(0, Action::Widget(WidgetDo::Tools(ToolsDo::NoteAdd(text.into())))));
    }

    draw_chip("chip-notes", &ink, &app, "notes");
    draw_card("card-notes", &ink, &app, "notes");
}

#[test]
fn color_picker_renders_empty_and_with_recent_colors() {
    let ink = Ink::new().unwrap();
    let mut app = base_app(&ink);

    draw_chip("chip-colors-empty", &ink, &app, "color_picker");
    draw_card("card-colors-empty", &ink, &app, "color_picker");

    // 8 màu mẫu, màu cuối cùng (#4aa8ff) nằm trên cùng.
    let palette = [0x1a1a2e, 0xe94560, 0xf5a623, 0x3fd07c, 0x9b59b6, 0xff6259, 0xdd9f7e, 0x4aa8ff];
    for (i, rgb) in palette.into_iter().enumerate() {
        app.on(10 + i as u64, Msg::Event(Event::Widget(Data::Color(Some(Color::rgb(rgb))))));
    }

    draw_chip("chip-colors", &ink, &app, "color_picker");
    draw_card("card-colors", &ink, &app, "color_picker");
}

#[test]
fn dev_tools_renders_all_nine_tabs() {
    let ink = Ink::new().unwrap();
    let mut app = base_app(&ink);

    draw_chip("chip-dev-tools", &ink, &app, "dev_tools");

    // Trạng thái trống của cả 9 công cụ.
    for tab in 0..9 {
        app.on(10 + tab as u64, Msg::Do(0, Action::Widget(WidgetDo::Tab("dev_tools", tab))));
        draw_card(&format!("card-dev-tools-empty-{tab}"), &ink, &app, "dev_tools");
    }

    let jwt = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6IlBpbHVuZSIsImV4cCI6MTc5ODExMDAwMH0.chu_ky_mau";
    let samples: [(usize, &str, &str); 9] = [
        (0, "json", r#"{"z": 1.00, "ten": "Tasba", "so_lon": 9007199254740993, "bat": true}"#),
        (1, "base64", "Xin chào Tasba!"),
        (2, "url", "https://pilune.dev/tim?q=Xin chào & 100%"),
        (3, "bam", "Tasba taskbar"),
        (4, "uuid", ""),
        (5, "unix", "1798095900"),
        (6, "base", "0xdeadbeef"),
        (7, "chu", "Xin chào Tasba — thanh taskbar"),
        (8, "jwt", jwt),
    ];

    for (tab, slug, input) in samples {
        app.on(100 + tab as u64, Msg::Do(0, Action::Widget(WidgetDo::Tab("dev_tools", tab))));
        if tab == 4 {
            app.widgets.tools.dev.uuid_gen = Some((
                "550e8400-e29b-41d4-a716-446655440000".into(),
                "019b4f2a-c780-7b1c-8f3e-123456789abc".into(),
            ));
        } else if !input.is_empty() {
            app.on(200 + tab as u64, Msg::Do(0, Action::Widget(WidgetDo::Tools(ToolsDo::DevInput(input.into())))));
        }
        draw_card(&format!("card-dev-tools-{tab}-{slug}"), &ink, &app, "dev_tools");
    }

    // Thêm mẫu JSON lỗi cú pháp để kiểm tra thông báo dòng lỗi.
    app.on(300, Msg::Do(0, Action::Widget(WidgetDo::Tab("dev_tools", 0))));
    app.on(
        301,
        Msg::Do(0, Action::Widget(WidgetDo::Tools(ToolsDo::DevInput("{\n  \"a\": 1,\n  \"b\": \n}".into())))),
    );
    draw_card("card-dev-tools-0-json-error", &ink, &app, "dev_tools");

    // Mẫu Base64 đầu vào là chuỗi Base64 sẵn ("Xin chào!" = "WGluIGNow6BvIQ==") để xem dòng Giải mã.
    app.on(310, Msg::Do(0, Action::Widget(WidgetDo::Tab("dev_tools", 1))));
    app.on(
        311,
        Msg::Do(0, Action::Widget(WidgetDo::Tools(ToolsDo::DevInput("WGluIGNow6BvIQ==".into())))),
    );
    draw_card("card-dev-tools-1-base64-decoded", &ink, &app, "dev_tools");

    // Mẫu URL đã mã hoá để xem dòng Giải mã.
    app.on(320, Msg::Do(0, Action::Widget(WidgetDo::Tab("dev_tools", 2))));
    app.on(
        321,
        Msg::Do(0, Action::Widget(WidgetDo::Tools(ToolsDo::DevInput("Xin%20ch%C3%A0o%20%26%20100%25".into())))),
    );
    draw_card("card-dev-tools-2-url-decoded", &ink, &app, "dev_tools");
}
