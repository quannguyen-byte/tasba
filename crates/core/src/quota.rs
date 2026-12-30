//! Đọc hạn mức AI từ kết quả dòng lệnh của từng công cụ và T3 Code.

use std::collections::HashMap;

use serde_json::Value;

use crate::data::{Quota, QuotaKind, QuotaSource, QuotaState, QuotaWindow, Tool, Unix};
use crate::t;

/// Đọc kết quả `claude -p --input-format stream-json --output-format stream-json` sau yêu cầu `get_usage`.
pub fn claude(json: &str, now: Unix) -> Result<Vec<Quota>, QuotaState> {
    let objects = parse_json_objects(json);
    if objects.is_empty() {
        return Err(plain_text_state(json));
    }

    let mut saw_not_signed_in = false;
    for obj in objects.iter().rev() {
        if let Some(resp) = obj.get("response").and_then(Value::as_object) {
            if resp.get("subtype").and_then(Value::as_str) == Some("error") {
                let err_msg = resp
                    .get("error")
                    .and_then(|v| v.as_str().or_else(|| v.get("message").and_then(Value::as_str)))
                    .unwrap_or("");
                if is_auth_error(err_msg) {
                    saw_not_signed_in = true;
                    continue;
                }
            }
            if let Some(inner) = resp.get("response").and_then(Value::as_object)
                && let Some(res) = parse_claude_payload(inner, now)
            {
                return res;
            }
        }
        if let Some(inner) = obj.as_object()
            && let Some(res) = parse_claude_payload(inner, now)
        {
            return res;
        }
    }

    Err(if saw_not_signed_in { QuotaState::NotSignedIn } else { QuotaState::Unreadable })
}

fn parse_claude_payload(obj: &serde_json::Map<String, Value>, now: Unix) -> Option<Result<Vec<Quota>, QuotaState>> {
    let available = obj.get("rate_limits_available").and_then(Value::as_bool);
    let rl = obj.get("rate_limits").and_then(Value::as_object);
    if rl.is_none() && available.is_none() {
        return None;
    }

    let plan = obj.get("subscription_type").and_then(Value::as_str).and_then(format_plan);
    let mut windows = Vec::new();
    if let Some(rl) = rl {
        if let Some(w) = rl.get("five_hour").and_then(|v| claude_window(v, QuotaKind::FiveHours)) {
            windows.push(w);
        }
        if let Some(w) = rl.get("seven_day").and_then(|v| claude_window(v, QuotaKind::Week)) {
            windows.push(w);
        }
        if windows.is_empty()
            && let Some(arr) = rl.get("limits").and_then(Value::as_array)
        {
            for item in arr {
                let Some(map) = item.as_object() else { continue };
                let kind = match (
                    map.get("kind").and_then(Value::as_str),
                    map.get("group").and_then(Value::as_str),
                ) {
                    (Some("session"), _) | (_, Some("session")) => QuotaKind::FiveHours,
                    (Some("weekly_all"), _) | (_, Some("weekly")) => QuotaKind::Week,
                    _ => continue,
                };
                let used = map
                    .get("percent")
                    .and_then(percent_u8)
                    .or_else(|| map.get("percent_precise").and_then(percent_u8));
                let Some(used) = used else { continue };
                let resets_at = map.get("resets_at").and_then(parse_unix_value);
                windows.push(QuotaWindow { kind, used, resets_at });
            }
        }
    }

    if windows.is_empty() {
        return Some(Err(if available == Some(false) {
            QuotaState::NotSignedIn
        } else {
            QuotaState::Unreadable
        }));
    }

    Some(Ok(vec![Quota {
        tool: Tool::Claude,
        account: String::new(),
        plan,
        windows,
        source: QuotaSource::Tool,
        state: QuotaState::Ok,
        read_at: now,
    }]))
}

fn claude_window(v: &Value, kind: QuotaKind) -> Option<QuotaWindow> {
    let map = v.as_object()?;
    let used = map
        .get("utilization")
        .and_then(percent_u8)
        .or_else(|| map.get("utilization_precise").and_then(percent_u8))?;
    let resets_at = map.get("resets_at").and_then(parse_unix_value);
    Some(QuotaWindow { kind, used, resets_at })
}

