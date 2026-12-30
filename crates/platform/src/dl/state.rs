//! Lưu trạng thái `.pilune-part.json`, chia phần tải và kiểm tra chỗ trống ổ đĩa.

use pilune_core::t;
use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
#[cfg(test)]
use std::io::Write;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;


use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_FLAG_DELETE,
    FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE, FILE_DISPOSITION_INFO_EX,
    FILE_DISPOSITION_INFO_EX_FLAGS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    FILE_READ_DATA, FILE_SHARE_READ, FileDispositionInfoEx, GetDiskFreeSpaceExW,
    GetFileInformationByHandle, SetFileInformationByHandle,
};
use windows::core::PCWSTR;

pub const PART_EXT: &str = ".pilune-part";
pub const STATE_EXT: &str = ".pilune-part.json";
pub const STATE_VERSION: u8 = 1;



#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileId {
    pub volume: u32,
    pub index_high: u32,
    pub index_low: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisteredDownload {
    pub part_path: String,
    pub state_path: String,
    pub part_id: FileId,
    pub state_id: FileId,
    #[serde(default)]
    pub checkpoint: Option<SavedState>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Segment {
    pub start: u64,
    /// Biên trên không bao gồm (`[start, end)`).
    pub end: u64,
    /// Vị trí byte tiếp theo cần tải (`start <= cursor <= end`).
    pub cursor: u64,
    /// CRC32 (IEEE) của các byte đã ghi trong `[start, cursor)` để xác minh khi tải tiếp.
    #[serde(default)]
    pub crc32: Option<u32>,
}

/// Cập nhật CRC32 chuẩn IEEE 802.3 cho một đoạn byte liên tiếp.
pub fn crc32_update(crc: u32, data: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0; 256];
        let mut i = 0;
        while i < 256 {
            let mut v = i as u32;
            let mut bit = 0;
            while bit < 8 {
                v = (v >> 1) ^ (0xEDB8_8320 & (v & 1).wrapping_neg());
                bit += 1;
            }
            table[i] = v;
            i += 1;
        }
        table
    };
    let mut c = !crc;
    for &b in data {
        c = (c >> 8) ^ TABLE[usize::from((c as u8) ^ b)];
    }
    !c
}

pub fn file_id_of(file: &File) -> io::Result<FileId> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: Handle `file` đang mở hợp lệ và `info` đúng cấu trúc đầu ra.
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }
        .map_err(io::Error::from)?;
    Ok(FileId {
        volume: info.dwVolumeSerialNumber,
        index_high: info.nFileIndexHigh,
        index_low: info.nFileIndexLow,
    })
}

fn is_reparse_meta(m: &fs::Metadata) -> bool {
    m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
}

/// Mở hoặc tạo mới file `.pilune-part` không đi theo liên kết, khoá không chia sẻ ghi/xoá và giữ quyền `DELETE`.
pub fn open_part_no_follow(path: &Path, create_new: bool) -> io::Result<(File, FileId)> {
    let mut opts = OpenOptions::new();
    opts.access_mode(GENERIC_READ.0 | GENERIC_WRITE.0 | DELETE.0)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0);
    if create_new {
        // Rust 1.96 refuses `create_new` without `write`. The rights still come from `access_mode`.
        opts.write(true).create_new(true);
    }
    let file = opts.open(path)?;
    let meta = file.metadata()?;
    if is_reparse_meta(&meta) || !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            t!("File tải dở là liên kết hoặc không phải tệp thường", "Partial file is a link or not a regular file"),
        ));
    }
    let id = file_id_of(&file)?;
    Ok((file, id))
}

/// Mở file `.pilune-part` không đi theo liên kết và xác minh đúng danh tính `(volume, file_index)` đã đăng ký.
pub fn open_verified_part(path: &Path, expected: FileId) -> io::Result<File> {
    let (file, id) = open_part_no_follow(path, false)?;
    if id != expected {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            t!("File tải dở đã bị thay thế bằng tệp khác", "Partial file replaced"),
        ));
    }
    Ok(file)
}

pub fn check_file_id_no_follow(path: &Path, expected: FileId) -> bool {
    let Ok(f) = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES.0)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
    else {
        return false;
    };
    let Ok(m) = f.metadata() else {
        return false;
    };
    !is_reparse_meta(&m) && m.is_file() && file_id_of(&f).ok() == Some(expected)
}

