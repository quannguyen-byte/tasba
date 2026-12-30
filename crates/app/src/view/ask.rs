use pilune_core::t;
use super::{Cx, math};
use pilune_core::{
    ask::{Block, Do, Span},
    color::{BAD, MUTED, TILE, TILE2, WHITE},
    config::Provider,
    msg::{Action, Nav},
};
use pilune_ui::{
    layout,
    node::{
        Align, Fill, Font, Key, Kind, Len, Live, Motion, Node, Reveal, TextStyle, col, icon, row,
        space, text,
    },
};
use std::{
    cell::RefCell,
    sync::{Arc, Weak},
};
type N = Node<Action>;

pub fn width(cx: &Cx) -> f32 {
    (cx.screen_w() - 36.0).clamp(320.0, 558.0)
}
fn draft(t: String) -> Action {
    Action::Chat(Do::Draft(t))
}
fn button(label: &str, a: Do) -> N {
    row([text(label, 13., 600)])
        .pad(12., 0., 12., 0.)
        .h(Len::Px(30.))
        .radius(10.)
        .hover(WHITE.alpha(0.16))
        .bg(TILE)
        .button(label, Action::Chat(a))
}
fn words(s: &str, font: Font, size: f32, weight: u32) -> N {
    Node::new(Kind::Text(
        s.into(),
        TextStyle {
            font,
            lines: 0,
            line: 1.35,
            ..TextStyle::new(size, weight)
        },
    ))
}
fn inline(cx: &Cx, spans: &[Span], head: bool, w: f32) -> N {
    let size = if head { 17. } else { 14. };
    let weight = if head { 700 } else { 450 };
    if let [Span::Plain(s)] = spans {
        return words(s, Font::Normal, size, weight);
    }
    let mut lines = vec![];
    let mut current = vec![];
    let mut x = 0.;
    let mut push = |node: N| {
        let r = layout(cx.ink, &node, w, 4096.).rect;
        if x + r.w > w && !current.is_empty() {
            lines.push(row(std::mem::take(&mut current)));
            x = 0.;
        }
        x += r.w;
        current.push(node.size(r.w, r.h));
    };
    for span in spans {
        let (value, font, bold) = match span {
            Span::Plain(s) => (s, Font::Normal, weight),
            Span::Bold(s) => (s, Font::Normal, 750),
            Span::Italic(s) => (s, Font::Italic, weight),
            Span::Code(s) => (s, Font::Code, weight),
            Span::Math(s) => {
                push(
                    math::formula(cx, s, w).unwrap_or_else(|| words(s, Font::Normal, size, weight)),
                );
                continue;
            }
            Span::Link(s, href) => {
                push(
                    words(s, Font::Normal, size, 600)
                        .color(cx.theme().accent_light)
                        .button(href, Action::Chat(Do::Link(href.clone()))),
                );
                continue;
            }
        };
        for token in value.split_inclusive(char::is_whitespace) {
            let mut n = words(token.trim_end(), font, size, bold);
            if font == Font::Code {
                n = n.bg(TILE).radius(4.)
            }
            if token.ends_with(char::is_whitespace) {
                n = n.pad(0., 0., 3.7, 0.)
            }
            push(n);
        }
    }
    if !current.is_empty() {
        lines.push(row(current))
    }
    col(lines).gap(2.)
}
fn render(cx: &Cx, b: &Block, w: f32) -> N {
    match b {
        Block::Question(q) => row([words(q, Font::Normal, 14., 600)
            .max_w(w - 36.)
            .pad(12., 8., 12., 8.)
            .bg(cx.theme().accent.alpha(0.25))
            .radius(13.)])
        .justify(Align::End),
        Block::Code(s) => row([
            words(s, Font::Code, 13., 400).grow(),
            button(t!("Chép", "Copy"), Do::Copy(s.clone())),
        ])
        .align(Align::Start)
        .pad(12., 9., 8., 9.)
        .gap(8.)
        .bg(TILE)
        .radius(12.),
        Block::Table(cells) => row(cells
            .iter()
            .map(|s| {
                words(s, Font::Normal, 13., 500)
                    .grow()
                    .pad(9., 6., 9., 6.)
                    .bg(TILE2)
                    .radius(5.)
            })
            .collect::<Vec<_>>())
        .gap(2.),
        Block::Line(h, v) => inline(cx, v, *h, w),
        Block::Formula(s) => {
            row([math::formula(cx, s, w).unwrap_or_else(|| words(s, Font::Normal, 14., 450))])
                .justify(Align::Center)
        }
    }
}
// Chỉ khối cuối đổi trong khi nhận chữ. Khoá yếu phân biệt hai cuộc dùng cùng chỉ số.
struct Cached {
    source: Weak<Block>,
    width: f32,
    accent: pilune_core::color::Color,
    node: N,
}
thread_local! {static CACHE:RefCell<Vec<Cached>>=const{RefCell::new(Vec::new())};}
pub fn panel(cx: &Cx) -> N {
    let c = &cx.app.chat;
    let w = width(cx);
    let inner = w - 40.;
    let h = (cx.screen_h() - 95.).clamp(300., 680.);
    let theme = cx.theme();
    let provider_name = match cx.app.config.chat.provider {
        Provider::ClaudeCode => "Claude Code",
        Provider::Codex => "Codex",
        Provider::ApiKey => "",
    };
    let subtitle = if cx.app.config.chat.provider == Provider::ApiKey {
        cx.app.config.chat.model.clone()
    } else {
        match cx.app.config.chat.cli_model().trim() {
            "" => provider_name.into(),
            m => format!("{provider_name} · {m}"),
        }
    };
    let title = row([
        icon("k-bot-sparkle", 20.).color(theme.accent_light),
        text(t!("Hỏi AI", "Ask AI"), 16., 700),
        super::ellipsis(&subtitle, 13., 500).color(MUTED).grow(),
        button(t!("Cuộc mới", "New chat"), Do::New),
    ])
    .gap(10.);
    let mut children = CACHE.with_borrow_mut(|cache| {
        cache.truncate(c.blocks.len());
        for (i, b) in c.blocks.iter().enumerate() {
            if cache.get(i).is_some_and(|v| {
                v.source.as_ptr() == Arc::as_ptr(b) && v.width == inner && v.accent == theme.accent
            }) {
                continue;
            }
            cache.truncate(i);
            let node = render(cx, b, inner).key(Key::at("chat-block", i), Motion::Jump);
            cache.push(Cached {
                source: Arc::downgrade(b),
                width: inner,
                accent: theme.accent,
                node,
            });
        }
        cache.iter().map(|v| v.node.clone()).collect::<Vec<_>>()
    });
    if children.is_empty() {
        children.push(
            col([
                icon("k-bot-sparkle", 30.).color(theme.accent_light),
                text(t!("Bạn muốn hỏi gì?", "What would you like to ask?"), 19., 650),
                text(t!("Nhập câu hỏi bên dưới để bắt đầu.", "Type a question below to start."), 14., 450).color(MUTED),
            ])
            .gap(9.)
            .center()
            .h(Len::Px(h - 166.)),
        );
    }
    if let Some(err) = c.error {
        children.push(words(err, Font::Normal, 14., 500).color(BAD))
    }
    if c.busy {
        children.push(text(t!("Đang trả lời…", "Replying…"), 13., 500).color(MUTED))
    }
    let end = Key::of("chat-end");
    children.push(row([]).size(1., 1.).key(end, Motion::Jump));
    let mut body = col(children)
        .gap(7.)
        .h(Len::Fill(1.))
        .key(Key::of("chat-feed"), Motion::Jump)
        .scroll();
    body.reveal = Some(Reveal {
        key: end,
        turn: 0,
        top: false,
        follow_end: true,
    });
    let field = Node::new(Kind::Input {
        hint: t!("Nhập câu hỏi…", "Ask a question…").into(),
        style: TextStyle {
            lines: 3,
            ..TextStyle::new(14., 450)
        },
        make: draft,
        live: Some(Live {
            value: c.draft.clone(),
            turn: c.refill,
            typed: draft,
            nav: |n| matches!(n, Nav::Enter { shift: false, .. }).then_some(Action::Chat(Do::Send)),
        }),
        secret: false,
    })
    .grow()
    .align(Align::Center)
    .h(Len::Px(54.))
    .key(Key::of("chat-draft"), Motion::Jump);
    let send = if c.busy {
        button(t!("Dừng", "Stop"), Do::Stop)
    } else {
        button(t!("Gửi", "Send"), Do::Send).bg(theme.accent.alpha(0.45))
    };
    let input = row([field, send])
        .gap(10.)
        .pad(13., 2., 10., 2.)
        .bg(TILE)
        .radius(14.);
    col([
        title,
        body,
        input,
        row([
            text(t!("Enter để gửi", "Enter to send"), 12., 500),
            space(),
            text(t!("Shift+Enter để xuống dòng", "Shift+Enter for a new line"), 12., 500),
        ])
        .color(MUTED),
    ])
    .gap(12.)
    .pad(20., 18., 20., 15.)
    .size(w, h)
    .radius(22.)
    .fill(Fill::Down(vec![
        (0., theme.top),
        (210., theme.surface.bottom),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pilune_core::{app::App, ask::Update};
    use pilune_ui::{Ink, layout, paint, save_png};
    #[test]
    fn pictures() {
        let ink = Ink::new().unwrap();
        let mut app = App::new(Default::default(), Default::default());
        app.config.chat.enabled = true;
        use pilune_core::{config::PillEdge, msg::{Hot, Msg}};
        app.config.pill.edge = PillEdge::Bottom;
        app.config.pill.reserve_space = false;
        app.on(1, Msg::Do(0, Action::Hot(Hot::Chat)));
        let cx = Cx::new(&app, 0, &ink);
        let rect = crate::frames::pill(&cx, cx.screen_w())[0].rect;
        assert!((rect.y + rect.h - (cx.screen_h() - 10.0)).abs() < 0.5);
        let draw = |app: &App, name: &str| {
            let cx = Cx::new(app, 0, &ink);
            let n = panel(&cx);
            let l = layout(&ink, &n, 1024., 1200.);
            assert_eq!(l.rect.w, width(&cx));
            if let Ok(dir) = std::env::var("PILUNE_OUT") {
                save_png(
                    &paint(&ink, &n, &l, 1.),
                    &std::path::Path::new(&dir).join(format!("{name}.png")),
                )
                .unwrap();
            }
        };
        draw(&app, "trong");
        app.chat.draft = "Cho mình vài ví dụ về ký hiệu toán học.".into();
        app.chat.act(Do::Send, &mut vec![]);
        app.chat.error = Some("Chưa nhận được phản hồi, hãy kiểm tra mạng rồi thử lại.");
        app.chat.busy = false;
        draw(&app, "error");
        app.chat.busy = true;
        app.chat.update(Update {
            id: 1,
            text: r#"## Ký hiệu thường gặp
Dùng **phân số** cho tỉ lệ, *căn bậc hai* cho độ dài. Xem [tài liệu](https://example.org).
```rust
let d = (x * x + y * y).sqrt();
```
| Ký hiệu | Ý nghĩa |
| --- | --- |
| π | Tỉ số giữa chu vi và đường kính |
$$\frac{a+b}{2}$$
$$\sqrt{x^2+y^2}$$
$$\sum_{i=1}^n i=\frac{n(n+1)}{2}$$
$$\int_0^1 x\,dx=\frac{1}{2}$$
$$\begin{pmatrix}1&0\\0&1\end{pmatrix}$$"#
                .into(),
            done: true,
            error: None,
        });
        draw(&app, "tra-loi");
    }
}
