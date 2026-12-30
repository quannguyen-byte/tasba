//! Chỉ tạo luồng khi gửi. Luồng điều phối giữ Job để dừng được cả khi stdout đang chờ.
use pilune_core::t;
use crate::{http, quota, secrets, worker};
use pilune_core::{
    ask::{Request, Update},
    config::{Api, ChatConfig, Provider},
    msg::{Emit, Event},
};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    os::windows::process::CommandExt,
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use windows::Win32::System::Threading::{
    BELOW_NORMAL_PRIORITY_CLASS, CREATE_NO_WINDOW, CREATE_SUSPENDED,
};

type Result<T> = std::result::Result<T, &'static str>;
const LIMIT: usize = 4 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(120);
const TICK: Duration = Duration::from_millis(50);
fn network() -> &'static str { t!("Chưa nhận được phản hồi, hãy kiểm tra mạng rồi thử lại.", "No reply. Check your connection and try again") }
fn login() -> &'static str { t!("Hãy đăng nhập lại hoặc kiểm tra khoá API.", "Sign in again or check your API key") }
fn quota_error() -> &'static str { t!("Đã hết hạn mức, bạn thử lại sau nhé.", "Usage limit reached. Try later") }
fn failed() -> &'static str { t!("Không thể trả lời, hãy kiểm tra đăng nhập và cấu hình AI.", "Check your sign-in and AI settings") }
fn long() -> &'static str { t!("Câu trả lời quá dài nên đã dừng.", "Reply too long. Stopped") }
fn reason(raw: &str) -> &'static str {
    let s = raw.to_ascii_lowercase();
    if ["quota", "rate_limit", "rate limit", "usage limit", "429"]
        .iter()
        .any(|t| s.contains(t))
    {
        quota_error()
    } else if ["auth", "login", "log in", "logged out", "not logged", "sign in", "401", "403"]
        .iter()
        .any(|t| s.contains(t))
    {
        login()
    } else if ["network", "connect", "timeout"]
        .iter()
        .any(|t| s.contains(t))
    {
        network()
    } else {
        failed()
    }
}

