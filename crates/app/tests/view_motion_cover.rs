//! Kiểm thử giao diện và dựng ảnh cho Việc 30: Bìa album động trong ô Nhạc và Cài đặt.
//!
//! Đặt biến môi trường `PILUNE_OUT` là một thư mục thì ảnh PNG được ghi vào đó để soi bằng mắt.

use std::sync::Arc;

use pilune::view::{self, Cx};
use pilune_core::app::App;
use pilune_core::color::{Color, MUTED, WHITE};
use pilune_core::data::{Bitmap, Media, Pic};
use pilune_core::msg::{Action, Msg, Page};
use pilune_core::sample;
use pilune_core::settings::{Do, Tab};
use pilune_ui::node::{Gesture, Kind, Node};
use pilune_ui::surface::wcag_contrast;
use pilune_ui::{Ink, Laid, RectF, Surface, covered, layout, paint, sample_pic, save_png};

fn walk(n: &Node<Action>, l: &Laid, f: &mut impl FnMut(&Node<Action>, RectF)) {
    f(n, l.rect);
    if let Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) = &n.kind {
        k.iter().zip(&l.kids).for_each(|(c, l)| walk(c, l, f));
    }
}

fn draw(name: &str, ink: &Ink, n: &Node<Action>, max_w: f32, max_h: f32) -> (Laid, Bitmap) {
    let laid = layout(ink, n, max_w, max_h);
    let bmp = paint(ink, n, &laid, 1.0);
    if let Ok(dir) = std::env::var("PILUNE_OUT") {
        let out = std::path::Path::new(&dir);
        std::fs::create_dir_all(out).unwrap();
        save_png(&bmp, &out.join(format!("{name}.png"))).unwrap();
    }
    (laid, bmp)
}

fn solid_pic(r: u8, g: u8, b: u8) -> Pic {
    let mut px = vec![0u8; 64 * 64 * 4];
    for p in px.as_chunks_mut::<4>().0 {
        p[0] = b;
        p[1] = g;
        p[2] = r;
        p[3] = 255;
    }
    Pic(Arc::new(Bitmap { w: 64, h: 64, px }))
}

/// Ảnh bìa mẫu kiểu Dawn FM (xanh lam neon pha tím sẫm có điểm sáng).
fn neon_cover_pic() -> Pic {
    let mut px = vec![0u8; 64 * 64 * 4];
    for y in 0..64usize {
        for x in 0..64usize {
            let fx = x as f32 / 63.0;
            let fy = y as f32 / 63.0;
            let dx = fx - 0.55;
            let dy = fy - 0.42;
            let glow = (1.0 - (dx * dx + dy * dy).sqrt() * 1.9).clamp(0.0, 1.0);
            let r = (24.0 + 70.0 * fx + 150.0 * glow).clamp(0.0, 255.0) as u8;
            let g = (42.0 + 115.0 * (1.0 - fy) + 125.0 * glow).clamp(0.0, 255.0) as u8;
            let b = (92.0 + 145.0 * (1.0 - fx * 0.4) + 80.0 * glow).clamp(0.0, 255.0) as u8;
            let i = (y * 64 + x) * 4;
            px[i] = b;
            px[i + 1] = g;
            px[i + 2] = r;
            px[i + 3] = 255;
        }
    }
    Pic(Arc::new(Bitmap { w: 64, h: 64, px }))
}

fn base_app(ink: &Ink, title: &str, artist: &str, cover: Pic) -> App {
    let mut app = sample::coding(&|n| sample_pic(ink, n));
    app.config.pill.tiles = ["music", "agent", "quota", "timer", "todos"].map(String::from).into();
    app.media = Some(Media {
        title: title.into(),
        artist: artist.into(),
        album: "Dawn FM".into(),
        cover: Some(cover),
        backdrop: None,
        playing: true,
        position: 92_000,
        at: app.now,
        length: 215_000,
        can_prev: true,
        can_next: true,
        can_seek: true,
        video: false,
    });
    app
}

fn check_panel_invariants(name: &str, n: &Node<Action>, laid: &Laid) {
    assert!((laid.rect.w - view::PANEL_W).abs() < 0.5, "{name}: bề rộng bảng sai: {}", laid.rect.w);
    walk(n, laid, &mut |node, r| {
        assert!(
            r.x + r.w <= laid.rect.w + 0.5,
            "{name}: nút {:?} tràn ngang ({r:?} > {})",
            node.label,
            laid.rect.w
        );
        if node.on.iter().any(|(g, _)| *g == Gesture::Click) {
            assert!(r.w >= 28.0 && r.h >= 28.0, "{name}: vùng bấm {:?} nhỏ {r:?}", node.label);
        }
        if let Kind::Text(s, _) = &node.kind {
            assert!(!s.contains('—'), "{name}: không dùng gạch ngang dài: {s}");
        }
    });
    let bad = covered(n, laid);
    assert!(bad.is_empty(), "{name}: có nút bị che bởi lớp: {bad:?}");
}

