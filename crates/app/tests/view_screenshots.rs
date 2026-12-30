//! Kiểm tra giao diện chụp màn hình trên hình giả (không chụp màn hình thật của chủ dự án)
//! và đo giải phóng bộ nhớ trước, trong và 5 giây sau khi đóng lớp phủ chụp.
//!
//! Đặt biến môi trường `PILUNE_OUT` là một thư mục để xuất PNG soi bằng mắt.

use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

static SERIAL: Mutex<()> = Mutex::new(());

use pilune::snap::SnapOverlay;
use pilune::view::snap::{
    ScrollCmd, ScrollNote, ToolbarCmd, compose_editing, compose_selection, place_mode_switch, render_export, scroll_panel, toolbar,
};
use pilune::view::{self, Cx};
use pilune_core::app::Pill;
use pilune_core::color::Color;
use pilune_core::data::{Bitmap, MonitorInfo, Rect};
use pilune_core::msg::{Action, Card};
use pilune_core::sample;
use pilune_core::snap::{
    Annotation, Editor, HistoryItem, MonitorShot, PALETTE, SelectionState, StrokeSize, ToolKind, crop_virtual,
};
use pilune_core::widget::intern;
use pilune_ui::{Ink, layout, paint, sample_pic, save_png};

fn fill_rect(bmp: &mut Bitmap, x: i32, y: i32, w: i32, h: i32, bgra: [u8; 4]) {
    let x0 = x.max(0);
    let y0 = y.max(0);
    let x1 = (x + w).min(bmp.w as i32);
    let y1 = (y + h).min(bmp.h as i32);
    for py in y0..y1 {
        let row = (py as usize) * (bmp.w as usize) * 4;
        for px in x0..x1 {
            let i = row + (px as usize) * 4;
            bmp.px[i..i + 4].copy_from_slice(&bgra);
        }
    }
}

/// Dựng một màn hình giả 1280×720 kiểu cửa sổ lập trình tối màu có biểu đồ và vùng caro giả làm dữ liệu nhạy cảm.
fn synthetic_desktop(w: u32, h: u32) -> Bitmap {
    let mut px = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            let b = (38 + (x * 28 / w)) as u8;
            let g = (28 + (y * 22 / h)) as u8;
            let r = (24 + (x * 16 / w)) as u8;
            px[i..i + 4].copy_from_slice(&[b, g, r, 255]);
        }
    }
    let mut bmp = Bitmap { w, h, px };

    // Cửa sổ trình soạn thảo giả ở giữa màn hình.
    fill_rect(&mut bmp, 160, 80, 960, 560, [34, 30, 28, 255]);
    fill_rect(&mut bmp, 160, 80, 960, 38, [46, 40, 38, 255]);
    // Cột cây thư mục bên trái.
    fill_rect(&mut bmp, 160, 118, 200, 522, [28, 25, 24, 255]);
    for row in 0..9 {
        let len = 80 + ((row * 37) % 85);
        fill_rect(&mut bmp, 182, 144 + row * 28, len, 10, [110, 95, 85, 255]);
    }
    // Các dòng code giả nhiều màu.
    let code_colors = [
        [240, 180, 130, 255],
        [150, 220, 160, 255],
        [140, 190, 250, 255],
        [190, 190, 200, 255],
    ];
    for row in 0..12 {
        let indent = if row % 3 == 0 { 0 } else { 24 };
        let len = 140 + ((row * 53) % 260);
        let col = code_colors[(row as usize) % code_colors.len()];
        fill_rect(&mut bmp, 396 + indent, 150 + row * 26, len, 10, col);
    }
    // Khối caro nhiều tông màu tượng trưng cho mã bí mật sẽ bị làm mờ ô vuông.
    for y in 260..356 {
        for x in 420..612 {
            let i = ((y as usize) * (w as usize) + (x as usize)) * 4;
            let band = ((x - 420) / 32 + (y - 260) / 32) % 3;
            let base = match band {
                0 => [40, 40, 230, 255],
                1 => [225, 160, 40, 255],
                _ => [60, 200, 110, 255],
            };
            let c = if ((x / 4) + (y / 4)) % 2 == 0 { base } else { [245, 245, 245, 255] };
            bmp.px[i..i + 4].copy_from_slice(&c);
        }
    }
    // Khối biểu đồ cột giả bên phải.
    fill_rect(&mut bmp, 820, 150, 260, 220, [42, 38, 36, 255]);
    for (idx, bar_h) in [60, 110, 85, 145, 125, 165, 95].into_iter().enumerate() {
        let bx = 842 + (idx as i32) * 32;
        fill_rect(&mut bmp, bx, 345 - bar_h, 20, bar_h, [255, 180, 138, 255]);
    }
    bmp
}

