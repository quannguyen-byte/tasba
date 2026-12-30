//! Ảnh kiểm tra, danh sách ảo 2.000 dòng, tầng vẽ không vẽ lại thừa và mốc tốc độ
//! cho cửa sổ Trình quản lý tác vụ (phần 1).
//!
//! Đặt biến môi trường `PILUNE_OUT` là một thư mục thì ảnh PNG được ghi vào đó để soi bằng mắt.

use std::collections::HashSet;
use std::time::Instant;

use pilune::frames;
use pilune::view::{self, Cx};
use pilune_core::app::App;
use pilune_core::msg::{Action, Effect, Event, Msg};
use pilune_core::procs::ProcKey;
use pilune_core::sample;
use pilune_core::settings::{Settings, Tab as SetTab};
use pilune_core::taskmgr::history::{
    HistoryMetric, HistoryRange, HistoryStore, RawHistorySample, SampleKind, TopApp,
};
use pilune_core::taskmgr::{
    Ask, ConnEntry, ConnFilter, ConnProto, ConnState, ContextSub, CoreKind, CpuCore, CpuPerf, Data,
    DiskPerf, Do, GpuPerf, HANDLE_LEAK_WINDOW_MS, NetPerf, OVERSCAN_ROWS, Page, PerfSnapshot,
    PerfTarget, PortProto, ProcInspect, ProcPort, ProcPriority, ROW_H, RamPerf, SigInfo, SortCol,
    StartupItem, StartupSource, SummaryTick, TaskProc, ViewMode,
};
use pilune_ui::layer::{self, LayerOp};
use pilune_ui::node::{Key, Kind, Node};
use pilune_ui::{Ink, Laid, covered, layout, paint, sample_pic, save_png};

const MB: u64 = 1 << 20;
const GB: u64 = 1 << 30;

fn walk<A>(n: &Node<A>, l: &Laid, in_scroll: bool, f: &mut impl FnMut(&Node<A>, &Laid, bool)) {
    f(n, l, in_scroll);
    let child_scroll = in_scroll || n.scroll;
    if let Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) = &n.kind {
        k.iter().zip(&l.kids).for_each(|(c, l)| walk(c, l, child_scroll, f));
    }
}

fn collect_texts<A>(n: &Node<A>, out: &mut Vec<String>) {
    if let Kind::Text(s, _) = &n.kind {
        out.push(s.clone());
    }
    if let Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) = &n.kind {
        for c in k {
            collect_texts(c, out);
        }
    }
}

/// Bấm giữa từng mục của menu phải trúng đúng mục đó, không trúng dòng nằm dưới menu.
fn menu_gets_clicks(name: &str, n: &Node<Action>, laid: &Laid, items: &[&str]) {
    let tree = pilune_ui::hit::build(n, laid, (0.0, 0.0), &Default::default());
    for want in items {
        let t = tree.targets.iter().rev().find(|t| t.label.as_deref() == Some(*want));
        let t = t.unwrap_or_else(|| panic!("{name}: không thấy mục `{want}`"));
        let hit = pilune_ui::hit::at(&tree, t.rect.x + t.rect.w * 0.5, t.rect.y + t.rect.h * 0.5);
        assert_eq!(hit.map(|h| h.id), Some(t.id), "{name}: bấm `{want}` lại trúng {:?}", hit.map(|h| (&h.label, &h.on)));
    }
}

fn check_buttons(name: &str, n: &Node<Action>, laid: &Laid, menu: bool) {
    use pilune_ui::hit::{at, build, rect_contains};
    let tree = build(n, laid, (0., 0.), &Default::default());
    // Nền đóng menu chặn các nút dựng trước nó, kể cả nền trong suốt.
    let first = if menu {
        tree.targets.iter().position(|t| matches!(t.gesture(pilune_ui::node::Gesture::Click),
            Some(Action::TaskMgr(Do::CloseContextMenu) | Action::ShelfMenu(None)
                | Action::Sort(pilune_core::sort::Do::CloseFileMenu))
        ) && t.label.is_none()).expect("thiếu nền đóng menu") + 1
    } else {
        0
    };
    let mut checked = 0;
    for t in &tree.targets[first..] {
        let Some(label) = &t.label else { continue };
        let x = t.rect.x + t.rect.w * 0.5;
        let y = t.rect.y + t.rect.h * 0.5;
        if !t.is_clickable() || !rect_contains(laid.rect, x, y)
            || t.clip.is_some_and(|clip| !rect_contains(clip, x, y))
        {
            continue;
        }
        let hit = at(&tree, x, y);
        assert_eq!(hit.map(|h| h.id), Some(t.id), "{name}: {label} trúng {:?}", hit.map(|h| (&h.label, &h.on)));
        checked += 1;
    }
    assert!(checked > 0, "{name}: chưa thử nút nào");
}

fn look(name: &str, ink: &Ink, n: &Node<Action>, check_covered: bool) -> Laid {
    let laid = layout(ink, n, 1200.0, 1200.0);
    if let Ok(dir) = std::env::var("PILUNE_OUT") {
        let out_dir = std::path::Path::new(&dir);
        std::fs::create_dir_all(out_dir).unwrap();
        save_png(&paint(ink, n, &laid, 1.0), &out_dir.join(format!("{name}.png"))).unwrap();
    }
    walk(n, &laid, false, &mut |node, l, in_scroll| {
        assert!(
            l.rect.x + l.rect.w <= laid.rect.w + 0.5,
            "{name}: {:?} thò ngang ra ngoài {:?} (win w={})",
            node.label,
            l.rect,
            laid.rect.w
        );
        if !in_scroll {
            assert!(
                l.rect.y + l.rect.h <= laid.rect.h + 0.5,
                "{name}: {:?} thò dọc ra ngoài {:?} (win h={})",
                node.label,
                l.rect,
                laid.rect.h
            );
        }
        if !node.on.is_empty() && node.label.is_some() {
            assert!(
                l.rect.w >= 28.0 && l.rect.h >= 28.0,
                "{name}: vùng bấm {:?} nhỏ hơn 28 px: {}x{}",
                node.label,
                l.rect.w,
                l.rect.h
            );
        }
        if let Kind::Text(s, _) = &node.kind {
            assert!(
                !s.contains('—'),
                "{name}: không dùng gạch nối dài trong chữ hiện cho người dùng: {s}"
            );
        }
    });
    if name.starts_with("tasks-") {
        check_buttons(name, n, &laid, name.ends_with("-menu"));
    }
    if check_covered {
        let bad = covered(n, &laid);
        assert!(bad.is_empty(), "{name}: lớp che mất nút bên dưới:\n{}", bad.join("\n"));
    }
    laid
}

