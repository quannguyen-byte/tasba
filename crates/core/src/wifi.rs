//! Trang Wi-Fi: nối mạng bằng mật khẩu, xem mật khẩu và chi tiết của mạng đang nối.

use crate::app::App;
use crate::data::{Secret, Wifi, WifiNet};
use crate::msg::{ControlPage, Effect, Set, Sys};
use crate::pill::FEEDBACK_MS;

/// Bấm hoặc gõ trên trang Wi-Fi.
#[derive(Clone, Debug, PartialEq)]
pub enum Do {
    /// Bấm vào một mạng trong danh sách.
    Pick(String),
    Typed(Secret),
    Join,
    /// Hiện hoặc che chữ đang gõ.
    Reveal,
    /// Mở hoặc gấp phần chi tiết.
    More,
    /// Hiện hoặc che mật khẩu của mạng đang nối.
    ShowKey,
    CopyKey,
    /// Tên của thứ được chép, và nội dung.
    Copy(&'static str, String),
}

/// Kết quả một lần nối.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tried {
    Joined,
    WrongKey,
    Restricted,
    Failed,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub joining: Option<Joining>,
    pub key: KeyView,
    pub more: bool,
}

/// Mạng đang nối hoặc đang chờ mật khẩu. Dòng của nó nở ra trong danh sách.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Joining {
    pub name: String,
    /// Có ô mật khẩu. Mạng mở hoặc mạng Windows đã lưu thì không.
    pub ask: bool,
    pub key: Secret,
    pub shown: bool,
    pub busy: bool,
    pub error: Option<&'static str>,
}

/// Mật khẩu của mạng đang nối. Chỉ đọc khi người dùng bấm, rời trang là quên.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum KeyView {
    #[default]
    Hidden,
    /// Đang hỏi Windows. `true` là để chép, không hiện ra.
    Reading(bool),
    Shown(Secret),
    /// Windows không cho đọc.
    Denied,
}

/// Tên băng tần và số kênh từ tần số giữa, tính bằng MHz.
pub fn band(mhz: u32) -> Option<(&'static str, u32)> {
    match mhz {
        2_484 => Some(("2,4 GHz", 14)),
        2_412..=2_472 => Some(("2,4 GHz", (mhz - 2_407) / 5)),
        5_150..=5_895 => Some(("5 GHz", (mhz - 5_000) / 5)),
        5_935 => Some(("6 GHz", 2)),
        5_955..=7_115 => Some(("6 GHz", (mhz - 5_950) / 5)),
        _ => None,
    }
}

/// Mật khẩu WPA có 8 tới 63 ký tự không dấu, hoặc là khoá 64 chữ số hệ 16.
fn fault(key: &str) -> Option<&'static str> {
    let n = key.chars().count();
    if !key.chars().all(|c| (' '..='~').contains(&c)) {
        return Some(crate::t!("Mật khẩu Wi-Fi không có chữ có dấu, xem lại bộ gõ", "Check your input method for accented letters"));
    }
    match n {
        0..8 => Some(crate::t!("Mật khẩu có ít nhất 8 ký tự", "Use at least 8 characters")),
        8..=63 => None,
        64 if key.chars().all(|c| c.is_ascii_hexdigit()) => None,
        _ => Some(crate::t!("Mật khẩu dài nhất 63 ký tự", "Use up to 63 characters")),
    }
}

impl App {
    pub(crate) fn wifi_do(&mut self, what: Do, fx: &mut Vec<Effect>) {
        let ui = &mut self.control.wifi_ui;
        match what {
            Do::Pick(name) => self.pick(name, fx),
            Do::Typed(key) => {
                if let Some(j) = &mut ui.joining {
                    (j.key, j.error) = (key, None);
                }
            }
            Do::Join => {
                let Some(j) = ui.joining.as_mut().filter(|j| j.ask && !j.busy) else { return };
                j.error = fault(&j.key.0);
                if j.error.is_none() {
                    j.busy = true;
                    fx.push(Effect::Set(Set::WifiJoin(j.name.clone(), Some(j.key.clone()))));
                }
            }
            Do::Reveal => {
                if let Some(j) = &mut ui.joining {
                    j.shown = !j.shown;
                }
            }
            Do::More => ui.more = !ui.more,
            Do::ShowKey => match ui.key {
                KeyView::Hidden | KeyView::Denied => {
                    ui.key = KeyView::Reading(false);
                    fx.push(Effect::WifiKey);
                }
                KeyView::Shown(_) => ui.key = KeyView::Hidden,
                KeyView::Reading(_) => {}
            },
            Do::CopyKey => match &ui.key {
                KeyView::Shown(key) => fx.push(Effect::CopyText(key.0.clone())),
                KeyView::Hidden | KeyView::Denied => {
                    ui.key = KeyView::Reading(true);
                    fx.push(Effect::WifiKey);
                }
                KeyView::Reading(_) => {}
            },
            Do::Copy(what, text) => {
                fx.push(Effect::Copy(text));
                self.state.pill.show_said(self.now, crate::tf!("Đã chép {what}", "Copied {what}"), FEEDBACK_MS);
            }
        }
    }

