//! Gamepad battery detection across Windows Gaming Input, XInput, and read-only HID input reports.
//!
//! Safety rules:
//! - Read-only: never sends output reports, rumble, LED commands, feature reports, or USB handshakes.
//! - Least privilege: HID handles open with `GENERIC_READ` and `FILE_SHARE_READ | FILE_SHARE_WRITE`, bounded by a
//!   short overlapped timeout, and close immediately after reading.
//! - Zero idle cost: no background polling runs when no gamepad is connected, and empty XInput slots are not polled
//!   repeatedly.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use pilune_core::data::DeviceKind;
use pilune_core::t;
use pilune_core::widget::machine::{BatteryLevel, DeviceBattery};
use windows::Foundation::Collections::IVectorView;
use windows::Gaming::Input::RawGameController as Pad;
use windows::System::Power::BatteryStatus;
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_Get_DevNode_PropertyW, CM_Get_Device_Interface_List_SizeW,
    CM_Get_Device_Interface_ListW, CM_Get_Device_Interface_PropertyW, CM_LOCATE_DEVNODE_NORMAL, CM_Locate_DevNodeW,
    CM_NOTIFY_ACTION, CM_NOTIFY_EVENT_DATA, CM_NOTIFY_FILTER, CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE,
    CM_Register_Notification, CM_Unregister_Notification, CR_SUCCESS, HCMNOTIFICATION,
};
use windows::Win32::Devices::HumanInterfaceDevice::GUID_DEVINTERFACE_HID;
use windows::Win32::Devices::Properties::{
    DEVPKEY_Device_BusReportedDeviceDesc, DEVPKEY_Device_ContainerId, DEVPKEY_Device_InstanceId, DEVPROPTYPE,
    DEVPROP_TYPE_GUID, DEVPROP_TYPE_STRING,
};
use windows::Win32::Foundation::{CloseHandle, ERROR_IO_PENDING, GENERIC_READ, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, ReadFile,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::{GUID, HSTRING, PCWSTR, s, w};

/// Batteries drain over hours, so a slow poll is enough and only runs while a gamepad is connected.
const POLL_INTERVAL: Duration = Duration::from_secs(30);
/// Bounded wait for a streaming HID input report (DualSense/DS4 stream every 4 ms, Switch every 15 ms).
const HID_READ_WAIT: Duration = Duration::from_millis(50);
/// Re-probe silent HID paths (such as an unshaken USB Switch controller) less aggressively.
const SILENT_HID_RETRY: Duration = Duration::from_secs(60);

const VID_MICROSOFT: u16 = 0x045E;
const VID_SONY: u16 = 0x054C;
const VID_NINTENDO: u16 = 0x057E;
const VID_VALVE: u16 = 0x28DE;
const PID_STEAM_VIRTUAL: u16 = 0x11FF;

const PID_DS4_V1: u16 = 0x05C4;
const PID_DS4_V2: u16 = 0x09CC;
const PID_DS4_DONGLE: u16 = 0x0BA0;
const PID_DUALSENSE: u16 = 0x0CE6;
const PID_DUALSENSE_EDGE: u16 = 0x0DF2;

const PID_JOYCON_L: u16 = 0x2006;
const PID_JOYCON_R: u16 = 0x2007;
const PID_SWITCH_PRO: u16 = 0x2009;
const PID_JOYCON_GRIP: u16 = 0x200E;

const PS_INPUT_CRC32_SEED: u8 = 0xA1;

const MAX_CONTROLLERS: u32 = 64;
const XUSER_MAX_COUNT: u8 = 4;
const BATTERY_DEVTYPE_GAMEPAD: u8 = 0x00;
const BATTERY_TYPE_DISCONNECTED: u8 = 0x00;
const BATTERY_TYPE_WIRED: u8 = 0x01;
const BATTERY_TYPE_ALKALINE: u8 = 0x02;
const BATTERY_TYPE_NIMH: u8 = 0x03;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct XinputBatteryInfo {
    battery_type: u8,
    battery_level: u8,
}

type XinputBatteryFn = unsafe extern "system" fn(u32, u8, *mut XinputBatteryInfo) -> u32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Reading {
    pub percent: Option<u8>,
    pub level: Option<BatteryLevel>,
    pub charging: bool,
}

impl Reading {
    fn has_value(self) -> bool {
        self.percent.is_some() || self.level.is_some()
    }

    fn merge(self, other: Self) -> Self {
        let percent = self.percent.or(other.percent);
        let level = if percent.is_some() { None } else { self.level.or(other.level) };
        Self { percent, level, charging: self.charging || other.charging }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HidReport {
    Battery(Reading),
    NoBattery,
    Disconnected,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DetectedPad {
    id: String,
    container_id: Option<String>,
    vid: u16,
    pid: u16,
    wireless: bool,
    xinput_slot: Option<u8>,
    name: String,
    reading: Reading,
}

#[derive(Clone, Debug)]
struct HidGamepad {
    path: String,
    vid: u16,
    pid: u16,
    input_len: u16,
    bluetooth: bool,
    xinput: bool,
    xinput_slot: Option<u8>,
    container_id: Option<String>,
    bus_name: Option<String>,
}

#[derive(Default)]
struct XinputTracker {
    active_slots: u8,
    known_xinput_devices: usize,
    rescan: bool,
}

impl XinputTracker {
    fn on_hotplug(&mut self) {
        self.rescan = true;
    }

    /// Queries XInput wireless battery levels without polling empty slots repeatedly.
    fn read_slots(
        &mut self,
        xinput_devices: usize,
        mut query: impl FnMut(u8) -> Option<(u8, u8)>,
    ) -> [(bool, Option<Reading>); 4] {
        let mut out = [(false, None); 4];
        if xinput_devices == 0 {
            self.active_slots = 0;
            self.known_xinput_devices = 0;
            self.rescan = false;
            return out;
        }
        let probe_all = self.rescan || xinput_devices > self.known_xinput_devices || self.active_slots == 0;
        self.known_xinput_devices = xinput_devices;
        self.rescan = false;

        for slot in 0..XUSER_MAX_COUNT {
            let bit = 1u8 << slot;
            if !probe_all && (self.active_slots & bit) == 0 {
                continue;
            }
            match query(slot) {
                Some((kind, raw_level)) if kind != BATTERY_TYPE_DISCONNECTED => {
                    self.active_slots |= bit;
                    out[usize::from(slot)] = (true, parse_xinput_battery(kind, raw_level));
                }
                _ => {
                    self.active_slots &= !bit;
                }
            }
        }
        out
    }
}

struct CachedHid {
    reading: Option<Reading>,
    silent_until: Option<Instant>,
}

/// Reads a WinRT list by index. The iterator of the windows crate calls `GetMany` until it returns nothing, but the
/// controller list of Windows keeps returning the same controllers, so iterating it never ends and fills the memory.
fn items<T: windows::core::RuntimeType + 'static>(list: &IVectorView<T>) -> Vec<T> {
    let count = list.Size().unwrap_or(0).min(MAX_CONTROLLERS);
    (0..count).filter_map(|i| list.GetAt(i).ok()).collect()
}

/// Stateful gamepad battery reader shared across refreshes on the battery watcher thread.
#[derive(Default)]
pub(crate) struct Reader {
    xinput: XinputTracker,
    hid_cache: HashMap<String, CachedHid>,
    last_read: Option<Instant>,
    has_gamepads: bool,
}

impl Reader {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn on_hotplug(&mut self) {
        self.xinput.on_hotplug();
        for entry in self.hid_cache.values_mut() {
            entry.silent_until = None;
        }
    }

    pub fn next_poll(&self) -> Option<Instant> {
        self.has_gamepads.then_some(self.last_read).flatten().map(|t| t + POLL_INTERVAL)
    }

    /// Reads connected gamepads and merges them in-place with connected Bluetooth batteries.
    pub fn merge_into(&mut self, bt_list: &mut Vec<DeviceBattery>) {
        let now = Instant::now();
        let pads = self.detect(now);
        merge_controllers(bt_list, pads);

        self.has_gamepads = bt_list.iter().any(|d| d.kind == DeviceKind::Gamepad);
        self.last_read = self.has_gamepads.then_some(now);
    }

    fn detect(&mut self, now: Instant) -> Vec<DetectedPad> {
        let raw_pads = Pad::RawGameControllers().map(|v| items(&v)).unwrap_or_default();
        let raw_ids: Vec<(u16, u16)> = raw_pads
            .iter()
            .filter_map(|p| Some((p.HardwareVendorId().ok()?, p.HardwareProductId().ok()?)))
            .collect();

        let hid_pads = enumerate_hid_gamepads(&raw_ids, !raw_pads.is_empty());
        let mut live_paths = Vec::new();
        let mut hid_readings: Vec<Option<HidReport>> = Vec::with_capacity(hid_pads.len());
        for h in &hid_pads {
            live_paths.push(h.path.as_str());
            if supports_hid_battery(h.vid, h.pid) {
                let report = self.read_hid_cached(now, h);
                hid_readings.push(Some(report));
            } else {
                hid_readings.push(None);
            }
        }
        self.hid_cache.retain(|k, _| live_paths.contains(&k.as_str()));

        let mut used_hid = vec![false; hid_pads.len()];
        let mut out = Vec::new();
        let mut xinput_candidates = 0usize;

        for pad in &raw_pads {
            let Ok(raw_id) = pad.NonRoamableId() else { continue };
            let raw_id = raw_id.to_string_lossy();
            let vid = pad.HardwareVendorId().unwrap_or(0);
            let pid = pad.HardwareProductId().unwrap_or(0);
            let display = pad.DisplayName().unwrap_or_default().to_string_lossy();
            let report = pad.TryGetBatteryReport().ok();
            let wgi_percent = report.as_ref().and_then(|r| {
                let full = i64::from(r.FullChargeCapacityInMilliwattHours().ok()?.Value().ok()?);
                let left = i64::from(r.RemainingCapacityInMilliwattHours().ok()?.Value().ok()?);
                (full > 0 && (0..=full).contains(&left)).then(|| ((left * 100 + full / 2) / full) as u8)
            });
            let wgi_charging = report.is_some_and(|r| r.Status() == Ok(BatteryStatus::Charging));
            let mut reading = Reading { percent: wgi_percent, level: None, charging: wgi_charging };

            let matched_hid = hid_pads
                .iter()
                .enumerate()
                .find(|(i, h)| !used_hid[*i] && h.vid == vid && h.pid == pid)
                .map(|(i, _)| i);

            let mut container_id = None;
            let mut wireless = pad.IsWireless().unwrap_or(false);
            let mut xinput = vid == VID_MICROSOFT && !(vid == VID_VALVE && pid == PID_STEAM_VIRTUAL);
            let mut xinput_slot = None;
            let mut bus_name = None;

            if let Some(i) = matched_hid {
                used_hid[i] = true;
                let h = &hid_pads[i];
                if matches!(hid_readings[i], Some(HidReport::Disconnected)) {
                    continue;
                }
                if let Some(HidReport::Battery(r)) = hid_readings[i] {
                    reading = reading.merge(r);
                }
                container_id = h.container_id.clone();
                wireless |= h.bluetooth;
                xinput |= h.xinput;
                xinput_slot = h.xinput_slot;
                bus_name = h.bus_name.clone();
            }

            if xinput && !(vid == VID_VALVE && pid == PID_STEAM_VIRTUAL) {
                xinput_candidates += 1;
            }
            let name = friendly_pad_name(vid, pid, &display, bus_name.as_deref());
            out.push(DetectedPad {
                id: format!("pad:{raw_id}"),
                container_id,
                vid,
                pid,
                wireless,
                xinput_slot: xinput.then_some(xinput_slot).flatten(),
                name,
                reading,
            });
        }

        // Include HID gamepads that Windows.Gaming.Input did not expose as RawGameControllers (e.g. Joy-Con).
        for (i, h) in hid_pads.iter().enumerate() {
            if used_hid[i] || matches!(hid_readings[i], Some(HidReport::Disconnected)) {
                continue;
            }
            if !supports_hid_battery(h.vid, h.pid) && !h.xinput {
                continue;
            }
            let reading = match hid_readings[i] {
                Some(HidReport::Battery(r)) => r,
                _ => Reading::default(),
            };
            if h.xinput && !(h.vid == VID_VALVE && h.pid == PID_STEAM_VIRTUAL) {
                xinput_candidates += 1;
            }
            let name = friendly_pad_name(h.vid, h.pid, "", h.bus_name.as_deref());
            out.push(DetectedPad {
                id: format!("pad:{}", h.path),
                container_id: h.container_id.clone(),
                vid: h.vid,
                pid: h.pid,
                wireless: h.bluetooth,
                xinput_slot: h.xinput.then_some(h.xinput_slot).flatten(),
                name,
                reading,
            });
        }

        // Query XInput only when an XInput-capable controller lacks a percentage reading.
        let need_xinput = xinput_candidates > 0
            && out.iter().any(|p| {
                p.reading.percent.is_none()
                    && !(p.vid == VID_VALVE && p.pid == PID_STEAM_VIRTUAL)
                    && (p.xinput_slot.is_some() || p.vid == VID_MICROSOFT)
            });
        if need_xinput {
            let slots = self.xinput.read_slots(xinput_candidates, query_xinput_slot);
            assign_xinput_readings(&mut out, &slots);
        } else if xinput_candidates == 0 {
            let _ = self.xinput.read_slots(0, |_| None);
        }

        out
    }

    fn read_hid_cached(&mut self, now: Instant, h: &HidGamepad) -> HidReport {
        if let Some(cached) = self.hid_cache.get(&h.path)
            && cached.silent_until.is_some_and(|until| now < until)
        {
            return cached.reading.map_or(HidReport::NoBattery, HidReport::Battery);
        }

        match read_hid_battery(&h.path, h.input_len, h.vid, h.pid, h.bluetooth) {
            Some(HidReport::Battery(r)) => {
                self.hid_cache.insert(h.path.clone(), CachedHid { reading: Some(r), silent_until: None });
                HidReport::Battery(r)
            }
            Some(HidReport::Disconnected) => {
                self.hid_cache.remove(&h.path);
                HidReport::Disconnected
            }
            Some(HidReport::NoBattery) => {
                // Minimal report (e.g. Bluetooth report 0x01 / 0x3F): returned fast, no need to back off.
                let prev = self.hid_cache.get(&h.path).and_then(|c| c.reading);
                prev.map_or(HidReport::NoBattery, HidReport::Battery)
            }
            None => {
                // Timed out with zero packets (e.g. unshaken USB Switch Pro): keep any previous reading and back off.
                let prev = self.hid_cache.get(&h.path).and_then(|c| c.reading);
                self.hid_cache.insert(
                    h.path.clone(),
                    CachedHid { reading: prev, silent_until: Some(now + SILENT_HID_RETRY) },
                );
                prev.map_or(HidReport::NoBattery, HidReport::Battery)
            }
        }
    }
}

fn assign_xinput_readings(pads: &mut [DetectedPad], slots: &[(bool, Option<Reading>); 4]) {
    let mut used_slots = [false; 4];

    // First pass: match unique explicit IG_0N slot hints when that slot reported a wireless battery level.
    for slot in 0..4u8 {
        let Some(reading) = slots[usize::from(slot)].1 else { continue };
        let matching: Vec<usize> = pads
            .iter()
            .enumerate()
            .filter(|(_, p)| {
                p.reading.percent.is_none()
                    && !p.reading.has_value()
                    && !(p.vid == VID_VALVE && p.pid == PID_STEAM_VIRTUAL)
                    && p.xinput_slot == Some(slot)
            })
            .map(|(i, _)| i)
            .collect();
        if let [only] = matching.as_slice() {
            pads[*only].reading = pads[*only].reading.merge(reading);
            used_slots[usize::from(slot)] = true;
        }
    }

    // Second pass: assign remaining wireless XInput battery readings in order to remaining wireless XInput pads.
    let mut remaining = slots
        .iter()
        .enumerate()
        .filter(|(i, _)| !used_slots[*i])
        .filter_map(|(_, (_, r))| *r);
    for pad in pads.iter_mut() {
        if pad.reading.has_value() || (pad.vid == VID_VALVE && pad.pid == PID_STEAM_VIRTUAL) {
            continue;
        }
        if (pad.xinput_slot.is_some() || (pad.vid == VID_MICROSOFT && pad.wireless))
            && let Some(r) = remaining.next()
        {
            pad.reading = pad.reading.merge(r);
        }
    }
}

// ---- Hid hotplug notification ----

pub(crate) struct HidWatch {
    handle: HCMNOTIFICATION,
    _on_change: Box<Box<dyn Fn() + Send + Sync>>,
}

// SAFETY: HCMNOTIFICATION handles can be unregistered from any thread and are unregistered once in Drop.
unsafe impl Send for HidWatch {}

impl Drop for HidWatch {
    fn drop(&mut self) {
        // SAFETY: Unregisters the valid notification handle and waits for any in-flight callbacks before _on_change drops.
        unsafe {
            let _ = CM_Unregister_Notification(self.handle);
        }
    }
}

pub(crate) fn watch_hid(on_change: impl Fn() + Send + Sync + 'static) -> Option<HidWatch> {
    let cb: Box<Box<dyn Fn() + Send + Sync>> = Box::new(Box::new(on_change));
    let mut filter = CM_NOTIFY_FILTER {
        cbSize: size_of::<CM_NOTIFY_FILTER>() as u32,
        FilterType: CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE,
        ..Default::default()
    };
    filter.u.DeviceInterface.ClassGuid = GUID_DEVINTERFACE_HID;
    let mut handle = HCMNOTIFICATION::default();
    let context: *const Box<dyn Fn() + Send + Sync> = &*cb;
    // SAFETY: context points to cb on the heap, which stays alive until CM_Unregister_Notification returns in Drop.
    let status = unsafe { CM_Register_Notification(&filter, Some(context.cast()), Some(hid_changed), &mut handle) };
    (status == CR_SUCCESS).then_some(HidWatch { handle, _on_change: cb })
}

unsafe extern "system" fn hid_changed(
    _: HCMNOTIFICATION,
    context: *const c_void,
    _: CM_NOTIFY_ACTION,
    _: *const CM_NOTIFY_EVENT_DATA,
    _: u32,
) -> u32 {
    // SAFETY: context was created from &*cb in watch_hid and outlives all callbacks.
    let cb = unsafe { &*context.cast::<Box<dyn Fn() + Send + Sync>>() };
    cb();
    0
}

// ---- XInput ----

fn xinput_fn() -> Option<XinputBatteryFn> {
    static FN: OnceLock<Option<XinputBatteryFn>> = OnceLock::new();
    *FN.get_or_init(|| {
        for dll_name in [w!("XInput1_4.dll"), w!("xinput1_3.dll")] {
            // SAFETY: Loads the system XInput DLL from System32 for the process lifetime and resolves its C ABI export.
            unsafe {
                let Ok(dll) = LoadLibraryExW(dll_name, None, LOAD_LIBRARY_SEARCH_SYSTEM32) else { continue };
                if let Some(proc) = GetProcAddress(dll, s!("XInputGetBatteryInformation")) {
                    let f: XinputBatteryFn = std::mem::transmute(proc);
                    return Some(f);
                }
            }
        }
        None
    })
}

fn query_xinput_slot(slot: u8) -> Option<(u8, u8)> {
    let get = xinput_fn()?;
    let mut info = XinputBatteryInfo::default();
    // SAFETY: Calls XInputGetBatteryInformation with user index 0..3, gamepad devtype, and valid output struct.
    let code = unsafe { get(u32::from(slot), BATTERY_DEVTYPE_GAMEPAD, &mut info) };
    (code == 0).then_some((info.battery_type, info.battery_level))
}

/// Decodes `XINPUT_BATTERY_INFORMATION` (`Xinput.h`, Microsoft Win32 XInput 1.4):
/// - byte 0 `BatteryType`: `0x00` DISCONNECTED, `0x01` WIRED (no battery, not charging), `0x02` ALKALINE, `0x03` NIMH,
///   `0xFF` UNKNOWN.
/// - byte 1 `BatteryLevel` (valid only for ALKALINE / NIMH): `0x00` EMPTY, `0x01` LOW, `0x02` MEDIUM, `0x03` FULL.
fn parse_xinput_battery(battery_type: u8, battery_level: u8) -> Option<Reading> {
    if !matches!(battery_type, BATTERY_TYPE_ALKALINE | BATTERY_TYPE_NIMH) || battery_type == BATTERY_TYPE_WIRED {
        return None;
    }
    let level = match battery_level {
        0 => BatteryLevel::Empty,
        1 => BatteryLevel::Low,
        2 => BatteryLevel::Medium,
        3 => BatteryLevel::Full,
        _ => return None,
    };
    Some(Reading { percent: None, level: Some(level), charging: false })
}

// ---- Protocol parsers (DualSense, DualShock 4, Switch Pro & Joy-Con) ----
//
// Byte layout sources (all compatible with GPL-3.0-or-later):
// - DualSense / DualSense Edge (`0x054C:0x0CE6`, `0x054C:0x0DF2`):
//   Linux `drivers/hid/hid-playstation.c` (`SPDX-License-Identifier: GPL-2.0-or-later`,
//   `struct dualsense_input_report`, `dualsense_parse_report`) and SDL `SDL_hidapi_ps5.c` (`Zlib`, `PS5StatePacket_t`).
//   `dualsense_input_report` (63 B) places `status[0]` at struct offset 52:
//   - USB report `0x01` (64 B): `[0]` report ID, `[1..64]` body -> `status[0]` at byte 53.
//   - Bluetooth full report `0x31` (78 B): `[0]` report ID, `[1]` BT header, `[2..65]` body -> `status[0]` at byte 54,
//     and `[74..78]` LE IEEE CRC-32 seeded with `0xA1` over `[0..74]`.
//   - Bluetooth minimal report `0x01` (10 B, or zero-padded to 78 B by Windows HID): sticks/buttons only, no battery.
//   - `status[0]`: `bits 3..0` capacity `0..=10` (`min(raw * 10 + 5, 100)`%), `bits 7..4` charging state (`0x0`
//     discharging, `0x1` charging, `0x2` full 100%, `0xA`/`0xB`/`0xF` thermal/voltage/charge errors).
// - DualShock 4 (`0x054C:0x05C4`, `0x054C:0x09CC`, USB wireless adaptor `0x054C:0x0BA0`):
//   Linux `drivers/hid/hid-playstation.c` (`struct dualshock4_input_report_common`, `dualshock4_parse_report`,
//   `dualshock4_dongle_parse_report`) and SDL `SDL_hidapi_ps4.c` (`Zlib`, `PS4StatePacket_t`).
//   `dualshock4_input_report_common` (32 B) places `status[0]` at struct offset 29 and `status[1]` at offset 30:
//   - USB report `0x01` (64 B): `[0]` report ID, `[1..33]` common -> `status[0]` at byte 30, `status[1]` at byte 31
//     (`bit 2` `0x04` = `1` when the `0x0BA0` USB dongle has no controller connected).
//   - Bluetooth full report `0x11` (78 B): `[0]` report ID, `[1..3]` BT header, `[3..35]` common -> `status[0]` at
//     byte 32, and `[74..78]` LE IEEE CRC-32 seeded with `0xA1` over `[0..74]`.
//   - Bluetooth minimal report `0x01` (10 B, or zero-padded to 78 B): no battery.
//   - `status[0]`: `bit 4` (`0x10`) cable state, `bits 3..0` capacity (`0..=10` -> `min(raw * 10 + 5, 100)`%,
//     charging when `cable == 1`; `cable == 1 && raw == 11` -> 100% full; `>= 12` error).
// - Nintendo Switch Pro & Joy-Con (`0x057E:0x2006`, `0x2007`, `0x2009`, `0x200E`):
//   Linux `drivers/hid/hid-nintendo.c` (`SPDX-License-Identifier: GPL-2.0+`, `struct joycon_input_report`,
//   `joycon_parse_battery_status`, `joycon_ctlr_read_handler`).
//   Full input reports `0x21`, `0x30`, `0x31` (>= 49 B): `[0]` report ID, `[1]` timer, `[2]` `bat_con` (`bit 4` `0x10`
//   charging, `bits 7..5` discrete level `0` Empty, `1` Low, `2` Medium, `3` High, `4` Full; `5..=7` invalid).
//   Simple Bluetooth report `0x3F` (12 B) and USB status `0x81` have no battery byte.

fn supports_hid_battery(vid: u16, pid: u16) -> bool {
    matches!(
        (vid, pid),
        (VID_SONY, PID_DUALSENSE | PID_DUALSENSE_EDGE | PID_DS4_V1 | PID_DS4_V2 | PID_DS4_DONGLE)
            | (VID_NINTENDO, PID_JOYCON_L | PID_JOYCON_R | PID_SWITCH_PRO | PID_JOYCON_GRIP)
    )
}

fn ps_crc32(seed: u8, data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in std::iter::once(&seed).chain(data) {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

fn ps_crc32_ok(frame: &[u8]) -> bool {
    if frame.len() < 5 {
        return false;
    }
    let split = frame.len() - 4;
    let expected = u32::from_le_bytes([frame[split], frame[split + 1], frame[split + 2], frame[split + 3]]);
    ps_crc32(PS_INPUT_CRC32_SEED, &frame[..split]) == expected
}

fn parse_dualsense_status(status0: u8) -> Option<Reading> {
    let raw = status0 & 0x0F;
    let state = status0 >> 4;
    match state {
        0x0 if raw <= 10 => Some(Reading { percent: Some((raw * 10 + 5).min(100)), level: None, charging: false }),
        0x1 if raw <= 10 => Some(Reading { percent: Some((raw * 10 + 5).min(100)), level: None, charging: true }),
        0x2 => Some(Reading { percent: Some(100), level: None, charging: false }),
        _ => None,
    }
}

fn parse_dualsense_report(frame: &[u8], bluetooth: bool) -> HidReport {
    let status0 = if !bluetooth {
        if frame.first() != Some(&0x01) || frame.len() != 64 {
            return HidReport::NoBattery;
        }
        frame[53]
    } else {
        // Over Bluetooth, report 0x01 (10 bytes, or zero-padded to 78 bytes on Windows) has no battery field.
        if frame.first() != Some(&0x31) || frame.len() != 78 || !ps_crc32_ok(frame) {
            return HidReport::NoBattery;
        }
        frame[54]
    };
    parse_dualsense_status(status0).map_or(HidReport::NoBattery, HidReport::Battery)
}

fn parse_dualshock4_status(status0: u8) -> Option<Reading> {
    let raw = status0 & 0x0F;
    let cable = (status0 & 0x10) != 0;
    if cable {
        match raw {
            0..=10 => Some(Reading { percent: Some((raw * 10 + 5).min(100)), level: None, charging: true }),
            11 => Some(Reading { percent: Some(100), level: None, charging: false }),
            _ => None,
        }
    } else {
        (raw <= 10).then(|| Reading { percent: Some((raw * 10 + 5).min(100)), level: None, charging: false })
    }
}

fn parse_dualshock4_report(frame: &[u8], bluetooth: bool, dongle: bool) -> HidReport {
    let status0 = if !bluetooth {
        if frame.first() != Some(&0x01) || frame.len() != 64 {
            return HidReport::NoBattery;
        }
        if dongle && (frame[31] & 0x04) != 0 {
            return HidReport::Disconnected;
        }
        frame[30]
    } else {
        // Over Bluetooth, report 0x01 is the minimal report without battery data; full report is 0x11 (78 bytes + CRC).
        if frame.first() != Some(&0x11) || frame.len() != 78 || !ps_crc32_ok(frame) {
            return HidReport::NoBattery;
        }
        frame[32]
    };
    parse_dualshock4_status(status0).map_or(HidReport::NoBattery, HidReport::Battery)
}

fn parse_switch_report(frame: &[u8]) -> HidReport {
    // Only full reports 0x21 / 0x30 / 0x31 (>= 49 bytes) carry the battery/connection byte at offset 2.
    // Simple report 0x3F (12 bytes) and USB status 0x81 have no battery field.
    let Some(&report_id) = frame.first() else { return HidReport::NoBattery };
    if !matches!(report_id, 0x21 | 0x30 | 0x31) || frame.len() < 49 {
        return HidReport::NoBattery;
    }
    let bat_con = frame[2];
    let charging = (bat_con & 0x10) != 0;
    let level = match bat_con >> 5 {
        0 => BatteryLevel::Empty,
        1 => BatteryLevel::Low,
        2 => BatteryLevel::Medium,
        3 => BatteryLevel::High,
        4 => BatteryLevel::Full,
        _ => return HidReport::NoBattery,
    };
    HidReport::Battery(Reading { percent: None, level: Some(level), charging })
}

fn parse_hid_report(vid: u16, pid: u16, bluetooth: bool, frame: &[u8]) -> HidReport {
    match (vid, pid) {
        (VID_SONY, PID_DUALSENSE | PID_DUALSENSE_EDGE) => parse_dualsense_report(frame, bluetooth),
        (VID_SONY, PID_DS4_V1 | PID_DS4_V2) => parse_dualshock4_report(frame, bluetooth, false),
        (VID_SONY, PID_DS4_DONGLE) => parse_dualshock4_report(frame, bluetooth, true),
        (VID_NINTENDO, PID_JOYCON_L | PID_JOYCON_R | PID_SWITCH_PRO | PID_JOYCON_GRIP) => parse_switch_report(frame),
        _ => HidReport::NoBattery,
    }
}

fn is_minimal_bt_report(vid: u16, bluetooth: bool, frame: &[u8]) -> bool {
    matches!(
        (vid, bluetooth, frame.first().copied()),
        (VID_SONY, true, Some(0x01)) | (VID_NINTENDO, _, Some(0x3F | 0x81))
    )
}

// ---- Read-only HID access & PnP metadata ----

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: Handle is exclusively owned by OwnedHandle and closed once on drop.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Opens a HID gamepad interface strictly read-only, reads at most two incoming input frames within `HID_READ_WAIT`,
/// and closes the handle immediately. Returns `None` if no packet arrived before the timeout.
fn read_hid_battery(path: &str, input_len: u16, vid: u16, pid: u16, bluetooth: bool) -> Option<HidReport> {
    let cap = usize::from(input_len).max(78);
    // SAFETY: Opens existing HID device path with GENERIC_READ only and shared read/write access.
    let file = unsafe {
        CreateFileW(
            &HSTRING::from(path),
            GENERIC_READ.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED,
            None,
        )
    }
    .map(OwnedHandle)
    .ok()?;
    // SAFETY: Creates an unnamed manual-reset event owned and closed by OwnedHandle.
    let event = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }.map(OwnedHandle).ok()?;

    let deadline = Instant::now() + HID_READ_WAIT;
    let mut saw_packet = false;
    for _ in 0..2 {
        let Some(left) = deadline.checked_duration_since(Instant::now()) else { break };
        if left.is_zero() {
            break;
        }
        let mut frame = vec![0u8; cap];
        let mut op = OVERLAPPED { hEvent: event.0, ..Default::default() };
        // SAFETY: op and frame live on the stack until GetOverlappedResult(..., true) confirms completion or cancellation.
        let started = unsafe { ReadFile(file.0, Some(&mut frame), None, Some(&mut op)) };
        if let Err(e) = started
            && e.code() != ERROR_IO_PENDING.to_hresult()
        {
            break;
        }
        let mut bytes = 0u32;
        // SAFETY: Waits at most `left` ms, cancels I/O on timeout, and blocks in GetOverlappedResult until kernel releases buffers.
        let ok = unsafe {
            if WaitForSingleObject(event.0, left.as_millis().min(u128::from(u32::MAX)) as u32) != WAIT_OBJECT_0 {
                let _ = CancelIoEx(file.0, Some(&op));
            }
            GetOverlappedResult(file.0, &op, &mut bytes, true).is_ok()
        };
        if !ok || bytes == 0 {
            break;
        }
        saw_packet = true;
        let slice = &frame[..(bytes as usize).min(frame.len())];
        let parsed = parse_hid_report(vid, pid, bluetooth, slice);
        if matches!(parsed, HidReport::Battery(_) | HidReport::Disconnected) {
            return Some(parsed);
        }
        if is_minimal_bt_report(vid, bluetooth, slice) {
            return Some(HidReport::NoBattery);
        }
    }
    saw_packet.then_some(HidReport::NoBattery)
}

fn enumerate_hid_gamepads(raw_ids: &[(u16, u16)], has_raw_pads: bool) -> Vec<HidGamepad> {
    let mut len = 0u32;
    let (class, flags) = (&GUID_DEVINTERFACE_HID, CM_GET_DEVICE_INTERFACE_LIST_PRESENT);
    // SAFETY: Queries the required UTF-16 character count for present HID device interfaces.
    if unsafe { CM_Get_Device_Interface_List_SizeW(&mut len, class, PCWSTR::null(), flags) } != CR_SUCCESS || len == 0 {
        return Vec::new();
    }
    let mut buf = vec![0u16; len as usize];
    // SAFETY: Fills the exact-sized UTF-16 buffer returned by CM_Get_Device_Interface_List_SizeW.
    if unsafe { CM_Get_Device_Interface_ListW(class, PCWSTR::null(), &mut buf, flags) } != CR_SUCCESS {
        return Vec::new();
    }

    let mut out = Vec::new();
    for path in split_multi_sz(&buf) {
        let xinput = is_xinput_path(&path);
        let parsed_ids = parse_hid_ids(&path);
        let maybe_ble_pad = has_raw_pads && parsed_ids.is_none() && is_ble_hid_path(&path);
        let interesting = match parsed_ids {
            Some((vid, pid)) => supports_hid_battery(vid, pid) || xinput || raw_ids.contains(&(vid, pid)),
            None => xinput || maybe_ble_pad,
        };
        if !interesting {
            continue;
        }
        let Some((shape, _)) = crate::hid::inspect(&path) else { continue };
        // Generic Desktop (0x01): Joystick (0x04) or Gamepad (0x05). Never open keyboard, mouse, or audio collections.
        if shape.page != 0x01 || !matches!(shape.usage, 0x04 | 0x05) || shape.input < 8 {
            continue;
        }
        let Some((vid, pid)) = parsed_ids.or_else(|| query_hid_attributes(&path)) else { continue };
        let (instance_id, container_id, bus_name) = hid_node_metadata(&path);
        let bluetooth = is_bluetooth_hid(&path, instance_id.as_deref());
        out.push(HidGamepad {
            xinput_slot: xinput_slot_hint(&path),
            path,
            vid,
            pid,
            input_len: shape.input,
            bluetooth,
            xinput,
            container_id,
            bus_name,
        });
    }
    out
}

fn query_hid_attributes(path: &str) -> Option<(u16, u16)> {
    use windows::Win32::Devices::HumanInterfaceDevice::{HIDD_ATTRIBUTES, HidD_GetAttributes};
    // SAFETY: Access 0 queries metadata without opening read/write channels on the HID collection.
    let file = unsafe {
        CreateFileW(
            &HSTRING::from(path),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED,
            None,
        )
    }
    .map(OwnedHandle)
    .ok()?;
    let mut attrs = HIDD_ATTRIBUTES { Size: size_of::<HIDD_ATTRIBUTES>() as u32, ..Default::default() };
    // SAFETY: Passes valid file handle and initialized HIDD_ATTRIBUTES struct.
    (unsafe { HidD_GetAttributes(file.0, &mut attrs) } != 0).then_some((attrs.VendorID, attrs.ProductID))
}

fn hid_node_metadata(interface_path: &str) -> (Option<String>, Option<String>, Option<String>) {
    let mut buf = [0u16; 260];
    let mut size = size_of_val(&buf) as u32;
    let mut prop_type = DEVPROPTYPE::default();
    // SAFETY: Reads UTF-16 device instance ID of the HID interface into stack buffer `buf`.
    let status = unsafe {
        CM_Get_Device_Interface_PropertyW(
            &HSTRING::from(interface_path),
            &DEVPKEY_Device_InstanceId,
            &mut prop_type,
            Some(buf.as_mut_ptr().cast()),
            &mut size,
            0,
        )
    };
    if status != CR_SUCCESS || prop_type != DEVPROP_TYPE_STRING {
        return (None, None, None);
    }
    let Some(instance_id) = split_multi_sz(&buf[..(size as usize / 2).min(buf.len())]).into_iter().next() else {
        return (None, None, None);
    };

    let mut node = 0u32;
    // SAFETY: Passes NUL-terminated HSTRING instance ID to locate the present DevNode.
    if unsafe { CM_Locate_DevNodeW(&mut node, &HSTRING::from(&instance_id), CM_LOCATE_DEVNODE_NORMAL) } != CR_SUCCESS {
        return (Some(instance_id), None, None);
    }

    let mut guid = GUID::zeroed();
    let mut guid_size = size_of::<GUID>() as u32;
    let mut guid_type = DEVPROPTYPE::default();
    // SAFETY: Reads 16-byte GUID property DEVPKEY_Device_ContainerId into `guid`.
    let container_id = unsafe {
        CM_Get_DevNode_PropertyW(
            node,
            &DEVPKEY_Device_ContainerId,
            &mut guid_type,
            Some((&raw mut guid).cast()),
            &mut guid_size,
            0,
        )
    };
    let container_id = (container_id == CR_SUCCESS
        && guid_type == DEVPROP_TYPE_GUID
        && guid_size as usize == size_of::<GUID>()
        && guid != GUID::zeroed())
    .then(|| format!("{guid:?}"));

    let mut name_buf = [0u16; 256];
    let mut name_size = size_of_val(&name_buf) as u32;
    let mut name_type = DEVPROPTYPE::default();
    // SAFETY: Reads UTF-16 DEVPKEY_Device_BusReportedDeviceDesc into `name_buf`.
    let bus_status = unsafe {
        CM_Get_DevNode_PropertyW(
            node,
            &DEVPKEY_Device_BusReportedDeviceDesc,
            &mut name_type,
            Some(name_buf.as_mut_ptr().cast()),
            &mut name_size,
            0,
        )
    };
    let bus_name = (bus_status == CR_SUCCESS && name_type == DEVPROP_TYPE_STRING)
        .then(|| split_multi_sz(&name_buf[..(name_size as usize / 2).min(name_buf.len())]).into_iter().next())
        .flatten();

    (Some(instance_id), container_id, bus_name)
}

fn split_multi_sz(buf: &[u16]) -> Vec<String> {
    buf.split(|c| *c == 0).filter(|s| !s.is_empty()).map(String::from_utf16_lossy).collect()
}

/// Extracts `(vid, pid)` from USB (`vid_054c&pid_0ce6`), Classic BT (`vid&0002054c_pid&0ce6`), and BLE (`vid&02045e_pid&0b13`) HID paths.
fn parse_hid_ids(path: &str) -> Option<(u16, u16)> {
    let lower = path.to_ascii_lowercase();
    let extract = |prefixes: &[&str]| {
        prefixes.iter().find_map(|prefix| {
            let start = lower.find(prefix)? + prefix.len();
            let hex: String = lower[start..].chars().take(8).take_while(|c| c.is_ascii_hexdigit()).collect();
            (hex.len() >= 4).then(|| u16::from_str_radix(&hex[hex.len() - 4..], 16).ok()).flatten()
        })
    };
    Some((extract(&["vid_", "vid&"])?, extract(&["pid_", "pid&"])?))
}

fn is_ble_hid_path(path: &str) -> bool {
    path.to_ascii_lowercase().contains("{00001812-0000-1000-8000-00805f9b34fb}")
}

fn is_bluetooth_hid(path: &str, instance_id: Option<&str>) -> bool {
    let check = |s: &str| {
        let lower = s.to_ascii_lowercase();
        lower.contains("{00001124-0000-1000-8000-00805f9b34fb}")
            || lower.contains("{00001812-0000-1000-8000-00805f9b34fb}")
            || lower.contains("bth")
    };
    check(path) || instance_id.is_some_and(check)
}

fn is_xinput_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.contains("&ig_") || lower.contains("_ig_")
}

fn xinput_slot_hint(path: &str) -> Option<u8> {
    let lower = path.to_ascii_lowercase();
    for tag in ["&ig_0", "_ig_0"] {
        if let Some(at) = lower.find(tag)
            && let Some(d) = lower.as_bytes().get(at + tag.len())
            && (b'0'..=b'3').contains(d)
        {
            return Some(d - b'0');
        }
    }
    None
}

// ---- Naming & Deduplication ----

fn is_generic_pad_name(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "wireless controller"
            | "controller"
            | "tay cầm"
            | "usb gamepad"
            | "hid-compliant game controller"
            | "bluetooth le xinput compatible input device"
            | "xinput compatible hid device"
    )
}

fn known_model_name(vid: u16, pid: u16) -> Option<&'static str> {
    match (vid, pid) {
        (VID_SONY, PID_DUALSENSE) => Some("DualSense"),
        (VID_SONY, PID_DUALSENSE_EDGE) => Some("DualSense Edge"),
        (VID_SONY, PID_DS4_V1 | PID_DS4_V2 | PID_DS4_DONGLE) => Some("DualShock 4"),
        (VID_NINTENDO, PID_SWITCH_PRO) => Some("Switch Pro Controller"),
        (VID_NINTENDO, PID_JOYCON_L) => Some("Joy-Con (L)"),
        (VID_NINTENDO, PID_JOYCON_R) => Some("Joy-Con (R)"),
        (VID_NINTENDO, PID_JOYCON_GRIP) => Some("Joy-Con Charging Grip"),
        (VID_MICROSOFT, _) => Some("Xbox Wireless Controller"),
        _ => None,
    }
}

fn friendly_pad_name(vid: u16, pid: u16, display: &str, bus_name: Option<&str>) -> String {
    for candidate in [Some(display), bus_name] {
        if let Some(s) = candidate.map(str::trim)
            && !is_generic_pad_name(s)
        {
            return s.to_owned();
        }
    }
    if let Some(model) = known_model_name(vid, pid) {
        return model.to_owned();
    }
    let fallback = display.trim();
    if !fallback.is_empty() {
        return fallback.to_owned();
    }
    t!("Tay cầm", "Controller").into()
}

fn vendor_matches_bt_name(vid: u16, pid: u16, bt_name: &str) -> bool {
    let lower = bt_name.trim().to_ascii_lowercase();
    match (vid, pid) {
        (VID_MICROSOFT, _) => lower.contains("xbox"),
        (VID_SONY, PID_DUALSENSE_EDGE) => lower.contains("dualsense edge") || lower == "wireless controller",
        (VID_SONY, PID_DUALSENSE) => {
            (lower.contains("dualsense") && !lower.contains("edge")) || lower == "wireless controller"
        }
        (VID_SONY, PID_DS4_V1 | PID_DS4_V2) => lower.contains("dualshock") || lower == "wireless controller",
        (VID_NINTENDO, PID_SWITCH_PRO) => lower.contains("pro controller"),
        (VID_NINTENDO, PID_JOYCON_L) => lower.contains("joy-con (l)") || lower.contains("joy-con l"),
        (VID_NINTENDO, PID_JOYCON_R) => lower.contains("joy-con (r)") || lower.contains("joy-con r"),
        _ => false,
    }
}

fn is_joycon_lr_conflict(vid: u16, pid: u16, bt_name: &str) -> bool {
    let lower = bt_name.to_ascii_lowercase();
    (vid == VID_NINTENDO && pid == PID_JOYCON_L && lower.contains("(r)"))
        || (vid == VID_NINTENDO && pid == PID_JOYCON_R && lower.contains("(l)"))
}

fn merge_pad_into_entry(entry: &mut DeviceBattery, pad: &DetectedPad) {
    entry.kind = DeviceKind::Gamepad;
    if is_generic_pad_name(&entry.name) && !is_generic_pad_name(&pad.name) {
        entry.name.clone_from(&pad.name);
    }
    let combined = Reading { percent: entry.percent, level: entry.level, charging: entry.charging }.merge(pad.reading);
    entry.percent = combined.percent;
    entry.level = combined.level;
    entry.charging = combined.charging;
}

/// Merges detected gamepads into the Bluetooth battery list so each physical controller produces a single row.
fn merge_controllers(bt_list: &mut Vec<DeviceBattery>, pads: Vec<DetectedPad>) {
    let mut claimed_bt = vec![false; bt_list.len()];
    let mut unmatched_pads = Vec::new();

    // Pass 1: exact ContainerId (or exact id) match.
    for pad in pads {
        let target_id = pad.container_id.as_deref().unwrap_or(&pad.id);
        if let Some((idx, entry)) = bt_list
            .iter_mut()
            .enumerate()
            .find(|(i, d)| !claimed_bt[*i] && d.id.eq_ignore_ascii_case(target_id))
        {
            claimed_bt[idx] = true;
            merge_pad_into_entry(entry, &pad);
        } else {
            unmatched_pads.push(pad);
        }
    }

    let orphan_wireless_count = unmatched_pads.iter().filter(|p| p.container_id.is_none() && p.wireless).count();

    // Pass 2: fallback match for wireless RawGameControllers without a ContainerId against unclaimed Bluetooth rows.
    for pad in unmatched_pads {
        if pad.container_id.is_none() && pad.wireless {
            let is_bt_row = |d: &DeviceBattery| !d.id.starts_with("pad:") && !d.id.starts_with("hid:");
            let by_name = bt_list.iter().enumerate().position(|(i, d)| {
                !claimed_bt[i]
                    && is_bt_row(d)
                    && matches!(d.kind, DeviceKind::Gamepad | DeviceKind::Other)
                    && !pad.name.trim().is_empty()
                    && d.name.trim().eq_ignore_ascii_case(pad.name.trim())
            });
            let by_vendor = by_name.or_else(|| {
                bt_list.iter().enumerate().position(|(i, d)| {
                    !claimed_bt[i]
                        && is_bt_row(d)
                        && matches!(d.kind, DeviceKind::Gamepad | DeviceKind::Other)
                        && vendor_matches_bt_name(pad.vid, pad.pid, &d.name)
                })
            });
            let by_sole_gamepad = by_vendor.or_else(|| {
                if orphan_wireless_count != 1 {
                    return None;
                }
                let candidates: Vec<usize> = bt_list
                    .iter()
                    .enumerate()
                    .filter(|(i, d)| {
                        !claimed_bt[*i]
                            && is_bt_row(d)
                            && d.kind == DeviceKind::Gamepad
                            && !is_joycon_lr_conflict(pad.vid, pad.pid, &d.name)
                    })
                    .map(|(i, _)| i)
                    .collect();
                (candidates.len() == 1).then(|| candidates[0])
            });

            if let Some(idx) = by_sole_gamepad {
                claimed_bt[idx] = true;
                merge_pad_into_entry(&mut bt_list[idx], &pad);
                continue;
            }
        }

        let percent = pad.reading.percent;
        let level = if percent.is_some() { None } else { pad.reading.level };
        bt_list.push(DeviceBattery {
            id: pad.container_id.unwrap_or(pad.id),
            name: pad.name,
            kind: DeviceKind::Gamepad,
            percent,
            level,
            charging: pad.reading.charging,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_collections::{IIterable, IIterable_Impl, IIterator, IIterator_Impl, IVectorView_Impl};
    use windows::core::{Ref, Result, implement};

    /// Like the controller list of Windows: `GetMany` never moves forward.
    #[implement(IVectorView<i32>, IIterable<i32>)]
    struct Stuck;
    #[implement(IIterator<i32>)]
    struct StuckIter;

    impl IIterable_Impl<i32> for Stuck_Impl {
        fn First(&self) -> Result<IIterator<i32>> { Ok(StuckIter.into()) }
    }
    impl IVectorView_Impl<i32> for Stuck_Impl {
        fn GetAt(&self, i: u32) -> Result<i32> { Ok(i as i32 + 7) }
        fn Size(&self) -> Result<u32> { Ok(2) }
        fn IndexOf(&self, _: Ref<i32>, _: &mut u32) -> Result<bool> { Ok(false) }
        fn GetMany(&self, _: u32, _: &mut [i32]) -> Result<u32> { Ok(0) }
    }
    impl IIterator_Impl<i32> for StuckIter_Impl {
        fn Current(&self) -> Result<i32> { Ok(7) }
        fn HasCurrent(&self) -> Result<bool> { Ok(true) }
        fn MoveNext(&self) -> Result<bool> { Ok(true) }
        fn GetMany(&self, out: &mut [i32]) -> Result<u32> {
            out[..2].copy_from_slice(&[7, 8]);
            Ok(2)
        }
    }

    #[test]
    fn a_list_that_never_ends_is_read_once() {
        let list: IVectorView<i32> = Stuck.into();
        assert_eq!(list.clone().into_iter().take(1000).count(), 1000, "the list must reproduce the endless iterator");
        assert_eq!(items(&list), [7, 8]);
    }

    fn stamp_ps_crc(frame: &mut [u8]) {
        let split = frame.len() - 4;
        let crc = ps_crc32(PS_INPUT_CRC32_SEED, &frame[..split]).to_le_bytes();
        frame[split..].copy_from_slice(&crc);
    }

    #[test]
    fn ps_crc32_matches_ieee_test_vector_and_detects_corruption() {
        assert_eq!(ps_crc32(b'1', b"23456789"), 0xCBF4_3926);
        let mut report = [0u8; 78];
        report[0] = 0x31;
        report[54] = 0x16;
        stamp_ps_crc(&mut report);
        assert!(ps_crc32_ok(&report));
        report[54] ^= 0x01;
        assert!(!ps_crc32_ok(&report));
        assert!(!ps_crc32_ok(&report[..4]));
    }

    #[test]
    fn xinput_maps_four_wireless_levels_and_rejects_wired_as_not_charging() {
        assert_eq!(
            parse_xinput_battery(BATTERY_TYPE_ALKALINE, 0),
            Some(Reading { percent: None, level: Some(BatteryLevel::Empty), charging: false })
        );
        assert_eq!(
            parse_xinput_battery(BATTERY_TYPE_NIMH, 1),
            Some(Reading { percent: None, level: Some(BatteryLevel::Low), charging: false })
        );
        assert_eq!(
            parse_xinput_battery(BATTERY_TYPE_ALKALINE, 2),
            Some(Reading { percent: None, level: Some(BatteryLevel::Medium), charging: false })
        );
        assert_eq!(
            parse_xinput_battery(BATTERY_TYPE_NIMH, 3),
            Some(Reading { percent: None, level: Some(BatteryLevel::Full), charging: false })
        );
        // Wired (1), disconnected (0), unknown (0xFF), or out-of-range level must never fake percentage or charging.
        assert_eq!(parse_xinput_battery(BATTERY_TYPE_WIRED, 3), None);
        assert_eq!(parse_xinput_battery(BATTERY_TYPE_DISCONNECTED, 2), None);
        assert_eq!(parse_xinput_battery(0xFF, 2), None);
        assert_eq!(parse_xinput_battery(BATTERY_TYPE_NIMH, 4), None);
    }

    #[test]
    fn xinput_tracker_skips_empty_slots_between_hotplugs() {
        let mut tracker = XinputTracker::default();
        let mut queried = Vec::new();

        // No XInput devices -> zero XInput calls.
        tracker.read_slots(0, |s| {
            queried.push(s);
            None
        });
        assert!(queried.is_empty());

        // First discovery with 1 device probes 0..4 once, finds slot 0 connected (medium NiMH).
        let res = tracker.read_slots(1, |s| {
            queried.push(s);
            (s == 0).then_some((BATTERY_TYPE_NIMH, 2))
        });
        assert_eq!(queried, [0, 1, 2, 3]);
        assert_eq!(res[0].1, Some(Reading { percent: None, level: Some(BatteryLevel::Medium), charging: false }));

        // Subsequent poll with 1 device ONLY queries active slot 0, skipping empty slots 1..=3.
        queried.clear();
        let res2 = tracker.read_slots(1, |s| {
            queried.push(s);
            (s == 0).then_some((BATTERY_TYPE_NIMH, 1))
        });
        assert_eq!(queried, [0]);
        assert_eq!(res2[0].1, Some(Reading { percent: None, level: Some(BatteryLevel::Low), charging: false }));

        // Hotplug event triggers a one-time re-probe of 0..4.
        queried.clear();
        tracker.on_hotplug();
        tracker.read_slots(1, |s| {
            queried.push(s);
            (s == 2).then_some((BATTERY_TYPE_ALKALINE, 3))
        });
        assert_eq!(queried, [0, 1, 2, 3]);

        // Next poll only queries slot 2.
        queried.clear();
        tracker.read_slots(1, |s| {
            queried.push(s);
            (s == 2).then_some((BATTERY_TYPE_ALKALINE, 3))
        });
        assert_eq!(queried, [2]);
    }

    #[test]
    fn dualsense_and_edge_parse_usb_and_bt_charging_full_errors_short_and_truncated() {
        for pid in [PID_DUALSENSE, PID_DUALSENSE_EDGE] {
            // USB discharging (level 7 -> 75%) and charging (level 4 -> 45%).
            let mut usb = [0u8; 64];
            usb[0] = 0x01;
            usb[53] = 0x07;
            assert_eq!(
                parse_hid_report(VID_SONY, pid, false, &usb),
                HidReport::Battery(Reading { percent: Some(75), level: None, charging: false })
            );
            usb[53] = 0x14;
            assert_eq!(
                parse_hid_report(VID_SONY, pid, false, &usb),
                HidReport::Battery(Reading { percent: Some(45), level: None, charging: true })
            );
            // USB full (status 0x2 -> 100%, not charging).
            usb[53] = 0x2A;
            assert_eq!(
                parse_hid_report(VID_SONY, pid, false, &usb),
                HidReport::Battery(Reading { percent: Some(100), level: None, charging: false })
            );
            // USB charging errors (0xA thermal/voltage, 0xB temp, 0xF error, 0x0C no reading).
            for bad in [0xA5, 0xB3, 0xF0, 0x0C] {
                usb[53] = bad;
                assert_eq!(parse_hid_report(VID_SONY, pid, false, &usb), HidReport::NoBattery);
            }
            // Truncated USB report.
            assert_eq!(parse_hid_report(VID_SONY, pid, false, &usb[..63]), HidReport::NoBattery);
            assert_eq!(parse_hid_report(VID_SONY, pid, false, &[]), HidReport::NoBattery);

            // Bluetooth minimal report 0x01 (both raw 10-byte and Windows 78-byte zero-padded) has no battery.
            let mut bt_short_10 = [0u8; 10];
            bt_short_10[0] = 0x01;
            assert_eq!(parse_hid_report(VID_SONY, pid, true, &bt_short_10), HidReport::NoBattery);
            let mut bt_short_padded = [0u8; 78];
            bt_short_padded[0] = 0x01;
            assert_eq!(parse_hid_report(VID_SONY, pid, true, &bt_short_padded), HidReport::NoBattery);

            // Bluetooth full report 0x31 with valid CRC32 at offset 54.
            let mut bt = [0u8; 78];
            bt[0] = 0x31;
            bt[54] = 0x18; // charging, 85%
            stamp_ps_crc(&mut bt);
            assert_eq!(
                parse_hid_report(VID_SONY, pid, true, &bt),
                HidReport::Battery(Reading { percent: Some(85), level: None, charging: true })
            );
            // Bad CRC or truncated BT report rejected.
            let mut bad_crc = bt;
            bad_crc[10] ^= 0xFF;
            assert_eq!(parse_hid_report(VID_SONY, pid, true, &bad_crc), HidReport::NoBattery);
            assert_eq!(parse_hid_report(VID_SONY, pid, true, &bt[..77]), HidReport::NoBattery);
        }
    }

    #[test]
    fn dualshock4_parses_usb_bt_dongle_charging_full_errors_short_and_truncated() {
        // USB wired charging (cable bit 0x10 | level 3 -> 35%, charging).
        let mut usb = [0u8; 64];
        usb[0] = 0x01;
        usb[30] = 0x13;
        assert_eq!(
            parse_hid_report(VID_SONY, PID_DS4_V2, false, &usb),
            HidReport::Battery(Reading { percent: Some(35), level: None, charging: true })
        );
        // USB full (cable bit 0x10 | 11 -> 100%, not charging).
        usb[30] = 0x10 | 11;
        assert_eq!(
            parse_hid_report(VID_SONY, PID_DS4_V1, false, &usb),
            HidReport::Battery(Reading { percent: Some(100), level: None, charging: false })
        );
        // USB charge errors 14 and 15.
        for err in [0x10 | 14, 0x10 | 15, 12] {
            usb[30] = err;
            assert_eq!(parse_hid_report(VID_SONY, PID_DS4_V2, false, &usb), HidReport::NoBattery);
        }
        // DS4 USB Wireless Adaptor with disconnected bit (frame[31] & 0x04 != 0).
        usb[30] = 0x05;
        usb[31] = 0x04;
        assert_eq!(parse_hid_report(VID_SONY, PID_DS4_DONGLE, false, &usb), HidReport::Disconnected);
        usb[31] = 0x00;
        assert_eq!(
            parse_hid_report(VID_SONY, PID_DS4_DONGLE, false, &usb),
            HidReport::Battery(Reading { percent: Some(55), level: None, charging: false })
        );
        // Truncated USB report.
        assert_eq!(parse_hid_report(VID_SONY, PID_DS4_V2, false, &usb[..32]), HidReport::NoBattery);

        // Bluetooth minimal report 0x01 (10-byte and 78-byte padded) has no battery.
        let mut bt_min = [0u8; 78];
        bt_min[0] = 0x01;
        assert_eq!(parse_hid_report(VID_SONY, PID_DS4_V2, true, &bt_min[..10]), HidReport::NoBattery);
        assert_eq!(parse_hid_report(VID_SONY, PID_DS4_V2, true, &bt_min), HidReport::NoBattery);

        // Bluetooth full report 0x11 (status0 at byte 32 + CRC32).
        let mut bt = [0u8; 78];
        bt[0] = 0x11;
        bt[1] = 0xC0;
        bt[32] = 0x06; // wireless discharging, 65%
        stamp_ps_crc(&mut bt);
        assert_eq!(
            parse_hid_report(VID_SONY, PID_DS4_V2, true, &bt),
            HidReport::Battery(Reading { percent: Some(65), level: None, charging: false })
        );
        // Bluetooth while charging from wall adapter (cable bit 0x10 set over BT!).
        bt[32] = 0x19;
        stamp_ps_crc(&mut bt);
        assert_eq!(
            parse_hid_report(VID_SONY, PID_DS4_V2, true, &bt),
            HidReport::Battery(Reading { percent: Some(95), level: None, charging: true })
        );
        assert_eq!(parse_hid_report(VID_SONY, PID_DS4_V2, true, &bt[..50]), HidReport::NoBattery);
    }

    #[test]
    fn switch_pro_and_joycon_parse_full_reports_and_ignore_simple_or_truncated() {
        for pid in [PID_SWITCH_PRO, PID_JOYCON_L, PID_JOYCON_R] {
            // Simple Bluetooth report 0x3F (12 bytes) has no battery byte.
            let mut simple = [0u8; 12];
            simple[0] = 0x3F;
            simple[2] = 0x80;
            assert_eq!(parse_hid_report(VID_NINTENDO, pid, true, &simple), HidReport::NoBattery);

            // USB response 0x81 has no battery byte.
            let mut usb_resp = [0u8; 64];
            usb_resp[0] = 0x81;
            assert_eq!(parse_hid_report(VID_NINTENDO, pid, false, &usb_resp), HidReport::NoBattery);

            // Full IMU report 0x30 (49 bytes): discrete levels 0..=4 without fabricated percentages.
            let mut full = [0u8; 49];
            full[0] = 0x30;
            for (code, expected) in [
                (0u8, BatteryLevel::Empty),
                (1, BatteryLevel::Low),
                (2, BatteryLevel::Medium),
                (3, BatteryLevel::High),
                (4, BatteryLevel::Full),
            ] {
                full[2] = (code << 5) | 0x10;
                assert_eq!(
                    parse_hid_report(VID_NINTENDO, pid, true, &full),
                    HidReport::Battery(Reading { percent: None, level: Some(expected), charging: true })
                );
                full[2] = code << 5;
                assert_eq!(
                    parse_hid_report(VID_NINTENDO, pid, true, &full),
                    HidReport::Battery(Reading { percent: None, level: Some(expected), charging: false })
                );
            }

            // Invalid level 5..=7 or truncated full report (< 49 bytes) rejected.
            full[2] = 5 << 5;
            assert_eq!(parse_hid_report(VID_NINTENDO, pid, true, &full), HidReport::NoBattery);
            full[2] = 4 << 5;
            assert_eq!(parse_hid_report(VID_NINTENDO, pid, true, &full[..48]), HidReport::NoBattery);
        }
    }

    #[test]
    fn hid_path_parser_handles_usb_bt_classic_ble_and_xinput_ig() {
        let usb = r"\\?\hid#vid_054c&pid_0ce6&mi_03#7&1a2b3c&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        assert_eq!(parse_hid_ids(usb), Some((0x054C, 0x0CE6)));
        assert!(!is_bluetooth_hid(usb, None));
        assert!(!is_xinput_path(usb));

        let bt_classic = r"\\?\hid#{00001124-0000-1000-8000-00805f9b34fb}_vid&0002054c_pid&09cc#8&112233&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        assert_eq!(parse_hid_ids(bt_classic), Some((0x054C, 0x09CC)));
        assert!(is_bluetooth_hid(bt_classic, None));

        let ble_xbox = r"\\?\hid#{00001812-0000-1000-8000-00805f9b34fb}_dev_vid&02045e_pid&0b13_rev&0509_aa&ig_02#9&4455&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        assert_eq!(parse_hid_ids(ble_xbox), Some((0x045E, 0x0B13)));
        assert!(is_bluetooth_hid(ble_xbox, None));
        assert!(is_xinput_path(ble_xbox));
        assert_eq!(xinput_slot_hint(ble_xbox), Some(2));
    }

    #[test]
    fn merge_deduplicates_bt_and_raw_game_controller_while_keeping_two_controllers_separate() {
        // Case 1: Bluetooth reports percentage via GATT/PnP (82%), RawGameController has mismatched generic name and XInput level.
        let cid = "11111111-2222-3333-4444-555555555555";
        let mut bt = vec![DeviceBattery {
            id: cid.into(),
            name: "Xbox Wireless Controller".into(),
            kind: DeviceKind::Other,
            percent: Some(82),
            level: None,
            charging: false,
        }];
        merge_controllers(
            &mut bt,
            vec![DetectedPad {
                id: "pad:wgi-1".into(),
                container_id: Some(cid.into()),
                vid: VID_MICROSOFT,
                pid: 0x0B13,
                wireless: true,
                xinput_slot: Some(0),
                name: "Bluetooth LE XINPUT compatible input device".into(),
                reading: Reading { percent: None, level: Some(BatteryLevel::High), charging: false },
            }],
        );
        assert_eq!(bt.len(), 1);
        assert_eq!(bt[0].name, "Xbox Wireless Controller");
        assert_eq!(bt[0].kind, DeviceKind::Gamepad);
        assert_eq!((bt[0].percent, bt[0].level), (Some(82), None));

        // Case 2: Bluetooth AEP has no battery reading, orphan wireless RawGameController (no ContainerId) supplies XInput level.
        let mut bt2 = vec![DeviceBattery {
            id: cid.into(),
            name: "Xbox Wireless Controller".into(),
            kind: DeviceKind::Gamepad,
            percent: None,
            level: None,
            charging: false,
        }];
        merge_controllers(
            &mut bt2,
            vec![DetectedPad {
                id: "pad:wgi-2".into(),
                container_id: None,
                vid: VID_MICROSOFT,
                pid: 0x02FD,
                wireless: true,
                xinput_slot: Some(0),
                name: "Controller (Xbox One For Windows)".into(),
                reading: Reading { percent: None, level: Some(BatteryLevel::Low), charging: false },
            }],
        );
        assert_eq!(bt2.len(), 1);
        assert_eq!((bt2[0].percent, bt2[0].level), (None, Some(BatteryLevel::Low)));

        // Case 3: Joy-Con (L) and Joy-Con (R) stay two distinct rows and never collapse onto each other.
        let mut bt3 = vec![
            DeviceBattery {
                id: "AAAA0000-0000-0000-0000-000000000001".into(),
                name: "Joy-Con (L)".into(),
                kind: DeviceKind::Gamepad,
                percent: None,
                level: None,
                charging: false,
            },
            DeviceBattery {
                id: "AAAA0000-0000-0000-0000-000000000002".into(),
                name: "Joy-Con (R)".into(),
                kind: DeviceKind::Gamepad,
                percent: None,
                level: None,
                charging: false,
            },
        ];
        merge_controllers(
            &mut bt3,
            vec![
                DetectedPad {
                    id: "pad:jcl".into(),
                    container_id: None,
                    vid: VID_NINTENDO,
                    pid: PID_JOYCON_L,
                    wireless: true,
                    xinput_slot: None,
                    name: "Joy-Con (L)".into(),
                    reading: Reading { percent: None, level: Some(BatteryLevel::Full), charging: false },
                },
                DetectedPad {
                    id: "pad:jcr".into(),
                    container_id: None,
                    vid: VID_NINTENDO,
                    pid: PID_JOYCON_R,
                    wireless: true,
                    xinput_slot: None,
                    name: "Joy-Con (R)".into(),
                    reading: Reading { percent: None, level: Some(BatteryLevel::Low), charging: true },
                },
            ],
        );
        assert_eq!(bt3.len(), 2);
        assert_eq!((bt3[0].level, bt3[0].charging), (Some(BatteryLevel::Full), false));
        assert_eq!((bt3[1].level, bt3[1].charging), (Some(BatteryLevel::Low), true));

        // Case 4: Two identical DualSense controllers (both named "DualSense Wireless Controller"):
        // Controller A over Bluetooth (ContainerId A, 85%) + Controller B over Bluetooth (ContainerId B, 35% charging)
        // + a third wired USB DualSense (ContainerId C, 55% charging). Each merges with its own HID/WGI node into
        // exactly one row -> 3 physical controllers = 3 rows, despite identical names.
        let cid_a = "BBBB0000-0000-0000-0000-00000000000A";
        let cid_b = "BBBB0000-0000-0000-0000-00000000000B";
        let cid_c = "BBBB0000-0000-0000-0000-00000000000C";
        let mut same_model_bt = vec![
            DeviceBattery {
                id: cid_a.into(),
                name: "DualSense Wireless Controller".into(),
                kind: DeviceKind::Gamepad,
                percent: None,
                level: None,
                charging: false,
            },
            DeviceBattery {
                id: cid_b.into(),
                name: "DualSense Wireless Controller".into(),
                kind: DeviceKind::Gamepad,
                percent: None,
                level: None,
                charging: false,
            },
        ];
        merge_controllers(
            &mut same_model_bt,
            vec![
                DetectedPad {
                    id: "pad:ds-a".into(),
                    container_id: Some(cid_a.into()),
                    vid: VID_SONY,
                    pid: PID_DUALSENSE,
                    wireless: true,
                    xinput_slot: None,
                    name: "Wireless Controller".into(),
                    reading: Reading { percent: Some(85), level: None, charging: false },
                },
                DetectedPad {
                    id: "pad:ds-b".into(),
                    container_id: Some(cid_b.into()),
                    vid: VID_SONY,
                    pid: PID_DUALSENSE,
                    wireless: true,
                    xinput_slot: None,
                    name: "Wireless Controller".into(),
                    reading: Reading { percent: Some(35), level: None, charging: true },
                },
                DetectedPad {
                    id: "pad:ds-usb".into(),
                    container_id: Some(cid_c.into()),
                    vid: VID_SONY,
                    pid: PID_DUALSENSE,
                    wireless: false,
                    xinput_slot: None,
                    name: "DualSense Wireless Controller".into(),
                    reading: Reading { percent: Some(55), level: None, charging: true },
                },
            ],
        );
        assert_eq!(same_model_bt.len(), 3);
        assert_eq!((same_model_bt[0].id.as_str(), same_model_bt[0].percent, same_model_bt[0].charging), (cid_a, Some(85), false));
        assert_eq!((same_model_bt[1].id.as_str(), same_model_bt[1].percent, same_model_bt[1].charging), (cid_b, Some(35), true));
        assert_eq!((same_model_bt[2].id.as_str(), same_model_bt[2].percent, same_model_bt[2].charging), (cid_c, Some(55), true));

        // Case 5: Two identical Xbox controllers over Bluetooth even when ContainerId is missing on WGI nodes:
        // claimed_bt ensures they pair 1-to-1 with the two Bluetooth rows instead of collapsing onto the first row.
        let mut two_xbox = vec![
            DeviceBattery {
                id: "CCCC0000-0000-0000-0000-000000000001".into(),
                name: "Xbox Wireless Controller".into(),
                kind: DeviceKind::Gamepad,
                percent: None,
                level: None,
                charging: false,
            },
            DeviceBattery {
                id: "CCCC0000-0000-0000-0000-000000000002".into(),
                name: "Xbox Wireless Controller".into(),
                kind: DeviceKind::Gamepad,
                percent: None,
                level: None,
                charging: false,
            },
        ];
        merge_controllers(
            &mut two_xbox,
            vec![
                DetectedPad {
                    id: "pad:xb1".into(),
                    container_id: None,
                    vid: VID_MICROSOFT,
                    pid: 0x0B13,
                    wireless: true,
                    xinput_slot: Some(0),
                    name: "Xbox Wireless Controller".into(),
                    reading: Reading { percent: None, level: Some(BatteryLevel::Low), charging: false },
                },
                DetectedPad {
                    id: "pad:xb2".into(),
                    container_id: None,
                    vid: VID_MICROSOFT,
                    pid: 0x0B13,
                    wireless: true,
                    xinput_slot: Some(1),
                    name: "Xbox Wireless Controller".into(),
                    reading: Reading { percent: None, level: Some(BatteryLevel::Full), charging: false },
                },
            ],
        );
        assert_eq!(two_xbox.len(), 2);
        assert_eq!(two_xbox[0].level, Some(BatteryLevel::Low));
        assert_eq!(two_xbox[1].level, Some(BatteryLevel::Full));
    }

    #[test]
    #[ignore = "Measure gamepad battery poll cost when idle"]
    fn perf_poll_gamepad_batteries() {
        use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
        // SAFETY: Test thread initializes MTA and balances RoUninitialize before exit.
        let ro = unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok();
        let mut reader = Reader::new();
        let mut sample = Vec::new();
        reader.merge_into(&mut sample);
        eprintln!("controllers={} next_poll_active={}", sample.len(), reader.next_poll().is_some());
        crate::worker::measure_poll("gamepad_merge", 6, 200, || {
            let mut list = Vec::new();
            reader.merge_into(&mut list);
            list
        });
        if ro {
            // SAFETY: Matches successful RoInitialize on this thread.
            unsafe { RoUninitialize() };
        }
    }
}