fn sample_task_procs(ink: &Ink) -> Vec<TaskProc> {
    let p = |name: &str| Some(sample_pic(ink, name));
    vec![
        // Nhóm ứng dụng 1: VS Code (có tiến trình con, có cổng dev :5173, :9222).
        TaskProc {
            pid: 4120,
            ppid: 1000,
            start: 10_000,
            started_unix: sample::NOW - 2 * 3_600 - 18 * 60,
            name: "Visual Studio Code".into(),
            exe: "Code.exe".into(),
            path: r"C:\Users\ban\AppData\Local\Programs\Microsoft VS Code\Code.exe".into(),
            disk_read_total: 120 * MB,
            disk_write_total: 42 * MB,
            icon: p("i-app-vscode"),
            cpu: 12.4,
            ram: 680 * MB,
            disk_read_bps: 2 * MB,
            disk_write_bps: 850 * 1024,
            net_bps: 0,
            gpu: 3.4,
            threads: 38,
            handles: 1_240,
            has_window: true,
            hung: false,
            in_windows: false,
            critical: false,
            eco: false,
            elevated: false,
            priority: Some(ProcPriority::Normal),
            ports: vec![
                ProcPort { proto: PortProto::Tcp, port: 5173 },
                ProcPort { proto: PortProto::Tcp, port: 9222 },
            ],
        },
        TaskProc {
            pid: 4188,
            ppid: 4120,
            start: 10_200,
            started_unix: sample::NOW - 2 * 3_600 - 17 * 60,
            name: "Visual Studio Code".into(),
            exe: "Code.exe".into(),
            path: r"C:\Users\ban\AppData\Local\Programs\Microsoft VS Code\Code.exe".into(),
            disk_read_total: 120 * MB,
            disk_write_total: 42 * MB,
            icon: p("i-app-vscode"),
            cpu: 5.8,
            ram: 440 * MB,
            disk_read_bps: 512 * 1024,
            disk_write_bps: 128 * 1024,
            net_bps: 0,
            gpu: 1.2,
            threads: 22,
            handles: 640,
            has_window: false,
            hung: false,
            in_windows: false,
            critical: false,
            eco: true,
            elevated: false,
            priority: Some(ProcPriority::BelowNormal),
            ports: vec![],
        },
        TaskProc {
            pid: 4204,
            ppid: 4188,
            start: 10_400,
            started_unix: sample::NOW - 2 * 3_600 - 15 * 60,
            name: "rust-analyzer".into(),
            exe: "rust-analyzer.exe".into(),
            path: r"C:\Users\ban\.cargo\bin\rust-analyzer.exe".into(),
            disk_read_total: 120 * MB,
            disk_write_total: 42 * MB,
            icon: pilune_platform::procs::program_icon(),
            cpu: 28.6,
            ram: 1_120 * MB,
            disk_read_bps: 14 * MB,
            disk_write_bps: 3 * MB,
            net_bps: 0,
            gpu: 0.0,
            threads: 16,
            handles: 520,
            has_window: false,
            hung: false,
            in_windows: false,
            critical: false,
            eco: false,
            elevated: false,
            priority: Some(ProcPriority::Normal),
            ports: vec![],
        },
        // Ứng dụng đang treo (badge Không phản hồi).
        TaskProc {
            pid: 5100,
            ppid: 1000,
            start: 20_000,
            started_unix: sample::NOW - 54 * 60,
            name: "Microsoft Edge".into(),
            exe: "msedge.exe".into(),
            path: r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe".into(),
            disk_read_total: 120 * MB,
            disk_write_total: 42 * MB,
            icon: p("i-app-edge"),
            cpu: 18.2,
            ram: 1_380 * MB,
            disk_read_bps: 4 * MB,
            disk_write_bps: 2 * MB,
            net_bps: 0,
            gpu: 9.8,
            threads: 48,
            handles: 1_890,
            has_window: true,
            hung: true,
            in_windows: false,
            critical: false,
            eco: false,
            elevated: false,
            priority: Some(ProcPriority::Normal),
            ports: vec![],
        },
        // Ứng dụng có nhãn rò rỉ handle (sẽ được bơm tăng dần 10 phút).
        TaskProc {
            pid: 5300,
            ppid: 1000,
            start: 22_000,
            started_unix: sample::NOW - 40 * 60,
            name: "T3 Code".into(),
            exe: "T3Code.exe".into(),
            path: r"C:\Users\ban\AppData\Local\Programs\T3Code\T3Code.exe".into(),
            disk_read_total: 120 * MB,
            disk_write_total: 42 * MB,
            icon: p("i-app-t3"),
            cpu: 4.5,
            ram: 520 * MB,
            disk_read_bps: 256 * 1024,
            disk_write_bps: 64 * 1024,
            net_bps: 0,
            gpu: 1.5,
            threads: 26,
            handles: 6_400,
            has_window: true,
            hung: false,
            in_windows: false,
            critical: false,
            eco: false,
            elevated: false,
            priority: Some(ProcPriority::AboveNormal),
            ports: vec![ProcPort { proto: PortProto::Tcp, port: 3000 }],
        },
        // Chạy nền có quyền quản trị + chế độ Tiết kiệm.
        TaskProc {
            pid: 6200,
            ppid: 1000,
            start: 30_000,
            started_unix: sample::NOW - 4 * 3_600,
            name: "Docker Desktop Backend".into(),
            exe: "com.docker.backend.exe".into(),
            path: r"C:\Program Files\Docker\Docker\resources\com.docker.backend.exe".into(),
            disk_read_total: 120 * MB,
            disk_write_total: 42 * MB,
            icon: p("t-docker"),
            cpu: 3.1,
            ram: 610 * MB,
            disk_read_bps: 1_500 * 1024,
            disk_write_bps: 900 * 1024,
            net_bps: 0,
            gpu: 0.0,
            threads: 31,
            handles: 980,
            has_window: false,
            hung: false,
            in_windows: false,
            critical: false,
            eco: true,
            elevated: true,
            priority: Some(ProcPriority::Normal),
            ports: vec![ProcPort { proto: PortProto::Tcp, port: 2375 }],
        },
        // Tiến trình hệ thống quan trọng (được bảo vệ).
        TaskProc {
            pid: 880,
            ppid: 600,
            start: 500,
            started_unix: sample::NOW - 10 * 3_600,
            name: "Desktop Window Manager".into(),
            exe: "dwm.exe".into(),
            path: r"C:\Windows\System32\dwm.exe".into(),
            disk_read_total: 120 * MB,
            disk_write_total: 42 * MB,
            icon: pilune_platform::procs::program_icon(),
            cpu: 2.1,
            ram: 165 * MB,
            disk_read_bps: 0,
            disk_write_bps: 0,
            net_bps: 0,
            gpu: 4.6,
            threads: 19,
            handles: 820,
            has_window: false,
            hung: false,
            in_windows: true,
            critical: true,
            eco: false,
            elevated: true,
            priority: Some(ProcPriority::High),
            ports: vec![],
        },
        TaskProc {
            pid: 940,
            ppid: 600,
            start: 600,
            started_unix: sample::NOW - 10 * 3_600,
            name: "Service Host: Local System".into(),
            exe: "svchost.exe".into(),
            path: r"C:\Windows\System32\svchost.exe".into(),
            disk_read_total: 120 * MB,
            disk_write_total: 42 * MB,
            icon: pilune_platform::procs::program_icon(),
            cpu: 0.8,
            ram: 64 * MB,
            disk_read_bps: 32 * 1024,
            disk_write_bps: 16 * 1024,
            net_bps: 0,
            gpu: 0.0,
            threads: 14,
            handles: 430,
            has_window: false,
            hung: false,
            in_windows: true,
            critical: false,
            eco: false,
            elevated: true,
            priority: Some(ProcPriority::Normal),
            ports: vec![ProcPort { proto: PortProto::Udp, port: 5353 }],
        },
    ]
}

fn sample_perf() -> PerfSnapshot {
    let cores: Vec<CpuCore> = (0..16)
        .map(|i| {
            let kind = if i < 8 { CoreKind::Performance } else { CoreKind::Efficiency };
            let usage = match i {
                0 => 64,
                1 => 48,
                2 => 52,
                3 => 36,
                4 => 41,
                5 => 29,
                6 => 33,
                7 => 22,
                8 => 19,
                9 => 24,
                10 => 15,
                11 => 18,
                12 => 11,
                13 => 14,
                14 => 9,
                _ => 12,
            };
            CpuCore { id: i, kind, usage }
        })
        .collect();
    PerfSnapshot {
        cpu: CpuPerf {
            name: "Intel Core Ultra 7 155H".into(),
            usage: 31,
            mhz: 3_840,
            max_mhz: 4_800,
            processes: 284,
            threads: 3_912,
            handles: 118_420,
            uptime_secs: 2 * 86_400 + 5 * 3_600 + 24 * 60,
            temp: Some(54),
            has_hybrid: true,
            cores,
        },
        ram: RamPerf {
            total: 32 * GB,
            used: 18 * GB + 420 * MB,
            standby: 7 * GB + 260 * MB,
            free: 6 * GB + 344 * MB,
            commit_used: 24 * GB + 100 * MB,
            commit_limit: 38 * GB,
            speed_mts: 5_600,
            slots_used: 2,
            slots_total: 2,
            mem_type: "DDR5".into(),
        },
        disks: vec![
            DiskPerf {
                id: 0,
                name: "Ổ đĩa 0 (C:)".into(),
                letters: vec!["C:".into()],
                busy: 24.5,
                read_bps: 148 * MB,
                write_bps: 42 * MB,
                latency_ms: 1.4,
                free: 342 * GB,
                total: 1_000 * GB,
            },
            DiskPerf {
                id: 1,
                name: "Ổ đĩa 1 (E:)".into(),
                letters: vec!["E:".into()],
                busy: 6.2,
                read_bps: 18 * MB,
                write_bps: 9 * MB,
                latency_ms: 0.7,
                free: 620 * GB,
                total: 2_000 * GB,
            },
        ],
        nets: vec![NetPerf {
            luid: 101,
            name: "Wi-Fi".into(),
            desc: "Intel Wi-Fi 6E AX211 160MHz".into(),
            recv_bps: 12 * MB + 400 * 1024,
            sent_bps: MB + 800 * 1024,
            rx_total: 4 * GB + 210 * MB,
            tx_total: 820 * MB,
            link_bps: 1_200_000_000,
            ipv4: "192.168.1.42".into(),
            gateway: "192.168.1.1".into(),
            dns: vec!["1.1.1.1".into(), "8.8.8.8".into()],
        }],
        gpus: vec![
            GpuPerf {
                name: "NVIDIA GeForce RTX 4070 Laptop GPU".into(),
                usage: 22,
                mem_used: 2 * GB + 450 * MB,
                mem_total: 8 * GB,
                temp: Some(58),
            },
            GpuPerf {
                name: "Intel Arc Graphics".into(),
                usage: 7,
                mem_used: 410 * MB,
                mem_total: 16 * GB,
                temp: None,
            },
        ],
    }
}

fn setup_taskmgr_app(ink: &Ink) -> App {
    let mut app = sample::app(&|name| sample_pic(ink, name));
    app.home_dir = r"C:\Users\ban".into();
    app.on(1_000, Msg::Do(0, Action::TaskMgr(Do::Open { select: None })));

    // Bơm 60 mẫu (11 phút rải đều) để đồ thị 60 giây đầy khung và kích hoạt cảnh báo rò rỉ handle.
    let base_procs = sample_task_procs(ink);
    let base_perf = sample_perf();
    let base_t = 10_000u64;
    for step in 0..60u64 {
        let now = base_t + step * (HANDLE_LEAK_WINDOW_MS / 50);
        let mut procs = base_procs.clone();
        // T3 Code (PID 5300) tăng đều từ 3.400 lên 6.940 handle trong ~12 phút.
        if let Some(t3) = procs.iter_mut().find(|p| p.pid == 5300) {
            t3.handles = 3_400 + (step as u32) * 60;
        }
        let phase = step as f32 * 0.24;
        let wave = (phase.sin() * 11.0 + (phase * 0.43).cos() * 5.0).round() as i32;
        let cpu = (34 + wave).clamp(10, 92) as u8;
        let gpu = (24 + wave / 2).clamp(6, 88) as u8;
        let mut perf = base_perf.clone();
        perf.cpu.usage = cpu;
        perf.gpus[0].usage = gpu;
        perf.disks[0].busy = (26.0 + wave as f32 * 0.9).clamp(3.0, 92.0);
        perf.nets[0].recv_bps = (((11.0 + (phase.sin() * 5.0).abs()) * MB as f32) as u64) + 400 * 1024;
        let summary = SummaryTick {
            cpu,
            ram_pct: (56 + (step % 4) as u8).min(64),
            ram_used: perf.ram.used,
            ram_total: perf.ram.total,
            disk_bps: perf.disks[0].read_bps + perf.disks[0].write_bps,
            disk_busy: perf.disks[0].busy.round() as u8,
            net_bps: perf.nets[0].recv_bps + perf.nets[0].sent_bps,
            gpu: Some(gpu),
        };
        app.on(
            now,
            Msg::Event(Event::TaskMgr(Data::Snapshot {
                self_pid: 99_999,
                list: procs,
                summary,
                net_supported: false,
                perf: Some(Box::new(perf)),
            })),
        );
    }

    // Đồng bộ chiều cao khung danh sách cho cửa sổ 980×660.
    let vh = view::taskmgr::list_viewport_height(view::taskmgr::SIZE.1, false);
    app.on(1_000_000, Msg::Do(0, Action::TaskMgr(Do::SetViewport(vh))));
    app
}

