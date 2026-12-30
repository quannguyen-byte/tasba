//! Tự cập nhật: hỏi GitHub mỗi ngày một lần, tải bộ cài ở nền, kiểm tra rồi để dành tới lần mở Pilune sau.
//!
//! Chỉ bản chạy từ đúng nơi cài mới tự cập nhật. Bộ cài đã thử một lần mà không xong thì không tự chạy lại,
//! để một bản hỏng không làm Pilune mở mãi không lên.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use crate::tokens::now_unix;

use pilune_core::msg::{Emit, Event};
use pilune_core::update::{self, Release, Update};
use pilune_core::{t, tf};
use windows::Win32::Security::Cryptography::{
    BCRYPT_HASH_HANDLE, BCRYPT_SHA256_ALG_HANDLE, BCryptCreateHash, BCryptDestroyHash, BCryptFinishHash, BCryptHashData,
};

use crate::http::{self, Redirects};
use crate::install::Target;
use crate::worker::{self, PollHandle, Worker};

const CURRENT: &str = env!("CARGO_PKG_VERSION");
const SETUP: &str = "Tasba-Setup.exe";
const DAY: i64 = 24 * 3600;
/// Nhịp xem đã tới giờ hỏi chưa, tính theo nhịp 2 giây của [`Worker`].
const HOUR: u32 = 1800;
/// Để máy mở xong xuôi rồi mới ra mạng.
const FIRST: Duration = Duration::from_secs(90);

struct Sha(BCRYPT_HASH_HANDLE);

impl Sha {
    fn new() -> io::Result<Self> {
        let mut hash = BCRYPT_HASH_HANDLE::default();
        // SAFETY: Handle giả của SHA-256 luôn có, `hash` được đóng khi thả.
        unsafe { BCryptCreateHash(BCRYPT_SHA256_ALG_HANDLE, &mut hash, None, None, 0) }.ok()?;
        Ok(Self(hash))
    }

    fn add(&mut self, data: &[u8]) -> io::Result<()> {
        // SAFETY: Handle đang mở, lát cắt sống suốt lời gọi.
        Ok(unsafe { BCryptHashData(self.0, data, 0) }.ok()?)
    }

    fn hex(self) -> io::Result<String> {
        let mut out = [0u8; 32];
        // SAFETY: `out` đúng 32 byte của SHA-256.
        unsafe { BCryptFinishHash(self.0, &mut out, 0) }.ok()?;
        Ok(out.iter().map(|b| format!("{b:02x}")).collect())
    }
}

impl Drop for Sha {
    fn drop(&mut self) {
        // SAFETY: Handle tạo trong `new`, chỉ đóng một lần.
        let _ = unsafe { BCryptDestroyHash(self.0) };
    }
}

/// Bộ cài đã tải xong, ghi trong `san-sang.json` cạnh nó.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Kept {
    version: String,
    sha256: String,
    /// Đã tự cài một lần.
    tried: bool,
}

impl Kept {
    fn read(dir: &Path) -> Option<Self> {
        let v: serde_json::Value = serde_json::from_slice(&fs::read(dir.join("ready.json")).ok()?).ok()?;
        Some(Self { version: v["version"].as_str()?.into(), sha256: v["sha256"].as_str()?.into(), tried: v["tried"].as_bool()? })
    }

    fn write(&self, dir: &Path) -> io::Result<()> {
        let v = serde_json::json!({ "version": self.version, "sha256": self.sha256, "tried": self.tried });
        crate::files::write_atomic(&dir.join("ready.json"), v.to_string().as_bytes())
    }

    /// Bộ cài đang chờ, mới hơn bản `current`.
    fn waiting(dir: &Path, current: &str) -> Option<Self> {
        Self::read(dir).filter(|k| update::newer(&k.version, current) && dir.join(SETUP).is_file())
    }

    /// Đọc lại cả file trước khi chạy, phòng khi nó hỏng trên ổ đĩa.
    fn setup(&self, dir: &Path) -> io::Result<PathBuf> {
        let path = dir.join(SETUP);
        let (mut file, mut sha, mut buf) = (File::open(&path)?, Sha::new()?, vec![0; 64 << 10]);
        loop {
            match file.read(&mut buf)? {
                0 => break,
                n => sha.add(&buf[..n])?,
            }
        }
        if sha.hex()? == self.sha256 { Ok(path) } else { Err(damaged()) }
    }
}

