//! Dựng lớp phủ chụp màn hình: nền tối, vùng sáng đang chọn, kích thước vùng, kính lúp từ `picker.rs`
//! và thanh công cụ vẽ chú thích ngay dưới vùng chọn.

use pilune_core::{t, tf};
use std::collections::HashMap;

use pilune_core::color::{BLACK, Color, MUTED, WHITE};
use pilune_core::data::{Bitmap, Rect};
use pilune_core::msg::Action;
use pilune_core::snap::{
    Editor, MonitorShot, PALETTE, Phase, SelectionState, StrokeSize, ToolKind, crop_virtual, rect_intersect,
    render_annotated, sample_loupe,
};
use pilune_platform::picker;
use pilune_ui::hit::{self, HitTree};
use pilune_ui::node::{Align, Gesture, Key, Kind, Len, Motion, Node, TextStyle, col, icon, row, text};
use pilune_ui::{Ink, layout, paint};

use super::picker as picker_view;

const DARK: Color = Color::rgb(0x18181b);
const SURFACE: Color = Color::rgb(0x232329);
const HOVER: Color = WHITE.alpha(0.14);
const ACTIVE_BG: Color = WHITE.alpha(0.2);

/// Các nút trên thanh công cụ vẽ chú thích.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolbarCmd {
    Tool(ToolKind),
    Color(usize),
    Stroke(StrokeSize),
    Undo,
    Redo,
    Copy,
    Save,
    Ocr,
    Pin,
    /// Chụp cuộn vùng đã chọn thành ảnh dài.
    Scroll,
    /// Lúc đang chọn vùng: `true` là chọn xong thì chụp cuộn, `false` là chụp thường.
    Mode(bool),
    Cancel,
}

/// Vùng bấm của thanh công cụ theo toạ độ màn hình ảo (pixel thật).
pub struct ToolbarHit {
    pub rect: Rect,
    pub tree: HitTree<ToolbarCmd>,
    pub scale: f32,
}

impl ToolbarHit {
    pub fn contains(&self, vx: i32, vy: i32) -> bool {
        vx >= self.rect.x && vx < self.rect.x + self.rect.w && vy >= self.rect.y && vy < self.rect.y + self.rect.h
    }

    pub fn hit_at(&self, vx: i32, vy: i32) -> Option<ToolbarCmd> {
        if !self.contains(vx, vy) {
            return None;
        }
        let lx = (vx - self.rect.x) as f32 / self.scale.max(1.0);
        let ly = (vy - self.rect.y) as f32 / self.scale.max(1.0);
        hit::at(&self.tree, lx, ly)?.gesture(Gesture::Click).copied()
    }
}

/// Nhãn kích thước vùng đang chọn, ví dụ `640 × 360`.
pub fn size_badge(w: i32, h: i32) -> Node<Action> {
    row([text(format!("{w} × {h}"), 13.0, 600).color(WHITE)])
        .h(Len::Px(26.0))
        .pad(10.0, 0.0, 10.0, 0.0)
        .bg(DARK.alpha(0.92))
        .radius(8.0)
        .center()
        .key(Key::of("snap-size"), Motion::Jump)
}

/// Dải hướng dẫn ngắn ở mép trên trong lúc chọn vùng.
pub fn hint_badge() -> Node<Action> {
    row([
        text(t!("Kéo chọn vùng", "Drag to select"), 13.0, 600).color(WHITE),
        text(t!("· Bấm chọn cửa sổ · F hoặc bấm vào thanh: cả màn hình · Esc thôi", "· Click window · F or click the bar: full screen · Esc cancel"), 13.0, 500).color(MUTED),
    ])
    .gap(6.0)
    .h(Len::Px(32.0))
    .pad(14.0, 0.0, 14.0, 0.0)
    .bg(DARK.alpha(0.92))
    .radius(16.0)
    .align(Align::Center)
    .key(Key::of("snap-hint"), Motion::Jump)
}

