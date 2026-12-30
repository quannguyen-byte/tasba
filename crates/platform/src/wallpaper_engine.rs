//! Wallpaper Engine install path, config, and preview images when it covers the desktop.

use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::process_names;
use windows::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW,
};
use windows::core::PCWSTR;

const REG_ROOT: &str = r"Software\WallpaperEngine";
const INSTALL_VALUE: &str = "installPath";
const CONFIG_MAX: usize = 8 * 1024 * 1024;
const PROJECT_MAX: usize = 1024 * 1024;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn utf16_z(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn read_reg_sz(subkey: &str, value: &str) -> Option<String> {
    let sub_w = wide(subkey);
    let val_w = wide(value);
    let mut size = 0u32;
    // SAFETY: Both names are NUL-terminated and outlive the call; only the size is written.
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(sub_w.as_ptr()),
            PCWSTR(val_w.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut size),
        )
    };
    if rc != ERROR_SUCCESS && rc != ERROR_INSUFFICIENT_BUFFER {
        return None;
    }
    if size < 2 {
        return None;
    }
    let mut buf = vec![0u16; (size as usize).div_ceil(2)];
    let mut bytes = (buf.len() * 2) as u32;
    // SAFETY: `buf` holds `bytes` bytes, so the value cannot overrun it.
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(sub_w.as_ptr()),
            PCWSTR(val_w.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    (rc == ERROR_SUCCESS).then(|| utf16_z(&buf))
}

fn strip_bom(s: &str) -> &str {
    s.strip_prefix('\u{feff}').unwrap_or(s)
}

fn path_key(s: &str) -> String {
    s.replace('\\', "/").to_ascii_lowercase()
}

fn read_text_limited(path: &Path, max: usize) -> Option<String> {
    let mut data = Vec::new();
    std::fs::File::open(path).ok()?.take(max as u64 + 1).read_to_end(&mut data).ok()?;
    if data.len() > max {
        return None;
    }
    String::from_utf8(data).ok()
}

/// Maps a monitor device path to the active wallpaper package path for `user` in Wallpaper Engine config.
fn active_file(config: &str, user: &str, device_path: &str) -> Option<PathBuf> {
    let config = strip_bom(config);
    let root: Value = serde_json::from_str(config).ok()?;
    let obj = root.as_object()?;
    let user_key = obj.keys().find(|k| !k.starts_with('?') && k.eq_ignore_ascii_case(user))?;
    let user_obj = obj.get(user_key)?.as_object()?;
    let general = user_obj.get("general")?;
    let monitors = general.get("user")?.get("monitormap")?.as_object()?;
    let want = path_key(device_path);
    let location = monitors
        .iter()
        .find(|(k, _)| path_key(k) == want)
        .and_then(|(_, v)| v.get("location"))
        .and_then(Value::as_u64)?;
    let selected = general.get("wallpaperconfig")?.get("selectedwallpapers")?;
    let file = selected.get(format!("Monitor{location}"))?.get("file")?.as_str()?;
    Some(PathBuf::from(file))
}

/// Reads `preview` from project.json; only a plain file name is accepted.
fn preview_name(project: &str) -> Option<String> {
    let root: Value = serde_json::from_str(strip_bom(project)).ok()?;
    let name = root.get("preview")?.as_str()?.trim();
    if name.is_empty()
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
        || name.contains(':')
    {
        return None;
    }
    Some(name.to_owned())
}

pub(crate) fn install_dir() -> Option<PathBuf> {
    let exe = read_reg_sz(REG_ROOT, INSTALL_VALUE)?;
    let trimmed = exe.trim();
    if trimmed.is_empty() {
        return None;
    }
    Path::new(trimmed).parent().map(Path::to_path_buf)
}

fn wallpaper_running() -> bool {
    let Ok(rows) = process_names::list() else {
        return false;
    };
    rows.iter().any(|p| {
        let n = p.name.to_ascii_lowercase();
        n == "wallpaper32.exe" || n == "wallpaper64.exe"
    })
}

