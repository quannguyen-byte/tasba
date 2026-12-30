//! Số token Claude Code dùng hôm nay.

use std::collections::{HashMap, HashSet};
use std::env;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use pilune_core::data::{Tokens, Unix};
use pilune_core::msg::{Emit, Event};
use serde::Deserialize;
use serde_json::Value;
use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Time::{SystemTimeToFileTime, TzSpecificLocalTimeToSystemTime};

use crate::repos::{find_t3, run_hidden_output};
use crate::worker::Worker;

const MIN_READ_GAP: Duration = Duration::from_secs(60);
const T3_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_LINE_BYTES: usize = 32 * 1024 * 1024;
const SHRINK_BUF_BYTES: usize = 64 * 1024;
const MAX_WALK_DEPTH: u8 = 5;

struct State {
    use_t3: bool,
    emit: Emit,
    open: bool,
    running: bool,
    last_read: Option<Instant>,
    last_sent: Option<Option<Tokens>>,
    scanner: Option<ClaudeScanner>,
}

pub struct TokenCount {
    state: Arc<Mutex<State>>,
}

impl TokenCount {
    /// `use_t3`: hỏi lệnh `t3 usage tokens`, không thì cộng từ lịch sử phiên của Claude Code.
    pub fn start(_worker: &Worker, use_t3: bool, emit: Emit) -> Self {
        Self {
            state: Arc::new(Mutex::new(State {
                use_t3,
                emit,
                open: false,
                running: false,
                last_read: None,
                last_sent: None,
                scanner: Some(ClaudeScanner::default()),
            })),
        }
    }

    pub fn look(&self, open: bool) {
        let (use_t3, scanner) = {
            let mut st = self.state.lock().unwrap();
            st.open = open;
            if !open || st.running || st.last_read.is_some_and(|t| t.elapsed() < MIN_READ_GAP) {
                return;
            }
            st.running = true;
            (st.use_t3, (!st.use_t3).then(|| st.scanner.take()).flatten())
        };

        let weak = Arc::downgrade(&self.state);
        let spawned = thread::Builder::new().name("tokens".into()).spawn(move || {
            let cancel = || weak.strong_count() == 0;
            let mut scanner = scanner;
            let result = if use_t3 {
                read_t3_tokens(&cancel)
            } else if let Some(ref mut sc) = scanner {
                claude_projects_dir().and_then(|dir| sc.scan(&dir, local_day_start(), MAX_LINE_BYTES))
            } else {
                None
            };

            let Some(arc) = weak.upgrade() else { return };
            let emit = {
                let mut st = arc.lock().unwrap();
                if let Some(sc) = scanner {
                    st.scanner = Some(sc);
                }
                st.running = false;
                if !st.open {
                    return;
                }
                st.last_read = Some(Instant::now());
                if st.last_sent == Some(result) {
                    return;
                }
                st.last_sent = Some(result);
                st.emit.clone()
            };
            emit(Event::Tokens(result));
        });
        if spawned.is_err() {
            let mut st = self.state.lock().unwrap();
            st.running = false;
            if st.scanner.is_none() {
                st.scanner = Some(ClaudeScanner::default());
            }
        }
    }
}

fn claude_projects_dir() -> Option<PathBuf> {
    if let Some(dir) = env::var_os("CLAUDE_CONFIG_DIR").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(dir).join("projects"));
    }
    env::var_os("USERPROFILE")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(env::home_dir)
        .map(|h| h.join(".claude").join("projects"))
}

fn read_t3_tokens(cancel: &dyn Fn() -> bool) -> Option<Tokens> {
    let exe = find_t3()?;
    let tmp = env::temp_dir();
    let out = run_hidden_output(&exe, &["usage", "tokens"], Some(&tmp), &[], T3_TIMEOUT, Some(cancel))?;
    (out.code == Some(0)).then(|| parse_t3_tokens(&out.stdout, now_unix())).flatten()
}

