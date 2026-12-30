//! Trợ thủ quyền quản trị, một công tắc cho mọi việc Pilune cần quyền cao.
//!
//! Pilune chạy quyền thường. Bật công tắc thì Windows hỏi quyền một lần, `pilune-clean.exe` tự chép vào Program Files, nơi chỉ
//! quản trị viên ghi được, rồi đăng ký một tác vụ chạy bản chép đó. Từ đó Pilune gọi tác vụ mà không bị hỏi lại, và nói chuyện
//! với nó qua một pipe. Chương trình nào của người dùng cũng gọi được tác vụ và pipe này, nên trợ thủ chỉ nhận vài việc hẹp,
//! không gây hại khi bị gọi bừa: báo phím tắt của Pilune, đưa cửa sổ lên trước, gửi lệnh đóng cửa sổ, dọn RAM.
//! Buộc tắt app, xoá file và sửa mục khởi động vẫn hỏi quyền từng lần.
use crate::{
    keys::{KeyEvent, Keys, UiHealth, Want},
    procs,
};
use pilune_core::{msg::Hot, snap::Shortcut};
use std::{
    collections::VecDeque,
    fs::File,
    io::{self, Write},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}, mpsc},
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::*,
        Security::{Authorization::*, *},
        Storage::FileSystem::*,
        System::{IO::*, Pipes::*, RemoteDesktop::ProcessIdToSessionId, Threading::*},
        UI::{Accessibility::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::{Error, HSTRING},
};

/// Đổi khi giao thức hoặc trợ thủ đổi. Bản đã cài khác số này thì từ chối, Pilune nhắc bật lại công tắc để cập nhật.
const VERSION: u8 = 4;
const WANT: u8 = 0;
const FRONT: u8 = 1;
const CLOSE: u8 = 2;
const ZONES: u8 = 3;
/// Tin trợ thủ gửi về: mã phím, hoặc kết quả của một việc.
const KEY: u8 = 1;
const DONE: u8 = 2;
const KEY_UP: u8 = 3;
// Giữ khung hai byte: bit cao báo nhấn, các bit thấp là lệnh, byte sau là phím thật.
const KEY_DOWN: u8 = 0x80;
/// Pilune im quá lâu thì trợ thủ trả hết phím cho Windows rồi thoát.
const SILENCE: Duration = Duration::from_millis(1500);
const REST: Duration = Duration::from_secs(5);

/// Việc nhờ trợ thủ làm.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ask {
    /// Gửi lệnh đóng tới cửa sổ của đúng tiến trình đó.
    Close(isize, u32),
    /// Dọn các vùng RAM, đánh số 2 tới 8.
    Zones(Vec<u8>),
}

/// Một tin Pilune gửi sang.
#[derive(Clone, Debug, PartialEq)]
enum Packet {
    Want(Want),
    Front(isize),
    Do(Ask),
}

impl Packet {
    fn bytes(&self) -> Vec<u8> {
        let mut b = vec![VERSION];
        match self {
            Self::Want(w) => {
                b.push(WANT);
                b.extend(encode(*w));
            }
            Self::Front(id) => {
                b.push(FRONT);
                b.extend((*id as i64).to_le_bytes());
            }
            Self::Do(Ask::Close(id, pid)) => {
                b.push(CLOSE);
                b.extend((*id as i64).to_le_bytes());
                b.extend(pid.to_le_bytes());
            }
            Self::Do(Ask::Zones(zones)) => {
                b.push(ZONES);
                b.push(zones.iter().filter(|z| (2..=8).contains(*z)).fold(0, |m, z| m | 1 << (z - 1)));
            }
        }
        b
    }

    fn parse(b: &[u8]) -> Option<Self> {
        let window = |b: &[u8]| {
            isize::try_from(i64::from_le_bytes(b.try_into().ok()?)).ok().filter(|&id| id > 0)
        };
        match b {
            [VERSION, WANT, rest @ ..] => decode(rest).map(Self::Want),
            [VERSION, FRONT, rest @ ..] => window(rest).map(Self::Front),
            [VERSION, CLOSE, rest @ ..] => {
                let (id, pid) = rest.split_at_checked(8)?;
                let pid = u32::from_le_bytes(pid.try_into().ok()?);
                (pid > 4).then_some(Self::Do(Ask::Close(window(id)?, pid)))
            }
            [VERSION, ZONES, mask] if *mask != 0 && mask & 1 == 0 => {
                Some(Self::Do(Ask::Zones((2..=8).filter(|z| mask & 1 << (z - 1) != 0).collect())))
            }
            _ => None,
        }
    }
}

const HOT: &[Hot] = &[
    Hot::Terminal,
    Hot::Win,
    Hot::Control,
    Hot::Tray,
    Hot::Clips,
    Hot::Notices,
    Hot::Search,
    Hot::Quick,
    Hot::TaskManager,
    Hot::VolumeUp,
    Hot::VolumeDown,
    Hot::VolumeMute,
    Hot::Snap,
    Hot::Chat,
    Hot::Switch { back: false },
    Hot::Switch { back: true },
    Hot::Erase,
    Hot::Close,
    Hot::Cancel,
    Hot::Commit,
];
fn hot_from(n: u8) -> Option<Hot> {
    Some(match n {
        32..=40 => Hot::Number((n - 32).into()),
        41..=49 => Hot::NewWindow((n - 41).into()),
        50..=58 => Hot::Jump((n - 50).into()),
        _ => *HOT.get(n as usize)?,
    })
}
fn hot_code(h: Hot) -> Option<u8> {
    (0..=58).find(|&n| hot_from(n) == Some(h))
}

