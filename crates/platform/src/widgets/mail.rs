//! Nguồn đọc thư qua Graph, Gmail API và IMAP qua TLS bằng `Windows.Networking.Sockets.StreamSocket` (cổng 993, TLS 1.2 trở lên).
//!
//! Không chạy chương trình ngoài, không bao giờ bỏ qua lỗi chứng chỉ TLS, không lưu mật khẩu hay tiêu đề thư
//! ra đĩa hoặc log. Sai mật khẩu thì dừng hẳn cho tới khi người dùng đổi mật khẩu trong Cài đặt.

mod discovery;
mod web;

use crate::oauth;
use pilune_core::config::MailConfig;
use pilune_core::settings::mail::{Job, Failure};
use pilune_core::t;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use pilune_core::config::Config;
use pilune_core::data::Unix;
use pilune_core::msg::{Emit, Event};
use pilune_core::settings;
use pilune_core::widget::Data;
use pilune_core::widget::mail::{
    self, BoxReport, BoxSpec, BoxStatus, MAX_SESSION_BYTES, MailError, MailReport, MailboxSnapshot, ParseBox,
    fetch_mailbox, parse_box,
};
use windows::Foundation::{IAsyncAction, IAsyncOperation};
use windows::Networking::HostName;
use windows::Networking::Sockets::{SocketProtectionLevel, StreamSocket};
use windows::Storage::Streams::{DataReader, DataWriter, InputStreamOptions};
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
use windows::core::{HSTRING, RuntimeType};

use super::weather::{BusyGuard, Retry, unix_now};
use super::Ctx;
use crate::secrets;
use crate::worker::{self, PollHandle};

const INTERVAL_SECS: Unix = 5 * 60;
const TURN_TIMEOUT: Duration = Duration::from_secs(20);
// Tuần tự hoá cả việc đổi mã làm mới và xoá, tránh ghi lại sau khi người dùng gỡ.
static WRITE: Mutex<()> = Mutex::new(());

#[derive(Default)]
struct Verified {
    entry: String,
    secret: String,
    snapshot: Option<MailboxSnapshot>,
    access: oauth::Access,
}

fn no_network() -> &'static str { t!("Không có mạng. Kiểm tra kết nối rồi thử lại.", "You’re offline. Check your connection and try again.") }

fn explain(error: &MailError, app_password: bool) -> &'static str {
    match error {
        MailError::AppPassword => t!("Hãy dùng mật khẩu ứng dụng thay cho mật khẩu thường.", "Use an app password instead of your usual password."),
        MailError::AuthFailed if app_password => t!("Sai địa chỉ hoặc mật khẩu. Hãy dùng mật khẩu ứng dụng.", "Check your email and use an app password, not the usual password."),
        MailError::AuthFailed => t!("Kiểm tra lại địa chỉ và mật khẩu.", "Check your email address and password."),
        MailError::Disabled => t!("Không mở được hộp thư đến. Kiểm tra xem IMAP đã bật chưa.", "Cannot open the inbox. Check that IMAP is enabled."),
        MailError::Busy => t!("Máy chủ đang bận. Thử lại sau vài phút.", "Server busy. Try again in a few minutes."),
        MailError::Io(_) if discovery::offline() => no_network(),
        MailError::Io(_) => t!("Máy chủ không trả lời. Kiểm tra mạng rồi thử lại.", "Server not responding. Check your connection and retry."),
        _ => t!("Không đọc được thư. Kiểm tra quyền truy cập.", "Could not read mail. Check your permissions."),
    }
}

struct RoGuard {
    uninit: bool,
}

impl RoGuard {
    fn init() -> io::Result<Self> {
        // SAFETY: Khởi tạo WinRT MTA trên luồng nền; nếu luồng đã khởi tạo COM chế độ khác thì không huỷ lại.
        match unsafe { RoInitialize(RO_INIT_MULTITHREADED) } {
            Ok(()) => Ok(Self { uninit: true }),
            Err(e) if e.code() == RPC_E_CHANGED_MODE => Ok(Self { uninit: false }),
            Err(_) => Err(io::Error::other("không khởi tạo được WinRT")),
        }
    }
}

impl Drop for RoGuard {
    fn drop(&mut self) {
        if self.uninit {
            // SAFETY: Khớp với `RoInitialize` thành công trên chính luồng này sau khi mọi đối tượng WinRT đã thả.
            unsafe { RoUninitialize() };
        }
    }
}