    fn pick(&mut self, name: String, fx: &mut Vec<Effect>) {
        let now = self.control.wifi_ui.joining.as_ref();
        if now.is_some_and(|j| j.busy) {
            return;
        }
        if now.is_some_and(|j| j.ask && j.name == name) {
            self.control.wifi_ui.joining = None;
            return;
        }
        let Some(net) = self.control.wifi.iter().flat_map(|w| &w.others).find(|n| n.name == name) else { return };
        let ready = net.known || !net.locked;
        if !ready && net.account {
            return self.control_do(0, crate::msg::Action::Sys(Sys::SettingsWifi), fx);
        }
        if ready {
            fx.push(Effect::Set(Set::WifiJoin(name.clone(), None)));
        }
        self.control.wifi_ui.joining = Some(Joining { name, ask: !ready, busy: ready, ..Joining::default() });
    }

    pub(crate) fn wifi_event(&mut self, mut wifi: Option<Wifi>) {
        let c = &mut self.control;
        let name = |w: &Option<Wifi>| w.as_ref().and_then(|w| w.name.clone());
        let changed = wifi.as_ref().and_then(|w| w.adapter) != c.wifi.as_ref().and_then(|w| w.adapter);
        if changed || name(&wifi) != name(&c.wifi) || wifi.as_ref().and_then(|w| w.about.as_ref()).is_none_or(|a| !a.saved) {
            c.wifi_ui.key = KeyView::Hidden;
        }
        if (changed || wifi.as_ref().is_none_or(|w| w.issue.is_some())) && c.wifi_ui.joining.as_ref().is_none_or(|j| !j.busy) {
            c.wifi_ui.joining = None;
        }
        // Lượt quét sóng thỉnh thoảng sót một mạng. Đang gõ mật khẩu cho nó thì giữ dòng lại.
        if let (Some(j), Some(new)) = (&c.wifi_ui.joining, &mut wifi)
            && new.issue.is_none()
            && new.name.as_ref() != Some(&j.name)
            && !new.others.iter().any(|n| n.name == j.name)
            && let Some(old) = c.wifi.iter().flat_map(|w| &w.others).find(|n| n.name == j.name)
        {
            new.others.push(WifiNet { bars: 1, ..old.clone() });
        }
        c.wifi = wifi;
    }

    pub(crate) fn wifi_tried(&mut self, name: &str, how: Tried) {
        let seen = self.control_page() == Some(ControlPage::Wifi);
        let ui = &mut self.control.wifi_ui;
        let Some(j) = ui.joining.as_mut().filter(|j| j.busy && j.name == name) else { return };
        j.busy = false;
        match how {
            Tried::Joined => {}
            Tried::WrongKey => (j.ask, j.error) = (true, Some(crate::t!("Sai mật khẩu, gõ lại", "Wrong password, try again"))),
            Tried::Restricted => j.error = Some(crate::t!("Windows không cho sửa hồ sơ mạng", "Windows blocked profile changes")),
            Tried::Failed => j.error = Some(crate::t!("Chưa nối được. Xem lại mật khẩu hoặc sóng", "Could not connect. Check password or signal")),
        }
        if how == Tried::Joined || !seen {
            ui.joining = None;
        }
        if !seen {
            let said = if how == Tried::Joined { crate::tf!("Đã nối {name}", "Connected to {name}") } else { crate::tf!("Chưa nối được {name}", "Could not connect to {name}") };
            self.state.pill.show_said(self.now, said, FEEDBACK_MS);
        }
    }

    pub(crate) fn wifi_key(&mut self, key: Option<Secret>, fx: &mut Vec<Effect>) {
        let ui = &mut self.control.wifi_ui;
        let KeyView::Reading(copy) = ui.key else { return };
        ui.key = match key {
            Some(key) if copy => {
                fx.push(Effect::CopyText(key.0));
                KeyView::Hidden
            }
            Some(key) => KeyView::Shown(key),
            None => KeyView::Denied,
        };
    }

