//! Control Center: những gì đọc được từ Windows. Phần nào là `None` thì máy không có, giao diện ẩn phần đó.

use crate::app::{App, Open, is_finished};
use crate::data::{BtDevice, Displays, MonitorId, Ms, Power, PowerPlan, Radios, Sound, Unix, Volume, Vpn, Wifi};
use crate::msg::{Action, Card, ControlPage, Effect, Event, Place, Set, Sys};

/// Màn hình rời trả lời chậm, gửi dày hơn thì lệnh dồn lại và thanh bị trễ.
const BRIGHTNESS_GAP_MS: Ms = 100;
/// Sau lần kéo cuối, số cũ báo về trong khoảng này không được kéo thanh ngược lại.
const HOLD_MS: Ms = 1_000;
const CONFIRM_MS: Ms = 3_000;
const MIN_CONFIRM_MS: Ms = 400;
/// Đổi tần số quét mà không bấm "Giữ" trong khoảng này thì trả lại như cũ, giống Cài đặt của Windows.
const RATE_MS: Ms = 15_000;

/// Giữ máy thức.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Awake {
    #[default]
    Off,
    /// Tới khi không còn agent nào chạy hay chờ duyệt.
    Agents,
    /// Tới mốc này, giây Unix.
    Until(Unix),
    Always,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Control {
    pub radios: Radios,
    pub wifi: Option<Wifi>,
    pub wifi_ui: crate::wifi::State,
    pub bt: crate::bluetooth::State,
    /// Thiết bị đã ghép đôi.
    pub devices: Vec<BtDevice>,
    pub sound: Option<Sound>,
    pub displays: Option<Displays>,
    pub power: Power,
    pub plans: Vec<PowerPlan>,
    /// `None` là chưa đọc.
    pub vpn: Option<Vpn>,
    pub awake: Awake,
    /// Tắt máy hoặc khởi động lại đã bấm một lần, chờ bấm lần hai.
    pub confirm: Option<Sys>,
    /// Mỗi màn hình tối đa một mục.
    pub rate_checks: Vec<RateCheck>,
    pub(crate) private: Private,
}

/// Tần số quét vừa đổi, chờ người dùng xác nhận là vẫn thấy hình.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RateCheck {
    pub monitor: MonitorId,
    pub until: Ms,
    pub old: u32,
}

/// Phần giao diện không cần biết.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Private {
    confirm_until: Option<Ms>,
    awake_sent: bool,
    held: Vec<Held>,
    /// Lần gửi độ sáng gần nhất của từng màn, và giá trị đang chờ gửi.
    brightness: Vec<(MonitorId, Ms, Option<u8>)>,
}

/// Thanh người dùng vừa kéo. Số Windows báo về trong lúc này được cất lại, hết hạn mới dùng.
#[derive(Clone, Debug, PartialEq)]
struct Held {
    what: Slider,
    until: Ms,
    late: Option<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slider {
    Volume,
    Mic,
    App(u64),
    Brightness(MonitorId),
}

fn page(open: Option<&Open>) -> Option<ControlPage> {
    match open {
        Some(Open { place: Place::Card(Card::Control(page)), .. }) => Some(*page),
        _ => None,
    }
}

impl App {
    pub(crate) fn control_do(&mut self, mon: MonitorId, action: Action, fx: &mut Vec<Effect>) {
        match action {
            Action::Set(set) => self.control_set(set, fx),
            Action::Awake(Awake::Agents) if self.agents.is_none() => {}
            Action::Awake(awake) => {
                self.control.awake = awake;
                self.awake_check(fx);
            }
            Action::Sys(what) => self.system(mon, what, fx),
            _ => {}
        }
    }

