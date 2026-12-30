//! Một lần runas cho từng tab. Không dùng đường lệnh của trợ thủ thường trực.
use super::{Connection, Input, Session, Size, pty::Pty};
use crate::{clean, elevation};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
};
use windows::{
    Win32::{
        Foundation::*,
        Security::{Authorization::*, *},
        Storage::FileSystem::*,
        System::{
            Com::CoCreateGuid, Pipes::*, SystemInformation::GetSystemDirectoryW, Threading::*,
        },
    },
    core::{HSTRING, PWSTR, Result, w},
};

const BLOCK: usize = 64 * 1024;
const SHELLS: [&str; 4] = ["powershell", "cmd", "git-bash", "wsl"];

fn handle(f: &impl AsRawHandle) -> HANDLE {
    HANDLE(f.as_raw_handle())
}

fn peer(file: &File, client: bool, expected: u32) -> Result<()> {
    let mut pid = 0;
    // SAFETY: Chỉ hỏi PID của đầu đối diện trên chính kết nối đang giữ.
    unsafe {
        if client {
            GetNamedPipeClientProcessId(handle(file), &mut pid)?;
        } else {
            GetNamedPipeServerProcessId(handle(file), &mut pid)?;
        }
    }
    if pid == 0 || pid != expected {
        return Err(E_ACCESSDENIED.into());
    }
    Ok(())
}

fn path(id: &str, kind: &str) -> Result<String> {
    if id.len() != 32 || !id.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(E_INVALIDARG.into());
    }
    Ok(format!(r"\\.\pipe\Pilune-Term-{id}-{kind}"))
}
fn event(id: &str, kind: &str) -> HSTRING {
    HSTRING::from(format!(r"Local\Pilune-Term-{id}-{kind}"))
}

pub(super) struct Stop(OwnedHandle);
impl Drop for Stop {
    fn drop(&mut self) {
        // SAFETY: Đánh thức cả khi luồng ghi đang kẹt trong một lần dán lớn.
        unsafe {
            let _ = SetEvent(handle(&self.0));
        }
    }
}

struct Server {
    id: String,
    input: File,
    output: File,
    ready: OwnedHandle,
    stop: Stop,
}

impl Server {
    fn new() -> Result<Self> {
        // SAFETY: Windows cấp descriptor cho cả hai ống và sự kiện. Giải phóng sau khi tạo.
        unsafe {
            let id = format!("{:032x}", CoCreateGuid()?.to_u128());
            let mut sd = PSECURITY_DESCRIPTOR::default();
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                w!("D:P(A;;GA;;;OW)(A;;GA;;;BA)"),
                SDDL_REVISION_1,
                &mut sd,
                None,
            )?;
            let sa = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd.0,
                ..Default::default()
            };
            let pipe = |kind| -> Result<File> {
                let h = CreateNamedPipeW(
                    &HSTRING::from(path(&id, kind)?),
                    PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                    PIPE_REJECT_REMOTE_CLIENTS,
                    1,
                    BLOCK as u32,
                    BLOCK as u32,
                    0,
                    Some(&sa),
                );
                if h.is_invalid() {
                    return Err(windows::core::Error::from_thread());
                }
                Ok(File::from_raw_handle(h.0))
            };
            let signal = |kind| -> Result<OwnedHandle> {
                let h = OwnedHandle::from_raw_handle(
                    CreateEventW(Some(&sa), true, false, &event(&id, kind))?.0,
                );
                if GetLastError() == ERROR_ALREADY_EXISTS {
                    return Err(E_ACCESSDENIED.into());
                }
                Ok(h)
            };
            let result = (|| {
                Ok(Self {
                    input: pipe("in")?,
                    output: pipe("out")?,
                    ready: signal("ready")?,
                    stop: Stop(signal("stop")?),
                    id: id.clone(),
                })
            })();
            let _ = LocalFree(Some(HLOCAL(sd.0)));
            result
        }
    }
    fn verify(&self, process: HANDLE) -> Result<()> {
        // SAFETY: Giữ handle tiến trình từ lúc khởi chạy đến sau khi kiểm cả hai PID.
        let pid = unsafe {
            if WaitForMultipleObjects(&[handle(&self.ready), process], false, 15000)
                != WAIT_OBJECT_0
            {
                return Err(E_FAIL.into());
            }
            GetProcessId(process)
        };
        peer(&self.input, true, pid)?;
        peer(&self.output, true, pid)
    }
    fn attach(
        mut self,
        shell: &str,
        dir: &str,
        size: Size,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Session> {
        let shell = if shell.is_empty() {
            "powershell"
        } else {
            shell
        };
        let code = SHELLS
            .iter()
            .position(|&s| s == shell)
            .ok_or(E_INVALIDARG)?;
        if dir.len() > BLOCK {
            return Err(E_INVALIDARG.into());
        }
        self.input.write_all(&[code as u8])?;
        self.input.write_all(&dimensions(size)?)?;
        self.input.write_all(&(dir.len() as u32).to_le_bytes())?;
        self.input.write_all(dir.as_bytes())?;
        let mut ack = [0];
        self.output.read_exact(&mut ack)?;
        if ack != [1] {
            return Err(E_FAIL.into());
        }
        Session::attach(
            Connection::Admin { _stop: self.stop },
            self.output,
            move |msg| send(&mut self.input, msg),
            size,
            wake,
        )
    }
}

