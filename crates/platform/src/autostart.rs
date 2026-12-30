//! Bật và tắt khởi động cùng Windows cho người dùng hiện tại.
//!
//! Dùng tác vụ chạy lúc đăng nhập. Windows 11 giữ các mục trong khoá Run tới khi máy rảnh, đo được 105 giây sau khi
//! Explorer lên, còn tác vụ thì chạy ngay. Tác vụ của chính mình không cần quyền quản trị. Máy nào không cho tạo tác vụ
//! thì vẫn dùng khoá Run.

use std::env;
use std::io;
use std::path::Path;

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ,
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegGetValueW, RegOpenKeyExW, RegSetValueExW,
};
use windows::Win32::Foundation::{E_INVALIDARG, VARIANT_FALSE, VARIANT_TRUE};
use windows::Win32::System::TaskScheduler::{
    IExecAction, ILogonTrigger, TASK_ACTION_EXEC, TASK_CREATE_OR_UPDATE, TASK_LOGON_INTERACTIVE_TOKEN, TASK_TRIGGER_LOGON,
};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{BSTR, HSTRING, Interface, PCWSTR, w};

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const APPROVED_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run");
const VALUE_NAME: PCWSTR = w!("Tasba");

struct RegKey(HKEY);

impl Drop for RegKey {
    fn drop(&mut self) {
        // SAFETY: Handle registry được mở hoặc tạo hợp lệ trong mô-đun này.
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

fn win32_err(err: WIN32_ERROR) -> io::Error {
    io::Error::from_raw_os_error(err.0 as i32)
}

fn command_for(exe: &Path) -> String {
    format!("\"{}\" --guard", exe.display())
}

fn encode_wide_nul(s: &str) -> Vec<u8> {
    s.encode_utf16()
        .chain(std::iter::once(0))
        .flat_map(u16::to_le_bytes)
        .collect()
}

/// Tên tác vụ, mỗi tài khoản một cái. Không đọc được tài khoản thì trả về rỗng, tức là chỉ dùng khoá Run.
pub(crate) fn task_name() -> String {
    crate::hooks::pipe::user().map(|sid| format!("Tasba Startup {sid}")).unwrap_or_default()
}

/// Pilune đang chạy cùng Windows thì Tasba nhận việc đó, và tác vụ của Pilune bị tắt chứ không xoá, để còn bật lại được.
pub(crate) fn adopt_old() -> io::Result<()> {
    let Ok(sid) = crate::hooks::pipe::user() else { return Ok(()) };
    hand_over(RUN_KEY, &format!("Pilune Startup {sid}"), &task_name(), &env::current_exe()?)
}

fn hand_over(run_key: &str, old: &str, new: &str, exe: &Path) -> io::Result<()> {
    if !task_on(old) {
        return Ok(());
    }
    set_in(run_key, new, exe, true)?;
    crate::clean::com(|| {
        // SAFETY: Chỉ tắt tác vụ có đúng tên này, trong apartment hiện tại.
        unsafe { crate::clean::scheduler()?.1.GetTask(&BSTR::from(old))?.SetEnabled(VARIANT_FALSE) }
    })?;
    Ok(())
}

pub fn enabled() -> bool {
    enabled_in(RUN_KEY, &task_name())
}

pub(crate) fn enabled_in(run_key: &str, task: &str) -> bool {
    task_on(task) || enabled_at(run_key)
}

fn task_on(name: &str) -> bool {
    !name.is_empty()
        && crate::clean::com(|| {
            // SAFETY: Chỉ tra tác vụ theo tên trong apartment hiện tại.
            unsafe { crate::clean::scheduler()?.1.GetTask(&BSTR::from(name))?.Enabled() }
        })
        .is_ok_and(|on| on.as_bool())
}

fn add_task(name: &str, exe: &Path) -> windows::core::Result<()> {
    let sid = crate::hooks::pipe::user()?;
    let path = exe.to_str().ok_or(E_INVALIDARG)?;
    crate::clean::com(|| {
        // SAFETY: Các giao diện COM sống trong apartment hiện tại, chuỗi sống suốt từng lời gọi.
        unsafe {
            let (service, folder) = crate::clean::scheduler()?;
            let task = service.NewTask(0)?;
            let user = BSTR::from(sid.as_str());
            task.Principal()?.SetUserId(&user)?;
            task.Principal()?.SetLogonType(TASK_LOGON_INTERACTIVE_TOKEN)?;
            let trigger: ILogonTrigger = task.Triggers()?.Create(TASK_TRIGGER_LOGON)?.cast()?;
            trigger.SetUserId(&user)?;
            let settings = task.Settings()?;
            settings.SetDisallowStartIfOnBatteries(VARIANT_FALSE)?;
            settings.SetStopIfGoingOnBatteries(VARIANT_FALSE)?;
            settings.SetExecutionTimeLimit(&BSTR::from("PT0S"))?;
            settings.SetAllowHardTerminate(VARIANT_TRUE)?;
            // Mặc định là 7, Windows hạ cả CPU lẫn ổ đĩa của tiến trình.
            settings.SetPriority(4)?;
            let action: IExecAction = task.Actions()?.Create(TASK_ACTION_EXEC)?.cast()?;
            action.SetPath(&BSTR::from(format!("\"{path}\"")))?;
            action.SetArguments(&BSTR::from("--guard"))?;
            if let Some(dir) = exe.parent().and_then(Path::to_str) {
                action.SetWorkingDirectory(&BSTR::from(dir))?;
            }
            let v = VARIANT::default();
            folder.RegisterTaskDefinition(&BSTR::from(name), &task, TASK_CREATE_OR_UPDATE.0, &VARIANT::from(sid.as_str()), &v, TASK_LOGON_INTERACTIVE_TOKEN, &v)?;
            Ok(())
        }
    })
}

fn remove_task(name: &str) -> io::Result<()> {
    if name.is_empty() {
        return Ok(());
    }
    let done = crate::clean::com(|| {
        // SAFETY: Chỉ xoá tác vụ có đúng tên này.
        unsafe { crate::clean::scheduler()?.1.DeleteTask(&BSTR::from(name), 0) }
    });
    match done {
        Err(e) if e.code() != ERROR_FILE_NOT_FOUND.to_hresult() => Err(e.into()),
        _ => Ok(()),
    }
}

/// Đặt hoặc bỏ cả hai chỗ, để không bao giờ chạy hai lần.
pub(crate) fn set_in(run_key: &str, task: &str, exe: &Path, on: bool) -> io::Result<()> {
    if on && !task.is_empty() && add_task(task, exe).is_ok() {
        return set_at(run_key, exe, false);
    }
    if !on {
        remove_task(task)?;
    }
    set_at(run_key, exe, on)
}

/// Bản cũ đăng ký trong khoá Run thì chuyển sang tác vụ. Mục mà người dùng đã tắt trong Windows thì để yên.
pub fn upgrade() -> io::Result<()> {
    let task = task_name();
    if !enabled_at(RUN_KEY) || task.is_empty() || task_on(&task) || blocked_by_windows() {
        return Ok(());
    }
    set(true)
}

/// Người dùng tắt mục này trong Task Manager hoặc Cài đặt Windows: byte đầu là số lẻ.
fn blocked_by_windows() -> bool {
    let mut data = [0u8; 12];
    let mut size = data.len() as u32;
    // SAFETY: Bộ đệm và độ dài khớp nhau, Windows không ghi quá.
    let err = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, APPROVED_KEY, VALUE_NAME, RRF_RT_REG_BINARY, None, Some(data.as_mut_ptr().cast()), Some(&mut size))
    };
    err == ERROR_SUCCESS && data[0] & 1 == 1
}