fn encode(w: Want) -> [u8; 18] {
    let sc = |s: Option<Shortcut>| {
        s.map_or([0, 0], |s| {
            [
                s.vk as u8,
                s.win as u8 | (s.alt as u8) << 1 | (s.shift as u8) << 2 | (s.ctrl as u8) << 3,
            ]
        })
    };
    let [s, m] = sc(w.snap);
    let [c, n] = sc(w.chat);
    [
        w.win as u8,
        w.disable_game_win as u8,
        w.tab as u8,
        w.win_a as u8,
        w.win_b as u8,
        w.win_v as u8,
        w.win_n as u8,
        w.win_s as u8,
        w.win_x as u8,
        w.ctrl_shift_esc as u8,
        w.volume as u8,
        w.numbers as u8,
        w.prtsc as u8,
        w.terminal as u8,
        s,
        m,
        c,
        n,
    ]
}

fn shortcut(vk: u8, m: u8) -> Option<Option<Shortcut>> {
    if (vk, m) == (0, 0) {
        return Some(None);
    }
    if m > 15
        || !(matches!(vk, 0x2c | 0x70..=0x87)
            // Chỉ có Shift thì vẫn là chữ người dùng gõ, không được nhận.
            || m & 0b1011 != 0 && matches!(vk,0x20|0x23|0x24|0x2d|0x2e|b'0'..=b'9'|b'A'..=b'Z'))
    {
        return None;
    }
    Some(Some(Shortcut {
        vk: vk.into(),
        win: m & 1 != 0,
        alt: m & 2 != 0,
        shift: m & 4 != 0,
        ctrl: m & 8 != 0,
    }))
}
fn decode(b: &[u8]) -> Option<Want> {
    let &[win, game, tab, a, b_, v, n, s, x, esc, volume, numbers, prtsc, terminal, sk, sm, ck, cm] = b else {
        return None;
    };
    let on = [win, game, tab, a, b_, v, n, s, x, esc, volume, numbers, prtsc];
    if on.iter().any(|&v| v > 1) || !matches!(terminal, 0 | 192 | b'A'..=b'Z') {
        return None;
    }
    Some(Want {
        win: win != 0,
        disable_game_win: game != 0,
        tab: tab != 0,
        win_a: a != 0,
        win_b: b_ != 0,
        win_v: v != 0,
        win_n: n != 0,
        win_s: s != 0,
        win_x: x != 0,
        ctrl_shift_esc: esc != 0,
        volume: volume != 0,
        numbers: numbers != 0,
        prtsc: prtsc != 0,
        terminal: terminal.into(),
        snap: shortcut(sk, sm)?,
        snap_more: None,
        chat: shortcut(ck, cm)?,
    })
}

fn front(id: isize) {
    let hwnd = HWND(id as _);
    let mut pid = 0;
    // SAFETY: Chỉ đưa cửa sổ gốc đang hiện trong cùng phiên lên trước, không chờ app đích.
    unsafe {
        if GetForegroundWindow() == hwnd || !IsWindow(Some(hwnd)).as_bool()
            || !IsWindowVisible(hwnd).as_bool()
            || GetAncestor(hwnd, GA_ROOT) != hwnd
        {
            return;
        }
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let Ok(ours) = session(std::process::id()) else {
            return;
        };
        if session(pid).ok() != Some(ours) {
            return;
        }
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindowAsync(hwnd, SW_RESTORE);
        }
        nudge();
        let _ = SetForegroundWindow(hwnd);
    }
}

/// Tin chuột rỗng: Windows chỉ cho tiến trình vừa có thao tác nhập đổi cửa sổ ở trước.
fn nudge() {
    let input = INPUT { r#type: INPUT_MOUSE, ..Default::default() };
    // SAFETY: Không di chuyển, không bấm; đúng kích thước INPUT.
    unsafe { SendInput(&[input], size_of::<INPUT>() as i32) };
}

fn acl(sid: &str) -> String {
    format!("D:P(A;;GRGW;;;{sid})S:(ML;;NW;;;ME)")
}
fn owner(hwnd: HWND) -> u32 {
    let mut pid = 0;
    // SAFETY: Chỉ lấy PID, cửa sổ có thể vừa đóng.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}
fn session(pid: u32) -> io::Result<u32> {
    let mut id = 0;
    // SAFETY: Windows ghi mã phiên vào biến cục bộ.
    unsafe { ProcessIdToSessionId(pid, &mut id)? };
    Ok(id)
}
fn name(sid: &str) -> io::Result<String> {
    Ok(format!(
        r"\\.\pipe\pilune-helper-{}-{sid}",
        session(std::process::id())?
    ))
}
fn pipe(sid: &str, path: &str) -> io::Result<File> {
    let path = HSTRING::from(path);
    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: Giữ mô tả bảo mật tới khi tạo xong pipe, File nhận quyền đóng duy nhất.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            &HSTRING::from(acl(sid)),
            SDDL_REVISION_1,
            &mut sd,
            None,
        )?;
        let sa = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: false.into(),
        };
        let h = CreateNamedPipeW(
            &path,
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_REJECT_REMOTE_CLIENTS | PIPE_NOWAIT,
            1,
            512,
            512,
            0,
            Some(&sa),
        );
        let err = h.is_invalid().then(Error::from_thread);
        LocalFree(Some(HLOCAL(sd.0)));
        if let Some(e) = err {
            return Err(e.into());
        }
        Ok(File::from_raw_handle(h.0))
    }
}

