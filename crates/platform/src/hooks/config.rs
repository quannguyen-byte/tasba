//! Chỉ sửa các đoạn thuộc Pilune. Vị trí RawValue tính trên bản che ghi chú cùng số byte.
use super::EVENTS;
use serde_json::{Value, json, value::RawValue};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::Path,
};

type Object<'a> = BTreeMap<String, &'a RawValue>;
const BAD: io::ErrorKind = io::ErrorKind::InvalidData;

fn masked(s: &str) -> io::Result<String> {
    let mut b = s.as_bytes().to_vec();
    let mut i = 0;
    let mut quoted = false;
    while i < b.len() {
        match b[i] {
            b'"' => quoted = !quoted,
            b'\\' if quoted => i += 1,
            b'/' if !quoted => {
                let start = i;
                match b.get(i + 1) {
                    Some(b'/') => {
                        while i < b.len() && !matches!(b[i], b'\r' | b'\n') {
                            i += 1;
                        }
                    }
                    Some(b'*') => {
                        i += 2;
                        while b.get(i..i + 2) != Some(b"*/") {
                            if i >= b.len() {
                                return Err(BAD.into());
                            }
                            i += 1;
                        }
                        i += 2;
                    }
                    _ => return Err(BAD.into()),
                }
                b[start..i].fill(b' ');
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    String::from_utf8(b).map_err(|_| BAD.into())
}

fn handler(tool: &str, exe: &str) -> String {
    let command = if tool == "claude" {
        json!({"type":"command","command":exe,"args":["--hook",tool]})
    } else {
        json!({"type":"command","command":format!("\"{exe}\" --hook {tool}")})
    };
    json!({"hooks":[command]}).to_string()
}

fn ours(raw: &str, tool: &str) -> bool {
    let Ok(v) = serde_json::from_str::<Value>(raw) else {
        return false;
    };
    let Some(cmd) = v["hooks"][0]["command"].as_str() else {
        return false;
    };
    let exe = if tool == "claude" {
        cmd
    } else {
        let Some(path) = cmd
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix(&format!("\" --hook {tool}")))
        else {
            return false;
        };
        path
    };
    if !Path::new(exe)
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("tasba.exe") || name.eq_ignore_ascii_case("pilune.exe"))
    {
        return false;
    }
    let expected = handler(tool, exe);
    v == serde_json::from_str::<Value>(&expected).unwrap()
}

// Dấu cách và tab sau dấu hai chấm nhận biết khoá do Pilune tạo khi gỡ mục cuối.
fn member(key: &str) -> String {
    format!("\"{key}\": \t")
}

fn edit(
    s: &mut String,
    key: &str,
    tool: &str,
    command: &str,
    on: Option<bool>,
) -> io::Result<bool> {
    let clean = masked(s)?;
    let root: Object = serde_json::from_str(&clean)?;
    let Some(hooks) = root.get("hooks") else {
        if on == Some(true) {
            let pos = clean.find('{').ok_or(BAD)? + 1;
            s.insert_str(
                pos,
                &format!(
                    "{}{{}}{}",
                    member("hooks"),
                    if root.is_empty() { "" } else { "," }
                ),
            );
            return edit(s, key, tool, command, on);
        }
        return Ok(false);
    };
    let offset = |v: &RawValue| v.get().as_ptr() as usize - clean.as_ptr() as usize;
    let fields: Object = serde_json::from_str(hooks.get())?;
    let mut remove = None;
    if let Some(array) = fields.get(key) {
        let list: Vec<&RawValue> = serde_json::from_str(array.get())?;
        let found = list.iter().find(|v| ours(v.get(), tool));
        if let Some(v) = found {
            let pos = offset(v);
            if on != Some(false) {
                if serde_json::from_str::<Value>(v.get())?
                    != serde_json::from_str::<Value>(command)?
                {
                    s.replace_range(pos..pos + v.get().len(), command);
                }
                return Ok(true);
            }
            remove = Some((pos, pos + v.get().len()));
        } else if on == Some(true) {
            s.insert_str(
                offset(array) + 1,
                &format!("{command}{}", if list.is_empty() { "" } else { "," }),
            );
            return Ok(true);
        }
        let prefix = member(key);
        if remove.is_some()
            && list.len() == 1
            && s[..offset(array)].ends_with(&prefix)
            && array.get().len() == list[0].get().len() + 2
        {
            remove = Some((
                offset(array) - prefix.len(),
                offset(array) + array.get().len(),
            ));
        }
    } else if on == Some(true) {
        s.insert_str(
            offset(hooks) + 1,
            &format!(
                "{}[{command}]{}",
                member(key),
                if fields.is_empty() { "" } else { "," }
            ),
        );
        return Ok(true);
    }
    if let Some((start, end)) = remove {
        cut(s, &clean, start, end);
    }
    Ok(false)
}

fn cut(s: &mut String, clean: &str, start: usize, end: usize) {
    let next = clean.len() - clean[end..].trim_start().len();
    let prev = clean[..start].trim_end().len();
    if clean[next..].starts_with(',') {
        s.remove(next);
    }
    s.replace_range(start..end, "");
    if !clean[next..].starts_with(',') && clean[..prev].ends_with(',') {
        s.remove(prev - 1);
    }
}

fn read(path: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub(super) fn update(path: &Path, tool: &str, exe: &str, on: Option<bool>) -> io::Result<bool> {
    let old = read(path)?;
    let backup = path.with_extension("json.pilune-old");
    let mut s = old.clone().unwrap_or_default();
    if s.trim().is_empty() {
        if on != Some(true) {
            return Ok(false);
        }
        s.push_str("{}");
    }
    let command = handler(tool, exe);
    let (mut all, mut any) = (true, false);
    for key in EVENTS {
        let has = edit(&mut s, key, tool, &command, on)?;
        (all, any) = (all && has, any || has);
    }
    // Chỉ đọc: còn một dòng của Pilune là công cụ vẫn đang gửi tin, nên coi là đang bật.
    let all = if on.is_none() { any } else { all };
    // Đánh dấu tệp mới ngay sau khoá do Pilune chèn. Không dựa vào việc
    // bản sao còn tồn tại để quyết định có được xoá tệp hay không.
    const CREATED: &str = "{\"hooks\": \t\t";
    if old.is_none() {
        s.insert(1 + member("hooks").len(), '\t');
    }
    let created = s.starts_with(CREATED);
    let clean = masked(&s)?;
    let root: Object = serde_json::from_str(&clean)?;
    if on == Some(false)
        && old.as_deref() != Some(&s)
        && let Some(h) = root.get("hooks")
    {
        let pos = h.get().as_ptr() as usize - clean.as_ptr() as usize;
        let prefix = if created {
            CREATED[1..].to_owned()
        } else {
            member("hooks")
        };
        if h.get() == "{}" && s[..pos].ends_with(&prefix) {
            cut(&mut s, &clean, pos - prefix.len(), pos + 2);
        }
    }
    if old.as_deref() == Some(&s) {
        return Ok(all);
    }
    let delete = created && s == "{}";
    if on == Some(false)
        && s.trim() == "{}"
        && !delete
        && let Some(original) = read(&backup)?
        && original.trim().is_empty()
        && s == format!("{original}{{}}")
    {
        s = original;
    }
    if !s.trim().is_empty() {
        serde_json::from_str::<Object>(&masked(&s)?)?;
    }
    fs::create_dir_all(path.parent().ok_or(BAD)?)?;
    if let Some(original) = &old
        && !created
        && !backup.try_exists()?
    {
        let mut file = fs::File::create_new(&backup)?;
        file.write_all(original.as_bytes())?;
        file.sync_all()?;
    }
    if read(path)? != old {
        return Err(io::ErrorKind::WouldBlock.into());
    }
    if delete {
        fs::remove_file(path)?;
    } else {
        let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
        let mut f = fs::File::create_new(&tmp)?;
        let result = (|| {
            f.write_all(s.as_bytes())?;
            f.sync_all()?;
            drop(f);
            if read(path)? != old {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            fs::rename(&tmp, path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result?;
    }
    Ok(all)
}
