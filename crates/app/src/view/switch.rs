//! Alt+Tab.

use pilune_core::{t, tf};
use pilune_core::color::{MUTED, WHITE};
use pilune_core::data::{AppEntry, AppWindow, WindowId};
use pilune_core::msg::Action;
use pilune_core::switch::Switch;
use pilune_core::config::{AltTabStyle, AltTabStyle::*, StartConfig};
use pilune_ui::node::{Align, Fill, Gesture, Key, Kind, Len, Motion, Node, Shape, col, icon, row, shape, stack, text};

use super::{Cx, ellipsis};

const PAD: f32 = 16.0;
const GAP: f32 = 4.0;
/// Từ mép ô tới ảnh: viền 2 px và lề 7 px.
const INSET: f32 = 9.0;
const CAPTION_H: f32 = 36.0;
const RING: f32 = 2.5;
const RADIUS: f32 = 19.0;
const ASPECT: f32 = 16.0 / 9.0;
// Panel padding, search row and clearance above and below the panel.
const AROUND: f32 = PAD + 14.0 + 32.0 + 24.0;

type N = Node<Action>;

#[derive(Clone, Copy)]
pub(super) struct Options {
    pub style: AltTabStyle,
    pub size: f32,
    pub dim: f32,
    pub titles: bool,
}

impl Options {
    pub fn new(c: &StartConfig) -> Self {
        Self {
            style: c.alt_tab_style,
            size: c.alt_tab_size as f32 / 100.0,
            dim: c.alt_tab_dim as f32 / 100.0,
            titles: c.alt_tab_titles,
        }
    }

    fn picked_title(self) -> bool {
        self.style == Icons || (self.style == Previews && !self.titles)
    }

    fn grid(self, count: usize, room: f32, height: f32) -> Grid {
        if self.style == List {
            let width = (460.0 * self.size).min(room);
            let h = (46.0 * self.size).max(36.0);
            let rows = ((height + GAP) / (36.0 + GAP)).floor().max(1.0).min(count as f32);
            let h = h.min(((height + GAP) / rows - GAP).floor());
            return Grid { cols: 1, rows: rows as usize, w: width, h };
        }
        let (wanted, min, ratio, extra) = if self.style == Icons {
            (64.0 * self.size, 36.0, 1.0, 2.0 * INSET)
        } else {
            (280.0 * self.size, 196.0, ASPECT, INSET + if self.titles { CAPTION_H } else { INSET })
        };
        let across = 2.0 * INSET + GAP;
        let down = extra + GAP;
        let min = wanted.min(min);
        let max_cols = (((room + GAP) / (min + across)) as usize).max(1);
        let max_rows = (((height + GAP) / (min / ratio + down)) as usize).max(1);
        let mut best = Grid { cols: 1, rows: 1, w: 0.0, h: 0.0 };
        // Prefer fewer rows on ties. Beyond capacity, keep whole rows and scroll.
        for rows in count.div_ceil(max_cols).min(max_rows)..=max_rows.min(count) {
            let cols = count.div_ceil(rows).min(max_cols);
            let w = (room + GAP) / cols as f32 - across;
            let h = (height + GAP) / rows as f32 - down;
            let width = w.min(h * ratio).min(wanted).floor();
            if width + 2.0 * INSET > best.w {
                best = Grid { cols, rows, w: width + 2.0 * INSET, h: width / ratio + extra };
            }
            if width >= wanted.floor() {
                break;
            }
        }
        best
    }

    fn cell(self, grid: &Grid, name: &str, image: impl Fn(f32) -> N, preview: impl FnOnce(f32, f32) -> N, minimized: bool) -> N {
        let (w, h) = (grid.w, grid.h);
        let caption = |size, font| {
            let mut line = vec![image(size), ellipsis(name, font, 600).grow()];
            if minimized {
                line.push(text(t!("Thu nhỏ", "Minimized"), 12.0, 500).color(MUTED));
            }
            row(line).gap(7.0).pad(3.0, 0.0, 3.0, 0.0)
        };
        let cell = match self.style {
            Icons => row([image(w - 2.0 * INSET)]).center(),
            List => caption(h * 0.58, (h * 0.31).clamp(13.0, 19.0)).pad(13.0, 0.0, 13.0, 0.0),
            Previews => {
                let width = w - 2.0 * INSET;
                let mut kids = vec![preview(width, width / ASPECT)];
                if self.titles {
                    kids.push(caption(20.0, 14.0).h(Len::Px(CAPTION_H)));
                }
                col(kids).pad(INSET, INSET, INSET, 0.0)
            }
        };
        cell.size(w, h).radius(RADIUS)
    }
}

struct Grid {
    cols: usize,
    rows: usize,
    w: f32,
    h: f32,
}