/// Ô chuyển chụp thường và chụp cuộn, nằm ngay dưới dải hướng dẫn.
fn mode_switch(accent: Color, hovered: Option<ToolbarCmd>, scroll: bool) -> Node<ToolbarCmd> {
    let half = |label: &str, on: bool| {
        let cmd = ToolbarCmd::Mode(on);
        let picked = scroll == on;
        let bg = if picked {
            accent
        } else if hovered == Some(cmd) {
            HOVER
        } else {
            WHITE.alpha(0.0)
        };
        row([text(label, 13.0, 600).color(if picked { BLACK } else { WHITE })])
            .h(Len::Px(30.0))
            .pad(14.0, 0.0, 14.0, 0.0)
            .center()
            .bg(bg)
            .radius(15.0)
            .button(label, cmd)
    };
    row([
        half(t!("Chụp thường", "Normal"), false),
        half(t!("Chụp cuộn", "Scroll"), true),
        text("Tab", 12.0, 500).color(MUTED),
        Node::new(Kind::Space).size(6.0, 1.0),
    ])
    .gap(4.0)
    .h(Len::Px(38.0))
    .pad(4.0, 0.0, 4.0, 0.0)
    .bg(DARK.alpha(0.92))
    .radius(19.0)
    .align(Align::Center)
}

/// Vẽ ô chuyển kiểu chụp lên khung đang chọn vùng, trả vùng bấm của nó.
pub fn place_mode_switch(
    bmp: &mut Bitmap,
    ink: &Ink,
    accent: Color,
    hovered: Option<ToolbarCmd>,
    scroll: bool,
    view: Rect,
    scale: f32,
) -> ToolbarHit {
    let node = mode_switch(accent, hovered, scroll);
    let laid = layout(ink, &node, 600.0, 100.0);
    let pic = paint(ink, &node, &laid, scale);
    let (w, h) = (pic.w as i32, pic.h as i32);
    let (x, y) = ((view.w - w) / 2, (58.0 * scale).round() as i32);
    alpha_blit(bmp, &pic, x, y);
    ToolbarHit {
        rect: Rect { x: view.x + x, y: view.y + y, w, h },
        tree: hit::build(&node, &laid, (0.0, 0.0), &HashMap::new()),
        scale,
    }
}

fn tool_icon(t: ToolKind) -> &'static str {
    match t {
        ToolKind::Arrow => "f-arrow-up",
        ToolKind::Rect => "f-window",
        ToolKind::Pen => "f-eyedropper",
        ToolKind::Text => "f-text-t",
        ToolKind::Number => "f-number-symbol",
        ToolKind::Mosaic => "f-grid",
        ToolKind::Highlighter => "f-color",
    }
}

fn divider() -> Node<ToolbarCmd> {
    Node::new(Kind::Space).size(1.0, 20.0).bg(WHITE.alpha(0.14))
}

