//! Game Steam đã cài: đọc `libraryfolders.vdf`, `appmanifest_*.acf`, icon và chạy bằng `steam://rungameid/`.

use pilune_core::t;
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read};
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use pilune_core::data::{Bitmap, Pic};
use windows::Win32::Foundation::{ERROR_SUCCESS, GENERIC_READ};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICBitmapSource, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom,
    WICDecodeMetadataCacheOnLoad,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegGetValueW,
};
use windows::Win32::UI::Shell::{SEE_MASK_FLAG_NO_UI, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, Interface, PCWSTR, w};

use crate::icons::{ComGuard, encode_wide_nul, looks_like_path};

pub const PREFIX: &str = "steam:";
/// Giới hạn đọc file VDF để file hỏng cực lớn không làm tốn RAM hay treo luồng nền.
const MAX_VDF_BYTES: u64 = 4 * 1024 * 1024;
const MAX_ACF_BYTES: u64 = 512 * 1024;
const MAX_VDF_DEPTH: usize = 32;
const MAX_ICON_SIDE: u32 = 4096;
/// Bit `StateFullyInstalled` trong `StateFlags` của `appmanifest_*.acf`.
const STATE_FULLY_INSTALLED: u32 = 4;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VdfVal {
    Str(String),
    Map(Vec<(String, VdfVal)>),
}

impl VdfVal {
    pub fn get(&self, key: &str) -> Option<&VdfVal> {
        let Self::Map(entries) = self else {
            return None;
        };
        entries.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v)
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s.as_str()),
            Self::Map(_) => None,
        }
    }

    pub fn as_map(&self) -> Option<&[(String, VdfVal)]> {
        match self {
            Self::Map(entries) => Some(entries.as_slice()),
            Self::Str(_) => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SteamGame {
    pub appid: String,
    pub name: String,
    pub install_dir: Option<PathBuf>,
    pub manifest_path: PathBuf,
}

/// Lấy `appid` thuần chữ số từ mã dạng `steam:<appid>`.
pub fn app_id(id: &str) -> Option<&str> {
    let rest = id.strip_prefix(PREFIX)?;
    (!rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())).then_some(rest)
}

/// Chạy game Steam bằng giao thức `steam://rungameid/<appid>`.
pub fn launch(appid: &str) -> io::Result<()> {
    if appid.is_empty() || !appid.bytes().all(|b| b.is_ascii_digit()) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, t!("appid Steam không hợp lệ", "Invalid Steam app ID")));
    }
    let _com = ComGuard::init();
    let uri = encode_wide_nul(&format!("steam://rungameid/{appid}"));
    let mut sei = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_FLAG_NO_UI,
        lpVerb: w!("open"),
        lpFile: PCWSTR(uri.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: `uri` kết thúc bằng NUL và sống suốt lời gọi `ShellExecuteExW`, `cbSize` đúng kích thước cấu trúc.
    unsafe { ShellExecuteExW(&mut sei) }.map_err(|e| io::Error::from_raw_os_error(e.code().0))
}

// ---- Bộ đọc VDF nhỏ (vòng lặp, không đệ quy sâu, chịu file hỏng) ----

enum Tok {
    Word(String),
    Open,
    Close,
}

struct Lexer<'a> {
    chars: std::iter::Peekable<std::str::Chars<'a>>,
}

impl<'a> Lexer<'a> {
    fn new(input: &'a str) -> Self {
        let s = input.strip_prefix('\u{feff}').unwrap_or(input);
        Self { chars: s.chars().peekable() }
    }

    fn skip_ws_and_comments(&mut self) {
        loop {
            while self.chars.peek().is_some_and(|c| c.is_whitespace()) {
                self.chars.next();
            }
            if self.chars.peek() == Some(&'/') {
                let mut look = self.chars.clone();
                look.next();
                if look.peek() == Some(&'/') {
                    for c in self.chars.by_ref() {
                        if c == '\n' {
                            break;
                        }
                    }
                    continue;
                }
            }
            break;
        }
    }

