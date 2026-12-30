//! Đọc thông báo của Windows qua `UserNotificationListener` theo sự kiện và dự phòng bằng WAL.
//! Nội dung thông báo chỉ nằm trong RAM, không in và không ghi ra log.

mod toast;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use pilune_core::data::{
    Bitmap, Notice, PHONE_LINK_DEDUP_SECS, Pic, dedup_phone_link_notices, normalize_notice_text,
};
use pilune_core::msg::{Emit, Event};
use windows::ApplicationModel::AppInfo;
use windows::Foundation::Size;
use windows::Storage::Streams::{DataReader, RandomAccessStreamReference};
use windows::UI::Notifications::Management::{
    UserNotificationListener as Listener, UserNotificationListenerAccessStatus as Access,
};
use windows::UI::Notifications::NotificationKinds;
use windows::Win32::Foundation::{FILETIME, HANDLE, HWND, LPARAM, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICBitmapSource, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom,
    WICDecodeMetadataCacheOnLoad,
};
use windows::Win32::Storage::FileSystem::{
    GetFileAttributesExW, GetFileExInfoStandard, WIN32_FILE_ATTRIBUTE_DATA,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CLSCTX_LOCAL_SERVER, CoCreateInstance};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::{
    CreateEventW, INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, SetEvent,
};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
use windows::Win32::UI::Shell::{
    AO_NONE, ApplicationActivationManager, IApplicationActivationManager, SHCreateMemStream,
    ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, DispatchMessageW, EVENT_OBJECT_CREATE, EVENT_OBJECT_SHOW,
    EVENT_OBJECT_UNCLOAKED, EnumWindows, GW_OWNER, GWL_EXSTYLE, GetWindow, GetWindowLongW,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, MSG, MWMO_INPUTAVAILABLE,
    MsgWaitForMultipleObjectsEx, PM_REMOVE, PeekMessageW, QS_ALLINPUT, SW_RESTORE, SW_SHOWNORMAL,
    SetForegroundWindow, ShowWindow, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
    WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, HSTRING, Interface, Owned, PCWSTR, Result, w};

/// Số thông báo tối đa giữ trong danh sách `Event::Notices`.
const MAX_NOTICES: usize = 30;
/// Gộp các tín hiệu WinEvent bắn liền nhau của `ShellExperienceHost` trước khi đọc WinRT.
const COALESCE_WIN_EVENT: Duration = Duration::from_millis(60);
/// Giới hạn dung lượng logo đọc từ `AppDisplayInfo`.
const MAX_LOGO_BYTES: usize = 2 * 1024 * 1024;
/// Lấy icon lớn hơn chỗ vẽ một chút, thu nhỏ thì nét hơn là phóng to.
const SHELL_PX: u32 = 48;
const DEFAULT_SYSTEM_ICON: &str = "ms-resource://Windows.UI.ShellCommon/Files/Images/DefaultSystemNotification.png";
/// Số app tối đa giữ trong bộ đệm icon.
const MAX_ICON_CACHE: usize = 128;

use crate::banners::Banners;
use crate::catalog;
use crate::icons;
use crate::status::{read_reg_string, resource_string};
use crate::worker::Worker;

type WalStamp = (u32, u32, u64);

struct WakeEvent(Owned<HANDLE>);

// SAFETY: Kernel event `HANDLE` của Windows an toàn khi `SetEvent` và chờ từ nhiều luồng khác nhau.
unsafe impl Send for WakeEvent {}
// SAFETY: `SetEvent` trên event handle của Windows là thread-safe.
unsafe impl Sync for WakeEvent {}

impl WakeEvent {
    fn new() -> Option<Self> {
        // SAFETY: Tạo auto-reset event cục bộ không đặt tên, bọc bằng `Owned` để tự đóng khi thả.
        let h = unsafe { CreateEventW(None, false, false, PCWSTR::null()) }.ok()?;
        // SAFETY: `h` vừa được `CreateEventW` cấp phát thành công và thuộc quyền sở hữu duy nhất.
        Some(Self(unsafe { Owned::new(h) }))
    }

    fn signal(&self) {
        // SAFETY: `self.0` còn sống suốt vòng đời `Shared`.
        let _ = unsafe { SetEvent(*self.0) };
    }

    fn raw(&self) -> HANDLE {
        *self.0
    }
}

type Invocation = (Notice, usize, Vec<String>);

struct Shared {
    stop: AtomicBool,
    paused: AtomicBool,
    resume: AtomicBool,
    wal_dirty: AtomicBool,
    host_attached: AtomicBool,
    reattach_due: AtomicBool,
    last_wal: Mutex<Option<WalStamp>>,
    open_queue: Mutex<Vec<u32>>,
    invoke_queue: Mutex<Vec<Invocation>>,
    /// Thông báo cần bỏ mà không mở app, `None` là bỏ hết.
    close_queue: Mutex<Vec<Option<u32>>>,
    /// Tắt banner của Windows, kèm app để nguyên. `None` là không động tới.
    banners: Mutex<Option<Vec<String>>>,
    banners_changed: AtomicBool,
    wake: WakeEvent,
}

pub struct Notices {
    shared: Option<Arc<Shared>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Notices {
    pub fn start(worker: &Worker, banners: Option<Vec<String>>, emit: Emit) -> Self {
        let Some(wake) = WakeEvent::new() else {
            return Self {
                shared: None,
                thread: None,
            };
        };
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            resume: AtomicBool::new(false),
            wal_dirty: AtomicBool::new(false),
            host_attached: AtomicBool::new(false),
            reattach_due: AtomicBool::new(false),
            last_wal: Mutex::new(None),
            open_queue: Mutex::new(Vec::new()),
            invoke_queue: Mutex::new(Vec::new()),
            close_queue: Mutex::new(Vec::new()),
            banners: Mutex::new(banners),
            banners_changed: AtomicBool::new(true),
            wake,
        });
        let s = shared.clone();
        let worker = worker.clone();
        let handle = thread::Builder::new()
            .name("notifications".into())
            .spawn(move || run(worker, s, emit))
            .ok();
        Self {
            shared: Some(shared),
            thread: handle,
        }
    }

    pub fn pause(&self, on: bool) {
        if let Some(s) = &self.shared {
            if on {
                s.paused.store(true, Ordering::Release);
            } else {
                s.resume.store(true, Ordering::Release);
                s.paused.store(false, Ordering::Release);
                s.wal_dirty.store(true, Ordering::Release);
                s.wake.signal();
            }
        }
    }

    /// Đổi việc tắt banner của Windows. Danh sách là app không báo trên pill nên vẫn cần banner.
    pub fn banners(&self, skip: Option<Vec<String>>) {
        if let Some(s) = &self.shared {
            *s.banners.lock().unwrap() = skip;
            s.banners_changed.store(true, Ordering::Release);
            s.wake.signal();
        }
    }

    pub fn invoke(&self, n: Notice, index: usize, values: Vec<String>) {
        if let Some(shared) = &self.shared {
            shared.invoke_queue.lock().unwrap().push((n,index,values));
            shared.wake.signal();
        }
    }

    pub fn open(&self, id: u32) {
        if let Some(shared) = &self.shared {
            shared.open_queue.lock().unwrap().push(id);
            shared.wake.signal();
        }
    }

    pub fn close(&self, id: Option<u32>) {
        if let Some(shared) = &self.shared {
            shared.close_queue.lock().unwrap().push(id);
            shared.wake.signal();
        }
    }
}

