//! Tên và icon của tiến trình trong bảng "Dùng nhiều nhất".
//!
//! Nhiều tiến trình ở đây không phải app: dịch vụ của Windows không cho mở để hỏi, công cụ dòng lệnh thì không nhúng icon.

use std::ffi::c_void;
use std::path::Path;

use pilune_core::widget::Glyph;
use windows::Win32::Foundation::UNICODE_STRING;
use windows::Win32::Storage::FileSystem::QueryDosDeviceW;
use windows::core::{PCWSTR, PWSTR};

use crate::{apps, icons};

const ICON_PX: u32 = 48;

/// Công cụ hay gặp khi code mà file chạy không có icon. Tên file bỏ `.exe`, viết thường.
const TOOLS: [(&str, &[&str]); 9] = [
    ("m-rust", &["rustc", "cargo", "rustdoc", "rustup", "clippy-driver", "rust-analyzer", "rustfmt"]),
    ("i-node", &["node"]),
    ("i-python", &["python", "python3", "pythonw", "uv"]),
    ("i-git", &["git", "git-remote-https", "git-lfs"]),
    ("m-github", &["gh"]),
    ("i-docker", &["docker", "dockerd", "containerd", "com.docker.backend", "com.docker.build"]),
    ("i-postgres", &["postgres", "psql"]),
    ("i-redis", &["redis-server"]),
    ("m-ollama", &["ollama", "ollama_llama_server"]),
];

/// `file` là tên file chạy lấy từ danh sách tiến trình. Gọi trên luồng nền.
pub(crate) fn describe(pid: u32, file: &str) -> (String, Option<Glyph>) {
    icons::ensure_worker_com();
    let (aumid, exe) = apps::query_process_identity(pid);
    let exe = exe.or_else(|| image_path(pid));
    let lower = file.to_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    // Phần bảo vệ của Windows: tên trong file là "Antimalware Service Executable", icon nằm ở file khác.
    if matches!(stem, "msmpeng" | "nissrv" | "mpdefendercoreservice" | "securityhealthservice") {
        let shield = icons::icon_from_exe(&in_windows(r"System32\SecurityHealthSystray.exe"), ICON_PX);
        return ("Microsoft Defender".into(), Some(shield.map_or(Glyph::Icon("k-shield-checkmark"), Glyph::Pic)));
    }
    let id = aumid.or_else(|| exe.clone());
    let name = id.as_deref().map_or_else(|| file.to_string(), |id| apps::resolve_app_name(id, exe.as_deref()));
    let own = id.as_deref().and_then(|id| icons::icon_for_app(id, exe.as_deref(), None, ICON_PX));
    let glyph = own.map(Glyph::Pic).or_else(|| stand_in(stem, exe.as_deref()));
    (name, glyph)
}

/// File không có icon của riêng nó: logo của công cụ, logo Windows cho thứ thuộc về Windows, còn lại là icon chương trình
/// mà Windows vẫn hiện cho file đó.
fn stand_in(stem: &str, exe: Option<&str>) -> Option<Glyph> {
    if let Some((logo, _)) = TOOLS.iter().find(|(_, names)| names.contains(&stem)) {
        return Some(Glyph::Icon(logo));
    }
    // Không có file chạy là phần nằm trong nhân: System, Registry, Memory Compression.
    let Some(exe) = exe.filter(|e| !e.to_lowercase().starts_with(&in_windows("").to_lowercase())) else {
        return Some(Glyph::Icon("i-windows11"));
    };
    icons::plain_icon(exe, ICON_PX).map(Glyph::Pic)
}

fn in_windows(rest: &str) -> String {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    format!(r"{root}\{rest}")
}

#[repr(C)]
struct ProcessImage {
    pid: *mut c_void,
    name: UNICODE_STRING,
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQuerySystemInformation(class: u32, info: *mut c_void, len: u32, needed: *mut u32) -> i32;
}

/// Đường dẫn file chạy của tiến trình không cho mở, như dịch vụ của Windows. Cách này không cần quyền trên tiến trình.
fn image_path(pid: u32) -> Option<String> {
    const SYSTEM_PROCESS_ID_INFORMATION: u32 = 88;
    let mut buf = vec![0u16; 1024];
    let mut info = ProcessImage {
        pid: pid as usize as *mut c_void,
        name: UNICODE_STRING { Length: 0, MaximumLength: 2048, Buffer: PWSTR(buf.as_mut_ptr()) },
    };
    // SAFETY: `info` trỏ tới bộ đệm 2048 byte còn sống, đúng cỡ đã ghi trong MaximumLength.
    let status = unsafe {
        let size = size_of::<ProcessImage>() as u32;
        NtQuerySystemInformation(SYSTEM_PROCESS_ID_INFORMATION, (&raw mut info).cast(), size, std::ptr::null_mut())
    };
    let path = String::from_utf16_lossy(buf.get(..usize::from(info.name.Length) / 2)?);
    if status < 0 || path.is_empty() {
        return None;
    }
    // Đường dẫn có dạng `\Device\HarddiskVolume3\Windows\...`, đổi về ổ đĩa.
    ('A'..='Z').find_map(|letter| {
        let drive = format!("{letter}:");
        let wide = icons::encode_wide_nul(&drive);
        let mut device = [0u16; 260];
        // SAFETY: `wide` kết thúc bằng NUL, `device` là mảng cục bộ có độ dài đi kèm.
        let len = unsafe { QueryDosDeviceW(PCWSTR(wide.as_ptr()), Some(&mut device)) } as usize;
        let device = String::from_utf16_lossy(device.get(..len)?.split(|&c| c == 0).next()?);
        let rest = path.strip_prefix(&device).filter(|r| !device.is_empty() && r.starts_with('\\'))?;
        Some(format!("{drive}{rest}")).filter(|p| Path::new(p).is_file())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pid_of(file: &str) -> u32 {
        let list = crate::clean::processes().unwrap();
        list.into_iter().find(|p| p.1.eq_ignore_ascii_case(file)).unwrap_or_else(|| panic!("{file} không chạy")).0
    }

    #[test]
    fn windows_services_have_a_name_and_an_icon() {
        // dwm chạy bằng tài khoản khác nên không mở được, vẫn phải ra tên thật.
        let (name, icon) = describe(pid_of("dwm.exe"), "dwm.exe");
        assert_ne!(name, "dwm.exe");
        assert!(icon.is_some());
        let (name, icon) = describe(4, "System");
        assert_eq!((name.as_str(), icon), ("System", Some(Glyph::Icon("i-windows11"))));
    }

    #[test]
    fn every_running_process_gets_an_icon() {
        let mut seen = std::collections::HashSet::new();
        let mut list = crate::clean::processes().unwrap();
        list.retain(|(_, file)| seen.insert(file.to_lowercase()));
        // Lấy icon qua Shell mất khoảng 0,1 giây mỗi file, nên thử 30 loại.
        let blank = list.iter().take(30).filter(|(pid, file)| describe(*pid, file).1.is_none()).count();
        assert_eq!(blank, 0, "trong 30 loại tiến trình");
    }

    #[test]
    fn command_line_tools_use_their_own_logo() {
        assert_eq!(stand_in("rustc", Some(r"C:\x\rustc.exe")), Some(Glyph::Icon("m-rust")));
        assert_eq!(stand_in("svchost", Some(&in_windows(r"System32\svchost.exe"))), Some(Glyph::Icon("i-windows11")));
    }
}
