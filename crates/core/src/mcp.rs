//! MCP server definitions, profiles, and CLI config snippets for Ask AI chat.
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Server {
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub secrets: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub name: String,
    #[serde(default)]
    pub servers: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Store {
    #[serde(default)]
    pub servers: Vec<Server>,
    #[serde(default)]
    pub profiles: Vec<Profile>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McpCli {
    ClaudeCode,
    Cursor,
    CommandCode,
}

impl McpCli {
    pub const ALL: [Self; 3] = [Self::ClaudeCode, Self::Cursor, Self::CommandCode];

    pub fn label(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Cursor => "Cursor",
            Self::CommandCode => "Command Code",
        }
    }
}

/// One imported server row: valid rows carry `server` and secret `values`; invalid or disabled rows carry `reason`.
#[derive(Clone, PartialEq, Eq)]
pub struct Found {
    pub name: String,
    pub server: Option<Server>,
    pub values: Vec<(String, String)>,
    pub reason: Option<&'static str>,
}

impl fmt::Debug for Found {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Found")
            .field("name", &self.name)
            .field("server", &self.server)
            .field(
                "values",
                &self
                    .values
                    .iter()
                    .map(|(k, _)| k.as_str())
                    .collect::<Vec<_>>(),
            )
            .field("reason", &self.reason)
            .finish()
    }
}

pub fn valid_name(s: &str) -> bool {
    let n = s.len();
    (1..=40).contains(&n)
        && !s.contains("__")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

impl Server {
    // Credential targets are case insensitive. Bind even the case of URL paths.
    pub fn credential_id(&self) -> String {
        let mut id = format!("{}/", self.name);
        for byte in self.url.bytes() {
            use std::fmt::Write;
            let _ = write!(id, "{byte:02x}");
        }
        id
    }
}

pub fn valid_secret_name(s: &str) -> bool {
    s.len() <= 64
        && !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

// Only plain HTTPS endpoints. Credentials go in separate header fields.
pub fn valid_url(s: &str) -> bool {
    let Some(rest) = s.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split('/').next().unwrap_or("");
    !host.is_empty()
        && s.len() <= 512
        && host
            .split('.')
            .all(|label| !label.is_empty() && !label.starts_with('-') && !label.ends_with('-'))
        && rest
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~/".contains(&b))
}

fn name_taken<'a>(mut items: impl Iterator<Item = &'a str>, name: &str) -> bool {
    items.any(|n| n.eq_ignore_ascii_case(name))
}

fn validate(store: Store) -> Result<Store, &'static str> {
    if store.servers.len() > 64 || store.profiles.len() > 64 {
        return Err(mcp_setup_error());
    }
    for (i, server) in store.servers.iter().enumerate() {
        if !server_valid(server)
            || name_taken(
                store.servers[..i].iter().map(|s| s.name.as_str()),
                &server.name,
            )
        {
            return Err(mcp_setup_error());
        }
    }
    for (i, p) in store.profiles.iter().enumerate() {
        if !valid_name(&p.name)
            || name_taken(store.profiles[..i].iter().map(|p| p.name.as_str()), &p.name)
            || p.servers.iter().enumerate().any(|(j, name)| {
                !name_taken(store.servers.iter().map(|s| s.name.as_str()), name)
                    || name_taken(p.servers[..j].iter().map(String::as_str), name)
            })
        {
            return Err(mcp_setup_error());
        }
    }
    Ok(store)
}

fn server_valid(s: &Server) -> bool {
    let twice = |i: usize, n: &String| s.secrets[..i].iter().any(|x| x.eq_ignore_ascii_case(n));
    if !valid_name(&s.name)
        || s.secrets.len() > 12
        || s.secrets
            .iter()
            .enumerate()
            .any(|(i, n)| !valid_secret_name(n) || twice(i, n))
    {
        return false;
    }
    valid_url(&s.url)
}

/// File hỏng là lỗi, không phải kho trống: lưu đè lên sẽ mất mọi thứ.
pub fn parse_store(text: &str) -> Result<Store, &'static str> {
    toml_edit::de::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|_| mcp_setup_error())
        .and_then(validate)
}

pub fn format_store(store: &Store) -> Result<String, &'static str> {
    toml_edit::ser::to_string(store).map_err(|_| mcp_setup_error())
}

/// `None`: không có hồ sơ này. Hồ sơ vừa tạo chưa có máy chủ nào vẫn dùng được.
pub fn profile_servers<'a>(store: &'a Store, profile: &str) -> Option<Vec<&'a Server>> {
    let profile = profile.trim();
    if profile.is_empty() {
        return None;
    }
    let list = store
        .profiles
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(profile))?
        .servers
        .iter()
        .filter_map(|n| {
            store
                .servers
                .iter()
                .find(|s| s.name.eq_ignore_ascii_case(n))
        })
        .collect::<Vec<_>>();
    Some(list)
}

