//! Dựng ảnh các tiện ích Đợt 5 Việc 3: Thư, Tin nhắn, Mỗi ngày một câu, và nhóm Thư trong Cài đặt.
//!
//! Đặt biến môi trường `PILUNE_OUT` là một thư mục thì ảnh PNG được ghi vào đó để soi bằng mắt.

use pilune::view::{self, Cluster, Cx};
use pilune_core::app::App;
use pilune_core::data::{AppEntry, AppWindow, Clock, Notice};
use pilune_core::app::Open;
use pilune_core::msg::{Action, Card, Event, Msg, Place};
use pilune_core::sample;
use pilune_core::settings::{Do as SettingsDo, Settings, Tab};
use pilune_core::widget::mail::{self, BoxReport, BoxStatus, MailItem, MailReport};
use pilune_core::widget::quote;
use pilune_core::widget::{Data, Do, intern};
use pilune_ui::node::{Kind, Node};
use pilune_ui::{Ink, Laid, layout, paint, sample_pic, save_png};

/// 14:05, thứ 6, 25/12/2026 (giờ Việt Nam).
const NOW: i64 = 1_798_182_300;

fn base_app(ink: &Ink) -> App {
    let mut app = sample::app(&|name| sample_pic(ink, name));
    app.on(
        0,
        Msg::Event(Event::Clock(Clock {
            unix: NOW,
            year: 2026,
            month: 12,
            day: 25,
            weekday: 4,
            hour: 14,
            minute: 5,
        })),
    );
    app
}

fn walk(n: &Node<Action>, l: &Laid, f: &mut impl FnMut(&Node<Action>, &Laid)) {
    f(n, l);
    if let Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) = &n.kind {
        k.iter().zip(&l.kids).for_each(|(c, l)| walk(c, l, f));
    }
}

fn look(name: &str, ink: &Ink, n: &Node<Action>) -> Laid {
    let laid = layout(ink, n, 1200.0, 3000.0);
    if let Ok(dir) = std::env::var("PILUNE_OUT") {
        let dir = std::path::Path::new(&dir);
        let _ = std::fs::create_dir_all(dir);
        save_png(&paint(ink, n, &laid, 1.0), &dir.join(format!("{name}.png"))).unwrap();
    }
    walk(n, &laid, &mut |n, l| {
        assert!(l.rect.x + l.rect.w <= laid.rect.w + 0.5, "{name}: {:?} thò ra ngoài {:?}", n.label, l.rect);
        if n.press < 1. { assert!(n.hover.is_some(), "{name}: {:?}", n.label); }
        if !n.on.is_empty() && n.label.is_some() {
            assert!(l.rect.w >= 28.0 && l.rect.h >= 28.0, "{name}: vùng bấm {:?} nhỏ {:?}", n.label, l.rect);
        }
    });
    laid
}

#[test]
fn invalid_legacy_mailbox_never_promises_retry_or_locks_a_bad_address() {
    use pilune_core::settings::mail::Do as Mail;
    let ink = Ink::new().unwrap();
    let mut app = base_app(&ink);
    for (entry, retry) in [("invalid", false), ("a@example.org", true)] {
        app.config.mail.accounts = vec![entry.into()];
        app.widgets.mail.report = Some(MailReport { boxes: vec![BoxReport {
            key: mail::entry_key(entry), email: entry.into(), provider: String::new(), webmail: None,
            unread: 0, total: 0, messages: vec![], status: BoxStatus::Error("test".into()), read_at: 0,
        }] });
        let s = Settings { tab: Tab::Mail, ..Default::default() };
        let frame = pilune::frames::settings(&Cx::new(&app, 0, &ink), &s);
        let n = frame.content;
        let l = layout(&ink, &n, 1200., 3000.);
        let mut has_retry = false;
        let mut retrying = false;
        walk(&n, &l, &mut |n, _| {
            retrying |= matches!(&n.kind, Kind::Text(s, _) if s == "Đang thử lại" || s == "Retrying");
            has_retry |= n.on.iter().any(|(_, a)| matches!(a, Action::Settings(SettingsDo::Mail(Mail::Retry(_)))));
        });
        assert_eq!((retrying, has_retry), (false, retry));
    }
}

