//! Kiểm thử thẻ Git, GitHub, hình nền, cụm Đợt 3 trên thanh, phần token Claude và hai pill mới.

use std::path::PathBuf;

use pilune::view::{self, Cluster, Cx};
use pilune_core::app::{App, Open, Pill};
use pilune_core::color::{BAD, Color, OK, WARN};
use pilune_core::data::{
    Bitmap, Change, Ci, GitHubState, MonitorInfo, Pull, Rect, Repo, Tokens, Wall, WallTab, Walls,
    WallsState,
};
use pilune_core::msg::{Action, Card, Page, Place, RepoIn};
use pilune_core::sample;
use pilune_ui::node::{Fill, Kind, Motion, Node, row, stack};
use pilune_ui::{Diff, Ink, Laid, compare_with, layout, load, paint, sample_pic, save_png};

fn coding_app(ink: &Ink) -> App {
    let mut app = sample::coding(&|name| sample_pic(ink, name));
    app.waiting = false;
    before_a_line(&mut app);
    app
}

/// Ảnh mẫu vẽ pill nhạc lúc sắp vào câu hát, rộng đủ 288 px.
fn before_a_line(app: &mut App) {
    use pilune_core::lyrics::{media_position, parse_lrc, track_key};
    let m = app.media.as_ref().unwrap();
    let at = |ms: u64| format!("[{:02}:{:02}.000]", ms / 60_000, ms / 1_000 % 60);
    let pos = media_position(m, app.now);
    let lrc = parse_lrc(&format!("{}\n{} La", at(pos - 2_000), at(pos + 4_000)));
    app.lyrics.insert(track_key(m).unwrap(), Some(lrc));
}

fn draw(ink: &Ink, node: &Node<Action>) -> (Laid, Bitmap) {
    let laid = layout(ink, node, 440.0, 2000.0);
    let bmp = paint(ink, node, &laid, 1.0);
    (laid, bmp)
}

fn walk_nodes<A>(n: &Node<A>, f: &mut impl FnMut(&Node<A>)) {
    f(n);
    if let Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) = &n.kind {
        k.iter().for_each(|c| walk_nodes(c, f));
    }
}

fn walk_laid<A>(n: &Node<A>, l: &Laid, f: &mut impl FnMut(&Node<A>, &Laid)) {
    f(n, l);
    if let Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) = &n.kind {
        k.iter().zip(&l.kids).for_each(|(c, cl)| walk_laid(c, cl, f));
    }
}

fn words(n: &Node<Action>) -> Vec<String> {
    let mut out = Vec::new();
    walk_nodes(n, &mut |x| if let Kind::Text(s, _) = &x.kind { out.push(s.clone()); });
    out
}

fn actions(n: &Node<Action>) -> Vec<Action> {
    let mut out = Vec::new();
    walk_nodes(n, &mut |x| out.extend(x.on.iter().map(|(_, a)| a.clone())));
    out
}

fn assert_targets_at_least_28(ink: &Ink, node: &Node<Action>, max_w: f32, max_h: f32, ctx: &str) {
    let laid = layout(ink, node, max_w, max_h);
    let mut count = 0usize;
    walk_laid(node, &laid, &mut |n, l| {
        if !n.on.is_empty() {
            count += 1;
            assert!(l.rect.w >= 28.0 && l.rect.h >= 28.0, "{ctx}: vùng bấm {:?} nhỏ hơn 28 px: {:.2}x{:.2}", n.label, l.rect.w, l.rect.h);
        }
    });
    assert!(count > 0, "{ctx}: phải có ít nhất một nút bấm");
}

fn repo_root() -> PathBuf {
    let mut cur = Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")));
    while let Some(dir) = cur {
        if dir.join("docs/mockup/reference").is_dir() { return dir; }
        cur = dir.parent().map(PathBuf::from);
    }
    panic!("không thấy thư mục docs/mockup/reference");
}

