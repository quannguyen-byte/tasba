//! Giao diện cửa sổ cài đặt Pilune, dựng bằng cây [`Node`]. Màu lấy từ logo: nền tối ấm và vàng ánh trăng.

use pilune_core::{t, tf};
use std::sync::Arc;

use pilune_core::color::{Color, WARN, WHITE};
use pilune_core::data::{Bitmap, Pic};
use pilune_ui::node::{
    Align, Fill, Key, Kind, Len, Motion, Node, Shape, TextStyle, col, icon, pic, row, shape, space,
    stack, text,
};
use pilune_ui::{Frame, RectF, Shadow};

/// Cỡ cửa sổ cài đặt (chưa nhân tỉ lệ hiển thị).
pub const SIZE: (f32, f32) = (440.0, 500.0);

const PAD: f32 = 30.0;
const W: f32 = SIZE.0 - PAD * 2.0;
const TOP_BG: Color = Color::rgb(0x2a2621);
const BOT_BG: Color = Color::rgb(0x161412);
const MOON: Color = Color::rgb(0xf5dfb6);
const INK: Color = Color::rgb(0x241d12);
const SOFT: Color = Color::rgb(0xb9b0a4);
const TILE: Color = MOON.alpha(0.07);
const CHIP: Color = MOON.alpha(0.10);
const CHIP_HOVER: Color = MOON.alpha(0.18);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    ToggleAutostart,
    Start,
    Close,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    Ready,
    /// Đang làm chặng thứ mấy, xem [`steps`].
    Installing(usize),
    /// Kèm lời nhắc nếu có việc phụ chưa xong.
    Done(Option<String>),
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    pub phase: Phase,
    /// Bản đang có trên máy. Rỗng là có Pilune nhưng không rõ bản nào.
    pub old: Option<String>,
    pub autostart: bool,
    pub install_dir: String,
    pub version: String,
}

/// Các chặng, theo thứ tự của `install::Step`.
fn steps(updating: bool) -> [&'static str; 4] {
    [
        if updating { t!("Dừng bản đang chạy", "Closing the running version") } else { t!("Chuẩn bị", "Getting ready") },
        t!("Chép Tasba vào máy", "Copying Tasba"),
        t!("Thêm vào Start", "Adding to Start"),
        t!("Mở Tasba", "Opening Tasba"),
    ]
}

type N = Node<Action>;

/// Vẽ logo Pilune khớp với `docs/mockup/assets/pilune.svg` thành ảnh BGRA nhân sẵn alpha 144×144 px.
pub fn logo() -> Pic {
    const N_PX: u32 = 144;
    const SUB: u32 = 4;
    const INV_SAMPLES: f32 = 1.0 / ((SUB * SUB) as f32);

    fn inside_rrect(x: f32, y: f32, x0: f32, y0: f32, w: f32, h: f32, r: f32) -> bool {
        let cx = x.clamp(x0 + r, x0 + w - r);
        let cy = y.clamp(y0 + r, y0 + h - r);
        let dx = x - cx;
        let dy = y - cy;
        dx * dx + dy * dy <= r * r
    }

    fn lerp_rgb(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
        [
            a[0] + (b[0] - a[0]) * t,
            a[1] + (b[1] - a[1]) * t,
            a[2] + (b[2] - a[2]) * t,
        ]
    }

    let bg0 = [0x3a as f32, 0x4a as f32, 0x6b as f32];
    let bg1 = [0x14 as f32, 0x1a as f32, 0x2a as f32];
    let bg2 = [0x05 as f32, 0x07 as f32, 0x0d as f32];
    let fg0 = [0xff as f32, 0xfa as f32, 0xf0 as f32];
    let fg1 = [0xf3 as f32, 0xd9 as f32, 0xa8 as f32];

    let mut px = vec![0u8; (N_PX * N_PX * 4) as usize];
    for py in 0..N_PX {
        for px_i in 0..N_PX {
            let mut acc = [0.0f32; 4]; // R, G, B (premul), A
            for sy in 0..SUB {
                let fy = (py as f32 + (sy as f32 + 0.5) / SUB as f32) * (256.0 / N_PX as f32);
                let t = (fy / 256.0).clamp(0.0, 1.0);
                let bg = if t <= 0.55 {
                    lerp_rgb(bg0, bg1, t / 0.55)
                } else {
                    lerp_rgb(bg1, bg2, (t - 0.55) / 0.45)
                };
                let fg = lerp_rgb(fg0, fg1, t);
                for sx in 0..SUB {
                    let fx = (px_i as f32 + (sx as f32 + 0.5) / SUB as f32) * (256.0 / N_PX as f32);
                    if !inside_rrect(fx, fy, 0.0, 0.0, 256.0, 256.0, 58.0) {
                        continue;
                    }
                    let in_pill = inside_rrect(fx, fy, 26.0, 70.0, 204.0, 116.0, 58.0);
                    let cut = (fx - 170.0).powi(2) + (fy - 128.0).powi(2) <= 43.0 * 43.0;
                    let moon = (fx - 188.0).powi(2) + (fy - 117.0).powi(2) <= 37.0 * 37.0;
                    let c = if (in_pill && !cut) || moon { fg } else { bg };
                    acc[0] += c[0];
                    acc[1] += c[1];
                    acc[2] += c[2];
                    acc[3] += 1.0;
                }
            }
            let a = (acc[3] * INV_SAMPLES * 255.0).round().clamp(0.0, 255.0) as u8;
            let idx = ((py * N_PX + px_i) * 4) as usize;
            // Direct2D dùng BGRA nhân sẵn alpha.
            px[idx] = (acc[2] * INV_SAMPLES).round().clamp(0.0, 255.0) as u8;
            px[idx + 1] = (acc[1] * INV_SAMPLES).round().clamp(0.0, 255.0) as u8;
            px[idx + 2] = (acc[0] * INV_SAMPLES).round().clamp(0.0, 255.0) as u8;
            px[idx + 3] = a;
        }
    }
    Pic(Arc::new(Bitmap { w: N_PX, h: N_PX, px }))
}