/// Thanh công cụ nổi ngay dưới vùng chọn: bảy công cụ vẽ, hoàn tác/làm lại, nút xuất, sáu màu và ba nét.
/// `scroll` hiện nút chụp cuộn, chỉ có nghĩa khi vùng chọn là màn hình thật.
pub fn toolbar(editor: &Editor, accent: Color, hovered: Option<ToolbarCmd>, scroll: bool) -> Node<ToolbarCmd> {
    let icon_btn = |name: &'static str, label: &str, cmd: ToolbarCmd, active: bool, enabled: bool| {
        let bg = if active {
            accent.alpha(0.28)
        } else if hovered == Some(cmd) && enabled {
            HOVER
        } else {
            WHITE.alpha(0.0)
        };
        let fg = if !enabled {
            MUTED.alpha(0.45)
        } else if active {
            accent
        } else {
            WHITE
        };
        let node = row([icon(name, 16.0).color(fg)])
            .size(30.0, 30.0)
            .center()
            .bg(bg)
            .radius(8.0);
        if enabled { node.button(label, cmd) } else { node }
    };

    let pill_btn = |ic: &'static str, label: &str, cmd: ToolbarCmd, primary: bool| {
        let bg = if primary {
            if hovered == Some(cmd) { accent.alpha(0.88) } else { accent }
        } else if hovered == Some(cmd) {
            ACTIVE_BG
        } else {
            SURFACE
        };
        let fg = if primary { BLACK } else { WHITE };
        row([icon(ic, 14.0).color(fg), text(label, 12.5, 600).color(fg)])
            .gap(5.0)
            .h(Len::Px(30.0))
            .pad(10.0, 0.0, 10.0, 0.0)
            .center()
            .bg(bg)
            .radius(8.0)
            .button(label, cmd)
    };

    // Hàng trên: 7 công cụ vẽ | Hoàn tác / Làm lại | Chép, Lưu, Lấy chữ, Ghim, Thôi.
    let mut top: Vec<Node<ToolbarCmd>> = ToolKind::ALL
        .into_iter()
        .map(|t| icon_btn(tool_icon(t), t.name(), ToolbarCmd::Tool(t), editor.tool == t, true))
        .collect();
    top.push(divider());
    top.push(icon_btn("f-previous", t!("Hoàn tác (Ctrl+Z)", "Undo (Ctrl+Z)"), ToolbarCmd::Undo, false, editor.can_undo()));
    top.push(icon_btn("f-next", t!("Làm lại (Ctrl+Y)", "Redo (Ctrl+Y)"), ToolbarCmd::Redo, false, editor.can_redo()));
    top.push(divider());
    top.push(pill_btn("f-copy", t!("Chép", "Copy"), ToolbarCmd::Copy, true));
    top.push(pill_btn("f-arrow-download", t!("Lưu", "Save"), ToolbarCmd::Save, false));
    top.push(pill_btn("f-document", t!("Lấy chữ", "Get text"), ToolbarCmd::Ocr, false));
    top.push(pill_btn("f-pin", t!("Ghim", "Pin"), ToolbarCmd::Pin, false));
    if scroll {
        top.push(pill_btn("f-arrow-down", t!("Chụp cuộn", "Scroll"), ToolbarCmd::Scroll, false));
    }
    top.push(icon_btn("f-dismiss", t!("Thôi (Esc)", "Cancel (Esc)"), ToolbarCmd::Cancel, false, true));

    // Hàng dưới: 6 màu | 3 cỡ nét | tên công cụ đang chọn.
    let mut bottom: Vec<Node<ToolbarCmd>> = PALETTE
        .iter()
        .enumerate()
        .map(|(i, &c)| {
            let selected = editor.color_idx == i;
            let cmd = ToolbarCmd::Color(i);
            let ring_bg = if selected {
                WHITE.alpha(0.9)
            } else if hovered == Some(cmd) {
                WHITE.alpha(0.35)
            } else {
                WHITE.alpha(0.14)
            };
            let dot = Node::new(Kind::Space).size(16.0, 16.0).bg(c).radius(8.0);
            let rim = row([dot]).size(20.0, 20.0).center().bg(ring_bg).radius(10.0);
            row([rim]).size(28.0, 28.0).center().radius(8.0).button(tf!("Màu {}", "Color {}", i + 1), cmd)
        })
        .collect();
    bottom.push(divider());
    for (sz, diam, label) in [
        (StrokeSize::Thin, 6.0_f32, t!("Nét mảnh", "Thin")),
        (StrokeSize::Medium, 10.0_f32, t!("Nét vừa", "Medium")),
        (StrokeSize::Thick, 14.0_f32, t!("Nét đậm", "Thick")),
    ] {
        let selected = editor.stroke == sz;
        let cmd = ToolbarCmd::Stroke(sz);
        let bg = if selected {
            accent.alpha(0.28)
        } else if hovered == Some(cmd) {
            HOVER
        } else {
            WHITE.alpha(0.0)
        };
        let dot = Node::new(Kind::Space)
            .size(diam, diam)
            .bg(if selected { accent } else { WHITE })
            .radius(diam * 0.5);
        bottom.push(row([dot]).size(28.0, 28.0).center().bg(bg).radius(8.0).button(label, cmd));
    }
    bottom.push(divider());
    let mode_text = if editor.typing.is_some() {
        t!("Đang gõ chữ · Enter xong · Esc huỷ", "Typing · Enter done · Esc cancel")
    } else {
        editor.tool.name()
    };
    bottom.push(text(mode_text, 12.5, 500).color(MUTED));

    col([
        row(top).gap(4.0).align(Align::Center),
        row(bottom).gap(4.0).align(Align::Center),
    ])
    .gap(6.0)
    .pad(10.0, 8.0, 10.0, 8.0)
    .bg(DARK.alpha(0.95))
    .radius(14.0)
    .key(Key::of("snap-toolbar"), Motion::Jump)
}

