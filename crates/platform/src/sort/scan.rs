//! Quét thư mục trực tiếp, lọc file luôn bỏ qua, từ chối thư mục hệ thống/dự án, đọc `Zone.Identifier`.

use pilune_core::{t, tf};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::{
    ffi::OsStringExt,
    fs::OpenOptionsExt,
    io::AsRawHandle,
};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use pilune_core::sort::{
    Cond, Entry, FileId, Folder, Plan, PlanInput, candidate_dest_dirs, glob_match, normalize_path,
    outside_bases, plan, preset_by_kind,
};
use windows::Win32::Foundation::{
    ERROR_SHARING_VIOLATION, FILETIME, HANDLE, SYSTEMTIME,
};
use windows::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN,
    FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
    FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_SYSTEM,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_NAME_NORMALIZED,
    FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FileTimeToLocalFileTime, GetDriveTypeW, GetFileInformationByHandle, GetFinalPathNameByHandleW,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
use windows::Win32::System::Time::FileTimeToSystemTime;
use windows::Win32::System::WindowsProgramming::{
    DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOTE, DRIVE_REMOVABLE,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Downloads, FOLDERID_LocalAppData, FOLDERID_LocalAppDataLow,
    FOLDERID_Profile, FOLDERID_ProgramData, FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86,
    FOLDERID_RoamingAppData, FOLDERID_Windows, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST,
    FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, KF_FLAG_DEFAULT, KF_FLAG_DONT_VERIFY,
    SHGetKnownFolderPath, SIGDN_FILESYSPATH,
};
use windows::core::{GUID, HSTRING, PCWSTR};

pub(crate) const SHARE_ALL: u32 = FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0;
pub(crate) const SHARE_PIN: u32 = FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0;

/// Đuôi của các file đang tải dở hoặc tệp tạm trình duyệt/trình tải xuống.
pub(crate) const UNFINISHED_EXTS: [&str; 21] = [
    ".part",
    ".partial",
    ".crdownload",
    ".opdownload",
    ".download",
    ".filepart",
    ".crswap",
    ".aria2",
    ".ytdl",
    ".!qb",
    ".!ut",
    ".bc!",
    ".fdmdownload",
    ".xltd",
    ".bt.td",
    ".dtapart",
    ".tmp",
    ".dctmp",
    ".icloud",
    ".pilune-part",
    ".pilune-part.json",
];

/// Khoá tài liệu và bản lưu tạm của trình soạn thảo.
const LOCK_PATTERNS: [&str; 9] = [
    "~$*",
    "*~",
    "#*#",
    "*.dwl",
    "*.dwl2",
    "*.laccdb",
    "*.ldb",
    "*.idlk",
    "*.part-frag*",
];

/// File hệ thống nằm lẫn trong thư mục người dùng.
const HOUSEKEEPING: [&str; 4] = ["desktop.ini", "thumbs.db", "ehthumbs.db", "icon\r"];

const VCS_DIRS: [&str; 5] = [".git", ".hg", ".svn", ".jj", ".bzr"];

const PROJECT_MANIFESTS: [&str; 22] = [
    "cargo.toml",
    "package.json",
    "tsconfig.json",
    "deno.json",
    "go.mod",
    "go.work",
    "pyproject.toml",
    "setup.py",
    "pipfile",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "cmakelists.txt",
    "meson.build",
    "build.zig",
    "composer.json",
    "gemfile",
    "mix.exs",
    "pubspec.yaml",
    "package.swift",
    "project.godot",
    "flake.nix",
];

const PROJECT_SIGNS: [&str; 22] = [
    ".gitignore",
    ".editorconfig",
    ".vscode",
    ".idea",
    "makefile",
    "dockerfile",
    "requirements.txt",
    "package-lock.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "bun.lock",
    "cargo.lock",
    "go.sum",
    "poetry.lock",
    "uv.lock",
    "node_modules",
    "target",
    "src",
    "lib",
    "crates",
    "tests",
    "app",
];