pub fn read_verified_state(path: &Path, expected: FileId) -> io::Result<SavedState> {
    let mut f = OpenOptions::new()
        .access_mode(FILE_READ_DATA.0 | FILE_READ_ATTRIBUTES.0)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)?;
    let m = f.metadata()?;
    if is_reparse_meta(&m) || !m.is_file() || file_id_of(&f)? != expected {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            t!("File trạng thái tải xuống đã bị thay thế hoặc là liên kết", "Download state replaced or linked"),
        ));
    }
    let mut bytes = Vec::new();
    f.read_to_end(&mut bytes)?;
    parse_and_validate(&bytes)
}

pub fn delete_by_handle(file: &File) -> io::Result<()> {
    let info = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_INFO_EX_FLAGS(
            FILE_DISPOSITION_FLAG_DELETE.0 | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE.0,
        ),
    };
    // SAFETY: Handle đang mở quyền `DELETE`; `info` sống suốt lời gọi `SetFileInformationByHandle`.
    unsafe {
        SetFileInformationByHandle(
            HANDLE(file.as_raw_handle()),
            FileDispositionInfoEx,
            (&raw const info).cast(),
            std::mem::size_of_val(&info) as u32,
        )
        .map_err(io::Error::from)
    }
}

/// Chỉ xoá tệp bằng handle khi tệp không phải liên kết và khớp chính xác danh tính đã lưu.
pub fn delete_verified_path(path: &Path, expected: FileId) -> io::Result<bool> {
    let f = match OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES.0 | DELETE.0)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    let m = f.metadata()?;
    if is_reparse_meta(&m) || !m.is_file() || file_id_of(&f)? != expected {
        return Ok(false);
    }
    delete_by_handle(&f)?;
    Ok(true)
}

pub fn default_registry_path() -> PathBuf {
    #[cfg(test)]
    {
        static TEST_REG: OnceLock<PathBuf> = OnceLock::new();
        TEST_REG
            .get_or_init(|| {
                std::env::temp_dir().join(format!("pilune-test-dl-reg-{}.json", std::process::id()))
            })
            .clone()
    }
    #[cfg(not(test))]
    {
        static REG: OnceLock<PathBuf> = OnceLock::new();
        REG.get_or_init(|| {
            let base = std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(std::env::temp_dir);
            base.join("Tasba").join("download-links.json")
        })
        .clone()
    }
}

fn reg_key(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}

fn load_registry_map(reg_path: &Path) -> io::Result<HashMap<String, RegisteredDownload>> {
    match fs::read(reg_path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(HashMap::new()),
        Err(e) => Err(e),
    }
}

impl RegisteredDownload {
    pub fn progress(&self, path: &Path) -> io::Result<SavedState> {
        if let Some(saved) = &self.checkpoint {
            if !check_file_id_no_follow(path, self.state_id) {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, t!("Tệp trạng thái đã đổi", "State file changed")));
            }
            validate_segments(&saved.segments, saved.total)?;
            return Ok(saved.clone());
        }
        read_verified_state(path, self.state_id)
    }
}

pub fn register_download(reg_path: &Path, entry: RegisteredDownload) -> io::Result<()> {
    let _lock = crate::files::lock_store(reg_path)?;
    let mut map = load_registry_map(reg_path)?;
    map.insert(reg_key(Path::new(&entry.state_path)), entry);
    let bytes = serde_json::to_vec(&map).map_err(io::Error::other)?;
    crate::files::write_atomic(reg_path, &bytes)
}

pub fn lookup_download(reg_path: &Path, state_path: &Path) -> Option<RegisteredDownload> {
    let _lock = crate::files::lock_store(reg_path).ok()?;
    let map = load_registry_map(reg_path).ok()?;
    map.get(&reg_key(state_path)).cloned()
}

pub fn unregister_download(reg_path: &Path, state_path: &Path) {
    let Ok(_lock) = crate::files::lock_store(reg_path) else {
        return;
    };
    let Ok(mut map) = load_registry_map(reg_path) else { return };
    if map.remove(&reg_key(state_path)).is_some()
        && let Ok(bytes) = serde_json::to_vec(&map)
    {
        let _ = crate::files::write_atomic(reg_path, &bytes);
    }
}

impl Segment {
    pub fn remaining(&self) -> u64 {
        self.end.saturating_sub(self.cursor)
    }