pub(crate) fn higher(h: HANDLE) -> Option<bool> {
    let mut t = HANDLE::default();
    let mut buf = [0usize; 32];
    let mut len = 0;
    // SAFETY: Token chỉ đọc, SID mức toàn vẹn nằm trong bộ đệm còn sống.
    unsafe {
        OpenProcessToken(h, TOKEN_QUERY, &mut t).ok()?;
        let _token = OwnedHandle::from_raw_handle(t.0);
        GetTokenInformation(
            t,
            TokenIntegrityLevel,
            Some(buf.as_mut_ptr().cast()),
            size_of_val(&buf) as u32,
            &mut len,
        )
        .ok()?;
        let sid = (*buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        let last = (*GetSidSubAuthorityCount(sid)).checked_sub(1)?;
        Some(*GetSidSubAuthority(sid, last.into()) >= 0x3000)
    }
}

#[derive(Default)]
struct Foreground(Option<(u32, u64, bool)>);
impl Foreground {
    fn check(&mut self, hwnd: HWND) -> Option<bool> {
        let mut pid = 0;
        // SAFETY: Chỉ lấy PID, cửa sổ có thể vừa đóng.
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        let process = procs::open_proc(PROCESS_QUERY_LIMITED_INFORMATION, pid)?;
        let h = HANDLE(process.as_raw_handle());
        let start = procs::handle_start_time(h)?;
        if let Some((p, t, high)) = self.0
            && (p, t) == (pid, start)
        {
            return Some(high);
        }
        let high = higher(h)?;
        self.0 = Some((pid, start, high));
        Some(high)
    }
}

unsafe extern "system" fn changed(_: HWINEVENTHOOK, _: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {
    // SAFETY: Đánh thức chính luồng đang nghe để nó tự xem lại cửa sổ ở trước.
    let _ = unsafe { PostThreadMessageW(GetCurrentThreadId(), WM_APP, WPARAM(0), LPARAM(0)) };
}

struct ForegroundEvent(HWINEVENTHOOK);
impl ForegroundEvent {
    fn listen() -> io::Result<Self> {
        // SAFETY: Sự kiện ngoài tiến trình, gỡ trên chính luồng đăng ký.
        let hook = unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                None,
                Some(changed),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        };
        if hook.is_invalid() { Err(io::Error::last_os_error()) } else { Ok(Self(hook)) }
    }
}
impl Drop for ForegroundEvent {
    fn drop(&mut self) {
        // SAFETY: Hook tạo thành công và chỉ gỡ một lần.
        let _ = unsafe { UnhookWinEvent(self.0) };
    }
}

/// Phía trợ thủ. `run` làm một việc và trả về có xong không.
pub fn serve(run: impl Fn(Ask) -> bool + Send + 'static) -> io::Result<()> {
    if !crate::clips::is_self_elevated()
        || std::env::current_exe()? != crate::clean::checked_installed()?
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let sid = crate::hooks::pipe::user()?;
    // Trợ thủ của lần trước có thể còn đang thoát và giữ tên pipe.
    let path = name(&sid)?;
    let file = (0..20)
        .find_map(|_| pipe(&sid, &path).ok().or_else(|| { thread::sleep(Duration::from_millis(50)); None }))
        .ok_or(io::ErrorKind::AddrInUse)?;
    let h = HANDLE(file.as_raw_handle());
    let start = Instant::now();
    loop {
        // SAFETY: Pipe độc quyền, chế độ không chờ.
        match unsafe { ConnectNamedPipe(h, None) } {
            Ok(()) => break,
            Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => break,
            Err(e)
                if e.code() == ERROR_PIPE_LISTENING.to_hresult()
                    && start.elapsed() < Duration::from_secs(5) =>
            {
                thread::sleep(Duration::from_millis(40))
            }
            Err(e) => return Err(e.into()),
        }
    }
    let mut pid = 0;
    // SAFETY: Lấy PID do nhân hệ điều hành cung cấp.
    unsafe { GetNamedPipeClientProcessId(h, &mut pid)? };
    if session(pid)? != session(std::process::id())? {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let _event = ForegroundEvent::listen()?;
    // Việc chạy lần lượt ở luồng riêng, vì dọn RAM có thể mất nhiều giây mà nhịp phím thì không được chờ.
    let (jobs, queue) = mpsc::sync_channel::<Ask>(8);
    let out = file.try_clone()?;
    thread::Builder::new().name("admin-work".into()).spawn(move || {
        let mut cleaned: Option<(Instant, Vec<u8>)> = None;
        for ask in queue {
            // Vừa dọn xong đúng các vùng đó thì coi như đã dọn, để không ai gọi dồn làm máy khựng.
            let fresh = matches!(&ask, Ask::Zones(z) if cleaned.as_ref().is_some_and(|(at, old)| old == z && at.elapsed() < REST));
            let zones = if let Ask::Zones(z) = &ask { Some(z.clone()) } else { None };
            let ok = fresh || run(ask);
            if let Some(z) = zones && !fresh {
                cleaned = Some((Instant::now(), z));
            }
            tell(&out, [DONE, ok as u8]);
        }
    }).expect("Không tạo được luồng viec-quyen");
    listen(&file, pid, &jobs)
}

/// Đọc một tin nếu có. Không dùng `File::read`: nó trả 0 cho cả pipe đang trống lẫn pipe đã đứt.
fn poll<'a>(file: &File, buf: &'a mut [u8; 32]) -> io::Result<Option<&'a [u8]>> {
    let mut n = 0;
    // SAFETY: Pipe ở chế độ không chờ, bộ đệm và số byte sống suốt lời gọi.
    match unsafe { ReadFile(HANDLE(file.as_raw_handle()), Some(buf), Some(&mut n), None) } {
        Ok(()) => Ok(Some(&buf[..n as usize])),
        Err(e) if e.code() == ERROR_NO_DATA.to_hresult() => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Gửi một tin về Pilune. Pipe đang đầy thì chờ một chút. Vẫn không gửi được thì thoát hẳn, vì mất một tin là hai bên lệch nhau.
fn tell(out: &File, msg: [u8; 2]) {
    let mut out = out;
    for _ in 0..50 {
        match out.write(&msg) {
            Ok(2) | Err(_) => return,
            Ok(_) => thread::sleep(Duration::from_millis(10)),
        }
    }
    std::process::exit(1);
}

fn listen(file: &File, pid: u32, jobs: &mpsc::SyncSender<Ask>) -> io::Result<()> {
    let mut last = Instant::now();
    let mut want: Option<Want> = None;
    let mut keys = None;
    let mut fg = Foreground::default();
    let mut current = HWND::default();
    let mut high = false;
    let mut health = UiHealth::new(0, 0);
    let choosing = Arc::new(AtomicBool::new(false));
    loop {
        while let Some(packet) = poll(file, &mut [0; 32])? {
            match Packet::parse(packet).ok_or(io::ErrorKind::InvalidData)? {
                Packet::Front(id) => front(id),
                Packet::Do(ask) => jobs.try_send(ask).map_err(io::Error::other)?,
                Packet::Want(next) => {
                    if want != Some(next) {
                        keys.take();
                        want = Some(next);
                    }
                    last = Instant::now();
                    health.pong();
                }
            }
        }
        if last.elapsed() >= SILENCE {
            return Err(io::ErrorKind::TimedOut.into());
        }
        // SAFETY: Chỉ đọc handle hiện hành, kiểm tra lại trước mỗi lần xử lý.
        let hwnd = unsafe { GetForegroundWindow() };
        // Bảng Alt+Tab của Pilune vừa lên trước thì vẫn giữ phím tới khi thả Alt, không thì chẳng ai biết lúc nào chọn xong.
        let ours = choosing.load(Ordering::Acquire) && owner(hwnd) == pid;
        if hwnd != current && !ours {
            keys.take();
            current = hwnd;
            high = fg.check(hwnd) == Some(true);
        }
        if high
            && keys.is_none()
            && let Some(w) = want
            && w.any()
        {
            health = UiHealth::for_helper(hwnd.0 as isize);
            let out = file.try_clone()?;
            let choosing = choosing.clone();
            keys = Some(Keys::start_events(
                w,
                Some(health.clone()),
                move |event| {
                    let hot = match event {
                        KeyEvent::Up(vk) => return tell(&out, [KEY_UP, vk]),
                        KeyEvent::Down(hot, _) | KeyEvent::Hot(hot) => hot,
                    };
                    match hot {
                        Hot::Switch { .. } => choosing.store(true, Ordering::Release),
                        Hot::Commit | Hot::Cancel => choosing.store(false, Ordering::Release),
                        _ => {}
                    }
                    if let Some(code) = hot_code(hot) {
                        nudge();
                        // SAFETY: Chỉ nhường tiêu điểm cho PID đầu kia của pipe.
                        unsafe {
                            let _ = AllowSetForegroundWindow(pid);
                        }
                        tell(&out, match event {
                            KeyEvent::Down(_, vk) => [KEY_DOWN | code, vk],
                            _ => [KEY, code],
                        });
                    }
                },
            )?);
        }
        // SAFETY: Bơm sự kiện foreground ngoài tiến trình, không tạo cửa sổ.
        unsafe {
            let _ = MsgWaitForMultipleObjects(None, false, 30, QS_ALLINPUT);
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    return Ok(());
                }
                DispatchMessageW(&msg);
            }
        }
    }
}