const PROJECT_ENDINGS: [&str; 7] = [
    ".sln",
    ".csproj",
    ".fsproj",
    ".vcxproj",
    ".xcodeproj",
    ".xcworkspace",
    ".uproject",
];

const CODE_ENDINGS: [&str; 18] = [
    ".rs", ".py", ".js", ".jsx", ".ts", ".tsx", ".go", ".c", ".cc", ".cpp", ".h", ".cs", ".java",
    ".kt", ".swift", ".rb", ".php", ".zig",
];

const PERSONAL_NAMES: [&str; 8] = [
    "downloads",
    "desktop",
    "documents",
    "pictures",
    "music",
    "videos",
    "onedrive",
    "dropbox",
];

#[derive(Clone, Debug)]
pub(crate) struct FileStat {
    pub file_id: FileId,
    pub size: u64,
    pub attrs: u32,
    pub created_ft: FILETIME,
    pub accessed_ft: FILETIME,
    pub modified_ft: FILETIME,
    pub created: i64,
    pub modified: i64,
    pub final_path: String,
}

impl FileStat {
    pub(crate) fn is_dir(&self) -> bool {
        self.attrs & FILE_ATTRIBUTE_DIRECTORY.0 != 0
    }

    pub(crate) fn is_readonly(&self) -> bool {
        self.attrs & FILE_ATTRIBUTE_READONLY.0 != 0
    }
}

pub(crate) fn is_reparse(attrs: u32) -> bool {
    attrs & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
}

pub(crate) fn is_hidden_or_system(attrs: u32) -> bool {
    attrs & (FILE_ATTRIBUTE_HIDDEN.0 | FILE_ATTRIBUTE_SYSTEM.0) != 0
}

pub(crate) fn is_cloud_only(attrs: u32) -> bool {
    attrs
        & (FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0
            | FILE_ATTRIBUTE_OFFLINE.0
            | FILE_ATTRIBUTE_RECALL_ON_OPEN.0)
        != 0
}

/// Thêm tiền tố `\\?\` cho đường dẫn tuyệt đối để hỗ trợ đường dẫn dài hơn 260 ký tự.
pub(crate) fn to_extended(path: &Path) -> PathBuf {
    let s = path.to_string_lossy().replace('/', "\\");
    if s.starts_with(r"\\?\") || s.starts_with(r"\\.\") {
        PathBuf::from(s)
    } else if let Some(rest) = s.strip_prefix(r"\\") {
        PathBuf::from(format!(r"\\?\UNC\{rest}"))
    } else if s.len() >= 2 && s.as_bytes()[1] == b':' {
        PathBuf::from(format!(r"\\?\{s}"))
    } else {
        PathBuf::from(s)
    }
}

pub(crate) fn strip_extended(path: &Path) -> String {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        s.into_owned()
    }
}

pub(crate) fn to_wide_shell(path: &Path) -> Vec<u16> {
    let cleaned = strip_extended(path).replace('/', "\\");
    let use_path = if cleaned.encode_utf16().count() >= 248 {
        to_extended(Path::new(&cleaned)).to_string_lossy().into_owned()
    } else {
        cleaned
    };
    use_path.encode_utf16().chain([0]).collect()
}

pub(crate) fn open_no_follow(path: &Path, access: u32, share: u32) -> io::Result<File> {
    OpenOptions::new()
        .access_mode(access)
        .share_mode(share)
        .custom_flags((FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS).0)
        .open(to_extended(path))
}

