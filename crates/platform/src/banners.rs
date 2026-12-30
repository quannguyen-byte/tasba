//! Tắt riêng banner của Windows cho những app mà pill đã báo, nên một tin không hiện hai lần. Tiếng báo và danh sách
//! thông báo của Windows giữ nguyên.
//!
//! Đây chính là công tắc "Hiện biểu ngữ thông báo" của từng app trong Cài đặt Windows (`ShowBanner`), có hiệu lực ngay.
//! Giá trị cũ ghi vào `banner.json` trước khi đổi, để thoát hay gặp sự cố đều trả lại đúng như trước.

use std::fs::File;
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD, RRF_RT_REG_DWORD, RegCloseKey, RegCreateKeyW, RegDeleteKeyValueW,
    RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, RegSetValueExW,
};
use windows::core::{HSTRING, PWSTR, w};

const SETTINGS: &str = r"Software\Microsoft\Windows\CurrentVersion\Notifications\Settings";
/// Chuông báo thức cần nút tắt và báo lại ngay trên banner.
const ALWAYS_SHOWN: &str = "microsoft.windowsalarms_";

/// App đã tắt banner, kèm giá trị cũ. `None` là trước đó chưa có giá trị, tức Windows vẫn hiện banner.
#[derive(serde::Serialize, serde::Deserialize)]
struct Saved(String, Option<u32>, #[serde(default)] bool);

fn valid(id: &str) -> bool {
    !id.is_empty() && id.encode_utf16().count() <= 255 && !id.contains(['\\', '\0'])
}

fn ensure_key(root: &str, id: &str) -> Option<bool> {
    use windows::Win32::System::Registry::{
        KEY_SET_VALUE, REG_CREATED_NEW_KEY, REG_OPTION_NON_VOLATILE, RegCreateKeyExW,
    };
    let path = HSTRING::from(format!(r"{root}\{id}"));
    let mut key = HKEY::default();
    let mut disposition = Default::default();
    // SAFETY: Windows trả trạng thái tạo mới cùng handle, đóng ngay khi thành công.
    unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            &path,
            None,
            windows::core::PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut key,
            Some(&mut disposition),
        )
        .ok()
        .ok()?;
        let _ = RegCloseKey(key);
    }
    Some(disposition == REG_CREATED_NEW_KEY)
}

fn empty(root: &str, id: &str) -> bool {
    use windows::Win32::System::Registry::RegQueryInfoKeyW;
    let mut key = HKEY::default();
    let (mut children, mut values) = (0, 0);
    // SAFETY: Hai biến nhận số lượng còn sống tới khi đóng khoá.
    unsafe {
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            &HSTRING::from(format!(r"{root}\{id}")),
            None,
            KEY_READ,
            &mut key,
        ) != ERROR_SUCCESS
        {
            return false;
        }
        let ok = RegQueryInfoKeyW(
            key,
            None,
            None,
            None,
            Some(&mut children),
            None,
            None,
            Some(&mut values),
            None,
            None,
            None,
            None,
        );
        let _ = RegCloseKey(key);
        ok == ERROR_SUCCESS && children == 0 && values == 0
    }
}

pub(crate) struct Banners {
    root: String,
    file: PathBuf,
    session: u64,
    off: Vec<Saved>,
    calls: Vec<String>,
    last_handler: i64,
    /// Tên hoặc AppUserModelID viết thường của app không báo trên pill.
    skip: Vec<String>,
}

fn state_file() -> Option<PathBuf> {
    Some(
        PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
            .join("Tasba")
            .join("banner.json"),
    )
}

/// Trả lại banner của Windows từ file đã lưu. Gọi khi thoát hẳn, gỡ cài hay tắt máy.
pub fn restore() {
    if let Some(file) = state_file() {
        drop(Banners::load(SETTINGS.into(), file, &[]));
    }
}

impl Banners {
    pub(crate) fn start(skip: &[String]) -> Option<Self> {
        let mut banners = Self::load(SETTINGS.into(), state_file()?, skip)?;
        banners.hide_known();
        Some(banners)
    }

