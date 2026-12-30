//! Trạng thái agent đọc từ cơ sở dữ liệu của T3 Code, chỉ đọc.

use crate::worker::{PollHandle, Worker};
use pilune_core::{
    agents::display,
    data::{Agent, AgentState},
    msg::{Emit, Event},
};
use rusqlite::{Connection, OpenFlags};
use std::{env, fs, path::Path, time::Duration};
use windows::{
    Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
    core::{HSTRING, PCWSTR, w},
};

pub struct T3 {
    _poll: PollHandle,
    dir: std::path::PathBuf,
}

impl T3 {
    pub fn start(worker: &Worker, emit: Emit) -> Option<Self> {
        let dir = env::home_dir()?.join(".t3/userdata");
        let db = dir.join("statev2.sqlite");
        if !db.is_file() {
            emit(Event::Agents(None));
            return None;
        }
        let wal = dir.join("statev2.sqlite-wal");
        let mut last = None;
        let mut previous = None;
        let mut pace = Pace::default();
        let mut reader = Reader::default();
        let poll = worker.on_bar(1, move || {
            let stamp = (stamp(&db), stamp(&wal));
            if last == Some(stamp) {
                reader = Reader::default();
                return;
            }
            if !pace.due() {
                return;
            }
            let rows = reader.read(&db);
            // Nếu SQLite đang bận, thử lại ở nhịp kế tiếp.
            if let Err(rusqlite::Error::SqliteFailure(e, _)) = &rows
                && matches!(
                    e.code,
                    rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
                )
            {
                return;
            }
            last = Some(stamp);
            pace.read(publish(&mut previous, rows.ok(), &emit));
        });
        Some(Self { dir, _poll: poll })
    }

    pub fn open(&self, thread: &str) {
        let Ok(environment) = fs::read_to_string(self.dir.join("environment-id")) else {
            return;
        };
        let Some(uri) = link(environment.trim(), thread) else {
            return;
        };
        let uri = HSTRING::from(uri);
        // SAFETY: URI UTF-16 còn sống suốt lời gọi, hai thành phần đã được kiểm tra.
        unsafe {
            ShellExecuteW(
                None,
                w!("open"),
                &uri,
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
    }
}

/// Kho của T3 đổi liên tục khi có agent chạy, mỗi lần đọc mất hàng chục mili giây.
/// Danh sách không đổi thì giãn dần tới ba nhịp, đổi thì đọc lại ngay nhịp sau.
#[derive(Default)]
struct Pace {
    skip: u32,
    same: u32,
}

impl Pace {
    fn due(&mut self) -> bool {
        let due = self.skip == 0;
        self.skip = self.skip.saturating_sub(1);
        due
    }

    fn read(&mut self, changed: bool) {
        self.same = if changed { 0 } else { (self.same + 1).min(2) };
        self.skip = self.same;
    }
}

/// Trả về `true` khi danh sách khác lần trước.
fn publish(previous: &mut Option<Option<Vec<Agent>>>, rows: Option<Vec<Agent>>, emit: &Emit) -> bool {
    let changed = previous.as_ref() != Some(&rows);
    if changed {
        *previous = Some(rows.clone());
        emit(Event::Agents(rows));
    }
    changed
}

fn link(environment: &str, id: &str) -> Option<String> {
    for part in [environment, id] {
        if part.is_empty()
            || !part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':'))
        {
            return None;
        }
    }
    Some(format!("t3code://threads/{environment}/{id}"))
}

fn stamp(path: &Path) -> Option<(std::time::SystemTime, u64)> {
    let m = path.metadata().ok()?;
    Some((m.modified().ok()?, m.len()))
}

/// Dùng lại lược đồ khi T3 ghi liên tục. Không giữ giao dịch giữa hai nhịp.
#[derive(Default)]
struct Reader(Option<(Connection, std::time::Instant)>);

