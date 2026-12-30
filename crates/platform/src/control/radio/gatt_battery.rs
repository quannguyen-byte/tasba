//! Battery Service fallback with one off-thread read batch at a time.
use super::{
    DeviceBattery, DeviceInformationKind, DeviceKind, Duration, HSTRING, Info, Instant, prop,
};
use std::collections::HashMap;
use windows::{
    Devices::{
        Bluetooth::{BluetoothCacheMode, GenericAttributeProfile::*},
        Enumeration::{DeviceAccessInformation, DeviceAccessStatus},
    },
    Storage::Streams::DataReader,
};

const CONTAINER: &str = "System.Devices.ContainerId";

use super::{HeadsetJob, Runtime, Sender};

pub(super) type Readings = HashMap<String, Option<u8>>;

#[derive(Default)]
pub(super) struct Fallback {
    cache: HashMap<String, (Instant, Option<u8>)>,
    busy: bool,
}

impl Fallback {
    pub(super) fn complete(&mut self, readings: Readings) {
        self.busy = false;
        for (id, value) in readings {
            // Disconnected devices and devices now reporting through PnP lost their entry.
            if let Some(entry) = self.cache.get_mut(&id) {
                *entry = (Instant::now(), value);
            }
        }
    }

    pub(super) fn fill(&mut self, connected: &mut [DeviceBattery], tx: &Sender<HeadsetJob>) {
        self.schedule(connected, tx, read_batch);
    }

    fn schedule(
        &mut self,
        connected: &mut [DeviceBattery],
        tx: &Sender<HeadsetJob>,
        read: impl FnOnce(&mut Readings) + Send + 'static,
    ) {
        let missing = |d: &DeviceBattery| {
            d.percent.is_none()
                && match d.kind {
                    // XInput only knows four levels, so a paired gamepad still asks for its percentage.
                    DeviceKind::Gamepad => !d.id.starts_with("pad:"),
                    DeviceKind::Mouse
                    | DeviceKind::Keyboard
                    | DeviceKind::Headphones
                    | DeviceKind::Other => d.level.is_none(),
                    _ => false,
                }
        };
        self.cache.retain(|id, (at, _)| {
            at.elapsed() < Duration::from_secs(300)
                && connected.iter().any(|d| d.id == *id && missing(d))
        });
        let mut pending = Readings::new();
        for d in connected.iter_mut().filter(|d| missing(d)) {
            if let Some((_, level)) = self.cache.get(&d.id) {
                d.percent = *level;
                if level.is_some() {
                    d.level = None;
                }
            } else if !self.busy {
                pending.insert(d.id.clone(), None);
                self.cache.insert(d.id.clone(), (Instant::now(), None));
            }
        }
        if pending.is_empty() {
            return;
        }
        let tx = tx.clone();
        self.busy = std::thread::Builder::new()
            .name("battery-gatt".into())
            .spawn(move || {
                read(&mut pending);
                let _ = tx.send(HeadsetJob::Gatt(pending));
            })
            .is_ok();
    }
}

fn read_batch(pending: &mut Readings) {
    let Some(_rt) = Runtime::init() else { return };
    let Ok(services) = services() else { return };
    for info in services {
        let Some(id) = prop(&info, CONTAINER).and_then(|v| v.GetGuid().ok()) else {
            continue;
        };
        if let Some(value) = pending.get_mut(&format!("{id:?}"))
            && value.is_none()
        {
            *value = read(&info);
        }
    }
}

fn services() -> windows::core::Result<windows::Devices::Enumeration::DeviceInformationCollection> {
    let query = GattDeviceService::GetDeviceSelectorFromUuid(GattServiceUuids::Battery()?)?;
    let keys: windows::Foundation::Collections::IIterable<HSTRING> =
        vec![HSTRING::from(CONTAINER)].into();
    Info::FindAllAsyncWithKindAqsFilterAndAdditionalProperties(
        &query,
        &keys,
        DeviceInformationKind::DeviceInterface,
    )?
    .join()
}