// Chỉ luồng này mở pipe, kiểm tiến trình trước khi ghi bất cứ byte nào.
fn connect(stop: &AtomicBool) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    let expected = crate::clean::checked_installed()?;
    let path = name(&crate::hooks::pipe::user()?)?;
    for _ in 0..30 {
        if stop.load(Ordering::Acquire) {
            break;
        }
        if let Ok(f) = File::options()
            .read(true)
            .write(true)
            .custom_flags(
                FILE_FLAG_OVERLAPPED.0 | SECURITY_SQOS_PRESENT.0 | SECURITY_IDENTIFICATION.0,
            )
            .open(&path)
        {
            let h = HANDLE(f.as_raw_handle());
            let mut pid = 0;
            // SAFETY: Handle còn sống, PID do Windows xác định.
            unsafe {
                GetNamedPipeServerProcessId(h, &mut pid)?;
                SetNamedPipeHandleState(h, Some(&PIPE_READMODE_MESSAGE), None, None)?;
            }
            let proc = procs::open_proc(PROCESS_QUERY_LIMITED_INFORMATION, pid)
                .ok_or(io::ErrorKind::PermissionDenied)?;
            let exe = procs::handle_exe_path(HANDLE(proc.as_raw_handle()))
                .ok_or(io::ErrorKind::PermissionDenied)?;
            if session(pid)? != session(std::process::id())?
                || std::path::Path::new(&exe) != expected
            {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            return Ok(f);
        }
        thread::sleep(Duration::from_millis(100));
    }
    Err(io::ErrorKind::TimedOut.into())
}

/// Không còn cửa sổ quản trị ở trước bao lâu thì cho trợ thủ nghỉ.
const LINGER: Duration = Duration::from_secs(30);

/// Đọc nối tiếp mã phím, luôn có sẵn một lần đọc đang chờ để `event` báo ngay khi có phím.
struct Codes {
    file: Arc<File>,
    event: OwnedHandle,
    ov: Box<OVERLAPPED>,
    buf: Box<[u8; 2]>,
    busy: bool,
}
impl Codes {
    fn new(file: Arc<File>) -> io::Result<Self> {
        let event = event()?;
        let ov = Box::new(OVERLAPPED { hEvent: HANDLE(event.as_raw_handle()), ..Default::default() });
        Ok(Self { file, event, ov, buf: Box::new([0; 2]), busy: false })
    }

