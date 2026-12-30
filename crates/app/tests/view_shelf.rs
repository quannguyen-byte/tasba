//! Ảnh và kiểm tra bố cục cho Việc 6: Kệ file, pill kéo thả file, lời bài hát và tai nghe Bluetooth.
//!
//! Đặt biến môi trường `PILUNE_OUT` là một thư mục thì ảnh PNG được ghi vào đó để soi bằng mắt.

use pilune::view::{self, Cluster, Cx};
use pilune_core::app::{App, Pill};
use pilune_core::config::Shape;
use pilune_core::data::{DeviceKind, Headset, Media, ShelfItem};
use pilune_core::lyrics::{parse_lrc, track_key};
use pilune_core::msg::{Action, Event, Msg, Page};
use pilune_core::sample;
use pilune_ui::node::{Kind, Len, Motion, Node, TextStyle};
use pilune_ui::{Ink, Laid, layout, paint, sample_pic, save_png};

fn walk(n: &Node<Action>, l: &Laid, f: &mut impl FnMut(&Node<Action>, &Laid)) {
    f(n, l);
    if let Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) = &n.kind {
        k.iter().zip(&l.kids).for_each(|(c, l)| walk(c, l, f));
    }
}

fn collect_text(n: &Node<Action>) -> String {
    let mut out = String::new();
    fn rec(n: &Node<Action>, out: &mut String) {
        match &n.kind {
            Kind::Text(s, _) => {
                if !out.is_empty() {
                    out.push(' ');
                }
                out.push_str(s);
            }
            Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) => {
                for c in k {
                    rec(c, out);
                }
            }
            _ => {}
        }
    }
    rec(n, &mut out);
    out
}

fn temp() -> std::path::PathBuf {
    pilune_platform::shelf::long_path(std::env::temp_dir().to_str().unwrap()).into()
}

fn look(name: &str, ink: &Ink, n: &Node<Action>, max_w: f32, max_h: f32) -> Laid {
    let laid = layout(ink, n, max_w, max_h);
    if let Ok(dir) = std::env::var("PILUNE_OUT") {
        let dir = std::path::Path::new(&dir);
        let _ = std::fs::create_dir_all(dir);
        let bmp = paint(ink, n, &laid, 1.0);
        save_png(&bmp, &dir.join(format!("{name}.png"))).unwrap();
    }
    walk(n, &laid, &mut |node, l| {
        assert!(
            l.rect.x + l.rect.w <= laid.rect.w + 0.5,
            "{name}: {:?} thò ra ngang {:?} / {}",
            node.label,
            l.rect,
            laid.rect.w
        );
        assert!(
            l.rect.y + l.rect.h <= laid.rect.h + 0.5,
            "{name}: {:?} thò ra dọc {:?} / {}",
            node.label,
            l.rect,
            laid.rect.h
        );
        if !node.on.is_empty() && node.label.is_some() {
            assert!(
                l.rect.w >= 28.0 && l.rect.h >= 28.0,
                "{name}: vùng bấm {:?} quá nhỏ {:?}",
                node.label,
                l.rect
            );
        }
    });
    laid
}

fn shelf_items(ink: &Ink) -> Vec<ShelfItem> {
    vec![
        ShelfItem {
            path: r"C:\Users\demo\Pictures\anh-chup-man-hinh.png".into(),
            name: "screenshot.png".into(),
            folder: "Pictures".into(),
            size: Some(2_480_000),
            exists: true,
            icon: Some(sample_pic(ink, "k-image")),
        },
        ShelfItem {
            path: r"C:\Users\demo\Documents\Bao-cao-hieu-nang-Pilune-dot-4-ban-cuoi-cung-rat-dai.pdf".into(),
            name: "Pilune-round-4-performance-report-final-and-very-long.pdf".into(),
            folder: "Documents".into(),
            size: Some(842_000),
            exists: true,
            icon: Some(sample_pic(ink, "k-document-text")),
        },
        ShelfItem {
            path: r"C:\Users\demo\Projects\thiet-ke-dot-4".into(),
            name: "thiet-shelf-dot-4".into(),
            folder: "Projects".into(),
            size: None,
            exists: true,
            icon: Some(sample_pic(ink, "f-folder")),
        },
        ShelfItem {
            path: r"C:\Users\demo\Downloads\ban-nhap-da-xoa.zip".into(),
            name: "deleted-draft.zip".into(),
            folder: "Downloads".into(),
            size: None,
            exists: false,
            icon: None,
        },
    ]
}