fn render_tm(ink: &Ink, app: &App) -> Node<Action> {
    let tm = app.taskmgr.as_ref().expect("taskmgr phải đang mở");
    let f = frames::taskmgr(&Cx::new(app, 0, ink), tm);
    f.content.fill(f.fill)
}

#[test]
fn taskmgr_all_views_and_reference_settings_render_cleanly() {
    let ink = Ink::new().unwrap();
    let mut app = setup_taskmgr_app(&ink);
    let vscode = ProcKey { pid: 4120, start: 10_000 };
    let edge = ProcKey { pid: 5100, start: 20_000 };
    let t3 = ProcKey { pid: 5300, start: 22_000 };

    // 1. Trang Tiến trình: Theo app (bung VS Code, hiện đủ nhãn Không phản hồi, Tiết kiệm, Quản trị, rò rỉ handle).
    app.on(1_000_100, Msg::Do(0, Action::TaskMgr(Do::ToggleExpand(vscode))));
    let n_grouped = render_tm(&ink, &app);
    let laid_grouped = look("tasks-by-app", &ink, &n_grouped, true);
    assert_eq!((laid_grouped.rect.w, laid_grouped.rect.h), view::taskmgr::SIZE);
    let mut t_grouped = vec![];
    collect_texts(&n_grouped, &mut t_grouped);
    let joined = t_grouped.join("|");
    for want in [
        "Tác vụ",
        "Tiến trình",
        "Hiệu năng",
        "Theo app",
        "Cây",
        "Danh sách",
        "Visual Studio Code",
        "Không phản hồi",
        "Tiết kiệm",
        "Quản trị",
        "Số handle tăng liên tục",
    ] {
        assert!(joined.contains(want), "thiếu `{want}` ở tac-vu-theo-app: {joined}");
    }

    // 2. Trang Tiến trình: Cây.
    app.on(1_000_200, Msg::Do(0, Action::TaskMgr(Do::ViewMode(ViewMode::Tree))));
    let n_tree = render_tm(&ink, &app);
    let laid_tree = look("tasks-tree", &ink, &n_tree, true);
    assert_eq!((laid_tree.rect.w, laid_tree.rect.h), view::taskmgr::SIZE);

    // 3. Trang Tiến trình: Danh sách phẳng.
    app.on(1_000_300, Msg::Do(0, Action::TaskMgr(Do::ViewMode(ViewMode::Flat))));
    let n_flat = render_tm(&ink, &app);
    let laid_flat = look("tasks-list", &ink, &n_flat, true);
    assert_eq!((laid_flat.rect.w, laid_flat.rect.h), view::taskmgr::SIZE);

    // 4. Khung chi tiết 300 px đang mở (có chữ ký số, cổng mở, dòng lệnh, ưu tiên, Tiết kiệm).
    app.on(1_000_400, Msg::Do(0, Action::TaskMgr(Do::ViewMode(ViewMode::Grouped))));
    app.on(1_000_410, Msg::Do(0, Action::TaskMgr(Do::RowClick { key: vscode, ctrl: false, shift: false })));
    let fx = app.on(1_000_420, Msg::Do(0, Action::TaskMgr(Do::ToggleDetail)));
    let seq = fx
        .iter()
        .find_map(|e| match e {
            Effect::TaskMgr(Ask::Inspect { seq, .. }) => Some(*seq),
            _ => None,
        })
        .unwrap_or(1);
    app.on(
        1_000_430,
        Msg::Event(Event::TaskMgr(Data::Inspected {
            seq,
            info: ProcInspect {
                key: vscode,
                cmdline: Some(
                    r#""C:\Users\ban\AppData\Local\Programs\Microsoft VS Code\Code.exe" --reuse-window E:\du-an\pilune"#
                        .into(),
                ),
                signature: SigInfo::Signed("Microsoft Corporation".into()),
            },
        })),
    );
    let n_detail = render_tm(&ink, &app);
    let laid_detail = look("tasks-detail", &ink, &n_detail, true);
    assert_eq!((laid_detail.rect.w, laid_detail.rect.h), view::taskmgr::SIZE);
    let mut t_detail = vec![];
    collect_texts(&n_detail, &mut t_detail);
    let detail_joined = t_detail.join("|");
    for want in ["Microsoft Corporation", "TCP :5173", "TCP :9222", "Dòng lệnh", "Mức ưu tiên"] {
        assert!(detail_joined.contains(want), "thiếu `{want}` ở tac-vu-chi-tiet");
    }

    // 5. Đang tìm theo cổng :5173.
    app.on(1_000_500, Msg::Do(0, Action::TaskMgr(Do::CloseDetail)));
    app.on(1_000_510, Msg::Do(0, Action::TaskMgr(Do::Query(":5173".into()))));
    let n_search = render_tm(&ink, &app);
    look("tasks-search", &ink, &n_search, true);
    let mut t_search = vec![];
    collect_texts(&n_search, &mut t_search);
    assert!(t_search.iter().any(|s| s.contains("Visual Studio Code")));
    assert!(!t_search.iter().any(|s| s.contains("Microsoft Edge")));

    // 6. Chọn nhiều dòng + menu chuột phải mở kèm menu con Ưu tiên.
    app.on(1_000_600, Msg::Do(0, Action::TaskMgr(Do::ClearQuery)));
    app.on(1_000_610, Msg::Do(0, Action::TaskMgr(Do::RowClick { key: vscode, ctrl: false, shift: false })));
    app.on(1_000_620, Msg::Do(0, Action::TaskMgr(Do::RowClick { key: edge, ctrl: true, shift: false })));
    app.on(1_000_630, Msg::Do(0, Action::TaskMgr(Do::RowClick { key: t3, ctrl: true, shift: false })));
    app.on(1_000_640, Msg::Do(0, Action::TaskMgr(Do::OpenContextMenu { key: vscode, row_idx: 1 })));
    app.on(1_000_650, Msg::Do(0, Action::TaskMgr(Do::ContextSub(Some(ContextSub::Priority)))));
    let n_menu = render_tm(&ink, &app);
    let l_menu = look("tasks-multi-select-menu", &ink, &n_menu, false);
    menu_gets_clicks("tasks-multi-select-menu", &n_menu, &l_menu, &["Kết thúc (3)", "Tiết kiệm", "Ưu tiên", "Mở vị trí file", "Chép", "Tìm trên web", "Thấp", "Cao"]);
    let mut t_menu = vec![];
    collect_texts(&n_menu, &mut t_menu);
    let menu_joined = t_menu.join("|");
    for want in ["Đã chọn 3", "Kết thúc (3)", "Kết thúc cả cây", "Thấp", "Thường", "Cao"] {
        assert!(menu_joined.contains(want), "thiếu `{want}` ở tac-vu-chon-nhieu-menu");
    }

    // 7. Thanh xác nhận kết thúc cả cây (báo số tiến trình).
    app.on(1_000_700, Msg::Do(0, Action::TaskMgr(Do::CloseContextMenu)));
    app.on(1_000_710, Msg::Do(0, Action::TaskMgr(Do::KillTree(vscode))));
    let vh_confirm = view::taskmgr::list_viewport_height(view::taskmgr::SIZE.1, true);
    app.on(1_000_715, Msg::Do(0, Action::TaskMgr(Do::SetViewport(vh_confirm))));
    let n_confirm = render_tm(&ink, &app);
    look("tasks-confirm-off", &ink, &n_confirm, true);
    let mut t_confirm = vec![];
    collect_texts(&n_confirm, &mut t_confirm);
    assert!(
        t_confirm.iter().any(|s| s.contains("Kết thúc cả cây (3 tiến trình)?")),
        "thiếu câu xác nhận kết thúc cây: {t_confirm:?}"
    );
    app.on(1_000_720, Msg::Do(0, Action::TaskMgr(Do::CancelKill)));

    // 8–12. Trang Hiệu năng: CPU (P/E), RAM, Ổ đĩa, Mạng, GPU.
    app.on(1_000_800, Msg::Do(0, Action::TaskMgr(Do::Page(Page::Performance))));
    let perf_cases = [
        ("tasks-performance-cpu", PerfTarget::Cpu, &["Intel Core Ultra 7 155H", "P · Nhân mạnh", "E · Nhân tiết kiệm"][..]),
        ("tasks-performance-ram", PerfTarget::Ram, &["5600 MT/s", "2 / 2 khe", "Đang dùng", "Để sẵn"]),
        ("tasks-performance-disk", PerfTarget::Disk(0), &["Ổ đĩa 0 (C:)", "Độ trễ trung bình", "Còn trống"]),
        ("tasks-performance-network", PerfTarget::Net(0), &["Wi-Fi", "192.168.1.42", "1.1.1.1"]),
        ("tasks-performance-gpu", PerfTarget::Gpu(0), &["NVIDIA GeForce RTX 4070 Laptop GPU", "58°C"]),
    ];
    for (name, target, musts) in perf_cases {
        app.on(1_000_810, Msg::Do(0, Action::TaskMgr(Do::PerfSelect(target))));
        let n = render_tm(&ink, &app);
        let laid = look(name, &ink, &n, true);
        assert_eq!((laid.rect.w, laid.rect.h), view::taskmgr::SIZE, "{name}");
        let mut txts = vec![];
        collect_texts(&n, &mut txts);
        let joined = txts.join("|");
        for want in musts {
            assert!(joined.contains(want), "{name}: thiếu `{want}`");
        }
    }

    // 13. Cửa sổ thấp 520 px (màn hình 1366×576 -> window_size ra 980×520).
    app.on(1_000_900, Msg::Do(0, Action::TaskMgr(Do::Page(Page::Processes))));
    app.monitors[0].rect.h = 576;
    app.monitors[0].scale = 1.0;
    let short_size = view::taskmgr::window_size(&Cx::new(&app, 0, &ink));
    assert_eq!(short_size, (980.0, 520.0));
    let vh_short = view::taskmgr::list_viewport_height(short_size.1, false);
    app.on(1_000_910, Msg::Do(0, Action::TaskMgr(Do::SetViewport(vh_short))));
    let n_short = render_tm(&ink, &app);
    let laid_short = look("tasks-short-520", &ink, &n_short, true);
    assert_eq!((laid_short.rect.w, laid_short.rect.h), (980.0, 520.0));

    // 14. Ảnh Cài đặt tham khảo (đặt cạnh để soi sự đồng nhất phong cách + kiểm tra mục Ctrl+Shift+Esc).
    app.monitors[0].rect.h = 1080;
    let s = Settings { tab: SetTab::Keys, hello: false, ..Settings::default() };
    let sf = frames::settings(&Cx::new(&app, 0, &ink), &s);
    let sn = sf.content.fill(sf.fill);
    let sl = look("settings-reference", &ink, &sn, false);
    assert_eq!((sl.rect.w, sl.rect.h), view::settings::SIZE);
    let mut s_texts = vec![];
    collect_texts(&sn, &mut s_texts);
    for want in ["Trình quản lý tác vụ", "Tắt thì mở Task Manager của Windows", "Esc"] {
        assert!(
            s_texts.iter().any(|t| t == want),
            "Cài đặt -> Start thiếu `{want}`"
        );
    }
}

