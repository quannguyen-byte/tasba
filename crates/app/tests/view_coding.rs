//! Kiểm thử ảnh mẫu và hành vi các trang Đợt 3 trong bảng chính (Việc 6).

use pilune::view::Cx;
use pilune::view::panel::panel;
use pilune_core::app::App;
use pilune_core::color::BAD;
use pilune_core::data::{
    Bitmap, Clip, ClipKind, CodeDay, Container, Hooked, MonitorInfo, Port, Rect, Site, Timer,
    TimerKind, Tool,
};
use pilune_core::msg::{Action, Page, Place};
use pilune_core::sample;
use pilune_ui::node::{Icon, Key, Kind, Motion, Node};
use pilune_ui::{Diff, Ink, Laid, RectF, compare_with, layout, paint, sample_pic};

/// Ngưỡng khớp ảnh bảng có chữ ClearType: mép <= 1 px, trung bình <= 6/255.
const PANEL_TOL: Diff = Diff { mean: 6.0, edge: 1.0 };

fn coding_app(ink: &Ink) -> App {
    let mut app = sample::coding(&|name| sample_pic(ink, name));
    // Mockup vẽ trước khi có ô Bố cục, ô đó chỉ hiện khi đang mở nhiều cửa sổ.
    app.apps.iter_mut().flat_map(|a| &mut a.windows).for_each(|w| w.minimized = true);
    app
}

fn render_panel(ink: &Ink, app: &App, page: Page) -> (Node<Action>, Laid, Bitmap) {
    let cx = Cx::new(app, 0, ink);
    let node = panel(&cx, page);
    let laid = layout(ink, &node, 438.0, 2000.0);
    let bmp = paint(ink, &node, &laid, 1.0);
    (node, laid, bmp)
}

fn walk_nodes<A>(n: &Node<A>, f: &mut impl FnMut(&Node<A>)) {
    f(n);
    if let Kind::Row(ks) | Kind::Col(ks) | Kind::Stack(ks) = &n.kind {
        for k in ks {
            walk_nodes(k, f);
        }
    }
}

fn walk_laid<A>(n: &Node<A>, l: &Laid, f: &mut impl FnMut(&Node<A>, &Laid)) {
    f(n, l);
    if let Kind::Row(ks) | Kind::Col(ks) | Kind::Stack(ks) = &n.kind {
        for (k, kl) in ks.iter().zip(l.kids.iter()) {
            walk_laid(k, kl, f);
        }
    }
}

fn collect_text<A>(n: &Node<A>) -> String {
    let mut out = String::new();
    walk_nodes(n, &mut |x| {
        if let Kind::Text(s, _) = &x.kind {
            out.push_str(s);
            out.push('\n');
        }
    });
    out
}

fn collect_actions(n: &Node<Action>) -> Vec<Action> {
    let mut out = Vec::new();
    walk_nodes(n, &mut |x| {
        for (_, a) in &x.on {
            out.push(a.clone());
        }
    });
    out
}

fn has_icon<A>(n: &Node<A>, name: &str) -> bool {
    let mut found = false;
    walk_nodes(n, &mut |x| {
        if matches!(x.kind, Kind::Icon(Icon(s), _) if s == name) {
            found = true;
        }
    });
    found
}

fn assert_all_hit_targets_at_least_28(ink: &Ink, n: &Node<Action>, ctx: &str) {
    let laid = layout(ink, n, 438.0, 2000.0);
    let mut count = 0usize;
    walk_laid(n, &laid, &mut |node, l| {
        let interactive = !node.on.is_empty()
            || node.wheel.is_some()
            || node.drag.is_some()
            || matches!(node.kind, Kind::Input { .. });
        if interactive {
            count += 1;
            assert!(
                l.rect.w >= 28.0 && l.rect.h >= 28.0,
                "{ctx}: vùng bấm nhỏ hơn 28 px ({:.2}x{:.2}), label={:?}",
                l.rect.w,
                l.rect.h,
                node.label
            );
        }
    });
    assert!(count > 0, "{ctx}: phải có ít nhất một vùng bấm");
}

