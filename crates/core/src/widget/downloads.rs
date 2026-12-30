//! Tiện ích Tải xuống (`downloads`): trạng thái lượt tải của Pilune và hyperdownload, cụm trên thanh và hành động thẻ.

use crate::app::App;
use crate::data::{ActiveDownload, DownloadDone, Ms};
use crate::msg::{Action, Effect};
use crate::pill::News;
use crate::widget::{Ask as WidgetAsk, Bit, Block, Do as WidgetDo, Face, Field, Tone};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    Pilune,
    HyperDownload,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ItemStatus {
    Starting,
    Running,
    Paused,
    Done,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    pub origin: Origin,
    pub name: String,
    pub status: ItemStatus,
    pub done: u64,
    pub total: Option<u64>,
    pub speed: u64,
    pub eta_secs: Option<u64>,
    pub path: Option<String>,
    pub dir: String,
    pub seeding: bool,
}

impl Item {
    pub fn is_active(&self) -> bool {
        matches!(self.status, ItemStatus::Starting | ItemStatus::Running)
    }

    pub fn is_in_progress(&self) -> bool {
        matches!(self.status, ItemStatus::Starting | ItemStatus::Running | ItemStatus::Paused)
    }

    pub fn progress(&self) -> Option<f32> {
        let total = self.total.filter(|&t| t > 0)?;
        Some((self.done as f64 / total as f64).clamp(0.0, 1.0) as f32)
    }

    pub fn percent(&self) -> Option<u8> {
        let total = self.total.filter(|&t| t > 0)?;
        Some(((u128::from(self.done) * 100) / u128::from(total)).min(100) as u8)
    }
}

#[derive(Default)]
pub struct State {
    pub items: Vec<Item>,
    pub hyper_running: bool,
    /// Nội dung ô dán liên kết trong thẻ. Có thể được điền sẵn từ clipboard khi mở thẻ nhưng không tự tải.
    pub draft: String,
    /// Tăng mỗi khi `core` chủ động đặt lại nội dung ô gõ (điền từ clipboard hoặc xoá sau khi gửi).
    pub draft_turn: u32,
    /// Thông báo ngắn trong thẻ (ví dụ thiếu hyperdownload cho liên kết magnet/.torrent).
    pub notice: Option<String>,
}

impl State {
    /// Có lượt đang tải thật sự (dùng để nối lên pill).
    pub fn has_active(&self) -> bool {
        self.items.iter().any(Item::is_active)
    }

    /// Hiện cụm trên thanh khi còn lượt đang tải hoặc đang tạm dừng.
    pub fn show_on_bar(&self) -> bool {
        self.items.iter().any(Item::is_in_progress)
    }

    /// Tổng phần trăm các lượt chưa hoàn tất; `None` khi chưa rõ tổng dung lượng.
    pub fn overall_percent(&self) -> Option<u8> {
        let mut done = 0u128;
        let mut total = 0u128;
        for item in self.items.iter().filter(|i| i.is_in_progress()) {
            if let Some(t) = item.total.filter(|&t| t > 0) {
                done += u128::from(item.done.min(t));
                total += u128::from(t);
            }
        }
        (total > 0).then(|| ((done * 100) / total).min(100) as u8)
    }

    /// Danh sách lượt đang tải để dùng chung phần pill với trình duyệt (`crates/platform/src/downloads.rs`).
    pub fn active_for_pill(&self) -> Vec<ActiveDownload> {
        self.items
            .iter()
            .filter(|i| i.is_active())
            .map(|i| ActiveDownload { name: i.name.clone(), bytes: i.done, speed: i.speed })
            .collect()
    }
}

