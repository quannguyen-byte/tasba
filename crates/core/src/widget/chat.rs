//! Tiện ích Tin nhắn: lọc tin gần đây của các ứng dụng nhắn tin từ danh sách thông báo `App` đang giữ.
//! Không hỏi mạng, không lưu đĩa, không tự vẽ icon của app khác.

use super::{Bit, Block, Face, Glyph, Line, Tone};
use crate::app::App;
use crate::data::{AppEntry, Notice};
use crate::fmt;
use crate::msg::Action;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChatApp {
    Zalo,
    Messenger,
    WhatsApp,
    Telegram,
    Discord,
    Slack,
    Teams,
    Viber,
    Signal,
    Line,
}

impl ChatApp {
    pub fn name(self) -> &'static str {
        match self {
            Self::Zalo => "Zalo",
            Self::Messenger => "Messenger",
            Self::WhatsApp => "WhatsApp",
            Self::Telegram => "Telegram",
            Self::Discord => "Discord",
            Self::Slack => "Slack",
            Self::Teams => "Teams",
            Self::Viber => "Viber",
            Self::Signal => "Signal",
            Self::Line => "LINE",
        }
    }
}

/// Nhận diện thông báo thuộc một trong 10 ứng dụng nhắn tin theo tên app, `app_id`, hoặc tên miền trong thông báo web.
pub fn classify(n: &Notice) -> Option<ChatApp> {
    source(n).map(|(chat, _)| chat)
}

fn source(n: &Notice) -> Option<(ChatApp, bool)> {
    if is_browser(&n.app, &n.app_id) {
        return classify_web(&n.title).or_else(|| classify_web(&n.body)).map(|chat| (chat, true));
    }
    native_entry(&n.app, &n.app_id).map(|chat| (chat, false))
}

fn classify_native(app: &str, app_id: &str) -> Option<ChatApp> {
    let app_low = app.trim().to_ascii_lowercase();
    let id_low = app_id.trim().to_ascii_lowercase();

    // Kiểm tra Telegram trước Messenger vì AUMID của Telegram là `TelegramMessengerLLP...`.
    if has_word(&app_low, "telegram") || id_low.contains("telegram") {
        return Some(ChatApp::Telegram);
    }
    if has_word(&app_low, "zalo") || has_word(&id_low, "zalo") || id_low.contains("vng.zalo") {
        return Some(ChatApp::Zalo);
    }
    if app_low.contains("whatsapp") || id_low.contains("whatsapp") {
        return Some(ChatApp::WhatsApp);
    }
    if has_word(&app_low, "messenger") || has_word(&id_low, "messenger") {
        return Some(ChatApp::Messenger);
    }
    if has_word(&app_low, "discord") || id_low.contains("discord") {
        return Some(ChatApp::Discord);
    }
    if has_word(&app_low, "slack") || has_word(&id_low, "slack") {
        return Some(ChatApp::Slack);
    }
    if has_word(&app_low, "teams") || has_word(&id_low, "teams") || id_low.contains("msteams") {
        return Some(ChatApp::Teams);
    }
    if has_word(&app_low, "viber") || has_word(&id_low, "viber") {
        return Some(ChatApp::Viber);
    }
    if has_word(&app_low, "signal") || has_word(&id_low, "signal") {
        return Some(ChatApp::Signal);
    }
    if is_line_app(&app_low, &id_low) {
        return Some(ChatApp::Line);
    }
    None
}

fn is_line_app(app_low: &str, id_low: &str) -> bool {
    // Tên "LINE" dễ trùng với "Linear", "Command Line", nên chỉ nhận tên khớp hẳn hoặc gói của NAVER/LINE Corp.
    app_low == "line"
        || app_low == "line desktop"
        || id_low == "line"
        || id_low.contains("linecorp")
        || id_low.contains("naver.line")
        || id_low.contains("linewin")
        || id_low.ends_with("\\line.exe")
        || id_low.ends_with("/line.exe")
}