    fn next_tok(&mut self) -> Option<Tok> {
        self.skip_ws_and_comments();
        let c = self.chars.next()?;
        match c {
            '{' => Some(Tok::Open),
            '}' => Some(Tok::Close),
            '"' => {
                let mut out = String::new();
                while let Some(ch) = self.chars.next() {
                    match ch {
                        '"' => break,
                        // Chuỗi thiếu dấu ngoặc kép đóng thì dừng ở hết dòng để không nuốt phần sau của file hỏng.
                        '\n' | '\r' => break,
                        '\\' => match self.chars.next() {
                            Some('n') => out.push('\n'),
                            Some('t') => out.push('\t'),
                            Some('r') => out.push('\r'),
                            Some('"') => out.push('"'),
                            Some('\\') => out.push('\\'),
                            Some(other) => {
                                out.push('\\');
                                out.push(other);
                            }
                            None => break,
                        },
                        other => out.push(other),
                    }
                }
                Some(Tok::Word(out))
            }
            first => {
                let mut out = String::new();
                out.push(first);
                while let Some(&ch) = self.chars.peek() {
                    if ch.is_whitespace() || matches!(ch, '{' | '}' | '"') {
                        break;
                    }
                    if ch == '/' {
                        let mut look = self.chars.clone();
                        look.next();
                        if look.peek() == Some(&'/') {
                            break;
                        }
                    }
                    out.push(ch);
                    self.chars.next();
                }
                Some(Tok::Word(out))
            }
        }
    }
}

/// Đọc định dạng KeyValues/VDF dạng chữ. File hỏng, thiếu hoặc thừa ngoặc, lồng quá sâu đều trả kết quả tốt nhất có thể.
pub fn parse_vdf(input: &str) -> VdfVal {
    let mut lex = Lexer::new(input);
    let mut stack: Vec<(String, Vec<(String, VdfVal)>)> = Vec::new();
    let mut current: Vec<(String, VdfVal)> = Vec::new();
    let mut pending_key: Option<String> = None;
    let mut skip_depth: usize = 0;

    while let Some(tok) = lex.next_tok() {
        if skip_depth > 0 {
            match tok {
                Tok::Open => skip_depth += 1,
                Tok::Close => skip_depth -= 1,
                Tok::Word(_) => {}
            }
            continue;
        }
        match tok {
            Tok::Word(w) => match pending_key.take() {
                Some(key) => current.push((key, VdfVal::Str(w))),
                None => pending_key = Some(w),
            },
            Tok::Open => {
                let key = pending_key.take().unwrap_or_default();
                if stack.len() >= MAX_VDF_DEPTH {
                    skip_depth = 1;
                } else {
                    stack.push((key, std::mem::take(&mut current)));
                }
            }
            Tok::Close => {
                pending_key = None;
                if let Some((parent_key, mut parent_map)) = stack.pop() {
                    parent_map.push((parent_key, VdfVal::Map(current)));
                    current = parent_map;
                }
            }
        }
    }

    // Đóng mọi khối thiếu dấu `}` ở cuối file.
    while let Some((parent_key, mut parent_map)) = stack.pop() {
        parent_map.push((parent_key, VdfVal::Map(current)));
        current = parent_map;
    }
    VdfVal::Map(current)
}

fn read_capped(path: &Path, limit: u64) -> Option<String> {
    let file = File::open(path).ok()?;
    let mut buf = Vec::new();
    file.take(limit).read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

// ---- Đọc thư mục Steam và quét game ----

/// Nơi cài Steam từ `HKCU\Software\Valve\Steam\SteamPath`. Không có Steam thì trả `None`.
pub fn steam_path() -> Option<PathBuf> {
    let subkey = w!(r"Software\Valve\Steam");
    let value = w!("SteamPath");
    let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ;
    let mut size = 0u32;
    // SAFETY: Đọc chỉ đọc kích thước chuỗi từ `HKCU\Software\Valve\Steam\SteamPath`.
    let err = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, subkey, value, flags, None, None, Some(&mut size))
    };
    if err != ERROR_SUCCESS || size < 2 {
        return None;
    }
    let mut buf = vec![0u16; (size as usize).div_ceil(2)];
    // SAFETY: `buf` đủ rộng cho `size` byte dữ liệu UTF-16 mà `RegGetValueW` vừa báo.
    let err = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey,
            value,
            flags,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if err != ERROR_SUCCESS {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let raw = String::from_utf16_lossy(&buf[..end]);
    let normalized = normalize_win_path(&raw);
    if normalized.is_empty() {
        return None;
    }
    let path = PathBuf::from(normalized);
    path.is_dir().then_some(path)
}

fn normalize_win_path(raw: &str) -> String {
    let replaced = raw.trim().replace('/', "\\");
    if replaced.len() > 3 {
        replaced.trim_end_matches('\\').to_string()
    } else {
        replaced
    }
}

