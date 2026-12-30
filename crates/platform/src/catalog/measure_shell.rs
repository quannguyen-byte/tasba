//! Chạy riêng, không mở ứng dụng, không ghi tên khoá, đường dẫn hay tiêu đề.
use super::*;
use windows::{
    Wdk::System::Threading::{NtQueryInformationProcess, ProcessHandleInformation},
    Win32::System::{
        Registry::*,
        Threading::{CreateEventW, GetCurrentProcess},
    },
    core::Owned,
};

#[derive(Clone, Copy, Default)]
#[repr(C)]
struct Entry {
    handle: usize,
    counts: [usize; 2],
    access: u32,
    kind: u32,
    flags: [u32; 2],
}

pub(crate) fn counts() -> [usize; 4] {
    #[repr(C)]
    struct Snapshot {
        len: usize,
        reserved: usize,
        items: [Entry; 32768],
    }
    let mut data = Box::<Snapshot>::new_uninit();
    // SAFETY: Hai handle mẫu thuộc luồng thử. Bộ đệm căn theo Snapshot, kiểm tra
    // kích thước và số phần tử trước khi đọc phần Windows đã ghi.
    unsafe {
        let mut key = HKEY::default();
        RegOpenKeyExW(HKEY_CURRENT_USER, w!("Software"), None, KEY_READ, &mut key)
            .ok()
            .unwrap();
        let key = Owned::new(key);
        let event = Owned::new(CreateEventW(None, false, false, None).unwrap());
        let mut used = 0;
        let p = data.as_mut_ptr();
        NtQueryInformationProcess(
            GetCurrentProcess(),
            ProcessHandleInformation,
            p.cast(),
            size_of::<Snapshot>() as u32,
            &mut used,
        )
        .ok()
        .unwrap();
        let header = 2 * size_of::<usize>();
        assert!((header..=size_of::<Snapshot>()).contains(&(used as usize)));
        let len = (*p).len;
        assert!(len <= (used as usize - header) / size_of::<Entry>());
        let rows = std::slice::from_raw_parts((&raw const (*p).items).cast::<Entry>(), len);
        let kind = |h| rows.iter().find(|e| e.handle == h).unwrap().kind;
        let count = |k| rows.iter().filter(|e| e.kind == k).count();
        [
            len - 2,
            count(kind(key.0 as usize)) - 1,
            count(kind(event.0 as usize)) - 1,
            count(56),
        ]
    }
}

pub(crate) fn repeat<T>(name: &str, mut action: impl FnMut() -> T) {
    let mut samples = vec![counts()];
    for i in 1..=50 {
        std::hint::black_box(action());
        if matches!(i, 1 | 10 | 50) {
            samples.push(counts());
        }
    }
    eprintln!("{name} [tổng, Key, Event, 56] {samples:?}");
}

#[test]
#[ignore]
fn measure_shell_handles() {
    use windows::Win32::UI::Shell::{
        BHID_AssociationArray, BHID_SFUIObject, IContextMenu, IQueryAssociations,
    };
    let _com = ComGuard::init();
    let exe = std::env::current_exe().unwrap();
    let path = exe.to_str().unwrap();
    repeat("ImageFactory", || icons::plain_icon(path, 32).unwrap());
    repeat("SHGetFileInfo", || crate::shelf::type_icon(".exe").unwrap());
    repeat("tray", crate::tray::default_pins);
    repeat("pins", apps::taskbar_pins);
    repeat("tên", || apps::resolve_app_name(path, None));
    repeat("icon STA tạm", || {
        std::thread::scope(|s| {
            s.spawn(|| icons::plain_icon(path, 32).unwrap())
                .join()
                .unwrap()
        })
    });
    let file = windows::core::HSTRING::from(path);
    // SAFETY: Chỉ lấy giao diện của mục trên cùng STA, thả sau mỗi lần, không gọi lệnh menu.
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(&file, None).unwrap();
        repeat("liên kết", || {
            item.BindToHandler::<_, IQueryAssociations>(None, &BHID_AssociationArray)
                .unwrap()
        });
        repeat("menu", || {
            item.BindToHandler::<_, IContextMenu>(None, &BHID_SFUIObject)
                .unwrap()
        });
    }
    // Chỉ thử tra verb không tồn tại, cấm UI, không chạy tệp đích.
    let invalid =
        || assert!(shell_exec_file(w!("pilune-test-no-such-verb"), path, None, None).is_err());
    repeat("verb", invalid);
    repeat("verb STA tạm", || {
        std::thread::scope(|s| {
            s.spawn(|| {
                let _com = ComGuard::init();
                invalid();
            })
            .join()
            .unwrap()
        })
    });
}

