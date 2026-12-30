//! Wi-Fi, Bluetooth và chế độ máy bay.
use crate::{status::wifi_bars, worker::{self, Worker}};
use pilune_core::{
    data::{BtDevice, DeviceKind, Headset, Radios, Wifi, WifiIssue, WifiNet},
    msg::{ControlPage, Emit, Event, Set},
    bluetooth::{Command, Failure, Prompt, Update},
    widget::{Data as WidgetData, machine::{DeviceBattery, Data}},
};
use std::{
    collections::HashSet,
    ptr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    time::{Duration, Instant},
};
use windows::Gaming::Input::RawGameController as Pad;
use windows::{
    Devices::{
        Bluetooth::{BluetoothDevice, BluetoothLEDevice},
        Enumeration::{DeviceInformation as Info, DeviceInformationKind, DeviceInformationUpdate, DeviceWatcher},
        Radios::{Radio as Switch, RadioAccessStatus, RadioKind, RadioState},
    },
    Foundation::{IPropertyValue, TypedEventHandler},
    Networking::Connectivity::{NetworkInformation as Network, NetworkStatusChangedEventHandler},
    Win32::{
        Devices::FunctionDiscovery::PKEY_Device_ContainerId,
        Foundation::HANDLE,
        Media::{Audio::*, KernelStreaming::*},
        NetworkManagement::{IpHelper::{ConvertInterfaceGuidToLuid, GetIfEntry2, MIB_IF_ROW2}, WiFi::*},
        System::{
            Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, STGM_READ, StructuredStorage::{PropVariantClear, PropVariantToGUID}},
            WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
        },
    },
    core::{GUID, HSTRING, IInspectable, Interface, PCWSTR, Result},
};

const WIFI_TICK: Duration = Duration::from_secs(2);
const BT_BATCH: Duration = Duration::from_millis(200);
const HEADSET_BATCH: Duration = Duration::from_millis(400);

struct Runtime;
impl Runtime {
    fn init() -> Option<Self> {
        // SAFETY: Luồng MTA riêng của `Radio`, chỉ cân bằng lần khởi tạo thành công.
        unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.ok()?;
        Some(Self)
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        // SAFETY: `Runtime` bị thả trên chính luồng MTA đã `RoInitialize`, sau khi mọi đối tượng WinRT đã thả.
        unsafe { RoUninitialize() }
    }
}

mod pairing;
use pairing::{Pairing, Request};

enum Job {
    Request(u64, Request),
    Finished(u64, std::result::Result<(), Failure>),
    Page(Option<ControlPage>),
    Set(Set),
    Changed,
    Denied,
    Bt(BtEvent),
}
struct BtEvent(u64, BtChange);
enum BtChange {
    Added(Info),
    Updated(DeviceInformationUpdate),
    Removed(DeviceInformationUpdate),
    Enumerated,
}

#[derive(Default)]
struct Memory {
    airplane: Airplane,
    last_radios: Option<Radios>,
    last_wifi: Option<Option<Wifi>>,
    last_bt: Option<Vec<BtDevice>>,
}

#[derive(Default)]
struct Subscriptions {
    switches: Vec<(Switch, i64)>,
    network: Option<i64>,
    bluetooth: Vec<DeviceWatcher>,
}
impl Drop for Subscriptions {
    fn drop(&mut self) {
        for (s, k) in &self.switches { let _ = s.RemoveStateChanged(*k); }
        if let Some(k) = self.network { let _ = Network::RemoveNetworkStatusChanged(k); }
        for w in &self.bluetooth { let _ = w.Stop(); }
    }
}

pub struct Radio {
    emit: Emit,
    tx: Arc<Mutex<Option<Sender<Job>>>>,
    memory: Arc<Mutex<Memory>>,
    headsets: Option<HeadsetWatcher>,
}
impl Radio {
    pub fn start(_worker: &Worker, emit: Emit) -> Self {
        let headsets = Some(HeadsetWatcher::start(emit.clone(), false));
        Self { emit, tx: Arc::default(), memory: Arc::default(), headsets }
    }
    pub fn watch(&self, page: Option<ControlPage>) {
        let page = page.filter(|p| matches!(p, ControlPage::Main | ControlPage::Bluetooth | ControlPage::Wifi));
        if page.is_none() {
            if let Some(tx) = self.tx.lock().unwrap().take() { let _ = tx.send(Job::Page(None)); }
            return;
        }
        send_job(&self.emit, &self.tx, &self.memory, Job::Page(page), true);
    }
    pub fn set(&self, set: Set) {
        if !matches!(set, Set::Wifi(_) | Set::Bluetooth(_) | Set::Airplane(_) | Set::WifiJoin(..) | Set::WifiLeave | Set::BtConnect(..) | Set::Pairing(_)) {
            return;
        }
        if let Set::WifiJoin(name, key) = set {
            // Nối mất vài giây, trang đang mở vẫn phải đọc tiếp nên không chạy trên luồng của trang.
            let emit = self.emit.clone();
            let adapter = self.memory.lock().unwrap().last_wifi.as_ref().and_then(Option::as_ref).and_then(|w| w.adapter);
            worker::aside(move || {
                let how = super::wifi::join(&name, key.as_ref(), adapter);
                emit(Event::WifiTried(name, how));
            });
            return;
        }
        if matches!(set, Set::Wifi(_) | Set::Bluetooth(_) | Set::Airplane(_)) {
            let (emit, slot, mem) = (self.emit.clone(), self.tx.clone(), self.memory.clone());
            // RequestAccessAsync phải gọi từ luồng giao diện và hoàn tất bằng `.when(...)`, không `.join()` ở luồng khác.
            let queued = Switch::RequestAccessAsync().and_then(|op| {
                op.when(move |res| {
                    if res == Ok(RadioAccessStatus::Allowed) {
                        send_job(&emit, &slot, &mem, Job::Set(set), false);
                    } else {
                        deny_radio(&emit, &slot, &mem);
                    }
                })
            });
            if queued.is_err() { deny_radio(&self.emit, &self.tx, &self.memory); }
            return;
        }
        send_job(&self.emit, &self.tx, &self.memory, Job::Set(set), false);
    }
}
impl Drop for Radio {
    fn drop(&mut self) {
        self.watch(None);
        self.headsets = None;
    }
}

fn send_job(emit: &Emit, slot: &Mutex<Option<Sender<Job>>>, memory: &Arc<Mutex<Memory>>, mut job: Job, keep: bool) {
    let mut guard = slot.lock().unwrap();
    if let Some(tx) = guard.as_ref() {
        match tx.send(job) {
            Ok(()) => return,
            Err(mpsc::SendError(returned)) => job = returned,
        }
    }
    let (tx, rx) = mpsc::channel();
    let _ = tx.send(job);
    let session = Session { emit: emit.clone(), memory: memory.clone(), tx: keep.then(|| Arc::new(tx.clone())), w: Watch::default() };
    *guard = keep.then_some(tx);
    let _ = std::thread::Builder::new().name("wave".into()).spawn(move || run_thread(rx, session));
}
fn report_radio_failure(emit: &Emit) {
    emit(Event::Say(pilune_core::t!("Windows không cho đổi trạng thái sóng", "Windows blocked the radio change").into()));
}

fn deny_radio(emit: &Emit, slot: &Mutex<Option<Sender<Job>>>, memory: &Arc<Mutex<Memory>>) {
    report_radio_failure(emit);
    memory.lock().unwrap().last_radios = None;
    if let Some(tx) = slot.lock().unwrap().as_ref() { let _ = tx.send(Job::Denied); }
}
#[derive(Default)]
struct Watch {
    page: Option<ControlPage>,
    subs: Subscriptions,
    scanning: bool,
    scan_seq: u64,
    discovery: Vec<DeviceWatcher>,
    nearby: Vec<Info>,
    sent: Option<Vec<BtDevice>>,
    pair: Option<Pairing>,
    bt_active: bool,
    bt_seq: u64,
    bt_devices: Vec<Info>,
    bt_batch: BtBatch,
    wifi_sample: Sample,
    wifi_tick: Option<Instant>,
    wifi_on: Option<bool>,
}
impl Watch {
    fn stop_scan(&mut self) {
        self.pair = None;
        self.scanning = false;
        self.nearby.clear();
        self.sent = None;
        for w in self.discovery.drain(..) { let _ = w.Stop(); }
    }
}

impl Drop for Watch {
    fn drop(&mut self) { self.stop_scan(); }
}

