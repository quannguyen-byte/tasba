//! Pin của chuột và bàn phím nối qua đầu thu USB 2.4G. Windows không biết mức pin này nên phải hỏi thẳng thiết bị.
//!
//! Thiết bị chỉ trả lời lúc đang thức, nên chỉ hỏi khi người dùng vừa chạm chuột hoặc phím, và có số rồi thì năm phút
//! sau mới hỏi lại. Mọi câu hỏi đều chỉ đọc.

use pilune_core::t;
use std::ffi::c_void;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use pilune_core::data::DeviceKind;
use pilune_core::msg::{Emit, Event};
use pilune_core::widget::Data as WidgetData;
use pilune_core::widget::machine::{BatteryLevel, Data, DeviceBattery};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_NOTIFY_ACTION, CM_NOTIFY_EVENT_DATA, CM_NOTIFY_FILTER, CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE,
    CM_Register_Notification, CM_Unregister_Notification, CR_SUCCESS, HCMNOTIFICATION,
};
use windows::Win32::Devices::HumanInterfaceDevice::GUID_DEVINTERFACE_HID;

use super::{Ctx, Source, atk};
use crate::hid::{self, Port, Shape};
use crate::idle::still_ms;

/// Có số rồi thì chừng này sau mới hỏi lại.
const FRESH: Duration = Duration::from_secs(300);
/// Thiết bị không trả lời thì chờ chừng này rồi hỏi lại.
const RETRY: Duration = Duration::from_secs(15);
/// Nhịp xem người dùng đã chạm chuột hay phím chưa, chỉ chạy khi có thiết bị tới lượt hỏi.
const TICK: Duration = Duration::from_secs(2);
/// Bàn phím Sonix đo pin theo điện áp, đèn sáng mạnh là số tụt cả chục phần trăm rồi lại lên. Điện áp chỉ có thể sụt chứ
/// không tự tăng, nên số cao nhất trong khoảng này là số sát thật nhất.
const SAG: Duration = Duration::from_secs(30 * 60);
/// Chưa đủ chừng này lần đọc thì hỏi lại sớm.
const SAG_READS: usize = 4;
/// Vừa chạm trong khoảng này thì coi như thiết bị đang thức.
const AWAKE_MS: u32 = 2_500;
/// Một thiết bị có hàng chục nhóm khung, cắm vào là Windows báo từng nhóm một.
const PLUG_SETTLE: Duration = Duration::from_millis(600);
const ANSWER: Duration = Duration::from_millis(400);

enum Job {
    /// Vừa cắm hoặc rút một thiết bị HID.
    Plugged,
    /// Thẻ vừa mở.
    Now,
    Stop,
}

pub(super) struct Receivers {
    tx: Sender<Job>,
    _plug: Option<PlugWatch>,
}

pub(super) fn start(ctx: &Ctx) -> Box<dyn Source> {
    let (tx, rx) = mpsc::channel();
    let emit = ctx.emit.clone();
    let spawned = thread::Builder::new().name("battery-2g4".into()).spawn(move || run(&rx, &emit));
    drop(spawned);
    Box::new(Receivers { _plug: PlugWatch::new(tx.clone()), tx })
}

impl Source for Receivers {
    fn open(&mut self, on: bool) {
        if on {
            let _ = self.tx.send(Job::Now);
        }
    }
}

impl Drop for Receivers {
    fn drop(&mut self) {
        // Không chờ luồng: nó có thể đang đợi một thiết bị ngủ trả lời.
        let _ = self.tx.send(Job::Stop);
    }
}

/// Windows gọi lại mỗi khi cắm hoặc rút thiết bị HID.
struct PlugWatch {
    handle: HCMNOTIFICATION,
    /// Địa chỉ này đang nằm trong tay Windows tới khi huỷ đăng ký.
    _tx: Box<Sender<Job>>,
}

// SAFETY: Handle đăng ký dùng được ở mọi luồng, chỉ huỷ một lần trong `drop`.
unsafe impl Send for PlugWatch {}

