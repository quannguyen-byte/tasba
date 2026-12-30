//! Luồng tải HTTP/HTTPS qua WinHTTP: bật HTTP/2 khi có, tối đa 10 chuyển hướng, không hạ cấp https xuống http.

use pilune_core::{t, tf};
use std::ffi::c_void;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
use windows::Win32::Networking::WinHttp::{
    ERROR_WINHTTP_TIMEOUT, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ADDREQ_FLAG_ADD,
    WINHTTP_ADDREQ_FLAG_REPLACE, WINHTTP_AUTOLOGON_SECURITY_LEVEL_HIGH,
    WINHTTP_DISABLE_AUTHENTICATION, WINHTTP_DISABLE_COOKIES, WINHTTP_FLAG_SECURE,
    WINHTTP_OPEN_REQUEST_FLAGS, WINHTTP_OPTION_AUTOLOGON_POLICY, WINHTTP_OPTION_DISABLE_FEATURE,
    WINHTTP_OPTION_ENABLE_HTTP_PROTOCOL, WINHTTP_OPTION_RECEIVE_RESPONSE_TIMEOUT,
    WINHTTP_OPTION_RECEIVE_TIMEOUT, WINHTTP_OPTION_REDIRECT_POLICY,
    WINHTTP_OPTION_REDIRECT_POLICY_NEVER, WINHTTP_PROTOCOL_FLAG_HTTP2, WINHTTP_QUERY_CONTENT_LENGTH,
    WINHTTP_QUERY_CONTENT_RANGE, WINHTTP_QUERY_CUSTOM, WINHTTP_QUERY_ETAG, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_LAST_MODIFIED, WINHTTP_QUERY_LOCATION, WINHTTP_QUERY_STATUS_CODE,
    WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
};
use windows::core::PCWSTR;

use crate::http::{ParsedUrl, parse_url};

const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64)";
pub const MAX_REDIRECTS: usize = 10;
const CONNECT_TIMEOUT_MS: i32 = 15_000;
const READ_SLICE_MS: u32 = 1_500;
const STALL_LIMIT: Duration = Duration::from_secs(20);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContentRange {
    pub start: u64,
    pub end: u64,
    pub total: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Probe {
    pub final_url: String,
    pub status: u16,
    pub total: Option<u64>,
    pub resumable: bool,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub content_disposition: Option<String>,
}

struct HInternet(*mut c_void);

// SAFETY: Handle WinHTTP chỉ dùng tuần tự trong một chủ sở hữu tại một thời điểm và đóng một lần tại Drop.
unsafe impl Send for HInternet {}

impl Drop for HInternet {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Handle hợp lệ do WinHTTP cấp và chỉ đóng một lần khi thả.
            let _ = unsafe { WinHttpCloseHandle(self.0) };
        }
    }
}

pub struct StreamResp {
    pub final_url: String,
    pub status: u16,
    pub content_length: Option<u64>,
    pub content_range: Option<ContentRange>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub content_disposition: Option<String>,
    // Thứ tự thả: đóng request trước connect, connect trước session.
    req: HInternet,
    _connect: HInternet,
    _session: HInternet,
}

