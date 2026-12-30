//! Xác định công cụ và tên hiển thị của agent từ định danh và tên model.

use crate::data::Tool;

/// Đổi định danh nguồn và tên model thành công cụ + tên ngắn hiển thị trên giao diện.
/// Ví dụ: `("antigravity_2", "gemini-4-neon")` → `(Tool::Antigravity, "Neon")`.
pub fn display(instance: &str, model: &str) -> (Tool, String) {
    let inst = instance.rsplit_once(':').map_or(instance, |(_, s)| s).trim();
    let tool = tool_of(inst);
    let name = model_name(model).unwrap_or_else(|| default_name(tool, inst));
    (tool, name)
}

fn tool_of(inst: &str) -> Tool {
    let low = inst.to_ascii_lowercase();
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

fn default_name(tool: Tool, inst: &str) -> String {
    match tool {
        Tool::Claude => "Claude".into(),
        Tool::Codex => "Codex".into(),
        Tool::Antigravity => "Antigravity".into(),
        Tool::Cursor => "Cursor".into(),
        Tool::CommandCode => "Command Code".into(),
        Tool::OpenCode => "OpenCode".into(),
        Tool::Other => {
            if inst.is_empty() {
                "Agent".into()
            } else {
                capitalize(inst)
            }
        }
    }
}

fn model_name(raw: &str) -> Option<String> {
    let without_provider = raw.rsplit_once('/').map_or(raw, |(_, m)| m);
    let without_paren = without_provider.split('(').next().unwrap_or(without_provider);
    let clean = without_paren.split(':').next().unwrap_or(without_paren).trim();
    if clean.is_empty() {
        return None;
    }

    let tokens: Vec<&str> = clean.split(['-', '_', ' ']).filter(|t| !t.is_empty()).collect();
    const KNOWN: &[(&str, &str)] = &[
        ("neon", "Neon"),
        ("astra", "Astra"),
        ("helium", "Helium"),
        ("carbon", "Carbon"),
        ("hydrogen", "Hydrogen"),
        ("argon", "Argon"),
        ("opus", "Opus"),
        ("sonnet", "Sonnet"),
        ("haiku", "Haiku"),
        ("codex", "Codex"),
        ("flash", "Flash"),
    ];
    for &(needle, label) in KNOWN {
        if tokens.iter().any(|t| t.eq_ignore_ascii_case(needle)) {
            return Some(label.into());
        }
    }
    if let Some((_, inside)) = without_provider.split_once('(') {
        let paren_tokens = inside.split(['-', '_', ' ', ')']).filter(|t| !t.is_empty());
        for t in paren_tokens {
            if let Some(&(_, label)) = KNOWN.iter().find(|&&(needle, _)| t.eq_ignore_ascii_case(needle)) {
                return Some(label.into());
            }
        }
    }

    if let Some(rest) = clean.get(..3).filter(|p| p.eq_ignore_ascii_case("gpt")).map(|_| &clean[3..])
        && (rest.is_empty() || rest.starts_with(['-', ' ', '_']))
    {
        return Some(format!("GPT{rest}"));
    }
    if let Some(first) = tokens.first()
        && first.eq_ignore_ascii_case("gemini")
    {
        let meaningful: Vec<&str> = tokens[1..]
            .iter()
            .copied()
            .filter(|t| !is_version_or_tag(t))
            .collect();
        if let Some(&last) = meaningful.last() {
            if matches!(last.to_ascii_lowercase().as_str(), "pro" | "ultra" | "nano" | "lite") {
                return Some(format!("Gemini {}", capitalize(last)));
            }
            return Some(capitalize(last));
        }
        return Some("Gemini".into());
    }

    Some(capitalize(clean))
}

fn is_version_or_tag(s: &str) -> bool {
    let low = s.to_ascii_lowercase();
    matches!(low.as_str(), "preview" | "latest" | "exp" | "beta" | "thinking")
        || s.bytes().all(|b| b.is_ascii_digit() || b == b'.' || b == b'v' || b == b'V')
}

fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => format!("{}{}", c.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

pub fn token_label(used: u64, limit: Option<u64>) -> String {
    let number = |n: u64| crate::fmt::group_thousands(&n.to_string());
    match limit {
        Some(n) => crate::tf!("{} trên {} token", "{} of {} tokens", number(used), number(n)),
        None => crate::tf!("{} token", "{} tokens", number(used)),
    }
}