pub(crate) struct Engine {
    config: String,
    user: String,
}

impl Engine {
    pub(crate) fn running() -> Option<Self> {
        if !wallpaper_running() {
            return None;
        }
        let install = install_dir()?;
        let config_path = install.join("config.json");
        let config = read_text_limited(&config_path, CONFIG_MAX)?;
        if serde_json::from_str::<Value>(strip_bom(&config)).is_err() {
            return None;
        }
        let user = std::env::var("USERNAME").ok()?;
        if user.is_empty() {
            return None;
        }
        Some(Self { config, user })
    }

    pub(crate) fn preview(&self, device_path: &str) -> Option<PathBuf> {
        let wall_file = active_file(&self.config, &self.user, device_path)?;
        let project_dir = wall_file.parent()?;
        let project_text = read_text_limited(&project_dir.join("project.json"), PROJECT_MAX)?;
        let name = preview_name(&project_text)?;
        let path = project_dir.join(&name);
        path.is_file().then_some(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{
        "?installdirectory": "D:/steam",
        "Alice": {
            "general": {
                "wallpaperconfig": {
                    "selectedwallpapers": {
                        "Monitor0": {"file": "D:/w/aaa/scene.pkg"},
                        "Monitor1": {"file": "D:/w/bbb/video.mp4"}
                    }
                },
                "user": {
                    "monitormap": {
                        "//?/DISPLAY#ABC#0&1&2&0&UID1#{eeee}": {"location": 1},
                        "//./DISPLAY2": {"location": 0}
                    }
                }
            }
        },
        "Bob": {
            "general": {
                "wallpaperconfig": {"selectedwallpapers": {"Monitor0": {"file": "D:/other/x.pkg"}}},
                "user": {"monitormap": {"//./DISPLAY1": {"location": 0}}}
            }
        }
    }"#;

    #[test]
    fn location_not_index_selects_monitor_slot() {
        let dev = r"\\?\DISPLAY#ABC#0&1&2&0&UID1#{eeee}";
        assert_eq!(
            active_file(SAMPLE, "alice", dev),
            Some(PathBuf::from("D:/w/bbb/video.mp4"))
        );
    }

    #[test]
    fn unknown_device_path_is_none() {
        assert!(active_file(SAMPLE, "Alice", "//./DISPLAY99").is_none());
    }

    #[test]
    fn second_user_block_not_used_for_another_name() {
        assert_eq!(
            active_file(SAMPLE, "Alice", "//./DISPLAY1"),
            None,
            "DISPLAY1 is only in Bob's map"
        );
    }

    #[test]
    fn bom_accepted() {
        let with_bom = format!("\u{feff}{SAMPLE}");
        assert_eq!(
            active_file(&with_bom, "Alice", "//./DISPLAY2"),
            Some(PathBuf::from("D:/w/aaa/scene.pkg"))
        );
    }

    #[test]
    fn null_wallpaperconfig_and_truncated_json() {
        let null_cfg = r#"{"User":{"general":{"wallpaperconfig":null,"user":{"monitormap":{"//./DISPLAY1":{"location":0}}}}}}"#;
        assert!(active_file(null_cfg, "User", "//./DISPLAY1").is_none());
        assert!(active_file(r#"{"User":{"general":{""#, "User", "//./DISPLAY1").is_none());
    }

    #[test]
    fn preview_name_rejects_unsafe_paths() {
        assert!(preview_name(r#"{"preview":""}"#).is_none());
        assert!(preview_name(r#"{"preview":"..\\x.jpg"}"#).is_none());
        assert!(preview_name(r#"{"preview":"C:\\x.jpg"}"#).is_none());
        assert!(preview_name(r#"{"preview":"a/b.jpg"}"#).is_none());
        assert_eq!(preview_name(r#"{"preview":"preview.gif"}"#), Some("preview.gif".into()));
    }
}
