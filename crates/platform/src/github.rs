//! PR, CI và số đóng góp trên GitHub, qua lệnh `gh` người dùng đã đăng nhập.

use std::cmp::Reverse;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::thread;
use std::time::{Duration, Instant};

use pilune_core::data::{Ci, GitHub, GitHubState, Pull, Unix};
use pilune_core::msg::{Emit, Event};
use serde_json::Value;
use windows::Win32::System::Threading::CREATE_NEW_CONSOLE;

use crate::repos::{find_in_path, run_hidden_output};
use crate::tokens::{now_unix, parse_iso_unix};
use crate::worker::{PollHandle, Worker};

const GH_TIMEOUT: Duration = Duration::from_secs(20);
const POLL_SECS: u64 = 300;
const MAX_BACKOFF_SECS: u64 = 1_800;
const LOOK_STALE: Duration = Duration::from_secs(60);
/// Kiểm tra hẹn chạy mỗi 30 giây trên nhịp 2 giây chung.
const CHECK_TICKS: u32 = 15;
/// Giữ 27 tuần (189 ngày) để luôn đủ 26 tuần đầy đủ tính từ thứ hai.
const MAX_CONTRIB_DAYS: usize = 27 * 7;

const QUERY: &str = "\
query { \
  reviews: search(query: \"is:open is:pr review-requested:@me sort:updated-desc\", type: ISSUE, first: 10) { \
    nodes { ... on PullRequest { \
      url number title headRefName updatedAt repository { name } \
      commits(last: 1) { nodes { commit { statusCheckRollup { state contexts(first: 100) { \
        nodes { __typename ... on CheckRun { conclusion status } ... on StatusContext { state } } \
      } } } } } \
    } } \
  } \
  mine: search(query: \"is:open is:pr author:@me sort:updated-desc\", type: ISSUE, first: 10) { \
    nodes { ... on PullRequest { \
      url number title headRefName updatedAt repository { name } \
      commits(last: 1) { nodes { commit { statusCheckRollup { state contexts(first: 100) { \
        nodes { __typename ... on CheckRun { conclusion status } ... on StatusContext { state } } \
      } } } } } \
    } } \
  } \
  viewer { contributionsCollection { contributionCalendar { weeks { contributionDays { date contributionCount } } } } } \
}";

struct State {
    exe: PathBuf,
    emit: Emit,
    running: bool,
    failures: u32,
    next_due: Instant,
    last_attempt: Option<Instant>,
    last_ok: Option<GitHub>,
    last_sent: Option<GitHub>,
}

pub struct GitHubSource {
    state: Option<Arc<Mutex<State>>>,
    _poll: Option<PollHandle>,
}

impl GitHubSource {
    pub fn start(worker: &Worker, on: bool, emit: Emit) -> Self {
        let exe = on.then(|| find_in_path("gh", &["exe", "cmd"])).flatten();
        let Some(exe) = exe else {
            emit(Event::GitHub(None));
            return Self { state: None, _poll: None };
        };

        let state = Arc::new(Mutex::new(State {
            exe,
            emit,
            running: false,
            failures: 0,
            next_due: Instant::now(),
            last_attempt: None,
            last_ok: None,
            last_sent: None,
        }));
        let weak = Arc::downgrade(&state);
        let poll = worker.every(CHECK_TICKS, move || maybe_fetch(&weak, false));
        Self { state: Some(state), _poll: Some(poll) }
    }

    /// Thẻ GitHub vừa mở hoặc đóng.
    pub fn look(&self, open: bool) {
        if open && let Some(state) = &self.state {
            maybe_fetch(&Arc::downgrade(state), true);
        }
    }
}