fn maybe_save(name: &str, bmp: &Bitmap) {
    if let Ok(dir) = std::env::var("PILUNE_OUT") {
        let out = Path::new(&dir).join(format!("{name}.png"));
        save_png(bmp, &out).unwrap();
    }
}

#[test]
fn the_switch_under_the_hint_picks_normal_or_scrolling_capture() {
    let _guard = SERIAL.lock().unwrap();
    let ink = Ink::new().unwrap();
    let accent = Color::rgb(0x8ab4ff);
    let view = Rect { x: -1280, y: 0, w: 1280, h: 720 };
    let mon = MonitorInfo { rect: view, scale: 1.0, hz: 60 };
    let shots = vec![MonitorShot { info: mon.clone(), bitmap: synthetic_desktop(1280, 720) }];
    let mut sel = SelectionState::new(vec![mon], vec![]);
    sel.pointer_move(-900, 400);
    for scroll in [false, true] {
        let mut bmp = compose_selection(&shots, &sel, &ink, accent, view, 1.0);
        let hit = place_mode_switch(&mut bmp, &ink, accent, None, scroll, view, 1.0);
        maybe_save(if scroll { "snap-mode-scroll" } else { "snap-mode-normal" }, &bmp);
        let (r, y) = (hit.rect, hit.rect.y + hit.rect.h / 2);
        assert_eq!(hit.hit_at(r.x + 30, y), Some(ToolbarCmd::Mode(false)));
        assert_eq!(hit.hit_at(r.x + r.w - 70, y), Some(ToolbarCmd::Mode(true)));
        assert_eq!(hit.hit_at(r.x + r.w / 2, r.y + r.h + 20), None);
    }
}

