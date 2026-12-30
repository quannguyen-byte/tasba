//! Trang Bố cục và ô của nó trong bảng chính.
//!
//! Đặt biến môi trường `PILUNE_OUT` là một thư mục thì ảnh PNG được ghi vào đó để soi bằng mắt.

use pilune::view::{self, Cx};
use pilune_core::app::App;
use pilune_core::layout::{Do, Grid, Spot};
use pilune_core::msg::{Action, Event, Msg, Page, Place};
use pilune_core::sample;
use pilune_ui::node::{Gesture, Kind, Node};
use pilune_ui::{Ink, layout, paint, sample_pic, save_png};

fn actions(n: &Node<Action>, out: &mut Vec<Action>) {
    out.extend(n.on.iter().filter(|(g, _)| *g == Gesture::Click).map(|(_, a)| a.clone()));
    if let Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) = &n.kind {
        k.iter().for_each(|c| actions(c, out));
    }
}

fn look(name: &str, ink: &Ink, app: &App, page: Page) -> Vec<Action> {
    let n = view::panel(&Cx::new(app, 0, ink), page);
    let laid = layout(ink, &n, 500.0, 1000.0);
    if let Ok(dir) = std::env::var("PILUNE_OUT") {
        save_png(&paint(ink, &n, &laid, 1.0), &std::path::Path::new(&dir).join(format!("{name}.png"))).unwrap();
    }
    assert_eq!(laid.rect.w, view::PANEL_W);
    let mut out = Vec::new();
    actions(&n, &mut out);
    out
}

fn save(app: &mut App, name: &str, ids: &[isize]) {
    app.on(10, Msg::Do(0, Action::Layout(Do::Save(name.into()))));
    let spot = Spot { monitor: 0, cell: [0.0, 0.0, 0.5, 1.0], max: false };
    app.on(11, Msg::Event(Event::Spots(ids.iter().map(|&id| (id, spot)).collect())));
}

#[test]
fn layouts_page_offers_every_grid_and_every_saved_layout() {
    let ink = Ink::new().unwrap();
    let mut app = sample::app(&|name| sample_pic(&ink, name));
    let open = Action::Open(Place::Panel(Page::Layouts));

    let empty = look("layouts-empty", &ink, &app, Page::Layouts);
    assert!(Grid::ALL.iter().all(|g| empty.contains(&Action::Layout(Do::Grid(*g)))));
    assert!(look("panel-with-layouts-tile", &ink, &app, Page::Home).contains(&open));

    let ids: Vec<isize> = app.apps.iter().flat_map(|a| &a.windows).map(|w| w.id).collect();
    save(&mut app, "Viết code", &ids);
    save(&mut app, "Họp và ghi chép với cả nhóm vào mỗi sáng thứ hai", &ids[..2]);
    save(&mut app, "", &ids[1..4]);
    app.on(20, Msg::Do(0, Action::Layout(Do::Grid(Grid::Halves))));
    let full = look("layouts", &ink, &app, Page::Layouts);
    assert!((1..=3).all(|i| full.contains(&Action::Layout(Do::Use(i))) && full.contains(&Action::Layout(Do::Remove(i)))));
    assert!(full.contains(&Action::Layout(Do::Undo)));
    assert_eq!(app.saved.layouts[2].name, "Bố cục 1");

    // Không có cửa sổ nào thì không có gì để xếp.
    app.on(30, Msg::Event(Event::Apps(vec![])));
    app.saved.layouts.clear();
    assert!(!look("layouts-no-windows", &ink, &app, Page::Layouts).contains(&Action::Layout(Do::Grid(Grid::Halves))));
    assert!(!look("panel-no-layouts", &ink, &app, Page::Home).contains(&open));
}
