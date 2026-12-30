//! Kho tạm: nhận loại đoạn vừa chép, lọc và tìm trong danh sách.

use crate::color::Color;
use crate::data::{Clip, ClipKind};
use crate::search::bare;

/// Dòng hiện trong danh sách dài tối đa chừng này ký tự.
pub const MAX_LINE_CHARS: usize = 200;
/// JSON dài hơn thì không đọc thử, coi là chữ.
const MAX_JSON_BYTES: usize = 1024 * 1024;
const COMMANDS: &[&str] = &[
    "npm", "pnpm", "yarn", "bun", "cargo", "git", "docker", "python", "pip", "uv", "node", "npx",
    "gh", "cd", "curl", "winget", "dotnet", "go",
];
/// Đầu dòng chỉ gặp trong mã nguồn.
const CODE_STARTS: &[&str] = &[
    "fn ", "pub ", "impl ", "use ", "def ", "class ", "import ", "from ", "#include", "function ", "const ",
    "let ", "var ", "package ", "public ", "private ", "return ", "if (", "for (", "while (", "#!/",
];

/// Loại và dòng để hiện của một đoạn chữ.
pub fn classify(text: &str) -> (ClipKind, String) {
    let t = text.trim();
    let line = |s: &str| one_line(s, MAX_LINE_CHARS);
    if let Some(d) = parse_link(t) {
        return (ClipKind::Link, line(d));
    }
    if let Some(c) = parse_color(t) {
        return (ClipKind::Color(c), line(t));
    }
    if is_json(t) {
        return (ClipKind::Json, line(t));
    }
    if !t.contains(['\n', '\r']) && t.split_whitespace().next().is_some_and(|w| COMMANDS.contains(&w)) {
        return (ClipKind::Command, line(t));
    }
    if is_code(t) {
        return (ClipKind::Code, line(t));
    }
    (ClipKind::Text, line(t))
}

fn is_json(t: &str) -> bool {
    let wrapped = (t.starts_with('{') && t.ends_with('}')) || (t.starts_with('[') && t.ends_with(']'));
    wrapped && t.len() <= MAX_JSON_BYTES && serde_json::from_str::<serde::de::IgnoredAny>(t).is_ok()
}

/// Chỉ nhận khi chắc: có `#!` ở dòng đầu, hoặc từ hai dòng với nửa số dòng kết thúc bằng `;`, `{`, `}`, hoặc có dòng mở đầu bằng từ khoá kèm ký hiệu.
fn is_code(t: &str) -> bool {
    let lines: Vec<&str> = t.lines().map(str::trim).filter(|l| !l.is_empty()).take(64).collect();
    if lines.len() < 2 {
        return false;
    }
    if lines[0].starts_with("#!/") {
        return true;
    }
    let keyword = |l: &str| CODE_STARTS.iter().any(|k| l.starts_with(k));
    let ends = lines.iter().filter(|l| l.ends_with([';', '{', '}']) || (l.ends_with(':') && keyword(l))).count();
    let starts = lines.iter().any(|l| keyword(l));
    ends * 2 >= lines.len() || (starts && ends >= 1 && t.contains(['{', '(', ';', '=']))
}

/// Phần sau `prefix`, không phân biệt hoa thường. `get` vì chữ có dấu có thể nằm vắt qua chỗ cắt.
fn after<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    s.get(..prefix.len()).filter(|p| p.eq_ignore_ascii_case(prefix)).map(|_| &s[prefix.len()..])
}

fn parse_link(s: &str) -> Option<&str> {
    if s.chars().any(char::is_whitespace) {
        return None;
    }
    let (rest, display) = if let Some(rest) = after(s, "https://") { (rest, rest) } else { (after(s, "http://")?, s) };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let domain = host.contains('.') && !host.starts_with('.') && !host.ends_with('.') && !host.contains("..");
    let local = host.eq_ignore_ascii_case("localhost") || after(host, "localhost:").is_some();
    (!host.is_empty() && (domain || local || host.starts_with('['))).then_some(display)
}