impl Drop for Notices {
    fn drop(&mut self) {
        if let Some(shared) = &self.shared {
            shared.stop.store(true, Ordering::Release);
            shared.wake.signal();
        }
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

struct RoGuard;

impl RoGuard {
    fn init() -> Option<Self> {
        // SAFETY: Luồng nền mới chưa khởi tạo WinRT; `RoGuard` sẽ gọi `RoUninitialize` khi thoát.
        unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.ok()?;
        Some(Self)
    }
}

impl Drop for RoGuard {
    fn drop(&mut self) {
        // SAFETY: Gọi trên đúng luồng đã `RoInitialize`, sau khi mọi đối tượng WinRT/COM đã thả.
        unsafe { RoUninitialize() };
    }
}

thread_local! {
    static CHANGED: Cell<bool> = const { Cell::new(false) };
}

extern "system" fn on_win_event(_: HWINEVENTHOOK, _: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {
    CHANGED.set(true);
}

struct Host {
    process: Owned<HANDLE>,
    _hooks: Vec<Owned<HWINEVENTHOOK>>,
}

#[derive(Default)]
struct NoticeState {
    retry: usize,
    retry_at: Option<Instant>,
    tracker: NoticeTracker,
    app_ids: HashMap<u32, String>,
    icons: HashMap<String, Option<Pic>>,
    protocols: HashMap<String, bool>,
    /// Chỉ có khi đọc được thông báo: pill không báo thì không được tắt banner của Windows.
    banners: Option<Banners>,
    /// Mọi tin của lần đọc cuối, kể cả bản trùng đã bị ẩn.
    raw: Vec<Notice>,
}

#[test]
fn perf_timeout() {
    let early = (1..=60_000).filter(|&us| wait_ms(Duration::from_micros(us)) * 1000 < us as u32).count();
    assert_eq!(early, 0);
    assert_eq!(wait_ms(Duration::ZERO), 0);
    assert_eq!(wait_ms(Duration::from_millis(60)), 60);
}

fn wait_ms(left: Duration) -> u32 {
    // Làm tròn lên để phần lẻ cuối không biến thành vòng chờ bận.
    left.as_nanos().div_ceil(1_000_000).min(u128::from(INFINITE - 1)) as u32
}

fn run(worker: Worker, shared: Arc<Shared>, emit: Emit) {
    // Khai báo `_ro` trước để thả hết đối tượng WinRT/COM trước khi gọi `RoUninitialize`.
    let Some(_ro) = RoGuard::init() else {
        return;
    };

    let Ok(listener) = Listener::Current() else {
        return;
    };
    let Ok(access) = listener.RequestAccessAsync().and_then(|op| op.join()) else {
        return;
    };
    if access != Access::Allowed {
        return;
    }

    // SAFETY: `RoInitialize(RO_INIT_MULTITHREADED)` đã khởi tạo COM cho luồng này; WIC hỗ trợ MTA.
    let wic: Option<IWICImagingFactory> =
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }.ok();
    let logo_px = max_logo_px();
    let wal_file = wal_path();

    let mut state = NoticeState::default();
    refresh(
        &listener,
        &mut state,
        &shared,
        wal_file.as_deref(),
        wic.as_ref(),
        logo_px,
        &emit,
    );

    let mut host = attach_host().ok().flatten();
    shared
        .host_attached
        .store(host.is_some(), Ordering::Relaxed);

    // Dự phòng bằng mốc sửa của `wpndatabase.db-wal` theo nhịp 2 giây chung của `Worker`.
    let s_poll = shared.clone();
    let poll_wal = wal_file.clone();
    let mut detached_ticks = 0u32;
    let _poll = worker.on_bar(1, move || {
        if s_poll.stop.load(Ordering::Acquire) {
            return;
        }
        let mut wake = false;
        if let Some(path) = &poll_wal
            && let Some(stamp) = read_wal_stamp(path)
        {
            let changed = *s_poll.last_wal.lock().unwrap() != Some(stamp);
            if changed {
                s_poll.wal_dirty.store(true, Ordering::Release);
                wake = true;
            }
        }
        if !s_poll.host_attached.load(Ordering::Relaxed) {
            detached_ticks = detached_ticks.wrapping_add(1);
            if detached_ticks.is_multiple_of(5) {
                s_poll.reattach_due.store(true, Ordering::Release);
                wake = true;
            }
        } else {
            detached_ticks = 0;
        }
        if wake {
            s_poll.wake.signal();
        }
    });

    let mut pending_read_at: Option<Instant> = None;

    while !shared.stop.load(Ordering::Acquire) {
        let mut handles = [shared.wake.raw(), HANDLE::default()];
        let count = if let Some(h) = &host {
            handles[1] = *h.process;
            2
        } else {
            1
        };
        if let Some(t) = state.retry_at {
            pending_read_at = Some(pending_read_at.map_or(t, |old| old.min(t)));
        }
        let timeout = match pending_read_at {
            Some(deadline) => wait_ms(deadline.saturating_duration_since(Instant::now())),
            None => INFINITE,
        };

        // SAFETY: Mọi handle trong `handles[..count]` còn sống suốt lời gọi `MsgWaitForMultipleObjectsEx`.
        let status = unsafe {
            MsgWaitForMultipleObjectsEx(
                Some(&handles[..count]),
                timeout,
                QS_ALLINPUT,
                MWMO_INPUTAVAILABLE,
            )
        };

        if status == WAIT_OBJECT_0 {
            if shared.stop.load(Ordering::Acquire) {
                break;
            }
            let invokes = std::mem::take(&mut *shared.invoke_queue.lock().unwrap());
            for (n,index,values) in invokes {
                let button = n.toast.buttons.get(index);
                if let Some(b) = button && state.raw.iter().any(|item| item == &n)
                    && listener.GetNotification(n.id).is_ok() {
                    let data = n.toast.inputs.iter().zip(values).map(|(i,v)| (i.id.clone(),v)).collect();
                    dispatch(n.id,n.app_id.clone(),b.target.clone(),data,Some(emit.clone()));
                } else {
                    emit(Event::NoticeResult(n.id,false));
                }
            }
            let opens = std::mem::take(&mut *shared.open_queue.lock().unwrap());
            for id in opens {
                open_notice(
                    &listener,
                    &mut state,
                    &shared,
                    wal_file.as_deref(),
                    id,
                    &emit,
                );
            }
            let closes = std::mem::take(&mut *shared.close_queue.lock().unwrap());
            if !closes.is_empty() {
                for id in closes {
                    let _ = match id {
                        Some(id) => twins(&state.raw, id).into_iter().try_for_each(|id| listener.RemoveNotification(id)),
                        None => listener.ClearNotifications(),
                    };
                }
                // Đọc lại ngay: danh sách chỉ giữ 30 tin mới nhất, bớt một thì tin cũ hơn được hiện.
                shared.wal_dirty.store(true, Ordering::Release);
            }
            if shared.reattach_due.swap(false, Ordering::AcqRel) && host.is_none() {
                host = attach_host().ok().flatten();
                shared
                    .host_attached
                    .store(host.is_some(), Ordering::Relaxed);
            }
            if shared.wal_dirty.swap(false, Ordering::AcqRel) || shared.banners_changed.load(Ordering::Acquire) {
                pending_read_at = None;
                refresh(
                    &listener,
                    &mut state,
                    &shared,
                    wal_file.as_deref(),
                    wic.as_ref(),
                    logo_px,
                    &emit,
                );
            }
        } else if count == 2 && status.0 == WAIT_OBJECT_0.0 + 1 {
            // `ShellExperienceHost.exe` vừa thoát hoặc khởi động lại: gỡ hook cũ trước khi gắn lại.
            let _ = host.take();
            host = attach_host().ok().flatten();
            shared
                .host_attached
                .store(host.is_some(), Ordering::Relaxed);
        } else if status.0 == WAIT_OBJECT_0.0 + count as u32 {
            let mut msg = MSG::default();
            // SAFETY: Chỉ bơm hàng đợi thông điệp của chính luồng này cho callback `SetWinEventHook`.
            unsafe {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&msg);
                }
            }
            if CHANGED.replace(false) && !shared.paused.load(Ordering::Acquire) {
                pending_read_at.get_or_insert_with(|| Instant::now() + COALESCE_WIN_EVENT);
            }
        } else if status != WAIT_TIMEOUT {
            break;
        }

        if pending_read_at.is_some_and(|d| Instant::now() >= d) {
            pending_read_at = None;
            refresh(
                &listener,
                &mut state,
                &shared,
                wal_file.as_deref(),
                wic.as_ref(),
                logo_px,
                &emit,
            );
        }
    }
}

