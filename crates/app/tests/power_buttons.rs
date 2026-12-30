use pilune::view::{self, Cx};
use pilune_core::msg::{Action, ControlPage, Sys};
use pilune_core::{lang, sample};
use pilune_ui::{Ink, hit, layout, node::Gesture, paint, sample_pic, save_png};

#[test]
fn power_targets_stay_fixed_during_confirmation() {
    let ink = Ink::new().unwrap();
    let pic = |name: &str| sample_pic(&ink, name);
    let mut failures = vec![];
    for language in ["vi", "en"] {
        lang::set_english(language == "en");
        for panel in ["start", "control"] {
            let start = panel == "start";
            let mut app = if start { sample::start(&pic) } else { sample::control(&pic, ControlPage::Main) };
            let mut baseline = vec![];
            for pending in [None, Some(Sys::Restart), Some(Sys::ShutDown)] {
                if start {
                    app.start.confirm = pending;
                } else if pending != Some(Sys::Restart) {
                    app.control.confirm = pending;
                } else {
                    continue;
                }
                let cx = Cx::new(&app, 0, &ink);
                let (node, width) = if start {
                    (view::start(&cx).bg(cx.theme().surface.bottom), view::start_width(&cx))
                } else {
                    (view::control(&cx, ControlPage::Main), 440.0)
                };
                let laid = layout(&ink, &node, width, f32::INFINITY);
                let tree = hit::build(&node, &laid, (0., 0.), &Default::default());
                let buttons: Vec<_> = tree.targets.iter().filter_map(|target| {
                    match target.gesture(Gesture::Click)? {
                        Action::Sys(action) => Some((*action, target.rect)),
                        _ => None,
                    }
                }).collect();
                let state = match pending {
                    Some(Sys::Restart) => "restart",
                    Some(Sys::ShutDown) => "shutdown",
                    _ => "normal",
                };
                let case = format!("{panel}-{language}-{state}");
                if pending.is_none() {
                    baseline = buttons.clone();
                }
                let sleep = baseline.iter().find(|b| b.0 == Sys::Sleep).unwrap().1;
                let (x, y) = (sleep.x + sleep.w / 2., sleep.y + sleep.h / 2.);
                let clicked = hit::at(&tree, x, y).and_then(|t| t.gesture(Gesture::Click));
                if let Ok(dir) = std::env::var("PILUNE_OUT") {
                    let mut image = paint(&ink, &node, &laid, 1.0);
                    let stride = image.w as usize * 4;
                    image.px.truncate((y as usize + 36) * stride);
                    image.px.drain(..(y as usize - 36) * stride);
                    image.h = (image.px.len() / stride) as u32;
                    save_png(&image, &std::path::Path::new(&dir).join(format!("{case}.png"))).unwrap();
                }
                println!("{case} ({x}, {y}) -> {clicked:?}");
                if clicked != Some(&Action::Sys(Sys::Sleep)) || buttons != baseline {
                    failures.push(case);
                }
            }
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}