#[test]
fn mail_widget_states_and_settings_draw_cleanly() {
    let ink = Ink::new().unwrap();

    // 1. Thư chưa cài.
    let app_empty = base_app(&ink);
    let cx0 = Cx::new(&app_empty, 0, &ink);
    let laid = look("card-mail-not-set-up", &ink, &view::card(&cx0, &Card::Widget(intern("mail"))));
    assert_eq!(laid.rect.w, 380.0);
    let chip = look("chip-mail-not-set-up", &ink, &view::cluster(&cx0, Cluster::Widget(intern("mail"))));
    assert!(chip.rect.w > 40.0);

    // 2. Thư hết thư mới.
    let mut app_zero = base_app(&ink);
    app_zero.config.mail.accounts = vec!["an@gmail.com".into()];
    app_zero.on(
        10,
        Msg::Event(Event::Widget(Data::Mail(mail::Data::Report(Some(MailReport {
            boxes: vec![BoxReport {
                key: mail::entry_key("an@gmail.com"),
                email: "an@gmail.com".into(),
                provider: "Gmail".into(),
                webmail: Some("https://mail.google.com/".into()),
                unread: 0,
                total: 1_284,
                messages: vec![],
                status: BoxStatus::Ok,
                read_at: NOW,
            }],
        }))))),
    );
    let cx1 = Cx::new(&app_zero, 0, &ink);
    let laid = look("card-mail-no-mail", &ink, &view::card(&cx1, &Card::Widget(intern("mail"))));
    assert_eq!(laid.rect.w, 380.0);
    let chip = look("chip-mail-no-mail", &ink, &view::cluster(&cx1, Cluster::Widget(intern("mail"))));
    assert!(chip.rect.w > 40.0);

    // 3. Thư có nhiều hòm và có thư chưa đọc.
    let mut app_unread = base_app(&ink);
    app_unread.config.mail.accounts = vec!["an@gmail.com".into(), "an@congty.vn imap.congty.vn".into()];
    app_unread.on(
        20,
        Msg::Event(Event::Widget(Data::Mail(mail::Data::Report(Some(MailReport {
            boxes: vec![
                BoxReport {
                    key: mail::entry_key("an@gmail.com"),
                    email: "an@gmail.com".into(),
                    provider: "Gmail".into(),
                    webmail: Some("https://mail.google.com/".into()),
                    unread: 5,
                    total: 1_284,
                    messages: vec![
                        MailItem {
                            uid: 501,
                            box_email: "an@gmail.com".into(),
                            from: "Nguyễn Minh Anh".into(),
                            subject: "Báo cáo tiến độ quý 4 và lịch họp tuần tới".into(),
                            date: NOW - 15 * 60,
                        },
                        MailItem {
                            uid: 500,
                            box_email: "an@gmail.com".into(),
                            from: "GitHub".into(),
                            subject: "[pilune] Review requested on PR #18".into(),
                            date: NOW - 52 * 60,
                        },
                        MailItem {
                            uid: 499,
                            box_email: "an@gmail.com".into(),
                            from: "Stripe".into(),
                            subject: "Biên lai thanh toán tháng 12".into(),
                            date: NOW - 3 * 3_600,
                        },
                    ],
                    status: BoxStatus::Ok,
                    read_at: NOW,
                },
                BoxReport {
                    key: mail::entry_key("an@congty.vn imap.congty.vn"),
                    email: "an@congty.vn".into(),
                    provider: "congty.vn".into(),
                    webmail: Some("https://congty.vn".into()),
                    unread: 2,
                    total: 312,
                    messages: vec![
                        MailItem {
                            uid: 210,
                            box_email: "an@congty.vn".into(),
                            from: "Trần Hải".into(),
                            subject: "Xác nhận bản dựng phát hành".into(),
                            date: NOW - 30 * 60,
                        },
                        MailItem {
                            uid: 209,
                            box_email: "an@congty.vn".into(),
                            from: "Phòng Hành chính".into(),
                            subject: "Lịch nghỉ Tết Dương lịch".into(),
                            date: NOW - 5 * 3_600,
                        },
                    ],
                    status: BoxStatus::Ok,
                    read_at: NOW,
                },
            ],
        }))))),
    );
    let cx2 = Cx::new(&app_unread, 0, &ink);
    let laid = look("card-mail-with-mail", &ink, &view::card(&cx2, &Card::Widget(intern("mail"))));
    assert_eq!(laid.rect.w, 380.0);
    let chip = look("chip-mail-with-mail", &ink, &view::cluster(&cx2, Cluster::Widget(intern("mail"))));
    assert!(chip.rect.w > 40.0);

    // 4. Nhóm Thư trong Cài đặt (trang Lịch và thời tiết) + bước thêm + lỗi Outlook + trang Riêng tư.
    app_unread.config.bar.right.push("mail".into());
    let s_clock = Settings { tab: Tab::Mail, ..Settings::default() };
    let f = pilune::frames::settings(&Cx::new(&app_unread, 0, &ink), &s_clock);
    let laid = look("settings-mail", &ink, &f.content.fill(f.fill));
    assert_eq!((laid.rect.w, laid.rect.h), view::settings::SIZE);

    mail_steps(&ink, &mut app_unread);

    let s_priv = Settings { tab: Tab::Privacy, ..Settings::default() };
    let f_priv = pilune::frames::settings(&Cx::new(&app_unread, 0, &ink), &s_priv);
    let laid_priv = look("settings-privacy-mail", &ink, &f_priv.content.fill(f_priv.fill));
    assert_eq!((laid_priv.rect.w, laid_priv.rect.h), view::settings::SIZE);
}