    fn take(&mut self) -> io::Result<Option<(u8, u8)>> {
        let h = HANDLE(self.file.as_raw_handle());
        // SAFETY: `buf` và `ov` nằm trên heap, không đổi chỗ và sống tới khi lần đọc xong hoặc bị huỷ trong Drop.
        unsafe {
            if !self.busy {
                if let Err(e) = ReadFile(h, Some(self.buf.as_mut_slice()), None, Some(&mut *self.ov))
                    && e.code() != ERROR_IO_PENDING.to_hresult()
                {
                    return Err(e.into());
                }
                self.busy = true;
            }
            let mut n = 0;
            if let Err(e) = GetOverlappedResult(h, &*self.ov, &mut n, false) {
                if e.code() == ERROR_IO_INCOMPLETE.to_hresult() {
                    return Ok(None);
                }
                self.busy = false;
                return Err(e.into());
            }
            self.busy = false;
            if n != 2 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            Ok(Some((self.buf[0], self.buf[1])))
        }
    }
}
impl Drop for Codes {
    fn drop(&mut self) {
        if self.busy {
            let h = HANDLE(self.file.as_raw_handle());
            // SAFETY: Chờ lần đọc bị huỷ kết thúc hẳn rồi mới nhả bộ đệm.
            unsafe {
                let _ = CancelIoEx(h, Some(&*self.ov));
                let _ = GetOverlappedResult(h, &*self.ov, &mut 0, true);
            }
        }
    }
}

fn event() -> io::Result<OwnedHandle> {
    // SAFETY: Sự kiện không tên, đặt lại bằng tay, OwnedHandle đóng.
    unsafe { Ok(OwnedHandle::from_raw_handle(CreateEventW(None, true, false, None)?.0)) }
}

/// Ghi một tin. Pipe có sẵn bộ đệm nên xong ngay, chỉ chờ khi trợ thủ treo.
fn send(file: &File, msg: &[u8]) -> io::Result<()> {
    let h = HANDLE(file.as_raw_handle());
    let event = event()?;
    let mut ov = OVERLAPPED { hEvent: HANDLE(event.as_raw_handle()), ..Default::default() };
    let mut n = 0;
    // SAFETY: Luôn chờ lần ghi xong hoặc bị huỷ hẳn trước khi nhả `msg` và `ov`.
    unsafe {
        if let Err(e) = WriteFile(h, Some(msg), None, Some(&mut ov)) {
            if e.code() != ERROR_IO_PENDING.to_hresult() {
                return Err(e.into());
            }
            if WaitForSingleObject(ov.hEvent, 200) != WAIT_OBJECT_0 {
                let _ = CancelIoEx(h, Some(&ov));
            }
        }
        GetOverlappedResult(h, &ov, &mut n, true)?;
    }
    if n as usize != msg.len() {
        return Err(io::ErrorKind::WriteZero.into());
    }
    Ok(())
}

type Link = Arc<Mutex<Option<Arc<File>>>>;

enum Msg {
    Want(Want),
    Ask(Ask, mpsc::Sender<bool>),
}

/// Đầu gọi trợ thủ, chép được sang luồng khác.
#[derive(Clone)]
pub struct Handle {
    tx: mpsc::Sender<Msg>,
    thread: u32,
}
impl Handle {
    fn send(&self, msg: Msg) {
        let _ = self.tx.send(msg);
        // SAFETY: Luồng đã có hàng đợi tin trước khi `start` trả về; đã thoát thì Windows bỏ qua.
        let _ = unsafe { PostThreadMessageW(self.thread, WM_APP, WPARAM(0), LPARAM(0)) };
    }

    /// Chờ tới khi xong, nên chỉ gọi ở luồng nền. `None` là không tới được trợ thủ, bên gọi tự hỏi quyền.
    pub fn ask(&self, ask: Ask) -> Option<bool> {
        let (reply, done) = mpsc::channel();
        self.send(Msg::Ask(ask, reply));
        done.recv_timeout(Duration::from_secs(120)).ok()
    }
}

/// Phía Pilune. Luồng này ngủ hẳn, chỉ dậy khi cửa sổ ở trước đổi hoặc có việc, và chỉ mở trợ thủ khi cần.
pub struct Client {
    handle: Handle,
    link: Link,
    stop: Arc<AtomicBool>,
}
impl Drop for Client {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // SAFETY: Như `Handle::send`.
        let _ = unsafe { PostThreadMessageW(self.handle.thread, WM_QUIT, WPARAM(0), LPARAM(0)) };
    }
}
impl Client {
    pub fn handle(&self) -> Handle {
        self.handle.clone()
    }

    pub fn update(&self, w: Want) {
        self.handle.send(Msg::Want(w));
    }

    /// Nhờ trợ thủ đưa cửa sổ lên trước khi app quản trị đang giữ tiêu điểm hoặc chính cửa sổ đó là của app quản trị.
    pub fn front(&self, id: isize) {
        let link = self.link.lock().unwrap().clone();
        if id > 0
            && let Some(file) = link
            && (foreground_high() || Foreground::default().check(HWND(id as _)) == Some(true))
        {
            let _ = send(&file, &Packet::Front(id).bytes());
        }
    }