// ---- Đọc lịch sử phiên Claude Code (*.jsonl) theo phần mới thêm ----

/// Chỉ giải mã mốc giờ, mã tin, tên model và số trong `usage`; không đọc nội dung tin nhắn.
#[derive(Deserialize)]
struct ClaudeLine {
    timestamp: Option<String>,
    #[serde(rename = "requestId")]
    request_id: Option<String>,
    message: Option<ClaudeMessage>,
}

#[derive(Deserialize)]
struct ClaudeMessage {
    id: Option<String>,
    model: Option<String>,
    usage: Option<ClaudeUsage>,
}

#[derive(Deserialize)]
struct ClaudeUsage {
    #[serde(alias = "context_window_size")]
    context_window: Option<u64>,
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
    #[serde(default)]
    cache_creation_input_tokens: u64,
    #[serde(default)]
    cache_read_input_tokens: u64,
}

#[derive(Default)]
struct ClaudeScanner {
    day_start: Unix,
    offsets: HashMap<PathBuf, u64>,
    seen: HashSet<(String, String)>,
    used: u64,
    cached: u64,
}

impl ClaudeScanner {
    fn scan(&mut self, root: &Path, day_start: Unix, max_line: usize) -> Option<Tokens> {
        if !root.is_dir() {
            return None;
        }
        if self.day_start != day_start {
            self.day_start = day_start;
            self.offsets.clear();
            self.seen.clear();
            self.used = 0;
            self.cached = 0;
        }

        let mut files = Vec::new();
        collect_jsonl(root, 0, day_start, &mut files);

        let mut line = Vec::new();
        for (path, len) in files {
            let mut offset = self.offsets.get(&path).copied().unwrap_or(0);
            if len == offset {
                continue;
            }
            if len < offset {
                offset = 0;
            }
            let Ok(mut file) = File::open(&path) else { continue };
            if offset > 0 && file.seek(SeekFrom::Start(offset)).is_err() {
                continue;
            }
            let mut reader = BufReader::new(file);
            loop {
                match read_bounded_line(&mut reader, &mut line, max_line) {
                    LineRead::Complete(bytes) => {
                        offset += bytes as u64;
                        self.process_line(&line, day_start);
                        line.clear();
                        if line.capacity() > SHRINK_BUF_BYTES {
                            line.shrink_to(SHRINK_BUF_BYTES);
                        }
                    }
                    LineRead::Oversize(bytes) => offset += bytes as u64,
                    LineRead::Incomplete | LineRead::Eof => break,
                }
            }
            self.offsets.insert(path, offset);
        }

        Some(Tokens { used: self.used, cached: self.cached, from: day_start })
    }

    fn process_line(&mut self, line: &[u8], day_start: Unix) {
        if !line.windows(7).any(|w| w == b"\"usage\"") {
            return;
        }
        let Ok(entry) = serde_json::from_slice::<ClaudeLine>(line) else { return };
        if let Some(ts) = entry.timestamp.as_deref()
            && let Some(unix) = parse_iso_unix(ts)
            && unix < day_start
        {
            return;
        }
        let Some(msg) = entry.message else { return };
        if msg.model.as_deref() == Some("<synthetic>") {
            return;
        }
        let Some(u) = msg.usage else { return };
        if msg.id.is_some() || entry.request_id.is_some() {
            let key = (msg.id.unwrap_or_default(), entry.request_id.unwrap_or_default());
            if !self.seen.insert(key) {
                return;
            }
        }
        self.used = self
            .used
            .saturating_add(u.input_tokens)
            .saturating_add(u.output_tokens)
            .saturating_add(u.cache_creation_input_tokens);
        self.cached = self.cached.saturating_add(u.cache_read_input_tokens);
    }
}

enum LineRead {
    Complete(usize),
    Oversize(usize),
    Incomplete,
    Eof,
}