fn mail_steps(ink: &Ink, app: &mut App) {
    use pilune_core::settings::mail::{Do as M, Provider::*, Step, Wizard};
    use pilune_ui::hit::{at, build, next_tab, rect_contains};
    use pilune_ui::node::{Gesture, Key};
    let mut lang = "vi";
    if std::env::var_os("THU_EN").is_some() {
        pilune_core::lang::set_english(true);
        lang = "en";
    }
    app.config.mail.google_client_id = Some("test".into());
    app.config.mail.google_client_secret = Some("desktop".into());
    app.widgets.mail.report.as_mut().unwrap().boxes[1].status = BoxStatus::AuthFailed;
    for (name, step, fields) in [
        ("list", Step::List, 0),
        ("picked", Step::Choose, 0),
        ("google", Step::Web(Gmail), 0),
        ("microsoft-off", Step::Web(Outlook), 0),
        ("microsoft", Step::Web(Outlook), 0),
        ("gmail", Step::Form(Gmail), 2),
        ("icloud", Step::Form(ICloud), 2),
        ("yahoo", Step::Form(Yahoo), 2),
        ("other", Step::Form(Other), 2),
        ("server", Step::Form(Other), 3),
        ("error", Step::Form(Gmail), 2),
        ("wait", Step::Web(Outlook), 0),
        ("kiem-tra", Step::Form(Gmail), 0),
        ("sign-in-again", Step::Form(Gmail), 1),
    ] {
        let mut mail = Wizard { step, ..Default::default() };
        app.config.mail.microsoft_client_id = Some(if name == "microsoft-off" { "" } else { "test" }.into());
        if name == "server" { mail.host = Some("imap.example.com".into()); }
        if matches!(name, "wait" | "kiem-tra") { mail.pending = Some(1); }
        if matches!(name, "error" | "sign-in-again" | "server") {
            mail.email = "an@example.com".into();
            mail.password.0 = "abcd efgh ijkl mnop".into();
            if name == "sign-in-again" { mail.original = Some(mail.email.clone()); }
            else if name == "error" {
                mail.error = Some(pilune_core::t!("Sai địa chỉ hoặc mật khẩu. Hãy dùng mật khẩu ứng dụng.", "Check your email and use an app password, not the usual password."));
            }
        }
        let s = Settings { tab: Tab::Mail, mail, ..Settings::default() };
        let frame = pilune::frames::settings(&Cx::new(app, 0, ink), &s);
        let mut node = frame.content.fill(frame.fill);
        if step == Step::List {
            fn accounts(n: &Node<Action>) -> Option<Node<Action>> {
                if n.key == Some(Key::of("mail-accounts")) { return Some(n.clone()); }
                match &n.kind {
                    Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) => k.iter().find_map(accounts),
                    _ => None,
                }
            }
            node = accounts(&node).unwrap().bg(pilune_core::color::BLACK);
        }
        let laid = look(&format!("mail-{lang}-{name}"), ink, &node);
        let tree = build(&node, &laid, (0., 0.), &Default::default());
        let mut buttons = 0;
        let mut inputs = vec![];
        for target in &tree.targets {
            if target.is_input { inputs.push(target.id); }
            let click = target.gesture(Gesture::Click);
            let mail_button = matches!(click, Some(Action::Settings(SettingsDo::Mail(_) | SettingsDo::Escape) | Action::Url(_)));
            if !mail_button && !target.is_input { continue; }
            let r = target.rect;
            let (x, y) = (r.x + r.w / 2., r.y + r.h / 2.);
            assert!(rect_contains(laid.rect, x, y), "{name}: {:?}", target.label);
            assert_eq!(at(&tree, x, y).map(|t| t.id), Some(target.id), "{name}: {:?}", target.label);
            if mail_button { buttons += 1; }
            if name == "microsoft-off" { assert!(!matches!(click, Some(Action::Settings(SettingsDo::Mail(M::Submit))))); }
        }
        assert!(buttons > 0);
        assert_eq!(inputs.len(), fields, "{name}");
        for adjacent in inputs.windows(2) {
            assert_eq!(next_tab(&tree, Some(adjacent[0]), false), Some(adjacent[1]));
        }
    }
    pilune_core::lang::set_english(false);
}