#[test]
fn media_tile_animated_cover_keeps_exact_size_contrast_and_renders_all_cases() {
    let ink = Ink::new().unwrap();
    let neon = neon_cover_pic();

    // 1. Bìa tĩnh (mặc định khi chưa có bìa động).
    let app_static = base_app(&ink, "Out of Time", "The Weeknd", neon.clone());
    let n_static = view::panel(&Cx::new(&app_static, 0, &ink), Page::Home);
    let (l_static, _) = draw("cover-still", &ink, &n_static, 438.0, 900.0);
    check_panel_invariants("cover-still", &n_static, &l_static);

    // 2. Bìa động + có nền mờ ô Nhạc: chiều cao bảng phải khớp hệt bìa tĩnh (không nhảy cỡ).
    let surf_neon = Surface::cover(1, None).with_preview(Some(neon.clone()));
    let mut cx_anim = Cx::new(&app_static, 0, &ink);
    cx_anim.art = Some(&surf_neon);
    let n_anim_bg = view::panel(&cx_anim, Page::Home);
    let (l_anim_bg, _) = draw("motion-cover-with-background", &ink, &n_anim_bg, 438.0, 900.0);
    check_panel_invariants("motion-cover-with-background", &n_anim_bg, &l_anim_bg);
    assert!(
        (l_static.rect.h - l_anim_bg.rect.h).abs() < 0.01,
        "bìa động không được làm nhảy cỡ bảng: tĩnh={} động={}",
        l_static.rect.h,
        l_anim_bg.rect.h
    );

    // 3. Bìa động + tắt nền ô Nhạc (`nen_nhac = false`).
    let mut app_no_bg = base_app(&ink, "Out of Time", "The Weeknd", neon.clone());
    app_no_bg.config.music.album_background = pilune_core::config::AlbumBackground::Off;
    let mut cx_no_bg = Cx::new(&app_no_bg, 0, &ink);
    cx_no_bg.art = Some(&surf_neon);
    let n_no_bg = view::panel(&cx_no_bg, Page::Home);
    let (l_no_bg, _) = draw("motion-cover-no-background", &ink, &n_no_bg, 438.0, 900.0);
    check_panel_invariants("motion-cover-no-background", &n_no_bg, &l_no_bg);
    assert!((l_static.rect.h - l_no_bg.rect.h).abs() < 0.01);

    // 4. Bìa rất sáng (trắng tinh `#FFFFFF`) với nền mờ: chữ trắng và chữ xám vẫn đạt tương phản >= 4,5:1.
    let white_pic = solid_pic(255, 255, 255);
    let mut app_bright = base_app(&ink, "Starboy (Bright Cover)", "The Weeknd", white_pic.clone());
    app_bright.themes[0].top = Color::rgb(0x282c38);
    app_bright.themes[0].backdrop = None;
    let surf_white = Surface::cover(2, None).with_preview(Some(white_pic));
    let mut cx_bright = Cx::new(&app_bright, 0, &ink);
    cx_bright.art = Some(&surf_white);
    let n_bright = view::panel(&cx_bright, Page::Home);
    let (l_bright, _) = draw("cover-very-bright", &ink, &n_bright, 438.0, 900.0);
    check_panel_invariants("cover-very-bright", &n_bright, &l_bright);

    // Kiểm tra tương phản vùng sau chữ trên nền bìa trắng tinh (tách lớp quầng toàn bảng 438×135 để đo màu nền thật).
    let bg_only = pilune_ui::node::stack([
        Node::<Action>::new(Kind::Space).size(438.0, 135.0).bg(Color::rgb(0x282c38)),
        pilune_ui::node::surface(
            Surface::backdrop(2, None).with_preview(Some(solid_pic(255, 255, 255))),
            438.0,
            135.0,
        ),
    ])
    .size(438.0, 135.0);
    let bg_laid = layout(&ink, &bg_only, 438.0, 135.0);
    let bg_bmp = paint(&ink, &bg_only, &bg_laid, 1.0);
    for p in bg_bmp.px.as_chunks::<4>().0 {
        let rgb = (p[2], p[1], p[0]);
        assert!(wcag_contrast(WHITE, rgb) >= 4.5);
        assert!(wcag_contrast(MUTED, rgb) >= 4.5);
    }
    // Kiểm tra mép trên, mép dưới và mép phải của quầng tan hẳn về màu nền (không có vạch cắt).
    let base_px = [0x38u8, 0x2c, 0x28, 255];
    let w = bg_bmp.w as usize;
    let h = bg_bmp.h as usize;
    for x in 0..w {
        for &y in &[0usize, h - 1] {
            let i = (y * w + x) * 4;
            for c in 0..3 {
                assert!(
                    bg_bmp.px[i + c].abs_diff(base_px[c]) <= 1,
                    "mép trên/dưới ({x},{y}) chưa tan về 0"
                );
            }
        }
    }
    for y in 0..h {
        let i = (y * w + (w - 1)) * 4;
        for c in 0..3 {
            assert!(
                bg_bmp.px[i + c].abs_diff(base_px[c]) <= 1,
                "mép phải ({},{y}) chưa tan về 0",
                w - 1
            );
        }
    }

    // 5. Bìa rất tối (`#050508`) với nền mờ.
    let dark_pic = solid_pic(5, 5, 8);
    let app_dark = base_app(&ink, "After Hours", "The Weeknd", dark_pic.clone());
    let surf_dark = Surface::cover(3, None).with_preview(Some(dark_pic));
    let mut cx_dark = Cx::new(&app_dark, 0, &ink);
    cx_dark.art = Some(&surf_dark);
    let n_dark = view::panel(&cx_dark, Page::Home);
    let (l_dark, _) = draw("cover-very-dark", &ink, &n_dark, 438.0, 900.0);
    check_panel_invariants("cover-very-dark", &n_dark, &l_dark);

    // 6. Tên bài và tên ca sĩ rất dài (tiếng Việt có dấu): tự cắt bằng dấu ba chấm, không đè nút điều khiển.
    let app_long = base_app(
        &ink,
        "Đừng Làm Trái Tim Anh Đau (Bản Giao Hưởng Đêm Mưa Thành Phố Extended Remastered)",
        "Sơn Tùng M-TP, Hoàng Dũng, Vũ., Thịnh Suy, Nguyên Hà & Dàn Nhạc Giao Hưởng",
        neon.clone(),
    );
    let mut cx_long = Cx::new(&app_long, 0, &ink);
    cx_long.art = Some(&surf_neon);
    let n_long = view::panel(&cx_long, Page::Home);
    let (l_long, _) = draw("long-song-name", &ink, &n_long, 438.0, 900.0);
    check_panel_invariants("long-song-name", &n_long, &l_long);

    // 7. Cài đặt -> Nhạc và lời và Riêng tư (có dòng Apple và nút xoá bộ nhớ đệm).
    let mut app_set = base_app(&ink, "Out of Time", "The Weeknd", neon);
    app_set.on(10, Msg::Do(0, Action::Settings(Do::Open(Tab::Music))));
    let n_set_pill = view::settings::settings(&Cx::new(&app_set, 0, &ink), app_set.settings.as_ref().unwrap());
    let (l_set_pill, _) = draw("settings-music-motion-cover", &ink, &n_set_pill, 1200.0, 2000.0);
    let bad_pill = covered(&n_set_pill, &l_set_pill);
    assert!(bad_pill.is_empty(), "Cài đặt Pill có nút bị che: {bad_pill:?}");

    let hits = view::settings::search_index_hits(&Cx::new(&app_set, 0, &ink), "bìa album động");
    assert!(hits.contains(&(Tab::Music, "Bìa album động".into())), "{hits:?}");

    app_set.on(30, Msg::Do(0, Action::Settings(Do::Open(Tab::Privacy))));
    let n_priv = view::settings::settings(&Cx::new(&app_set, 0, &ink), app_set.settings.as_ref().unwrap());
    let (l_priv, _) = draw("settings-privacy-motion-cover", &ink, &n_priv, 1200.0, 2000.0);
    let bad_priv = covered(&n_priv, &l_priv);
    assert!(bad_priv.is_empty(), "Cài đặt Riêng tư có nút bị che: {bad_priv:?}");

    let mut texts = Vec::new();
    walk(&n_priv, &l_priv, &mut |node, _| {
        if let Kind::Text(s, _) = &node.kind {
            texts.push(s.clone());
        }
    });
    assert!(
        texts.iter().any(|t| t.contains("itunes.apple.com") && t.contains("music.apple.com")),
        "Trang Riêng tư phải ghi rõ itunes.apple.com và music.apple.com: {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t == "Xoá bộ nhớ đệm"),
        "Trang Riêng tư phải có nút Xoá bộ nhớ đệm: {texts:?}"
    );
}

