//! Tách và làm sạch tên file tải về, chống thoát thư mục, đổi tên không ghi đè và gắn Mark of the Web.

use pilune_core::t;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, PathBuf};

use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS, HANDLE, WIN32_ERROR};
use windows::Win32::Storage::FileSystem::{
    FILE_RENAME_INFO, FileRenameInfoEx, SetFileInformationByHandle,
};

const DEFAULT_NAME: &str = "download";
/// Giới hạn theo đơn vị UTF-16 để còn chỗ cho hậu tố đánh số ` (9999)` và đuôi `.pilune-part.json` (< 255 của NTFS).
const MAX_NAME_UTF16: usize = 180;

const RESERVED_DEVICES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM0", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7",
    "COM8", "COM9", "LPT0", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

fn take_utf16(s: &str, max_units: usize) -> String {
    let mut out = String::new();
    let mut units = 0usize;
    for c in s.chars() {
        let need = c.len_utf16();
        if units + need > max_units {
            break;
        }
        out.push(c);
        units += need;
    }
    out
}

fn is_reserved_device(stem: &str) -> bool {
    let trimmed = stem.trim_end();
    if RESERVED_DEVICES.iter().any(|r| trimmed.eq_ignore_ascii_case(r)) {
        return true;
    }
    let mut chars = trimmed.chars();
    let prefix: String = chars.by_ref().take(3).collect();
    if (prefix.eq_ignore_ascii_case("COM") || prefix.eq_ignore_ascii_case("LPT"))
        && let Some(d) = chars.next()
        && chars.next().is_none()
        && matches!(d, '0'..='9' | '¹' | '²' | '³')
    {
        return true;
    }
    false
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Lấy tên file từ tiêu đề `Content-Disposition` (ưu tiên `filename*` theo RFC 5987 trước `filename`).
pub fn parse_content_disposition(header: &str) -> Option<String> {
    let mut ext_name = None;
    let mut plain_name = None;
    for part in split_params(header) {
        let Some((k, v)) = part.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        if key.eq_ignore_ascii_case("filename*") {
            let unquoted = strip_quotes(val);
            // Định dạng RFC 5987: charset'language'value
            let encoded = unquoted.split_once('\'').and_then(|(_, rest)| rest.split_once('\'').map(|(_, v)| v));
            let decoded = percent_decode(encoded.unwrap_or(&unquoted));
            if !decoded.trim().is_empty() {
                ext_name = Some(decoded);
            }
        } else if key.eq_ignore_ascii_case("filename") && plain_name.is_none() {
            let unquoted = strip_quotes(val);
            if !unquoted.trim().is_empty() {
                plain_name = Some(unquoted);
            }
        }
    }
    ext_name.or(plain_name)
}

fn split_params(header: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut in_quotes = false;
    let mut escaped = false;
    for (i, ch) in header.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_quotes => escaped = true,
            '"' => in_quotes = !in_quotes,
            ';' if !in_quotes => {
                out.push(&header[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    if start <= header.len() {
        out.push(&header[start..]);
    }
    out
}

fn strip_quotes(val: &str) -> String {
    let inner = val
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(val);
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c == '\\'
            && let Some(next) = chars.next()
        {
            out.push(next);
        } else {
            out.push(c);
        }
    }
    out
}

/// Lấy tên file từ đoạn cuối đường dẫn URL (có giải mã phần trăm UTF-8).
pub fn from_url(url: &str) -> Option<String> {
    let no_frag = url.split('#').next().unwrap_or(url);
    let no_query = no_frag.split('?').next().unwrap_or(no_frag);
    let rest = no_query.split_once("://").map_or(no_query, |(_, r)| r);
    let path = rest.find('/').map(|i| &rest[i..])?;
    let last = path.rsplit('/').find(|seg| !seg.is_empty())?;
    let decoded = percent_decode(last);
    (!decoded.trim().is_empty()).then_some(decoded)
}

/// Loại bỏ ký tự cấm của Windows, đường dẫn đi ngược, dấu chấm cuối và tên thiết bị (`CON`, `NUL`, `COM¹`...).
pub fn sanitize(raw: &str) -> String {
    sanitize_with_budget(raw, MAX_NAME_UTF16)
}

fn sanitize_with_budget(raw: &str, max_utf16: usize) -> String {
    // Chỉ giữ phần cuối sau dấu phân cách đường dẫn để chặn tuyệt đối `../` và đường dẫn tuyệt đối.
    let tail = raw
        .split(['/', '\\'])
        .rfind(|s| !s.trim().is_empty())
        .unwrap_or("");
    let mut cleaned: String = tail
        .chars()
        .filter(|&c| {
            !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
                && !c.is_control()
        })
        .collect();
    cleaned = cleaned.trim().trim_end_matches(['.', ' ']).trim().to_string();
    if cleaned.is_empty() || cleaned.chars().all(|c| c == '.') {
        return DEFAULT_NAME.into();
    }
    if utf16_len(&cleaned) > max_utf16 {
        let (base, ext) = split_ext(&cleaned);
        let ext_units = utf16_len(ext);
        if ext_units + 8 <= max_utf16 {
            let keep = max_utf16 - ext_units;
            let short_base = take_utf16(base, keep);
            cleaned = format!("{}{ext}", short_base.trim_end_matches(['.', ' ']));
        } else {
            cleaned = take_utf16(&cleaned, max_utf16);
        }
        cleaned = cleaned.trim_end_matches(['.', ' ']).to_string();
    }
    if cleaned.is_empty() || cleaned.chars().all(|c| c == '.') {
        return DEFAULT_NAME.into();
    }
    // Kiểm tra lại tên thiết bị sau khi rút gọn để tên rút gọn không tình cờ thành CON/NUL/COM¹...
    let stem = cleaned.split('.').next().unwrap_or("");
    if is_reserved_device(stem) {
        if utf16_len(&cleaned) + 1 > max_utf16 {
            let (base, ext) = split_ext(&cleaned);
            let ext_units = utf16_len(ext);
            if ext_units + 2 <= max_utf16 {
                let short_base = take_utf16(base, max_utf16 - ext_units - 1);
                cleaned = format!("_{}{ext}", short_base.trim_end_matches(['.', ' ']));
            } else {
                cleaned = format!("_{}", take_utf16(&cleaned, max_utf16.saturating_sub(1)));
            }
        } else {
            cleaned.insert(0, '_');
        }
    }
    if cleaned.is_empty() { DEFAULT_NAME.into() } else { cleaned }
}

/// Tạo tên đã đánh số ` ({n})` và gắn hậu tố phụ (như `.pilune-part`) trong giới hạn UTF-16 để hậu tố không bị cắt mất.
pub(crate) fn numbered_name(safe_name: &str, n: u32, extra_suffix: &str) -> String {
    let safe = sanitize(safe_name);
    let (stem, ext) = split_ext(&safe);
    let num = if n == 0 { String::new() } else { format!(" ({n})") };
    let max_total = MAX_NAME_UTF16 + utf16_len(extra_suffix);
    let reserve = utf16_len(&num) + utf16_len(ext) + utf16_len(extra_suffix);
    let stem_budget = max_total.saturating_sub(reserve).max(1);
    let mut short_stem = take_utf16(stem, stem_budget)
        .trim_end_matches(['.', ' '])
        .to_string();
    if short_stem.is_empty() {
        short_stem = DEFAULT_NAME.into();
    }
    let first_part = short_stem.split('.').next().unwrap_or("");
    if is_reserved_device(first_part) {
        short_stem = format!("_{}", take_utf16(&short_stem, stem_budget.saturating_sub(1).max(1)));
    }
    format!("{short_stem}{num}{ext}{extra_suffix}")
}

/// Tách `(tên gốc, phần mở rộng kèm dấu chấm)` với đuôi ngắn hợp lệ.
pub(crate) fn split_ext(name: &str) -> (&str, &str) {
    if let Some(dot) = name.rfind('.')
        && dot > 0
        && name.len() - dot <= 16
    {
        return (&name[..dot], &name[dot..]);
    }
    (name, "")
}

/// Chọn tên file an toàn từ `Content-Disposition` rồi đến URL, mặc định `"download"`.
pub fn choose(content_disposition: Option<&str>, final_url: &str) -> String {
    let raw = content_disposition
        .and_then(parse_content_disposition)
        .or_else(|| from_url(final_url))
        .unwrap_or_default();
    sanitize(&raw)
}

/// Ghép tên đã làm sạch vào `dir` và bảo đảm đích luôn nằm trực tiếp bên trong `dir`.
pub fn safe_child_path(dir: &Path, safe_name: &str) -> io::Result<PathBuf> {
    safe_child_path_with_budget(dir, safe_name, MAX_NAME_UTF16)
}

pub(crate) fn safe_child_path_with_budget(dir: &Path, safe_name: &str, max_utf16: usize) -> io::Result<PathBuf> {
    let name = sanitize_with_budget(safe_name, max_utf16);
    let mut comps = Path::new(&name).components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => {}
        _ => return Err(io::Error::new(io::ErrorKind::InvalidInput, t!("tên file không hợp lệ", "Invalid filename"))),
    }
    let path = dir.join(&name);
    if path.parent() != Some(dir) {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, t!("đường dẫn vượt ra ngoài thư mục đích", "Path outside target folder")));
    }
    Ok(path)
}

