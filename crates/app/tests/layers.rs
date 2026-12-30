//! Khi chạy thật mỗi nút có khoá là một lớp riêng nằm trên phần còn lại. Test ảnh vẽ phẳng nên không thấy lỗi này.

use pilune::frames;
use pilune::view::Cx;
use pilune_core::app::{App, Open};
use pilune_core::data::{Pic, WallTab};
use pilune_core::msg::{Action, Card, ControlPage, Menu, Msg, Nav, Page, Place, Tab};
use pilune_core::start::View;
use pilune_core::{config, sample};
use pilune_ui::{Frame, Ink, RectF, covered, layout, sample_pic};

const W: f32 = 1920.0;

fn check(ink: &Ink, name: &str, frames: Vec<Frame<Action>>, bad: &mut Vec<String>) {
    for f in frames {
        let laid = layout(ink, &f.content, f.rect.w, f.rect.h);
        bad.extend(covered(&f.content, &laid).into_iter().map(|c| format!("{name}: {c}")));
    }
}

#[test]
fn nothing_is_hidden_under_a_layer() {
    let ink = Ink::new().unwrap();
    let pic = |name: &str| -> Pic { sample_pic(&ink, name) };
    let mut bad = vec![];

    let mut app = sample::app(&pic);
    app.open = None;
    for shape in [config::Shape::Floating, config::Shape::Notch] {
        app.config.pill.shape = shape;
        check(&ink, "thanh", frames::bar(&Cx::new(&app, 0, &ink), W).0, &mut bad);
        check(&ink, "pill", frames::pill(&Cx::new(&app, 0, &ink), W), &mut bad);
    }
    app.config.pill.shape = config::Shape::Floating;

    let open = |app: &mut App, place| app.open = Some(Open { monitor: 0, place, held: true });
    for page in [Page::Home, Page::Agents, Page::Quota, Page::Timer, Page::Focus, Page::Todos, Page::Notices] {
        open(&mut app, Place::Panel(page));
        check(&ink, &format!("{page:?}"), frames::pill(&Cx::new(&app, 0, &ink), W), &mut bad);
    }

    let mut coding = sample::coding(&pic);
    for page in [
        Page::Home,
        Page::Agents,
        Page::Project,
        Page::Ports,
        Page::Sites,
        Page::Clips,
        Page::Code,
        Page::Hooks,
    ] {
        open(&mut coding, Place::Panel(page));
        check(&ink, &format!("Coding/{page:?}"), frames::pill(&Cx::new(&coding, 0, &ink), W), &mut bad);
    }
    coding.coding.confirm = coding.coding.ports.iter().find(|p| p.port == 5173).map(|p| (p.port, p.pid));
    open(&mut coding, Place::Panel(Page::Ports));
    check(&ink, "Coding/PortsConfirm", frames::pill(&Cx::new(&coding, 0, &ink), W), &mut bad);
    coding.agents = None;
    open(&mut coding, Place::Panel(Page::Home));
    check(&ink, "Coding/HomeHookSetup", frames::pill(&Cx::new(&coding, 0, &ink), W), &mut bad);

    let pop = |app: &App, place: &Place, bad: &mut Vec<String>| {
        let frame = frames::pop(&Cx::new(app, 0, &ink), place, W, RectF { x: 900.0, y: 10.0, w: 60.0, h: 34.0 });
        check(&ink, &format!("{place:?}"), frame.into_iter().collect(), bad);
    };
    let cards = [Tab::Cpu, Tab::Gpu, Tab::Ram, Tab::Clean].map(Card::Machine);
    let more = [Card::Quota, Card::Tray, Card::Windows("vscode".into()), Card::Windows(String::new())];
    for card in cards.into_iter().chain(more) {
        pop(&app, &Place::Card(card), &mut bad);
    }
    for menu in [Menu::Pill, Menu::Windows, Menu::App("vscode".into()), Menu::StartApp("t-v".into())] {
        pop(&app, &Place::Menu(menu), &mut bad);
    }
    let control = [ControlPage::Main, ControlPage::Wifi, ControlPage::Bluetooth, ControlPage::Sound];
    for page in control.into_iter().chain([ControlPage::Display, ControlPage::Awake]) {
        pop(&sample::control(&pic, page), &Place::Card(Card::Control(page)), &mut bad);
    }

    let mut app = sample::start(&pic);
    let steps = [
        Action::StartNav(Nav::Down),
        Action::StartPick(Some(13)),
        Action::StartGo(View::All),
        Action::StartNav(Nav::Down),
        Action::StartType("t".into()),
        Action::StartNav(Nav::Down),
        Action::StartType("18% của 240".into()),
    ];
    for step in steps {
        let name = format!("Start sau {step:?}");
        app.on(0, Msg::Do(0, step));
        check(&ink, &name, frames::pill(&Cx::new(&app, 0, &ink), W), &mut bad);
    }
    check(&ink, "Alt+Tab", vec![frames::switch(&Cx::new(&sample::switch(&pic), 0, &ink), W)], &mut bad);

    let mut coding = sample::coding(&pic);
    for shape in [config::Shape::Floating, config::Shape::Notch] {
        coding.config.pill.shape = shape;
        check(&ink, "thanh3", frames::bar(&Cx::new(&coding, 0, &ink), W).0, &mut bad);
    }
    coding.config.pill.shape = config::Shape::Floating;
    for card in [
        Card::Project,
        Card::GitHub,
        Card::Walls(WallTab::Art),
        Card::Walls(WallTab::Nature),
        Card::Quota,
    ] {
        pop(&coding, &Place::Card(card), &mut bad);
    }

    assert!(bad.is_empty(), "{} chỗ bị che:\n{}", bad.len(), bad.join("\n"));
}