    // Khoá ngắn trong lúc đổi registry và bản lưu. Phiên mở sau tiếp quản cả bản lưu
    // nếu phiên cũ chưa kịp thoát. Windows tự nhả khoá nếu tiến trình chết.
    fn lock(file: &Path) -> Option<(File, u64)> {
        let mut lock = File::options().create(true).truncate(false).read(true).write(true)
            .open(file.with_extension("lock")).ok()?;
        lock.lock().ok()?;
        let mut bytes = [0; 8];
        if lock.metadata().ok()?.len() >= 8 {
            lock.read_exact(&mut bytes).ok()?;
        }
        Some((lock, u64::from_le_bytes(bytes)))
    }

    fn owned(&self) -> Option<File> {
        let (lock, current) = Self::lock(&self.file)?;
        (self.session == current).then_some(lock)
    }

    fn load(root: String, file: PathBuf, skip: &[String]) -> Option<Self> {
        let (mut lock, previous) = Self::lock(&file)?;
        // Chỉ tệp chưa tồn tại mới là phiên mới. Giữ nguyên bản lưu hỏng để còn khôi phục.
        let off = match std::fs::read(&file) {
            Ok(bytes) => serde_json::from_slice(&bytes).ok()?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(_) => return None,
        };
        let calls = std::fs::read(file.with_extension("calls.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let session = previous.wrapping_add(1);
        lock.rewind().ok()?;
        lock.write_all(&session.to_le_bytes()).ok()?;
        Some(Self {
            session,
            root,
            file,
            off,
            calls,
            last_handler: 0,
            skip: skip.iter().map(|s| s.to_lowercase()).collect(),
        })
    }

    // WAL đã đánh thức luồng thông báo. Chỉ đọc các đăng ký mới, kể cả khi chưa có toast.
    pub(crate) fn handlers(&mut self, db: &rusqlite::Connection) -> rusqlite::Result<()> {
        let mut stmt = db.prepare(
            "SELECT RecordId, PrimaryId FROM NotificationHandler
            WHERE RecordId > ?1 AND HandlerType IN ('app:desktop','app:immersive','app:system')
            AND PrimaryId IS NOT NULL ORDER BY RecordId",
        )?;
        let rows = stmt.query_map([self.last_handler], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })?;
        let mut apps = Vec::new();
        for row in rows {
            let (seq, id) = row?;
            self.last_handler = seq;
            let name = self.display_name(&id);
            apps.push((id, name));
        }
        if !apps.is_empty() {
            self.hide(apps.iter().map(|(id, name)| (id.as_str(), name.as_str())));
        }
        Ok(())
    }

    pub(crate) fn keep_calls(&mut self, id: &str) {
        if valid(id) && !self.calls.iter().any(|s| s.eq_ignore_ascii_case(id)) {
            let Some(_lock) = self.owned() else { return };
            self.calls.push(id.into());
            save(&self.file.with_extension("calls.json"), &self.calls);
            self.hide_locked(std::iter::once((id, "")));
        }
    }

    /// Mọi app từng gửi thông báo.
    fn hide_known(&mut self) {
        let ids = subkeys(&self.root);
        let apps: Vec<_> = ids.iter().map(|id| (id.as_str(), self.display_name(id))).collect();
        self.hide(apps.iter().map(|(id, name)| (*id, name.as_str())));
    }

    fn display_name(&self, id: &str) -> String {
        if self.skip.is_empty() || !valid(id) {
            return String::new();
        }
        windows::ApplicationModel::AppInfo::GetFromAppUserModelId(&HSTRING::from(id))
            .and_then(|a| a.DisplayInfo())
            .and_then(|d| d.DisplayName())
            .map(|v| v.to_string_lossy())
            .unwrap_or_default()
    }

    /// Danh sách bỏ qua ghi bằng tên app nên phải biết cả tên mới lọc đúng. App vào danh sách thì trả lại banner.
    pub(crate) fn hide<'a>(&mut self, apps: impl Iterator<Item = (&'a str, &'a str)>) {
        let Some(_lock) = self.owned() else { return };
        self.hide_locked(apps);
    }