    /// `status` nhận `false` khi thử ba lần không mở được trợ thủ, `true` khi nối được.
    pub fn start(
        want: Want,
        health: UiHealth,
        hot: impl Fn(Hot) + Send + 'static,
        status: impl Fn(bool) + Send + 'static,
    ) -> io::Result<Self> {
        // Pilune đã được mở bằng quyền quản trị thì tự làm được mọi việc, thêm trợ thủ chỉ làm phím bị xử lý hai lần.
        if crate::clips::is_self_elevated() {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let (tx, rx) = mpsc::channel();
        let (ready, started) = mpsc::sync_channel(1);
        let (link, stop) = (Link::default(), Arc::new(AtomicBool::new(false)));
        let mut talk = Talk {
            want,
            rx,
            health,
            link: link.clone(),
            stop: stop.clone(),
            front: Foreground::default(),
            asks: VecDeque::new(),
            switching: false,
            hot,
            status,
        };
        thread::Builder::new().name("admin".into()).spawn(move || {
            // SAFETY: Tạo hàng đợi tin trước khi báo sẵn sàng.
            let id = unsafe {
                let _ = PeekMessageW(&mut MSG::default(), None, 0, 0, PM_NOREMOVE);
                GetCurrentThreadId()
            };
            let _ = ready.send(id);
            match ForegroundEvent::listen() {
                Ok(_event) => talk.run(),
                Err(_) => (talk.status)(false),
            }
        })?;
        let thread = started.recv().map_err(io::Error::other)?;
        Ok(Self { handle: Handle { tx, thread }, link, stop })
    }
}

struct Talk<H, S> {
    want: Want,
    rx: mpsc::Receiver<Msg>,
    health: UiHealth,
    link: Link,
    stop: Arc<AtomicBool>,
    front: Foreground,
    /// Việc chờ gửi. Lỗi giữa chừng thì bỏ hết, bên gọi thấy kênh đóng và tự hỏi quyền.
    asks: VecDeque<(Ask, mpsc::Sender<bool>)>,
    /// Bảng Alt+Tab đang mở vì phím từ trợ thủ.
    switching: bool,
    hot: H,
    status: S,
}
impl<H: Fn(Hot), S: Fn(bool)> Talk<H, S> {
    fn high(&mut self) -> bool {
        // SAFETY: Chỉ hỏi cửa sổ hiện hành.
        self.front.check(unsafe { GetForegroundWindow() }) == Some(true)
    }

    /// Lấy tin mới. Trả `true` khi phím cần nhận đã đổi.
    fn inbox(&mut self) -> bool {
        let mut changed = false;
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Want(w) => {
                    self.want = w;
                    changed = true;
                }
                Msg::Ask(ask, reply) => self.asks.push_back((ask, reply)),
            }
        }
        changed
    }

    fn run(&mut self) {
        let mut fails = 0;
        while !self.stop.load(Ordering::Acquire) {
            self.inbox();
            let high = self.high();
            if !high {
                fails = 0;
            }
            let wanted = !self.asks.is_empty() || high && self.want.any() && fails < 3;
            if wanted && !self.ui_answers() {
                self.asks.clear();
                fails = 3;
            } else if wanted {
                let start = Instant::now();
                let stop = self.stop.clone();
                let end = crate::clean::start_helper().and_then(|()| self.talk(connect(&stop)?));
                self.health.reset_admin_key();
                *self.link.lock().unwrap() = None;
                self.asks.clear();
                if std::mem::take(&mut self.switching) {
                    (self.hot)(Hot::Cancel);
                }
                match end {
                    Ok(true) => return,
                    Ok(false) => fails = 0,
                    Err(_) => {
                        // Đã chạy tốt một lúc rồi mới đứt thì tính lại từ đầu.
                        fails = if start.elapsed() > Duration::from_secs(10) { 1 } else { fails + 1 };
                        if fails == 3 && !self.stop.load(Ordering::Acquire) {
                            (self.status)(false);
                        }
                    }
                }
                continue;
            }
            // Ngủ tới khi có tin. App quản trị vẫn ở trước mà chưa nối được thì lát nữa thử lại.
            let wait = if high && self.want.any() { 10_000 } else { INFINITE };
            // SAFETY: Luồng này sở hữu hàng đợi tin.
            if unsafe { MsgWaitForMultipleObjects(None, false, wait, QS_ALLINPUT) } == WAIT_TIMEOUT {
                fails = 0;
            }
            if self.pump() {
                return;
            }
        }
    }

    /// Giao diện đang treo thì không mở trợ thủ, để mọi phím vẫn là của Windows.
    fn ui_answers(&self) -> bool {
        (0..20).any(|_| {
            self.health.heartbeat();
            self.health.just_ponged() || { thread::sleep(Duration::from_millis(25)); false }
        })
    }

    /// Xử lý hàng đợi tin. Trả `true` khi được bảo dừng.
    fn pump(&self) -> bool {
        let mut msg = MSG::default();
        // SAFETY: Chỉ lấy tin của luồng này.
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            if msg.message == WM_QUIT {
                return true;
            }
            // SAFETY: Tin vừa lấy ra.
            unsafe { DispatchMessageW(&msg) };
        }
        false
    }

    /// Nói chuyện với trợ thủ. Trả `true` khi Pilune bảo dừng, `false` khi đã hết việc đủ lâu.
    fn talk(&mut self, file: File) -> io::Result<bool> {
        let file = Arc::new(file);
        let mut read = Codes::new(file.clone())?;
        let mut waiting = VecDeque::new();
        // Giao diện phải trả lời sau lúc nối thì mới gửi nhịp đầu tiên: nó đang treo thì không được giữ phím của Windows.
        let mut beat = if self.health.just_ponged() { 0 } else { self.health.heartbeat() };
        let start = Instant::now();
        let mut busy = start;
        let (mut linked, mut changed, mut told) = (false, false, false);
        loop {
            if self.pump() || self.stop.load(Ordering::Acquire) {
                return Ok(true);
            }
            changed |= self.inbox();
            while let Some(code) = read.take()? {
                match code {
                    (KEY_UP, vk @ 1..=254) => self.health.admin_up(vk),
                    (tag @ KEY_DOWN.., vk @ 1..=254) => {
                        let hot = hot_from(tag & !KEY_DOWN).ok_or(io::ErrorKind::InvalidData)?;
                        self.health.admin_down(vk);
                        (self.hot)(hot);
                    }
                    (KEY, n) => {
                        let hot = hot_from(n).ok_or(io::ErrorKind::InvalidData)?;
                        match hot {
                            Hot::Switch { .. } => self.switching = true,
                            Hot::Commit | Hot::Cancel => self.switching = false,
                            _ => {}
                        }
                        (self.hot)(hot);
                    }
                    (DONE, ok) => {
                        let reply: mpsc::Sender<bool> = waiting.pop_front().ok_or(io::ErrorKind::InvalidData)?;
                        let _ = reply.send(ok == 1);
                    }
                    _ => return Err(io::ErrorKind::InvalidData.into()),
                }
            }
            let pong = self.health.heartbeat();
            if pong != beat || changed && self.health.just_ponged() {
                changed = false;
                let volume = self.want.volume && crate::status::has_audio_output();
                send(&file, &Packet::Want(Want { volume, ..self.want }).bytes())?;
                beat = pong;
                if !linked {
                    linked = true;
                    *self.link.lock().unwrap() = Some(file.clone());
                }
            }
            // Trợ thủ khác phiên bản thì thoát ngay, nên còn nối sau hai giây mới coi là chạy được.
            if linked && !told && start.elapsed() > Duration::from_secs(2) {
                told = true;
                (self.status)(true);
            }
            if linked {
                while let Some((ask, reply)) = self.asks.pop_front() {
                    send(&file, &Packet::Do(ask).bytes())?;
                    waiting.push_back(reply);
                }
            }
            if self.high() || !waiting.is_empty() || !self.asks.is_empty() {
                busy = Instant::now();
            } else if busy.elapsed() > LINGER {
                return Ok(false);
            }
            // SAFETY: Sự kiện của `read` còn sống, luồng này sở hữu hàng đợi tin.
            unsafe { MsgWaitForMultipleObjects(Some(&[HANDLE(read.event.as_raw_handle())]), false, 200, QS_ALLINPUT) };
        }
    }
}