fn is_browser(app: &str, app_id: &str) -> bool {
    const BROWSERS: &[&str] = &[
        "chrome", "msedge", "edge", "firefox", "brave", "opera", "vivaldi", "arc", "chromium", "coccoc", "cốc cốc",
        "waterfox", "floorp", "zen",
    ];
    let a = app.to_lowercase();
    let id = app_id.to_ascii_lowercase();
    BROWSERS.iter().any(|&b| has_word(&a, b) || a.contains("cốc cốc") || has_word(&id, b) || id.contains("msedge"))
}

fn classify_web(text: &str) -> Option<ChatApp> {
    const DOMAINS: &[(&str, ChatApp)] = &[
        ("zalo.me", ChatApp::Zalo),
        ("chat.zalo.me", ChatApp::Zalo),
        ("www.messenger.com", ChatApp::Messenger),
        ("web.whatsapp.com", ChatApp::WhatsApp),
        ("web.telegram.org", ChatApp::Telegram),
        ("app.slack.com", ChatApp::Slack),
        ("messenger.com", ChatApp::Messenger),
        ("whatsapp.com", ChatApp::WhatsApp),
        ("telegram.org", ChatApp::Telegram),
        ("discord.com", ChatApp::Discord),
        ("discordapp.com", ChatApp::Discord),
        ("slack.com", ChatApp::Slack),
        ("teams.microsoft.com", ChatApp::Teams),
        ("teams.live.com", ChatApp::Teams),
        ("teams.cloud.microsoft", ChatApp::Teams),
        ("viber.com", ChatApp::Viber),
        ("signal.org", ChatApp::Signal),
        ("line.me", ChatApp::Line),
    ];
    text.lines().find_map(|line| {
        DOMAINS.iter().find_map(|(domain, app)| line.eq_ignore_ascii_case(domain).then_some(*app))
    })
}

fn has_word(haystack: &str, word: &str) -> bool {
    haystack.split(|c: char| !c.is_alphanumeric()).any(|tok| tok == word)
}

/// Thông báo thuộc các app nhắn tin đang hiện trên thẻ Tin nhắn.
pub fn chat_notices<'a>(app: &'a App) -> impl Iterator<Item = &'a Notice> + 'a {
    app.notices.iter().filter(|n| classify(n).is_some())
}

pub fn chat_notice_ids(app: &App) -> std::collections::HashSet<u32> {
    chat_notices(app).map(|n| n.id).collect()
}

pub fn chat_unread_count(app: &App) -> usize {
    chat_notices(app).filter(|n| app.is_unread(n)).count()
}

/// More apps than this on the bar are summed up in one number.
const CHIP_APPS: usize = 4;

// A Windows app ID can be a full executable path. Parent folders are not app identities.
pub(crate) fn native_entry(name: &str, id: &str) -> Option<ChatApp> {
    if let Some((_, file)) = id.rsplit_once(['/', '\\']) {
        let exe = file.to_ascii_lowercase();
        let stem = exe.strip_suffix(".exe")?;
        return match stem {
            "ms-teams" | "msteams" => Some(ChatApp::Teams),
            "telegram" | "zalo" | "messenger" | "whatsapp" | "discord" | "slack" | "teams"
            | "viber" | "signal" | "line" => classify_native(stem, ""),
            _ => None,
        };
    }
    classify_native(name, id)
}

// Prefer an exact source ID. Only bridge different IDs for known executable paths
// or canonical names, never for variants such as a separate Telegram Beta install.
fn dock_identity(name: &str, id: &str) -> Option<ChatApp> {
    let chat = native_entry(name, id)?;
    (id.contains(['/', '\\']) || name.eq_ignore_ascii_case(chat.name())
        || name.eq_ignore_ascii_case("Telegram Desktop") || name.eq_ignore_ascii_case("Microsoft Teams")
        || name.eq_ignore_ascii_case("LINE Desktop")).then_some(chat)
}

/// Classify unread notices once for the entire dock, including groups and overflow.
#[derive(Default)]
pub struct Marks<'a> {
    sources: Vec<(&'a str, Option<&'a str>)>,
    native: Vec<ChatApp>,
}

impl<'a> Marks<'a> {
    pub fn new(app: &'a App) -> Self {
        let mut marks = Self::default();
        for n in app.notices.iter().filter(|n| app.is_unread(n)) {
            let Some((chat, web)) = source(n) else { continue };
            if !web && !marks.native.contains(&chat) {
                marks.native.push(chat);
            }
            let source = (n.app_id.as_str(), web.then_some(n.app.as_str()));
            if !marks.sources.contains(&source) {
                marks.sources.push(source);
            }
        }
        marks
    }