#[test]
fn chat_widget_draws_empty_and_grouped_messages() {
    let ink = Ink::new().unwrap();

    // Trống: ghi "Chưa có tin nào".
    let mut app_empty = base_app(&ink);
    app_empty.notices.clear();
    let cx0 = Cx::new(&app_empty, 0, &ink);
    let laid = look("card-chat-empty", &ink, &view::card(&cx0, &Card::Widget(intern("messages"))));
    assert_eq!(laid.rect.w, 380.0);
    look("chip-chat-empty", &ink, &view::cluster(&cx0, Cluster::Widget(intern("messages"))));

    // Có tin từ nhiều app chat (kèm icon thật mẫu từ bộ ảnh mẫu của test).
    let mut app = base_app(&ink);
    let discord_pic = sample_pic(&ink, "i-app-discord");
    let edge_pic = sample_pic(&ink, "i-app-edge");
    app.notices = vec![
        Notice {
            toast: Default::default(),
            id: 10,
            app_id: "com.squirrel.Discord.Discord".into(),
            app: "Discord".into(),
            icon: Some(discord_pic.clone()),
            title: "Minh Quân".into(),
            body: "Nhớ xem giúp mình PR mới đẩy nhé".into(),
            at: NOW - 4 * 60,
        },
        Notice {
            toast: Default::default(),
            id: 11,
            app_id: "com.squirrel.Discord.Discord".into(),
            app: "Discord".into(),
            icon: Some(discord_pic),
            title: "#chung · Tasba".into(),
            body: "Bản dựng tối nay chạy mượt lắm".into(),
            at: NOW - 19 * 60,
        },
        Notice {
            toast: Default::default(),
            id: 12,
            app_id: "VNG.Zalo".into(),
            app: "Zalo".into(),
            icon: None,
            title: "Lan Anh".into(),
            body: "Chiều nay 5 giờ cà phê ở góc cũ không?".into(),
            at: NOW - 35 * 60,
        },
        Notice {
            toast: Default::default(),
            id: 13,
            app_id: "MSEdge".into(),
            app: "Microsoft Edge".into(),
            icon: Some(edge_pic),
            title: "chat.zalo.me".into(),
            body: "Nhóm gia đình: Cuối tuần về quê nhé".into(),
            at: NOW - 70 * 60,
        },
        // Không phải app nhắn tin -> phải bị lọc bỏ.
        Notice {
            toast: Default::default(),
            id: 14,
            app_id: "Valve.Steam".into(),
            app: "Steam".into(),
            icon: None,
            title: "Ưu đãi".into(),
            body: "Trò chơi yêu thích đang giảm giá".into(),
            at: NOW - 2 * 60,
        },
    ];
    let cx = Cx::new(&app, 0, &ink);
    let laid = look("card-chat", &ink, &view::card(&cx, &Card::Widget(intern("messages"))));
    assert_eq!(laid.rect.w, 380.0);
    let chip = look("chip-chat", &ink, &view::cluster(&cx, Cluster::Widget(intern("messages"))));
    assert!(chip.rect.w > 40.0, "cụm tin_nhan quá hẹp: {}", chip.rect.w);

    // The same apps on the bar: marked, alone, in a group, and not while one is in front.
    let entry = |id: &str, name: &str, icon: &str, active| AppEntry {
        id: id.into(),
        name: name.into(),
        icon: Some(sample_pic(&ink, icon)),
        windows: vec![AppWindow { id: 900, title: name.into(), monitor: 0, minimized: false, active, attention: false, used: 1 }],
    };
    let apps = |zalo| vec![
        entry("com.squirrel.Discord.Discord", "Discord", "i-app-discord", false),
        entry("VNG.Zalo", "Zalo", "i-app-spotify", zalo),
        entry("code", "Code", "i-app-vscode", true),
    ];
    app.apps = apps(false);
    let marks = |app: &App| {
        let mut n = 0;
        walk_nodes(&view::cluster(&Cx::new(app, 0, &ink), Cluster::Apps), &mut |x| {
            n += usize::from(x.fill == Some(pilune_ui::node::Fill::Color(pilune_core::color::Color::rgb(0xe5322d))));
        });
        n
    };
    assert_eq!(marks(&app), 2);
    look("bar-apps-new-messages", &ink, &view::cluster(&Cx::new(&app, 0, &ink), Cluster::Apps));
    look("chip-chat-apps", &ink, &view::cluster(&Cx::new(&app, 0, &ink), Cluster::Widget(intern("messages"))));
    let marked_label = |app: &App, cap, name: &str| {
        let cx = Cx { apps_cap: Some(cap), ..Cx::new(app, 0, &ink) };
        let node = view::cluster(&cx, Cluster::Apps);
        let mut labels = vec![];
        walk_nodes(&node, &mut |n| {
            if let Some(label) = &n.label { labels.push(label.clone()); }
        });
        assert!(labels.contains(&format!("{name}, có tin mới")), "{labels:?}");
        node
    };
    marked_label(&app, 10, "Discord");
    app.config.apps.groups.push(pilune_core::config::AppGroup {
        name: "Chat".into(),
        apps: vec!["com.squirrel.Discord.Discord".into(), "VNG.Zalo".into()],
    });
    assert_eq!(marks(&app), 1);
    look("bar-chat-group", &ink, &marked_label(&app, 10, "Chat"));
    look("bar-chat-overflow", &ink, &marked_label(&app, 0, "Ứng dụng khác"));
    app.config.apps.groups.clear();
    app.apps = apps(true);
    assert_eq!(marks(&app), 1);
    app.notices.clear();
    assert_eq!(marks(&app), 0);
}