/// Đọc một dòng kết thúc bằng `\n`. Dòng dài quá `max_line` bị bỏ không cấp thêm bộ nhớ;
/// dòng chưa kết thúc bằng `\n` ở cuối file trả `Incomplete` để giữ nguyên vị trí đọc.
fn read_bounded_line(reader: &mut BufReader<File>, out: &mut Vec<u8>, max_line: usize) -> LineRead {
    out.clear();
    let mut total = 0usize;
    let mut oversize = false;
    loop {
        let Ok(buf) = reader.fill_buf() else { return LineRead::Eof };
        if buf.is_empty() {
            return if total == 0 { LineRead::Eof } else { LineRead::Incomplete };
        }
        let nl = buf.iter().position(|&b| b == b'\n');
        let (chunk, take) = match nl {
            Some(pos) => (&buf[..pos], pos + 1),
            None => (buf, buf.len()),
        };
        if !oversize {
            if out.len() + chunk.len() > max_line {
                out.clear();
                out.shrink_to(0);
                oversize = true;
            } else {
                out.extend_from_slice(chunk);
            }
        }
        total += take;
        reader.consume(take);
        if nl.is_some() {
            return if oversize { LineRead::Oversize(total) } else { LineRead::Complete(total) };
        }
    }
}

fn collect_jsonl(dir: &Path, depth: u8, day_start: Unix, out: &mut Vec<(PathBuf, u64)>) {
    if depth > MAX_WALK_DEPTH {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        let path = entry.path();
        if ft.is_dir() {
            collect_jsonl(&path, depth + 1, day_start, out);
        } else if ft.is_file()
            && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("jsonl"))
            && let Ok(meta) = entry.metadata()
            && let Ok(modified) = meta.modified()
        {
            let mtime = modified.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as Unix);
            if mtime >= day_start {
                out.push((path, meta.len()));
            }
        }
    }
}

// ---- Đọc kết quả `t3 usage tokens` ----

fn parse_t3_tokens(bytes: &[u8], now: Unix) -> Option<Tokens> {
    let root: Value = serde_json::from_slice(bytes).ok()?;
    let from = root
        .get("sinceDay")
        .and_then(Value::as_str)
        .and_then(parse_date_utc)
        .unwrap_or_else(|| now.div_euclid(86_400) * 86_400);

    let (mut used, mut cached, mut found_claude) = (0u64, 0u64, false);
    if let Some(buckets) = root.get("buckets").and_then(Value::as_array) {
        for b in buckets {
            if !b.get("provider").and_then(Value::as_str).is_some_and(|p| p.eq_ignore_ascii_case("claude")) {
                continue;
            }
            let Some(t) = b.get("totals") else { continue };
            found_claude = true;
            let num = |k: &str| t.get(k).and_then(Value::as_u64).unwrap_or(0);
            // `reasoningTokens` đã nằm trong `outputTokens` của `t3 usage tokens`.
            used = used
                .saturating_add(num("uncachedInputTokens"))
                .saturating_add(num("outputTokens"))
                .saturating_add(num("cacheCreationTokens"));
            cached = cached.saturating_add(num("cachedInputTokens"));
        }
    }

    if !found_claude {
        let has_source = root
            .get("sources")
            .and_then(Value::as_array)
            .is_some_and(|srcs| {
                srcs.iter().any(|s| {
                    s.get("status").and_then(Value::as_str) == Some("ok")
                        && s.pointer("/fingerprint/provider")
                            .and_then(Value::as_str)
                            .is_some_and(|p| p.eq_ignore_ascii_case("claude"))
                })
            });
        if !has_source {
            return None;
        }
    }
    Some(Tokens { used, cached, from })
}

// ---- Thời gian ----

pub(crate) fn now_unix() -> Unix {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as Unix)
}

