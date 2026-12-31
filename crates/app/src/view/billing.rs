use super::{Cx, ellipsis, widget::W};
use pilune_core::{
    color::{BLACK, Color, MUTED, WARN, WHITE},
    msg::Action,
    t, tf,
    widget::{
        self,
        billing::{Do, Draft, Plan, date, money, plans, state, today},
        services::SERVICES,
        time,
    },
};
use pilune_ui::node::{Key, Kind, Len, Live, Motion, Node, TextStyle, col, icon, row, space, text};
type N = Node<Action>;
fn act(d: Do) -> Action {
    Action::Widget(widget::Do::Time(time::Do::Billing(d)))
}
fn label(name: &str) -> &str {
    match name {
        "Điện thoại" => t!("Điện thoại", "Phone"),
        "Tiền nhà" => t!("Tiền nhà", "Rent"),
        _ => name,
    }
}
pub fn logo(name: &str, size: f32) -> N {
    if name.is_empty() {
        return row([icon("f-add", 16.)])
            .size(size, size)
            .center()
            .bg(WHITE.alpha(0.1))
            .radius(9.);
    }
    let (_, _, glyph, color) = SERVICES
        .iter()
        .find(|s| s.0.eq_ignore_ascii_case(name))
        .copied()
        .unwrap_or(("", 0, "", 0x525EA4));
    let c = Color::rgb(color);
    let bright = ((color >> 16) * 3 + ((color >> 8) & 255) * 6 + (color & 255)) > 1450;
    let (item, bg) = if glyph.is_empty() {
        (
            text(
                label(name)
                    .chars()
                    .next()
                    .unwrap_or('?')
                    .to_uppercase()
                    .to_string(),
                size * 0.61,
                700,
            )
            .color(WHITE),
            c,
        )
    } else {
        (
            icon(glyph, size * 0.78).color(c),
            if bright {
                Color::rgb(0x15161C)
            } else {
                Color::rgb(0xFAFAFA)
            },
        )
    };
    row([item])
        .center()
        .size(size, size)
        .radius(size * 0.28)
        .bg(bg)
}
pub(super) fn next_logo(cx: &Cx, size: f32) -> Option<N> {
    let (_, i) = *state(cx.app)?.order.first()?;
    let plan = plans(cx.app).get(i)?;
    (!plan.paused).then(|| logo(&plan.name, size))
}
pub(super) fn marks(cx: &Cx, dn: i64, fg: Color) -> Option<N> {
    let mut due = plans(cx.app).iter().filter(|p| p.on(dn)).peekable();
    due.peek()?;
    let mut nodes = due
        .by_ref()
        .take(2)
        .map(|p| logo(&p.name, 11.))
        .collect::<Vec<_>>();
    let n = due.count();
    if n > 0 {
        nodes.push(text(format!("+{n}"), 10., 600).color(fg))
    }
    Some(row(nodes).gap(1.).center().h(Len::Px(12.)))
}
fn line(cx: &Cx, p: &Plan, dn: i64, list: bool) -> N {
    let left = dn - today(cx.app);
    let mut status = match left.cmp(&0) {
        std::cmp::Ordering::Equal => t!("Hôm nay", "Today").into(),
        std::cmp::Ordering::Greater => tf!("Còn {left} ngày", "In {left} days"),
        _ => tf!("{} ngày trước", "{} days ago", -left),
    };
    if p.trial_on(dn) {
        status = tf!("Hết dùng thử · {status}", "Trial ends · {status}")
    }
    if list {
        status = format!("{} · {status}", date(dn))
    }
    if p.paused {
        status = t!("Tạm ngừng", "Paused").into()
    }
    row([
        logo(&p.name, 28.),
        col([
            ellipsis(label(&p.name), 14., 600),
            ellipsis(status, 12., 500).color(MUTED),
        ])
        .grow(),
        ellipsis(p.price(), 13., 600).max_w(142.),
    ])
    .gap(9.)
    .pad(5., 5., 5., 5.)
    .radius(10.)
    .hover(WHITE.alpha(0.09))
    .button(&p.name, act(Do::Edit(Some(p.id))))
}
pub(super) fn details(cx: &Cx, dn: i64) -> Vec<N> {
    plans(cx.app)
        .iter()
        .filter(|p| p.on(dn))
        .map(|p| line(cx, p, dn, false))
        .collect()
}
pub(super) fn pill(cx: &Cx, id: u32, due: i32, h: f32) -> N {
    let Some(p) = plans(cx.app).iter().find(|p| p.id == id) else {
        return space();
    };
    let left = i64::from(due) - today(cx.app);
    let msg = match (p.trial_on(due.into()), left) {
        (true, 0) => t!("hết dùng thử hôm nay", "trial ends today").into(),
        (true, _) => tf!(
            "sắp hết dùng thử · còn {left} ngày",
            "trial ends in {left} days"
        ),
        (false, 0) => t!("gia hạn hôm nay", "renews today").into(),
        _ => tf!("gia hạn sau {left} ngày", "renews in {left} days"),
    };
    row([
        logo(&p.name, 20.),
        ellipsis(label(&p.name), 14., 650).max_w(100.),
        text(msg, 14., 500),
        ellipsis(p.price(), 13., 500).max_w(117.).color(MUTED),
    ])
    .gap(6.)
    .pad(13., 0., 13., 0.)
    .h(Len::Px(h))
}
fn btn(title: &str, a: Do, on: bool) -> N {
    row([ellipsis(title, 13., 600).color(if on { BLACK } else { WHITE })])
        .center()
        .pad(9., 0., 9., 0.)
        .h(Len::Px(31.))
        .radius(10.)
        .bg(if on { WHITE } else { WHITE.alpha(0.1) })
        .hover(WHITE.alpha(0.2))
        .button(title, act(a))
}
pub(super) fn card(cx: &Cx) -> N {
    let mut kids = vec![];
    let s = state(cx.app);
    if let Some(d) = s.and_then(|s| s.draft.as_ref()) {
        return form(cx, d);
    }
    kids.push(row([
        text(t!("Gói đăng ký", "Subscriptions"), 19., 650).grow(),
        btn(t!("+  Thêm", "+  Add"), Do::Edit(None), true),
    ]));
    if let Some(s) = s {
        if !s.totals.is_empty() {
            let c = cx.app.clock;
            let m = c.month;
            let mut sums = vec![row([
                text(tf!("Tháng {m}", "Month {m}"), 13., 600)
                    .color(MUTED)
                    .grow(),
                text(t!("12 tháng tới", "Next 12 months"), 13., 600)
                    .color(MUTED)
                    .grow(),
            ])];
            for (unit, (month, year)) in &s.totals {
                sums.push(row([
                    ellipsis(money(*month, unit), 15., 600).grow(),
                    ellipsis(money(*year, unit), 15., 600).grow(),
                ]))
            }
            kids.push(
                col(sums)
                    .gap(5.)
                    .pad(12., 10., 12., 10.)
                    .bg(cx.theme().accent.alpha(0.14))
                    .radius(13.),
            );
        }
        if s.deleted.is_some() {
            kids.push(btn(
                t!("Đã xoá · Hoàn tác", "Deleted · Undo"),
                Do::Undo,
                false,
            ))
        }
        for &(dn, i) in &s.order {
            kids.push(line(cx, &plans(cx.app)[i], dn, true))
        }
    }
    if plans(cx.app).is_empty() {
        kids.push(
            text(
                t!(
                    "Thêm gói để được nhắc trước ngày gia hạn.",
                    "Add a subscription to get renewal reminders."
                ),
                14.,
                500,
            )
            .color(MUTED),
        )
    }
    col(kids).gap(8.).w(Len::Px(W))
}
fn field(d: &Draft, i: usize, hint: &str, typed: fn(String) -> Action) -> N {
    let n = Node::new(Kind::Input {
        hint: hint.into(),
        style: TextStyle::new(14., 500),
        make: typed,
        live: Some(Live {
            value: d.fields[i].clone(),
            turn: d.turn,
            typed,
            nav: |_| None,
        }),
        secret: false,
    })
    .grow()
    .color(WHITE)
    .key(Key::at("billing", i), Motion::Slide);
    row([n])
        .pad(9., 0., 9., 0.)
        .h(Len::Px(34.))
        .radius(9.)
        .bg(WHITE.alpha(0.09))
        .grow()
}
fn form(cx: &Cx, d: &Draft) -> N {
    let mut kids = vec![row([
        btn(t!("Huỷ", "Cancel"), Do::Cancel, false),
        space(),
        btn(t!("Lưu", "Save"), Do::Save, true),
    ])];
    if let Some((index, day)) = d.calendar {
        let (y, m, _) = time::date_of(day);
        let start = time::day_number(y, m, 1);
        let count = time::days_in(y, m);
        let offset = cx.app.config.calendar.week_start.offset(time::weekday_of(start));
        let choose = |dn| Do::Pick(index, date(dn));
        let mut grid = vec![row([
            btn("‹", Do::Calendar(Some((index, start - 1))), false),
            space(),
            text(format!("{m:02} / {y}"), 16., 600),
            space(),
            btn(
                "›",
                Do::Calendar(Some((index, start + i64::from(count)))),
                false,
            ),
        ])];
        grid.push(row(cx
            .app
            .config
            .calendar
            .week_start
            .names()
            .map(|name| row([text(name, 12., 500)]).center().grow())));
        for week in 0..6 {
            grid.push(row((0..7)
                .map(|col| {
                    let dn = start + week * 7 + col - i64::from(offset);
                    let (_, month, n) = time::date_of(dn);
                    if month == m {
                        btn(&n.to_string(), choose(dn), d.fields[index] == date(dn)).grow()
                    } else {
                        space()
                    }
                })
                .collect::<Vec<_>>()));
        }
        grid.push(row([
            btn(t!("Quay lại", "Back"), Do::Calendar(None), false),
            space(),
            btn(t!("Hôm nay", "Today"), choose(today(cx.app)), true),
        ]));
        return col(grid).gap(6.).w(Len::Px(W));
    }
    let field = |i, hint| {
        let typed: fn(String) -> Action = match i {
            0 => |s| act(Do::Type(0, s)),
            1 => |s| act(Do::Type(1, s)),
            2 => |s| act(Do::Type(2, s)),
            3 => |s| act(Do::Type(3, s)),
            4 => |s| act(Do::Type(4, s)),
            5 => |s| act(Do::Type(5, s)),
            6 => |s| act(Do::Type(6, s)),
            _ => |s| act(Do::Type(7, s)),
        };
        field(d, i, hint, typed)
    };
    kids.push(
        row([
            logo(&d.fields[0], 30.),
            field(0, t!("Tìm dịch vụ hoặc nhập tên", "Search or enter a name")),
        ])
        .gap(8.),
    );
    let q = d.fields[0].trim().to_lowercase();
    if q.is_empty() {
        let groups = t!(
            [
                "Giải trí",
                "AI",
                "Lập trình",
                "Làm việc",
                "Bảo mật",
                "Trò chơi",
                "Học tập",
                "Cuộc sống"
            ],
            [
                "Entertainment",
                "AI",
                "Development",
                "Work",
                "Security",
                "Gaming",
                "Learning",
                "Lifestyle"
            ]
        );
        kids.push(row([
            btn("‹", Do::Group((d.group + 7) % 8), false),
            space(),
            text(groups[d.group], 14., 600),
            space(),
            btn("›", Do::Group((d.group + 1) % 8), false),
        ]));
    }
    if !SERVICES.iter().any(|s| s.0.to_lowercase() == q) {
        let options = SERVICES
            .iter()
            .filter(|s| {
                if q.is_empty() {
                    s.1 == d.group
                } else {
                    label(s.0).to_lowercase().contains(&q)
                }
            })
            .map(|s| {
                row([logo(s.0, 21.), ellipsis(label(s.0), 13., 500).grow()])
                    .gap(7.)
                    .pad(5., 3., 5., 3.)
                    .h(Len::Px(30.))
                    .hover(WHITE.alpha(0.1))
                    .radius(8.)
                    .button(label(s.0), act(Do::Pick(0, s.0.into())))
            })
            .collect::<Vec<_>>();
        if !options.is_empty() {
            kids.push(col(options).max_h(94.).scroll())
        }
    }
    let date_field = |i: usize| {
        let dn = pilune_core::widget::billing::parse_date(&d.fields[i])
            .map(i64::from)
            .unwrap_or_else(|| today(cx.app));
        row([
            field(i, if pilune_core::widget::time::month_first() { "MM/DD/YYYY" } else { "DD/MM/YYYY" }),
            row([icon("k-calendar", 16.)])
                .size(34., 34.)
                .center()
                .radius(9.)
                .bg(WHITE.alpha(0.1))
                .button(
                    t!("Chọn ngày", "Pick date"),
                    act(Do::Calendar(Some((i, dn)))),
                ),
        ])
        .gap(4.)
        .grow()
    };
    let pair = |label: &str, node: N| {
        row([text(label, 13., 500).color(MUTED).w(Len::Px(134.)), node]).gap(6.)
    };
    kids.push(
        row([
            field(1, t!("Số tiền (tuỳ chọn)", "Amount (optional)")),
            field(2, "VND / USD / EUR").w(Len::Px(126.)),
        ])
        .gap(7.),
    );
    let cycles = [
        (0, t!("Tuần", "Week")),
        (1, t!("Tháng", "Month")),
        (3, t!("3 tháng", "3 mo")),
        (6, t!("6 tháng", "6 mo")),
        (12, t!("Năm", "Year")),
    ];
    let other = !cycles.iter().any(|(n, _)| d.fields[3] == n.to_string());
    kids.push(
        row(cycles
            .iter()
            .map(|(n, l)| btn(l, Do::Pick(3, n.to_string()), d.fields[3] == n.to_string()))
            .chain([btn(t!("Khác", "Other"), Do::Pick(3, String::new()), other)])
            .collect::<Vec<_>>())
        .gap(4.),
    );
    if other {
        kids.push(pair(t!("Cứ mấy tháng", "Every … months"), field(3, "2")));
    }
    kids.push(pair(t!("Ngày gia hạn", "Renewal date"), date_field(4)));
    kids.push(pair(
        t!("Nhắc trước (ngày)", "Days in advance"),
        field(5, "3"),
    ));
    kids.push(pair(t!("Dùng thử tới", "Trial ends"), date_field(6)));
    kids.push(row([field(7, t!("Ghi chú (tuỳ chọn)", "Note (optional)"))]));
    kids.push(
        text(
            t!(
                "Không nhập số thẻ hoặc mật khẩu.",
                "Never enter card numbers or passwords."
            ),
            12.,
            500,
        )
        .color(MUTED),
    );
    if !d.error.is_empty() {
        kids.push(text(d.error, 12., 600).color(WARN))
    }
    if let Some(id) = d.id {
        let paused = plans(cx.app).iter().any(|p| p.id == id && p.paused);
        kids.push(row([
            btn(
                if paused {
                    t!("Tiếp tục", "Resume")
                } else {
                    t!("Tạm ngừng", "Pause")
                },
                Do::Toggle(id),
                false,
            ),
            space(),
            btn(t!("Xoá gói", "Delete"), Do::Remove(id), false),
        ]))
    }
    col(kids).gap(8.).w(Len::Px(W))
}