fn wait_action(op: &IAsyncAction, deadline: Instant, socket: &StreamSocket) -> io::Result<()> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        let _ = op.Cancel();
        let _ = socket.Close();
        return Err(io::Error::new(io::ErrorKind::TimedOut, "quá hạn kết nối 20 giây"));
    }
    let (tx, rx) = mpsc::channel();
    op.when(move |res| {
        let _ = tx.send(res);
    })
    .map_err(|_| io::Error::other("lỗi thao tác mạng"))?;
    match rx.recv_timeout(left) {
        Ok(Ok(())) => Ok(()),
        Ok(Err(_)) => Err(io::Error::other("không kết nối được máy chủ TLS")),
        Err(_) => {
            let _ = op.Cancel();
            let _ = socket.Close();
            Err(io::Error::new(io::ErrorKind::TimedOut, "quá hạn kết nối 20 giây"))
        }
    }
}

fn wait_op<T: RuntimeType + Send + 'static>(
    op: &IAsyncOperation<T>,
    deadline: Instant,
    socket: &StreamSocket,
) -> io::Result<T> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        let _ = op.Cancel();
        let _ = socket.Close();
        return Err(io::Error::new(io::ErrorKind::TimedOut, "quá hạn đọc mạng 20 giây"));
    }
    let (tx, rx) = mpsc::channel();
    op.when(move |res| {
        let _ = tx.send(res);
    })
    .map_err(|_| io::Error::other("lỗi thao tác mạng"))?;
    match rx.recv_timeout(left) {
        Ok(Ok(val)) => Ok(val),
        Ok(Err(_)) => Err(io::Error::other("lỗi truyền dữ liệu TLS")),
        Err(_) => {
            let _ = op.Cancel();
            let _ = socket.Close();
            Err(io::Error::new(io::ErrorKind::TimedOut, "quá hạn đọc mạng 20 giây"))
        }
    }
}

/// Luồng TLS 1.2+ dùng `Windows.Networking.Sockets.StreamSocket` có hạn giờ chung cho cả lượt.
struct WinRtTlsStream {
    socket: StreamSocket,
    reader: DataReader,
    writer: DataWriter,
    pending: Vec<u8>,
    pos: usize,
    deadline: Instant,
}

impl WinRtTlsStream {
    fn connect(host: &str, port: &str, deadline: Instant) -> io::Result<Self> {
        let socket = StreamSocket::new().map_err(|_| io::Error::other("không tạo được socket mạng"))?;
        let control = socket.Control().map_err(|_| io::Error::other("không cấu hình được TLS"))?;
        // Bắt buộc tối thiểu TLS 1.2 và không bao giờ thêm ngoại lệ vào `IgnorableServerCertificateErrors`.
        control
            .SetMinProtectionLevel(SocketProtectionLevel::Tls12)
            .map_err(|_| io::Error::other("không đặt được mức TLS 1.2"))?;

        let host_name = HostName::CreateHostName(&HSTRING::from(host))
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "tên máy chủ không hợp lệ"))?;
        let service = HSTRING::from(port);
        // `Tls13` cho phép đàm phán TLS 1.3 hoặc hạ xuống TLS 1.2 (bị chặn đáy bởi `MinProtectionLevel = Tls12`).
        let op = socket
            .ConnectWithProtectionLevelAsync(&host_name, &service, SocketProtectionLevel::Tls13)
            .or_else(|_| socket.ConnectWithProtectionLevelAsync(&host_name, &service, SocketProtectionLevel::Tls12))
            .map_err(|_| io::Error::other("không mở được kết nối TLS"))?;
        wait_action(&op, deadline, &socket)?;

        let input = socket.InputStream().map_err(|_| io::Error::other("không mở được luồng đọc"))?;
        let output = socket.OutputStream().map_err(|_| io::Error::other("không mở được luồng ghi"))?;
        let reader = DataReader::CreateDataReader(&input).map_err(|_| io::Error::other("không tạo được bộ đọc"))?;
        reader
            .SetInputStreamOptions(InputStreamOptions::Partial)
            .map_err(|_| io::Error::other("không cấu hình được bộ đọc"))?;
        let writer = DataWriter::CreateDataWriter(&output).map_err(|_| io::Error::other("không tạo được bộ ghi"))?;

        Ok(Self { socket, reader, writer, pending: Vec::new(), pos: 0, deadline })
    }
}

