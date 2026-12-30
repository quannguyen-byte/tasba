use std::sync::Arc;

use pilune_core::agents;
use pilune_core::color::{self, Color};
use pilune_core::config::{self, Config, Edit, OpenBy, Shape};
use pilune_core::data::{Bitmap, Clock, Pic, QuotaKind, QuotaSource, QuotaState, Tool, Unix};
use pilune_core::fmt;
use pilune_core::quota;

const NOW: Unix = 1_798_095_900; // 14:05, thứ 5, 24/12/2026 (UTC+7)
const GB: u64 = 1 << 30;
const MB: u64 = 1 << 20;
const KB: u64 = 1 << 10;

fn clock_now() -> Clock {
    Clock { unix: NOW, year: 2026, month: 12, day: 24, weekday: 3, hour: 14, minute: 5 }
}

fn contrast_with_white(c: Color) -> f64 {
    let lin = |u: u8| {
        let s = u as f64 / 255.0;
        if s <= 0.03928 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
    };
    let l = 0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b);
    1.05 / (l + 0.05)
}

fn max_channel_diff(a: Color, b: Color) -> u8 {
    a.r.abs_diff(b.r).max(a.g.abs_diff(b.g)).max(a.b.abs_diff(b.b))
}

// ---- Cấu hình ----

#[test]
fn config_defaults_and_empty_file() {
    assert!(!config::DEFAULT.trim().is_empty());
    assert!(config::DEFAULT.contains('#'));
    assert_eq!(config::parse(config::DEFAULT).unwrap(), Config::default());
    assert_eq!(config::parse("").unwrap(), Config::default());
    assert_eq!(config::parse("# chỉ có ghi chú\n\n").unwrap(), Config::default());
}

#[test]
fn config_reads_open_by_and_shape() {
    let c = config::parse("[pill]\nshape = \"notch\"\nopen_by = \"click\"\n").unwrap();
    assert_eq!(c.pill.shape, Shape::Notch);
    assert_eq!(c.pill.open_by, OpenBy::Click);
}

#[test]
fn config_unknown_keys_and_syntax_errors_report_the_line() {
    let text = "[pill]\nshape = \"floating\"\n# dòng 3\nkhoa_la = 123\n";
    let err = config::parse(text).unwrap_err();
    assert!(err.contains("dòng 4"), "thiếu số dòng: {err}");

    let err_top = config::parse("# 1\n# 2\nmuc_la = true\n").unwrap_err();
    assert!(err_top.contains("dòng 3"), "thiếu số dòng gốc: {err_top}");

    let half = "[pill]\nshape = \"floating\n";
    let err_half = config::parse(half).unwrap_err();
    assert!(err_half.contains("dòng 2"), "thiếu số dòng khi ghi dở: {err_half}");

    let bad_val = "[pill]\nopen_by = \"sai\"\n";
    let err_val = config::parse(bad_val).unwrap_err();
    assert!(err_val.contains("dòng 2"), "thiếu số dòng giá trị sai: {err_val}");

    // Khoá hợp lệ ở mục trên nhưng lạ ở mục dưới vẫn phải chỉ đúng dòng.
    let dup = "[pill]\nshape = \"floating\"\n[ram]\nshape = \"floating\"\n";
    let err_dup = config::parse(dup).unwrap_err();
    assert!(err_dup.contains("dòng 4"), "chỉ nhầm dòng: {err_dup}");

    // BOM đầu file vẫn đọc bình thường.
    assert_eq!(config::parse("\u{feff}[pill]\nopen_by = \"click\"\n").unwrap().pill.open_by, OpenBy::Click);
}

