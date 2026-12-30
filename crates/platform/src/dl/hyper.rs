//! Cầu nối JSON-RPC tới hyperdownload cục bộ (`127.0.0.1`, đọc cổng và khoá từ `%LOCALAPPDATA%\HyperDownload\rpc.json`).
//! Không bao giờ nối ra ngoài `127.0.0.1` và không bao giờ ghi khoá ra nhật ký hay chuỗi lỗi.

use pilune_core::t;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, KF_FLAG_DEFAULT, SHGetKnownFolderPath};

use super::name;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const IO_TIMEOUT: Duration = Duration::from_secs(4);
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
static NEXT_RPC_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HyperStatus {
    Active,
    Seeding,
    Paused,
    Complete,
    Error(String),
    Removed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HyperDownload {
    pub gid: String,
    pub name: String,
    pub status: HyperStatus,
    pub done: u64,
    pub total: Option<u64>,
    pub speed: u64,
    pub eta_secs: Option<u64>,
    pub path: Option<String>,
    pub dir: String,
    pub is_torrent: bool,
}

/// Khoá bí mật không bao giờ in ra qua `Debug`.
#[derive(Clone, PartialEq, Eq)]
struct Secret(String);

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

#[derive(Deserialize)]
struct RpcFile {
    port: u16,
    #[serde(default)]
    token: String,
    #[serde(default)]
    secret: String,
}

#[derive(Clone, Debug)]
pub struct Client {
    port: u16,
    secret: Secret,
}

impl Client {
    /// Chỉ đọc file cấu hình RPC do hyperdownload tạo lúc chạy; không gọi từ test trên file thật của máy.
    pub fn discover() -> Option<Self> {
        let path = default_rpc_path()?;
        Self::from_rpc_file(&path).ok()
    }

    pub fn from_rpc_file(path: &Path) -> io::Result<Self> {
        let raw = fs::read(path)?;
        let parsed: RpcFile =
            serde_json::from_slice(&raw).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, t!("rpc.json sai định dạng", "Invalid rpc.json")))?;
        let tok = if !parsed.token.trim().is_empty() {
            parsed.token.trim()
        } else {
            parsed.secret.trim()
        };
        if parsed.port == 0 || tok.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, t!("rpc.json thiếu cổng hoặc khoá", "Missing rpc.json port or key")));
        }
        Ok(Self { port: parsed.port, secret: Secret(tok.to_string()) })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn list(&self) -> io::Result<Vec<HyperDownload>> {
        let res = self.call("hd.state", Vec::new())?;
        let rows = res
            .get("downloads")
            .and_then(Value::as_array)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, t!("hd.state thiếu danh sách downloads", "hd.state missing downloads")))?;
        Ok(rows.iter().filter_map(parse_download_row).collect())
    }

    pub fn add_uri(&self, url: &str, dir: Option<&str>) -> io::Result<String> {
        let mut opts = serde_json::Map::new();
        if let Some(d) = dir.map(str::trim).filter(|d| !d.is_empty()) {
            opts.insert("dir".into(), Value::String(d.to_string()));
        }
        let res = self.call("aria2.addUri", vec![json!([url]), Value::Object(opts)])?;
        res.as_str()
            .map(str::to_string)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, t!("aria2.addUri không trả về gid", "aria2.addUri returned no gid")))
    }

    pub fn add_torrent(&self, bytes: &[u8], name_hint: Option<&str>, dir: Option<&str>) -> io::Result<String> {
        let mut opts = serde_json::Map::new();
        if let Some(d) = dir.map(str::trim).filter(|d| !d.is_empty()) {
            opts.insert("dir".into(), Value::String(d.to_string()));
        }
        if let Some(n) = name_hint.map(str::trim).filter(|n| !n.is_empty()) {
            opts.insert("out".into(), Value::String(n.to_string()));
        }
        let encoded = encode_base64(bytes);
        let res = self.call("aria2.addTorrent", vec![Value::String(encoded), json!([]), Value::Object(opts)])?;
        res.as_str()
            .map(str::to_string)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, t!("aria2.addTorrent không trả về gid", "aria2.addTorrent returned no gid")))
    }

    pub fn pause(&self, gid: &str) -> io::Result<()> {
        let _ = self.call("aria2.pause", vec![Value::String(gid.to_string())])?;
        Ok(())
    }

    pub fn unpause(&self, gid: &str) -> io::Result<()> {
        let _ = self.call("aria2.unpause", vec![Value::String(gid.to_string())])?;
        Ok(())
    }

    pub fn remove(&self, gid: &str, finished: bool) -> io::Result<()> {
        let (first, second) = if finished {
            ("aria2.removeDownloadResult", "aria2.remove")
        } else {
            ("aria2.remove", "aria2.removeDownloadResult")
        };
        if self.call(first, vec![Value::String(gid.to_string())]).is_ok() {
            return Ok(());
        }
        let _ = self.call(second, vec![Value::String(gid.to_string())])?;
        Ok(())
    }

    fn call(&self, method: &str, extra_params: Vec<Value>) -> io::Result<Value> {
        let id = NEXT_RPC_ID.fetch_add(1, Ordering::Relaxed);
        let mut params = Vec::with_capacity(extra_params.len() + 1);
        params.push(Value::String(format!("token:{}", self.secret.0)));
        params.extend(extra_params);
        let body = serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))
        .map_err(io::Error::other)?;

        // Chỉ nối tới 127.0.0.1, bỏ qua proxy hệ thống và không gửi Origin.
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, self.port));
        let mut stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)?;
        let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
        let _ = stream.set_write_timeout(Some(IO_TIMEOUT));

        let head = format!(
            "POST /jsonrpc HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            self.port,
            body.len()
        );
        stream.write_all(head.as_bytes())?;
        stream.write_all(&body)?;
        stream.flush()?;

        let raw_body = read_http_body(&mut stream)?;
        let reply: Value = serde_json::from_slice(&raw_body)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, t!("phản hồi JSON-RPC không hợp lệ", "Invalid JSON-RPC response")))?;
        if let Some(err) = reply.get("error") {
            let msg = err.get("message").and_then(Value::as_str).unwrap_or(t!("lỗi hyperdownload", "Hyperdownload error"));
            let safe_msg = msg.replace(&self.secret.0, "<redacted>");
            return Err(io::Error::other(safe_msg));
        }
        reply
            .get("result")
            .cloned()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, t!("phản hồi JSON-RPC thiếu result", "JSON-RPC result missing")))
    }
}