fn parse_color(s: &str) -> Option<Color> {
    if let Some(hex) = s.strip_prefix('#') {
        let b = hex.as_bytes();
        if !b.iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
        let nib = |i| u8::from_str_radix(&hex[i..i + 1], 16).ok().map(|v| v * 17);
        let byte = |i| u8::from_str_radix(&hex[i..i + 2], 16).ok();
        return match b.len() {
            3 => Some(Color { r: nib(0)?, g: nib(1)?, b: nib(2)?, a: 1.0 }),
            4 => Some(Color { r: nib(0)?, g: nib(1)?, b: nib(2)?, a: f32::from(nib(3)?) / 255.0 }),
            6 => Some(Color::rgb(u32::from_str_radix(hex, 16).ok()?)),
            8 => Some(Color { r: byte(0)?, g: byte(2)?, b: byte(4)?, a: f32::from(byte(6)?) / 255.0 }),
            _ => None,
        };
    }
    let num = |v: &str, max: f32| v.parse::<f32>().ok().filter(|n| (0.0..=max).contains(n));
    let alpha = |v: &str| {
        if let Some(pct) = v.strip_suffix('%') {
            num(pct, 100.0).map(|n| n / 100.0)
        } else {
            num(v, 1.0)
        }
    };
    if let Some(inner) = after(s, "hsl(") {
        let p = fn_args(inner)?;
        let [h, sat, l] = p[..] else { return None };
        let h = num(h.strip_suffix("deg").unwrap_or(h), 360.0)?;
        let sat = num(sat.strip_suffix('%')?, 100.0)? / 100.0;
        let l = num(l.strip_suffix('%')?, 100.0)? / 100.0;
        return Some(hsl(h, sat, l, 1.0));
    }
    if let Some(inner) = after(s, "hsla(") {
        let p = fn_args(inner)?;
        let [h, sat, l, a] = p[..] else { return None };
        let h = num(h.strip_suffix("deg").unwrap_or(h), 360.0)?;
        let sat = num(sat.strip_suffix('%')?, 100.0)? / 100.0;
        let l = num(l.strip_suffix('%')?, 100.0)? / 100.0;
        return Some(hsl(h, sat, l, alpha(a)?));
    }
    if let Some(inner) = after(s, "rgba(") {
        let p = fn_args(inner)?;
        let [r, g, b, a] = p[..] else { return None };
        return Some(Color { r: r.parse().ok()?, g: g.parse().ok()?, b: b.parse().ok()?, a: alpha(a)? });
    }
    let p = fn_args(after(s, "rgb(")?)?;
    let [r, g, b] = p[..] else { return None };
    Some(Color { r: r.parse().ok()?, g: g.parse().ok()?, b: b.parse().ok()?, a: 1.0 })
}

fn fn_args(inner: &str) -> Option<Vec<&str>> {
    inner.strip_suffix(')').map(|p| p.split(',').map(str::trim).collect())
}

fn hsl(h: f32, s: f32, l: f32, a: f32) -> Color {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = (h % 360.0) / 60.0;
    let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
    let (r, g, b) = match hp as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    let to = |v: f32| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    Color { r: to(r), g: to(g), b: to(b), a }
}

/// Gộp khoảng trắng, cắt ở `max_chars` mà không tách cụm ký tự.
pub fn one_line(text: &str, max_chars: usize) -> String {
    // Chỉ gom phần đầu dư 64 ký tự để không quét hết chuỗi nhiều MB.
    let (mut flat, mut space) = (Vec::with_capacity(max_chars.min(text.len()) + 64), false);
    for ch in text.chars() {
        if ch.is_whitespace() {
            space = !flat.is_empty();
            continue;
        }
        if std::mem::take(&mut space) {
            flat.push(' ');
        }
        flat.push(ch);
        if flat.len() >= max_chars + 64 {
            break;
        }
    }
    let extend = |c: char| {
        matches!(
            c as u32,
            0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF
                | 0xFE00..=0xFE0F | 0xFE20..=0xFE2F | 0x1F3FB..=0x1F3FF | 0xE0020..=0xE007F | 0xE0100..=0xE01EF
        )
    };
    let regional = |c: char| (0x1F1E6..=0x1F1FF).contains(&(c as u32));
    let (mut out, mut i, mut count) = (String::new(), 0, 0);
    while i < flat.len() {
        let start = i;
        i += 1;
        if regional(flat[start]) && i < flat.len() && regional(flat[i]) {
            i += 1;
        }
        while i < flat.len() {
            if extend(flat[i]) {
                i += 1;
            } else if flat[i] == '\u{200D}' && i + 1 < flat.len() {
                i += 2;
            } else {
                break;
            }
        }
        if count + (i - start) > max_chars {
            break;
        }
        out.extend(&flat[start..i]);
        count += i - start;
    }
    out
}

/// Tách dòng của liên kết thành phần tên miền (hiện đậm) và phần sau (hiện nhạt).
pub fn link_parts(line: &str) -> (&str, &str) {
    let skip = if after(line, "https://").is_some() {
        8
    } else if after(line, "http://").is_some() {
        7
    } else {
        0
    };
    let cut = line[skip..].find(['/', '?', '#']).map_or(line.len(), |i| skip + i);
    line.split_at(cut)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Filter {
    #[default]
    All,
    Text,
    Code,
    Link,
    Image,
    Files,
    Pinned,
}

pub const FILTERS: crate::lang::Table<(Filter, &'static str)> = crate::lang::table!(label, [
    (Filter::All, label("Tất cả", "All")),
    (Filter::Text, label("Chữ", "Text")),
    (Filter::Code, label("Mã", "Code")),
    (Filter::Link, label("Liên kết", "Links")),
    (Filter::Image, label("Ảnh", "Images")),
    (Filter::Files, "File"),
    (Filter::Pinned, label("Đã ghim", "Pinned")),
]);