#[test]
fn config_edit_keeps_comments_order_and_unknown_keys() {
    let src = "\
# Ghi chú đầu file
[pill]
# Dáng pill
shape = \"notch\" # ghi chú cuối dòng
khoa_rieng = \"giu-nguyen\"

[apps]
# Danh sách app ghim
pinned = [\"old\"] # giữ luôn

[ram]
auto = false
";
    let edited = config::edit(src, &Edit::PinnedApps(vec!["vscode".into(), "terminal".into()])).unwrap();
    assert!(edited.starts_with("# Ghi chú đầu file\n[pill]\n# Dáng pill\nshape = \"notch\" # ghi chú cuối dòng\nkhoa_rieng = \"giu-nguyen\"\n\n[apps]\n# Danh sách app ghim\n"));
    assert!(edited.contains("# giữ luôn"));
    assert!(edited.ends_with("\n[ram]\nauto = false\n"));
    // Chỉ thay phần ung_dung.ghim, các phần khác nguyên vẹn.
    let no_unknown = edited.replace("khoa_rieng = \"giu-nguyen\"\n", "");
    let parsed = config::parse(&no_unknown).unwrap();
    assert_eq!(parsed.apps.pinned, Some(vec!["vscode".into(), "terminal".into()]));
    assert_eq!(parsed.pill.shape, Shape::Notch);
}

#[test]
fn config_edit_adds_missing_sections_and_leaves_broken_files() {
    let added = config::edit(config::DEFAULT, &Edit::PinnedApps(vec!["edge".into()])).unwrap();
    assert!(added.contains('#'));
    let parsed = config::parse(&added).unwrap();
    assert_eq!(parsed.apps.pinned, Some(vec!["edge".into()]));

    // Bảng viết gọn trên một dòng vẫn sửa được.
    let put = |section: &str| Edit::Put(section.into(), "place".into(), config::Value::Text("Huế".into()));
    for (src, section) in [("weather = { place = \"Vinh\" }\n", "weather"), ("plugin = { coin = { place = \"a\" } }\n", "plugin.coin")] {
        let out = config::edit(src, &put(section)).unwrap();
        let tight = out.replace(' ', "");
        assert!(tight.contains(&format!("[{section}]\nplace=\"Huế\"")), "{out}");
    }
    let from_empty = config::edit("", &Edit::PinnedApps(vec!["a".into()])).unwrap();
    assert_eq!(config::parse(&from_empty).unwrap().apps.pinned, Some(vec!["a".into()]));

    let tray = config::edit(
        "",
        &Edit::Tray { pinned: vec!["unikey".into()], order: vec!["docker".into(), "discord".into()] },
    )
    .unwrap();
    let p_tray = config::parse(&tray).unwrap();
    assert_eq!(p_tray.tray.pinned, Some(vec!["unikey".into()]));
    assert_eq!(p_tray.tray.order, vec!["docker", "discord"]);

    let z = config::edit(config::DEFAULT, &Edit::CleanZones(vec![1, 2, 6])).unwrap();
    let z = config::edit(&z, &Edit::AutoClean(true)).unwrap();
    let pz = config::parse(&z).unwrap();
    assert_eq!(pz.ram.zones, vec![1, 2, 6]);
    assert!(pz.ram.auto);

    assert!(config::edit("[pill\nshape = ", &Edit::AutoClean(true)).is_err());
}

// ---- Màu từ hình nền ----

#[test]
fn color_from_six_paintings_and_contrast() {
    let cases: &[(&str, &[u8], u32)] = &[
        ("cole", include_bytes!("fixtures/cole.bin"), 0xdd9f7e),
        ("pourville", include_bytes!("fixtures/pourville.bin"), 0x85bdd6),
        ("gogh", include_bytes!("fixtures/gogh.bin"), 0xd6cb85),
        ("agapanthus", include_bytes!("fixtures/agapanthus.bin"), 0x8e85d6),
        ("pissarro", include_bytes!("fixtures/pissarro.bin"), 0x85d68e),
        ("bierstadt", include_bytes!("fixtures/bierstadt.bin"), 0xd6c985),
    ];
    for &(name, raw, expected_hex) in cases {
        assert_eq!(raw.len(), 32 * 18 * 4, "{name} phải đúng 32×18 BGRA");
        let bmp = Bitmap { w: 32, h: 18, px: raw.to_vec() };
        let pic = Pic(Arc::new(Bitmap { w: 1, h: 1, px: vec![0, 0, 0, 255] }));
        let t = color::theme(&bmp, Some(pic.clone()));
        let expected = Color::rgb(expected_hex);
        let diff = max_channel_diff(t.accent, expected);
        assert!(
            diff <= 12,
            "{name}: màu nhấn {:?} lệch {diff} so với {:?}",
            (t.accent.r, t.accent.g, t.accent.b),
            (expected.r, expected.g, expected.b),
        );
        assert!(contrast_with_white(t.top) >= 4.5, "{name}: tương phản top thấp");
        assert!(contrast_with_white(t.deep) >= 4.5, "{name}: tương phản deep thấp");
        assert_eq!(t.backdrop, Some(pic));
    }
}

#[test]
fn color_from_gray_and_empty_images() {
    let mut px = Vec::with_capacity(32 * 18 * 4);
    for i in 0..(32 * 18) {
        let g = ((i * 255) / (32 * 18)) as u8;
        px.extend_from_slice(&[g, g, g, 255]);
    }
    let t = color::theme(&Bitmap { w: 32, h: 18, px }, None);
    assert_eq!(t.accent, Color::rgb(0x8ab4ff));
    assert!(contrast_with_white(t.top) >= 4.5);
    assert!(contrast_with_white(t.deep) >= 4.5);

    let empty = color::theme(&Bitmap { w: 0, h: 0, px: vec![] }, None);
    assert_eq!(empty.accent, Color::rgb(0x8ab4ff));
    assert!(contrast_with_white(empty.top) >= 4.5);
    assert!(contrast_with_white(empty.deep) >= 4.5);

    // Kiểm tra tương phản chữ trắng trên cả vòng tông màu (ảnh lớn hơn 32×18 để kiểm tra thu nhỏ).
    let hues = [(255, 40, 40), (255, 220, 40), (40, 220, 40), (40, 220, 220), (40, 80, 255), (220, 40, 220)];
    for (r, g, b) in hues {
        let mut big = Vec::with_capacity(64 * 36 * 4);
        for _ in 0..(64 * 36) {
            big.extend_from_slice(&[b, g, r, 255]);
        }
        let t = color::theme(&Bitmap { w: 64, h: 36, px: big }, None);
        assert!(contrast_with_white(t.top) >= 4.5);
        assert!(contrast_with_white(t.deep) >= 4.5);
    }
}

// ---- Đọc kết quả công cụ AI ----

#[test]
fn quota_claude_cases() {
    let qs = quota::claude(include_str!("fixtures/claude-full.json"), NOW).unwrap();
    assert_eq!(qs.len(), 1);
    let q = &qs[0];
    assert_eq!(q.tool, Tool::Claude);
    assert_eq!(q.account, "");
    assert_eq!(q.plan.as_deref(), Some("Pro"));
    assert_eq!(q.source, QuotaSource::Tool);
    assert_eq!(q.state, QuotaState::Ok);
    assert_eq!(q.read_at, NOW);
    assert_eq!(q.windows.len(), 2);
    let w5 = q.windows.iter().find(|w| w.kind == QuotaKind::FiveHours).unwrap();
    assert_eq!(w5.used, 62);
    assert_eq!(w5.resets_at, Some(NOW + 4_200));
    let w7 = q.windows.iter().find(|w| w.kind == QuotaKind::Week).unwrap();
    assert_eq!(w7.used, 23);
    assert_eq!(w7.resets_at, Some(NOW + 327_300));

    // Thiếu một cửa sổ
    let qs = quota::claude(include_str!("fixtures/claude-partial.json"), NOW).unwrap();
    assert_eq!(qs[0].windows.len(), 1);
    assert_eq!(qs[0].windows[0].kind, QuotaKind::Week);
    assert_eq!(qs[0].windows[0].used, 19);

    // Chưa đăng nhập
    assert_eq!(quota::claude(include_str!("fixtures/claude-signed-out.json"), NOW), Err(QuotaState::NotSignedIn));

    // JSON cụt
    assert_eq!(quota::claude("{\"type\":\"control_response\",\"response\":{\"sub", NOW), Err(QuotaState::Unreadable));

    // Có thêm trường lạ
    let extra = include_str!("fixtures/claude-full.json").replace("\"rate_limits_available\":true", "\"rate_limits_available\":true,\"truong_moi\":{\"a\":[1,2,3]}");
    assert!(quota::claude(&extra, NOW).is_ok());

    // Chuỗi 5 MB không panic (rác, hợp lệ và lồng nhau sâu)
    let big_bad = "x".repeat(5 * 1024 * 1024);
    assert_eq!(quota::claude(&big_bad, NOW), Err(QuotaState::Unreadable));
    let big_nested = "[".repeat(5 * 1024 * 1024);
    assert_eq!(quota::claude(&big_nested, NOW), Err(QuotaState::Unreadable));
    let big_ok = format!("{{\"rate_limits\":{{\"five_hour\":{{\"utilization\":10,\"resets_at\":\" 2026-12-24T14:05:00+07:00 \"}},\"pad\":\"{}\"}}}}", "a".repeat(5 * 1024 * 1024));
    let ok = quota::claude(&big_ok, NOW).unwrap();
    assert_eq!(ok[0].windows[0].resets_at, Some(NOW));
}

#[test]
fn quota_codex_cases() {
    let qs = quota::codex(include_str!("fixtures/codex-full.json"), NOW).unwrap();
    assert_eq!(qs.len(), 1);
    let q = &qs[0];
    assert_eq!(q.tool, Tool::Codex);
    assert_eq!(q.account, "");
    assert_eq!(q.plan.as_deref(), Some("Plus"));
    assert_eq!(q.source, QuotaSource::Tool);
    assert_eq!(q.state, QuotaState::Ok);
    assert_eq!(q.read_at, NOW);
    assert_eq!(q.windows.len(), 2);
    let w5 = q.windows.iter().find(|w| w.kind == QuotaKind::FiveHours).unwrap();
    assert_eq!(w5.used, 31);
    assert_eq!(w5.resets_at, Some(1_798_107_000));
    let w7 = q.windows.iter().find(|w| w.kind == QuotaKind::Week).unwrap();
    assert_eq!(w7.used, 8);
    assert_eq!(w7.resets_at, Some(1_798_641_600));

    let qs = quota::codex(include_str!("fixtures/codex-partial.json"), NOW).unwrap();
    assert_eq!(qs[0].windows.len(), 1);
    assert_eq!(qs[0].windows[0].used, 45);

    assert_eq!(quota::codex(include_str!("fixtures/codex-signed-out.json"), NOW), Err(QuotaState::NotSignedIn));
    assert_eq!(quota::codex("{\"id\":2,\"result\":{\"rateLimits\":{", NOW), Err(QuotaState::Unreadable));

    let extra = include_str!("fixtures/codex-full.json").replace("\"planType\":\"plus\"", "\"planType\":\"plus\",\"unknownField\":999");
    assert!(quota::codex(&extra, NOW).is_ok());

    let big_bad = "z".repeat(5 * 1024 * 1024);
    assert_eq!(quota::codex(&big_bad, NOW), Err(QuotaState::Unreadable));
}

#[test]
fn quota_codex_session_cases() {
    let qs = quota::codex_session(include_str!("fixtures/codex-session.jsonl"), NOW).unwrap();
    assert_eq!(qs.len(), 1);
    let q = &qs[0];
    assert_eq!(q.tool, Tool::Codex);
    assert_eq!(q.plan.as_deref(), Some("Plus"));
    assert_eq!(q.read_at, NOW - 120);
    let w5 = q.windows.iter().find(|w| w.kind == QuotaKind::FiveHours).unwrap();
    assert_eq!(w5.used, 31);
    let w7 = q.windows.iter().find(|w| w.kind == QuotaKind::Week).unwrap();
    assert_eq!(w7.used, 8);

    assert_eq!(quota::codex_session("", NOW), None);
    assert_eq!(quota::codex_session("{\"broken", NOW), None);
    let big = "line\n".repeat(1024 * 1024);
    assert_eq!(quota::codex_session(&big, NOW), None);
}

#[test]
fn quota_antigravity_splits_gemini_from_claude_gpt() {
    let qs = quota::antigravity(include_str!("fixtures/agy-full.json"), NOW).unwrap();
    assert_eq!(qs.len(), 1);
    let q = &qs[0];
    assert_eq!(q.tool, Tool::Antigravity);
    assert_eq!(q.account, "");
    assert_eq!(q.source, QuotaSource::Tool);
    assert_eq!(q.state, QuotaState::Ok);
    assert_eq!(q.read_at, NOW);
    // Nhóm Claude và GPT có hạn mức riêng, không được lẫn vào hai khoảng của Gemini.
    assert_eq!(q.windows.len(), 4);
    assert_eq!(q.windows.iter().find(|w| w.kind == QuotaKind::ClaudeGptWeek).unwrap().used, 90);
    assert_eq!(q.windows.iter().find(|w| w.kind == QuotaKind::ClaudeGptFiveHours).unwrap().used, 0);
    let w5 = q.windows.iter().find(|w| w.kind == QuotaKind::FiveHours).unwrap();
    assert_eq!(w5.used, 25);
    let w7 = q.windows.iter().find(|w| w.kind == QuotaKind::Week).unwrap();
    assert_eq!(w7.used, 41);
    assert_eq!(w7.resets_at, Some(NOW + 327_300));

    let qs = quota::antigravity(include_str!("fixtures/agy-partial.json"), NOW).unwrap();
    assert_eq!(qs[0].windows.len(), 1);
    assert_eq!(qs[0].windows[0].used, 20);

    assert_eq!(quota::antigravity(include_str!("fixtures/agy-signed-out.json"), NOW), Err(QuotaState::NotSignedIn));
    assert_eq!(quota::antigravity("{\"status\":\"SUCCESS\",\"command\":{", NOW), Err(QuotaState::Unreadable));

    let extra = include_str!("fixtures/agy-full.json").replace("\"window\": \"5h\"", "\"window\": \"5h\", \"extra_x\": [true]");
    assert!(quota::antigravity(&extra, NOW).is_ok());

    let big = "!".repeat(5 * 1024 * 1024);
    assert_eq!(quota::antigravity(&big, NOW), Err(QuotaState::Unreadable));
}

#[test]
fn quota_t3_many_accounts_without_email_and_split_claude_gpt() {
    let qs = quota::t3(include_str!("fixtures/t3-full.json"), NOW).unwrap();
    assert_eq!(qs.len(), 4);
    for q in &qs {
        assert_eq!(q.source, QuotaSource::T3Code);
        assert_eq!(q.state, QuotaState::Ok);
        assert!(!q.account.contains('@'), "không được để email vào account");
        assert!(!q.account.contains("example.test"));
        assert_ne!(q.account, "Test User");
        assert_ne!(q.account, "Test One");
        assert_ne!(q.account, "Test Two");
    }

    let codex = qs.iter().find(|q| q.tool == Tool::Codex).unwrap();
    assert_eq!(codex.account, "");
    assert_eq!(codex.plan.as_deref(), Some("Plus"));
    assert_eq!(codex.windows.len(), 2);
    assert_eq!(codex.read_at, NOW - 180);

    let claude = qs.iter().find(|q| q.tool == Tool::Claude).unwrap();
    assert_eq!(claude.account, "");
    assert_eq!(claude.plan.as_deref(), Some("Pro"));
    assert_eq!(claude.windows.len(), 2);

    let agys: Vec<_> = qs.iter().filter(|q| q.tool == Tool::Antigravity).collect();
    assert_eq!(agys.len(), 2);
    assert_eq!(agys[0].account, "antigravity");
    assert_eq!(agys[1].account, "antigravity_2");
    let used = |i: usize, kind| agys[i].windows.iter().find(|w| w.kind == kind).map(|w| w.used);
    assert_eq!(agys[0].plan, None, "\"Google account\" không phải tên gói");
    assert_eq!(used(0, QuotaKind::ClaudeGptFiveHours), Some(90));
    assert_eq!(used(0, QuotaKind::ClaudeGptWeek), Some(80));
    assert_eq!(used(1, QuotaKind::ClaudeGptFiveHours), Some(50));
    assert_eq!(used(1, QuotaKind::ClaudeGptWeek), None);
    assert_eq!(agys[0].windows.iter().find(|w| w.kind == QuotaKind::FiveHours).unwrap().used, 25);
    assert_eq!(agys[0].windows.iter().find(|w| w.kind == QuotaKind::Week).unwrap().used, 41);

    let qs = quota::t3(include_str!("fixtures/t3-partial.json"), NOW).unwrap();
    assert_eq!(qs.len(), 1);
    assert_eq!(qs[0].windows.len(), 1);

    assert_eq!(quota::t3(include_str!("fixtures/t3-signed-out.json"), NOW), Err(QuotaState::NotSignedIn));
    assert_eq!(quota::t3("{\"accounts\":[{\"id\":", NOW), Err(QuotaState::Unreadable));

    let extra = include_str!("fixtures/t3-full.json").replace("\"cached\": true", "\"cached\": true, \"extra\": 123");
    assert!(quota::t3(&extra, NOW).is_ok());

    let big = "?".repeat(5 * 1024 * 1024);
    assert_eq!(quota::t3(&big, NOW), Err(QuotaState::Unreadable));
}

// ---- Cursor và Command Code ----

#[test]
fn quota_cursor_weekly_monthly_and_hides() {
    let usage_week = r#"{"billingCycleStart":"1798178824840","billingCycleEnd":"1798783624840","planUsage":{"totalPercentUsed":9.55,"limit":2000,"totalSpend":190},"enabled":true}"#;
    let plan_pro = r#"{"planInfo":{"planName":"Pro"}}"#;
    let rows = quota::cursor(usage_week, plan_pro, NOW).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].tool, Tool::Cursor);
    assert_eq!(rows[0].windows[0].kind, QuotaKind::Week);
    assert_eq!(rows[0].windows[0].used, 10);

    let usage_month = r#"{"billingCycleStart":"1767225600000","billingCycleEnd":"1769904000000","planUsage":{"totalPercentUsed":12.0},"enabled":true}"#;
    let kind = &quota::cursor(usage_month, plan_pro, NOW).unwrap()[0].windows[0].kind;
    assert!(matches!(kind, QuotaKind::Other(_)));

    let spend_only = r#"{"billingCycleStart":"1798178824840","billingCycleEnd":"1798783624840","planUsage":{"totalSpend":50,"limit":200},"enabled":true}"#;
    assert_eq!(quota::cursor(spend_only, plan_pro, NOW).unwrap()[0].windows[0].used, 25);

    assert!(quota::cursor(usage_week, r#"{"planInfo":{"planName":"Free"}}"#, NOW).unwrap().is_empty());
    assert!(quota::cursor(usage_week, r#"{"planInfo":{"planName":"Hobby"}}"#, NOW).unwrap().is_empty());
    assert!(quota::cursor(r#"{"enabled":false}"#, plan_pro, NOW).unwrap().is_empty());
    assert!(quota::cursor(r#"{"enabled":true}"#, plan_pro, NOW).unwrap().is_empty());
    assert_eq!(quota::cursor("{bad", plan_pro, NOW), Err(QuotaState::Unreadable));

    let hot = r#"{"billingCycleStart":"1798178824840","billingCycleEnd":"1798783624840","planUsage":{"totalPercentUsed":150.0},"enabled":true}"#;
    assert_eq!(quota::cursor(hot, plan_pro, NOW).unwrap()[0].windows[0].used, 100);
}

#[test]
fn quota_command_code_windows() {
    let full = r#"{"windowLimits":{"fiveHour":{"used":7,"cap":14,"resetAt":1798095600},"weekly":{"used":10,"cap":35,"resetAt":1798699200000}}}"#;
    let rows = quota::command_code(full, NOW).unwrap();
    assert_eq!(rows[0].tool, Tool::CommandCode);
    assert_eq!(rows[0].windows.len(), 2);
    assert_eq!(rows[0].windows[0].used, 50);
    assert_eq!(rows[0].windows[1].resets_at, Some(1_798_699_200));

    let no_cap = r#"{"windowLimits":{"fiveHour":{"used":0,"cap":0,"resetAt":0}}}"#;
    assert!(quota::command_code(no_cap, NOW).unwrap().is_empty());

    let reset_zero = r#"{"windowLimits":{"weekly":{"used":1,"cap":10,"resetAt":0}}}"#;
    assert!(quota::command_code(reset_zero, NOW).unwrap()[0].windows[0].resets_at.is_none());

    assert_eq!(quota::command_code("{", NOW), Err(QuotaState::Unreadable));
}

#[test]
fn saved_state_keeps_old_tools_and_accepts_new() {
    use pilune_core::data::{Quota, QuotaSource, QuotaState, Saved};
    let old = r#"{"quotas":[{"tool":"Claude","account":"","plan":"Pro","windows":[],"source":"Tool","state":"NotSignedIn","read_at":1}]}"#;
    let saved: Saved = serde_json::from_str(old).unwrap();
    assert_eq!(saved.quotas[0].tool, Tool::Claude);

    let neu = format!(r#"{{"quotas":[{}]}}"#, serde_json::to_string(&Quota {
        tool: Tool::CommandCode,
        account: String::new(),
        plan: None,
        windows: vec![],
        source: QuotaSource::Tool,
        state: QuotaState::Ok,
        read_at: 2,
    }).unwrap());
    let saved: Saved = serde_json::from_str(&neu).unwrap();
    assert_eq!(saved.quotas[0].tool, Tool::CommandCode);
}

// ---- Tên hiển thị agent ----

#[test]
fn agents_display_tools_and_models() {
    assert_eq!(agents::display("antigravity_2", "gemini-4-neon"), (Tool::Antigravity, "Neon".into()));
    assert_eq!(agents::display("antigravity", "Gemini Neon (XHigh)"), (Tool::Antigravity, "Neon".into()));
    assert_eq!(agents::display("0000:antigravity_4", "gemini-4-helium"), (Tool::Antigravity, "Helium".into()));
    assert_eq!(agents::display("antigravity", "Orchestrator (Carbon)"), (Tool::Antigravity, "Carbon".into()));
    assert_eq!(agents::display("antigravity", "gemini-2.5-pro"), (Tool::Antigravity, "Gemini Pro".into()));
    assert_eq!(agents::display("claudeAgent", "claude-opus-4-6"), (Tool::Claude, "Opus".into()));
    assert_eq!(agents::display("claudeAgent", "claude-astra"), (Tool::Claude, "Astra".into()));
    assert_eq!(agents::display("claudeAgent", ""), (Tool::Claude, "Claude".into()));
    assert_eq!(agents::display("codex", "gpt-5.3-codex"), (Tool::Codex, "Codex".into()));
    assert_eq!(agents::display("codex", "gpt-5.4"), (Tool::Codex, "GPT-5.4".into()));
    assert_eq!(agents::display("codex", ""), (Tool::Codex, "Codex".into()));
    assert_eq!(agents::display("opencode_1", "claude-sonnet-4"), (Tool::OpenCode, "Sonnet".into()));
    assert_eq!(agents::display("cursor_1", "composer"), (Tool::Cursor, "Composer".into()));
    assert_eq!(agents::display("commandcode", "cc"), (Tool::CommandCode, "Cc".into()));
    assert_eq!(agents::display("other", ""), (Tool::Other, "Other".into()));
}

// ---- Định dạng tiếng Việt ----

#[test]
fn fmt_until_and_ago() {
    assert_eq!(fmt::until(NOW, NOW + 4_200), "1 giờ 10 phút");
    assert_eq!(fmt::until(NOW, NOW + 11_100), "3 giờ 5 phút");
    assert_eq!(fmt::until(NOW, NOW + 300), "5 phút");
    assert_eq!(fmt::until(NOW, NOW + 3_600), "1 giờ");
    assert_eq!(fmt::until(NOW, NOW + 2 * 86_400), "2 ngày");
    assert_eq!(fmt::until(NOW, NOW), "0 phút");
    assert_eq!(fmt::until(NOW, NOW - 10), "0 phút");

    assert_eq!(fmt::ago(NOW, NOW), "vừa xong");
    assert_eq!(fmt::ago(NOW - 30, NOW), "vừa xong");
    assert_eq!(fmt::ago(NOW + 10, NOW), "vừa xong");
    assert_eq!(fmt::ago(NOW - 12 * 60, NOW), "12 phút trước");
    assert_eq!(fmt::ago(NOW - 2 * 3_600, NOW), "2 giờ trước");
    assert_eq!(fmt::ago(NOW - 86_400, NOW), "hôm qua");
    assert_eq!(fmt::ago(NOW - 3 * 86_400, NOW), "3 ngày trước");
}

#[test]
fn fmt_reset_bytes_weekday_date_greeting() {
    let c = clock_now();
    assert_eq!(fmt::reset(&c, NOW + 4_200), "15:15");
    assert_eq!(fmt::reset(&c, NOW + 327_300), "09:00 thứ 2");
    assert_eq!(fmt::reset(&c, NOW + 545_700), "21:40 thứ 4");
    // Chủ nhật (thứ 5 + 3 ngày = CN)
    assert_eq!(fmt::reset(&c, NOW + 3 * 86_400 - 5 * 3_600 - 5 * 60), "09:00 chủ nhật");
    // Lệch giây giữa phút vẫn tính đúng phút làm mới.
    let c_mid = Clock { unix: NOW + 42, ..c };
    assert_eq!(fmt::reset(&c_mid, NOW + 4_200), "15:15");

    assert_eq!(fmt::bytes(19 * GB / 10), "1,9 GB");
    assert_eq!(fmt::bytes(860 * MB), "860 MB");
    assert_eq!(fmt::bytes(GB), "1,0 GB");
    assert_eq!(fmt::bytes(512 * KB), "512 KB");
    assert_eq!(fmt::bytes(500), "500 B");

    assert_eq!(fmt::weekday(0), "thứ 2");
    assert_eq!(fmt::weekday(3), "thứ 5");
    assert_eq!(fmt::weekday(5), "thứ 7");
    assert_eq!(fmt::weekday(6), "chủ nhật");
    assert_eq!(fmt::date(&c), "Thứ 5, 24 tháng 12");
    let sun = Clock { day: 27, weekday: 6, ..c };
    assert_eq!(fmt::date(&sun), "Chủ nhật, 27 tháng 12");

    assert_eq!(fmt::greeting(3), "Chào buổi tối");
    assert_eq!(fmt::greeting(4), "Chào buổi sáng");
    assert_eq!(fmt::greeting(10), "Chào buổi sáng");
    assert_eq!(fmt::greeting(11), "Chào buổi trưa");
    assert_eq!(fmt::greeting(12), "Chào buổi trưa");
    assert_eq!(fmt::greeting(13), "Chào buổi chiều");
    assert_eq!(fmt::greeting(17), "Chào buổi chiều");
    assert_eq!(fmt::greeting(18), "Chào buổi tối");
    assert_eq!(fmt::greeting(23), "Chào buổi tối");
    assert_eq!(fmt::greeting(0), "Chào buổi tối");
}