fn make_mock_procs(count: usize) -> Vec<TaskProc> {
    (0..count)
        .map(|i| {
            let pid = 2_000 + i as u32;
            TaskProc {
                pid,
                ppid: if i > 0 && i % 5 != 0 { 2_000 + (i - 1) as u32 } else { 1000 },
                start: 50_000 + i as u64,
                started_unix: sample::NOW - 600,
                name: format!("Tiến trình mẫu {i:04}"),
                exe: format!("mock_{i:04}.exe"),
                path: format!(r"C:\Tools\Mock\mock_{i:04}.exe"),
                disk_read_total: 120 * MB,
            disk_write_total: 42 * MB,
                icon: None,
                cpu: ((count - i) as f32) * 0.04,
                ram: (20 + (i as u64 % 400)) * MB,
                disk_read_bps: (i as u64 % 32) * 64 * 1024,
                disk_write_bps: (i as u64 % 16) * 32 * 1024,
                net_bps: 0,
                gpu: if i % 20 == 0 { 1.5 } else { 0.0 },
                threads: 4 + (i as u32 % 16),
                handles: 120 + (i as u32 % 300),
                has_window: i % 15 == 0,
                hung: false,
                in_windows: i % 9 == 0,
                critical: false,
                eco: i % 17 == 0,
                elevated: i % 23 == 0,
                priority: Some(ProcPriority::Normal),
                ports: vec![],
            }
        })
        .collect()
}

fn count_vlist_rows(node: &Node<Action>) -> usize {
    fn find_vlist(n: &Node<Action>) -> Option<&Node<Action>> {
        if n.key == Some(Key::of("tm-vlist")) {
            return Some(n);
        }
        if let Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) = &n.kind {
            for c in k {
                if let Some(found) = find_vlist(c) {
                    return Some(found);
                }
            }
        }
        None
    }
    let vlist = find_vlist(node).expect("phải có khung tm-vlist");
    match &vlist.kind {
        Kind::Col(kids) => kids.len(),
        _ => 0,
    }
}

#[test]
fn virtual_list_2000_rows_and_layer_diff_only_repaints_changed_row() {
    let ink = Ink::new().unwrap();
    let mut app = sample::app(&|name| sample_pic(&ink, name));
    app.on(1_000, Msg::Do(0, Action::TaskMgr(Do::Open { select: None })));
    app.on(1_010, Msg::Do(0, Action::TaskMgr(Do::ViewMode(ViewMode::Flat))));
    let vh = view::taskmgr::list_viewport_height(view::taskmgr::SIZE.1, false);
    app.on(1_020, Msg::Do(0, Action::TaskMgr(Do::SetViewport(vh))));

    let procs = make_mock_procs(2_000);
    let summary = SummaryTick {
        cpu: 24,
        ram_pct: 52,
        ram_used: 16 * GB,
        ram_total: 32 * GB,
        disk_bps: 4 * MB,
        disk_busy: 8,
        net_bps: 256 * 1024,
        gpu: Some(9),
    };
    app.on(
        2_000,
        Msg::Event(Event::TaskMgr(Data::Snapshot {
            self_pid: 99_999,
            list: procs.clone(),
            summary,
            net_supported: false,
            perf: None,
        })),
    );

    // 1. Với 2.000 tiến trình, cây giao diện chỉ dựng đúng cửa sổ nhìn thấy + overscan (<= 20 nút, không phải 2.000).
    let node1 = render_tm(&ink, &app);
    let rendered_rows = count_vlist_rows(&node1);
    let max_expected = (vh / ROW_H).ceil() as usize + OVERSCAN_ROWS;
    assert!(
        rendered_rows <= max_expected && rendered_rows >= 8,
        "danh sách ảo phải dựng <= {max_expected} dòng, thực tế dựng {rendered_rows}"
    );

    // Ghi lại tập khoá của các dòng đang hiện.
    let tm = app.taskmgr.as_ref().unwrap();
    let vw1 = tm.virtual_window(vh);
    let row_keys: HashSet<Key> = tm.rows()[vw1.start..vw1.end]
        .iter()
        .map(|r| Key::at("tm-row", r.row_id))
        .collect();

    // 2. So sánh layer::diff: dữ liệu giống hệt -> 0 Repaint toàn cửa sổ.
    let laid1 = layout(&ink, &node1, view::taskmgr::SIZE.0, view::taskmgr::SIZE.1);
    let tree1 = layer::extract(Key::of("taskmgr"), &node1, &laid1);
    let same_ops = layer::diff(&tree1, &tree1);
    assert!(same_ops.is_empty(), "frame y hệt không được phát op vẽ lại: {same_ops:?}");

    // 3. Đổi CPU của ĐÚNG 1 tiến trình đang hiện (không đổi thứ tự, giữ summary y hệt để tách riêng lớp dòng).
    let mut procs2 = procs.clone();
    procs2[1].cpu += 0.2;
    app.on(
        2_500,
        Msg::Event(Event::TaskMgr(Data::Snapshot {
            self_pid: 99_999,
            list: procs2,
            summary,
            net_supported: false,
            perf: None,
        })),
    );
    let node2 = render_tm(&ink, &app);
    let laid2 = layout(&ink, &node2, view::taskmgr::SIZE.0, view::taskmgr::SIZE.1);
    let tree2 = layer::extract(Key::of("taskmgr"), &node2, &laid2);
    let diff_ops = layer::diff(&tree1, &tree2);
    let repainted_rows: Vec<Key> = diff_ops
        .iter()
        .filter_map(|op| match op {
            LayerOp::Repaint { key, .. } if row_keys.contains(key) => Some(*key),
            _ => None,
        })
        .collect();
    assert_eq!(
        repainted_rows.len(),
        1,
        "đổi 1 dòng phải chỉ vẽ lại đúng 1 lớp tm-row, thực tế: {repainted_rows:?} (all ops: {diff_ops:?})"
    );

    // 4. Cuộn xuống tận cùng danh sách 2.000 dòng -> thấy tiến trình cuối cùng và thanh cuộn chạm đáy.
    app.on(3_000, Msg::Do(0, Action::TaskMgr(Do::ScrollTo(999_999.0))));
    let tm_end = app.taskmgr.as_ref().unwrap();
    let vw_end = tm_end.virtual_window(vh);
    assert_eq!(vw_end.end, 2_000);
    assert!((vw_end.thumb_y + vw_end.thumb_h - vh).abs() <= 0.5);
    let node_end = render_tm(&ink, &app);
    assert!(count_vlist_rows(&node_end) <= max_expected);
    let mut end_texts = vec![];
    collect_texts(&node_end, &mut end_texts);
    assert!(
        end_texts.iter().any(|s| s == "Tiến trình mẫu 1999"),
        "cuộn cuối danh sách phải hiện dòng thứ 2.000"
    );
}