/// Mở cửa sổ dòng lệnh chạy `gh auth login`: người dùng đăng nhập trên trình duyệt, xong thì đọc lại ngay.
impl GitHubSource {
    pub fn login(&self) {
        let Some(state) = &self.state else { return };
        let (exe, weak) = (state.lock().unwrap().exe.clone(), Arc::downgrade(state));
        let _ = thread::Builder::new().name("github-sign-in".into()).spawn(move || {
            let done = std::process::Command::new(exe)
                .args(["auth", "login", "--hostname", "github.com", "--git-protocol", "https", "--web"])
                .creation_flags(CREATE_NEW_CONSOLE.0)
                .status();
            if done.is_ok_and(|s| s.success()) && let Some(state) = weak.upgrade() {
                state.lock().unwrap().last_attempt = None;
                maybe_fetch(&weak, true);
            }
        });
    }
}

fn maybe_fetch(weak: &Weak<Mutex<State>>, from_look: bool) {
    let Some(arc) = weak.upgrade() else { return };
    let exe = {
        let mut st = arc.lock().unwrap();
        if st.running {
            return;
        }
        let now = Instant::now();
        let due = if from_look {
            st.last_attempt.is_none_or(|t| now.saturating_duration_since(t) >= LOOK_STALE)
        } else {
            now >= st.next_due
        };
        if !due {
            return;
        }
        st.running = true;
        st.exe.clone()
    };

    let weak = Arc::downgrade(&arc);
    let spawned = thread::Builder::new().name("github".into()).spawn(move || {
        let cancel = || weak.strong_count() == 0;
        let outcome = fetch_with_exe(&exe, GH_TIMEOUT, now_unix(), Some(&cancel));
        let Some(arc) = weak.upgrade() else { return };
        let to_send = {
            let mut st = arc.lock().unwrap();
            st.running = false;
            st.last_attempt = Some(Instant::now());
            apply_outcome(&mut st, outcome)
        };
        if let Some((emit, gh)) = to_send {
            emit(Event::GitHub(Some(gh)));
        }
    });
    if spawned.is_err() {
        arc.lock().unwrap().running = false;
    }
}

fn apply_outcome(st: &mut State, outcome: FetchOutcome) -> Option<(Emit, GitHub)> {
    let next = match outcome {
        FetchOutcome::Ok(gh) => {
            st.failures = 0;
            st.next_due = Instant::now() + backoff(0);
            st.last_ok = Some(gh.clone());
            gh
        }
        FetchOutcome::LoggedOut => {
            st.failures = st.failures.saturating_add(1);
            st.next_due = Instant::now() + backoff(st.failures);
            st.last_ok = None;
            GitHub {
                state: GitHubState::LoggedOut,
                read_at: 0,
                reviews: vec![],
                mine: vec![],
                days: vec![], last_day: None,
            }
        }
        FetchOutcome::Unreadable => {
            st.failures = st.failures.saturating_add(1);
            st.next_due = Instant::now() + backoff(st.failures);
            match &st.last_ok {
                Some(prev) => GitHub { state: GitHubState::Unreadable, ..prev.clone() },
                None => GitHub {
                    state: GitHubState::Unreadable,
                    read_at: 0,
                    reviews: vec![],
                    mine: vec![],
                    days: vec![], last_day: None,
                },
            }
        }
    };

    // Chỉ gửi khi trạng thái hoặc dữ liệu hiển thị thay đổi.
    if st.last_sent.as_ref().is_some_and(|prev| same_visible(prev, &next)) {
        return None;
    }
    st.last_sent = Some(next.clone());
    Some((st.emit.clone(), next))
}

fn same_visible(a: &GitHub, b: &GitHub) -> bool {
    a.state == b.state
        && a.reviews == b.reviews
        && a.mine == b.mine
        && a.days == b.days
        && a.last_day == b.last_day
        && (a.state == GitHubState::Ok || a.read_at == b.read_at)
}

fn backoff(failures: u32) -> Duration {
    Duration::from_secs((POLL_SECS << failures.min(4)).min(MAX_BACKOFF_SECS))
}