pub(crate) fn final_path_of(f: &File) -> io::Result<String> {
    let h = HANDLE(f.as_raw_handle());
    let mut buf = [0u16; 1024];
    // SAFETY: `h` là handle mở hợp lệ, `buf` đủ ghi và truyền đúng độ dài.
    let n = unsafe { GetFinalPathNameByHandleW(h, &mut buf, FILE_NAME_NORMALIZED) } as usize;
    if n == 0 {
        return Err(io::Error::last_os_error());
    }
    let raw = if n >= buf.len() {
        let mut long = vec![0u16; n + 1];
        // SAFETY: Cùng handle hợp lệ, cấp đủ kích thước theo kết quả lần đầu.
        let len = unsafe { GetFinalPathNameByHandleW(h, &mut long, FILE_NAME_NORMALIZED) } as usize;
        if len == 0 || len >= long.len() {
            return Err(io::Error::last_os_error());
        }
        OsString::from_wide(&long[..len])
    } else {
        OsString::from_wide(&buf[..n])
    };
    Ok(normalize_path(&strip_extended(Path::new(&raw))))
}

pub(crate) fn file_info(f: &File) -> io::Result<FileStat> {
    let mut st = file_info_no_path(f)?;
    st.final_path = final_path_of(f)?;
    Ok(st)
}

pub(crate) fn file_info_no_path(f: &File) -> io::Result<FileStat> {
    let h = HANDLE(f.as_raw_handle());
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: `h` là handle đang mở, `info` là cấu trúc đầu ra hợp lệ.
    unsafe { GetFileInformationByHandle(h, &mut info) }.map_err(io::Error::from)?;
    let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    let size = (u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow);
    Ok(FileStat {
        file_id: FileId { volume: info.dwVolumeSerialNumber, index },
        size,
        attrs: info.dwFileAttributes,
        created_ft: info.ftCreationTime,
        accessed_ft: info.ftLastAccessTime,
        modified_ft: info.ftLastWriteTime,
        created: filetime_to_unix(info.ftCreationTime),
        modified: filetime_to_unix(info.ftLastWriteTime),
        final_path: String::new(),
    })
}

pub(crate) fn filetime_to_unix(ft: FILETIME) -> i64 {
    let ticks = (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime);
    if ticks == 0 {
        return 0;
    }
    (ticks / 10_000_000) as i64 - 11_644_473_600
}

pub(crate) fn filetime_to_local_ymd(ft: FILETIME) -> (i32, u8, u8) {
    let mut local = FILETIME::default();
    let mut st = SYSTEMTIME::default();
    // SAFETY: Hai cấu trúc `local` và `st` là bộ nhớ hợp lệ trên stack.
    let ok = unsafe {
        FileTimeToLocalFileTime(&ft, &mut local).is_ok()
            && FileTimeToSystemTime(&local, &mut st).is_ok()
    };
    if ok && st.wYear > 0 && st.wMonth > 0 && st.wDay > 0 {
        (i32::from(st.wYear), st.wMonth as u8, st.wDay as u8)
    } else {
        (0, 0, 0)
    }
}

/// Kiểm tra có tiến trình nào đang mở file này để ghi không (không cho phép `FILE_SHARE_WRITE`).
pub(crate) fn is_in_use_write(path: &Path) -> bool {
    let res = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_DELETE.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(to_extended(path));
    res.is_err_and(|e| e.raw_os_error() == Some(ERROR_SHARING_VIOLATION.0 as i32))
}

pub(crate) fn read_zone_bytes(path: &Path) -> Option<Vec<u8>> {
    let mut stream = to_extended(path).into_os_string();
    stream.push(":Zone.Identifier");
    fs::read(stream).ok().filter(|b| !b.is_empty())
}

