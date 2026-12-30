//! Không ghi đường dẫn hoặc nội dung OCR vào nhật ký.
use pilune_core::{snap::SnapEvent, t};
use std::path::{Path, PathBuf};
use windows::{Win32::Storage::FileSystem::MoveFileW, core::HSTRING};

fn title(raw: &str) -> Option<String> {
    let best = raw
        .lines()
        .map(str::trim)
        .filter(|s| s.chars().any(char::is_alphanumeric))
        .max_by_key(|s| s.chars().filter(|c| c.is_alphanumeric()).count().min(48))?;
    let clean = best.replace(|c: char| c.is_control() || "<>:\"/\\|?*".contains(c), " ");
    let name: String = clean
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(60)
        .collect();
    let name = name.trim_matches([' ', '.']);
    let first = name.split('.').next()?.trim().to_ascii_uppercase();
    let reserved = matches!(first.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].iter().any(|p| {
            first
                .strip_prefix(p)
                .is_some_and(|s| s.len() == 1 && s.as_bytes()[0].is_ascii_digit())
        });
    if reserved {
        Some(format!("_{name}").chars().take(60).collect())
    } else {
        Some(name.into())
    }
}
fn move_new(src: &Path, dst: &Path) -> bool {
    // SAFETY: Hai chuỗi UTF-16 còn sống, MoveFileW không ghi đè.
    unsafe { MoveFileW(&HSTRING::from(src), &HSTRING::from(dst)).is_ok() }
}
fn apply(path: &Path, name: &str) -> Option<PathBuf> {
    for n in 1..=999 {
        let suffix = if n == 1 {
            String::new()
        } else {
            format!(" ({n})")
        };
        let stem: String = name.chars().take(60 - suffix.len()).collect();
        let dest = path.with_file_name(format!("{stem}{suffix}.png"));
        if dest == path {
            return None;
        }
        if move_new(path, &dest) {
            return Some(dest);
        }
        if !dest.exists() {
            break;
        }
    }
    None
}
fn rename(path: &Path) -> Result<PathBuf, String> {
    let bmp =
        super::load_png_file(path).map_err(|_| t!("Không đọc được ảnh", "Cannot read image"))?;
    let out = super::recognize(&bmp).map_err(|e| e.user_message())?;
    let line = out
        .prominent
        .and_then(|i| out.text.lines().nth(i))
        .unwrap_or(&out.text);
    let name = title(line).ok_or(t!(
        "Không thấy chữ, giữ tên cũ",
        "No text found, name unchanged"
    ))?;
    apply(path, &name).ok_or_else(|| t!("Giữ nguyên tên ảnh", "Image name unchanged").into())
}
/// Chỉ gọi ngay sau khi lưu ảnh do Pilune tạo. Dùng cùng một kết quả OCR cho cả hai bản.
pub fn name_saved(
    saved: &Path,
    history: Option<&Path>,
) -> Result<(PathBuf, Option<PathBuf>), String> {
    let named = rename(saved)?;
    let copy = history.map(|p| {
        named
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| apply(p, s))
            .unwrap_or_else(|| p.to_owned())
    });
    Ok((named, copy))
}

pub fn history(dir: &Path, src: String, undo: Option<String>) -> SnapEvent {
    let path = Path::new(&src);
    let valid = |p: &Path| p.parent() == Some(dir) && p.extension().is_some_and(|x| x == "png");
    if valid(path) && path.symlink_metadata().is_ok_and(|m| m.is_file()) {
        if let Some(old) = undo {
            if valid(Path::new(&old)) && move_new(path, Path::new(&old)) {
                return SnapEvent::Renamed(None);
            }
        } else {
            if !path
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| s.split_once('-'))
                .is_some_and(|(ms, id)| {
                    ms.len() == 16
                        && id.len() == 4
                        && ms.bytes().chain(id.bytes()).all(|b| b.is_ascii_digit())
                })
            {
                return SnapEvent::Notice(
                    t!(
                        "Chỉ đổi tên ảnh gốc của Tasba",
                        "Only original Tasba captures can be renamed"
                    )
                    .into(),
                );
            }
            return match rename(path) {
                Ok(new) => SnapEvent::Renamed(Some((new.to_string_lossy().into_owned(), src))),
                Err(e) => SnapEvent::Notice(e),
            };
        }
    }
    SnapEvent::Notice(t!("Không đổi được tên ảnh", "Cannot rename image").into())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn safe_title() {
        assert_eq!(title("__/\nBài: số *1?").unwrap(), "Bài số 1");
        assert_eq!(title("CON").unwrap(), "_CON");
        assert_eq!(title(&"ế".repeat(80)).unwrap().chars().count(), 60);
        assert!(title("...").is_none());
    }
    #[test]
    fn unique_and_undo() {
        let dir = std::env::temp_dir().join(format!("pilune-ocr-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let old = dir.join("demo.png");
        std::fs::write(
            &old,
            super::super::encode_png(&pilune_core::data::Bitmap {
                w: 8,
                h: 8,
                px: vec![255; 256],
            })
            .unwrap(),
        )
        .unwrap();
        std::fs::copy(&old, dir.join("abc.png")).unwrap();
        let new = apply(&old, "abc").unwrap();
        assert_eq!(new, dir.join("abc (2).png"));
        assert_eq!(
            history(
                &dir,
                new.to_str().unwrap().into(),
                Some(old.to_str().unwrap().into())
            ),
            SnapEvent::Renamed(None)
        );
        assert!(old.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