struct Session {
    emit: Emit,
    memory: Arc<Mutex<Memory>>,
    /// Kênh cho callback khi trang mở; thả ở `open(None)` để kênh đứt ngay khi hết việc.
    tx: Option<Arc<Sender<Job>>>,
    w: Watch,
}
impl Session {
    fn emit_changed<T: PartialEq + Clone>(&self, slot: impl FnOnce(&mut Memory) -> &mut Option<T>, value: T, wrap: impl FnOnce(T) -> Event) {
        if self.w.page.is_none() { return; }
        let mut out = None;
        emit_if_changed(slot(&mut self.memory.lock().unwrap()), value, |v| out = Some(v));
        if let Some(v) = out { (self.emit)(wrap(v)); }
    }
    fn send_wifi(&mut self) {
        let (wifi, tick) = match self.w.page {
            Some(ControlPage::Main) => (read_wifi(self.w.wifi_on, None), None),
            Some(ControlPage::Wifi) => (
                read_wifi(self.w.wifi_on, Some(&mut self.w.wifi_sample)),
                Some(Instant::now() + WIFI_TICK),
            ),
            _ => return self.w.wifi_tick = None,
        };
        self.w.wifi_tick = tick;
        self.emit_changed(|m| &mut m.last_wifi, wifi, Event::Wifi);
    }
    fn publish(&mut self, state: Radios) {
        self.w.wifi_on = state.wifi;
        if self.w.page.is_none() { return; }
        self.emit_changed(|m| &mut m.last_radios, state, Event::Radios);
        self.scan(self.w.page == Some(ControlPage::Bluetooth) && state.bluetooth == Some(true));
        self.send_wifi();
    }
    fn scan(&mut self, on: bool) {
        if !on {
            self.w.stop_scan();
            return;
        }
        if self.w.scanning { return; }
        let Some(tx) = &self.tx else { return };
        self.w.scanning = true;
        self.w.scan_seq = self.w.scan_seq.wrapping_add(1) | (1 << 63);
        for query in [
            BluetoothDevice::GetDeviceSelectorFromPairingState(false),
            BluetoothLEDevice::GetDeviceSelectorFromPairingState(false),
        ].into_iter().flatten() {
            if let Ok(w) = watch_devices(query, DeviceInformationKind::AssociationEndpoint, tx, self.w.scan_seq) {
                self.w.discovery.push(w);
            }
        }
        if self.w.discovery.is_empty() { (self.emit)(Event::Pairing(Update::ScanFailed)); }
    }
    fn refresh(&mut self) {
        if self.w.page.is_none() { return; }
        self.w.wifi_sample.kept = None;
        let state = states(&radios());
        self.memory.lock().unwrap().airplane.observe(state);
        self.publish(state);
    }
    fn open(&mut self, page: Option<ControlPage>) {
        let page = page.filter(|p| matches!(p, ControlPage::Main | ControlPage::Bluetooth | ControlPage::Wifi));
        if page == self.w.page {
            if page.is_none() { self.tx = None; }
            return;
        }
        let Some(target) = page else {
            (self.w, self.tx) = (Watch::default(), None);
            return;
        };
        self.w.page = Some(target);
        if target != ControlPage::Bluetooth { self.w.stop_scan(); }
        let list = radios();
        let state = states(&list);
        self.memory.lock().unwrap().airplane.observe(state);

        if self.w.subs.switches.is_empty() && let Some(tx) = &self.tx {
            for s in &list {
                let weak = Arc::downgrade(tx);
                if let Ok(k) = s.StateChanged(&TypedEventHandler::new(move |_, _| {
                    if let Some(tx) = weak.upgrade() { let _ = tx.send(Job::Changed); }
                    Ok(())
                })) {
                    self.w.subs.switches.push((s.clone(), k));
                }
            }
        }
        if target == ControlPage::Bluetooth {
            if let Some(k) = self.w.subs.network.take() { let _ = Network::RemoveNetworkStatusChanged(k); }
        } else if self.w.subs.network.is_none() && let Some(tx) = &self.tx {
            let weak = Arc::downgrade(tx);
            self.w.subs.network = Network::NetworkStatusChanged(&NetworkStatusChangedEventHandler::new(move |_| {
                if let Some(tx) = weak.upgrade() { let _ = tx.send(Job::Changed); }
                Ok(())
            })).ok();
        }
        self.w.wifi_sample = Sample::default();
        self.publish(state);

        if target == ControlPage::Wifi {
            for w in self.w.subs.bluetooth.drain(..) { let _ = w.Stop(); }
            (self.w.bt_active, self.w.bt_seq, self.w.bt_batch) = (false, self.w.bt_seq.wrapping_add(1), BtBatch::default());
            self.w.bt_devices.clear();
        } else if !self.w.bt_active {
            self.w.bt_seq = self.w.bt_seq.wrapping_add(1);
            self.w.bt_devices.clear();
            if let Some(tx) = &self.tx {
                self.w.subs.bluetooth = start_bt_watchers(tx, self.w.bt_seq);
                self.w.bt_batch.start(self.w.subs.bluetooth.len());
            }
            self.w.bt_active = true;
        } else if self.w.bt_batch.pending == 0 {
            (self.w.bt_batch.dirty, self.w.bt_batch.flush_at) = (false, None);
            self.emit_changed(|m| &mut m.last_bt, build_bluetooth(&self.w.bt_devices, target), Event::Bluetooth);
        }
    }
    fn run(&mut self, set: Set) {
        match set {
            Set::Pairing(cmd) => return self.pair_command(cmd),
            Set::WifiLeave => {
                let adapter = self.memory.lock().unwrap().last_wifi.take().flatten().and_then(|w| w.adapter);
                if !Wlan::open().is_ok_and(|w| w.leave(adapter)) {
                    (self.emit)(Event::Say(pilune_core::t!("Không ngắt được Wi-Fi", "Could not disconnect Wi-Fi").into()));
                }
                return self.refresh();
            }
            Set::BtConnect(id, on) => {
                if !audio(&id, on).unwrap_or(false) { (self.emit)(Event::Pairing(Update::AudioFailed)); }
                return self.refresh();
            }
            Set::Wifi(on) | Set::Bluetooth(on) => {
                let kind = if matches!(set, Set::Wifi(_)) { RadioKind::WiFi } else { RadioKind::Bluetooth };
                let mut mem = self.memory.lock().unwrap();
                mem.airplane.set_radio(kind, on);
                mem.last_radios = None;
                drop(mem);
                change(&self.emit, radios().into_iter().filter(|s| s.Kind() == Ok(kind)), on);
            }
            Set::Airplane(on) => {
                let list = radios();
                let pairs: Vec<_> = list.iter().filter_map(|s| Some((s.Kind().ok()?, s.State() == Ok(RadioState::On)))).collect();
                let target = {
                    let mut mem = self.memory.lock().unwrap();
                    mem.last_radios = None;
                    mem.airplane.toggle(on, &pairs)
                };
                change(&self.emit, list.into_iter().filter(|s| s.Kind().is_ok_and(|k| target.contains(&k))), !on);
            }
            _ => return,
        }
        let after = states(&radios());
        self.memory.lock().unwrap().airplane.finish_change(after);
        self.publish(after);
    }
    fn bt_event(&mut self, BtEvent(seq, ev): BtEvent) {
        if self.w.scanning && seq == self.w.scan_seq {
            let list = &mut self.w.nearby;
            match ev {
                BtChange::Added(info) => list.push(info),
                BtChange::Updated(ch) => if let Some(i) = list.iter().find(|i| i.Id() == ch.Id()) { let _ = i.Update(&ch); },
                BtChange::Removed(ch) => list.retain(|i| i.Id() != ch.Id()),
                BtChange::Enumerated => return,
            }
            self.w.bt_batch.changed(Instant::now());
            return;
        }
        if self.w.page.is_none() || self.w.page == Some(ControlPage::Wifi) || seq != self.w.bt_seq { return; }
        let now = Instant::now();
        match ev {
            BtChange::Added(info) => { self.w.bt_devices.push(info); self.w.bt_batch.changed(now); }
            BtChange::Updated(ch) => if let Some(i) = self.w.bt_devices.iter().find(|i| i.Id() == ch.Id()) {
                let _ = i.Update(&ch);
                self.w.bt_batch.changed(now);
            },
            BtChange::Removed(ch) => {
                let before = self.w.bt_devices.len();
                self.w.bt_devices.retain(|i| i.Id() != ch.Id());
                if self.w.bt_devices.len() != before { self.w.bt_batch.changed(now); }
            }
            BtChange::Enumerated => self.w.bt_batch.enumerated(now),
        }
    }
    fn next_deadline(&self) -> Option<Instant> {
        [self.w.bt_batch.deadline(), self.w.wifi_tick].into_iter().flatten().min()
    }
    fn tick(&mut self, now: Instant) {
        if let Some(p) = self.w.page && p != ControlPage::Wifi && self.w.bt_batch.take_flush(now) {
            let paired = build_bluetooth(&self.w.bt_devices, p);
            if self.w.scanning && !self.w.discovery.is_empty() {
                let mut found = build_bluetooth(&self.w.nearby, p);
                found.retain(|d| !d.name.trim().is_empty() && !paired.iter().any(|other| other.id == d.id));
                found.sort_by(|a,b| a.id.cmp(&b.id));
                emit_if_changed(&mut self.w.sent, found, |v| (self.emit)(Event::Pairing(Update::Nearby(v))));
            }
            self.emit_changed(|m| &mut m.last_bt, paired, Event::Bluetooth);
        }
        if self.w.page == Some(ControlPage::Wifi) && self.w.wifi_tick.is_some_and(|at| now >= at) {
            let state = states(&radios());
            self.memory.lock().unwrap().airplane.observe(state);
            self.publish(state);
        }
    }
}

fn run_thread(rx: Receiver<Job>, mut s: Session) {
    let Some(_rt) = Runtime::init() else { return };
    loop {
        let job = match s.next_deadline() {
            Some(at) => match rx.recv_timeout(at.saturating_duration_since(Instant::now())) {
                Ok(job) => Some(job),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            },
            None => match rx.recv() {
                Ok(job) => Some(job),
                Err(_) => break,
            },
        };
        if let Some(job) = job {
            match job {
                Job::Page(p) => s.open(p),
                Job::Set(set) => s.run(set),
                Job::Changed | Job::Denied => s.refresh(),
                Job::Bt(ev) => s.bt_event(ev),
                Job::Request(n, request) => s.request(n, request),
                Job::Finished(n, result) => s.finish(n, result),
            }
        }
        s.tick(Instant::now());
    }
    // `s` thả trước `_rt`, nên mọi đối tượng WinRT đều được thả trước `RoUninitialize`.
    drop(s);
}