    /// Đổi ngay trong trạng thái để nút và thanh không trễ, rồi mới nhờ Windows. Windows báo lại thì theo Windows.
    fn control_set(&mut self, set: Set, fx: &mut Vec<Effect>) {
        let c = &mut self.control;
        match &set {
            Set::Wifi(on) => c.radios.wifi = c.radios.wifi.and(Some(*on)),
            Set::Bluetooth(on) => {
                c.radios.bluetooth = c.radios.bluetooth.and(Some(*on));
                if !on { c.bt.leave(fx); }
            }
            Set::Airplane(true) => {
                c.radios.wifi = c.radios.wifi.and(Some(false));
                c.radios.bluetooth = c.radios.bluetooth.and(Some(false));
            }
            Set::Airplane(false) | Set::WifiJoin(..) | Set::WifiLeave | Set::BtConnect(..) | Set::Pairing(_) => {}
            Set::Brightness(monitor, v) => {
                let (monitor, v) = (*monitor, (*v).min(100));
                self.put(Slider::Brightness(monitor), v);
                self.hold(Slider::Brightness(monitor));
                return self.send_brightness(monitor, v, fx);
            }
            Set::Layout(layout) => {
                if let Some(d) = &mut c.displays {
                    d.layout = Some(*layout);
                }
            }
            Set::Rate(monitor, hz) => {
                let (monitor, hz) = (*monitor, *hz);
                let Some(d) = c.displays.iter_mut().flat_map(|d| &mut d.list).find(|d| d.monitor == monitor) else { return };
                if d.hz == hz {
                    return;
                }
                // Đổi tiếp khi chưa xác nhận thì vẫn trả về tần số của lúc đầu.
                let old = c.rate_checks.iter().find(|r| r.monitor == monitor).map_or(d.hz, |r| r.old);
                d.hz = hz;
                c.rate_checks.retain(|r| r.monitor != monitor);
                if hz != old {
                    c.rate_checks.push(RateCheck { monitor, old, until: self.now + RATE_MS });
                }
            }
            Set::KeepRate(monitor) => c.rate_checks.retain(|r| r.monitor != *monitor),
            Set::Dark(on) => {
                if let Some(d) = &mut c.displays {
                    d.dark = *on;
                }
            }
            Set::Volume(v) => {
                let v = (*v).min(100);
                // Kéo về 0 thì không có gì để nghe, giữ nguyên trạng thái tắt tiếng.
                let unmute = self.volume.muted && v > 0;
                self.volume = Volume { level: v, muted: self.volume.muted && !unmute };
                self.hold(Slider::Volume);
                fx.push(Effect::SetVolume(v));
                // Kéo thanh là muốn nghe, kể cả khi kéo tới mức thấp hơn lúc tắt tiếng.
                if unmute {
                    fx.push(Effect::Set(Set::Mute(false)));
                }
                return;
            }
            Set::Mute(on) => self.volume.muted = *on,
            Set::Output(id) => {
                let list = c.sound.iter_mut().flat_map(|s| &mut s.outputs);
                list.for_each(|o| o.active = o.id == *id);
            }
            Set::AppVolume(id, v) => {
                let (what, v) = (Slider::App(*id), *v);
                self.put(what, v);
                self.hold(what);
            }
            Set::MicVolume(v) => {
                let v = *v;
                self.put(Slider::Mic, v);
                self.hold(Slider::Mic);
            }
            Set::MicMute(on) => {
                if let Some(mic) = c.sound.as_mut().and_then(|s| s.mic.as_mut()) {
                    mic.muted = *on;
                }
            }
            Set::Mode(mode) => c.power.mode = Some(*mode),
            Set::PowerPlan(id) => {
                for p in &mut c.plans {
                    p.active = p.id == *id;
                }
            }
            Set::Quiet(_) if c.power.quiet.is_none() => return self.system(0, Sys::SettingsQuiet, fx),
            Set::Night(_) if c.power.night.is_none() => return self.system(0, Sys::SettingsNight, fx),
            Set::Quiet(on) => c.power.quiet = Some(*on),
            Set::Night(on) => c.power.night = Some(*on),
            Set::Vpn(_) => {
                if c.vpn != Some(Vpn::Missing) {
                    c.vpn = Some(Vpn::Busy);
                }
            }
        }
        fx.push(Effect::Set(set));
    }

    pub(crate) fn control_page(&self) -> Option<ControlPage> {
        page(self.open.as_ref())
    }

    /// Khởi động lại và tắt máy phải bấm hai lần trong 3 giây.
    fn system(&mut self, mon: MonitorId, what: Sys, fx: &mut Vec<Effect>) {
        if matches!(what, Sys::Restart | Sys::ShutDown) {
            let in_start = matches!(self.open, Some(Open { place: Place::Start, .. }));
            let slot = if in_start { &mut self.start.confirm } else { &mut self.control.confirm };
            let until = self.control.private.confirm_until.unwrap_or_default();
            if slot.replace(what) != Some(what) || self.now >= until {
                self.control.private.confirm_until = Some(self.now + CONFIRM_MS);
                return;
            }
            if until - self.now > CONFIRM_MS - MIN_CONFIRM_MS {
                return;
            }
        }
        self.drop_confirm();
        self.set_open(None, fx);
        if what == Sys::TaskManager {
            self.taskmgr_open(mon, None, fx);
        } else if what == Sys::Screenshot && self.config.screenshot.tool == crate::config::SnapTool::Pilune {
            fx.push(Effect::Snap(crate::snap::Ask::Start));
        } else {
            fx.push(Effect::Sys(what));
        }
    }