/// Dựng chữ tiếng Việt bằng DirectWrite (`pilune-ui`) thành ảnh BGRA nhân sẵn alpha để ghép lên ảnh xuất.
pub fn stamp_text(ink: &Ink, content: &str, size: f32, color: Color) -> Option<Bitmap> {
    if content.is_empty() {
        return None;
    }
    let style = TextStyle { lines: 8, line: 1.25, ..TextStyle::new(size, 650) };
    let node: Node<Action> = Node::new(Kind::Text(content.to_string(), style)).color(color);
    let laid = layout(ink, &node, 1200.0, 600.0);
    if laid.rect.w < 1.0 || laid.rect.h < 1.0 {
        return None;
    }
    Some(paint(ink, &node, &laid, 1.0))
}

/// Xuất ảnh vùng chọn đã vẽ trọn vẹn mọi chú thích và xoá dữ liệu gốc ở vùng làm mờ.
pub fn render_export(base: &Bitmap, editor: &Editor, ink: &Ink) -> Bitmap {
    let all = editor.all_annotations();
    render_annotated(base, &all, |s, sz, c| stamp_text(ink, s, sz, c))
}

/// Phủ ảnh BGRA nhân sẵn alpha (`src`, đầu ra của `pilune_ui::paint`) lên ảnh nền BGRA đục (`dst`).
pub fn alpha_blit(dst: &mut Bitmap, src: &Bitmap, dst_x: i32, dst_y: i32) {
    let dw = dst.w as i32;
    let dh = dst.h as i32;
    let sw = src.w as i32;
    let sh = src.h as i32;
    if dw <= 0 || dh <= 0 || sw <= 0 || sh <= 0 {
        return;
    }
    let x0 = dst_x.max(0);
    let y0 = dst_y.max(0);
    let x1 = (dst_x + sw).min(dw);
    let y1 = (dst_y + sh).min(dh);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    for y in y0..y1 {
        let sy = (y - dst_y) as usize;
        let dy = y as usize;
        for x in x0..x1 {
            let sx = (x - dst_x) as usize;
            let dx = x as usize;
            let si = (sy * src.w as usize + sx) * 4;
            let a = u32::from(src.px[si + 3]);
            if a == 0 {
                continue;
            }
            let di = (dy * dst.w as usize + dx) * 4;
            if a == 255 {
                dst.px[di..di + 3].copy_from_slice(&src.px[si..si + 3]);
                dst.px[di + 3] = 255;
            } else {
                let inv = 255 - a;
                for c in 0..3 {
                    let s = u32::from(src.px[si + c]);
                    let d = u32::from(dst.px[di + c]);
                    dst.px[di + c] = (s + (d * inv + 127) / 255).min(255) as u8;
                }
                dst.px[di + 3] = 255;
            }
        }
    }
}

/// Chép ảnh BGRA đục (`src`) vào `dst` tại `(dst_x, dst_y)`.
fn copy_opaque(dst: &mut Bitmap, src: &Bitmap, dst_x: i32, dst_y: i32) {
    let dw = dst.w as i32;
    let dh = dst.h as i32;
    let sw = src.w as i32;
    let sh = src.h as i32;
    let x0 = dst_x.max(0);
    let y0 = dst_y.max(0);
    let x1 = (dst_x + sw).min(dw);
    let y1 = (dst_y + sh).min(dh);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let row_bytes = ((x1 - x0) as usize) * 4;
    for y in y0..y1 {
        let sy = (y - dst_y) as usize;
        let dy = y as usize;
        let sx = (x0 - dst_x) as usize;
        let s_off = (sy * src.w as usize + sx) * 4;
        let d_off = (dy * dst.w as usize + x0 as usize) * 4;
        dst.px[d_off..d_off + row_bytes].copy_from_slice(&src.px[s_off..s_off + row_bytes]);
    }
}

