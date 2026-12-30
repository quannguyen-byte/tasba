//! Kiểm thử ảnh và hành vi chủ đề giao diện (Việc 25).
//!
//! - Đặt `MOC=<thư mục>` để so từng điểm ảnh (sai lệch 0) chủ đề `Theo hình nền` với ảnh mốc chụp trước khi sửa.
//! - Đặt `PILUNE_OUT=<thư mục>` để xuất bộ ảnh tất cả 16 chủ đề có sẵn, Kho chủ đề, chất liệu nền,
//!   bo góc, viền mảnh và các trạng thái trang Cài đặt → Giao diện để soi bằng mắt.

use std::path::Path;

use pilune::frames;
use pilune::view::{self, Cx};
use pilune_core::app::{App, Open};
use pilune_core::color::{BLACK, Color};
use pilune_core::data::{Bitmap, MonitorInfo, Rect};
use pilune_core::look::{
    CATALOG_PREFIX, Corners, CustomTheme, Material, PRESETS, WALLPAPER_ID, find_catalog,
};
use pilune_core::msg::{Action, Card, ControlPage, Menu, Msg, Page, Place};
use pilune_core::sample;
use pilune_core::settings::{Do, Slot, Tab};
use pilune_ui::node::{Fill, Key, Kind, Len, Node};
use pilune_ui::{Frame, Ink, Laid, RectF, layout, load, paint, sample_pic, save_png};

fn make_rich_sample(ink: &Ink) -> App {
    let pic = |name: &str| sample_pic(ink, name);
    let mut app = sample::app(&pic);
    app.waiting = false;
    let st = sample::start(&pic);
    let cc = sample::control(&pic, ControlPage::Main);
    app.start = st.start;
    app.control = cc.control;
    app
}

fn blit_over(dst: &mut Bitmap, src: &Bitmap, ox: i32, oy: i32) {
    let pw = dst.w as i32;
    let ph = dst.h as i32;
    for sy in 0..src.h {
        let dy = oy + sy as i32;
        if dy < 0 || dy >= ph {
            continue;
        }
        for sx in 0..src.w {
            let dx = ox + sx as i32;
            if dx < 0 || dx >= pw {
                continue;
            }
            let si = ((sy * src.w + sx) * 4) as usize;
            let di = ((dy as u32 * dst.w + dx as u32) * 4) as usize;
            let sa = src.px[si + 3] as u32;
            let inv = 255 - sa;
            for c in 0..3 {
                let v = src.px[si + c] as u32 + (dst.px[di + c] as u32 * inv + 127) / 255;
                dst.px[di + c] = v.min(255) as u8;
            }
            dst.px[di + 3] = 255;
        }
    }
}

fn paint_frame(ink: &Ink, f: &Frame<Action>, scale: f32) -> Bitmap {
    let mut node = f.content.clone();
    if node.fill.is_none() && !frames::is_clear(&f.fill) {
        node.fill = Some(f.fill.clone());
    }
    if node.radius == 0.0 {
        node.radius = f.radius[0].max(f.radius[2]);
    }
    let laid = layout(ink, &node, f.rect.w, f.rect.h);
    paint(ink, &node, &laid, scale)
}

fn render_parts(ink: &Ink, app: &mut App) -> (Bitmap, Bitmap, Bitmap, Bitmap, Bitmap, Bitmap, Bitmap) {
    render_over(ink, app, sample_pic(ink, "backdrop"))
}