fn base_app(ink: &Ink) -> App {
    let mut app = sample::app(&|name| sample_pic(ink, name));
    app.waiting = false;
    app
}

#[test]
fn shelf_page_home_tile_and_bar_widget_layout_cleanly() {
    let ink = Ink::new().unwrap();
    let mut app = base_app(&ink);

    // Trang Kệ file lúc trống.
    let cx_empty = Cx::new(&app, 0, &ink);
    let empty_panel = view::panel(&cx_empty, Page::Shelf);
    let empty_laid = look("shelf-empty", &ink, &empty_panel, 500.0, 900.0);
    assert_eq!(empty_laid.rect.w, view::PANEL_W);
    assert!(collect_text(&empty_panel).contains("Kéo file thả vào pill"));

    // Trang Kệ file có 4 mục (file ảnh, file tên dài, thư mục, file đã mất).
    app.shelf = shelf_items(&ink);
    let cx = Cx::new(&app, 0, &ink);
    let panel = view::panel(&cx, Page::Shelf);
    let laid = look("shelf-file", &ink, &panel, 500.0, 900.0);
    assert_eq!(laid.rect.w, view::PANEL_W);
    let txt = collect_text(&panel);
    assert!(txt.contains("Kệ file") && txt.contains("Bỏ hết"));
    assert!(txt.contains("screenshot.png"));
    assert!(txt.contains("Không còn · Downloads"));

    // Đúng 3 dòng còn trên đĩa có `drag_file`, dòng bị mất bị làm mờ (`opacity < 1.0`).
    let mut drag_count = 0usize;
    let mut dim_count = 0usize;
    walk(&panel, &laid, &mut |n, _| {
        if n.drag_file.is_some() {
            drag_count += 1;
        }
        if n.opacity < 0.6 {
            dim_count += 1;
        }
    });
    assert_eq!(drag_count, 3, "chỉ 3 mục tồn tại mới kéo ra ngoài được");
    assert!(dim_count >= 1, "mục không còn trên đĩa phải được làm mờ");

    // Bảng chính hiện ô "Kệ file" khi có file.
    let home = view::panel(&cx, Page::Home);
    look("main-panel-with-shelf", &ink, &home, 500.0, 1200.0);
    let home_txt = collect_text(&home);
    assert!(home_txt.contains("Kệ file") && home_txt.contains("4 file"));

    // Cụm tiện ích `shelf` trên thanh hiện số file.
    let chip = view::cluster(&cx, Cluster::Widget("shelf"));
    let chip_laid = look("chip-shelf", &ink, &chip, 400.0, 100.0);
    assert!(chip_laid.rect.w > 40.0);
    assert!(collect_text(&chip).contains('4'));
}