    pub fn has_new(&self, entry: &AppEntry) -> bool {
        if self.sources.is_empty() || entry.windows.iter().any(|w| w.active) {
            return false;
        }
        self.sources.iter().any(|(id, browser)| {
            (!id.is_empty() && id.eq_ignore_ascii_case(&entry.id))
                || browser.is_some_and(|name| !name.is_empty() && name.eq_ignore_ascii_case(&entry.name))
        }) || (!self.native.is_empty() && dock_identity(&entry.name, &entry.id).is_some_and(|c| self.native.contains(&c)))
    }
}

fn chat_icon(app: &App, chat: ChatApp, items: &[&Notice]) -> Glyph {
    let own = |name: &str, id: &str| dock_identity(name, id) == Some(chat);
    items.iter()
        .filter(|n| !is_browser(&n.app, &n.app_id))
        .find_map(|n| n.icon.clone())
        .or_else(|| app.apps.iter().filter(|a| own(&a.name, &a.id)).find_map(|a| a.icon.clone()))
        .or_else(|| app.start.apps.iter().filter(|a| own(&a.name, &a.id)).find_map(|a| app.start.icons.get(&a.id).cloned()))
        .or_else(|| items.iter().find_map(|n| n.icon.clone()))
        .map_or(Glyph::Icon("f-chat"), Glyph::Pic)
}

pub fn face(app: &App, id: &str) -> Option<Face> {
    if id != "messages" {
        return None;
    }
    Some(chat_face(app))
}

