//! On-demand report. Never include device labels, radio names, log text or paths.
use std::fmt::Write;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use pilune_core::lang;
use pilune_platform::screens::Screen;
use windows::Devices::Radios::{Radio, RadioKind};
use windows::Security::Authorization::AppCapabilityAccess::{AppCapability, AppCapabilityAccessStatus as Access};
use windows::Win32::Globalization::GetUserDefaultUILanguage;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, DXGI_ADAPTER_DESC1, IDXGIFactory1};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::core::{Error, HSTRING};

static RECENT: Mutex<[i32; 5]> = Mutex::new([0; 5]);

pub(super) fn record(e: &Error) {
    if let Ok(mut codes) = RECENT.lock() {
        codes.rotate_right(1);
        codes[0] = e.code().0;
    }
}

fn radios() -> windows::core::Result<(bool, bool)> {
    let op = Radio::GetRadiosAsync()?;
    let start = Instant::now();
    while op.Status()?.0 == 0 {
        if start.elapsed() >= Duration::from_secs(2) {
            let _ = op.Cancel();
            return Err(windows::Win32::Foundation::ERROR_TIMEOUT.to_hresult().into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut found = (false, false);
    let list = op.GetResults()?;
    for i in 0..list.Size()? {
        match list.GetAt(i)?.Kind()? {
            RadioKind::WiFi => found.0 = true,
            RadioKind::Bluetooth => found.1 = true,
            _ => {}
        }
    }
    Ok(found)
}

fn gpu_id(desc: &DXGI_ADAPTER_DESC1) -> String {
    format!("{:04X}:{:04X}", desc.VendorId, desc.DeviceId)
}

fn graphics() -> windows::core::Result<Vec<String>> {
    let mut ids = Vec::new();
    // SAFETY: The factory and adapters stay alive until their descriptors have been copied.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        while let Ok(adapter) = factory.EnumAdapters1(ids.len() as u32) {
            ids.push(gpu_id(&adapter.GetDesc1()?));
        }
    }
    Ok(ids)
}

fn displays(screens: &[Screen]) -> String {
    let mut out = format!("Displays: {}", screens.len());
    for screen in screens {
        let r = screen.info.rect;
        let _ = write!(out, "\r\n  {}x{} @ {:.0} DPI", r.w, r.h, screen.info.scale * 96.);
    }
    out
}

fn flag(value: Option<bool>) -> &'static str {
    match value {
        Some(true) => "yes",
        Some(false) => "no",
        None => "unknown",
    }
}

pub(super) fn collect(screens: &[Screen]) -> String {
    let language = match lang::active() {
        0 => "vi",
        1 => "en",
        n => lang::LANGUAGES.get(usize::from(n - 2)).map_or("unknown", |v| v.0),
    };
    let build = pilune_platform::widgets::windows_build().map_or_else(|| "unknown".into(), |v| v.to_string());
    // SAFETY: The language query takes no pointers. Power status is read only on success.
    let ui = unsafe { GetUserDefaultUILanguage() };
    let mut power = SYSTEM_POWER_STATUS::default();
    // SAFETY: The output buffer is valid for the entire call.
    let battery = unsafe { GetSystemPowerStatus(&mut power) }.inspect_err(record).ok()
        .filter(|_| power.BatteryFlag != 255).map(|_| power.BatteryFlag & 128 == 0);
    let location = match AppCapability::Create(&HSTRING::from("location"))
        .and_then(|cap| cap.CheckAccess()).inspect_err(record)
    {
        Ok(Access::Allowed) => "allowed",
        Ok(Access::DeniedBySystem | Access::DeniedByUser) => "denied",
        Ok(Access::UserPromptRequired) => "prompt required",
        _ => "unknown",
    };
    let radio = radios().inspect_err(record).ok();
    let gpu = graphics().inspect_err(record).ok().filter(|ids| !ids.is_empty())
        .map_or_else(|| "unknown".into(), |ids| ids.join(", "));
    let mut out = format!(
        "Tasba {} ({language})\r\nWindows build {build}, UI 0x{ui:04X}\r\n{}\r\nGPU (vendor:device): {gpu}\r\nWi-Fi: {} | Bluetooth: {} | Battery: {}\r\nLocation access: {location}\r\nRecent HRESULTs:",
        env!("CARGO_PKG_VERSION"), displays(screens), flag(radio.map(|r| r.0)), flag(radio.map(|r| r.1)), flag(battery),
    );
    let codes = RECENT.lock().map(|v| *v).unwrap_or_default();
    if codes[0] == 0 {
        out.push_str(" none");
    }
    for code in codes.into_iter().filter(|&c| c != 0) {
        let _ = write!(out, " 0x{code:08X}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use pilune_core::data::{MonitorInfo, Rect};

    #[test]
    fn diagnostics_omit_private_device_names_and_paths() {
        let private = r"C:\Users\Alice\PC-NAME\SSID\window title";
        let rect = Rect { x: -1920, y: 0, w: 1920, h: 1080 };
        let screen = Screen {
            info: MonitorInfo { rect, scale: 1.5, hz: 60 },
            work: rect, handle: 123, adapter: (4, 5), device: private.into(), key: private.into(),
        };
        let mut gpu = DXGI_ADAPTER_DESC1 { VendorId: 0x10de, DeviceId: 0x1234, ..Default::default() };
        for (slot, unit) in gpu.Description.iter_mut().zip(private.encode_utf16()) {
            *slot = unit;
        }
        assert_eq!(displays(&[screen]), "Displays: 1\r\n  1920x1080 @ 144 DPI");
        assert_eq!(gpu_id(&gpu), "10DE:1234");
        assert_eq!(flag(None), "unknown");
    }
}