/// Đổi tên trực tiếp qua handle đang giữ bằng `FileRenameInfoEx` (cờ 0, không ghi đè, không TOCTOU theo đường dẫn).
pub(crate) fn rename_handle_unique(file: &File, dir: &Path, safe_name: &str) -> io::Result<PathBuf> {
    for n in 0..10_000u32 {
        let candidate = numbered_name(safe_name, n, "");
        let dst = safe_child_path(dir, &candidate)?;
        let wide: Vec<u16> = dst.as_os_str().encode_wide().collect();
        let name_bytes = wide.len() * 2;
        let header_off = std::mem::offset_of!(FILE_RENAME_INFO, FileName);
        let total_bytes = (header_off + name_bytes + 2).max(std::mem::size_of::<FILE_RENAME_INFO>());
        let words = total_bytes.div_ceil(std::mem::size_of::<u64>());
        let mut buf = vec![0u64; words];
        // SAFETY: `buf` căn theo `u64` đủ cho `FILE_RENAME_INFO` kèm tên đích UTF-16 kết thúc NUL; `file` đang mở quyền `DELETE`.
        let res = unsafe {
            let info = buf.as_mut_ptr().cast::<FILE_RENAME_INFO>();
            (*info).Anonymous.Flags = 0;
            (*info).RootDirectory = HANDLE::default();
            (*info).FileNameLength = name_bytes as u32;
            let dst_name = buf.as_mut_ptr().cast::<u8>().add(header_off).cast::<u16>();
            std::ptr::copy_nonoverlapping(wide.as_ptr(), dst_name, wide.len());
            *dst_name.add(wide.len()) = 0;
            SetFileInformationByHandle(
                HANDLE(file.as_raw_handle()),
                FileRenameInfoEx,
                buf.as_ptr().cast(),
                total_bytes as u32,
            )
            .map_err(io::Error::from)
        };
        match res {
            Ok(()) => return Ok(dst),
            Err(e)
                if e.kind() == io::ErrorKind::AlreadyExists
                    || matches!(
                        e.raw_os_error().map(|c| WIN32_ERROR(c as u32)),
                        Some(ERROR_ALREADY_EXISTS | ERROR_FILE_EXISTS)
                    ) =>
            {
                continue;
            }
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, t!("không tìm được tên file trống", "No free filename")))
}