    pub(crate) fn drop_confirm(&mut self) {
        (self.start.confirm, self.control.confirm, self.control.private.confirm_until) = (None, None, None);
    }

    /// Còn agent đang chạy hoặc chờ duyệt.
    pub fn agents_busy(&self) -> bool {
        self.agents.iter().flatten().any(|a| !is_finished(a.state))
    }

    /// Thôi giữ máy thức khi hết lý do. Chỉ báo Windows khi trạng thái thật sự đổi.
    pub(crate) fn awake_check(&mut self, fx: &mut Vec<Effect>) {
        let over = match self.control.awake {
            Awake::Agents => !self.agents_busy(),
            Awake::Until(at) => self.unix() >= at,
            Awake::Off | Awake::Always => false,
        };
        if over {
            self.control.awake = Awake::Off;
        }
        let on = self.control.awake != Awake::Off;
        if std::mem::replace(&mut self.control.private.awake_sent, on) != on {
            fx.push(Effect::KeepAwake(on));
        }
    }

    // ---- Thanh kéo ----

    fn put(&mut self, what: Slider, v: u8) {
        let c = &mut self.control;
        match what {
            Slider::Volume => self.volume.level = v,
            Slider::Mic => {
                if let Some(mic) = c.sound.as_mut().and_then(|s| s.mic.as_mut()) {
                    mic.level = v;
                }
            }
            Slider::App(id) => {
                let list = c.sound.iter_mut().flat_map(|s| &mut s.apps);
                list.filter(|a| a.id == id).for_each(|a| (a.level, a.muted) = (v, a.muted && v == 0));
            }
            Slider::Brightness(monitor) => {
                let list = c.displays.iter_mut().flat_map(|d| &mut d.list);
                list.filter(|d| d.monitor == monitor).for_each(|d| d.brightness = d.brightness.and(Some(v)));
            }
        }
    }

    fn hold(&mut self, what: Slider) {
        let held = &mut self.control.private.held;
        held.retain(|h| h.what != what);
        held.push(Held { what, until: self.now + HOLD_MS, late: None });
    }

    /// Số Windows vừa báo cho một thanh. Đang kéo thanh đó thì cất lại và trả số đang hiện.
    fn settle(held: &mut [Held], what: Slider, told: u8, shown: Option<u8>) -> u8 {
        match held.iter_mut().find(|h| h.what == what) {
            Some(h) => {
                h.late = Some(told);
                shown.unwrap_or(told)
            }
            None => told,
        }
    }

    /// Âm lượng chung do `status` báo. Trả số nên hiện.
    pub(crate) fn told_volume(&mut self, told: Volume) -> Volume {
        let shown = self.volume.level;
        let level = Self::settle(&mut self.control.private.held, Slider::Volume, told.level, Some(shown));
        Volume { level, muted: told.muted }
    }

    fn send_brightness(&mut self, monitor: MonitorId, v: u8, fx: &mut Vec<Effect>) {
        let now = self.now;
        let list = &mut self.control.private.brightness;
        match list.iter_mut().find(|b| b.0 == monitor) {
            Some(b) if now < b.1 + BRIGHTNESS_GAP_MS => return b.2 = Some(v),
            Some(b) => *b = (monitor, now, None),
            None => list.push((monitor, now, None)),
        }
        fx.push(Effect::Set(Set::Brightness(monitor, v)));
    }

    // ---- Tin từ Windows ----