impl Session {
    pub fn admin(
        shell: &str,
        dir: &str,
        size: Size,
        wake: impl Fn() + Send + Sync + 'static,
        cancelled: impl Fn() -> bool,
    ) -> Result<Self> {
        // SAFETY: Handle giả của tiến trình hiện tại không cần đóng.
        match elevation::higher(unsafe { GetCurrentProcess() }) {
            Some(false) => {}
            // Máy tắt hẳn UAC thì Pilune vốn đã có quyền quản trị, mở thẳng.
            Some(true) => return Self::open(&super::shell(shell).ok_or(E_FAIL)?, dir, size, wake),
            None => return Err(E_ACCESSDENIED.into()),
        }
        if cancelled() {
            return Err(ERROR_CANCELLED.to_hresult().into());
        }
        let server = Server::new()?;
        let args = format!("--terminal {} {}", server.id, std::process::id());
        let process = clean::launch(&clean::helper()?, &args)?;
        if process.is_invalid() {
            return Err(E_FAIL.into());
        }
        // SAFETY: launch chuyển quyền sở hữu handle cho bên gọi.
        let process = unsafe { OwnedHandle::from_raw_handle(process.0) };
        server.verify(handle(&process))?;
        // Người dùng có thể đã đóng tab trong lúc Windows đang hỏi quyền.
        if cancelled() {
            return Err(ERROR_CANCELLED.to_hresult().into());
        }
        server.attach(shell, dir, size, wake)
    }
}

pub(super) fn dimensions(Size(x, y): Size) -> io::Result<[u8; 4]> {
    if !(2..=2048).contains(&x) || !(1..=1024).contains(&y) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let [a, b] = (x as u16).to_le_bytes();
    let [c, d] = (y as u16).to_le_bytes();
    Ok([a, b, c, d])
}

fn send(f: &mut File, msg: Input) -> io::Result<()> {
    match msg {
        Input::Data(s) => {
            for bytes in s.as_bytes().chunks(BLOCK) {
                f.write_all(&[1])?;
                f.write_all(&(bytes.len() as u32).to_le_bytes())?;
                f.write_all(bytes)?;
            }
        }
        Input::Resize(size) => {
            f.write_all(&[2])?;
            f.write_all(&dimensions(size)?)?;
        }
        Input::Timer => {}
    }
    Ok(())
}

fn read<const N: usize>(f: &mut impl Read) -> io::Result<[u8; N]> {
    let mut b = [0; N];
    f.read_exact(&mut b)?;
    Ok(b)
}
fn size(f: &mut impl Read) -> io::Result<Size> {
    let s = Size(
        u16::from_le_bytes(read(f)?) as usize,
        u16::from_le_bytes(read(f)?) as usize,
    );
    dimensions(s)?;
    Ok(s)
}
fn block<'a>(f: &mut impl Read, buf: &'a mut [u8]) -> io::Result<&'a [u8]> {
    let n = u32::from_le_bytes(read(f)?) as usize;
    let out = buf.get_mut(..n).ok_or(io::ErrorKind::InvalidData)?;
    f.read_exact(out)?;
    Ok(out)
}