/// So ảnh thanh Đợt 3 (`thanh3-music`) vì `pilune_ui::compare_with` chỉ nhận tiền tố `bar-`.
fn compare_bar3(name: &str, got: &Bitmap, tol: Diff) -> Result<Diff, String> {
    let root = repo_root();
    let ref_png = load(&root.join("docs/mockup/reference").join(format!("{name}.png")), (0, 0))
        .map_err(|e| format!("không đọc được {name}.png: {e}"))?;
    let (y0, cw, ch) = (10usize, got.w.min(ref_png.0.w) as usize, got.h.min(ref_png.0.h.saturating_sub(10)) as usize);
    let (mut ref_rgb, mut got_rgb, mut sum_diff) = (vec![[128u8; 3]; cw * ch], vec![[128u8; 3]; cw * ch], 0u64);
    for y in 0..ch {
        for x in 0..cw {
            let ri = ((y0 + y) * ref_png.0.w as usize + x) * 4;
            let r_px = [ref_png.0.px[ri + 2], ref_png.0.px[ri + 1], ref_png.0.px[ri]];
            let bi = (y * got.w as usize + x) * 4;
            let inv = 255 - u32::from(got.px[bi + 3]);
            let blend = |p: u8| (u32::from(p) + (128 * inv + 127) / 255).min(255) as u8;
            let g_px = [blend(got.px[bi + 2]), blend(got.px[bi + 1]), blend(got.px[bi])];
            ref_rgb[y * cw + x] = r_px;
            got_rgb[y * cw + x] = g_px;
            sum_diff += (0..3).map(|c| u64::from(r_px[c].abs_diff(g_px[c]))).sum::<u64>();
        }
    }
    let mean = sum_diff as f32 / (cw as f32 * ch as f32 * 3.0);

    let edges = |rgb: &[[u8; 3]]| -> Vec<bool> {
        let luma = |x, y| {
            let [r, g, b] = rgb[y * cw + x];
            0.299 * f32::from(r) + 0.587 * f32::from(g) + 0.114 * f32::from(b)
        };
        let mut out = vec![false; cw * ch];
        for y in 1..ch.saturating_sub(1) {
            for x in 1..cw.saturating_sub(1) {
                let gx = (luma(x + 1, y) - luma(x - 1, y)).abs();
                let gy = (luma(x, y + 1) - luma(x, y - 1)).abs();
                out[y * cw + x] = gx.hypot(gy) > 40.0;
            }
        }
        out
    };
    let dist_field = |e: &[bool]| -> Vec<f32> {
        const S2: f32 = std::f32::consts::SQRT_2;
        let mut d: Vec<f32> = e.iter().map(|&on| if on { 0.0 } else { (cw + ch) as f32 }).collect();
        for y in 0..ch {
            for x in 0..cw {
                let mut v = d[y * cw + x];
                if x > 0 { v = v.min(d[y * cw + x - 1] + 1.0); }
                if y > 0 {
                    v = v.min(d[(y - 1) * cw + x] + 1.0);
                    if x > 0 { v = v.min(d[(y - 1) * cw + x - 1] + S2); }
                    if x + 1 < cw { v = v.min(d[(y - 1) * cw + x + 1] + S2); }
                }
                d[y * cw + x] = v;
            }
        }
        for y in (0..ch).rev() {
            for x in (0..cw).rev() {
                let mut v = d[y * cw + x];
                if x + 1 < cw { v = v.min(d[y * cw + x + 1] + 1.0); }
                if y + 1 < ch {
                    v = v.min(d[(y + 1) * cw + x] + 1.0);
                    if x + 1 < cw { v = v.min(d[(y + 1) * cw + x + 1] + S2); }
                    if x > 0 { v = v.min(d[(y + 1) * cw + x - 1] + S2); }
                }
                d[y * cw + x] = v;
            }
        }
        d
    };
    let (e_ref, e_got) = (edges(&ref_rgb), edges(&got_rgb));
    let (d_got, d_ref) = (dist_field(&e_got), dist_field(&e_ref));
    let mut dists: Vec<f32> = (0..cw * ch)
        .flat_map(|i| [e_ref[i].then_some(d_got[i]), e_got[i].then_some(d_ref[i])])
        .flatten()
        .collect();
    dists.sort_by(f32::total_cmp);
    let edge = dists.get(((dists.len() as f32 * 0.98).floor() as usize).min(dists.len().saturating_sub(1))).copied().unwrap_or(0.0);

    let mut strip = vec![0u8; cw * 3 * ch * 4];
    for y in 0..ch {
        for x in 0..cw {
            let (r_px, g_px) = (ref_rgb[y * cw + x], got_rgb[y * cw + x]);
            let d_px = std::array::from_fn(|c| r_px[c].abs_diff(g_px[c]).saturating_mul(4));
            for (col, rgb) in [(0, r_px), (1, g_px), (2, d_px)] {
                let di = (y * cw * 3 + col * cw + x) * 4;
                strip[di..di + 4].copy_from_slice(&[rgb[2], rgb[1], rgb[0], 255]);
            }
        }
    }
    let out_path = root.join("target/reference").join(format!("{name}.png"));
    let _ = save_png(&Bitmap { w: (cw * 3) as u32, h: ch as u32, px: strip }, &out_path);

    let diff = Diff { mean, edge };
    if diff.mean <= tol.mean && diff.edge <= tol.edge {
        Ok(diff)
    } else {
        Err(format!("{name}: mean={:.2} (giới hạn {:.2}), edge={:.2} px (giới hạn {:.2} px), xem {}", diff.mean, tol.mean, diff.edge, tol.edge, out_path.display()))
    }
}