pub fn foreground_high() -> bool {
    // SAFETY: Chỉ hỏi handle của cửa sổ hiện hành.
    Foreground::default().check(unsafe { GetForegroundWindow() }) == Some(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_packets() {
        let want = Want {
            win_v: true,
            tab: true,
            chat: pilune_core::snap::parse_shortcut("Ctrl+Shift+S"),
            ..Want::default()
        };
        let all = [
            Packet::Want(want),
            Packet::Front(123),
            Packet::Do(Ask::Close(456, 789)),
            Packet::Do(Ask::Zones(vec![2, 5, 8])),
        ];
        for packet in all {
            let bytes = packet.bytes();
            assert!(bytes.len() <= 32);
            assert_eq!(Packet::parse(&bytes).as_ref(), Some(&packet));
            assert_eq!(Packet::parse(&bytes[..bytes.len() - 1]), None);
            assert_eq!(Packet::parse(&[bytes.as_slice(), &[0]].concat()), None);
            let old = [&[VERSION - 1], &bytes[1..]].concat();
            assert_eq!(Packet::parse(&old), None, "khác phiên bản phải từ chối");
        }
        let bytes = Packet::Want(want).bytes();
        for i in 0..bytes.len() {
            let mut bad = bytes.clone();
            bad[i] = 255;
            assert_eq!(Packet::parse(&bad), None);
        }
        for bad in [Packet::Front(0), Packet::Front(-1), Packet::Do(Ask::Close(0, 99)), Packet::Do(Ask::Close(9, 4))] {
            assert_eq!(Packet::parse(&bad.bytes()), None);
        }
        // Vùng 1 không cần quyền quản trị, vùng ngoài bảng bị bỏ.
        assert_eq!(Packet::parse(&Packet::Do(Ask::Zones(vec![1, 9])).bytes()), None);
        assert_eq!(hot_code(Hot::Type('a')), None);
        assert_eq!(hot_from(255), None);
        for code in 0..=255 {
            if let Some(hot) = hot_from(code) {
                assert_eq!(hot_code(hot), Some(code));
            }
        }
    }

    #[test]
    fn typed_letters_are_never_shortcuts() {
        for vk in 0..=255u8 {
            let plain = shortcut(vk, 0).flatten().is_some() || shortcut(vk, 0b100).flatten().is_some();
            assert_eq!(plain, matches!(vk, 0x2c | 0x70..=0x87), "phím {vk:#x} gõ một mình hay kèm Shift");
        }
    }

    #[test]
    fn own_pipe_disconnect() {
        let sid = crate::hooks::pipe::user().unwrap();
        let path = crate::hooks::pipe::test_name("keys");
        let mut server = pipe(&sid, &path).unwrap();
        assert!(pipe(&sid, &path).is_err());
        use std::os::windows::fs::OpenOptionsExt;
        let client = File::options()
            .read(true)
            .write(true)
            .custom_flags(FILE_FLAG_OVERLAPPED.0)
            .open(&path)
            .unwrap();
        let client = Arc::new(client);
        send(&client, &Packet::Want(Want::default()).bytes()).unwrap();
        assert_eq!(poll(&server, &mut [0; 32]).unwrap().and_then(Packet::parse), Some(Packet::Want(Want::default())));
        assert_eq!(poll(&server, &mut [0; 32]).unwrap(), None);
        let mut read = Codes::new(client.clone()).unwrap();
        assert_eq!(read.take().unwrap(), None);
        server.write_all(&[KEY, hot_code(Hot::Clips).unwrap()]).unwrap();
        server.write_all(&[KEY, hot_code(Hot::Win).unwrap()]).unwrap();
        // SAFETY: Sự kiện của lần đọc đang chờ.
        assert_eq!(unsafe { WaitForSingleObject(HANDLE(read.event.as_raw_handle()), 500) }, WAIT_OBJECT_0);
        assert_eq!(read.take().unwrap(), Some((KEY, hot_code(Hot::Clips).unwrap())));
        assert_eq!(read.take().unwrap(), Some((KEY, hot_code(Hot::Win).unwrap())));
        assert_eq!(read.take().unwrap(), None);
        server.write_all(&[9]).unwrap();
        assert!(read.take().is_err());
        assert_eq!(read.take().unwrap(), None);
        // Bỏ giữa lúc còn lần đọc đang chờ phải huỷ sạch, không treo.
        drop(read);
        // Việc được chuyển đi, còn nối thì chờ hết một nhịp sống, đứt thì thoát ngay.
        let (jobs, queue) = mpsc::sync_channel(1);
        send(&client, &Packet::Do(Ask::Close(5, 6)).bytes()).unwrap();
        let started = Instant::now();
        assert_eq!(listen(&server, std::process::id(), &jobs).unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() >= SILENCE);
        assert_eq!(queue.try_recv(), Ok(Ask::Close(5, 6)));
        drop(client);
        let started = Instant::now();
        assert_eq!(listen(&server, std::process::id(), &jobs).unwrap_err().kind(), io::ErrorKind::BrokenPipe);
        assert!(started.elapsed() < Duration::from_millis(500));
    }

    #[test]
    fn client_talks_until_told_to_stop() {
        use std::os::windows::fs::OpenOptionsExt;
        let path = crate::hooks::pipe::test_name("keys-link");
        let mut server = pipe(&crate::hooks::pipe::user().unwrap(), &path).unwrap();
        let file = File::options().read(true).write(true).custom_flags(FILE_FLAG_OVERLAPPED.0).open(&path).unwrap();
        // SAFETY: Đổi cách đọc của đầu nối vừa mở, giống `connect`.
        unsafe { SetNamedPipeHandleState(HANDLE(file.as_raw_handle()), Some(&PIPE_READMODE_MESSAGE), None, None).unwrap() };
        let want = Want { tab: true, ..Want::default() };
        let (tx, rx) = mpsc::channel();
        let (hot, hots) = mpsc::channel();
        let (up, ups) = mpsc::channel();
        let (id, ids) = mpsc::channel();
        let link = Link::default();
        let shared = link.clone();
        let health = UiHealth::new(0, 0);
        let hook = health.clone();
        let client = thread::spawn(move || {
            // SAFETY: Tạo hàng đợi tin và báo mã của chính luồng này.
            unsafe {
                let _ = PeekMessageW(&mut MSG::default(), None, 0, 0, PM_NOREMOVE);
                id.send(GetCurrentThreadId()).unwrap();
            }
            Talk {
                want, rx, health, link: shared, front: Foreground::default(),
                stop: Arc::default(), asks: VecDeque::new(), switching: false,
                hot: move |h| hot.send(h).unwrap(), status: move |ok| up.send(ok).unwrap(),
            }.talk(file)
        });
        let id = ids.recv().unwrap();
        let wait = Duration::from_secs(3);
        let next = || (0..600).find_map(|_| {
            thread::sleep(Duration::from_millis(5));
            poll(&server, &mut [0; 32]).unwrap().map(|b| Packet::parse(b).unwrap())
        });
        assert_eq!(next(), Some(Packet::Want(want)));
        assert!(link.lock().unwrap().is_some());
        // Cấu hình mới tới ngay, không chờ hết nhịp.
        tx.send(Msg::Want(Want::default())).unwrap();
        // SAFETY: Luồng còn chạy.
        unsafe { PostThreadMessageW(id, WM_APP, WPARAM(0), LPARAM(0)).unwrap() };
        assert_eq!(next(), Some(Packet::Want(Want::default())));
        // Nhờ việc: gửi sang, có kết quả thì bên gọi nhận được.
        let (reply, done) = mpsc::channel();
        tx.send(Msg::Ask(Ask::Zones(vec![2]), reply)).unwrap();
        // SAFETY: Luồng còn chạy.
        unsafe { PostThreadMessageW(id, WM_APP, WPARAM(0), LPARAM(0)).unwrap() };
        assert_eq!(next(), Some(Packet::Do(Ask::Zones(vec![2]))));
        server.write_all(&[DONE, 1]).unwrap();
        assert_eq!(done.recv_timeout(wait), Ok(true));
        let at = Instant::now();
        server.write_all(&[KEY_DOWN | hot_code(Hot::Clips).unwrap(), b'V']).unwrap();
        assert_eq!(hots.recv_timeout(wait), Ok(Hot::Clips));
        assert!(at.elapsed() < Duration::from_millis(100), "phím phải tới ngay");
        assert!(hook.admin_held(b'V'));
        server.write_all(&[KEY_UP, b'V']).unwrap();
        server.write_all(&[KEY, hot_code(Hot::Win).unwrap()]).unwrap();
        assert_eq!(hots.recv_timeout(wait), Ok(Hot::Win));
        assert!(!hook.admin_held(b'V'));
        assert_eq!(ups.recv_timeout(wait), Ok(true));
        // SAFETY: Luồng còn chạy.
        unsafe { PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0)).unwrap() };
        assert!(client.join().unwrap().unwrap());
    }

    #[test]
    fn pipe_acl() {
        assert_eq!(
            acl("S-1-5-21-1"),
            "D:P(A;;GRGW;;;S-1-5-21-1)S:(ML;;NW;;;ME)"
        );
    }
}
