//! Nguồn thời gian máy chạy, bản Windows (không đọc tên máy) và các lệnh cho `nut_nhanh`.

use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

use pilune_core::msg::Event;
use pilune_core::widget::Data as WidgetData;
use pilune_core::widget::machine::{AboutInfo, Data};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree};
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::Threading::CREATE_NO_WINDOW;
use windows::Win32::UI::Shell::{
    FOLDERID_Downloads, IShellDispatch4, KF_FLAG_DEFAULT, SHGetKnownFolderPath, Shell, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PCWSTR, w};

use super::{Ctx, Source};
use crate::worker::{self, PollHandle};

/// 15 nhịp × 2 giây = 30 giây; chỉ gửi khi đổi phút.
const EVERY_TICKS: u32 = 15;

struct AboutSource {
    _poll: PollHandle,
}

impl Source for AboutSource {}

pub(super) fn start(ctx: &Ctx) -> Box<dyn Source> {
    let emit = ctx.emit.clone();
    let (windows_name, windows_build) = read_windows_version();
    let mut last_minute: Option<u64> = None;

    let poll = ctx.worker.every(EVERY_TICKS, move || {
        // SAFETY: `GetTickCount64` không có tham số, trả mili giây từ lúc bật máy.
        let uptime_secs = unsafe { GetTickCount64() } / 1_000;
        let minute = uptime_secs / 60;
        if last_minute == Some(minute) {
            return;
        }
        last_minute = Some(minute);
        emit(Event::Widget(WidgetData::Machine(Data::About(AboutInfo {
            uptime_secs,
            windows_name: windows_name.clone(),
            windows_build: windows_build.clone(),
        }))));
    });
    Box::new(AboutSource { _poll: poll })
}

pub(super) fn show_desktop() {
    worker::aside(|| {
        // SAFETY: `worker::aside` đã khởi tạo COM STA; gọi `IShellDispatch4::ToggleDesktop` của Windows Shell.
        unsafe {
            if let Ok(shell) = CoCreateInstance::<_, IShellDispatch4>(&Shell, None, CLSCTX_ALL) {
                let _ = shell.ToggleDesktop();
            }
        }
    });
}

pub(super) fn touch_keyboard() {
    worker::aside(|| {
        let tabtip = std::env::var_os("CommonProgramFiles")
            .map(PathBuf::from)
            .map(|p| p.join(r"microsoft shared\ink\TabTip.exe"))
            .filter(|p| p.is_file());
        let target = tabtip.as_deref().map_or_else(|| HSTRING::from("osk.exe"), HSTRING::from);
        // SAFETY: `target` sống hết lời gọi `ShellExecuteW`.
        unsafe {
            ShellExecuteW(None, w!("open"), &target, PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
        }
    });
}

/// Chạy một lệnh người dùng tự đặt, không hiện cửa sổ dòng lệnh. Muốn xem kết quả thì họ gọi `wt` hoặc `cmd /k`.
pub(super) fn run(line: String) {
    worker::aside(move || {
        let mut cmd = Command::new("cmd.exe");
        // `/s` giữ nguyên dấu nháy trong lệnh: chỉ bỏ cặp nháy ngoài cùng.
        cmd.raw_arg(format!("/d /s /c \"{line}\"")).creation_flags(CREATE_NO_WINDOW.0);
        if let Some(home) = std::env::var_os("USERPROFILE") {
            cmd.current_dir(home);
        }
        let _ = cmd.spawn();
    });
}

pub(super) fn open_downloads() {
    worker::aside(|| {
        if let Some(path) = downloads_path() {
            crate::desktop::open_file(&path);
        }
    });
}

fn downloads_path() -> Option<PathBuf> {
    // SAFETY: Con trỏ do `SHGetKnownFolderPath` cấp được chép ra `PathBuf` rồi giải phóng bằng `CoTaskMemFree`.
    unsafe {
        let raw = SHGetKnownFolderPath(&FOLDERID_Downloads, KF_FLAG_DEFAULT, None).ok()?;
        let text = raw.to_string().ok();
        CoTaskMemFree(Some(raw.0.cast()));
        text.map(PathBuf::from)
    }
}

fn reg_sz(subkey: PCWSTR, name: PCWSTR) -> String {
    let mut buf = [0u16; 128];
    let mut bytes = (buf.len() * 2) as u32;
    // SAFETY: `buf` đủ `bytes` byte và chỉ đọc phần UTF-16 kết thúc NUL khi trả về `ERROR_SUCCESS`.
    let ok = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            subkey,
            name,
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    } == ERROR_SUCCESS;
    if !ok {
        return String::new();
    }
    let len = (bytes as usize / 2).min(buf.len());
    let end = buf[..len].iter().position(|&c| c == 0).unwrap_or(len);
    String::from_utf16_lossy(&buf[..end]).trim().to_string()
}

fn normalize_windows_name(product: &str, build: &str) -> String {
    let build_num = build.trim().parse::<u32>().unwrap_or(0);
    if build_num >= 22_000
        && let Some(rest) = product.strip_prefix("Windows 10")
    {
        return format!("Windows 11{rest}");
    }
    product.to_string()
}

pub fn windows_build() -> Option<u32> {
    static BUILD: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    *BUILD.get_or_init(|| read_windows_version().1.trim().parse().ok())
}

fn read_windows_version() -> (String, String) {
    const KEY: PCWSTR = w!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
    let product = reg_sz(KEY, w!("ProductName"));
    let build = reg_sz(KEY, w!("CurrentBuildNumber"));
    (normalize_windows_name(&product, &build), build)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_11_build_replaces_windows_10_product_name() {
        assert_eq!(normalize_windows_name("Windows 10 Pro", "26100"), "Windows 11 Pro");
        assert_eq!(normalize_windows_name("Windows 10 Home", "19045"), "Windows 10 Home");
        assert_eq!(normalize_windows_name("Windows 11 Home", "22631"), "Windows 11 Home");
    }

    #[test]
    fn reads_windows_version_and_downloads_folder_path() {
        let (name, build) = read_windows_version();
        assert!(name.starts_with("Windows"), "tên Windows rỗng");
        assert!(build.parse::<u32>().is_ok(), "số bản không hợp lệ");
        assert!(downloads_path().is_some(), "phải lấy được thư mục Tải về");
    }
}