fn refresh(
    listener: &Listener,
    state: &mut NoticeState,
    shared: &Shared,
    wal_file: Option<&Path>,
    wic: Option<&IWICImagingFactory>,
    logo_px: u32,
    emit: &Emit,
) {
    state.retry_at = None;
    if shared.banners_changed.swap(false, Ordering::AcqRel) {
        // Trả lại hết trước khi tắt theo danh sách mới.
        state.banners = None;
        state.banners = shared.banners.lock().unwrap().as_deref().and_then(Banners::start);
    }
    if shared.paused.load(Ordering::Acquire) { return; }
    if shared.resume.swap(false, Ordering::AcqRel) {
        // Xem các tin trong lúc nghỉ là lịch sử, không bật lại hàng loạt trên pill.
        state.tracker = NoticeTracker::default();
        state.retry = 0;
    }
    // Không bỏ qua thay đổi WAL xảy ra trong khi truy vấn hoặc tải icon.
    if let Some(stamp) = wal_file.and_then(read_wal_stamp) {
        *shared.last_wal.lock().unwrap() = Some(stamp);
    }
    let allowed = |state: &mut NoticeState| {
        if listener.GetAccessStatus().ok() == Some(Access::Allowed) {
            return true;
        }
        *state = NoticeState::default();
        // Được cấp quyền lại thì tắt banner lại.
        shared.banners_changed.store(true, Ordering::Release);
        emit(Event::Notices(Vec::new()));
        false
    };
    if !allowed(state) {
        return;
    }
    let Ok(list) = listener.GetNotificationsAsync(NotificationKinds::Toast).and_then(|op| op.join()) else {
        allowed(state);
        return;
    };
    let Ok(count) = list.Size() else { return };
    let ids = (0..count).map(|i| list.GetAt(i)?.Id()).collect::<Result<Vec<_>>>();
    let Ok(ids) = ids else { return };
    if !allowed(state) {
        return;
    }
    let mut db = wal_file.filter(|_| state.banners.is_some() || !ids.is_empty()).and_then(|wal| {
        let path = wal.with_file_name("wpndatabase.db");
        let db = rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
        db.busy_timeout(Duration::from_millis(50)).ok()?;
        Some(db)
    });
    if let (Some(banners), Some(db)) = (&mut state.banners, &db) {
        let _ = banners.handlers(db);
    }
    let entries = if ids.is_empty() {
        Vec::new()
    } else {
        let rows = db.as_mut().and_then(|db| read_snapshot(db, &ids, &state.tracker).ok());
        let Some(rows) = rows.filter(|rows| rows.len() == ids.len()) else {
            if let Some(ms) = [100, 300, 900].get(state.retry) {
                state.retry_at = Some(Instant::now() + Duration::from_millis(*ms));
                state.retry += 1;
            }
            return;
        };
        rows
    };
    if !allowed(state) {
        return;
    }
    state.retry = 0;

    let mut expiry = db.as_ref().and_then(|db| db.prepare("SELECT ExpiryTime FROM Notification WHERE Id=?1").ok());
    let mut raw = Vec::with_capacity(entries.len().min(MAX_NOTICES));
    let mut live_ids = HashMap::with_capacity(entries.len().min(MAX_NOTICES));

    for (rank, mut notice) in entries.into_iter().enumerate() {
        let id = notice.id;
        // Chỉ đọc chữ và icon cho 30 mục mới nhất hoặc thông báo chưa từng thấy để tránh tốn CPU.
        if state.tracker.should_load(rank, id) {
            if notice.toast.persistent()
                && let Some(stmt) = &mut expiry
                && let Ok(ticks) = stmt.query_row([id], |r| r.get::<_,i64>(0))
                && ticks > 116_444_736_000_000_000 {
                let expires = std::time::UNIX_EPOCH + Duration::from_millis((ticks as u64 - 116_444_736_000_000_000) / 10_000);
                let Ok(left) = expires.duration_since(std::time::SystemTime::now()) else { continue };
                if let Some(at) = Instant::now().checked_add(left) {
                    state.retry_at = Some(state.retry_at.map_or(at, |old| old.min(at)));
                }
            }
            if !notice.toast.buttons.is_empty() {
                Arc::make_mut(&mut notice.toast).buttons.retain(|button| {
                    let pilune_core::data::Activation::Protocol(url) = &button.target else { return true };
                    let Some((scheme,_)) = url.split_once(':') else { return false };
                    if state.protocols.len() >= MAX_ICON_CACHE { state.protocols.clear(); }
                    *state.protocols.entry(scheme.to_ascii_lowercase()).or_insert_with(|| toast::supported(url))
                });
            }
            if !reuse_sender(&mut notice, &state.raw) {
                fill_sender(&mut notice, &mut state.icons, wic, logo_px);
            }
            if !notice.app_id.is_empty() {
                live_ids.insert(notice.id, notice.app_id.clone());
            }
            raw.push(notice);
        }
    }

    if let Some(banners) = &mut state.banners {
        for n in &raw {
            if n.toast.scenario == "incomingCall" && !n.toast.buttons.iter().any(|b| !matches!(b.target, pilune_core::data::Activation::Dismiss)) {
                banners.keep_calls(&n.app_id);
            }
        }
        banners.hide(raw.iter().map(|n| (n.app_id.as_str(), n.app.as_str())));
    }
    state.app_ids = live_ids;
    state.raw.clone_from(&raw);
    let (toasts, updated_list) = state.tracker.update_with_quiet(raw, crate::control::power::quiet);
    state.tracker.mark_seen(ids);
    for notice in toasts {
        emit(Event::Notice(notice));
    }
    if let Some(notices) = updated_list {
        emit(Event::Notices(notices));
    }
}

