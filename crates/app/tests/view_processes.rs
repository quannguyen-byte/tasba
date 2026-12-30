//! Kiểm tra giao diện và dựng ảnh cho trang Tiến trình trong thẻ Máy tính và công tắc nằm im trong Cài đặt.
//!
//! Đặt biến môi trường `PILUNE_OUT` là một thư mục thì ảnh PNG được ghi vào đó để soi bằng mắt.

use pilune::view::{self, Cx};
use pilune_core::app::App;
use pilune_core::msg::{Action, Card, Event, Msg, Place, Tab};
use pilune_core::procs::{Data, Do, FileLockResult, ProcKey, RawProc};
use pilune_core::sample;
use pilune_core::settings::{Settings, Tab as SetTab};
use pilune_ui::node::{Kind, Node};
use pilune_ui::{Ink, Laid, layout, paint, sample_pic, save_png};

const MB: u64 = 1 << 20;

fn sample_procs(ink: &Ink) -> Vec<RawProc> {
    let p = |name: &str| Some(sample_pic(ink, name));
    vec![
        // Ứng dụng có cửa sổ + tiến trình con cùng app.
        RawProc {
            pid: 4120,
            ppid: 1000,
            start: 10_000,
            started_unix: sample::NOW - 2 * 3_600 - 18 * 60,
            name: "Visual Studio Code".into(),
            exe: "Code.exe".into(),
            path: r"C:\Users\ban\AppData\Local\Programs\Microsoft VS Code\Code.exe".into(),
            icon: p("i-app-vscode"),
            cpu: 4.8,
            ram: 520 * MB,
            gpu: 1.2,
            threads: 34,
            has_window: true,
            in_windows: false,
            critical: false,
            eco: false,
        },
        RawProc {
            pid: 4188,
            ppid: 4120,
            start: 10_200,
            started_unix: sample::NOW - 2 * 3_600 - 17 * 60,
            name: "Visual Studio Code".into(),
            exe: "Code.exe".into(),
            path: r"C:\Users\ban\AppData\Local\Programs\Microsoft VS Code\Code.exe".into(),
            icon: p("i-app-vscode"),
            cpu: 2.3,
            ram: 410 * MB,
            gpu: 0.4,
            threads: 18,
            has_window: false,
            in_windows: false,
            critical: false,
            eco: true,
        },
        RawProc {
            pid: 4204,
            ppid: 4120,
            start: 10_400,
            started_unix: sample::NOW - 2 * 3_600 - 16 * 60,
            name: "Visual Studio Code".into(),
            exe: "Code.exe".into(),
            path: r"C:\Users\ban\AppData\Local\Programs\Microsoft VS Code\Code.exe".into(),
            icon: p("i-app-vscode"),
            cpu: 1.1,
            ram: 280 * MB,
            gpu: 0.0,
            threads: 12,
            has_window: false,
            in_windows: false,
            critical: false,
            eco: false,
        },
        RawProc {
            pid: 5100,
            ppid: 1000,
            start: 20_000,
            started_unix: sample::NOW - 54 * 60,
            name: "Microsoft Edge".into(),
            exe: "msedge.exe".into(),
            path: r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe".into(),
            icon: p("i-app-edge"),
            cpu: 6.4,
            ram: 890 * MB,
            gpu: 3.6,
            threads: 42,
            has_window: true,
            in_windows: false,
            critical: false,
            eco: false,
        },
        RawProc {
            pid: 5300,
            ppid: 1000,
            start: 22_000,
            started_unix: sample::NOW - 35 * 60,
            name: "T3 Code".into(),
            exe: "T3Code.exe".into(),
            path: r"C:\Users\ban\AppData\Local\Programs\T3Code\T3Code.exe".into(),
            icon: p("i-app-t3"),
            cpu: 2.9,
            ram: 360 * MB,
            gpu: 0.8,
            threads: 21,
            has_window: true,
            in_windows: false,
            critical: false,
            eco: false,
        },
        // Chạy nền (có chiếc lá tiết kiệm).
        RawProc {
            pid: 6200,
            ppid: 1000,
            start: 30_000,
            started_unix: sample::NOW - 4 * 3_600,
            name: "Docker Desktop Backend".into(),
            exe: "com.docker.backend.exe".into(),
            path: r"C:\Program Files\Docker\Docker\resources\com.docker.backend.exe".into(),
            icon: p("t-docker"),
            cpu: 1.8,
            ram: 420 * MB,
            gpu: 0.0,
            threads: 29,
            has_window: false,
            in_windows: false,
            critical: false,
            eco: true,
        },
        RawProc {
            pid: 6400,
            ppid: 1000,
            start: 32_000,
            started_unix: sample::NOW - 12 * 60,
            name: "Rust Language Server".into(),
            exe: "rust-analyzer.exe".into(),
            path: r"C:\Users\ban\.cargo\bin\rust-analyzer.exe".into(),
            icon: None,
            cpu: 9.2,
            ram: 640 * MB,
            gpu: 0.0,
            threads: 16,
            has_window: false,
            in_windows: false,
            critical: false,
            eco: false,
        },
        // Windows.
        RawProc {
            pid: 880,
            ppid: 600,
            start: 500,
            started_unix: sample::NOW - 10 * 3_600,
            name: "Desktop Window Manager".into(),
            exe: "dwm.exe".into(),
            path: r"C:\Windows\System32\dwm.exe".into(),
            icon: None,
            cpu: 1.4,
            ram: 145 * MB,
            gpu: 2.4,
            threads: 19,
            has_window: false,
            in_windows: true,
            critical: true,
            eco: false,
        },
        RawProc {
            pid: 940,
            ppid: 600,
            start: 600,
            started_unix: sample::NOW - 10 * 3_600,
            name: "Service Host: Local System".into(),
            exe: "svchost.exe".into(),
            path: r"C:\Windows\System32\svchost.exe".into(),
            icon: None,
            cpu: 0.4,
            ram: 48 * MB,
            gpu: 0.0,
            threads: 11,
            has_window: false,
            in_windows: true,
            critical: false,
            eco: false,
        },
    ]
}