impl Read for WinRtTlsStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.pos < self.pending.len() {
            let n = (self.pending.len() - self.pos).min(buf.len());
            buf[..n].copy_from_slice(&self.pending[self.pos..self.pos + n]);
            self.pos += n;
            if self.pos >= self.pending.len() {
                self.pending.clear();
                self.pos = 0;
            }
            return Ok(n);
        }
        let want = buf.len().clamp(1, 4096) as u32;
        let op = self.reader.LoadAsync(want).map_err(|_| io::Error::other("lỗi đọc mạng"))?;
        let loaded = wait_op(&op, self.deadline, &self.socket)? as usize;
        if loaded == 0 {
            return Ok(0);
        }
        let mut tmp = vec![0u8; loaded];
        self.reader.ReadBytes(&mut tmp).map_err(|_| io::Error::other("lỗi đọc dữ liệu"))?;
        let take = loaded.min(buf.len());
        buf[..take].copy_from_slice(&tmp[..take]);
        if take < loaded {
            self.pending = tmp[take..].to_vec();
            self.pos = 0;
        }
        Ok(take)
    }
}

impl Write for WinRtTlsStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        self.writer.WriteBytes(buf).map_err(|_| io::Error::other("lỗi ghi dữ liệu"))?;
        let op = self.writer.StoreAsync().map_err(|_| io::Error::other("lỗi gửi dữ liệu"))?;
        let _ = wait_op(&op, self.deadline, &self.socket)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        let op = self.writer.FlushAsync().map_err(|_| io::Error::other("lỗi đẩy dữ liệu"))?;
        let _ = wait_op(&op, self.deadline, &self.socket)?;
        Ok(())
    }
}

impl Drop for WinRtTlsStream {
    fn drop(&mut self) {
        let _ = self.reader.DetachStream();
        let _ = self.reader.Close();
        let _ = self.writer.DetachStream();
        let _ = self.writer.Close();
        let _ = self.socket.Close();
    }
}

/// Đọc một hòm thư qua TLS 1.2+ cổng 993 với hạn giờ 20 giây cho cả lượt.
pub(crate) fn fetch_tls(spec: &BoxSpec, password: &str) -> Result<MailboxSnapshot, MailError> {
    let _ro = RoGuard::init().map_err(|e| MailError::Io(e.to_string()))?;
    let deadline = Instant::now() + TURN_TIMEOUT;
    let (host, port) = mail::imap_endpoint(&spec.host).ok_or_else(|| MailError::Protocol(String::new()))?;
    let mut stream = WinRtTlsStream::connect(host, &port.to_string(), deadline)
        .map_err(|e| MailError::Io(e.to_string()))?;
    fetch_mailbox(&mut stream, &spec.email, password, MAX_SESSION_BYTES)
}

// ---- Theo dõi từng hòm thư: 5 phút/lần, lùi dần khi lỗi mạng, dừng hẳn khi sai mật khẩu ----

struct BoxTracker {
    access: oauth::Access,
    entry: String,
    key: String,
    version: u64,
    retry: Retry,
    halted: bool,
    report: Option<BoxReport>,
}

impl BoxTracker {
    fn new(entry: String) -> Self {
        Self {
            access: oauth::Access::default(),
            key: mail::entry_key(&entry),
            entry,
            version: 0,
            retry: Retry::new(INTERVAL_SECS, 0),
            halted: false,
            report: None,
        }
    }

    fn is_due(&self, now: Unix) -> bool {
        !self.halted && self.retry.due(now)
    }