fn render_over(ink: &Ink, app: &mut App, bg_pic: pilune_core::data::Pic) -> (Bitmap, Bitmap, Bitmap, Bitmap, Bitmap, Bitmap, Bitmap) {
    let sw = 1920.0_f32;
    let bg_node: Node<Action> = Node::new(Kind::Space).size(sw, 920.0).fill(Fill::Pic(bg_pic));
    let bg_laid = layout(ink, &bg_node, sw, 920.0);
    let mut sheet = paint(ink, &bg_node, &bg_laid, 1.0);

    // 1. Thanh + pill
    let mut bar_canvas = {
        let n: Node<Action> = Node::new(Kind::Space).size(sw, 56.0).bg(Color::rgb(0x16161a));
        let l = layout(ink, &n, sw, 56.0);
        paint(ink, &n, &l, 1.0)
    };
    app.open = None;
    {
        let cx = Cx::new(app, 0, ink);
        let (bar_frames, _) = frames::bar(&cx, sw);
        let pill_frames = frames::pill(&cx, sw);
        for f in bar_frames.iter().chain(&pill_frames) {
            let bmp = paint_frame(ink, f, 1.0);
            blit_over(&mut bar_canvas, &bmp, f.rect.x.round() as i32, f.rect.y.round() as i32);
            blit_over(&mut sheet, &bmp, f.rect.x.round() as i32, f.rect.y.round() as i32);
        }
    }

    // 2. Bảng chính (Home)
    app.open = Some(Open { monitor: 0, place: Place::Panel(Page::Home), held: true });
    let panel_frame = frames::pill(&Cx::new(app, 0, ink), sw).remove(0);
    let panel_bmp = paint_frame(ink, &panel_frame, 1.0);

    // 3. Start
    app.open = Some(Open { monitor: 0, place: Place::Start, held: true });
    let start_frame = frames::pill(&Cx::new(app, 0, ink), sw).remove(0);
    let start_bmp = paint_frame(ink, &start_frame, 1.0);

    app.open = None;
    let cx = Cx::new(app, 0, ink);

    // 4. Control Center
    let cc_frame = frames::pop(
        &cx,
        &Place::Card(Card::Control(ControlPage::Main)),
        sw,
        RectF { x: 1700.0, y: 10.0, w: 120.0, h: 34.0 },
    )
    .unwrap();
    let cc_bmp = paint_frame(ink, &cc_frame, 1.0);

    // 5. Một thẻ (Máy tính CPU)
    let card_frame = frames::pop(
        &cx,
        &Place::Card(Card::Machine(pilune_core::msg::Tab::Cpu)),
        sw,
        RectF { x: 400.0, y: 10.0, w: 90.0, h: 34.0 },
    )
    .unwrap();
    let card_bmp = paint_frame(ink, &card_frame, 1.0);

    // 6. Menu chuột phải (Menu::Pill)
    let menu_frame = frames::pop(
        &cx,
        &Place::Menu(Menu::Pill),
        sw,
        RectF { x: 900.0, y: 10.0, w: 160.0, h: 34.0 },
    )
    .unwrap();
    let menu_bmp = paint_frame(ink, &menu_frame, 1.0);

    // Đặt cả 5 thành phần gọn vào ảnh tổng hợp 1920x920 không chồng nhau.
    blit_over(&mut sheet, &panel_bmp, 14, 66);
    blit_over(&mut sheet, &start_bmp, 468, 66);
    blit_over(&mut sheet, &cc_bmp, 1130, 66);
    blit_over(&mut sheet, &card_bmp, 1526, 66);
    blit_over(&mut sheet, &menu_bmp, 1526, 66 + card_bmp.h as i32 + 16);

    (sheet, bar_canvas, panel_bmp, card_bmp, menu_bmp, start_bmp, cc_bmp)
}

fn save_out(name: &str, bmp: &Bitmap) {
    if let Ok(dir) = std::env::var("PILUNE_OUT") {
        let out = Path::new(&dir);
        std::fs::create_dir_all(out).unwrap();
        save_png(bmp, &out.join(format!("{name}.png"))).unwrap();
    }
}

fn walk<A>(n: &Node<A>, l: &Laid, f: &mut impl FnMut(&Node<A>, &Laid)) {
    f(n, l);
    if let Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) = &n.kind {
        k.iter().zip(&l.kids).for_each(|(c, l)| walk(c, l, f));
    }
}

