//! Kho tạm: các phép biến đổi chữ. Dữ liệu sai thì trả lỗi nói rõ, không đụng bản gốc.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fix {
    JsonPretty,
    JsonMin,
    B64Decode,
    B64Encode,
    UrlDecode,
    UrlEncode,
    /// Bỏ khoảng trắng thừa.
    Squeeze,
    Upper,
    Lower,
    /// Sắp dòng theo chữ cái, không phân biệt dấu.
    Sort,
    /// Bỏ dòng trùng, giữ lần gặp đầu.
    Dedup,
}

pub const FIXES: crate::lang::Table<(Fix, &'static str)> = crate::lang::table!(label, [
    (Fix::JsonPretty, label("Định dạng JSON", "Format JSON")),
    (Fix::JsonMin, label("Nén JSON", "Minify JSON")),
    (Fix::B64Decode, label("Giải mã Base64", "Decode Base64")),
    (Fix::B64Encode, label("Mã hoá Base64", "Encode Base64")),
    (Fix::UrlDecode, label("Giải mã URL", "Decode URL")),
    (Fix::UrlEncode, label("Mã hoá URL", "Encode URL")),
    (Fix::Squeeze, label("Bỏ khoảng trắng thừa", "Trim whitespace")),
    (Fix::Upper, label("Chữ hoa", "Uppercase")),
    (Fix::Lower, label("Chữ thường", "Lowercase")),
    (Fix::Sort, label("Sắp dòng", "Sort lines")),
    (Fix::Dedup, label("Bỏ dòng trùng", "Remove duplicates")),
]);

use std::collections::HashSet;

use crate::search::bare;

pub fn apply(fix: Fix, text: &str) -> Result<String, String> {
    match fix {
        Fix::JsonPretty => format_json(text, true),
        Fix::JsonMin => format_json(text, false),
        Fix::B64Decode => b64_decode(text),
        Fix::B64Encode => Ok(b64_encode(text.as_bytes())),
        Fix::UrlDecode => url_decode(text),
        Fix::UrlEncode => Ok(url_encode(text)),
        Fix::Squeeze => Ok(squeeze(text)),
        Fix::Upper => Ok(text.to_uppercase()),
        Fix::Lower => Ok(text.to_lowercase()),
        Fix::Sort => Ok(sort_lines(text)),
        Fix::Dedup => Ok(dedup_lines(text)),
    }
}

fn format_json(text: &str, pretty: bool) -> Result<String, String> {
    if text.trim().is_empty() {
        return Err(crate::t!("Không có dữ liệu JSON để xử lý.", "No JSON data").into());
    }
    serde_json::from_str::<serde::de::IgnoredAny>(text)
        .map_err(|e| crate::tf!("JSON sai ở dòng {}, cột {}.", "Invalid JSON at line {}, column {}", e.line(), e.column()))?;

    let mut out = String::with_capacity(text.len() + if pretty { text.len() / 2 } else { 0 });
    let mut chars = text.chars().peekable();
    let (mut in_str, mut escape, mut depth) = (false, false, 0usize);
    let indent = |buf: &mut String, n: usize| {
        for _ in 0..n {
            buf.push_str("  ");
        }
    };
    while let Some(ch) = chars.next() {
        if in_str {
            out.push(ch);
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        if ch.is_ascii_whitespace() {
            continue;
        }
        match ch {
            '"' => {
                in_str = true;
                out.push('"');
            }
            '{' | '[' => {
                out.push(ch);
                let close = if ch == '{' { '}' } else { ']' };
                while chars.peek().is_some_and(|c| c.is_ascii_whitespace()) {
                    chars.next();
                }
                if chars.peek() == Some(&close) {
                    out.push(chars.next().unwrap());
                } else if pretty {
                    depth += 1;
                    out.push('\n');
                    indent(&mut out, depth);
                }
            }
            '}' | ']' => {
                if pretty {
                    depth = depth.saturating_sub(1);
                    out.push('\n');
                    indent(&mut out, depth);
                }
                out.push(ch);
            }
            ',' => {
                out.push(',');
                if pretty {
                    out.push('\n');
                    indent(&mut out, depth);
                }
            }
            ':' => {
                out.push(':');
                if pretty {
                    out.push(' ');
                }
            }
            _ => out.push(ch),
        }
    }
    Ok(out)
}

const B64_ALPHA: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn b64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0];
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        out.push(B64_ALPHA[usize::from(b0 >> 2)] as char);
        out.push(B64_ALPHA[usize::from(((b0 & 0x03) << 4) | (b1 >> 4))] as char);
        out.push(if chunk.len() > 1 { B64_ALPHA[usize::from(((b1 & 0x0f) << 2) | (b2 >> 6))] as char } else { '=' });
        out.push(if chunk.len() > 2 { B64_ALPHA[usize::from(b2 & 0x3f)] as char } else { '=' });
    }
    out
}