impl Grid {
    fn draw(&self, mut cells: Vec<N>, picked: usize, dim: f32) -> N {
        for (i, cell) in cells.iter_mut().enumerate() {
            if i != picked {
                cell.opacity = 1.0 - dim;
            }
        }
        let mut cells = cells.into_iter();
        let lines = std::iter::from_fn(|| {
            let line: Vec<_> = cells.by_ref().take(self.cols).collect();
            (!line.is_empty()).then(|| row(line).gap(GAP))
        });
        let grid = col(lines.collect::<Vec<_>>()).gap(GAP).align(Align::Start);
        let ring = shape(Shape::Edge { width: RING, value: 1.0, color: WHITE }, Len::Px(self.w), Len::Px(self.h))
            .radius(RADIUS).bg(WHITE.alpha(0.12)).key(Key::of("switch-ring"), Motion::Slide);
        let x = (picked % self.cols) as f32 * (self.w + GAP);
        let y = (picked / self.cols) as f32 * (self.h + GAP);
        stack([grid, row([ring]).pad(x, y, 0.0, 0.0)]).w(Len::Px(self.width()))
    }

    fn width(&self) -> f32 {
        self.cols as f32 * (self.w + GAP) - GAP
    }
}

pub fn switch(cx: &Cx, max_w: f32) -> N {
    let Some(s) = &cx.app.switch else { return col([]) };
    let c = &cx.app.config.start;
    let options = Options::new(c);
    let count = s.windows.len() + usize::from(s.has_desktop());
    let room = max_w - 2.0 * PAD;
    let show_title = options.picked_title() && count > 0;
    let height = cx.screen_h() - AROUND - if show_title { CAPTION_H } else { 0.0 };
    let grid = options.grid(count.max(1), room, height);
    let mut cells = Vec::with_capacity(count);
    let mut title = String::new();
    for (i, &id) in s.windows.iter().enumerate() {
        let Some((app, window)) = find(cx, id) else { continue };
        let name = if cx.app.browser_profiles.contains_key(&app.id) && !window.title.trim().is_empty() {
            tf!("{} · {}", "{} · {}", app.name, window.title)
        } else {
            window_name(app, window)
        };
        if show_title && i == s.picked {
            title.clone_from(&name);
        }
        let image = |size| cx.app_pic(app, size).unwrap_or_else(|| icon("f-desktop", size));
        let cell = options.cell(&grid, &name, image, |w, h| shot(cx, app, window, w, h, 1.0), window.minimized);
        let enter = Action::SwitchHover(Some(id));
        let leave = Action::SwitchHover(None);
        let cell = if s.hover == Some(id) {
            let close = row([icon("f-dismiss", 14.0)])
                .size(28., 28.).center().radius(9.).bg(cx.theme().deep).hover(WHITE.alpha(0.15))
                .on(Gesture::Enter, enter.clone()).on(Gesture::Leave, leave.clone())
                .button(t!("Đóng cửa sổ", "Close window"), Action::WindowClose(id));
            stack([cell, row([close]).pad(grid.w - 37., 5., 0., 0.)]).size(grid.w, grid.h)
        } else {
            cell
        };
        cells.push(cell.key(cell_key(id), Motion::Slide).on(Gesture::Enter, enter).on(Gesture::Leave, leave)
            .button(name, Action::SwitchClick(id)));
    }
    if s.has_desktop() {
        let name = t!("Màn hình nền", "Desktop");
        if s.picked == 1 {
            title = name.into();
        }
        let desktop = options.cell(&grid, name, |size| icon("f-desktop", size), |w, h| {
            row([icon("f-desktop", 52.0)]).center().size(w, h).bg(cx.theme().surface.shot).radius(12.0)
        }, false);
        cells.push(desktop.key(Key::of("switch-desktop"), Motion::Slide).button(name, Action::SwitchDesktop));
    }
    let body = if count == 0 {
        row([text(t!("Không có cửa sổ nào khớp", "No matching windows"), 14.0, 500).color(MUTED)]).center().h(Len::Px(120.0))
    } else {
        let mut body = grid.draw(cells, s.picked, options.dim);
        if count.div_ceil(grid.cols) > grid.rows {
            body = body.max_h(grid.rows as f32 * (grid.h + GAP) - GAP)
                .key(Key::of("switch-scroll"), Motion::Slide).scroll()
                .reveal(s.windows.get(s.picked).copied().map_or(Key::of("switch-desktop"), cell_key), s.picked as u32, false);
        }
        row([body]).justify(Align::Center)
    };
    let mut parts = vec![body];
    if show_title {
        parts.push(picked_title(&title));
    }
    parts.push(hint(s, c.alt_tab_hints).pad(6.0, 8.0, 6.0, 0.0));
    let min_width: f32 = if c.alt_tab_hints { 520.0 } else if show_title { 340.0 } else { 260.0 };
    let mut panel = col(parts)
        .w(Len::Px(grid.width().max(min_width.min(room)) + 2.0 * PAD))
        .pad(PAD, PAD, PAD, 14.0)
        .fill(Fill::Down(vec![(0.0, cx.theme().top), (190.0, cx.theme().surface.bottom)]))
        .radius(28.0);
    super::button_feedback(&mut panel, Some("switch-button"));
    panel
}