/// Đọc kết quả `codex app-server` cho yêu cầu `account/rateLimits/read`.
pub fn codex(json: &str, now: Unix) -> Result<Vec<Quota>, QuotaState> {
    let objects = parse_json_objects(json);
    if objects.is_empty() {
        return Err(plain_text_state(json));
    }

    let mut saw_not_signed_in = false;
    for obj in objects.iter().rev() {
        if let Some(err) = obj.get("error") {
            let msg = err.get("message").and_then(Value::as_str).or_else(|| err.as_str()).unwrap_or("");
            if is_auth_error(msg) {
                saw_not_signed_in = true;
                continue;
            }
        }

        let target = obj.get("result").and_then(Value::as_object).or_else(|| obj.as_object());
        let Some(map) = target else { continue };
        let has_rl_key = map.contains_key("rateLimits") || map.contains_key("rateLimitsByLimitId");
        if !has_rl_key {
            continue;
        }

        let rl = map
            .get("rateLimits")
            .and_then(Value::as_object)
            .or_else(|| map.get("rateLimitsByLimitId").and_then(|m| m.get("codex")).and_then(Value::as_object));
        let Some(rl) = rl else {
            saw_not_signed_in = true;
            continue;
        };

        if let Some(q) = parse_codex_rate_limits(rl, now) {
            return Ok(vec![q]);
        }
    }

    Err(if saw_not_signed_in { QuotaState::NotSignedIn } else { QuotaState::Unreadable })
}

/// Đọc phần cuối file phiên `.jsonl` của Codex để lấy bản ghi `rate_limits` mới nhất.
pub fn codex_session(tail: &str, now: Unix) -> Option<Vec<Quota>> {
    for line in tail.lines().rev() {
        if !line.contains("rate_limits") {
            continue;
        }
        let Ok(obj) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let rl = obj
            .get("payload")
            .and_then(|p| p.get("rate_limits"))
            .or_else(|| obj.get("rate_limits"))
            .and_then(Value::as_object);
        let Some(rl) = rl else { continue };
        if let Some(id) = rl.get("limit_id").and_then(Value::as_str)
            && !id.eq_ignore_ascii_case("codex")
        {
            continue;
        }
        let read_at = obj.get("timestamp").and_then(parse_unix_value).unwrap_or(now);
        if let Some(q) = parse_codex_rate_limits(rl, read_at) {
            return Some(vec![q]);
        }
    }
    None
}

fn parse_codex_rate_limits(rl: &serde_json::Map<String, Value>, read_at: Unix) -> Option<Quota> {
    let plan = rl
        .get("planType")
        .or_else(|| rl.get("plan_type"))
        .and_then(Value::as_str)
        .and_then(format_plan);
    let mut windows = Vec::new();
    if let Some(w) = rl.get("primary").and_then(|v| codex_window(v, QuotaKind::FiveHours)) {
        windows.push(w);
    }
    if let Some(w) = rl.get("secondary").and_then(|v| codex_window(v, QuotaKind::Week)) {
        windows.push(w);
    }
    if windows.is_empty() {
        return None;
    }
    Some(Quota {
        tool: Tool::Codex,
        account: String::new(),
        plan,
        windows,
        source: QuotaSource::Tool,
        state: QuotaState::Ok,
        read_at,
    })
}

fn codex_window(v: &Value, default_kind: QuotaKind) -> Option<QuotaWindow> {
    let map = v.as_object()?;
    let used = map
        .get("usedPercent")
        .or_else(|| map.get("used_percent"))
        .and_then(percent_u8)?;
    let mins = map
        .get("windowDurationMins")
        .or_else(|| map.get("window_minutes"))
        .and_then(Value::as_u64);
    let kind = match mins {
        Some(300) => QuotaKind::FiveHours,
        Some(10_080) => QuotaKind::Week,
        Some(m) if m > 0 => QuotaKind::Other(format!("{m}m")),
        _ => default_kind,
    };
    let resets_at = map.get("resetsAt").or_else(|| map.get("resets_at")).and_then(parse_unix_value);
    Some(QuotaWindow { kind, used, resets_at })
}

