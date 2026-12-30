//! Explorer reports cross-volume moves as create + delete, in either order.
use super::{Shelf, Tracked, flush_save, scan, stamp, sync_items, track};
use std::{
    collections::VecDeque,
    io::{Read, Seek, SeekFrom},
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{HANDLE, HWND},
    UI::{Shell::*, WindowsAndMessaging::WM_APP},
};

const MESSAGE: u32 = WM_APP + 217;
const WINDOW: Duration = Duration::from_secs(20);
const BLOCK: usize = 16 * 1024;

#[derive(Clone, PartialEq)]
pub(super) struct Signature {
    size: u64,
    modified: u64,
    digest: [u8; 32],
}

pub(super) fn signature(path: &str, file: &Tracked) -> Option<Signature> {
    let info = scan::file_info_no_path(&file.file).ok()?;
    if info.is_dir() || info.size == 0 || info.size != file.size {
        return None;
    }
    let mut reader = scan::open_no_follow(Path::new(path), 1, 7).ok()?;
    let opened = scan::file_info_no_path(&reader).ok()?;
    if opened.file_id != info.file_id || stamp(&opened) != file.modified {
        return None;
    }
    // Bound I/O even for large videos. Require the original modification time as well.
    let mut bytes = vec![0; file.size.min((BLOCK * 3) as u64) as usize];
    if file.size <= bytes.len() as u64 {
        reader.read_exact(&mut bytes).ok()?;
    } else {
        for (chunk, offset) in bytes.chunks_mut(BLOCK).zip([
            0,
            (file.size - BLOCK as u64) / 2,
            file.size - BLOCK as u64,
        ]) {
            reader.seek(SeekFrom::Start(offset)).ok()?;
            reader.read_exact(chunk).ok()?;
        }
    }
    Some(Signature {
        size: file.size,
        modified: file.modified,
        digest: crate::google::sha256(&bytes)?,
    })
}

#[derive(Default, Clone)]
pub(super) struct Candidates(VecDeque<(Instant, String)>);

fn same_name(old: &str, new: &str) -> bool {
    old.as_bytes()
        .first()
        .zip(new.as_bytes().first())
        .is_some_and(|(a, b)| !a.eq_ignore_ascii_case(b))
        && Path::new(old)
            .file_name()
            .zip(Path::new(new).file_name())
            .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
}

pub(super) fn deleting(file: &Tracked) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Storage::FileSystem::{
        FILE_STANDARD_INFO, FileStandardInfo, GetFileInformationByHandleEx,
    };
    let mut info = FILE_STANDARD_INFO::default();
    // SAFETY: live handle, matching FILE_STANDARD_INFO output buffer.
    unsafe {
        GetFileInformationByHandleEx(
            HANDLE(file.file.as_raw_handle()),
            FileStandardInfo,
            (&raw mut info).cast(),
            std::mem::size_of_val(&info) as u32,
        )
        .is_ok()
            && info.DeletePending != 0
    }
}

impl Candidates {
    fn record(&mut self, path: String) {
        self.0
            .retain(|(at, p)| at.elapsed() < WINDOW && !p.eq_ignore_ascii_case(&path));
        if self.0.len() == 64 {
            self.0.pop_front();
        }
        self.0.push_back((Instant::now(), path));
    }

    pub(super) fn resolve(&self, old: &str, sig: &Signature, pending: bool) -> Option<String> {
        if !pending && !matches!(Path::new(old).try_exists(), Ok(false)) {
            return None;
        }
        let mut matched = None;
        for (time, path) in &self.0 {
            if time.elapsed() >= WINDOW || !same_name(old, path) {
                continue;
            }
            let Some(file) = track(path) else { continue };
            if file.size == sig.size
                && file.modified == sig.modified
                && signature(path, &file).as_ref() == Some(sig)
            {
                if matched.is_some() {
                    return None;
                }
                matched = Some(path.clone());
            }
        }
        matched
    }
}

struct Registration(u32);
impl Drop for Registration {
    fn drop(&mut self) {
        if self.0 != 0 {
            // SAFETY: registration belongs to this window callback.
            unsafe {
                let _ = SHChangeNotifyDeregister(self.0);
            }
        }
    }
}

fn register(hwnd: HWND) -> Registration {
    // SAFETY: Shell copies the desktop PIDL during registration. No disk-wide interrupt watcher.
    unsafe {
        let Ok(pidl) = SHGetSpecialFolderLocation(None, CSIDL_DESKTOP as i32) else {
            return Registration(0);
        };
        let entry = SHChangeNotifyEntry {
            pidl,
            fRecursive: true.into(),
        };
        let id = SHChangeNotifyRegister(
            hwnd,
            SHCNRF_ShellLevel | SHCNRF_NewDelivery,
            (SHCNE_CREATE | SHCNE_DELETE | SHCNE_RENAMEITEM).0 as i32,
            MESSAGE,
            1,
            &entry,
        );
        ILFree(Some(pidl));
        Registration(id)
    }
}

