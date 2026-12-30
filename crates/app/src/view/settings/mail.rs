//! Hòm thư trong trang Lịch. Dùng ô gõ và nút có sẵn của Cài đặt.
use super::*;
use pilune_core::data::Secret;
use pilune_core::msg::Nav;
use pilune_core::settings::mail::{Do as Mail, Provider, Step};
use pilune_core::widget::mail::{self, BoxStatus, ParseBox};

fn action(a: Mail) -> Action {
    act(Do::Mail(a))
}

pub(super) fn privacy_note() -> &'static str {
    t!(
        "Chỉ đọc người gửi, tiêu đề và ngày. Thông tin đăng nhập lưu trên máy này.",
        "Only sender, subject and date are read. Sign-in details stay on this PC."
    )
}

fn notice(message: &str) -> N {
    line(vec![text(message, 13., 500).color(WARN).grow()]).h(Len::Px(42.))
}

pub(super) fn accounts(cx: &Cx, s: &Settings) -> N {
    let mut rows = Vec::new();
    for entry in &cx.app.config.mail.accounts {
        let key = mail::entry_key(entry);
        let report = cx.app.widgets.mail.report.as_ref().and_then(|r| r.boxes.iter().find(|b| b.key == key));
        let (name, address, valid) = match mail::parse_box(entry) {
            ParseBox::Ok(spec) => (spec.provider, spec.email, true),
            _ => (t!("Hòm thư", "Mailbox").into(), mail::email_of_entry(entry), false),
        };
        let (status, retry) = match report.map(|b| &b.status) {
            _ if !mail::is_valid_email(&address) => (t!("Địa chỉ không hợp lệ", "Invalid address"), false),
            _ if !valid => (t!("Cần đăng nhập lại", "Sign-in required"), true),
            Some(BoxStatus::AuthFailed | BoxStatus::MissingPassword | BoxStatus::Unsupported(_)) => {
                (t!("Cần đăng nhập lại", "Sign-in required"), true)
            }
            Some(BoxStatus::Error(_) | BoxStatus::Stale) => (t!("Đang thử lại", "Retrying"), true),
            Some(BoxStatus::Ok) => (t!("Đang chạy", "Connected"), false),
            None if cx.app.side_of("mail").is_none() => (t!("Đã lưu", "Saved"), true),
            None => (t!("Đang kiểm tra", "Checking"), false),
        };
        let mut items = vec![
            icon("k-mail", 22.),
            words(&name, &address),
            text(status, 13., 500).color(if retry || !valid { WARN } else { MUTED }),
        ];
        if retry {
            items.push(button(t!("Đăng nhập lại", "Sign in again"), action(Mail::Retry(entry.clone()))));
        }
        items.push(button(t!("Gỡ", "Remove"), action(Mail::Remove(entry.clone()))));
        rows.push(line(items).h(Len::Px(60.)));
    }
    let add = t!("Thêm hòm thư", "Add mailbox");
    if s.mail.pending.is_some() {
        rows.push(line(vec![text(t!("Đang gỡ…", "Removing…"), 14., 500)]));
    } else {
        rows.push(
            line(vec![icon("f-add", 16.), text(add, 14., 600)])
                .h(Len::Px(44.))
                .radius(10.)
                .hover(HOVER)
                .button(add, action(Mail::Add)),
        );
    }
    if let Some(msg) = s.mail.error {
        rows.push(notice(msg));
    }
    group(t!("Thư", "Mail"), rows).key(Key::of("mail-accounts"), Motion::Jump)
}

fn primary(cx: &Cx, title: &str) -> N {
    row([text(title, 14., 600).color(BLACK)])
        .center()
        .h(Len::Px(36.))
        .pad(16., 0., 16., 0.)
        .bg(cx.theme().accent)
        .hover(WHITE.alpha(0.15))
        .radius(10.)
        .button(title, action(Mail::Submit))
}

fn choice(p: Provider, glyph: &'static str, detail: &str) -> N {
    line(vec![icon(glyph, 24.), words(p.name(), detail), icon("f-chevron-right", 14.).color(MUTED)])
        .h(Len::Px(62.))
        .radius(12.)
        .hover(HOVER)
        .button(p.name(), action(Mail::Choose(p)))
}