    fn apply(&mut self, now: Unix, spec: &BoxSpec, result: Result<MailboxSnapshot, MailError>) {
        match result {
            Ok(snap) => {
                self.retry.ok(now);
                self.halted = false;
                self.report = Some(BoxReport {
                    key: self.key.clone(),
                    email: spec.email.clone(),
                    provider: spec.provider.clone(),
                    webmail: spec.webmail.clone(),
                    unread: snap.unread,
                    total: snap.total,
                    messages: snap.messages,
                    status: BoxStatus::Ok,
                    read_at: now,
                });
            }
            Err(MailError::AuthFailed | MailError::AppPassword | MailError::Disabled) => {
                // Sai mật khẩu: dừng hẳn tới khi người dùng đổi mật khẩu để tránh bị khoá tài khoản.
                self.halted = true;
                self.report = Some(BoxReport {
                    key: self.key.clone(),
                    email: spec.email.clone(),
                    provider: spec.provider.clone(),
                    webmail: spec.webmail.clone(),
                    unread: 0,
                    total: 0,
                    messages: Vec::new(),
                    status: BoxStatus::AuthFailed,
                    read_at: now,
                });
            }
            Err(err) => {
                if err == MailError::Busy { self.retry.ok(now); } else { self.retry.fail(now); }
                if let Some(prev) = &mut self.report
                    && matches!(prev.status, BoxStatus::Ok | BoxStatus::Stale)
                {
                    prev.status = BoxStatus::Stale;
                } else {
                    self.report = Some(BoxReport {
                        key: self.key.clone(),
                        email: spec.email.clone(),
                        provider: spec.provider.clone(),
                        webmail: spec.webmail.clone(),
                        unread: 0,
                        total: 0,
                        messages: Vec::new(),
                        status: BoxStatus::Error(short_error(&err)),
                        read_at: now,
                    });
                }
            }
        }
    }

    fn reset_after_secret(&mut self) {
        self.halted = false;
        self.retry.reset();
    }
}

fn short_error(err: &MailError) -> String {
    match err {
        MailError::AuthFailed | MailError::AppPassword | MailError::Disabled | MailError::Busy => explain(err, false).into(),
        MailError::TooLarge => t!("phản hồi quá lớn", "Reply too large").into(),
        MailError::Protocol(_) => t!("lỗi máy chủ thư", "Mail server error").into(),
        MailError::Io(_) => t!("lỗi kết nối", "Connection failed").into(),
    }
}

#[derive(Default)]
struct Inner {
    config: MailConfig,
    trackers: Vec<BoxTracker>,
    version: u64,
    saving: Option<String>,
    last_emitted: Option<MailReport>,
}

impl Inner {
    fn sync_entries(&mut self, entries: &[String]) {
        let mut next = Vec::with_capacity(entries.len());
        for entry in entries {
            let key = mail::entry_key(entry);
            if next.iter().any(|t: &BoxTracker| t.key == key) {
                continue;
            }
            let mut tracker = if let Some(i) = self.trackers.iter().position(|t| t.key == key) {
                self.trackers.swap_remove(i)
            } else {
                self.version += 1;
                BoxTracker { version: self.version, ..BoxTracker::new(entry.clone()) }
            };
            tracker.entry.clone_from(entry);
            next.push(tracker);
        }
        self.trackers = next;
    }

    fn reset(&mut self, key: &str) {
        if let Some(t) = self.trackers.iter_mut().find(|t| t.key == key) {
            self.version += 1;
            t.version = self.version;
            t.reset_after_secret();
        }
    }

    fn saved(&mut self, entry: &str, key: &str) {
        if !self.trackers.iter().any(|t| t.key == key) {
            self.trackers.push(BoxTracker::new(entry.into()));
        }
        // Cả hòm vừa thêm cũng cần số phiên mới để loại kết quả từ lần trước.
        self.reset(key);
    }

    fn finish(&mut self, key: &str, version: u64, outcome: BoxOutcome) {
        let Some(t) = self.trackers.iter_mut().find(|t| t.key == key && t.version == version) else {
            return;
        };
        match outcome {
            BoxOutcome::Fetched(spec, res) => t.apply(unix_now(), &spec, res),
            BoxOutcome::Static(rep, halt) => {
                t.halted = halt;
                t.report = Some(rep);
            }
        }
    }

    fn publish(&mut self, emit: &Emit) {
        let boxes: Vec<_> = self.trackers.iter().filter_map(|t| t.report.clone()).collect();
        let report = (!boxes.is_empty()).then_some(MailReport { boxes });
        if !same_visible(self.last_emitted.as_ref(), report.as_ref()) {
            self.last_emitted = report.clone();
            emit(Event::Widget(Data::Mail(mail::Data::Report(report))));
        }
    }

    fn due(&self, now: Unix) -> Option<&BoxTracker> {
        self.trackers.iter().find(|t| self.saving.as_ref() != Some(&t.key) && t.is_due(now))
    }
}

struct Shared {
    inner: Mutex<Inner>,
    busy: Arc<AtomicBool>,
    active: AtomicBool,
    emit: Emit,
}

pub(super) struct Mail {
    shared: Arc<Shared>,
    poll: Option<PollHandle>,
    pending: Option<(u64, Arc<AtomicBool>)>,
}