fn read_snapshot(db: &mut rusqlite::Connection, ids: &[u32], tracker: &NoticeTracker) -> rusqlite::Result<Vec<Notice>> {
    let tx = db.transaction()?;
    // SQLite kiểm tra tên cột khi chuẩn bị câu lệnh. Không lấy BLOB quá lớn sang Rust.
    let mut query = tx.prepare(
        "SELECT n.ArrivalTime, h.PrimaryId, n.PayloadType
         FROM Notification n JOIN NotificationHandler h ON n.HandlerId = h.RecordId WHERE n.Id = ?1"
    )?;
    let mut rows = Vec::new();
    for &id in ids {
        let mut result = query.query([id])?;
        if let Some(row) = result.next()? {
            let ticks: i64 = row.get(0)?;
            let app_id: String = row.get(1)?;
            rows.push(Notice {
                toast: Default::default(),
                id, at: ticks.div_euclid(10_000_000) - 11_644_473_600,
                app: app_id.clone(), app_id, icon: None, title: String::new(), body: String::new(),
            });
        }
    }
    rows.sort_by_key(|n| std::cmp::Reverse((n.at, n.id)));
    let mut payload = tx.prepare(
        "SELECT CASE WHEN length(CAST(Payload AS BLOB)) <= 262144 THEN CAST(Payload AS BLOB) END
         FROM Notification WHERE Id = ?1"
    )?;
    let mut callbacks = HashMap::new();
    for (rank, n) in rows.iter_mut().enumerate() {
        if tracker.should_load(rank, n.id) {
            let (lines, toast) = payload.query_row([n.id], |row| {
                Ok(row.get_ref(0)?.as_blob().map(|bytes| parse_payload(bytes, || *callbacks.entry(n.app_id.as_str()).or_insert_with(|| toast::activator(&n.app_id)))).unwrap_or_default())
            })?;
            n.toast = Arc::new(toast);
            (n.title, n.body) = split_toast_texts(lines);
        }
    }
    Ok(rows)
}

#[cfg(test)]
fn toast_lines(bytes: &[u8], _: &str) -> (Vec<String>, pilune_core::data::Toast) {
    parse_payload(bytes, || None)
}

fn parse_payload(bytes: &[u8], resolve: impl FnOnce() -> Option<u128>) -> (Vec<String>, pilune_core::data::Toast) {
    if bytes.len() > 262144 { return Default::default(); }
    let decoded;
    let xml = if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
        if !bytes.len().is_multiple_of(2) { return Default::default(); }
        let units = bytes[2..].as_chunks::<2>().0.iter().map(|&b| {
            if bytes[0] == 0xff { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) }
        }).collect::<Vec<_>>();
        let Ok(text) = String::from_utf16(&units) else { return Default::default() };
        decoded = text;
        decoded.as_str()
    } else {
        let Ok(text) = std::str::from_utf8(bytes) else { return Default::default() };
        text.trim_start_matches('\u{feff}')
    };
    let Ok(doc) = roxmltree::Document::parse(xml.trim_end_matches('\0')) else { return Default::default() };
    let lines = doc.descendants().find(|n| n.has_tag_name("binding")).into_iter()
        .flat_map(|binding| binding.descendants())
        .filter(|node| node.has_tag_name("text"))
        .map(|node| node.children().filter(|n| n.is_text()).filter_map(|n| n.text()).collect())
        .collect();
    (lines, toast::parse(doc.root_element(), resolve))
}

fn reuse_sender(n: &mut Notice, previous: &[Notice]) -> bool {
    let Some(old) = previous.iter().take(MAX_NOTICES).find(|old| old.app_id == n.app_id) else {
        return false;
    };
    n.app.clone_from(&old.app);
    n.icon.clone_from(&old.icon);
    true
}

fn fill_sender(n: &mut Notice, icons: &mut HashMap<String, Option<Pic>>, wic: Option<&IWICImagingFactory>, px: u32) {
    let info = AppInfo::GetFromAppUserModelId(&HSTRING::from(&n.app_id)).ok();
    if let Some(name) = info.as_ref().and_then(|a| a.DisplayInfo().ok())
        .and_then(|d| d.DisplayName().ok()).filter(|s| !s.is_empty()) {
        n.app = name.to_string_lossy();
    }
    if icons.len() >= MAX_ICON_CACHE { icons.clear(); }
    n.icon = icons.entry(n.app_id.clone()).or_insert_with(|| {
        sender_icon(&n.app_id, &n.app, info.as_ref(), wic, px)
    }).clone();
}

/// Icon thật của nơi gửi. Hỏi Shell trước như hàng app trên thanh: `GetLogo` không trả gì cho app thường (Discord,
/// NVIDIA), và trả ảnh có lề rộng cho app đóng gói nên logo chỉ còn một chấm.
fn sender_icon(app_id: &str, name: &str, info: Option<&AppInfo>, wic: Option<&IWICImagingFactory>, px: u32) -> Option<Pic> {
    icons::icon_of(app_id, px.max(SHELL_PX))
        .or_else(|| registered_icon(app_id, wic?, px))
        // Edge gửi thông báo bằng mã khác mã trong Start, nên tìm app đã cài có cùng tên.
        .or_else(|| icons::icon_of(&catalog::id_by_name(name)?, px.max(SHELL_PX)))
        .or_else(|| load_app_icon(info?, wic, px))
}

/// Icon mà nơi gửi khai với Windows, như Wi-Fi hay Windows Security: chúng không phải app nên Shell không biết.
fn registered_icon(app_id: &str, wic: &IWICImagingFactory, px: u32) -> Option<Pic> {
    let key = format!(r"Software\Classes\AppUserModelId\{app_id}");
    let uri = [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE]
        .into_iter()
        .find_map(|root| read_reg_string(root, &key, "IconUri").filter(|v| !v.trim().is_empty()))
        // Phần của Windows mà không khai icon thì chính Windows cũng hiện hình chuông này.
        .or_else(|| app_id.starts_with("Windows.").then(|| DEFAULT_SYSTEM_ICON.into()))?;
    let path = match uri.trim() {
        u if u.starts_with("ms-resource:") => resource_string(&format!("@{{Windows?{u}}}"))?,
        u if u.starts_with("@{") => resource_string(u)?,
        u => u.strip_prefix("file:///").unwrap_or(u).to_string(),
    };
    // Chỉ nhận file trên ổ đĩa của máy, không hỏi mạng.
    if !icons::looks_like_path(&path) || path.starts_with(r"\\") {
        return None;
    }
    if fs::metadata(&path).ok()?.len() > MAX_LOGO_BYTES as u64 {
        return None;
    }
    decode_logo_wic(wic, &fs::read(&path).ok()?, px.max(SHELL_PX))
}

fn load_app_icon(app_info: &AppInfo, wic: Option<&IWICImagingFactory>, px: u32) -> Option<Pic> {
    let wic = wic?;
    let display = app_info.DisplayInfo().ok()?;
    let logo = display
        .GetLogo(Size {
            Width: px as f32,
            Height: px as f32,
        })
        .ok()?;
    let bytes = read_logo_bytes(&logo)?;
    decode_logo_wic(wic, &bytes, px)
}

fn read_logo_bytes(logo: &RandomAccessStreamReference) -> Option<Vec<u8>> {
    let stream = logo.OpenReadAsync().ok()?.join().ok()?;
    let input = stream.GetInputStreamAt(0).ok()?;
    let reader = DataReader::CreateDataReader(&input).ok()?;
    let mut out = Vec::new();
    const CHUNK: u32 = 32 * 1024;
    loop {
        let loaded = reader.LoadAsync(CHUNK).ok()?.join().ok()?;
        if loaded == 0 {
            break;
        }
        let n = loaded as usize;
        if out.len().saturating_add(n) > MAX_LOGO_BYTES {
            let _ = reader.Close();
            let _ = stream.Close();
            return None;
        }
        let start = out.len();
        out.resize(start + n, 0);
        if reader.ReadBytes(&mut out[start..]).is_err() {
            let _ = reader.Close();
            let _ = stream.Close();
            return None;
        }
    }
    let _ = reader.Close();
    let _ = stream.Close();
    (!out.is_empty()).then_some(out)
}