#[test]
fn renders_selection_toolbar_and_all_seven_annotations_on_synthetic_scene() {
    let _guard = SERIAL.lock().unwrap();
    let ink = Ink::new().unwrap();
    let accent = Color::rgb(0x8ab4ff);
    let view = Rect { x: 0, y: 0, w: 1280, h: 720 };
    let mon = MonitorInfo { rect: view, scale: 1.0, hz: 60 };
    let shots = vec![MonitorShot { info: mon.clone(), bitmap: synthetic_desktop(1280, 720) }];

    // 1. Ảnh lúc đang chọn vùng (có lớp tối, vùng sáng, nhãn kích thước và kính lúp từ picker.rs).
    let mut sel = SelectionState::new(vec![mon.clone()], vec![]);
    sel.pointer_down(220, 120);
    sel.pointer_move(860, 355);
    let selecting_bmp = compose_selection(&shots, &sel, &ink, accent, view, 1.0);
    assert_eq!((selecting_bmp.w, selecting_bmp.h), (1280, 720));
    maybe_save("screenshot-pick-region", &selecting_bmp);

    // 2. Chốt vùng chọn rộng 680×380, vẽ đủ cả 7 loại chú thích.
    sel.pointer_move(900, 500);
    assert!(sel.pointer_up(900, 500));
    let region = sel.region.unwrap();
    assert_eq!(region, Rect { x: 220, y: 120, w: 680, h: 380 });
    let cropped = crop_virtual(&shots, region);

    let mut editor = Editor {
        tool: ToolKind::Arrow,
        color_idx: 0,
        stroke: StrokeSize::Medium,
        ..Editor::default()
    };
    editor.items = vec![
        // Làm mờ ô vuông đè kín vùng caro (420..612, 260..356 trong toạ độ màn => 200..392, 140..236 trong vùng cắt).
        Annotation::Mosaic { x: 196.0, y: 136.0, w: 200.0, h: 104.0, block: 16 },
        // Bút dạ vàng nổi bật dòng code.
        Annotation::Highlighter { points: vec![(176.0, 52.0), (420.0, 52.0)], color: PALETTE[1], width: 22.0 },
        // Khung xanh lá quanh khu vực chú ý.
        Annotation::Rect { x: 168.0, y: 24.0, w: 280.0, h: 86.0, color: PALETTE[2], width: 4.5 },
        // Mũi tên đỏ chỉ từ phải sang trái vào khung.
        Annotation::Arrow { from: (540.0, 66.0), to: (456.0, 66.0), color: PALETTE[0], width: 4.5 },
        // Nét bút tự do xanh dương.
        Annotation::Pen {
            points: vec![(40.0, 290.0), (95.0, 325.0), (160.0, 298.0), (220.0, 332.0)],
            color: PALETTE[3],
            width: 4.5,
        },
        // Ba số thứ tự tự tăng 1, 2, 3.
        Annotation::Number { x: 152.0, y: 40.0, n: 1, color: PALETTE[0], radius: 16.0 },
        Annotation::Number { x: 184.0, y: 156.0, n: 2, color: PALETTE[0], radius: 16.0 },
        Annotation::Number { x: 590.0, y: 240.0, n: 3, color: PALETTE[3], radius: 16.0 },
        // Chữ tiếng Việt có dấu dựng bằng DirectWrite.
        Annotation::Text {
            x: 260.0,
            y: 332.0,
            content: "Đã làm mờ mã bí mật".into(),
            color: PALETTE[4],
            size: 22.0,
        },
    ];

    let exported = render_export(&cropped, &editor, &ink);
    assert_eq!((exported.w, exported.h), (680, 380));
    maybe_save("screenshot-drawn", &exported);

    // Xác minh vùng làm mờ không còn màu caro gốc [40,40,230] hay [245,245,245].
    for y in 148..220 {
        for x in 208..380 {
            let i = ((y as usize) * (exported.w as usize) + (x as usize)) * 4;
            let px = &exported.px[i..i + 4];
            assert_ne!(px, &[40, 40, 230, 255], "còn sót pixel gốc tại ({x},{y})");
            assert_ne!(px, &[245, 245, 245, 255], "còn sót pixel gốc tại ({x},{y})");
        }
    }

    // 3. Ảnh thanh công cụ ngay dưới vùng chọn + kiểm tra hit-test từng nút trên thanh.
    let (editing_bmp, tb_hit) = compose_editing(
        &shots,
        region,
        &exported,
        &editor,
        Some(ToolbarCmd::Save),
        &ink,
        accent,
        view,
        1.0,
        true,
        true,
    );
    let hit = tb_hit.expect("phải dựng được thanh công cụ ngay dưới vùng chọn");
    assert!(hit.rect.y >= region.y + region.h, "thanh công cụ phải nằm ngay dưới vùng chọn");
    assert!(hit.rect.x >= 0 && hit.rect.x + hit.rect.w <= view.w);
    assert!(hit.rect.y + hit.rect.h <= view.h);
    // Kiểm tra cây nút của thanh công cụ đạt kích thước vùng bấm chuẩn.
    let tb_node = toolbar(&editor, accent, None, true);
    let tb_laid = layout(&ink, &tb_node, 1200.0, 200.0);
    assert!(tb_laid.rect.w > 400.0 && tb_laid.rect.h >= 60.0);
    maybe_save("screenshot-toolbar", &editing_bmp);
    let find = |hit: &pilune::view::snap::ToolbarHit, cmd| {
        (hit.rect.y..hit.rect.y + hit.rect.h)
            .step_by(6)
            .any(|y| (hit.rect.x..hit.rect.x + hit.rect.w).step_by(6).any(|x| hit.hit_at(x, y) == Some(cmd)))
    };
    assert!(find(&hit, ToolbarCmd::Scroll), "chụp màn hình thật phải có nút chụp cuộn");
    let (_, old) = compose_editing(&shots, region, &exported, &editor, None, &ink, accent, view, 1.0, true, false);
    assert!(!find(&old.unwrap(), ToolbarCmd::Scroll), "mở lại ảnh cũ thì không cuộn được");

    // 4. Thẻ tiện ích Ảnh chụp (với lịch sử giả) và pill "Đã chép ảnh".
    let mut app = sample::app(&|name| sample_pic(&ink, name));
    let thumb_pic = exported.shrunk(48);
    app.snap_history = vec![
        HistoryItem {
            path: r"C:\tmp\1.png".into(),
            name: "1.png".into(),
            w: 680,
            h: 380,
            at: app.unix() - 45,
            thumb: Some(thumb_pic.clone()),
        },
        HistoryItem {
            path: r"C:\tmp\2.png".into(),
            name: "2.png".into(),
            w: 1920,
            h: 1080,
            at: app.unix() - 600,
            thumb: Some(thumb_pic),
        },
    ];
    app.pill = Pill::SnapCopied(r"C:\tmp\1.png".into());
    let cx = Cx::new(&app, 0, &ink);
    let card_node = view::card(&cx, &Card::Widget(intern("screenshot")));
    let card_laid = layout(&ink, &card_node, 1200.0, 3000.0);
    assert_eq!(card_laid.rect.w, 380.0);
    maybe_save("screenshot-card-history", &paint(&ink, &card_node, &card_laid, 1.0));

    let pill_node: pilune_ui::node::Node<Action> = view::pill(&cx);
    let pill_laid = layout(&ink, &pill_node, 800.0, 100.0);
    maybe_save("screenshot-pill-copied", &paint(&ink, &pill_node, &pill_laid, 1.0));

    // 5. Trang Cài đặt Start và phím chứa nhóm Chụp màn hình.
    let s = pilune_core::settings::Settings { tab: pilune_core::settings::Tab::Start, advanced: true, ..Default::default() };
    let sf = pilune::frames::settings(&cx, &s);
    let sn = sf.content.fill(sf.fill);
    let sl = layout(&ink, &sn, 1200.0, 1200.0);
    maybe_save("screenshot-settings", &paint(&ink, &sn, &sl, 1.0));
}