/// Reads Cursor's `GetCurrentPeriodUsage` and `GetPlanInfo`. Without a paid plan there is no row.
/// Grok models used in Cursor count towards the same numbers.
pub fn cursor(usage_json: &str, plan_json: &str, now: Unix) -> Result<Vec<Quota>, QuotaState> {
    let usage: Value = serde_json::from_str(usage_json).map_err(|_| QuotaState::Unreadable)?;
    let plan: Value = serde_json::from_str(plan_json).map_err(|_| QuotaState::Unreadable)?;

    if usage.get("enabled") == Some(&Value::Bool(false)) {
        return Ok(vec![]);
    }
    if let Some(name) = plan.get("planInfo").and_then(|p| p.get("planName")).and_then(Value::as_str) {
        let low = name.trim().to_ascii_lowercase();
        if low == "free" || low == "hobby" {
            return Ok(vec![]);
        }
    }

    let Some(pu) = usage.get("planUsage").and_then(Value::as_object) else {
        return Ok(vec![]);
    };
    let used = pu
        .get("totalPercentUsed")
        .and_then(percent_u8)
        .or_else(|| {
            let spend = pu.get("totalSpend").and_then(Value::as_f64)?;
            let limit = pu.get("limit").and_then(Value::as_f64)?;
            if !spend.is_finite() || !limit.is_finite() || limit <= 0.0 {
                return None;
            }
            percent_u8(&Value::from(100.0 * spend / limit))
        });
    let Some(used) = used else {
        return Ok(vec![]);
    };

    let start = usage.get("billingCycleStart").and_then(ms_field);
    let end = usage.get("billingCycleEnd").and_then(ms_field);
    let resets_at = end;
    let kind = match (start, end) {
        (Some(a), Some(b)) if (6..=8).contains(&((b - a).abs() / 86_400)) => QuotaKind::Week,
        // Cursor bills by month unless the dates say otherwise.
        _ => QuotaKind::Other(t!("Tháng", "Month").into()),
    };
    let plan_label = plan
        .get("planInfo")
        .and_then(|p| p.get("planName"))
        .and_then(Value::as_str)
        .and_then(format_plan);

    Ok(vec![Quota {
        tool: Tool::Cursor,
        account: String::new(),
        plan: plan_label,
        windows: vec![QuotaWindow { kind, used, resets_at }],
        source: QuotaSource::Tool,
        state: QuotaState::Ok,
        read_at: now,
    }])
}

/// Reads Command Code's `/v1/billing/credits`. Without a capped window there is no row.
pub fn command_code(json: &str, now: Unix) -> Result<Vec<Quota>, QuotaState> {
    let root: Value = serde_json::from_str(json).map_err(|_| QuotaState::Unreadable)?;
    let limits = root.get("windowLimits").and_then(Value::as_object);
    let Some(limits) = limits else {
        return Ok(vec![]);
    };

    let mut windows = Vec::new();
    for (key, kind) in [("fiveHour", QuotaKind::FiveHours), ("weekly", QuotaKind::Week)] {
        let Some(map) = limits.get(key).and_then(Value::as_object) else { continue };
        let amount = |name: &str| map.get(name).and_then(Value::as_f64);
        let (Some(used), Some(cap)) = (amount("used"), amount("cap").filter(|c| *c > 0.0)) else { continue };
        let Some(used) = percent_u8(&Value::from(100.0 * used / cap)) else { continue };
        // 0 means no window is running yet.
        let resets_at = map.get("resetAt").and_then(ms_field).filter(|t| *t > 0);
        windows.push(QuotaWindow { kind, used, resets_at });
    }
    if windows.is_empty() {
        return Ok(vec![]);
    }

    Ok(vec![Quota {
        tool: Tool::CommandCode,
        account: String::new(),
        plan: None,
        windows,
        source: QuotaSource::Tool,
        state: QuotaState::Ok,
        read_at: now,
    }])
}