#[derive(Clone, Debug)]
pub enum Data {
    Snapshot { items: Vec<Item>, hyper_running: bool },
    Finished(DownloadDone),
    Clipboard(Option<String>),
    Notice(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Do {
    Type(String),
    Submit(String),
    StartDraft,
    Pause(String),
    Resume(String),
    Cancel(String),
    Open(String),
    OpenFolder(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ask {
    Start(String),
    Pause(String),
    Resume(String),
    Cancel(String),
    OpenFolder,
}

/// Kiểm tra chuỗi clipboard có phải liên kết `http`, `https` hoặc `magnet:` hợp lệ để điền sẵn vào ô dán không.
pub fn clipboard_link(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() || s.chars().any(char::is_whitespace) {
        return None;
    }
    let starts = |prefix: &str| s.get(..prefix.len()).is_some_and(|p| p.eq_ignore_ascii_case(prefix));
    if starts("http://") || starts("https://") || starts("magnet:") {
        Some(s.to_string())
    } else {
        None
    }
}

fn submit_action(s: String) -> Action {
    Action::Widget(WidgetDo::Downloads(Do::Submit(s)))
}

pub fn face(app: &App, id: &str) -> Option<Face> {
    if id != "downloads" {
        return None;
    }
    let st = &app.widgets.downloads;
    let chip = if !st.show_on_bar() {
        Vec::new()
    } else if let Some(pct) = st.overall_percent() {
        vec![Bit::Number(format!("{pct}%"))]
    } else {
        vec![Bit::Text("…".into(), Tone::Muted)]
    };
    let card = vec![Block::Field(Field {
        hint: crate::t!("Dán liên kết http, https, magnet…", "Paste http, https, magnet link…").into(),
        make: submit_action,
    })];
    Some(Face { chip, card })
}

pub(crate) fn event(app: &mut App, now: Ms, data: Data, _fx: &mut Vec<Effect>) {
    match data {
        Data::Snapshot { items, hyper_running } => {
            app.widgets.downloads.items = items;
            app.widgets.downloads.hyper_running = hyper_running;
        }
        Data::Finished(done) => {
            if app.config.pill.download_notices {
                app.state.pill.push(now, News::DownloadDone(done), app.is_focus());
            }
        }
        Data::Clipboard(link) => {
            // Chỉ điền sẵn khi ô đang trống và không bao giờ tự bắt đầu tải.
            if app.widgets.downloads.draft.trim().is_empty()
                && let Some(url) = link.as_deref().and_then(clipboard_link)
            {
                app.widgets.downloads.draft = url;
                app.widgets.downloads.draft_turn = app.widgets.downloads.draft_turn.wrapping_add(1);
            }
        }
        Data::Notice(msg) => {
            app.widgets.downloads.notice = (!msg.trim().is_empty()).then_some(msg);
        }
    }
}

pub(crate) fn act(app: &mut App, _now: Ms, what: Do, fx: &mut Vec<Effect>) {
    match what {
        Do::Type(text) => {
            app.widgets.downloads.draft = text;
            app.widgets.downloads.notice = None;
        }
        Do::StartDraft => {
            let link = app.widgets.downloads.draft.clone();
            submit_link(app, &link, fx);
        }
        Do::Submit(raw) => submit_link(app, &raw, fx),
        Do::Pause(id) => fx.push(Effect::Widget(WidgetAsk::Downloads(Ask::Pause(id)))),
        Do::Resume(id) => fx.push(Effect::Widget(WidgetAsk::Downloads(Ask::Resume(id)))),
        Do::Cancel(id) => {
            app.widgets.downloads.notice = None;
            fx.push(Effect::Widget(WidgetAsk::Downloads(Ask::Cancel(id))));
        }
        Do::Open(id) => {
            if let Some(path) = app
                .widgets
                .downloads
                .items
                .iter()
                .find(|i| i.id == id)
                .and_then(|i| i.path.clone())
            {
                fx.push(Effect::OpenFile(path));
            }
        }
        Do::OpenFolder(id) => {
            if let Some(item) = app.widgets.downloads.items.iter().find(|i| i.id == id) {
                if item.status == ItemStatus::Done
                    && let Some(path) = &item.path
                {
                    fx.push(Effect::RevealFile(path.clone()));
                } else if !item.dir.is_empty() {
                    fx.push(Effect::OpenFile(item.dir.clone()));
                } else {
                    fx.push(Effect::Widget(WidgetAsk::Downloads(Ask::OpenFolder)));
                }
            }
        }
    }
}

fn submit_link(app: &mut App, raw: &str, fx: &mut Vec<Effect>) {
    let trimmed = raw.trim().trim_matches('"');
    if trimmed.is_empty() {
        return;
    }
    let is_http = trimmed.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("http://"))
        || trimmed.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("https://"));
    let is_magnet = trimmed.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("magnet:"));
    let is_torrent = {
        let base = trimmed.split('#').next().unwrap_or(trimmed).split('?').next().unwrap_or(trimmed);
        base.len()
            .checked_sub(8)
            .is_some_and(|i| base.is_char_boundary(i) && base[i..].eq_ignore_ascii_case(".torrent"))
    };
    if !is_http && !is_magnet && !is_torrent {
        app.widgets.downloads.notice = Some(crate::t!("Chỉ hỗ trợ liên kết http, https, magnet hoặc file .torrent.", "Use http, https, magnet or a .torrent file.").into());
        return;
    }
    app.widgets.downloads.notice = None;
    app.widgets.downloads.draft.clear();
    app.widgets.downloads.draft_turn = app.widgets.downloads.draft_turn.wrapping_add(1);
    fx.push(Effect::Widget(WidgetAsk::Downloads(Ask::Start(trimmed.to_string()))));
}

/// Viết tốc độ tải sang tiếng Việt dùng dấu phẩy thập phân, ví dụ `"12,4 MB/s"`.
pub fn format_speed(bps: u64) -> String {
    const KB: f64 = 1_024.0;
    const MB: f64 = 1_048_576.0;
    const GB: f64 = 1_073_741_824.0;
    let b = bps as f64;
    if b >= GB {
        format!("{:.1} GB/s", b / GB).replace('.', crate::t!(",", "."))
    } else if b >= MB {
        format!("{:.1} MB/s", b / MB).replace('.', crate::t!(",", "."))
    } else if b >= KB {
        format!("{:.0} KB/s", b / KB)
    } else {
        format!("{bps} B/s")
    }
}

/// Viết thời gian còn lại ngắn gọn, ví dụ `"còn 45 giây"`, `"còn 3 phút"`, `"còn 1 giờ 12 phút"`.
pub fn format_eta(secs: u64) -> String {
    if secs < 60 {
        crate::tf!("còn {} giây", "{}s left", secs.max(1))
    } else if secs < 3_600 {
        let m = secs / 60;
        let s = secs % 60;
        if s == 0 || m >= 10 {
            crate::tf!("còn {m} phút", "{m}m left")
        } else {
            crate::tf!("còn {m} phút {s} giây", "{m}m {s}s left")
        }
    } else {
        let h = secs / 3_600;
        let m = (secs % 3_600) / 60;
        if m == 0 {
            crate::tf!("còn {h} giờ", "{h}h left")
        } else {
            crate::tf!("còn {h} giờ {m} phút", "{h}h {m}m left")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Pill;
    use crate::config::Config;
    use crate::data::Saved;
    use crate::msg::{Event, Msg};
    use crate::widget::{Data as WidgetData, find};

    fn mk_item(id: &str, status: ItemStatus, done: u64, total: Option<u64>, speed: u64) -> Item {
        Item {
            id: id.into(),
            origin: Origin::Pilune,
            name: format!("{id}.iso"),
            status,
            done,
            total,
            speed,
            eta_secs: Some(30),
            path: Some(format!(r"C:\Downloads\{id}.iso")),
            dir: r"C:\Downloads".into(),
            seeding: false,
        }
    }

    #[test]
    fn widget_is_off_by_default_and_chip_only_shows_when_downloads_exist() {
        let app = App::new(Config::default(), Saved::default());
        assert!(find("downloads").is_some());
        assert!(app.side_of("downloads").is_none(), "tắt sẵn trong danh sách tiện ích");
        assert!(!app.widgets.downloads.show_on_bar());
        assert!(app.face("downloads").unwrap().chip.is_empty());
    }

    #[test]
    fn clipboard_prefills_without_starting_and_submit_clears_draft() {
        let mut app = App::new(Config::default(), Saved::default());
        assert_eq!(clipboard_link("  https://example.com/a.zip  ").as_deref(), Some("https://example.com/a.zip"));
        assert_eq!(clipboard_link("MAGNET:?xt=urn:btih:123").as_deref(), Some("MAGNET:?xt=urn:btih:123"));
        assert_eq!(clipboard_link("xin chào"), None);
        assert_eq!(clipboard_link("https://a.com\nhttps://b.com"), None);

        let fx = app.on(
            10,
            Msg::Event(Event::Widget(WidgetData::Downloads(Data::Clipboard(Some(
                "https://example.com/file.iso".into(),
            ))))),
        );
        assert_eq!(app.widgets.downloads.draft, "https://example.com/file.iso");
        assert_eq!(app.widgets.downloads.draft_turn, 1);
        assert!(!fx.iter().any(|e| matches!(e, Effect::Widget(WidgetAsk::Downloads(Ask::Start(_))))));

        let fx = app.on(20, Msg::Do(0, Action::Widget(WidgetDo::Downloads(Do::StartDraft))));
        assert!(fx.contains(&Effect::Widget(WidgetAsk::Downloads(Ask::Start(
            "https://example.com/file.iso".into()
        )))));
        assert!(app.widgets.downloads.draft.is_empty());
        assert_eq!(app.widgets.downloads.draft_turn, 2);
    }

    #[test]
    fn active_downloads_share_pill_bar_percent_and_finish_notification() {
        let mut app = App::new(Config::default(), Saved::default());
        app.on(
            1_000,
            Msg::Event(Event::Widget(WidgetData::Downloads(Data::Snapshot {
                items: vec![
                    mk_item("a", ItemStatus::Running, 400, Some(1_000), 100),
                    mk_item("b", ItemStatus::Paused, 100, Some(1_000), 0),
                ],
                hyper_running: false,
            }))),
        );
        assert!(app.widgets.downloads.show_on_bar());
        assert_eq!(app.face("downloads").unwrap().chip, vec![Bit::Number("25%".into())]);
        assert!(matches!(&app.pill, Pill::Download(list) if list.len() == 1 && list[0].name == "a.iso"));

        // Hoàn tất một lượt: dùng chung Pill::DownloadDone của Việc 5.
        app.on(
            2_000,
            Msg::Event(Event::Widget(WidgetData::Downloads(Data::Snapshot {
                items: vec![mk_item("a", ItemStatus::Done, 1_000, Some(1_000), 0)],
                hyper_running: false,
            }))),
        );
        app.on(
            2_000,
            Msg::Event(Event::Widget(WidgetData::Downloads(Data::Finished(DownloadDone {
                name: "a.iso".into(),
                path: r"C:\Downloads\a.iso".into(),
            })))),
        );
        assert!(!app.widgets.downloads.show_on_bar());
        assert!(matches!(&app.pill, Pill::DownloadDone(d) if d.name == "a.iso"));

        // Nút Mở và Mở thư mục phát đúng Effect.
        let fx_open = app.on(3_000, Msg::Do(0, Action::Widget(WidgetDo::Downloads(Do::Open("a".into())))));
        assert!(fx_open.contains(&Effect::OpenFile(r"C:\Downloads\a.iso".into())));
        let fx_dir = app.on(3_100, Msg::Do(0, Action::Widget(WidgetDo::Downloads(Do::OpenFolder("a".into())))));
        assert!(fx_dir.contains(&Effect::RevealFile(r"C:\Downloads\a.iso".into())));
    }
}