#[test]
fn releases_screen_memory_immediately_and_stays_low_after_five_seconds() {
    let _guard = SERIAL.lock().unwrap();
    let ink = Ink::new().unwrap();
    let accent = Color::rgb(0x8ab4ff);

    let (priv_before, ws_before) = pilune_platform::snap::process_memory_bytes();

    // Hai màn hình giả độ phân giải lớn (2560×1440 + 1920×1080 ≈ 23 MB pixel BGRA), không chụp màn hình thật.
    let m1 = MonitorInfo { rect: Rect { x: 0, y: 0, w: 2560, h: 1440 }, scale: 1.5, hz: 60 };
    let m2 = MonitorInfo { rect: Rect { x: -1920, y: 0, w: 1920, h: 1080 }, scale: 1.0, hz: 60 };
    let make_shot = |info: MonitorInfo, v: u8| {
        let len = (info.rect.w as usize) * (info.rect.h as usize) * 4;
        MonitorShot { info: info.clone(), bitmap: Bitmap { w: info.rect.w as u32, h: info.rect.h as u32, px: vec![v; len] } }
    };
    let shots = vec![make_shot(m1, 0x33), make_shot(m2, 0x55)];

    let overlay = SnapOverlay::start_hidden(shots, vec![], ink, accent, |_| {})
        .expect("tạo lớp phủ chụp giả phải đạt");
    let (priv_during, ws_during) = pilune_platform::snap::process_memory_bytes();

    // Đóng lớp phủ -> trả toàn bộ ảnh màn hình ngay.
    drop(overlay);
    let (priv_immediate, ws_immediate) = pilune_platform::snap::process_memory_bytes();

    std::thread::sleep(Duration::from_secs(5));
    let (priv_after_5s, ws_after_5s) = pilune_platform::snap::process_memory_bytes();

    let mb = |b: u64| b as f64 / (1024.0 * 1024.0);
    println!(
        "RAM private (MB): truoc={:.2}, trong={:.2}, ngay_sau={:.2}, sau_5s={:.2}",
        mb(priv_before),
        mb(priv_during),
        mb(priv_immediate),
        mb(priv_after_5s)
    );
    println!(
        "RAM working_set (MB): truoc={:.2}, trong={:.2}, ngay_sau={:.2}, sau_5s={:.2}",
        mb(ws_before),
        mb(ws_during),
        mb(ws_immediate),
        mb(ws_after_5s)
    );

    // Trong lúc mở phải đang giữ ít nhất ~20 MB ảnh màn hình.
    assert!(
        priv_during >= priv_before.saturating_add(18 * 1024 * 1024),
        "bộ nhớ lúc chụp phải tăng tương ứng hai màn hình (~23 MB)"
    );
    // Sau khi đóng và 5 giây sau, phần bộ nhớ ảnh màn hình phải đã trả về gần mức trước khi chụp.
    assert!(
        priv_after_5s <= priv_before.saturating_add(6 * 1024 * 1024),
        "sau 5 giây phải trả hết ảnh màn hình: truoc={:.2} MB, sau_5s={:.2} MB",
        mb(priv_before),
        mb(priv_after_5s)
    );
}

#[test]
fn scroll_panel_keeps_its_size_and_every_button_answers() {
    let ink = Ink::new().unwrap();
    let accent = Color::rgb(0x8ab4ff);
    for scale in [1.0, 1.5] {
        let (first, _) = scroll_panel(&(0, 0), ScrollNote::Going, None, None, &ink, accent, scale);
        let info = MonitorInfo { rect: Rect { x: 0, y: 0, w: 1280, h: 720 }, scale: 1.0, hz: 60 };
        let shots = [MonitorShot { info, bitmap: synthetic_desktop(1280, 720) }];
        let part = Rect { x: 380, y: 120, w: (276.0 * scale) as i32, h: (150.0 * scale) as i32 };
        let preview = crop_virtual(&shots, part);
        let (last, hit) =
            scroll_panel(&(1900, 31_000), ScrollNote::Lost, Some(&preview), Some(ScrollCmd::Save), &ink, accent, scale);
        assert_eq!((first.w, first.h), (last.w, last.h), "cửa sổ bảng không đổi cỡ nên ảnh cũng không được đổi");
        for cmd in [ScrollCmd::Copy, ScrollCmd::Save, ScrollCmd::Cancel] {
            let found = (0..last.h as i32).step_by(6).any(|y| (0..last.w as i32).step_by(6).any(|x| hit.hit_at(x, y) == Some(cmd)));
            assert!(found, "{cmd:?} ở tỉ lệ {scale}");
        }
        maybe_save(&format!("screenshot-scroll-{scale}"), &last);
    }
}