impl PlugWatch {
    fn new(tx: Sender<Job>) -> Option<Self> {
        let tx = Box::new(tx);
        let mut filter = CM_NOTIFY_FILTER {
            cbSize: size_of::<CM_NOTIFY_FILTER>() as u32,
            FilterType: CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE,
            ..Default::default()
        };
        filter.u.DeviceInterface.ClassGuid = GUID_DEVINTERFACE_HID;
        let mut handle = HCMNOTIFICATION::default();
        let context: *const Sender<Job> = &*tx;
        // SAFETY: `context` trỏ vào `tx`, sống tới sau khi `drop` huỷ đăng ký.
        let status = unsafe { CM_Register_Notification(&filter, Some(context.cast()), Some(plugged), &mut handle) };
        (status == CR_SUCCESS).then_some(Self { handle, _tx: tx })
    }
}

impl Drop for PlugWatch {
    fn drop(&mut self) {
        // SAFETY: Lời gọi này chờ mọi lần gọi lại đang chạy xong, sau đó `_tx` mới được trả.
        unsafe {
            CM_Unregister_Notification(self.handle);
        }
    }
}

unsafe extern "system" fn plugged(
    _: HCMNOTIFICATION, context: *const c_void, _: CM_NOTIFY_ACTION, _: *const CM_NOTIFY_EVENT_DATA, _: u32,
) -> u32 {
    // SAFETY: `context` là `Sender` của `PlugWatch`, còn sống tới khi huỷ đăng ký xong.
    let tx = unsafe { &*context.cast::<Sender<Job>>() };
    let _ = tx.send(Job::Plugged);
    0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Talk {
    /// Chip Compx trong chuột ATK, VXE, Pulsar, Lamzu…
    Compx,
    /// Chip Sonix trong bàn phím cơ AJAZZ, AULA, M87…
    Sonix,
    /// HID++ của Logitech: một đầu thu có tới sáu thiết bị.
    Logitech,
    LogitechDirect,
    UnifyingShort,
    Standard,
    CloudII,
}

fn direct_logitech(pid: u16) -> bool {
    matches!(pid, 0xC08A | 0xC094 | 0xB012 | 0xB019 | 0xB020 | 0xB023 | 0xB342 | 0xB350 | 0xB35B)
}

fn talk(vid: u16, pid: u16, shape: Shape) -> Option<Talk> {
    match (vid, pid, shape) {
        (0x373B | 0x3554 | 0x3710, _, Shape { page: 0xFF02, usage: 2, input: 17, output: 17 }) => Some(Talk::Compx),
        (0x0C45, 0xFEFE | 0xFDFD, Shape { page: 0xFF60, usage: 0x61, input: 33, output: 33 })
        | (0x05AC, 0x024F, Shape { page: 0xFF60, usage: 0x61, input: 33, output: 33 }) => Some(Talk::Sonix),
        (0x03F0, 0x0696 | 0x018B, Shape { page: 0xFF90, usage: 0x0303, input: 20, output: 52 }) => Some(Talk::CloudII),
        (0x046D, 0xC52B, Shape { page: 0xFF00, usage: 1, input: 7, output: 7 }) => Some(Talk::UnifyingShort),
        (0x046D, _, Shape { page: 0xFF00, usage: 2, input: 20, output: 20 })
        | (0x046D, _, Shape { page: 0xFF43, usage: 0x0302, input: 20, output: 20 }) => match pid {
            0xC500..=0xC5FF => Some(Talk::Logitech),
            _ if direct_logitech(pid) => Some(Talk::LogitechDirect),
            _ => None,
        },
        _ => None,
    }
}

struct Dongle {
    path: String,
    input: u16,
    talk: Talk,
    devices: Vec<DeviceBattery>,
    /// Lần cuối có số.
    read_at: Option<Instant>,
    /// Các số vừa đọc, chỉ cho loại đo theo điện áp.
    recent: Vec<(Instant, u8)>,
    due: Instant,
}

pub(super) fn device_info(emit: &Emit) {
    emit(Event::Widget(WidgetData::Machine(Data::DeviceInfo(hid::diagnostics()))));
}

fn run(rx: &Receiver<Job>, emit: &Emit) {
    let mut dongles = scan(Vec::new());
    let mut headsets = atk::Headsets::default();
    headsets.scan();
    let mut sent = None;
    // Lần đầu hỏi luôn: người dùng thường vừa bật tiện ích.
    let mut force = true;
    loop {
        let force_now = std::mem::take(&mut force);
        for d in &mut dongles {
            if force_now || (d.due <= Instant::now() && still_ms() < AWAKE_MS) {
                d.ask();
            }
        }
        let mut list = merged(&dongles);
        headsets.ask(force_now);
        list.extend(headsets.list());
        if sent.as_ref() != Some(&list) {
            sent = Some(list.clone());
            emit(Event::Widget(WidgetData::Machine(Data::ReceiverBatteries(list))));
        }

        let due = dongles.iter().map(|d| d.due).chain(headsets.due()).min().map(|due| due.saturating_duration_since(Instant::now()).max(TICK));
        let job = match due {
            Some(wait) => rx.recv_timeout(wait),
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match job {
            Ok(Job::Stop) | Err(RecvTimeoutError::Disconnected) => return,
            Ok(Job::Now) => force = true,
            Ok(Job::Plugged) => {
                loop {
                    match rx.recv_timeout(PLUG_SETTLE) {
                        Ok(Job::Stop) => return,
                        Ok(_) => {}
                        Err(_) => break,
                    }
                }
                dongles = scan(dongles);
                headsets.scan();
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

/// Các đầu thu đang cắm. Cái nào còn đó thì giữ nguyên số đã đọc.
fn scan(mut old: Vec<Dongle>) -> Vec<Dongle> {
    let mut out = Vec::new();
    for (path, vid, pid) in hid::list(|_, _| true) {
        if let Some(i) = old.iter().position(|d| d.path == path) {
            out.push(old.swap_remove(i));
            continue;
        }
        let Some((shape, battery)) = hid::inspect(&path) else { continue };
        let Some(talk) = talk(vid, pid, shape).or(battery.as_ref().map(|_| Talk::Standard)) else { continue };
        let devices = match talk {
            Talk::Compx => Some(hid::identity(vid, pid, DeviceKind::Mouse)),
            Talk::Sonix => Some(hid::identity(vid, pid, DeviceKind::Keyboard)),
            Talk::CloudII => Some((DeviceKind::Headphones, "HyperX Cloud II Wireless".into())),
            Talk::Standard => battery,
            Talk::Logitech | Talk::LogitechDirect | Talk::UnifyingShort => None,
        };
        out.push(Dongle {
            path,
            input: shape.input,
            talk,
            devices: devices.into_iter().map(|(kind, name)| DeviceBattery { id: String::new(), name, kind, percent: None, level: None, charging: false }).collect(),
            read_at: None,
            recent: vec![],
            due: Instant::now(),
        });
    }
    out
}

/// Chuột cắm dây sạc hiện thành thiết bị thứ hai cùng tên: chỉ giữ số mới nhất.
fn merged(dongles: &[Dongle]) -> Vec<DeviceBattery> {
    let mut out: Vec<(Option<Instant>, &DeviceBattery)> = Vec::new();
    for (at, d) in dongles.iter().flat_map(|d| d.devices.iter().filter(move |b| d.talk != Talk::Standard || b.percent.is_some()).map(move |b| (d.read_at, b))) {
        match out.iter_mut().find(|(_, o)| o.name == d.name && o.kind == d.kind) {
            Some(same) if at > same.0 => *same = (at, d),
            Some(_) => {}
            None => out.push((at, d)),
        }
    }
    out.into_iter().map(|(_, d)| {
        let mut device = d.clone();
        device.id = format!("hid:{:?}:{}", d.kind, d.name);
        device
    }).collect()
}

impl Dongle {
    fn ask(&mut self) {
        let answered = if self.talk == Talk::Standard {
            let level = hid::read_battery(&self.path);
            let d = &mut self.devices[0];
            d.percent = level.map(|l| l.0);
            d.charging = level.is_some_and(|l| l.1);
            level.is_some()
        } else {
            Port::open(&self.path, self.input).is_some_and(|port| self.read(&port))
        };
        let now = Instant::now();
        if answered {
            self.read_at = Some(now);
        } else {
            for device in &mut self.devices { device.charging = false; }
        }
        let settled = self.talk != Talk::Sonix || self.recent.len() >= SAG_READS;
        self.due = now + if (answered && settled) || self.talk == Talk::Standard { FRESH } else { RETRY };
    }

    fn read(&mut self, port: &Port) -> bool {
        let level = match self.talk {
            Talk::Standard => unreachable!(),
            Talk::CloudII => cloud_level(|request| {
                port.ask(&request, Duration::from_secs(1), |frame| {
                    (frame.len() == 20 && frame[..4] == request[..4]).then(|| [frame[4], frame[7]])
                })
            }),
            Talk::Compx => port.ask(&compx_request(), ANSWER, compx_level),
            Talk::Sonix => port.ask(&sonix_request(), ANSWER, |f| sonix_level(f).map(|p| (p, false))),
            Talk::UnifyingShort => {
                self.devices = (1..=6).filter_map(|slot| legacy_device(slot, |request| {
                    port.ask(&request, ANSWER, |f| {
                        if f.len() != 7 || f[..2] != request[..2] { return None; }
                        if f[2..5] == [0x8F, request[2], request[3]] { return Some(Err(f[5])); }
                        (f[2..4] == request[2..4]).then(|| Ok([f[4], f[5], f[6]]))
                    })
                })).collect();
                // A receiver with only modern peripherals should not trigger rapid retries.
                return true;
            }
            Talk::Logitech | Talk::LogitechDirect => {
                for device in &mut self.devices { device.charging = false; }
                let mut any = false;
                for slot in if self.talk == Talk::LogitechDirect { 255..=255 } else { 1..=6 } {
                    let found = logitech_device(|index, func, params| {
                        port.ask(&logitech_request(slot, index, func, params), ANSWER, |f| {
                            logitech_answer(f, slot, index, func)
                        })
                        .flatten()
                    });
                    let Some(found) = found else { continue };
                    any = true;
                    match self.devices.iter_mut().find(|d| d.name == found.name) {
                        Some(d) => *d = found,
                        None => self.devices.push(found),
                    }
                }
                return any;
            }
        };
        let (Some((mut percent, charging)), Some(d)) = (level, self.devices.first_mut()) else { return false };
        if self.talk == Talk::Sonix {
            percent = steady(&mut self.recent, Instant::now(), percent);
        }
        (d.percent, d.charging) = (Some(percent), charging);
        true
    }
}

// HyperX Cloud II Wireless: level and charger are separate read-only commands.
fn cloud_level(mut ask: impl FnMut([u8; 52]) -> Option<[u8; 2]>) -> Option<(u8, bool)> {
    let mut request = [0; 52];
    request[..4].copy_from_slice(&[6, 0xFF, 0xBB, 2]);
    let [_, percent @ 0..=100] = ask(request)? else { return None };
    request[3] = 3;
    Some((percent, ask(request).is_some_and(|[status, _]| status == 1)))
}

// ---- Compx ----

/// Khung 17 byte: mã khung 8, lệnh 4 hỏi nguồn điện, byte cuối là 0x55 trừ tổng các byte trước.
fn compx_request() -> [u8; 17] {
    let mut f = [0; 17];
    (f[0], f[1]) = (8, 4);
    f[16] = compx_sum(&f);
    f
}

fn compx_sum(frame: &[u8]) -> u8 {
    frame[..16].iter().fold(0x55, |sum: u8, b| sum.wrapping_sub(*b))
}

/// Phần trăm và đang sạc hay không.
fn compx_level(f: &[u8]) -> Option<(u8, bool)> {
    let ok = f.len() == 17 && f[..2] == [8, 4] && f[16] == compx_sum(f) && (1..=100).contains(&f[6]);
    ok.then(|| (f[6], f[7] == 1))
}

// ---- Sonix ----

/// Khung 33 byte: mã khung 0, lệnh `20 01`, byte cuối là tổng các byte trước.
fn sonix_request() -> [u8; 33] {
    let mut f = [0; 33];
    (f[1], f[2], f[32]) = (0x20, 1, 0x21);
    f
}

/// Bàn phím tắt hoặc không ở chế độ 2.4G thì đầu thu trả 0.
fn sonix_level(f: &[u8]) -> Option<u8> {
    let ok = f.len() == 33 && f[..4] == [0, 0x20, 1, 0] && (1..=100).contains(&f[4]);
    ok.then(|| f[4])
}

/// Ghi thêm một lần đọc, trả số cao nhất trong [`SAG`] vừa qua.
fn steady(recent: &mut Vec<(Instant, u8)>, now: Instant, percent: u8) -> u8 {
    recent.retain(|(at, _)| now.saturating_duration_since(*at) < SAG);
    recent.push((now, percent));
    recent.iter().map(|r| r.1).max().unwrap_or(percent)
}

// ---- Logitech ----

/// Số nhận ra câu trả lời của mình giữa câu trả lời cho phần mềm khác.
const SOFTWARE: u8 = 0x0B;

// HID++ 1.0 rejects the protocol version query with INVALID_SUB_ID_COMMAND.
// Only then read the charge register, falling back to coarse levels on older devices.
fn legacy_device(slot: u8, mut ask: impl FnMut([u8; 7]) -> Option<Result<[u8; 3], u8>>) -> Option<DeviceBattery> {
    if ask([0x10, slot, 0, 0x10 | SOFTWARE, 0, 0, 0xA5])? != Err(1) {
        return None;
    }
    let mut read = |reg| ask([0x10, slot, 0x81, reg, 0, 0, 0])?.ok();
    let (percent, level, charging) = match read(0x0D) {
        Some([p @ 0..=100, _, status]) if matches!(status & 0xF0, 0x30 | 0x50 | 0x90) => (Some(p), None, status & 0xF0 == 0x50),
        _ => {
            let [level, state, _] = read(7)?;
            let band = match level {
                1 => BatteryLevel::Empty,
                3 => BatteryLevel::Low,
                5 => BatteryLevel::Medium,
                7 => BatteryLevel::Full,
                _ => return None,
            };
            (None, Some(band), state & 0x23 == 0x21)
        }
    };
    Some(DeviceBattery {
        id: String::new(), name: format!("Logitech Unifying #{slot}"), kind: DeviceKind::Other,
        percent, level, charging,
    })
}

fn logitech_request(slot: u8, index: u8, func: u8, params: [u8; 3]) -> [u8; 20] {
    let mut f = [0; 20];
    f[..4].copy_from_slice(&[0x11, slot, index, func << 4 | SOFTWARE]);
    f[4..7].copy_from_slice(&params);
    f
}

/// `Some(None)` là thiết bị báo lỗi, không cần chờ thêm.
fn logitech_answer(f: &[u8], slot: u8, index: u8, func: u8) -> Option<Option<[u8; 16]>> {
    let call = func << 4 | SOFTWARE;
    if f.len() != 20 || f[0] != 0x11 || (f[1] != slot && !(slot == 255 && f[1] == 0)) {
        return None;
    }
    if f[2..5] == [0xFF, index, call] {
        return Some(None);
    }
    (f[2..4] == [index, call]).then(|| f[4..].try_into().ok())
}

/// Đọc tên và pin của một thiết bị HID++ 2.0. `call(mục, hàm, tham số)` trả 16 byte, hoặc `None` khi im lặng.
fn logitech_device(mut call: impl FnMut(u8, u8, [u8; 3]) -> Option<[u8; 16]>) -> Option<DeviceBattery> {
    let feature = |call: &mut dyn FnMut(u8, u8, [u8; 3]) -> Option<[u8; 16]>, id: u16| {
        let [hi, lo] = id.to_be_bytes();
        call(0, 0, [hi, lo, 0]).map(|r| r[0])
    };
    // Im lặng ngay câu đầu là ô trống hoặc thiết bị đang ngủ.
    let naming = feature(&mut call, 0x0005)?;
    let mut name = String::new();
    let mut kind = DeviceKind::Other;
    if naming != 0 {
        let len = call(naming, 0, [0; 3])?[0];
        while name.len() < usize::from(len) {
            let part = call(naming, 1, [name.len() as u8, 0, 0])?;
            let part = part.iter().take(usize::from(len) - name.len()).take_while(|b| (b' '..=b'~').contains(*b));
            let part: String = part.map(|b| char::from(*b)).collect();
            if part.is_empty() {
                break;
            }
            name.push_str(&part);
        }
        kind = match call(naming, 2, [0; 3])?[0] {
            0 | 2 => DeviceKind::Keyboard,
            3..=5 => DeviceKind::Mouse,
            _ => DeviceKind::Other,
        };
    }
    let mut level = None;
    for (id, func) in [(0x1004, 1), (0x1000, 0), (0x1001, 0)] {
        match feature(&mut call, id)? {
            0 => {}
            index => {
                level = logitech_level(id, call(index, func, [0; 3])?);
                break;
            }
        }
    }
    let name = hid::model(&name).map_or(t!("Thiết bị Logitech", "Logitech device").into(), |m| format!("Logitech {m}"));
    let (percent, level, charging) = level.unwrap_or_default();
    Some(DeviceBattery { id: String::new(), name, kind, percent, level, charging })
}

fn logitech_level(feature: u16, r: [u8; 16]) -> Option<(Option<u8>, Option<BatteryLevel>, bool)> {
    let percent = |p: u8| (1..=100).contains(&p).then_some(p);
    match feature {
        // Unified battery may expose only a coarse level flag.
        0x1004 => {
            let percent = percent(r[0]);
            let band = match (percent, r[1], r[2]) {
                (Some(_), _, _) => None,
                (_, _, 3) | (_, 8, _) => Some(BatteryLevel::Full),
                (_, 4, _) => Some(BatteryLevel::Medium),
                (_, 2, _) => Some(BatteryLevel::Low),
                (_, 1, _) => Some(BatteryLevel::Empty),
                _ => None,
            };
            Some((percent, band, matches!(r[2], 1 | 2 | 4)))
        }
        // Đời cũ: phần trăm, mức kế, trạng thái (1, 2, 4 đang sạc, 3 đầy).
        0x1000 => Some((percent(r[0]).or((r[2] == 3).then_some(100)), None, matches!(r[2], 1 | 2 | 4))),
        // Chỉ báo điện áp.
        0x1001 => Some((Some(li_ion_percent(u16::from_be_bytes([r[0], r[1]]))), None, r[2] & 0x83 == 0x80)),
        _ => None,
    }
}

/// Phần trăm của một viên pin Li-ion theo điện áp lúc đang xả.
fn li_ion_percent(mv: u16) -> u8 {
    const CURVE: [(u16, u8); 13] = [
        (4186, 100), (4067, 90), (3989, 80), (3922, 70), (3859, 60), (3811, 50), (3778, 40), (3751, 30), (3717, 20),
        (3671, 10), (3646, 5), (3579, 2), (3500, 0),
    ];
    let Some(i) = CURVE.iter().position(|(at, _)| mv >= *at) else { return 0 };
    if i == 0 {
        return 100;
    }
    let ((lo_mv, lo), (hi_mv, hi)) = (CURVE[i], CURVE[i - 1]);
    lo + ((u32::from(mv - lo_mv) * u32::from(hi - lo)) / u32::from(hi_mv - lo_mv)) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Đọc từ chuột và bàn phím thật.
    const MOUSE: [u8; 17] = [8, 4, 0, 0, 0, 2, 0x37, 0, 0x0F, 0xBF, 0, 0, 0, 0, 0, 0, 0x42];
    const MOUSE_LINK: [u8; 17] = [8, 3, 0, 0, 0, 1, 1, 0xF2, 0x14, 0x4C, 0, 0, 0, 0, 0, 0, 0xF6];

    fn keyboard(level: u8) -> [u8; 33] {
        let mut f = [0; 33];
        (f[1], f[2], f[4], f[32]) = (0x20, 1, level, 0x21 + level);
        f
    }

    #[test]
    fn compx_reads_level_and_charging_only_from_a_valid_frame() {
        assert_eq!(compx_request()[16], 0x49);
        assert_eq!(compx_level(&MOUSE), Some((55, false)));
        assert_eq!(compx_level(&MOUSE_LINK), None);
        let mut f = MOUSE;
        f[7] = 1;
        assert_eq!(compx_level(&f), None, "sai tổng kiểm");
        f[16] -= 1;
        assert_eq!(compx_level(&f), Some((55, true)));
        assert_eq!(compx_level(&MOUSE[..16]), None);
    }

    #[test]
    fn cloud_reads_only_level_and_charge_state() {
        for status in [0, 1, 2, 255] {
            let level = cloud_level(|q| {
                assert_eq!(q[..3], [6, 255, 187]);
                assert_eq!(q[4..], [0; 48]);
                match q[3] {
                    2 => Some([0, 77]),
                    3 => Some([status, 0]),
                    _ => panic!(),
                }
            });
            assert_eq!(level, Some((77, status == 1)));
        }
        assert_eq!(cloud_level(|_| Some([1, 255])), None);
    }

    #[test]
    fn sonix_reads_level_and_ignores_zero() {
        assert_eq!(sonix_level(&keyboard(0x1B)), Some(27));
        assert_eq!(sonix_level(&keyboard(0)), None);
        assert_eq!(sonix_level(&keyboard(101)), None);
        assert_eq!(sonix_level(&[0; 33]), None);
    }

    /// Số thật của một bàn phím trong vài phút: đèn bật thì tụt, rồi lại lên.
    #[test]
    fn a_sagging_keyboard_keeps_its_highest_recent_level() {
        let (mut recent, start) = (vec![], Instant::now());
        let mut at = |mins: u64, p| steady(&mut recent, start + Duration::from_secs(mins * 60), p);
        assert_eq!([at(0, 8), at(1, 21), at(2, 23), at(3, 22), at(20, 9)], [8, 21, 23, 23, 23]);
        // Tụt thật thì nửa giờ sau số cũng xuống theo.
        assert_eq!([at(33, 19), at(51, 18)], [19, 19]);
        assert_eq!(at(64, 95), 95, "vừa sạc thì lên ngay");
    }

    #[test]
    fn only_the_battery_collection_is_asked() {
        let s = |page, usage, input, output| Shape { page, usage, input, output };
        assert_eq!(talk(0x373B, 0x11FE, s(0xFF02, 2, 17, 17)), Some(Talk::Compx));
        assert_eq!(talk(0x373B, 0x11FE, s(0xFF06, 2, 49, 49)), None);
        assert_eq!(talk(0x0C45, 0xFEFE, s(0xFF60, 0x61, 33, 33)), Some(Talk::Sonix));
        assert_eq!(talk(0x0C45, 0xFEFE, s(0xFF60, 0x61, 65, 65)), None);
        assert_eq!(talk(0x046D, 0xC52B, s(0xFF00, 2, 20, 20)), Some(Talk::Logitech));
        assert_eq!(talk(0x046D, 0xC52B, s(0xFF00, 1, 7, 7)), Some(Talk::UnifyingShort));
        assert_eq!(talk(0x046D, 0xB023, s(0xFF43, 0x0302, 20, 20)), Some(Talk::LogitechDirect));
        assert_eq!(talk(0x046D, 0xC08A, s(0xFF00, 2, 20, 20)), Some(Talk::LogitechDirect));
        assert_eq!(talk(0x046D, 0x0825, s(0xFF00, 2, 20, 20)), None);
        assert_eq!(talk(0x0C45, 0x6366, s(0xFF60, 0x61, 33, 33)), None);
        assert_eq!(talk(0x03F0, 0x0696, s(0xFF90, 0x303, 20, 52)), Some(Talk::CloudII));
        assert_eq!(talk(0x03F0, 0x0696, s(0xFF90, 0x303, 20, 53)), None);
        assert_eq!(talk(0x03F0, 0x0697, s(0xFF90, 0x303, 20, 52)), None);
    }

    /// Một con chuột HID++ 2.0 giả: tên ở mục 3, pin hợp nhất ở mục 6.
    fn fake_mouse(index: u8, func: u8, p: [u8; 3]) -> Option<[u8; 16]> {
        let name = b"G304 Lightspeed Wireless Gaming Mouse";
        let mut r = [0; 16];
        match (index, func) {
            (0, 0) => r[0] = match u16::from_be_bytes([p[0], p[1]]) { 0x0005 => 3, 0x1004 => 6, _ => 0 },
            (3, 0) => r[0] = name.len() as u8,
            (3, 1) => {
                let rest = &name[p[0].into()..];
                let n = rest.len().min(16);
                r[..n].copy_from_slice(&rest[..n]);
            }
            (3, 2) => r[0] = 3,
            (6, 1) => (r[0], r[2]) = (64, 1),
            _ => return None,
        }
        Some(r)
    }

    #[test]
    fn logitech_reads_name_kind_and_battery() {
        let d = logitech_device(fake_mouse).unwrap();
        assert_eq!(d, DeviceBattery { id: String::new(), name: "Logitech G304 Lightspeed".into(), kind: DeviceKind::Mouse, percent: Some(64), level: None, charging: true });
        assert_eq!(logitech_device(|_, _, _| None), None, "ô trống");
        assert_eq!(logitech_level(0x1000, [0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]), Some((Some(100), None, false)));
        assert_eq!([4300, 4186, 3835, 3500, 3000].map(li_ion_percent), [100, 100, 55, 0, 0]);
    }

    #[test]
    fn full_or_faulted_batteries_do_not_show_a_bolt() {
        for feature in [0x1000, 0x1004, 0x1001] {
            let mut reply = [0; 16];
            for state in [0, 1, 2, 3, 4, 5, 6, 0x80, 0x81, 0x82, 0x83] {
                reply[2] = state;
                let expected = if feature == 0x1001 { state == 0x80 } else { matches!(state, 1 | 2 | 4) };
                assert_eq!(logitech_level(feature, reply).unwrap().2, expected);
            }
        }
    }

    #[test]
    fn coarse_levels_are_never_displayed_as_percentages() {
        use BatteryLevel::*;
        for (flag, code, expected) in [(1, 1, Empty), (2, 3, Low), (4, 5, Medium), (8, 7, Full)] {
            let mut data = [0; 16];
            data[1] = flag;
            assert_eq!(logitech_level(0x1004, data), Some((None, Some(expected), false)));
            data[0] = 42;
            assert_eq!(logitech_level(0x1004, data), Some((Some(42), None, false)));
            let d = legacy_device(1, |q| match q[3] {
                0x1B => Some(Err(1)),
                13 => Some(Err(2)),
                7 => Some(Ok([code, 0x21, 0])),
                _ => panic!(),
            }).unwrap();
            assert_eq!((d.percent, d.level, d.charging), (None, Some(expected), true));
        }
    }

    #[test]
    fn legacy_reads_only_after_version_confirmation() {
        assert!(legacy_device(2, |q| { assert_eq!(q[2], 0); Some(Ok([2, 0, 0xA5])) }).is_none());
        for (status, charging) in [(0x30, false), (0x51, true), (0x90, false)] {
            let d = legacy_device(2, |q| match q {
                [0x10, 2, 0, 0x1B, 0, 0, 0xA5] => Some(Err(1)),
                [0x10, 2, 0x81, 13, 0, 0, 0] => Some(Ok([72, 0, status])),
                _ => panic!(),
            }).unwrap();
            assert_eq!((d.percent, d.charging), (Some(72), charging));
        }
    }

    #[test]
    fn logitech_answers_are_matched_to_the_question() {
        let mut f = [0u8; 20];
        f[..5].copy_from_slice(&[0x11, 2, 6, 0x1B, 64]);
        assert_eq!(logitech_answer(&f, 2, 6, 1).unwrap().unwrap()[0], 64);
        assert_eq!(logitech_answer(&f, 1, 6, 1), None);
        f[1] = 0;
        assert!(logitech_answer(&f, 255, 6, 1).is_some());
        f[0] = 0x10;
        assert_eq!(logitech_answer(&f, 255, 6, 1), None);
        assert_eq!(logitech_answer(&f, 2, 6, 0), None);
        f[..5].copy_from_slice(&[0x11, 2, 0xFF, 6, 0x1B]);
        assert_eq!(logitech_answer(&f, 2, 6, 1), Some(None));
    }

    #[test]
    fn a_mouse_on_its_cable_keeps_only_the_newest_number() {
        let now = Instant::now();
        let dongle = |percent, charging, read_at| Dongle {
            path: String::new(),
            input: 17,
            talk: Talk::Compx,
            devices: vec![DeviceBattery { id: String::new(), name: "A9".into(), kind: DeviceKind::Mouse, percent, level: None, charging }],
            read_at,
            recent: vec![],
            due: now,
        };
        let list = merged(&[dongle(Some(20), false, Some(now)), dongle(Some(95), true, Some(now + TICK)), dongle(None, false, None)]);
        assert_eq!(list.len(), 1);
        assert_eq!((list[0].percent, list[0].charging), (Some(95), true));
    }

    /// Hỏi thiết bị thật nếu máy có: danh sách phải về ngay cả khi mọi thứ đang ngủ.
    #[test]
    fn real_receivers_are_listed_right_after_start() {
        let (tx, rx) = mpsc::channel();
        let (stop, jobs) = mpsc::channel();
        let emit: Emit = std::sync::Arc::new(move |e| {
            if let Event::Widget(WidgetData::Machine(Data::ReceiverBatteries(list))) = e {
                let _ = tx.send(list);
            }
        });
        let plug = PlugWatch::new(stop.clone());
        assert!(plug.is_some(), "Windows phải nhận đăng ký báo cắm rút");
        thread::spawn(move || run(&jobs, &emit));
        let list = rx.recv_timeout(Duration::from_secs(10)).expect("phải báo danh sách, kể cả khi trống");
        println!("{list:?}");
        assert!(list.iter().all(|d| !d.name.is_empty() && d.percent.is_none_or(|p| p <= 100)));
        let _ = stop.send(Job::Stop);
    }
}