#[test]
fn hover_400_processes_keeps_layers_unchanged() {
    use windows::Win32::System::{Threading::GetCurrentThread, WindowsProgramming::QueryThreadCycleTime};
    fn cycles() -> u64 {
        let mut n = 0;
        // SAFETY: Chỉ đọc chu kỳ luồng thử.
        unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut n).unwrap() };
        n
    }

    let ink = Ink::new().unwrap();
    let mut app = sample::app(&|name| sample_pic(&ink, name));
    let (w, h) = view::taskmgr::SIZE;
    let vh = view::taskmgr::list_viewport_height(h, false);
    for action in [Do::Open { select: None }, Do::ViewMode(ViewMode::Flat), Do::SetViewport(vh)] {
        app.on(1_000, Msg::Do(0, Action::TaskMgr(action)));
    }
    app.on(2_000, Msg::Event(Event::TaskMgr(Data::Snapshot {
        self_pid: 99_999, list: make_mock_procs(400), net_supported: false, perf: None,
        summary: SummaryTick {
            cpu: 24, ram_pct: 52, ram_used: 16 * GB, ram_total: 32 * GB,
            disk_bps: 4 * MB, disk_busy: 8, net_bps: 256 * 1024, gpu: Some(9),
        },
    })));
    let tree = |app: &App| {
        let node = render_tm(&ink, app);
        let laid = layout(&ink, &node, w, h);
        layer::extract(Key::of("taskmgr"), &node, &laid)
    };
    let base = tree(&app);
    // So hai đường xử lý cùng chuỗi sang dòng và rời bảng. Lớp phủ do Win quản lý riêng.
    for _ in 0..5 {
        for rebuild in [true, false] {
            let start = cycles();
            for i in 0..40 {
                let on = i % 10 != 9;
                let fx = app.on(2_000, Msg::Do(0, Action::TaskMgr(Do::HoverTable(on))));
                assert!(fx.is_empty());
                assert_eq!(app.taskmgr.as_ref().unwrap().hovered, on);
                if rebuild {
                    assert!(layer::diff(&base, &tree(&app)).is_empty());
                }
            }
            eprintln!("hover rebuild={rebuild} cycles={}", cycles() - start);
        }
    }
}

#[test]
fn benchmark_400_and_2000_mock_processes_ui_and_core() {
    let ink = Ink::new().unwrap();
    let vh = view::taskmgr::list_viewport_height(view::taskmgr::SIZE.1, false);
    let perf = sample_perf();
    let summary = SummaryTick {
        cpu: 28,
        ram_pct: 55,
        ram_used: 17 * GB,
        ram_total: 32 * GB,
        disk_bps: 6 * MB,
        disk_busy: 12,
        net_bps: 512 * 1024,
        gpu: Some(15),
    };

    for count in [400usize, 2_000usize] {
        let mut app = sample::app(&|name| sample_pic(&ink, name));
        app.on(1_000, Msg::Do(0, Action::TaskMgr(Do::Open { select: None })));
        app.on(1_010, Msg::Do(0, Action::TaskMgr(Do::ViewMode(ViewMode::Flat))));
        app.on(1_020, Msg::Do(0, Action::TaskMgr(Do::SetViewport(vh))));

        let procs = make_mock_procs(count);
        app.on(
            2_000,
            Msg::Event(Event::TaskMgr(Data::Snapshot {
                self_pid: 99_999,
                list: procs.clone(),
                summary,
                net_supported: false,
                perf: Some(Box::new(perf.clone())),
            })),
        );
        let base_node = render_tm(&ink, &app);
        let base_laid = layout(&ink, &base_node, view::taskmgr::SIZE.0, view::taskmgr::SIZE.1);
        let mut prev_tree = layer::extract(Key::of("taskmgr"), &base_node, &base_laid);

        let mut ingest_ms = Vec::new();
        let mut frame_ms = Vec::new();
        for i in 0..7u64 {
            let mut p = procs.clone();
            p[0].cpu = 80.0 + (i as f32) * 0.3;
            let t0 = Instant::now();
            app.on(
                3_000 + i * 1_000,
                Msg::Event(Event::TaskMgr(Data::Snapshot {
                    self_pid: 99_999,
                    list: p,
                    summary,
                    net_supported: false,
                    perf: None,
                })),
            );
            ingest_ms.push(t0.elapsed().as_secs_f64() * 1000.0);

            let t1 = Instant::now();
            let node = render_tm(&ink, &app);
            let laid = layout(&ink, &node, view::taskmgr::SIZE.0, view::taskmgr::SIZE.1);
            let tree = layer::extract(Key::of("taskmgr"), &node, &laid);
            let _ops = layer::diff(&prev_tree, &tree);
            frame_ms.push(t1.elapsed().as_secs_f64() * 1000.0);
            prev_tree = tree;
        }

        let t_sort = Instant::now();
        app.on(20_000, Msg::Do(0, Action::TaskMgr(Do::Sort(SortCol::Ram))));
        let n_sort = render_tm(&ink, &app);
        let _ = layout(&ink, &n_sort, view::taskmgr::SIZE.0, view::taskmgr::SIZE.1);
        let sort_ms = t_sort.elapsed().as_secs_f64() * 1000.0;

        let t_switch = Instant::now();
        app.on(21_000, Msg::Do(0, Action::TaskMgr(Do::Page(Page::Performance))));
        let n_perf = render_tm(&ink, &app);
        let _ = layout(&ink, &n_perf, view::taskmgr::SIZE.0, view::taskmgr::SIZE.1);
        let switch_ms = t_switch.elapsed().as_secs_f64() * 1000.0;

        ingest_ms.sort_by(f64::total_cmp);
        frame_ms.sort_by(f64::total_cmp);
        println!(
            "DO_TAC_VU_UI: count={count} ingest_med={:.2}ms frame_diff_med={:.2}ms sort={:.2}ms switch_perf={:.2}ms",
            ingest_ms[ingest_ms.len() / 2],
            frame_ms[frame_ms.len() / 2],
            sort_ms,
            switch_ms
        );
        // Ngưỡng bảo vệ rộng rãi trên bản debug (bản release sẽ nhanh hơn nhiều lần).
        assert!(sort_ms < 250.0, "đổi sắp xếp {count} tiến trình quá chậm: {sort_ms:.2}ms");
        assert!(switch_ms < 250.0, "chuyển sang Hiệu năng quá chậm: {switch_ms:.2}ms");
    }
}

fn sample_history_store() -> HistoryStore {
    let mut store = HistoryStore::new();
    let now = sample::NOW;
    // Nạp dữ liệu 7 ngày trước (gộp 10 phút) + mốc tắt máy + 1 giờ gần nhất có máy ngủ và đỉnh lag CPU.
    let old_start = now - 5 * 86_400;
    for i in 0..12i64 {
        let ts = old_start + i * 60;
        store.push_sample(
            RawHistorySample {
                ts,
                cpu_x10: 260 + (i as u16) * 20,
                ram_pct_x10: 540,
                ram_used_mb: 17_500,
                ram_total_mb: 32_768,
                disk_kbs: 3_400,
                disk_busy_x10: 90,
                gpu_x10: Some(150),
                top_cpu: vec![
                    TopApp { name: "rust-analyzer.exe".into(), value: 180 },
                    TopApp { name: "Code.exe".into(), value: 95 },
                    TopApp { name: "msedge.exe".into(), value: 60 },
                ],
                top_ram: vec![
                    TopApp { name: "msedge.exe".into(), value: 1_400_000 },
                    TopApp { name: "Code.exe".into(), value: 1_100_000 },
                ],
                top_disk: vec![TopApp { name: "cargo.exe".into(), value: 2_800 }],
                top_gpu: vec![TopApp { name: "msedge.exe".into(), value: 110 }],
            },
            Some(old_start - 3_600),
        );
    }
    // 1 giờ gần nhất (60 phút), có khoảng ngủ máy ở phút 18..26 và đợt lag CPU ở phút 42.
    let hour_start = now - 58 * 60;
    for m in 0..58i64 {
        if (18..=25).contains(&m) {
            continue;
        }
        let ts = hour_start + m * 60;
        let spike = m == 42 || m == 43;
        let cpu = if spike { 865 } else { 210 + ((m * 17) % 240) as u16 };
        let disk = if spike { 28_500 } else { 900 + ((m * 31) % 3_500) as u32 };
        let gpu = if spike { 420 } else { 110 + ((m * 13) % 180) as u16 };
        let boot = if m == 0 { Some(hour_start - 300) } else { Some(hour_start - 3_600) };
        store.push_sample(
            RawHistorySample {
                ts,
                cpu_x10: cpu,
                ram_pct_x10: if spike { 710 } else { 580 + (m % 5) as u16 * 8 },
                ram_used_mb: if spike { 22_800 } else { 18_600 },
                ram_total_mb: 32_768,
                disk_kbs: disk,
                disk_busy_x10: if spike { 620 } else { 80 },
                gpu_x10: Some(gpu),
                top_cpu: vec![
                    TopApp { name: "rust-analyzer".into(), value: if spike { 465 } else { 110 } },
                    TopApp { name: "Visual Studio Code".into(), value: if spike { 182 } else { 64 } },
                    TopApp { name: "Microsoft Edge".into(), value: 94 },
                    TopApp { name: "Docker Desktop".into(), value: 48 },
                    TopApp { name: "T3 Code".into(), value: 32 },
                ],
                top_ram: vec![
                    TopApp { name: "Microsoft Edge".into(), value: 1_850_000 },
                    TopApp { name: "Visual Studio Code".into(), value: 1_240_000 },
                    TopApp { name: "rust-analyzer".into(), value: 1_120_000 },
                    TopApp { name: "Docker Desktop".into(), value: 680_000 },
                    TopApp { name: "T3 Code".into(), value: 520_000 },
                ],
                top_disk: vec![
                    TopApp { name: "cargo.exe".into(), value: if spike { 19_200 } else { 420 } },
                    TopApp { name: "Visual Studio Code".into(), value: 2_600 },
                    TopApp { name: "Docker Desktop".into(), value: 1_400 },
                    TopApp { name: "Microsoft Edge".into(), value: 850 },
                    TopApp { name: "T3 Code".into(), value: 310 },
                ],
                top_gpu: vec![
                    TopApp { name: "Microsoft Edge".into(), value: 215 },
                    TopApp { name: "Visual Studio Code".into(), value: 98 },
                    TopApp { name: "Desktop Window Manager".into(), value: 54 },
                    TopApp { name: "T3 Code".into(), value: 24 },
                ],
            },
            boot,
        );
    }
    store.compact_and_prune(now);
    store
}