#[derive(Debug, PartialEq, Eq)]
enum FetchOutcome {
    Ok(GitHub),
    LoggedOut,
    Unreadable,
}

fn fetch_with_exe(
    exe: &Path,
    timeout: Duration,
    now: Unix,
    cancel: Option<&dyn Fn() -> bool>,
) -> FetchOutcome {
    let query_arg = format!("query={QUERY}");
    let Some(out) = run_hidden_output(
        exe,
        &["api", "graphql", "-f", &query_arg],
        None,
        &[],
        timeout,
        cancel,
    ) else {
        return FetchOutcome::Unreadable;
    };
    classify_output(out.code, &out.stdout, &out.stderr, now)
}

fn classify_output(code: Option<i32>, stdout: &[u8], stderr: &[u8], now: Unix) -> FetchOutcome {
    if code == Some(4) {
        return FetchOutcome::LoggedOut;
    }
    if code != Some(0) {
        let err_text = String::from_utf8_lossy(stderr);
        let out_text = String::from_utf8_lossy(stdout);
        return if is_auth_error(&err_text) || is_auth_error(&out_text) {
            FetchOutcome::LoggedOut
        } else {
            FetchOutcome::Unreadable
        };
    }
    parse_graphql(&String::from_utf8_lossy(stdout), now)
}

fn is_auth_error(msg: &str) -> bool {
    let low = msg.to_ascii_lowercase();
    [
        "gh auth login",
        "not logged",
        "bad credentials",
        "http 401",
        "unauthorized",
        "authentication failed",
        "requires authentication",
        "invalid token",
        "token expired",
    ]
    .iter()
    .any(|p| low.contains(p))
}

// ---- Đọc JSON GraphQL ----

fn parse_graphql(json: &str, now: Unix) -> FetchOutcome {
    let Ok(root) = serde_json::from_str::<Value>(json) else {
        return FetchOutcome::Unreadable;
    };
    let data = root.get("data").and_then(Value::as_object);
    let usable = data.is_some_and(|d| {
        d.get("viewer").is_some_and(|v| !v.is_null())
            || d.get("reviews").is_some_and(|v| !v.is_null())
            || d.get("mine").is_some_and(|v| !v.is_null())
    });
    if !usable {
        let auth = root
            .get("errors")
            .and_then(Value::as_array)
            .is_some_and(|errs| {
                errs.iter().any(|e| {
                    e.get("message").and_then(Value::as_str).is_some_and(is_auth_error)
                        || e.get("type")
                            .and_then(Value::as_str)
                            .is_some_and(|t| t.eq_ignore_ascii_case("UNAUTHORIZED"))
                })
            });
        return if auth { FetchOutcome::LoggedOut } else { FetchOutcome::Unreadable };
    }
    let data = data.unwrap();
    let reviews = parse_pulls(data.get("reviews"));
    let mine = parse_pulls(data.get("mine"));
    let entries = data.get("viewer")
        .and_then(|v| v.pointer("/contributionsCollection/contributionCalendar/weeks"))
        .and_then(Value::as_array).into_iter().flatten()
        .filter_map(|w| w.get("contributionDays").and_then(Value::as_array)).flatten();
    let (days, last_day) = contribution_days(entries);
    FetchOutcome::Ok(GitHub { state: GitHubState::Ok, read_at: now, reviews, mine, days, last_day })
}