impl Reader {
    fn read(&mut self, path: &Path) -> rusqlite::Result<Vec<Agent>> {
        let (db, since) = match self.0.take() {
            Some(pair) if pair.1.elapsed() < Duration::from_secs(60) => pair,
            _ => {
                let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
                db.busy_timeout(Duration::from_millis(50))?;
                // Đủ giữ các trang chỉ mục và lượt mới nhất khi T3 đang ghi liên tục.
                // Nhịp đầu tiên không có thay đổi sẽ trả cả kết nối lẫn bộ đệm.
                db.pragma_update(None, "cache_size", -1024)?;
                (db, std::time::Instant::now())
            }
        };
        let rows = query(&db)?;
        self.0 = Some((db, since));
        Ok(rows)
    }
}

fn query(db: &Connection) -> rusqlite::Result<Vec<Agent>> {
    // Dấu + giữ thứ tự kết quả nhưng cho SQLite chọn chỉ mục các phiên chưa lưu trữ.
    let mut stmt = db.prepare_cached("
    WITH pending AS (
        SELECT thread_id,kind,created_at,
               row_number() OVER(PARTITION BY thread_id ORDER BY kind,created_at) AS pos
        FROM orchestration_v2_projection_runtime_requests
        WHERE (resolved_at IS NULL OR resolved_at='') AND kind IN ('command','user_input')
    )
    SELECT t.thread_id,t.title,coalesce(j.title,''),
           coalesce(json_extract(t.payload_json,'$.modelSelection.instanceId'),r.provider,''),
           coalesce(json_extract(t.payload_json,'$.modelSelection.model'),''),
           json_extract(t.payload_json,'$.lineage.parentThreadId') IS NOT NULL,
           coalesce(p.kind,r.status),unixepoch(coalesce(p.created_at,r.completed_at,r.requested_at))
    FROM orchestration_v2_projection_threads t
    JOIN orchestration_v2_projection_runs r ON r.thread_id=t.thread_id AND r.ordinal=(
        SELECT max(ordinal) FROM orchestration_v2_projection_runs WHERE thread_id=t.thread_id)
    LEFT JOIN pending p ON p.thread_id=t.thread_id AND p.pos=1
    LEFT JOIN projection_projects j ON j.project_id=t.project_id
    WHERE t.archived_at IS NULL AND t.deleted_at IS NULL AND
        (p.kind IS NOT NULL OR r.status='running' OR
         (r.status IN ('completed','failed') AND unixepoch(r.completed_at)>=unixepoch()-1800))
    ORDER BY +t.thread_id")?;
    stmt.query_map([], |r| {
        let (tool, name) = display(&r.get::<_, String>(3)?, &r.get::<_, String>(4)?);
        let state = match r.get::<_, String>(6)?.as_str() {
            "command" => AgentState::WaitingCommand,
            "user_input" => AgentState::WaitingInput,
            "running" => AgentState::Running,
            "completed" => AgentState::Done,
            _ => AgentState::Failed,
        };
        Ok(Agent {
            id: r.get(0)?,
            title: r.get(1)?,
            project: r.get(2)?,
            tool,
            name,
            child: r.get(5)?,
            state,
            since: r.get(7)?,
        })
    })?
    .collect()
}


fn session_db() -> Option<Connection> {
    let path = env::home_dir()?.join(".t3/userdata/statev2.sqlite");
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    db.busy_timeout(Duration::from_millis(50)).ok()?;
    Some(db)
}

pub(crate) fn working_dirs() -> Option<Vec<std::path::PathBuf>> {
    let db = session_db()?;
    let mut stmt = db
        .prepare(
            "SELECT coalesce(json_extract(t.payload_json,'$.worktreePath'),
        json_extract(s.payload_json,'$.cwd')) FROM orchestration_v2_projection_threads t
        JOIN orchestration_v2_projection_runs r ON r.thread_id=t.thread_id
        LEFT JOIN orchestration_v2_projection_provider_threads p ON p.provider_thread_id=r.provider_thread_id
        LEFT JOIN orchestration_v2_projection_provider_sessions s ON s.provider_session_id=p.provider_session_id
        WHERE r.status='running'",
        )
        .ok()?;
    stmt.query_map([], |r| r.get::<_, Option<String>>(0))
        .ok()?
        .map(|r| r.ok().flatten().map(Into::into))
        .collect()
}