impl Drop for Mail {
    fn drop(&mut self) {
        if let Some((_, cancel)) = self.pending.take() { cancel.store(true, Ordering::Release); }
        self.shared.active.store(false, Ordering::Release);
    }
}

impl Mail {
    pub(super) fn new(ctx: &Ctx) -> Self {
        let mut inner = Inner { config: ctx.config.mail.clone(), ..Inner::default() };
        inner.sync_entries(&ctx.config.mail.accounts);
        Self {
            shared: Arc::new(Shared {
                inner: Mutex::new(inner),
                busy: Arc::new(AtomicBool::new(false)),
                active: AtomicBool::new(false),
                emit: ctx.emit.clone(),
            }),
            poll: None,
            pending: None,
        }
    }

    // Bỏ tiện ích chỉ dừng lịch đọc. Giữ cờ sai mật khẩu đến khi thoát ứng dụng.
    pub(super) fn want(&mut self, ctx: &Ctx, on: bool, opened: bool) {
        if on != self.poll.is_some() {
            self.shared.active.store(on, Ordering::Release);
            self.poll = on.then(|| {
                let s = self.shared.clone();
                ctx.worker.every(15, move || fetch_aside(&s))
            });
        }
        if opened {
            fetch_aside(&self.shared);
        }
    }

    pub(super) fn config(&self, config: &Config) {
        let mut st = self.shared.inner.lock().unwrap();
        if config.mail.google() != st.config.google() || config.mail.microsoft() != st.config.microsoft() {
            st.trackers.retain(|t| !is_web(&t.entry));
        }
        st.config.clone_from(&config.mail);
        st.sync_entries(&config.mail.accounts);
        st.publish(&self.shared.emit);
        drop(st);
        fetch_aside(&self.shared);
    }

    pub(super) fn cancel(&mut self, id: u64) {
        if let Some((current, flag)) = &self.pending && id == *current {
            flag.store(true, Ordering::Release);
        }
    }

    pub(super) fn save(
        &mut self, ctx: &Ctx, files: &crate::files::Files, id: u64, job: Job,
        done: impl FnOnce(Result<(), Failure>) + Send + 'static,
    ) {
        let edit = files.editor();
        let shared = self.shared.clone();
        let config = ctx.config.mail.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        self.pending = Some((id, cancel.clone()));
        worker::aside(move || {
            let result = match job {
                Job::Web(provider, expected) => web::login(&config, provider, expected, &cancel),
                Job::Imap { email, password, host } => discovery::check(email, password.0, host, &cancel),
                Job::Remove(entry) => Ok(Verified { entry, ..Verified::default() }),
            };
            done(result.and_then(|verified| persist(&shared, verified, &cancel, edit)));
        });
    }
}

fn is_web(entry: &str) -> bool {
    matches!(parse_box(entry), ParseBox::Ok(spec) if matches!(spec.host.as_str(), mail::GOOGLE | mail::MICROSOFT))
}