#[derive(Default)]
struct Airplane {
    saved: Option<Vec<RadioKind>>,
    last: Radios,
    /// Pilune đang tự đổi sóng; bỏ qua mọi quan sát giữa chừng để không xoá nhầm điều đang nhớ.
    changing: bool,
}
impl Airplane {
    fn toggle(&mut self, on: bool, current: &[(RadioKind, bool)]) -> Vec<RadioKind> {
        let unique = |only_on: bool| {
            let mut out = Vec::new();
            for &(k, active) in current {
                if (!only_on || active) && !out.contains(&k) { out.push(k); }
            }
            out
        };
        if on {
            self.last = fold_radios(current.iter().copied());
            let enabled = unique(true);
            if !enabled.is_empty() { (self.saved, self.changing) = (Some(enabled.clone()), true); }
            return enabled;
        }
        let avail = unique(false);
        let fallback = || [RadioKind::WiFi, RadioKind::Bluetooth].into_iter().find(|k| avail.contains(k)).into_iter().collect();
        let target: Vec<_> = match self.saved.take() {
            Some(kinds) => {
                let matched: Vec<_> = kinds.into_iter().filter(|k| avail.contains(k)).collect();
                if matched.is_empty() { fallback() } else { matched }
            }
            None => fallback(),
        };
        self.changing |= !target.is_empty();
        target
    }
    fn set_radio(&mut self, kind: RadioKind, on: bool) {
        if on && (kind == RadioKind::WiFi || kind == RadioKind::Bluetooth) { self.saved = None; }
        self.changing = true;
    }
    fn finish_change(&mut self, observed: Radios) { (self.changing, self.last) = (false, observed); }
    fn observe(&mut self, observed: Radios) {
        if self.changing { return; }
        // Chỉ xoá điều đang nhớ khi Wi-Fi hoặc Bluetooth chuyển sang bật từ bên ngoài.
        if (observed.wifi == Some(true) && self.last.wifi != Some(true))
            || (observed.bluetooth == Some(true) && self.last.bluetooth != Some(true))
        {
            self.saved = None;
        }
        self.last = observed;
    }
}

fn fold_radios(items: impl IntoIterator<Item = (RadioKind, bool)>) -> Radios {
    let mut out = Radios::default();
    for (kind, on) in items {
        let field = match kind { RadioKind::WiFi => &mut out.wifi, RadioKind::Bluetooth => &mut out.bluetooth, _ => continue };
        *field = Some(*field == Some(true) || on);
    }
    out
}
fn change(emit: &Emit, list: impl Iterator<Item = Switch>, on: bool) {
    let mut found = false;
    let mut failed = false;
    for s in list {
        found = true;
        failed |= s.SetStateAsync(if on { RadioState::On } else { RadioState::Off })
            .and_then(|op| op.join()) != Ok(RadioAccessStatus::Allowed);
    }
    if !found || failed { report_radio_failure(emit); }
}
fn radios() -> Vec<Switch> {
    Switch::GetRadiosAsync().and_then(|op| op.join()).into_iter().flatten().collect()
}
fn states(list: &[Switch]) -> Radios {
    fold_radios(list.iter().filter_map(|s| Some((s.Kind().ok()?, s.State().ok()? == RadioState::On))))
}
fn emit_if_changed<T: PartialEq + Clone>(last: &mut Option<T>, value: T, emit: impl FnOnce(T)) -> bool {
    if last.as_ref() == Some(&value) { return false; }
    *last = Some(value.clone());
    emit(value);
    true
}

use crate::status::{has_wifi_card, wifi_profile, wlan_ok};
use std::cell::Cell;
use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_SERVICE_DISABLED, ERROR_SERVICE_NOT_ACTIVE};

#[derive(Default)]
struct WlanErrors {
    issue: Cell<Option<WifiIssue>>,
}

impl WlanErrors {
    fn check(&self, api: &'static str, code: u32) -> bool {
        if wlan_ok(api, code) { return true; }
        let issue = match code {
            c if c == ERROR_ACCESS_DENIED.0 && matches!(api, "WlanGetAvailableNetworkList2" | "WlanQueryInterface(current)" | "WlanScan" | "WlanGetNetworkBssList") => WifiIssue::Location,
            c if c == ERROR_SERVICE_NOT_ACTIVE.0 || c == ERROR_SERVICE_DISABLED.0 => WifiIssue::Service,
            // A scan or signal query can fail for a moment, and the network list is still good.
            _ if matches!(api, "WlanQueryInterface(current)" | "WlanScan" | "WlanGetNetworkBssList") => return false,
            _ => WifiIssue::Unavailable,
        };
        if issue != WifiIssue::Unavailable || self.issue.get().is_none() { self.issue.set(Some(issue)); }
        false
    }
}

pub(super) struct Wlan(pub HANDLE, WlanErrors);
impl Drop for Wlan {
    fn drop(&mut self) {
        // SAFETY: Handle do WlanOpenHandle cấp, chỉ đóng một lần.
        unsafe { wlan_ok("WlanCloseHandle", WlanCloseHandle(self.0, None)); }
    }
}
impl Wlan {
    pub(super) fn check_station(&self, code: u32) -> bool {
        self.1.check("WlanGetNetworkBssList", code)
    }
    pub fn open() -> std::result::Result<Self, WifiIssue> {
        let errors = WlanErrors::default();
        let mut handle = HANDLE::default();
        // SAFETY: Hai biến đầu ra còn sống trong lời gọi.
        if errors.check("WlanOpenHandle", unsafe { WlanOpenHandle(2, None, &mut 0, &mut handle) }) {
            Ok(Self(handle, errors))
        } else {
            Err(errors.issue.get().unwrap_or(WifiIssue::Unavailable))
        }
    }
    pub fn adapter(&self) -> Option<WLAN_INTERFACE_INFO> {
        let mut data = ptr::null_mut();
        // SAFETY: API cấp mảng mềm chứa đúng dwNumberOfItems mục. Sao chép trước khi giải phóng.
        unsafe {
            if !self.1.check("WlanEnumInterfaces", WlanEnumInterfaces(self.0, None, &mut data)) || data.is_null() { return None; }
            let rows = std::slice::from_raw_parts(ptr::addr_of!((*data).InterfaceInfo).cast::<WLAN_INTERFACE_INFO>(), (*data).dwNumberOfItems as usize);
            let result = select_adapter(rows);
            WlanFreeMemory(data.cast());
            result
        }
    }
    pub fn networks(&self, id: &GUID) -> Vec<WLAN_AVAILABLE_NETWORK_V2> {
        let mut data = ptr::null_mut();
        // SAFETY: WLAN cấp bộ nhớ cho toàn bộ mảng Network, sao chép xong mới trả lại.
        unsafe {
            if !self.1.check("WlanGetAvailableNetworkList2", WlanGetAvailableNetworkList2(self.0, id, 0, None, &mut data)) || data.is_null() { return vec![]; }
            let rows = std::slice::from_raw_parts(ptr::addr_of!((*data).Network).cast::<WLAN_AVAILABLE_NETWORK_V2>(), (*data).dwNumberOfItems as usize).to_vec();
            WlanFreeMemory(data.cast());
            rows
        }
    }
    pub fn current(&self, id: &GUID) -> Option<WLAN_CONNECTION_ATTRIBUTES> {
        let mut data = ptr::null_mut();
        let mut len = 0;
        // SAFETY: Opcode xác định kiểu kết quả, kiểm tra kích thước trước khi sao chép.
        unsafe {
            if !self.1.check("WlanQueryInterface(current)", WlanQueryInterface(self.0, id, wlan_intf_opcode_current_connection, None, &mut len, &mut data, None)) || data.is_null() {
                return None;
            }
            let value = (len as usize >= size_of::<WLAN_CONNECTION_ATTRIBUTES>()).then(|| *data.cast::<WLAN_CONNECTION_ATTRIBUTES>());
            WlanFreeMemory(data);
            value
        }
    }
    fn leave(&self, adapter: Option<u128>) -> bool {
        if let Some(a) = self.adapter().filter(|a| a.isState == wlan_interface_state_connected && Some(a.InterfaceGuid.to_u128()) == adapter) {
            // SAFETY: GUID lấy từ phiên WLAN còn mở.
            return wlan_ok("WlanDisconnect", unsafe { WlanDisconnect(self.0, &a.InterfaceGuid, None) });
        }
        false
    }
}
pub(super) fn known(n: &WLAN_AVAILABLE_NETWORK_V2) -> bool {
    n.dwFlags & WLAN_AVAILABLE_NETWORK_HAS_PROFILE != 0 && n.strProfileName[0] != 0 && n.strProfileName.contains(&0)
}
pub(super) fn ssid(s: &DOT11_SSID) -> Option<String> {
    let bytes = s.ucSSID.get(..s.uSSIDLength as usize)?;
    if bytes.is_empty() || bytes.iter().all(|b| *b == 0) { return None; }
    // Keep the display key injective for opaque SSIDs and literal escape prefixes.
    Some(match std::str::from_utf8(bytes) {
        Ok(s) if !s.starts_with("0x") && !s.chars().any(char::is_control) => s.to_owned(),
        _ => format!("0x{}", bytes.iter().map(|b| format!("{b:02X}")).collect::<String>()),
    })
}
pub(super) fn needs_password(n: &WLAN_AVAILABLE_NETWORK_V2) -> bool {
    n.bSecurityEnabled.as_bool() && n.dot11DefaultAuthAlgorithm != DOT11_AUTH_ALGO_OWE
}
fn select_adapter(rows: &[WLAN_INTERFACE_INFO]) -> Option<WLAN_INTERFACE_INFO> {
    rows.iter().find(|r| r.isState == wlan_interface_state_connected).or_else(|| rows.iter().find(|r| r.isState != wlan_interface_state_not_ready)).or(rows.first()).copied()
}
fn merge(mut nets: Vec<WifiNet>) -> Vec<WifiNet> {
    nets.sort_by(|a, b| a.name.cmp(&b.name).then(b.bars.cmp(&a.bars)));
    nets.dedup_by(|next, first| {
        if next.name != first.name { return false; }
        first.known |= next.known;
        true
    });
    nets.sort_by_key(|n| std::cmp::Reverse(n.bars));
    nets
}
fn connection(connected: bool, attr: Option<WLAN_CONNECTION_ATTRIBUTES>) -> Option<Wifi> {
    (connected || attr.is_some()).then(|| Wifi {
        name: attr.as_ref().and_then(|a| ssid(&a.wlanAssociationAttributes.dot11Ssid)),
        connected: true,
        locked: attr.map(|a| a.wlanSecurityAttributes.bSecurityEnabled.as_bool()),
        ..Default::default()
    })
}
fn rate(old: u64, new: u64, seconds: f64) -> u64 {
    if seconds <= 0. { 0 } else { (new.saturating_sub(old) as f64 / seconds) as u64 }
}
fn should_scan(wifi_on: Option<bool>, ready: bool, next_scan: Option<Instant>, now: Instant) -> bool {
    wifi_on == Some(true) && ready && next_scan.is_none_or(|t| now >= t)
}
#[derive(Default)]
struct Sample {
    adapter: Option<GUID>,
    last: Option<(GUID, Instant, u64, u64)>,
    next_scan: Option<Instant>,
    kept: Option<super::wifi::Kept>,
}
fn read_wifi(wifi_on: Option<bool>, sample: Option<&mut Sample>) -> Option<Wifi> {
    if wifi_on == Some(false) {
        if let Some(s) = sample { *s = Sample::default(); }
        return None;
    }
    let unavailable = |issue| Some(Wifi { issue: Some(issue), ..Default::default() });
    let client = match Wlan::open() {
        Ok(client) => client,
        // The WLAN service is often stopped on PCs without Wi-Fi. That is not a fault to report.
        Err(issue) => return unavailable(if has_wifi_card() { issue } else { WifiIssue::NoAdapter }),
    };
    let Some(a) = client.adapter() else {
        return unavailable(client.1.issue.get().unwrap_or(WifiIssue::NoAdapter));
    };
    let id = a.InterfaceGuid;
    let connected = a.isState == wlan_interface_state_connected;
    let link = if connected { client.current(&id) } else { None };
    let mut current = connection(connected, link);
    if let Some(wifi) = &mut current && wifi.name.is_none() {
        wifi.name = wifi_profile(&id).and_then(|p| p.WlanConnectionProfileDetails().ok()?.GetConnectedSsid().ok())
            .map(|s| s.to_string_lossy()).filter(|s| !s.is_empty());
    }
    let Some(sample) = sample else {
        let mut wifi = current.or_else(|| wifi_on.is_none().then(Wifi::default))?;
        wifi.adapter = Some(id.to_u128());
        return Some(wifi);
    };
    let mut wifi = current.unwrap_or_default();
    wifi.adapter = Some(id.to_u128());
    let now = Instant::now();
    if sample.adapter != Some(id) {
        *sample = Sample { adapter: Some(id), ..Default::default() };
    }
    if connected {
        let (ip, about) = super::wifi::about(&client, &id, link.as_ref(), &mut sample.kept);
        (wifi.ip, wifi.about) = (ip, Some(Box::new(about)));
        let mut row = MIB_IF_ROW2::default();
        // SAFETY: The LUID comes from this adapter and row holds the full result.
        if unsafe { ConvertInterfaceGuidToLuid(&id, &mut row.InterfaceLuid).is_ok() && GetIfEntry2(&mut row).is_ok() }
            && let Some((prev, t, down, up)) = sample.last.replace((id, now, row.InOctets, row.OutOctets))
            && prev == id
        {
            let seconds = now.duration_since(t).as_secs_f64();
            (wifi.down, wifi.up) = (rate(down, row.InOctets, seconds), rate(up, row.OutOctets, seconds));
        }
    } else {
        (sample.last, sample.kept) = (None, None);
    }
    let nets = if client.1.issue.get() == Some(WifiIssue::Location) { vec![] } else { client.networks(&id) };
    if client.1.issue.get().is_none() && should_scan(wifi_on, a.isState != wlan_interface_state_not_ready, sample.next_scan, now) {
        // SAFETY: The WLAN session is live and no filter pointers are passed.
        client.1.check("WlanScan", unsafe { WlanScan(client.0, &id, None, None, None) });
        sample.next_scan = Some(
            sample.next_scan.filter(|t| now.duration_since(*t) < Duration::from_secs(15)).unwrap_or(now) + Duration::from_secs(15),
        );
    }
    wifi.others = merge(
        nets.iter().filter(|n| n.dwFlags & WLAN_AVAILABLE_NETWORK_CONNECTED == 0).filter_map(|n| {
            let name = ssid(&n.dot11Ssid)?;
            (Some(&name) != wifi.name.as_ref()).then(|| WifiNet {
                name,
                bars: wifi_bars(n.wlanSignalQuality),
                known: known(n),
                locked: needs_password(n),
                account: super::wifi::lock(n).is_none(),
            })
        }).collect(),
    );
    wifi.issue = client.1.issue.get();
    Some(wifi)
}