fn setup_app(ink: &Ink) -> App {
    let mut app = sample::app(&|name| sample_pic(ink, name));
    app.home_dir = r"C:\Users\ban".into();
    app.on(1_000, Msg::Do(0, Action::Open(Place::Card(Card::Machine(Tab::Procs)))));
    app.on(
        1_100,
        Msg::Event(Event::Procs(Data::Snapshot {
            self_pid: 99999,
            list: sample_procs(ink),
        })),
    );
    app
}

fn walk(n: &Node<Action>, l: &Laid, f: &mut impl FnMut(&Node<Action>, &Laid)) {
    f(n, l);
    if let Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) = &n.kind {
        k.iter().zip(&l.kids).for_each(|(c, l)| walk(c, l, f));
    }
}

fn texts(n: &Node<Action>) -> Vec<String> {
    let mut out = Vec::new();
    fn go(n: &Node<Action>, out: &mut Vec<String>) {
        if let Kind::Text(s, _) = &n.kind {
            out.push(s.clone());
        }
        if let Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) = &n.kind {
            for kid in k {
                go(kid, out);
            }
        }
    }
    go(n, &mut out);
    out
}

fn check_and_save(name: &str, ink: &Ink, node: &Node<Action>, max_w: f32) -> Laid {
    let laid = layout(ink, node, max_w, 2000.0);
    if let Ok(dir) = std::env::var("PILUNE_OUT") {
        let dir = std::path::Path::new(&dir);
        std::fs::create_dir_all(dir).unwrap();
        save_png(&paint(ink, node, &laid, 2.0), &dir.join(format!("{name}.png"))).unwrap();
    }
    walk(node, &laid, &mut |n, l| {
        assert!(
            l.rect.x + l.rect.w <= laid.rect.w + 0.5,
            "{name}: {:?} thò ngang ra ngoài {:?} (card w={})",
            n.label,
            l.rect,
            laid.rect.w
        );
        if !n.on.is_empty() && n.label.is_some() {
            assert!(
                l.rect.w >= 28.0 && l.rect.h >= 28.0,
                "{name}: vùng bấm {:?} nhỏ hơn 28 px: {}x{}",
                n.label,
                l.rect.w,
                l.rect.h
            );
        }
        if let Kind::Text(s, _) = &n.kind {
            assert!(!s.contains('—'), "{name}: không dùng gạch nối dài: {s}");
        }
    });
    laid
}

