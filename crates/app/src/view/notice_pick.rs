//! Nút và dấu chọn dùng chung cho trang Thông báo và thẻ Tin nhắn.

use pilune_core::color::{BLACK, WHITE};
use pilune_core::msg::Action;
use pilune_ui::node::{Len, Node, Shape, icon, row, shape, text};

use super::Cx;

pub(super) fn pick_btn(label: &'static str, action: Action, on: bool) -> Node<Action> {
    let kid = text(label, 13.0, 600);
    let base = row([kid])
        .h(Len::Px(28.0))
        .pad(11.0, 0.0, 11.0, 0.0)
        .bg(WHITE.alpha(0.12))
        .radius(9.0)
        .center();
    if on {
        base.hover(WHITE.alpha(0.18)).button(label, action)
    } else {
        base.opacity(0.45)
    }
}

pub(super) fn pick_check(cx: &Cx, picked: bool) -> Node<Action> {
    if picked {
        row([icon("f-checkmark", 12.0).color(BLACK)])
            .size(22.0, 22.0)
            .bg(cx.theme().accent)
            .radius(11.0)
            .center()
    } else {
        shape(
            Shape::Ring {
                radius: 10.0,
                width: 2.0,
                value: 0.0,
                color: WHITE.alpha(0.45),
                track: WHITE.alpha(0.45),
            },
            Len::Px(22.0),
            Len::Px(22.0),
        )
    }
}