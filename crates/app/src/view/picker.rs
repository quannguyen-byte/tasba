//! Kính lúp đi theo chuột lúc lấy màu trên màn hình.

use std::sync::Arc;

use pilune_core::color::{Color, WHITE};
use pilune_core::data::{Bitmap, Pic};
use pilune_core::msg::Action;
use pilune_ui::node::{Align, Key, Len, Motion, Node, col, pic, row, text};

/// Mỗi điểm ảnh thật thành một ô vuông cạnh này.
const CELL: usize = 8;
const GAP: f32 = 7.0;
const LABEL_H: f32 = 30.0;

/// `area` là vùng ảnh BGRA vuông quanh con trỏ.
pub fn loupe(area: &[u8], color: Color) -> Node<Action> {
    loupe_on(area, color, Color::rgb(0x1c1c1f))
}

/// Kính lúp dùng màu nền theo chủ đề đang chọn.
pub fn loupe_on(area: &[u8], color: Color, dark: Color) -> Node<Action> {
    let side = (area.len() / 4).isqrt();
    let size = (side * CELL) as f32;
    let hex = format!("#{:02x}{:02x}{:02x}", color.r, color.g, color.b);
    let glass = row([pic(&enlarge(area, side), size, size)]).center().size(size + 8.0, size + 8.0).bg(dark).radius(size);
    let dot = row([]).size(14.0, 14.0).bg(color).radius(7.0);
    let label = row([dot, text(hex, 14.0, 600).color(WHITE)])
        .gap(8.0)
        .h(Len::Px(LABEL_H))
        .pad(10.0, 0.0, 13.0, 0.0)
        .bg(dark)
        .radius(LABEL_H * 0.5);
    col([glass, label]).gap(GAP).align(Align::Center).key(Key::of("loupe"), Motion::Jump)
}

/// Phóng to không làm mờ, cắt thành hình tròn, và khoanh ô chính giữa.
fn enlarge(area: &[u8], side: usize) -> Pic {
    let n = side * CELL;
    let mid = side / 2 * CELL;
    let r = n as f32 * 0.5;
    let mut px = vec![0; n * n * 4];
    for y in 0..n {
        for x in 0..n {
            let from = (y / CELL * side + x / CELL) * 4;
            let away = ((x as f32 + 0.5 - r).powi(2) + (y as f32 + 0.5 - r).powi(2)).sqrt();
            let a = (r - away + 0.5).clamp(0.0, 1.0);
            // Viền trắng sát ô giữa, viền đen ở ngoài: thấy được trên mọi màu.
            let ring = |by: usize| {
                let (low, high) = (mid - by, mid + CELL - 1 + by);
                (low..=high).contains(&x) && (low..=high).contains(&y) && (x == low || x == high || y == low || y == high)
            };
            let c = if ring(1) {
                [255; 3]
            } else if ring(2) {
                [0; 3]
            } else {
                [area[from], area[from + 1], area[from + 2]]
            };
            let to = (y * n + x) * 4;
            for k in 0..3 {
                px[to + k] = (f32::from(c[k]) * a) as u8;
            }
            px[to + 3] = (255.0 * a) as u8;
        }
    }
    Pic(Arc::new(Bitmap { w: n as u32, h: n as u32, px }))
}
