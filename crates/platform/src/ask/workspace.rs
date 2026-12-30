//! Pin every directory component while the child runs. Never delete by name.
use super::Result;
use crate::{
    dl::state::{delete_by_handle, file_id_of},
    quota,
};
use std::{
    fs::File,
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
use windows::Win32::Storage::FileSystem::{
    DELETE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
};

pub(super) struct Directory {
    pub path: PathBuf,
    locks: Vec<File>,
    temporary: bool,
}

fn invalid() -> &'static str {
    pilune_core::t!(
        "Chọn thư mục có sẵn trên máy, không qua liên kết.",
        "Choose an existing local folder without links."
    )
}

fn open_dir(path: &Path, delete: bool) -> Result<File> {
    let file = File::options()
        // An attributes-only handle does not participate in Windows sharing checks.
        .access_mode(
            FILE_READ_ATTRIBUTES.0
                | if delete {
                    DELETE.0
                } else {
                    FILE_LIST_DIRECTORY.0
                },
        )
        .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
        .map_err(|_| invalid())?;
    let meta = file.metadata().map_err(|_| invalid())?;
    if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err(invalid());
    }
    Ok(file)
}

impl Directory {
    pub fn open(folder: &str) -> Result<Self> {
        let temporary = folder.is_empty();
        let path = if temporary {
            quota::empty_dir().ok_or(invalid())?
        } else {
            PathBuf::from(folder)
        };
        let raw = path.to_str().ok_or(invalid())?;
        let b = raw.as_bytes();
        if b.len() < 3
            || !b[0].is_ascii_alphabetic()
            || b[1] != b':'
            || !matches!(b[2], b'\\' | b'/')
            || raw[3..].contains(':')
            || raw.split(['/', '\\']).any(|p| p.ends_with(['.', ' ']))
        {
            return Err(invalid());
        }
        let mut locks = Vec::new();
        let mut part = PathBuf::new();
        for component in path.components() {
            part.push(component);
            if part.is_absolute() {
                locks.push(open_dir(&part, false)?);
            }
        }
        Ok(Self {
            path,
            locks,
            temporary,
        })
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        if self.temporary
            && let Some(held) = self.locks.pop()
            && let Ok(id) = file_id_of(&held)
        {
            drop(held);
            if let Ok(file) = open_dir(&self.path, true)
                && file_id_of(&file).ok() == Some(id)
            {
                // Non-empty directories stay intact.
                let _ = delete_by_handle(&file);
            }
        }
    }
}

#[test]
fn ask_ai_private_workspaces() {
    for bad in [r"..\abc", r"\\server\share", r"C:\..\a", r"C:\foo:bar"] {
        assert!(Directory::open(bad).is_err());
    }
    let a = Directory::open("").unwrap();
    let b = Directory::open("").unwrap();
    assert_ne!(a.path, b.path);
    let path = a.path.clone();
    drop(Directory::open(path.to_str().unwrap()).unwrap());
    assert!(path.exists());
    assert!(std::fs::rename(&path, path.with_extension("moved")).is_err());
    drop(a);
    assert!(!path.exists());
    assert!(b.path.exists());
}

#[test]
fn ask_ai_rejects_junction_and_preserves_user_files() {
    use std::os::windows::process::CommandExt;
    let dir = Directory::open("").unwrap();
    let nested = dir.path.join("nested");
    std::fs::create_dir(&nested).unwrap();
    let file = nested.join("CLAUDE.md");
    std::fs::write(&file, "keep").unwrap();
    let link = dir.path.join("link");
    // Only fixed relative names enter cmd.exe. The test root is passed as cwd.
    let status = std::process::Command::new("cmd.exe")
        .current_dir(&dir.path)
        .args(["/d", "/c", "mklink", "/J", "link", "nested"])
        .creation_flags(super::CREATE_NO_WINDOW.0)
        .output()
        .unwrap();
    assert!(status.status.success());
    assert!(Directory::open(link.to_str().unwrap()).is_err());
    std::fs::remove_dir(link).unwrap();
    let held = Directory::open(nested.to_str().unwrap()).unwrap();
    assert!(std::fs::rename(&nested, dir.path.join("moved")).is_err());
    drop(held);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "keep");
    std::fs::remove_file(file).unwrap();
    std::fs::remove_dir(nested).unwrap();
}