    fn hide_locked<'a>(&mut self, apps: impl Iterator<Item = (&'a str, &'a str)>) {
        let mut fresh = Vec::new();
        for (id, name) in apps {
            if !valid(id) {
                continue;
            }
            let low = id.to_lowercase();
            let at = self.off.iter().position(|app| app.0.eq_ignore_ascii_case(id));
            if self.calls.iter().any(|s| s.eq_ignore_ascii_case(id))
                || low.starts_with(ALWAYS_SHOWN)
                || self.skip.iter().any(|s| *s == low || *s == name.to_lowercase())
            {
                if let Some(at) = at {
                    let app = self.off.swap_remove(at);
                    self.put_back(&app);
                    self.save();
                }
                continue;
            }
            if id.is_empty() || at.is_some() {
                continue;
            }
            let old = read(&self.root, id);
            // Người dùng đã tự tắt thì không ghi nhận, để lúc trả lại không bật lên.
            if old != Some(0) {
                let Some(created) = ensure_key(&self.root, id) else {
                    continue;
                };
                self.off.push(Saved(id.into(), old, created));
                fresh.push(id.to_string());
            }
        }
        // Chưa lưu được giá trị cũ thì không đổi gì.
        if !fresh.is_empty() {
            if self.save() {
                for id in fresh {
                    write(&self.root, &id, Some(0));
                }
            } else {
                for app in self.off.split_off(self.off.len() - fresh.len()) {
                    self.put_back(&app);
                }
                self.last_handler = 0;
            }
        }
    }

    /// Đang là 0 mới trả lại: khác 0 nghĩa là người dùng vừa tự đổi trong Cài đặt Windows.
    fn put_back(&self, Saved(id, old, created): &Saved) {
        if !valid(id) {
            return;
        }
        if read(&self.root, id) == Some(0) {
            write(&self.root, id, *old);
        }
        if *created && empty(&self.root, id) {
            let path = HSTRING::from(format!(r"{}\{id}", self.root));
            // SAFETY: Khoá riêng đã kiểm tra trống, không xoá đệ quy.
            let _ = unsafe { windows::Win32::System::Registry::RegDeleteKeyW(HKEY_CURRENT_USER, &path) };
        }
    }

    pub(crate) fn restore(&mut self) {
        let Some(_lock) = self.owned() else { return };
        for app in std::mem::take(&mut self.off) {
            self.put_back(&app);
        }
        let _ = std::fs::remove_file(&self.file);
    }

    fn save(&self) -> bool {
        save(&self.file, &self.off)
    }
}

impl Drop for Banners {
    fn drop(&mut self) {
        self.restore();
    }
}

fn save(file: &Path, off: &impl serde::Serialize) -> bool {
    let temp = file.with_extension("tmp");
    serde_json::to_vec(off).is_ok_and(|b| {
        std::fs::write(&temp, b)
            .and_then(|()| std::fs::rename(&temp, file))
            .is_ok()
    })
}

fn read(root: &str, id: &str) -> Option<u32> {
    let path = HSTRING::from(format!(r"{root}\{id}"));
    let (mut value, mut size) = (0u32, 4u32);
    // SAFETY: Vùng ghi đúng 4 byte, sống suốt lời gọi, chỉ nhận DWORD.
    let err = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &path,
            w!("ShowBanner"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&mut size),
        )
    };
    (err == ERROR_SUCCESS).then_some(value)
}