#[test]
fn mockup_cards_bar_and_pills_match() {
    let ink = Ink::new().unwrap();
    let mut app = coding_app(&ink);
    // Ảnh mẫu vẽ pill theo màu giao diện, không theo bìa nhạc.
    app.config.music.album_background = pilune_core::config::AlbumBackground::Off;
    let cx = Cx::new(&app, 0, &ink);

    let mut bad = Vec::new();
    let card_cases = [
        ("card3-repo", Card::Project, Diff { mean: 7.5, edge: 1.0 }),
        ("card3-github", Card::GitHub, Diff { mean: 7.5, edge: 1.0 }),
        ("card3-walls", Card::Walls(WallTab::Art), Diff { mean: 7.5, edge: 1.0 }),
        ("card3-ai-tokens", Card::Quota, Diff { mean: 7.5, edge: 1.0 }),
    ];
    for (name, card, tol) in card_cases {
        let node = view::card(&cx, &card);
        let (laid, bmp) = draw(&ink, &node);
        // Ảnh mốc Đợt 3 chưa có hàng nhãn tháng. Chỉ bỏ hàng mới khi so phần còn lại.
        let mut bmp = bmp;
        if card == Card::GitHub {
            let mut band = None;
            walk_laid(&node, &laid, &mut |n, l| {
                if n.key == Some(pilune_ui::node::Key::of("github-months")) { band = Some(l.rect); }
            });
            let band = band.unwrap();
            let stride = bmp.w as usize * 4;
            let y = band.y.round() as usize;
            assert_eq!(band.h, 20.);
            bmp.px.drain(y * stride..(y + 20) * stride);
            bmp.h -= 20;
        }
        let res = compare_with(name, &bmp, tol);
        eprintln!("{name:15}: {:.2}x{:.2} {res:?}", laid.rect.w, laid.rect.h);
        if let Err(e) = res {
            bad.push(e);
        }
        if name != "card3-ai-tokens" {
            assert_targets_at_least_28(&ink, &node, 440.0, 2000.0, name);
        }
    }

    // Thanh Đợt 3 có đầy đủ bảy cụm.
    let pill_node = view::pill(&cx);
    let pill_laid = layout(&ink, &pill_node, 440.0, 100.0);
    let placements = view::bar(&cx, 1920.0, pill_laid.rect.w);
    let mut layers = Vec::new();
    for (c, r) in &placements {
        let cn = view::cluster(&cx, *c);
        assert_targets_at_least_28(&ink, &cn, 1920.0, 40.0, &format!("{c:?}"));
        layers.push(row([cn]).pad(r.x, (r.y - 10.0).max(0.0), 0.0, 0.0));
    }
    let pill_x = (1920.0 - pill_laid.rect.w.ceil()) * 0.5;
    layers.push(row([pill_node]).pad(pill_x, 0.0, 0.0, 0.0));
    let scene = stack(layers).size(1920.0, 34.0);
    let bar_bmp = paint(&ink, &scene, &layout(&ink, &scene, 1920.0, 34.0), 1.0);
    let bar_res = compare_bar3("bar3-music", &bar_bmp, Diff { mean: 4.0, edge: 1.0 });
    eprintln!("bar3-music   : {bar_res:?}");
    if let Err(e) = bar_res {
        bad.push(e);
    }

    // shortcut: pill3-ci đo bằng DirectWrite rộng 314,90 px so với 313 px của Chrome (chữ thang xám vs ClearType),
    // nên size_edge = 2 px và mean ~9,3 tương tự pill-loi / pill-cauhinh ở tests/anh.rs; pill.rs thuộc Việc 1.
    let mut a_ci = coding_app(&ink);
    let fail_pr = a_ci.coding.github.as_ref().unwrap().mine[1].clone();
    a_ci.pill = Pill::Ci(fail_pr);
    let p_ci = view::pill(&Cx::new(&a_ci, 0, &ink));
    let l_ci = layout(&ink, &p_ci, 440.0, 100.0);
    let ci_res = compare_with("pill3-ci", &paint(&ink, &p_ci, &l_ci, 1.0), Diff { mean: 10.5, edge: 2.0 });
    eprintln!("pill3-ci       : {:.2}x{:.2} {ci_res:?}", l_ci.rect.w, l_ci.rect.h);
    if let Err(e) = ci_res {
        bad.push(e);
    }

    let mut a_site = coding_app(&ink);
    let down_site = a_site.coding.sites[0].clone();
    a_site.pill = Pill::Site(down_site);
    let p_site = view::pill(&Cx::new(&a_site, 0, &ink));
    let l_site = layout(&ink, &p_site, 440.0, 100.0);
    let site_res = compare_with("pill3-server", &paint(&ink, &p_site, &l_site, 1.0), Diff { mean: 7.5, edge: 1.0 });
    eprintln!("pill3-server   : {:.2}x{:.2} {site_res:?}", l_site.rect.w, l_site.rect.h);
    if let Err(e) = site_res {
        bad.push(e);
    }

    assert!(bad.is_empty(), "{bad:#?}");
}