fn discard_setup(dir: &Path) {
    for name in ["ready.json", SETUP, "Tasba-Setup.part"] {
        let _ = fs::remove_file(dir.join(name));
    }
}

fn damaged() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, t!("file tải về không khớp mã kiểm tra", "The download failed its integrity check"))
}

fn folder(local: &Path) -> PathBuf {
    local.join("updates")
}

fn installed(target: &Target) -> bool {
    std::env::current_exe().is_ok_and(|exe| exe.as_os_str().eq_ignore_ascii_case(target.exe_path().as_os_str()))
}

fn run_setup(path: &Path, arg: &str) -> io::Result<()> {
    let null = Stdio::null;
    Command::new(path).arg(arg).stdin(null()).stdout(null()).stderr(null()).spawn().map(drop)
}

/// Gọi lúc Pilune vừa mở, trước khi ẩn taskbar. `true` là bộ cài đã chạy và sẽ tự mở bản mới, tiến trình này nên thoát.
pub(crate) fn install_waiting() -> bool {
    let Ok(target) = Target::real() else { return false };
    if !installed(&target) {
        return false;
    }
    let auto = || {
        let text = fs::read_to_string(target.roaming_dir.join("config.toml")).unwrap_or_default();
        pilune_core::config::parse(&text).is_ok_and(|c| c.updates.auto)
    };
    install_from(&folder(&target.local_dir), CURRENT, auto, |setup| run_setup(setup, "--silent"))
}