fn instruction(num: &str, label: &str, open: &str, url: &str) -> N {
    let badge = row([text(num, 13., 600)]).center().size(24., 24.).radius(12.).bg(CHIP);
    let link = row([text(open, 13., 600), icon("f-open", 14.)])
        .gap(7.)
        .center()
        .pad(11., 0., 11., 0.)
        .h(Len::Px(32.))
        .radius(9.)
        .bg(CHIP)
        .hover(CHIP_HOVER)
        .button(open, Action::Url(url.into()));
    line(vec![badge, text(label, 14., 500).grow(), link]).h(Len::Px(48.))
}

fn steps(p: Provider) -> Vec<N> {
    match p {
        Provider::Gmail => vec![
            instruction(
                "1",
                t!("Bật xác minh 2 bước cho tài khoản Google.", "Turn on 2-Step Verification for Google."),
                t!("Xác minh 2 bước", "2-Step Verification"),
                "https://myaccount.google.com/signinoptions/twosv",
            ),
            instruction(
                "2",
                t!("Tạo mật khẩu ứng dụng cho Tasba.", "Create an app password for Tasba."),
                t!("Tạo mật khẩu", "Create password"),
                "https://myaccount.google.com/apppasswords",
            ),
        ],
        Provider::ICloud => vec![
            instruction(
                "1",
                t!("Bật xác thực hai yếu tố cho tài khoản Apple.", "Turn on two-factor authentication for Apple."),
                t!("Xem hướng dẫn", "Show instructions"),
                "https://support.apple.com/102660",
            ),
            instruction(
                "2",
                t!(
                    "Vào Đăng nhập và bảo mật để tạo mật khẩu ứng dụng.",
                    "Create an app-specific password in Sign-In and Security."
                ),
                t!("Tài khoản Apple", "Apple Account"),
                "https://account.apple.com/",
            ),
        ],
        Provider::Yahoo => vec![
            instruction(
                "1",
                t!("Mở mục Bảo mật của tài khoản Yahoo.", "Open Yahoo Account Security."),
                t!("Bảo mật", "Security"),
                "https://login.yahoo.com/account/security",
            ),
            instruction(
                "2",
                t!(
                    "Trong External connections, chọn Create app password.",
                    "Under External connections, choose Create app password."
                ),
                t!("Xem hướng dẫn", "Show instructions"),
                "https://help.yahoo.com/kb/account/sln15241.html",
            ),
        ],
        _ => vec![],
    }
}

fn field(
    s: &Settings,
    key: &'static str,
    title: &str,
    hint: &str,
    value: &str,
    typed: fn(String) -> Action,
    secret: bool,
) -> N {
    let input = Node::new(Kind::Input {
        hint: hint.into(),
        style: TextStyle::new(14., 500),
        secret,
        make: |_| action(Mail::Submit),
        live: Some(Live {
            value: value.into(),
            turn: s.turn,
            typed,
            nav: |key| matches!(key, Nav::Enter { .. }).then(|| action(Mail::Submit)),
        }),
    })
    .grow()
    .key(Key::of(key), Motion::Jump);
    let boxed = row([input]).grow().h(Len::Px(36.)).pad(12., 0., 12., 0.).bg(BLACK.alpha(0.35)).radius(9.);
    line(vec![text(title, 14., 500).w(Len::Px(170.)), boxed]).h(Len::Px(50.))
}