/// Tô tối vùng nằm ngoài `lit` (nếu có) với độ phủ ~45%, làm vùng chọn nổi bật lên.
fn dim_outside(bmp: &mut Bitmap, view: Rect, lit: Option<Rect>) {
    let w = bmp.w as i32;
    let h = bmp.h as i32;
    let local = lit.and_then(|r| rect_intersect(r, view)).map(|r| Rect {
        x: r.x - view.x,
        y: r.y - view.y,
        w: r.w,
        h: r.h,
    });
    for y in 0..h {
        let row = (y as usize) * (bmp.w as usize) * 4;
        let in_y = local.is_some_and(|r| y >= r.y && y < r.y + r.h);
        if !in_y {
            for p in bmp.px[row..row + (bmp.w as usize) * 4].as_chunks_mut::<4>().0 {
                p[0] = ((u16::from(p[0]) * 140) >> 8) as u8;
                p[1] = ((u16::from(p[1]) * 140) >> 8) as u8;
                p[2] = ((u16::from(p[2]) * 140) >> 8) as u8;
            }
        } else if let Some(r) = local {
            let left_end = r.x.clamp(0, w) as usize;
            let right_start = (r.x + r.w).clamp(0, w) as usize;
            for p in bmp.px[row..row + left_end * 4].as_chunks_mut::<4>().0 {
                p[0] = ((u16::from(p[0]) * 140) >> 8) as u8;
                p[1] = ((u16::from(p[1]) * 140) >> 8) as u8;
                p[2] = ((u16::from(p[2]) * 140) >> 8) as u8;
            }
            for p in bmp.px[row + right_start * 4..row + (bmp.w as usize) * 4].as_chunks_mut::<4>().0 {
                p[0] = ((u16::from(p[0]) * 140) >> 8) as u8;
                p[1] = ((u16::from(p[1]) * 140) >> 8) as u8;
                p[2] = ((u16::from(p[2]) * 140) >> 8) as u8;
            }
        }
    }
}

/// Vẽ viền mảnh màu nhấn quanh hình chữ nhật chọn (toạ độ trong `view`).
fn stroke_rect(bmp: &mut Bitmap, view: Rect, rect: Rect, color: Color, thickness: i32) {
    let bw = bmp.w as i32;
    let bh = bmp.h as i32;
    let t = thickness.max(1);
    let x0 = rect.x - view.x;
    let y0 = rect.y - view.y;
    let x1 = x0 + rect.w;
    let y1 = y0 + rect.h;
    let bgr = [color.b, color.g, color.r, 255];

    let mut fill = |rx0: i32, ry0: i32, rx1: i32, ry1: i32| {
        let cx0 = rx0.clamp(0, bw);
        let cy0 = ry0.clamp(0, bh);
        let cx1 = rx1.clamp(0, bw);
        let cy1 = ry1.clamp(0, bh);
        for y in cy0..cy1 {
            let row = (y as usize) * (bmp.w as usize) * 4;
            for x in cx0..cx1 {
                let i = row + (x as usize) * 4;
                bmp.px[i..i + 4].copy_from_slice(&bgr);
            }
        }
    };
    fill(x0, y0, x1, y0 + t);
    fill(x0, y1 - t, x1, y1);
    fill(x0, y0, x0 + t, y1);
    fill(x1 - t, y0, x1, y1);
}

fn render_node<A>(ink: &Ink, node: &Node<A>, scale: f32) -> Bitmap {
    let laid = layout(ink, node, 1200.0, 400.0);
    paint(ink, node, &laid, scale)
}

/// Kết xuất khung lớp phủ khi đang chọn vùng.
pub fn compose_selection(
    shots: &[MonitorShot],
    sel: &SelectionState,
    ink: &Ink,
    accent: Color,
    view: Rect,
    scale: f32,
) -> Bitmap {
    let mut bmp = crop_virtual(shots, view);
    let active = sel.active_rect();
    dim_outside(&mut bmp, view, active);

    let border_px = (2.0 * scale).round() as i32;
    if let Some(r) = active {
        stroke_rect(&mut bmp, view, r, accent, border_px);
        let badge = render_node(ink, &size_badge(r.w, r.h), scale);
        let pad = (8.0 * scale).round() as i32;
        let bx = (r.x - view.x).clamp(pad, (view.w - badge.w as i32 - pad).max(pad));
        let above = r.y - view.y - badge.h as i32 - pad;
        let by = if above >= pad { above } else { (r.y - view.y + pad).max(pad) };
        alpha_blit(&mut bmp, &badge, bx, by);
    }

    if sel.phase == Phase::Selecting {
        let (cx, cy) = sel.cursor;
        if cx >= view.x && cx < view.x + view.w && cy >= view.y && cy < view.y + view.h {
            let hint = render_node(ink, &hint_badge(), scale);
            let hx = (view.w - hint.w as i32) / 2;
            let hy = (18.0 * scale).round() as i32;
            alpha_blit(&mut bmp, &hint, hx, hy);

            // Kính lúp dùng lại trực tiếp `view::picker::loupe` và `picker::middle`.
            let area = sample_loupe(shots, cx, cy, picker::SIDE);
            let loupe_node = picker_view::loupe(&area, picker::middle(&area));
            let loupe_bmp = render_node(ink, &loupe_node, scale);
            let away = (22.0 * scale).round() as i32;
            let lx_local = cx - view.x;
            let ly_local = cy - view.y;
            let lx = if lx_local + away + loupe_bmp.w as i32 > view.w {
                lx_local - away - loupe_bmp.w as i32
            } else {
                lx_local + away
            };
            let ly = if ly_local + away + loupe_bmp.h as i32 > view.h {
                ly_local - away - loupe_bmp.h as i32
            } else {
                ly_local + away
            };
            alpha_blit(&mut bmp, &loupe_bmp, lx, ly);
        }
    }

    bmp
}