fn persist(shared: &Shared, verified: Verified, cancel: &AtomicBool,
    edit: impl FnOnce(&dyn Fn(&Config) -> pilune_core::config::Edit) -> bool) -> Result<(), Failure> {
    use pilune_core::config::{Edit, Value};
    let Verified { entry, secret, snapshot, access } = verified;
    let key = mail::entry_key(&entry);
    let removing = snapshot.is_none();
    let guard = WRITE.lock().unwrap();
    if cancel.load(Ordering::Acquire) {
        return Err(t!("Đã huỷ", "Cancelled").into());
    }
    let old = std::cell::RefCell::new(None);
    let revoke = |entry: &str| {
        if matches!(parse_box(entry), ParseBox::Ok(spec) if spec.host == mail::GOOGLE) {
            secrets::get(settings::MAIL, &mail::entry_key(entry))
        } else { None }
    };
    let removed = removing.then(|| revoke(&entry)).flatten();
    shared.inner.lock().unwrap().saving = Some(key.clone());
    let result = save_in_order(
        &secret,
        || secrets::get(settings::MAIL, &key),
        |value| secrets::set(settings::MAIL, &key, value).is_ok(),
        || edit(&|cfg| {
            let mut list = cfg.mail.accounts.clone();
            if removing {
                list.retain(|e| mail::entry_key(e) != key);
                *old.borrow_mut() = Some(entry.clone());
            } else if !list.iter().any(|e| mail::entry_key(e) == key) {
                let email = mail::email_of_entry(&entry);
                if let Some(prev) = list.iter_mut().find(|e| mail::email_of_entry(e).eq_ignore_ascii_case(&email)) {
                    *old.borrow_mut() = Some(std::mem::replace(prev, entry.clone()));
                } else {
                    list.push(entry.clone());
                }
            }
            Edit::Put("mail".into(), "accounts".into(), Value::List(list))
        }),
    );
    let mut st = shared.inner.lock().unwrap();
    st.saving = None;
    result?;
    if let Some(snapshot) = snapshot && let ParseBox::Ok(spec) = parse_box(&entry) {
        st.saved(&entry, &key);
        if let Some(t) = st.trackers.iter_mut().find(|t| t.key == key) {
            t.access = access;
            t.apply(unix_now(), &spec, Ok(snapshot));
        }
    }
    // File được đọc lại bất đồng bộ. Phát lại báo cáo cả sau khi đọc.
    let synced = st.config.accounts.iter().any(|e| mail::entry_key(e) == key);
    if synced && !removing { st.publish(&shared.emit); } else { st.last_emitted = None; }
    drop(st);
    if let Some(prev) = old.into_inner() {
        let old_key = mail::entry_key(&prev);
        let revoke_token = if removing { removed } else { revoke(&prev) };
        if !removing {
            secrets::set(settings::MAIL, &old_key, "").map_err(|_| t!("Không xoá được khoá cũ trong Windows.", "Could not remove old Windows credentials."))?;
        }
        drop(guard);
        if let Some(token) = revoke_token {
            web::revoke(&token)?;
        }
    }
    Ok(())
}

fn save_in_order(
    password: &str, previous: impl FnOnce() -> Option<String>, mut set: impl FnMut(&str) -> bool,
    edit: impl FnOnce() -> bool,
) -> Result<(), &'static str> {
    let config_error = t!("Không ghi được cấu hình hòm thư", "Cannot save mailbox settings");
    if password.is_empty() {
        if !edit() {
            return Err(config_error);
        }
        if !set("") {
            return Err(t!("Đã bỏ hòm thư nhưng không xoá được mật khẩu trong Windows", "Mailbox removed. Could not clear Windows password"));
        }
    } else {
        let old = previous();
        if !set(password) {
            return Err(t!("Không lưu được mật khẩu trong Windows", "Cannot save password in Windows"));
        }
        if !edit() {
            if !set(old.as_deref().unwrap_or_default()) {
                return Err(t!("Không ghi được cấu hình và không khôi phục được mật khẩu", "Cannot save settings or restore password"));
            }
            return Err(config_error);
        }
    }
    Ok(())
}

fn fetch_aside(shared: &Arc<Shared>) {
    if !shared.active.load(Ordering::Acquire)
        || shared.inner.lock().unwrap().due(unix_now()).is_none()
        || shared.busy.swap(true, Ordering::AcqRel)
    {
        return;
    }
    let s = shared.clone();
    worker::aside(move || {
        let _guard = BusyGuard(s.busy.clone());
        while s.active.load(Ordering::Acquire) {
            let (entry, key, version, config, mut access) = {
                let mut st = s.inner.lock().unwrap();
                let Some(t) = st.due(unix_now()) else { break };
                let (entry, key, version) = (t.entry.clone(), t.key.clone(), t.version);
                let t = st.trackers.iter_mut().find(|t| t.key == key).unwrap();
                let access = std::mem::take(&mut t.access);
                (entry, key, version, st.config.clone(), access)
            };
            let outcome = run_one(&entry, &config, &mut access);
            let mut st = s.inner.lock().unwrap();
            if let Some(t) = st.trackers.iter_mut().find(|t| t.key == key && t.version == version) {
                t.access = access;
            }
            st.finish(&key, version, outcome);
            st.publish(&s.emit);
        }
    });
}

enum BoxOutcome {
    Fetched(BoxSpec, Result<MailboxSnapshot, MailError>),
    Static(BoxReport, bool),
}