    pub fn done(&self) -> u64 {
        self.cursor.saturating_sub(self.start)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedState {
    pub version: u8,
    pub url: String,
    pub final_url: String,
    pub file_name: String,
    pub total: Option<u64>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub resumable: bool,
    pub segments: Vec<Segment>,
}

impl SavedState {
    pub fn done_bytes(&self) -> u64 {
        self.segments.iter().map(Segment::done).sum()
    }
}

pub fn state_path_for(part_path: &Path) -> PathBuf {
    let mut os = OsString::from(part_path.as_os_str());
    os.push(".json");
    PathBuf::from(os)
}

pub fn part_path_from_state(state_path: &Path) -> Option<PathBuf> {
    let raw = state_path.to_string_lossy();
    let stripped = raw.strip_suffix(".json")?;
    Some(PathBuf::from(stripped))
}

#[cfg(test)]
pub fn save_atomic(path: &Path, state: &SavedState) -> io::Result<FileId> {
    let (mut file, id) = open_part_no_follow(path, true)?;
    file.write_all(&serde_json::to_vec(state)?)?;
    file.sync_all()?;
    Ok(id)
}

pub fn validate_segments(segments: &[Segment], total: Option<u64>) -> io::Result<()> {
    for seg in segments {
        if seg.start > seg.cursor || seg.cursor > seg.end {
            return Err(io::Error::new(io::ErrorKind::InvalidData, t!("đoạn trạng thái không hợp lệ", "Invalid range")));
        }
        if let Some(total) = total
            && seg.end > total
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                t!("đoạn trạng thái vượt tổng dung lượng", "Range exceeds total size"),
            ));
        }
    }
    if segments.is_empty() {
        return Ok(());
    }
    let Some(total) = total else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            t!("có danh sách đoạn nhưng thiếu tổng dung lượng", "Ranges without total size"),
        ));
    };
    if total == 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, t!("file 0 byte không được có đoạn", "Ranges on empty file")));
    }
    let mut ranges: Vec<(u64, u64)> = segments.iter().map(|s| (s.start, s.end)).collect();
    ranges.sort_unstable();
    if ranges[0].0 != 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, t!("đoạn không phủ từ byte đầu", "Ranges must start at zero")));
    }
    for w in ranges.windows(2) {
        if w[0].1 != w[1].0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                t!("các đoạn chồng lấn hoặc có khoảng trống", "Ranges overlap or leave gaps"),
            ));
        }
    }
    if ranges.last().unwrap().1 != total {
        return Err(io::Error::new(io::ErrorKind::InvalidData, t!("đoạn không phủ đủ tổng dung lượng", "Ranges do not cover file")));
    }
    Ok(())
}

fn parse_and_validate(bytes: &[u8]) -> io::Result<SavedState> {
    let state: SavedState =
        serde_json::from_slice(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    if state.version != STATE_VERSION {
        return Err(io::Error::new(io::ErrorKind::InvalidData, t!("phiên bản trạng thái không hỗ trợ", "Unsupported state version")));
    }
    validate_segments(&state.segments, state.total)?;
    Ok(state)
}

pub fn load(path: &Path) -> io::Result<SavedState> {
    let f = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0).open(path)?;
    let meta = f.metadata()?;
    if is_reparse_meta(&meta) || !meta.is_file() || meta.len() > 4 * 1024 * 1024 {
        return Err(io::Error::other(t!("Tệp trạng thái không hợp lệ", "Invalid state file")));
    }
    read_verified_state(path, file_id_of(&f)?)
}

pub fn free_disk_space(dir: &Path) -> io::Result<u64> {
    let mut probe = dir;
    while !probe.exists() {
        let Some(parent) = probe.parent() else {
            break;
        };
        probe = parent;
    }
    let wide: Vec<u16> = probe.as_os_str().encode_wide().chain([0]).collect();
    let mut free_avail = 0u64;
    // SAFETY: `wide` kết thúc bằng NUL và `free_avail` là vùng ghi 8 byte hợp lệ.
    unsafe { GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), Some(&mut free_avail), None, None) }
        .map_err(|e| io::Error::other(e.to_string()))?;
    Ok(free_avail)
}

pub fn ensure_disk_space(dir: &Path, needed: u64) -> io::Result<()> {
    let free = free_disk_space(dir)?;
    if free < needed {
        return Err(io::Error::new(
            io::ErrorKind::StorageFull,
            t!("Không đủ dung lượng trống trên ổ đĩa", "Not enough disk space"),
        ));
    }
    Ok(())
}

pub fn initial_segments(total: u64, conns: usize, min_chunk: u64) -> Vec<Segment> {
    if total == 0 {
        return Vec::new();
    }
    let min_chunk = min_chunk.max(1);
    let max_by_size = (total / min_chunk).max(1) as usize;
    let count = conns.max(1).min(max_by_size);
    let step = total / count as u64;
    let mut out = Vec::with_capacity(count);
    let mut cur = 0u64;
    for i in 0..count {
        let end = if i + 1 == count { total } else { cur + step };
        out.push(Segment { start: cur, end, cursor: cur, crc32: None });
        cur = end;
    }
    out
}