fn sample_connections(ink: &Ink) -> Vec<ConnEntry> {
    let p = |name: &str| Some(sample_pic(ink, name));
    vec![
        ConnEntry {
            id: 101,
            pid: 4120,
            start: 10_000,
            app: "Visual Studio Code".into(),
            exe: "Code.exe".into(),
            icon: p("i-app-vscode"),
            critical: false,
            proto: ConnProto::Tcp4,
            local_addr: "127.0.0.1".into(),
            local_port: 5173,
            remote_addr: String::new(),
            remote_port: 0,
            state: ConnState::Listen,
        },
        ConnEntry {
            id: 102,
            pid: 5100,
            start: 20_000,
            app: "Microsoft Edge".into(),
            exe: "msedge.exe".into(),
            icon: p("i-app-edge"),
            critical: false,
            proto: ConnProto::Tcp4,
            local_addr: "192.168.1.42".into(),
            local_port: 54120,
            remote_addr: "142.250.190.46".into(),
            remote_port: 443,
            state: ConnState::Established,
        },
        ConnEntry {
            id: 103,
            pid: 5300,
            start: 22_000,
            app: "T3 Code".into(),
            exe: "T3Code.exe".into(),
            icon: p("i-app-t3"),
            critical: false,
            proto: ConnProto::Tcp6,
            local_addr: "::1".into(),
            local_port: 3000,
            remote_addr: String::new(),
            remote_port: 0,
            state: ConnState::Listen,
        },
        ConnEntry {
            id: 104,
            pid: 6200,
            start: 30_000,
            app: "Docker Desktop".into(),
            exe: "com.docker.backend.exe".into(),
            icon: p("t-docker"),
            critical: false,
            proto: ConnProto::Tcp6,
            local_addr: "2402:800:6105::42".into(),
            local_port: 59812,
            remote_addr: "2606:4700:4700::1111".into(),
            remote_port: 443,
            state: ConnState::Established,
        },
        ConnEntry {
            id: 105,
            pid: 940,
            start: 600,
            app: "Service Host".into(),
            exe: "svchost.exe".into(),
            icon: pilune_platform::procs::program_icon(),
            critical: true,
            proto: ConnProto::Udp4,
            local_addr: "0.0.0.0".into(),
            local_port: 5353,
            remote_addr: String::new(),
            remote_port: 0,
            state: ConnState::Udp,
        },
        ConnEntry {
            id: 106,
            pid: 5100,
            start: 20_000,
            app: "Microsoft Edge".into(),
            exe: "msedge.exe".into(),
            icon: p("i-app-edge"),
            critical: false,
            proto: ConnProto::Udp6,
            local_addr: "::".into(),
            local_port: 5353,
            remote_addr: String::new(),
            remote_port: 0,
            state: ConnState::Udp,
        },
    ]
}

fn sample_startup(ink: &Ink) -> Vec<StartupItem> {
    let p = |name: &str| Some(sample_pic(ink, name));
    vec![
        StartupItem {
            id: "hkcu:run:Discord".into(),
            row_id: 1,
            name: "Discord".into(),
            source: StartupSource::UserRun,
            path: r"C:\Users\ban\AppData\Local\Discord\Update.exe".into(),
            icon: p("i-app-discord"),
            enabled: true,
            missing: false,
            deletable: false,
            needs_admin: false,
            policy_locked: false,
        },
        StartupItem {
            id: "hkcu:folder:Spotify.lnk".into(),
            row_id: 2,
            name: "Spotify".into(),
            source: StartupSource::UserFolder,
            path: r"C:\Users\ban\AppData\Roaming\Spotify\Spotify.exe".into(),
            icon: p("i-app-spotify"),
            enabled: true,
            missing: false,
            deletable: false,
            needs_admin: false,
            policy_locked: false,
        },
        StartupItem {
            id: "hklm:run:Docker".into(),
            row_id: 3,
            name: "Docker Desktop".into(),
            source: StartupSource::MachineRun,
            path: r"C:\Program Files\Docker\Docker\Docker Desktop.exe".into(),
            icon: p("t-docker"),
            enabled: true,
            missing: false,
            deletable: false,
            needs_admin: true,
            policy_locked: false,
        },
        StartupItem {
            id: "hklm:run32:OldDriver".into(),
            row_id: 4,
            name: "Trình cập nhật cũ".into(),
            source: StartupSource::MachineRun32,
            path: r"C:\Program Files (x86)\OldVendor\updater.exe".into(),
            icon: pilune_platform::procs::program_icon(),
            enabled: false,
            missing: true,
            deletable: true,
            needs_admin: true,
            policy_locked: false,
        },
        StartupItem {
            id: "store:Terminal_123:Auto".into(),
            row_id: 5,
            name: "Windows Terminal".into(),
            source: StartupSource::StoreApp,
            path: r"C:\Program Files\WindowsApps\Terminal\wt.exe".into(),
            icon: p("i-app-vscode"),
            enabled: false,
            missing: false,
            deletable: false,
            needs_admin: false,
            policy_locked: false,
        },
        StartupItem {
            id: "task:\\ThirdParty\\SyncHelper".into(),
            row_id: 6,
            name: "SyncHelper".into(),
            source: StartupSource::ScheduledTask,
            path: r"C:\Program Files\SyncHelper\sync.exe".into(),
            icon: pilune_platform::procs::program_icon(),
            enabled: true,
            missing: false,
            deletable: false,
            needs_admin: true,
            policy_locked: false,
        },
    ]
}