fn check_layout(ink: &Ink, f: &Frame<Action>, name: &str) {
    let laid = layout(ink, &f.content, f.rect.w, f.rect.h);
    walk(&f.content, &laid, &mut |n, l| {
        assert!(
            l.rect.x + l.rect.w <= laid.rect.w + 0.5,
            "{name}: {:?} tràn ngang {:?}",
            n.label,
            l.rect
        );
        if !n.on.is_empty() && n.label.is_some() {
            assert!(
                l.rect.w >= 28.0 && l.rect.h >= 28.0,
                "{name}: vùng bấm {:?} nhỏ hơn 28 px ({:.1}x{:.1})",
                n.label,
                l.rect.w,
                l.rect.h
            );
        }
        if let Kind::Text(s, _) = &n.kind {
            assert!(!s.contains('—'), "{name}: không dùng gạch ngang dài trong chữ người dùng: {s}");
        }
    });
}

#[test]
fn transparent_bar_uses_the_wallpaper_even_with_fixed_brightness() {
    use pilune_core::color::{LIGHT_INK, WHITE};
    use pilune_core::data::Pic;
    let ink = Ink::new().unwrap();
    let mut app = make_rich_sample(&ink);
    use pilune_core::config::Edge;
    for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
        app.config.bar.position = edge;
        for opacity in [0, 15, 30] {
            app.config.bar.background_opacity = opacity;
            for (v, expected) in [(252, LIGHT_INK), (3, WHITE)] {
                app.themes[0].thumb = Some(Pic(std::sync::Arc::new(Bitmap { w: 1, h: 1, px: vec![v, v, v, 255] })));
                let (bars, _) = frames::bar(&Cx::new(&app, 0, &ink), 1920.);
                let mut count = 0;
                for f in bars {
                    let laid = layout(&ink, &f.content, f.rect.w, f.rect.h);
                    walk(&f.content, &laid, &mut |n, _| {
                        if matches!(n.kind, Kind::Text(..) | Kind::Icon(..)) && n.outline && n.color.or(f.content.color).unwrap_or(WHITE) == expected {
                            count += 1;
                        }
                    });
                }
                assert!(count > 0, "{edge:?}: {v} at {opacity}");
            }
        }
    }
}