/// Đọc kết quả `agy usage --json`. Chỉ giữ nhóm Gemini của chính hãng, bỏ nhóm Claude/GPT.
pub fn antigravity(json: &str, now: Unix) -> Result<Vec<Quota>, QuotaState> {
    let objects = parse_json_objects(json);
    let Some(root) = objects.into_iter().last() else {
        return Err(plain_text_state(json));
    };

    if let Some(status) = root.get("status").and_then(Value::as_str)
        && !status.eq_ignore_ascii_case("success")
    {
        let msg = root
            .get("response")
            .or_else(|| root.get("error"))
            .and_then(|v| v.as_str().or_else(|| v.get("message").and_then(Value::as_str)))
            .unwrap_or(status);
        return Err(if is_auth_error(msg) || is_auth_error(status) {
            QuotaState::NotSignedIn
        } else {
            QuotaState::Unreadable
        });
    }

    let data = root
        .get("command")
        .and_then(|c| c.get("data"))
        .or_else(|| root.get("data"))
        .and_then(Value::as_object)
        .ok_or(QuotaState::Unreadable)?;

    let plan = data
        .get("plan")
        .or_else(|| data.get("tier"))
        .and_then(Value::as_str)
        .and_then(format_plan);
    let groups = data.get("groups").and_then(Value::as_array).ok_or(QuotaState::Unreadable)?;

    let mut windows = Vec::new();
    for group in groups {
        let Some(gmap) = group.as_object() else { continue };
        let gname = gmap.get("name").and_then(Value::as_str).unwrap_or("");
        let gname_low = gname.to_ascii_lowercase();
        let is_gemini_group = gname_low.contains("gemini");
        let Some(buckets) = gmap.get("buckets").and_then(Value::as_array) else { continue };
        for bucket in buckets {
            let Some(bmap) = bucket.as_object() else { continue };
            let id = bmap.get("id").and_then(Value::as_str).unwrap_or("");
            let id_low = id.to_ascii_lowercase();
            let third_party = is_third_party_window(id, gname);
            if !third_party && !is_gemini_group && !id_low.starts_with("gemini") {
                continue;
            }
            let used = if let Some(rem) = bmap.get("remaining_fraction").and_then(Value::as_f64) {
                if !rem.is_finite() {
                    continue;
                }
                ((1.0 - rem.clamp(0.0, 1.0)) * 100.0).round().clamp(0.0, 100.0) as u8
            } else if let Some(u) = bmap.get("used_percent").and_then(percent_u8) {
                u
            } else {
                continue;
            };
            let win = bmap.get("window").and_then(Value::as_str).unwrap_or("");
            let kind = match win.to_ascii_lowercase().as_str() {
                "5h" | "session" => QuotaKind::FiveHours,
                "weekly" | "week" | "7d" => QuotaKind::Week,
                _ if id_low.contains("5h") => QuotaKind::FiveHours,
                _ if id_low.contains("weekly") => QuotaKind::Week,
                _ => QuotaKind::Other(if win.is_empty() { id.to_string() } else { win.to_string() }),
            };
            let kind = if third_party { kind.claude_gpt() } else { kind };
            let resets_at = bmap
                .get("reset_time")
                .or_else(|| bmap.get("resets_at"))
                .and_then(parse_unix_value);
            windows.push(QuotaWindow { kind, used, resets_at });
        }
    }

    if windows.is_empty() {
        return Err(QuotaState::Unreadable);
    }

    Ok(vec![Quota {
        tool: Tool::Antigravity,
        account: String::new(),
        plan,
        windows,
        source: QuotaSource::Tool,
        state: QuotaState::Ok,
        read_at: now,
    }])
}

