//! Mỗi lần ghép có một số riêng. Đóng trang thu hồi cả yêu cầu lẫn mã đang nhập.
use crate::app::App;
use crate::data::{BtDevice, Ms, Secret};
use crate::msg::{ControlPage, Effect, Set};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Prompt {
    Confirm,
    Compare(Secret),
    Display(Secret),
    Enter(Secret),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Do {
    Pair(String),
    Forget(String),
    Typed(Secret),
    Accept,
    Cancel,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Pair(u64, String),
    Answer(u64, Option<Secret>),
    Cancel(u64),
    Forget(u64, String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Update {
    Nearby(Vec<BtDevice>),
    ScanFailed,
    Ask(u64, Prompt),
    Done(u64, Result<(), Failure>),
    AudioFailed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Timeout,
    Rejected,
    Forget,
    Audio,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    Waiting,
    Ask(Prompt),
    TypingOnDevice(Secret),
    ConfirmForget,
    Forgetting,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pending {
    pub device: BtDevice,
    pub step: Step,
    pub until: Ms,
}

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct State {
    pub nearby: Vec<BtDevice>,
    pub scan_failed: bool,
    pub pending: Option<Pending>,
    pub error: Option<Failure>,
    pub serial: u64,
}

fn send(fx: &mut Vec<Effect>, command: Command) {
    fx.push(Effect::Set(Set::Pairing(command)));
}

impl State {
    pub(crate) fn cancel(&mut self, fx: &mut Vec<Effect>) {
        if self.pending.take().is_some() {
            send(fx, Command::Cancel(self.serial));
        }
        self.error = None;
    }

    pub(crate) fn leave(&mut self, fx: &mut Vec<Effect>) {
        self.cancel(fx);
        self.nearby.clear();
        self.scan_failed = false;
    }

    pub(crate) fn tick(&mut self, now: Ms, fx: &mut Vec<Effect>) {
        if self.pending.as_ref().is_some_and(|p| now >= p.until) {
            self.cancel(fx);
            self.error = Some(Failure::Timeout);
        }
    }
}

impl App {
    fn bluetooth_visible(&self) -> bool {
        !self.away && self.control_page() == Some(ControlPage::Bluetooth) && self.control.radios.bluetooth == Some(true)
    }

    pub(crate) fn bt_update(&mut self, update: Update) {
        if !self.bluetooth_visible() {
            return;
        }
        let ui = &mut self.control.bt;
        match update {
            Update::Nearby(list) => {
                ui.nearby = list;
                ui.scan_failed = false;
            }
            Update::ScanFailed => ui.scan_failed = true,
            Update::Ask(n, prompt) if n == ui.serial => {
                if let Some(p) = &mut ui.pending
                    && p.step == Step::Waiting
                {
                    p.step = Step::Ask(prompt);
                }
            }
            Update::Done(n, result) if n == ui.serial && ui.pending.is_some() => {
                ui.pending = None;
                ui.error = result.err();
            }
            Update::AudioFailed => ui.error = Some(Failure::Audio),
            _ => {}
        }
    }

    pub(crate) fn bt_do(&mut self, now: Ms, action: Do, fx: &mut Vec<Effect>) {
        if !self.bluetooth_visible() {
            return;
        }
        let ui = &mut self.control.bt;
        ui.tick(now, fx);
        let pair = matches!(action, Do::Pair(_));
        match action {
            Do::Pair(id) | Do::Forget(id) if ui.pending.is_none() => {
                let list = if pair { &ui.nearby } else { &self.control.devices };
                let Some(device) = list.iter().find(|d| d.id == id).cloned() else { return };
                ui.serial = ui.serial.wrapping_add(1);
                ui.error = None;
                let step = if pair {
                    send(fx, Command::Pair(ui.serial, id));
                    Step::Waiting
                } else {
                    Step::ConfirmForget
                };
                ui.pending = Some(Pending { device, step, until: now.saturating_add(60_000) });
            }
            Do::Cancel => ui.cancel(fx),
            Do::Typed(pin) => {
                if let Some(p) = &mut ui.pending
                    && let Step::Ask(Prompt::Enter(value)) = &mut p.step
                {
                    *value = pin;
                }
            }
            Do::Accept => {
                let Some(p) = &mut ui.pending else { return };
                match &p.step {
                    Step::Ask(prompt) => {
                        let pin = if let Prompt::Enter(pin) = prompt {
                            if !(1..=16).contains(&pin.0.len()) || !pin.0.bytes().all(|b| b.is_ascii_digit()) {
                                return;
                            }
                            Some(pin.clone())
                        } else {
                            None
                        };
                        send(fx, Command::Answer(ui.serial, pin));
                        p.step = match prompt {
                            Prompt::Display(pin) => Step::TypingOnDevice(pin.clone()),
                            _ => Step::Waiting,
                        };
                    }
                    Step::ConfirmForget => {
                        send(fx, Command::Forget(ui.serial, p.device.id.clone()));
                        p.step = Step::Forgetting;
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::msg::{Action, Event, Msg};
    use crate::sample;

    fn fake() -> App {
        let mut app = sample::control(
            &|_| crate::data::Pic(std::sync::Arc::new(crate::data::Bitmap { w: 1, h: 1, px: vec![0; 4] })),
            ControlPage::Bluetooth,
        );
        let device = app.control.devices[0].clone();
        app.bt_update(Update::Nearby(vec![device.clone()]));
        let fx = app.on(1, Msg::Do(0, Action::Bt(Do::Pair(device.id.clone()))));
        assert!(fx.contains(&Effect::Set(Set::Pairing(Command::Pair(1, device.id)))));
        app
    }

    #[test]
    fn forget_needs_confirmation_and_a_cancel_cannot_be_replayed() {
        let mut app = fake();
        let mut fx = vec![];
        app.bt_do(2, Do::Cancel, &mut fx);
        let id = app.control.devices[0].id.clone();
        fx.clear();
        app.bt_do(3, Do::Forget(id.clone()), &mut fx);
        assert!(fx.is_empty());
        assert_eq!(app.control.bt.pending.as_ref().unwrap().step, Step::ConfirmForget);
        app.bt_do(4, Do::Cancel, &mut fx);
        app.bt_do(5, Do::Accept, &mut fx);
        assert!(!fx.iter().any(|f| matches!(f, Effect::Set(Set::Pairing(Command::Forget(..))))));
        fx.clear();
        app.bt_do(6, Do::Forget(id.clone()), &mut fx);
        app.bt_do(7, Do::Accept, &mut fx);
        app.bt_do(8, Do::Accept, &mut fx);
        assert_eq!(fx, [Effect::Set(Set::Pairing(Command::Forget(3, id)))]);
    }

    #[test]
    fn explicit_consent_for_every_ceremony() {
        let code = Secret("086424".into());
        for prompt in [
            Prompt::Confirm,
            Prompt::Compare(code.clone()),
            Prompt::Display(code.clone()),
            Prompt::Enter(Secret::default()),
        ] {
            let mut app = fake();
            let enter = matches!(prompt, Prompt::Enter(_));
            let fx = app.on(2, Msg::Event(Event::Pairing(Update::Ask(1, prompt))));
            assert!(!fx.iter().any(|f| matches!(f, Effect::Set(_))));
            if enter {
                app.bt_do(3, Do::Typed(Secret("invalid".into())), &mut vec![]);
                let mut fx = vec![];
                app.bt_do(4, Do::Accept, &mut fx);
                assert!(fx.is_empty());
                app.bt_do(5, Do::Typed(code.clone()), &mut fx);
            }
            assert!(!format!("{:?}", app.control.bt).contains(&code.0));
            let fx = app.on(6, Msg::Do(0, Action::Bt(Do::Accept)));
            assert!(fx.contains(&Effect::Set(Set::Pairing(Command::Answer(1, enter.then(|| code.clone()))))));
            assert!(!format!("{fx:?}").contains(&code.0));
            app.bt_update(Update::Done(1, Ok(())));
            assert!(app.control.bt.pending.is_none());
        }
    }

    #[test]
    fn cancel_timeout_close_and_lock_discard_stale_requests() {
        for msg in [
            Msg::Do(0, Action::Bt(Do::Cancel)),
            Msg::Do(0, Action::Back),
            Msg::Event(Event::Away(true)),
            Msg::Event(Event::Wake),
        ] {
            let mut app = fake();
            app.bt_update(Update::Ask(2, Prompt::Confirm));
            assert_eq!(app.control.bt.pending.as_ref().unwrap().step, Step::Waiting);
            let timeout = matches!(msg, Msg::Event(Event::Wake));
            let fx = app.on(if timeout { 60_002 } else { 3 }, msg);
            assert!(fx.contains(&Effect::Set(Set::Pairing(Command::Cancel(1)))));
            app.bt_update(Update::Ask(1, Prompt::Confirm));
            assert!(app.control.bt.pending.is_none());
            assert_eq!(app.control.bt.error, timeout.then_some(Failure::Timeout));
        }
    }
}