impl StreamResp {
    pub fn read_chunk(&mut self, buf: &mut [u8], cancel: &AtomicBool) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let started = Instant::now();
        loop {
            if cancel.load(Ordering::Acquire) {
                return Err(io::Error::new(io::ErrorKind::Interrupted, t!("đã dừng", "Stopped")));
            }
            let mut avail = 0u32;
            // SAFETY: `self.req.0` đã nhận phản hồi hợp lệ; `avail` là con trỏ ghi hợp lệ.
            match unsafe { WinHttpQueryDataAvailable(self.req.0, &mut avail) } {
                Ok(()) => {}
                Err(e) if is_timeout(&e) => {
                    if cancel.load(Ordering::Acquire) {
                        return Err(io::Error::new(io::ErrorKind::Interrupted, t!("đã dừng", "Stopped")));
                    }
                    if started.elapsed() >= STALL_LIMIT {
                        return Err(io::Error::new(io::ErrorKind::TimedOut, t!("hết hạn nhận dữ liệu", "Read timed out")));
                    }
                    continue;
                }
                Err(e) => return Err(io::Error::other(e.to_string())),
            }
            if avail == 0 {
                return Ok(0);
            }
            let want = (avail as usize).min(buf.len()) as u32;
            let mut got = 0u32;
            // SAFETY: `buf` đủ ít nhất `want` byte và `got` là vùng ghi hợp lệ.
            match unsafe { WinHttpReadData(self.req.0, buf.as_mut_ptr().cast(), want, &mut got) } {
                Ok(()) => return Ok(got as usize),
                Err(e) if is_timeout(&e) => {
                    if cancel.load(Ordering::Acquire) {
                        return Err(io::Error::new(io::ErrorKind::Interrupted, t!("đã dừng", "Stopped")));
                    }
                    if started.elapsed() >= STALL_LIMIT {
                        return Err(io::Error::new(io::ErrorKind::TimedOut, t!("hết hạn nhận dữ liệu", "Read timed out")));
                    }
                }
                Err(e) => return Err(io::Error::other(e.to_string())),
            }
        }
    }
}

pub fn parse_content_range(s: &str) -> Option<ContentRange> {
    let rest = s.trim();
    let unit = rest.get(..6)?;
    if !unit.eq_ignore_ascii_case("bytes ") {
        return None;
    }
    let spec = rest[6..].trim();
    let (range_part, total_part) = spec.split_once('/')?;
    if range_part.trim() == "*" {
        return None;
    }
    let (start_s, end_s) = range_part.split_once('-')?;
    let start: u64 = start_s.trim().parse().ok()?;
    let end: u64 = end_s.trim().parse().ok()?;
    if start > end {
        return None;
    }
    let total_part = total_part.trim();
    let total = if total_part == "*" { None } else { Some(total_part.parse::<u64>().ok()?) };
    if let Some(t) = total
        && end >= t
    {
        return None;
    }
    Some(ContentRange { start, end, total })
}

fn parse_unsatisfied_total(s: &str) -> Option<u64> {
    let rest = s.trim();
    if !rest.get(..6).is_some_and(|u| u.eq_ignore_ascii_case("bytes ")) {
        return None;
    }
    let (range_part, total_part) = rest[6..].trim().split_once('/')?;
    if range_part.trim() != "*" {
        return None;
    }
    total_part.trim().parse().ok()
}

pub(crate) fn resolve_redirect_checked(cur: &ParsedUrl, loc: &str) -> io::Result<ParsedUrl> {
    let loc = loc.trim();
    let scheme = if cur.secure { "https" } else { "http" };
    let starts = |p: &str| loc.get(..p.len()).is_some_and(|s| s.eq_ignore_ascii_case(p));
    let full = if loc.contains("://") {
        loc.to_string()
    } else if let Some(rest) = loc.strip_prefix("//") {
        format!("{scheme}://{rest}")
    } else if loc.starts_with('/') {
        format!("{scheme}://{}{loc}", cur.host_display())
    } else if starts("http:") || starts("https:") {
        loc.to_string()
    } else {
        let base = cur.target.split('?').next().unwrap_or("/");
        let dir = base.rsplit_once('/').map_or("", |(d, _)| d);
        format!("{scheme}://{}{dir}/{loc}", cur.host_display())
    };
    let next = parse_url(&full)?;
    if cur.secure && !next.secure {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            t!("không cho phép chuyển hướng từ https xuống http", "HTTPS to HTTP redirect blocked"),
        ));
    }
    Ok(next)
}

fn format_url(u: &ParsedUrl) -> String {
    let scheme = if u.secure { "https" } else { "http" };
    format!("{scheme}://{}{}", u.host_display(), u.target)
}

