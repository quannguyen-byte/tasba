//! Tính vị trí và kích thước của cây [`crate::node::Node`].

use crate::node::{Align, Kind, Len, Node, Shape};
use crate::paint::Ink;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Vị trí tính từ góc trên trái của nút gốc; `kids` song song với danh sách con của [`Node`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Laid {
    pub rect: RectF,
    pub kids: Vec<Laid>,
}

/// Đo từ dưới lên và chia phần thừa cho `Fill` từ trên xuống.
pub fn layout<A>(_ink: &Ink, n: &Node<A>, max_w: f32, max_h: f32) -> Laid {
    #[cfg(feature = "measure")]
    let _span = crate::measure::span("layout");
    let (w, h) = measure(n, max_w.max(0.0), max_h.max(0.0), None, None);
    place(n, 0.0, 0.0, w, h)
}

fn clamp_opt(v: f32, max: Option<f32>) -> f32 {
    max.map_or(v, |m| v.min(m)).max(0.0)
}

fn is_shrinkable_x<A>(n: &Node<A>) -> bool {
    matches!(n.w, Len::Fit)
        && matches!(
            n.kind,
            Kind::Text(_, _)
                | Kind::Input { .. }
                | Kind::Row(_)
                | Kind::Col(_)
                | Kind::Stack(_)
        )
}

fn row_fill_weight<A>(n: &Node<A>) -> f32 {
    match n.w {
        Len::Fill(f) => f.max(0.0),
        _ => 0.0,
    }
}

fn col_fill_weight<A>(n: &Node<A>) -> f32 {
    match n.h {
        Len::Fill(f) => f.max(0.0),
        // `space()` mặc định đặt `w = Fill(1)` nhưng nếu nằm trong cột thì vẫn đẩy con cuối xuống đáy.
        Len::Fit if matches!(n.kind, Kind::Space) => 1.0,
        _ => 0.0,
    }
}

fn resolve_known(len: Len, max: Option<f32>, cap: f32, forced: Option<f32>) -> Option<f32> {
    if let Some(f) = forced {
        return Some(clamp_opt(f, max));
    }
    match len {
        Len::Px(px) => Some(clamp_opt(px, max)),
        Len::Fill(_) if cap.is_finite() => Some(cap),
        _ => None,
    }
}

fn measure<A>(
    n: &Node<A>,
    avail_w: f32,
    avail_h: f32,
    forced_w: Option<f32>,
    forced_h: Option<f32>,
) -> (f32, f32) {
    let cap_w = clamp_opt(avail_w, n.max_w);
    let cap_h = clamp_opt(avail_h, n.max_h);
    let known_w = resolve_known(n.w, n.max_w, cap_w, forced_w);
    let known_h = resolve_known(n.h, n.max_h, cap_h, forced_h);
    // Cỡ đã định sẵn thì khỏi đo bên trong. Danh sách vài trăm dòng nhanh hơn hẳn nhờ chỗ này.
    if let (Some(w), Some(h)) = (known_w, known_h) {
        return (w, h);
    }

    let pad_x = n.pad[0] + n.pad[2];
    let pad_y = n.pad[1] + n.pad[3];
    let inner_w_opt = known_w.map(|w| (w - pad_x).max(0.0));
    let inner_h_opt = if n.scroll {
        None
    } else {
        known_h.map(|h| (h - pad_y).max(0.0))
    };
    let inner_max_w = (known_w.unwrap_or(cap_w) - pad_x).max(0.0);
    let inner_max_h = if n.scroll {
        f32::INFINITY
    } else {
        (known_h.unwrap_or(cap_h) - pad_y).max(0.0)
    };

    let (cw, ch) = match &n.kind {
        Kind::Row(kids) => {
            let (_, cw, ch) = solve_row(
                kids,
                inner_w_opt,
                inner_max_w,
                inner_h_opt,
                inner_max_h,
                n.gap,
                n.align,
            );
            (cw, ch)
        }
        Kind::Col(kids) => {
            let (_, cw, ch) = solve_col(
                kids,
                inner_w_opt,
                inner_max_w,
                inner_h_opt,
                inner_max_h,
                n.gap,
                n.align,
            );
            (cw, ch)
        }
        Kind::Stack(kids) => {
            let (_, cw, ch) = solve_stack(
                kids,
                inner_w_opt,
                inner_max_w,
                inner_h_opt,
                inner_max_h,
                n.justify,
                n.align,
            );
            (cw, ch)
        }
        Kind::Text(s, style) => crate::text::measure(s, *style, inner_max_w)
            .unwrap_or((0.0, style.size * style.line)),
        Kind::Input { hint, style, .. } => crate::text::measure(hint, *style, inner_max_w)
            .unwrap_or((0.0, style.size * style.line)),
        Kind::Icon(_, size) => (*size, *size),
        Kind::Pic(p) => (p.0.w as f32, p.0.h as f32),
        Kind::Shape(Shape::Ring { radius, width, .. }) => {
            let d = radius * 2.0 + width;
            (d, d)
        }
        Kind::Shape(_) | Kind::Space | Kind::Window(_) | Kind::Surface(_) => (0.0, 0.0),
    };

    let out_w = known_w.unwrap_or_else(|| (cw + pad_x).min(cap_w).max(0.0));
    let out_h = known_h.unwrap_or_else(|| (ch + pad_y).min(cap_h).max(0.0));
    (out_w, out_h)
}

#[allow(clippy::too_many_arguments)]
fn solve_row<A>(
    kids: &[Node<A>],
    inner_w_opt: Option<f32>,
    inner_max_w: f32,
    inner_h_opt: Option<f32>,
    inner_max_h: f32,
    gap: f32,
    align: Align,
) -> (Vec<(f32, f32)>, f32, f32) {
    let count = kids.len();
    if count == 0 {
        return (vec![], 0.0, 0.0);
    }
    let total_gap = gap * (count - 1) as f32;
    let total_fill: f32 = kids.iter().map(row_fill_weight).sum();
    let mut sizes = vec![(0.0_f32, 0.0_f32); count];

    let cross_forced = |c: &Node<A>, ih: Option<f32>| -> Option<f32> {
        let h = ih?;
        if matches!(c.h, Len::Fill(_)) || (align == Align::Stretch && !matches!(c.h, Len::Px(_))) {
            Some(clamp_opt(h, c.max_h))
        } else {
            None
        }
    };

    // Bước 1: đo các con không dùng Fill theo chiều ngang.
    let mut fixed_w = 0.0_f32;
    for (i, c) in kids.iter().enumerate() {
        if row_fill_weight(c) == 0.0 {
            sizes[i] = measure(c, inner_max_w, inner_max_h, None, cross_forced(c, inner_h_opt));
            fixed_w += sizes[i].0;
        }
    }

    // Bước 2: nếu tổng con cố định vượt khung ngang, thu hẹp công bằng các con co được (như chữ).
    let budget_w = inner_w_opt.unwrap_or(inner_max_w);
    if budget_w.is_finite() && fixed_w + total_gap > budget_w + 0.01 {
        let mut unshrinkable = 0.0_f32;
        let mut active = Vec::new();
        for (i, c) in kids.iter().enumerate() {
            if row_fill_weight(c) == 0.0 {
                if is_shrinkable_x(c) {
                    active.push(i);
                } else {
                    unshrinkable += sizes[i].0;
                }
            }
        }
        let mut rem = (budget_w - total_gap - unshrinkable).max(0.0);
        while !active.is_empty() {
            let share = rem / active.len() as f32;
            let mut locked = false;
            active.retain(|&i| {
                if sizes[i].0 <= share + 0.01 {
                    rem = (rem - sizes[i].0).max(0.0);
                    locked = true;
                    false
                } else {
                    true
                }
            });
            if !locked {
                for &i in &active {
                    sizes[i] = measure(
                        &kids[i],
                        share,
                        inner_max_h,
                        None,
                        cross_forced(&kids[i], inner_h_opt),
                    );
                }
                break;
            }
        }
        fixed_w = kids
            .iter()
            .enumerate()
            .filter(|(_, c)| row_fill_weight(c) == 0.0)
            .map(|(i, _)| sizes[i].0)
            .sum();
    }

    // Bước 3: chia phần ngang còn trống cho các con dùng Fill.
    if total_fill > 0.0 {
        if let Some(iw) = inner_w_opt {
            let avail = (iw - fixed_w - total_gap).max(0.0);
            for (i, c) in kids.iter().enumerate() {
                let w_ratio = row_fill_weight(c);
                if w_ratio > 0.0 {
                    let slot = avail * (w_ratio / total_fill);
                    sizes[i] = measure(
                        c,
                        slot,
                        inner_max_h,
                        Some(slot),
                        cross_forced(c, inner_h_opt),
                    );
                }
            }
        } else {
            let mut rem = (inner_max_w - fixed_w - total_gap).max(0.0);
            for (i, c) in kids.iter().enumerate() {
                if row_fill_weight(c) > 0.0 {
                    if matches!(c.kind, Kind::Space) {
                        // Chưa biết bề rộng thì khoảng trống rộng 0, nhưng chiều cao đặt sẵn vẫn phải tính.
                        sizes[i] = measure(c, 0.0, inner_max_h, Some(0.0), cross_forced(c, inner_h_opt));
                    } else {
                        let s = measure(c, rem, inner_max_h, None, cross_forced(c, inner_h_opt));
                        rem = (rem - s.0).max(0.0);
                        sizes[i] = s;
                    }
                }
            }
        }
    }

    // Bước 4: tính chiều cao chung rồi áp giãn/Fill chiều dọc nếu cần.
    let natural_h = sizes
        .iter()
        .enumerate()
        .filter(|(i, _)| !matches!(kids[*i].h, Len::Fill(_)))
        .map(|(_, s)| s.1)
        .fold(0.0_f32, f32::max);
    let content_h = if natural_h > 0.0 {
        natural_h
    } else {
        sizes.iter().map(|s| s.1).fold(0.0_f32, f32::max)
    };
    let final_h = inner_h_opt.unwrap_or(content_h);
    for (i, c) in kids.iter().enumerate() {
        if let Some(fh) = cross_forced(c, Some(final_h)) {
            sizes[i].1 = fh;
        }
    }

    let content_w = sizes.iter().map(|s| s.0).sum::<f32>() + total_gap;
    (sizes, content_w, content_h)
}

#[allow(clippy::too_many_arguments)]
fn solve_col<A>(
    kids: &[Node<A>],
    inner_w_opt: Option<f32>,
    inner_max_w: f32,
    inner_h_opt: Option<f32>,
    inner_max_h: f32,
    gap: f32,
    align: Align,
) -> (Vec<(f32, f32)>, f32, f32) {
    let count = kids.len();
    if count == 0 {
        return (vec![], 0.0, 0.0);
    }
    let total_gap = gap * (count - 1) as f32;
    let total_fill: f32 = kids.iter().map(col_fill_weight).sum();
    let mut sizes = vec![(0.0_f32, 0.0_f32); count];

    let cross_forced = |c: &Node<A>, iw: Option<f32>| -> Option<f32> {
        let w = iw?;
        if matches!(c.w, Len::Fill(_)) || (align == Align::Stretch && !matches!(c.w, Len::Px(_))) {
            Some(clamp_opt(w, c.max_w))
        } else {
            None
        }
    };

    // Bước 1: đo các con không dùng Fill theo chiều dọc.
    let mut fixed_h = 0.0_f32;
    for (i, c) in kids.iter().enumerate() {
        if col_fill_weight(c) == 0.0 {
            sizes[i] = measure(c, inner_max_w, inner_max_h, cross_forced(c, inner_w_opt), None);
            fixed_h += sizes[i].1;
        }
    }

    // Bước 2: chia phần dọc còn trống cho các con dùng Fill.
    if total_fill > 0.0 {
        if let Some(ih) = inner_h_opt {
            let avail = (ih - fixed_h - total_gap).max(0.0);
            for (i, c) in kids.iter().enumerate() {
                let h_ratio = col_fill_weight(c);
                if h_ratio > 0.0 {
                    let slot = avail * (h_ratio / total_fill);
                    sizes[i] = measure(
                        c,
                        inner_max_w,
                        slot,
                        cross_forced(c, inner_w_opt),
                        Some(slot),
                    );
                }
            }
        } else {
            for (i, c) in kids.iter().enumerate() {
                if col_fill_weight(c) > 0.0 {
                    if matches!(c.kind, Kind::Space) {
                        sizes[i] = (0.0, 0.0);
                    } else {
                        sizes[i] =
                            measure(c, inner_max_w, inner_max_h, cross_forced(c, inner_w_opt), None);
                    }
                }
            }
        }
    }

    // Bước 3: tính chiều rộng chung và áp Align::Stretch / Fill chiều ngang.
    let natural_w = sizes
        .iter()
        .enumerate()
        .filter(|(i, _)| !matches!(kids[*i].w, Len::Fill(_)))
        .map(|(_, s)| s.0)
        .fold(0.0_f32, f32::max);
    let content_w = if natural_w > 0.0 {
        natural_w
    } else {
        sizes.iter().map(|s| s.0).fold(0.0_f32, f32::max)
    };
    let final_w = inner_w_opt.unwrap_or(content_w);
    for (i, c) in kids.iter().enumerate() {
        if let Some(fw) = cross_forced(c, Some(final_w))
            && (sizes[i].0 - fw).abs() > 0.01
        {
            sizes[i].0 = fw;
        }
    }

    let content_h = sizes.iter().map(|s| s.1).sum::<f32>() + total_gap;
    (sizes, content_w, content_h)
}

#[allow(clippy::too_many_arguments)]
fn solve_stack<A>(
    kids: &[Node<A>],
    inner_w_opt: Option<f32>,
    inner_max_w: f32,
    inner_h_opt: Option<f32>,
    inner_max_h: f32,
    justify: Align,
    align: Align,
) -> (Vec<(f32, f32)>, f32, f32) {
    let count = kids.len();
    if count == 0 {
        return (vec![], 0.0, 0.0);
    }
    let stretch_x = align == Align::Stretch || justify == Align::Stretch;
    let mut sizes = vec![(0.0_f32, 0.0_f32); count];

    let mut content_w = 0.0_f32;
    let mut content_h = 0.0_f32;
    for (i, c) in kids.iter().enumerate() {
        let fill_x = matches!(c.w, Len::Fill(_));
        let fill_y = matches!(c.h, Len::Fill(_));
        let fw = if fill_x {
            inner_w_opt.map(|w| clamp_opt(w, c.max_w))
        } else if stretch_x && !matches!(c.w, Len::Px(_)) {
            inner_w_opt.map(|w| clamp_opt(w, c.max_w))
        } else {
            None
        };
        let fh = if fill_y {
            inner_h_opt.map(|h| clamp_opt(h, c.max_h))
        } else {
            None
        };
        if !fill_x || !fill_y || (fw.is_some() && fh.is_some()) {
            let s = measure(c, inner_max_w, inner_max_h, fw, fh);
            sizes[i] = s;
            if !fill_x {
                content_w = content_w.max(s.0);
            }
            if !fill_y {
                content_h = content_h.max(s.1);
            }
        }
    }

    let final_w = inner_w_opt.unwrap_or(content_w);
    let final_h = inner_h_opt.unwrap_or(content_h);
    for (i, c) in kids.iter().enumerate() {
        let want_w = if matches!(c.w, Len::Fill(_))
            || (stretch_x && !matches!(c.w, Len::Px(_)))
        {
            Some(clamp_opt(final_w, c.max_w))
        } else {
            None
        };
        let want_h = if matches!(c.h, Len::Fill(_)) {
            Some(clamp_opt(final_h, c.max_h))
        } else {
            None
        };
        if want_w.is_some() || want_h.is_some() {
            sizes[i] = measure(c, final_w, final_h, want_w, want_h);
        }
    }
    (sizes, content_w, content_h)
}

fn place<A>(n: &Node<A>, x: f32, y: f32, w: f32, h: f32) -> Laid {
    let rect = RectF { x, y, w, h };
    let pad_x = n.pad[0] + n.pad[2];
    let pad_y = n.pad[1] + n.pad[3];
    let inner_w = (w - pad_x).max(0.0);
    let inner_h = (h - pad_y).max(0.0);
    let ix = x + n.pad[0];
    let iy = y + n.pad[1];

    let kids = match &n.kind {
        Kind::Row(cs) => {
            let h_opt = if n.scroll { None } else { Some(inner_h) };
            let h_max = if n.scroll { f32::INFINITY } else { inner_h };
            let (sizes, _, _) =
                solve_row(cs, Some(inner_w), inner_w, h_opt, h_max, n.gap, n.align);
            let total_gap = if cs.len() > 1 {
                n.gap * (cs.len() - 1) as f32
            } else {
                0.0
            };
            let used_w: f32 = sizes.iter().map(|s| s.0).sum::<f32>() + total_gap;
            let extra = (inner_w - used_w).max(0.0);
            let (mut cx, step) = match n.justify {
                Align::Center => (ix + extra * 0.5, n.gap),
                Align::End => (ix + extra, n.gap),
                Align::Between if cs.len() > 1 => (ix, n.gap + extra / (cs.len() - 1) as f32),
                _ => (ix, n.gap),
            };
            let mut out = Vec::with_capacity(cs.len());
            for (c, &(cw, ch)) in cs.iter().zip(sizes.iter()) {
                let cy = match n.align {
                    Align::Center => iy + (inner_h - ch) * 0.5,
                    Align::End => iy + (inner_h - ch),
                    _ => iy,
                };
                out.push(place(c, cx, cy, cw, ch));
                cx += cw + step;
            }
            out
        }
        Kind::Col(cs) => {
            let h_opt = if n.scroll { None } else { Some(inner_h) };
            let h_max = if n.scroll { f32::INFINITY } else { inner_h };
            let (sizes, _, _) =
                solve_col(cs, Some(inner_w), inner_w, h_opt, h_max, n.gap, n.align);
            let total_gap = if cs.len() > 1 {
                n.gap * (cs.len() - 1) as f32
            } else {
                0.0
            };
            let used_h: f32 = sizes.iter().map(|s| s.1).sum::<f32>() + total_gap;
            let extra = if n.scroll {
                0.0
            } else {
                (inner_h - used_h).max(0.0)
            };
            let (mut cy, step) = match n.justify {
                Align::Center => (iy + extra * 0.5, n.gap),
                Align::End => (iy + extra, n.gap),
                Align::Between if cs.len() > 1 => (iy, n.gap + extra / (cs.len() - 1) as f32),
                _ => (iy, n.gap),
            };
            let mut out = Vec::with_capacity(cs.len());
            for (c, &(cw, ch)) in cs.iter().zip(sizes.iter()) {
                let cx = match n.align {
                    Align::Center => ix + (inner_w - cw) * 0.5,
                    Align::End => ix + (inner_w - cw),
                    _ => ix,
                };
                out.push(place(c, cx, cy, cw, ch));
                cy += ch + step;
            }
            out
        }
        Kind::Stack(cs) => {
            let h_opt = if n.scroll { None } else { Some(inner_h) };
            let h_max = if n.scroll { f32::INFINITY } else { inner_h };
            let (sizes, _, _) = solve_stack(
                cs,
                Some(inner_w),
                inner_w,
                h_opt,
                h_max,
                n.justify,
                n.align,
            );
            let mut out = Vec::with_capacity(cs.len());
            for (c, &(cw, ch)) in cs.iter().zip(sizes.iter()) {
                let cx = match n.justify {
                    Align::Center => ix + (inner_w - cw) * 0.5,
                    Align::End => ix + (inner_w - cw),
                    _ => ix,
                };
                let cy = match n.align {
                    Align::Center => iy + (inner_h - ch) * 0.5,
                    Align::End => iy + (inner_h - ch),
                    _ => iy,
                };
                out.push(place(c, cx, cy, cw, ch));
            }
            out
        }
        _ => vec![],
    };

    Laid { rect, kids }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::*;
    use crate::paint::Ink;
    use pilune_core::color::WHITE;

    fn px_box(w: f32, h: f32) -> Node<()> {
        Node::new(Kind::Space).size(w, h)
    }

    #[test]
    fn row_two_children_gap_and_pad() {
        let ink = Ink::new().unwrap();
        let n = row([px_box(40.0, 20.0), px_box(40.0, 20.0)])
            .gap(8.0)
            .pad(13.0, 0.0, 13.0, 0.0);
        let l = layout(&ink, &n, 500.0, 100.0);
        assert!((l.rect.w - 114.0).abs() < 0.01, "rộng thực tế: {}", l.rect.w);
        assert!(
            (l.kids[1].rect.x - 61.0).abs() < 0.01,
            "con thứ hai ở x = {}",
            l.kids[1].rect.x
        );
    }

    #[test]
    fn grow_text_next_to_icon_fills_remaining() {
        let ink = Ink::new().unwrap();
        let long = "Tiêu đề rất dài để kiểm tra tự co gọn ".repeat(5);
        let n: Node<()> = row([icon("f-bot", 20.0), text(long, 14.0, 500).grow()]).w(Len::Px(200.0));
        let l = layout(&ink, &n, 500.0, 100.0);
        assert!((l.rect.w - 200.0).abs() < 0.01, "hàng bị đẩy rộng: {}", l.rect.w);
        assert!((l.kids[0].rect.w - 20.0).abs() < 0.01);
        assert!(
            (l.kids[1].rect.w - 180.0).abs() < 0.01,
            "chữ phải rộng 180, thực tế: {}",
            l.kids[1].rect.w
        );
    }

    #[test]
    fn space_and_align_between_push_last_to_right() {
        let ink = Ink::new().unwrap();
        let with_space = row([px_box(30.0, 16.0), space(), px_box(40.0, 16.0)])
            .w(Len::Px(200.0))
            .gap(8.0);
        let with_between = row([px_box(30.0, 16.0), px_box(40.0, 16.0)])
            .w(Len::Px(200.0))
            .gap(8.0)
            .justify(Align::Between);
        let ls = layout(&ink, &with_space, 500.0, 100.0);
        let lb = layout(&ink, &with_between, 500.0, 100.0);
        assert!((ls.kids[0].rect.x - 0.0).abs() < 0.01);
        assert!((ls.kids[2].rect.x - 160.0).abs() < 0.01);
        assert!((lb.kids[0].rect.x - ls.kids[0].rect.x).abs() < 0.01);
        assert!((lb.kids[1].rect.x - ls.kids[2].rect.x).abs() < 0.01);
    }

    #[test]
    fn max_w_440_clamps_200_chars_and_shows_ellipsis() {
        let ink = Ink::new().unwrap();
        let long = "a".repeat(200);
        let n: Node<()> = text(long.clone(), 14.5, 600).max_w(440.0).color(WHITE);
        let l = layout(&ink, &n, 800.0, 100.0);
        assert!((l.rect.w - 440.0).abs() < 0.01, "rộng thực tế: {}", l.rect.w);
        let shaped = crate::text::shape(&long, TextStyle::new(14.5, 600), l.rect.w).unwrap();
        assert!(shaped.trimmed, "chữ 200 ký tự phải bị cắt bằng dấu ba chấm");
    }

    #[test]
    fn two_lines_height_is_twice_size_times_1_25() {
        let ink = Ink::new().unwrap();
        let mut st = TextStyle::new(14.0, 500);
        st.lines = 2;
        let long = "Một dòng chữ đủ dài để xuống ít nhất ba dòng khi bị giới hạn bề rộng hẹp.";
        let n = Node::<()>::new(Kind::Text(long.into(), st)).max_w(110.0);
        let l = layout(&ink, &n, 110.0, 500.0);
        let expected = 2.0 * 14.0 * 1.25;
        assert!(
            (l.rect.h - expected).abs() < 0.01,
            "cao thực tế {}, kỳ vọng {expected}",
            l.rect.h
        );
    }

    #[test]
    fn stack_size_is_largest_child_and_stretch_widens() {
        let ink = Ink::new().unwrap();
        let s = stack([px_box(80.0, 20.0), px_box(150.0, 60.0), px_box(40.0, 90.0)]);
        let ls = layout(&ink, &s, 500.0, 500.0);
        assert!((ls.rect.w - 150.0).abs() < 0.01);
        assert!((ls.rect.h - 90.0).abs() < 0.01);

        let st_stretch = stack([px_box(160.0, 30.0), row([text("A", 14.0, 500)])])
            .align(Align::Stretch);
        let lst = layout(&ink, &st_stretch, 500.0, 500.0);
        assert!((lst.kids[1].rect.w - 160.0).abs() < 0.01);

        let stretched = col([px_box(180.0, 10.0), row([text("Mục", 14.0, 500)])])
            .align(Align::Stretch);
        let lc = layout(&ink, &stretched, 500.0, 500.0);
        assert!((lc.rect.w - 180.0).abs() < 0.01);
        assert!(
            (lc.kids[1].rect.w - 180.0).abs() < 0.01,
            "Align::Stretch phải giãn con ngang bằng 180, thực tế: {}",
            lc.kids[1].rect.w
        );
    }

    #[test]
    fn scroll_clamps_self_but_keeps_child_height() {
        let ink = Ink::new().unwrap();
        let tall_child = px_box(200.0, 420.0);
        let sc = col([tall_child]).scroll().max_h(262.0);
        let l = layout(&ink, &sc, 500.0, 500.0);
        assert!((l.rect.h - 262.0).abs() < 0.01, "cao khung cuộn: {}", l.rect.h);
        assert!(
            l.kids[0].rect.h > 262.0 && (l.kids[0].rect.h - 420.0).abs() < 0.01,
            "cao con trong khung cuộn: {}",
            l.kids[0].rect.h
        );
    }

    #[test]
    fn vietnamese_combining_and_unicode_scripts() {
        let ink = Ink::new().unwrap();
        let pre = layout(&ink, &text::<()>("Hào", 16.0, 600), 400.0, 100.0);
        let comb = layout(&ink, &text::<()>("Ha\u{0300}o", 16.0, 600), 400.0, 100.0);
        assert!(
            (pre.rect.w - comb.rect.w).abs() < 0.5,
            "dựng sẵn {} vs tổ hợp {}",
            pre.rect.w,
            comb.rect.w
        );
        let multi = layout(&ink, &text::<()>("👩‍💻 日本語 العربية", 14.5, 600), 440.0, 100.0);
        assert!(multi.rect.w > 10.0 && multi.rect.w <= 440.0);
        assert!((multi.rect.h - 14.5 * 1.25).abs() < 0.01);
    }
}