fn collect_actions(n: &Node<Action>) -> Vec<Action> {
    let mut out = Vec::new();
    walk_nodes(n, &mut |x| out.extend(x.on.iter().map(|(_, a)| a.clone())));
    out
}

fn walk_nodes(n: &Node<Action>, f: &mut impl FnMut(&Node<Action>)) {
    f(n);
    if let Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) = &n.kind {
        k.iter().for_each(|c| walk_nodes(c, f));
    }
}

#[test]
fn messages_card_select_mode_actions_wiggle_and_no_overflow() {
    let ink = Ink::new().unwrap();
    let mut app = base_app(&ink);
    app.notices = vec![
        Notice {
            toast: Default::default(),
            id: 10,
            app_id: "VNG.Zalo".into(),
            app: "Zalo".into(),
            icon: None,
            title: "Lan Anh".into(),
            body: "Chiều nay gặp nhé".into(),
            at: NOW - 30 * 60,
        },
        Notice {
            toast: Default::default(),
            id: 11,
            app_id: "com.squirrel.Discord.Discord".into(),
            app: "Discord".into(),
            icon: None,
            title: "Dev".into(),
            body: "Ping".into(),
            at: NOW - 45 * 60,
        },
    ];
    app.open = Some(Open {
        monitor: 0,
        place: Place::Card(Card::Widget(intern("messages"))),
        held: true,
    });
    let card = Card::Widget(intern("messages"));
    let cx = Cx::new(&app, 0, &ink);
    let normal = view::card(&cx, &card);
    let acts = collect_actions(&normal);
    assert!(acts.contains(&Action::NoticePickStart));
    assert!(acts.contains(&Action::NoticesRead));
    assert!(acts.iter().any(|a| matches!(a, Action::NoticeClick(10))));
    app.notices_picked = Some([10].into_iter().collect());
    let pick_cx = Cx::new(&app, 0, &ink);
    let pick_node = view::card(&pick_cx, &card);
    look("card-chat-pick", &ink, &pick_node);
    let pick_acts = collect_actions(&pick_node);
    assert!(pick_acts.contains(&Action::NoticePick(10)));
    assert!(pick_acts.contains(&Action::NoticePickAll));
    assert!(pick_acts.contains(&Action::NoticePickEnd));
    assert!(!pick_acts.iter().any(|a| matches!(a, Action::NoticeClick(_))));
    let mut wiggles = 0;
    walk_nodes(&pick_node, &mut |n| {
        if n.wiggle.is_some() {
            wiggles += 1;
        }
    });
    assert_eq!(wiggles, 2);
    app.reduced_motion = true;
    let still_node = view::card(&Cx::new(&app, 0, &ink), &card);
    let mut still_w = 0;
    walk_nodes(&still_node, &mut |n| {
        if n.wiggle.is_some() {
            still_w += 1;
        }
    });
    assert_eq!(still_w, 0);
}