fn install_from(dir: &Path, current: &str, auto: impl Fn() -> bool, run: impl Fn(&Path) -> io::Result<()>) -> bool {
    let Some(mut kept) = Kept::waiting(dir, current).filter(|k| !k.tried) else { return false };
    if !auto() {
        return false;
    }
    let Ok(setup) = kept.setup(dir) else {
        discard_setup(dir);
        return false;
    };
    kept.tried = true;
    // Không ghi được dấu thì thôi, nếu không bộ cài hỏng sẽ chạy lại mãi.
    kept.write(dir).is_ok() && run(&setup).is_ok()
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Checks {
    checked: Option<i64>,
    retry: Option<i64>,
    limited_at: Option<i64>,
    wait_seconds: Option<i64>,
    etag: Option<String>,
    release: Option<Release>,
}

impl Checks {
    fn read(dir: &Path, now: i64) -> Self {
        let mut state: Self = File::open(dir.join("check.json")).ok()
            .and_then(|f| serde_json::from_reader(f.take(64 << 10)).ok()).unwrap_or_default();
        if state.release.as_ref().is_some_and(|r| !r.valid()) {
            state.release = None;
            state.checked = None;
        }
        state.checked = state.checked.filter(|&t| t > 0 && t <= now);
        state.retry = state.retry.filter(|&until| {
            until > now && state.limited_at.is_some_and(|at| at > 0 && at <= now && Some(until - at) == state.wait_seconds)
        });
        state.etag = state.etag.filter(|s| state.release.is_some() && valid_etag(s));
        state
    }

    fn save(&self, dir: &Path) -> io::Result<()> {
        crate::files::write_atomic(&dir.join("check.json"), &serde_json::to_vec(self)?)
    }

    fn recent(&self, now: i64) -> bool {
        self.checked.is_some_and(|at| (0..DAY).contains(&(now - at)))
    }
}

fn valid_etag(value: &str) -> bool {
    let tag = value.strip_prefix("W/").unwrap_or(value);
    tag.len() >= 2 && tag.starts_with('"') && tag.ends_with('"')
        && tag[1..tag.len()-1].bytes().all(|b| b.is_ascii_graphic() && b != b'"')
}

fn retry_time(value: &str, now: i64) -> Option<i64> {
    if let Ok(seconds) = value.parse::<i64>() {
        return now.checked_add(seconds);
    }
    use windows::Win32::{Foundation::{FILETIME, SYSTEMTIME}, Networking::WinHttp::WinHttpTimeToSystemTime, System::Time::SystemTimeToFileTime};
    let mut st = SYSTEMTIME::default();
    let mut ft = FILETIME::default();
    // SAFETY: HSTRING sống suốt lời gọi, hai vùng đích đúng kiểu và ghi được.
    unsafe {
        WinHttpTimeToSystemTime(&windows::core::HSTRING::from(value), &mut st).ok()?;
        SystemTimeToFileTime(&st, &mut ft).ok()?;
    }
    Some(crate::procs::filetime_to_unix((u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime)))
}

fn latest(url: &str, checks: &mut Checks) -> io::Result<()> {
    let mut headers = vec![("Accept", "application/vnd.github+json")];
    if let Some(tag) = checks.etag.as_deref() {
        headers.push(("If-None-Match", tag));
    }
    let reply = http::send("GET", url, &headers, None, 1 << 20, Duration::from_secs(20), Redirects::SameHost)?;
    let now = now_unix();
    match reply.status {
        404 => {
            checks.release = None;
            checks.etag = None;
        }
        200 => {
            let release = update::parse(&reply.body)
                .ok_or_else(|| io::Error::other(t!("bản phát hành thiếu bộ cài", "The release has no usable installer")))?;
            checks.release = Some(release);
            checks.etag = reply.etag.filter(|s| valid_etag(s));
        }
        304 if checks.etag.is_some() && checks.release.is_some() => {}
        status => {
            if matches!(status, 403 | 429) {
                checks.limited_at = Some(now);
                checks.retry = [reply.retry_after.as_deref().and_then(|s| retry_time(s, now)),
                    reply.rate_reset.and_then(|s| s.parse().ok())]
                    .into_iter().flatten().filter(|&t| t > now && t < 253_402_300_800).max().or(Some(now + 60));
                checks.wait_seconds = checks.retry.map(|until| until - now);
            }
            return Err(io::Error::other(tf!("GitHub trả mã {status}", "GitHub returned HTTP {status}")));
        }
    }
    checks.checked = Some(now);
    checks.retry = None;
    checks.limited_at = None;
    checks.wait_seconds = None;
    Ok(())
}

fn download(r: &Release, dir: &Path, percent: impl Fn(u8)) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let part = dir.join("Tasba-Setup.part");
    let result = stage(r, &part, percent).and_then(|()| fs::rename(&part, dir.join(SETUP)));
    if let Err(e) = result {
        let _ = fs::remove_file(part);
        return Err(e);
    }
    Kept { version: r.version.clone(), sha256: r.sha256.clone(), tried: false }.write(dir)
}

fn stage(r: &Release, part: &Path, percent: impl Fn(u8)) -> io::Result<()> {
    let cancel = AtomicBool::new(false);
    let mut from = crate::dl::net::open_stream(&r.url, None, &cancel)?;
    if from.status != 200 {
        return Err(io::Error::other(tf!("GitHub trả mã {}", "GitHub returned HTTP {}", from.status)));
    }
    let (mut file, mut sha, mut buf) = (File::create(part)?, Sha::new()?, vec![0; 64 << 10]);
    let (mut got, mut told) = (0u64, 0);
    loop {
        let n = from.read_chunk(&mut buf, &cancel)?;
        if n == 0 {
            break;
        }
        got += n as u64;
        if got > r.size {
            return Err(damaged());
        }
        sha.add(&buf[..n])?;
        file.write_all(&buf[..n])?;
        let now = (got * 20 / r.size) as u8 * 5;
        if now > told {
            told = now;
            percent(now);
        }
    }
    file.sync_all()?;
    drop(file);
    if got != r.size || sha.hex()? != r.sha256 {
        return Err(damaged());
    }
    Ok(())
}

type Log = Box<dyn Fn(&str, &str) + Send + Sync>;

struct Inner {
    dir: PathBuf,
    auto: AtomicBool,
    busy: AtomicBool,
    // Vẫn tôn trọng thời gian chờ nếu không ghi được cache.
    unsaved_wait: Mutex<Option<(i64, i64)>>,
    emit: Emit,
    log: Log,
}

impl Inner {
    fn tell(&self, state: Update) {
        (self.emit)(Event::Update(state));
    }