    /// Rời trang thì quên mọi mật khẩu. Mạng đang nối dở vẫn nối tiếp.
    pub(crate) fn wifi_left(&mut self) {
        let ui = &mut self.control.wifi_ui;
        ui.key = KeyView::Hidden;
        match &mut ui.joining {
            Some(j) if j.busy => j.key = Secret::default(),
            slot => *slot = None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::{Bitmap, Pic};
    use crate::msg::{Action, Card, Event, Msg, Place};
    use crate::{app::Pill, sample};

    fn app() -> App {
        let pic = |_: &str| Pic(std::sync::Arc::new(Bitmap { w: 1, h: 1, px: vec![0; 4] }));
        let mut app = sample::control(&pic, ControlPage::Wifi);
        let net = |name: &str, locked, known, account| WifiNet { name: name.into(), bars: 3, locked, known, account };
        app.control.wifi.as_mut().unwrap().others = vec![
            net("Mới", true, false, false),
            net("Đã lưu", true, true, false),
            net("Mở", false, false, false),
            net("Công ty", true, false, true),
        ];
        app
    }

    /// Bỏ những việc lõi tự nhờ lúc mới chạy.
    fn act(app: &mut App, what: Do) -> Vec<Effect> {
        let mut fx = app.on(1, Msg::Do(0, Action::Wifi(what)));
        fx.retain(|e| matches!(e, Effect::Set(_) | Effect::WifiKey | Effect::CopyText(_) | Effect::Sys(_)));
        fx
    }

    fn typed(app: &mut App, s: &str) {
        act(app, Do::Typed(Secret(s.into())));
    }

    fn joining(app: &App) -> &Joining {
        app.control.wifi_ui.joining.as_ref().unwrap()
    }


    #[test]
    fn wifi_regression_revoke() {
        let mut app = app();
        app.control.wifi_ui.key = KeyView::Shown(Secret::default());
        let mut wifi = app.control.wifi.clone().unwrap();
        wifi.about = None;
        app.wifi_event(Some(wifi));
        assert!(matches!(app.control.wifi_ui.key, KeyView::Hidden));
    }

    #[test]
    fn wifi_regression_channel() {
        assert_eq!(band(5935), Some(("6 GHz", 2)));
    }
    #[test]
    fn a_new_locked_network_asks_for_its_password() {
        let mut app = app();
        assert!(act(&mut app, Do::Pick("Mới".into())).is_empty());
        assert!(joining(&app).ask && !joining(&app).busy);
        typed(&mut app, "ngan");
        assert!(act(&mut app, Do::Join).is_empty());
        assert_eq!(joining(&app).error, Some("Mật khẩu có ít nhất 8 ký tự"));
        typed(&mut app, "matkhau123");
        assert_eq!(joining(&app).error, None);
        let fx = act(&mut app, Do::Join);
        assert_eq!(fx, [Effect::Set(Set::WifiJoin("Mới".into(), Some(Secret("matkhau123".into()))))]);
        assert!(act(&mut app, Do::Join).is_empty(), "đang nối thì không nối chồng");
        app.on(2, Msg::Event(Event::WifiTried("Mới".into(), Tried::WrongKey)));
        assert_eq!((joining(&app).busy, joining(&app).error), (false, Some("Sai mật khẩu, gõ lại")));
        assert_eq!(joining(&app).key.0, "matkhau123", "giữ chữ đã gõ để sửa");
        act(&mut app, Do::Join);
        app.on(3, Msg::Event(Event::WifiTried("Mới".into(), Tried::Joined)));
        assert_eq!(app.control.wifi_ui.joining, None);
    }

    #[test]
    fn saved_open_and_account_networks_do_not_ask() {
        for name in ["Đã lưu", "Mở"] {
            let mut app = app();
            assert_eq!(act(&mut app, Do::Pick(name.into())), [Effect::Set(Set::WifiJoin(name.into(), None))]);
            assert!(joining(&app).busy && !joining(&app).ask);
        }
        let mut app = app();
        assert!(act(&mut app, Do::Pick("Công ty".into())).contains(&Effect::Sys(Sys::SettingsWifi)));
    }

    #[test]
    fn a_changed_password_is_asked_again() {
        let mut app = app();
        act(&mut app, Do::Pick("Đã lưu".into()));
        app.on(2, Msg::Event(Event::WifiTried("Đã lưu".into(), Tried::WrongKey)));
        assert!(joining(&app).ask && !joining(&app).busy);
        // Bấm lại vào dòng thì gấp vào.
        act(&mut app, Do::Pick("Đã lưu".into()));
        assert_eq!(app.control.wifi_ui.joining, None);
    }

    #[test]
    fn the_row_stays_while_typing_even_if_a_scan_misses_it() {
        let mut app = app();
        act(&mut app, Do::Pick("Mới".into()));
        app.on(2, Msg::Event(Event::Wifi(Some(Wifi::default()))));
        app.on(3, Msg::Event(Event::Wifi(Some(Wifi::default()))));
        assert!(app.control.wifi.as_ref().unwrap().others.iter().any(|n| n.name == "Mới"));
        act(&mut app, Do::Pick("Mới".into()));
        app.on(4, Msg::Event(Event::Wifi(Some(Wifi::default()))));
        assert!(app.control.wifi.as_ref().unwrap().others.is_empty());
    }

    #[test]
    fn leaving_the_page_forgets_passwords_but_not_the_join() {
        let mut app = app();
        act(&mut app, Do::ShowKey);
        app.on(2, Msg::Event(Event::WifiKey(Some(Secret("bimat-123".into())))));
        assert!(matches!(app.control.wifi_ui.key, KeyView::Shown(_)));
        act(&mut app, Do::Pick("Mới".into()));
        typed(&mut app, "matkhau123");
        act(&mut app, Do::Join);
        app.on(3, Msg::Do(0, Action::Dismiss));
        assert_eq!(app.control.wifi_ui.key, KeyView::Hidden);
        assert_eq!(joining(&app).key, Secret::default());
        app.on(4, Msg::Event(Event::WifiTried("Mới".into(), Tried::Joined)));
        assert_eq!(app.pill, Pill::Said("Đã nối Mới".into()));
        // Đang gõ dở mà rời trang thì bỏ luôn.
        app.on(5, Msg::Do(0, Action::Open(Place::Card(Card::Control(ControlPage::Wifi)))));
        act(&mut app, Do::Pick("Mới".into()));
        app.on(6, Msg::Do(0, Action::Dismiss));
        assert_eq!(app.control.wifi_ui.joining, None);
    }

    #[test]
    fn the_saved_password_is_read_only_when_asked() {
        let mut app = app();
        assert_eq!(act(&mut app, Do::CopyKey), [Effect::WifiKey]);
        let fx = app.on(2, Msg::Event(Event::WifiKey(Some(Secret("bimat-123".into())))));
        assert!(fx.contains(&Effect::CopyText("bimat-123".into())));
        assert_eq!(app.control.wifi_ui.key, KeyView::Hidden, "chép thì không hiện ra màn hình");
        act(&mut app, Do::ShowKey);
        app.on(3, Msg::Event(Event::WifiKey(None)));
        assert_eq!(app.control.wifi_ui.key, KeyView::Denied);
        // Đổi sang mạng khác thì mật khẩu cũ không còn đúng.
        act(&mut app, Do::ShowKey);
        app.on(4, Msg::Event(Event::WifiKey(Some(Secret("bimat-123".into())))));
        app.on(5, Msg::Event(Event::Wifi(Some(Wifi { name: Some("Khác".into()), ..Wifi::default() }))));
        assert_eq!(app.control.wifi_ui.key, KeyView::Hidden);
    }

    #[test]
    fn passwords_are_checked_before_windows_sees_them() {
        assert_eq!(fault("12345678"), None);
        assert_eq!(fault(&"a1".repeat(32)), None);
        assert_eq!(fault(&"zz".repeat(32)), Some("Mật khẩu dài nhất 63 ký tự"));
        assert_eq!(fault("mậtkhẩu123"), Some("Mật khẩu Wi-Fi không có chữ có dấu, xem lại bộ gõ"));
        assert_eq!(format!("{:?}", Do::Typed(Secret("lo".into()))), "Typed(Secret(…))");
    }

    #[test]
    fn channels_from_frequency() {
        assert_eq!([2_412, 2_472, 2_484].map(band), [("2,4 GHz", 1), ("2,4 GHz", 13), ("2,4 GHz", 14)].map(Some));
        assert_eq!([5_180, 5_825, 5_955].map(band), [("5 GHz", 36), ("5 GHz", 165), ("6 GHz", 1)].map(Some));
        assert_eq!(band(900), None);
    }
}