fn b64_decode(text: &str) -> Result<String, String> {
    let clean: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if clean.is_empty() {
        return Ok(String::new());
    }
    let pad = clean.iter().rev().take_while(|&&b| b == b'=').count();
    if pad > 2 || (pad > 0 && !clean.len().is_multiple_of(4)) {
        return Err(crate::t!("Chuỗi Base64 sai dấu đệm '='.", "Invalid Base64 padding '='").into());
    }
    let data = &clean[..clean.len() - pad];
    if data.is_empty() || data.len() % 4 == 1 || data.contains(&b'=') {
        return Err(crate::t!("Chuỗi Base64 có độ dài hoặc vị trí '=' không hợp lệ.", "Invalid Base64 length or '=' position").into());
    }
    let val = |b: u8| -> Result<u8, String> {
        match b {
            b'A'..=b'Z' => Ok(b - b'A'),
            b'a'..=b'z' => Ok(b - b'a' + 26),
            b'0'..=b'9' => Ok(b - b'0' + 52),
            b'+' | b'-' => Ok(62),
            b'/' | b'_' => Ok(63),
            _ => Err(crate::t!("Chuỗi Base64 chứa ký tự không hợp lệ.", "Invalid Base64 character").into()),
        }
    };
    let mut bytes = Vec::with_capacity(data.len() * 3 / 4);
    for chunk in data.chunks(4) {
        let v0 = val(chunk[0])?;
        let v1 = val(chunk[1])?;
        bytes.push((v0 << 2) | (v1 >> 4));
        if chunk.len() >= 3 {
            let v2 = val(chunk[2])?;
            bytes.push((v1 << 4) | (v2 >> 2));
            if chunk.len() == 4 {
                let v3 = val(chunk[3])?;
                bytes.push((v2 << 6) | v3);
            }
        }
    }
    String::from_utf8(bytes).map_err(|_| crate::t!("Dữ liệu Base64 giải mã ra không phải chữ UTF-8 hợp lệ.", "Decoded Base64 is not valid UTF-8").into())
}

fn url_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn url_decode(text: &str) -> Result<String, String> {
    let hex = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    };
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let (Some(&a), Some(&b)) = (bytes.get(i + 1), bytes.get(i + 2)) else {
                return Err(crate::t!("Mã hoá URL bị cắt dở sau dấu '%'.", "Truncated URL escape after '%'").into());
            };
            let (Some(hi), Some(lo)) = (hex(a), hex(b)) else {
                return Err(crate::t!("Mã hoá URL chứa ký tự thập lục phân không hợp lệ sau dấu '%'.", "Invalid hex digit after '%'").into());
            };
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| crate::t!("Chuỗi URL giải mã ra không phải chữ UTF-8 hợp lệ.", "Decoded URL is not valid UTF-8").into())
}

fn squeeze(text: &str) -> String {
    let lines: Vec<String> = text
        .lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect();
    let start = lines.iter().position(|l| !l.is_empty()).unwrap_or(lines.len());
    let end = lines.iter().rposition(|l| !l.is_empty()).map_or(start, |i| i + 1);
    let mut out = Vec::with_capacity(end - start);
    let mut prev_empty = false;
    for l in &lines[start..end] {
        if l.is_empty() {
            if !prev_empty {
                out.push(String::new());
                prev_empty = true;
            }
        } else {
            out.push(l.clone());
            prev_empty = false;
        }
    }
    out.join("\n")
}

fn sort_lines(text: &str) -> String {
    let trailing = text.ends_with('\n');
    let mut lines: Vec<&str> = text.lines().collect();
    lines.sort_by(|a, b| bare(a).cmp(&bare(b)).then_with(|| a.to_lowercase().cmp(&b.to_lowercase())).then_with(|| a.cmp(b)));
    let mut out = lines.join("\n");
    if trailing && !lines.is_empty() {
        out.push('\n');
    }
    out
}