    fn timing(&self, checks: &Checks) {
        (self.emit)(Event::UpdateTiming { checked: checks.checked, retry: checks.retry });
    }

    fn check(&self, asked: bool) {
        self.check_from(asked, update::LATEST, |r, percent| download(r, &self.dir, percent));
    }

    fn check_from(&self, asked: bool, url: &str, fetch: impl FnOnce(&Release, &dyn Fn(u8)) -> io::Result<()>) {
        if self.busy.swap(true, Ordering::AcqRel) {
            return;
        }
        let result = self.look(asked, url, fetch);
        match result {
            Ok(Some(state)) => self.tell(state),
            Ok(None) => {}
            Err(e) => {
                (self.log)("cap-nhat", &e.to_string());
                self.tell(match Kept::waiting(&self.dir, CURRENT) {
                    Some(k) => Update::Ready(k.version),
                    None if asked => Update::Failed(e.to_string()),
                    None => Update::Idle,
                });
            }
        }
        self.busy.store(false, Ordering::Release);
    }

    fn look(&self, asked: bool, url: &str, fetch: impl FnOnce(&Release, &dyn Fn(u8)) -> io::Result<()>) -> io::Result<Option<Update>> {
        let now = now_unix();
        let mut checks = Checks::read(&self.dir, now);
        if let Some((start, until)) = *self.unsaved_wait.lock().unwrap() && (start..until).contains(&now) {
            checks.retry = Some(until);
        }
        let waiting = Kept::waiting(&self.dir, CURRENT);
        if checks.retry.is_some() || !asked && !self.auto.load(Ordering::Acquire) {
            self.timing(&checks);
            return Ok(None);
        }
        if asked || !checks.recent(now) {
            if asked {
                self.tell(Update::Checking);
            }
            let result = latest(url, &mut checks);
            if (result.is_ok() || checks.retry.is_some()) && let Err(e) = checks.save(&self.dir) {
                *self.unsaved_wait.lock().unwrap() = checks.limited_at.zip(checks.retry);
                (self.log)("cap-nhat", &e.to_string());
            }
            self.timing(&checks);
            result?;
        }
        if let Some(k) = waiting && checks.release.as_ref().is_none_or(|r| {
            update::newer(&k.version, &r.version) || k.version == r.version && k.sha256 == r.sha256
        }) {
            return Ok(Some(Update::Ready(k.version)));
        }
        let Some(r) = checks.release else { return Ok(Some(Update::NoRelease)) };
        if !update::newer(&r.version, CURRENT) {
            return Ok(Some(Update::Latest));
        }
        fetch(&r, &|percent| self.tell(Update::Getting { version: r.version.clone(), percent }))?;
        Ok(Some(Update::Ready(r.version)))
    }
}

pub struct Updater {
    /// Trống khi bản này không nằm ở nơi cài.
    inner: Option<Arc<Inner>>,
    _poll: Option<PollHandle>,
}

impl Updater {
    pub fn start(worker: &Worker, auto: bool, emit: Emit, log: impl Fn(&str, &str) + Send + Sync + 'static) -> Self {
        let Some(target) = Target::real().ok().filter(installed) else {
            emit(Event::Update(Update::NotInstalled));
            return Self { inner: None, _poll: None };
        };
        let inner = Arc::new(Inner {
            dir: folder(&target.local_dir),
            auto: auto.into(),
            busy: false.into(),
            unsaved_wait: Mutex::default(),
            emit,
            log: Box::new(log),
        });
        let mut first = true;
        let poll = {
            let inner = inner.clone();
            worker.every(HOUR, move || {
                let wait = if std::mem::take(&mut first) {
                    let now = now_unix();
                    let checks = Checks::read(&inner.dir, now);
                    inner.timing(&checks);
                    match Kept::waiting(&inner.dir, CURRENT) {
                        Some(k) => inner.tell(Update::Ready(k.version)),
                        None if Kept::read(&inner.dir).is_some_and(|k| k.version == CURRENT) => {
                            (inner.emit)(Event::Say(tf!("Đã cập nhật lên Tasba {CURRENT}", "Updated to Tasba {CURRENT}")));
                        }
                        None if checks.recent(now) => match checks.release {
                            None => inner.tell(Update::NoRelease),
                            Some(r) if !update::newer(&r.version, CURRENT) => inner.tell(Update::Latest),
                            _ => {}
                        },
                        None => {}
                    }
                    FIRST
                } else {
                    Duration::ZERO
                };
                let inner = inner.clone();
                worker::aside(move || {
                    std::thread::sleep(wait);
                    // Bộ cài của bản đang chạy đã xong việc.
                    if wait == FIRST && !inner.busy.swap(true, Ordering::AcqRel) {
                        if Kept::waiting(&inner.dir, CURRENT).is_none() {
                            discard_setup(&inner.dir);
                        }
                        inner.busy.store(false, Ordering::Release);
                    }
                    if inner.auto.load(Ordering::Acquire) {
                        inner.check(false);
                    }
                });
            })
        };
        Self { inner: Some(inner), _poll: Some(poll) }
    }