#[derive(Default)]
struct Decoder {
    line: Vec<u8>,
    seen: bool,
    bytes: usize,
}
impl Decoder {
    fn feed(&mut self, buf: &[u8], out: &mut impl FnMut(&str)) -> Result<()> {
        self.bytes += buf.len();
        if self.bytes > LIMIT {
            return Err(long());
        }
        for part in buf.split_inclusive(|b| *b == b'\n') {
            self.line.extend_from_slice(part);
            if !part.ends_with(b"\n") {
                continue;
            }
            let line = std::str::from_utf8(&self.line).map_err(|_| failed())?.trim();
            let data = line.strip_prefix("data:").unwrap_or(line).trim();
            if data.starts_with('{') {
                let v: Value = serde_json::from_str(data).map_err(|_| failed())?;
                let kind = v["type"].as_str().unwrap_or("");
                if matches!(kind, "error" | "turn.failed")
                    || v["is_error"] == true
                    || !v["error"].is_null()
                {
                    return Err(reason(data));
                }
                let text = match kind {
                    "stream_event" => &v["event"]["delta"]["text"],
                    "content_block_delta" => &v["delta"]["text"],
                    "item.completed" if v["item"]["type"] == "agent_message" => &v["item"]["text"],
                    "result" if !self.seen => &v["result"],
                    _ => &v["choices"][0]["delta"]["content"],
                };
                if let Some(t) = text.as_str().filter(|t| !t.is_empty()) {
                    self.seen = true;
                    out(t)
                }
            }
            self.line.clear();
        }
        Ok(())
    }
}
pub struct Run(Arc<AtomicBool>);
impl Drop for Run {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}
pub fn start(c: ChatConfig, req: Request, emit: Emit) -> Run {
    let stop = Arc::new(AtomicBool::new(false));
    let run = Run(stop.clone());
    if !c.enabled {
        return run;
    }
    worker::aside(move || {
        let mut pending = String::new();
        let mut last = Instant::now();
        let mut total = 0;
        let mut decoder = Decoder::default();
        let send = |text, done, error| {
            emit(Event::Chat(Update {
                id: req.id,
                text,
                done,
                error,
            }))
        };
        let mut feed = |b: &[u8]| {
            if stop.load(Ordering::Acquire) {
                return Err(failed());
            }
            decoder.feed(b, &mut |s| {
                total += s.len();
                if total <= 65536 {
                    pending.push_str(s)
                }
            })?;
            if total > 65536 {
                return Err(long());
            }
            // Codex exec có thể chỉ xuất một item.completed cho toàn bộ tin.
            if c.provider == Provider::Codex && pending.len() > 100 {
                let chunk = (pending.chars().count() / 16).max(64);
                let mut rest = pending.as_str();
                while let Some((at, _)) = rest.char_indices().nth(chunk) {
                    std::thread::sleep(TICK.saturating_sub(last.elapsed()));
                    if stop.load(Ordering::Acquire) {
                        return Err(failed());
                    }
                    send(rest[..at].into(), false, None);
                    last = Instant::now();
                    rest = &rest[at..];
                }
                pending = rest.to_owned();
            }
            if last.elapsed() >= TICK && !pending.is_empty() {
                send(std::mem::take(&mut pending), false, None);
                last = Instant::now();
            }
            Ok(())
        };
        let result = match c.provider {
            Provider::ApiKey => api(&c, &req, &mut feed),
            _ => cli(&c, &req, &stop, &mut feed),
        }
        .and_then(|_| feed(b"\n"));
        std::thread::sleep(TICK.saturating_sub(last.elapsed()));
        if !stop.load(Ordering::Acquire) {
            send(
                pending,
                true,
                result.err().or((!decoder.seen).then_some(failed())),
            )
        }
    });
    run
}

fn messages(req: &Request) -> Vec<Value> {
    req.messages
        .iter()
        .map(|(user, s)| json!({"role":if *user{"user"}else{"assistant"},"content":s}))
        .collect()
}
fn api(c: &ChatConfig, req: &Request, feed: &mut impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
    if !http::parse_url(&c.address).is_ok_and(|u| u.secure) || c.model.trim().is_empty() {
        return Err(t!("Hãy nhập địa chỉ HTTPS đầy đủ và tên model trong Cài đặt.", "Enter a full HTTPS URL and model in Settings"));
    }
    let key = secrets::get("chat", &c.address).ok_or(login())?;
    let token = format!("Bearer {key}");
    let mut headers = vec![
        ("Content-Type", "application/json"),
        ("Accept", "text/event-stream"),
    ];
    match c.api {
        Api::Anthropic => headers.extend([
            ("x-api-key", key.as_str()),
            ("anthropic-version", "2023-06-01"),
        ]),
        Api::Openai => headers.push(("Authorization", token.as_str())),
    }
    let body = json!({"model":c.model,"messages":messages(req),"stream":true,"max_tokens":4096})
        .to_string();
    let mut err = None;
    let reply = http::stream(
        "POST",
        &c.address,
        &headers,
        Some(body.as_bytes()),
        LIMIT,
        TIMEOUT,
        http::Redirects::Never,
        |status, b| {
            if status == 200
                && let Err(e) = feed(b)
            {
                err = Some(e);
                return Err(std::io::Error::other(e));
            }
            Ok(())
        },
    )
    .map_err(|_| err.unwrap_or(network()))?;
    match reply.status {
        200 => Ok(()),
        401 | 403 => Err(login()),
        429 => Err(quota_error()),
        _ => Err(failed()),
    }
}

mod mcp;
mod workspace;
pub use mcp::run_settings as run_mcp_settings;

