//! Nguồn pin máy tính (`IOCTL_BATTERY_*`). Pin thiết bị do `control/radio.rs` (Bluetooth) và `receiver.rs` (đầu thu USB) báo.

use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use pilune_core::msg::Event;
use pilune_core::widget::Data as WidgetData;
use pilune_core::widget::machine::{BatteryDetail, Data};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, HDEVINFO, SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W,
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
};
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Power::{
    BATTERY_CAPACITY_RELATIVE, BATTERY_CHARGING, BATTERY_DISCHARGING, BATTERY_INFORMATION, BATTERY_POWER_ON_LINE,
    BATTERY_QUERY_INFORMATION, BATTERY_STATUS, BATTERY_TAG_INVALID, BATTERY_UNKNOWN_CAPACITY, BATTERY_UNKNOWN_RATE,
    BATTERY_UNKNOWN_TIME, BATTERY_WAIT_STATUS, BatteryEstimatedTime, BatteryInformation, GUID_DEVICE_BATTERY,
    GetSystemPowerStatus, IOCTL_BATTERY_QUERY_INFORMATION, IOCTL_BATTERY_QUERY_STATUS, IOCTL_BATTERY_QUERY_TAG,
    SYSTEM_POWER_STATUS,
};
use windows::core::PCWSTR;

use super::{Ctx, Source};
use crate::worker::PollHandle;

/// 5 nhịp = 10 giây.
const BATTERY_TICKS: u32 = 5;

struct PollSource {
    alive: Arc<AtomicBool>,
    _poll: PollHandle,
}

impl Drop for PollSource {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
    }
}

impl Source for PollSource {}

pub(super) fn start_battery(ctx: &Ctx) -> Box<dyn Source> {
    let alive = Arc::new(AtomicBool::new(true));
    let emit = ctx.emit.clone();
    let mut last: Option<BatteryDetail> = None;
    let poll = ctx.worker.every(BATTERY_TICKS, move || {
        if let Some(detail) = read_battery()
            && last != Some(detail)
        {
            last = Some(detail);
            emit(Event::Widget(WidgetData::Machine(Data::Battery(detail))));
        }
    });
    Box::new(PollSource { alive, _poll: poll })
}

struct DevInfoGuard(HDEVINFO);

impl Drop for DevInfoGuard {
    fn drop(&mut self) {
        // SAFETY: `HDEVINFO` do `SetupDiGetClassDevsW` cấp, chỉ giải phóng một lần.
        unsafe {
            let _ = SetupDiDestroyDeviceInfoList(self.0);
        }
    }
}

struct HandleGuard(HANDLE);