/// Gắn luồng thay thế `:Zone.Identifier` (`ZoneId=3`) đánh dấu file tải từ mạng.
pub fn write_motw(path: &Path, source_url: &str) -> io::Result<()> {
    let mut ads = OsString::from(path.as_os_str());
    ads.push(":Zone.Identifier");
    let clean_url = strip_url_userinfo(source_url);
    let mut content = String::from("[ZoneTransfer]\r\nZoneId=3\r\n");
    if !clean_url.is_empty() {
        content.push_str("HostUrl=");
        content.push_str(&clean_url);
        content.push_str("\r\n");
    }
    fs::write(PathBuf::from(ads), content.as_bytes())
}

fn strip_url_userinfo(url: &str) -> String {
    let cleaned: String = url.chars().filter(|&c| c != '\r' && c != '\n' && c != '\0').collect();
    let Some((scheme, rest)) = cleaned.split_once("://") else {
        return String::new();
    };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return String::new();
    }
    let slash = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..slash];
    let tail = &rest[slash..];
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    format!("{scheme}://{host}{tail}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::windows::fs::OpenOptionsExt;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use windows::Win32::Storage::FileSystem::DELETE;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new() -> Self {
            static ID: AtomicUsize = AtomicUsize::new(0);
            let p = std::env::temp_dir().join(format!(
                "pilune-dl-name-{}-{}",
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
    fn parses_content_disposition_with_rfc5987_priority() {
        assert_eq!(
            parse_content_disposition(
                r#"attachment; filename="fallback.txt"; filename*=UTF-8''b%C3%A1o%20c%C3%A1o.pdf"#
            )
            .as_deref(),
            Some("báo cáo.pdf")
        );
        assert_eq!(
            parse_content_disposition(r#"attachment; filename="hello.zip""#).as_deref(),
            Some("hello.zip")
        );
        assert_eq!(
            parse_content_disposition("inline; filename=plain.tar.gz").as_deref(),
            Some("plain.tar.gz")
        );
    }

    #[test]
    fn extracts_name_from_url_and_decodes_utf8() {
        assert_eq!(
            from_url("https://example.com/files/t%C3%A0i%20li%E1%BB%87u.pdf?dl=1#top").as_deref(),
            Some("tài liệu.pdf")
        );
        assert_eq!(from_url("https://example.com/"), None);
    }

    #[test]
    fn sanitizes_malicious_filenames_and_reserved_device_names() {
        let dir = TempDir::new();
        for evil in [
            "../../evil.exe",
            r"..\..\..\Windows\System32\cmd.exe",
            r"C:\Windows\win.ini",
            "/etc/passwd",
            "CON",
            "con.txt",
            "NUL",
            "nul.tar.gz",
            "PRN",
            "AUX",
            "COM1",
            "LPT9.log",
            "report.pdf...",
            "trailing   .  ",
            "bad<>:\"/\\|?*\0name.zip",
            "...",
            "   ",
            "",
        ] {
            let safe = sanitize(evil);
            assert!(!safe.is_empty(), "evil={evil:?}");
            assert!(
                !safe.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|', '\0']),
                "evil={evil:?} -> {safe:?}"
            );
            assert!(!safe.ends_with('.') && !safe.ends_with(' '), "evil={evil:?} -> {safe:?}");
            assert_ne!(safe, "..", "evil={evil:?}");
            assert_ne!(safe, ".", "evil={evil:?}");
            let stem = safe.split('.').next().unwrap_or("");
            assert!(
                !matches!(
                    stem.to_ascii_uppercase().as_str(),
                    "CON"
                        | "PRN"
                        | "AUX"
                        | "NUL"
                        | "COM1"
                        | "COM2"
                        | "COM3"
                        | "COM4"
                        | "COM5"
                        | "COM6"
                        | "COM7"
                        | "COM8"
                        | "COM9"
                        | "LPT1"
                        | "LPT2"
                        | "LPT3"
                        | "LPT4"
                        | "LPT5"
                        | "LPT6"
                        | "LPT7"
                        | "LPT8"
                        | "LPT9"
                ),
                "tên thiết bị cấm lọt qua: {evil:?} -> {safe:?}"
            );
            let child = safe_child_path(&dir.0, &safe).unwrap();
            assert_eq!(child.parent(), Some(dir.0.as_path()), "thoát thư mục: {evil:?} -> {child:?}");
        }
        assert_eq!(
            choose(Some(r#"attachment; filename*=UTF-8''..%2F..%2Fhack.bat"#), "https://x.test/a"),
            "hack.bat"
        );
    }

    fn rename_unique(tmp: &Path, dir: &Path, name: &str) -> io::Result<PathBuf> {
        rename_handle_unique(&fs::OpenOptions::new().access_mode(DELETE.0).open(tmp)?, dir, name)
    }

    #[test]
    fn renames_uniquely_and_writes_mark_of_the_web() {
        let dir = TempDir::new();
        fs::write(dir.0.join("bao-cao.pdf"), b"existing").unwrap();
        let tmp = dir.0.join("bao-cao.pdf.pilune-part");
        fs::write(&tmp, b"new-body").unwrap();

        let dest = rename_unique(&tmp, &dir.0, "bao-cao.pdf").unwrap();
        assert_eq!(dest.file_name().unwrap().to_str().unwrap(), "bao-cao (1).pdf");
        assert_eq!(fs::read(dir.0.join("bao-cao.pdf")).unwrap(), b"existing");
        assert_eq!(fs::read(&dest).unwrap(), b"new-body");

        write_motw(&dest, "https://example.com/bao-cao.pdf").unwrap();
        let ads = format!("{}:Zone.Identifier", dest.display());
        let zone = fs::read_to_string(ads).unwrap();
        assert!(zone.contains("[ZoneTransfer]"), "{zone}");
        assert!(zone.contains("ZoneId=3"), "{zone}");
        assert!(zone.contains("HostUrl=https://example.com/bao-cao.pdf"), "{zone}");
    }

    #[test]
    fn long_name_collision_keeps_numbering_and_blocks_superscript_devices() {
        let dir = TempDir::new();
        let long_raw = format!("{}.txt", "a".repeat(180));
        let first_name = sanitize(&long_raw);
        fs::write(dir.0.join(&first_name), b"existing").unwrap();
        let tmp = dir.0.join("tmp.pilune-part");
        fs::write(&tmp, b"second").unwrap();
        let dest = rename_unique(&tmp, &dir.0, &long_raw).expect("tên dài trùng tên vẫn phải đổi tên đánh số được");
        assert_ne!(dest.file_name().unwrap(), first_name.as_str());
        assert_eq!(fs::read(dir.0.join(&first_name)).unwrap(), b"existing");
        assert_eq!(fs::read(&dest).unwrap(), b"second");

        // Tên thiết bị có chữ số mũ COM¹ / LPT² phải bị chặn.
        assert!(sanitize("COM¹.txt").starts_with('_'));
        assert!(sanitize("LPT².txt").starts_with('_'));
        assert!(sanitize("com³").starts_with('_'));

        // Chuỗi emoji dài phải giới hạn theo đơn vị UTF-16 để không vượt giới hạn 255 của NTFS.
        let emoji_safe = sanitize(&format!("{}.png", "🚀".repeat(180)));
        assert!(emoji_safe.encode_utf16().count() <= 200, "UTF-16 quá dài: {}", emoji_safe.encode_utf16().count());
    }
}