/// Danh sách các thư mục thư viện Steam còn truy cập được (bỏ qua ổ đã rút).
pub fn library_folders(steam_root: &Path) -> Vec<PathBuf> {
    let mut candidates = vec![normalize_win_path(&steam_root.to_string_lossy())];
    let vdf_path = steam_root.join("steamapps").join("libraryfolders.vdf");
    if let Some(text) = read_capped(&vdf_path, MAX_VDF_BYTES) {
        let parsed = parse_vdf(&text);
        if let Some(entries) = parsed.get("libraryfolders").and_then(VdfVal::as_map) {
            for (_, val) in entries {
                let raw = match val {
                    VdfVal::Map(_) => val.get("path").and_then(VdfVal::as_str),
                    VdfVal::Str(s) if looks_like_path(s) => Some(s.as_str()),
                    _ => None,
                };
                if let Some(p) = raw {
                    let clean = normalize_win_path(p);
                    if !clean.is_empty() {
                        candidates.push(clean);
                    }
                }
            }
        }
    }

    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for path_str in candidates {
        let key = path_str.to_lowercase();
        if !seen.insert(key) {
            continue;
        }
        let path = PathBuf::from(&path_str);
        if path.join("steamapps").is_dir() {
            out.push(path);
        }
    }
    out
}

/// Các thư mục `steamapps` đang tồn tại, dùng cho cả quét game lẫn theo dõi thay đổi.
pub fn library_steamapps_dirs(steam_root: &Path) -> Vec<PathBuf> {
    library_folders(steam_root)
        .into_iter()
        .map(|lib| lib.join("steamapps"))
        .filter(|d| d.is_dir())
        .collect()
}

/// Loại các công cụ chạy nền của Steam (giữ lại SteamVR).
pub fn is_non_game(appid: &str, name: &str) -> bool {
    if appid == "228980" {
        return true;
    }
    let lower = name.trim().to_lowercase();
    if lower == "steamvr" || lower.starts_with("steamvr ") {
        return false;
    }
    lower.contains("steamworks common redistributables")
        || lower.starts_with("steam linux runtime")
        || lower == "proton"
        || lower.starts_with("proton ")
}

/// Quét toàn bộ game Steam đã cài xong (`StateFlags` có bit 4) qua tất cả thư viện còn truy cập được.
pub fn scan_games(steam_root: &Path) -> Vec<SteamGame> {
    let mut games = Vec::new();
    let mut seen_ids = HashSet::new();

    for lib in library_folders(steam_root) {
        let steamapps = lib.join("steamapps");
        let Ok(entries) = fs::read_dir(&steamapps) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(fname) = entry.file_name().to_str().map(str::to_ascii_lowercase) else {
                continue;
            };
            if !fname.starts_with("appmanifest_") || !fname.ends_with(".acf") {
                continue;
            }
            let Some(text) = read_capped(&path, MAX_ACF_BYTES) else {
                continue;
            };
            let parsed = parse_vdf(&text);
            let state = parsed.get("AppState").unwrap_or(&parsed);
            let Some(appid) = state
                .get("appid")
                .and_then(VdfVal::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            else {
                continue;
            };
            let Some(name) = state
                .get("name")
                .and_then(VdfVal::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let flags = state
                .get("StateFlags")
                .and_then(VdfVal::as_str)
                .and_then(|s| s.trim().parse::<u32>().ok())
                .unwrap_or(0);
            if (flags & STATE_FULLY_INSTALLED) == 0 || is_non_game(appid, name) {
                continue;
            }
            if !seen_ids.insert(appid.to_string()) {
                continue;
            }
            let install_dir = state
                .get("installdir")
                .and_then(VdfVal::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.contains("..") && !s.contains(['\\', '/']))
                .map(|dir| steamapps.join("common").join(dir));

            games.push(SteamGame {
                appid: appid.to_string(),
                name: name.to_string(),
                install_dir,
                manifest_path: path,
            });
        }
    }

    games.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.appid.cmp(&b.appid))
    });
    games
}