impl Drop for HandleGuard {
    fn drop(&mut self) {
        // SAFETY: Handle thiết bị pin mở từ `CreateFileW`, chỉ đóng một lần.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

pub fn charge_minutes() -> Option<u32> {
    let b = read_battery()?;
    if !b.charging || !b.plugged { return None; }
    let rate = b.rate_mw.filter(|&r| r > 0)? as u64;
    let left = b.full_mwh?.checked_sub(b.capacity_mwh?)?;
    let minutes = (u64::from(left) * 60).div_ceil(rate);
    (1..=1440).contains(&minutes).then_some(minutes as u32)
}

fn read_battery() -> Option<BatteryDetail> {
    let mut sps = SYSTEM_POWER_STATUS::default();
    // SAFETY: Bộ đệm đúng kiểu `SYSTEM_POWER_STATUS`.
    unsafe { GetSystemPowerStatus(&mut sps) }.ok()?;
    if (sps.BatteryFlag & 0x80) != 0 {
        return Some(BatteryDetail { present: false, ..Default::default() });
    }

    let mut any_device = false;
    let mut any_charging = false;
    let mut any_online = false;
    let mut cap_sum = 0u64;
    let mut full_sum = 0u64;
    let mut design_sum = 0u64;
    let mut has_cap = false;
    let mut has_full = false;
    let mut has_design = false;
    let mut rate_sum = 0i64;
    let mut has_rate = false;
    let mut cycles: Option<u32> = None;
    let mut est_secs: Option<u32> = None;

    // SAFETY: Liệt kê các giao diện thiết bị pin hiện có trên máy.
    if let Ok(dev_info) = unsafe {
        SetupDiGetClassDevsW(Some(&GUID_DEVICE_BATTERY), PCWSTR::null(), None, DIGCF_PRESENT | DIGCF_DEVICEINTERFACE)
    } {
        let dev_info = DevInfoGuard(dev_info);
        for index in 0..8u32 {
            let mut did = SP_DEVICE_INTERFACE_DATA {
                cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
                ..Default::default()
            };
            // SAFETY: `dev_info.0` hợp lệ và `did.cbSize` đã đặt đúng.
            if unsafe { SetupDiEnumDeviceInterfaces(dev_info.0, None, &GUID_DEVICE_BATTERY, index, &mut did) }.is_err() {
                break;
            }
            let mut required = 0u32;
            // SAFETY: Gọi lần 1 để lấy kích thước bộ đệm chi tiết thiết bị.
            let _ = unsafe { SetupDiGetDeviceInterfaceDetailW(dev_info.0, &did, None, 0, Some(&mut required), None) };
            if (required as usize) < size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() {
                continue;
            }
            // Căn hàng `u32` đủ cho `SP_DEVICE_INTERFACE_DETAIL_DATA_W`.
            let mut buf = vec![0u32; (required as usize).div_ceil(4)];
            let detail = buf.as_mut_ptr().cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
            // SAFETY: `buf` lớn hơn kích thước cấu trúc và căn hàng `u32`; đặt `cbSize` theo đúng ABI Win32.
            unsafe {
                (*detail).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
                if SetupDiGetDeviceInterfaceDetailW(dev_info.0, &did, Some(detail), required, None, None).is_err() {
                    continue;
                }
            }
            // SAFETY: `DevicePath` là chuỗi UTF-16 kết thúc NUL nằm trong `buf`.
            let path = PCWSTR(unsafe { ptr::addr_of!((*detail).DevicePath).cast::<u16>() });
            // SAFETY: `path` là đường dẫn thiết bị pin UTF-16 kết thúc NUL còn sống suốt lời gọi `CreateFileW`.
            let Ok(handle) = (unsafe {
                CreateFileW(
                    path,
                    GENERIC_READ.0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    None,
                    OPEN_EXISTING,
                    FILE_FLAGS_AND_ATTRIBUTES(0),
                    None,
                )
            }) else {
                continue;
            };
            let handle = HandleGuard(handle);
            let wait_timeout = 0u32;
            let mut tag = 0u32;
            let mut bytes = 0u32;
            // SAFETY: Truy vấn `BatteryTag` với đầu vào `u32` và đầu ra `u32`.
            if unsafe {
                DeviceIoControl(
                    handle.0,
                    IOCTL_BATTERY_QUERY_TAG,
                    Some((&raw const wait_timeout).cast()),
                    size_of::<u32>() as u32,
                    Some((&raw mut tag).cast()),
                    size_of::<u32>() as u32,
                    Some(&mut bytes),
                    None,
                )
            }
            .is_err()
                || tag == BATTERY_TAG_INVALID
            {
                continue;
            }
            any_device = true;

            let query_info = BATTERY_QUERY_INFORMATION {
                BatteryTag: tag,
                InformationLevel: BatteryInformation,
                AtRate: 0,
            };
            let mut info = BATTERY_INFORMATION::default();
            // SAFETY: Đầu vào `BATTERY_QUERY_INFORMATION`, đầu ra `BATTERY_INFORMATION` đúng kích thước.
            let got_info = unsafe {
                DeviceIoControl(
                    handle.0,
                    IOCTL_BATTERY_QUERY_INFORMATION,
                    Some((&raw const query_info).cast()),
                    size_of::<BATTERY_QUERY_INFORMATION>() as u32,
                    Some((&raw mut info).cast()),
                    size_of::<BATTERY_INFORMATION>() as u32,
                    Some(&mut bytes),
                    None,
                )
            }
            .is_ok();
            let absolute_mwh = got_info && (info.Capabilities & BATTERY_CAPACITY_RELATIVE) == 0;
            if absolute_mwh {
                if info.DesignedCapacity > 0 && info.DesignedCapacity != BATTERY_UNKNOWN_CAPACITY {
                    design_sum += u64::from(info.DesignedCapacity);
                    has_design = true;
                }
                if info.FullChargedCapacity > 0 && info.FullChargedCapacity != BATTERY_UNKNOWN_CAPACITY {
                    full_sum += u64::from(info.FullChargedCapacity);
                    has_full = true;
                }
            }
            if got_info && info.CycleCount > 0 {
                cycles = Some(cycles.unwrap_or(0).max(info.CycleCount));
            }

            let wait = BATTERY_WAIT_STATUS { BatteryTag: tag, ..Default::default() };
            let mut status = BATTERY_STATUS::default();
            // SAFETY: Đầu vào `BATTERY_WAIT_STATUS`, đầu ra `BATTERY_STATUS` đúng kích thước.
            if unsafe {
                DeviceIoControl(
                    handle.0,
                    IOCTL_BATTERY_QUERY_STATUS,
                    Some((&raw const wait).cast()),
                    size_of::<BATTERY_WAIT_STATUS>() as u32,
                    Some((&raw mut status).cast()),
                    size_of::<BATTERY_STATUS>() as u32,
                    Some(&mut bytes),
                    None,
                )
            }
            .is_ok()
            {
                if (status.PowerState & BATTERY_CHARGING) != 0 {
                    any_charging = true;
                }
                if (status.PowerState & BATTERY_POWER_ON_LINE) != 0 {
                    any_online = true;
                }
                if absolute_mwh && status.Capacity != BATTERY_UNKNOWN_CAPACITY {
                    cap_sum += u64::from(status.Capacity);
                    has_cap = true;
                }
                if (status.Rate as u32) != BATTERY_UNKNOWN_RATE {
                    let mut rate = status.Rate;
                    let flip = ((status.PowerState & BATTERY_DISCHARGING) != 0 && rate > 0)
                        || ((status.PowerState & BATTERY_CHARGING) != 0 && rate < 0);
                    if flip {
                        rate = rate.saturating_neg();
                    }
                    rate_sum += i64::from(rate);
                    has_rate = true;
                }
            }

            let query_time = BATTERY_QUERY_INFORMATION {
                BatteryTag: tag,
                InformationLevel: BatteryEstimatedTime,
                AtRate: 0,
            };
            let mut secs = BATTERY_UNKNOWN_TIME;
            // SAFETY: Đầu ra `u32` nhận ước tính số giây từ driver pin.
            if unsafe {
                DeviceIoControl(
                    handle.0,
                    IOCTL_BATTERY_QUERY_INFORMATION,
                    Some((&raw const query_time).cast()),
                    size_of::<BATTERY_QUERY_INFORMATION>() as u32,
                    Some((&raw mut secs).cast()),
                    size_of::<u32>() as u32,
                    Some(&mut bytes),
                    None,
                )
            }
            .is_ok()
                && secs != BATTERY_UNKNOWN_TIME
                && secs > 0
            {
                est_secs = Some(est_secs.unwrap_or(0).saturating_add(secs));
            }
        }
    }

    if !any_device && sps.BatteryLifePercent == 255 {
        return Some(BatteryDetail { present: false, ..Default::default() });
    }

    let percent = if sps.BatteryLifePercent <= 100 {
        sps.BatteryLifePercent
    } else if has_cap && has_full && full_sum > 0 {
        ((cap_sum * 100) / full_sum).min(100) as u8
    } else {
        0
    };
    let plugged = sps.ACLineStatus == 1 || any_online;
    let charging = (sps.BatteryFlag & 8) != 0 || any_charging;
    let remaining_mins = est_secs
        .map(|s| s / 60)
        .filter(|&m| m > 0)
        .or_else(|| (!plugged && sps.BatteryLifeTime != u32::MAX && sps.BatteryLifeTime > 0).then_some(sps.BatteryLifeTime / 60));

    Some(BatteryDetail {
        present: true,
        percent,
        charging,
        plugged,
        remaining_mins,
        rate_mw: has_rate.then(|| rate_sum.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32),
        capacity_mwh: has_cap.then(|| cap_sum.min(u64::from(u32::MAX)) as u32),
        full_mwh: has_full.then(|| full_sum.min(u64::from(u32::MAX)) as u32),
        design_mwh: has_design.then(|| design_sum.min(u64::from(u32::MAX)) as u32),
        cycles,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_system_battery_state() {
        let info = read_battery().expect("phải đọc được trạng thái pin hoặc máy bàn");
        if info.present {
            assert!(info.percent <= 100);
        }
    }
}

#[test]
#[ignore = "Đo riêng nguồn dữ liệu khi nghỉ"]
fn perf_poll_read_battery() {
    let _com = crate::icons::ComGuard::init();
    crate::worker::measure_poll("Pin", 6, 100, read_battery);
}