fn notification(wp: usize, lp: isize) -> Option<(String, bool)> {
    let mut items = std::ptr::null_mut();
    let mut event = 0;
    let mut buf = [0u16; 1024];
    // SAFETY: only access the Shell PIDLs under the delivery lock, copy before unlock.
    unsafe {
        let lock = SHChangeNotification_Lock(
            HANDLE(wp as _),
            lp as u32,
            Some(&mut items),
            Some(&mut event),
        );
        if lock.0.is_null() {
            return None;
        }
        let second = event as u32 == SHCNE_RENAMEITEM.0;
        let ok = !items.is_null()
            && !(*items.add(second as usize)).is_null()
            && SHGetPathFromIDListEx(*items.add(second as usize), &mut buf, GPFIDL_DEFAULT)
                .as_bool();
        let _ = SHChangeNotification_Unlock(lock);
        if !ok {
            return None;
        }
    }
    let path = String::from_utf16(&buf[..buf.iter().position(|&c| c == 0)?]).ok()?;
    Some((path, event as u32 == SHCNE_DELETE.0))
}

impl Shelf {
    pub fn shell_moves(&self, hwnd: HWND) -> impl Fn(u32, usize, isize) -> bool + use<> {
        let reg = register(hwnd);
        let inner = Arc::downgrade(&self.inner);
        let (worker, emit, cv, store) = (
            self.worker.clone(),
            self.emit.clone(),
            self.save_cv.clone(),
            self.store.clone(),
        );
        move |msg, wp, lp| {
            let _keep = &reg;
            if msg != MESSAGE {
                return false;
            }
            let Some(inner) = inner.upgrade() else {
                return true;
            };
            let Some((path, deleted)) = notification(wp, lp) else {
                return true;
            };
            {
                let mut st = inner.lock().unwrap();
                if deleted {
                    if !st.paths.iter().any(|old| old.eq_ignore_ascii_case(&path)) {
                        return true;
                    }
                } else {
                    if !st.paths.iter().any(|old| same_name(old, &path)) {
                        return true;
                    }
                    st.candidates.record(path);
                }
                if st.move_pending {
                    return true;
                }
                st.move_pending = true;
            }
            let (emit, cv, store) = (emit.clone(), cv.clone(), store.clone());
            let worker = worker.clone();
            let weak = Arc::downgrade(&inner);
            // Explorer can deliver delete before create. Coalesce the pair without
            // blocking the UI or the shared worker and losing the active selection.
            crate::worker::aside(move || {
                std::thread::sleep(Duration::from_millis(350));
                worker.run(move || {
                    let Some(inner) = weak.upgrade() else { return };
                    inner.lock().unwrap().move_pending = false;
                    sync_items(&inner, &emit);
                    if inner.lock().unwrap().dirty {
                        flush_save(&inner, &cv, &store, &emit, false);
                    }
                });
            });
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn shelf_rejects_duplicates_copies_and_unrelated_content() {
        let dir = std::path::PathBuf::from(crate::shelf::long_path(std::env::temp_dir().to_str().unwrap())).join(format!("pilune-match-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let a = dir.join("report.txt");
        let b = dir.join("copy").join("report.txt");
        fs::create_dir(b.parent().unwrap()).unwrap();
        let a = a.to_str().unwrap();
        let b = b.to_str().unwrap();
        fs::write(a, "first").unwrap();
        let sig = signature(a, &track(a).unwrap()).unwrap();
        fs::copy(a, b).unwrap();
        let mut candidates = Candidates::default();
        candidates.record(a.to_string());
        let old = if a.starts_with('Z') {
            r"Y:\report.txt"
        } else {
            r"Z:\report.txt"
        };
        assert!(candidates.resolve(a, &sig, false).is_none());
        assert_eq!(candidates.resolve(old, &sig, true).as_deref(), Some(a));
        candidates.record(b.to_string());
        assert!(candidates.resolve(old, &sig, true).is_none());
        let modified = fs::metadata(a).unwrap().modified().unwrap();
        for path in [a, b] {
            fs::write(path, "other").unwrap();
            fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(modified)
                .unwrap();
        }
        assert!(candidates.resolve(old, &sig, true).is_none());
        fs::remove_dir_all(dir).unwrap();
    }
}