fn command(code: u8) -> Result<String> {
    let mut buf = [0; 32768];
    // SAFETY: Windows ghi đường dẫn thư mục hệ thống vào vùng UTF-16 đã cấp.
    let n = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    if n == 0 || n >= buf.len() {
        return Err(E_FAIL.into());
    }
    let system = PathBuf::from(String::from_utf16_lossy(&buf[..n]));
    let protected = |name: &str| clean::checked_path(clean::program_files()?.join(name));
    let (exe, args) = match SHELLS.get(code as usize).copied() {
        Some("powershell") => (
            protected(r"PowerShell\7\pwsh.exe")
                .unwrap_or_else(|_| system.join(r"WindowsPowerShell\v1.0\powershell.exe")),
            " -NoLogo",
        ),
        Some("cmd") => (system.join("cmd.exe"), " /d"),
        Some("git-bash") => (protected(r"Git\bin\bash.exe")?, " -i"),
        Some("wsl") => (system.join("wsl.exe"), ""),
        _ => return Err(E_INVALIDARG.into()),
    };
    Ok(format!("\"{}\"{args}", exe.display()))
}

fn open_parent(pid: u32) -> Result<OwnedHandle> {
    // SAFETY: Chỉ mở để kiểm tra danh tính và chờ tiến trình kết thúc.
    unsafe {
        Ok(OwnedHandle::from_raw_handle(
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                false,
                pid,
            )?
            .0,
        ))
    }
}

/// Điểm vào riêng của pilune-clean --terminal. Không nhận lệnh từ --serve.
pub fn serve_admin(id: &str, pid: &str) -> Result<()> {
    let pid = pid.parse::<u32>().map_err(|_| E_INVALIDARG)?;
    let parent = open_parent(pid)?;
    let mut buf = [0; 32768];
    let mut len = buf.len() as u32;
    // SAFETY: Handle tiến trình còn sống và bộ đệm chứa đủ len mã UTF-16.
    unsafe {
        if elevation::higher(GetCurrentProcess()) != Some(true)
            || elevation::higher(handle(&parent)) != Some(false)
        {
            return Err(E_ACCESSDENIED.into());
        }
        QueryFullProcessImageNameW(
            handle(&parent),
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )?;
    }
    let app = std::env::current_exe()?.with_file_name("tasba.exe");
    if !String::from_utf16_lossy(&buf[..len as usize]).eq_ignore_ascii_case(&app.to_string_lossy())
    {
        return Err(E_ACCESSDENIED.into());
    }
    serve(id, pid, parent)
}