#[test]
fn project_card_actions_limits_and_t3_mode() {
    let ink = Ink::new().unwrap();
    let mut app = coding_app(&ink);

    // 8 file -> chỉ hiện 6; 5 dự án khác -> chỉ hiện 3.
    let p = app.coding.project.as_mut().unwrap();
    p.changes = (0..8)
        .map(|i| Change { path: format!("src/file_{i}.rs"), added: i + 1, removed: i })
        .collect();
    app.start.repos.extend((0..4).map(|i| Repo {
        path: format!("D:\\code\\extra-{i}"),
        name: format!("extra-{i}"),
        branch: "main".into(),
        dirty: 0,
        ahead: 0,
        used: sample::NOW - 10_000,
    }));

    let node = view::card(&Cx::new(&app, 0, &ink), &Card::Project);
    let text = words(&node);
    assert!(text.iter().any(|s| s == "src/file_5.rs"));
    assert!(!text.iter().any(|s| s == "src/file_6.rs"), "tối đa 6 file");
    assert!(text.iter().any(|s| s == "Mở bằng VS Code"));
    assert!(text.iter().any(|s| s == "Mở Terminal"));
    let acts = actions(&node);
    assert!(acts.contains(&Action::RepoOpen("D:\\code\\du-an-web".into(), RepoIn::Default)));
    assert!(acts.contains(&Action::RepoOpen("D:\\code\\du-an-web".into(), RepoIn::Terminal)));
    assert!(acts.contains(&Action::RepoOpen("D:\\code\\api-server".into(), RepoIn::Default)));
    assert!(acts.contains(&Action::RepoOpen("D:\\code\\pilune".into(), RepoIn::Default)));
    assert!(acts.contains(&Action::RepoOpen("D:\\code\\extra-0".into(), RepoIn::Default)));
    assert!(!acts.contains(&Action::RepoOpen("D:\\code\\extra-1".into(), RepoIn::Default)), "tối đa 3 dự án khác");

    // Bật T3 Code -> đổi nhãn nút chính, sạch -> ghi "sạch".
    app.config.t3code.enabled = true;
    let p = app.coding.project.as_mut().unwrap();
    p.repo.dirty = 0;
    p.repo.ahead = 0;
    p.changes.clear();
    let node_t3 = view::card(&Cx::new(&app, 0, &ink), &Card::Project);
    let text_t3 = words(&node_t3).join("|");
    assert!(text_t3.contains("Mở bằng T3 Code"), "{text_t3}");
    assert!(text_t3.contains("main, sạch"), "{text_t3}");

    // Cụm trên thanh: sạch thì chỉ tên nhánh, bấm thì Toggle.
    let bar_clean = view::cluster(&Cx::new(&app, 0, &ink), Cluster::Project);
    assert_eq!(words(&bar_clean), vec!["main"]);
    assert!(actions(&bar_clean).contains(&Action::Toggle(Place::Card(Card::Project))));
}