fn switch(on: bool) -> N {
    let track = Node::new(Kind::Space)
        .size(42.0, 25.0)
        .bg(if on { MOON } else { WHITE.alpha(0.2) })
        .radius(13.0)
        .key(Key::of("setup-switch-track"), Motion::Stretch);
    let knob = Node::new(Kind::Space)
        .size(21.0, 21.0)
        .bg(if on { INK } else { WHITE })
        .radius(10.5)
        .key(Key::of("setup-switch-knob"), Motion::Stretch);
    stack([track, row([knob]).pad(if on { 19.0 } else { 2.0 }, 2.0, 0.0, 0.0)]).size(42.0, 25.0)
}

fn gap(h: f32) -> N {
    Node::new(Kind::Space).size(1.0, h)
}

fn middle(s: impl Into<String>, size: f32, weight: u32, color: Color) -> N {
    row([text(s, size, weight).color(color)]).center().w(Len::Px(W))
}

fn multiline(s: impl Into<String>, size: f32, lines: u32, color: Color, width: f32) -> N {
    let style = TextStyle { lines, line: 1.38, ..TextStyle::new(size, 500) };
    Node::new(Kind::Text(s.into(), style)).color(color).w(Len::Px(width))
}

fn tile(kids: impl IntoIterator<Item = N>) -> N {
    col(kids.into_iter().collect::<Vec<_>>()).pad(16.0, 8.0, 16.0, 8.0).w(Len::Px(W)).bg(TILE).radius(16.0)
}

/// Một dòng có icon, tên và lời giải thích.
fn fact(name: &'static str, title: &str, sub: &str, right: Option<N>) -> N {
    let words = col([text(title, 14.0, 600), text(sub, 13.0, 500).color(SOFT)]).gap(1.0).grow();
    let mut kids = vec![icon(name, 20.0).color(MOON), words];
    kids.extend(right);
    row(kids).gap(14.0).align(Align::Center).h(Len::Px(56.0))
}

/// Báo xong hoặc báo lỗi, phần giải thích được xuống dòng.
fn message(name: &'static str, tint: Color, title: &str, body: &str) -> N {
    tile([row([
        icon(name, 22.0).color(tint),
        col([text(title, 14.0, 600), multiline(body, 13.0, 5, SOFT, W - 68.0)]).gap(3.0).grow(),
    ])
    .align(Align::Start)
    .gap(14.0)
    .pad(0.0, 8.0, 0.0, 8.0)])
}

fn step(name: &str, i: usize, now: usize) -> N {
    let mark = if i < now {
        icon("f-checkmark-circle", 20.0).color(MOON)
    } else {
        let value = if i == now { 0.3 } else { 0.0 };
        shape(Shape::Ring { radius: 7.0, width: 2.0, value, color: MOON, track: WHITE.alpha(0.16) }, Len::Px(20.0), Len::Px(20.0))
    };
    let (weight, color) = if i == now { (600, WHITE) } else { (500, SOFT) };
    row([mark, text(name, 14.0, weight).color(color)]).gap(14.0).align(Align::Center).h(Len::Px(34.0))
}

fn primary(label: &str, action: Option<Action>) -> N {
    let live = action.is_some();
    let button = row([text(label, 15.0, 600).color(if live { INK } else { SOFT })])
        .size(W, 46.0)
        .center()
        .bg(if live { MOON } else { CHIP })
        .radius(23.0);
    match action {
        Some(a) => button.hover(WHITE.alpha(0.3)).button(label, a),
        None => button,
    }
}

