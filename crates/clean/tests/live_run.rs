//! Chạy đúng file pilune-clean.exe, ở mức quyền thường, trên cửa sổ ẩn của riêng bài thử.
use std::process::{Command, ExitStatus};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

fn helper(args: &[&str]) -> ExitStatus {
    Command::new(env!("CARGO_BIN_EXE_tasba-clean"))
        .args(args)
        // File yêu cầu quyền quản trị; dòng này cho nó chạy ở quyền thường, không hiện hộp hỏi.
        .env("__COMPAT_LAYER", "RunAsInvoker")
        .status()
        .unwrap()
}

#[test]
fn close_reaches_the_window() {
    // SAFETY: Cửa sổ ẩn của luồng này, sống tới khi nhận WM_CLOSE hoặc bị huỷ ở cuối.
    unsafe {
        let hwnd = CreateWindowExW(
            WS_EX_NOACTIVATE,
            w!("STATIC"),
            w!("Tasba thử"),
            WS_POPUP,
            -9000,
            -9000,
            10,
            10,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let (id, pid) = ((hwnd.0 as usize).to_string(), std::process::id().to_string());

        assert!(!helper(&["--close", &id, "8"]).success(), "PID không khớp thì phải từ chối");
        assert!(!helper(&["--close", &id, &pid]).success(), "cửa sổ ẩn thì phải từ chối");
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        assert!(helper(&["--close", &id, &pid]).success(), "trợ thủ không làm được việc");

        let mut msg = MSG::default();
        assert!(
            PeekMessageW(&mut msg, Some(hwnd), WM_CLOSE, WM_CLOSE, PM_REMOVE).as_bool(),
            "cửa sổ không nhận WM_CLOSE"
        );
        DestroyWindow(hwnd).unwrap();
    }
}

#[test]
fn helper_denied_on_private_desktop() {
    use windows::{
        Win32::{
            Foundation::*,
            System::{StationsAndDesktops::*, Threading::*},
        },
        core::{HSTRING, PWSTR},
    };
    if std::env::var_os("PILUNE_TEST_ELEVATED").is_none() {
        assert!(
            Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "helper_denied_on_private_desktop"])
                .env("PILUNE_TEST_ELEVATED", "1")
                .env("__COMPAT_LAYER", "RunAsInvoker")
                .status()
                .unwrap()
                .success()
        );
        return;
    }
    assert_eq!(std::env::var("__COMPAT_LAYER").unwrap(), "RunAsInvoker");
    let exe = HSTRING::from(env!("CARGO_BIN_EXE_tasba-clean"));
    let mut cmd: Vec<_> = "tasba-clean.exe --serve\0".encode_utf16().collect();
    let mut name: Vec<_> = format!("PilunePhim{}\0", std::process::id())
        .encode_utf16()
        .collect();
    // SAFETY: Chỉ chạy bản thử trên desktop riêng, không đổi desktop hiển thị.
    unsafe {
        let desk = CreateDesktopW(
            windows::core::PCWSTR(name.as_ptr()),
            None,
            None,
            Default::default(),
            0x1ff,
            None,
        )
        .unwrap();
        let si = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            lpDesktop: PWSTR(name.as_mut_ptr()),
            ..Default::default()
        };
        let mut pi = PROCESS_INFORMATION::default();
        CreateProcessW(
            &exe,
            Some(PWSTR(cmd.as_mut_ptr())),
            None,
            None,
            false,
            CREATE_NO_WINDOW,
            None,
            None,
            &si,
            &mut pi,
        )
        .unwrap();
        let wait = WaitForSingleObject(pi.hProcess, 10000);
        let mut code = 0;
        GetExitCodeProcess(pi.hProcess, &mut code).unwrap();
        CloseHandle(pi.hThread).unwrap();
        CloseHandle(pi.hProcess).unwrap();
        CloseDesktop(desk).unwrap();
        assert_eq!(wait, WAIT_OBJECT_0);
        assert_eq!(code, 3);
    }
}