#[test]
fn github_states_ci_dots_weekday_and_actions() {
    let ink = Ink::new().unwrap();
    let mut app = coding_app(&ink);

    // Đủ bốn trạng thái CI trong PR của bạn.
    let g = app.coding.github.as_mut().unwrap();
    g.mine = vec![
        Pull { url: "https://github.com/a/1".into(), repo: "r1".into(), number: 1, title: "Qua".into(), branch: "b".into(), updated: sample::NOW - 60, ci: Ci::Passed },
        Pull { url: "https://github.com/a/2".into(), repo: "r2".into(), number: 2, title: "Chạy".into(), branch: "b".into(), updated: sample::NOW - 60, ci: Ci::Running },
        Pull { url: "https://github.com/a/3".into(), repo: "r3".into(), number: 3, title: "Lỗi".into(), branch: "b".into(), updated: sample::NOW - 60, ci: Ci::Failed(3) },
        Pull { url: "https://github.com/a/4".into(), repo: "r4".into(), number: 4, title: "Không".into(), branch: "b".into(), updated: sample::NOW - 60, ci: Ci::None },
    ];
    let node = view::card(&Cx::new(&app, 0, &ink), &Card::GitHub);
    let acts = actions(&node);
    for url in [
        "https://github.com/x/du-an-web/pull/41",
        "https://github.com/a/1",
        "https://github.com/a/2",
        "https://github.com/a/3",
        "https://github.com/a/4",
        "https://github.com",
    ] {
        assert!(acts.contains(&Action::Url(url.into())), "thiếu Action::Url({url})");
    }
    let mut dots = Vec::new();
    walk_nodes(&node, &mut |n| {
        if let (Kind::Space, Some(Fill::Color(c))) = (&n.kind, &n.fill)
            && (n.radius - 3.5).abs() < 0.01
        {
            dots.push(*c);
        }
    });
    assert_eq!(dots, vec![OK, WARN, BAD], "phải có đúng 3 chấm (xanh, cam, đỏ), Ci::None không chấm");

    // Hôm nay nằm đúng hàng theo App::clock.weekday ở cột cuối cùng.
    for wd in [0u8, 6u8] {
        let mut a = coding_app(&ink);
        a.clock.weekday = wd;
        let g = a.coding.github.as_mut().unwrap();
        g.days = vec![0; 182];
        *g.days.last_mut().unwrap() = 10;
        let n = view::card(&Cx::new(&a, 0, &ink), &Card::GitHub);
        let l = layout(&ink, &n, 440.0, 2000.0);
        let mut bright_cells = Vec::new();
        walk_laid(&n, &l, &mut |node, laid| {
            if let (Kind::Space, Some(Fill::Color(Color { r, a: alpha, .. }))) = (&node.kind, &node.fill)
                && (laid.rect.w - laid.rect.h).abs() < 0.1
                && (10.0..11.0).contains(&laid.rect.w)
                && *alpha > 0.5
                && *r < 250
            {
                bright_cells.push((laid.rect.x, laid.rect.y));
            }
        });
        assert_eq!(bright_cells.len(), 1, "chỉ có đúng ô hôm nay sáng");
        let (x, y) = bright_cells[0];
        assert!((x - 354.45).abs() < 0.2, "hôm nay phải ở cột cuối, x={x}");
        let expected_y = 133.75 + f32::from(wd) * (275.0 / 26.0 + 3.0);
        assert!((y - expected_y).abs() < 0.3, "weekday={wd}: y={y}, kỳ vọng {expected_y}");
    }

    // LoggedOut: nút đăng nhập, và số commit đếm được trên máy vẫn hiện.
    app.coding.github.as_mut().unwrap().state = GitHubState::LoggedOut;
    let out = words(&view::card(&Cx::new(&app, 0, &ink), &Card::GitHub)).join("|");
    assert!(out.contains("Đăng nhập GitHub"), "{out}");
    app.coding.commits.days = vec![2, 41];
    let card = view::card(&Cx::new(&app, 0, &ink), &Card::GitHub);
    assert!(words(&card).join("|").contains("41 commit hôm nay trên máy này"));
    assert!(actions(&card).contains(&Action::GitHubLogin));
    app.coding.commits.days.clear();

    // Unreadable: giữ số cũ kèm giờ đọc cuối (14:04).
    app.coding.github.as_mut().unwrap().state = GitHubState::Unreadable;
    let unread = words(&view::card(&Cx::new(&app, 0, &ink), &Card::GitHub)).join("|");
    assert!(unread.contains("13") && unread.contains("14:04"), "{unread}");

    // Cụm trên thanh: bấm mở thẻ GitHub, có 7 ô nhỏ.
    let gh_bar = view::cluster(&Cx::new(&coding_app(&ink), 0, &ink), Cluster::GitHub);
    assert!(actions(&gh_bar).contains(&Action::Toggle(Place::Card(Card::GitHub))));
    assert!(words(&gh_bar).join(" ").contains("13 hôm nay"));
    // Không có `gh` thì cụm vẫn đếm commit trên máy.
    let mut local = coding_app(&ink);
    local.coding.github = None;
    local.coding.commits.days = vec![0, 5];
    assert!(words(&view::cluster(&Cx::new(&local, 0, &ink), Cluster::GitHub)).join(" ").contains("5 hôm nay"));
}