#[test]
fn shelf_group_and_preview_layout() {
    use pilune_core::shelf::Preview;
    let ink = Ink::new().unwrap();
    let mut app = base_app(&ink);
    app.shelf = shelf_items(&ink);
    app.shelf_ui.selected.extend(app.shelf.iter().take(2).map(|f| f.path.clone()));
    let node = view::panel(&Cx::new(&app, 0, &ink), Page::Shelf);
    let laid = look("shelf-group", &ink, &node, 500., 900.);
    let mut groups = Vec::new();
    walk(&node, &laid, &mut |n, _| {
        if let Some(drag) = &n.drag_file && let Some(group) = &drag.group {
            assert_eq!(drag.paths()[0], drag.path);
            groups.push(group.clone());
        }
    });
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].len(), 2);
    assert!(std::sync::Arc::ptr_eq(&groups[0], &groups[1]));
    app.shelf.truncate(1);
    app.shelf_ui.selected.clear();
    app.shelf_menu = Some(app.shelf[0].path.clone());
    let menu = view::panel(&Cx::new(&app, 0, &ink), Page::Shelf);
    look("shelf-menu", &ink, &menu, 500., 900.);
    assert!(collect_text(&menu).contains("Xem nhanh"));
    app.shelf_menu = None;
    app.shelf_ui.preview = Some(("sample.mp4".into(), Preview::Video(None)));
    let video = pilune_ui::Surface::cover(12, None);
    for paused in [false, true] {
        app.shelf_ui.paused = paused;
        let cx = Cx { video: Some(&video), ..Cx::new(&app, 0, &ink) };
        let panel = view::panel(&cx, Page::Shelf);
        look("shelf-video", &ink, &panel, 500., 900.);
        assert!(collect_text(&panel).contains(if paused { "Phát tiếp" } else { "Tạm dừng" }));
        look("start-video", &ink, &view::start(&cx), 800., 900.);
    }
    for (name, body) in [
        ("shelf-preview", Preview::Text("fn main() { }\n".repeat(10))),
        ("shelf-image", Preview::Image(app.shelf[0].icon.clone().unwrap())),
        ("shelf-unavailable", Preview::Unavailable),
    ] {
        app.shelf_ui.preview = Some(("main.rs".into(), body));
        let node = view::panel(&Cx::new(&app, 0, &ink), Page::Shelf);
        look(name, &ink, &node, 500., 900.);
        assert!(collect_text(&node).contains("main.rs"));
    }
}

#[test]
fn pill_file_drop_expands_gently_and_shows_prompt() {
    let ink = Ink::new().unwrap();
    let mut app = base_app(&ink);
    app.pill = Pill::DropFile;

    let cx = Cx::new(&app, 0, &ink);
    let p_floating = view::pill(&cx);
    let l_floating = look("pill-drag-file", &ink, &p_floating, 440.0, 100.0);
    assert!(l_floating.rect.h > 34.0, "pill lúc kéo file tới phải nở nhẹ: {}", l_floating.rect.h);
    assert!(l_floating.rect.w <= 440.0);
    assert!(collect_text(&p_floating).contains("Thả vào kệ"));

    app.config.pill.shape = Shape::Notch;
    let cx_notch = Cx::new(&app, 0, &ink);
    let p_notch = view::pill(&cx_notch);
    let l_notch = look("pill-drag-file-notch", &ink, &p_notch, 440.0, 100.0);
    assert!(l_notch.rect.h > 34.0);
    assert!(collect_text(&p_notch).contains("Thả vào kệ"));

    app.config.pill.shape = Shape::Floating;
    app.pill = Pill::Said("Đã cất 2 file".into());
    let p_said = view::pill(&Cx::new(&app, 0, &ink));
    look("pill-stashed", &ink, &p_said, 440.0, 100.0);
    assert!(collect_text(&p_said).contains("Đã cất 2 file"));
}