/// Kết xuất khung lớp phủ khi đã chọn xong vùng và đang vẽ: vùng ảnh có chú thích trực tiếp,
/// nhãn kích thước và thanh công cụ nổi ngay dưới vùng chọn.
#[allow(clippy::too_many_arguments)]
pub fn compose_editing(
    shots: &[MonitorShot],
    region: Rect,
    annotated: &Bitmap,
    editor: &Editor,
    hovered: Option<ToolbarCmd>,
    ink: &Ink,
    accent: Color,
    view: Rect,
    scale: f32,
    place_toolbar: bool,
    scroll: bool,
) -> (Bitmap, Option<ToolbarHit>) {
    let mut bmp = crop_virtual(shots, view);
    dim_outside(&mut bmp, view, Some(region));
    copy_opaque(&mut bmp, annotated, region.x - view.x, region.y - view.y);

    // Nếu đang gõ chữ, hiện con trỏ nháy mảnh cuối chuỗi để người dùng biết chỗ đang nhập.
    if let Some(t) = &editor.typing {
        let w_px = stamp_text(ink, &t.content, t.size, t.color).map_or(0, |b| b.w as i32);
        let cx = region.x - view.x + t.x.round() as i32 + w_px + 2;
        let cy = region.y - view.y + t.y.round() as i32;
        let ch = (t.size * 1.2).round() as i32;
        let caret = Rect { x: view.x + cx, y: view.y + cy, w: 2, h: ch.max(14) };
        stroke_rect(&mut bmp, view, caret, t.color, 2);
    }

    let border_px = (2.0 * scale).round() as i32;
    stroke_rect(&mut bmp, view, region, accent, border_px);

    let pad = (8.0 * scale).round() as i32;
    let badge = render_node(ink, &size_badge(region.w, region.h), scale);
    let bx = (region.x - view.x).clamp(pad, (view.w - badge.w as i32 - pad).max(pad));
    let above = region.y - view.y - badge.h as i32 - pad;
    let by = if above >= pad { above } else { (region.y - view.y + pad).max(pad) };
    alpha_blit(&mut bmp, &badge, bx, by);

    let mut hit_out = None;
    if place_toolbar {
        let tb_node = toolbar(editor, accent, hovered, scroll);
        let tb_laid = layout(ink, &tb_node, 1200.0, 200.0);
        let tb_bmp = paint(ink, &tb_node, &tb_laid, scale);
        let tw = tb_bmp.w as i32;
        let th = tb_bmp.h as i32;
        let gap = (10.0 * scale).round() as i32;

        // Căn giữa ngay dưới vùng chọn; sát đáy màn hình thì lật lên trên hoặc đặt trong mép dưới.
        let center_x = region.x - view.x + (region.w - tw) / 2;
        let tx = center_x.clamp(pad, (view.w - tw - pad).max(pad));
        let below_y = region.y - view.y + region.h + gap;
        let above_y = region.y - view.y - th - gap;
        let ty = if below_y + th + pad <= view.h {
            below_y
        } else if above_y >= pad {
            above_y
        } else {
            (view.h - th - pad).max(pad)
        };
        alpha_blit(&mut bmp, &tb_bmp, tx, ty);

        let tree = hit::build(&tb_node, &tb_laid, (0.0, 0.0), &HashMap::new());
        hit_out = Some(ToolbarHit {
            rect: Rect { x: view.x + tx, y: view.y + ty, w: tw, h: th },
            tree,
            scale,
        });
    }

    (bmp, hit_out)
}