fn kind(code: u32) -> DeviceKind {
    use DeviceKind::*;
    match ((code >> 8) & 31, (code >> 2) & 63) {
        (1, _) => Laptop,
        (2, _) => Phone,
        (4, 5 | 7 | 8 | 10) => Speaker,
        (4, 1 | 2 | 6) => Headphones,
        (4, 12..=16) => Monitor,
        (5, 16..=31) => Keyboard,
        (5, 32..=47) => Mouse,
        (5, 1 | 2) => Gamepad,
        (6, m) if m & 4 != 0 => Monitor,
        _ => Other,
    }
}
const CONNECTED: &str = "System.Devices.Aep.IsConnected";
const CONTAINER: &str = "System.Devices.Aep.ContainerId";
const MAJOR: &str = "System.Devices.Aep.Bluetooth.Cod.Major";
const MINOR: &str = "System.Devices.Aep.Bluetooth.Cod.Minor";
const APPEARANCE: &str = "System.Devices.Aep.Bluetooth.Le.Appearance";
const LIFE: &str = "System.Devices.BatteryLife";
const CHARGING: &str = "System.Devices.ChargingState";
const BATTERY: &str = "{104EA319-6EE2-4701-BD47-8DDBF425BBE5} 2";
/// Các nút PnP của thiết bị Bluetooth. Windows chỉ ghi mức pin của tai nghe vào đây, không ghi vào `AssociationEndpoint`.
const PNP_NODES: &str = r#"System.Devices.DeviceInstanceId:~<"BTHENUM\" OR System.Devices.DeviceInstanceId:~<"BTHLE""#;
fn prop(info: &Info, key: &str) -> Option<IPropertyValue> {
    info.Properties().ok()?.Lookup(&HSTRING::from(key)).ok()?.cast().ok()
}
fn level(info: &Info) -> Option<u8> {
    [BATTERY, LIFE].into_iter().find_map(|key| prop(info, key)?.GetUInt8().ok().filter(|p| *p <= 100))
}

fn device(info: &Info) -> Option<BtDevice> {
    let connected = prop(info, CONNECTED).and_then(|p| p.GetBoolean().ok()).unwrap_or(false);
    let number = |key| prop(info, key).and_then(|p| p.GetUInt16().ok()).unwrap_or_default() as u32;
    let mut ty = kind(number(MAJOR) << 8 | number(MINOR) << 2);
    if ty == DeviceKind::Other {
        ty = match number(APPEARANCE) {
            64 => DeviceKind::Phone,
            128..=191 => DeviceKind::Laptop,
            961 => DeviceKind::Keyboard,
            962 => DeviceKind::Mouse,
            963 | 964 => DeviceKind::Gamepad,
            2112..=2116 => DeviceKind::Headphones,
            _ => DeviceKind::Other,
        };
    }
    let id = match prop(info, CONTAINER).and_then(|p| p.GetGuid().ok()).filter(|g| *g != GUID::zeroed()) {
        Some(g) => format!("{g:?}"),
        None => info.Id().ok()?.to_string_lossy(),
    };
    let battery = level(info);
    Some(BtDevice { id, name: info.Name().ok()?.to_string_lossy(), connected, kind: ty, battery })
}

#[derive(Default)]
struct BtBatch {
    /// Số `DeviceWatcher` chưa xong lượt liệt kê đầu (`EnumerationCompleted`).
    pending: usize,
    dirty: bool,
    flush_at: Option<Instant>,
}
impl BtBatch {
    fn start(&mut self, watchers: usize) { (self.pending, self.dirty, self.flush_at) = (watchers, false, None); }
    fn changed(&mut self, now: Instant) {
        self.dirty = true;
        if self.pending == 0 { self.flush_at.get_or_insert(now + BT_BATCH); }
    }
    fn enumerated(&mut self, now: Instant) {
        if self.pending == 0 { return; }
        self.pending -= 1;
        if self.pending == 0 {
            // Quét xong lượt đầu: phát một bản đầy đủ thay vì phát rỗng khi mới mở trang.
            (self.dirty, self.flush_at) = (true, Some(now));
        }
    }
    fn deadline(&self) -> Option<Instant> { (self.pending == 0 && self.dirty).then_some(self.flush_at).flatten() }
    fn take_flush(&mut self, now: Instant) -> bool {
        if self.pending != 0 || !self.dirty || !self.flush_at.is_some_and(|at| now >= at) { return false; }
        (self.dirty, self.flush_at) = (false, None);
        true
    }
}

fn start_bt_watchers(tx: &Arc<Sender<Job>>, seq: u64) -> Vec<DeviceWatcher> {
    let mut watchers = Vec::new();
    for query in [BluetoothDevice::GetDeviceSelectorFromPairingState(true), BluetoothLEDevice::GetDeviceSelectorFromPairingState(true)].into_iter().flatten() {
        if let Ok(w) = watch_devices(query, DeviceInformationKind::AssociationEndpoint, tx, seq) { watchers.push(w); }
    }
    // Một số trình điều khiển chỉ công bố pin trên nút PnP cùng container.
    let pnp = HSTRING::from(PNP_NODES);
    if let Ok(w) = watch_devices(pnp, DeviceInformationKind::Device, tx, seq) { watchers.push(w); }
    watchers
}