#[test]
fn pill_lyrics_keeps_fixed_width_uses_roll_and_falls_back_to_title() {
    let ink = Ink::new().unwrap();
    let mut app = base_app(&ink);
    let cover = Some(sample_pic(&ink, "k-image"));
    let media = Media {
        title: "Đêm Mưa Thành Phố".into(),
        artist: "Minh Quân".into(),
        album: String::new(),
        cover,
        backdrop: None,
        playing: true,
        position: 5_000,
        at: 1_000,
        length: 210_000,
        can_prev: true,
        can_next: true,
        can_seek: true,
        video: false,
    };
    let key = track_key(&media).unwrap();
    let lrc = parse_lrc(
        "[00:10.00] Mưa rơi nhẹ trên phố nhỏ\n\
         [00:16.00] Một câu lời bài hát rất rất dài để kiểm tra rằng bề rộng của viên pill không đổi và cắt gọn bằng dấu ba chấm\n\
         [00:22.00]",
    );
    app.on(1_000, Msg::Event(Event::Media(Some(media))));
    app.on(1_000, Msg::Event(Event::Lyrics(key, Some(lrc))));

    // Trước câu đầu (t=1000, pos=5000): hiện tên bài.
    let p_title = view::pill(&Cx::new(&app, 0, &ink));
    let l_title = look("pill-lyrics-none", &ink, &p_title, 440.0, 100.0);
    assert_eq!(collect_text(&p_title), "Đêm Mưa Thành Phố");

    // Câu ngắn (t=6500, pos=10500): hiện câu lời, có Motion::Roll.
    app.on(6_500, Msg::Event(Event::Wake));
    let p_short = view::pill(&Cx::new(&app, 0, &ink));
    let l_short = look("pill-lyrics-short", &ink, &p_short, 440.0, 100.0);
    assert_eq!(collect_text(&p_short), "Mưa rơi nhẹ trên phố nhỏ");
    let mut has_roll = false;
    walk(&p_short, &l_short, &mut |n, _| {
        if n.motion == Motion::Roll && matches!(n.kind, Kind::Text(..)) {
            has_roll = true;
        }
    });
    assert!(has_roll, "câu lời trên pill phải dùng Motion::Roll để trượt lên");

    // Câu rất dài (t=12500, pos=16500): bề rộng giữ nguyên 288 px, không phình ra.
    app.on(12_500, Msg::Event(Event::Wake));
    let p_long = view::pill(&Cx::new(&app, 0, &ink));
    let l_long = look("pill-lyrics-long", &ink, &p_long, 440.0, 100.0);
    // Đoạn dạo đầu dài chỉ có tên bài, pill ôm vừa tên.
    assert!((200.0..260.0).contains(&l_title.rect.w), "{}", l_title.rect.w);
    assert!((l_short.rect.w - 288.0).abs() < 0.01);
    assert!((l_long.rect.w - 288.0).abs() < 0.01);

    // Hai bên còn chỗ thì pill rộng ra cho vừa câu, và rộng như nhau suốt bài.
    let roomy = Cx { lyric_room: 416.0, ..Cx::new(&app, 0, &ink) };
    let wide = view::pill(&roomy);
    let l_wide = look("pill-lyrics-long-empty", &ink, &wide, 600.0, 100.0);
    assert_eq!(l_wide.rect.w, 416.0);
    walk(&wide, &l_wide, &mut |n, l| {
        if let Kind::Text(s, st) = &n.kind {
            assert_eq!(st.lines, 2, "câu dài hơn chỗ thì xuống hai dòng");
            let whole = Node::<Action>::new(Kind::Text(s.clone(), TextStyle { lines: 9, ..*st }));
            let need = layout(&ink, &whole.w(Len::Px(l.rect.w)), l.rect.w, 200.0).rect.h;
            assert!(need <= l.rect.h + 0.5, "phải thấy trọn câu: cần {need}, có {}", l.rect.h);
            assert!(l.rect.y >= 0.0 && l.rect.y + l.rect.h <= 34.0, "chữ không tràn khỏi pill: {:?}", l.rect);
        }
    });

    // Đoạn không lời (t=18500, pos=22500): quay về tên bài.
    app.on(18_500, Msg::Event(Event::Wake));
    let roomy = Cx { lyric_room: 416.0, ..Cx::new(&app, 0, &ink) };
    assert_eq!(layout(&ink, &view::pill(&roomy), 600.0, 100.0).rect.w, l_title.rect.w, "hết lời thì ôm lại vừa tên bài");
    let p_gap = view::pill(&Cx::new(&app, 0, &ink));
    assert_eq!(collect_text(&p_gap), "Đêm Mưa Thành Phố");
}

