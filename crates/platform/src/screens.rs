//! Đọc danh sách màn hình: toạ độ thật, vùng làm việc, tỉ lệ hiển thị, tần số quét và bộ điều hợp.

use std::mem::size_of;
use std::sync::Once;

use pilune_core::data::{MonitorInfo, Rect};
use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_HEADER,
    DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
    DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS,
    QueryDisplayConfig,
};
use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, LPARAM, LUID, RECT};
use windows::Win32::Graphics::Gdi::{
    DEVMODEW, ENUM_CURRENT_SETTINGS, ENUM_DISPLAY_SETTINGS_FLAGS, EnumDisplayMonitors,
    EnumDisplaySettingsExW, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI,
    SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;
use windows::core::{BOOL, PCWSTR};

#[derive(Clone, Debug, PartialEq)]
pub struct Screen {
    pub info: MonitorInfo,
    pub work: Rect,
    pub handle: isize,
    pub adapter: (u32, i32),
    pub device: String,
    pub key: String,
}

static DPI_INIT: Once = Once::new();

pub(crate) fn ensure_dpi_aware() {
    DPI_INIT.call_once(|| {
        // SAFETY: Bật nhận biết DPI từng màn hình V2 một lần cho tiến trình; nếu đã đặt sẵn thì bỏ qua.
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
    });
}

fn rect_from_win(r: RECT) -> Rect {
    Rect {
        x: r.left,
        y: r.top,
        w: r.right - r.left,
        h: r.bottom - r.top,
    }
}

pub(crate) fn rect_to_win(r: Rect) -> RECT {
    RECT {
        left: r.x,
        top: r.y,
        right: r.x + r.w,
        bottom: r.y + r.h,
    }
}

fn rational_to_hz(numerator: u32, denominator: u32) -> u32 {
    if denominator == 0 {
        return 0;
    }
    ((u64::from(numerator) + u64::from(denominator) / 2) / u64::from(denominator)) as u32
}

fn utf16_prefix(buf: &[u16]) -> &[u16] {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    &buf[..len]
}

fn sort_screens(items: &mut [(bool, Screen)]) {
    items.sort_by_key(|(primary, s)| (!*primary, s.info.rect.x, s.info.rect.y));
}

struct DisplaySourceMeta {
    device: [u16; 32],
    key: String,
    adapter: LUID,
    hz: u32,
}

fn query_display_sources() -> Vec<DisplaySourceMeta> {
    let mut paths = Vec::new();
    for _ in 0..4 {
        let mut path_count = 0u32;
        let mut mode_count = 0u32;
        // SAFETY: Truyền con trỏ ghi hợp lệ cho GetDisplayConfigBufferSizes.
        let status = unsafe {
            GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count)
        };
        if status != ERROR_SUCCESS || path_count == 0 {
            return Vec::new();
        }
        paths.resize(path_count as usize, DISPLAYCONFIG_PATH_INFO::default());
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
        // SAFETY: paths và modes có đúng số phần tử path_count và mode_count vừa cấp phát.
        let status = unsafe {
            QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut path_count,
                paths.as_mut_ptr(),
                &mut mode_count,
                modes.as_mut_ptr(),
                None,
            )
        };
        if status == ERROR_SUCCESS {
            paths.truncate(path_count as usize);
            break;
        }
        if status != ERROR_INSUFFICIENT_BUFFER {
            return Vec::new();
        }
    }

    let mut sources = Vec::with_capacity(paths.len());
    for path in &paths {
        let mut src = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                adapterId: path.sourceInfo.adapterId,
                id: path.sourceInfo.id,
            },
            viewGdiDeviceName: [0; 32],
        };
        // SAFETY: header nằm đầu struct repr(C) và size khớp DISPLAYCONFIG_SOURCE_DEVICE_NAME.
        let rc = unsafe { DisplayConfigGetDeviceInfo(&mut src.header) };
        if rc == ERROR_SUCCESS.0 as i32 {
            let hz = rational_to_hz(
                path.targetInfo.refreshRate.Numerator,
                path.targetInfo.refreshRate.Denominator,
            );
            use windows::Win32::Devices::Display::{DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, DISPLAYCONFIG_TARGET_DEVICE_NAME};
            let mut target = DISPLAYCONFIG_TARGET_DEVICE_NAME {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                    size: size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
                    adapterId: path.targetInfo.adapterId,
                    id: path.targetInfo.id,
                },
                ..Default::default()
            };
            // SAFETY: header ở đầu cấu trúc đích, kích thước bao gồm vùng đệm tên thiết bị.
            let ok = unsafe { DisplayConfigGetDeviceInfo(&mut target.header) } == 0;
            let name = utf16_prefix(&target.monitorDevicePath);
            let key = if ok && !name.is_empty() {
                format!("m{:016x}", pilune_core::settings::code(&String::from_utf16_lossy(name)))
            } else {
                String::new()
            };
            sources.push(DisplaySourceMeta {
                key,
                device: src.viewGdiDeviceName,
                adapter: path.sourceInfo.adapterId,
                hz,
            });
        }
    }
    sources
}

