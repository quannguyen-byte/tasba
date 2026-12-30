//! Chromium window properties are hints, never executable commands.
use super::*;
use serde::{Deserialize, Serialize};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::time::SystemTime;
use windows::Win32::Storage::EnhancedStorage::{
    PKEY_AppUserModel_RelaunchCommand, PKEY_AppUserModel_RelaunchIconResource,
};
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
};

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
pub(super) struct Profile {
    exe: String,
    icon: PathBuf,
}

fn local(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() > 3
        && b[0].is_ascii_alphabetic()
        && &b[1..3] == b":\\"
        && !s[3..].contains([':', '/', '"', '|', '\0'])
        && s[3..]
            .split('\\')
            .all(|part| !part.is_empty() && !part.ends_with(['.', ' ']))
}
pub(super) fn browser(exe: &str) -> bool {
    local(exe)
        && matches!(
            exe.rsplit('\\').next(),
            Some(
                "chrome.exe"
                    | "msedge.exe"
                    | "brave.exe"
                    | "vivaldi.exe"
                    | "chromium.exe"
                    | "opera.exe"
                    | "coccoc.exe"
            )
        )
}

impl Profile {
    pub(super) fn window(hwnd: HWND, exe: &str) -> Option<Self> {
        if !browser(exe) {
            return None;
        }
        // SAFETY: read-only access to the enumerated window.
        let store: IPropertyStore = unsafe { SHGetPropertyStoreForWindow(hwnd) }.ok()?;
        Self::parse(
            exe,
            &property(&store, &PKEY_AppUserModel_RelaunchIconResource)?,
            &property(&store, &PKEY_AppUserModel_RelaunchCommand)?,
            &std::env::var("USERPROFILE").ok()?,
        )
    }
    fn parse(exe: &str, resource: &str, command: &str, home: &str) -> Option<Self> {
        // A PWA or private window must retain its shell icon and launch semantics.
        let lower = command.to_ascii_lowercase();
        if ["--app", "--guest", "--incognito", "--inprivate"]
            .iter()
            .any(|flag| lower.contains(flag))
        {
            return None;
        }
        let icon = resource
            .trim()
            .strip_suffix(",0")
            .unwrap_or(resource.trim())
            .trim_matches('"');
        let p = Self {
            exe: exe.into(),
            icon: icon.into(),
        };
        let (prefix, arg) = command.split_once("--profile-directory=")?;
        if !prefix.trim_end_matches('"').ends_with(char::is_whitespace) {
            return None;
        }
        (p.directory(home)? == arg.trim().trim_matches('"')).then_some(p)
    }
    fn directory(&self, home: &str) -> Option<&str> {
        let path = self.icon.to_str()?;
        if !browser(&self.exe)
            || !local(path)
            || !local(home)
            || !path.get(..home.len())?.eq_ignore_ascii_case(home)
            || !path[home.len()..].starts_with('\\')
        {
            return None;
        }
        let dir = self.icon.parent()?;
        let ext = self.icon.extension()?;
        if !dir.parent()?.file_name()?.eq_ignore_ascii_case("User Data")
            || !(ext.eq_ignore_ascii_case("ico") || ext.eq_ignore_ascii_case("png"))
        {
            return None;
        }
        let name = dir.file_name()?.to_str()?;
        (!name.eq_ignore_ascii_case("Guest Profile")
            && !name.eq_ignore_ascii_case("System Profile")
            && !name.starts_with('-')
            && !name.contains(char::is_control))
        .then_some(name)
    }
    // Most browsers already use a distinct AppUserModelID for each profile.
    // Without one, never collapse two profile folders into the same executable.
    pub(super) fn fallback_id(&self) -> String {
        let folder = self
            .icon
            .parent()
            .unwrap_or(&self.icon)
            .to_string_lossy()
            .to_lowercase();
        format!(
            "Pilune.Browser.{:016x}",
            pilune_core::settings::code(&folder)
        )
    }

    fn command(&self, home: &str) -> Option<std::process::Command> {
        let mut cmd = std::process::Command::new(&self.exe);
        cmd.arg(format!("--profile-directory={}", self.directory(home)?));
        Some(cmd)
    }
}

// Walk from the root so a junction cannot redirect even a metadata lookup to a share.
fn local_metadata(path: &Path) -> Option<std::fs::Metadata> {
    crate::sort::scan::drive_watchable(path).ok()?;
    let mut parts = PathBuf::new();
    for part in path.components() {
        parts.push(part);
        if !parts.has_root() {
            continue;
        }
        let m = parts.symlink_metadata().ok()?;
        if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
            return None;
        }
        if parts == path {
            return Some(m);
        }
    }
    None
}