/// Đọc kết quả `t3 usage limits`. Không đưa `email` hay tên cá nhân vào `Quota`.
pub fn t3(json: &str, now: Unix) -> Result<Vec<Quota>, QuotaState> {
    let objects = parse_json_objects(json);
    let Some(root) = objects.into_iter().last() else {
        return Err(plain_text_state(json));
    };

    if let Some(err) = root.get("error") {
        let msg = err.get("message").and_then(Value::as_str).or_else(|| err.as_str()).unwrap_or("");
        return Err(if is_auth_error(msg) { QuotaState::NotSignedIn } else { QuotaState::Unreadable });
    }

    let accounts = root.get("accounts").and_then(Value::as_array).ok_or(QuotaState::Unreadable)?;
    if accounts.is_empty() {
        return Err(QuotaState::NotSignedIn);
    }

    let root_read_at = root.get("readAt").and_then(parse_unix_value).unwrap_or(now);

    // Đếm số tài khoản theo từng công cụ để chỉ điền `account` khi có nhiều tài khoản cùng loại.
    let mut counts: HashMap<Tool, usize> = HashMap::new();
    for acc in accounts {
        let Some(driver) = acc.get("driver").and_then(Value::as_str) else { continue };
        *counts.entry(tool_from_driver(driver)).or_insert(0) += 1;
    }

    let mut out = Vec::with_capacity(accounts.len());
    for acc in accounts {
        let Some(amap) = acc.as_object() else { continue };
        let Some(driver) = amap.get("driver").and_then(Value::as_str) else { continue };
        let tool = tool_from_driver(driver);
        let id = amap.get("id").and_then(Value::as_str).unwrap_or("");
        let account = if counts.get(&tool).copied().unwrap_or(0) > 1 {
            // Lấy phần sau dấu hai chấm của `id` (ví dụ `antigravity_2`), không bao giờ lấy `email`.
            let suffix = id.rsplit_once(':').map_or(id, |(_, s)| s);
            if suffix.contains('@') { String::new() } else { suffix.to_string() }
        } else {
            String::new()
        };
        let plan = amap.get("plan").and_then(Value::as_str).and_then(format_plan);
        let limits = amap.get("limits").and_then(Value::as_object);
        let read_at = limits
            .and_then(|l| l.get("checkedAt"))
            .and_then(parse_unix_value)
            .unwrap_or(root_read_at);

        let mut windows = Vec::new();
        if let Some(arr) = limits.and_then(|l| l.get("windows")).and_then(Value::as_array) {
            for item in arr {
                let Some(wmap) = item.as_object() else { continue };
                let wid = wmap.get("id").and_then(Value::as_str).unwrap_or("");
                let label = wmap.get("label").and_then(Value::as_str).unwrap_or("");
                let used = wmap.get("usedPercent").and_then(percent_u8).or_else(|| {
                    wmap.get("remainingPercent")
                        .and_then(Value::as_f64)
                        .filter(|v| v.is_finite())
                        .map(|rem| (100.0 - rem).round().clamp(0.0, 100.0) as u8)
                });
                let Some(used) = used else { continue };
                let kind = match (
                    wmap.get("windowDurationMins").and_then(Value::as_u64),
                    wmap.get("kind").and_then(Value::as_str),
                ) {
                    (Some(300), _) | (_, Some("session")) => QuotaKind::FiveHours,
                    (Some(10_080), _) | (_, Some("weekly")) => QuotaKind::Week,
                    _ => QuotaKind::Other(if label.is_empty() { wid.to_string() } else { label.to_string() }),
                };
                let third_party = tool == Tool::Antigravity && is_third_party_window(wid, label);
                let kind = if third_party { kind.claude_gpt() } else { kind };
                let resets_at = wmap.get("resetsAt").and_then(parse_unix_value);
                windows.push(QuotaWindow { kind, used, resets_at });
            }
        }

        let state = if !windows.is_empty() {
            QuotaState::Ok
        } else {
            let err = amap.get("error").and_then(Value::as_str).unwrap_or("");
            if limits.is_none() || is_auth_error(err) {
                QuotaState::NotSignedIn
            } else {
                QuotaState::Unreadable
            }
        };

        out.push(Quota {
            tool,
            account,
            plan,
            windows,
            source: QuotaSource::T3Code,
            state,
            read_at,
        });
    }

    if out.is_empty() {
        return Err(QuotaState::Unreadable);
    }
    Ok(out)
}

fn tool_from_driver(driver: &str) -> Tool {
    let low = driver.to_ascii_lowercase();
    if low.starts_with("claude") {
        Tool::Claude
    } else if low.starts_with("codex") || low.starts_with("openai") {
        Tool::Codex
    } else if low.starts_with("antigravity") || low == "agy" {
        Tool::Antigravity
    } else if low.starts_with("cursor") {
        Tool::Cursor
    } else if low.starts_with("commandcode") || low.starts_with("command_code") {
        Tool::CommandCode
    } else if low.starts_with("opencode") {
        Tool::OpenCode
    } else {
        Tool::Other
    }
}

/// Unix seconds from milliseconds or seconds, given as a number or a string of digits.
fn ms_field(v: &Value) -> Option<Unix> {
    let n = v.as_i64().or_else(|| v.as_str()?.parse().ok())?;
    Some(if n.abs() >= 1_000_000_000_000 { n / 1000 } else { n })
}

fn is_third_party_window(id: &str, label: &str) -> bool {
    let id_low = id.to_ascii_lowercase();
    let label_low = label.to_ascii_lowercase();
    id_low.starts_with("3p-") || label_low.contains("claude") || label_low.contains("gpt")
}

fn parse_json_objects(raw: &str) -> Vec<Value> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if trimmed.starts_with('{')
        && let Ok(v) = serde_json::from_str::<Value>(trimmed)
    {
        return vec![v];
    }
    let mut out = Vec::new();
    for line in trimmed.lines() {
        let l = line.trim();
        if l.starts_with('{')
            && let Ok(v) = serde_json::from_str::<Value>(l)
        {
            out.push(v);
        }
    }
    out
}

