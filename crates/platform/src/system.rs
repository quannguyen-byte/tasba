//! Lệnh hệ thống và yêu cầu giữ máy thức.
use pilune_core::t;
use pilune_core::msg::Sys;
use std::sync::Mutex;
use windows::Win32::{
    Foundation::{
        CloseHandle, E_FAIL, E_INVALIDARG, ERROR_FILE_NOT_FOUND, ERROR_NOT_SUPPORTED, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS,
        GetLastError, HANDLE, LPARAM, SetLastError, WPARAM,
    },
    Security::*,
    System::{Power::*, Shutdown::*, SystemServices::POWER_REQUEST_CONTEXT_VERSION, Threading::*},
    UI::{
        Input::KeyboardAndMouse::*,
        Shell::{SEE_MASK_FLAG_NO_UI, SHELLEXECUTEINFOW, ShellExecuteExW},
        WindowsAndMessaging::{GetDesktopWindow, SC_MONITORPOWER, SMTO_ABORTIFHUNG, SW_SHOWNORMAL, SendMessageTimeoutW, WM_SYSCOMMAND},
    },
};
use windows::core::{Error, HSTRING, PCWSTR, PWSTR, Result, w};

/// Người dùng có tiếng Việt trong danh sách ngôn ngữ của Windows, kể cả khi Windows hiện tiếng Anh.
pub fn speaks_vietnamese() -> bool {
    windows::System::UserProfile::GlobalizationPreferences::Languages()
        .is_ok_and(|list| list.into_iter().any(|tag| tag.to_string_lossy().starts_with("vi")))
}

fn launch(target: &str, admin: bool) -> Result<()> {
    let file = HSTRING::from(target);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as _,
        fMask: SEE_MASK_FLAG_NO_UI,
        lpFile: PCWSTR(file.as_ptr()),
        lpVerb: if admin { w!("runas") } else { PCWSTR::null() },
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: Chuỗi còn sống đến khi Shell nhận lệnh, không yêu cầu trả handle.
    unsafe { ShellExecuteExW(&mut info) }
}

pub fn open_url(url: &str) -> Result<()> {
    if url.chars().any(char::is_control)
        || !url.split_once("://").is_some_and(|(scheme, rest)| {
            !rest.is_empty() && (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
        })
    {
        return Err(E_INVALIDARG.into());
    }
    launch(url, false)
}

pub fn run(what: Sys) -> Result<()> {
    let target = match what {
        // SAFETY: Chỉ thực hiện khi nhận lệnh trực tiếp, không truyền con trỏ.
        Sys::Lock => return unsafe { LockWorkStation() },
        Sys::Sleep => return sleep(),
        Sys::Restart | Sys::ShutDown => return power_action(what),
        Sys::Screenshot => "ms-screenclip:",
        Sys::Clipboard => return clipboard(),
        Sys::Settings => "ms-settings:",
        Sys::SettingsLocation => "ms-settings:privacy-location",
        Sys::SettingsKnownNetworks => "ms-settings:network-wifisettings",
        Sys::SettingsWifi => "ms-settings:network-wifi",
        Sys::SettingsBluetooth => "ms-settings:bluetooth",
        Sys::SettingsQuiet if crate::widgets::windows_build().is_some_and(|n| n < 22_000) => "ms-settings:quiethours",
        Sys::SettingsQuiet => "ms-settings:notifications",
        Sys::SettingsNight => "ms-settings:nightlight",
        Sys::SettingsSound => "ms-settings:sound",
        Sys::SettingsPower => "ms-settings:powersleep",
        Sys::SettingsColors => "ms-settings:colors",
        Sys::Terminal | Sys::TerminalAdmin => {
            let admin = what == Sys::TerminalAdmin;
            return match launch("wt.exe", admin) {
                Err(e)
                    if e.code() == ERROR_FILE_NOT_FOUND.to_hresult()
                        || e.code() == ERROR_PATH_NOT_FOUND.to_hresult() =>
                {
                    launch("powershell.exe", admin)
                }
                other => other,
            };
        }
        Sys::TaskManager => "taskmgr.exe",
        Sys::Explorer => "explorer.exe",
        Sys::Disks => "diskmgmt.msc",
        Sys::Devices => "devmgmt.msc",
    };
    launch(target, false)
}

fn clipboard() -> Result<()> {
    let key = |vk, flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, dwFlags: flags, ..Default::default() } },
    };
    let keys = [
        key(VK_LWIN, KEYEVENTF_EXTENDEDKEY),
        key(VK_V, Default::default()),
        key(VK_V, KEYEVENTF_KEYUP),
        key(VK_LWIN, KEYEVENTF_KEYUP | KEYEVENTF_EXTENDEDKEY),
    ];
    // SAFETY: Mảng INPUT chứa đúng các bản ghi bàn phím, nhả cả hai phím nếu gửi dở.
    unsafe {
        let n = SendInput(&keys, size_of::<INPUT>() as _);
        if n == 4 {
            return Ok(());
        }
        let err = Error::from_thread();
        if n > 0 {
            SendInput(&keys[2..], size_of::<INPUT>() as _);
        }
        Err(err)
    }
}

