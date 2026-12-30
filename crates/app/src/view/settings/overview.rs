use super::*;

pub(super) fn hello(cx: &Cx, s: &Settings) -> Vec<N> {
    let app = cx.app;
    let c = &app.config;
    let shape = |name, v: BarShape, key| (name, c.pill.shape == v, choose("pill", "shape", key));

    use pilune_core::config::AutoHide;
    let hide = |name, value, key| (name, c.bar.auto_hide == value, choose("bar", "auto_hide", key));
    let size = |name, value, key| (name, c.appearance.size == value, choose("appearance", "size", key));
    let jump_row = |id, label: &str| {
        let r = spec(id);
        row([ellipsis(label, 13., 600).grow(), icon("f-chevron-right", 13.)])
            .size((W - GAP) * 0.5 - 20., 28.)
            .radius(6.)
            .hover(HOVER)
            .button(label, act(Do::Jump { tab: r.tab, row: (r.title)().into() }))
            .tip(r.tab.path())
    };
    let tile = |id, label: &str, control: N| {
        col([jump_row(id, label), control]).size((W - GAP) * 0.5, 78.).pad(10., 5., 10., 8.).radius(12.).bg(TILE)
    };
    let lang_tile = {
        let label = Tab::Language.name();
        let jump = jump_row(175, label);
        let trigger = language_trigger(label, c.appearance.language, s.language_menu);
        if s.language_menu {
            col([jump, trigger, language_menu_items(cx, label, c.appearance.language).pad(0., 6., 0., 2.)])
                .w(Len::Px((W - GAP) * 0.5))
                .pad(10., 5., 10., 8.)
                .radius(12.)
                .bg(TILE)
        } else {
            col([jump, trigger]).size((W - GAP) * 0.5, 78.).pad(10., 5., 10., 8.).radius(12.).bg(TILE)
        }
    };
    let compact = |label, options: &[(&str, bool, Action)]| {
        let n = options.len() as f32;
        row(options
            .iter()
            .map(|(name, on, action)| {
                row([text(*name, 12., 500)])
                    .size(288. / n, 30.)
                    .center()
                    .radius(7.)
                    .bg(WHITE.alpha(if *on { 0.21 } else { 0.05 }))
                    .hover(HOVER)
                    .button(format!("{label} {name}"), action.clone())
            })
            .collect::<Vec<_>>())
    };
    let quick = vec![
        lang_tile,
        tile(
            1,
            (spec(1).title)(),
            compact((spec(1).title)(), &edge_choices(cx)),
        ),
        tile(
            4,
            (spec(4).title)(),
            compact(
                (spec(4).title)(),
                &[
                    hide(t!("Không", "Off"), AutoHide::Never, "never"),
                    hide(t!("Luôn", "Always"), AutoHide::Always, "always"),
                    hide(t!("Phóng to", "Maximized"), AutoHide::Maximized, "maximized"),
                    hide(t!("Chạm thanh", "Overlap"), AutoHide::Touching, "touching"),
                ],
            ),
        ),
        tile(
            36,
            (spec(36).title)(),
            segments(cx, "Pill", &[shape(t!("Nổi", "Floating"), BarShape::Floating, "floating"), shape("Notch", BarShape::Notch, "notch")]),
        ),
        tile(49, t!("Chủ đề", "Theme"), button(look::preset(&c.appearance.theme).map_or(Tab::Look.name(), |p| p.name), act(Do::Open(Tab::Look)))),
        tile(
            65,
            (spec(65).title)(),
            compact(
                (spec(65).title)(),
                &[
                    size(t!("Nhỏ", "Small"), UiSize::Small, "small"),
                    size(t!("Vừa", "Medium"), UiSize::Medium, "medium"),
                    size(t!("Lớn", "Large"), UiSize::Large, "large"),
                    size(t!("Rất lớn", "Extra large"), UiSize::ExtraLarge, "extra_large"),
                ],
            ),
        ),
        tile(176, (spec(176).title)(), onoff(cx, (spec(176).title)(), app.autostart, Action::Autostart(!app.autostart))),
        tile(
            135,
            (spec(135).title)(),
            button(if c.weather.place.is_empty() { t!("Chọn", "Choose") } else { &c.weather.place }, act(Do::Open(Tab::Weather))),
        ),
    ];
    let done = row([text(t!("Xong", "Done"), 14.0, 600).color(BLACK)])
        .h(Len::Px(36.0))
        .pad(24.0, 0.0, 24.0, 0.0)
        .center()
        .bg(cx.theme().accent)
        .hover(WHITE.alpha(0.15))
        .radius(10.0)
        .button(t!("Xong", "Done"), act(Do::Close));

    let mut status = Vec::new();
    if matches!(app.update, Update::Ready(_)) {
        status.push(update_row(app));
    }
    if app.taskbar_shown {
        status.push(setting(
            t!("Taskbar Windows đang hiện", "Windows taskbar is visible"),
            t!("Khi thoát Tasba, taskbar sẽ hiện lại", "It will return when you exit Tasba"),
            button(t!("Ẩn đi", "Hide it"), Action::ShowTaskbar),
        ));
    }
    let mut out = vec![screen_map(cx)];
    if !status.is_empty() {
        out.push(group("", status));
    }
    out.push(title(t!("Hay chỉnh nhất", "Most asked")).pad(4., 0., 0., 8.));
    out.push(tiles(quick));
    let recent: Vec<_> = app
        .recent_settings
        .iter()
        .filter(|change| change.recorded())
        .map(|change| {
            let state = Settings { tab: change.tab, advanced: true, ..Settings::default() };
            let nodes = body(cx, &state);
            let label = recent_title(&nodes, change.field).unwrap_or(change.tab.name());
            let jump = row([icon("f-chevron-right", 14.)])
                .size(32., 32.)
                .center()
                .radius(8.)
                .hover(HOVER)
                .button(change.tab.path(), act(Do::Jump { tab: change.tab, row: label.into() }));
            let detail = tf!("{} · Trước đó: {}", "{} · Previously: {}", change.tab.path(), change.previous_label());
            setting(label, &detail, row([button(t!("Hoàn tác", "Undo"), act(Do::UndoChange(change.clone()))), jump]).gap(6.))
        })
        .collect();
    if !recent.is_empty() {
        out.push(group(t!("Vừa thay đổi", "Recently changed"), recent));
    }
    let count: usize = Tab::ALL.iter().map(|&tab| pilune_core::config::page::changed(tab, c).len()).sum();
    if count > 0 {
        out.push(note(&tf!("Đã đổi so với mặc định: {}", "Changed from default: {}", count)));
    }
    if s.hello {
        out.push(row([done]).w(Len::Px(W)).justify(Align::End));
    }
    out
}