fn run_one(entry: &str, config: &MailConfig, access: &mut oauth::Access) -> BoxOutcome {
    let now = unix_now();
    match parse_box(entry) {
        ParseBox::Unsupported { email, reason } => BoxOutcome::Static(
            BoxReport {
                key: mail::entry_key(entry),
                email,
                provider: String::new(),
                webmail: None,
                unread: 0,
                total: 0,
                messages: Vec::new(),
                status: BoxStatus::Unsupported(reason.into()),
                read_at: now,
            },
            true,
        ),
        ParseBox::NeedsHost { email } => BoxOutcome::Static(
            BoxReport {
                key: mail::entry_key(entry),
                email,
                provider: String::new(),
                webmail: None,
                unread: 0,
                total: 0,
                messages: Vec::new(),
                status: BoxStatus::Error(t!("thiếu máy chủ IMAP", "Missing IMAP server").into()),
                read_at: now,
            },
            true,
        ),
        ParseBox::Invalid(reason) => BoxOutcome::Static(
            BoxReport {
                key: mail::entry_key(entry),
                email: entry.into(),
                provider: String::new(),
                webmail: None,
                unread: 0,
                total: 0,
                messages: Vec::new(),
                status: BoxStatus::Error(reason.into()),
                read_at: now,
            },
            true,
        ),
        ParseBox::Ok(spec) if matches!(spec.host.as_str(), mail::GOOGLE | mail::MICROSOFT) => {
            let result = web::fetch(config, &spec, &mail::entry_key(entry), access);
            BoxOutcome::Fetched(spec, result)
        }
        ParseBox::Ok(spec) => {
            let Some(password) = secrets::get(settings::MAIL, &mail::entry_key(entry)).filter(|p| !p.is_empty()) else {
                return BoxOutcome::Static(
                    BoxReport {
                        key: mail::entry_key(entry),
                        email: spec.email,
                        provider: spec.provider,
                        webmail: spec.webmail,
                        unread: 0,
                        total: 0,
                        messages: Vec::new(),
                        status: BoxStatus::MissingPassword,
                        read_at: now,
                    },
                    true,
                );
            };
            let res = fetch_tls(&spec, &password);
            BoxOutcome::Fetched(spec, res)
        }
    }
}