// GitHub trả ngày lịch chứ không phải mốc UTC. Không dịch ngày theo giờ chạy gh.
fn contribution_days<'a>(entries: impl Iterator<Item = &'a Value>) -> (Vec<u32>, Option<i64>) {
    use pilune_core::widget::time::{date_of, day_number};
    let mut dated = Vec::new();
    for entry in entries {
        let Some(date) = entry["date"].as_str() else { continue };
        let mut parts = date.split('-');
        let (Some(y), Some(m), Some(d)) = (parts.next(), parts.next(), parts.next()) else { continue };
        let (Ok(y), Ok(m), Ok(d)) = (y.parse(), m.parse(), d.parse()) else { continue };
        let day = day_number(y, m, d);
        if date_of(day) == (y, m, d) {
            dated.push((day, entry["contributionCount"].as_u64().unwrap_or(0) as u32));
        }
    }
    let Some(last) = dated.iter().map(|e| e.0).max() else { return (vec![], None) };
    let first = dated.iter().map(|e| e.0).min().unwrap().max(last - MAX_CONTRIB_DAYS as i64 + 1);
    let mut days = vec![0; (last - first + 1) as usize];
    for (date, count) in dated {
        if date >= first { days[(date - first) as usize] = count; }
    }
    (days, Some(last))
}

fn parse_pulls(search: Option<&Value>) -> Vec<Pull> {
    let Some(nodes) = search.and_then(|s| s.get("nodes")).and_then(Value::as_array) else {
        return vec![];
    };
    let mut list: Vec<Pull> = nodes
        .iter()
        .filter_map(|p| {
            let url = p.get("url")?.as_str()?.to_string();
            let number = p.get("number")?.as_u64()? as u32;
            let ci = p
                .pointer("/commits/nodes")
                .and_then(Value::as_array)
                .and_then(|arr| arr.iter().rev().find(|n| !n.is_null()))
                .and_then(|n| n.pointer("/commit/statusCheckRollup"))
                .filter(|r| !r.is_null())
                .map_or(Ci::None, parse_ci);
            Some(Pull {
                url,
                repo: p.pointer("/repository/name").and_then(Value::as_str).unwrap_or("").into(),
                number,
                title: p.get("title").and_then(Value::as_str).unwrap_or("").into(),
                branch: p.get("headRefName").and_then(Value::as_str).unwrap_or("").into(),
                updated: p.get("updatedAt").and_then(Value::as_str).and_then(parse_iso_unix).unwrap_or(0),
                ci,
            })
        })
        .collect();
    list.sort_by_key(|p| Reverse(p.updated));
    list
}