#[test]
fn quote_widget_draws_folk_and_author_cards_and_chips() {
    let ink = Ink::new().unwrap();
    let mut app = base_app(&ink);

    // Câu của ngày hôm nay.
    let cx0 = Cx::new(&app, 0, &ink);
    let laid0 = look("card-quotes-today", &ink, &view::card(&cx0, &Card::Widget(intern("quote"))));
    assert_eq!(laid0.rect.w, 380.0);
    let chip0 = look("chip-quotes-today", &ink, &view::cluster(&cx0, Cluster::Widget(intern("quote"))));
    assert!(chip0.rect.w > 40.0);

    // Chuyển qua các câu cho tới khi có cả mẫu ca dao và mẫu danh ngôn có tên tác giả để soi bằng mắt.
    let mut saw_folk = false;
    let mut saw_author = false;
    for step in 0..quote::all().len() {
        let face = app.face("quote").unwrap();
        let is_folk = face.chip.iter().any(|b| matches!(b, pilune_core::widget::Bit::Text(s, _) if s == "Ca dao" || s == "Tục ngữ"));
        if is_folk && !saw_folk {
            let cx = Cx::new(&app, 0, &ink);
            let l = look("card-quotes-folk", &ink, &view::card(&cx, &Card::Widget(intern("quote"))));
            assert_eq!(l.rect.w, 380.0);
            look("chip-quotes-folk", &ink, &view::cluster(&cx, Cluster::Widget(intern("quote"))));
            saw_folk = true;
        }
        if !is_folk && !saw_author {
            let cx = Cx::new(&app, 0, &ink);
            let l = look("card-quotes-famous", &ink, &view::card(&cx, &Card::Widget(intern("quote"))));
            assert_eq!(l.rect.w, 380.0);
            look("chip-quotes-famous", &ink, &view::cluster(&cx, Cluster::Widget(intern("quote"))));
            saw_author = true;
        }
        if saw_folk && saw_author {
            break;
        }
        app.on(step as u64 + 1, Msg::Do(0, Action::Widget(Do::Quote(quote::Do::Next))));
    }
    assert!(saw_folk && saw_author, "phải duyệt được cả ca dao lẫn danh ngôn");
}

/// The scrollbar covers the last 6 px of a scrolling area (`paint.rs`), so nothing may be drawn there.
#[test]
fn long_messages_card_keeps_its_scrollbar_clear_of_the_text() {
    let ink = Ink::new().unwrap();
    let mut app = base_app(&ink);
    app.notices = (0..40)
        .map(|i| Notice {
            toast: Default::default(),
            id: i,
            app_id: "VNG.Zalo".into(),
            app: "Zalo".into(),
            icon: None,
            title: format!("Nhóm dự án {i}"),
            body: "Chiều nay họp lúc ba giờ, mọi người nhớ mang theo bản in của tuần trước nhé".into(),
            at: NOW - i64::from(i) * 60,
        })
        .collect();
    let cx = Cx::new(&app, 0, &ink);
    let card = view::card(&cx, &Card::Widget(intern("messages")));
    let laid = look("card-chat-long", &ink, &card);
    assert_eq!(laid.rect.w, 380.0);
    let mut areas = 0;
    walk(&card, &laid, &mut |n, l| {
        if n.scroll {
            areas += 1;
            let grip = l.rect.x + l.rect.w - 6.0;
            walk(n, l, &mut |n, l| {
                if let Kind::Text(s, _) = &n.kind {
                    assert!(l.rect.x + l.rect.w <= grip, "{s:?} runs under the scrollbar: {:?}, grip at {grip}", l.rect);
                }
            });
        }
    });
    assert_eq!(areas, 1, "the long card must scroll");
}