pub(crate) fn enabled_at(subkey: &str) -> bool {
    let subkey = HSTRING::from(subkey);
    let mut size = 0u32;
    // SAFETY: Truy vấn kích thước giá trị REG_SZ tại khoá Run đã chỉ định.
    let err = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &subkey,
            VALUE_NAME,
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut size),
        )
    };
    if err != ERROR_SUCCESS || size <= 2 {
        return false;
    }
    let mut buf = vec![0u16; (size as usize).div_ceil(2)];
    let mut bytes = (buf.len() * 2) as u32;
    // SAFETY: buf có đúng kích thước bytes đã báo cho RegGetValueW.
    let err = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &subkey,
            VALUE_NAME,
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    if err != ERROR_SUCCESS {
        return false;
    }
    let units = (bytes as usize / 2).min(buf.len());
    let end = buf[..units].iter().position(|&c| c == 0).unwrap_or(units);
    !String::from_utf16_lossy(&buf[..end]).trim().is_empty()
}

pub fn set(on: bool) -> io::Result<()> {
    if on {
        let exe = env::current_exe()?;
        set_in(RUN_KEY, &task_name(), &exe, true)
    } else {
        set_in(RUN_KEY, &task_name(), Path::new(""), false)
    }
}

pub(crate) fn set_at(subkey: &str, exe: &Path, on: bool) -> io::Result<()> {
    let subkey = HSTRING::from(subkey);
    if on {
        let data = encode_wide_nul(&command_for(exe));
        let mut raw = HKEY::default();
        // SAFETY: Mở hoặc tạo khoá Run trong HKCU với quyền ghi giá trị.
        let err = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                &subkey,
                None,
                None,
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut raw,
                None,
            )
        };
        if err != ERROR_SUCCESS {
            return Err(win32_err(err));
        }
        let key = RegKey(raw);
        // SAFETY: key hợp lệ và data là chuỗi UTF-16LE kết thúc bằng NUL.
        let err = unsafe { RegSetValueExW(key.0, VALUE_NAME, None, REG_SZ, Some(&data)) };
        if err != ERROR_SUCCESS {
            return Err(win32_err(err));
        }
        Ok(())
    } else {
        let mut raw = HKEY::default();
        // SAFETY: Mở khoá Run trong HKCU để xoá giá trị Pilune nếu có.
        let err =
            unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, &subkey, None, KEY_SET_VALUE, &mut raw) };
        if err == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        if err != ERROR_SUCCESS {
            return Err(win32_err(err));
        }
        let key = RegKey(raw);
        // SAFETY: key hợp lệ, xoá giá trị Pilune nếu tồn tại.
        let err = unsafe { RegDeleteValueW(key.0, VALUE_NAME) };
        if err == ERROR_SUCCESS || err == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            Err(win32_err(err))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_quotes_path_with_spaces() {
        let with_space = Path::new(r"C:\Program Files\Tasba App\tasba.exe");
        assert_eq!(
            command_for(with_space),
            r#""C:\Program Files\Tasba App\tasba.exe" --guard"#
        );

        let plain = Path::new(r"C:\Tasba\tasba.exe");
        assert_eq!(command_for(plain), r#""C:\Tasba\tasba.exe" --guard"#);
    }

    #[test]
    fn startup_moves_to_the_new_name_and_the_old_task_is_only_turned_off() {
        let id = std::process::id();
        let (old, new, run) = (format!("Tasba thu cu {id}"), format!("Tasba thu moi {id}"), format!("Software\\Tasba-thu-chuyen-{id}"));
        let exe = Path::new(r"C:\khong co\tasba.exe");
        hand_over(&run, &old, &new, exe).unwrap();
        let untouched = !task_on(&new);
        add_task(&old, exe).unwrap();
        hand_over(&run, &old, &new, exe).unwrap();
        let (old_on, new_on) = (task_on(&old), task_on(&new));
        let kept = crate::clean::com(|| {
            // SAFETY: Chỉ tra tác vụ vừa tạo.
            unsafe { crate::clean::scheduler()?.1.GetTask(&BSTR::from(old.as_str())).map(|_| ()) }
        }).is_ok();
        remove_task(&old).unwrap();
        remove_task(&new).unwrap();
        // SAFETY: Khoá thử của riêng bài này.
        unsafe { let _ = windows::Win32::System::Registry::RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(run)); }
        assert!(untouched && !old_on && new_on && kept);
    }

    /// Tác vụ thử có tên riêng và trỏ vào file không tồn tại, bài thử xoá ngay khi xong.
    #[test]
    fn signs_in_through_a_task_and_leaves_nothing_behind() {
        let id = std::process::id();
        let (task, run) = (format!("Tasba thu {id}"), format!("Software\\Pilune-thu-tu-chay-{id}"));
        let exe = Path::new(r"C:\khong co\tasba.exe");
        set_at(&run, exe, true).unwrap();
        set_in(&run, &task, exe, true).unwrap();
        // Đọc lại đúng những gì quyết định việc chạy ngay: không chờ, không hạ ưu tiên, không dừng khi chạy pin.
        let xml = crate::clean::com(|| {
            // SAFETY: Chỉ đọc tác vụ vừa tạo.
            unsafe { crate::clean::scheduler()?.1.GetTask(&BSTR::from(task.as_str()))?.Xml() }
        });
        let (on, still_in_run) = (task_on(&task), enabled_at(&run));
        set_in(&run, &task, exe, false).unwrap();
        let after = enabled_in(&run, &task);
        // SAFETY: Khoá thử của riêng bài này.
        unsafe { let _ = windows::Win32::System::Registry::RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(run)); }
        assert!(on && !still_in_run && !after);
        let xml = String::from_utf16_lossy(&xml.unwrap());
        for want in ["<LogonTrigger>", "<Priority>4</Priority>", "<ExecutionTimeLimit>PT0S<", "<Arguments>--guard<", "<StopIfGoingOnBatteries>false<"] {
            assert!(xml.contains(want), "{want}");
        }
        assert!(!xml.contains("<Delay>") && !xml.contains("HighestAvailable"));
    }

    #[test]
    fn encode_wide_nul_adds_utf16_terminator() {
        let bytes = encode_wide_nul("Ađ");
        assert_eq!(bytes, [b'A', 0, 0x11, 0x01, 0, 0]);
    }
}