#[test]
fn brightness_follows_windows_only_when_requested() {
    use pilune_core::look::Brightness::{Dark, Light, System};
    let ink = Ink::new().unwrap();
    let mut app = make_rich_sample(&ink);
    let original = app.themes[0].clone();
    app.set_windows_light(true);
    assert_eq!(app.themes[0], original);
    for (mode, light) in [(System, true), (Light, true), (Dark, false)] {
        app.on(100, Msg::Do(0, Action::Settings(Do::SetBrightness(mode))));
        assert_eq!(app.themes[0].surface.light, light);
        app.set_windows_light(false);
        assert_eq!(app.themes[0].surface.light, mode == Light);
        if mode != System && std::env::var_os("PILUNE_OUT").is_some() {
            for mat in [Material::Wallpaper, Material::Solid, Material::FrostedGlass, Material::LiquidGlass] {
                app.on(110, Msg::Do(0, Action::Settings(Do::SetMaterial(mat))));
                if let Ok(dir) = std::env::var("PILUNE_GROUNDS") {
                    use pilune_core::config::Edge;
                    for name in ["bright", "dark", "document"] {
                        let pic = load(&Path::new(&dir).join(format!("{name}.png")), (1920, 920)).unwrap();
                        app.themes[0].thumb = Some(pic.0.shrunk(320));
                        for edge in [Edge::Left, Edge::Right] {
                            app.config.bar.position = edge;
                            let cx = Cx::new(&app, 0, &ink);
                            let h = cx.screen_h() as u32;
                            let mut side = Bitmap { w: 112, h, px: [130, 133, 140, 255].repeat(112 * h as usize) };
                            let x = if edge == Edge::Left { 0 } else { 112 - pic.0.w as i32 };
                            blit_over(&mut side, &pic.0, x, 0);
                            for f in frames::bar(&cx, cx.screen_w()).0 {
                                let dx = if edge == Edge::Left { 0. } else { cx.screen_w() - 112. };
                                blit_over(&mut side, &paint_frame(&ink, &f, 1.), (f.rect.x - dx) as i32, f.rect.y as i32);
                            }
                            save_out(&format!("side-{edge:?}-{mode:?}-{mat:?}-{name}"), &side);
                        }
                        app.config.bar.position = Edge::Top;
                        save_out(&format!("sheet-{mode:?}-{mat:?}-{name}"), &render_over(&ink, &mut app, pic).0);
                    }
                } else {
                    save_out(&format!("sheet-{mode:?}-{mat:?}"), &render_parts(&ink, &mut app).0);
                }
            }
            app.on(120, Msg::Do(0, Action::Settings(Do::Open(Tab::Look))));
            app.on(121, Msg::Do(0, Action::Settings(Do::Advanced)));
            let f = frames::settings(&Cx::new(&app, 0, &ink), app.settings.as_ref().unwrap());
            save_out(&format!("look-{mode:?}"), &paint_frame(&ink, &f, 1.0));
            app.settings = None;
            let mut switch = sample::switch(&|name| sample_pic(&ink, name));
            switch.on(100, Msg::Do(0, Action::Settings(Do::SetBrightness(mode))));
            let f = frames::switch(&Cx::new(&switch, 0, &ink), 1920.);
            save_out(&format!("switch-{mode:?}"), &paint_frame(&ink, &f, 1.0));
            let cx = Cx::new(&app, 0, &ink);
            let f = frames::taskmgr(&cx, &pilune_core::taskmgr::TaskMgrState::default());
            save_out(&format!("tasks-{mode:?}"), &paint_frame(&ink, &f, 1.0));
            let anchor = RectF { x: 320., y: 0., w: 48., h: 32. };
            if let Some(f) = frames::pop(&cx, &Place::Card(Card::Windows("ytm".into())), 1920., anchor) {
                save_out(&format!("preview-{mode:?}"), &paint_frame(&ink, &f, 1.0));
            }
            app.config.pill.shape = pilune_core::config::Shape::Notch;
            app.pill = pilune_core::app::Pill::Notice(app.notices[0].clone());
            app.open = None;
            let f = frames::pill(&Cx::new(&app, 0, &ink), 1920.).remove(0);
            save_out(&format!("notice-{mode:?}"), &paint_frame(&ink, &f, 1.0));
            app.config.pill.shape = pilune_core::config::Shape::Floating;
            app.pill = pilune_core::app::Pill::Date;
            if mode == Light {
                app.on(125, Msg::Do(0, Action::Settings(Do::SetMaterial(Material::Wallpaper))));
            }
        }
    }
}

