//! Mọi quyết định nằm trên luồng của trang. Thả yêu cầu chưa duyệt chỉ hoàn tất deferral.
use super::*;
use pilune_core::data::Secret;
use windows::Devices::Enumeration::{
    DeviceInformationCustomPairing, DevicePairingKinds as Kinds, DevicePairingRequestedEventArgs as Args,
    DevicePairingResultStatus as Status, DeviceUnpairingResultStatus as Unpaired,
};

pub(super) struct Request {
    args: Args,
    hold: windows::Foundation::Deferral,
}
impl Drop for Request {
    fn drop(&mut self) {
        let _ = self.hold.Complete();
    }
}
impl Request {
    fn prompt(&self) -> Option<Prompt> {
        let code = || {
            let pin = self.args.Pin().ok()?.to_string_lossy();
            (!pin.is_empty()).then_some(Secret(pin))
        };
        match self.args.PairingKind().ok()? {
            Kinds::ConfirmOnly => Some(Prompt::Confirm),
            Kinds::ConfirmPinMatch => Some(Prompt::Compare(code()?)),
            Kinds::DisplayPin => Some(Prompt::Display(code()?)),
            Kinds::ProvidePin => Some(Prompt::Enter(Secret::default())),
            _ => None,
        }
    }
}

pub(super) struct Pairing {
    serial: u64,
    request: Option<Request>,
    cancel: Option<Box<dyn FnOnce() + Send>>,
}
impl Drop for Pairing {
    fn drop(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel();
        }
    }
}

impl Session {
    pub(super) fn request(&mut self, n: u64, request: Request) {
        if let Some(pair) = &mut self.w.pair
            && pair.serial == n
            && pair.request.is_none()
            && let Some(prompt) = request.prompt()
        {
            pair.request = Some(request);
            (self.emit)(Event::Pairing(Update::Ask(n, prompt)));
        }
    }

    pub(super) fn finish(&mut self, n: u64, result: std::result::Result<(), Failure>) {
        if self.w.pair.as_ref().is_some_and(|p| p.serial == n) {
            self.w.pair = None;
            (self.emit)(Event::Pairing(Update::Done(n, result)));
        }
    }

    pub(super) fn pair_command(&mut self, cmd: Command) {
        if !self.w.scanning {
            return;
        }
        let forget = matches!(cmd, Command::Forget(..));
        match cmd {
            Command::Pair(n, id) | Command::Forget(n, id) => {
                let list = if forget { &self.w.bt_devices } else { &self.w.nearby };
                let Some(tx) = &self.tx else { return };
                let info = list.iter().find(|i| {
                    i.Kind() == Ok(DeviceInformationKind::AssociationEndpoint)
                        && device(i).is_some_and(|d| d.id == id)
                        && i.Pairing().is_ok_and(|p| p.IsPaired() == Ok(forget))
                });
                self.w.pair = info.and_then(|i| start(tx, n, i, forget).ok());
                if self.w.pair.is_none() {
                    let error = if forget { Failure::Forget } else { Failure::Rejected };
                    (self.emit)(Event::Pairing(Update::Done(n, Err(error))));
                }
            }
            Command::Cancel(n) => {
                if self.w.pair.as_ref().is_some_and(|p| p.serial == n) {
                    self.w.pair = None;
                }
            }
            Command::Answer(n, pin) => {
                let Some(pair) = &mut self.w.pair else { return };
                if pair.serial != n {
                    return;
                }
                let Some(request) = pair.request.take() else { return };
                let accepted = match (request.prompt(), pin) {
                    (Some(Prompt::Enter(_)), Some(pin)) => request.args.AcceptWithPin(&HSTRING::from(pin.0)),
                    (Some(Prompt::Confirm | Prompt::Compare(_) | Prompt::Display(_)), None) => request.args.Accept(),
                    _ => return,
                };
                if accepted.is_err() {
                    self.finish(n, Err(Failure::Rejected));
                }
            }
        }
    }
}

fn start(tx: &Arc<Sender<Job>>, serial: u64, info: &Info, forget: bool) -> Result<Pairing> {
    let pairing = info.Pairing()?;
    let done = Arc::downgrade(tx);
    let mut active = Pairing { serial, request: None, cancel: None };
    if forget {
        let op = pairing.UnpairAsync()?;
        op.when(move |result| {
            let result = match result.and_then(|r| r.Status()) {
                Ok(Unpaired::Unpaired | Unpaired::AlreadyUnpaired) => Ok(()),
                _ => Err(Failure::Forget),
            };
            if let Some(tx) = done.upgrade() {
                let _ = tx.send(Job::Finished(serial, result));
            }
        })?;
        active.cancel = Some(Box::new(move || {
            let _ = op.Cancel();
        }));
        return Ok(active);
    }
    let id = info.Id()?;
    let custom = pairing.Custom()?;
    let weak = Arc::downgrade(tx);
    let token =
        custom.PairingRequested(&TypedEventHandler::<DeviceInformationCustomPairing, Args>::new(move |_, args| {
            if let (Some(args), Some(tx)) = (args.as_ref(), weak.upgrade())
                && args.DeviceInformation()?.Id()? == id
            {
                let request = Request { args: args.clone(), hold: args.GetDeferral()? };
                let _ = tx.send(Job::Request(serial, request));
            }
            Ok(())
        }))?;
    let kinds = Kinds::ConfirmOnly | Kinds::ConfirmPinMatch | Kinds::DisplayPin | Kinds::ProvidePin;
    let op = custom.PairAsync(kinds).inspect_err(|_| {
        let _ = custom.RemovePairingRequested(token);
    })?;
    let pending = op.clone();
    active.cancel = Some(Box::new(move || {
        let _ = custom.RemovePairingRequested(token);
        let _ = pending.Cancel();
    }));
    op.when(move |result| {
        let result = match result.and_then(|r| r.Status()) {
            Ok(Status::Paired | Status::AlreadyPaired) => Ok(()),
            Ok(Status::AuthenticationTimeout) => Err(Failure::Timeout),
            _ => Err(Failure::Rejected),
        };
        if let Some(tx) = done.upgrade() {
            let _ = tx.send(Job::Finished(serial, result));
        }
    })?;
    Ok(active)
}
