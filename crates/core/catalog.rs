use std::collections::BTreeMap;

pub type Entries = BTreeMap<String, String>;

pub fn fields(text: &str) -> Result<Vec<String>, String> {
    let mut result = Vec::new();
    let mut next = 0;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' | '}' if chars.peek() == Some(&c) => {
                chars.next();
            }
            '}' => return Err(format!("unexpected }} in {text}")),
            '{' => {
                let mut field = String::new();
                loop {
                    match chars.next() {
                        Some('}') => break,
                        Some(c) if c != '{' => field.push(c),
                        _ => return Err(format!("invalid field in {text}")),
                    }
                }
                if field.is_empty() || field.starts_with(':') {
                    field.insert_str(0, &next.to_string());
                    next += 1;
                }
                result.push(field);
            }
            _ => {}
        }
    }
    result.sort();
    Ok(result)
}

pub fn decode(s: &str) -> Result<String, String> {
    let mut result = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        result.push(if c == '\\' {
            match chars.next() {
                Some('n') => '\n',
                Some('t') => '\t',
                Some('r') => '\r',
                Some('\\') => '\\',
                Some('"') => '"',
                _ => return Err(format!("invalid escape in {s}")),
            }
        } else {
            c
        });
    }
    Ok(result)
}

pub fn parse(input: &str) -> Result<(&str, Entries), String> {
    let mut lines = input.lines();
    let name = lines.next().unwrap_or_default().trim();
    if name.is_empty() || name.contains('\t') {
        return Err("missing native name".into());
    }
    let mut entries = Entries::new();
    for line in lines.filter(|s| !s.is_empty()) {
        let (key, value) = line
            .split_once('\t')
            .ok_or_else(|| format!("missing tab in {line}"))?;
        let key = decode(key)?;
        let value = decode(value)?;
        if key.is_empty() || value.contains('\0') || entries.contains_key(&key) {
            return Err(format!("duplicate or invalid key {key:?}"));
        }
        if !value.is_empty() && fields(&key)? != fields(&value)? {
            return Err(format!("incorrect placeholders for {key:?}"));
        }
        entries.insert(key, value);
    }
    Ok((name, entries))
}