#[test]
fn pill_headset_renders_icon_name_battery_and_clamps_long_names() {
    let ink = Ink::new().unwrap();
    let cases = [
        (
            "pill-headphones-pin",
            Headset { name: "AirPods Pro".into(), kind: DeviceKind::Headphones, battery: Some(80) },
            "80%",
        ),
        (
            "pill-headphones-low-battery",
            Headset { name: "Sony WH-1000XM5".into(), kind: DeviceKind::Headphones, battery: Some(15) },
            "15%",
        ),
        (
            "pill-headphones-no-battery",
            Headset { name: "Loa JBL Charge 5".into(), kind: DeviceKind::Speaker, battery: None },
            "Đã kết nối",
        ),
        (
            "pill-headphones-long-name",
            Headset {
                name: "Tai nghe không dây chống ồn chủ động tên rất dài của người dùng".into(),
                kind: DeviceKind::Headphones,
                battery: Some(65),
            },
            "65%",
        ),
    ];

    for (slug, headset, expected_tail) in cases {
        let mut app = base_app(&ink);
        app.pill = Pill::Headset(headset);
        let p = view::pill(&Cx::new(&app, 0, &ink));
        let laid = look(slug, &ink, &p, 440.0, 100.0);
        assert!(laid.rect.w <= 440.0 && laid.rect.h == 34.0, "{slug}: {:?}", laid.rect);
        let txt = collect_text(&p);
        assert!(txt.contains(expected_tail), "{slug}: thiếu {expected_tail} trong {txt:?}");

        // Phần trăm pin hoặc chữ "Đã kết nối" không được bị bóp quá hẹp.
        let mut tail_w = 0.0_f32;
        walk(&p, &laid, &mut |n, l| {
            if let Kind::Text(s, _) = &n.kind
                && s == expected_tail
            {
                tail_w = l.rect.w;
            }
        });
        assert!(tail_w >= 26.0, "{slug}: phần đuôi {expected_tail} bị bóp hẹp ({tail_w} px)");
    }
}