/// Đọc `mcpServers` của Claude Code, Cursor hay Command Code: ba công cụ dùng cùng một dạng.
pub fn parse_import(text: &str) -> Result<Vec<Found>, &'static str> {
    if text.trim().is_empty() {
        return Ok(vec![]);
    }
    let bad = || crate::t!("Không đọc được tệp MCP.", "Could not read the MCP file.");
    let root: Value =
        serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|_| bad())?;
    let servers = match root.get("mcpServers") {
        None => return Ok(vec![]),
        Some(v) => v.as_object().ok_or_else(bad)?,
    };
    if servers.len() > 64 {
        return Err(bad());
    }
    Ok(servers
        .iter()
        .map(|(name, entry)| match import_one(name, entry) {
            Ok((server, values)) => Found {
                name: name.clone(),
                server: Some(server),
                values,
                reason: None,
            },
            Err(reason) => Found {
                name: name.clone(),
                server: None,
                values: vec![],
                reason: Some(reason),
            },
        })
        .collect())
}

/// Tên và giá trị của các mục bí mật.
type Values = Vec<(String, String)>;

fn import_one(name: &str, entry: &Value) -> Result<(Server, Values), &'static str> {
    if entry["enabled"] == false || entry["disabled"] == true {
        return Err(crate::t!("Đang tắt", "Turned off"));
    }
    if !valid_name(name) {
        return Err(crate::t!("Tên không dùng được", "Name cannot be used"));
    }
    let url = entry["url"]
        .as_str()
        .filter(|u| valid_url(u))
        .ok_or(invalid_err())?
        .to_owned();
    if entry.get("command").is_some()
        || entry.get("args").is_some()
        || entry.get("headers").is_some_and(|h| !h.is_object())
    {
        return Err(invalid_err());
    }
    let secret_key = "headers";
    let mut values = vec![];
    for (key, v) in entry[secret_key].as_object().into_iter().flatten() {
        let value = match v {
            Value::String(s) => s.clone(),
            Value::Number(_) | Value::Bool(_) => v.to_string(),
            _ => return Err(crate::t!("Cấu hình không hợp lệ", "Settings are not valid")),
        };
        values.push((key.clone(), value));
    }
    // Biến của công cụ kia không có giá trị ở đây.
    if entry.to_string().contains("${") {
        return Err(crate::t!(
            "Dùng biến, hãy thêm tay",
            "Uses variables, add it by hand"
        ));
    }
    let server = Server {
        name: name.into(),
        url,
        secrets: values.iter().map(|(k, _)| k.clone()).collect(),
    };
    if !server_valid(&server)
        || values
            .iter()
            .any(|(_, v)| v.is_empty() || v.chars().any(char::is_control))
    {
        return Err(crate::t!("Cấu hình không hợp lệ", "Settings are not valid"));
    }
    Ok((server, values))
}

/// Values are expanded by Claude from its own environment.
pub fn config_json(servers: &[Server]) -> (String, Vec<(String, String, String)>) {
    let mut bindings = Vec::new();
    let mut map = Map::new();
    for server in servers {
        let mut headers = Map::new();
        for key in &server.secrets {
            let var = format!("PILUNE_MCP_{}", bindings.len());
            headers.insert(key.clone(), json!(format!("${{{var}}}")));
            bindings.push((var, server.credential_id(), key.clone()));
        }
        map.insert(
            server.name.clone(),
            json!({"type":"http", "url":server.url, "headers":headers}),
        );
    }
    (json!({"mcpServers":map}).to_string(), bindings)
}

pub fn mcp_setup_error() -> &'static str {
    crate::t!(
        "Kết nối MCP chưa sẵn sàng. Kiểm tra cấu hình trong Cài đặt.",
        "MCP is not ready. Check your settings."
    )
}

pub fn mcp_secret_error() -> &'static str {
    crate::t!(
        "Kết nối MCP thiếu thông tin cần thiết. Kiểm tra cấu hình trong Cài đặt.",
        "MCP is missing a required value. Check your settings."
    )
}

fn name_taken_err() -> &'static str {
    crate::t!("Tên đã có", "Name is already taken")
}

fn invalid_err() -> &'static str {
    crate::t!("Cấu hình không hợp lệ", "Settings are not valid")
}

/// Dòng nhập cho trang Cài đặt: không mang giá trị bí mật.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportRow {
    pub name: String,
    pub source: McpCli,
    pub server: Option<Server>,
    pub secrets: Vec<String>,
    pub reason: Option<&'static str>,
}