#[test]
fn still_is_square_and_yields_only_when_video_is_ready() {
    use pilune_ui::node::Motion;
    let ink = Ink::new().unwrap();
    let mut app = base_app(&ink, "Thềm nhà", "Vòm Xanh", pilune_ui::sample_pic(&ink, "cover"));
    let video = Surface::cover(9, None).with_portrait(true);
    for (playing, ready, enabled) in [(true, false, true), (false, false, true), (true, true, true), (true, false, false)] {
        app.config.music.motion_cover = enabled;
        app.media.as_mut().unwrap().playing = playing;
        for page in [Page::Home, Page::Lyrics] {
            let cx = Cx { art: ready.then_some(&video), ..Cx::new(&app, 0, &ink) };
            let panel = view::panel(&cx, page);
            let l = layout(&ink, &panel, view::PANEL_W, 900.);
            let mut found = false;
            walk(&panel, &l, &mut |node, r| {
                if node.key.is_some() && r.w == view::PANEL_W && r.h == r.w && matches!(node.kind, Kind::Stack(_)) {
                    assert_eq!(r.y, 0.);
                    assert_eq!(node.motion, if enabled { Motion::Cover { playing: playing && !ready } } else { Motion::Slide });
                    found = true;
                }
            });
            assert!(found);
        }
    }
}