fn read(info: &Info) -> Option<u8> {
    let id = info.Id().ok()?;
    if DeviceAccessInformation::CreateFromId(&id)
        .ok()?
        .CurrentStatus()
        .ok()?
        != DeviceAccessStatus::Allowed
    {
        return None;
    }
    let service = GattDeviceService::FromIdAsync(&id).ok()?.join().ok()?;
    let result = level(&service);
    let _ = service.Close();
    result
}

fn level(service: &GattDeviceService) -> Option<u8> {
    let uuid = GattCharacteristicUuids::BatteryLevel().ok()?;
    let result = service
        .GetCharacteristicsForUuidWithCacheModeAsync(uuid, BluetoothCacheMode::Cached)
        .ok()?
        .join()
        .ok()?;
    if result.Status().ok()? != GattCommunicationStatus::Success {
        return None;
    }
    let characteristic = result.Characteristics().ok()?.GetAt(0).ok()?;
    if !characteristic
        .CharacteristicProperties()
        .ok()?
        .contains(GattCharacteristicProperties::Read)
    {
        return None;
    }
    let reading = characteristic
        .ReadValueWithCacheModeAsync(BluetoothCacheMode::Uncached)
        .ok()?
        .join()
        .ok()?;
    if reading.Status().ok()? != GattCommunicationStatus::Success {
        return None;
    }
    let buffer = reading.Value().ok()?;
    if buffer.Length().ok()? != 1 {
        return None;
    }
    let value = DataReader::FromBuffer(&buffer).ok()?.ReadByte().ok()?;
    (value <= 100).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocked_read_does_not_delay_disconnect_or_restore_a_stale_level() {
        let (tx, rx) = std::sync::mpsc::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let mut fallback = Fallback::default();
        let mut list = [DeviceBattery {
            id: "a".into(),
            name: "Mouse".into(),
            percent: None,
            level: None,
            charging: false,
            kind: DeviceKind::Mouse,
        }];
        fallback.schedule(&mut list, &tx, move |pending| {
            wait.recv_timeout(Duration::from_secs(3)).unwrap();
            pending.insert("a".into(), Some(42));
        });
        assert!(fallback.busy);
        fallback.fill(&mut [], &tx);
        assert!(fallback.cache.is_empty());
        fallback.fill(&mut list, &tx);
        assert!(fallback.cache.is_empty());
        release.send(()).unwrap();
        let HeadsetJob::Gatt(readings) = rx.recv_timeout(Duration::from_secs(3)).unwrap() else {
            panic!()
        };
        fallback.complete(readings);
        assert!(fallback.cache.is_empty() && !fallback.busy);
    }

    #[test]
    fn cached_levels_never_override_windows_or_imply_charging() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut fallback = Fallback::default();
        fallback
            .cache
            .insert("a".into(), (Instant::now(), Some(72)));
        let mut list = [DeviceBattery {
            id: "a".into(),
            name: "Mouse".into(),
            percent: None,
            level: None,
            charging: false,
            kind: DeviceKind::Mouse,
        }];
        fallback.fill(&mut list, &tx);
        assert_eq!((list[0].percent, list[0].charging), (Some(72), false));
        list[0].percent = Some(60);
        fallback.fill(&mut list, &tx);
        assert_eq!(list[0].percent, Some(60));
        assert!(fallback.cache.is_empty());
    }

    #[test]
    fn a_paired_gamepad_trades_its_xinput_level_for_a_percentage() {
        use pilune_core::widget::machine::BatteryLevel;
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut fallback = Fallback::default();
        fallback
            .cache
            .insert("a".into(), (Instant::now(), Some(72)));
        let pad = |id: &str| DeviceBattery {
            id: id.into(),
            name: "Xbox Wireless Controller".into(),
            percent: None,
            level: Some(BatteryLevel::Medium),
            charging: false,
            kind: DeviceKind::Gamepad,
        };
        let mut list = [pad("a"), pad("pad:usb")];
        fallback.fill(&mut list, &tx);
        assert_eq!((list[0].percent, list[0].level), (Some(72), None));
        assert_eq!(list[1].level, Some(BatteryLevel::Medium));
        assert!(!fallback.busy, "a pad without a container has nothing to ask");
    }
}
