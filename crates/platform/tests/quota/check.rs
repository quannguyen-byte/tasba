use super::*;

#[test]
fn t3_accounts_and_cooldown() {
    assert!(t3_offline("connect ECONNREFUSED"));
    assert!(!t3_offline("invalid response"));
    let (tx, rx) = mpsc::channel();
    let old = quota::codex_session(r#"{"rate_limits":{"primary":{"used_percent":34}}}"#, 1)
        .unwrap()
        .remove(0);
    let a = Quota {
        tool: Tool::Antigravity,
        account: "a".into(),
        source: QuotaSource::T3Code,
        ..old
    };
    let b = Quota {
        account: "b".into(),
        read_at: 2,
        ..a.clone()
    };
    let quotas = Quotas::start(
        &Worker::start(),
        true,
        vec![],
        vec![a.clone(), b.clone()],
        Arc::new(move |ev| tx.send(ev).unwrap()),
    );
    let mut state = quotas.state.lock().unwrap();
    state.t3_last = Some(Instant::now());
    state.refresh_tools(Why::CardOpened);
    assert!(rx.try_recv().is_err());
    state.distribute(Ok(vec![
        Quota {
            windows: vec![],
            read_at: 3,
            state: QuotaState::NotSignedIn,
            ..b.clone()
        },
        a,
    ]));
    let events: Vec<_> = rx.try_iter().collect();
    assert_eq!(events.len(), 3);
    let Event::Quota(Tool::Antigravity, rows) = &events[2] else {
        panic!()
    };
    assert_eq!(
        rows[0],
        Quota {
            state: QuotaState::NotSignedIn,
            ..b
        }
    );
    assert_eq!(rows[1].state, QuotaState::Ok);
    let stale = failed(
        Tool::Antigravity,
        rows,
        QuotaState::Stale,
        QuotaSource::T3Code,
    );
    assert_eq!(stale.len(), 2);
    assert!(
        stale
            .iter()
            .all(|q| q.state == QuotaState::Stale && q.windows[0].used == 34)
    );
}

#[test]
fn online_tools_that_are_off_lose_their_rows_and_ask_again_when_turned_on() {
    let (tx, rx) = mpsc::channel();
    let row = |tool| Quota {
        tool,
        account: String::new(),
        plan: None,
        windows: vec![],
        source: QuotaSource::Tool,
        state: QuotaState::Ok,
        read_at: now(),
    };
    let quotas = Quotas::start(
        &Worker::start(),
        false,
        vec![Tool::CommandCode],
        vec![row(Tool::Cursor), row(Tool::CommandCode)],
        Arc::new(move |ev| tx.send(ev).unwrap()),
    );
    let mut state = quotas.state.lock().unwrap();
    state.last.insert(Tool::Cursor, Instant::now());
    state.forget_disallowed();
    let gone: Vec<_> = rx.try_iter().collect();
    assert!(matches!(gone.as_slice(), [Event::Quota(Tool::Cursor, rows)] if rows.is_empty()));
    assert!(state.known.iter().all(|q| q.tool == Tool::CommandCode));
    assert!(!state.allowed(Tool::Cursor) && state.allowed(Tool::CommandCode));
    assert!(state.due(Tool::Cursor, Why::CardOpened));
    assert!(!state.due(Tool::CommandCode, Why::CardOpened));
}

#[test]
fn codex_server() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake.cmd");
    let output = invoke(&path, &["server"], CODEX).unwrap();
    assert_eq!(quota::codex(&output, now()).unwrap()[0].windows[0].used, 17);
}

fn fake(mode: &str, cwd: &Path) -> Option<String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake.cmd");
    run(&path, &[mode], "", cwd)
}

#[test]
fn caps_output() {
    assert_eq!(LIMIT, 1024 * 1024);
    assert!(fake("flood", &env::temp_dir()).is_none());
    assert_eq!(fake("invalid", &env::temp_dir()).unwrap().trim(), "bad");
}

#[test]
fn kills_descendants() {
    let dir = empty_dir().unwrap();
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake.cmd");
    let alive = dir.join("alive");
    let mut ready = None;
    let clock = child_clock(&alive, &mut ready);
    assert!(run_for(&path, &["hang"], "", &dir, Duration::from_secs(3), clock).is_none());
    assert!((3..8).contains(&ready.unwrap().elapsed().as_secs()));
    assert!(released(&alive), "tiến trình con phải đã bị dừng");
    fs::remove_dir(dir).unwrap();
}

#[test]
fn cooldowns() {
    assert!(!due(Tool::Claude, Why::Idle, 299));
    assert!(due(Tool::Codex, Why::AgentFinished, 300));
    assert!(!due(Tool::Cursor, Why::Idle, 299));
    assert!(due(Tool::CommandCode, Why::CardOpened, 300));
    assert!(!due(Tool::Antigravity, Why::ResetPassed, 901));
    assert!(!due(Tool::Antigravity, Why::CardOpened, 600));
    assert!(due(Tool::Antigravity, Why::CardOpened, 601));
}

#[test]
fn missing_and_errors() {
    let old =
        quota::codex_session(r#"{"rate_limits":{"primary":{"used_percent":34}}}"#, 1).unwrap();
    assert!(native(Tool::Codex, None, &old, 500).is_empty());
    let rows = failed(Tool::Codex, &old, QuotaState::Unreadable, QuotaSource::Tool);
    assert_eq!(rows[0].windows, old[0].windows);
    assert_eq!(rows[0].read_at, 1);
    assert_eq!(rows[0].state, QuotaState::Unreadable);
}

/// Asks the real services with the sign-ins on this PC. Run by hand only.
#[test]
#[ignore]
fn online_tools_answer() {
    for tool in ONLINE {
        let rows = online(tool, now()).expect("the service answered");
        for q in &rows {
            println!("{tool:?} {:?}", q.windows);
        }
    }
}