fn sleep() -> Result<()> {
    let mut caps = SYSTEM_POWER_CAPABILITIES::default();
    // SAFETY: Windows fills a writable structure of the required size.
    if unsafe { GetPwrCapabilities(&mut caps) } == 0 {
        return Err(Error::from_thread());
    }
    request_sleep(&caps, modern_standby, || power_action(Sys::Sleep))
}

fn request_sleep(
    caps: &SYSTEM_POWER_CAPABILITIES,
    modern: impl FnOnce() -> Result<()>,
    classic: impl FnOnce() -> Result<()>,
) -> Result<()> {
    if caps.AoAc != 0 {
        modern()
    } else if caps.SystemS3 != 0 || caps.SystemS2 != 0 || caps.SystemS1 != 0 {
        classic()
    } else {
        Err(ERROR_NOT_SUPPORTED.to_hresult().into())
    }
}

fn modern_standby() -> Result<()> {
    // Screen Off starts a Modern Standby session. Windows controls entry into low power.
    // SAFETY: The desktop belongs to this session. Both message arguments are scalar.
    unsafe {
        let desktop = GetDesktopWindow();
        SetLastError(ERROR_SUCCESS);
        let sent = SendMessageTimeoutW(
            desktop, WM_SYSCOMMAND, WPARAM(SC_MONITORPOWER as usize), LPARAM(2),
            SMTO_ABORTIFHUNG, 2_000, None,
        );
        if sent.0 == 0 {
            let status = GetLastError();
            return Err(if status == ERROR_SUCCESS { E_FAIL } else { status.to_hresult() }.into());
        }
    }
    Ok(())
}

#[test]
fn sleep_uses_only_the_supported_path_and_propagates_failure() {
    let mut caps = SYSTEM_POWER_CAPABILITIES::default();
    let unexpected = || panic!("unexpected power request");
    let fail = || Err(Error::from(E_INVALIDARG));
    assert_eq!(request_sleep(&caps, unexpected, unexpected).unwrap_err().code(), ERROR_NOT_SUPPORTED.to_hresult());
    caps.SystemS3 = 1;
    request_sleep(&caps, unexpected, || Ok(())).unwrap();
    assert_eq!(request_sleep(&caps, unexpected, fail).unwrap_err().code(), E_INVALIDARG);
    caps.AoAc = 1;
    assert_eq!(request_sleep(&caps, fail, unexpected).unwrap_err().code(), E_INVALIDARG);
    caps.SystemS3 = 0;
    request_sleep(&caps, || Ok(()), unexpected).unwrap();
}