fn parse_ci(rollup: &Value) -> Ci {
    let mut total = 0u32;
    let mut failed = 0u32;
    let mut running = 0u32;

    if let Some(nodes) = rollup.pointer("/contexts/nodes").and_then(Value::as_array) {
        for ctx in nodes.iter().filter(|n| !n.is_null()) {
            total += 1;
            let kind = ctx.get("__typename").and_then(Value::as_str);
            let is_status = kind == Some("StatusContext")
                || (kind.is_none() && ctx.get("state").is_some() && ctx.get("status").is_none());
            if is_status {
                match ctx.get("state").and_then(Value::as_str).unwrap_or("").to_ascii_uppercase().as_str() {
                    "ERROR" | "FAILURE" => failed += 1,
                    "PENDING" | "EXPECTED" => running += 1,
                    _ => {}
                }
            } else {
                let conclusion = ctx.get("conclusion").and_then(Value::as_str).unwrap_or("").to_ascii_uppercase();
                match conclusion.as_str() {
                    "FAILURE" | "TIMED_OUT" | "CANCELLED" | "ACTION_REQUIRED" | "STARTUP_FAILURE" => {
                        failed += 1;
                    }
                    "" => {
                        let status = ctx.get("status").and_then(Value::as_str).unwrap_or("").to_ascii_uppercase();
                        if status != "COMPLETED" {
                            running += 1;
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    if failed > 0 {
        return Ci::Failed(failed);
    }
    if running > 0 {
        return Ci::Running;
    }
    if total > 0 {
        return Ci::Passed;
    }
    match rollup.get("state").and_then(Value::as_str).unwrap_or("").to_ascii_uppercase().as_str() {
        "FAILURE" | "ERROR" => Ci::Failed(1),
        "PENDING" | "EXPECTED" => Ci::Running,
        "SUCCESS" => Ci::Passed,
        _ => Ci::None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    use std::sync::mpsc;

    fn pr_json(repo: &str, num: u32, updated: &str, rollup: Value) -> Value {
        json!({
            "url": format!("https://github.com/org/{repo}/pull/{num}"),
            "number": num,
            "title": format!("PR {num}"),
            "headRefName": format!("feat/{num}"),
            "updatedAt": updated,
            "repository": { "name": repo },
            "commits": { "nodes": [{ "commit": { "statusCheckRollup": rollup } }] }
        })
    }

    #[test]
    fn calendar_uses_explicit_dates_across_new_year() {
        let entries = [
            json!({"date":"2027-01-02","contributionCount":3}),
            json!({"date":"2026-12-31","contributionCount":7}),
        ];
        let (days, end) = contribution_days(entries.iter());
        assert_eq!(end, Some(pilune_core::widget::time::day_number(2027, 1, 2)));
        assert_eq!(days, [7, 0, 3]);
    }

    #[test]
    fn parses_graphql_with_all_check_types_and_contributions() {
        let weeks: Vec<_> = (0..28u32)
            .map(|w| {
                let days: Vec<_> = (0..7u32).map(|d| {
                    let (y, m, day) = pilune_core::widget::time::date_of(i64::from(w * 7 + d));
                    json!({ "date": format!("{y}-{m:02}-{day:02}"), "contributionCount": w * 7 + d })
                }).collect();
                json!({ "contributionDays": days })
            })
            .collect();

        let running_rollup = json!({
            "state": "PENDING",
            "contexts": { "nodes": [
                { "__typename": "CheckRun", "status": "IN_PROGRESS", "conclusion": null },
                { "__typename": "CheckRun", "status": "COMPLETED", "conclusion": "SUCCESS" }
            ] }
        });
        let passed_rollup = json!({
            "state": "SUCCESS",
            "contexts": { "nodes": [
                { "__typename": "CheckRun", "status": "COMPLETED", "conclusion": "SUCCESS" },
                { "__typename": "CheckRun", "status": "COMPLETED", "conclusion": "NEUTRAL" },
                { "__typename": "CheckRun", "status": "COMPLETED", "conclusion": "SKIPPED" },
                { "__typename": "StatusContext", "state": "SUCCESS" }
            ] }
        });
        let failed_rollup = json!({
            "state": "FAILURE",
            "contexts": { "nodes": [
                { "__typename": "CheckRun", "status": "COMPLETED", "conclusion": "FAILURE" },
                { "__typename": "CheckRun", "status": "COMPLETED", "conclusion": "TIMED_OUT" },
                { "__typename": "CheckRun", "status": "COMPLETED", "conclusion": "CANCELLED" },
                { "__typename": "CheckRun", "status": "COMPLETED", "conclusion": "ACTION_REQUIRED" },
                { "__typename": "StatusContext", "state": "ERROR" },
                { "__typename": "StatusContext", "state": "FAILURE" },
                { "__typename": "CheckRun", "status": "COMPLETED", "conclusion": "SUCCESS" }
            ] }
        });
        let state_only_err = json!({ "state": "ERROR", "contexts": { "nodes": [] } });

        let sample = json!({
            "data": {
                "reviews": { "nodes": [
                    null,
                    pr_json("web", 10, "2026-12-24T09:00:00Z", running_rollup),
                    pr_json("web", 11, "2026-12-24T10:00:00Z", passed_rollup)
                ] },
                "mine": { "nodes": [
                    pr_json("api", 88, "2026-12-24T11:00:00Z", failed_rollup),
                    pr_json("api", 89, "2026-12-24T08:00:00Z", Value::Null),
                    pr_json("api", 90, "2026-12-24T07:00:00Z", state_only_err)
                ] },
                "viewer": { "contributionsCollection": { "contributionCalendar": { "weeks": weeks } } }
            }
        });

        let FetchOutcome::Ok(gh) = parse_graphql(&sample.to_string(), 1_798_110_000) else {
            panic!("phải đọc được GraphQL hợp lệ");
        };
        assert_eq!((gh.state, gh.read_at), (GitHubState::Ok, 1_798_110_000));
        assert_eq!(gh.reviews.len(), 2);
        assert_eq!((gh.reviews[0].number, gh.reviews[0].repo.as_str(), gh.reviews[0].ci), (11, "web", Ci::Passed));
        assert_eq!((gh.reviews[1].number, gh.reviews[1].ci), (10, Ci::Running));
        assert_eq!(gh.mine.len(), 3);
        assert_eq!((gh.mine[0].ci, gh.mine[1].ci, gh.mine[2].ci), (Ci::Failed(6), Ci::None, Ci::Failed(1)));
        assert!((182..=189).contains(&gh.days.len()));
        assert_eq!(gh.days.last().copied(), Some(28 * 7 - 1));
    }

    #[test]
    fn detects_logged_out_unreadable_and_backoff() {
        assert_eq!(
            classify_output(Some(4), b"", b"To get started with GitHub CLI, please run:  gh auth login\n", 100),
            FetchOutcome::LoggedOut
        );
        assert_eq!(classify_output(Some(1), b"", b"HTTP 401: Bad credentials", 100), FetchOutcome::LoggedOut);
        assert_eq!(classify_output(Some(1), b"", b"dial tcp: no such host", 100), FetchOutcome::Unreadable);
        assert_eq!(
            parse_graphql(r#"{"data":{"viewer":null},"errors":[{"type":"UNAUTHORIZED","message":"Bad credentials"}]}"#, 100),
            FetchOutcome::LoggedOut
        );
        assert_eq!(
            [0, 1, 2, 3, 10].map(|n| backoff(n).as_secs()),
            [300, 600, 1200, 1800, 1800]
        );

        let mut st = State {
            exe: PathBuf::from("gh"),
            emit: Arc::new(|_| {}),
            running: false,
            failures: 0,
            next_due: Instant::now(),
            last_attempt: None,
            last_ok: None,
            last_sent: None,
        };
        let ok = GitHub { state: GitHubState::Ok, read_at: 1000, reviews: vec![], mine: vec![], days: vec![1, 2, 3], last_day: None };
        assert!(apply_outcome(&mut st, FetchOutcome::Ok(ok.clone())).is_some());
        assert!(apply_outcome(&mut st, FetchOutcome::Ok(GitHub { read_at: 1300, ..ok })).is_none());
        let (_, unread) = apply_outcome(&mut st, FetchOutcome::Unreadable).expect("phải gửi Unreadable");
        assert_eq!((unread.state, unread.read_at, unread.days), (GitHubState::Unreadable, 1300, vec![1, 2, 3]));
        assert!(apply_outcome(&mut st, FetchOutcome::Unreadable).is_none());
    }

    #[test]
    fn disabled_source_emits_none_once() {
        let worker = Worker::start();
        let (tx, rx) = mpsc::channel();
        let src = GitHubSource::start(&worker, false, Arc::new(move |ev| { let _ = tx.send(ev); }));
        assert!(matches!(rx.recv_timeout(Duration::from_secs(1)), Ok(Event::GitHub(None))));
        src.look(true);
        assert!(rx.recv_timeout(Duration::from_millis(150)).is_err());
    }

    #[test]
    fn fake_gh_script_logged_out() {
        let dir = std::env::temp_dir().join(format!("pilune-gh-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("gh.cmd");
        fs::write(&fake, "@echo off\r\necho To get started with GitHub CLI, please run: gh auth login 1>&2\r\nexit /b 4\r\n").unwrap();
        let res = fetch_with_exe(&fake, GH_TIMEOUT, 100, None);
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(res, FetchOutcome::LoggedOut);
    }
}