pub fn probe(url: &str, cancel: &AtomicBool) -> io::Result<Probe> {
    Ok(probe_stream(url, cancel)?.0)
}

/// Hỏi trước bằng `Range: bytes=0-0`. Nếu máy chủ trả `200 OK` (không hỗ trợ Range),
/// giữ lại chính luồng `StreamResp` đang mở để tải luôn một kết nối mà không phải gửi lại yêu cầu.
pub fn probe_stream(url: &str, cancel: &AtomicBool) -> io::Result<(Probe, Option<StreamResp>)> {
    let resp = open_stream(url, Some((0, 0)), cancel)?;
    let status = resp.status;
    if status == 206 {
        let total = resp.content_range.and_then(|r| r.total);
        let resumable = total.is_some();
        return Ok((
            Probe {
                final_url: resp.final_url,
                status,
                total,
                resumable,
                etag: resp.etag,
                last_modified: resp.last_modified,
                content_disposition: resp.content_disposition,
            },
            None,
        ));
    }
    if status == 200 {
        let info = Probe {
            final_url: resp.final_url.clone(),
            status,
            total: resp.content_length,
            resumable: false,
            etag: resp.etag.clone(),
            last_modified: resp.last_modified.clone(),
            content_disposition: resp.content_disposition.clone(),
        };
        return Ok((info, Some(resp)));
    }
    if status == 416 {
        // File 0 byte thường trả 416 kèm `Content-Range: bytes */0`.
        if let Some(raw_cr) = query_text(resp.req.0, WINHTTP_QUERY_CONTENT_RANGE, None)
            && parse_unsatisfied_total(&raw_cr) == Some(0)
        {
            return Ok((
                Probe {
                    final_url: resp.final_url,
                    status: 200,
                    total: Some(0),
                    resumable: false,
                    etag: resp.etag,
                    last_modified: resp.last_modified,
                    content_disposition: resp.content_disposition,
                },
                None,
            ));
        }
    }
    Err(io::Error::other(tf!("máy chủ trả mã HTTP {status}", "HTTP {status}")))
}