#[test]
#[ignore]
fn measure_shell_handles_catalog() {
    let _com = ComGuard::init();
    repeat("AppsFolder", || assert!(!scan_apps_detailed().is_empty()));
}

#[test]
#[ignore]
fn measure_shell_success() {
    use windows::Win32::UI::{
        Shell::{SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS},
        WindowsAndMessaging::SW_HIDE,
    };
    let _com = ComGuard::init();
    let exe = std::env::current_exe().unwrap();
    let file = windows::core::HSTRING::from(exe.as_path());
    let run = |mask, target: &windows::core::HSTRING| {
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_FLAG_NO_UI | SEE_MASK_NOCLOSEPROCESS | mask,
            lpVerb: w!("open"),
            lpFile: PCWSTR(target.as_ptr()),
            lpParameters: if target == &file {
                w!("--list --exact pilune_no_such_test")
            } else {
                PCWSTR::null()
            },
            nShow: SW_HIDE.0,
            ..Default::default()
        };
        // SAFETY: Chỉ chạy chính tệp thử ở chế độ liệt kê rỗng, không chạy thanh.
        // Chuỗi sống tới khi lời gọi trả về. Chuyển handle con về luồng chờ.
        unsafe {
            ShellExecuteExW(&mut info).unwrap();
            info.hProcess.0 as usize
        }
    };
    let wait = |raw| {
        // SAFETY: Nhận đúng một lần handle do SEE_MASK_NOCLOSEPROCESS trả về.
        unsafe {
            let h = Owned::new(HANDLE(raw as _));
            assert_eq!(WaitForSingleObject(*h, 10000), WAIT_OBJECT_0);
        }
    };
    let temporary = |target: &windows::core::HSTRING, mask| {
        let raw = std::thread::scope(|s| {
            s.spawn(|| {
                let _com = ComGuard::init();
                run(mask, target)
            })
            .join()
            .unwrap()
        });
        wait(raw);
    };
    repeat("mở STA tạm", || temporary(&file, 0));
    repeat("mở STA tạm đồng bộ", || {
        temporary(&file, SEE_MASK_NOASYNC)
    });
    repeat("mở STA dài", || wait(run(0, &file)));
    let path = fixture();
    let shortcut = windows::core::HSTRING::from(path.0.as_path());
    repeat("mở lnk STA tạm", || temporary(&shortcut, 0));
    repeat("mở lnk đồng bộ", || {
        temporary(&shortcut, SEE_MASK_NOASYNC)
    });
}

fn fixture() -> TempFileGuard {
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
    let _com = ComGuard::init();
    let file = windows::core::HSTRING::from(std::env::current_exe().unwrap().as_path());
    let path = std::env::temp_dir().join(format!("pilune-shell-{}.lnk", std::process::id()));
    assert!(!path.exists());
    let shortcut = windows::core::HSTRING::from(path.as_path());
    // SAFETY: Tạo lối tắt tạm tới chính chương trình thử, chỉ liệt kê, không mở giao diện.
    unsafe {
        use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile};
        use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
        link.SetPath(&file).unwrap();
        link.SetArguments(w!("--list --exact pilune_no_such_test"))
            .unwrap();
        link.SetShowCmd(SW_HIDE).unwrap();
        link.cast::<IPersistFile>()
            .unwrap()
            .Save(&shortcut, true)
            .unwrap();
    }
    TempFileGuard(path)
}

#[test]
#[ignore]
fn isolated_link_child() {
    let path = fixture();
    apps::open_shortcut(&path.0).unwrap();
}

#[test]
#[ignore]
fn measure_shell_isolated() {
    use std::process::Stdio;
    let exe = std::env::current_exe().unwrap();
    let mut warm = None;
    repeat("mở lnk cách ly", || {
        let status = Command::new(&exe)
            .args([
                "--exact",
                "catalog::measure_shell::isolated_link_child",
                "--ignored",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        let [total, keys, _, _] = counts();
        let (first, initial) = *warm.get_or_insert((total, keys));
        assert!(keys <= initial + 2 && total <= first + 12);
    });
}
