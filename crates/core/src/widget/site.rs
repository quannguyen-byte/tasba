//! Nút mở một trang web trong cửa sổ riêng ngay từ thanh: bấm để mở, bấm nữa để ẩn.
//! Nút Claude mở app Claude trên máy, chỉ dùng trang web khi máy chưa cài app.

use super::{Block, Button, Face};
use crate::app::App;
use crate::msg::{Action, Effect};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Site {
    YouTube,
    Facebook,
    TikTok,
    Claude,
}

impl Site {
    pub fn of(id: &str) -> Option<Self> {
        Some(match id {
            "youtube" => Self::YouTube,
            "facebook" => Self::Facebook,
            "tiktok" => Self::TikTok,
            "claude" => Self::Claude,
            _ => return None,
        })
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::YouTube => "YouTube",
            Self::Facebook => "Facebook",
            Self::TikTok => "TikTok",
            Self::Claude => "Claude",
        }
    }

    pub const fn host(self) -> &'static str {
        match self {
            Self::YouTube => "www.youtube.com",
            Self::Facebook => "www.facebook.com",
            Self::TikTok => "www.tiktok.com",
            Self::Claude => "claude.ai",
        }
    }
}

/// Mã này là app Claude cho máy tính: gói MSIX, bản cài cũ, hoặc đường dẫn exe. Không tính Claude Code trong terminal.
pub fn is_claude_app(id: &str) -> bool {
    let id = id.to_lowercase();
    (id.starts_with("claude_") && id.contains('!')) || id.contains("anthropicclaude")
        || (id.ends_with(r"\claude.exe") && !id.contains(r"\.local\") && !id.contains(r"\npm\"))
}

impl App {
    /// Thanh có nút Claude riêng, nên app Claude không đứng trong hàng app chung nữa.
    pub(crate) fn has_claude_button(&self) -> bool {
        self.config.bar.left.iter().chain(&self.config.bar.right).any(|id| id == "claude")
    }

    pub fn claude_waiting(&self) -> bool {
        self.apps.iter().filter(|a| is_claude_app(&a.id)).any(|a| a.windows.iter().any(|w| w.attention))
    }

    /// Cửa sổ Claude đang dùng thì thu xuống, không thì đưa cửa sổ dùng gần nhất lên, chưa mở thì mở app.
    pub(crate) fn click_claude(&mut self, fx: &mut Vec<Effect>) {
        let windows = self.apps.iter().filter(|a| is_claude_app(&a.id)).flat_map(|a| &a.windows);
        if let Some(w) = windows.max_by_key(|w| (w.active, w.used)).cloned() {
            return self.toggle_window(&w, fx);
        }
        let known = self.apps.iter().map(|a| &a.id)
            .chain(self.config.apps.pinned.iter().flatten())
            .chain(self.start.apps.iter().map(|a| &a.id));
        fx.push(match known.into_iter().find(|id| is_claude_app(id)) {
            Some(id) => Effect::Launch(id.clone()),
            None => Effect::Site(Site::Claude),
        });
    }
}

/// YouTube là plugin nên đã có thẻ riêng của nó.
pub fn face(id: &str) -> Option<Face> {
    let site = Site::of(id).filter(|s| *s != Site::YouTube)?;
    let open = Button::new(crate::t!("Mở cửa sổ", "Open window"), Action::Site(site)).main();
    Some(Face { chip: Vec::new(), card: vec![Block::Buttons(vec![open])] })
}

#[cfg(test)]
mod tests {
    use super::{App, Effect, Site, is_claude_app};
    use crate::data::{AppEntry, AppWindow};
    use crate::msg::{Event, Msg};
    use crate::widget::find;

    #[test]
    fn claude_button_opens_and_folds_the_app_and_takes_it_off_the_app_row() {
        const ID: &str = "Claude_abc123!Claude";
        assert!(is_claude_app(ID) && is_claude_app("com.squirrel.AnthropicClaude.claude"));
        assert!(!is_claude_app(r"c:\users\a\.local\bin\claude.exe") && !is_claude_app("Microsoft.WindowsTerminal_8wekyb3d8bbwe!App"));

        let window = |id, active, used| AppWindow {
            id, title: "Claude".into(), monitor: 0, minimized: false, active, attention: false, used,
        };
        let entry = |id: &str, windows| AppEntry { id: id.into(), name: id.into(), icon: None, windows };
        let mut app = App::new(Default::default(), Default::default());
        let click = |app: &mut App, at| app.on(at, Msg::Do(0, super::Action::Site(Site::Claude)));
        let row = |app: &App| app.bar_items().iter().map(|i| i.slot_key()).collect::<Vec<_>>();

        // Máy không có app thì mở trang web, có trong hàng ghim thì mở app.
        assert!(click(&mut app, 1).contains(&Effect::Site(Site::Claude)));
        app.config.apps.pinned = Some(vec![ID.into()]);
        app.on(2, Msg::Event(Event::Apps(vec![entry("edge", vec![]), entry(ID, vec![])])));
        assert!(click(&mut app, 3).contains(&Effect::Launch(ID.into())));

        // Hai cửa sổ: thu cửa sổ đang dùng, không thì đưa cửa sổ dùng gần nhất lên.
        app.on(4, Msg::Event(Event::Apps(vec![entry("edge", vec![]), entry(ID, vec![window(7, false, 1), window(8, true, 9)])])));
        assert!(click(&mut app, 5).contains(&Effect::Minimize(8)));
        app.on(6, Msg::Event(Event::Apps(vec![entry("edge", vec![]), entry(ID, vec![window(7, false, 1), window(8, false, 9)])])));
        assert!(click(&mut app, 9_000).contains(&Effect::Activate(8)));

        // Chỉ rời hàng chung khi thanh có nút riêng.
        assert_eq!(row(&app), [ID, "edge"]);
        app.config.bar.right.insert(0, "claude".into());
        assert_eq!(row(&app), ["edge"]);
    }

    #[test]
    fn every_site_has_a_tile_that_opens_its_window() {
        let mut app = App::new(Default::default(), Default::default());
        for id in ["facebook", "tiktok"] {
            let site = Site::of(id).unwrap();
            assert_eq!(find(id).unwrap().name, site.name());
            assert!(app.face(id).is_some());
            assert!(app.on(1, Msg::Do(0, super::Action::Site(site))).contains(&Effect::Site(site)));
        }
        assert!(app.face("site").is_none() && Site::of("mail").is_none());
    }
}