fn picked_title(name: &str) -> N {
    row([ellipsis(name, 14.0, 600)]).center().h(Len::Px(CAPTION_H))
}

fn find<'a>(cx: &Cx<'a>, id: WindowId) -> Option<(&'a AppEntry, &'a AppWindow)> {
    cx.app.apps.iter().find_map(|a| Some((a, a.windows.iter().find(|w| w.id == id)?)))
}

fn cell_key(id: WindowId) -> Key {
    Key::at("switch", id)
}

/// Hình đang chạy của một cửa sổ. Cửa sổ thu nhỏ hoặc không cho lấy ảnh thì hiện icon của app.
pub(super) fn shot(cx: &Cx, app: &AppEntry, window: &AppWindow, w: f32, h: f32, dim: f32) -> Node<Action> {
    let image = cx.app_pic(app, 58.0).unwrap_or_else(|| Node::new(Kind::Space).size(58.0, 58.0));
    let back = Node::new(Kind::Space).size(w, h).bg(cx.theme().surface.shot).radius(12.0);
    let icon = row([image]).center().size(w, h);
    // Cửa sổ thu nhỏ thì Windows không còn hình để cho xem.
    let shot = if window.minimized {
        stack([back, icon])
    } else {
        let live = Node::new(Kind::Window(window.id)).size(w, h).radius(12.0).opacity(dim);
        stack([back, icon.key(Key::no_shot(window.id), Motion::Slide).opacity(dim), live])
    };
    shot.size(w, h)
}

fn window_name(app: &AppEntry, window: &AppWindow) -> String {
    let title = window.title.trim();
    if title.is_empty() {
        app.name.clone()
    } else if app.name.is_empty() || title.to_lowercase().contains(&app.name.to_lowercase()) {
        title.to_owned()
    } else {
        tf!("{} · {}", "{} · {}", title, app.name)
    }
}

fn hint(s: &Switch, hints: bool) -> N {
    let label = if s.filter.is_empty() {
        text(t!("Gõ để tìm cửa sổ", "Type to find a window"), 13.0, 500)
    } else {
        ellipsis(&s.filter, 14.0, 600).color(WHITE)
    };
    let mut items = vec![icon("f-search", 15.0), label.grow()];
    if hints {
        for (key, action) in [("Tab", t!("tiếp", "next")), ("1–9", t!("nhảy tới", "jump to")), ("Del", t!("đóng", "close"))] {
            items.push(row([text(key, 12.0, 600)]).h(Len::Px(23.0)).pad(8.0, 0.0, 8.0, 0.0).bg(WHITE.alpha(0.12)).radius(7.0));
            items.push(text(action, 13.0, 500));
        }
    }
    row(items).h(Len::Px(24.0)).gap(7.0).color(MUTED)
}

pub(super) fn sample(mut options: Options) -> N {
    use pilune_core::color::Color;
    let examples = [
        (t!("Tài liệu", "Documents"), "f-folder", Color::rgb(0xffc664)),
        (t!("Ảnh", "Photos"), "f-image", Color::rgb(0x83c3ff)),
        (t!("Ghi chú", "Notes"), "f-document", Color::rgb(0xa4dac2)),
    ];
    // Keep a fixed viewport so the slider stays under the pointer while dragging.
    let scale = options.size;
    options.size *= if options.style == Previews { 0.35 } else { 0.72 };
    let mut grid = options.grid(examples.len(), 590.0, 185.0);
    if options.style == List {
        grid.h = 26.0 + 16.0 * scale;
        grid.w = 200.0 + 180.0 * scale;
    }
    let cells = examples.iter().map(|&(name, glyph, color)| {
        options.cell(&grid, name, |size| icon(glyph, size).color(color), |w, h| {
            row([icon(glyph, h * 0.52).color(color)]).center().size(w, h).radius(9.0).bg(color.alpha(0.15))
        }, false)
    }).collect();
    let mut parts = vec![grid.draw(cells, 1, options.dim)];
    if options.picked_title() {
        parts.push(picked_title(examples[1].0));
    }
    col(parts).center().h(Len::Px(184.0))
}