fn check_panel(ink: &Ink, app: &App, page: Page, name: &str, tol: Diff) -> Diff {
    let (_, laid, bmp) = render_panel(ink, app, page);
    assert!(
        (laid.rect.w - 438.0).abs() < 0.01,
        "{name}: bảng phải rộng 438 px, thực tế {}",
        laid.rect.w
    );
    let diff = compare_with(name, &bmp, tol)
        .unwrap_or_else(|e| panic!("ảnh {name} lệch mockup: {e}"));
    eprintln!(
        "CODING {name:12}: mean={:.2}, edge={:.2}, size={}x{}",
        diff.mean, diff.edge, bmp.w, bmp.h
    );
    diff
}

#[test]
fn mockup_panel3_pages_match() {
    let ink = Ink::new().unwrap();
    let app = coding_app(&ink);

    // Ảnh mẫu Đợt 3 chưa có thẻ Hôm nay: tắt `today` riêng khi đối chiếu ảnh mẫu cũ.
    let mut app_home = coding_app(&ink);
    // Ảnh mốc chỉ có trang chính, chưa có dải chấm lật trang.
    app_home.config.pill.pages.clear();
    app_home.config.pill.today = false;
    // Ảnh đối chiếu cũ dùng nền theo chủ đề.
    app_home.config.music.album_background = pilune_core::config::AlbumBackground::Off;
    check_panel(&ink, &app_home, Page::Home, "panel3-home", PANEL_TOL);
    check_panel(&ink, &app, Page::Ports, "panel3-ports", PANEL_TOL);
    check_panel(&ink, &app, Page::Sites, "panel3-sites", PANEL_TOL);
    check_panel(&ink, &app, Page::Code, "panel3-code", PANEL_TOL);
    check_panel(&ink, &app, Page::Hooks, "panel3-hooks", PANEL_TOL);
    // `Page::Clips` đã thêm ô tìm, thanh lọc, ghim và xem trước ở Đợt 6 việc 12,
    // kiểm tra bố cục và ảnh riêng ở `crates/app/tests/view_clipboard.rs`.
}