fn local_day_start() -> Unix {
    // SAFETY: GetLocalTime không nhận con trỏ ngoài; đổi 00:00:00 địa phương sang UTC rồi FILETIME.
    unsafe {
        let mut local = GetLocalTime();
        (local.wHour, local.wMinute, local.wSecond, local.wMilliseconds) = (0, 0, 0, 0);
        let (mut utc, mut ft) = (SYSTEMTIME::default(), FILETIME::default());
        if TzSpecificLocalTimeToSystemTime(None, &local, &mut utc).is_ok()
            && SystemTimeToFileTime(&utc, &mut ft).is_ok()
        {
            let ticks = (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime);
            const EPOCH_DIFF_100NS: u64 = 116_444_736_000_000_000;
            return (ticks.saturating_sub(EPOCH_DIFF_100NS) / 10_000_000) as Unix;
        }
    }
    now_unix().div_euclid(86_400) * 86_400
}

fn parse_date_utc(s: &str) -> Option<Unix> {
    let b = s.trim().as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let (y, m, d): (i64, u32, u32) = (s.get(0..4)?.parse().ok()?, s.get(5..7)?.parse().ok()?, s.get(8..10)?.parse().ok()?);
    ((1..=12).contains(&m) && (1..=31).contains(&d))
        .then(|| days_from_civil(y, m, d).checked_mul(86_400))
        .flatten()
}

/// Đọc thời điểm ISO-8601 (`YYYY-MM-DDTHH:MM:SS[.frac](Z|±HH:MM)`) thành giây Unix.
pub(crate) fn parse_iso_unix(s: &str) -> Option<Unix> {
    let s = s.trim();
    let b = s.as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b't' | b' ') || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let day_unix = parse_date_utc(&s[..10])?;
    let (hour, min, sec): (i64, i64, i64) = (s.get(11..13)?.parse().ok()?, s.get(14..16)?.parse().ok()?, s.get(17..19)?.parse().ok()?);
    if !(0..=23).contains(&hour) || !(0..=59).contains(&min) || !(0..=60).contains(&sec) {
        return None;
    }
    let mut rest = &b[19..];
    if rest.first() == Some(&b'.') {
        rest = &rest[1..];
        let digits = rest.iter().take_while(|c| c.is_ascii_digit()).count();
        if digits == 0 {
            return None;
        }
        rest = &rest[digits..];
    }
    let tz = match rest {
        [b'Z' | b'z'] => 0,
        [sign @ (b'+' | b'-'), h1, h2, b':', m1, m2] | [sign @ (b'+' | b'-'), h1, h2, m1, m2] => {
            let (h, m) = (parse_2(*h1, *h2)?, parse_2(*m1, *m2)?);
            if h > 23 || m > 59 {
                return None;
            }
            if *sign == b'+' { h * 3_600 + m * 60 } else { -(h * 3_600 + m * 60) }
        }
        _ => return None,
    };
    Some(day_unix + hour * 3_600 + min * 60 + sec.min(59) - tz)
}

fn parse_2(a: u8, b: u8) -> Option<i64> {
    (a.is_ascii_digit() && b.is_ascii_digit()).then(|| i64::from((a - b'0') * 10 + (b - b'0')))
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let (era, yoe, m) = (y.div_euclid(400), y.rem_euclid(400), i64::from(month));
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(day) - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}