fn dedup_lines(text: &str) -> String {
    let trailing = text.ends_with('\n');
    let mut seen = HashSet::new();
    let lines: Vec<&str> = text.lines().filter(|&l| seen.insert(l)).collect();
    let mut out = lines.join("\n");
    if trailing && !lines.is_empty() {
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use Fix::*;

    #[test]
    fn json_pretty_and_min_keep_key_order_and_strings() {
        let src = r#"{"tên":"Phố {cổ}","z":[1,2.50,{"b":null}],"a":"x\"y","e":{},"r":[]}"#;
        let pretty = apply(JsonPretty, src).unwrap();
        assert_eq!(
            pretty,
            "{\n  \"tên\": \"Phố {cổ}\",\n  \"z\": [\n    1,\n    2.50,\n    {\n      \"b\": null\n    }\n  ],\n  \"a\": \"x\\\"y\",\n  \"e\": {},\n  \"r\": []\n}"
        );
        assert_eq!(apply(JsonMin, &pretty).unwrap(), src);
        assert_eq!(apply(JsonMin, " [ 1 ,\n 2 ] ").unwrap(), "[1,2]");
    }

    #[test]
    fn json_errors_say_where() {
        let e = apply(JsonPretty, "{\"a\": 1,\n \"b\": }").unwrap_err();
        assert!(e.contains("dòng 2"), "{e}");
        assert!(apply(JsonMin, "").is_err());
        assert!(apply(JsonPretty, "chào bạn").is_err());
    }

    #[test]
    fn base64_round_trips_vietnamese_and_rejects_garbage() {
        assert_eq!(apply(B64Encode, "Man").unwrap(), "TWFu");
        assert_eq!(apply(B64Encode, "Ma").unwrap(), "TWE=");
        assert_eq!(apply(B64Encode, "M").unwrap(), "TQ==");
        assert_eq!(apply(B64Encode, "").unwrap(), "");
        assert_eq!(apply(B64Encode, "Việt").unwrap(), "Vmnhu4d0");
        assert_eq!(apply(B64Decode, "Vmnhu4d0").unwrap(), "Việt");
        assert_eq!(apply(B64Decode, " Vmnh\r\nu4d0 ").unwrap(), "Việt");
        assert_eq!(apply(B64Decode, "TQ").unwrap(), "M");
        assert_eq!(apply(B64Decode, "TWE=").unwrap(), "Ma");
        let s = "Tiếng Việt có dấu: ắ ằ ẳ ẵ ặ đ 👍";
        assert_eq!(apply(B64Decode, &apply(B64Encode, s).unwrap()).unwrap(), s);
        // Bảng chữ cho URL: 0xFB 0xFF -> "+/8" hoặc "-_8".
        assert_eq!(apply(B64Decode, "-_8").unwrap_err(), apply(B64Decode, "+/8").unwrap_err());
        for bad in ["abc$", "A", "TQ=a", "T===", "===="] {
            assert!(apply(B64Decode, bad).is_err(), "{bad:?}");
        }
        assert!(apply(B64Decode, "/w==").unwrap_err().contains("không phải chữ"));
    }

    #[test]
    fn url_round_trips_vietnamese_and_rejects_garbage() {
        let s = "Việt Nam & bạn?";
        let enc = apply(UrlEncode, s).unwrap();
        assert_eq!(enc, "Vi%E1%BB%87t%20Nam%20%26%20b%E1%BA%A1n%3F");
        assert_eq!(apply(UrlDecode, &enc).unwrap(), s);
        assert_eq!(apply(UrlDecode, "a+b%2Fc").unwrap(), "a+b/c");
        assert_eq!(apply(UrlEncode, "a-b_c.d~e").unwrap(), "a-b_c.d~e");
        for bad in ["%zz", "100%", "%E1%BB", "%4"] {
            assert!(apply(UrlDecode, bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn squeeze_case_sort_dedup_handle_vietnamese() {
        assert_eq!(apply(Squeeze, "  Xin   chào \t bạn  \n\n\n\n  dòng   hai  \n").unwrap(), "Xin chào bạn\n\ndòng hai");
        assert_eq!(apply(Upper, "tiếng việt đẹp").unwrap(), "TIẾNG VIỆT ĐẸP");
        assert_eq!(apply(Lower, "TIẾNG VIỆT ĐẸP").unwrap(), "tiếng việt đẹp");
        assert_eq!(apply(Sort, "chuối\nanh\nảnh\nBưởi\nam").unwrap(), "am\nanh\nảnh\nBưởi\nchuối");
        assert_eq!(apply(Sort, "b\r\na\r\n").unwrap(), "a\nb\n");
        assert_eq!(apply(Dedup, "a\nb\na\nB\nb\nđ\nđ").unwrap(), "a\nb\nB\nđ");
        assert_eq!(apply(Upper, "").unwrap(), "");
    }
}