    pub(crate) fn control_event(&mut self, ev: Event, fx: &mut Vec<Effect>) {
        let c = &mut self.control;
        let held = &mut c.private.held;
        match ev {
            Event::Radios(radios) => {
                c.radios = radios;
                if radios.bluetooth != Some(true) { c.bt.leave(fx); }
            }
            Event::Bluetooth(devices) => c.devices = devices,
            Event::Power(power) => c.power = power,
            Event::PowerPlans(plans) => c.plans = plans,
            Event::Vpn(vpn) => c.vpn = Some(vpn),
            Event::Sound(mut sound) => {
                if let Some(new) = &mut sound {
                    let old = c.sound.as_ref();
                    for a in &mut new.apps {
                        let shown = old.and_then(|s| s.apps.iter().find(|o| o.id == a.id)).map(|o| o.level);
                        a.level = Self::settle(held, Slider::App(a.id), a.level, shown);
                    }
                    if let Some(mic) = &mut new.mic {
                        let shown = old.and_then(|s| s.mic.as_ref()).map(|m| m.level);
                        mic.level = Self::settle(held, Slider::Mic, mic.level, shown);
                    }
                }
                c.sound = sound;
            }
            Event::Displays(mut displays) => {
                for d in displays.iter_mut().flat_map(|d| &mut d.list) {
                    let old = c.displays.iter().flat_map(|o| &o.list).find(|o| o.monitor == d.monitor);
                    let shown = old.and_then(|o| o.brightness);
                    d.brightness = d.brightness.map(|v| Self::settle(held, Slider::Brightness(d.monitor), v, shown));
                }
                c.displays = displays;
            }
            _ => {}
        }
    }

    /// `open` vừa đổi, `before` là nơi mở trước đó.
    pub(crate) fn control_moved(&mut self, before: Option<&Open>, fx: &mut Vec<Effect>) {
        let now = page(self.open.as_ref());
        if page(before) != now {
            if self.control.confirm.is_some() {
                self.drop_confirm();
            }
            if page(before) == Some(ControlPage::Bluetooth) { self.control.bt.leave(fx); }
            if page(before) == Some(ControlPage::Wifi) {
                self.wifi_left();
            }
            fx.push(Effect::WatchControl(now.filter(|_| !self.away)));
        }
    }

    /// Khoá máy thì thôi đọc trang đang mở, mở máy lại thì đọc tiếp.
    pub(crate) fn watch_control(&self, fx: &mut Vec<Effect>) {
        if let Some(page) = page(self.open.as_ref()) {
            fx.push(Effect::WatchControl((!self.away).then_some(page)));
        }
    }

    pub(crate) fn control_tick(&mut self, now: Ms, fx: &mut Vec<Effect>) {
        if self.control.private.confirm_until.is_some_and(|at| now >= at) {
            self.drop_confirm();
        }
        self.control.bt.tick(now, fx);
        self.awake_check(fx);
        for i in 0..self.control.private.brightness.len() {
            let (monitor, at, waiting) = self.control.private.brightness[i];
            if now >= at + BRIGHTNESS_GAP_MS
                && let Some(v) = waiting
            {
                self.send_brightness(monitor, v, fx);
                // Số Windows báo về từ trước lần gửi này đã cũ.
                self.hold(Slider::Brightness(monitor));
            }
        }
        for r in self.control.rate_checks.extract_if(.., |r| now >= r.until) {
            // Trả lại dù danh sách đang nói gì: màn đang đen thì danh sách có thể đã cũ hoặc không còn màn đó.
            if let Some(d) = self.control.displays.iter_mut().flat_map(|d| &mut d.list).find(|d| d.monitor == r.monitor) {
                d.hz = r.old;
            }
            fx.push(Effect::Set(Set::Rate(r.monitor, r.old)));
        }
        let (over, held) = std::mem::take(&mut self.control.private.held).into_iter().partition(|h| now >= h.until);
        self.control.private.held = held;
        for h in over {
            if let Some(v) = h.late {
                self.put(h.what, v);
            }
        }
    }

