use pilune::view::{Cx, settings};
use pilune_core::config::UiSize;
use pilune_core::data::{MonitorInfo, Rect};
use pilune_core::msg::{Action, Msg};
use pilune_core::settings::Do;
use pilune_core::{lang, sample};
use pilune_ui::node::Key;
use pilune_ui::{Ink, hit, layout, sample_pic};
use std::collections::HashMap;

// Language is process-wide. Keep this matrix in its own test binary.
#[test]
fn every_tile_can_be_scrolled_into_view_and_grabbed_to_its_edges() {
    let ink = Ink::new().unwrap();
    let mut app = sample::coding(&|name| sample_pic(&ink, name));
    app.config.pill.tiles.clear();
    let ids = app.spare_tiles();
    app.on(1, Msg::Do(0, Action::Settings(Do::Tiles(None))));
    for english in [false, true] {
        lang::set_english(english);
        for (w, h) in [(1280, 720), (1366, 768)] {
            for size in [
                UiSize::Small,
                UiSize::Medium,
                UiSize::Large,
                UiSize::ExtraLarge,
            ] {
                app.config.appearance.size = size;
                for dpi in [1., 1.25, 1.5, 1.75, 2.] {
                    let scale = dpi * size.factor();
                    let rect = Rect { x: 0, y: 0, w, h };
                    app.monitors = vec![MonitorInfo {
                        rect,
                        scale,
                        hz: 60,
                    }];
                    for count in (0..=ids.len()).filter(|&n| {
                        n == ids.len() || (dpi == 2. && w == 1280 && size == UiSize::ExtraLarge)
                    }) {
                        app.config.pill.tiles =
                            ids[..count].iter().map(|s| s.to_string()).collect();
                        let cx = Cx::new(&app, 0, &ink);
                        let (width, height) = settings::window_size(&cx);
                        let factor = settings::window_scale(rect, scale, (width, height));
                        assert!(width * factor <= w as f32 && height * factor <= h as f32);
                        let node = settings::settings(&cx, app.settings.as_ref().unwrap());
                        let laid = layout(&ink, &node, width, height);
                        let build = |offsets| hit::build(&node, &laid, (0., 0.), &offsets);
                        let tree = build(HashMap::new());
                        let mut checked = 0;
                        for t in &tree.targets {
                            let Some(sort) = t.sort.as_ref().filter(|s| s.make.is_some()) else {
                                continue;
                            };
                            let key = Key::of(if sort.source {
                                "pill-spare-scroll"
                            } else {
                                "pill-preview-scroll"
                            });
                            let view = tree
                                .targets
                                .iter()
                                .find(|v| v.scroll_key == Some(key))
                                .unwrap();
                            let v = view.rect;
                            let r = t.rect;
                            if view.scroll_max > 0. {
                                assert!(r.x + r.w <= v.x + v.w - 6., "tile under scrollbar: {r:?} {v:?}");
                            }
                            assert!(v.y + v.h <= height - 67.9 && v.x + v.w <= width);
                            let dy = (r.y - v.y).clamp(0., view.scroll_max);
                            assert!(
                                r.y - dy >= v.y - 0.01 && r.y + r.h - dy <= v.y + v.h + 0.01,
                                "{r:?} {v:?} {dy}"
                            );
                            let hits = build(HashMap::from([(key, dy)]));
                            for x in [0.01, r.w * 0.25, r.w * 0.5, r.w * 0.75, r.w - 0.01] {
                                for y in [0.01, r.h * 0.25, r.h * 0.5, r.h * 0.75, r.h - 0.01] {
                                    let target = hit::at(&hits, r.x + x, r.y - dy + y).unwrap();
                                    assert_eq!(target.sort.as_ref().unwrap().id, sort.id);
                                }
                            }
                            checked += 1;
                        }
                        assert_eq!(checked, ids.len());
                    }
                }
            }
        }
    }
}