/// Cây giao diện đầy đủ của cửa sổ bộ cài.
pub fn view(model: &Model, logo: &Pic) -> N {
    let updating = model.old.is_some();
    let close: N = if matches!(model.phase, Phase::Installing(_)) {
        Node::new(Kind::Space).size(28.0, 28.0)
    } else {
        row([icon("f-dismiss", 13.0)])
            .size(28.0, 28.0)
            .center()
            .radius(14.0)
            .bg(CHIP)
            .hover(CHIP_HOVER)
            .button(t!("Đóng", "Close"), Action::Close)
    };
    let top_bar = row([space(), close]).w(Len::Px(SIZE.0)).h(Len::Px(46.0)).pad(14.0, 0.0, 14.0, 0.0);

    let version = match model.old.as_deref() {
        Some(old) if !old.is_empty() && old != model.version => tf!("Bản {old} lên {}", "Version {old} to {}", model.version),
        _ => tf!("Bản {}", "Version {}", model.version),
    };
    let hero = col([
        row([pic(logo, 76.0, 76.0)]).center().w(Len::Px(W)),
        gap(14.0),
        middle("Tasba", 26.0, 600, WHITE),
        gap(4.0),
        middle(t!("Taskbar mới, gọn và đẹp cho Windows 11", "A compact, beautiful taskbar for Windows 11"), 14.0, 500, SOFT),
        gap(4.0),
        middle(version, 13.0, 500, MOON),
    ])
    .w(Len::Px(W));

    let body = match &model.phase {
        Phase::Ready => {
            let autostart = t!("Chạy cùng Windows", "Start with Windows");
            let toggle = row([switch(model.autostart)]).center().size(46.0, 30.0).button(autostart, Action::ToggleAutostart);
            let second = if updating {
                fact("f-shield-checkmark", t!("Giữ nguyên mọi thứ của bạn", "Everything stays as it is"), t!("Cài đặt, ghi chú, lịch sử và kết nối", "Settings, notes, history and connections"), None)
            } else {
                fact("f-shield-checkmark", t!("Không cần quyền quản trị", "No administrator rights needed"), t!("Gỡ ra là taskbar cũ trở lại", "Uninstall to get your old taskbar back"), None)
            };
            tile([fact("f-power", autostart, t!("Hiện ngay khi bạn đăng nhập", "Appears as soon as you sign in"), Some(toggle)), second])
        }
        Phase::Installing(now) => tile(steps(updating).iter().enumerate().map(|(i, name)| step(name, i, *now))),
        Phase::Done(note) => {
            let title = if updating { t!("Đã cập nhật xong", "Updated") } else { t!("Đã cài xong", "Installed") };
            match note {
                Some(note) => message("f-warning", MOON, title, note),
                None => message("f-checkmark-circle", MOON, title, t!("Tasba đang mở. Trỏ chuột vào Pill trên thanh để xem thêm.", "Tasba is opening. Hover the pill on the bar to see more.")),
            }
        }
        Phase::Error(why) => message("f-error-circle", WARN, t!("Chưa cài được", "Installation failed"), why),
    };

    let button = match &model.phase {
        Phase::Ready if updating => primary(t!("Cập nhật", "Update"), Some(Action::Start)),
        Phase::Ready => primary(t!("Cài đặt", "Install"), Some(Action::Start)),
        Phase::Installing(_) if updating => primary(t!("Đang cập nhật", "Updating"), None),
        Phase::Installing(_) => primary(t!("Đang cài", "Installing"), None),
        Phase::Done(_) => primary(t!("Xong", "Done"), Some(Action::Close)),
        Phase::Error(_) => primary(t!("Thử lại", "Retry"), Some(Action::Start)),
    };

    let content = col([
        hero,
        gap(24.0),
        body,
        space(),
        button,
        gap(12.0),
        multiline(tf!("Nơi cài: {}", "Location: {}", model.install_dir), 12.0, 2, SOFT.alpha(0.75), W),
    ])
    .pad(PAD, 0.0, PAD, 20.0)
    .w(Len::Px(SIZE.0))
    .h(Len::Px(SIZE.1 - 46.0));

    col([top_bar, content]).size(SIZE.0, SIZE.1).fill(Fill::Down(vec![(0.0, TOP_BG), (SIZE.1, BOT_BG)]))
}

/// Khung duy nhất cho cửa sổ `Win::window`.
#[allow(dead_code)]
pub fn frame(model: &Model, logo: &Pic) -> Frame<Action> {
    let mut content = view(model, logo);
    let fill = content.fill.take().unwrap_or(Fill::Color(BOT_BG));
    Frame {
        id: Key::of("setup"),
        rect: RectF { x: 0.0, y: 0.0, w: SIZE.0, h: SIZE.1 },
        radius: [0.0; 4],
        fill,
        shadow: Shadow::None,
        background_opacity: 1.,
        opacity: 1.0,
        from: None,
        into: None,
        content,
        enter: None,
        leave: None,
    }
}