fn write(root: &str, id: &str, value: Option<u32>) {
    let path = HSTRING::from(format!(r"{root}\{id}"));
    // SAFETY: Chuỗi sống suốt lời gọi. Khoá mở được thì đóng ngay trong hàm này.
    unsafe {
        let Some(value) = value else {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, &path, w!("ShowBanner"));
            return;
        };
        let mut key = HKEY::default();
        if RegCreateKeyW(HKEY_CURRENT_USER, &path, &mut key) == ERROR_SUCCESS {
            let _ = RegSetValueExW(key, w!("ShowBanner"), None, REG_DWORD, Some(&value.to_le_bytes()));
            let _ = RegCloseKey(key);
        }
    }
}

fn subkeys(root: &str) -> Vec<String> {
    let mut key = HKEY::default();
    let mut all = Vec::new();
    // SAFETY: `name` dài hơn giới hạn 255 ký tự của tên khoá, `len` luôn đặt lại đúng sức chứa.
    unsafe {
        if RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(root), None, KEY_READ, &mut key) != ERROR_SUCCESS {
            return all;
        }
        let mut name = [0u16; 256];
        for i in 0.. {
            let mut len = name.len() as u32;
            if RegEnumKeyExW(key, i, Some(PWSTR(name.as_mut_ptr())), &mut len, None, None, None, None) != ERROR_SUCCESS
            {
                break;
            }
            all.push(String::from_utf16_lossy(&name[..len as usize]));
        }
        let _ = RegCloseKey(key);
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Registry::RegDeleteTreeW;

    struct Box_(String, PathBuf);
    impl Box_ {
        fn new(tag: &str) -> Self {
            let id = format!("{tag}-{}", std::process::id());
            Self(
                format!(r"Software\PiluneTest\{id}"),
                std::env::temp_dir().join(format!("pilune-{id}.json")),
            )
        }
        fn open(&self, skip: &[&str]) -> Banners {
            let skip: Vec<_> = skip.iter().map(|s| s.to_string()).collect();
            Banners::load(self.0.clone(), self.1.clone(), &skip).unwrap()
        }
        fn get(&self, id: &str) -> Option<u32> {
            read(&self.0, id)
        }
    }
    impl Drop for Box_ {
        fn drop(&mut self) {
            // SAFETY: Chỉ xoá khoá riêng của bài thử dưới `Software\PiluneTest`.
            let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(self.0.as_str())) };
            let _ = std::fs::remove_file(&self.1);
            let _ = std::fs::remove_file(self.1.with_extension("lock"));
        }
    }

    #[test]
    fn damaged_journal_is_preserved() {
        let b = Box_::new("damaged");
        std::fs::write(&b.1, b"[[\"app\",1]").unwrap();
        assert!(Banners::load(b.0.clone(), b.1.clone(), &[]).is_none());
        assert_eq!(b.get("new"), None);
        assert_eq!(std::fs::read(&b.1).unwrap(), b"[[\"app\",1]");
    }

    #[test]
    fn newest_session_owns_restore() {
        let b = Box_::new("overlap");
        write(&b.0, "app", Some(1));
        let mut first = b.open(&[]);
        first.hide_known();
        let mut next = b.open(&[]);
        next.hide_known();
        next.hide([("new", "")].into_iter());
        first.hide([("stale", "")].into_iter());
        assert_eq!(b.get("stale"), None);
        drop(first);
        assert_eq!(b.get("app"), Some(0));
        assert!(b.1.exists());
        drop(next);
        assert_eq!(b.get("app"), Some(1));
        assert_eq!(b.get("new"), None);
    }

    #[test]
    fn preserve_unrelated_value_on_new_key() {
        let b = Box_::new("value");
        let mut on = b.open(&[]);
        on.hide([("app","")].into_iter());
        let path = HSTRING::from(format!(r"{}\app",b.0));
        let mut key = HKEY::default();
        // SAFETY: Khoá riêng của bài thử, giữ lại một giá trị ngoài ShowBanner.
        unsafe {
            assert_eq!(RegCreateKeyW(HKEY_CURRENT_USER,&path,&mut key),ERROR_SUCCESS);
            assert_eq!(RegSetValueExW(key,w!("other"),None,REG_DWORD,Some(&1u32.to_le_bytes())),ERROR_SUCCESS);
            let _ = RegCloseKey(key);
        }
        drop(on);
        assert!(subkeys(&b.0).iter().any(|name|name=="app"));
        assert_eq!(b.get("app"),None);
    }

    #[test]
    fn new_handlers_before_first_toast() {
        let b = Box_::new("registration");
        let mut on = b.open(&[]);
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE NotificationHandler(RecordId INTEGER PRIMARY KEY, PrimaryId, HandlerType);
            INSERT INTO NotificationHandler VALUES(1,'chat','app:desktop'),(2,'other','badge')",
        )
        .unwrap();
        on.handlers(&db).unwrap();
        db.execute_batch("INSERT INTO NotificationHandler VALUES(3,'chat2','app:immersive')")
            .unwrap();
        on.handlers(&db).unwrap();
        assert_eq!(
            (b.get("chat"), b.get("other"), b.get("chat2")),
            (Some(0), None, Some(0))
        );
    }

    #[test]
    fn restores_legacy_and_only_deletes_empty_new_keys() {
        let b = Box_::new("empty");
        write(&b.0, "old", Some(0));
        std::fs::write(&b.1, r#"[["old",1]]"#).unwrap();
        let mut on = b.open(&[]);
        on.hide([("empty", ""), ("parent", ""), ("calls", "")].into_iter());
        write(&b.0, r"parent\child", Some(1));
        on.keep_calls("calls");
        drop(on);
        assert_eq!(b.get("old"), Some(1));
        assert_eq!(b.get(r"parent\child"), Some(1));
        assert!(!subkeys(&b.0).iter().any(|s| s == "empty"));
        let mut again = b.open(&[]);
        again.hide([("calls", "")].into_iter());
        assert_eq!(b.get("calls"), None);
        let _ = std::fs::remove_file(b.1.with_extension("calls.json"));
    }

    #[test]
    fn hides_known_apps_and_puts_every_value_back() {
        let b = Box_::new("banner-restore");
        for (id, v) in [("on", 1), ("user-off", 0), ("changed", 1), ("absent", 5)] {
            write(&b.0, id, Some(v));
        }
        write(&b.0, "absent", None);
        let mut on = b.open(&[]);
        on.hide_known();
        assert!(
            ["on", "user-off", "changed", "absent"]
                .iter()
                .all(|id| b.get(id) == Some(0))
        );
        // Người dùng bật lại trong Cài đặt Windows giữa chừng.
        write(&b.0, "changed", Some(7));
        drop(on);
        assert_eq!(
            ["on", "user-off", "changed", "absent"].map(|id| b.get(id)),
            [Some(1), Some(0), Some(7), None]
        );
        assert!(!b.1.exists());
    }

    #[test]
    fn crash_keeps_the_first_values() {
        let b = Box_::new("banner-crash");
        write(&b.0, "app", Some(1));
        let mut first = b.open(&[]);
        first.hide_known();
        std::mem::forget(first);
        let mut again = b.open(&[]);
        again.hide_known();
        assert_eq!(b.get("app"), Some(0));
        again.restore();
        assert_eq!(b.get("app"), Some(1));
    }

    #[test]
    fn muted_apps_and_alarms_keep_their_banner() {
        let b = Box_::new("banner-skip");
        let mut on = b.open(&["Zalo", "id.slack"]);
        // Lúc khởi động mới biết mã, chưa biết tên.
        on.hide(
            [
                ("com.zalo", ""),
                ("ID.Slack", "Slack"),
                ("Microsoft.WindowsAlarms_8wekyb3d8bbwe!App", "Đồng hồ"),
            ]
            .into_iter(),
        );
        assert_eq!((b.get("com.zalo"), b.get("ID.Slack")), (Some(0), None));
        assert_eq!(b.get("Microsoft.WindowsAlarms_8wekyb3d8bbwe!App"), None);
        on.hide([("com.zalo", "Zalo")].into_iter());
        assert_eq!(b.get("com.zalo"), None);
    }
}