fn power_action(what: Sys) -> Result<()> {
    let mut token = HANDLE::default();
    let mut privileges = TOKEN_PRIVILEGES { PrivilegeCount: 1, ..Default::default() };
    let mut old = TOKEN_PRIVILEGES::default();
    let mut size = 0;
    // SAFETY: Token của chính tiến trình. Lưu và phục hồi quyền cũ trước khi đóng.
    unsafe {
        LookupPrivilegeValueW(None, SE_SHUTDOWN_NAME, &mut privileges.Privileges[0].Luid)?;
        privileges.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
        OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token)?;
        let result = (|| {
            AdjustTokenPrivileges(
                token,
                false,
                Some(&privileges),
                size_of::<TOKEN_PRIVILEGES>() as _,
                Some(&mut old),
                Some(&mut size),
            )?;
            let status = GetLastError();
            if status != ERROR_SUCCESS {
                return Err(status.to_hresult().into());
            }
            let result = match what {
                Sys::Sleep => {
                    if SetSuspendState(0, 0, 0) != 0 {
                        Ok(())
                    } else {
                        Err(Error::from_thread())
                    }
                }
                Sys::Restart => ExitWindowsEx(EWX_REBOOT, SHTDN_REASON_FLAG_PLANNED),
                Sys::ShutDown => ExitWindowsEx(EWX_POWEROFF, SHTDN_REASON_FLAG_PLANNED),
                _ => Err(E_INVALIDARG.into()),
            };
            AdjustTokenPrivileges(token, false, Some(&old), 0, None, None)?;
            result
        })();
        let _ = CloseHandle(token);
        result
    }
}

static REQUEST: Mutex<Option<usize>> = Mutex::new(None);

pub fn keep_awake(on: bool) {
    update_request(&mut REQUEST.lock().unwrap(), on, create_request, clear_request);
}

fn update_request(
    slot: &mut Option<usize>,
    on: bool,
    create: impl FnOnce() -> Option<usize>,
    clear: impl FnOnce(usize),
) {
    if on {
        if slot.is_none() {
            *slot = create();
        }
    } else if let Some(raw) = slot.take() {
        clear(raw);
    }
}

fn clear_request(raw: usize) {
    // SAFETY: Chỉ lấy handle khỏi REQUEST một lần dưới khoá.
    unsafe {
        let h = HANDLE(raw as _);
        let _ = PowerClearRequest(h, PowerRequestDisplayRequired);
        let _ = PowerClearRequest(h, PowerRequestSystemRequired);
        let _ = CloseHandle(h);
    }
}

fn create_request() -> Option<usize> {
    // SAFETY: Windows sao chép lý do khi tạo. Nếu thiếu một yêu cầu thì đóng handle ngay.
    unsafe {
        let mut reason = crate::icons::encode_wide_nul(t!("Tasba đang giữ máy thức", "Tasba is keeping this PC awake"));
        let context = REASON_CONTEXT {
            Version: POWER_REQUEST_CONTEXT_VERSION,
            Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
            Reason: REASON_CONTEXT_0 { SimpleReasonString: PWSTR(reason.as_mut_ptr()) },
        };
        let h = PowerCreateRequest(&context).ok()?;
        if PowerSetRequest(h, PowerRequestSystemRequired).is_err() {
            let _ = CloseHandle(h);
            return None;
        }
        if PowerSetRequest(h, PowerRequestDisplayRequired).is_err() {
            let _ = PowerClearRequest(h, PowerRequestSystemRequired);
            let _ = CloseHandle(h);
            return None;
        }
        Some(h.0 as usize)
    }
}

#[test]
fn keep_awake_can_be_called_twice() {
    let mut slot = None;
    let mut created = 0;
    let mut cleared = 0;
    for on in [true, true, false, false] {
        update_request(
            &mut slot,
            on,
            || {
                created += 1;
                Some(1)
            },
            |h| {
                assert_eq!(h, 1);
                cleared += 1;
            },
        );
        assert_eq!(slot.is_some(), on);
    }
    assert_eq!((created, cleared), (1, 1));
}