fn watch_devices(query: HSTRING, kind: DeviceInformationKind, tx: &Arc<Sender<Job>>, seq: u64) -> Result<DeviceWatcher> {
    let keys: windows::Foundation::Collections::IIterable<HSTRING> = if kind == DeviceInformationKind::Device {
        vec!["System.Devices.ContainerId", BATTERY]
    } else {
        vec![CONNECTED, CONTAINER, MAJOR, MINOR, APPEARANCE, BATTERY]
    }.into_iter().map(HSTRING::from).collect::<Vec<_>>().into();
    let watcher = Info::CreateWatcherWithKindAqsFilterAndAdditionalProperties(&query, &keys, kind)?;
    let s = Arc::downgrade(tx);
    watcher.Added(&TypedEventHandler::<DeviceWatcher, Info>::new(move |_, info| {
        if let (Some(info), Some(tx)) = (info.as_ref(), s.upgrade()) { let _ = tx.send(Job::Bt(BtEvent(seq, BtChange::Added(info.clone())))); }
        Ok(())
    }))?;
    let s = Arc::downgrade(tx);
    watcher.Updated(&TypedEventHandler::<DeviceWatcher, DeviceInformationUpdate>::new(move |_, ch| {
        if let (Some(ch), Some(tx)) = (ch.as_ref(), s.upgrade()) { let _ = tx.send(Job::Bt(BtEvent(seq, BtChange::Updated(ch.clone())))); }
        Ok(())
    }))?;
    let s = Arc::downgrade(tx);
    watcher.Removed(&TypedEventHandler::<DeviceWatcher, DeviceInformationUpdate>::new(move |_, ch| {
        if let (Some(ch), Some(tx)) = (ch.as_ref(), s.upgrade()) { let _ = tx.send(Job::Bt(BtEvent(seq, BtChange::Removed(ch.clone())))); }
        Ok(())
    }))?;
    let done = Arc::new(AtomicBool::new(false));
    let on_done = || {
        let (s, d) = (Arc::downgrade(tx), done.clone());
        TypedEventHandler::<DeviceWatcher, IInspectable>::new(move |_, _| {
            if !d.swap(true, Ordering::AcqRel) && let Some(tx) = s.upgrade() { let _ = tx.send(Job::Bt(BtEvent(seq, BtChange::Enumerated))); }
            Ok(())
        })
    };
    watcher.EnumerationCompleted(&on_done())?;
    watcher.Stopped(&on_done())?;
    watcher.Start()?;
    Ok(watcher)
}