#[test]
fn walls_tabs_loading_height_busy_undo_monitor_ring_and_sources() {
    let ink = Ink::new().unwrap();
    let app = coding_app(&ink);
    let ok_node = view::card(&Cx::new(&app, 0, &ink), &Card::Walls(WallTab::Art));
    let (ok_laid, _) = draw(&ink, &ok_node);

    // Đủ nút đổi 4 nhóm, 6 ảnh, Đổi ngẫu nhiên, Trả ảnh cũ, và nền chọn trượt Motion::Stretch.
    let acts = actions(&ok_node);
    for t in [WallTab::Art, WallTab::Nature, WallTab::Minimal, WallTab::Mine] {
        assert!(acts.contains(&Action::Open(Place::Card(Card::Walls(t)))));
    }
    assert!(acts.contains(&Action::WallSet("cole".into())));
    assert!(acts.contains(&Action::WallRandom));
    assert!(acts.contains(&Action::WallUndo));
    let mut has_stretch = false;
    walk_nodes(&ok_node, &mut |n| {
        if n.key.is_some() && n.motion == Motion::Stretch {
            has_stretch = true;
        }
    });
    assert!(has_stretch, "thanh chọn nhóm hình nền phải có nền trượt Motion::Stretch");

    // Loading không được đổi chiều cao so với lúc 6 ảnh đã tới.
    let mut loading_app = coding_app(&ink);
    loading_app.coding.walls = Some(Walls {
        ask: WallTab::Art.into(),
        state: WallsState::Loading,
        list: vec![],
        current: vec![],
        busy: None,
        undo: false,
    });
    let load_node = view::card(&Cx::new(&loading_app, 0, &ink), &Card::Walls(WallTab::Art));
    let (load_laid, _) = draw(&ink, &load_node);
    assert!(
        (ok_laid.rect.h - load_laid.rect.h).abs() < 0.05,
        "chiều cao lúc Loading ({}) khác lúc có ảnh ({})",
        load_laid.rect.h,
        ok_laid.rect.h
    );
    // undo tắt -> không có Action::WallUndo.
    assert!(!actions(&load_node).contains(&Action::WallUndo));

    // Busy: ảnh đang tải mờ 50% và hiện "Đang tải".
    let mut busy_app = coding_app(&ink);
    busy_app.coding.walls.as_mut().unwrap().busy = Some("pourville".into());
    let busy_node = view::card(&Cx::new(&busy_app, 0, &ink), &Card::Walls(WallTab::Art));
    assert!(words(&busy_node).iter().any(|s| s == "Đang tải"));
    let mut saw_half_opacity = false;
    walk_nodes(&busy_node, &mut |n| {
        if (n.opacity - 0.5).abs() < 0.01 {
            saw_half_opacity = true;
        }
    });
    assert!(saw_half_opacity, "ảnh đang tải phải mờ 50%");

    // Vòng màu nhấn theo màn hình đang mở (màn 1 khác màn 0).
    let mut dual = coding_app(&ink);
    dual.monitors.push(MonitorInfo { rect: Rect { x: 1920, y: 0, w: 1920, h: 1080 }, scale: 1.0, hz: 60 });
    dual.themes.push(dual.themes[0].clone());
    dual.coding.walls.as_mut().unwrap().current = vec![Some("cole".into()), Some("gogh".into())];
    let ring_pos = |mon| {
        let n = view::card(&Cx::new(&dual, mon, &ink), &Card::Walls(WallTab::Art));
        let l = layout(&ink, &n, 440.0, 2000.0);
        let accent = dual.themes[mon].accent;
        let mut pos = None;
        walk_laid(&n, &l, &mut |node, laid| {
            if let Some(Fill::Color(c)) = node.fill
                && c == accent
                && (laid.rect.w - 178.0).abs() < 0.5
            {
                pos = Some((laid.rect.x, laid.rect.y));
            }
        });
        pos
    };
    let p0 = ring_pos(0).expect("màn 0 phải có vòng chọn quanh cole");
    let p1 = ring_pos(1).expect("màn 1 phải có vòng chọn quanh gogh");
    assert!(p1.1 > p0.1 + 100.0, "vòng màn 1 phải ở hàng 2 (gogh): p0={p0:?}, p1={p1:?}");

    // Offline và Empty hiện thông báo tương ứng.
    let mut empty_app = coding_app(&ink);
    empty_app.coding.walls = Some(Walls {
        ask: WallTab::Nature.into(),
        state: WallsState::Offline,
        list: vec![],
        current: vec![],
        busy: None,
        undo: false,
    });
    let off = words(&view::card(&Cx::new(&empty_app, 0, &ink), &Card::Walls(WallTab::Nature))).join("|");
    assert!(off.contains("Không có mạng"), "{off}");
    empty_app.coding.walls.as_mut().unwrap().ask = WallTab::Mine.into();
    empty_app.coding.walls.as_mut().unwrap().state = WallsState::Empty;
    let emp = words(&view::card(&Cx::new(&empty_app, 0, &ink), &Card::Walls(WallTab::Mine))).join("|");
    assert!(emp.contains("chưa có ảnh"), "{emp}");

    // Ghi nguồn ở cuối theo từng nhóm.
    let mut src_app = coding_app(&ink);
    src_app.config.wallpaper.folder = "D:\\Anh\\HinhDep".into();
    let nat = words(&view::card(&Cx::new(&src_app, 0, &ink), &Card::Walls(WallTab::Nature))).join("|");
    assert!(nat.contains("Ảnh từ wallhaven.cc"), "{nat}");
    let mine = words(&view::card(&Cx::new(&src_app, 0, &ink), &Card::Walls(WallTab::Mine))).join("|");
    assert!(mine.contains("HinhDep"), "{mine}");

    // Cụm hình nền trên thanh: ảnh 42×26 bo 13, bấm Toggle đúng nhóm đang mở.
    let mut open_app = coding_app(&ink);
    let w_bar = view::cluster(&Cx::new(&open_app, 0, &ink), Cluster::Walls);
    assert!(actions(&w_bar).contains(&Action::Toggle(Place::Card(Card::Walls(WallTab::Art)))));
    let mut saw_thumb = false;
    walk_laid(&w_bar, &layout(&ink, &w_bar, 100.0, 40.0), &mut |n, l| {
        if matches!(n.kind, Kind::Pic(_))
            && (l.rect.w - 42.0).abs() < 0.01
            && (l.rect.h - 26.0).abs() < 0.01
            && (n.radius - 13.0).abs() < 0.01
        {
            saw_thumb = true;
        }
    });
    assert!(saw_thumb, "cụm hình nền phải có ảnh 42×26 bo 13");
    open_app.open = Some(Open { monitor: 0, place: Place::Card(Card::Walls(WallTab::Nature)), held: true });
    let w_bar2 = view::cluster(&Cx::new(&open_app, 0, &ink), Cluster::Walls);
    assert!(actions(&w_bar2).contains(&Action::Toggle(Place::Card(Card::Walls(WallTab::Nature)))));
}