#[test]
fn session_usage_ignores_sidechains_and_totals() {
    let mut usage = SessionTail::default();
    usage.parse(br#"{"message":{"model":"claude-sonnet-4","usage":{"input_tokens":2,"cache_read_input_tokens":5,"cache_creation_input_tokens":7,"output_tokens":90}}}"#);
    usage.parse(br#"{"isSidechain":true,"message":{"usage":{"input_tokens":999}}}"#);
    assert_eq!(usage.value, Some((14, Some(200000))));
    usage.parse(br#"{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":9999},"last_token_usage":{"total_tokens":88},"model_context_window":110}}}"#);
    assert_eq!(usage.value, Some((88, Some(110))));
    usage.parse(br#"{"message":{"model":"unknown","usage":{"input_tokens":6}}}"#);
    assert_eq!(usage.value, Some((6, None)));
}

#[derive(Default)]
struct SessionTail {
    path: Option<PathBuf>,
    stamp: Option<(SystemTime, u64)>,
    offset: u64,
    value: Option<(u64, Option<u64>)>,
    limit: Option<u64>,
    searched: Option<Instant>,
}

#[derive(Deserialize)]
struct UsageLine {
    #[serde(default, rename = "isSidechain")]
    side: bool,
    message: Option<ClaudeMessage>,
    payload: Option<Payload>,
    #[serde(alias = "context_window_size")]
    context_window: Option<u64>,
}
#[derive(Deserialize)]
struct Payload {
    #[serde(rename = "type")]
    kind: Option<String>,
    model: Option<String>,
    info: Option<Info>,
}
#[derive(Deserialize)]
struct Info {
    model_context_window: Option<u64>,
    last_token_usage: Option<Last>,
}
#[derive(Deserialize)]
struct Last {
    total_tokens: u64,
}

fn window(model: Option<&str>) -> Option<u64> {
    match model? {
        m if m.starts_with("claude-") && m.ends_with("[1m]") => Some(1_000_000),
        m if ["claude-3-", "claude-sonnet-4", "claude-opus-4", "claude-haiku-4"]
            .iter()
            .any(|s| m.starts_with(s)) =>
        {
            Some(200_000)
        }
        "gpt-5" | "gpt-5-codex" | "gpt-5.1-codex" | "gpt-5.2-codex" => Some(400_000),
        _ => None,
    }
}

impl SessionTail {
    fn parse(&mut self, line: &[u8]) {
        let Ok(entry) = serde_json::from_slice::<UsageLine>(line) else {
            return;
        };
        if entry.side {
            return;
        }
        if let Some(m) = entry.message
            && let Some(u) = m.usage
        {
            let used = u
                .input_tokens
                .saturating_add(u.cache_read_input_tokens)
                .saturating_add(u.cache_creation_input_tokens);
            self.value = Some((
                used,
                u.context_window
                    .or(entry.context_window)
                    .filter(|&n| n > 0)
                    .or_else(|| window(m.model.as_deref())),
            ));
        }
        if let Some(p) = entry.payload {
            if p.model.is_some() {
                self.limit = window(p.model.as_deref())
            }
            if p.kind.as_deref() == Some("token_count")
                && let Some(info) = p.info
                && let Some(last) = info.last_token_usage
            {
                self.value = Some((
                    last.total_tokens,
                    info.model_context_window.filter(|&n| n > 0).or(self.limit),
                ));
            }
        }
    }

    fn update(&mut self, path: &Path) -> Option<()> {
        let meta = path.metadata().ok()?;
        let stamp = (meta.modified().ok()?, meta.len());
        if self.stamp == Some(stamp) {
            return Some(());
        }
        let mut reader = BufReader::new(File::open(path).ok()?);
        let reset = self.stamp.is_none_or(|(_, len)| stamp.1 <= len);
        if reset {
            self.offset = stamp.1.saturating_sub(4 * 1024 * 1024);
            self.value = None;
            self.limit = None;
        }
        reader.seek(SeekFrom::Start(self.offset)).ok()?;
        let mut line = Vec::new();
        if reset && self.offset > 0 {
            self.offset += reader.skip_until(b'\n').ok()? as u64
        }
        loop {
            match read_bounded_line(&mut reader, &mut line, MAX_LINE_BYTES) {
                LineRead::Complete(n) => {
                    self.parse(&line);
                    self.offset += n as u64
                }
                LineRead::Oversize(n) => self.offset += n as u64,
                LineRead::Incomplete | LineRead::Eof => break,
            }
        }
        self.stamp = Some(stamp);
        Some(())
    }
}

use pilune_core::data::{Contexts, Tool};

fn locate(tool: Tool, id: &str) -> Option<PathBuf> {
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return None;
    }
    if tool == Tool::Claude {
        return fs::read_dir(claude_projects_dir()?)
            .ok()?
            .flatten()
            .map(|d| d.path().join(format!("{id}.jsonl")))
            .find(|p| p.is_file());
    }
    let root = env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(env::home_dir()?.join(".codex")))?;
    let mut dirs = vec![root.join("sessions")];
    let suffix = format!("-{id}.jsonl");
    for level in 0..4 {
        let mut next = vec![];
        for dir in dirs {
            let Ok(entries) = fs::read_dir(dir) else { continue };
            for e in entries.flatten() {
                if level == 3 && e.file_name().to_string_lossy().ends_with(&suffix) {
                    return Some(e.path());
                }
                if level < 3 && e.file_name().to_string_lossy().bytes().all(|b| b.is_ascii_digit()) {
                    next.push(e.path())
                }
            }
        }
        dirs = next;
    }
    None
}

type Watch = Vec<(String, Tool)>;
pub struct SessionWatch {
    _poll: crate::worker::PollHandle,
    wanted: Arc<Mutex<Watch>>,
}

impl SessionWatch {
    pub fn start(worker: &Worker, emit: Emit) -> Self {
        let wanted = Arc::new(Mutex::new(Watch::new()));
        let shared = wanted.clone();
        let mut tails = HashMap::<String, SessionTail>::new();
        let mut previous = Contexts::new();
        let scan = Arc::new(Mutex::new(move || {
            let ids = shared.lock().unwrap().clone();
            if ids.is_empty() {
                return;
            }
            let sessions = if ids
                .iter()
                .any(|(id, _)| !id.starts_with("claude:") && !id.starts_with("codex:"))
            {
                crate::agents::sessions()
            } else {
                HashMap::new()
            };
            let mut used = HashSet::new();
            let mut values = Contexts::new();
            for (id, tool) in ids {
                if shared.lock().unwrap().is_empty() {
                    return;
                }
                let mut fallback = None;
                let native = if let Some((native, count, max)) = sessions.get(&id) {
                    fallback = count.map(|n| (n, *max));
                    native.as_str()
                } else if let Some((_, native)) = id.split_once(':') {
                    native
                } else {
                    continue;
                };
                used.insert(native.to_owned());
                let tail = tails.entry(native.to_owned()).or_default();
                if tail.path.is_none() && tail.searched.is_none_or(|t| t.elapsed() >= Duration::from_secs(30)) {
                    tail.path = locate(tool, native);
                    tail.searched = Some(Instant::now());
                }
                if let Some(path) = tail.path.clone()
                    && tail.update(&path).is_none()
                {
                    *tail = SessionTail::default()
                }
                if let Some((n, max)) = tail.value.or(fallback) {
                    values.insert(id, (n, fallback.and_then(|f| f.1).filter(|&v| v > 0).or(max)));
                }
            }
            tails.retain(|id, _| used.contains(id));
            if previous != values {
                previous = values.clone();
                emit(Event::Contexts(values));
            }
        }));
        let busy = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let queue = worker.clone();
        let watch = wanted.clone();
        let poll = worker.on_bar(1, move || {
            use std::sync::atomic::Ordering;
            if watch.lock().unwrap().is_empty() || busy.swap(true, Ordering::AcqRel) {
                return;
            }
            let busy = busy.clone();
            let scan = scan.clone();
            queue.slow(move || {
                scan.lock().unwrap()();
                busy.store(false, Ordering::Release);
            });
        });
        Self { _poll: poll, wanted }
    }

    pub fn look(&self, agents: &[pilune_core::data::Agent]) {
        let mut wanted = self.wanted.lock().unwrap();
        if wanted.iter().map(|(id, tool)| (id, *tool)).eq(agents
            .iter()
            .filter(|a| matches!(a.tool, Tool::Claude | Tool::Codex))
            .map(|a| (&a.id, a.tool)))
        {
            return;
        }
        wanted.clear();
        wanted.extend(
            agents
                .iter()
                .filter(|a| matches!(a.tool, Tool::Claude | Tool::Codex))
                .map(|a| (a.id.clone(), a.tool)),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs::OpenOptions;
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("pilune-tok-{}-{tag}-{n}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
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
    fn tail_reads_completed_records_after_append_and_truncation() {
        let tmp = TempDir::new("session");
        let file = tmp.0.join("fashelf.jsonl");
        let mut tail = SessionTail::default();
        fs::write(&file, b"{\"message\":{\"usage\":{\"input_tokens\":4}}}\n").unwrap();
        tail.update(&file).unwrap();
        let offset = tail.offset;
        let mut append = OpenOptions::new().append(true).open(&file).unwrap();
        write!(append, "{{\"payload\":{{\"type\":\"token_count\",").unwrap();
        tail.update(&file).unwrap();
        assert_eq!(tail.offset, offset);
        assert_eq!(tail.value, Some((4, None)));
        writeln!(
            append,
            "\"info\":{{\"last_token_usage\":{{\"total_tokens\":81}},\"model_context_window\":100}}}}}}"
        )
        .unwrap();
        tail.update(&file).unwrap();
        assert_eq!(tail.value, Some((81, Some(100))));
        drop(append);
        fs::write(&file, b"{}\n").unwrap();
        tail.update(&file).unwrap();
        assert!(tail.value.is_none());
    }

    fn line(ts: &str, msg_id: &str, req_id: &str, inp: u64, out: u64, create: u64, read: u64) -> String {
        format!(
            r#"{{"type":"assistant","timestamp":"{ts}","requestId":"{req_id}","message":{{"id":"{msg_id}","model":"claude-opus","content":[{{"type":"text","text":"không đọc"}}],"usage":{{"input_tokens":{inp},"output_tokens":{out},"cache_creation_input_tokens":{create},"cache_read_input_tokens":{read}}}}}}}"#
        )
    }

    #[test]
    fn dedups_repeated_message_id_and_counts_nested_subagents() {
        let tmp = TempDir::new("dedup");
        let proj = tmp.0.join("proj-a");
        let sub = proj.join("sess-1").join("subagents");
        fs::create_dir_all(&sub).unwrap();

        let content = [
            r#"{"type":"user","timestamp":"2026-12-24T01:00:00Z","message":{"content":"x"}}"#.to_string(),
            line("2026-12-24T01:00:01Z", "m1", "r1", 10, 20, 30, 400),
            line("2026-12-24T01:00:02Z", "m1", "r1", 10, 20, 30, 400),
            line("2026-12-24T01:00:03Z", "m1", "r1", 10, 20, 30, 400),
            line("2026-12-24T01:00:04Z", "m1", "r2", 5, 15, 0, 100),
        ]
        .join("\n")
            + "\n";
        fs::write(proj.join("sess-1.jsonl"), content).unwrap();
        fs::write(sub.join("agent-1.jsonl"), format!("{}\n", line("2026-12-24T02:00:00Z", "m2", "r3", 1, 2, 3, 50))).unwrap();

        let day_start = 1_798_070_400; // 2026-12-24T00:00:00Z
        let mut scanner = ClaudeScanner::default();
        assert_eq!(
            scanner.scan(&tmp.0, day_start, MAX_LINE_BYTES),
            Some(Tokens { used: 60 + 20 + 6, cached: 550, from: day_start })
        );
    }

    #[test]
    fn handles_partial_line_incremental_append_and_oversize_line() {
        let tmp = TempDir::new("partial");
        let proj = tmp.0.join("proj-b");
        fs::create_dir_all(&proj).unwrap();
        let file = proj.join("live.jsonl");

        let l1 = line("2026-12-24T03:00:00Z", "m1", "r1", 10, 20, 0, 100);
        let l2 = line("2026-12-24T03:01:00Z", "m2", "r2", 30, 40, 5, 200);
        let (l2_head, l2_tail) = l2.split_at(l2.len() / 2);
        fs::write(&file, format!("{l1}\n{l2_head}")).unwrap();

        let day_start = 1_798_070_400;
        let mut scanner = ClaudeScanner::default();
        assert_eq!(scanner.scan(&tmp.0, day_start, 512), Some(Tokens { used: 30, cached: 100, from: day_start }));

        let huge = format!(r#"{{"pad":"{}"}}"#, "x".repeat(600));
        let l3 = line("2026-12-24T03:02:00Z", "m3", "r3", 1, 2, 3, 4);
        let mut f = OpenOptions::new().append(true).open(&file).unwrap();
        write!(f, "{l2_tail}\n{huge}\n{l3}\n").unwrap();
        drop(f);

        assert_eq!(
            scanner.scan(&tmp.0, day_start, 512),
            Some(Tokens { used: 30 + 75 + 6, cached: 304, from: day_start })
        );
    }

    #[test]
    fn resets_across_day_boundary() {
        let tmp = TempDir::new("rollover");
        let proj = tmp.0.join("proj-c");
        fs::create_dir_all(&proj).unwrap();
        let file = proj.join("span.jsonl");

        let (day1, day2) = (1_797_984_000, 1_798_070_400);
        fs::write(&file, format!("{}\n", line("2026-12-23T23:59:00Z", "m1", "r1", 100, 50, 0, 500))).unwrap();

        let mut scanner = ClaudeScanner::default();
        assert_eq!(scanner.scan(&tmp.0, day1, MAX_LINE_BYTES), Some(Tokens { used: 150, cached: 500, from: day1 }));

        let mut f = OpenOptions::new().append(true).open(&file).unwrap();
        writeln!(f, "{}", line("2026-12-24T00:05:00Z", "m2", "r2", 7, 8, 9, 10)).unwrap();
        drop(f);
        assert_eq!(scanner.scan(&tmp.0, day2, MAX_LINE_BYTES), Some(Tokens { used: 24, cached: 10, from: day2 }));
    }

    #[test]
    fn parses_t3_usage_tokens_claude_only() {
        let sample = json!({
            "sinceDay": "2026-12-24",
            "timeZone": "UTC",
            "buckets": [
                { "provider": "antigravity", "totals": { "uncachedInputTokens": 9999, "cachedInputTokens": 88888, "cacheCreationTokens": 0, "outputTokens": 777 } },
                { "provider": "claude", "totals": { "uncachedInputTokens": 1700, "cachedInputTokens": 300000, "cacheCreationTokens": 4800, "outputTokens": 1750, "reasoningTokens": 460 } },
                { "provider": "codex", "totals": { "uncachedInputTokens": 500, "cachedInputTokens": 600, "cacheCreationTokens": 0, "outputTokens": 200 } }
            ],
            "sources": [{ "fingerprint": { "provider": "claude" }, "status": "ok" }]
        });
        assert_eq!(
            parse_t3_tokens(sample.to_string().as_bytes(), 1_798_120_000),
            Some(Tokens { used: 1700 + 1750 + 4800, cached: 300000, from: 1_798_070_400 })
        );
        let zero = json!({ "sinceDay": "2026-12-24", "buckets": [], "sources": [{ "fingerprint": { "provider": "claude" }, "status": "ok" }] });
        assert_eq!(
            parse_t3_tokens(zero.to_string().as_bytes(), 1_798_120_000),
            Some(Tokens { used: 0, cached: 0, from: 1_798_070_400 })
        );
        let none = json!({ "sinceDay": "2026-12-24", "buckets": [], "sources": [] });
        assert_eq!(parse_t3_tokens(none.to_string().as_bytes(), 1_798_120_000), None);
    }
}
