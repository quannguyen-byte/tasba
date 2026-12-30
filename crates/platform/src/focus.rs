//! Đọc thanh địa chỉ trong tiến trình phụ, vì một provider UIA có thể treo cả lời gọi COM.
use pilune_core::{
    focus::{self, Probe},
    msg::{Emit, Event},
};
use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    process::{Command, Stdio},
    sync::Arc,
};
use windows::Win32::{
    Foundation::{CloseHandle, HANDLE, HWND, WAIT_OBJECT_0},
    Security::TOKEN_QUERY,
    System::{
        Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
        Threading::*,
    },
    UI::{Accessibility::*, WindowsAndMessaging::*},
};

pub const ARG: &str = "--focus-address";

fn target(hwnd: HWND, web: bool) -> Option<u32> {
    let mut pid = 0;
    // SAFETY: Chỉ truy vấn cửa sổ trước mặt. Nếu thiếu quyền đọc token thì bỏ qua.
    unsafe {
        if hwnd != GetForegroundWindow() || IsIconic(hwnd).as_bool() {
            return None;
        }
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == std::process::id() {
            return None;
        }
        let (exe, _) = crate::apps::query_exe_and_start(pid)?;
        if focus::protected(&exe) || web && !focus::browser(&exe) {
            return None;
        }
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut token = HANDLE::default();
        let result = OpenProcessToken(process, TOKEN_QUERY, &mut token);
        let _ = CloseHandle(process);
        result.ok()?;
        let elevated = crate::clips::is_token_elevated(token);
        let _ = CloseHandle(token);
        (elevated == Some(false)).then_some(pid)
    }
}

fn request_minimize(hwnd: HWND) -> bool {
    // SAFETY: ShowWindowAsync không đợi tiến trình sở hữu cửa sổ.
    unsafe { ShowWindowAsync(hwnd, SW_MINIMIZE).as_bool() }
}

fn minimize_front(hwnd: HWND) -> bool {
    // SAFETY: Chỉ yêu cầu thu nhỏ bất đồng bộ, không gửi phím hay đóng cửa sổ.
    unsafe { GetForegroundWindow() == hwnd && request_minimize(hwnd) }
}

pub fn minimize(probe: Probe, title: &str, web: bool) -> bool {
    let hwnd = HWND(probe.window as _);
    target(hwnd, web).is_some()
        && crate::apps::read_window_title(hwnd) == title
        && minimize_front(hwnd)
}

pub struct Reading(Arc<OwnedHandle>);
impl Drop for Reading {
    fn drop(&mut self) {
        // SAFETY: Arc giữ sự kiện sống tới sau khi luồng đọc thoát.
        unsafe {
            let _ = SetEvent(HANDLE(self.0.as_raw_handle()));
        }
    }
}

