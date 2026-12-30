//! Số liệu mới tới lúc thẻ đang mở: trang đứng yên, chỉ con số, cột và thanh đổi.

use pilune::frames;
use pilune::view::Cx;
use pilune_core::app::{App, Open};
use pilune_core::data::{Detail, Pic, Sample, Volume};
use pilune_core::msg::{Action, Card, ControlPage, Page, Place, Tab};
use pilune_core::sample;
use pilune_ui::layer::LayerOp;
use pilune_ui::node::Motion;
use pilune_ui::{Frame, Ink, RectF, changes, sample_pic};

const W: f32 = 1920.0;

fn frame(ink: &Ink, app: &App, place: &Place) -> Frame<Action> {
    let mut app_ref = Cx::new(app, 0, ink);
    app_ref.monitor = 0;
    match place {
        Place::Panel(_) | Place::Start => frames::pill(&app_ref, W).swap_remove(0),
        _ => frames::pop(&app_ref, place, W, RectF { x: 900.0, y: 10.0, w: 100.0, h: 34.0 }).unwrap(),
    }
}

/// Mở thẻ, cho số liệu mới tới, rồi kiểm tra không có gì hiện lại, biến mất hay trượt chỗ.
fn refresh(ink: &Ink, name: &str, app: &mut App, place: Place, step: impl Fn(&mut App)) {
    app.open = Some(Open { monitor: 0, place: place.clone(), held: true });
    let old = frame(ink, app, &place);
    step(app);
    let new = frame(ink, app, &place);
    assert_eq!(old.content.key, new.content.key, "{name}: cả thẻ bị thay");
    assert_eq!((old.rect.w, old.rect.h), (new.rect.w, new.rect.h), "{name}: khung đổi cỡ");
    let ops = changes(ink, &old.content, &new.content, new.rect.w, new.rect.h);
    assert!(!ops.is_empty(), "{name}: số liệu mới không lên hình");
    for op in ops {
        let still = match &op {
            LayerOp::Repaint { .. } => true,
            LayerOp::Move { motion, .. } => matches!(motion, Motion::Jump | Motion::Stretch | Motion::Value | Motion::Roll),
            // Số có thêm chữ số thì chữ số đó hiện dần.
            LayerOp::FadeIn { motion, .. } => *motion == Motion::Roll,
            _ => false,
        };
        assert!(still, "{name}: {op:?}");
    }
}

#[test]
fn fresh_numbers_keep_every_page_still() {
    let ink = Ink::new().unwrap();
    let pic = |name: &str| -> Pic { sample_pic(&ink, name) };
    let next = |a: &mut App| {
        a.sample = Sample { cpu: 37, gpu: Some(61), ..a.sample };
        a.cpu_history.pop_front();
        a.cpu_history.push_back(37);
        if let Some(Detail::Cpu { cores, top, .. }) = &mut a.detail {
            cores[0] = 77;
            top.swap(0, 1);
        }
    };
    let mut a = sample::app(&pic);
    refresh(&ink, "CPU", &mut a, Place::Card(Card::Machine(Tab::Cpu)), next);
    a.detail = Some(sample::detail_gpu(&pic));
    refresh(&ink, "GPU", &mut a, Place::Card(Card::Machine(Tab::Gpu)), next);
    a.detail = Some(sample::detail_ram(&pic));
    refresh(&ink, "RAM", &mut a, Place::Card(Card::Machine(Tab::Ram)), next);
    let mut c = sample::control(&pic, ControlPage::Main);
    refresh(&ink, "kéo âm lượng", &mut c, Place::Card(Card::Control(ControlPage::Main)), |a| a.volume = Volume { level: a.volume.level - 1, muted: false });
    refresh(&ink, "kéo âm lượng qua mức", &mut c, Place::Card(Card::Control(ControlPage::Main)), |a| a.volume = Volume { level: 20, muted: false });
    refresh(&ink, "kéo độ sáng", &mut c, Place::Card(Card::Control(ControlPage::Main)), |a| {
        if let Some(d) = &mut a.control.displays { d.list[0].brightness = Some(33); }
    });
    let mut s = sample::start(&pic);
    refresh(&ink, "Start, dự án", &mut s, Place::Start, |a| { a.start.repos[0].dirty += 1; a.start.repos.swap(1, 2); });
    let mut g = sample::coding(&pic);
    refresh(&ink, "bảng chính", &mut g, Place::Panel(Page::Home), |a| { a.coding.project.as_mut().unwrap().repo.dirty += 1; a.clock.minute += 1; });
    refresh(&ink, "cổng", &mut g, Place::Panel(Page::Ports), |a| a.coding.ports[0].name.push_str(" 2"));
}