pub fn open_stream(url: &str, range: Option<(u64, u64)>, cancel: &AtomicBool) -> io::Result<StreamResp> {
    let mut cur = parse_url(url)?;
    let ua = wide(USER_AGENT);
    // SAFETY: Chuỗi UTF-16 kết thúc NUL hợp lệ suốt lời gọi đồng bộ.
    let session = HInternet(unsafe {
        WinHttpOpen(
            PCWSTR(ua.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        )
    });
    if session.0.is_null() {
        return Err(io::Error::last_os_error());
    }
    // Bật HTTP/2 khi hệ thống và máy chủ hỗ trợ (máy chủ HTTP/1.1 vẫn đàm phán bình thường).
    let _ = set_u32(session.0, WINHTTP_OPTION_ENABLE_HTTP_PROTOCOL, WINHTTP_PROTOCOL_FLAG_HTTP2);

    for hop in 0..=MAX_REDIRECTS {
        if cancel.load(Ordering::Acquire) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, t!("đã dừng", "Stopped")));
        }
        let host = wide(&cur.host);
        // SAFETY: `session.0` hợp lệ và `host` kết thúc NUL.
        let connect = HInternet(unsafe { WinHttpConnect(session.0, PCWSTR(host.as_ptr()), cur.port, 0) });
        if connect.0.is_null() {
            return Err(io::Error::last_os_error());
        }
        let verb = wide("GET");
        let target = wide(&cur.target);
        let flags = if cur.secure { WINHTTP_FLAG_SECURE } else { WINHTTP_OPEN_REQUEST_FLAGS(0) };
        // SAFETY: `connect.0` hợp lệ, `verb` và `target` kết thúc NUL.
        let req = HInternet(unsafe {
            WinHttpOpenRequest(
                connect.0,
                PCWSTR(verb.as_ptr()),
                PCWSTR(target.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                flags,
            )
        });
        if req.0.is_null() {
            return Err(io::Error::last_os_error());
        }

        // Không cookie, không tự đăng nhập, tự kiểm soát chuyển hướng, không giải nén để khớp byte Range.
        set_u32(req.0, WINHTTP_OPTION_DISABLE_FEATURE, WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION)?;
        set_u32(req.0, WINHTTP_OPTION_AUTOLOGON_POLICY, WINHTTP_AUTOLOGON_SECURITY_LEVEL_HIGH)?;
        set_u32(req.0, WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_NEVER)?;
        // SAFETY: `req.0` là handle WinHTTP hợp lệ; đặt hạn giờ kết nối và đọc từng lát ngắn để dừng nhanh.
        unsafe {
            WinHttpSetTimeouts(req.0, CONNECT_TIMEOUT_MS, CONNECT_TIMEOUT_MS, CONNECT_TIMEOUT_MS, READ_SLICE_MS as i32)
        }
        .map_err(|e| io::Error::other(e.to_string()))?;
        let _ = set_u32(req.0, WINHTTP_OPTION_RECEIVE_RESPONSE_TIMEOUT, CONNECT_TIMEOUT_MS as u32);
        let _ = set_u32(req.0, WINHTTP_OPTION_RECEIVE_TIMEOUT, READ_SLICE_MS);

        if let Some((start, end)) = range {
            let line: Vec<u16> = format!("Range: bytes={start}-{end}\r\n").encode_utf16().collect();
            // SAFETY: `req.0` hợp lệ và `line` là lát cắt UTF-16 có độ dài đúng.
            unsafe {
                WinHttpAddRequestHeaders(req.0, &line, WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE)
            }
            .map_err(|e| io::Error::other(e.to_string()))?;
        }
        let no_enc: Vec<u16> = "Accept-Encoding: identity\r\n".encode_utf16().collect();
        // SAFETY: `req.0` hợp lệ và `no_enc` là lát cắt UTF-16 hợp lệ.
        let _ = unsafe {
            WinHttpAddRequestHeaders(req.0, &no_enc, WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE)
        };

        // SAFETY: `req.0` hợp lệ và không gửi phần thân.
        unsafe { WinHttpSendRequest(req.0, None, None, 0, 0, 0) }
            .map_err(|e| io::Error::other(e.to_string()))?;
        // SAFETY: `req.0` vừa gửi yêu cầu thành công.
        unsafe { WinHttpReceiveResponse(req.0, std::ptr::null_mut()) }
            .map_err(|e| io::Error::other(e.to_string()))?;

        let status = query_status(req.0)?;
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if hop == MAX_REDIRECTS {
                return Err(io::Error::other(t!("quá 10 lần chuyển hướng", "Over 10 redirects")));
            }
            let loc = query_text(req.0, WINHTTP_QUERY_LOCATION, None)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, t!("chuyển hướng thiếu Location", "Redirect missing Location")))?;
            cur = resolve_redirect_checked(&cur, &loc)?;
            continue;
        }

        let content_length = query_text(req.0, WINHTTP_QUERY_CONTENT_LENGTH, None)
            .and_then(|s| s.trim().parse::<u64>().ok());
        let content_range =
            query_text(req.0, WINHTTP_QUERY_CONTENT_RANGE, None).and_then(|s| parse_content_range(&s));
        let etag = query_text(req.0, WINHTTP_QUERY_ETAG, None);
        let last_modified = query_text(req.0, WINHTTP_QUERY_LAST_MODIFIED, None);
        let content_disposition = query_text(req.0, WINHTTP_QUERY_CUSTOM, Some("Content-Disposition"));

        return Ok(StreamResp {
            final_url: format_url(&cur),
            status,
            content_length,
            content_range,
            etag,
            last_modified,
            content_disposition,
            req,
            _connect: connect,
            _session: session,
        });
    }
    Err(io::Error::other(t!("quá 10 lần chuyển hướng", "Over 10 redirects")))
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn is_timeout(err: &windows::core::Error) -> bool {
    (err.code().0 as u32 & 0xFFFF) == ERROR_WINHTTP_TIMEOUT
}