fn read_http_body(stream: &mut TcpStream) -> io::Result<Vec<u8>> {
    let mut raw = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = stream.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if raw.len().saturating_add(n) > MAX_RESPONSE_BYTES {
            return Err(io::Error::new(io::ErrorKind::InvalidData, t!("phản hồi hyperdownload quá lớn", "Hyperdownload reply too large")));
        }
        raw.extend_from_slice(&buf[..n]);
    }
    let sep = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, t!("phản hồi HTTP thiếu phần đầu", "HTTP headers missing")))?;
    let head_str = String::from_utf8_lossy(&raw[..sep]);
    let status_ok = head_str
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .is_some_and(|code| (200..300).contains(&code));
    if !status_ok {
        return Err(io::Error::other(t!("hyperdownload từ chối yêu cầu RPC", "Hyperdownload denied RPC request")));
    }
    let is_chunked = head_str.lines().any(|l| {
        l.split_once(':').is_some_and(|(k, v)| {
            k.trim().eq_ignore_ascii_case("transfer-encoding") && v.to_ascii_lowercase().contains("chunked")
        })
    });
    let rest = &raw[sep + 4..];
    if is_chunked { decode_chunked(rest) } else { Ok(rest.to_vec()) }
}

fn decode_chunked(mut data: &[u8]) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let crlf = data
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, t!("chunked thiếu xuống dòng", "Missing chunk newline")))?;
        let size_line = std::str::from_utf8(&data[..crlf])
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, t!("kích thước chunk sai", "Invalid chunk size")))?;
        let hex = size_line.split(';').next().unwrap_or("").trim();
        let len = usize::from_str_radix(hex, 16)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, t!("kích thước chunk không phải hex", "Non-hex chunk size")))?;
        data = &data[crlf + 2..];
        if len == 0 {
            break;
        }
        if data.len() < len + 2 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, t!("chunk bị cắt ngắn", "Truncated chunk")));
        }
        if out.len().saturating_add(len) > MAX_RESPONSE_BYTES {
            return Err(io::Error::new(io::ErrorKind::InvalidData, t!("phản hồi chunked quá lớn", "Chunked reply too large")));
        }
        out.extend_from_slice(&data[..len]);
        data = &data[len + 2..];
    }
    Ok(out)
}