/// Chia đôi phần còn lại lớn nhất nếu đủ `>= 2 * min_steal`, trả về chỉ số phần mới.
pub fn steal_from(segments: &mut Vec<Segment>, min_steal: u64) -> Option<usize> {
    let min_steal = min_steal.max(1);
    let (best_idx, best_rem) = segments
        .iter()
        .enumerate()
        .map(|(i, s)| (i, s.remaining()))
        .max_by_key(|&(_, rem)| rem)?;
    if best_rem < min_steal.saturating_mul(2) {
        return None;
    }
    let donor = &mut segments[best_idx];
    let mid = donor.cursor + best_rem / 2;
    let old_end = donor.end;
    donor.end = mid;
    let new_idx = segments.len();
    segments.push(Segment { start: mid, end: old_end, cursor: mid, crc32: None });
    Some(new_idx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TempDir(PathBuf);
    impl TempDir {
        fn new() -> Self {
            static ID: AtomicUsize = AtomicUsize::new(0);
            let p = std::env::temp_dir().join(format!(
                "pilune-dl-state-{}-{}",
                std::process::id(),
                ID.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&p);
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn splits_initial_segments_and_steals_largest_remaining() {
        let mut segs = initial_segments(1_000_000, 4, 65_536);
        assert_eq!(segs.len(), 4);
        assert_eq!(segs[0].start, 0);
        assert_eq!(segs.last().unwrap().end, 1_000_000);
        for w in segs.windows(2) {
            assert_eq!(w[0].end, w[1].start);
        }

        // Phần 0 tải xong, phần 2 còn nhiều nhất -> chia đôi phần 2.
        segs[0].cursor = segs[0].end;
        segs[1].cursor = segs[1].start + 100_000;
        segs[3].cursor = segs[3].start + 50_000;
        let idx = steal_from(&mut segs, 65_536).expect("phải chia được phần 2");
        assert_eq!(idx, 4);
        assert_eq!(segs[2].end, segs[4].start);
        assert_eq!(segs[4].cursor, segs[4].start);
        let total: u64 = segs.iter().map(|s| s.end - s.start).sum();
        assert_eq!(total, 1_000_000);
    }

    #[test]
    fn saves_and_loads_state_atomically_and_checks_disk_space() {
        let dir = TempDir::new();
        let part = dir.0.join("app.iso.pilune-part");
        let st_path = state_path_for(&part);
        assert!(st_path.to_string_lossy().ends_with(".pilune-part.json"));

        let saved = SavedState {
            version: 1,
            url: "https://example.com/app.iso".into(),
            final_url: "https://cdn.example.com/app.iso".into(),
            file_name: "app.iso".into(),
            total: Some(1024),
            etag: Some("\"v1\"".into()),
            last_modified: Some("Fri, 25 Dec 2026 00:00:00 GMT".into()),
            resumable: true,
            segments: vec![Segment { start: 0, end: 1024, cursor: 512, crc32: None }],
        };
        save_atomic(&st_path, &saved).unwrap();
        assert_eq!(load(&st_path).unwrap(), saved);

        let free = free_disk_space(&dir.0).unwrap();
        assert!(free > 0);
        assert!(ensure_disk_space(&dir.0, 1024).is_ok());
        assert!(ensure_disk_space(&dir.0, u64::MAX).is_err());
    }

    #[test]
    fn rejects_overlapping_or_gapped_segments() {
        let dir = TempDir::new();
        let st_overlap = dir.0.join("overlap.pilune-part.json");
        let overlap = SavedState {
            version: STATE_VERSION,
            url: "https://example.com/a.bin".into(),
            final_url: "https://example.com/a.bin".into(),
            file_name: "a.bin".into(),
            total: Some(100),
            etag: Some("\"v1\"".into()),
            last_modified: None,
            resumable: true,
            segments: vec![
                Segment { start: 0, end: 100, cursor: 100, crc32: None },
                Segment { start: 0, end: 100, cursor: 100, crc32: None },
            ],
        };
        save_atomic(&st_overlap, &overlap).unwrap();
        assert!(load(&st_overlap).is_err(), "đoạn chồng lấn phải bị từ chối");

        let st_gap = dir.0.join("gap.pilune-part.json");
        let gap = SavedState {
            segments: vec![
                Segment { start: 0, end: 40, cursor: 40, crc32: None },
                Segment { start: 60, end: 100, cursor: 100, crc32: None },
            ],
            ..overlap
        };
        save_atomic(&st_gap, &gap).unwrap();
        assert!(load(&st_gap).is_err(), "đoạn có khoảng trống phải bị từ chối");
    }
}