    pub fn auto(&self, on: bool) {
        if let Some(inner) = &self.inner {
            inner.auto.store(on, Ordering::Release);
        }
    }

    pub fn check(&self) {
        if let Some(inner) = self.inner.clone() {
            worker::aside(move || inner.check(true));
        }
    }

    /// Mở bộ cài đã tải. Nó tự dừng Pilune, thay file rồi mở lại.
    pub fn install(&self) {
        if let Some(inner) = self.inner.clone() {
            worker::aside(move || {
                if inner.busy.swap(true, Ordering::AcqRel) {
                    return;
                }
                let opened = Kept::waiting(&inner.dir, CURRENT)
                    .ok_or_else(damaged)
                    .and_then(|k| k.setup(&inner.dir))
                    .and_then(|setup| run_setup(&setup, "--update"));
                if let Err(e) = opened {
                    (inner.log)("cap-nhat", &e.to_string());
                    discard_setup(&inner.dir);
                    inner.tell(Update::Failed(e.to_string()));
                }
                inner.busy.store(false, Ordering::Release);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;

    struct Dir(PathBuf);
    impl Dir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("pilune-update-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            Self(dir)
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Trả lời đúng một lần rồi đóng.
    fn serve(status: &str, body: Vec<u8>) -> String {
        let status = status.to_owned();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/ban-moi", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut lines = BufReader::new(s.try_clone().unwrap()).lines();
            while lines.next().is_some_and(|l| l.is_ok_and(|l| !l.is_empty())) {}
            let _ = write!(s, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = s.write_all(&body);
        });
        url
    }

    #[test]
    fn portable_copy_never_starts_an_update() {
        let worker = Worker::start();
        let (tx, rx) = std::sync::mpsc::channel();
        let updater = Updater::start(&worker, true, Arc::new(move |e| tx.send(e).unwrap()), |_, _| {});
        assert!(updater.inner.is_none());
        updater.check();
        assert!(matches!(rx.try_recv(), Ok(Event::Update(Update::NotInstalled))));
    }

    fn fake(dir: &Dir, emit: Emit) -> Inner {
        Inner { dir: dir.0.clone(), auto: true.into(), busy: false.into(), unsaved_wait: Mutex::default(), emit, log: Box::new(|_, _| {}) }
    }

    fn metadata(version: &str, bytes: &[u8]) -> String {
        let mut sha = Sha::new().unwrap();
        sha.add(bytes).unwrap();
        let body = serde_json::json!({"tag_name": version, "assets": [{
            "name": SETUP, "size": bytes.len(), "digest": format!("sha256:{}", sha.hex().unwrap()),
            "browser_download_url": format!("https://github.com/quannguyen-byte/tasba/releases/download/v{version}/{SETUP}")
        }]});
        serve("200 OK\r\nETag: W/\"abc\"", body.to_string().into_bytes())
    }

    fn local_download(dir: &Path, r: &Release, bytes: &[u8], progress: &dyn Fn(u8)) -> io::Result<()> {
        assert!(r.valid());
        let mut local = r.clone();
        local.url = serve("200 OK", bytes.to_vec());
        download(&local, dir, progress)
    }

    #[test]
    fn updates_reach_the_pill_and_install_only_the_newest_verified_copy() {
        use pilune_core::{app::{App, Pill}, msg::Msg};
        let dir = Dir::new("flow");
        let (tx, rx) = std::sync::mpsc::channel();
        let inner = fake(&dir, Arc::new(move |e| tx.send(e).unwrap()));
        let run = |version, bytes: &[u8], sent: &[u8]| {
            inner.check_from(false, &metadata(version, bytes), |r, progress| local_download(&dir.0, r, sent, progress));
        };
        inner.auto.store(false, Ordering::Release);
        inner.check_from(false, "invalid", |_, _| panic!());
        assert!(!dir.0.exists());
        inner.auto.store(true, Ordering::Release);
        run("9.0.0", b"one", b"one");
        let mut app = App::new(Default::default(), Default::default());
        for e in rx.try_iter() {
            app.on(10, Msg::Event(e));
        }
        assert_eq!(app.pill, Pill::Said(update::ready_notice("9.0.0")));
        assert!(app.update_checked.is_some());
        let mut restarted = fake(&dir, Arc::new(|_| {}));
        restarted.log = Box::new(|_, _| panic!("fresh cache should skip the network"));
        restarted.check_from(false, "invalid", |_, _| panic!());
        assert_eq!(Checks::read(&dir.0, now_unix()).etag.as_deref(), Some("W/\"abc\""));
        restarted.log = Box::new(|_, _| {});
        let next = |sent: &[u8]| {
            restarted.check_from(true, &metadata("9.1.0", b"two"), |r, p| local_download(&dir.0, r, sent, p));
        };
        for bad in [b"tw".as_slice(), b"bad"] {
            next(bad);
            assert_eq!(fs::read(dir.0.join(SETUP)).unwrap(), b"one");
        }
        next(b"two");
        assert_eq!(Kept::read(&dir.0).unwrap().version, "9.1.0");
        assert!(!install_from(&dir.0, CURRENT, || false, |_| panic!()));
        assert!(install_from(&dir.0, CURRENT, || true, |path| {
            assert_eq!(fs::read(path)?, b"two");
            Ok(())
        }));
    }

    #[test]
    fn conditional_request_reuses_validated_release_after_restart() {
        let dir = Dir::new("conditional");
        let mut state = Checks::default();
        latest(&metadata("9.0.0", b"one"), &mut state).unwrap();
        state.save(&dir.0).unwrap();
        let mut restored = Checks::read(&dir.0, now_unix());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/latest", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let lines = BufReader::new(s.try_clone().unwrap()).lines().map(Result::unwrap)
                .take_while(|l| !l.is_empty()).collect::<Vec<_>>();
            write!(s, "HTTP/1.1 304 Not Modified\r\nConnection: close\r\n\r\n").unwrap();
            assert!(lines.iter().any(|l| l.eq_ignore_ascii_case("If-None-Match: W/\"abc\"")));
        });
        latest(&url, &mut restored).unwrap();
        server.join().unwrap();
        assert_eq!(restored.release, state.release);
        state.release.as_mut().unwrap().url = "https://example.org/".into();
        state.save(&dir.0).unwrap();
        assert!(Checks::read(&dir.0, now_unix()).etag.is_none());
    }

    #[test]
    fn server_waits_survive_restart_and_clock_or_file_errors_recover() {
        let dir = Dir::new("limits");
        let now = now_unix();
        assert_eq!(retry_time("Wed, 21 Oct 2015 07:28:00 GMT", now), Some(1445412480));
        for status in ["429 Too Many Requests\r\nRetry-After: 691200", "403 Forbidden\r\nRetry-After: 120", "429 Too Many Requests\r\nX-RateLimit-Reset: 1999999999"] {
            let status = status.replace("1999999999", &(now + 180).to_string());
            fake(&dir, Arc::new(|_| {})).check_from(true, &serve(&status, vec![]), |_, _| panic!());
            let wait = Checks::read(&dir.0, now_unix()).retry.unwrap();
            assert!(wait >= now + if status.contains("691200") { 8 * DAY } else { 120 });
            let mut restarted = fake(&dir, Arc::new(|_| {}));
            restarted.log = Box::new(|_, _| panic!("unexpected request"));
            for manual in [false, true] {
                restarted.check_from(manual, "invalid", |_, _| panic!());
            }
            assert!(Checks::read(&dir.0, wait).retry.is_none());
            assert!(Checks::read(&dir.0, now - 1).retry.is_none());
            fs::write(dir.0.join("check.json"), b"{").unwrap();
        }
        let inner = fake(&dir, Arc::new(|_| {}));
        inner.check_from(false, "invalid", |_, _| panic!());
        inner.check_from(false, &serve("404 Not Found", vec![]), |_, _| panic!());
        assert!(Checks::read(&dir.0, now_unix()).recent(now_unix()));
        assert!(!Checks::read(&dir.0, now - 1).recent(now - 1));
    }

    fn release(body: &[u8]) -> Release {
        let mut sha = Sha::new().unwrap();
        sha.add(body).unwrap();
        Release {
            version: "9.0.0".into(),
            url: serve("200 OK", body.to_vec()),
            size: body.len() as u64,
            sha256: sha.hex().unwrap(),
        }
    }

    #[test]
    fn sha_matches_the_known_value() {
        let mut sha = Sha::new().unwrap();
        sha.add(b"a").unwrap();
        sha.add(b"bc").unwrap();
        assert_eq!(sha.hex().unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    fn missing_release_is_not_an_error() {
        let mut checks = Checks::default();
        latest(&serve("404 Not Found", b"{}".to_vec()), &mut checks).unwrap();
        assert!(checks.release.is_none());
        assert!(latest(&serve("403 Forbidden", b"{}".to_vec()), &mut checks).is_err());
        assert!(latest(&serve("200 OK", b"{}".to_vec()), &mut checks).is_err());
    }

    #[test]
    fn a_good_download_installs_once_and_a_failed_one_never_loops() {
        let dir = Dir::new("tot");
        let body: Vec<u8> = (0..500_000u32).map(|n| n as u8).collect();
        let seen = RefCell::new(vec![]);
        download(&release(&body), &dir.0, |p| seen.borrow_mut().push(p)).unwrap();
        assert_eq!(seen.borrow().last(), Some(&100));
        assert_eq!(fs::read(dir.0.join(SETUP)).unwrap(), body);

        let runs = Cell::new(0);
        let run = |setup: &Path| {
            assert_eq!(setup, dir.0.join(SETUP));
            runs.set(runs.get() + 1);
            Ok(())
        };
        assert!(!install_from(&dir.0, "0.1.0", || false, run), "đã tắt tự cập nhật");
        assert!(!install_from(&dir.0, "9.0.0", || true, run), "đang chạy đúng bản đó rồi");
        assert!(install_from(&dir.0, "0.1.0", || true, run));
        assert!(!install_from(&dir.0, "0.1.0", || true, run), "đã thử một lần thì chờ người dùng bấm");
        assert_eq!(runs.get(), 1);
        assert!(Kept::waiting(&dir.0, "0.1.0").is_some_and(|k| k.tried));
    }

    #[test]
    fn failed_replacement_keeps_the_verified_installer() {
        let dir = Dir::new("replacement");
        download(&release(b"previous"), &dir.0, |_| {}).unwrap();
        let mut next = release(b"truncated");
        next.size += 1;
        assert!(download(&next, &dir.0, |_| {}).is_err());
        assert!(Kept::waiting(&dir.0, CURRENT).unwrap().setup(&dir.0).is_ok());
    }

    #[test]
    fn a_wrong_file_is_never_run() {
        let dir = Dir::new("broken");
        let mut r = release(b"bo cai");
        r.sha256 = "0".repeat(64);
        assert!(download(&r, &dir.0, |_| {}).is_err());
        assert!(!dir.0.join(SETUP).exists() && Kept::read(&dir.0).is_none());

        let mut r = release(b"bo cai dai hon");
        r.size = 6;
        assert!(download(&r, &dir.0, |_| {}).is_err());

        download(&release(b"bo cai"), &dir.0, |_| {}).unwrap();
        fs::write(dir.0.join(SETUP), b"bi doi").unwrap();
        assert!(!install_from(&dir.0, "0.1.0", || true, |_| panic!("không được chạy file đã bị đổi")));
    }
}