pub fn read(probe: Probe, sites: Vec<String>, emit: Emit) -> Option<Reading> {
    let pid = target(HWND(probe.window as _), true)?;
    // SAFETY: Sự kiện riêng không đặt tên, chuyển quyền sở hữu duy nhất sang OwnedHandle.
    let stop = Arc::new(unsafe {
        OwnedHandle::from_raw_handle(CreateEventW(None, true, false, None).ok()?.0)
    });
    let reading = Reading(stop.clone());
    crate::worker::aside(move || {
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let Ok(mut child) = Command::new(exe)
            .arg(ARG)
            .arg(probe.window.to_string())
            .arg(pid.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        else {
            return;
        };
        // SAFETY: Cả hai handle đều sống trong suốt lệnh chờ. Chỉ dừng tiến trình phụ của chính Pilune.
        let result = unsafe {
            WaitForMultipleObjects(
                &[HANDLE(child.as_raw_handle()), HANDLE(stop.as_raw_handle())],
                false,
                1500,
            )
        };
        if result != WAIT_OBJECT_0 {
            let _ = child.kill();
            let _ = child.wait();
            return;
        }
        let Ok(output) = child.wait_with_output() else {
            return;
        };
        let Ok(host) = String::from_utf8(output.stdout) else {
            return;
        };
        if output.status.success()
            && let Some(site) = sites.into_iter().find(|s| focus::matches_site(&host, s))
        {
            emit(Event::FocusMatch(probe, site));
        }
    });
    Some(reading)
}

pub fn helper(args: &[String]) -> Option<()> {
    let hwnd = HWND(args.get(1)?.parse::<isize>().ok()? as _);
    let pid = args.get(2)?.parse::<u32>().ok()?;
    if target(hwnd, true)? != pid {
        return None;
    }
    let _com = crate::icons::ComGuard::init();
    let host = address(hwnd)?;
    if target(hwnd, true)? != pid {
        return None;
    }
    use std::io::Write;
    std::io::stdout().write_all(host.as_bytes()).ok()
}

fn address(hwnd: HWND) -> Option<String> {
    // SAFETY: COM đã khởi tạo trên luồng này. Không chuyển giao diện COM sang luồng khác.
    unsafe {
        let ui: IUIAutomation2 =
            CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).ok()?;
        ui.SetConnectionTimeout(400).ok()?;
        ui.SetTransactionTimeout(400).ok()?;
        let walker = ui.ControlViewWalker().ok()?;
        let root = ui.ElementFromHandle(hwnd).ok()?;
        visit(&walker, &root, 16, &mut 300)
    }
}
fn visit(
    walker: &IUIAutomationTreeWalker,
    parent: &IUIAutomationElement,
    depth: u8,
    left: &mut usize,
) -> Option<String> {
    if depth == 0 || *left == 0 {
        return None;
    }
    // SAFETY: Chỉ duyệt cây điều khiển trình duyệt, bỏ qua hẳn tài liệu web và ô đang gõ.
    unsafe {
        let mut child = walker.GetFirstChildElement(parent).ok()?;
        while *left > 0 {
            *left -= 1;
            let ty = child.CurrentControlType().ok()?;
            if ty == UIA_EditControlTypeId {
                let id = String::from_utf16(&child.CurrentAutomationId().ok()?).ok()?;
                let class = String::from_utf16(&child.CurrentClassName().ok()?).ok()?;
                if (matches!(
                    id.as_str(),
                    "urlbar-input" | "addressEditBox" | "address-field" | "urlbar" | "addressBar"
                ) || class == "OmniboxViewViews"
                    || cfg!(test) && id == "9217")
                    && !child.CurrentHasKeyboardFocus().ok()?.as_bool()
                    && !child.CurrentIsOffscreen().ok()?.as_bool()
                {
                    let value: IUIAutomationValuePattern =
                        child.GetCurrentPatternAs(UIA_ValuePatternId).ok()?;
                    return focus::host(&String::from_utf16(&value.CurrentValue().ok()?).ok()?);
                }
            } else if ty != UIA_DocumentControlTypeId
                && ty != UIA_TabControlTypeId
                && ty != UIA_ListControlTypeId
                && let Some(host) = visit(walker, &child, depth - 1, left)
            {
                return Some(host);
            }
            child = walker.GetNextSiblingElement(&child).ok()?;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::{Win32::System::StationsAndDesktops::*, core::w};

    fn isolated(check: fn(HWND)) {
        std::thread::spawn(move || {
            // SAFETY: Luồng mới tạo desktop riêng, không đổi desktop người dùng.
            unsafe {
                let desk = CreateDesktopW(
                    w!("Pilune.Focus.Test"),
                    None,
                    None,
                    Default::default(),
                    0x1ff,
                    None,
                )
                .unwrap();
                SetThreadDesktop(desk).unwrap();
                let win = CreateWindowExW(
                    Default::default(),
                    w!("STATIC"),
                    w!("Focus"),
                    WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                    0,
                    0,
                    640,
                    320,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap();
                let edit = CreateWindowExW(
                    Default::default(),
                    w!("EDIT"),
                    w!("https://m.example.org/test"),
                    WS_CHILD | WS_VISIBLE,
                    10,
                    10,
                    460,
                    48,
                    Some(win),
                    Some(HMENU(9217 as _)),
                    None,
                    None,
                )
                .unwrap();
                check(win);
                assert!(IsWindow(Some(edit)).as_bool());
                DestroyWindow(win).unwrap();
            }
        })
        .join()
        .unwrap();
    }

    #[test]
    fn minimize_on_hidden_desktop() {
        isolated(|win| {
            assert!(target(win, false).is_none());
            assert!(request_minimize(win));
            // SAFETY: Chỉ phát tin của cửa sổ thử trên desktop riêng.
            unsafe {
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&msg);
                }
                assert!(IsIconic(win).as_bool());
            }
        });
    }

    #[test]
    #[ignore = "UIA trên thanh địa chỉ giả ở desktop riêng"]
    fn address_on_hidden_desktop() {
        isolated(|win| {
            let _com = crate::icons::ComGuard::init();
            assert_eq!(address(win).as_deref(), Some("m.example.org"));
        });
    }
}