/// Màn hình thu nhỏ theo đúng cấu hình đang dùng: bấm vào phần nào thì tới trang chỉnh phần đó.
fn screen_map(cx: &Cx) -> N {
    const H: f32 = 172.0;
    const BAR: f32 = 36.0;
    let theme = cx.theme();
    let pill_cx = cx.for_pill();
    let floating = cx.app.config.pill.shape == BarShape::Floating;
    let part = |image: &'static str, label: &str, tip: &str, to: Do| {
        row([icon(image, 16.0), text(label, 13.0, 600)])
            .gap(7.0)
            .center()
            .h(Len::Px(BAR))
            .pad(12.0, 0.0, 12.0, 0.0)
            .radius(BAR * 0.5)
            .hover(CHIP_HOVER)
            .button(tip, act(to))
    };
    let island = |kids: Vec<N>| {
        let n = row(kids).h(Len::Px(BAR)).radius(BAR * 0.5);
        if floating { n.fill(Fill::Fade(vec![(0.0, theme.top), (1.0, theme.deep)])) } else { n }
    };
    let left = island(vec![
        part("i-windows11", "Start", t!("Chỉnh Start và phím tắt", "Edit Start and shortcuts"), Do::Open(Tab::Start)),
        part("k-apps", t!("Ứng dụng", "Apps"), t!("Chỉnh ứng dụng trên thanh", "Edit apps on the bar"), Do::Open(Tab::Apps)),
    ]);
    let right = island(vec![
        part("k-puzzle-piece", t!("Tiện ích", "Widgets"), t!("Chỉnh tiện ích trên thanh", "Edit widgets on the bar"), Do::Widgets),
        part("k-calendar", t!("Giờ", "Clock"), t!("Chỉnh đồng hồ và lịch", "Edit the clock and calendar"), Do::Open(Tab::Clock)),
    ]);
    let edge = if floating { 10.0 } else { 0.0 };
    let ends = if cx.edge.vertical() {
        let part = |image, tip, to| row([icon(image, 16.)]).size(32., 32.).center().hover(CHIP_HOVER).radius(10.)
            .button(tip, act(to)).tip(tip);
        col([
            part("i-windows11", t!("Chỉnh Start và phím tắt", "Edit Start and shortcuts"), Do::Open(Tab::Start)),
            part("k-apps", t!("Chỉnh ứng dụng trên thanh", "Edit apps on the bar"), Do::Open(Tab::Apps)),
            space(),
            part("k-puzzle-piece", t!("Chỉnh tiện ích trên thanh", "Edit widgets on the bar"), Do::Widgets),
            part("k-calendar", t!("Chỉnh đồng hồ và lịch", "Edit the clock and calendar"), Do::Open(Tab::Clock)),
        ]).align(Align::Center).size(38., H).pad(0., edge, 0., edge).bg(theme.deep)
    } else { row([left, space(), right]).align(Align::Center).size(W, BAR + edge * 2.0).pad(edge, 0.0, edge, 0.0) };
    let ends = if floating {
        ends
    } else {
        ends.fill(match &theme.strip {
            Some(p) => Fill::Pic(p[usize::from(cx.below())].clone()),
            None => Fill::Color(BLACK.alpha(0.55)),
        })
    };
    let name = if floating { "Pill" } else { "Notch" };
    let pill = part("k-clock-alarm", name, t!("Chỉnh pill và notch", "Edit the pill and notch"), Do::Open(Tab::Pill)).w(Len::Px(116.0));
    let pill = if floating {
        row([pill.bg(theme.deep)]).pad(0.0, edge, 0.0, edge)
    } else {
        let square = if pill_cx.below() { Align::End } else { Align::Start };
        let cap = row([blank(Len::Px(116.0), 14.0).bg(BLACK)]).size(116.0, BAR).align(square);
        stack([cap, pill.bg(BLACK).radius(13.0)])
    };
    let middle =
        row([part("k-image", t!("Hình nền", "Wallpaper"), t!("Đổi hình nền", "Change the wallpaper"), Do::Open(Tab::Walls)).bg(BLACK.alpha(0.45))])
            .size(W, H)
            .center();
    let map = screen(cx, W, H, middle, ends, pill);
    col([map.size(W, H).radius(16.0)]).pad(0.0, 0.0, 0.0, 18.0)
}