#[test]
fn taskmgr_part2_history_connections_startup_and_privacy_settings_render_cleanly() {
    let ink = Ink::new().unwrap();
    let mut app = setup_taskmgr_app(&ink);

    // 1. Trang Lịch sử — chưa có dữ liệu.
    app.on(1_000_100, Msg::Do(0, Action::TaskMgr(Do::Page(Page::History))));
    app.on(1_000_105, Msg::Event(Event::TaskMgr(Data::History(Box::new(HistoryStore::new())))));
    let n_hist_empty = render_tm(&ink, &app);
    look("tasks-history-empty", &ink, &n_hist_empty, true);
    let mut t = vec![];
    collect_texts(&n_hist_empty, &mut t);
    assert!(t.iter().any(|s| s.contains("Chưa có dữ liệu lịch sử")));

    // 2. Trang Lịch sử — 1 giờ đầy đủ dữ liệu, chọn mốc lag CPU để hiện Top 5 app.
    let hist = sample_history_store();
    let spike_ts = hist
        .records
        .iter()
        .find(|r| r.kind == SampleKind::Normal && r.cpu_x10 >= 800)
        .unwrap()
        .ts;
    let sleep_ts = hist
        .records
        .iter()
        .find(|r| r.kind == SampleKind::Sleep)
        .unwrap()
        .ts;
    app.on(1_000_110, Msg::Event(Event::TaskMgr(Data::History(Box::new(hist)))));
    app.on(1_000_115, Msg::Do(0, Action::TaskMgr(Do::HistoryRange(HistoryRange::Hour1))));
    app.on(1_000_116, Msg::Do(0, Action::TaskMgr(Do::HistoryMetric(HistoryMetric::Cpu))));
    app.on(1_000_120, Msg::Do(0, Action::TaskMgr(Do::HistoryPick(spike_ts))));
    let n_hist = render_tm(&ink, &app);
    let l_hist = look("tasks-history", &ink, &n_hist, true);
    assert_eq!((l_hist.rect.w, l_hist.rect.h), view::taskmgr::SIZE);
    let mut t_hist = vec![];
    collect_texts(&n_hist, &mut t_hist);
    let j_hist = t_hist.join("|");
    for want in ["1 giờ", "24 giờ", "7 ngày", "30 ngày", "Máy ngủ", "Tắt máy", "rust-analyzer", "Visual Studio Code"] {
        assert!(j_hist.contains(want), "tac-vu-lich-su thiếu `{want}`");
    }

    // 3. Trang Lịch sử — bấm vào mốc Máy ngủ.
    app.on(1_000_125, Msg::Do(0, Action::TaskMgr(Do::HistoryPick(sleep_ts))));
    let n_sleep = render_tm(&ink, &app);
    look("tasks-history-sleep", &ink, &n_sleep, true);
    let mut t_sleep = vec![];
    collect_texts(&n_sleep, &mut t_sleep);
    assert!(t_sleep.iter().any(|s| s.contains("Máy ngủ lúc")));

    // 4. Trang Lịch sử — 7 ngày (có mẫu gộp 10 phút) + cửa sổ thấp 520 px.
    app.on(1_000_130, Msg::Do(0, Action::TaskMgr(Do::HistoryRange(HistoryRange::Days7))));
    let n_7d = render_tm(&ink, &app);
    look("tasks-history-7-days", &ink, &n_7d, true);

    app.monitors[0].rect.h = 576;
    app.monitors[0].scale = 1.0;
    app.on(1_000_135, Msg::Do(0, Action::TaskMgr(Do::HistoryRange(HistoryRange::Hour1))));
    app.on(1_000_136, Msg::Do(0, Action::TaskMgr(Do::HistoryPick(spike_ts))));
    let n_hist_520 = render_tm(&ink, &app);
    let l_hist_520 = look("tasks-history-520", &ink, &n_hist_520, true);
    assert_eq!((l_hist_520.rect.w, l_hist_520.rect.h), (980.0, 520.0));
    app.monitors[0].rect.h = 1080;

    // 5. Trang Kết nối — chưa có dữ liệu.
    app.on(1_000_200, Msg::Do(0, Action::TaskMgr(Do::Page(Page::Connections))));
    let vh_conn = view::taskmgr::list_viewport_height_for(view::taskmgr::SIZE.1, Page::Connections, false);
    app.on(1_000_201, Msg::Do(0, Action::TaskMgr(Do::SetViewport(vh_conn))));
    app.on(1_000_205, Msg::Event(Event::TaskMgr(Data::Connections { self_pid: 99_999, list: vec![] })));
    let n_conn_empty = render_tm(&ink, &app);
    look("tasks-connections-empty", &ink, &n_conn_empty, true);
    let mut t_ce = vec![];
    collect_texts(&n_conn_empty, &mut t_ce);
    assert!(t_ce.iter().any(|s| s.contains("Chưa có kết nối nào")));

    // 6. Trang Kết nối — có đủ TCP/TCP6/UDP/UDP6, 1 địa chỉ đã tra tên theo yêu cầu.
    app.on(
        1_000_210,
        Msg::Event(Event::TaskMgr(Data::Connections {
            self_pid: 99_999,
            list: sample_connections(&ink),
        })),
    );
    app.on(
        1_000_215,
        Msg::Event(Event::TaskMgr(Data::HostResolved {
            ip: "2606:4700:4700::1111".into(),
            host: Some("one.one.one.one".into()),
        })),
    );
    let n_conn = render_tm(&ink, &app);
    let l_conn = look("tasks-connections", &ink, &n_conn, true);
    assert_eq!((l_conn.rect.w, l_conn.rect.h), view::taskmgr::SIZE);
    let mut t_conn = vec![];
    collect_texts(&n_conn, &mut t_conn);
    let j_conn = t_conn.join("|");
    for want in ["Đang nghe", "Đang nối", "Tất cả", "TCP", "TCP6", "UDP", "UDP6", "127.0.0.1:5173", "one.one.one.one:443"] {
        assert!(j_conn.contains(want), "tac-vu-ket-noi thiếu `{want}`");
    }

    // 7. Trang Kết nối — menu chuột phải trên cổng đang nghe (có Mở http://localhost:5173) và trên kết nối đang nối (có Tra tên).
    app.on(1_000_220, Msg::Do(0, Action::TaskMgr(Do::ConnFilter(ConnFilter::All))));
    let vscode_row = app
        .taskmgr
        .as_ref()
        .unwrap()
        .conn_rows()
        .iter()
        .position(|&i| app.taskmgr.as_ref().unwrap().connections[i].id == 101)
        .unwrap_or(0);
    app.on(1_000_222, Msg::Do(0, Action::TaskMgr(Do::ConnContextMenu { id: 101, row_idx: vscode_row })));
    let n_conn_menu = render_tm(&ink, &app);
    let l_conn_menu = look("tasks-connections-menu", &ink, &n_conn_menu, false);
    menu_gets_clicks("tasks-connections-menu", &n_conn_menu, &l_conn_menu, &["Kết thúc tiến trình", "Chép địa chỉ của máy"]);
    let mut t_cm = vec![];
    collect_texts(&n_conn_menu, &mut t_cm);
    let j_cm = t_cm.join("|");
    for want in ["Kết thúc tiến trình", "Mở http://localhost:5173", "Chép địa chỉ của máy"] {
        assert!(j_cm.contains(want), "tac-vu-ket-noi-menu thiếu `{want}`");
    }
    app.on(1_000_225, Msg::Do(0, Action::TaskMgr(Do::ConnContextMenu { id: 102, row_idx: 1 })));
    let n_conn_menu2 = render_tm(&ink, &app);
    look("tasks-connections-dns-menu", &ink, &n_conn_menu2, false);
    let mut t_cm2 = vec![];
    collect_texts(&n_conn_menu2, &mut t_cm2);
    assert!(t_cm2.iter().any(|s| s == "Tra tên"));
    app.on(1_000_228, Msg::Do(0, Action::TaskMgr(Do::CloseContextMenu)));

    app.on(1_000_230, Msg::Do(0, Action::TaskMgr(Do::ConnKill(101))));
    look("tasks-connections-confirm", &ink, &render_tm(&ink, &app), true);
    app.on(1_000_240, Msg::Do(0, Action::TaskMgr(Do::CancelKill)));

    // 8. Trang Khởi động — chưa có dữ liệu.
    app.on(1_000_300, Msg::Do(0, Action::TaskMgr(Do::Page(Page::Startup))));
    let vh_st = view::taskmgr::list_viewport_height_for(view::taskmgr::SIZE.1, Page::Startup, false);
    app.on(1_000_301, Msg::Do(0, Action::TaskMgr(Do::SetViewport(vh_st))));
    app.on(1_000_305, Msg::Event(Event::TaskMgr(Data::Startup(vec![]))));
    let n_st_empty = render_tm(&ink, &app);
    look("tasks-startup-empty", &ink, &n_st_empty, true);
    let mut t_se = vec![];
    collect_texts(&n_st_empty, &mut t_se);
    assert!(t_se.iter().any(|s| s.contains("Chưa có mục khởi động nào")));

    // 9. Trang Khởi động — có đủ 5 nguồn, "File không còn", chỉ xoá được mục hỏng.
    app.on(1_000_310, Msg::Event(Event::TaskMgr(Data::Startup(sample_startup(&ink)))));
    let n_st = render_tm(&ink, &app);
    let l_st = look("tasks-startup", &ink, &n_st, true);
    assert_eq!((l_st.rect.w, l_st.rect.h), view::taskmgr::SIZE);
    let mut t_st = vec![];
    collect_texts(&n_st, &mut t_st);
    let j_st = t_st.join("|");
    for want in [
        "Discord",
        "Spotify",
        "Docker Desktop",
        "Trình cập nhật cũ",
        "File không còn",
        "Windows Terminal",
        "SyncHelper",
        "Registry (Người dùng)",
        "Registry (Máy)",
        "Registry (Máy 32-bit)",
        "Thư mục Startup",
        "Ứng dụng Store",
        "Tác vụ lên lịch",
    ] {
        assert!(j_st.contains(want), "tac-vu-khoi-dong thiếu `{want}`");
    }
    assert!(j_st.contains("Xoá mục hỏng (1)"));
    menu_gets_clicks("tasks-startup", &n_st, &l_st, &["Xoá mục hỏng (1)", "Xoá Trình cập nhật cũ khỏi khởi động"]);

    // 10. Menu chỉ cho xoá mục có file đích chắc chắn không còn.
    app.on(1_000_320, Msg::Do(0, Action::TaskMgr(Do::StartupContextMenu { row_id: 1, anchor_row: 0 })));
    let n_st_menu = render_tm(&ink, &app);
    let l_st_menu = look("tasks-startup-menu", &ink, &n_st_menu, false);
    menu_gets_clicks("tasks-startup-menu", &n_st_menu, &l_st_menu, &["Tắt khởi động cùng Windows", "Mở vị trí file"]);
    let mut t_sm = vec![];
    collect_texts(&n_st_menu, &mut t_sm);
    assert!(t_sm.iter().any(|s| s.contains("Tắt khởi động")));
    assert!(t_sm.iter().any(|s| s == "Mở vị trí file"));
    assert!(!t_sm.iter().any(|s| s == "Xoá khỏi khởi động"));
    app.on(1_000_321, Msg::Do(0, Action::TaskMgr(Do::StartupContextMenu { row_id: 4, anchor_row: 3 })));
    let menu = render_tm(&ink, &app);
    let laid = look("tasks-startup-delete-menu", &ink, &menu, false);
    menu_gets_clicks("tasks-startup-delete-menu", &menu, &laid, &["Xoá khỏi khởi động"]);
    app.on(1_000_322, Msg::Do(0, Action::TaskMgr(Do::StartupDelete(vec!["hklm:run32:OldDriver".into()]))));
    let confirm = render_tm(&ink, &app);
    let laid = look("tasks-startup-delete", &ink, &confirm, true);
    menu_gets_clicks("tasks-startup-delete", &confirm, &laid, &["Xoá", "Huỷ"]);

    // 11. Cài đặt -> Riêng tư: có công tắc Ghi lịch sử tác vụ và nút Xoá lịch sử.
    let s_priv = Settings { tab: SetTab::Privacy, hello: false, ..Settings::default() };
    let pf = frames::settings(&Cx::new(&app, 0, &ink), &s_priv);
    let pn = pf.content.fill(pf.fill);
    let pl = look("settings-privacy", &ink, &pn, false);
    assert_eq!((pl.rect.w, pl.rect.h), view::settings::SIZE);
    let mut p_texts = vec![];
    collect_texts(&pn, &mut p_texts);
    for want in ["Lịch sử tác vụ", "Ghi lịch sử tác vụ", "Xoá lịch sử"] {
        assert!(p_texts.iter().any(|x| x == want), "Cài đặt -> Riêng tư thiếu `{want}`");
    }
}