fn set_u32(handle: *mut c_void, option: u32, value: u32) -> io::Result<()> {
    let bytes = value.to_ne_bytes();
    // SAFETY: `handle` là HINTERNET hợp lệ và `bytes` có đúng 4 byte của `u32`.
    unsafe { WinHttpSetOption(Some(handle), option, Some(&bytes)) }
        .map_err(|e| io::Error::other(e.to_string()))
}

fn query_status(req: *mut c_void) -> io::Result<u16> {
    let mut status = 0u32;
    let mut len = size_of::<u32>() as u32;
    let mut idx = 0u32;
    // SAFETY: `status` đủ 4 byte khớp `WINHTTP_QUERY_FLAG_NUMBER`, `len` và `idx` hợp lệ.
    unsafe {
        WinHttpQueryHeaders(
            req,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&raw mut status).cast()),
            &mut len,
            &mut idx,
        )
    }
    .map_err(|e| io::Error::other(e.to_string()))?;
    Ok(status as u16)
}

fn query_text(req: *mut c_void, which: u32, custom_name: Option<&str>) -> Option<String> {
    let custom_w = custom_name.map(wide);
    let name_ptr = custom_w.as_ref().map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr()));
    let mut bytes = 0u32;
    let mut idx = 0u32;
    // SAFETY: Truy vấn độ dài chuỗi tiêu đề UTF-16 từ handle yêu cầu đã nhận phản hồi.
    let err = unsafe { WinHttpQueryHeaders(req, which, name_ptr, None, &mut bytes, &mut idx) };
    if let Err(e) = err
        && e.code() != ERROR_INSUFFICIENT_BUFFER.to_hresult()
    {
        return None;
    }
    if bytes == 0 || bytes > 16_384 {
        return None;
    }
    let mut buf = vec![0u16; (bytes as usize).div_ceil(2)];
    let mut idx = 0u32;
    // SAFETY: `buf` đủ ít nhất `bytes` byte cho chuỗi UTF-16 của tiêu đề.
    unsafe {
        WinHttpQueryHeaders(req, which, name_ptr, Some(buf.as_mut_ptr().cast()), &mut bytes, &mut idx)
    }
    .ok()?;
    let n = (bytes as usize / 2).min(buf.len());
    let s = String::from_utf16_lossy(&buf[..n]);
    let trimmed = s.trim_end_matches('\0').trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::parse_url;

    #[test]
    fn parses_content_range_headers() {
        assert_eq!(
            parse_content_range("bytes 0-0/12345"),
            Some(ContentRange { start: 0, end: 0, total: Some(12345) })
        );
        assert_eq!(
            parse_content_range("bytes 100-199/*"),
            Some(ContentRange { start: 100, end: 199, total: None })
        );
        assert_eq!(parse_content_range("bytes */12345"), None);
        assert_eq!(parse_content_range("items 0-1/2"), None);
    }

    #[test]
    fn blocks_https_to_http_downgrade_and_non_http_schemes() {
        let secure = parse_url("https://cdn.example.com/a/file.bin").unwrap();
        assert!(resolve_redirect_checked(&secure, "http://cdn.example.com/a/file.bin").is_err());
        assert!(resolve_redirect_checked(&secure, "file:///C:/Windows/win.ini").is_err());
        assert!(resolve_redirect_checked(&secure, "ftp://cdn.example.com/file.bin").is_err());

        let ok = resolve_redirect_checked(&secure, "/b/file.bin").unwrap();
        assert!(ok.secure && ok.host == "cdn.example.com" && ok.target == "/b/file.bin");

        let plain = parse_url("http://127.0.0.1:8080/start").unwrap();
        let upgraded = resolve_redirect_checked(&plain, "https://example.com/end").unwrap();
        assert!(upgraded.secure && upgraded.host == "example.com");
    }
}