// Both views use the actual wallpaper and the independent bar and pill edges.
fn screen(cx: &Cx, w: f32, h: f32, middle: N, ends: N, pill: N) -> N {
    let theme = cx.theme();
    let wall = match &theme.backdrop {
        Some(p) => Fill::Pic(p.clone()),
        None => Fill::Down(vec![(0., theme.top), (h, theme.deep)]),
    };
    let at = |n: N, below| row([n]).size(w, h).justify(Align::Center).align(if below { Align::End } else { Align::Start });
    let ends = if cx.edge.vertical() {
        row([ends]).size(w, h).justify(if cx.edge == Edge::Left { Align::Start } else { Align::End })
    } else { at(ends, cx.below()) };
    stack([blank(Len::Px(w), h).fill(wall), middle, ends, at(pill, cx.for_pill().below())])
}

pub(super) fn miniature(cx: &Cx, area: settings::nav::Area) -> N {
    use settings::nav::Area::*;
    let accent = cx.theme().accent;
    let bar_below = cx.below();
    let pill_below = cx.for_pill().below();
    let part = |target, w| {
        let lit = area == Screen || area == target || (area == Bar && target != Pill);
        blank(Len::Px(w), 5.).radius(2.).bg(if lit { accent } else { WHITE.alpha(0.45) })
    };
    let ends = row([part(Start, 5.), part(Apps, 10.), space(), part(Bar, 10.), part(Clock, 5.)])
        .gap(2.)
        .size(66., 11.)
        .pad(3., 0., 3., 0.)
        .bg(BLACK.alpha(0.65));
    let ends = if cx.edge.vertical() {
        col([part(Start, 5.), part(Apps, 5.), space(), part(Bar, 5.), part(Clock, 5.)])
            .align(Align::Center).gap(2.).size(11., 38.).pad(0., 3., 0., 3.).bg(BLACK.alpha(0.65))
    } else { ends };
    let middle = match area {
        Panel => {
            let panel = blank(Len::Px(24.), 17.).radius(3.).bg(accent.alpha(0.85));
            row([panel])
                .size(66., 38.)
                .justify(Align::Center)
                .align(if pill_below { Align::End } else { Align::Start })
                .pad(0., if pill_below { 0. } else { 12. }, 0., if pill_below { 12. } else { 0. })
        }
        Windows => {
            let window = blank(Len::Px(44.), 16.).radius(3.).bg(accent.alpha(0.85));
            row([window])
                .size(66., 38.)
                .center()
                .pad(0., if bar_below { 0. } else { 11. }, 0., if bar_below { 11. } else { 0. })
        }
        Start => {
            let menu = blank(Len::Px(18.), 15.).radius(3.).bg(accent.alpha(0.85));
            row([menu])
                .size(66., 38.)
                .justify(Align::Start)
                .align(if bar_below { Align::End } else { Align::Start })
                .pad(3., if bar_below { 0. } else { 13. }, 0., if bar_below { 13. } else { 0. })
        }
        Screen => blank(Len::Px(66.), 38.).bg(accent.alpha(0.42)),
        Desktop => blank(Len::Px(66.), 38.).bg(accent.alpha(0.55)),
        _ => blank(Len::Px(66.), 38.).bg(BLACK.alpha(0.25)),
    };
    screen(cx, 66., 38., middle, ends, row([part(Pill, 17.)]).pad(0., 3., 0., 3.)).size(66., 38.).radius(5.)
}

fn recent_title(nodes: &[N], field: pilune_core::config::page::Field) -> Option<&str> {
    nodes.iter().find_map(|node| {
        if let Some((name, _)) = row_title(node)
            && !name.is_empty()
            && changed(node, &[field])
        {
            return Some(name);
        }
        match &node.kind {
            Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) => recent_title(k, field),
            _ => None,
        }
    })
}