/// Captures only the test-owned offscreen HWND. Never sample the monitor.
#[test]
#[ignore]
fn glass_compositor_probe() {
    use pilune_ui::{Ui, Win};
    use windows::Win32::{Foundation::FILETIME, System::Threading::{GetCurrentProcess, GetProcessTimes}};
    fn cpu() -> u64 {
        let (mut a, mut b, mut k, mut u) = Default::default();
        // SAFETY: The four writable FILETIMEs outlive the query.
        unsafe { GetProcessTimes(GetCurrentProcess(), &mut a, &mut b, &mut k, &mut u).unwrap(); }
        let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
        ticks(k) + ticks(u)
    }
    let ui = Ui::new().unwrap();
    ui.reduced_motion(true);
    let mut app = make_rich_sample(ui.ink());
    let win = Win::<Action>::new(&ui, false, |_| {}).unwrap();
    win.origin(-26000, -26000, 1.);
    for mat in [Material::FrostedGlass, Material::LiquidGlass] {
        ui.set_liquid(mat == Material::LiquidGlass);
        app.on(100, Msg::Do(0, Action::Settings(Do::SetMaterial(mat))));
        app.open = Some(Open { monitor: 0, place: Place::Start, held: true });
        let frames = frames::pill(&Cx::new(&app, 0, ui.ink()), 1920.);
        win.set(frames);
        assert!(!ui.glass_failed());
        let mut rect = windows::Win32::Foundation::RECT::default();
        // SAFETY: Read the coordinates of our test window before showing it.
        unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(win.hwnd(), &mut rect).unwrap(); }
        assert!(rect.right < -20000 && rect.bottom < -20000);
        win.visible(true);
        // SAFETY: Flush compositor updates before requesting a single frame.
        unsafe { windows::Win32::Graphics::Dwm::DwmFlush().unwrap(); }
        match pilune_platform::snap::capture_window_wgc(win.hwnd()) {
            Ok(bmp) => save_out(&format!("compositor-{mat:?}"), &bmp),
            Err(e) => eprintln!("offscreen capture unavailable: {e:?}"),
        }
        std::thread::sleep(std::time::Duration::from_millis(600));
        let start = cpu();
        std::thread::sleep(std::time::Duration::from_secs(2));
        let elapsed = cpu() - start;
        let (private, _) = pilune_platform::snap::process_memory_bytes();
        eprintln!("{mat:?}: private={private} idle_cpu_100ns={elapsed}");
        win.visible(false);
    }
}

#[test]
fn wallpaper_theme_matches_reference_pixels() {
    let ink = Ink::new().unwrap();
    let mut app = make_rich_sample(&ink);
    let (sheet, bar, panel, card, menu, start, cc) = render_parts(&ink, &mut app);
    assert_eq!((sheet.w, sheet.h), (1920, 920));
    save_out("theme-wallpaper", &sheet);

    if let Ok(dir) = std::env::var("MOC") {
        let moc_dir = Path::new(&dir);
        for (name, got) in [
            ("from-wallpaper", &sheet),
            ("bar", &bar),
            ("panel", &panel),
            ("card", &card),
            ("menu", &menu),
            ("start", &start),
            ("control", &cc),
        ] {
            let path = moc_dir.join(format!("{name}.png"));
            if path.exists() {
                let want = load(&path, (4096, 4096)).expect("đọc được ảnh mốc PNG");
                assert_eq!((got.w, got.h), (want.0.w, want.0.h), "ảnh mốc {name} sai kích thước");
                let diffs = got
                    .px
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(want.0.px.as_chunks::<4>().0.iter())
                    .filter(|(a, b)| a != b)
                    .count();
                assert_eq!(diffs, 0, "chủ đề Theo hình nền lệch {diffs} điểm ảnh so với mốc {name}");
            }
        }
    }
}