pub(super) fn wizard(cx: &Cx, s: &Settings) -> Vec<N> {
    use Provider::*;
    let m = &s.mail;
    let busy = m.pending.is_some();
    let back = if busy { t!("Huỷ", "Cancel") } else { t!("Quay lại", "Back") };
    let header = row([icon("f-chevron-left", 13.), text(back, 14., 600)])
        .gap(8.)
        .center()
        .pad(9., 0., 10., 0.)
        .h(Len::Px(34.))
        .radius(9.)
        .hover(CHIP)
        .button(back, act(Do::Escape));
    let mut out = vec![row([header]).h(Len::Px(52.))];
    let mut rows = Vec::new();
    let title = match m.step {
        Step::List => return vec![],
        Step::Choose => t!("Chọn dịch vụ thư", "Choose a mail service"),
        Step::Web(p) | Step::Form(p) => p.name(),
    };
    if busy {
        rows.push(
            line(vec![text(
                if matches!(m.step, Step::Web(_)) {
                    t!("Tiếp tục đăng nhập trong trình duyệt…", "Continue in your browser…")
                } else {
                    t!("Đang kiểm tra hòm thư…", "Checking your mailbox…")
                },
                14.,
                500,
            )])
            .h(Len::Px(58.)),
        );
    } else {
        match m.step {
            Step::Choose => rows.extend([
                choice(Gmail, "k-mail", "Google Workspace"),
                choice(Outlook, "k-calendar", "Microsoft 365"),
                choice(ICloud, "k-cloud", "Apple"),
                choice(Yahoo, "k-person-key", ""),
                choice(
                    Other,
                    "k-globe",
                    t!("Hòm thư công ty, trường học hoặc tên miền riêng", "Work, school or custom domain"),
                ),
            ]),
            Step::Web(p) => {
                if p == Gmail && cx.app.config.mail.google().is_none() {
                    let label = t!("Dùng mật khẩu ứng dụng", "Use an app password");
                    rows.push(line(vec![button(label, action(Mail::Fallback))]));
                } else if p == Outlook && cx.app.config.mail.microsoft().is_none() {
                    rows.push(
                        line(vec![text(
                            t!(
                                "Bản này chưa bật đăng nhập Microsoft.",
                                "Microsoft sign-in is unavailable in this build."
                            ),
                            14.,
                            500,
                        )])
                        .h(Len::Px(54.)),
                    );
                } else {
                    let label = if p == Gmail {
                        t!("Đăng nhập Google", "Sign in with Google")
                    } else {
                        t!("Đăng nhập Microsoft", "Sign in with Microsoft")
                    };
                    rows.push(
                        line(vec![
                            words(t!("Đăng nhập trong trình duyệt", "Use your browser to sign in"), &m.email),
                            primary(cx, label),
                        ])
                        .h(Len::Px(64.)),
                    );
                    if p == Gmail {
                        let alt =
                            t!("Không đăng nhập được? Dùng mật khẩu ứng dụng", "Can’t sign in? Use an app password");
                        rows.push(
                            line(vec![icon("f-key", 16.), text(alt, 14., 500)])
                                .h(Len::Px(44.))
                                .radius(10.)
                                .hover(HOVER)
                                .button(alt, action(Mail::Fallback)),
                        );
                    }
                }
            }
            Step::Form(p) => {
                rows.extend(steps(p));
                let email = t!("Địa chỉ email", "Email address");
                if m.original.is_some() {
                    rows.push(setting(email, "", ellipsis(&m.email, 14., 500).max_w(390.)));
                } else {
                    rows.push(field(
                        s,
                        "mail-email",
                        email,
                        "name@example.com",
                        &m.email,
                        |v| action(Mail::Email(v)),
                        false,
                    ));
                }
                let pass = if p == Other {
                    t!("Mật khẩu", "Password")
                } else {
                    t!("Mật khẩu ứng dụng", "App password")
                };
                rows.push(field(
                    s,
                    "mail-password",
                    pass,
                    pass,
                    &m.password.0,
                    |v| action(Mail::Password(Secret(v))),
                    true,
                ));
                if let Some(host) = &m.host {
                    rows.push(field(
                        s,
                        "mail-server",
                        t!("Máy chủ thư", "Mail server"),
                        "imap.example.com",
                        host,
                        |v| action(Mail::Host(v)),
                        false,
                    ));
                }
                let submit = if m.original.is_some() {
                    t!("Kiểm tra và lưu", "Check and save")
                } else {
                    t!("Kiểm tra và thêm", "Check and add")
                };
                rows.push(line(vec![space(), primary(cx, submit)]).h(Len::Px(56.)));
            }
            Step::List => {}
        }
    }
    if let Some(msg) = m.error {
        rows.push(notice(msg));
    }
    out.push(group(title, rows));
    out.push(note(privacy_note()));
    out
}