impl ImportRow {
    pub fn from_found(source: McpCli, found: Found) -> Self {
        Self {
            name: found.name,
            secrets: found.values.iter().map(|(k, _)| k.clone()).collect(),
            server: found.server,
            reason: found.reason,
            source,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum McpChange {
    Add {
        server: Server,
        profile: String,
    },
    Remove(String),
    Toggle {
        profile: String,
        server: String,
        on: bool,
    },
    NewProfile(String),
    Rename {
        old: String,
        new: String,
    },
    DeleteProfile(String),
    Import {
        source: McpCli,
        expected: Server,
        profile: String,
    },
}

fn free_profile_name(store: &Store, name: &str) -> Result<(), &'static str> {
    if !valid_name(name) {
        Err(crate::t!("Tên không dùng được", "Name cannot be used"))
    } else if name_taken(store.profiles.iter().map(|p| p.name.as_str()), name) {
        Err(name_taken_err())
    } else {
        Ok(())
    }
}

pub fn apply_change(store: Store, change: &McpChange) -> Result<Store, &'static str> {
    let mut store = store;
    match change {
        McpChange::Add { server, profile } => {
            if name_taken(store.servers.iter().map(|s| s.name.as_str()), &server.name) {
                return Err(name_taken_err());
            }
            if !server_valid(server) {
                return Err(invalid_err());
            }
            store.servers.push(server.clone());
            if !profile.trim().is_empty() {
                let profile = profile.trim();
                let p = store
                    .profiles
                    .iter_mut()
                    .find(|p| p.name.eq_ignore_ascii_case(profile))
                    .ok_or(invalid_err())?;
                if !p
                    .servers
                    .iter()
                    .any(|n| n.eq_ignore_ascii_case(&server.name))
                {
                    p.servers.push(server.name.clone());
                }
            }
        }
        McpChange::Remove(name) => {
            store.servers.retain(|s| !s.name.eq_ignore_ascii_case(name));
            for p in &mut store.profiles {
                p.servers.retain(|n| !n.eq_ignore_ascii_case(name));
            }
        }
        McpChange::Toggle {
            profile,
            server,
            on,
        } => {
            let profile = profile.trim();
            let p = store
                .profiles
                .iter_mut()
                .find(|p| p.name.eq_ignore_ascii_case(profile))
                .ok_or(invalid_err())?;
            if !store
                .servers
                .iter()
                .any(|s| s.name.eq_ignore_ascii_case(server))
            {
                return Err(invalid_err());
            }
            if *on {
                if !p.servers.iter().any(|n| n.eq_ignore_ascii_case(server)) {
                    p.servers.push(server.clone());
                }
            } else {
                p.servers.retain(|n| !n.eq_ignore_ascii_case(server));
            }
        }
        McpChange::NewProfile(name) => {
            free_profile_name(&store, name)?;
            store.profiles.push(Profile {
                name: name.clone(),
                servers: vec![],
            });
        }
        McpChange::Rename { old, new } => {
            // Chỉ đổi chữ hoa chữ thường của chính nó thì được.
            if !new.eq_ignore_ascii_case(old) || !valid_name(new) {
                free_profile_name(&store, new)?;
            }
            let p = store
                .profiles
                .iter_mut()
                .find(|p| p.name.eq_ignore_ascii_case(old))
                .ok_or(invalid_err())?;
            p.name.clone_from(new);
        }
        McpChange::DeleteProfile(name) => {
            store
                .profiles
                .retain(|p| !p.name.eq_ignore_ascii_case(name));
        }
        McpChange::Import { .. } => return Err(mcp_setup_error()),
    }
    validate(store)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_rejects_malformed_stores_and_shell_commands() {
        for bad in [
            "bad =",
            "unknown = 1",
            "[[profiles]]\nname='p'\nservers=['missing']",
            "[[profiles]]\nname='p'\n[[profiles]]\nname='P'",
            "[[servers]]\nname='x'\nurl='http://x'",
            "[[servers]]\nname='x'\nurl='https://x'\nheaders={key='secret'}",
        ] {
            assert!(parse_store(bad).is_err(), "{bad}");
        }
        for bad in [
            "x.cmd",
            "https://a/?key=test",
            "https://x@evil",
            "https://x/$VAR",
            "https://a\\b",
            "https://a%20b",
        ] {
            assert!(!valid_url(bad));
        }
        assert!(!valid_name("x__*"));
        assert!(!valid_name("x&dir"));
    }

    #[test]
    fn mcp_import_and_profile_filter() {
        let mut items = parse_import(r#"{"mcpServers":{"docs":{"url":"https://example.org/mcp","headers":{"Authorization":"fake-token"}}}}"#).unwrap();
        assert!(!format!("{items:?}").contains("fake-token"));
        let server = items.pop().unwrap().server.unwrap();
        let mut changed = server.clone();
        changed.url.push_str("/new");
        assert_ne!(changed.credential_id(), server.credential_id());
        let mut store =
            apply_change(Store::default(), &McpChange::NewProfile("work".into())).unwrap();
        store = apply_change(
            store,
            &McpChange::Add {
                server,
                profile: "work".into(),
            },
        )
        .unwrap();
        let text = format_store(&store).unwrap();
        assert!(!text.contains("fake-token"));
        assert_eq!(parse_store(&text).unwrap(), store);
        assert_eq!(profile_servers(&store, "work").unwrap().len(), 1);
        assert!(profile_servers(&store, "").is_none());
        assert!(profile_servers(&store, "other").is_none());
    }
}