#[test]
fn all_16_themes_and_materials_render_and_differ() {
    let ink = Ink::new().unwrap();
    let mut base_app = make_rich_sample(&ink);
    let (base_sheet, ..) = render_parts(&ink, &mut base_app);

    for p in &PRESETS {
        if p.id == WALLPAPER_ID {
            continue;
        }
        let mut app = make_rich_sample(&ink);
        app.on(100, Msg::Do(0, Action::Settings(Do::PickTheme(p.id.into()))));
        let (sheet, _, _, _, menu, _, _) = render_parts(&ink, &mut app);
        assert_ne!(sheet.px, base_sheet.px, "chủ đề {} phải đổi hình rõ rệt", p.id);
        // Menu không còn giữ màu cứng cũ #26262a.
        assert_ne!(
            app.themes[0].surface.menu,
            Color::rgb(0x26262a),
            "chủ đề {} không được giữ màu menu cũ",
            p.id
        );
        let _ = menu;
        save_out(&format!("theme-{}", p.id), &sheet);
    }

    // Chủ đề từ Kho chủ đề (Catppuccin) + chất liệu Màu đơn, Kính mờ, Hình nền đậm, Bo góc & Viền mảnh.
    if let Some(cat) = find_catalog("catppuccin-mocha").or_else(|| pilune_core::look::load_catalog().into_iter().find(|e| e.name.contains("Catppuccin"))) {
        let mut app = make_rich_sample(&ink);
        app.on(100, Msg::Do(0, Action::Settings(Do::PickTheme(format!("{CATALOG_PREFIX}{}", cat.id)))));
        let (sheet, ..) = render_parts(&ink, &mut app);
        save_out("theme-catalog-catppuccin", &sheet);
    }

    // Chất liệu: Theo hình nền đậm màu + Kính mờ + Bo góc vuông vắn + Viền mảnh.
    let mut app_alt = make_rich_sample(&ink);
    app_alt.on(100, Msg::Do(0, Action::Settings(Do::PickTheme("deep-tide".into()))));
    app_alt.on(110, Msg::Do(0, Action::Settings(Do::SetCorners(Corners::Square))));
    app_alt.on(120, Msg::Do(0, Action::Settings(Do::SetThinBorder(true))));
    let (sheet_sq, ..) = render_parts(&ink, &mut app_alt);
    save_out("variant-square-border", &sheet_sq);

    let mut app_glass = make_rich_sample(&ink);
    app_glass.on(100, Msg::Do(0, Action::Settings(Do::PickTheme("vampire".into()))));
    app_glass.on(110, Msg::Do(0, Action::Settings(Do::SetMaterial(Material::FrostedGlass))));
    app_glass.on(120, Msg::Do(0, Action::Settings(Do::SetCorners(Corners::Round))));
    let (sheet_gl, ..) = render_parts(&ink, &mut app_glass);
    save_out("variant-clear-glass", &sheet_gl);
}