fn claude_permissions(c: &ChatConfig, servers: &[String]) -> Vec<String> {
    let mut allow = Vec::new();
    let mut deny = if servers.is_empty() { vec!["mcp__*"] } else { vec![] };
    for (enabled, tools) in [
        (c.read_files, &["Read", "Grep", "Glob"][..]),
        (c.use_web, &["WebFetch", "WebSearch"]),
        (c.edit_files, &["Edit", "Write"]),
        (c.run_commands, &["Bash"]),
    ] {
        let target = if enabled { &mut allow } else { &mut deny };
        target.extend_from_slice(tools);
    }
    let mut args = vec![
        "--permission-mode".into(), "dontAsk".into(),
        "--tools".into(), allow.join(","),
    ];
    if !deny.is_empty() {
        args.extend(["--disallowedTools".into(), deny.join(",")]);
    }
    let mut grants: Vec<String> = allow.into_iter().map(String::from).collect();
    grants.extend(servers.iter().map(|name| format!("mcp__{name}__*")));
    if !grants.is_empty() {
        args.extend(["--allowedTools".into(), grants.join(",")]);
    }
    args
}

#[test]
fn mcp_allow_list_only_grants_selected_servers() {
    let args = claude_permissions(&ChatConfig::default(), &["docs".into()]);
    assert!(args.windows(2).any(|a| a == ["--allowedTools", "mcp__docs__*"]));
    assert!(args.windows(2).any(|a| a == ["--tools", ""]));
}

#[test]
fn ask_ai_all_permission_combinations() {
    for bits in 0..16 {
        let c = ChatConfig {
            read_files: bits & 1 != 0,
            use_web: bits & 2 != 0,
            edit_files: bits & 4 != 0,
            run_commands: bits & 8 != 0,
            ..Default::default()
        };
        let args = claude_permissions(&c, &[]);
        let value = |flag: &str| args.windows(2).find(|a| a[0] == flag).map_or("", |a| a[1].as_str());
        assert_eq!(value("--permission-mode"), "dontAsk");
        assert_eq!(value("--allowedTools"), value("--tools"));
        for (tool, on) in [("Read", c.read_files), ("Grep", c.read_files), ("Glob", c.read_files),
            ("WebFetch", c.use_web), ("WebSearch", c.use_web), ("Edit", c.edit_files),
            ("Write", c.edit_files), ("Bash", c.run_commands), ("mcp__*", false)] {
            assert_eq!(value("--tools").split(',').any(|v| v == tool), on);
            assert_eq!(value("--disallowedTools").split(',').any(|v| v == tool), !on);
        }
    }
}