#[test]
fn taskmgr_restored_pos_keeps_title_bar_visible_after_monitor_unplug() {
    use pilune_core::data::{Bitmap, MonitorInfo, Rect};

    let primary = Rect { x: 0, y: 48, w: 1920, h: 1032 };
    let top = Rect { x: 0, y: -1080, w: 1920, h: 1080 };
    let size = view::taskmgr::SIZE;

    // 1. Khi còn đủ hai màn xếp dọc, cửa sổ đặt vắt qua hai màn ở (200, -400) được giữ nguyên.
    let kept = view::taskmgr::restore_pos(Some((200, -400)), &[(primary, 1.0), (top, 1.0)], 0, size);
    assert_eq!(kept, (200, -400, 1.0));

    // 2. Sau khi rút màn trên, chỉ còn màn chính ở dưới: tiêu đề và nút Đóng phải nằm trong vùng làm việc.
    let (ox, oy, sc) = view::taskmgr::restore_pos(Some((200, -400)), &[(primary, 1.0)], 0, size);
    assert_eq!(sc, 1.0);
    let w_px = (size.0 * sc).ceil() as i32;
    let head_px = 54;
    assert!(
        oy >= primary.y && oy + head_px <= primary.y + primary.h,
        "mất thanh tiêu đề sau khi rút màn trên: origin=({ox},{oy}) work={primary:?}"
    );
    assert!(
        ox >= primary.x && ox + w_px <= primary.x + primary.w,
        "cửa sổ lệch ngang khỏi màn chính: origin=({ox},{oy}) w={w_px} work={primary:?}"
    );

    // 3. Rút màn phải khi cửa sổ vắt sang phải -> kéo nút Đóng vào lại trong màn chính.
    let (rx, ry, _) = view::taskmgr::restore_pos(Some((1500, 120)), &[(primary, 1.0)], 0, size);
    assert!(
        rx >= primary.x && rx + w_px <= primary.x + primary.w && ry >= primary.y,
        "rút màn phải làm mất nút Đóng: origin=({rx},{ry}) w={w_px} work={primary:?}"
    );

    // 4. Rút màn trên khi cửa sổ nằm trọn trên màn trên -> căn giữa màn chính.
    let (cx0, cy0, _) = view::taskmgr::restore_pos(Some((200, -900)), &[(primary, 1.0)], 0, size);
    assert_eq!((cx0, cy0), (470, 48 + (1032 - 660) / 2));

    // Dựng ảnh đặt Trình quản lý tác vụ tại vị trí khôi phục trên màn 1920x1080 để soi bằng mắt.
    if let Ok(dir) = std::env::var("PILUNE_OUT") {
        let ink = Ink::new().unwrap();
        let mut app = setup_taskmgr_app(&ink);
        app.monitors[0] = MonitorInfo { rect: Rect { x: 0, y: 0, w: 1920, h: 1080 }, scale: 1.0, hz: 60 };
        let n = render_tm(&ink, &app);
        let laid = layout(&ink, &n, size.0, size.1);
        let bmp = paint(&ink, &n, &laid, sc);
        let mut canvas = Bitmap { w: 1920, h: 1080, px: [0x1c, 0x1a, 0x18, 0xff].repeat(1920 * 1080) };
        for sy in 0..bmp.h {
            let dy = oy + sy as i32;
            if !(0..1080).contains(&dy) {
                continue;
            }
            for sx in 0..bmp.w {
                let dx = ox + sx as i32;
                if !(0..1920).contains(&dx) {
                    continue;
                }
                let si = ((sy * bmp.w + sx) * 4) as usize;
                let di = ((dy as u32 * canvas.w + dx as u32) * 4) as usize;
                let sa = bmp.px[si + 3] as u32;
                let inv = 255 - sa;
                for c in 0..3 {
                    let v = bmp.px[si + c] as u32 + (canvas.px[di + c] as u32 * inv + 127) / 255;
                    canvas.px[di + c] = v.min(255) as u8;
                }
                canvas.px[di + 3] = 255;
            }
        }
        let out_dir = std::path::Path::new(&dir);
        std::fs::create_dir_all(out_dir).unwrap();
        save_png(&canvas, &out_dir.join("tasks-restore-narrowed.png")).unwrap();
    }
}

/// Chạy riêng vì lựa chọn ngôn ngữ dùng chung toàn tiến trình.
#[test]
#[ignore = "chạy riêng để đổi ngôn ngữ giao diện"]
fn startup_english_and_narrow() {
    let ink = Ink::new().unwrap();
    let mut app = setup_taskmgr_app(&ink);
    app.on(1_000_300, Msg::Do(0, Action::TaskMgr(Do::Page(Page::Startup))));
    app.on(1_000_310, Msg::Event(Event::TaskMgr(Data::Startup(sample_startup(&ink)))));
    app.on(1_000_320, Msg::Do(0, Action::TaskMgr(Do::StartupDelete(vec!["hklm:run32:OldDriver".into()]))));
    pilune_core::lang::set_english(true);
    let confirm = render_tm(&ink, &app);
    let laid = look("startup-remove", &ink, &confirm, true);
    menu_gets_clicks("startup-remove", &confirm, &laid, &["Remove", "Cancel"]);
    app.monitors[0].rect.w = 792;
    app.monitors[0].scale = 1.0;
    look("startup-remove-narrow", &ink, &render_tm(&ink, &app), true);
    pilune_core::lang::set_english(false);
    look("tasks-startup-narrow", &ink, &render_tm(&ink, &app), true);
}

#[test]
fn overlay_buttons_win_over_rows() {
    let ink = Ink::new().unwrap();
    let mut app = setup_taskmgr_app(&ink);
    let check = |name, n: Node<Action>, menu| {
        let laid = layout(&ink, &n, 1200., 1200.);
        check_buttons(name, &n, &laid, menu);
    };
    let key = ProcKey { pid: 4120, start: 10_000 };
    for mode in [ViewMode::Grouped, ViewMode::Tree, ViewMode::Flat] {
        let mut send = |do_it| {
            app.on(1_000_700, Msg::Do(0, Action::TaskMgr(do_it)));
            render_tm(&ink, &app)
        };
        check("kiểu xem", send(Do::ViewMode(mode)), false);
        send(Do::RowClick { key, ctrl: false, shift: false });
        check("chi tiết", send(Do::ToggleDetail), false);
        check("xác nhận", send(Do::KillSelected), false);
        send(Do::CancelKill);
        check("menu", send(Do::OpenContextMenu { key, row_idx: 0 }), true);
        for sub in [ContextSub::Copy, ContextSub::Priority] {
            check("menu con", send(Do::ContextSub(Some(sub))), true);
        }
        send(Do::CloseContextMenu);
        send(Do::CloseDetail);
        check("menu tiêu đề", send(Do::ToggleHeaderMenu), true);
        send(Do::CloseContextMenu);
    }
    for page in [Page::Performance, Page::History, Page::Connections, Page::Startup] {
        app.on(1_000_800, Msg::Do(0, Action::TaskMgr(Do::Page(page))));
        app.on(1_000_810, Msg::Do(0, Action::TaskMgr(Do::ToggleHeaderMenu)));
        check("menu tiêu đề", render_tm(&ink, &app), true);
    }
    app.on(1_000_820, Msg::Do(0, Action::TaskMgr(Do::CloseContextMenu)));
    app.on(1_000_830, Msg::Event(Event::TaskMgr(Data::Startup(sample_startup(&ink)))));
    app.on(1_000_840, Msg::Do(0, Action::TaskMgr(Do::StartupContextMenu { row_id: 1, anchor_row: 0 })));
    check("startup", render_tm(&ink, &app), true);
    app.on(1_000_850, Msg::Do(0, Action::TaskMgr(Do::Page(Page::Connections))));
    app.on(1_000_860, Msg::Event(Event::TaskMgr(Data::Connections {
        self_pid: 99_999, list: sample_connections(&ink),
    })));
    app.on(1_000_870, Msg::Do(0, Action::TaskMgr(Do::ConnContextMenu { id: 101, row_idx: 0 })));
    check("connections", render_tm(&ink, &app), true);
    for i in 0..8 {
        app.shelf.push(pilune_core::data::ShelfItem {
            path: format!(r"C:\Demo\{i}.txt"), name: format!("{i}.txt"), folder: "Demo".into(),
            size: Some(12), exists: true, icon: None,
        });
    }
    app.sort.file_menu = Some(pilune_core::sort::SortFileMenu {
        path: app.shelf[0].path.clone(), name: app.shelf[0].name.clone(), unmatched: false,
    });
    check("xếp file", view::sort::page_sort(&Cx::new(&app, 0, &ink), 600.), true);
    app.shelf_menu = Some(app.shelf[0].path.clone());
    let shelf = view::panel(&Cx::new(&app, 0, &ink), pilune_core::msg::Page::Shelf);
    let laid = layout(&ink, &shelf, 438., 620.);
    check_buttons("kệ file", &shelf, &laid, true);
    if let Some(dir) = std::env::var_os("PILUNE_OUT") {
        std::fs::create_dir_all(&dir).unwrap();
        save_png(&paint(&ink, &shelf, &laid, 1.), &std::path::Path::new(&dir).join("shelf-file-menu.png")).unwrap();
    }
    let tree = pilune_ui::hit::build(&shelf, &laid, (0., 0.), &Default::default());
    let target = tree.targets.iter().find(|t| t.label.as_deref() == Some("3.txt")).unwrap();
    let hit = pilune_ui::hit::at(&tree, target.rect.x + 30., target.rect.y + target.rect.h * 0.5);
    assert!(matches!(hit.and_then(|t| t.gesture(pilune_ui::node::Gesture::Click)), Some(Action::ShelfMenu(None))));
}