#[test]
fn home_grid_visibility_packing_and_agent_setup() {
    let ink = Ink::new().unwrap();

    // 1. Đầy đủ dữ liệu Đợt 3: 10 ô nửa hàng (mỗi ô rộng 196 px), ô Agent cả hàng (402 px).
    let app = coding_app(&ink);
    let (node, laid, _) = render_panel(&ink, &app, Page::Home);
    let tile_rect = |n: &Node<Action>, l: &Laid, page: Page| -> Option<RectF> {
        let mut found = None;
        walk_laid(n, l, &mut |x, xl| {
            if x.on.iter().any(|(_, a)| *a == Action::Open(Place::Panel(page))) {
                found = Some(xl.rect);
            }
        });
        found
    };

    assert!((tile_rect(&node, &laid, Page::Agents).unwrap().w - 402.0).abs() < 0.1);
    for page in [
        Page::Project,
        Page::Quota,
        Page::Timer,
        Page::Focus,
        Page::Todos,
        Page::Notices,
        Page::Ports,
        Page::Clips,
        Page::Code,
        Page::Sites,
    ] {
        let r = tile_rect(&node, &laid, page)
            .unwrap_or_else(|| panic!("thiếu ô {page:?} trên bảng chính"));
        assert!((r.w - 196.0).abs() < 0.1, "ô {page:?} phải rộng 196 px, thực tế {}", r.w);
    }

    // 2. Bỏ Dự án -> còn 9 ô nửa hàng, dồn lên và ô lẻ cuối cùng (Server) chiếm cả hàng (402 px).
    let mut odd = coding_app(&ink);
    odd.coding.project = None;
    let (n_odd, l_odd, _) = render_panel(&ink, &odd, Page::Home);
    assert!(tile_rect(&n_odd, &l_odd, Page::Project).is_none());
    assert!(
        (tile_rect(&n_odd, &l_odd, Page::Sites).unwrap().w - 402.0).abs() < 0.1,
        "ô lẻ cuối cùng phải chiếm cả hàng 402 px"
    );

    // 3. Tắt cấu hình Kho tạm và Thời gian code, xoá Server và hạn mức -> các ô đó ẩn.
    let mut cfg = coding_app(&ink);
    cfg.config.clipboard.enabled = false;
    cfg.config.coding_time.enabled = false;
    cfg.coding.sites.clear();
    cfg.quotas.clear();
    let (n_cfg, l_cfg, _) = render_panel(&ink, &cfg, Page::Home);
    assert!(tile_rect(&n_cfg, &l_cfg, Page::Clips).is_none(), "clipboard.enabled=false phải ẩn ô Kho tạm");
    assert!(tile_rect(&n_cfg, &l_cfg, Page::Code).is_none(), "coding_time.enabled=false phải ẩn ô Thời gian code");
    assert!(tile_rect(&n_cfg, &l_cfg, Page::Sites).is_none(), "sites trống phải ẩn ô Server");
    assert!(tile_rect(&n_cfg, &l_cfg, Page::Quota).is_none(), "quotas trống phải ẩn ô Hạn mức AI");

    // 4. Hẹn giờ đang chạy chiếm cả hàng (402 px) và có nút Dừng.
    let mut running = coding_app(&ink);
    running.saved.timer = Some(Timer {
        kind: TimerKind::Timer,
        ends_at: sample::NOW + 48,
        total: 60,
    });
    let (n_run, l_run, _) = render_panel(&ink, &running, Page::Home);
    assert!((tile_rect(&n_run, &l_run, Page::Timer).unwrap().w - 402.0).abs() < 0.1);
    assert!(collect_actions(&n_run).contains(&Action::StopTimer));

    // 5. agents = None mà hooks không trống -> ô Agent ghi "Bật báo trạng thái agent" và mở Page::Hooks.
    let mut setup = coding_app(&ink);
    setup.agents = None;
    let (n_setup, l_setup, _) = render_panel(&ink, &setup, Page::Home);
    assert!(collect_text(&n_setup).contains("Bật báo trạng thái agent"));
    let hooks_tile = tile_rect(&n_setup, &l_setup, Page::Hooks)
        .expect("agents=None + hooks có phần tử phải mở Page::Hooks");
    assert!((hooks_tile.w - 402.0).abs() < 0.1);

    // 6. Không có project và không có nguồn mới -> Hạn mức AI là ô cả hàng giống Đợt 1.
    let dot1 = sample::app(&|name| sample_pic(&ink, name));
    let (n_d1, l_d1, _) = render_panel(&ink, &dot1, Page::Home);
    assert!((tile_rect(&n_d1, &l_d1, Page::Quota).unwrap().w - 402.0).abs() < 0.1);
    assert!(tile_rect(&n_d1, &l_d1, Page::Ports).is_none());
    assert!(tile_rect(&n_d1, &l_d1, Page::Clips).is_none());
    assert!(tile_rect(&n_d1, &l_d1, Page::Code).is_none());
    assert!(tile_rect(&n_d1, &l_d1, Page::Sites).is_none());
}