fn cli(
    c: &ChatConfig,
    req: &Request,
    stop: &AtomicBool,
    feed: &mut impl FnMut(&[u8]) -> Result<()>,
) -> Result<()> {
    let source = c.provider;
    let model = c.cli_model().trim();
    if !model.is_empty() {
        pilune_core::ask::valid_cli_model_name(model)?;
        if source == Provider::ClaudeCode && !pilune_core::ask::CLAUDE_CODE_MODELS.contains(&model) {
            return Err(failed());
        }
    }
    let (tool, args): (&str, &[&str]) = if source == Provider::ClaudeCode {
        (
            "claude",
            &[
                "-p",
                "--verbose",
                "--output-format",
                "stream-json",
                "--include-partial-messages",
                "--no-session-persistence",
                "--strict-mcp-config",
                "--setting-sources",
                "",
                "--disable-slash-commands",
                "--system-prompt",
                "Answer only the last user message.",
            ],
        )
    } else {
        (
            "codex",
            &[
                "exec",
                "--json",
                "--ephemeral",
                "--ignore-user-config",
                "--no-read-memories",
                "--no-subagents",
                "--skip-git-repo-check",
                "--sandbox",
                "read-only",
                "--web-search",
                "disabled",
                "--disable",
                "shell_tool",
                "--disable",
                "unified_exec",
                "--disable",
                "view_image",
                "--disable",
                "image_generation",
                "--disable",
                "hooks",
                "--disable",
                "plugins",
                "--disable",
                "multi_agent",
                "--disable",
                "multi_agent_v2",
                "--disable",
                "apps",
            ],
        )
    };
    let profile = if source == Provider::ClaudeCode && !c.mcp_profile.trim().is_empty() {
        mcp::prepare(c, &mcp::load()?, &mcp::secret)?
    } else {
        mcp::Mcp::default()
    };
    let permissions;
    let mut args = args.to_vec();
    if source == Provider::ClaudeCode {
        permissions = claude_permissions(c, &profile.names);
        if !profile.names.is_empty() {
            args.extend(["--mcp-config", profile.json.as_str()]);
        }
        args.extend(permissions.iter().map(String::as_str));
    }
    if !model.is_empty() {
        args.extend(["--model", model]);
    }
    if source == Provider::Codex {
        args.push("-");
    }
    let path = quota::find(tool).ok_or(t!("Không tìm thấy chương trình AI đã chọn trên máy.", "Selected AI tool not found"))?;
    let claude = source == Provider::ClaudeCode;
    let tools = claude && (c.read_files || c.edit_files || c.use_web || c.run_commands);
    if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("cmd")) {
        if tools || !profile.names.is_empty() {
            return Err(t!("Hãy dùng bản Claude Code .exe để cấp quyền.", "Use the native Claude Code executable for tools."));
        }
        if path.to_str().is_none_or(|s| s.contains(['%', '!', '^', '&', '|', '<', '>', '"', '\r', '\n'])) {
            return Err(failed());
        }
    }
    let folder = if claude && (c.read_files || c.edit_files || c.run_commands) { c.folder.trim() } else { "" };
    let dir = workspace::Directory::open(folder)?;
    let job = quota::job().ok_or(failed())?;
    if stop.load(Ordering::Acquire) {
        return Err(failed());
    }
    let mut command = Command::new(path);
    if claude {
        command.envs(profile.env.iter().map(|(k, v)| (k, v)))
            .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
            .env("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1")
            .env_remove("CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD")
            .env_remove("ANTHROPIC_AUTH_TOKEN");
    }
    let mut child = command
        .args(args)
        .current_dir(&dir.path)
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("OPENAI_API_KEY")
        .env_remove("CODEX_API_KEY")
        .creation_flags((CREATE_SUSPENDED | CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS).0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| failed())?;
    if quota::attach(&job, &child).is_none() {
        let _ = child.kill();
        let _ = child.wait();
        return Err(failed());
    }
    // Discard raw diagnostics, retaining only a translated error category.
    let stderr = child.stderr.take().ok_or(failed())?;
    let (errors, diagnostic) = mpsc::sync_channel(1);
    worker::aside(move || {
        let mut bytes = Vec::new();
        let _ = stderr.take(16_384).read_to_end(&mut bytes);
        let _ = errors.send(reason(&String::from_utf8_lossy(&bytes)));
    });
    let mut stdin = child.stdin.take().ok_or(failed())?;
    let mut stdout = child.stdout.take().ok_or(failed())?;
    let input = format!(
        "Answer the last user message in this JSON conversation.{}\n{}",
        if claude { "" } else { " Do not use tools." },
        Value::Array(messages(req))
    );
    worker::aside(move || {
        let _ = stdin.write_all(input.as_bytes());
    });
    let (tx, rx) = mpsc::sync_channel(8);
    worker::aside(move || {
        let mut b = [0; 8192];
        while let Ok(n) = stdout.read(&mut b) {
            if n == 0 || tx.send(b[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let start = Instant::now();
    loop {
        if stop.load(Ordering::Acquire) || start.elapsed() >= TIMEOUT {
            return Err(network());
        }
        match rx.recv_timeout(TICK) {
            Ok(bytes) => feed(&bytes)?,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                if let Some(status) = child.try_wait().map_err(|_| failed())? {
                    return if status.success() {
                        Ok(())
                    } else {
                        Err(diagnostic.recv_timeout(TICK).unwrap_or_else(|_| failed()))
                    };
                }
                std::thread::sleep(TICK);
            }
        }
    }
}

#[test]
fn ask_ai_job_closes_both_fake_processes() {
    use std::io::{BufRead, BufReader};
    const STAGE: &str = "PILUNE_ASK_FAKE_STAGE";
    let fake = |stage: &str| {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "ask::ask_ai_job_closes_both_fake_processes", "--nocapture"])
            .env(STAGE, stage);
        cmd
    };
    match std::env::var(STAGE).as_deref() {
        Ok("leaf") => {
            println!("leaf-ready");
            std::io::stdout().flush().unwrap();
            std::thread::sleep(Duration::from_secs(12));
            return;
        }
        Ok("parent") => {
            fake("leaf").creation_flags(CREATE_NO_WINDOW.0).status().unwrap();
            return;
        }
        _ => {}
    }
    let job = quota::job().unwrap();
    let mut child = fake("parent")
        .creation_flags((CREATE_NO_WINDOW | CREATE_SUSPENDED).0)
        .stdout(Stdio::piped()).spawn().unwrap();
    if quota::attach(&job, &child).is_none() {
        let _ = child.kill();
        let _ = child.wait();
        panic!("cannot attach fake process");
    }
    let pipe = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(pipe).lines().map_while(std::result::Result::ok) {
            if line.contains("leaf-ready") {
                tx.send(true).unwrap();
            }
        }
        // The inherited pipe closes only once the grandchild has exited too.
        tx.send(false).unwrap();
    });
    assert!(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    drop(job);
    assert!(!rx.recv_timeout(Duration::from_secs(3)).unwrap());
    // KILL_ON_JOB_CLOSE can return exit code zero. Both processes must
    // have exited before the leaf's normal twelve-second lifetime.
    let deadline = Instant::now() + Duration::from_secs(2);
    while child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "fake parent is still running");
        std::thread::sleep(TICK);
    }
    let _ = child.wait().unwrap();
    reader.join().unwrap();
}