/// Các nút trên bảng chụp cuộn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollCmd {
    Copy,
    Save,
    Cancel,
}

/// Trạng thái ghép ảnh hiện cho người dùng.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScrollNote {
    #[default]
    Going,
    Lost,
    Full,
}

/// Cây nút của bảng chụp cuộn, toạ độ trong cửa sổ bảng.
pub struct ScrollHit {
    tree: HitTree<ScrollCmd>,
    scale: f32,
}

impl ScrollHit {
    pub fn hit_at(&self, x: i32, y: i32) -> Option<ScrollCmd> {
        hit::at(&self.tree, x as f32 / self.scale, y as f32 / self.scale)?.gesture(Gesture::Click).copied()
    }
}

/// Cỡ khung xem trước trong bảng, chưa nhân tỉ lệ màn hình.
pub const SCROLL_PREVIEW: (f32, f32) = (276.0, 150.0);

/// Bảng nhỏ lúc chụp cuộn: đoạn cuối của ảnh đang ghép, độ dài, lời nhắc và ba nút. Cỡ bảng luôn cố định.
pub fn scroll_panel(
    size: &(u32, u32),
    note: ScrollNote,
    preview: Option<&Bitmap>,
    hovered: Option<ScrollCmd>,
    ink: &Ink,
    accent: Color,
    scale: f32,
) -> (Bitmap, ScrollHit) {
    let button = |label: &str, cmd: ScrollCmd, primary: bool| {
        let over = hovered == Some(cmd);
        let (bg, fg) = match (primary, over) {
            (true, true) => (accent.alpha(0.88), BLACK),
            (true, false) => (accent, BLACK),
            (false, true) => (ACTIVE_BG, WHITE),
            (false, false) => (SURFACE, WHITE),
        };
        row([text(label, 12.5, 600).color(fg)]).size(88.0, 30.0).center().bg(bg).radius(8.0).button(label, cmd)
    };
    let (title, color) = match note {
        ScrollNote::Going => (t!("Lăn chuột từ từ trong khung", "Scroll slowly inside the frame"), WHITE),
        ScrollNote::Lost => (t!("Mất dấu · cuộn ngược lại một chút", "Lost track · scroll back a little"), Color::rgb(0xfbbf24)),
        ScrollNote::Full => (t!("Ảnh đã dài tối đa", "The image is at its longest"), Color::rgb(0xfbbf24)),
    };
    let line = |s: &str, px: f32, weight: u32, c: Color| {
        row([text(s, px, weight).color(c)]).size(SCROLL_PREVIEW.0, 18.0).align(Align::Center)
    };
    let node = col([
        Node::new(Kind::Space).size(SCROLL_PREVIEW.0, SCROLL_PREVIEW.1).bg(SURFACE),
        line(title, 13.0, 600, color),
        line(&tf!("Đã ghép {} × {} px", "Joined {} × {} px", size.0, size.1), 12.0, 500, MUTED),
        row([
            button(t!("Chép", "Copy"), ScrollCmd::Copy, true),
            button(t!("Lưu", "Save"), ScrollCmd::Save, false),
            button(t!("Thôi", "Cancel"), ScrollCmd::Cancel, false),
        ])
        .gap(6.0),
    ])
    .gap(8.0)
    .pad(12.0, 12.0, 12.0, 12.0)
    .bg(DARK);
    let laid = layout(ink, &node, 600.0, 600.0);
    let mut bmp = paint(ink, &node, &laid, scale);
    if let Some(p) = preview {
        let at = (12.0 * scale).round() as i32;
        copy_opaque(&mut bmp, p, at, at);
    }
    for p in bmp.px.as_chunks_mut::<4>().0 {
        p[3] = 255;
    }
    let tree = hit::build(&node, &laid, (0.0, 0.0), &HashMap::new());
    (bmp, ScrollHit { tree, scale })
}