fn chat_face(app: &App) -> Face {
    let mut matched: Vec<(ChatApp, &Notice)> = app
        .notices
        .iter()
        .filter_map(|n| classify(n).map(|chat| (chat, n)))
        .collect();
    if matched.is_empty() {
        return Face {
            chip: vec![Bit::Text(crate::t!("Chưa có tin", "No messages").into(), Tone::Muted)],
            card: vec![Block::Note(crate::t!("Chưa có tin nào", "No messages yet").into())],
        };
    }

    // Tin mới nhất đứng trước; giữ thứ tự ban đầu nếu cùng giây.
    matched.sort_by_key(|a| std::cmp::Reverse(a.1.at));

    // Group once. The newest unread notice may belong to a different app than the newest notice.
    let mut unread: Vec<(ChatApp, usize)> = Vec::new();
    let mut groups: Vec<(ChatApp, Vec<&Notice>)> = Vec::new();
    for (chat, notice) in matched {
        if app.is_unread(notice) {
            match unread.iter_mut().find(|(c, _)| *c == chat) {
                Some((_, count)) => *count += 1,
                None => unread.push((chat, 1)),
            }
        }
        if let Some((_, list)) = groups.iter_mut().find(|(c, _)| *c == chat) {
            list.push(notice);
        } else {
            groups.push((chat, vec![notice]));
        }
    }

    let mut chip = Vec::new();
    if unread.is_empty() {
        chip.push(Bit::Text(crate::t!("Không có tin mới", "No new messages").into(), Tone::Muted));
    }
    let mut icons = Vec::with_capacity(groups.len());
    let mut card = Vec::with_capacity(groups.len() * 2);
    for (chat, items) in groups {
        let icon = chat_icon(app, chat, &items);
        icons.push((chat, icon.clone()));
        card.push(Block::Section(chat.name().into()));
        let lines: Vec<Line> = items
            .into_iter()
            .map(|n| {
                let title = n.title.trim();
                let title = if title.is_empty() { chat.name() } else { title };
                let body = n.body.trim();
                let time = if n.at > 0 { fmt::reset(&app.clock, n.at) } else { String::new() };
                let mut l = Line::new(title, time)
                    .tone(if app.is_unread(n) { Tone::Plain } else { Tone::Muted })
                    .action(Action::NoticeClick(n.id));
                l.dim = !app.is_unread(n);
                if !body.is_empty() {
                    l = l.under(body);
                }
                l.mark(icon.clone())
            })
            .collect();
        card.push(Block::Lines(lines));
    }

    for (chat, count) in unread.iter().take(CHIP_APPS) {
        let (_, icon) = icons.iter().find(|(c, _)| c == chat).unwrap();
        chip.push(Bit::New(icon.clone()));
        chip.push(Bit::Number(count.to_string()));
    }
    let more: usize = unread.iter().skip(CHIP_APPS).map(|n| n.1).sum();
    if more > 0 {
        chip.push(Bit::Text(format!("+{more}"), Tone::Muted));
    }
    Face { chip, card }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::data::{Bitmap, Clock, Pic, Saved};
    use crate::msg::{Action, Effect, Msg};
    use crate::widget::{Bit, Block, Glyph};
    use std::sync::Arc;

    #[test]
    fn marks_ignore_chat_names_in_parent_directories() {
        let mut app = App::new(Config::default(), Saved::default());
        app.notices = vec![notice(1, "Telegram", "TelegramDesktop", "Hi", "", 42, None)];
        let entry = |path: &str| AppEntry { id: path.into(), name: "Viewer".into(), windows: vec![], icon: None };
        let marks = Marks::new(&app);
        assert!(!marks.has_new(&entry(r"C:\Telegram Downloads\viewer.exe")));
        let beta = AppEntry { name: "Telegram Beta".into(), ..entry("OtherTelegramBeta") };
        assert!(!marks.has_new(&beta));
        assert!(marks.has_new(&entry(r"C:\Apps\Telegram.EXE")));
        assert_eq!(classify(&notice(2, "Viewer", r"C:\Telegram Downloads\viewer.exe", "", "", 42, None)), None);
        app.saved.notices_read_ids.push(1);
        assert!(!Marks::new(&app).has_new(&entry(r"C:\Apps\Telegram.EXE")));
    }

    #[test]
    #[ignore = "manual timing probe for a widget and twenty dock entries"]
    fn marks_timing_probe() {
        let mut app = App::new(Config::default(), Saved::default());
        app.notices = (0..30).map(|i| {
            let name = ["Zalo", "Telegram", "Discord", "Slack", "Signal", "Viber"][i%6];
            notice(i as u32, name, name, "A", "B", 100-i as i64, Some(pic()))
        }).collect();
        app.apps = (0..20).map(|i| AppEntry {
            name: format!("Editor {i}"),
            id: format!(r"c:\tools\editor{i}.exe"),
            windows: vec![],
            icon: None,
        }).collect();
        for _ in 0..5 {
            let start = std::time::Instant::now();
            for _ in 0..50 {
                std::hint::black_box(app.face("messages").unwrap());
                let marks = Marks::new(&app);
                for a in &app.apps {
                    std::hint::black_box(marks.has_new(a));
                }
            }
            println!("us per pass {}", start.elapsed().as_micros()/50);
        }
    }

    fn pic() -> Pic {
        Pic(Arc::new(Bitmap { w: 2, h: 2, px: vec![255; 16] }))
    }

    fn notice(id: u32, app: &str, app_id: &str, title: &str, body: &str, at: i64, icon: Option<Pic>) -> Notice {
        Notice {
            toast: Default::default(),
            id,
            app_id: app_id.into(),
            app: app.into(),
            icon,
            title: title.into(),
            body: body.into(),
            at,
        }
    }

    #[test]
    fn classifies_all_ten_chat_apps_and_rejects_unrelated_apps() {
        let cases = [
            ("Zalo", "VNG.Zalo", "", "", Some(ChatApp::Zalo)),
            ("Messenger", "Facebook.Messenger", "", "", Some(ChatApp::Messenger)),
            ("WhatsApp", "5319275A.WhatsAppDesktop_cv1g1gvanyjgm!App", "", "", Some(ChatApp::WhatsApp)),
            ("Telegram Desktop", "TelegramMessengerLLP.TelegramDesktop_t4vj0pshhgkwm!App", "", "", Some(ChatApp::Telegram)),
            ("Discord", "com.squirrel.Discord.Discord", "", "", Some(ChatApp::Discord)),
            ("Slack", "com.squirrel.slack.slack", "", "", Some(ChatApp::Slack)),
            ("Microsoft Teams", "MSTeams_8wekyb3d8bbwe!MSTeams", "", "", Some(ChatApp::Teams)),
            ("Viber", "Viber.Viber", "", "", Some(ChatApp::Viber)),
            ("Signal", "org.whispersystems.signal-desktop", "", "", Some(ChatApp::Signal)),
            ("LINE", "NAVER.LINEwin8_8ptj331gd3tyt!LINE", "", "", Some(ChatApp::Line)),
            // Thông báo web của trình duyệt theo tên miền trong nội dung.
            ("Microsoft Edge", "MSEdge", "Minh Anh", "chat.zalo.me\nHẹn tối nay nhé", Some(ChatApp::Zalo)),
            ("Google Chrome", "Chrome", "web.whatsapp.com", "Nhóm gia đình: Tối nay ăn gì?", Some(ChatApp::WhatsApp)),
            ("Firefox", "Firefox", "www.messenger.com", "Lan vừa gửi một ảnh", Some(ChatApp::Messenger)),
            ("Brave", "Brave", "app.slack.com", "Deploy xong rồi", Some(ChatApp::Slack)),
            ("Google Chrome", "Chrome", "teams.microsoft.com", "Cuộc họp đã bắt đầu", Some(ChatApp::Teams)),
            ("Microsoft Edge", "MSEdge", "discord.com", "Có tin nhắc tên bạn", Some(ChatApp::Discord)),
            ("Google Chrome", "Chrome", "web.telegram.org", "Bản dựng mới sẵn sàng", Some(ChatApp::Telegram)),
            ("Google Chrome", "Chrome", "line.me", "Chào buổi sáng", Some(ChatApp::Line)),
            // Không được nhận nhầm app khác có chữ trùng một phần.
            ("Linear", "com.linear.app", "Issue #12", "Assigned to you", None),
            ("Steam", "Valve.Steam", "Bạn bè", "Online", None),
            ("Windows Command Line", "Microsoft.WindowsTerminal", "Done", "Build finished", None),
            ("Microsoft Edge", "MSEdge", "notzalo.me", "Quảng cáo", None),
            ("Microsoft Edge", "MSEdge", "zalo.me.evil.com", "Lừa đảo", None),
            ("Mail", "Microsoft.WindowsMail", "Đơn hàng", "Giao thành công", None),
        ];
        for (app, app_id, title, body, expected) in cases {
            let n = notice(1, app, app_id, title, body, 1_000, None);
            assert_eq!(classify(&n), expected, "app={app} app_id={app_id} title={title} body={body}");
        }
    }

    #[test]
    fn chat_face_shows_empty_or_grouped_messages_with_real_icon_and_reuses_notice_click() {
        let mut app = App::new(Config::default(), Saved::default());
        app.clock = Clock { unix: 1_798_182_300, year: 2026, month: 12, day: 25, weekday: 4, hour: 14, minute: 5 };

        // Không có tin nhắn nào.
        let f0 = app.face("messages").unwrap();
        assert!(f0.card.iter().any(|b| matches!(b, Block::Note(s) if s == "Chưa có tin nào")));

        let zalo_icon = pic();
        let tg_icon = pic();
        app.notices = vec![
            notice(1, "Steam", "Valve.Steam", "Sale", "Giảm 50%", app.clock.unix - 10, None),
            notice(2, "Zalo", "VNG.Zalo", "Minh Anh", "Chiều nay họp mấy giờ?", app.clock.unix - 60, Some(zalo_icon.clone())),
            notice(3, "Telegram", "Telegram.TelegramDesktop", "Nhóm Dev", "Đã gộp nhánh xong", app.clock.unix - 180, Some(tg_icon.clone())),
            notice(4, "Zalo", "VNG.Zalo", "Mẹ", "Tối về ăn cơm nhé", app.clock.unix - 300, Some(zalo_icon.clone())),
        ];

        let f1 = app.face("messages").unwrap();
        // Trên thanh mỗi app một icon thật kèm số tin chưa đọc của app đó, app có tin mới nhất đứng trước.
        let new = |p: &Pic, n: &str| [Bit::New(Glyph::Pic(p.clone())), Bit::Number(n.into())];
        assert_eq!(f1.chip, [new(&zalo_icon, "2"), new(&tg_icon, "1")].concat());

        app.saved.notices_read_ids = vec![2, 3, 4];
        let f_read = app.face("messages").unwrap();
        assert!(
            f_read.chip.iter().any(|b| matches!(b, Bit::Text(s, Tone::Muted) if s == "Không có tin mới")),
            "all chat messages read -> muted chip"
        );

        // Gom theo app: Zalo (2 tin) đứng trước Telegram (1 tin).
        let sections: Vec<&str> = f1
            .card
            .iter()
            .filter_map(|b| match b {
                Block::Section(s) => Some(s.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(sections, ["Zalo", "Telegram"]);

        // Bấm một tin phát ra Action::NoticeClick(id) -> mở và gỡ thông báo đó.
        let first_action = f1
            .card
            .iter()
            .find_map(|b| match b {
                Block::Lines(ls) => ls.first().and_then(|l| l.action.clone()),
                _ => None,
            })
            .unwrap();
        assert_eq!(first_action, Action::NoticeClick(2));
        let fx = app.on(10, Msg::Do(0, first_action));
        assert!(fx.contains(&Effect::OpenNotice(2)));
        assert!(!app.notices.iter().any(|n| n.id == 2));
    }

    #[test]
    fn a_chat_in_the_browser_wears_its_own_icon_and_marks_the_browser() {
        let colored = |c: u8| Pic(Arc::new(Bitmap { w: 1, h: 1, px: vec![c; 4] }));
        let (browser, zalo) = (colored(1), colored(2));
        let entry = |id: &str, name: &str, icon: &Pic, active| AppEntry {
            id: id.into(),
            name: name.into(),
            icon: Some(icon.clone()),
            windows: vec![crate::data::AppWindow { id: 1, title: String::new(), monitor: 0, minimized: false, active, attention: false, used: 0 }],
        };
        let mut app = App::new(Config::default(), Saved::default());
        app.notices = vec![notice(1, "Brave", "Brave", "chat.zalo.me", "Hi", 50, Some(browser.clone()))];
        let first = |app: &App| app.face("messages").unwrap().chip[0].clone();
        assert_eq!(first(&app), Bit::New(Glyph::Pic(browser.clone())), "nothing better is known");
        app.apps = vec![entry("Brave", "Brave", &browser, false), entry(r"c:\zalo\zalo.exe", "Zalo", &zalo, false)];
        assert_eq!(first(&app), Bit::New(Glyph::Pic(zalo)));
        assert!(Marks::new(&app).has_new(&app.apps[0]) && !Marks::new(&app).has_new(&app.apps[1]), "only the app that showed it");
        app.apps[0].name = "Brave (Work)".into();
        app.apps.push(entry("Brave.Other", "Brave (Other)", &browser, false));
        assert!(Marks::new(&app).has_new(&app.apps[0]));
        assert!(!Marks::new(&app).has_new(&app.apps[2]));
        app.apps[0].windows[0].active = true;
        assert!(!Marks::new(&app).has_new(&app.apps[0]));
    }

    #[test]
    fn many_apps_are_summed_up_on_the_bar() {
        let mut app = App::new(Config::default(), Saved::default());
        app.notices = ["Zalo", "Telegram", "WhatsApp", "Discord", "Slack", "Viber"]
            .iter()
            .enumerate()
            .map(|(i, name)| notice(i as u32, name, name, "A", "b", 100 - i as i64, Some(pic())))
            .collect();
        let chip = app.face("messages").unwrap().chip;
        assert_eq!(chip.iter().filter(|b| matches!(b, Bit::New(_))).count(), 4);
        assert_eq!(chip.last(), Some(&Bit::Text("+2".into(), Tone::Muted)));
    }

    #[test]
    fn browser_requires_a_domain_line() {
        for text in ["Hướng dẫn dùng discord.com", "news.discord.com", "discord.com/path"] {
            assert_eq!(classify(&notice(1, "Chrome", "Chrome.discord", text, "", 0, None)), None);
        }
        assert_eq!(classify(&notice(1, "Edge", "MSEdge", "", "x\r\nDISCORD.COM", 0, None)), Some(ChatApp::Discord));
    }
}