#[test]
fn actions_states_and_keys_on_all_new_pages() {
    let ink = Ink::new().unwrap();
    let app = coding_app(&ink);

    // 1. Mọi trang mới đều có nút quay lại, vùng bấm >= 28 px và khoá chuyển trang PageForward.
    for page in [Page::Project, Page::Ports, Page::Sites, Page::Clips, Page::Code, Page::Hooks] {
        let node = panel(&Cx::new(&app, 0, &ink), page);
        assert!(collect_actions(&node).contains(&Action::Back), "{page:?} thiếu Action::Back");
        assert_all_hit_targets_at_least_28(&ink, &node, &format!("{page:?}"));
    }

    // 2. Cổng dev: Mở chỉ cho cổng web, tắt gửi PortKill, confirm đổi sang "Tắt?" màu BAD, ẩn Docker khi None/rỗng.
    let ports_node = panel(&Cx::new(&app, 0, &ink), Page::Ports);
    let ports_acts = collect_actions(&ports_node);
    assert!(ports_acts.contains(&Action::PortOpen(5173)));
    assert!(ports_acts.contains(&Action::PortOpen(8000)));
    assert!(!ports_acts.contains(&Action::PortOpen(5432)));
    assert!(!ports_acts.contains(&Action::PortOpen(6379)));
    for p in [5173, 8000, 5432, 6379] {
        assert!(ports_acts.contains(&Action::PortKill(p)));
    }
    assert!(ports_acts.contains(&Action::ContainerRun("api-server-db".into(), false)));
    assert!(ports_acts.contains(&Action::ContainerRun("api-server-cache".into(), false)));
    assert!(ports_acts.contains(&Action::ContainerRun("mailpit".into(), true)));

    let mut confirm_app = coding_app(&ink);
    confirm_app.coding.confirm = confirm_app.coding.ports.iter().find(|p| p.port == 5173).map(|p| (p.port, p.pid));
    let confirm_node = panel(&Cx::new(&confirm_app, 0, &ink), Page::Ports);
    let mut saw_bad_confirm = false;
    walk_nodes(&confirm_node, &mut |n| {
        if let Kind::Text(s, _) = &n.kind
            && s == "Tắt?"
            && n.color == Some(BAD)
        {
            saw_bad_confirm = true;
        }
    });
    assert!(saw_bad_confirm, "cổng đang chờ xác nhận phải đổi nút thành chữ 'Tắt?' màu BAD");
    assert_all_hit_targets_at_least_28(&ink, &confirm_node, "Page::Ports confirm");

    let mut no_docker = coding_app(&ink);
    no_docker.coding.containers = None;
    assert!(!collect_text(&panel(&Cx::new(&no_docker, 0, &ink), Page::Ports)).lines().any(|l| l == "Docker"));
    no_docker.coding.containers = Some(vec![]);
    assert!(!collect_text(&panel(&Cx::new(&no_docker, 0, &ink), Page::Ports)).lines().any(|l| l == "Docker"));

    // 3. Server: bấm mở URL, cột đỏ cao 22 px khi None, cột ms nằm trong 3..=16 px.
    let sites_node = panel(&Cx::new(&app, 0, &ink), Page::Sites);
    let sites_acts = collect_actions(&sites_node);
    assert!(sites_acts.contains(&Action::Url("https://api.du-an.dev".into())));
    assert!(sites_acts.contains(&Action::Url("https://du-an.dev".into())));
    assert!(sites_acts.contains(&Action::Url("https://docs.du-an.dev".into())));
    let sites_laid = layout(&ink, &sites_node, 438.0, 2000.0);
    let mut red_bars = 0usize;
    walk_laid(&sites_node, &sites_laid, &mut |n, l| {
        if matches!(n.kind, Kind::Space)
            && (l.rect.w - 3.0).abs() < 0.05
            && n.fill == Some(pilune_ui::node::Fill::Color(BAD))
        {
            assert!((l.rect.h - 22.0).abs() < 0.05, "cột lỗi phải cao 22 px, thực tế {}", l.rect.h);
            red_bars += 1;
        }
    });
    assert_eq!(red_bars, 3, "api-server có 3 cột không trả lời màu BAD cao 22 px");

    // 4. Kho tạm: bấm dòng gửi ClipCopy, nút xoá gửi ClipDrop, Xoá hết gửi ClipClear, trống ghi "Chưa chép gì".
    let clips_node = panel(&Cx::new(&app, 0, &ink), Page::Clips);
    let clips_acts = collect_actions(&clips_node);
    assert!(clips_acts.contains(&Action::ClipClear));
    for id in 1..=6 {
        assert!(clips_acts.contains(&Action::ClipCopy(id)));
        assert!(clips_acts.contains(&Action::ClipDrop(id)));
    }
    let mut empty_clips = coding_app(&ink);
    empty_clips.coding.clips.clear();
    let empty_clips_node = panel(&Cx::new(&empty_clips, 0, &ink), Page::Clips);
    assert!(collect_text(&empty_clips_node).contains("Chưa chép gì"));
    assert!(!collect_actions(&empty_clips_node).contains(&Action::ClipClear));

    // 5. Thời gian code: nhiều hơn / ít hơn / bằng hôm qua / không có hôm qua, và app không có icon để trống.
    let mut code_app = coding_app(&ink);
    assert!(collect_text(&panel(&Cx::new(&code_app, 0, &ink), Page::Code)).contains("nhiều hơn hôm qua 25 phút"));

    // Ít hơn hôm qua.
    code_app.saved.code.retain(|d| d.day != 20_810 && d.day != 20_811);
    code_app.saved.code.push(CodeDay { day: 20_810, apps: vec![("Visual Studio Code".into(), 7_200)] });
    code_app.saved.code.push(CodeDay { day: 20_811, apps: vec![("AppLa".into(), 3_600)] });
    let less_node = panel(&Cx::new(&code_app, 0, &ink), Page::Code);
    assert!(collect_text(&less_node).contains("ít hơn hôm qua 1 giờ"));
    // AppLa không có trong App::apps nên không được vẽ icon thay thế.
    let mut appla_has_icon = false;
    walk_nodes(&less_node, &mut |n| {
        if n.key == Some(Key::at("code-app", "AppLa")) {
            walk_nodes(n, &mut |sub| {
                if matches!(sub.kind, Kind::Pic(_) | Kind::Icon(_, _)) {
                    appla_has_icon = true;
                }
            });
        }
    });
    assert!(!appla_has_icon, "app không có trong App::apps phải để trống ô icon");

    // Bằng hôm qua.
    code_app.saved.code.last_mut().unwrap().apps[0].1 = 7_200;
    assert!(collect_text(&panel(&Cx::new(&code_app, 0, &ink), Page::Code)).contains("bằng hôm qua"));

    // Hôm qua không có số -> bỏ câu so với hôm qua.
    code_app.saved.code.retain(|d| d.day != 20_810);
    let no_yest_text = collect_text(&panel(&Cx::new(&code_app, 0, &ink), Page::Code));
    assert!(!no_yest_text.contains("hôm qua"), "không có số hôm qua phải bỏ câu so sánh: {no_yest_text}");

    // 6. Gắn agent: trang Agent có bánh răng mở Page::Hooks khi hooks không trống; Page::Hooks gửi Action::Hook.
    let agents_with_hooks = panel(&Cx::new(&app, 0, &ink), Page::Agents);
    assert!(has_icon(&agents_with_hooks, "f-settings"));
    assert!(collect_actions(&agents_with_hooks).contains(&Action::Open(Place::Panel(Page::Hooks))));
    assert_all_hit_targets_at_least_28(&ink, &agents_with_hooks, "Page::Agents with hooks");

    let hooks_node = panel(&Cx::new(&app, 0, &ink), Page::Hooks);
    let hooks_acts = collect_actions(&hooks_node);
    assert!(hooks_acts.contains(&Action::Hook(Tool::Claude, false)));
    assert!(hooks_acts.contains(&Action::Hook(Tool::Codex, true)));
    assert!(hooks_acts.contains(&Action::Hook(Tool::Antigravity, true)));

    // 7. Mỗi dòng danh sách đều có khoá Motion::Slide riêng.
    for (page, count) in [
        (Page::Ports, 7usize),
        (Page::Sites, 3),
        (Page::Clips, 6),
        (Page::Hooks, 3),
    ] {
        let n = panel(&Cx::new(&app, 0, &ink), page);
        let mut keys = Vec::new();
        walk_nodes(&n, &mut |x| {
            if x.motion == Motion::Slide
                && let Some(k) = x.key
                && k != Key::of("panel")
                && !matches!(x.kind, Kind::Col(_))
                && !x.scroll
            {
                keys.push(k);
            }
        });
        assert!(keys.len() >= count, "{page:?}: thiếu khoá dòng ({} < {count})", keys.len());
    }
}