    /// Mốc sớm nhất mà `control_tick` có việc.
    pub(crate) fn control_wake(&self) -> Option<Ms> {
        let p = &self.control.private;
        let awake = match self.control.awake {
            Awake::Until(at) => Some(self.clock_at + (at - self.clock.unix).max(0) as Ms * 1_000),
            _ => None,
        };
        let brightness = p.brightness.iter().filter(|b| b.2.is_some()).map(|b| b.1 + BRIGHTNESS_GAP_MS);
        let held = p.held.iter().filter(|h| h.late.is_some()).map(|h| h.until);
        // Đếm lùi từng giây trên nút "Giữ", chỉ khi có người nhìn.
        let seen = page(self.open.as_ref()) == Some(ControlPage::Display) && !self.away;
        let step = |until: Ms| if seen { until - until.saturating_sub(self.now + 1) / 1_000 * 1_000 } else { until };
        let rate = self.control.rate_checks.iter().map(|r| step(r.until));
        [p.confirm_until, awake, self.control.bt.pending.as_ref().map(|p| p.until)].into_iter().flatten().chain(brightness).chain(held).chain(rate).min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::{Agent, AgentState, Bitmap, Clock, Pic, Tool};
    use crate::msg::Msg;
    use crate::sample;

    fn app() -> App {
        let pic = |_: &str| Pic(std::sync::Arc::new(Bitmap { w: 1, h: 1, px: vec![0; 4] }));
        let mut app = sample::control(&pic, ControlPage::Main);
        app.control.awake = Awake::Off;
        app.on(0, Msg::Event(Event::Clock(Clock { unix: 1_000_000, ..Clock::default() })));
        app
    }

    fn act(app: &mut App, at: Ms, action: Action) -> Vec<Effect> {
        app.on(at, Msg::Do(0, action))
    }

    fn set(app: &mut App, at: Ms, set: Set) -> Vec<Effect> {
        act(app, at, Action::Set(set))
    }

    fn brightness(app: &App) -> u8 {
        app.control.displays.as_ref().unwrap().list[0].brightness.unwrap()
    }

    fn sent(fx: &[Effect]) -> Vec<u8> {
        fx.iter().filter_map(|e| if let Effect::Set(Set::Brightness(0, v)) = e { Some(*v) } else { None }).collect()
    }

    #[test]
    fn a_new_rate_goes_back_unless_kept() {
        let mut app = app();
        app.on(0, Msg::Do(0, Action::Open(Place::Card(Card::Control(ControlPage::Display)))));
        let hz = |app: &App| app.control.displays.as_ref().unwrap().list[0].hz;
        let tick = |app: &mut App, at| app.on(at, Msg::Event(Event::Wake));
        let old = hz(&app);
        assert_eq!(set(&mut app, 0, Set::Rate(0, 60)), [Effect::Set(Set::Rate(0, 60)), Effect::Wake(Some(1_000))]);
        // Thử tiếp một mức khác thì vẫn trả về mức của lúc đầu.
        set(&mut app, 5_000, Set::Rate(0, 75));
        assert_eq!(hz(&app), 75);
        tick(&mut app, 19_999);
        assert_eq!(hz(&app), 75);
        assert!(tick(&mut app, 20_000).contains(&Effect::Set(Set::Rate(0, old))));
        assert_eq!((hz(&app), app.control.rate_checks.len()), (old, 0));
        // Bấm "Giữ" thì ghi vào Windows và không trả lại nữa.
        set(&mut app, 30_000, Set::Rate(0, 60));
        assert!(set(&mut app, 31_000, Set::KeepRate(0)).contains(&Effect::Set(Set::KeepRate(0))));
        tick(&mut app, 60_000);
        assert_eq!(hz(&app), 60);
        // Tự quay về mức cũ thì không cần hỏi.
        set(&mut app, 70_000, Set::Rate(0, old));
        set(&mut app, 71_000, Set::Rate(0, 60));
        assert!(app.control.rate_checks.is_empty());
    }

    #[test]
    fn rate_rollback_survives_another_display_being_connected_or_removed() {
        for count in [1, 3] {
            let mut app = app();
            let old = app.control.displays.as_ref().unwrap().list[0].hz;
            set(&mut app, 0, Set::Rate(0, 75));
            let mut monitors = app.monitors.clone();
            monitors.resize(count, monitors[0].clone());
            app.on(1_000, Msg::Event(Event::Monitors(monitors)));
            assert!(app.on(15_000, Msg::Event(Event::Wake)).contains(&Effect::Set(Set::Rate(0, old))));
        }
    }

    #[test]
    fn a_black_screen_always_comes_back() {
        // Đổi cả hai màn, rồi một bản đọc cũ hoặc danh sách trống chen vào: màn nào cũng phải được trả lại.
        for blank in [false, true] {
            let mut app = app();
            let before = app.control.displays.clone();
            let old = |i: usize| before.as_ref().unwrap().list[i].hz;
            app.on(0, Msg::Do(0, Action::Open(Place::Card(Card::Control(ControlPage::Display)))));
            set(&mut app, 0, Set::Rate(0, 75));
            set(&mut app, 1_000, Set::Rate(1, 50));
            app.on(1_500, Msg::Event(Event::Displays(if blank { None } else { before.clone() })));
            // Đóng thẻ thì chỉ thức đúng lúc phải trả lại.
            assert!(act(&mut app, 2_000, Action::Dismiss).contains(&Effect::Wake(Some(15_000))));
            assert!(app.on(15_000, Msg::Event(Event::Wake)).contains(&Effect::Set(Set::Rate(0, old(0)))));
            assert!(app.on(16_000, Msg::Event(Event::Wake)).contains(&Effect::Set(Set::Rate(1, old(1)))));
        }
        // Rút màn thì số thứ tự đổi, không được trả nhầm sang màn khác.
        let mut app = app();
        set(&mut app, 0, Set::Rate(1, 50));
        app.on(1_000, Msg::Event(Event::Monitors(app.monitors[..1].to_vec())));
        assert!(!app.on(16_000, Msg::Event(Event::Wake)).iter().any(|f| matches!(f, Effect::Set(_))));
    }

    #[test]
    fn dragging_a_muted_volume_unmutes() {
        let mut app = app();
        app.on(0, Msg::Event(Event::Volume(Volume { level: 80, muted: true })));
        let fx = set(&mut app, 10, Set::Volume(30));
        assert!(fx.contains(&Effect::SetVolume(30)) && fx.contains(&Effect::Set(Set::Mute(false))));
        assert!(!set(&mut app, 20, Set::Volume(40)).contains(&Effect::Set(Set::Mute(false))));
        app.on(2_000, Msg::Event(Event::Volume(Volume { level: 40, muted: true })));
        assert_eq!(set(&mut app, 2_010, Set::Volume(0)).iter().filter(|f| matches!(f, Effect::Set(_))).count(), 0);
        assert!(app.volume.muted);
    }

    #[test]
    fn brightness_is_sent_at_most_ten_times_a_second_and_the_last_value_wins() {
        let mut app = app();
        let mut all = vec![];
        for i in 0..=50u64 {
            all.extend(sent(&set(&mut app, 1_000 + i * 10, Set::Brightness(0, i as u8))));
            assert_eq!(brightness(&app), i as u8);
        }
        assert!(all.len() <= 6, "gửi {} lần trong nửa giây", all.len());
        let fx = app.on(1_600, Msg::Event(Event::Wake));
        assert_eq!(sent(&fx), [50]);
        assert!(sent(&app.on(1_800, Msg::Event(Event::Wake))).is_empty());
    }

    #[test]
    fn old_brightness_does_not_pull_the_slider_back() {
        let mut app = app();
        set(&mut app, 1_000, Set::Brightness(0, 30));
        let mut told = app.control.displays.clone();
        told.as_mut().unwrap().list[0].brightness = Some(72);
        app.on(1_200, Msg::Event(Event::Displays(told.clone())));
        assert_eq!(brightness(&app), 30);
        // Màn hình chỉ nhận tới 28: hết lúc giữ thì hiện số thật.
        told.as_mut().unwrap().list[0].brightness = Some(28);
        app.on(1_300, Msg::Event(Event::Displays(told.clone())));
        assert_eq!(brightness(&app), 30);
        app.on(2_000, Msg::Event(Event::Wake));
        assert_eq!(brightness(&app), 28);
        told.as_mut().unwrap().list[0].brightness = Some(55);
        app.on(2_100, Msg::Event(Event::Displays(told)));
        assert_eq!(brightness(&app), 55);
    }

    #[test]
    fn volume_follows_the_finger_then_windows() {
        let mut app = app();
        app.on(10, Msg::Event(Event::Volume(Volume { level: 50, muted: false })));
        assert!(set(&mut app, 1_000, Set::Volume(80)).contains(&Effect::SetVolume(80)));
        app.on(1_100, Msg::Event(Event::Volume(Volume { level: 60, muted: false })));
        assert_eq!(app.volume.level, 80);
        app.on(1_200, Msg::Event(Event::Volume(Volume { level: 80, muted: false })));
        app.on(2_000, Msg::Event(Event::Wake));
        assert_eq!(app.volume.level, 80);
        app.on(2_100, Msg::Event(Event::Volume(Volume { level: 20, muted: true })));
        assert_eq!(app.volume, Volume { level: 20, muted: true });

        set(&mut app, 3_000, Set::AppVolume(2, 5));
        let mut told = app.control.sound.clone();
        told.as_mut().unwrap().apps[1].level = 45;
        app.on(3_100, Msg::Event(Event::Sound(told)));
        assert_eq!(app.control.sound.as_ref().unwrap().apps[1].level, 5);
    }

    #[test]
    fn restart_needs_two_presses_within_3_seconds() {
        let mut app = app();
        let sys = |app: &mut App, at, what| act(app, at, Action::Sys(what)).contains(&Effect::Sys(what));
        assert!(!sys(&mut app, 1_000, Sys::ShutDown));
        assert_eq!(app.control.confirm, Some(Sys::ShutDown));
        app.on(4_000, Msg::Event(Event::Wake));
        assert_eq!(app.control.confirm, None);
        assert!(!sys(&mut app, 5_000, Sys::ShutDown));
        // Đổi ý sang việc khác thì phải bấm lại từ đầu.
        assert!(!sys(&mut app, 5_100, Sys::Restart));
        assert!(!sys(&mut app, 5_200, Sys::ShutDown));
        assert!(!sys(&mut app, 5_300, Sys::ShutDown));
        assert!(sys(&mut app, 5_600, Sys::ShutDown));
        assert_eq!((app.open.clone(), app.control.confirm), (None, None));
        assert!(sys(&mut app, 6_000, Sys::Lock));

        app.on(7_000, Msg::Do(0, Action::StartButton));
        assert!(!sys(&mut app, 7_100, Sys::Restart));
        assert_eq!((app.start.confirm, app.control.confirm), (Some(Sys::Restart), None));
        // Đóng rồi mở lại không được coi là đã bấm một lần.
        app.on(7_200, Msg::Do(0, Action::StartButton));
        app.on(7_300, Msg::Do(0, Action::StartButton));
        assert!(!sys(&mut app, 7_400, Sys::Restart));
    }

    #[test]
    fn sleep_cancels_power_confirmation_and_double_clicks_are_ignored() {
        for (start, power) in [(true, Sys::Restart), (true, Sys::ShutDown), (false, Sys::ShutDown)] {
            for delay in [0, 399, 400, 2_999, 3_000] {
                let mut app = app();
                if start {
                    act(&mut app, 100, Action::StartButton);
                }
                let commands = |app: &mut App, at, what| {
                    act(app, at, Action::Sys(what)).into_iter().filter(|fx| matches!(fx, Effect::Sys(_))).collect::<Vec<_>>()
                };
                assert!(commands(&mut app, 200, power).is_empty());
                let second = commands(&mut app, 200 + delay, power);
                if (400..3_000).contains(&delay) {
                    assert_eq!(second, [Effect::Sys(power)]);
                } else {
                    assert!(second.is_empty(), "{power:?} at {delay} ms");
                    assert_eq!(commands(&mut app, 201 + delay, Sys::Sleep), [Effect::Sys(Sys::Sleep)]);
                    assert_eq!((app.start.confirm, app.control.confirm), (None, None));
                }
            }
        }
    }

    #[test]
    fn awake_until_agents_done() {
        let agent = |state| Agent {
            id: "a".into(),
            title: String::new(),
            project: String::new(),
            tool: Tool::Claude,
            name: String::new(),
            state,
            since: 1_000_000,
            child: false,
        };
        let mut app = app();
        app.on(1, Msg::Event(Event::Agents(Some(vec![agent(AgentState::Running)]))));
        assert!(act(&mut app, 2, Action::Awake(Awake::Agents)).contains(&Effect::KeepAwake(true)));
        let fx = app.on(3, Msg::Event(Event::Agents(Some(vec![agent(AgentState::WaitingInput)]))));
        assert!(!fx.iter().any(|e| matches!(e, Effect::KeepAwake(_))));
        let fx = app.on(4, Msg::Event(Event::Agents(Some(vec![agent(AgentState::Done)]))));
        assert!(fx.contains(&Effect::KeepAwake(false)));
        assert_eq!(app.control.awake, Awake::Off);
        // Không còn ai chạy thì chọn cũng không giữ.
        act(&mut app, 5, Action::Awake(Awake::Agents));
        assert_eq!(app.control.awake, Awake::Off);
        // Không đọc được agent thì bỏ qua.
        app.on(6, Msg::Event(Event::Agents(None)));
        assert!(!act(&mut app, 7, Action::Awake(Awake::Agents)).iter().any(|e| matches!(e, Effect::KeepAwake(_))));
    }

    #[test]
    fn awake_for_an_hour_survives_a_closed_card() {
        let mut app = app();
        let end = app.unix() + 3_600;
        act(&mut app, 1_000, Action::Awake(Awake::Until(end)));
        app.on(2_000, Msg::Do(0, Action::Dismiss));
        assert!(app.control_wake().is_some());
        app.on(3_599_000, Msg::Event(Event::Wake));
        assert_ne!(app.control.awake, Awake::Off);
        assert!(app.on(3_601_000, Msg::Event(Event::Wake)).contains(&Effect::KeepAwake(false)));
    }

    #[test]
    fn device_sources_follow_visibility_and_stop_when_locked() {
        let mut app = app();
        app.config.bar.right.clear();
        app.config.bar.left.clear();
        let page = |p| Action::Open(Place::Card(Card::Control(p)));
        let wanted = |app: &App| app.widgets.wanted.0.contains(&"device_batteries");
        act(&mut app, 1, page(ControlPage::Batteries));
        assert!(wanted(&app));
        app.on(2, Msg::Event(Event::Away(true)));
        assert!(!wanted(&app));
        app.on(3, Msg::Event(Event::Away(false)));
        assert!(wanted(&app));
        act(&mut app, 4, Action::Back);
        assert!(wanted(&app));
        act(&mut app, 5, Action::Dismiss);
        assert!(!wanted(&app));
        app.config.bar.right.push("device_batteries".into());
        app.on(6, Msg::Event(Event::Wake));
        assert!(wanted(&app));
    }

    #[test]
    fn watches_only_the_open_page() {
        let mut app = app();
        let wifi = Place::Card(Card::Control(ControlPage::Wifi));
        assert!(act(&mut app, 1, Action::Open(wifi)).contains(&Effect::WatchControl(Some(ControlPage::Wifi))));
        assert!(!app.back);
        assert!(app.on(2, Msg::Event(Event::Away(true))).contains(&Effect::WatchControl(None)));
        assert!(app.on(3, Msg::Event(Event::Away(false))).contains(&Effect::WatchControl(Some(ControlPage::Wifi))));
        assert!(act(&mut app, 4, Action::Back).contains(&Effect::WatchControl(Some(ControlPage::Main))));
        assert!(app.back);
        assert!(act(&mut app, 5, Action::Back).contains(&Effect::WatchControl(None)));
        assert_eq!(app.open, None);
        assert!(act(&mut app, 6, Action::StatusClick).contains(&Effect::WatchControl(Some(ControlPage::Main))));
    }

    #[test]
    fn switches_change_at_once_and_unknown_ones_open_settings() {
        let mut app = app();
        assert!(set(&mut app, 1, Set::Wifi(false)).contains(&Effect::Set(Set::Wifi(false))));
        assert_eq!(app.control.radios.wifi, Some(false));
        set(&mut app, 2, Set::Output("Tai nghe".into()));
        let on: Vec<bool> = app.control.sound.as_ref().unwrap().outputs.iter().map(|o| o.active).collect();
        assert_eq!(on, [false, true, false, false]);
        app.control.power.quiet = None;
        let fx = set(&mut app, 3, Set::Quiet(true));
        assert!(fx.contains(&Effect::Sys(Sys::SettingsQuiet)) && !fx.contains(&Effect::Set(Set::Quiet(true))));
        // Máy không có Bluetooth thì máy bay không tạo ra nó.
        app.control.radios = Radios { wifi: Some(true), bluetooth: None };
        set(&mut app, 4, Set::Airplane(true));
        assert_eq!(app.control.radios, Radios { wifi: Some(false), bluetooth: None });
    }

    #[test]
    fn power_page_watches_and_switches_plan_immediately() {
        let mut app = app();
        let fx = act(&mut app, 1, Action::Open(Place::Card(Card::Control(ControlPage::Power))));
        assert!(fx.contains(&Effect::WatchControl(Some(ControlPage::Power))));
        let plans = vec![
            PowerPlan { id: "a".into(), name: "Cân bằng".into(), active: true },
            PowerPlan { id: "b".into(), name: "Hiệu suất cao".into(), active: false },
        ];
        app.on(2, Msg::Event(Event::PowerPlans(plans.clone())));
        assert_eq!(app.control.plans, plans);

        let fx = set(&mut app, 3, Set::PowerPlan("b".into()));
        assert!(fx.contains(&Effect::Set(Set::PowerPlan("b".into()))));
        assert_eq!(app.control.plans.iter().map(|p| p.active).collect::<Vec<_>>(), [false, true]);

        // Bị từ chối -> Windows gửi lại danh sách cũ và trả dấu chọn về cũ.
        app.on(4, Msg::Event(Event::PowerPlans(plans)));
        assert_eq!(app.control.plans.iter().map(|p| p.active).collect::<Vec<_>>(), [true, false]);
    }
}