fn plain_text_state(raw: &str) -> QuotaState {
    let trimmed = raw.trim();
    if !trimmed.starts_with('{') && !trimmed.starts_with('[') && trimmed.len() <= 512 && is_auth_error(trimmed) {
        QuotaState::NotSignedIn
    } else {
        QuotaState::Unreadable
    }
}

fn is_auth_error(msg: &str) -> bool {
    let low = msg.to_ascii_lowercase();
    [
        "not logged in",
        "not signed in",
        "unauthenticated",
        "unauthorized",
        "authentication",
        "logged out",
        "/login",
        "agy login",
        "please sign in",
        "please log in",
        "invalid_api_key",
    ]
    .iter()
    .any(|p| low.contains(p))
}

fn percent_u8(v: &Value) -> Option<u8> {
    let n = v.as_f64()?;
    if !n.is_finite() {
        return None;
    }
    Some(n.round().clamp(0.0, 100.0) as u8)
}

/// Tên gói gọn, không lặp lại tên công cụ: "Claude Pro Subscription" thành "Pro".
fn format_plan(s: &str) -> Option<String> {
    let s = s.trim();
    let s = s.strip_suffix("Subscription").unwrap_or(s).trim_end();
    let s = s.strip_prefix("Claude ").or_else(|| s.strip_prefix("ChatGPT ")).unwrap_or(s);
    // "Google account" chỉ là cách đăng nhập, không phải tên gói.
    if s.is_empty() || s == "Google account" {
        return None;
    }
    if s.bytes().all(|b| b.is_ascii_lowercase()) {
        let mut chars = s.chars();
        let first = chars.next()?.to_ascii_uppercase();
        return Some(format!("{first}{}", chars.as_str()));
    }
    Some(s.to_string())
}

fn parse_unix_value(v: &Value) -> Option<Unix> {
    if let Some(n) = v.as_i64() {
        return Some(if n >= 1_000_000_000_000 { n / 1000 } else { n });
    }
    if let Some(f) = v.as_f64()
        && f.is_finite()
    {
        let n = f as i64;
        return Some(if n >= 1_000_000_000_000 { n / 1000 } else { n });
    }
    v.as_str().and_then(parse_iso_unix)
}

/// Đọc thời điểm ISO-8601 (`YYYY-MM-DDTHH:MM:SS[.frac](Z|±HH:MM)`) thành giây Unix.
pub fn parse_iso_unix(s: &str) -> Option<Unix> {
    let s = s.trim();
    let b = s.as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b't' | b' ') || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: u32 = s.get(5..7)?.parse().ok()?;
    let day: u32 = s.get(8..10)?.parse().ok()?;
    let hour: i64 = s.get(11..13)?.parse().ok()?;
    let min: i64 = s.get(14..16)?.parse().ok()?;
    let sec: i64 = s.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || !(0..=23).contains(&hour) || !(0..=59).contains(&min) || !(0..=60).contains(&sec) {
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

    let tz_offset: i64 = match rest {
        [b'Z' | b'z'] => 0,
        [sign @ (b'+' | b'-'), h1, h2, b':', m1, m2] => parse_tz(*sign, [*h1, *h2], [*m1, *m2])?,
        [sign @ (b'+' | b'-'), h1, h2, m1, m2] => parse_tz(*sign, [*h1, *h2], [*m1, *m2])?,
        _ => return None,
    };

    let days = days_from_civil(year, month, day);
    let secs = days.checked_mul(86_400)? + hour * 3_600 + min * 60 + sec.min(59) - tz_offset;
    Some(secs)
}

fn parse_tz(sign: u8, hh: [u8; 2], mm: [u8; 2]) -> Option<i64> {
    let h = parse_2digits(hh)?;
    let m = parse_2digits(mm)?;
    if h > 23 || m > 59 {
        return None;
    }
    let total = h * 3_600 + m * 60;
    Some(if sign == b'+' { total } else { -total })
}

fn parse_2digits(d: [u8; 2]) -> Option<i64> {
    if !d[0].is_ascii_digit() || !d[1].is_ascii_digit() {
        return None;
    }
    Some(i64::from((d[0] - b'0') * 10 + (d[1] - b'0')))
}

/// Số ngày kể từ 1970-01-01 theo công thức lịch Gregory của Howard Hinnant.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(month);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}
