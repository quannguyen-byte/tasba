use super::Size;
use std::{
    io::{PipeReader, PipeWriter, pipe},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
};
use windows::{
    Win32::{
        Foundation::HANDLE,
        Security::{TOKEN_DUPLICATE, TOKEN_QUERY},
        System::{Console::*, Environment::*, JobObjects::*, Threading::*},
    },
    core::{Owned, PCWSTR, PWSTR, Result},
};

pub struct Pty {
    job: OwnedHandle,
    console: Console,
}
pub(super) struct Console {
    console: std::sync::Arc<std::sync::Mutex<Option<Owned<HPCON>>>>,
}
impl Size {
    fn coord(self) -> COORD {
        COORD {
            X: self.0 as i16,
            Y: self.1 as i16,
        }
    }
}
impl Console {
    pub fn resize(&self, size: Size) -> Result<()> {
        // SAFETY: Phiên giữ console sống suốt lời gọi.
        unsafe {
            if let Some(c) = self.console.lock().unwrap().as_ref() {
                ResizePseudoConsole(**c, size.coord())?;
            }
            Ok(())
        }
    }
}
impl Pty {
    pub(super) fn split(self) -> (OwnedHandle, Console) {
        (self.job, self.console)
    }
    pub fn resize(&self, size: Size) -> Result<()> {
        self.console.resize(size)
    }
    pub fn open(cmd: &str, dir: &str, size: Size) -> Result<(Self, PipeReader, PipeWriter)> {
        Self::start(cmd, dir, size, false)
    }
    pub(super) fn start(
        cmd: &str,
        dir: &str,
        size: Size,
        user_env: bool,
    ) -> Result<(Self, PipeReader, PipeWriter)> {
        let (input, writer) = pipe()?;
        let (reader, output) = pipe()?;
        let mut cmd: Vec<_> = cmd.encode_utf16().chain([0]).collect();
        let cwd: Vec<_> = dir.encode_utf16().chain([0]).collect();
        let dir = if dir.is_empty() {
            PCWSTR::null()
        } else {
            PCWSTR(cwd.as_ptr())
        };
        // SAFETY: Hai ống và chuỗi kết thúc NUL còn sống khi tạo tiến trình. Danh sách
        // thuộc tính được cấp theo số byte Windows trả về và huỷ trước vùng nhớ đệm.
        unsafe {
            let console = Owned::new(CreatePseudoConsole(
                size.coord(),
                HANDLE(input.as_raw_handle()),
                HANDLE(output.as_raw_handle()),
                0,
            )?);
            let job = OwnedHandle::from_raw_handle(CreateJobObjectW(None, None)?.0);
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let handle = HANDLE(job.as_raw_handle());
            SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size_of_val(&info) as u32,
            )?;
            let mut n = 0;
            let _ = InitializeProcThreadAttributeList(None, 2, None, &mut n);
            let mut data = vec![0usize; n.div_ceil(size_of::<usize>())];
            let list = LPPROC_THREAD_ATTRIBUTE_LIST(data.as_mut_ptr().cast());
            InitializeProcThreadAttributeList(Some(list), 2, None, &mut n)?;
            let list = Owned::new(list);
            UpdateProcThreadAttribute(
                *list,
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                Some(console.0 as _),
                size_of::<HPCON>(),
                None,
                None,
            )?;
            UpdateProcThreadAttribute(
                *list,
                0,
                PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
                Some((&raw const handle).cast()),
                size_of::<HANDLE>(),
                None,
                None,
            )?;
            let mut start = STARTUPINFOEXW::default();
            start.StartupInfo.cb = size_of_val(&start) as u32;
            start.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            start.lpAttributeList = *list;
            let mut pi = PROCESS_INFORMATION::default();
            // Trợ thủ đã cô lập môi trường. Chỉ cấp bảng biến của token hiện tại cho vỏ.
            let mut env = std::ptr::null_mut();
            if user_env {
                let mut token = HANDLE::default();
                OpenProcessToken(
                    GetCurrentProcess(),
                    TOKEN_QUERY | TOKEN_DUPLICATE,
                    &mut token,
                )?;
                let token = Owned::new(token);
                CreateEnvironmentBlock(&mut env, Some(*token), false)?;
            }
            let created = CreateProcessW(
                None,
                Some(PWSTR(cmd.as_mut_ptr())),
                None,
                None,
                false,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                user_env.then_some(env.cast_const()),
                dir,
                &start.StartupInfo,
                &mut pi,
            );
            if user_env {
                let _ = DestroyEnvironmentBlock(env);
            }
            created?;
            drop(Owned::new(pi.hThread));
            let process = OwnedHandle::from_raw_handle(pi.hProcess.0);
            let console = std::sync::Arc::new(std::sync::Mutex::new(Some(console)));
            let end = console.clone();
            std::thread::Builder::new().name("pty-wait".into()).spawn(move || {
                WaitForSingleObject(HANDLE(process.as_raw_handle()), INFINITE);
                let owned = end.lock().unwrap().take();
                drop(owned);
            })?;
            Ok((
                Self {
                    job,
                    console: Console { console },
                },
                reader,
                writer,
            ))
        }
    }
}