type Session = (String, Option<u64>, Option<u64>);
pub(crate) fn sessions() -> std::collections::HashMap<String, Session> {
    let mut result = std::collections::HashMap::new();
    let Some(db) = session_db() else { return result };
    if let Ok(mut stmt) = db.prepare(
        "SELECT t.thread_id,json_extract(p.payload_json,'$.nativeThreadRef.nativeId'),
        json_extract(p.payload_json,'$.contextUsage.usedTokens'),json_extract(p.payload_json,'$.contextUsage.maxTokens')
        FROM orchestration_v2_projection_threads t JOIN orchestration_v2_projection_provider_threads p
        ON t.active_provider_thread_id=p.provider_thread_id WHERE t.archived_at IS NULL AND t.deleted_at IS NULL",
    ) && let Ok(rows) = stmt.query_map([], |r| {
        Ok((
            r.get(0)?,
            (
                r.get(1)?,
                r.get::<_, Option<i64>>(2)?.and_then(|v| v.try_into().ok()),
                r.get::<_, Option<i64>>(3)?.and_then(|v| v.try_into().ok()),
            ),
        ))
    }) {
        result.extend(rows.flatten());
    }
    result
}

#[cfg(test)]
#[path = "../tests/agents/check.rs"]
mod tests;

#[test]
fn unchanged_agents_are_read_less_often_and_a_change_resets_the_pace() {
    let mut pace = Pace::default();
    let mut reads = 0;
    for _ in 0..30 {
        if pace.due() {
            reads += 1;
            pace.read(false);
        }
    }
    assert!((10..=11).contains(&reads), "{reads}");
    while !pace.due() {}
    pace.read(true);
    assert!(pace.due(), "vừa đổi thì đọc lại ngay nhịp sau");
}


#[test]
#[ignore]
fn perf_poll_agents() {
    let db = env::home_dir().unwrap().join(".t3/userdata/statev2.sqlite");
    let wal = db.with_file_name("statev2.sqlite-wal");
    crate::worker::measure_poll("stamp", 30, 2000, || (stamp(&db), stamp(&wal)));
    crate::worker::measure_poll("mở lại", 10, 50, || Reader::default().read(&db).unwrap());
    let mut reader = Reader::default();
    crate::worker::measure_poll("dùng lại", 10, 50, || reader.read(&db).unwrap());
}

#[test]
fn reader_sees_commits_and_releases_failed_connections() {
    let path = env::temp_dir().join(format!("pilune-agents-{}.sqlite", std::process::id()));
    assert!(!path.exists());
    let writer = Connection::open(&path).unwrap();
    writer.execute_batch("CREATE TABLE orchestration_v2_projection_runtime_requests(thread_id,kind,created_at,resolved_at);
        CREATE TABLE orchestration_v2_projection_threads(thread_id,title,payload_json,project_id,archived_at,deleted_at);
        CREATE TABLE orchestration_v2_projection_runs(thread_id,ordinal,provider,status,completed_at,requested_at);
        CREATE TABLE projection_projects(project_id,title);
        INSERT INTO orchestration_v2_projection_threads VALUES('a','a','{}',1,NULL,NULL);").unwrap();
    let mut reader = Reader::default();
    assert!(reader.read(&path).unwrap().is_empty());
    let (db, since) = reader.0.as_ref().unwrap();
    let since = *since;
    assert!(db.is_autocommit() && db.execute("DELETE FROM projection_projects", []).is_err());
    writer.execute_batch("INSERT INTO orchestration_v2_projection_runs VALUES('a',1,'codex','running',NULL,'2026-01-01');").unwrap();
    assert_eq!(reader.read(&path).unwrap().len(), 1);
    assert_eq!(reader.0.as_ref().unwrap().1, since);
    writer.execute_batch("DROP TABLE projection_projects").unwrap();
    assert!(reader.read(&path).is_err() && reader.0.is_none());
    drop(writer);
    fs::remove_file(path).unwrap();
}