pub(crate) fn read_zone_urls(path: &Path) -> Vec<String> {
    let Some(bytes) = read_zone_bytes(path) else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&bytes);
    text.lines()
        .filter_map(|line| {
            let (k, v) = line.split_once('=')?;
            let k = k.trim();
            (k.eq_ignore_ascii_case("HostUrl") || k.eq_ignore_ascii_case("ReferrerUrl"))
                .then(|| v.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .collect()
}

pub(crate) fn is_unfinished_ext(name_lower: &str) -> bool {
    UNFINISHED_EXTS.iter().any(|ext| name_lower.len() > ext.len() && name_lower.ends_with(ext))
}

pub(crate) fn has_unfinished_companion(name_lower: &str, all_names_lower: &HashSet<String>) -> bool {
    let mut probe = String::with_capacity(name_lower.len() + 16);
    probe.push_str(name_lower);
    let base = probe.len();
    UNFINISHED_EXTS.iter().any(|ext| {
        probe.truncate(base);
        probe.push_str(ext);
        all_names_lower.contains(&probe)
    })
}

pub(crate) fn is_always_ignored(
    name: &str,
    attrs: u32,
    all_names_lower: &HashSet<String>,
    user_ignore: &[String],
) -> bool {
    if is_hidden_or_system(attrs) || is_reparse(attrs) || is_cloud_only(attrs) {
        return true;
    }
    let lower = name.to_lowercase();
    if HOUSEKEEPING.contains(&lower.as_str()) {
        return true;
    }
    if is_unfinished_ext(&lower) || has_unfinished_companion(&lower, all_names_lower) {
        return true;
    }
    if LOCK_PATTERNS.iter().any(|pat| glob_match(pat, name)) {
        return true;
    }
    user_ignore.iter().any(|pat| !pat.trim().is_empty() && glob_match(pat.trim(), name))
}

fn known_folder(id: &GUID, verify: bool) -> Option<PathBuf> {
    let flags = if verify { KF_FLAG_DEFAULT } else { KF_FLAG_DONT_VERIFY };
    // SAFETY: `SHGetKnownFolderPath` cấp chuỗi UTF-16 qua CoTaskMem, sao chép xong giải phóng ngay.
    unsafe {
        let ptr = SHGetKnownFolderPath(id, flags, None).ok()?;
        let s = OsString::from_wide(ptr.as_wide());
        CoTaskMemFree(Some(ptr.0.cast()));
        Some(PathBuf::from(s))
    }
}

pub(crate) fn home_dir() -> String {
    known_folder(&FOLDERID_Profile, false)
        .map(|p| normalize_path(&p.to_string_lossy()))
        .or_else(|| std::env::var("USERPROFILE").ok().map(|s| normalize_path(&s)))
        .unwrap_or_default()
}

pub(crate) fn default_folders() -> Vec<Folder> {
    let mut out = Vec::new();
    for id in [&FOLDERID_Downloads, &FOLDERID_Desktop] {
        if let Some(p) = known_folder(id, false) {
            let norm = normalize_path(&p.to_string_lossy());
            if !norm.is_empty() && !out.iter().any(|f: &Folder| f.path.eq_ignore_ascii_case(&norm)) {
                out.push(Folder { path: norm, watch: false, rules: preset_by_kind() });
            }
        }
    }
    out
}

/// Kiểm tra ổ đĩa chứa `path` có cho phép mở handle theo dõi không (từ chối ổ rời và ổ mạng).
pub(crate) fn drive_watchable(path: &Path) -> Result<(), String> {
    let text = strip_extended(path).replace('/', "\\");
    if text.starts_with(r"\\") {
        return Err(t!("Không theo dõi thư mục trên ổ mạng", "Cannot watch network drives").into());
    }
    let bytes = text.as_bytes();
    if bytes.len() < 3 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' || bytes[2] != b'\\' {
        return Err(t!("Đường dẫn thư mục không thuộc ổ đĩa cục bộ", "Folder must be on a local drive").into());
    }
    let root = format!("{}:\\", (bytes[0] as char).to_ascii_uppercase());
    let wide: Vec<u16> = root.encode_utf16().chain([0]).collect();
    // SAFETY: `wide` kết thúc bằng ký tự NUL và sống suốt lời gọi `GetDriveTypeW`.
    let kind = unsafe { GetDriveTypeW(PCWSTR(wide.as_ptr())) };
    match kind {
        DRIVE_FIXED | DRIVE_RAMDISK => Ok(()),
        DRIVE_REMOVABLE => Err(t!("Không theo dõi thư mục trên ổ rời", "Cannot watch removable drives").into()),
        DRIVE_REMOTE => Err(t!("Không theo dõi thư mục trên ổ mạng", "Cannot watch network drives").into()),
        _ => Err(t!("Không thể theo dõi loại ổ đĩa này", "Unsupported drive type").into()),
    }
}

/// Tập thư mục hệ thống cần từ chối hoàn toàn. Tách thành tham số để test chạy an toàn trong `temp_dir`.
#[derive(Clone, Debug, Default)]
pub(crate) struct Protected {
    pub profile: Option<String>,
    pub blocked_trees: Vec<String>,
}

impl Protected {
    pub(crate) fn system() -> Self {
        let norm = |p: PathBuf| {
            let real = fs::canonicalize(&p).unwrap_or(p);
            normalize_path(&strip_extended(&real)).to_lowercase()
        };
        let profile = known_folder(&FOLDERID_Profile, false).map(norm);
        let mut blocked = Vec::new();
        for id in [
            FOLDERID_Windows,
            FOLDERID_ProgramFiles,
            FOLDERID_ProgramFilesX86,
            FOLDERID_ProgramData,
            FOLDERID_RoamingAppData,
            FOLDERID_LocalAppData,
            FOLDERID_LocalAppDataLow,
        ] {
            if let Some(p) = known_folder(&id, false) {
                blocked.push(norm(p));
            }
        }
        if let Some(prof) = &profile {
            blocked.push(format!("{prof}\\appdata"));
        }
        if let Ok(exe) = std::env::current_exe()
            && let Some(dir) = exe.parent()
        {
            blocked.push(norm(dir.to_path_buf()));
        }
        Self { profile, blocked_trees: blocked }
    }

    #[cfg(test)]
    pub(crate) fn empty() -> Self {
        Self::default()
    }
}

fn is_under(path_lower: &str, tree_lower: &str) -> bool {
    path_lower == tree_lower
        || path_lower
            .strip_prefix(tree_lower)
            .is_some_and(|rest| rest.starts_with('\\'))
}

fn looks_like_project(dir: &Path, profile_lower: Option<&str>) -> bool {
    let Ok(rd) = fs::read_dir(to_extended(dir)) else {
        return false;
    };
    let mut names = HashSet::new();
    for e in rd.flatten() {
        names.insert(e.file_name().to_string_lossy().to_lowercase());
    }
    if VCS_DIRS.iter().any(|v| names.contains(*v)) {
        return true;
    }
    // Kho git trần (`HEAD`, `objects`, `refs`).
    if names.contains("head") && names.contains("objects") && names.contains("refs") {
        return true;
    }
    let dir_name = dir
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let direct_under_profile = profile_lower.is_some_and(|prof| {
        dir.parent()
            .map(|p| normalize_path(&strip_extended(p)).to_lowercase() == prof)
            .unwrap_or(false)
    });
    if direct_under_profile && PERSONAL_NAMES.contains(&dir_name.as_str()) {
        return false;
    }

    let has_ending = |list: &[&str]| {
        names
            .iter()
            .any(|n| list.iter().any(|end| n.len() > end.len() && n.ends_with(end)))
    };
    if has_ending(&PROJECT_ENDINGS) {
        return true;
    }
    let manifests = PROJECT_MANIFESTS.iter().filter(|m| names.contains(**m)).count();
    let confirmed = PROJECT_SIGNS.iter().any(|s| names.contains(*s)) || has_ending(&CODE_ENDINGS);
    manifests >= 2
        || (manifests == 1 && confirmed)
        || (["requirements.txt", "makefile", ".gitignore"].iter().any(|s| names.contains(*s))
            && has_ending(&CODE_ENDINGS))
}

/// Kiểm tra một thư mục có được phép sắp xếp không. Trả về đường dẫn chuẩn đã kiểm tra qua handle.
pub(crate) fn check_folder_with(path: &Path, prot: &Protected) -> Result<PathBuf, String> {
    if !path.is_absolute() {
        return Err(t!("Đường dẫn thư mục phải là đường dẫn tuyệt đối", "Use an absolute folder path").into());
    }
    let cleaned = normalize_path(&strip_extended(path));
    if Path::new(&cleaned).parent().is_none() {
        return Err(t!("Không được sắp xếp gốc ổ đĩa", "Cannot sort drive root").into());
    }
    let f = open_no_follow(Path::new(&cleaned), FILE_READ_ATTRIBUTES.0, SHARE_ALL)
        .map_err(|e| tf!("Không mở được thư mục: {e}", "Cannot open folder: {e}"))?;
    let stat = file_info(&f).map_err(|e| tf!("Không đọc được thông tin thư mục: {e}", "Cannot read folder info: {e}"))?;
    if !stat.is_dir() {
        return Err(t!("Đường dẫn đã chọn không phải thư mục", "Select a folder").into());
    }
    if is_reparse(stat.attrs) {
        return Err(t!("Không sắp xếp thư mục là liên kết hoặc junction", "Cannot sort links or junctions").into());
    }
    let real = PathBuf::from(&stat.final_path);
    if real.parent().is_none() {
        return Err(t!("Không được sắp xếp gốc ổ đĩa", "Cannot sort drive root").into());
    }
    let lower = stat.final_path.to_lowercase();
    if prot.profile.as_deref() == Some(lower.as_str()) {
        return Err(t!("Không được sắp xếp trực tiếp thư mục người dùng", "Cannot sort the user profile root").into());
    }
    if prot.blocked_trees.iter().any(|tree| is_under(&lower, tree)) {
        return Err(t!("Thư mục này thuộc hệ thống hoặc ứng dụng, không được sắp xếp", "Cannot sort system or app folders").into());
    }

    // Kiểm tra chính thư mục và các thư mục cha (tới thư mục người dùng) xem có nằm trong dự án code không.
    let mut cur = real.as_path();
    let mut is_root = true;
    loop {
        let cur_lower = normalize_path(&strip_extended(cur)).to_lowercase();
        if prot.profile.as_deref() == Some(cur_lower.as_str()) || cur.parent().is_none() {
            break;
        }
        if is_root {
            if looks_like_project(cur, prot.profile.as_deref()) {
                return Err(t!("Thư mục này trông như dự án mã nguồn, từ chối sắp xếp", "Cannot sort a source project").into());
            }
            is_root = false;
        } else if VCS_DIRS.iter().any(|v| to_extended(&cur.join(v)).exists()) {
            return Err(t!("Thư mục này nằm trong dự án mã nguồn (.git), từ chối sắp xếp", "Cannot sort inside a Git project").into());
        }
        let Some(parent) = cur.parent() else { break };
        cur = parent;
    }

    Ok(real)
}

fn rules_use_from(folder: &Folder) -> bool {
    fn has_from(c: &Cond) -> bool {
        match c {
            Cond::From(_) => true,
            Cond::Not(inner) => has_from(inner),
            _ => false,
        }
    }
    folder.rules.iter().any(|r| r.on && r.when.iter().any(has_from))
}

fn web_page_of_dir(dir_lower: &str, all_files_lower: &HashSet<String>) -> bool {
    let Some(stem) = dir_lower.strip_suffix("_files").or_else(|| dir_lower.strip_suffix(".files"))
    else {
        return false;
    };
    [".html", ".htm", ".xhtml"]
        .iter()
        .any(|ext| all_files_lower.contains(&format!("{stem}{ext}")))
}

pub(crate) fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

pub(crate) fn scan_entries(
    root: &Path,
    folder: &Folder,
    ignore: &[String],
    only_names: Option<&HashSet<String>>,
) -> Result<Vec<Entry>, String> {
    let rd = fs::read_dir(to_extended(root))
        .map_err(|e| tf!("Không đọc được thư mục {}: {e}", "Cannot read folder {}: {e}", root.display()))?;

    let mut raw_entries: Vec<(String, PathBuf)> = Vec::new();
    let mut all_names_lower = HashSet::new();
    let mut all_files_lower = HashSet::new();

    for item in rd.flatten() {
        let Ok(name) = item.file_name().into_string() else {
            continue;
        };
        let lower = name.to_lowercase();
        all_names_lower.insert(lower.clone());
        if item.file_type().is_ok_and(|t| t.is_file()) {
            all_files_lower.insert(lower);
        }
        raw_entries.push((name, root.join(item.file_name())));
    }

    let need_from = rules_use_from(folder);
    let mut entries = Vec::with_capacity(raw_entries.len());

    for (name, path) in raw_entries {
        if let Some(filter) = only_names
            && !filter.contains(&name.to_lowercase())
        {
            continue;
        }
        let Ok(f) = open_no_follow(&path, FILE_READ_ATTRIBUTES.0, SHARE_ALL) else {
            continue;
        };
        let Ok(st) = file_info_no_path(&f) else {
            continue;
        };
        if is_always_ignored(&name, st.attrs, &all_names_lower, ignore) {
            continue;
        }
        let is_dir = st.is_dir();
        if is_dir && !web_page_of_dir(&name.to_lowercase(), &all_files_lower) {
            continue;
        }
        let from = if !is_dir && need_from { read_zone_urls(&path) } else { Vec::new() };
        let date_ft = if st.created > st.modified { st.created_ft } else { st.modified_ft };
        entries.push(Entry {
            name,
            is_dir,
            size: if is_dir { 0 } else { st.size },
            created: st.created,
            modified: st.modified,
            date: filetime_to_local_ymd(date_ft),
            from,
            file_id: st.file_id,
        });
    }
    entries.sort_by_key(|a| a.name.to_lowercase());
    Ok(entries)
}

pub(crate) fn build_plan_for_entries(
    real_root: &Path,
    folder: &Folder,
    entries: &[Entry],
    home_dir: &str,
) -> Plan {
    let norm_folder = Folder {
        path: normalize_path(&strip_extended(real_root)),
        watch: folder.watch,
        rules: folder.rules.clone(),
    };

    let mut existing_dirs = HashSet::new();
    for base in outside_bases(&norm_folder, home_dir) {
        if let Ok(f) = open_no_follow(Path::new(&base), FILE_READ_ATTRIBUTES.0, SHARE_ALL)
            && let Ok(st) = file_info(&f)
            && st.is_dir()
            && !is_reparse(st.attrs)
        {
            existing_dirs.insert(base.to_lowercase());
        }
    }

    let mut existing: HashMap<String, HashSet<String>> = HashMap::new();
    for dir in candidate_dest_dirs(&norm_folder, entries, home_dir) {
        if let Ok(rd) = fs::read_dir(to_extended(Path::new(&dir))) {
            let mut names = HashSet::new();
            for item in rd.flatten() {
                names.insert(item.file_name().to_string_lossy().to_lowercase());
            }
            existing.insert(dir.to_lowercase(), names);
        }
    }

    plan(&PlanInput {
        folder: &norm_folder,
        entries,
        existing: &existing,
        existing_dirs: &existing_dirs,
        home_dir,
        now_unix: now_unix(),
    })
}

pub(crate) struct ScanDetail {
    pub plan: Plan,
    pub entries: Vec<Entry>,
    pub existing: HashMap<String, HashSet<String>>,
    pub existing_dirs: HashSet<String>,
    pub subdirs: Vec<String>,
}

pub(crate) fn list_subdirs(root: &Path) -> Vec<String> {
    let Ok(rd) = fs::read_dir(to_extended(root)) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in rd.flatten() {
        let Ok(name) = item.file_name().into_string() else { continue };
        if name.starts_with('.') {
            continue;
        }
        let path = root.join(&name);
        if let Ok(f) = open_no_follow(&path, FILE_READ_ATTRIBUTES.0, SHARE_ALL)
            && let Ok(st) = file_info_no_path(&f)
            && st.is_dir()
            && !is_hidden_or_system(st.attrs)
            && !is_reparse(st.attrs)
        {
            out.push(name);
        }
    }
    out.sort_by_key(|s| s.to_lowercase());
    out.truncate(24);
    out
}

pub(crate) fn scan_folder_detail(
    folder: &Folder,
    ignore: &[String],
    home_dir: &str,
    prot: &Protected,
) -> Result<ScanDetail, String> {
    let real_root = check_folder_with(Path::new(&folder.path), prot)?;
    let mut entries = scan_entries(&real_root, folder, ignore, None)?;
    // Trang luật cho phép thêm điều kiện nguồn tải ngay cả khi chưa có luật dùng nó.
    if !rules_use_from(folder) {
        for e in entries.iter_mut().filter(|e| !e.is_dir) {
            e.from = read_zone_urls(&real_root.join(&e.name));
        }
    }
    let norm_folder = Folder {
        path: normalize_path(&strip_extended(&real_root)),
        watch: folder.watch,
        rules: folder.rules.clone(),
    };
    let mut existing_dirs = HashSet::new();
    for base in outside_bases(&norm_folder, home_dir) {
        if let Ok(f) = open_no_follow(Path::new(&base), FILE_READ_ATTRIBUTES.0, SHARE_ALL)
            && let Ok(st) = file_info(&f)
            && st.is_dir()
            && !is_reparse(st.attrs)
        {
            existing_dirs.insert(base.to_lowercase());
        }
    }
    let mut existing: HashMap<String, HashSet<String>> = HashMap::new();
    for dir in candidate_dest_dirs(&norm_folder, &entries, home_dir) {
        if let Ok(rd) = fs::read_dir(to_extended(Path::new(&dir))) {
            let mut names = HashSet::new();
            for item in rd.flatten() {
                names.insert(item.file_name().to_string_lossy().to_lowercase());
            }
            existing.insert(dir.to_lowercase(), names);
        }
    }
    let built = plan(&PlanInput {
        folder: &norm_folder,
        entries: &entries,
        existing: &existing,
        existing_dirs: &existing_dirs,
        home_dir,
        now_unix: now_unix(),
    });
    let subdirs = list_subdirs(&real_root);
    Ok(ScanDetail { plan: built, entries, existing, existing_dirs, subdirs })
}

pub(crate) fn scan_folder_with(
    folder: &Folder,
    ignore: &[String],
    home_dir: &str,
    prot: &Protected,
) -> Result<Plan, String> {
    let root = check_folder_with(Path::new(&folder.path), prot)?;
    let entries = scan_entries(&root, folder, ignore, None)?;
    Ok(build_plan_for_entries(&root, folder, &entries, home_dir))
}

/// Mở hộp thoại chọn thư mục chuẩn Windows (`IFileOpenDialog` + `FOS_PICKFOLDERS`). Chạy ngoài luồng giao diện.
pub(crate) fn pick_folder_dialog(title: &str) -> Option<String> {
    let _com = crate::icons::ComGuard::init();
    let title_w = HSTRING::from(title);
    // SAFETY: COM STA đã khởi tạo; `title_w` sống suốt lời gọi `SetTitle`, `PWSTR` trả về được giải phóng bằng `CoTaskMemFree`.
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let _ = dialog.SetTitle(&title_w);
        if let Ok(opts) = dialog.GetOptions() {
            let _ = dialog.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST);
        }
        crate::files::with_dialog_owner(|owner| dialog.Show(owner)).ok()?;
        let item = dialog.GetResult().ok()?;
        let raw = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = raw.to_string().ok();
        CoTaskMemFree(Some(raw.0.cast()));
        path.map(|p| normalize_path(&p))
    }
}