fn query_hz_fallback(device: &[u16; 32]) -> u32 {
    let mut devmode = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    // SAFETY: device kết thúc bằng NUL từ GetMonitorInfoW và devmode.dmSize đã gán đúng.
    let ok = unsafe {
        EnumDisplaySettingsExW(
            PCWSTR(device.as_ptr()),
            ENUM_CURRENT_SETTINGS,
            &mut devmode,
            ENUM_DISPLAY_SETTINGS_FLAGS(0),
        )
    };
    if ok.as_bool() {
        devmode.dmDisplayFrequency
    } else {
        0
    }
}

struct EnumState {
    sources: Vec<DisplaySourceMeta>,
    items: Vec<(bool, Screen)>,
}

unsafe extern "system" fn enum_monitor_proc(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _clip: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    // SAFETY: lparam trỏ tới EnumState trên stack của screens() và sống suốt lời gọi đồng bộ.
    let state = unsafe { &mut *(lparam.0 as *mut EnumState) };

    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: monitorInfo nằm đầu MONITORINFOEXW (repr(C)) và cbSize bằng kích thước MONITORINFOEXW.
    let ok = unsafe { GetMonitorInfoW(hmonitor, &raw mut info.monitorInfo) };
    if !ok.as_bool() {
        return BOOL(1);
    }

    let mut dpi_x = 96u32;
    let mut dpi_y = 96u32;
    // SAFETY: hmonitor do EnumDisplayMonitors cấp; dpi_x và dpi_y là con trỏ ghi hợp lệ.
    if unsafe { GetDpiForMonitor(hmonitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }.is_err()
        || dpi_x == 0
    {
        dpi_x = 96;
    }

    let dev_name = utf16_prefix(&info.szDevice);
    let (adapter, mut hz, key) = state
        .sources
        .iter()
        .find(|s| utf16_prefix(&s.device) == dev_name)
        .map(|s| (s.adapter, s.hz, s.key.clone()))
        .unwrap_or_default();
    if hz == 0 {
        hz = query_hz_fallback(&info.szDevice);
    }

    let primary = (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0;
    state.items.push((
        primary,
        Screen {
            info: MonitorInfo {
                rect: rect_from_win(info.monitorInfo.rcMonitor),
                scale: dpi_x as f32 / 96.0,
                hz,
            },
            work: rect_from_win(info.monitorInfo.rcWork),
            handle: hmonitor.0 as isize,
            adapter: (adapter.LowPart, adapter.HighPart),
            device: String::from_utf16_lossy(dev_name),
            key,
        },
    ));
    BOOL(1)
}

/// Lấy mọi màn hình đang hoạt động: màn chính đứng đầu, còn lại theo `x` rồi `y`.
pub fn screens() -> windows::core::Result<Vec<Screen>> {
    ensure_dpi_aware();
    let mut state = EnumState {
        sources: query_display_sources(),
        items: Vec::new(),
    };
    // SAFETY: enum_monitor_proc khớp chữ ký MONITORENUMPROC và state sống suốt lời gọi đồng bộ.
    let ok = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(enum_monitor_proc),
            LPARAM((&raw mut state) as isize),
        )
    };
    if !ok.as_bool() {
        return Err(windows::core::Error::from_thread());
    }
    sort_screens(&mut state.items);
    Ok(state.items.into_iter().map(|(_, s)| s).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_screen(x: i32, y: i32, name: &str) -> Screen {
        let rect = Rect {
            x,
            y,
            w: 1920,
            h: 1080,
        };
        Screen {
            info: MonitorInfo {
                rect,
                scale: 1.0,
                hz: 60,
            },
            work: rect,
            handle: 0,
            adapter: (1, 0),
            device: name.into(),
            key: String::new(),
        }
    }

    #[test]
    fn sort_places_primary_first_then_x_then_y() {
        let mut items = vec![
            (false, fake_screen(0, 1080, "bottom")),
            (false, fake_screen(-1920, 0, "left")),
            (true, fake_screen(1920, 0, "primary")),
            (false, fake_screen(0, 0, "center")),
            (false, fake_screen(-1920, -1080, "top-left")),
        ];
        sort_screens(&mut items);
        let names: Vec<&str> = items.iter().map(|(_, s)| s.device.as_str()).collect();
        assert_eq!(names, ["primary", "top-left", "left", "center", "bottom"]);
    }

    #[test]
    fn rational_hz_rounds_nearest() {
        assert_eq!(rational_to_hz(59940, 1000), 60);
        assert_eq!(rational_to_hz(179999, 1000), 180);
        assert_eq!(rational_to_hz(60000, 1001), 60);
        assert_eq!(rational_to_hz(144, 0), 0);
    }

    #[test]
    fn screens_returns_valid_displays() {
        let list = screens().expect("screens() phải thành công");
        assert!(!list.is_empty(), "phải có ít nhất một màn hình");
        for s in &list {
            assert!(s.info.rect.w > 0 && s.info.rect.h > 0);
            assert!(s.work.w > 0 && s.work.h > 0);
            assert!(s.info.scale >= 1.0);
            assert!(s.info.hz > 0);
            assert!(s.handle != 0);
            assert!(!s.device.is_empty());
        }
    }
}