#[test]
fn full_home_art() {
    use pilune_core::config::{Edge, Shape};
    use pilune_ui::node::Key;
    fn hide_text(n: &mut Node<Action>) {
        match &mut n.kind {
            Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) => k.iter_mut().for_each(hide_text),
            Kind::Text(..) => n.opacity = 0.,
            _ => {}
        }
    }
    let ink = Ink::new().unwrap();
    let mut worst = f32::MAX;
    let px = (0..200 * 200).flat_map(|i| if i % 200 < 60 { [255, 255, 255, 255] } else { [40, 20, 20, 255] }).collect();
    let half_white = Pic(std::sync::Arc::new(pilune_core::data::Bitmap { w: 200, h: 200, px }));
    for (name, pic) in [
        ("white", solid_pic(255, 255, 255)),
        ("black", solid_pic(0, 0, 0)),
        ("mau", neon_cover_pic()),
        ("art", pilune_ui::sample_pic(&ink, "cover")),
        ("art-two", pilune_ui::sample_pic(&ink, "bierstadt-small")),
        ("half-page", half_white),
    ] {
        let mut app = base_app(&ink, "Out of Time", "The Weeknd", pic.clone());
        let art = Surface::cover(9, None).with_preview(Some(pic)).with_portrait(true);
        for shape in [Shape::Floating, Shape::Notch] {
            for edge in [Edge::Top, Edge::Bottom] {
                app.config.pill.shape = shape;
                app.config.bar.position = edge;
                let mut cx = Cx::new(&app, 0, &ink);
                cx.art = Some(&art);
                let mut n = view::panel(&cx, Page::Home);
                let l = layout(&ink, &n, view::PANEL_W, 900.);
                let mut regions = Vec::new();
                let mut full = false;
                walk(&n, &l, &mut |node, r| {
                    if node.key == Some(Key::at("home-video", 9)) {
                        full = r.y == 0. && r.h == view::PANEL_W * 4. / 3. && r.w == l.rect.w;
                    }
                    if matches!(node.kind, Kind::Text(..)) && node.color.unwrap_or(WHITE) == WHITE {
                        regions.push(r);
                    }
                });
                assert!(full && !regions.is_empty(), "thiếu bìa dọc neo trên hoặc vùng chữ");
                for scale in [1., 1.5] {
                    let bmp = paint(&ink, &n, &l, scale);
                    if let Ok(dir) = std::env::var("PILUNE_OUT") {
                        std::fs::create_dir_all(&dir).unwrap();
                        save_png(
                            &bmp,
                            &std::path::Path::new(&dir).join(format!("{name}-{shape:?}-{edge:?}-{scale}.png")),
                        )
                        .unwrap();
                    }
                }
                hide_text(&mut n);
                let bmp = paint(&ink, &n, &l, 1.);
                for r in regions {
                    for y in r.y.ceil() as u32..((r.y + r.h) as u32).min(bmp.h) {
                        for x in r.x.ceil() as u32..((r.x + r.w) as u32).min(bmp.w) {
                            let p = &bmp.px[((y * bmp.w + x) * 4) as usize..];
                            let ratio = wcag_contrast(WHITE, (p[2], p[1], p[0]));
                            assert!(ratio >= 4.5, "{name} {x},{y} {ratio}");
                            worst = worst.min(ratio);
                        }
                    }
                }
            }
        }
    }
    println!("WCAG min {worst}");
}