#[test]
fn extreme_data_does_not_overflow_at_1366x706() {
    let ink = Ink::new().unwrap();
    let long = "a".repeat(200);
    let mut app = coding_app(&ink);
    app.monitors = vec![MonitorInfo {
        rect: Rect { x: 0, y: 0, w: 1366, h: 706 },
        scale: 1.0,
        hz: 60,
    }];
    if let Some(p) = &mut app.coding.project {
        p.repo.name = long.clone();
        p.repo.branch = long.clone();
    }
    app.coding.ports = (0..12)
        .map(|i| Port {
            port: 3000 + i,
            pid: 100 + u32::from(i),
            logo: Some("i-vite"),
            icon: None,
            name: format!("Service-{i}-{long}"),
            place: format!("project-{i}-{long}"),
            web: i % 2 == 0,
        })
        .collect();
    app.coding.containers = Some(
        (0..8)
            .map(|i| Container {
                id: format!("c-{i}"),
                name: format!("container-{i}-{long}"),
                image: format!("org/image-{i}:{long}"),
                since: (i % 2 == 0).then_some(sample::NOW - 7_200),
                ports: vec![5000 + i],
            })
            .collect(),
    );
    app.coding.sites = (0..10)
        .map(|i| Site {
            name: format!("Server-{i}-{long}"),
            url: format!("https://s{i}.example.com/{long}"),
            host: format!("s{i}.{long}.dev"),
            history: vec![Some(100), None, Some(2000), Some(10)],
            down: (i == 0).then_some(sample::NOW - 600),
        })
        .collect();
    app.coding.clips = (1..=30)
        .map(|i| Clip {
            id: i,
            kind: match i % 6 {
                0 => ClipKind::Command,
                1 => ClipKind::Link,
                2 => ClipKind::Color(BAD),
                3 => ClipKind::Image(3840, 2160),
                4 => ClipKind::Files(5000),
                _ => ClipKind::Text,
            },
            line: format!("Mục {i}: {long}"),
            thumb: None,
            at: sample::NOW - i64::from(i) * 60,
            pinned: i <= 2,
        })
        .collect();
    app.saved.code.push(CodeDay {
        day: 20_811,
        apps: (0..10).map(|i| (format!("Editor-{i}-{long}"), 3_600 - i * 200)).collect(),
    });
    app.coding.hooks = [Tool::Claude, Tool::Codex, Tool::Antigravity, Tool::OpenCode, Tool::Other]
        .map(|tool| Hooked { tool, on: true })
        .into();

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
        let (node, laid, _) = render_panel(&ink, &app, page);
        assert!(
            (laid.rect.w - 438.0).abs() < 0.01,
            "{page:?} tràn bề rộng: {}",
            laid.rect.w
        );
        assert!(
            laid.rect.h <= 650.0 + 0.01,
            "{page:?} vượt chiều cao 650 px ở 1366x706: {}",
            laid.rect.h
        );
        walk_laid(&node, &laid, &mut |n, l| {
            assert!(
                l.rect.x >= -0.1 && l.rect.x + l.rect.w <= 438.1,
                "{page:?}: nút {:?} tràn ngang {:?}",
                n.label,
                l.rect
            );
        });
        if matches!(page, Page::Ports | Page::Clips) {
            let mut scrollable_overflows = false;
            walk_laid(&node, &laid, &mut |n, l| {
                if n.scroll {
                    assert!(n.key.is_some(), "{page:?}: nút cuộn phải có key");
                    let bottom = l.kids.iter().map(|k| k.rect.y + k.rect.h).fold(l.rect.y, f32::max);
                    if bottom > l.rect.y + l.rect.h + 1.0 {
                        scrollable_overflows = true;
                    }
                }
            });
            assert!(scrollable_overflows, "{page:?}: danh sách dài phải cuộn được ở 1366x706");
        }
    }
}