fn serve(id: &str, pid: u32, parent: OwnedHandle) -> Result<()> {
    let connect = |kind| -> Result<File> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags((SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION).0)
            .open(path(id, kind)?)?;
        peer(&file, false, pid)?;
        Ok(file)
    };
    let mut input = connect("in")?;
    let mut output = connect("out")?;
    // SAFETY: Tên sự kiện chứa mã đã kiểm tra. Chỉ lấy quyền báo sẵn sàng và chờ đóng.
    let stop = unsafe {
        let stop = OwnedHandle::from_raw_handle(
            OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, false, &event(id, "stop"))?.0,
        );
        let ready = OwnedHandle::from_raw_handle(
            OpenEventW(EVENT_MODIFY_STATE, false, &event(id, "ready"))?.0,
        );
        SetEvent(handle(&ready))?;
        stop
    };
    let cmd = command(read::<1>(&mut input)?[0])?;
    let dims = size(&mut input)?;
    let mut buf = vec![0; BLOCK];
    let dir = std::str::from_utf8(block(&mut input, &mut buf)?).map_err(|_| E_INVALIDARG)?;
    if !dir.is_empty()
        && (!matches!(Path::new(dir).components().next(),
        Some(std::path::Component::Prefix(p)) if matches!(p.kind(), std::path::Prefix::Disk(_)))
            || !Path::new(dir).is_absolute()
            || dir.contains('\0'))
    {
        return Err(E_INVALIDARG.into());
    }
    let (pty, mut reader, mut writer) = Pty::start(&cmd, dir, dims, true)?;
    output.write_all(&[1])?;
    let (job, console) = pty.split();
    let out = std::thread::Builder::new().name("pty-output".into()).spawn(move || io::copy(&mut reader, &mut output))?;
    let incoming = std::thread::Builder::new().name("pty-input".into()).spawn(move || -> Result<()> {
        loop {
            match read::<1>(&mut input)?[0] {
                1 => writer.write_all(block(&mut input, &mut buf)?)?,
                2 => console.resize(size(&mut input)?)?,
                _ => return Err(E_INVALIDARG.into()),
            }
        }
    })?;
    // SAFETY: Chờ chặn trên bốn handle đang sống. Luồng chính giữ job để luôn
    // dừng được cả cây tiến trình, kể cả khi vỏ không còn đọc dữ liệu dán.
    let done = unsafe {
        WaitForMultipleObjects(
            &[
                handle(&stop),
                handle(&parent),
                handle(&out),
                handle(&incoming),
            ],
            false,
            INFINITE,
        )
    };
    drop(job);
    if done == WAIT_FAILED {
        return Err(E_FAIL.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        process::{Child, Command, Stdio},
        sync::mpsc,
        time::{Duration, Instant},
    };
    use windows::Win32::System::{Console::*, Diagnostics::ToolHelp::*};

    const TEST: &str = "PILUNE_TERM_PEER";
    const MB: usize = 1024 * 1024;

    #[test]
    fn fake_peer() {
        let Ok(id) = std::env::var(TEST) else { return };
        let pid = std::env::var("PILUNE_TERM_PID").unwrap().parse().unwrap();
        let pid = if pid == 0 { std::process::id() } else { pid };
        let result = serve(&id, pid, open_parent(pid).unwrap());
        assert_eq!(
            result.is_ok(),
            std::env::var_os("PILUNE_TERM_REJECT").is_none()
        );
    }

    fn launch(server: &Server, id: &str, pid: u32, reject: bool) -> Child {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "term::admin::tests::fake_peer"])
            .env(TEST, id)
            .env("PILUNE_TERM_PID", pid.to_string())
            .stdout(Stdio::null());
        if reject {
            cmd.env("PILUNE_TERM_REJECT", "1");
        }
        let child = cmd.spawn().unwrap();
        if id == server.id && pid == std::process::id() {
            server.verify(handle(&child)).unwrap();
            assert!(peer(&server.output, true, pid).is_err());
        }
        child
    }
    fn wait(mut child: Child) {
        // SAFETY: Chờ có hạn trên handle do chính test tạo.
        let result = unsafe { WaitForSingleObject(handle(&child), 10000) };
        if result != WAIT_OBJECT_0 {
            let _ = child.kill();
        }
        assert!(child.wait().unwrap().success());
        assert_eq!(result, WAIT_OBJECT_0);
    }
    fn shell_process(parent: u32) -> OwnedHandle {
        // SAFETY: Snapshot chỉ đọc, tìm đúng cmd con của tiến trình thử vừa tạo.
        unsafe {
            let snap =
                windows::core::Owned::new(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).unwrap());
            let mut e = PROCESSENTRY32W {
                dwSize: size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            Process32FirstW(*snap, &mut e).unwrap();
            loop {
                if e.th32ParentProcessID == parent
                    && String::from_utf16_lossy(&e.szExeFile)
                        .to_lowercase()
                        .starts_with("cmd.exe\0")
                {
                    return open_parent(e.th32ProcessID).unwrap();
                }
                Process32NextW(*snap, &mut e).unwrap();
            }
        }
    }

    #[test]
    fn rejects_invalid_peers_and_frames() {
        let pid = std::process::id();
        let s = Server::new().unwrap();
        assert!(path("../bad", "in").is_err());
        assert!(path(&"g".repeat(32), "out").is_err());
        wait(launch(&s, &"0".repeat(32), pid, true));
        wait(launch(&s, &s.id, 0, true));
        for header in [
            vec![99],
            vec![1, 0, 0, 1, 0],
            vec![1, 80, 0, 24, 0, 1, 0, 1, 0],
        ] {
            let mut s = Server::new().unwrap();
            let child = launch(&s, &s.id, pid, true);
            s.input.write_all(&header).unwrap();
            wait(child);
        }
        assert!(dimensions(Size(2049, 1)).is_err());
        assert!(dimensions(Size(80, 1025)).is_err());
    }

    #[test]
    fn oversized_data_closes_session() {
        let mut s = Server::new().unwrap();
        let child = launch(&s, &s.id, std::process::id(), false);
        s.input.write_all(&[1, 80, 0, 24, 0, 0, 0, 0, 0]).unwrap();
        assert_eq!(read::<1>(&mut s.output).unwrap(), [1]);
        // Chỉ gửi đầu khung. Trợ thủ phải từ chối trước khi cấp phát hoặc đọc thân.
        s.input.write_all(&[1, 1, 0, 1, 0]).unwrap();
        wait(child);
    }

    #[test]
    fn dropping_tab_stops_helper_and_shell() {
        let s = Server::new().unwrap();
        let child = launch(&s, &s.id, std::process::id(), false);
        let session = s.attach("cmd", "", Size(80, 24), || {}).unwrap();
        let shell = shell_process(child.id());
        session.write("x".repeat(MB));
        drop(session);
        wait(child);
        // SAFETY: Chỉ chờ cmd con đã nhận diện của bài thử này.
        unsafe {
            assert_eq!(WaitForSingleObject(handle(&shell), 5000), WAIT_OBJECT_0);
        }
    }

    #[test]
    fn broken_pipe_kills_shell() {
        let mut s = Server::new().unwrap();
        let child = launch(&s, &s.id, std::process::id(), false);
        s.input.write_all(&[1, 80, 0, 24, 0, 0, 0, 0, 0]).unwrap();
        assert_eq!(read::<1>(&mut s.output).unwrap(), [1]);
        let shell = shell_process(child.id());
        // SAFETY: Giữ handle chỉ để xác minh đúng tiến trình con đã dừng.
        unsafe {
            assert_eq!(WaitForSingleObject(handle(&shell), 0), WAIT_TIMEOUT);
        }
        drop(s.input);
        wait(child);
        // SAFETY: Cùng handle đã giữ từ trước khi ngắt ống.
        unsafe {
            assert_eq!(WaitForSingleObject(handle(&shell), 5000), WAIT_OBJECT_0);
        }
    }

    #[test]
    fn sink() {
        if std::env::var_os("PILUNE_TERM_SINK").is_none() {
            return;
        }
        let mut info = CONSOLE_SCREEN_BUFFER_INFO::default();
        // SAFETY: Chỉ dùng console riêng của bài thử con, tắt echo để đo đúng số byte nhận.
        unsafe {
            GetConsoleScreenBufferInfo(GetStdHandle(STD_OUTPUT_HANDLE).unwrap(), &mut info)
                .unwrap();
            SetConsoleMode(GetStdHandle(STD_INPUT_HANDLE).unwrap(), CONSOLE_MODE(0)).unwrap();
        }
        println!("\nSINK-{}-{}", info.dwSize.X, info.dwSize.Y);
        let mut data = vec![0; MB];
        io::stdin().read_exact(&mut data).unwrap();
        assert!(data.iter().all(|&b| b == b'x'));
        println!("PASTE-OK");
    }

    #[test]
    fn roundtrip() {
        let s = Server::new().unwrap();
        let child = launch(&s, &s.id, std::process::id(), false);
        let (tx, rx) = mpsc::channel();
        let session = s
            .attach("cmd", "", Size(80, 24), move || {
                let _ = tx.send(());
            })
            .unwrap();
        let until = |needle: &str| {
            let end = Instant::now() + Duration::from_secs(60);
            loop {
                rx.recv_timeout(end.saturating_duration_since(Instant::now()))
                    .expect(needle);
                let s = session.screen.lock().unwrap();
                if needle.is_empty() && s.closed
                    || !needle.is_empty() && (0..24).any(|y| s.line(y).trim() == needle)
                {
                    break;
                }
                assert!(!s.closed, "{needle}");
            }
        };
        session.write("echo PILUNE-OK\r".into());
        until("PILUNE-OK");
        session.resize(Size(97, 24)).unwrap();
        session.write(format!(
            "set PILUNE_TERM_SINK=1&& \"{}\" --exact term::admin::tests::sink --nocapture\r",
            std::env::current_exe().unwrap().display()
        ));
        until("SINK-97-24");
        session.write("x".repeat(MB));
        until("PASTE-OK");
        session.write("exit\r".into());
        until("");
        wait(child);
    }
}