fn same_visible(a: Option<&MailReport>, b: Option<&MailReport>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) if a.boxes.len() == b.boxes.len() => a.boxes.iter().zip(&b.boxes).all(|(x, y)| {
            x.key == y.key
                && x.email == y.email
                && x.provider == y.provider
                && x.webmail == y.webmail
                && x.unread == y.unread
                && x.total == y.total
                && x.messages == y.messages
                && x.status == y.status
        }),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_spec() -> BoxSpec {
        BoxSpec {
            email: "test@gmail.com".into(),
            host: "imap.gmail.com".into(),
            provider: "Gmail".into(),
            webmail: Some("https://mail.google.com/".into()),
        }
    }

    #[test]
    fn auth_failure_halts_permanently_until_password_changes() {
        let spec = sample_spec();
        let mut t = BoxTracker::new(spec.email.clone());
        assert!(t.is_due(1_000));

        t.apply(1_000, &spec, Err(MailError::AuthFailed));
        assert!(t.halted);
        assert_eq!(t.report.as_ref().unwrap().status, BoxStatus::AuthFailed);
        // Dù qua nhiều giờ sau vẫn không thử lại để tránh khoá tài khoản.
        assert!(!t.is_due(1_000 + 86_400));

        // Đổi mật khẩu trong Cài đặt -> cho phép đọc lại ngay.
        t.reset_after_secret();
        assert!(!t.halted);
        assert!(t.is_due(1_000 + 86_400));
    }

    #[test]
    fn transient_error_backs_off_with_retry_and_preserves_stale_snapshot() {
        let spec = sample_spec();
        let mut t = BoxTracker::new(spec.email.clone());
        t.apply(1_000, &spec, Ok(MailboxSnapshot { unread: 3, total: 50, messages: vec![] }));
        assert!(!t.is_due(1_299));
        assert!(t.is_due(1_300));

        // Mất mạng: giữ số cũ ở trạng thái Stale và lùi lịch 60s -> 120s -> 240s -> 300s.
        let mut now = 1_300;
        for delay in [60, 120, 240, 300] {
            t.apply(now, &spec, Err(MailError::Io("mất mạng".into())));
            assert_eq!(t.report.as_ref().unwrap().status, BoxStatus::Stale);
            assert_eq!(t.report.as_ref().unwrap().unread, 3);
            assert!(!t.is_due(now + delay - 1));
            assert!(t.is_due(now + delay));
            now += delay;
        }
    }

    #[test]
    #[ignore = "nối thật tới imap.gmail.com:993 bằng tài khoản bịa để kiểm tra TLS và lỗi sai mật khẩu"]
    fn live_gmail_imap_rejects_fake_account() {
        let spec = BoxSpec {
            email: "pilune.khong.ton.tai.987654@gmail.com".into(),
            host: "imap.gmail.com".into(),
            provider: "Gmail".into(),
            webmail: Some("https://mail.google.com/".into()),
        };
        let err = fetch_tls(&spec, "wrong-invalid-password").unwrap_err();
        assert_eq!(err, MailError::AuthFailed, "phải nối TLS thành công tới Gmail và nhận đúng AuthFailed");
    }

    #[test]
    fn host_bound_keys_and_stale_results() {
        let spec = sample_spec();
        let key = mail::entry_key("TEST@gmail.com IMAP.GMAIL.COM");
        assert_eq!(key, mail::entry_key(&spec.email));
        assert_ne!(key, mail::entry_key("test@gmail.com other.example"));
        let mut st = Inner::default();
        st.sync_entries(&[spec.email.clone(), "b@gmail.com".into()]);
        let version = st.trackers[0].version;
        st.finish(&key, version, BoxOutcome::Fetched(spec.clone(), Err(MailError::AuthFailed)));
        st.reset(&mail::entry_key("b@gmail.com"));
        st.sync_entries(&["TEST@gmail.com IMAP.GMAIL.COM".into()]);
        assert!(st.trackers[0].halted);
        st.reset(&key);
        st.finish(&key, version, BoxOutcome::Fetched(spec, Err(MailError::AuthFailed)));
        assert!(st.trackers[0].is_due(1000));
    }

    #[test]
    fn readding_before_config_reload_rejects_the_old_mail_request() {
        let spec = sample_spec();
        let key = mail::entry_key(&spec.email);
        let mut st = Inner::default();
        // Cả hai lượt lưu đều hoàn tất trước khi luồng đọc cấu hình nhận ra hòm mới.
        st.saved(&spec.email, &key);
        st.sync_entries(&[spec.email.clone(), "b@gmail.com".into()]);
        let old = st.trackers[0].version;
        st.sync_entries(&["b@gmail.com".into()]);
        st.saved(&spec.email, &key);
        st.sync_entries(&[spec.email.clone(), "b@gmail.com".into()]);
        st.finish(&key, old, BoxOutcome::Fetched(spec, Err(MailError::AuthFailed)));
        assert!(!st.trackers[0].halted);
        assert!(st.trackers[0].report.is_none());
    }

    #[test]
    fn mail_writes_stop_on_failure_and_rollback() {
        use std::cell::RefCell;
        let calls = RefCell::new(vec![]);
        for (password, fail, expected) in [
            ("new", "key", vec!["key"]),
            ("new", "config", vec!["key", "config", "undo"]),
            ("", "config", vec!["config"]),
            ("", "key", vec!["config", "key"]),
        ] {
            let result = save_in_order(password, || Some("old".into()), |value| {
                calls.borrow_mut().push(if value == "old" { "undo" } else { "key" });
                fail != "key"
            }, || {
                calls.borrow_mut().push("config");
                fail != "config"
            });
            assert!(result.is_err());
            assert_eq!(calls.take(), expected);
        }
    }

    #[test]
    fn detached_mail_keeps_halt_and_publishes_removal() {
        let (tx, rx) = mpsc::channel();
        let mut ctx = Ctx {
            worker: worker::Worker::start(),
            emit: Arc::new(move |ev| { let _ = tx.send(ev); }),
            local: Default::default(),
            config: Config::default(),
        };
        ctx.config.mail.accounts = vec!["a@custom.example".into(), "b@custom.example".into()];
        let mut source = Mail::new(&ctx);
        {
            let mut st = source.shared.inner.lock().unwrap();
            for t in &mut st.trackers {
                let BoxOutcome::Static(rep, _) = run_one(&t.entry, &MailConfig::default(), &mut oauth::Access::default()) else { panic!() };
                t.report = Some(BoxReport { status: BoxStatus::AuthFailed, ..rep });
                t.halted = true;
            }
        }
        source.want(&ctx, true, false);
        source.want(&ctx, false, false);
        ctx.config.mail.accounts.remove(0);
        source.config(&ctx.config);
        source.want(&ctx, true, true);
        assert!(source.shared.inner.lock().unwrap().trackers[0].halted);
        assert!(matches!(rx.try_recv(), Ok(Event::Widget(Data::Mail(mail::Data::Report(Some(r))))) if r.boxes.len() == 1));
    }
}