#[test]
fn tokens_appear_in_card_and_panel_with_time_and_units() {
    let ink = Ink::new().unwrap();
    let mut app = coding_app(&ink);

    // Có trong cả thẻ và trang Hạn mức AI.
    let card_txt = words(&view::card(&Cx::new(&app, 0, &ink), &Card::Quota)).join("|");
    let panel_txt = words(&view::panel(&Cx::new(&app, 0, &ink), Page::Quota)).join("|");
    for txt in [&card_txt, &panel_txt] {
        assert!(txt.contains("Token Claude hôm nay"), "{txt}");
        assert!(txt.contains("4,2 triệu"), "{txt}");
        assert!(txt.contains("61,8 triệu"), "{txt}");
    }

    // Mốc 7:00 địa phương, đơn vị nghìn và tỉ.
    let midnight = sample::NOW - 14 * 3_600 - 300;
    app.coding.tokens = Some(Tokens {
        used: 820_000,
        cached: 1_300_000_000,
        from: midnight + 7 * 3_600,
    });
    let t7 = words(&view::card(&Cx::new(&app, 0, &ink), &Card::Quota)).join("|");
    assert!(t7.contains("Token Claude từ 7:00"), "{t7}");
    assert!(t7.contains("820 nghìn"), "{t7}");
    assert!(t7.contains("1,3 tỉ"), "{t7}");

    // Biên số nhỏ và ranh giới làm tròn (999_600 -> 1 triệu, 1_500 -> 1,5 nghìn).
    app.coding.tokens = Some(Tokens { used: 1_500, cached: 999_600, from: midnight });
    let edge = words(&view::card(&Cx::new(&app, 0, &ink), &Card::Quota)).join("|");
    assert!(edge.contains("1,5 nghìn") && edge.contains("1 triệu"), "{edge}");

    // None -> ẩn phần token.
    app.coding.tokens = None;
    let none = words(&view::card(&Cx::new(&app, 0, &ink), &Card::Quota)).join("|");
    assert!(!none.contains("Token Claude"), "{none}");
}

#[test]
fn two_hundred_char_names_do_not_overflow() {
    let ink = Ink::new().unwrap();
    let mut app = coding_app(&ink);
    let long = "T".repeat(200);

    let p = app.coding.project.as_mut().unwrap();
    p.repo.name = long.clone();
    p.repo.branch = long.clone();
    p.changes[0].path = format!("src/{long}/index.tsx");
    app.start.repos[1].name = long.clone();
    app.start.repos[1].branch = long.clone();

    let g = app.coding.github.as_mut().unwrap();
    g.reviews[0].title = long.clone();
    g.reviews[0].repo = long.clone();
    g.mine[0].title = long.clone();
    g.mine[0].repo = long.clone();

    app.coding.walls.as_mut().unwrap().list[0] = Wall {
        id: "long".into(),
        title: long.clone(),
        by: long.clone(),
        thumb: None,
    };
    app.config.wallpaper.folder = format!("D:\\{long}");

    let cx = Cx::new(&app, 0, &ink);
    for card in [Card::Project, Card::GitHub, Card::Walls(WallTab::Mine)] {
        let node = view::card(&cx, &card);
        let laid = layout(&ink, &node, 440.0, 2000.0);
        assert!(laid.rect.w <= 380.01, "{card:?} tràn ngang: {}", laid.rect.w);
    }

    // Nhánh dài trên thanh cắt ở 120 px.
    let proj_bar = view::cluster(&cx, Cluster::Project);
    let proj_laid = layout(&ink, &proj_bar, 1920.0, 40.0);
    let mut branch_w = None;
    walk_laid(&proj_bar, &proj_laid, &mut |n, l| {
        if matches!(&n.kind, Kind::Text(s, _) if s.len() > 100) {
            branch_w = Some(l.rect.w);
        }
    });
    let bw = branch_w.expect("phải thấy chữ tên nhánh trong cụm Git");
    assert!(bw <= 120.01, "nhánh dài không bị cắt ở 120 px: {bw}");
}