#[test]
fn procs_tab_renders_groups_detail_file_lock_and_machine_tiles_cleanly() {
    let ink = Ink::new().unwrap();

    // 1. Ba nhóm Ứng dụng, Chạy nền, Windows + gộp con + chiếc lá tiết kiệm.
    let mut app = setup_app(&ink);
    let node_groups = view::card(&Cx::new(&app, 0, &ink), &Card::Machine(Tab::Procs));
    let laid_groups = check_and_save("process-group", &ink, &node_groups, 600.0);
    assert_eq!(laid_groups.rect.w, 380.0);
    let txt = texts(&node_groups).join("|");
    for want in [
        "Tiến trình",
        "Ứng dụng",
        "Chạy nền",
        "Windows",
        "Visual Studio Code",
        "Docker Desktop Backend",
        "Desktop Window Manager",
    ] {
        assert!(txt.contains(want), "thiếu `{want}`: {txt}");
    }

    // 2. Mở chi tiết một dòng (VS Code) và bung tiến trình con.
    let vscode_key = ProcKey { pid: 4120, start: 10_000 };
    app.on(1_200, Msg::Do(0, Action::Procs(Do::Select(Some(vscode_key)))));
    app.on(1_250, Msg::Do(0, Action::Procs(Do::ToggleExpand(vscode_key))));
    let node_detail = view::card(&Cx::new(&app, 0, &ink), &Card::Machine(Tab::Procs));
    let laid_detail = check_and_save("process-detail", &ink, &node_detail, 600.0);
    assert_eq!(laid_detail.rect.w, 380.0);
    let txt_detail = texts(&node_detail).join("|");
    for want in [
        "4120",
        "2 giờ 18 phút",
        r"~\AppData\Local\Programs\Microsoft VS Code\Code.exe",
        "Kết thúc",
        "Tiết kiệm",
        "Mở vị trí file",
        "PID 4188",
    ] {
        assert!(txt_detail.contains(want), "thiếu `{want}` trong chi tiết: {txt_detail}");
    }

    // Kiểm tra tiến trình hệ thống quan trọng (dwm.exe) KHÔNG có nút Kết thúc.
    let dwm_key = ProcKey { pid: 880, start: 500 };
    app.on(1_300, Msg::Do(0, Action::Procs(Do::Select(Some(dwm_key)))));
    let node_dwm = view::card(&Cx::new(&app, 0, &ink), &Card::Machine(Tab::Procs));
    let txt_dwm = texts(&node_dwm).join("|");
    assert!(txt_dwm.contains("880") && !txt_dwm.contains("Kết thúc"), "dwm không được có nút Kết thúc: {txt_dwm}");

    // 3. Kết quả tìm "File đang bị giữ".
    app.on(
        1_400,
        Msg::Do(0, Action::Procs(Do::Drop(vec![r"C:\Users\ban\Documents\bao-cao.docx".into()]))),
    );
    app.on(
        1_500,
        Msg::Event(Event::Procs(Data::FileLock {
            seq: 1,
            self_pid: 99999,
            result: FileLockResult::Found(vec![sample_procs(&ink)[0].clone(), sample_procs(&ink)[3].clone()]),
        })),
    );
    let node_lock = view::card(&Cx::new(&app, 0, &ink), &Card::Machine(Tab::Procs));
    let laid_lock = check_and_save("process-file-locks", &ink, &node_lock, 600.0);
    assert_eq!(laid_lock.rect.w, 380.0);
    let txt_lock = texts(&node_lock).join("|");
    for want in [
        "File đang bị giữ",
        r"~\Documents\bao-cao.docx",
        "Visual Studio Code",
        "Microsoft Edge",
        "PID 4120",
    ] {
        assert!(txt_lock.contains(want), "thiếu `{want}` trong File đang bị giữ: {txt_lock}");
    }

    // 4. Các tab CPU / RAM với 4 ô tab mới (đặt cạnh để soi bố cục không bị chèn chữ).
    let mut app_cpu = sample::app(&|name| sample_pic(&ink, name));
    let node_cpu = view::card(&Cx::new(&app_cpu, 0, &ink), &Card::Machine(Tab::Cpu));
    let laid_cpu = check_and_save("card-pc-cpu-4tab", &ink, &node_cpu, 600.0);
    assert_eq!(laid_cpu.rect.w, 380.0);

    app_cpu.detail = Some(sample::detail_ram(&|name| sample_pic(&ink, name)));
    let node_ram = view::card(&Cx::new(&app_cpu, 0, &ink), &Card::Machine(Tab::Ram));
    let laid_ram = check_and_save("card-pc-ram-4tab", &ink, &node_ram, 600.0);
    assert_eq!(laid_ram.rect.w, 380.0);

    // 5. Trang Dọn RAM trong Cài đặt có công tắc "Cho phần Windows đã thay nằm im".
    let s = Settings { tab: SetTab::Startup, advanced: true, ..Settings::default() };
    let f = pilune::frames::settings(&Cx::new(&app_cpu, 0, &ink), &s);
    let node_set = f.content.fill(f.fill);
    let laid_set = check_and_save("settings-ram-cleanup", &ink, &node_set, 1200.0);
    assert_eq!((laid_set.rect.w, laid_set.rect.h), view::settings::SIZE);
    let txt_set = texts(&node_set).join("|");
    assert!(txt_set.contains("Cho phần Windows đã thay nằm im"), "thiếu công tắc nằm im: {txt_set}");
}