fn decode_logo_wic(wic: &IWICImagingFactory, bytes: &[u8], slot: u32) -> Option<Pic> {
    if bytes.is_empty() || slot == 0 {
        return None;
    }
    // SAFETY: `wic` là đối tượng COM hợp lệ trên luồng hiện tại; `bytes` sống suốt khi sao chép vào stream.
    unsafe {
        let stream = SHCreateMemStream(Some(bytes))?;
        let decoder = wic
            .CreateDecoderFromStream(&stream, ptr::null(), WICDecodeMetadataCacheOnLoad)
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let converter = wic.CreateFormatConverter().ok()?;
        converter
            .Initialize(
                &frame,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .ok()?;

        let mut w = 0u32;
        let mut h = 0u32;
        converter.GetSize(&mut w, &mut h).ok()?;
        if w == 0 || h == 0 || w > 2048 || h > 2048 {
            return None;
        }

        let (dst_w, dst_h, source): (u32, u32, IWICBitmapSource) = if w > slot || h > slot {
            let (dw, dh) = if w >= h {
                (
                    slot,
                    ((h as f32 * slot as f32 / w as f32).round() as u32).clamp(1, slot),
                )
            } else {
                (
                    ((w as f32 * slot as f32 / h as f32).round() as u32).clamp(1, slot),
                    slot,
                )
            };
            let scaler = wic.CreateBitmapScaler().ok()?;
            scaler
                .Initialize(&converter, dw, dh, WICBitmapInterpolationModeFant)
                .ok()?;
            (dw, dh, scaler.cast().ok()?)
        } else {
            (w, h, converter.cast().ok()?)
        };

        let stride = dst_w.checked_mul(4)?;
        let len = (stride as usize).checked_mul(dst_h as usize)?;
        let mut px = vec![0u8; len];
        source.CopyPixels(ptr::null(), stride, &mut px).ok()?;
        Some(Pic(Arc::new(Bitmap {
            w: dst_w,
            h: dst_h,
            px,
        })))
    }
}

/// Tin này và các bản trùng của nó từ điện thoại: bỏ một mình nó thì bản trùng sẽ hiện ra thay chỗ.
fn twins(raw: &[Notice], id: u32) -> Vec<u32> {
    let Some(own) = raw.iter().find(|n| n.id == id) else { return vec![id] };
    raw.iter().filter(|n| n.id == id || n.phone_link_duplicate(own)).map(|n| n.id).collect()
}

// Không chặn vòng lặp đọc tin. Hết hạn không thử lại vì app có thể đã nhận yêu cầu.
fn dispatch(id: u32, app: String, target: pilune_core::data::Activation, data: Vec<(String,String)>, reply: Option<Emit>) {
    use std::sync::atomic::AtomicUsize;
    // Một máy chủ COM treo không được tạo thêm luồng vô hạn sau mỗi lần thử.
    static RUNNING: AtomicUsize = AtomicUsize::new(0);
    if RUNNING.try_update(Ordering::AcqRel, Ordering::Acquire, |n| (n < 4).then_some(n+1)).is_err() {
        if let Some(emit) = reply { emit(Event::NoticeResult(id,false)); }
        else { activate_app(&app); }
        return;
    }
    let (tx,rx) = std::sync::mpsc::channel();
    let body = reply.is_none();
    let started = thread::Builder::new().name("toast-com".into()).spawn(move || {
        let ro = RoGuard::init();
        let ok = ro.is_some() && toast::invoke(&app,&target,&data);
        if !ok && body && ro.is_some() { activate_app(&app); }
        RUNNING.fetch_sub(1, Ordering::Release);
        let _ = tx.send(ok);
    });
    if started.is_err() { RUNNING.fetch_sub(1, Ordering::Release); }
    if let Some(emit) = reply {
        let fallback = emit.clone();
        if thread::Builder::new().name("toast-result".into()).spawn(move || {
            let ok = rx.recv_timeout(Duration::from_secs(5)).unwrap_or(false);
            emit(Event::NoticeResult(id,ok));
        }).is_err() { fallback(Event::NoticeResult(id,false)); }
    }
}

fn open_notice(
    listener: &Listener,
    state: &mut NoticeState,
    shared: &Shared,
    wal_file: Option<&Path>,
    id: u32,
    emit: &Emit,
) {
    let aumid = state.app_ids.remove(&id);
    if let Some(aumid) = aumid.as_deref()
        && !aumid.is_empty()
    {
        if let Some(target) = state.raw.iter().find(|n| n.id == id).and_then(|n| n.toast.launch.clone())
            && listener.GetNotification(id).is_ok() {
            dispatch(id,aumid.into(),target,Vec::new(),None);
        } else {
            activate_app(aumid);
        }
    }

    let _ = listener.RemoveNotification(id);

    if let Some(path) = wal_file
        && let Some(stamp) = read_wal_stamp(path)
    {
        *shared.last_wal.lock().unwrap() = Some(stamp);
    }

    if let Some(notices) = state.tracker.remove(id) {
        emit(Event::Notices(notices));
    }
}

fn activate_app(aumid: &str) {
    // SAFETY: Cho phép app sắp được kích hoạt nhận quyền lên cửa sổ trước.
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
    let wide = HSTRING::from(aumid);
    // SAFETY: COM đã khởi tạo trên luồng; `ApplicationActivationManager` là máy chủ cục bộ của Shell.
    let activated = unsafe {
        CoCreateInstance::<_, IApplicationActivationManager>(
            &ApplicationActivationManager,
            None,
            CLSCTX_LOCAL_SERVER,
        )
        .and_then(|mgr| mgr.ActivateApplication(&wide, PCWSTR::null(), AO_NONE))
    };
    match activated {
        Ok(pid) if pid != 0 => bring_pid_to_foreground(pid),
        Ok(_) => {}
        Err(_) => {
            // Dự phòng qua `shell:AppsFolder\<AUMID>` khi COM kích hoạt trả lỗi.
            if !aumid.chars().any(|c| c.is_control() || c == '"') {
                let target = HSTRING::from(format!("shell:AppsFolder\\{aumid}"));
                // SAFETY: Chuỗi UTF-16 `target` còn sống suốt lời gọi `ShellExecuteW`.
                unsafe {
                    ShellExecuteW(
                        None,
                        w!("open"),
                        &target,
                        PCWSTR::null(),
                        PCWSTR::null(),
                        SW_SHOWNORMAL,
                    );
                }
            }
        }
    }
}

fn bring_pid_to_foreground(pid: u32) {
    // SAFETY: Cho phép đúng tiến trình `pid` đưa cửa sổ lên trước.
    unsafe {
        let _ = AllowSetForegroundWindow(pid);
    }
    struct Target {
        pid: u32,
        hwnd: HWND,
    }
    unsafe extern "system" fn find_window(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` trỏ tới `Target` nằm trên stack trong suốt lời gọi đồng bộ `EnumWindows`.
        let target = unsafe { &mut *(lparam.0 as *mut Target) };
        // SAFETY: `hwnd` do `EnumWindows` cung cấp.
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            return BOOL(1);
        }
        let mut wpid = 0u32;
        // SAFETY: `wpid` là vùng ghi `u32` hợp lệ.
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut wpid));
        }
        if wpid != target.pid {
            return BOOL(1);
        }
        // SAFETY: Truy vấn chủ sở hữu và kiểu mở rộng của cửa sổ hợp lệ từ `EnumWindows`.
        let has_owner = unsafe { GetWindow(hwnd, GW_OWNER) }.is_ok_and(|o| !o.0.is_null());
        // SAFETY: Truy vấn kiểu mở rộng của cửa sổ hợp lệ từ `EnumWindows`.
        let ex = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
        if has_owner || (ex & WS_EX_TOOLWINDOW.0) != 0 {
            return BOOL(1);
        }
        target.hwnd = hwnd;
        BOOL(0)
    }

    let mut target = Target {
        pid,
        hwnd: HWND::default(),
    };
    // SAFETY: `find_window` khớp chữ ký `WNDENUMPROC` và `target` sống suốt lời gọi.
    let _ = unsafe { EnumWindows(Some(find_window), LPARAM((&raw mut target) as isize)) };
    if !target.hwnd.0.is_null() {
        // SAFETY: `target.hwnd` vừa tìm thấy từ `EnumWindows`.
        unsafe {
            if IsIconic(target.hwnd).as_bool() {
                let _ = ShowWindow(target.hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(target.hwnd);
        }
    }
}

fn max_logo_px() -> u32 {
    let scale = crate::screens::screens()
        .ok()
        .into_iter()
        .flatten()
        .map(|s| s.info.scale)
        .fold(1.0_f32, f32::max);
    (25.0 * scale).round().max(25.0) as u32
}

fn filetime_u64(t: FILETIME) -> u64 {
    (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)
}

fn wal_path() -> Option<PathBuf> {
    Some(
        PathBuf::from(env::var_os("LOCALAPPDATA")?)
            .join(r"Microsoft\Windows\Notifications\wpndatabase.db-wal"),
    )
}

fn read_wal_stamp(path: &Path) -> Option<WalStamp> {
    let mut info = WIN32_FILE_ATTRIBUTE_DATA::default();
    let wide = HSTRING::from(path.as_os_str());
    // SAFETY: `info` đúng kích thước cho `GetFileExInfoStandard`, đường dẫn `wide` còn sống suốt lời gọi.
    unsafe {
        GetFileAttributesExW(&wide, GetFileExInfoStandard, (&raw mut info).cast()).ok()?;
    }
    Some((
        info.nFileSizeHigh,
        info.nFileSizeLow,
        filetime_u64(info.ftLastWriteTime),
    ))
}

fn session_of(pid: u32) -> Result<u32> {
    let mut id = 0;
    // SAFETY: `id` là vùng ghi `u32` hợp lệ.
    unsafe { ProcessIdToSessionId(pid, &mut id)? }
    Ok(id)
}

fn host_matches(name: &str, session: impl FnOnce() -> Option<u32>, ours: u32) -> bool {
    name.eq_ignore_ascii_case("ShellExperienceHost.exe") && session() == Some(ours)
}

fn host_pid() -> Result<Option<u32>> {
    let ours = session_of(std::process::id())?;
    Ok(crate::process_names::list()?.into_iter()
        .find(|p| p.pid != 0 && host_matches(&p.name, || session_of(p.pid).ok(), ours))
        .map(|p| p.pid))
}

fn attach_host() -> Result<Option<Host>> {
    let Some(pid) = host_pid()? else { return Ok(None) };
    // SAFETY: Chỉ chờ tiến trình cùng phiên. Owned đóng handle và gỡ các hook trên luồng này.
    unsafe {
        let process = Owned::new(OpenProcess(PROCESS_SYNCHRONIZE, false, pid)?);
        let mut hooks = Vec::with_capacity(3);
        for event in [EVENT_OBJECT_SHOW, EVENT_OBJECT_UNCLOAKED, EVENT_OBJECT_CREATE] {
            let hook = SetWinEventHook(
                event, event, None, Some(on_win_event), pid, 0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            );
            if hook.is_invalid() {
                return Ok(None);
            }
            hooks.push(Owned::new(hook));
        }
        Ok(Some(Host { process, _hooks: hooks }))
    }
}

fn split_toast_texts(lines: Vec<String>) -> (String, String) {
    let mut iter = lines
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let title = iter.next().unwrap_or_default();
    let body = iter.collect::<Vec<_>>().join("\n");
    (title, body)
}

struct RecentToast {
    phone_link: bool,
    title: String,
    body: String,
    at: i64,
}

#[derive(Default)]
struct NoticeTracker {
    initialized: bool,
    seen: HashSet<u32>,
    last_list: Vec<Notice>,
    recent: Vec<RecentToast>,
}

impl NoticeTracker {
    fn should_load(&self, rank: usize, id: u32) -> bool {
        rank < MAX_NOTICES || (self.is_initialized() && !self.has_seen(id))
            || self.last_list.iter().any(|n| n.id == id && n.toast.persistent())
    }

    fn is_initialized(&self) -> bool {
        self.initialized
    }

    fn has_seen(&self, id: u32) -> bool {
        self.seen.contains(&id)
    }

    fn mark_seen(&mut self, ids: impl IntoIterator<Item = u32>) {
        // Chỉ thay sau lần đọc đủ, gồm cả ID nằm ngoài 30 dòng hiển thị.
        self.seen = ids.into_iter().collect();
    }

    fn matches_recent(&mut self, n: &Notice) -> bool {
        let pl = n.is_phone_link();
        let title = normalize_notice_text(&n.title);
        let body = normalize_notice_text(&n.body);
        if title.is_empty() && body.is_empty() {
            return false;
        }
        if let Some(r) = self.recent.iter_mut().find(|r| {
            (pl || r.phone_link)
                && n.at.abs_diff(r.at) <= PHONE_LINK_DEDUP_SECS as u64
                && r.title == title
                && r.body == body
        }) {
            r.phone_link &= pl;
            return true;
        }
        self.recent.retain(|r| n.at.abs_diff(r.at) <= PHONE_LINK_DEDUP_SECS as u64);
        if self.recent.len() >= 64 {
            self.recent.remove(0);
        }
        self.recent.push(RecentToast { phone_link: pl, title, body, at: n.at });
        false
    }

    fn limit(list: &mut Vec<Notice>) {
        if list.len() > MAX_NOTICES {
            list.sort_by_key(|n| !n.toast.persistent());
            list.truncate(MAX_NOTICES);
            list.sort_by_key(|n| std::cmp::Reverse((n.at, n.id)));
        }
    }

    // Read Windows DND only on arrival. The control panel cache can be stale when closed.
    fn update_with_quiet(&mut self, raw: Vec<Notice>, quiet: impl FnOnce() -> Option<bool>)
        -> (Vec<Notice>, Option<Vec<Notice>>)
    {
        let (mut toasts, list) = self.update(raw);
        if !toasts.is_empty() && quiet() == Some(true) {
            toasts.clear();
        }
        (toasts, list)
    }

    fn update(&mut self, mut raw: Vec<Notice>) -> (Vec<Notice>, Option<Vec<Notice>>) {
        raw.sort_by_key(|n| std::cmp::Reverse((n.at, n.id)));

        if !self.initialized {
            self.initialized = true;
            for n in &raw {
                self.seen.insert(n.id);
            }
            let mut deduped = dedup_phone_link_notices(raw);
            for n in &deduped {
                let title = normalize_notice_text(&n.title);
                let body = normalize_notice_text(&n.body);
                if !title.is_empty() || !body.is_empty() {
                    self.recent.push(RecentToast {
                        phone_link: n.is_phone_link(),
                        title,
                        body,
                        at: n.at,
                    });
                }
            }
            Self::limit(&mut deduped);
            self.last_list = deduped.clone();
            return (deduped.iter().filter(|n| n.toast.persistent()).cloned().collect(), Some(deduped));
        }

        let mut new_raw = Vec::new();
        for n in &raw {
            if self.seen.insert(n.id) {
                new_raw.push(n.clone());
            }
        }
        // Khử trùng Phone Link ngay trong cùng đợt tin mới, ưu tiên bản của app trên máy.
        let mut toasts_batch = dedup_phone_link_notices(new_raw);
        // Gửi thông báo mới theo thứ tự cũ đến mới để cái mới nhất lên đầu khi app chèn vào.
        toasts_batch.reverse();
        let mut toasts = Vec::with_capacity(toasts_batch.len());
        for n in toasts_batch {
            if !self.matches_recent(&n) {
                toasts.push(n);
            }
        }

        let mut deduped = dedup_phone_link_notices(raw);
        Self::limit(&mut deduped);
        let updated = if deduped != self.last_list {
            self.last_list = deduped.clone();
            Some(deduped)
        } else {
            None
        };
        (toasts, updated)
    }

    fn remove(&mut self, id: u32) -> Option<Vec<Notice>> {
        let before = self.last_list.len();
        self.last_list.retain(|n| n.id != id);
        (self.last_list.len() != before).then(|| self.last_list.clone())
    }
}

#[test]
#[ignore]
fn perf_poll_notices() {
    crate::worker::measure_poll("tìm host", 6, 200, || host_pid().unwrap());
    let wal = wal_path().unwrap();
    crate::worker::measure_poll("wal", 30, 10000, || read_wal_stamp(&wal));
    let mut db = rusqlite::Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE NotificationHandler(RecordId INTEGER PRIMARY KEY, PrimaryId TEXT);
        INSERT INTO NotificationHandler VALUES(1,'app');
        CREATE TABLE Notification(Id INTEGER PRIMARY KEY, ArrivalTime INTEGER, HandlerId INTEGER, PayloadType INTEGER, Payload BLOB);
        WITH RECURSIVE n(id) AS (VALUES(1) UNION ALL SELECT id+1 FROM n WHERE id<30)
        INSERT INTO Notification SELECT id, id*10000000, 1, 1, CAST('<toast><visual><binding><text>abc</text></binding></visual></toast>' AS BLOB) FROM n;").unwrap();
    let ids: Vec<_> = (1..=30).collect();
    let tracker = NoticeTracker::default();
    crate::worker::measure_poll("30 tin", 30, 500, || read_snapshot(&mut db, &ids, &tracker).unwrap());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_notice(id: u32, at: i64) -> Notice {
        Notice {
            toast: Default::default(),
            id,
            app_id: format!("App.{id}"),
            app: "Ứng dụng".into(),
            icon: None,
            title: format!("Tiêu đề {id}"),
            body: format!("Nội dung {id}"),
            at,
        }
    }

    #[test]
    fn reuse_sender_does_not_reuse_content_or_other_apps() {
        let old = [fake_notice(1, 1)];
        let mut next = fake_notice(2, 2);
        assert!(!reuse_sender(&mut next, &old));
        next.app_id.clone_from(&old[0].app_id);
        next.app.clear();
        assert!(reuse_sender(&mut next, &old));
        assert_eq!(next.app, old[0].app);
        assert_eq!(next.body, "Nội dung 2");
        assert_eq!(next.id, 2);
    }

    #[test]
    fn closing_takes_the_phone_copy_too() {
        let same = |id, app_id: &str| Notice { id, app_id: app_id.into(), title: "Minh".into(), body: "OK".into(), ..fake_notice(1, 100) };
        let raw = [same(1, "Zalo"), same(2, "Microsoft.YourPhone_x!App"), fake_notice(3, 100)];
        assert_eq!(twins(&raw, 1), [1, 2]);
        assert_eq!(twins(&raw, 3), [3]);
        assert_eq!(twins(&raw, 9), [9], "đã trôi khỏi danh sách thì vẫn bỏ được");
    }

    #[test]
    fn parts_of_windows_have_the_icon_windows_shows() {
        let _com = icons::ComGuard::init();
        // SAFETY: COM vừa khởi tạo trên luồng này.
        let wic: IWICImagingFactory = unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }.unwrap();
        for id in ["Windows.SystemToast.WiFiNetworkManager", "Windows.SystemToast.AutoPlay", "Windows.Defender.SecurityCenter"] {
            let pic = registered_icon(id, &wic, 25).unwrap_or_else(|| panic!("{id} không có icon"));
            let shown = pic.0.px.as_chunks::<4>().0.iter().filter(|c| c[3] > 20).count() * 100 / (pic.0.w * pic.0.h) as usize;
            assert!(pic.0.w >= 25 && shown >= 10, "{id}: {}x{}, thấy được {shown}%", pic.0.w, pic.0.h);
        }
        assert_eq!(registered_icon("Khong.Co.App.Nay", &wic, 25), None, "không có icon thì để trống");
    }

    #[test]
    fn ram_seen_follows_complete_snapshot() {
        let mut tracker = NoticeTracker::default();
        for id in 1..=500 {
            tracker.update(vec![fake_notice(id, i64::from(id))]);
            tracker.mark_seen([0, id]);
        }
        assert_eq!(tracker.seen.len(), 2);
        assert!(!tracker.should_load(MAX_NOTICES, 0));
        assert!(tracker.update(vec![fake_notice(0, 0)]).0.is_empty());
    }

    #[test]
    fn quiet_hours_keep_history_without_replaying_toasts() {
        let mut tracker = NoticeTracker::default();
        tracker.update_with_quiet(vec![], || panic!());
        let (toasts, list) = tracker.update_with_quiet(vec![fake_notice(1, 1)], || Some(true));
        assert!(toasts.is_empty());
        assert_eq!(list.unwrap().len(), 1);
        assert!(tracker.update_with_quiet(vec![fake_notice(1, 1)], || panic!()).0.is_empty());
    }

    #[test]
    fn old_notices_go_to_list_not_single_notice() {
        let mut tracker = NoticeTracker::default();
        let (toasts, list) = tracker.update(vec![fake_notice(1, 100), fake_notice(2, 200)]);
        assert!(
            toasts.is_empty(),
            "thông báo cũ lúc khởi động không được vào Event::Notice"
        );
        let list = list.expect("lần đầu phải gửi Event::Notices");
        let ids: Vec<u32> = list.iter().map(|n| n.id).collect();
        assert_eq!(ids, [2, 1], "mới nhất phải đứng trước");
    }

    #[test]
    fn active_call_survives_history_limit_and_restarts() {
        let mut tracker = NoticeTracker::default();
        let mut call = fake_notice(1,1);
        Arc::make_mut(&mut call.toast).scenario = "incomingCall".into();
        let mut raw = vec![call];
        assert_eq!(tracker.update(raw.clone()).0.len(),1);
        raw.extend((2..40).map(|id| fake_notice(id,id as i64)));
        let (_,list) = tracker.update(raw);
        assert!(list.unwrap().iter().any(|n|n.id==1));
        assert!(tracker.should_load(38,1));
    }

    #[test]
    fn same_id_only_emits_notice_once() {
        let mut tracker = NoticeTracker::default();
        let _ = tracker.update(vec![fake_notice(1, 100)]);

        let (toasts1, list1) = tracker.update(vec![fake_notice(1, 100), fake_notice(2, 200)]);
        assert_eq!(toasts1.len(), 1);
        assert_eq!(toasts1[0].id, 2);
        assert_eq!(
            list1.unwrap().iter().map(|n| n.id).collect::<Vec<_>>(),
            [2, 1]
        );

        // Đọc lại với cùng id 2: không gửi lại Event::Notice và không gửi lại Event::Notices.
        let (toasts2, list2) = tracker.update(vec![fake_notice(1, 100), fake_notice(2, 200)]);
        assert!(toasts2.is_empty());
        assert!(list2.is_none());
    }

    #[test]
    fn caps_notices_at_30_and_never_realerts_older_shifted_items() {
        let mut tracker = NoticeTracker::default();
        let initial: Vec<Notice> = (1..=35)
            .map(|i| fake_notice(i, i64::from(i) * 10))
            .collect();
        let (toasts, list) = tracker.update(initial);
        assert!(toasts.is_empty());
        let list = list.unwrap();
        assert_eq!(list.len(), 30);
        assert_eq!(list[0].id, 35);
        assert_eq!(list[29].id, 6);

        // Xoá id 35 làm id 5 trồi lên danh sách 30 mục: id 5 đã tồn tại từ đầu nên không được báo mới.
        let shifted: Vec<Notice> = (1..=34)
            .map(|i| fake_notice(i, i64::from(i) * 10))
            .collect();
        let (toasts2, list2) = tracker.update(shifted);
        assert!(toasts2.is_empty());
        let list2 = list2.unwrap();
        assert_eq!(list2.len(), 30);
        assert_eq!(list2[0].id, 34);
        assert_eq!(list2[29].id, 5);

        // Mở/gỡ một thông báo đang hiển thị: cập nhật danh sách ngay.
        let after_remove = tracker
            .remove(34)
            .expect("phải cập nhật danh sách khi gỡ id 34");
        assert_eq!(after_remove.len(), 29);
        assert_eq!(after_remove[0].id, 33);
        assert!(tracker.remove(999).is_none());
    }

    #[test]
    fn splits_toast_text_lines_and_matches_session_host() {
        assert_eq!(
            split_toast_texts(vec![
                "Minh".into(),
                "Dòng 1".into(),
                "".into(),
                "Dòng 2".into()
            ]),
            ("Minh".into(), "Dòng 1\nDòng 2".into())
        );
        assert_eq!(
            split_toast_texts(vec!["Chỉ tiêu đề".into()]),
            ("Chỉ tiêu đề".into(), String::new())
        );
        assert!(host_matches("ShellExperienceHost.exe", || Some(1), 1));
        assert!(!host_matches("ShellExperienceHost.exe", || Some(2), 1));
        assert!(!host_matches("RuntimeBroker.exe", || Some(1), 1));
    }

    #[test]
    fn notice_tracker_dedups_phone_link_and_keeps_desktop_app() {
        let mut tracker = NoticeTracker::default();
        let _ = tracker.update(vec![]);

        let pl = |id, at, title: &str, body: &str| Notice {
            toast: Default::default(),
            id,
            app_id: "Microsoft.YourPhone_8wekyb3d8bbwe!App".into(),
            app: "Phone Link".into(),
            icon: None,
            title: title.into(),
            body: body.into(),
            at,
        };
        let zalo = |id, at, title: &str, body: &str| Notice {
            toast: Default::default(),
            id,
            app_id: "Zalo".into(),
            app: "Zalo".into(),
            icon: None,
            title: title.into(),
            body: body.into(),
            at,
        };

        // Cùng đợt tới: chỉ báo 1 toast và giữ bản Zalo trong danh sách.
        let (toasts, list) = tracker.update(vec![
            pl(10, 1002, "Minh", "Họp  lúc 3h"),
            zalo(11, 1000, "Minh ", "Họp lúc 3h"),
        ]);
        assert_eq!(toasts.len(), 1);
        assert_eq!(toasts[0].id, 11);
        let list = list.unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, 11);

        // Phone Link tới trước ở đợt 2, app trên máy tới sau ở đợt 3: chỉ báo 1 toast, danh sách đổi sang app trên máy.
        let (toasts2, list2) = tracker.update(vec![
            zalo(11, 1000, "Minh ", "Họp lúc 3h"),
            pl(12, 2000, "Lan", "Chào bạn"),
        ]);
        assert_eq!(toasts2.len(), 1);
        assert_eq!(toasts2[0].id, 12);
        assert_eq!(list2.unwrap().len(), 2);

        let (toasts3, list3) = tracker.update(vec![
            zalo(11, 1000, "Minh ", "Họp lúc 3h"),
            pl(12, 2000, "Lan", "Chào bạn"),
            zalo(13, 2005, "Lan", "Chào   bạn"),
        ]);
        assert!(toasts3.is_empty(), "không báo toast lần hai khi trùng Phone Link trong 10 phút");
        let list3 = list3.unwrap();
        assert_eq!(list3.len(), 2);
        assert!(list3.iter().any(|n| n.id == 13 && n.app == "Zalo"));
        assert!(!list3.iter().any(|n| n.id == 12));

        // Hai tin giống nhau từ cùng app thường (không có Phone Link): vẫn báo đủ hai.
        let (toasts4, list4) = tracker.update(vec![
            zalo(11, 1000, "Minh ", "Họp lúc 3h"),
            zalo(13, 2005, "Lan", "Chào   bạn"),
            zalo(14, 3000, "Bình", "OK"),
            zalo(15, 3005, "Bình", "OK"),
        ]);
        assert_eq!(toasts4.len(), 2);
        assert_eq!(list4.unwrap().iter().filter(|n| n.title == "Bình").count(), 2);
    }
}

#[cfg(test)]
mod snapshot_tests {
    use super::*;

    #[test]
    fn live_only_and_filetime() {
        let mut db = rusqlite::Connection::open_in_memory().unwrap();
        assert!(read_snapshot(&mut db, &[7], &NoticeTracker::default()).is_err());
        db.execute_batch("CREATE TABLE Notification(Id INTEGER PRIMARY KEY, HandlerId, ArrivalTime, PayloadType, Payload);
            CREATE TABLE NotificationHandler(RecordId, PrimaryId);
            INSERT INTO NotificationHandler VALUES(1,'fake');
            INSERT INTO Notification VALUES(7,1,116444736420000000,1,'<toast><visual><binding><text>A &amp; B</text><text>OTP 482913</text></binding></visual></toast>');").unwrap();
        let rows = read_snapshot(&mut db, &[7,8], &NoticeTracker::default()).unwrap();
        assert_eq!(rows.len(),1);
        assert_eq!(rows[0].at,42);
        assert_eq!(rows[0].app_id,"fake");
        assert_eq!(rows[0].title,"A & B");
        assert_eq!(rows[0].body,"OTP 482913");
        assert!(read_snapshot(&mut db,&[8], &NoticeTracker::default()).unwrap().is_empty());
    }

    #[test]
    fn utf16_and_bom() {
        let xml = "<toast><binding><text>Mã</text></binding></toast>";
        let bytes: Vec<_> = std::iter::once(0xfeff).chain(xml.encode_utf16())
            .flat_map(u16::to_le_bytes).collect();
        assert_eq!(toast_lines(&bytes, "").0, ["Mã"]);
    }

    #[test]
    fn reject_invalid_or_active_xml() {
        for bytes in [b"<toast>".as_slice(),b"<!DOCTYPE toast [<!ENTITY x 'bad'>]><toast><binding><text>&x;</text></binding></toast>"] {
            assert!(toast_lines(bytes, "").0.is_empty());
        }
    }
}
