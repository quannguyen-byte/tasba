use super::Cx;
use pilune_core::{
    color::WHITE,
    math::{Expr, parse},
    msg::Action,
};
use pilune_ui::{
    layout,
    node::{Align, Font, Kind, Len, Node, TextStyle, col, row},
};

type N = Node<Action>;
fn glyph(s: impl Into<String>, size: f32) -> N {
    Node::new(Kind::Text(
        s.into(),
        TextStyle {
            font: Font::Math,
            ..TextStyle::new(size, 400)
        },
    ))
}
fn rule() -> N {
    row([]).h(Len::Px(1.0)).bg(WHITE.alpha(0.85))
}
fn boxes(cx: &Cx, e: &Expr, size: f32) -> N {
    let sub = (size * 0.74).max(10.0);
    let build = |e: &Expr| boxes(cx, e, size);
    let small = |e: &Expr| boxes(cx, e, sub);
    let size_of = |n: &N| layout(cx.ink, n, 4096.0, 4096.0).rect;
    let n = match e {
        Expr::Text(s) => glyph(
            s,
            if matches!(s.as_str(), "∫" | "∑" | "∏") {
                size * 1.4
            } else {
                size
            },
        ),
        Expr::Row(v) => row(v.iter().map(build).collect::<Vec<_>>()).gap(3.0),
        Expr::Frac(a, b) => {
            let (a, b) = (small(a), small(b));
            let w = size_of(&a).w.max(size_of(&b).w) + 6.0;
            col([a, rule().w(Len::Px(w)), b])
                .align(Align::Center)
                .gap(1.0)
        }
        Expr::Root(e) => {
            let body = build(e);
            let h = size_of(&body).h;
            row([glyph("√", h), col([rule(), body])]).align(Align::Start)
        }
        Expr::Script(base, up, down) => {
            let body = build(base);
            let blank = || row([]).size(0.0, sub);
            let a = up.as_deref().map(small);
            let b = down.as_deref().map(small);
            if matches!(base.as_ref(),Expr::Text(t) if matches!(t.as_str(),"∑"|"∏"|"lim")) {
                col(a.into_iter().chain([body]).chain(b).collect::<Vec<_>>()).align(Align::Center)
            } else {
                row([
                    body,
                    col([a.unwrap_or_else(blank), b.unwrap_or_else(blank)]).align(Align::Start),
                ])
            }
        }
        Expr::Over(mark, x) => {
            let body = build(x);
            let top = if *mark == "¯" {
                rule().w(Len::Px(size_of(&body).w))
            } else {
                glyph(*mark, sub).h(Len::Px(sub * 0.55))
            };
            col([top, body]).align(Align::Center)
        }
        Expr::Wrap(l, x, r) => {
            let body = build(x);
            let h = size_of(&body).h.clamp(size, 90.0);
            row([glyph(l.to_string(), h), body, glyph(r.to_string(), h)]).gap(3.0)
        }
        Expr::Matrix(rows) => {
            let mut cells = rows
                .iter()
                .map(|r| r.iter().map(small).collect::<Vec<_>>())
                .collect::<Vec<_>>();
            let mut widths = vec![0.0f32; cells[0].len()];
            for line in &cells {
                for (node, w) in line.iter().zip(&mut widths) {
                    *w = w.max(size_of(node).w)
                }
            }
            for line in &mut cells {
                for (node, w) in line.iter_mut().zip(&widths) {
                    node.w = Len::Px(*w);
                    node.justify = Align::Center;
                }
            }
            col(cells
                .into_iter()
                .map(|v| row(v).gap(10.0))
                .collect::<Vec<_>>())
            .gap(3.0)
        }
    };
    let r = size_of(&n);
    n.size(r.w, r.h)
}
pub(super) fn formula(cx: &Cx, s: &str, max: f32) -> Option<N> {
    let k = if s.starts_with("$$") || s.starts_with('\\') {
        2
    } else {
        1
    };
    let e = parse(s.get(k..s.len().checked_sub(k)?)?)?;
    let n = boxes(cx, &e, 18.0);
    let r = layout(cx.ink, &n, 4096.0, 4096.0).rect;
    (r.w <= max && r.h <= 260.0).then_some(n)
}