fn stamp(path: &Path, limit: u64) -> Option<(SystemTime, u64)> {
    let m = local_metadata(path)?;
    (m.is_file() && m.len() <= limit).then_some((m.modified().ok()?, m.len()))
}

fn read(path: &Path, limit: u64) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
        .ok()?;
    // Verify the actual handle as well, in case a directory changed after stamp().
    if !crate::sort::scan::final_path_of(&file)
        .ok()?
        .eq_ignore_ascii_case(path.to_str()?)
        || file.metadata().ok()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
    {
        return None;
    }
    file.take(limit + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= limit).then_some(bytes)
}

#[derive(Deserialize)]
struct State {
    profile: Profiles,
}
#[derive(Deserialize)]
struct Profiles {
    info_cache: HashMap<String, Label>,
}
#[derive(Deserialize)]
struct Label {
    #[serde(default)]
    name: String,
}

struct Cached<T> {
    stamp: (SystemTime, u64),
    value: Option<T>,
}
fn cached<T>(
    map: &mut HashMap<PathBuf, Cached<T>>,
    path: &Path,
    limit: u64,
    load: impl FnOnce(&[u8]) -> Option<T>,
) -> Option<T>
where
    T: Clone,
{
    let time = stamp(path, limit)?;
    if let Some(old) = map.get(path)
        && old.stamp == time
    {
        return old.value.clone();
    }
    let value = load(&read(path, limit)?);
    map.insert(
        path.into(),
        Cached {
            stamp: time,
            value: value.clone(),
        },
    );
    value
}

type Display = HashMap<String, (String, Pic)>;
pub(super) type Pins = HashMap<String, Profile>;

#[derive(Default)]
pub(super) struct Cache {
    pins: Option<Pins>,
    states: HashMap<PathBuf, Cached<Arc<HashMap<String, Label>>>>,
    images: HashMap<PathBuf, Cached<Pic>>,
    badges: HashMap<PathBuf, (Pic, Pic)>,
    plain: HashMap<String, Option<Pic>>,
    names: HashMap<String, String>,
    shown: Display,
}