fn parse_u64_field(v: &Value, key: &str) -> u64 {
    match v.get(key) {
        Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

fn parse_download_row(row: &Value) -> Option<HyperDownload> {
    let gid = row.get("gid").and_then(Value::as_str)?.to_string();
    let status_str = row.get("status").and_then(Value::as_str).unwrap_or("");
    let seeding = row.get("hdSeeding").and_then(Value::as_bool).unwrap_or(false)
        || row.get("seeder").and_then(Value::as_str) == Some("true");
    let status = match status_str {
        "active" if seeding => HyperStatus::Seeding,
        "active" | "waiting" => HyperStatus::Active,
        "paused" => HyperStatus::Paused,
        "complete" => HyperStatus::Complete,
        "removed" => HyperStatus::Removed,
        "error" => {
            let msg = row
                .get("errorMessage")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(t!("lỗi tải xuống", "Download failed"));
            HyperStatus::Error(msg.to_string())
        }
        _ => HyperStatus::Paused,
    };

    let done = parse_u64_field(row, "completedLength");
    let raw_total = parse_u64_field(row, "totalLength");
    let total = if raw_total > 0 || status == HyperStatus::Complete {
        Some(raw_total.max(done))
    } else {
        None
    };
    let speed = parse_u64_field(row, "downloadSpeed");
    let eta_secs = row
        .get("hdEta")
        .and_then(Value::as_u64)
        .or_else(|| {
            if status == HyperStatus::Active && speed > 0 {
                total.map(|t| t.saturating_sub(done) / speed)
            } else {
                None
            }
        });

    let dir = row.get("dir").and_then(Value::as_str).unwrap_or("").to_string();
    let first_file = row.get("files").and_then(Value::as_array).and_then(|a| a.first());
    let file_path = first_file
        .and_then(|f| f.get("path"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string);
    let first_uri = first_file
        .and_then(|f| f.get("uris"))
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(|u| u.get("uri"))
        .and_then(Value::as_str);

    let name = row
        .get("hdTitle")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .or_else(|| {
            row.get("bittorrent")
                .and_then(|b| b.get("info"))
                .and_then(|i| i.get("name"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string)
        })
        .or_else(|| {
            file_path
                .as_deref()
                .and_then(|p| Path::new(p).file_name())
                .map(|s| s.to_string_lossy().into_owned())
        })
        .or_else(|| first_uri.and_then(name::from_url))
        .unwrap_or_else(|| gid.clone());

    let is_torrent = row.get("hdKind").and_then(Value::as_str) == Some("torrent")
        || row.get("bittorrent").is_some()
        || row.get("infoHash").is_some();

    let path = file_path.or_else(|| (!dir.is_empty()).then(|| dir.clone()));

    Some(HyperDownload { gid, name, status, done, total, speed, eta_secs, path, dir, is_torrent })
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).copied().map_or(0, u32::from);
        let b2 = chunk.get(2).copied().map_or(0, u32::from);
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

pub fn default_rpc_path() -> Option<PathBuf> {
    // SAFETY: `SHGetKnownFolderPath` cấp chuỗi UTF-16 qua CoTaskMem, sao chép xong giải phóng ngay.
    unsafe {
        let ptr = SHGetKnownFolderPath(&FOLDERID_LocalAppData, KF_FLAG_DEFAULT, None).ok()?;
        let base = OsString::from_wide(ptr.as_wide());
        CoTaskMemFree(Some(ptr.0.cast()));
        Some(PathBuf::from(base).join("HyperDownload").join("rpc.json"))
    }
}

pub fn is_magnet(input: &str) -> bool {
    let trimmed = input.trim();
    trimmed.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("magnet:"))
}

pub fn is_torrent_target(input: &str) -> bool {
    let trimmed = input.trim().trim_matches('"');
    let no_frag = trimmed.split('#').next().unwrap_or(trimmed);
    let no_query = no_frag.split('?').next().unwrap_or(no_frag);
    let ext = ".torrent";
    no_query
        .len()
        .checked_sub(ext.len())
        .is_some_and(|start| no_query.is_char_boundary(start) && no_query[start..].eq_ignore_ascii_case(ext))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::Duration;

    use serde_json::{Value, json};

    struct TempDir(PathBuf);
    impl TempDir {
        fn new() -> Self {
            static ID: AtomicUsize = AtomicUsize::new(0);
            let p = std::env::temp_dir().join(format!(
                "pilune-hd-test-{}-{}",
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

    #[derive(Clone, Debug)]
    struct RecordedReq {
        method: String,
        params: Vec<Value>,
    }

    type RpcHandler = Arc<dyn Fn(&str, &[Value]) -> Result<Value, (i64, String)> + Send + Sync>;

    struct MockRpc {
        port: u16,
        stop: Arc<AtomicBool>,
        handle: Option<thread::JoinHandle<()>>,
        reqs: Arc<Mutex<Vec<RecordedReq>>>,
    }

    impl MockRpc {
        fn start(
            expected_token: &str,
            chunked: bool,
            responder: impl Fn(&str, &[Value]) -> Result<Value, (i64, String)> + Send + Sync + 'static,
        ) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            listener.set_nonblocking(true).unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let reqs = Arc::new(Mutex::new(Vec::new()));
            let stop_bg = stop.clone();
            let reqs_bg = reqs.clone();
            let tok = expected_token.to_string();
            let resp_fn: RpcHandler = Arc::new(responder);

            let handle = thread::spawn(move || {
                while !stop_bg.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            handle_rpc_conn(stream, port, &tok, chunked, &reqs_bg, &resp_fn);
                        }
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            });
            Self { port, stop, handle: Some(handle), reqs }
        }
    }

    impl Drop for MockRpc {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }

    fn handle_rpc_conn(
        mut stream: TcpStream,
        port: u16,
        expected_token: &str,
        chunked: bool,
        reqs: &Arc<Mutex<Vec<RecordedReq>>>,
        responder: &RpcHandler,
    ) {
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
        let mut raw = Vec::new();
        let mut buf = [0u8; 4096];
        let mut header_end = None;
        let mut content_len = 0usize;
        while let Ok(n) = stream.read(&mut buf) {
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&buf[..n]);
            if header_end.is_none()
                && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
            {
                header_end = Some(pos + 4);
                let head_str = String::from_utf8_lossy(&raw[..pos]);
                content_len = head_str
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.trim().eq_ignore_ascii_case("content-length").then(|| v.trim().parse().ok())?
                    })
                    .unwrap_or(0);
            }
            if let Some(end) = header_end
                && raw.len() >= end + content_len
            {
                break;
            }
        }
        let Some(end) = header_end else { return };
        let raw_head = String::from_utf8_lossy(&raw[..end]).into_owned();
        let body: Value = serde_json::from_slice(&raw[end..end + content_len]).unwrap_or(Value::Null);
        let id = body.get("id").cloned().unwrap_or(Value::Null);
        let method = body.get("method").and_then(Value::as_str).unwrap_or("").to_string();
        let mut params = body
            .get("params")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        // Kiểm tra quy tắc Host và không có Origin sai như hyperdownload thật.
        let host_ok = raw_head
            .lines()
            .any(|l| l.eq_ignore_ascii_case(&format!("Host: 127.0.0.1:{port}")));
        let has_origin = raw_head
            .lines()
            .any(|l| l.to_ascii_lowercase().starts_with("origin:"));
        assert!(host_ok, "thiếu Host 127.0.0.1:{port}:\n{raw_head}");
        assert!(!has_origin, "client nội bộ không nên gửi Origin:\n{raw_head}");

        reqs.lock().unwrap().push(RecordedReq {
            method: method.clone(),
            params: params.clone(),
        });

        let auth_ok = params
            .first()
            .and_then(Value::as_str)
            .and_then(|s| s.strip_prefix("token:"))
            .is_some_and(|t| t == expected_token);

        let reply = if !auth_ok {
            json!({ "jsonrpc": "2.0", "id": id, "error": { "code": 1, "message": "Unauthorized" } })
        } else {
            params.remove(0);
            match responder(&method, &params) {
                Ok(v) => json!({ "jsonrpc": "2.0", "id": id, "result": v }),
                Err((code, msg)) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": msg } }),
            }
        };
        let payload = serde_json::to_vec(&reply).unwrap();
        if chunked {
            let head = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(head.as_bytes());
            let mid = payload.len() / 2;
            for part in [&payload[..mid], &payload[mid..]] {
                if !part.is_empty() {
                    let _ = write!(stream, "{:x}\r\n", part.len());
                    let _ = stream.write_all(part);
                    let _ = stream.write_all(b"\r\n");
                }
            }
            let _ = stream.write_all(b"0\r\n\r\n");
        } else {
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                payload.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&payload);
        }
    }

    #[test]
    fn parses_rpc_file_rejects_invalid_and_redacts_secret_in_debug() {
        let dir = TempDir::new();
        let rpc_path = dir.0.join("rpc.json");
        fs::write(&rpc_path, r#"{"port": 4711, "token": "super-secret-xyz"}"#).unwrap();
        let client = Client::from_rpc_file(&rpc_path).unwrap();
        assert_eq!(client.port(), 4711);
        let dbg = format!("{client:?}");
        assert!(!dbg.contains("super-secret-xyz"), "không được lộ khoá trong Debug: {dbg}");

        fs::write(&rpc_path, r#"{"port": 4712, "secret": "alt-secret"}"#).unwrap();
        assert_eq!(Client::from_rpc_file(&rpc_path).unwrap().port(), 4712);

        fs::write(&rpc_path, r#"{"port": 0, "token": "abc"}"#).unwrap();
        assert!(Client::from_rpc_file(&rpc_path).is_err());
        fs::write(&rpc_path, r#"{"port": 4711, "token": ""}"#).unwrap();
        assert!(Client::from_rpc_file(&rpc_path).is_err());
    }

    #[test]
    fn lists_downloads_and_controls_them_over_mock_jsonrpc() {
        let secret = "secret-token-999";
        let rpc = MockRpc::start(secret, true, |method, params| match method {
            "hd.state" => Ok(json!({
                "downloads": [
                    {
                        "gid": "0000000000000001",
                        "status": "active",
                        "totalLength": "100000000",
                        "completedLength": "40000000",
                        "downloadSpeed": "5000000",
                        "dir": "C:\\Downloads",
                        "files": [{ "path": "C:\\Downloads\\ubuntu.iso", "uris": [{ "uri": "https://ex.test/ubuntu.iso" }] }],
                        "hdKind": "http"
                    },
                    {
                        "gid": "8000000000000002",
                        "status": "paused",
                        "totalLength": "2000000",
                        "completedLength": "500000",
                        "downloadSpeed": "0",
                        "dir": "C:\\Downloads",
                        "bittorrent": { "info": { "name": "linux.iso" } },
                        "hdKind": "torrent",
                        "hdTitle": "Linux ISO"
                    },
                    {
                        "gid": "8000000000000003",
                        "status": "active",
                        "hdSeeding": true,
                        "totalLength": "5000000",
                        "completedLength": "5000000",
                        "downloadSpeed": "0",
                        "dir": "C:\\Downloads",
                        "bittorrent": { "info": { "name": "seeded.mkv" } },
                        "hdKind": "torrent"
                    },
                    {
                        "gid": "0000000000000004",
                        "status": "complete",
                        "totalLength": "1024",
                        "completedLength": "1024",
                        "downloadSpeed": "0",
                        "dir": "C:\\Downloads",
                        "files": [{ "path": "C:\\Downloads\\done.zip" }],
                        "hdKind": "http"
                    },
                    {
                        "gid": "0000000000000005",
                        "status": "error",
                        "errorMessage": "mất mạng",
                        "totalLength": "2048",
                        "completedLength": "100",
                        "downloadSpeed": "0",
                        "dir": "C:\\Downloads",
                        "files": [{ "path": "C:\\Downloads\\broken.bin" }],
                        "hdKind": "http"
                    }
                ]
            })),
            "aria2.addUri" => {
                assert!(params[0].is_array());
                Ok(json!("000000000000000a"))
            }
            "aria2.addTorrent" => {
                assert_eq!(params[0].as_str(), Some("ZDE6YTFhZTE="));
                Ok(json!("800000000000000b"))
            }
            "aria2.pause" | "aria2.unpause" | "aria2.remove" | "aria2.removeDownloadResult" => {
                Ok(json!(params[0].as_str().unwrap_or("")))
            }
            other => Err((1, format!("unexpected {other}"))),
        });

        let dir = TempDir::new();
        let rpc_path = dir.0.join("rpc.json");
        fs::write(&rpc_path, format!(r#"{{"port": {}, "token": "{secret}"}}"#, rpc.port)).unwrap();
        let client = Client::from_rpc_file(&rpc_path).unwrap();

        let list = client.list().unwrap();
        assert_eq!(list.len(), 5);
        assert_eq!(list[0].name, "ubuntu.iso");
        assert_eq!(list[0].status, HyperStatus::Active);
        assert_eq!(list[0].eta_secs, Some(12));
        assert_eq!(list[1].name, "Linux ISO");
        assert_eq!(list[1].status, HyperStatus::Paused);
        assert!(list[1].is_torrent);
        assert_eq!(list[2].status, HyperStatus::Seeding);
        assert_eq!(list[3].status, HyperStatus::Complete);
        assert_eq!(list[4].status, HyperStatus::Error("mất mạng".into()));

        assert_eq!(
            client.add_uri("magnet:?xt=urn:btih:0123456789abcdef", Some(r"D:\Tai")).unwrap(),
            "000000000000000a"
        );
        assert_eq!(
            client.add_torrent(b"d1:a1ae1", Some("demo.torrent"), None).unwrap(),
            "800000000000000b"
        );
        client.pause("0000000000000001").unwrap();
        client.unpause("8000000000000002").unwrap();
        client.remove("0000000000000001", false).unwrap();
        client.remove("0000000000000004", true).unwrap();

        let recorded = rpc.reqs.lock().unwrap();
        assert!(recorded.iter().all(|r| r.params.first().and_then(Value::as_str) == Some("token:secret-token-999")));
        assert!(recorded.iter().any(|r| r.method == "aria2.removeDownloadResult"));
    }

    #[test]
    fn rpc_errors_never_leak_token_and_detects_magnet_and_torrent() {
        let rpc = MockRpc::start("right-token", false, |_, _| Ok(json!({})));
        let dir = TempDir::new();
        let rpc_path = dir.0.join("rpc.json");
        fs::write(&rpc_path, format!(r#"{{"port": {}, "token": "sai-token-khong-lo"}}"#, rpc.port)).unwrap();
        let client = Client::from_rpc_file(&rpc_path).unwrap();
        let err = client.list().unwrap_err();
        assert!(!err.to_string().contains("wrong-token-not-leaked"));

        assert!(is_magnet("magnet:?xt=urn:btih:abc"));
        assert!(is_magnet("  MAGNET:?xt=urn:btih:abc  "));
        assert!(!is_magnet("https://example.com/a.zip"));
        assert!(is_torrent_target("https://example.com/ubuntu.torrent?v=1"));
        assert!(is_torrent_target(r"C:\Users\demo\Downloads\file.TORRENT"));
        assert!(!is_torrent_target("https://example.com/ubuntu.iso"));
    }
}