fn norm_title(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = true;
    for c in s.chars() {
        if matches!(c, '™' | '®' | '©') {
            continue;
        }
        if c.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            for lc in c.to_lowercase() {
                out.push(lc);
            }
            prev_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Kiểm tra game Steam đã có lối tắt trong Start của Windows hay chưa (theo tên hoặc theo thư mục cài đặt).
pub fn is_duplicate_of_start_app(game: &SteamGame, existing: &[(String, Option<String>)]) -> bool {
    let game_name = norm_title(&game.name);
    let install_prefix = game.install_dir.as_ref().map(|d| {
        let mut s = normalize_win_path(&d.to_string_lossy()).to_lowercase();
        if !s.ends_with('\\') {
            s.push('\\');
        }
        s
    });
    for (name, target) in existing {
        if !game_name.is_empty() && norm_title(name) == game_name {
            return true;
        }
        if let (Some(prefix), Some(t)) = (&install_prefix, target) {
            let t_norm = normalize_win_path(t).to_lowercase();
            if t_norm.starts_with(prefix) || t_norm == prefix.trim_end_matches('\\') {
                return true;
            }
        }
    }
    false
}

/// Tìm thư mục cài đặt của một game Steam (dùng cho hành động Mở vị trí file).
pub fn install_dir_for(steam_root: &Path, appid: &str) -> Option<PathBuf> {
    let game = scan_games(steam_root).into_iter().find(|g| g.appid == appid)?;
    game.install_dir.filter(|p| p.exists())
}

// ---- Hình của game Steam ----

fn is_hex_hash(s: &str) -> bool {
    s.len() >= 16 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_icon_ext(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "jpg" | "jpeg" | "png" | "ico"))
}

/// Tìm file hình theo thứ tự:
/// 1. `appcache\librarycache\<appid>\` (bố cục mới: tên file mã băm hoặc `icon.*`),
/// 2. `appcache\librarycache\<appid>_icon.*` (bố cục cũ),
/// 3. `.ico` trong `steam\games\`.
pub fn find_icon_path(steam_root: &Path, appid: &str) -> Option<PathBuf> {
    if appid.is_empty() || !appid.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let cache = steam_root.join("appcache").join("librarycache");
    let new_dir = cache.join(appid);
    let mut hash_hints: Vec<String> = Vec::new();

    if new_dir.is_dir()
        && let Ok(entries) = fs::read_dir(&new_dir)
    {
        let mut named_icon: Option<PathBuf> = None;
        let mut sub_icon: Option<PathBuf> = None;
        let mut items: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        items.sort();
        for p in items {
            let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if p.is_file() && is_icon_ext(&p) {
                if is_hex_hash(stem) {
                    return Some(p);
                }
                if stem.eq_ignore_ascii_case("icon") && named_icon.is_none() {
                    named_icon = Some(p);
                }
            } else if p.is_dir() && is_hex_hash(stem) {
                hash_hints.push(stem.to_string());
                if sub_icon.is_none()
                    && let Ok(sub_entries) = fs::read_dir(&p)
                {
                    for se in sub_entries.flatten() {
                        let sp = se.path();
                        if sp.is_file()
                            && is_icon_ext(&sp)
                            && sp
                                .file_stem()
                                .and_then(|s| s.to_str())
                                .is_some_and(|s| s.eq_ignore_ascii_case("icon") || is_hex_hash(s))
                        {
                            sub_icon = Some(sp);
                            break;
                        }
                    }
                }
            }
        }
        if let Some(p) = named_icon.or(sub_icon) {
            return Some(p);
        }
    }

    for ext in ["jpg", "jpeg", "png", "ico"] {
        let legacy = cache.join(format!("{appid}_icon.{ext}"));
        if legacy.is_file() {
            return Some(legacy);
        }
    }

    let games_dir = steam_root.join("steam").join("games");
    if games_dir.is_dir() {
        let direct = games_dir.join(format!("{appid}.ico"));
        if direct.is_file() {
            return Some(direct);
        }
        for hash in &hash_hints {
            let cand = games_dir.join(format!("{hash}.ico"));
            if cand.is_file() {
                return Some(cand);
            }
        }
        if let Some(ico) = icon_from_steam_start_url(appid, &games_dir) {
            return Some(ico);
        }
    }
    None
}

/// Đọc trường `IconFile=` trong lối tắt `.url` của Steam ở Start Menu nếu trỏ tới `.ico` trong `steam\games`.
fn icon_from_steam_start_url(appid: &str, games_dir: &Path) -> Option<PathBuf> {
    let want_url = format!("steam://rungameid/{appid}");
    let games_norm = normalize_win_path(&games_dir.to_string_lossy()).to_lowercase();
    for env_key in ["APPDATA", "ProgramData"] {
        let Some(base) = std::env::var_os(env_key) else {
            continue;
        };
        let dir = PathBuf::from(base).join(r"Microsoft\Windows\Start Menu\Programs\Steam");
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("url")) {
                continue;
            }
            let Some(text) = read_capped(&path, 8 * 1024) else {
                continue;
            };
            let mut matched_url = false;
            let mut icon_file: Option<String> = None;
            for line in text.lines() {
                let line = line.trim();
                if let Some((k, v)) = line.split_once('=') {
                    if k.trim().eq_ignore_ascii_case("URL") && v.trim().eq_ignore_ascii_case(&want_url) {
                        matched_url = true;
                    } else if k.trim().eq_ignore_ascii_case("IconFile") {
                        icon_file = Some(v.trim().to_string());
                    }
                }
            }
            if matched_url
                && let Some(raw) = icon_file
                && normalize_win_path(&raw).to_lowercase().starts_with(&games_norm)
            {
                let p = PathBuf::from(raw);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    None
}

/// Giải mã hình của game Steam sang ảnh vuông `px × px` (BGRA nhân sẵn alpha). Không có thì trả `None`.
pub fn load_icon(steam_root: &Path, appid: &str, px: u32) -> Option<Pic> {
    if px == 0 || px > MAX_ICON_SIDE {
        return None;
    }
    let path = find_icon_path(steam_root, appid)?;
    decode_image_square(&path, px)
}

fn decode_image_square(path: &Path, px: u32) -> Option<Pic> {
    let _com = ComGuard::init();
    // SAFETY: COM đã khởi tạo qua `ComGuard`; dùng WIC giải mã ảnh (JPG/PNG/ICO) về 32bppPBGRA rồi đặt vào khung vuông `px × px`.
    let raw = unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let wide = HSTRING::from(path);
        let decoder = factory
            .CreateDecoderFromFilename(&wide, None, GENERIC_READ, WICDecodeMetadataCacheOnLoad)
            .ok()?;
        let count = decoder.GetFrameCount().unwrap_or(1).max(1);
        // File `.ico` có nhiều cỡ ảnh: ưu tiên khung nhỏ nhất đủ lớn hơn hoặc bằng `px`.
        let mut best_idx = 0u32;
        let mut best_score = (true, u32::MAX);
        for i in 0..count {
            if let Ok(f) = decoder.GetFrame(i) {
                let (mut fw, mut fh) = (0u32, 0u32);
                if f.GetSize(&mut fw, &mut fh).is_ok() {
                    let side = fw.max(fh);
                    let score = if side >= px { (false, side - px) } else { (true, px - side) };
                    if score < best_score {
                        best_score = score;
                        best_idx = i;
                    }
                }
            }
        }
        let frame = decoder.GetFrame(best_idx).ok()?;
        let (mut ow, mut oh) = (0u32, 0u32);
        frame.GetSize(&mut ow, &mut oh).ok()?;
        if ow == 0 || oh == 0 || ow > MAX_ICON_SIDE || oh > MAX_ICON_SIDE {
            return None;
        }
        let scale = (f64::from(px) / f64::from(ow)).min(f64::from(px) / f64::from(oh));
        let dw = ((f64::from(ow) * scale).round() as u32).clamp(1, px);
        let dh = ((f64::from(oh) * scale).round() as u32).clamp(1, px);
        let src: IWICBitmapSource = if (dw, dh) != (ow, oh) {
            let scaler = factory.CreateBitmapScaler().ok()?;
            scaler
                .Initialize(&frame, dw, dh, WICBitmapInterpolationModeFant)
                .ok()?;
            scaler.cast().ok()?
        } else {
            frame.cast().ok()?
        };
        let conv = factory.CreateFormatConverter().ok()?;
        conv.Initialize(
            &src,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )
        .ok()?;
        let stride = dw * 4;
        let mut buf = vec![0u8; (stride * dh) as usize];
        conv.CopyPixels(std::ptr::null(), stride, &mut buf).ok()?;
        (dw, dh, buf)
    };

    let (dw, dh, buf) = raw;
    if dw == px && dh == px {
        return Some(Pic(Arc::new(Bitmap { w: px, h: px, px: buf })));
    }
    // Đặt giữa khung vuông `px × px` nền trong suốt để đúng chuẩn bộ đệm `icons-<px>.bin`.
    let mut dst = vec![0u8; (px * px * 4) as usize];
    let ox = (px - dw) / 2;
    let oy = (px - dh) / 2;
    for y in 0..dh {
        let src_off = (y * dw * 4) as usize;
        let dst_off = (((oy + y) * px + ox) * 4) as usize;
        dst[dst_off..dst_off + (dw * 4) as usize]
            .copy_from_slice(&buf[src_off..src_off + (dw * 4) as usize]);
    }
    Some(Pic(Arc::new(Bitmap { w: px, h: px, px: dst })))
}

/// Dấu phiên bản để làm mới icon trong bộ nhớ đệm khi game hoặc file hình đổi.
pub fn icon_stamp(steam_root: &Path, game: &SteamGame) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |bytes: &[u8]| {
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    };
    feed(game.appid.as_bytes());
    feed(&[0]);
    feed(game.name.as_bytes());
    feed(&[0]);
    if let Some(icon_path) = find_icon_path(steam_root, &game.appid) {
        feed(icon_path.to_string_lossy().as_bytes());
        if let Ok(meta) = fs::metadata(&icon_path) {
            feed(&meta.len().to_le_bytes());
            let mt = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos() as u64);
            feed(&mt.to_le_bytes());
        }
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static SEQ: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "pilune-steam-{tag}-{}-{}-{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed),
                std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn vdf_parses_real_libraryfolders_and_appmanifest() {
        let lib = r#"
// Thư viện Steam
"libraryfolders"
{
    "0"
    {
        "path"      "C:\\Program Files (x86)\\Steam"
        "label"     ""
        "apps"
        {
            "730"   "342123456"
        }
    }
    "1"
    {
        "path"      "D:\\SteamLibrary"
    }
}
"#;
        let parsed = parse_vdf(lib);
        let root = parsed.get("libraryfolders").expect("thiếu libraryfolders");
        assert_eq!(
            root.get("0").and_then(|v| v.get("path")).and_then(VdfVal::as_str),
            Some(r"C:\Program Files (x86)\Steam")
        );
        assert_eq!(
            root.get("1").and_then(|v| v.get("path")).and_then(VdfVal::as_str),
            Some(r"D:\SteamLibrary")
        );

        let acf = r#"
"AppState"
{
    "appid"         "1145360"
    "Universe"      "1"
    "name"          "Hades — \"Thử\""
    "StateFlags"    "4"
    "installdir"    "Hades"
}
"#;
        let parsed = parse_vdf(acf);
        let state = parsed.get("AppState").expect("thiếu AppState");
        assert_eq!(state.get("appid").and_then(VdfVal::as_str), Some("1145360"));
        assert_eq!(state.get("name").and_then(VdfVal::as_str), Some("Hades — \"Thử\""));
        assert_eq!(state.get("stateflags").and_then(VdfVal::as_str), Some("4"));
        assert_eq!(state.get("installdir").and_then(VdfVal::as_str), Some("Hades"));
    }

    #[test]
    fn vdf_survives_broken_missing_braces_and_deep_or_huge_input() {
        // Thiếu ngoặc đóng, chuỗi chưa đóng, ngoặc thừa.
        let broken = "\"AppState\"\n{\n\"appid\" \"570\"\n\"name\" \"Dota 2\n\"StateFlags\" \"4\"\n";
        let parsed = parse_vdf(broken);
        assert_eq!(
            parsed.get("AppState").and_then(|v| v.get("appid")).and_then(VdfVal::as_str),
            Some("570")
        );
        assert_eq!(
            parsed.get("AppState").and_then(|v| v.get("StateFlags")).and_then(VdfVal::as_str),
            Some("4")
        );

        let extra_braces = "}}}} \"a\" { \"b\" \"c\" }}}} \"d\" \"e\"";
        let parsed = parse_vdf(extra_braces);
        assert_eq!(parsed.get("a").and_then(|v| v.get("b")).and_then(VdfVal::as_str), Some("c"));
        assert_eq!(parsed.get("d").and_then(VdfVal::as_str), Some("e"));

        // Lồng sâu 2000 lớp không được tràn ngăn xếp.
        let deep = format!("{}{}", "\"a\"{".repeat(2000), "}".repeat(2000));
        let _ = parse_vdf(&deep);

        // File rất lớn: không đọc quá giới hạn bộ nhớ và không treo.
        let tmp = TempDir::new("huge");
        let sa = tmp.0.join("steamapps");
        fs::create_dir_all(&sa).unwrap();
        let mut huge = String::from("\"AppState\" { \"appid\" \"440\" \"name\" \"TF2\" \"StateFlags\" \"4\" ");
        huge.push_str(&" ".repeat(1_000_000));
        huge.push('}');
        fs::write(sa.join("appmanifest_440.acf"), huge).unwrap();
        let games = scan_games(&tmp.0);
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].appid, "440");
    }

    #[test]
    fn scans_libraries_skips_unplugged_drives_and_filters_non_games() {
        let tmp = TempDir::new("scan");
        let steam = tmp.0.join("Steam");
        let lib2 = tmp.0.join("Lib2");
        fs::create_dir_all(steam.join("steamapps")).unwrap();
        fs::create_dir_all(lib2.join("steamapps")).unwrap();

        let lib_vdf = format!(
            r#"
"libraryfolders"
{{
    "0" {{ "path" "{}" }}
    "1" {{ "path" "{}" }}
    "2" {{ "path" "Q:\\O_Da_Rut\\SteamLibrary" }}
}}
"#,
            steam.to_string_lossy().replace('\\', "\\\\"),
            lib2.to_string_lossy().replace('\\', "\\\\"),
        );
        fs::write(steam.join("steamapps").join("libraryfolders.vdf"), lib_vdf).unwrap();

        let write_acf = |dir: &Path, id: &str, name: &str, flags: &str, install: &str| {
            let content = format!(
                "\"AppState\" {{ \"appid\" \"{id}\" \"name\" \"{name}\" \"StateFlags\" \"{flags}\" \"installdir\" \"{install}\" }}"
            );
            fs::write(dir.join("steamapps").join(format!("appmanifest_{id}.acf")), content).unwrap();
        };

        // Đã cài xong (bit 4).
        write_acf(&steam, "1145360", "Hades", "4", "Hades");
        // Đã cài nhưng đang có bản cập nhật (bit 4 + bit 2 = 6).
        write_acf(&lib2, "730", "Counter-Strike 2", "6", "Counter-Strike Global Offensive");
        // SteamVR phải được giữ lại.
        write_acf(&steam, "250820", "SteamVR", "4", "SteamVR");
        // Đang tải dở (không có bit 4).
        write_acf(&steam, "570", "Dota 2", "1026", "dota 2 beta");
        // Không phải game: phải bỏ.
        write_acf(&steam, "228980", "Steamworks Common Redistributables", "4", "Steamworks Shared");
        write_acf(&steam, "2805730", "Proton 9.0", "4", "Proton 9.0");
        write_acf(&steam, "1493710", "Proton Experimental", "4", "Proton - Experimental");
        write_acf(&steam, "1628350", "Steam Linux Runtime 3.0 (sniper)", "4", "SteamLinuxRuntime_sniper");

        let libs = library_folders(&steam);
        assert_eq!(libs.len(), 2, "phải bỏ ổ Q đã rút");

        let games = scan_games(&steam);
        let ids: Vec<&str> = games.iter().map(|g| g.appid.as_str()).collect();
        assert!(ids.contains(&"1145360"));
        assert!(ids.contains(&"730"));
        assert!(ids.contains(&"250820"), "SteamVR phải được giữ lại");
        assert!(!ids.contains(&"570"), "game chưa cài xong phải bỏ");
        assert!(!ids.contains(&"228980"));
        assert!(!ids.contains(&"2805730"));
        assert!(!ids.contains(&"1493710"));
        assert!(!ids.contains(&"1628350"));
        assert_eq!(games.len(), 3);
    }

    #[test]
    fn deduplicates_games_already_in_windows_start() {
        let game = SteamGame {
            appid: "1145360".into(),
            name: "Hades™".into(),
            install_dir: Some(PathBuf::from(r"D:\SteamLibrary\steamapps\common\Hades")),
            manifest_path: PathBuf::from(r"D:\SteamLibrary\steamapps\appmanifest_1145360.acf"),
        };
        let other = SteamGame {
            appid: "1145350".into(),
            name: "Hades II".into(),
            install_dir: Some(PathBuf::from(r"D:\SteamLibrary\steamapps\common\Hades II")),
            manifest_path: PathBuf::from(r"D:\SteamLibrary\steamapps\appmanifest_1145350.acf"),
        };

        // Trùng theo tên (không phân biệt hoa thường và ký hiệu ™).
        let by_name = vec![("hades".to_string(), None)];
        assert!(is_duplicate_of_start_app(&game, &by_name));
        assert!(!is_duplicate_of_start_app(&other, &by_name));

        // Trùng theo đường dẫn exe nằm trong thư mục cài của game.
        let by_path = vec![(
            "Hades Shortcut".to_string(),
            Some(r"d:\steamlibrary\steamapps\common\hades\x64\hades.exe".to_string()),
        )];
        assert!(is_duplicate_of_start_app(&game, &by_path));
        assert!(!is_duplicate_of_start_app(&other, &by_path));
    }

    #[test]
    fn finds_icons_in_new_layout_old_layout_and_steam_games_ico() {
        let tmp = TempDir::new("icons");
        let steam = &tmp.0;
        let cache = steam.join("appcache").join("librarycache");
        let games_dir = steam.join("steam").join("games");
        fs::create_dir_all(cache.join("100")).unwrap();
        fs::create_dir_all(&games_dir).unwrap();

        // 1. Bố cục mới: thư mục <appid> có file mã băm 40 ký tự hex.
        let hash_jpg = cache.join("100").join("a1b2c3d4e5f60718293a4b5c6d7e8f9012345678.jpg");
        fs::write(&hash_jpg, b"fake").unwrap();
        assert_eq!(find_icon_path(steam, "100"), Some(hash_jpg));

        // 2. Bố cục cũ: <appid>_icon.jpg.
        let old_jpg = cache.join("200_icon.jpg");
        fs::write(&old_jpg, b"fake").unwrap();
        assert_eq!(find_icon_path(steam, "200"), Some(old_jpg));

        // 3. Dự phòng: .ico trong steam\games.
        let ico = games_dir.join("300.ico");
        fs::write(&ico, b"fake").unwrap();
        assert_eq!(find_icon_path(steam, "300"), Some(ico));

        // 4. Không có hình thì None.
        assert_eq!(find_icon_path(steam, "404"), None);
    }

    #[test]
    fn loads_real_image_file_as_square_pic() {
        let tmp = TempDir::new("decode");
        let cache = tmp.0.join("appcache").join("librarycache").join("777");
        fs::create_dir_all(&cache).unwrap();
        // Tạo ảnh BMP 2×2 hợp lệ để kiểm tra giải mã qua WIC về cỡ vuông 56×56.
        let mut bmp = Vec::new();
        let pixel_bytes = 2 * 2 * 4;
        let file_size = (14 + 40 + pixel_bytes) as u32;
        bmp.extend_from_slice(b"BM");
        bmp.extend_from_slice(&file_size.to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes());
        bmp.extend_from_slice(&54u32.to_le_bytes());
        bmp.extend_from_slice(&40u32.to_le_bytes());
        bmp.extend_from_slice(&2i32.to_le_bytes());
        bmp.extend_from_slice(&2i32.to_le_bytes());
        bmp.extend_from_slice(&1u16.to_le_bytes());
        bmp.extend_from_slice(&32u16.to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes());
        bmp.extend_from_slice(&(pixel_bytes as u32).to_le_bytes());
        bmp.extend_from_slice(&[0u8; 16]);
        for _ in 0..4 {
            bmp.extend_from_slice(&[255, 128, 64, 255]);
        }
        let img = cache.join("a1b2c3d4e5f60718293a4b5c6d7e8f9012345678.jpg");
        fs::write(&img, &bmp).unwrap();

        let pic = load_icon(&tmp.0, "777", 56).expect("phải giải mã được ảnh");
        assert_eq!((pic.0.w, pic.0.h), (56, 56));
        assert_eq!(pic.0.px.len(), 56 * 56 * 4);
        assert!(pic.0.px.as_chunks::<4>().0.iter().any(|c| c[3] != 0));
    }

    #[test]
    fn steam_id_helper_validates_digits() {
        assert_eq!(app_id("steam:730"), Some("730"));
        assert_eq!(app_id("steam:"), None);
        assert_eq!(app_id("steam:abc"), None);
        assert_eq!(app_id("steam:730/../../x"), None);
        assert_eq!(app_id("other:730"), None);
    }

    #[test]
    fn probes_machine_steam_count_only() {
        // Riêng tư: chỉ in số lượng game và số game có hình, tuyệt đối không in tên game hay đường dẫn.
        match steam_path() {
            Some(root) => {
                let games = scan_games(&root);
                let with_icon = games.iter().filter(|g| find_icon_path(&root, &g.appid).is_some()).count();
                let decoded = games
                    .iter()
                    .find_map(|g| load_icon(&root, &g.appid, 56))
                    .is_some();
                println!("steam_tren_may: co=true, so_game={}, co_hinh={}, giai_ma_mau={}", games.len(), with_icon, decoded);
            }
            None => {
                println!("steam_tren_may: co=false, so_game=0");
            }
        }
    }
}