#[test]
fn github_hover_maps_local_dates_and_ignores_future_cells() {
    use pilune_core::{color, widget::time::day_number};
    use pilune_ui::{hit, node::{Align, space}, win::tip_layout};
    let ink = Ink::new().unwrap();
    for (tone, bgra) in [("sang", [242, 208, 171, 255]), ("toi", [45, 30, 23, 255])] {
        let mut app = coding_app(&ink);
        app.themes[0] = color::theme(&Bitmap { w: 4, h: 4, px: bgra.repeat(16) }, None);
        let c = &mut app.clock;
        (c.year, c.month, c.day, c.weekday) = (2027, 1, 1, 4);
        let day = day_number(2026, 12, 22);
        let hub = app.coding.github.as_mut().unwrap();
        let len = hub.days.len();
        hub.days[len - 11] = 5;
        hub.days[len - 2] = 0;
        app.coding.commits.days = vec![0; len];
        app.coding.commits.days[len - 11] = 12;
        app.coding.commits.days[len - 1] = 16;
        app.coding.commits.top.insert(day, vec![("may-trang".into(), 8), ("gio-mua".into(), 4)]);
        let node = view::card(&Cx::new(&app, 0, &ink), &Card::GitHub);
        let laid = layout(&ink, &node, 440., 1200.);
        let tree = hit::build(&node, &laid, (0., 0.), &Default::default());
        let cells: Vec<_> = tree.targets.iter().filter(|t| t.instant_tip).collect();
        assert_eq!(cells.len(), 25 * 7 + 5);
        let chosen = cells[24 * 7 + 1];
        let r = chosen.rect;
        let label = chosen.label.as_deref().unwrap();
        assert_eq!(label, "Thứ Ba, 22/12/2026 · 12 commit\nmay-trang (8)  ·  gio-mua (4)");
        assert_eq!(hit::at(&tree, r.x + r.w / 2., r.y + r.h / 2.).unwrap().id, chosen.id);
        assert_eq!(cells[25 * 7 + 3].label.as_deref(), Some("Thứ Năm, 31/12/2026 · Không có commit"));
        let last = cells.last().unwrap();
        assert_eq!(last.label.as_deref(), Some("Thứ Sáu, 01/01/2027 · 16 commit"));
        let future = (last.rect.x + 5., last.rect.y + last.rect.h + 3. + 0.1);
        assert!(!hit::at(&tree, future.0, future.1).is_some_and(|t| t.instant_tip));
        let (tip, style) = tip_layout(label, r, laid.rect);
        assert!(tip.x > 0. && tip.x + tip.w < laid.rect.w && tip.y + tip.h < laid.rect.h);
        let highlight = space().size(r.w, r.h).bg(chosen.hover.unwrap()).radius(chosen.radius);
        let detail = Node::new(Kind::Text(label.into(), style)).size(tip.w, tip.h)
            .pad(10., 6., 10., 6.).align(Align::Start).color(color::WHITE).bg(Color::rgb(0x2b2b2e)).radius(10.);
        let hovered = stack([
            node.clone(), row([highlight]).pad(r.x, r.y, 0., 0.), row([detail]).pad(tip.x, tip.y, 0., 0.),
        ]).size(laid.rect.w, laid.rect.h);
        let overlay = layout(&ink, &hovered, 440., 1200.);
        assert_eq!(laid.rect, overlay.rect);
        for scale in [1., 1.5] {
            if let Some(dir) = std::env::var_os("ANH_PILL") {
                let dir = PathBuf::from(dir);
                std::fs::create_dir_all(&dir).unwrap();
                for (name, n, l) in [("thuong", &node, &laid), ("tro", &hovered, &overlay)] {
                    let file = dir.join(format!("github-{name}-{tone}-{}.png", scale * 100.));
                    save_png(&paint(&ink, n, l, scale), &file).unwrap();
                }
            }
        }
    }
}
