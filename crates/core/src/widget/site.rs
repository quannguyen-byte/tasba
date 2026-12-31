//! Nút mở một trang web trong cửa sổ riêng ngay từ thanh: bấm để mở, bấm nữa để ẩn.

use super::{Block, Button, Face};
use crate::msg::Action;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Site {
    YouTube,
    Facebook,
    TikTok,
}

impl Site {
    pub fn of(id: &str) -> Option<Self> {
        Some(match id {
            "youtube" => Self::YouTube,
            "facebook" => Self::Facebook,
            "tiktok" => Self::TikTok,
            _ => return None,
        })
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::YouTube => "YouTube",
            Self::Facebook => "Facebook",
            Self::TikTok => "TikTok",
        }
    }

    pub const fn host(self) -> &'static str {
        match self {
            Self::YouTube => "www.youtube.com",
            Self::Facebook => "www.facebook.com",
            Self::TikTok => "www.tiktok.com",
        }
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
    use crate::app::App;
    use crate::msg::{Effect, Msg};
    use crate::widget::{find, site::Site};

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
