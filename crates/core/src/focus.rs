//! Phiên dùng GetTickCount64 (kể cả ngủ máy), lịch sử dùng ngày địa phương.
use crate::data::{Clock, Ms, Unix, WindowId};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Focus {
    pub apps: Vec<(String, String)>,
    pub sites: Vec<String>,
    pub breaks: bool,
    pub history: Vec<Record>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub start: Unix,
    pub day: i64,
    pub seconds: u32,
    pub task: Option<String>,
    pub completed: bool,
}

pub fn read<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Box<Focus>>, D::Error> {
    let mut value = serde_json::Value::deserialize(d)?;
    // Một mục lỗi không làm mất các việc khác trong state.json.
    if let Some(history) = value.get_mut("history") {
        let valid = history
            .as_array_mut()
            .map(std::mem::take)
            .unwrap_or_default()
            .into_iter()
            .filter(|item| serde_json::from_value::<Record>(item.clone()).is_ok())
            .collect();
        *history = serde_json::Value::Array(valid);
    }
    Ok(serde_json::from_value(value).ok())
}

pub fn day(c: &Clock) -> i64 {
    crate::widget::time::day_number(c.year, c.month, c.day)
}
impl Focus {
    pub fn prune(&mut self, today: i64) -> bool {
        let n = self.history.len();
        self.history.retain(|r| r.day > today - 90);
        self.history.len() != n
    }

    pub fn week(&self, today: i64) -> [u64; 7] {
        let mut sums = [0u64; 7];
        for r in &self.history {
            if let n @ 0..=6 = today.saturating_sub(r.day) {
                sums[6 - n as usize] += u64::from(r.seconds);
            }
        }
        sums
    }
    pub fn rest(&self, today: i64) -> u32 {
        let count = self
            .history
            .iter()
            .filter(|r| r.day == today && r.completed)
            .count();
        if count > 0 && count.is_multiple_of(4) {
            15
        } else {
            5
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Probe {
    pub window: WindowId,
    pub session: Ms,
    pub request: u64,
}

#[derive(Debug, Clone, Default)]
pub struct Session {
    pub at: Ms,
    pub start: Unix,
    pub day: i64,
    pub task: Option<(u32, String)>,
    pub allowed: Vec<(String, Ms)>,
    pub blocked: Option<(String, WindowId, String)>,
    pub request: u64,
    pub allowed_front: Option<(Probe, String)>,
}
impl Session {
    pub fn allow(&mut self, key: String, now: Ms) {
        self.allowed.retain(|(k, until)| *until > now && k != &key);
        self.allowed.push((key, now.saturating_add(300_000)));
    }
    pub fn exempt(&self, key: &str, now: Ms) -> bool {
        self.allowed
            .iter()
            .any(|(k, until)| k == key && now < *until)
    }
}

pub fn protected(path: &str) -> bool {
    let leaf = path
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        leaf.as_str(),
        "" | "tasba.exe"
            | "explorer.exe"
            | "microsoft.windows.explorer"
            | "systemsettings.exe"
            | "taskmgr.exe"
            | "lockapp.exe"
            | "logonui.exe"
            | "winlogon.exe"
            | "applicationframehost.exe"
            | "shellexperiencehost.exe"
            | "startmenuexperiencehost.exe"
    ) || leaf.starts_with("windows.immersivecontrolpanel")
}

pub fn browser(path: &str) -> bool {
    // Tên browser.exe còn được nhiều chương trình khác dùng.
    if path
        .rsplit(['\\', '/'])
        .next()
        .is_some_and(|exe| exe.eq_ignore_ascii_case("browser.exe"))
    {
        return path
            .split(['\\', '/'])
            .any(|part| part.eq_ignore_ascii_case("CocCoc"));
    }
    matches!(
        path.rsplit(['\\', '/'])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str(),
        "chrome.exe"
            | "msedge.exe"
            | "brave.exe"
            | "firefox.exe"
            | "vivaldi.exe"
            | "opera.exe"
            | "coccoc.exe"
            | "zen.exe"
    )
}

pub fn domain(input: &str) -> Option<String> {
    let s = input
        .trim()
        .strip_suffix('.')
        .unwrap_or(input.trim())
        .to_ascii_lowercase();
    (s.len() <= 253
        && s.contains('.')
        && s.split('.').all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        }))
    .then_some(s)
}
pub fn host(address: &str) -> Option<String> {
    let s = address.trim();
    let s = match s.split_once("://") {
        Some((scheme, tail))
            if ["http", "https"]
                .iter()
                .any(|x| scheme.eq_ignore_ascii_case(x)) =>
        {
            tail
        }
        Some(_) => return None,
        None => s,
    };
    let authority = s.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit('@').next()?;
    let name = match authority.split_once(':') {
        Some((name, port)) => {
            port.parse::<u16>().ok()?;
            name
        }
        None => authority,
    };
    if name.trim() != name {
        return None;
    }
    domain(name)
}
pub fn matches_site(host: &str, site: &str) -> bool {
    host == site || host.strip_suffix(site).is_some_and(|p| p.ends_with('.'))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sites() {
        for s in [
            "https://M.Facebook.com:443/a",
            "facebook.com.",
            "facebook.com?a=b",
        ] {
            assert!(matches_site(&host(s).unwrap(), "facebook.com"));
        }
        for s in [
            "notfacebook.com",
            "facebook.com.example.org",
            "https://facebook.com@other.org",
            "file://facebook.com",
            "Search facebook.com",
            "facebook.com /text",
        ] {
            assert!(!host(s).is_some_and(|h| matches_site(&h, "facebook.com")));
        }
    }
    #[test]
    fn exclusions() {
        for s in [
            "Tasba.exe",
            "C:\\Windows\\Explorer.EXE",
            "SystemSettings.exe",
            "Taskmgr.exe",
            "LockApp.exe",
            "LogonUI.exe",
        ] {
            assert!(protected(s));
        }
        assert!(!protected("game.exe"));
        for exe in [
            "chrome.exe",
            "msedge.exe",
            "brave.exe",
            "firefox.exe",
            "vivaldi.exe",
            "opera.exe",
            "C:/CocCoc/Browser/Application/browser.exe",
            "zen.exe",
        ] {
            assert!(browser(exe));
        }
        assert!(!browser("C:/Other/browser.exe"));
    }
    #[test]
    fn five_minutes() {
        let mut s = Session::default();
        s.allow("x".into(), 50);
        assert!(s.exempt("x", 300049));
        assert!(!s.exempt("y", 100));
        assert!(!s.exempt("x", 300050));
    }
    #[test]
    fn retention_and_week() {
        let mut f = Focus::default();
        for day in [1, 84, 85, 90, 91] {
            f.history.push(Record {
                day,
                start: 0,
                task: None,
                seconds: 60,
                completed: true,
            });
        }
        f.prune(91);
        assert_eq!(f.history.len(), 4);
        assert_eq!(f.week(91), [60, 0, 0, 0, 0, 60, 60]);
    }

    #[test]
    fn damaged_record() {
        let saved: crate::data::Saved =
            serde_json::from_str(r#"{"focus":{"history":[null,{"day":1}],"sites":["a.test"]}}"#)
                .unwrap();
        let f = saved.focus.unwrap();
        assert!(f.history.is_empty());
        assert_eq!(f.sites, ["a.test"]);
    }
}