#[test]
fn appearance_and_catalog_pages_fit_and_are_complete() {
    let ink = Ink::new().unwrap();
    let mut app = make_rich_sample(&ink);
    app.on(100, Msg::Do(0, Action::Settings(Do::Open(Tab::Look))));
    app.on(100, Msg::Do(0, Action::Settings(Do::Advanced)));
    app.on(110, Msg::Do(0, Action::Settings(Do::PickTheme("deep-tide".into()))));
    // Mở dropdown chất liệu nền để chụp đủ danh sách 4 lựa chọn.
    app.on(120, Msg::Do(0, Action::Settings(Do::ToggleMaterialMenu)));

    let s1 = app.settings.clone().unwrap();
    let f1 = frames::settings(&Cx::new(&app, 0, &ink), &s1);
    check_layout(&ink, &f1, "settings-theme");
    save_out("settings-theme", &paint_frame(&ink, &f1, 1.0));

    // Chụp riêng trang Giao diện đang mở dropdown Chất liệu nền (4 mục, chưa hiện Kính lỏng).
    let mut drop_page = None;
    let laid1 = layout(&ink, &f1.content, f1.rect.w, f1.rect.h);
    walk(&f1.content, &laid1, &mut |n, _| {
        if n.key.is_some_and(|k| k == Key::at("settings-page", "Look")) {
            drop_page = Some(n.clone().h(Len::Px(1200.0)));
        }
    });
    let dp = drop_page.expect("trang Giao diện dropdown").fill(f1.fill.clone());
    let ldp = layout(&ink, &dp, 684.0, 1200.0);
    save_out("settings-material-dropdown", &paint(&ink, &dp, &ldp, 1.0));

    // Chụp toàn bộ trang Giao diện ở chiều cao đủ dài để thấy Chỉnh thêm (có cảnh báo làm tối),
    // Kính mờ (3 thanh kéo), Chủ đề của tôi (2 chủ đề + xác nhận xoá 2 lần) và Chia sẻ (dán mã sai).
    app.on(130, Msg::Do(0, Action::Settings(Do::SetMaterial(Material::FrostedGlass))));
    app.on(140, Msg::Do(0, Action::Settings(Do::Put("appearance".into(), "background_top".into(), pilune_core::config::Value::Text("#f0f0f0".into())))));
    app.custom_themes = vec![
        CustomTheme {
            id: "blue-night".into(),
            name: "Đêm xanh của tôi".into(),
            top: Some(Color::rgb(0x152633)),
            deep: Some(Color::rgb(0x0e1a24)),
            accent: Some(Color::rgb(0x3dd6c6)),
            corners: Corners::Medium,
            thin_border: true,
        },
        CustomTheme {
            id: "ca-phe".into(),
            name: "Cà phê tối".into(),
            top: Some(Color::rgb(0x2b2521)),
            deep: Some(Color::rgb(0x211c19)),
            accent: Some(Color::rgb(0xe08a5a)),
            corners: Corners::Round,
            thin_border: false,
        },
    ];
    app.on(150, Msg::Do(0, Action::Settings(Do::DeleteTheme("ca-phe".into()))));
    app.on(160, Msg::Do(0, Action::Settings(Do::ApplyShareCode("pilune-2:badcode".into()))));
    let s2 = app.settings.clone().unwrap();
    let f2 = frames::settings(&Cx::new(&app, 0, &ink), &s2);
    check_layout(&ink, &f2, "settings-adjustments");

    // Vẽ toàn bộ ruột trang Giao diện để soi Chỉnh thêm, Kính mờ, Chủ đề của tôi và Dán mã sai.
    let mut full_page = None;
    let laid2 = layout(&ink, &f2.content, f2.rect.w, f2.rect.h);
    walk(&f2.content, &laid2, &mut |n, _| {
        if n.key.is_some_and(|k| k == Key::at("settings-page", "Look")) {
            full_page = Some(n.clone().h(Len::Px(1950.0)));
        }
    });
    let page = full_page.expect("trang Giao diện").fill(f2.fill.clone());
    let lp = layout(&ink, &page, 684.0, 1950.0);
    save_out("settings-full", &paint(&ink, &page, &lp, 1.0));

    // Kiểm tra Kho chủ đề: mở nạp RAM, lọc nhanh, cuộn ảo, đóng trả RAM.
    app.on(170, Msg::Do(0, Action::Settings(Do::CatalogOpen(true))));
    assert!(app.settings.as_ref().unwrap().catalog.is_some());
    app.on(180, Msg::Do(0, Action::Settings(Do::CatalogQuery("Catppuccin".into()))));
    let s_cat = app.settings.clone().unwrap();
    let f_cat = frames::settings(&Cx::new(&app, 0, &ink), &s_cat);
    check_layout(&ink, &f_cat, "settings-store-theme");
    save_out("settings-store-theme", &paint_frame(&ink, &f_cat, 1.0));

    // Đóng kho -> trả RAM.
    app.on(190, Msg::Do(0, Action::Settings(Do::CatalogOpen(false))));
    assert!(app.settings.as_ref().unwrap().catalog.is_none());

    // Hai màn hình có hình nền khác nhau -> hai theme khác nhau ở Theo hình nền, giống nhau ở Màu đơn.
    let mut dual = make_rich_sample(&ink);
    dual.monitors.push(MonitorInfo { rect: Rect { x: 1920, y: 0, w: 1920, h: 1080 }, scale: 1.0, hz: 60 });
    dual.themes = vec![
        pilune_core::color::theme(&Bitmap { w: 4, h: 4, px: [210, 80, 20, 255].repeat(16) }, None),
        pilune_core::color::theme(&Bitmap { w: 4, h: 4, px: [20, 110, 210, 255].repeat(16) }, None),
    ];
    assert_ne!(dual.themes[0].top, dual.themes[1].top);
    dual.on(200, Msg::Do(0, Action::Settings(Do::PickTheme("deep-tide".into()))));
    dual.on(210, Msg::Do(0, Action::Settings(Do::SetMaterial(Material::Solid))));
    assert_eq!(dual.themes[0].top, dual.themes[1].top);
    let _ = (BLACK, Slot::ThemeSaveName, view::PANEL_W);
}
