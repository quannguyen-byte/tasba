mod admin;
pub use admin::serve_admin;
mod pty;
mod screen;
pub use screen::*;
use std::{
    io::{Read, Write},
    sync::{
        Arc, Mutex,
        mpsc::{self, Sender},
    },
};
#[cfg(test)]
use vt::grid::Dimensions;
use windows::core::Result;

pub fn shell(name: &str) -> Option<String> {
    use std::path::PathBuf;
    let system = || Some(PathBuf::from(std::env::var_os("SystemRoot")?).join("System32"));
    let (path, args) = match name {
        "" => (crate::repos::find_powershell()?, " -NoLogo"),
        "cmd" => (system()?.join("cmd.exe"), ""),
        "git-bash" => {
            let path = crate::repos::find_in_path("git", &["exe"])
                .and_then(|p| Some(p.parent()?.parent()?.join("bin/bash.exe")))
                .filter(|p| p.is_file())
                .or_else(|| {
                    Some(PathBuf::from(std::env::var_os("ProgramFiles")?).join("Git/bin/bash.exe"))
                })?;
            (path, " -i")
        }
        "wsl" => {
            crate::status::read_reg_string(
                windows::Win32::System::Registry::HKEY_CURRENT_USER,
                r"Software\Microsoft\Windows\CurrentVersion\Lxss",
                "DefaultDistribution",
            )?;
            (system()?.join("wsl.exe"), "")
        }
        _ => return None,
    };
    path.is_file()
        .then(|| format!("\"{}\"{args}", path.display()))
}

enum Input {
    Data(String),
    Resize(Size),
    Timer,
}

enum Connection {
    Local(pty::Pty),
    Admin { _stop: admin::Stop },
}

pub struct Session {
    pub screen: Arc<Mutex<Screen>>,
    writer: Sender<Input>,
    connection: Connection,
}
impl Session {
    pub fn open(
        cmd: &str,
        dir: &str,
        size: Size,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self> {
        let (pty, output, mut input) = pty::Pty::open(cmd, dir, size)?;
        Self::attach(
            Connection::Local(pty),
            output,
            move |msg| {
                if let Input::Data(s) = msg {
                    input.write_all(s.as_bytes())?;
                }
                Ok(())
            },
            size,
            wake,
        )
    }
    fn attach(
        connection: Connection,
        mut output: impl Read + Send + 'static,
        mut write: impl FnMut(Input) -> std::io::Result<()> + Send + 'static,
        size: Size,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self> {
        let (writer, rx) = mpsc::channel();
        let screen = Arc::new(Mutex::new(Screen::new(size)));
        let wake = Arc::new(wake);
        let output_state = screen.clone();
        let notify = wake.clone();
        // Dùng luồng ghi để canh hạn đồng bộ, không tạo luồng theo từng mã 2026.
        std::thread::Builder::new().name("pty-write".into()).spawn(move || {
            loop {
                let deadline = output_state
                    .lock()
                    .unwrap()
                    .parser
                    .sync_timeout()
                    .sync_timeout();
                let msg = if let Some(end) = deadline {
                    match rx.recv_timeout(end.saturating_duration_since(std::time::Instant::now()))
                    {
                        Ok(data) => data,
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            let mut s = output_state.lock().unwrap();
                            if s.parser.sync_timeout().sync_timeout() == Some(end) {
                                let Screen { parser, term, .. } = &mut *s;
                                parser.stop_sync(term);
                                drop(s);
                                notify();
                            }
                            continue;
                        }
                    }
                } else if let Ok(data) = rx.recv() {
                    data
                } else {
                    break;
                };
                if write(msg).is_err() {
                    break;
                }
            }
        })?;
        let t = screen.clone();
        let tx = writer.clone();
        std::thread::Builder::new().name("pty-read".into()).spawn(move || {
            let mut buf = [0; 32768];
            let mut timer = None;
            while let Ok(n) = output.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let mut s = t.lock().unwrap();
                let reply = s.feed(&buf[..n]);
                let deadline = s.parser.sync_timeout().sync_timeout();
                drop(s);
                if !reply.is_empty() {
                    let _ = tx.send(Input::Data(reply));
                }
                if deadline.is_none() {
                    wake();
                } else if timer != deadline {
                    let _ = tx.send(Input::Timer);
                }
                timer = deadline;
            }
            t.lock().unwrap().closed = true;
            wake();
        })?;
        Ok(Self {
            screen,
            writer,
            connection,
        })
    }
    pub fn resize(&self, size: Size) -> Result<()> {
        match &self.connection {
            Connection::Local(pty) => pty.resize(size)?,
            Connection::Admin { .. } => {
                admin::dimensions(size)?;
                self.writer
                    .send(Input::Resize(size))
                    .map_err(|_| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))?;
            }
        }
        self.screen.lock().unwrap().term.resize(size);
        Ok(())
    }
    pub fn write(&self, s: String) {
        let _ = self.writer.send(Input::Data(s));
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn real_echo() {
        let (tx, rx) = std::sync::mpsc::channel();
        let p = Session::open("cmd.exe /d /c echo pilune9", "", Size(80, 24), move || {
            let _ = tx.send(());
        })
        .unwrap();
        loop {
            rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
            let t = p.screen.lock().unwrap();
            if t.closed {
                assert!(t.line(0).contains("pilune9"));
                break;
            }
        }
    }
    #[test]
    fn resize_and_close() {
        let p = Session::open("cmd.exe /d /q", "", Size(80, 24), || {}).unwrap();
        p.resize(Size(90, 30)).unwrap();
        assert_eq!(p.screen.lock().unwrap().term.columns(), 90);
    }
    #[test]
    fn notifications_and_write_only_clipboard() {
        let mut s = Screen::new(Size(80, 24));
        for seq in [
            "\x07",
            "\x1b]777;notify;x\x07",
            "\x1b]9;x\x07",
            "\x1b]99;;x\x07",
            "\x1b]7501;x\x07",
        ] {
            s.feed(seq.as_bytes());
            assert_eq!(s.state.take(), Some(State::Wait));
        }
        assert!(s.feed(b"\x1b]52;c;?\x07").is_empty());
        s.feed(b"\x1b]52;c;YQ==\x07");
        assert_eq!(s.clipboard.as_deref(), Some("a"));
        s.feed(b"\x1b]0;bad\x18\x1b]2;");
        s.feed(&[b'a'; 100]);
        s.feed(b"\x1b\\");
        assert_eq!(s.title.len(), 64);
        s.feed(b"\x1b[?2026hsecret");
        assert!(!s.line(0).contains("secret"));
        s.feed(b"\x1b[?2026l");
        assert!(s.line(0).contains("secret"));
    }

    #[test]
    fn bounded() {
        let mut t = Screen::new(Size(80, 24));
        t.feed(b"\x1b]0;");
        t.feed(&vec![b'a'; 100000]);
        t.feed("\x07Việt e\u{301}\x1b]9;4;1;10\x07".as_bytes());
        assert_eq!(t.title, "");
        assert!(t.line(0).contains("Việt e\u{301}"));
        assert_eq!(t.state, Some(State::Busy));
    }
}
