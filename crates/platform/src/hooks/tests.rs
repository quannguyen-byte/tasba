use super::*;
use std::{fs, thread};

fn temp(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pilune-hook-{label}-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    dir
}

#[test]
fn round_trip() {
    let root = temp("round");
    let cases = [
        None,
        Some(""),
        Some("{}"),
        Some("{\r\n  \"hooks\": {},\r\n \"note\":\"ghi chú\"\r\n}"),
        Some(
            "{\r\n// ghi chú\r\n\"hooks\":{\"Stop\":[{\"hooks\":[{\"command\":\"other\",\"type\":\"command\"}]}],\"PermissionRequest\":[]}\r\n}",
        ),
    ];
    for (i, source) in cases.into_iter().enumerate() {
        let path = root.join(format!("{i}.json"));
        if let Some(s) = source {
            fs::write(&path, s).unwrap();
        }
        for exe in [
            r"C:\a b\tasba.exe",
            r"C:\a b\tasba.exe",
            r"C:\new\tasba.exe",
        ] {
            assert!(config::update(&path, "claude", exe, Some(true)).unwrap());
            let s = fs::read_to_string(&path).unwrap();
            assert_eq!(s.matches("--hook").count(), EVENTS.len());
            assert!(s.contains(if exe.contains("new") { "new" } else { "a b" }));
        }
        assert!(!config::update(&path, "claude", "x", Some(false)).unwrap());
        assert!(fs::read_to_string(&path).ok().as_deref() == source);
        if source.is_some() {
            assert!(
                fs::read_to_string(path.with_extension("json.pilune-old"))
                    .ok()
                    .as_deref()
                    == source
            );
        }
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn malformed() {
    let root = temp("bad");
    let path = root.join("hooks.json");
    fs::write(&path, "{").unwrap();
    assert!(config::update(&path, "codex", "x", Some(true)).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "{");
    fs::remove_dir_all(root).unwrap();
}

fn sample(id: &str, event: &str) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({"session_id":id,"cwd":"C:/demo","hook_event_name":event,"prompt":"private"})).unwrap()
}

#[test]
fn payloads() {
    for tool in ["claude", "codex"] {
        for (event, state) in [
            ("UserPromptSubmit", AgentState::Running),
            ("PermissionRequest", AgentState::WaitingCommand),
            ("Stop", AgentState::Done),
        ] {
            let msg = message(tool, &sample("1", event)).unwrap();
            assert!(!String::from_utf8_lossy(&msg).contains("private"));
            let a = agent(&msg, 10).unwrap();
            assert_eq!(a.id, format!("{tool}:1"));
            assert_eq!(a.title, "demo");
            assert_eq!(a.state, state);
        }
    }
}

#[test]
fn two_clients() {
    const LIMIT: Duration = Duration::from_secs(2);
    let name = pipe::test_name("pair");
    let (tx, rx) = mpsc::channel();
    let (busy, retry) = mpsc::channel();
    let mut first = true;
    let _server = pipe::listen(&name, move |bytes| {
        // Giữ kết nối đầu đến khi bên kia thực sự phải thử mở lại pipe.
        if first {
            first = false;
            retry.recv_timeout(LIMIT).expect("client did not retry a busy pipe");
        }
        tx.send(agent(bytes, 1).unwrap().id).unwrap()
    })
    .unwrap();
    thread::scope(|s| {
        let (a, wait_a) = mpsc::channel();
        let (b, wait_b) = mpsc::channel();
        for (id, ready, peer) in [("a", a, wait_b), ("b", b, wait_a)] {
            let name = &name;
            let mut notify = Some(busy.clone());
            s.spawn(move || {
                let mut ready = Some(ready);
                let start = std::time::Instant::now();
                pipe::send_while(name, "codex", sample(id, "Stop").as_slice(), || {
                    // Cả hai đã qua WaitNamedPipe trước khi một bên mở kết nối.
                    if let Some(tx) = ready.take() {
                        tx.send(()).unwrap();
                        peer.recv_timeout(LIMIT).expect("peer did not reach open");
                    } else if let Some(tx) = notify.take() {
                        tx.send(()).unwrap();
                    }
                    start.elapsed() < LIMIT
                });
            });
        }
    });
    let mut ids = [0, 1].map(|_| rx.recv_timeout(LIMIT).unwrap());
    ids.sort();
    assert_eq!(ids, ["codex:a", "codex:b"]);
}

#[test]
fn absent() {
    // Đo hạn gửi cho recv_timeout, không tính thời gian luồng bị Windows tạm ngừng.
    let name = pipe::test_name("absent");
    let mut waited = false;
    let code = relay_wait("claude", move || Ok(name), |rx, limit| {
        waited = true;
        assert_eq!(limit, Duration::from_millis(85));
        rx.recv_timeout(Duration::from_secs(10)).expect("pipe vắng phải thoát ngay");
    });
    assert!(waited);
    assert_eq!(code, ExitCode::SUCCESS);
    struct NeverRead;
    impl std::io::Read for NeverRead {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            panic!("không được đợi stdin khi thiếu pipe");
        }
    }
    pipe::send(&pipe::test_name("absent"), "claude", NeverRead);
}

#[test]
fn expiry_and_duplicates() {
    let (tx, rx) = mpsc::channel();
    let emit: Emit = Arc::new(move |event| tx.send(event).unwrap());
    let mut st = State::default();
    st.publish(&emit, 0);
    assert!(matches!(rx.try_recv(), Ok(Event::Agents(None))));
    st.hooks.push(Hooked {
        tool: Tool::Claude,
        on: true,
    });
    let msg=message("claude",br#"{"hook_event_name":"SubagentStart","session_id":"parent","agent_id":"child","cwd":"C:/demo"}"#).unwrap();
    st.receive(agent(&msg, 1).unwrap(), &emit);
    assert!(
        matches!(rx.try_recv(),Ok(Event::Agents(Some(v))) if v[0].child && v[0].id=="claude:child")
    );
    st.receive(agent(&msg, 100).unwrap(), &emit);
    st.publish(&emit, 1899);
    assert!(rx.try_recv().is_err());
    st.publish(&emit, 1900);
    assert!(matches!(rx.try_recv(),Ok(Event::Agents(Some(v))) if v.is_empty()));
}

#[test]
fn codex_preserves_edits() {
    let root = temp("edits");
    let path = root.join("hooks.json");
    let s = r#"{"other":1,"hooks":{"Stop":[{"hooks":[{"type":"command","command":"\"other.exe\" --hook codex"}]}]}}"#;
    fs::write(&path, s).unwrap();
    assert!(config::update(&path, "codex", r"C:\old\tasba.exe", Some(true)).unwrap());
    let changed = fs::read_to_string(&path)
        .unwrap()
        .replace("other\":1", "other\":2");
    fs::write(&path, changed).unwrap();
    assert!(config::update(&path, "codex", r"C:\new\tasba.exe", None).unwrap());
    assert!(!fs::read_to_string(&path).unwrap().contains("old"));
    config::update(&path, "codex", "", Some(false)).unwrap();
    assert_eq!(
        fs::read_to_string(path).unwrap(),
        s.replace("other\":1", "other\":2")
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn disabled_only_clears_hooks() {
    let (tx, rx) = mpsc::channel();
    let hooks = Hooks::start(
        &Worker::start(),
        false,
        Arc::new(move |event| tx.send(event).unwrap()),
    );
    assert!(matches!(rx.try_recv(), Ok(Event::Hooks(items)) if items.is_empty()));
    drop(hooks);
    assert!(rx.try_recv().is_err());
}