#[test]
fn ask_ai_errors_are_bounded_and_private() {
    let mut d = Decoder::default();
    let data = b"{\"type\":\"error\",\"message\":\"not logged in: fake-secret\"}\n";
    assert_eq!(d.feed(data, &mut |_| panic!()), Err(login()));
    assert_eq!(Decoder::default().feed(&vec![0; LIMIT + 1], &mut |_| panic!()), Err(long()));
}

#[test]
fn chunks() {
    for line in [
        r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"text":"Việt"}}}"#,
        r#"{"type":"item.completed","item":{"type":"agent_message","text":"Việt"}}"#,
        r#"data: {"type":"content_block_delta","delta":{"text":"Việt"}}"#,
        r#"data: {"choices":[{"delta":{"content":"Việt"}}]}"#,
    ] {
        let data = format!("{line}\r\n");
        for i in 0..data.len() {
            let mut d = Decoder::default();
            let mut answer = String::new();
            for b in [&data.as_bytes()[..i], &data.as_bytes()[i..]] {
                d.feed(b, &mut |t| answer.push_str(t)).unwrap();
            }
            assert_eq!(answer, "Việt");
        }
    }
}

#[test]
#[ignore = "Gửi một câu ngắn cho mỗi CLI đã đăng nhập"]
fn live_pair() {
    let mut results = vec![];
    for source in [Provider::ClaudeCode, Provider::Codex] {
        let mut decoder = Decoder::default();
        let mut text = String::new();
        let r = cli(
            &ChatConfig { provider: source, ..Default::default() },
            &Request {
                id: 1,
                messages: vec![(true, "Reply only OK.".into())],
            },
            &AtomicBool::new(false),
            &mut |b| decoder.feed(b, &mut |s| text.push_str(s)),
        );
        results.push((source, r, text.trim() == "OK"));
    }
    assert!(
        results.iter().all(|(_, r, ok)| r.is_ok() && *ok),
        "{results:?}"
    );
}
