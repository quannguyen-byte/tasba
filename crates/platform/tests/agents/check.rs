use super::*;
use AgentState::*;
use pilune_core::data::Tool;

#[test]
fn states_and_schema() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE projection_projects(project_id,title); INSERT INTO projection_projects VALUES('p1','web-app');
 CREATE TABLE orchestration_v2_projection_threads(thread_id,title,project_id,payload_json,archived_at,deleted_at);
 CREATE TABLE orchestration_v2_projection_runs(thread_id,ordinal,status,requested_at,completed_at,provider);
 CREATE TABLE orchestration_v2_projection_runtime_requests(thread_id,kind,created_at,resolved_at);").unwrap();
    for (i, status) in ["running", "running", "running", "completed", "failed", "interrupted"]
        .iter()
        .enumerate()
    {
        let id = i.to_string();
        db.execute("INSERT INTO orchestration_v2_projection_threads VALUES(?1,'','p1',?2,NULL,NULL)",[&id[..],r#"{"lineage":{"parentThreadId":"a"},"modelSelection":{"instanceId":"codex","model":"gpt-6.3-astra"}}"#]).unwrap();
        db.execute("INSERT INTO orchestration_v2_projection_runs VALUES(?1,2,?2,datetime('now'),datetime('now'),'codex')",[&id[..],status]).unwrap();
    }
    db.execute_batch("INSERT INTO orchestration_v2_projection_runtime_requests VALUES('0','command',datetime('now'),NULL),('1','user_input',datetime('now'),NULL),('2','command',datetime('now'),datetime('now'));
 INSERT INTO orchestration_v2_projection_runs VALUES('0',1,'failed',datetime('now'),datetime('now'),'codex');").unwrap();
    let rows = query(&db).unwrap();
    assert_eq!(
        rows.iter().map(|r| r.state).collect::<Vec<_>>(),
        [WaitingCommand, WaitingInput, Running, Done, Failed]
    );
    // Người dùng tự dừng thì không báo lỗi, nên thread đó không có trong danh sách.
    assert!(rows.iter().all(|r| r.child && r.tool == Tool::Codex && r.project == "web-app"));
    db.execute_batch("ALTER TABLE orchestration_v2_projection_threads DROP COLUMN title")
        .unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let emit: Emit = std::sync::Arc::new(move |ev| tx.send(ev).unwrap());
    let mut last = None;
    publish(&mut last, Some(rows.clone()), &emit);
    publish(&mut last, Some(rows), &emit);
    publish(&mut last, query(&db).ok(), &emit);
    assert!(matches!(rx.recv().unwrap(), Event::Agents(Some(_))));
    assert!(matches!(rx.try_recv().unwrap(), Event::Agents(None)));
    assert!(rx.try_recv().is_err());
}

#[test]
fn links() {
    assert_eq!(
        link("local", "test-1").as_deref(),
        Some("t3code://threads/local/test-1")
    );
    assert!(link("local", "a/b").is_none());
}