impl Filter {
    pub fn takes(self, c: &Clip) -> bool {
        match self {
            Self::All => true,
            Self::Text => matches!(c.kind, ClipKind::Text | ClipKind::Color(_)),
            Self::Code => matches!(c.kind, ClipKind::Code | ClipKind::Json | ClipKind::Command),
            Self::Link => c.kind == ClipKind::Link,
            Self::Image => matches!(c.kind, ClipKind::Image(..)),
            Self::Files => matches!(c.kind, ClipKind::Files(_)),
            Self::Pinned => c.pinned,
        }
    }
}

/// Các mục đang hiện theo bộ lọc và ô tìm, giữ thứ tự của kho.
pub fn shown<'a>(clips: &'a [Clip], filter: Filter, query: &str) -> Vec<&'a Clip> {
    let q = bare(query.trim());
    let words: Vec<&str> = q.split_whitespace().collect();
    clips
        .iter()
        .filter(|c| {
            if !filter.takes(c) {
                return false;
            }
            if words.is_empty() {
                return true;
            }
            let hay = bare(&c.line);
            words.iter().all(|w| hay.contains(w))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(id: u32, kind: ClipKind, line: &str, pinned: bool) -> Clip {
        Clip { id, kind, line: line.into(), thumb: None, at: 0, pinned }
    }

    #[test]
    fn classifies_links_colors_commands_and_text() {
        let cases: &[(&str, ClipKind, &str)] = &[
            ("https://github.com/tokio-rs/tokio/pull/7012", ClipKind::Link, "github.com/tokio-rs/tokio/pull/7012"),
            ("http://localhost:5173/login", ClipKind::Link, "http://localhost:5173/login"),
            ("http://LOCALHOST:3000/api", ClipKind::Link, "http://LOCALHOST:3000/api"),
            ("https://.", ClipKind::Text, "https://."),
            ("https://..", ClipKind::Text, "https://.."),
            ("hsl(0, 100, 50)", ClipKind::Text, "hsl(0, 100, 50)"),
            ("rgba(221, 159, 126, 0.5)", ClipKind::Color(Color { r: 221, g: 159, b: 126, a: 0.5 }), "rgba(221, 159, 126, 0.5)"),
            ("hsla(0, 100%, 50%, 0.5)", ClipKind::Color(Color { r: 255, g: 0, b: 0, a: 0.5 }), "hsla(0, 100%, 50%, 0.5)"),
            ("#dd9f7e80", ClipKind::Color(Color { r: 0xdd, g: 0x9f, b: 0x7e, a: 0x80 as f32 / 255.0 }), "#dd9f7e80"),
            ("#f0a", ClipKind::Color(Color::rgb(0xff00aa)), "#f0a"),
            ("#dd9f7e", ClipKind::Color(Color::rgb(0xdd9f7e)), "#dd9f7e"),
            ("rgb(221, 159, 126)", ClipKind::Color(Color::rgb(0xdd9f7e)), "rgb(221, 159, 126)"),
            ("hsl(0, 100%, 50%)", ClipKind::Color(Color::rgb(0xff0000)), "hsl(0, 100%, 50%)"),
            ("hsl(120, 100%, 25%)", ClipKind::Color(Color::rgb(0x008000)), "hsl(120, 100%, 25%)"),
            ("HSL(240deg, 100%, 50%)", ClipKind::Color(Color::rgb(0x0000ff)), "HSL(240deg, 100%, 50%)"),
            ("npm run dev", ClipKind::Command, "npm run dev"),
            ("cargo test -p pilune-platform", ClipKind::Command, "cargo test -p pilune-platform"),
            ("git status", ClipKind::Command, "git status"),
            ("go test ./...", ClipKind::Command, "go test ./..."),
            ("git status\ngit diff", ClipKind::Text, "git status git diff"),
            ("  Go to  the\nstore  ", ClipKind::Text, "Go to the store"),
            ("rgb(300, 0, 0)", ClipKind::Text, "rgb(300, 0, 0)"),
            ("hsl(400, 10%, 10%)", ClipKind::Text, "hsl(400, 10%, 10%)"),
            ("hsl(", ClipKind::Text, "hsl("),
            ("Xem https://example.com nhé", ClipKind::Text, "Xem https://example.com nhé"),
            // Dấu tiếng Việt nằm vắt qua đúng chỗ so với "rgb(", "hsl(", "http://" và "https://".
            ("Tiếng Việt có dấu", ClipKind::Text, "Tiếng Việt có dấu"),
            ("abcdefếgh", ClipKind::Text, "abcdefếgh"),
            ("abcdefgếh", ClipKind::Text, "abcdefgếh"),
            ("hsế(1,2,3)", ClipKind::Text, "hsế(1,2,3)"),
        ];
        for (input, want_kind, want_line) in cases {
            let (kind, line) = classify(input);
            assert_eq!((&kind, line.as_str()), (want_kind, *want_line), "input={input:?}");
        }
    }

    #[test]
    fn classifies_json_and_code_only_on_sure_signs() {
        let json = ["{\"tên\": \"Tasba\", \"số\": [1, 2]}", "[1, 2, 3]", "{}", "  {\n  \"a\": true\n}\n"];
        for s in json {
            assert_eq!(classify(s).0, ClipKind::Json, "{s:?}");
        }
        let code = [
            "fn main() {\n    println!(\"chào\");\n}",
            "def add(a, b):\n    return a + b\n",
            "const x = 1;\nconst y = 2;\nconsole.log(x + y);",
            "#include <stdio.h>\nint main(void) {\n  return 0;\n}",
            "SELECT id;\nSELECT name;",
            "#!/usr/bin/env bash\necho hello",
        ];
        for s in code {
            assert_eq!(classify(s).0, ClipKind::Code, "{s:?}");
        }
        // Không chắc thì là chữ thường: một dòng mã, JSON hỏng, văn xuôi có dấu câu.
        let text = [
            "const x = 1;",
            "{\"a\": }",
            "{ chưa xong",
            "[ghi chú] mua sữa",
            "Hôm nay trời đẹp.\nMai đi chơi nhé (nếu rảnh).",
            "from Hà Nội\nimport hàng về",
        ];
        for s in text {
            assert_eq!(classify(s).0, ClipKind::Text, "{s:?}");
        }
    }

    #[test]
    fn truncates_line_at_200_without_splitting_graphemes() {
        assert_eq!(classify(&format!("{}a\u{0301}bc", "x".repeat(199))).1, "x".repeat(199));
        assert_eq!(classify(&format!("{}👨‍👩‍👧‍👦z", "x".repeat(198))).1, "x".repeat(198));
        assert_eq!(classify(&format!("{}🇻🇳z", "x".repeat(199))).1, "x".repeat(199));
        assert_eq!(one_line("  một\n\nhai\tba ", 50), "một hai ba");
    }

    #[test]
    fn splits_link_into_host_and_rest() {
        assert_eq!(link_parts("github.com/tokio-rs/tokio"), ("github.com", "/tokio-rs/tokio"));
        assert_eq!(link_parts("http://localhost:5173/login?a=1"), ("http://localhost:5173", "/login?a=1"));
        assert_eq!(link_parts("example.com"), ("example.com", ""));
        assert_eq!(link_parts("tiếng.việt/đường"), ("tiếng.việt", "/đường"));
        assert_eq!(link_parts("example.com/a?url=http://b"), ("example.com", "/a?url=http://b"));
    }

    #[test]
    fn filters_by_kind_and_searches_without_marks() {
        let list = vec![
            clip(1, ClipKind::Text, "Cảm ơn bạn", true),
            clip(2, ClipKind::Link, "github.com/pilune", false),
            clip(3, ClipKind::Json, "{\"a\": 1}", false),
            clip(4, ClipKind::Command, "npm run dev", false),
            clip(5, ClipKind::Code, "fn main() {", false),
            clip(6, ClipKind::Image(10, 10), "Ảnh 10 × 10", false),
            clip(7, ClipKind::Files(2), "a.rs và 1 file khác", false),
            clip(8, ClipKind::Color(Color::rgb(0)), "#000", false),
        ];
        let ids = |f, q| shown(&list, f, q).iter().map(|c| c.id).collect::<Vec<_>>();
        assert_eq!(ids(Filter::All, ""), [1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(ids(Filter::Text, ""), [1, 8]);
        assert_eq!(ids(Filter::Code, ""), [3, 4, 5]);
        assert_eq!(ids(Filter::Link, ""), [2]);
        assert_eq!(ids(Filter::Image, ""), [6]);
        assert_eq!(ids(Filter::Files, ""), [7]);
        assert_eq!(ids(Filter::Pinned, ""), [1]);
        assert_eq!(ids(Filter::All, "cam on"), [1]);
        assert_eq!(ids(Filter::All, "cam ban"), [1]);
        assert_eq!(ids(Filter::All, "CẢM"), [1]);
        assert_eq!(ids(Filter::All, "  "), [1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(ids(Filter::Code, "npm"), [4]);
        assert!(ids(Filter::Link, "npm").is_empty());
    }
}