// Drive only our own hidden HWND. No focus changes, global input or user shelf.
#[test]
fn shelf_native_space_preview_and_close() {
    use pilune_core::{color::BLACK, msg::{Effect, Place}, shelf::Preview};
    use pilune_platform::{shelf::Shelf, worker::Worker};
    use pilune_ui::{Frame, Input, RectF, Shadow, Ui, Win, node::{Fill, Key}};
    use std::{sync::{Arc, mpsc}, time::Duration};
    use windows::Win32::{Foundation::{LPARAM, WPARAM}, UI::WindowsAndMessaging::{SendMessageW, WM_KEYDOWN, WM_MOUSEMOVE}};

    let ui = Ui::new().unwrap();
    ui.reduced_motion(true);
    let mut app = base_app(ui.ink());
    let (tx, rx) = mpsc::channel();
    let win = Win::new(&ui, true, move |event| {
        if let Input::Do(a) = event { let _ = tx.send(a); }
    }).unwrap();
    win.origin(0, 0, 1.);
    let render = |app: &App| {
        let content = view::panel(&Cx::new(app, 0, ui.ink()), Page::Shelf);
        let rect = layout(ui.ink(), &content, 500., 900.).rect;
        win.set(vec![Frame {
            id: Key::of("shelf"), rect: RectF { x: 0., y: 0., ..rect },
            radius: [10.; 4], fill: Fill::Color(BLACK), shadow: Shadow::None,
            background_opacity: 1., opacity: 1., from: None, into: None,
            content, enter: None, leave: None,
        }]);
    };
    let dir = temp().join(format!("pilune-ui-shelf-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("nhật ký.rs");
    std::fs::write(&path, "fn hello() {}").unwrap();
    let (send, recv) = mpsc::channel();
    let worker = Worker::start();
    let mut shelf = Shelf::start(&worker, dir.join("shelf.json"), Arc::new(move |e| { let _ = send.send(e); }));
    let next = || recv.recv_timeout(Duration::from_secs(5)).unwrap();
    let _ = next();
    shelf.add(vec![path.to_str().unwrap().into()]);
    app.on(1, Msg::Event(next()));
    app.on(2, Msg::Do(0, Action::Open(Place::Panel(Page::Shelf))));
    shelf.show();
    app.on(2, Msg::Event(next()));
    app.on(2, Msg::Do(0, Action::ShelfSelectAll));
    render(&app);
    let space = || {
        // SAFETY: synchronous key event on the test-owned window only.
        unsafe { SendMessageW(win.hwnd(), WM_KEYDOWN, Some(WPARAM(32)), Some(LPARAM(1))); }
        rx.recv_timeout(Duration::from_secs(1)).unwrap()
    };
    // SAFETY: position inside the first file row of the same test window.
    unsafe { SendMessageW(win.hwnd(), WM_MOUSEMOVE, None, Some(LPARAM((88 << 16) | 120))); }
    let action = space();
    assert_eq!(action, Action::PreviewFile(path.to_str().unwrap().into()));
    for fx in app.on(3, Msg::Do(0, action)) {
        if let Effect::PreviewFile(turn, file) = fx { shelf.preview(turn, file); }
    }
    app.on(4, Msg::Event(next()));
    assert!(matches!(&app.shelf_ui.preview, Some((_, Preview::Text(s))) if s == "fn hello() {}"));
    let dest = dir.join("mới.rs");
    std::fs::rename(&path, &dest).unwrap();
    for fx in app.on(5, Msg::Event(next())) {
        if let Effect::PreviewFile(turn, file) = fx { shelf.preview(turn, file); }
    }
    app.on(6, Msg::Event(next()));
    assert!(app.shelf_ui.selected.contains(dest.to_str().unwrap()));
    assert!(matches!(&app.shelf_ui.preview, Some((p, Preview::Text(_))) if p == dest.to_str().unwrap()));
    let content = "Dữ liệu đã đổi";
    let bytes: Vec<u8> = "\u{feff}".encode_utf16().chain(content.encode_utf16()).flat_map(u16::to_le_bytes).collect();
    std::fs::write(&dest, bytes).unwrap();
    for fx in app.on(7, Msg::Event(next())) {
        if let Effect::PreviewFile(turn, file) = fx { shelf.preview(turn, file); }
    }
    app.on(8, Msg::Event(next()));
    assert!(matches!(&app.shelf_ui.preview, Some((_, Preview::Text(s))) if s == content));
    render(&app);
    assert_eq!(space(), Action::ClosePreview);
    app.on(9, Msg::Do(0, Action::ClosePreview));
    std::fs::remove_file(&dest).unwrap();
    app.on(10, Msg::Event(next()));
    assert!(!app.shelf[0].exists && app.shelf_ui.selected.is_empty());
    std::fs::write(&dest, "restored").unwrap();
    app.on(11, Msg::Event(next()));
    assert!(app.shelf[0].exists && app.shelf[0].icon.is_some());
    shelf.hide();
    drop(shelf);
    drop(worker);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "needs TEMP and project on different local volumes"]
fn shelf_shell_move_across_drives() {
    use pilune_platform::{shelf::Shelf, worker::Worker};
    use pilune_ui::{Ui, Win};
    use std::{fs, path::Path, sync::{Arc, mpsc}, time::{Duration, Instant}};
    use windows::{core::PCWSTR, Win32::UI::{
        Shell::{FO_MOVE, FOF_NO_UI, SHFILEOPSTRUCTW, SHFileOperationW},
        WindowsAndMessaging::{DispatchMessageW, MSG, PM_REMOVE, PeekMessageW},
    }};
    let ui = Ui::new().unwrap();
    let win: Win<()> = Win::new(&ui, false, |_| {}).unwrap();
    let worker = Worker::start();
    let name = format!("pilune-move-{}", std::process::id());
    let from = temp().join(&name);
    let to = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap().join("target").join(&name);
    assert_ne!(from.components().next(), to.components().next());
    fs::create_dir(&from).unwrap();
    fs::create_dir(&to).unwrap();
    let src = from.join("tài liệu.txt");
    let dest = to.join(src.file_name().unwrap());
    let store = from.join("shelf.json");
    fs::write(&src, "nội dung gốc").unwrap();
    let (tx, rx) = mpsc::channel();
    let shelf = Shelf::start(&worker, store.clone(), Arc::new(move |e| { let _ = tx.send(e); }));
    win.raw_input(shelf.shell_moves(win.hwnd()));
    let _ = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    shelf.add(vec![src.to_str().unwrap().into()]);
    let _ = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let wide = |p: &Path| p.to_str().unwrap().encode_utf16().chain([0, 0]).collect::<Vec<_>>();
    let (a, b) = (wide(&src), wide(&to));
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_MOVE, pFrom: PCWSTR(a.as_ptr()), pTo: PCWSTR(b.as_ptr()),
        fFlags: FOF_NO_UI.0 as u16, ..Default::default()
    };
    // SAFETY: double-NUL paths name only the test's private file and empty directory.
    assert_eq!(unsafe { SHFileOperationW(&mut op) }, 0);
    assert!(dest.exists());
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut found = false;
    while Instant::now() < deadline && !found {
        let mut msg = MSG::default();
        // SAFETY: dispatch only messages belonging to this test thread.
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() { DispatchMessageW(&msg); }
        }
        for ev in rx.try_iter() {
            if let Event::Shelf(items, changes) = ev {
                assert!(!items.iter().any(|i| !i.exists), "transient missing file");
                assert!(changes.iter().any(|(a, b)| Path::new(a) == src && Path::new(b) == dest));
                found |= items.iter().any(|i| i.exists && Path::new(&i.path) == dest);
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(win);
    drop(shelf);
    assert!(!src.exists());
    let saved: Vec<String> = serde_json::from_slice(&fs::read(&store).unwrap()).unwrap();
    fs::remove_dir_all(&from).unwrap();
    fs::remove_dir_all(&to).unwrap();
    assert!(found);
    assert_eq!(saved, [dest.to_str().unwrap()]);
}

#[test]
#[ignore = "local Windows timing; run with --ignored --nocapture"]
fn shelf_full_capacity_timing() {
    use pilune_platform::{shelf::Shelf, worker::Worker};
    use std::{fs, sync::{Arc, mpsc}, time::{Duration, Instant}};
    let dir = temp().join(format!("pilune-timing-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let paths = (0..pilune_core::shelf::MAX_ITEMS).map(|i| {
        let p = dir.join(format!("báo cáo-{i}.txt"));
        fs::write(&p, [42u8; 4096]).unwrap();
        p.to_str().unwrap().to_owned()
    }).collect();
    let worker = Worker::start();
    let (send, recv) = mpsc::channel();
    let shelf = Shelf::start(&worker, dir.join("shelf.json"), Arc::new(move |e| { let _ = send.send(e); }));
    let next = || match recv.recv_timeout(Duration::from_secs(10)).unwrap() {
        Event::Shelf(items, _) => items,
        _ => panic!("unexpected event"),
    };
    assert!(next().is_empty());
    shelf.add(paths);
    let ink = Ink::new().unwrap();
    let mut app = base_app(&ink);
    app.shelf = next();
    assert_eq!(app.shelf.len(), 50);
    app.on(1, Msg::Do(0, Action::ShelfSelectAll));
    assert_eq!(app.shelf_ui.selected.len(), 50);
    let mut refresh = Vec::new();
    let mut build = Vec::new();
    for _ in 0..21 {
        let begin = Instant::now();
        shelf.refresh();
        app.shelf = next();
        refresh.push(begin.elapsed());
        let cx = Cx::new(&app, 0, &ink);
        let begin = Instant::now();
        for _ in 0..10 { std::hint::black_box(view::panel(&cx, Page::Shelf)); }
        build.push(begin.elapsed() / 10);
    }
    refresh.sort();
    build.sort();
    println!("50 files, median refresh {:?}, build selected panel {:?}", refresh[10], build[10]);
    drop(shelf);
    drop(worker);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn shelf_detects_replacement_with_identical_size_and_timestamp() {
    use pilune_platform::{shelf::Shelf, worker::Worker};
    use std::{fs, sync::{Arc, mpsc}, time::Duration};
    let dir = temp().join(format!("pilune-replace-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("test.txt");
    let other = dir.join("new.txt");
    fs::write(&path, "old").unwrap();
    fs::write(&other, "new").unwrap();
    fs::File::options().write(true).open(&other).unwrap()
        .set_modified(fs::metadata(&path).unwrap().modified().unwrap()).unwrap();
    let worker = Worker::start();
    let (send, recv) = mpsc::channel();
    let mut shelf = Shelf::start(&worker, dir.join("shelf.json"), Arc::new(move |e| { let _ = send.send(e); }));
    let next = || recv.recv_timeout(Duration::from_secs(5)).unwrap();
    let _ = next();
    let name = path.to_str().unwrap().to_owned();
    shelf.add(vec![name.clone()]);
    let _ = next();
    shelf.show();
    let _ = next();
    fs::rename(&other, &path).unwrap();
    let Event::Shelf(items, changes) = next() else { panic!() };
    shelf.hide();
    drop(shelf);
    drop(worker);
    fs::remove_dir_all(dir).unwrap();
    assert!(items[0].exists);
    assert_eq!(changes, [(name.clone(), name)]);
}