fn build_bluetooth(list: &[Info], which: ControlPage) -> Vec<BtDevice> {
    let mut out: Vec<BtDevice> = vec![];
    let mut batteries = Vec::new();
    for i in list.iter().filter(|i| i.Kind() == Ok(DeviceInformationKind::Device)) {
        if let Some(level) = prop(i, BATTERY).and_then(|p| p.GetUInt8().ok()).filter(|v| *v <= 100)
            && let Some(id) = prop(i, "System.Devices.ContainerId").and_then(|p| p.GetGuid().ok())
        {
            batteries.push((format!("{id:?}"), level));
        }
    }
    for mut dev in list
        .iter()
        .filter(|i| i.Kind() == Ok(DeviceInformationKind::AssociationEndpoint))
        .filter_map(device)
        .filter(|d| d.connected || which == ControlPage::Bluetooth)
    {
        if let Some((_, level)) = batteries.iter().find(|(id, _)| *id == dev.id) { dev.battery = Some(*level); }
        if let Some(old) = out.iter_mut().find(|d| d.id == dev.id) {
            old.connected |= dev.connected;
            old.battery = old.battery.or(dev.battery);
            if old.kind == DeviceKind::Other { old.kind = dev.kind; }
        } else {
            out.push(dev);
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

fn try_endpoints<T>(items: impl IntoIterator<Item = T>, mut run: impl FnMut(T) -> bool) -> bool {
    let mut ok = false;
    for item in items { if run(item) { ok = true; } }
    ok
}

fn audio_endpoint(enumerator: &IMMDeviceEnumerator, endpoint: &IMMDevice, id: &str, on: bool) -> Result<bool> {
    // SAFETY: Luồng MTA, các đối tượng COM còn sống trong suốt lời gọi; dọn PROPVARIANT và chuỗi adapter_id trước khi trả về.
    unsafe {
        let mut value = endpoint.OpenPropertyStore(STGM_READ)?.GetValue(&PKEY_Device_ContainerId)?;
        let guid = PropVariantToGUID(&value);
        let _ = PropVariantClear(&mut value);
        if !guid.is_ok_and(|g| format!("{g:?}") == id) { return Ok(false); }
        let topology: IDeviceTopology = endpoint.Activate(CLSCTX_ALL, None)?;
        let adapter_id = topology.GetConnector(0)?.GetDeviceIdConnectedTo()?;
        let adapter = enumerator.GetDevice(PCWSTR(adapter_id.0));
        CoTaskMemFree(Some(adapter_id.0.cast()));
        let ks: IKsControl = adapter?.Activate(CLSCTX_ALL, None)?;
        let key = if on { KSPROPERTY_ONESHOT_RECONNECT } else { KSPROPERTY_ONESHOT_DISCONNECT };
        let request = KSIDENTIFIER {
            Anonymous: KSIDENTIFIER_0 {
                Anonymous: KSIDENTIFIER_0_0 { Set: KSPROPSETID_BtAudio, Id: key.0 as u32, Flags: KSPROPERTY_TYPE_GET },
            },
        };
        // Yêu cầu GET một lần, không có dữ liệu trả về.
        ks.KsProperty(&request, size_of::<KSIDENTIFIER>() as u32, ptr::null_mut(), 0, &mut 0)?;
        Ok(true)
    }
}

fn audio(id: &str, on: bool) -> Result<bool> {
    // SAFETY: Luồng MTA, các đối tượng COM còn sống trong vòng lặp.
    unsafe {
        let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let endpoints = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE(DEVICE_STATE_ACTIVE.0 | DEVICE_STATE_UNPLUGGED.0))?;
        Ok(try_endpoints(0..endpoints.GetCount()?, |i| {
            endpoints.Item(i).and_then(|ep| audio_endpoint(&enumerator, &ep, id, on)).unwrap_or(false)
        }))
    }
}

#[derive(Default)]
struct HeadsetTracker {
    ready: bool,
    connected: HashSet<String>,
}

impl HeadsetTracker {
    fn observe(&mut self, devices: &[BtDevice]) -> Vec<(String, Headset)> {
        let current_ids: HashSet<&str> = devices.iter().map(|d| d.id.as_str()).collect();
        self.connected.retain(|id| current_ids.contains(id.as_str()));

        if !self.ready {
            for d in devices {
                if d.connected {
                    self.connected.insert(d.id.clone());
                }
            }
            self.ready = true;
            return Vec::new();
        }

        let mut newly = Vec::new();
        for d in devices {
            if d.connected {
                if self.connected.insert(d.id.clone())
                    && matches!(d.kind, DeviceKind::Headphones | DeviceKind::Speaker)
                {
                    newly.push((d.id.clone(), Headset { name: d.name.clone(), kind: d.kind, battery: d.battery }));
                }
            } else {
                self.connected.remove(&d.id);
            }
        }
        newly
    }
}

mod gatt_battery;

enum HeadsetJob {
    Gatt(gatt_battery::Readings),
    Controller,
    Bt(BtChange),
    Stop,
}

/// Pill chỉ cần sự kiện kết nối. Nguồn pin riêng sống theo nhu cầu của giao diện.
pub(crate) fn batteries(ctx: &crate::widgets::Ctx) -> Box<dyn crate::widgets::Source> {
    Box::new(HeadsetWatcher::start(ctx.emit.clone(), true))
}

impl crate::widgets::Source for HeadsetWatcher {}

struct HeadsetWatcher {
    tx: Option<Sender<HeadsetJob>>,
}

impl HeadsetWatcher {
    fn start(emit: Emit, levels: bool) -> Self {
        let (tx, rx) = mpsc::channel();
        let tx_bg = tx.clone();
        let _ = std::thread::Builder::new()
            .name("headset".into())
            .spawn(move || run_headset_watcher(tx_bg, rx, emit, levels));
        Self { tx: Some(tx) }
    }
}

impl Drop for HeadsetWatcher {
    fn drop(&mut self) {
        // Windows có thể chậm khi dừng watcher. Không chặn luồng giao diện.
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(HeadsetJob::Stop);
        }
    }
}

/// Windows ends the first pass over connected containers only after about ten seconds, although it names them all at
/// once. The first report does not wait for that: what comes later is added like any new device.
fn waits_for_first_pass(kind: DeviceInformationKind) -> bool {
    kind != DeviceInformationKind::DeviceContainer
}

fn watch_headset_devices(
    query: HSTRING,
    kind: DeviceInformationKind,
    tx: &Arc<Sender<HeadsetJob>>,
    levels: bool,
) -> Result<DeviceWatcher> {
    let keys: windows::Foundation::Collections::IIterable<HSTRING> = if kind == DeviceInformationKind::Device {
        vec!["System.Devices.ContainerId", BATTERY, LIFE, CHARGING, "System.Devices.ClassGuid"]
    } else if kind == DeviceInformationKind::DeviceContainer {
        vec![LIFE, CHARGING, "System.Devices.ContainerId", "System.Devices.ClassGuid"]
    } else if levels {
        vec![CONNECTED, CONTAINER, MAJOR, MINOR, APPEARANCE, BATTERY, LIFE, CHARGING]
    } else {
        vec![CONNECTED, CONTAINER, MAJOR, MINOR, APPEARANCE]
    }
    .into_iter()
    .map(HSTRING::from)
    .collect::<Vec<_>>()
    .into();
    let watcher = Info::CreateWatcherWithKindAqsFilterAndAdditionalProperties(&query, &keys, kind)?;
    let s = Arc::downgrade(tx);
    watcher.Added(&TypedEventHandler::<DeviceWatcher, Info>::new(move |_, info| {
        if let (Some(info), Some(tx)) = (info.as_ref(), s.upgrade()) {
            let _ = tx.send(HeadsetJob::Bt(BtChange::Added(info.clone())));
        }
        Ok(())
    }))?;
    let s = Arc::downgrade(tx);
    watcher.Updated(&TypedEventHandler::<DeviceWatcher, DeviceInformationUpdate>::new(move |_, ch| {
        if let (Some(ch), Some(tx)) = (ch.as_ref(), s.upgrade()) {
            let _ = tx.send(HeadsetJob::Bt(BtChange::Updated(ch.clone())));
        }
        Ok(())
    }))?;
    let s = Arc::downgrade(tx);
    watcher.Removed(&TypedEventHandler::<DeviceWatcher, DeviceInformationUpdate>::new(move |_, ch| {
        if let (Some(ch), Some(tx)) = (ch.as_ref(), s.upgrade()) {
            let _ = tx.send(HeadsetJob::Bt(BtChange::Removed(ch.clone())));
        }
        Ok(())
    }))?;
    let done = Arc::new(AtomicBool::new(false));
    let on_done = || {
        let (s, d) = (Arc::downgrade(tx), done.clone());
        TypedEventHandler::<DeviceWatcher, IInspectable>::new(move |_, _| {
            if !d.swap(true, Ordering::AcqRel)
                && let Some(tx) = s.upgrade()
            {
                let _ = tx.send(HeadsetJob::Bt(BtChange::Enumerated));
            }
            Ok(())
        })
    };
    if waits_for_first_pass(kind) {
        watcher.EnumerationCompleted(&on_done())?;
        watcher.Stopped(&on_done())?;
    }
    watcher.Start()?;
    Ok(watcher)
}

/// Mức pin Windows ghi trên nút PnP của thiết bị vừa nối. Chỉ hỏi một lần, để không phải theo dõi nút PnP suốt ngày.
fn saved_level(container: &str) -> Option<u8> {
    let keys: Vec<HSTRING> = ["System.Devices.ContainerId", BATTERY, LIFE].map(HSTRING::from).into();
    let keys: windows::Foundation::Collections::IIterable<HSTRING> = keys.into();
    let op = Info::FindAllAsyncWithKindAqsFilterAndAdditionalProperties(&HSTRING::from(PNP_NODES), &keys, DeviceInformationKind::Device).ok()?;
    op.join().ok()?.into_iter().find_map(|info| {
        let id = prop(&info, "System.Devices.ContainerId")?.GetGuid().ok()?;
        (format!("{id:?}") == container).then(|| level(&info)).flatten()
    })
}

fn connected_batteries(devices: &[Info], paired: &[BtDevice], pads: &mut crate::gamepad::Reader) -> Vec<DeviceBattery> {
    let mut list: Vec<_> = paired.iter().filter(|d| d.connected).map(|d| DeviceBattery {
        id: d.id.clone(), name: d.name.clone(), kind: d.kind, percent: d.battery, level: None, charging: false,
    }).collect();
    for info in devices {
        let endpoint = info.Kind() == Ok(DeviceInformationKind::AssociationEndpoint);
        let property = if endpoint { CONTAINER } else { "System.Devices.ContainerId" };
        let container = prop(info, property).and_then(|v| v.GetGuid().ok()).or_else(|| {
            if info.Kind() != Ok(DeviceInformationKind::DeviceContainer) { return None; }
            let id = info.Id().ok()?.to_string_lossy();
            GUID::try_from(id.trim_matches(['{', '}'])).ok()
        });
        let Some(container) = container.filter(|c| *c != GUID::zeroed()) else { continue };
        let id = format!("{container:?}");
        let charging = prop(info, CHARGING).is_some_and(|v| v.GetUInt8() == Ok(1) || v.GetBoolean() == Ok(true));
        if let Some(d) = list.iter_mut().find(|d| d.id == id) {
            d.charging |= charging;
            d.percent = d.percent.or_else(|| level(info));
            continue;
        }
        if endpoint || paired.iter().any(|d| d.id == id) { continue; }
        // Nút PnP Bluetooth có thể còn lưu phần trăm sau khi ngắt. Chỉ thêm
        // thiết bị ngoài danh sách AEP khi container đang báo kết nối.
        if info.Kind() != Ok(DeviceInformationKind::DeviceContainer) { continue; }
        let Some(percent) = level(info) else { continue };
        let name = info.Name().unwrap_or_default().to_string_lossy();
        if name.is_empty() { continue; }
        let kind = match prop(info, "System.Devices.ClassGuid").and_then(|v| v.GetGuid().ok()).map(|g| g.data1) {
            Some(0x4d36e96b) => DeviceKind::Keyboard,
            Some(0x4d36e96f) => DeviceKind::Mouse,
            Some(0x4d36e96c) => DeviceKind::Headphones,
            _ => DeviceKind::Other,
        };
        list.push(DeviceBattery { id, name, kind, percent: Some(percent), level: None, charging });
    }
    pads.merge_into(&mut list);
    list
}

fn run_headset_watcher(tx: Sender<HeadsetJob>, rx: Receiver<HeadsetJob>, emit: Emit, levels: bool) {
    let Some(_rt) = Runtime::init() else { return };
    let report = |list: Vec<DeviceBattery>| emit(Event::Widget(WidgetData::Machine(Data::BtBatteries(list))));
    if !levels && states(&radios()).bluetooth.is_none() {
        return;
    }
    let tx_shared = Arc::new(tx);
    let mut watchers = Vec::new();
    for query in [
        BluetoothDevice::GetDeviceSelectorFromPairingState(true),
        BluetoothLEDevice::GetDeviceSelectorFromPairingState(true),
    ]
    .into_iter()
    .flatten()
    {
        if let Ok(w) = watch_headset_devices(query, DeviceInformationKind::AssociationEndpoint, &tx_shared, levels) {
            watchers.push(w);
        }
    }
    let mut added = None;
    let mut removed = None;
    let mut hid_watch = None;
    let mut pads = crate::gamepad::Reader::new();
    let mut pending = watchers.len();
    if levels {
        let connected = HSTRING::from("System.Devices.Connected:=System.StructuredQueryType.Boolean#True");
        if let Ok(w) = watch_headset_devices(connected, DeviceInformationKind::DeviceContainer, &tx_shared, true) {
            watchers.push(w);
        }
        let query = HSTRING::from(PNP_NODES);
        if let Ok(w) = watch_headset_devices(query, DeviceInformationKind::Device, &tx_shared, true) {
            watchers.push(w);
            pending += 1;
        }
        let notify = || {
            let tx = Arc::downgrade(&tx_shared);
            windows::Foundation::EventHandler::<Pad>::new(move |_, _| {
                if let Some(tx) = tx.upgrade() { let _ = tx.send(HeadsetJob::Controller); }
                Ok(())
            })
        };
        added = Pad::RawGameControllerAdded(&notify()).ok();
        removed = Pad::RawGameControllerRemoved(&notify()).ok();
        let tx_hid = Arc::downgrade(&tx_shared);
        hid_watch = crate::gamepad::watch_hid(move || {
            if let Some(tx) = tx_hid.upgrade() { let _ = tx.send(HeadsetJob::Controller); }
        });
        if pending == 0 {
            let mut list = Vec::new();
            pads.merge_into(&mut list);
            report(list);
        }
    }

    let mut devices: Vec<Info> = Vec::new();
    let mut tracker = HeadsetTracker::default();
    let mut gatt = gatt_battery::Fallback::default();
    let mut reported = None;
    let mut dirty = false;
    let mut flush_at: Option<Instant> = None;

    loop {
        let next_at = [
            (pending == 0 && dirty).then_some(flush_at).flatten(),
            (levels && pending == 0).then(|| pads.next_poll()).flatten(),
        ]
        .into_iter()
        .flatten()
        .min();
        let msg = match next_at {
            Some(at) => match rx.recv_timeout(at.saturating_duration_since(Instant::now())) {
                Ok(job) => Some(job),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            },
            None => match rx.recv() {
                Ok(job) => Some(job),
                Err(_) => break,
            },
        };
        let now = Instant::now();
        if let Some(job) = msg {
            match job {
                HeadsetJob::Stop => break,
                HeadsetJob::Gatt(readings) => {
                    gatt.complete(readings);
                    dirty = true;
                    flush_at.get_or_insert(now);
                }
                HeadsetJob::Controller => {
                    pads.on_hotplug();
                    dirty = true;
                    flush_at = Some(now + HEADSET_BATCH);
                }
                HeadsetJob::Bt(ev) => match ev {
                    BtChange::Added(info) => {
                        devices.push(info);
                        dirty = true;
                        if pending == 0 {
                            flush_at.get_or_insert(now + HEADSET_BATCH);
                        }
                    }
                    BtChange::Updated(ch) => {
                        if let Some(i) = devices.iter().find(|i| i.Id() == ch.Id()) {
                            let _ = i.Update(&ch);
                            dirty = true;
                            if pending == 0 {
                                flush_at.get_or_insert(now + HEADSET_BATCH);
                            }
                        }
                    }
                    BtChange::Removed(ch) => {
                        let before = devices.len();
                        devices.retain(|i| i.Id() != ch.Id());
                        if devices.len() != before {
                            dirty = true;
                            if pending == 0 {
                                flush_at.get_or_insert(now + HEADSET_BATCH);
                            }
                        }
                    }
                    BtChange::Enumerated => {
                        if pending > 0 {
                            pending -= 1;
                            if pending == 0 {
                                dirty = true;
                                flush_at = Some(now);
                            }
                        }
                    }
                },
            }
        } else if levels && pending == 0 && !dirty && pads.next_poll().is_some_and(|at| now >= at) {
            dirty = true;
            flush_at = Some(now);
        }
        if pending == 0 && dirty && flush_at.is_some_and(|at| Instant::now() >= at) {
            dirty = false;
            flush_at = None;
            let list = build_bluetooth(&devices, ControlPage::Bluetooth);
            if levels {
                let mut on = connected_batteries(&devices, &list, &mut pads);
                gatt.fill(&mut on, &tx_shared);
                emit_if_changed(&mut reported, on, report);
            } else {
                for (id, mut h) in tracker.observe(&list) {
                    h.battery = h.battery.or_else(|| saved_level(&id));
                    emit(Event::Headset(h));
                }
            }
        }
    }

    drop(hid_watch);
    if let Some(token) = added { let _ = Pad::RemoveRawGameControllerAdded(token); }
    if let Some(token) = removed { let _ = Pad::RemoveRawGameControllerRemoved(token); }
    for w in watchers {
        let _ = w.Stop();
    }
    drop(devices);
    drop(tx_shared);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wifi_regression_denied() {
        let fake = |code| {
            let errors = WlanErrors::default();
            errors.check("WlanGetAvailableNetworkList2", code);
            errors.issue.get()
        };
        assert_eq!(fake(5), Some(WifiIssue::Location));
        assert_eq!(fake(0), None);
    }

    #[test]
    fn wifi_errors_are_specific_to_the_operation() {
        for (api, rc, expected) in [
            ("WlanQueryInterface(current)", 5, WifiIssue::Location),
            ("WlanGetNetworkBssList", 5, WifiIssue::Location),
            ("WlanScan", 5, WifiIssue::Location),
            ("WlanEnumInterfaces", 5, WifiIssue::Unavailable),
            ("WlanOpenHandle", 1058, WifiIssue::Service),
            ("WlanGetAvailableNetworkList2", 123456, WifiIssue::Unavailable),
        ] {
            let errors = WlanErrors::default();
            assert!(!errors.check(api, rc));
            assert_eq!(errors.issue.get(), Some(expected));
        }
    }

    #[test]
    fn a_brief_scan_failure_is_not_shown() {
        for api in ["WlanScan", "WlanGetNetworkBssList", "WlanQueryInterface(current)"] {
            let errors = WlanErrors::default();
            assert!(!errors.check(api, 170));
            assert_eq!(errors.issue.get(), None, "{api}");
        }
    }

    #[test]
    fn wifi_regression_service() {
        let errors = WlanErrors::default();
        errors.check("WlanOpenHandle", 1062);
        assert_eq!(errors.issue.get(), Some(WifiIssue::Service));
    }

    #[test]
    fn wifi_regression_identity() {
        let mut id = DOT11_SSID { uSSIDLength: 1, ..Default::default() };
        id.ucSSID[0] = 255;
        let first = ssid(&id);
        id.ucSSID[0] = 254;
        assert!(first != ssid(&id));
    }

    #[test]
    fn wifi_regression_ready_adapter() {
        let mut rows = [WLAN_INTERFACE_INFO::default(); 2];
        rows[0].isState = wlan_interface_state_not_ready;
        rows[1].isState = wlan_interface_state_disconnected;
        assert!(select_adapter(&rows).unwrap().isState == wlan_interface_state_disconnected);
    }

    #[test]
    fn wifi_regression_owe() {
        let n = WLAN_AVAILABLE_NETWORK_V2 { dot11DefaultAuthAlgorithm: DOT11_AUTH_ALGO_OWE, bSecurityEnabled: true.into(), ..Default::default() };
        assert!(!needs_password(&n));
    }
    /// Windows từ chối câu lọc sai mà mã thì chỉ thấy "không có thiết bị nào", nên phải hỏi Windows thật.
    #[test]
    fn windows_accepts_the_device_query() {
        let _rt = Runtime::init();
        let keys: windows::Foundation::Collections::IIterable<HSTRING> = vec![HSTRING::from("System.Devices.DeviceInstanceId")].into();
        let kind = DeviceInformationKind::Device;
        let found = Info::FindAllAsyncWithKindAqsFilterAndAdditionalProperties(&HSTRING::from(PNP_NODES), &keys, kind)
            .and_then(|op| op.join())
            .expect("câu lọc phải hợp lệ");
        for i in found {
            let id = i.Id().unwrap().to_string_lossy();
            assert!(id.starts_with("BTHENUM\\") || id.starts_with("BTHLE"), "nút ngoài Bluetooth");
        }
    }
    #[test]
    fn connected_devices_are_reported_right_after_start() {
        let (tx, rx) = mpsc::channel();
        let _watcher = HeadsetWatcher::start(Arc::new(move |e| {
            if let Event::Widget(WidgetData::Machine(Data::BtBatteries(list))) = e {
                let _ = tx.send(list);
            }
        }), true);
        let list = rx.recv_timeout(Duration::from_secs(5)).expect("phải báo danh sách, kể cả khi trống");
        println!("đang nối {}, báo pin {}", list.len(), list.iter().filter(|d| d.percent.is_some()).count());
        assert!(list.iter().all(|d| d.percent.is_none_or(|p| p <= 100)));
    }
    #[test]
    fn leaving_bluetooth_stops_scan_and_ignores_late_callbacks() {
        let mut s = Session { emit: Arc::new(|_| panic!("không được phát")), memory: Arc::default(), tx: None, w: Watch::default() };
        s.w.page = Some(ControlPage::Bluetooth);
        s.w.scanning = true;
        s.w.scan_seq = 1 << 63;
        s.open(None);
        assert!(!s.w.scanning);
        s.bt_event(BtEvent(1 << 63, BtChange::Enumerated));
        assert!(s.next_deadline().is_none());
    }

    #[test]
    fn bars_from_quality() {
        assert_eq!([0, 24, 25, 50, 75, 100].map(wifi_bars), [1, 1, 2, 3, 4, 4]);
    }
    #[test]
    fn networks_are_merged_by_name_and_sorted() {
        let net = |n: u8, bars, known| WifiNet { name: n.to_string(), bars, known, locked: true, account: false };
        let list = merge(vec![net(1, 1, true), net(2, 3, false), net(1, 4, false)]);
        assert!(list == [net(1, 4, true), net(2, 3, false)]);
    }
    #[test]
    fn kind_from_class_of_device() {
        assert_eq!(kind(0x240418), DeviceKind::Headphones);
        assert_eq!(kind(0x414), DeviceKind::Speaker);
        assert_eq!(kind(0x580), DeviceKind::Mouse);
        assert_eq!(kind(0x540), DeviceKind::Keyboard);
        assert_eq!(kind(0), DeviceKind::Other);
    }
    #[test]
    fn rate_ignores_counter_reset() {
        assert_eq!(rate(90, 10, 2.), 0);
        assert_eq!(rate(10, 90, 2.), 40);
    }
    #[test]
    fn airplane_case_a_user_enables_bt_then_airplane_again() {
        let mut ap = Airplane::default();
        ap.observe(Radios { wifi: Some(true), bluetooth: Some(true) });
        assert_eq!(
            ap.toggle(true, &[(RadioKind::WiFi, true), (RadioKind::Bluetooth, true)]),
            [RadioKind::WiFi, RadioKind::Bluetooth]
        );
        ap.finish_change(Radios { wifi: Some(false), bluetooth: Some(false) });

        // Người dùng bật Bluetooth từ Pilune -> xoá bộ nhớ cũ, bấm Máy bay lần nữa phải tắt được Bluetooth.
        ap.set_radio(RadioKind::Bluetooth, true);
        ap.finish_change(Radios { wifi: Some(false), bluetooth: Some(true) });
        assert_eq!(
            ap.toggle(true, &[(RadioKind::WiFi, false), (RadioKind::Bluetooth, true)]),
            [RadioKind::Bluetooth]
        );
        ap.finish_change(Radios { wifi: Some(false), bluetooth: Some(false) });
        assert_eq!(
            ap.toggle(false, &[(RadioKind::WiFi, false), (RadioKind::Bluetooth, false)]),
            [RadioKind::Bluetooth]
        );
    }
    #[test]
    fn airplane_case_b_manual_wifi_on_off_does_not_restore_bt() {
        let mut ap = Airplane::default();
        ap.observe(Radios { wifi: Some(true), bluetooth: Some(true) });
        assert_eq!(
            ap.toggle(true, &[(RadioKind::WiFi, true), (RadioKind::Bluetooth, true)]),
            [RadioKind::WiFi, RadioKind::Bluetooth]
        );
        ap.finish_change(Radios { wifi: Some(false), bluetooth: Some(false) });

        // Người dùng bật Wi-Fi từ Windows rồi tắt đi -> đã xoá bộ nhớ cũ, tắt máy bay chỉ bật Wi-Fi.
        ap.observe(Radios { wifi: Some(true), bluetooth: Some(false) });
        ap.observe(Radios { wifi: Some(false), bluetooth: Some(false) });
        assert_eq!(
            ap.toggle(false, &[(RadioKind::WiFi, false), (RadioKind::Bluetooth, false)]),
            [RadioKind::WiFi]
        );
    }
    #[test]
    fn airplane_case_c_fallback_when_nothing_saved() {
        let mut ap = Airplane::default();
        assert_eq!(
            ap.toggle(false, &[(RadioKind::WiFi, false), (RadioKind::Bluetooth, false)]),
            [RadioKind::WiFi]
        );
        assert_eq!(ap.toggle(false, &[(RadioKind::Bluetooth, false)]), [RadioKind::Bluetooth]);
        assert!(ap.toggle(false, &[]).is_empty());

        // Đang nhớ Wi-Fi nhưng máy không còn Wi-Fi (rút USB) thì rơi về bật Bluetooth.
        assert_eq!(
            ap.toggle(true, &[(RadioKind::WiFi, true), (RadioKind::Bluetooth, false)]),
            [RadioKind::WiFi]
        );
        ap.finish_change(Radios { wifi: Some(false), bluetooth: Some(false) });
        assert_eq!(ap.toggle(false, &[(RadioKind::Bluetooth, false)]), [RadioKind::Bluetooth]);
    }
    #[test]
    fn airplane_ignores_pilune_own_changes_and_empty_repress() {
        let mut ap = Airplane::default();
        ap.observe(Radios { wifi: Some(true), bluetooth: Some(true) });
        assert_eq!(
            ap.toggle(true, &[(RadioKind::WiFi, true), (RadioKind::Bluetooth, true)]),
            [RadioKind::WiFi, RadioKind::Bluetooth]
        );
        // Trong lúc Pilune mới tắt xong Wi-Fi mà Bluetooth vẫn đang bật, StateChanged tới giữa chừng không được xoá bộ nhớ.
        ap.observe(Radios { wifi: Some(false), bluetooth: Some(true) });
        ap.finish_change(Radios { wifi: Some(false), bluetooth: Some(false) });
        // Không sóng nào đang bật mà gọi Airplane(true) lần nữa thì giữ nguyên bộ nhớ.
        assert!(ap.toggle(true, &[(RadioKind::WiFi, false), (RadioKind::Bluetooth, false)]).is_empty());
        // Thay đổi tắt sóng không được xoá bộ nhớ.
        ap.observe(Radios { wifi: Some(false), bluetooth: Some(false) });
        assert_eq!(
            ap.toggle(false, &[(RadioKind::WiFi, false), (RadioKind::Bluetooth, false)]),
            [RadioKind::WiFi, RadioKind::Bluetooth]
        );
    }
    #[test]
    fn wifi_off_never_scans() {
        let now = Instant::now();
        assert!(!should_scan(Some(false), true, None, now));
        assert!(!should_scan(None, true, None, now));
        assert!(!should_scan(Some(true), false, None, now));
        assert!(should_scan(Some(true), true, None, now));
        assert!(!should_scan(Some(true), true, Some(now + Duration::from_secs(10)), now));
        assert!(should_scan(Some(true), true, Some(now), now));
    }
    #[test]
    fn bt_audio_tries_all_endpoints_and_succeeds_if_later_one_works() {
        let mut tried = Vec::new();
        let ok = try_endpoints([false, true, false], |res| {
            tried.push(res);
            res
        });
        assert!(ok);
        assert_eq!(tried, [false, true, false]);
        assert!(!try_endpoints([false, false], |res| res));
        assert!(!try_endpoints(std::iter::empty::<bool>(), |res| res));
    }
    #[test]
    fn bt_batch_coalesces_200ms_and_waits_for_enumeration() {
        let t0 = Instant::now();
        let mut batch = BtBatch::default();
        // Chuyển trang rồi quay lại: 3 watcher đang quét -> không phát rỗng trước khi quét xong.
        batch.start(3);
        assert!(!batch.take_flush(t0));
        batch.changed(t0 + Duration::from_millis(10));
        assert!(!batch.take_flush(t0 + Duration::from_millis(250)));
        batch.enumerated(t0 + Duration::from_millis(260));
        assert!(!batch.take_flush(t0 + Duration::from_millis(260)));
        batch.enumerated(t0 + Duration::from_millis(270));
        assert!(!batch.take_flush(t0 + Duration::from_millis(270)));
        batch.enumerated(t0 + Duration::from_millis(280));
        assert!(batch.take_flush(t0 + Duration::from_millis(280)));
        assert!(!batch.take_flush(t0 + Duration::from_millis(280)));

        // Gộp thêm, cập nhật, bớt trong 200 ms thành một lần phát.
        let t1 = t0 + Duration::from_secs(1);
        batch.changed(t1);
        batch.changed(t1 + Duration::from_millis(50));
        batch.changed(t1 + Duration::from_millis(120));
        assert!(!batch.take_flush(t1 + Duration::from_millis(199)));
        assert!(batch.take_flush(t1 + BT_BATCH));
        assert!(!batch.take_flush(t1 + BT_BATCH + Duration::from_millis(1)));

        // Máy không có thiết bị nào: không phát rỗng khi đang quét, quét xong thì phát một lần.
        let t2 = t0 + Duration::from_secs(2);
        batch.start(2);
        assert!(!batch.take_flush(t2 + Duration::from_secs(1)));
        batch.enumerated(t2 + Duration::from_millis(20));
        assert!(!batch.take_flush(t2 + Duration::from_millis(20)));
        batch.enumerated(t2 + Duration::from_millis(40));
        assert!(batch.take_flush(t2 + Duration::from_millis(40)));
        assert!(!batch.take_flush(t2 + Duration::from_millis(40)));
    }
    #[test]
    fn emit_skips_unchanged_payload() {
        let mut last = None;
        let mut sent = Vec::new();
        assert!(emit_if_changed(&mut last, 1, |v| sent.push(v)));
        assert!(!emit_if_changed(&mut last, 1, |v| sent.push(v)));
        assert!(emit_if_changed(&mut last, 2, |v| sent.push(v)));
        assert_eq!(sent, [1, 2]);
    }
    #[test]
    fn closed_session_emits_nothing() {
        let (tx, rx) = mpsc::channel();
        let emit: Emit = Arc::new(move |ev| { let _ = tx.send(ev); });
        let s = Session { emit, memory: Arc::default(), tx: None, w: Watch::default() };
        s.emit_changed(|m| &mut m.last_radios, Radios { wifi: Some(true), bluetooth: Some(false) }, Event::Radios);
        s.emit_changed(|m| &mut m.last_wifi, Some(Wifi::default()), Event::Wifi);
        s.emit_changed(|m| &mut m.last_bt, vec![], Event::Bluetooth);
        assert!(rx.try_recv().is_err());
    }
    #[test]
    fn reads_radios_without_hanging() {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _rt = Runtime::init();
            let _ = states(&radios());
            let _ = tx.send(());
        });
        rx.recv_timeout(Duration::from_secs(2)).unwrap();
    }
    #[test]
    fn mta_thread_exits_after_close_and_worker_stays_sta() {
        use windows::Win32::System::Com::{
            COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
        };
        let worker = Worker::start();
        let (tx, rx) = mpsc::channel();
        let radio = Radio::start(&worker, Arc::new(move |ev| { let _ = tx.send(ev); }));
        radio.watch(Some(ControlPage::Main));
        let _ = rx.recv_timeout(Duration::from_secs(5));
        radio.watch(None);
        let deadline = Instant::now() + Duration::from_secs(3);
        while Arc::strong_count(&radio.memory) > 1 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(Arc::strong_count(&radio.memory), 1);

        // Luồng nền dùng chung `"nen"` không bị `Radio` khởi tạo MTA, vẫn khởi tạo STA sạch.
        let (done, wait) = mpsc::channel();
        worker.run(move || {
            // SAFETY: Luồng nền chỉ kiểm tra khởi tạo STA rồi huỷ ngay nếu thành công.
            let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
            if hr.is_ok() {
                // SAFETY: Khớp 1-1 với CoInitializeEx thành công ở trên.
                unsafe { CoUninitialize() };
            }
            let _ = done.send(hr.is_ok());
        });
        assert!(wait.recv_timeout(Duration::from_secs(2)).unwrap());
    }
    #[test]
    fn absent_hardware_and_denied_location() {
        assert_eq!(states(&[]), Radios::default());
        let wifi = connection(true, None);
        assert!(wifi.is_some_and(|v| v.name.is_none()));
        assert!(connection(false, None).is_none());
    }
    #[test]
    fn headset_tracker_skips_initial_and_emits_only_newly_connected_audio() {
        let dev = |id: &str, name: &str, kind, connected, battery| BtDevice {
            id: id.into(),
            name: name.into(),
            kind,
            connected,
            battery,
        };
        let mut tracker = HeadsetTracker::default();

        // Lần chạy đầu: thiết bị đã nối sẵn không được báo.
        let initial = tracker.observe(&[
            dev("1", "AirPods Pro", DeviceKind::Headphones, true, Some(80)),
            dev("2", "Chuột MX", DeviceKind::Mouse, false, Some(60)),
        ]);
        assert!(initial.is_empty());

        // Pin đổi khi vẫn đang kết nối -> không báo lặp lại.
        assert!(tracker.observe(&[
            dev("1", "AirPods Pro", DeviceKind::Headphones, true, Some(75)),
            dev("2", "Chuột MX", DeviceKind::Mouse, true, Some(60)),
        ]).is_empty());

        // Ngắt kết nối rồi nối lại -> báo đúng một lần kèm pin mới nhất.
        assert!(tracker.observe(&[
            dev("1", "AirPods Pro", DeviceKind::Headphones, false, None),
            dev("2", "Chuột MX", DeviceKind::Mouse, true, Some(60)),
        ]).is_empty());
        let again = tracker.observe(&[
            dev("1", "AirPods Pro", DeviceKind::Headphones, true, Some(90)),
            dev("3", "Loa JBL", DeviceKind::Speaker, true, None),
        ]);
        assert_eq!(
            again,
            vec![
                ("1".into(), Headset { name: "AirPods Pro".into(), kind: DeviceKind::Headphones, battery: Some(90) }),
                ("3".into(), Headset { name: "Loa JBL".into(), kind: DeviceKind::Speaker, battery: None }),
            ]
        );
    }
}