fn file() -> PathBuf {
    crate::files::Files::local_dir().join("browser-pins.json")
}
fn saved() -> Pins {
    read(&file(), 512 << 10)
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

impl Cache {
    fn labels(&mut self, p: &Profile) -> Option<Arc<HashMap<String, Label>>> {
        let state = p.icon.parent()?.parent()?.join("Local State");
        cached(&mut self.states, &state, 8 << 20, |b| {
            Some(Arc::new(
                serde_json::from_slice::<State>(b).ok()?.profile.info_cache,
            ))
        })
    }

    fn display(&mut self, home: &str, p: &Profile) -> Option<(String, Pic)> {
        let dir = p.directory(home)?;
        let labels = self.labels(p)?;
        if labels.len() < 2 {
            return None;
        }
        let name = labels.get(dir)?.name.trim();
        let name = if name.is_empty() || name.contains('@') || name.contains(char::is_control) {
            dir
        } else {
            name
        };
        let icon = cached(&mut self.images, &p.icon, 4 << 20, |b| {
            if !b.starts_with(&[0, 0, 1, 0]) && !b.starts_with(b"\x89PNG\r\n\x1a\n") {
                return None;
            }
            icons::decode_wic_bytes(b, LARGE_ICON_PX)
        })?;
        let portrait = if p.icon.extension()?.eq_ignore_ascii_case("png") {
            Some(icon.clone())
        } else if icon.0.w.min(icon.0.h) < ICON_PX {
            let png = p
                .icon
                .with_file_name(format!("{} Picture.png", p.icon.file_stem()?.to_str()?));
            cached(&mut self.images, &png, 4 << 20, |bytes| {
                bytes
                    .starts_with(b"\x89PNG\r\n\x1a\n")
                    .then(|| icons::decode_wic_bytes(bytes, LARGE_ICON_PX))
                    .flatten()
            })
        } else {
            None
        };
        let icon = if let Some(photo) = portrait {
            if let Some((old, badge)) = self.badges.get(&p.icon)
                && old == &photo
            {
                badge.clone()
            } else if let Some(base) = icons::icon_of(&p.exe, LARGE_ICON_PX) {
                let badge = icons::profile_badge(&base, &photo);
                self.badges.insert(p.icon.clone(), (photo, badge.clone()));
                badge
            } else {
                icon
            }
        } else {
            icon
        };
        let browser = self
            .names
            .entry(p.exe.clone())
            .or_insert_with(|| resolve_app_name(&p.exe, None));
        Some((format!("{browser} ({name})"), icon))
    }

    // A closed profile pinned from the bar may have no AppsFolder entry.
    // Keep that Start pin usable even if profile pictures have been turned off.
    fn plain(&mut self, p: &Profile) -> Option<(String, Pic)> {
        let icon = self
            .plain
            .entry(p.exe.clone())
            .or_insert_with(|| icons::icon_of(&p.exe, LARGE_ICON_PX))
            .clone()?;
        let name = self
            .names
            .entry(p.exe.clone())
            .or_insert_with(|| resolve_app_name(&p.exe, None));
        Some((name.clone(), icon))
    }

    pub(super) fn refresh(
        &mut self,
        mut live: Pins,
        pinned: &[String],
        enabled: bool,
        emit: &Emit,
    ) {
        let Ok(home) = std::env::var("USERPROFILE") else {
            return;
        };
        let old = self.pins.get_or_insert_with(saved);
        let mut pins = Pins::new();
        for id in pinned {
            if let Some(p) = live.get(id).or_else(|| old.get(id))
                && p.directory(&home).is_some()
            {
                pins.insert(id.clone(), p.clone());
            }
        }
        if *old != pins {
            if let Ok(bytes) = serde_json::to_vec(&pins) {
                let _ = crate::files::write_atomic(&file(), &bytes);
            }
            *old = pins;
        }
        live.extend(old.clone());
        if !enabled {
            self.badges.clear();
            self.images.clear();
            self.states.clear();
        }
        self.plain
            .retain(|exe, _| live.values().any(|p| p.exe == *exe));
        self.badges
            .retain(|path, _| live.values().any(|p| p.icon == *path));
        self.images
            .retain(|path, _| live.values().any(|p| p.icon.parent() == path.parent()));
        self.states.retain(|path, _| {
            live.values()
                .any(|p| p.icon.parent().and_then(Path::parent) == path.parent())
        });
        self.names
            .retain(|exe, _| live.values().any(|p| p.exe == *exe));
        let next: Display = live
            .iter()
            .filter_map(|(id, p)| {
                let display = if enabled {
                    self.display(&home, p)
                } else {
                    None
                };
                let value = match display {
                    Some(value) => value,
                    None if pinned.contains(id) => self.plain(p)?,
                    None => return None,
                };
                Some((id.clone(), value))
            })
            .collect();
        if self.shown != next {
            self.shown = next.clone();
            emit(Event::BrowserProfiles(next));
        }
    }
}

pub(super) fn launch(
    cache: &Mutex<Cache>,
    id: &str,
    live: Option<Profile>,
) -> Option<io::Result<()>> {
    let profile = live.or_else(|| {
        cache
            .lock()
            .ok()?
            .pins
            .get_or_insert_with(saved)
            .get(id)
            .cloned()
    })?;
    crate::sort::scan::drive_watchable(Path::new(&profile.exe)).ok()?;
    let home = std::env::var("USERPROFILE").ok()?;
    let dir = profile.directory(&home)?;
    // Chromium creates a fresh profile if given a directory that was removed.
    if cache
        .lock()
        .ok()?
        .labels(&profile)
        .is_some_and(|labels| !labels.contains_key(dir))
        || !local_metadata(profile.icon.parent()?).is_some_and(|m| m.is_dir())
    {
        return Some(Err(io::ErrorKind::NotFound.into()));
    }
    let mut cmd = profile.command(&home)?;
    Some(cmd.spawn().map(|_| ()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    const EXE: &str = r"c:\fake\chrome.exe";

    #[test]
    fn properties_never_supply_executable_or_extra_arguments() {
        let home = r"C:\Users\Test";
        let parse = |icon: &str, command: &str| Profile::parse(EXE, icon, command, home);
        let cmd = r#""other.exe" "--profile-directory=Profile 1""#;
        let icon = r"C:\Users\Test\Browser\User Data\Profile 1\Browser Profile.ico,0";
        for flag in [
            "--app-id=test",
            "--app=https://example.org",
            "--guest",
            "--incognito",
            "--inprivate",
        ] {
            assert!(
                parse(
                    icon,
                    &format!("browser {flag} --profile-directory=Profile 1")
                )
                .is_none()
            );
        }
        for browser in [
            "msedge.exe",
            "chrome.exe",
            "brave.exe",
            "vivaldi.exe",
            "chromium.exe",
        ] {
            assert!(Profile::parse(&EXE.replace("chrome.exe", browser), icon, cmd, home).is_some());
        }
        let p = parse(icon, cmd).unwrap();
        let second = parse(
            &icon.replace("Profile 1", "Default"),
            "browser --profile-directory=Default",
        )
        .unwrap();
        assert_ne!(p.fallback_id(), second.fallback_id());
        let saved: Profile = serde_json::from_slice(&serde_json::to_vec(&p).unwrap()).unwrap();
        assert_eq!(saved.fallback_id(), p.fallback_id());
        let launch = saved.command(home).unwrap();
        assert_eq!(launch.get_program(), EXE);
        assert_eq!(
            launch.get_args().collect::<Vec<_>>(),
            ["--profile-directory=Profile 1"]
        );
        assert!(parse(icon, &format!("{cmd} --extra")).is_none());
        for bad in [
            r"\\server\share\User Data\Profile 1\a.ico",
            r"C:\Users\Test2\User Data\Profile 1\a.ico",
            r"C:\Users\Test\..\User Data\Profile 1\a.ico",
            r"C:\Users\Test\User Data\Profile 1\a.exe",
            r"C:\Users\Test\User Data\Profile 1\a:foo.ico",
            r"C:\Users\Test\Other\Profile 1\a.png",
        ] {
            assert!(parse(bad, cmd).is_none());
        }
    }

    #[test]
    #[ignore = "reads the browsers open on this PC, prints counts only"]
    fn read_local_profiles() {
        let _com = ComGuard::init();
        let home = std::env::var("USERPROFILE").unwrap();
        let mut cache = Cache::default();
        let (mut windows, mut found, mut shown) = (0, HashSet::new(), 0);
        for hwnd in enumerate_app_windows(&[]) {
            let mut pid = 0;
            // SAFETY: pid is writable for this call.
            unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
            let Some(exe) = query_process_identity(pid).1.filter(|e| browser(e)) else { continue };
            windows += 1;
            if let Some(p) = Profile::window(hwnd, &exe)
                && found.insert(p.fallback_id())
            {
                shown += usize::from(cache.display(&home, &p).is_some());
            }
        }
        println!("browser windows {windows}, profiles {}, with a picture {shown}", found.len());
    }

    #[test]
    fn fake_profiles_refresh_picture_and_name_only_when_changed() {
        use pilune_core::data::Bitmap;
        // Build machines may hand out a short temp path such as `RUNNER~1`.
        let temp = crate::shelf::long_path(&std::env::temp_dir().to_string_lossy());
        let root = PathBuf::from(temp).join(format!("pilune-profiles-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let folder = root.join("User Data").join("Default");
        fs::create_dir_all(&folder).unwrap();
        let state = folder.parent().unwrap().join("Local State");
        let icon = folder.join("Profile.png");
        let home = root.to_str().unwrap();
        let p = Profile::parse(
            EXE,
            icon.to_str().unwrap(),
            "fake --profile-directory=Default",
            home,
        )
        .unwrap();
        let mut cache = Cache::default();
        cache.names.insert(EXE.into(), "Chrome".into());
        let write = |w| {
            fs::write(
                &icon,
                icons::encode_png_wic(&Bitmap {
                    w,
                    h: w,
                    px: [0, 0, 255, 255].repeat((w * w) as usize),
                })
                .unwrap(),
            )
            .unwrap()
        };
        write(48);
        fs::write(
            &state,
            r#"{"profile":{"info_cache":{"Default":{"name":"Work"}}}}"#,
        )
        .unwrap();
        assert!(cache.display(home, &p).is_none());
        fs::write(
            &state,
            r#"{"profile":{"info_cache":{"Default":{"name":"Work"},"Profile 1":{}}}}"#,
        )
        .unwrap();
        let first = cache.display(home, &p).unwrap();
        assert_eq!(first.0, "Chrome (Work)");
        assert_eq!(cache.display(home, &p).unwrap(), first);
        write(96);
        assert_eq!(cache.display(home, &p).unwrap().1.0.w, 96);
        fs::write(
            &state,
            r#"{"profile":{"info_cache":{"Default":{"name":"School"},"Profile 1":{}}}}"#,
        )
        .unwrap();
        assert_eq!(cache.display(home, &p).unwrap().0, "Chrome (School)");
        fs::File::create(&icon)
            .unwrap()
            .set_len((4 << 20) + 1)
            .unwrap();
        assert!(cache.display(home, &p).is_none());
        fs::write(
            &state,
            r#"{"profile":{"info_cache":{"Profile 1":{},"Profile 2":{}}}}"#,
        )
        .unwrap();
        assert!(!cache.labels(&p).unwrap().contains_key("Default"));
        fs::remove_file(icon).unwrap();
        assert!(cache.display(home, &p).is_none());
        fs::remove_dir_all(root).unwrap();
    }
}
