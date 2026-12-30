use pilune_core::t;
use super::*;
use std::{
    fs::{File, OpenOptions},
    io::{Read, Write},
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle},
    },
    time::Instant,
};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree},
        Security::{Authorization::*, *},
        Storage::FileSystem::*,
        System::{
            Com::CoCreateGuid, Pipes::*, SystemInformation::GetSystemWindowsDirectoryW,
            Threading::*,
        },
    },
    core::{HSTRING, w},
};
fn table() -> [(&'static str, &'static str); 10] {
    [
        ("Update Cleanup", t!("Bản cập nhật cũ", "Old updates")),
        ("Delivery Optimization Files", t!("Tệp tối ưu tải xuống", "Delivery optimization")),
        ("Previous Installations", t!("Bản Windows trước", "Previous Windows")),
        ("Temporary Setup Files", t!("File cài đặt tạm", "Setup temp files")),
        ("Upgrade Discarded Files", t!("File bỏ sau nâng cấp", "Upgrade leftovers")),
        ("Windows Upgrade Log Files", t!("Nhật ký nâng cấp", "Upgrade logs")),
        ("Setup Log Files", t!("Nhật ký cài đặt", "Setup logs")),
        ("System error memory dump files", t!("Bản ghi bộ nhớ lỗi", "Crash dumps")),
        ("System error minidump files", t!("Bản ghi lỗi nhỏ", "Minidumps")),
        ("", t!("File tạm Windows", "Windows temp files")),
    ]
}
fn path(id: &str) -> Option<String> {
    (id.len() == 32 && id.bytes().all(|x| x.is_ascii_hexdigit()))
        .then(|| format!(r"\\.\pipe\Pilune-Sweep-{id}"))
}
fn handle(f: &File) -> HANDLE {
    HANDLE(f.as_raw_handle())
}
fn alive(f: &File) -> Option<u32> {
    let mut n = 0;
    // SAFETY: handle pipe còn sống, chỉ hỏi số byte chờ đọc.
    unsafe { PeekNamedPipe(handle(f), None, 0, None, Some(&mut n), None) }.ok()?;
    Some(n)
}
fn receive(f: &mut File, c: &Cancel) -> Option<[u64; 10]> {
    let mut data = [0u64; 10];
    while alive(f)? < 80 {
        if stopped(c) {
            return None;
        }
        std::thread::sleep(Duration::from_millis(80))
    }
    for v in &mut data {
        let mut b = [0; 8];
        f.read_exact(&mut b).ok()?;
        *v = u64::from_le_bytes(b)
    }
    Some(data)
}
fn send(f: &mut File, data: [u64; 10]) -> Option<()> {
    f.write_all(&data.map(u64::to_le_bytes).concat()).ok()
}
fn server(id: &str) -> Option<File> {
    let name = HSTRING::from(path(id)?);
    // SAFETY: DACL chỉ cấp quyền chủ sở hữu và Administrators, pipe cục bộ một phiên.
    unsafe {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            w!("D:P(A;;GA;;;OW)(A;;GA;;;BA)"),
            SDDL_REVISION_1,
            &mut sd,
            None,
        )
        .ok()?;
        let sa = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            ..Default::default()
        };
        let h = CreateNamedPipeW(
            &name,
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_REJECT_REMOTE_CLIENTS,
            1,
            1024,
            1024,
            0,
            Some(&sa),
        );
        let _ = LocalFree(Some(HLOCAL(sd.0)));
        if h.is_invalid() {
            return None;
        }
        Some(File::from_raw_handle(h.0))
    }
}
fn peer(f: &File, client: bool, expected: u32) -> bool {
    let mut pid = 0;
    // SAFETY: PID lấy trực tiếp từ kernel cho kết nối hiện tại.
    let ok = unsafe {
        if client {
            GetNamedPipeClientProcessId(handle(f), &mut pid)
        } else {
            GetNamedPipeServerProcessId(handle(f), &mut pid)
        }
    };
    ok.is_ok() && pid == expected && pid != 0
}
pub struct Link(File, [u64; 10]);
impl Link {
    pub fn start(c: &Cancel) -> Option<Self> {
        // SAFETY: tạo GUID mới không cần tham số đầu vào.
        let id = format!("{:032x}", unsafe { CoCreateGuid() }.ok()?.to_u128());
        let mut f = server(&id)?;
        let process = crate::clean::launch(
            &crate::clean::helper().ok()?,
            &format!("--clean {id} {}", std::process::id()),
        )
        .ok()?;
        let start = Instant::now();
        // SAFETY: giữ handle tiến trình đến khi xác minh xong.
        let connected = unsafe {
            let pid = GetProcessId(process);
            while !stopped(c)
                && start.elapsed() < Duration::from_secs(15)
                && !peer(&f, true, pid)
                && WaitForSingleObject(process, 40) == windows::Win32::Foundation::WAIT_TIMEOUT
            {
            }
            let ok = peer(&f, true, pid);
            let _ = CloseHandle(process);
            ok
        };
        if !connected || stopped(c) {
            return None;
        }
        let sizes = receive(&mut f, c)?;
        Some(Self(f, sizes))
    }
    pub fn rows(&self) -> Vec<Row> {
        table()
            .iter()
            .enumerate()
            .map(|(i, (_, name))| Row {
                id: format!("admin{i}"),
                name: (*name).into(),
                group: 1,
                note: if i == 2 {
                    t!("Mất hẳn · Không quay về bản Windows trước được nữa", "Permanent · Cannot restore previous Windows")
                } else {
                    t!("Mất hẳn · Cần quyền quản trị", "Permanent · Administrator rights needed")
                }
                .into(),
                bytes: self.1[i],
                drives: [(crate::widgets::disks::system_drive(), self.1[i])].into(),
                ..Row::default()
            })
            .collect()
    }
    pub fn clean(&mut self, ids: &[String], c: &Cancel) -> Option<u64> {
        let mask = (0..10)
            .filter(|i| ids.contains(&format!("admin{i}")))
            .fold(0u16, |m, i| m | (1 << i));
        self.0.write_all(&mask.to_le_bytes()).ok()?;
        Some(receive(&mut self.0, c)?.iter().sum())
    }
}
pub(super) fn temp_allowed(skip: &[String]) -> bool {
    let Some(root) = temp() else { return false };
    skip.iter().all(|s| {
        let p = std::path::Path::new(s);
        if !p.is_absolute() {
            return false;
        }
        let path = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let path = super::guard::fold(&path);
        let base = super::guard::fold(&root.path);
        !path.starts_with(&base) && !base.starts_with(&path)
    })
}
fn temp() -> Option<Root> {
    let mut b = [0u16; 512];
    // SAFETY: lấy thư mục hệ thống, không dùng biến môi trường phía gọi.
    let n = unsafe { GetSystemWindowsDirectoryW(Some(&mut b)) } as usize;
    let p = std::path::PathBuf::from(String::from_utf16(b.get(..n)?).ok()?).join("Temp");
    let r = Root::new(&p, true, &[])?;
    (r.path
        .to_str()?
        .trim_start_matches(r"\\?\")
        .eq_ignore_ascii_case(p.to_str()?))
    .then_some(r)
}
pub fn serve(name: &str, pid: &str) -> Option<()> {
    let mut f = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags((SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION).0)
        .open(path(name)?)
        .ok()?;
    if !peer(&f, false, pid.parse().ok()?) {
        return None;
    }
    let c = Cancel::default();
    let monitor = f.try_clone().ok()?;
    let flag = c.clone();
    std::thread::spawn(move || {
        while !stopped(&flag) && alive(&monitor).is_some() {
            std::thread::sleep(Duration::from_millis(40))
        }
        flag.store(true, Ordering::Release)
    });
    let root = temp();
    let run = |i: usize, delete: bool| {
        if i == 9 {
            let mut r = Row::default();
            if let Some(t) = &root {
                t.walk(delete, &c, &mut r)
            }
            r.bytes
        } else {
            volume::run(table()[i].0, delete, &c)
        }
    };
    let sizes = std::array::from_fn(|i| run(i, false));
    send(&mut f, sizes)?;
    let mut b = [0; 2];
    f.read_exact(&mut b).ok()?;
    let mask = u16::from_le_bytes(b);
    if mask == 0 || mask >= 1024 {
        return None;
    }
    let result = std::array::from_fn(|i| {
        if mask & (1 << i) != 0 && sizes[i] > 0 && !stopped(&c) {
            run(i, true)
        } else {
            0
        }
    });
    c.store(true, Ordering::Release);
    send(&mut f, result)
}

#[cfg(test)]
#[test]
fn fake_peer() {
    if let Ok(id) = std::env::var("PILUNE_TEST_PIPE") {
        let mut f = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path(&id).unwrap())
            .unwrap();
        assert!(peer(
            &f,
            false,
            std::env::var("PILUNE_TEST_PID").unwrap().parse().unwrap()
        ));
        send(&mut f, [7; 10]).unwrap();
        let mut b = [0; 2];
        f.read_exact(&mut b).unwrap();
        assert_eq!(u16::from_le_bytes(b), 4);
        send(&mut f, [2; 10]).unwrap();
        return;
    }
    // SAFETY: GUID dành riêng cho test.
    let id = format!("{:032x}", unsafe { CoCreateGuid() }.unwrap().to_u128());
    let mut f = server(&id).unwrap();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "sweep::admin::fake_peer"])
        .env("PILUNE_TEST_PIPE", &id)
        .env("PILUNE_TEST_PID", std::process::id().to_string())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while !peer(&f, true, child.id()) {
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(20))
    }
    assert!(!peer(&f, true, std::process::id()));
    let c = Cancel::default();
    let sizes = receive(&mut f, &c).unwrap();
    assert_eq!(sizes, [7; 10]);
    let mut link = Link(f, sizes);
    assert_eq!(link.clean(&["admin2".into()], &c), Some(20));
    assert!(child.wait().unwrap().success());
    assert!(path("../bad").is_none())
}
