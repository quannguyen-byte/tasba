//! Bộ phát bìa album động tách sang tiến trình phụ (`pilune.exe --motion-cover`).
//!
//! Tiến trình phụ nạp Media Foundation theo yêu cầu, giải mã H.264 bằng CPU, đưa hình ra swap chain
//! của WARP rồi gửi handle swap chain qua `stdout`. Tiến trình chính
//! dùng `DuplicateHandle` + `ICompositorInterop::CreateCompositionSurfaceForHandle` tạo
//! `CompositionSurfaceBrush`, không nạp bất kỳ DLL Media Foundation nào vào tiến trình chính.

use std::ffi::c_void;
use std::io::{self, BufRead, BufReader, Write};
use std::mem::{ManuallyDrop, size_of};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitCode, Stdio};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use windows::UI::Composition::{
    CompositionBitmapInterpolationMode, CompositionStretch, CompositionSurfaceBrush, Compositor,
    ICompositionSurface,
};
use windows::Win32::Foundation::{
    DUPLICATE_SAME_ACCESS, DuplicateHandle, E_FAIL, HANDLE, HMODULE,
};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device,
    ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::DirectComposition::DCompositionCreateSurfaceHandle;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_PRESENT, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
    DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIDevice, IDXGIFactoryMedia, IDXGISwapChain1,
};
use windows::Win32::Media::MediaFoundation::{
    CLSID_MSH264DecoderMFT, CODECAPI_AVDecNumWorkerThreads, CODECAPI_AVDecVideoAcceleration_H264,
    ICodecAPI, IMFMediaBuffer, IMFSample, IMFSourceReader, IMFTransform, MF_E_BUFFERTOOSMALL,
    MF_E_END_OF_STREAM, MF_E_INVALIDMEDIATYPE, MF_E_TRANSFORM_NEED_MORE_INPUT,
    MF_E_TRANSFORM_STREAM_CHANGE, MF_LOW_LATENCY, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_SUBTYPE,
    MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_SOURCE_READERF_ENDOFSTREAM, MFSTARTUP_LITE,
    MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_OUTPUT_DATA_BUFFER, MFVideoFormat_NV12,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::System::WinRT::Composition::ICompositorInterop;
use windows::core::{GUID, HRESULT, HSTRING, Interface, PCWSTR, s, w};

/// Đối số để `pilune.exe` chạy làm tiến trình phụ giải mã bìa động.
pub const WORKER_ARG: &str = "--motion-cover";

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const GUARD_PID_ENV: &str = "PILUNE_GUARD_PID";

/// Bộ phát bìa động chạy ngoài tiến trình chính qua `pilune.exe --motion-cover`.
pub struct ArtPlayer {
    child: Child,
    _job: Option<OwnedHandle>,
    stdin: Option<ChildStdin>,
    path: PathBuf,
    playing: bool,
    seq: u64,
    pending: Arc<Mutex<Option<(u64, OwnedHandle, bool)>>>,
    portrait: bool,
    failed: Arc<AtomicBool>,
    last_error: Arc<Mutex<Option<String>>>,
    last_stat: Arc<Mutex<Option<String>>>,
    surface: Option<ICompositionSurface>,
    brush: Option<CompositionSurfaceBrush>,
}

impl ArtPlayer {
    /// Khởi chạy tiến trình phụ và yêu cầu mở `path`. Khi có khung đầu tiên (hoặc lỗi),
    /// gọi `on_state` để luồng giao diện gọi [`Self::poll_ready`].
    pub fn open(
        path: &Path,
        playing: bool,
        on_state: impl Fn() + Send + Sync + 'static,
    ) -> windows::core::Result<Self> {
        Self::spawn(Some(path), playing, on_state)
    }

    /// Khởi tạo D3D và Media Foundation trong lúc chờ tải MP4. Chưa mở nguồn nào.
    pub fn prepare(on_state: impl Fn() + Send + Sync + 'static) -> windows::core::Result<Self> {
        Self::spawn(None, false, on_state)
    }

    fn spawn(
        path: Option<&Path>,
        playing: bool,
        on_state: impl Fn() + Send + Sync + 'static,
    ) -> windows::core::Result<Self> {
        let exe = std::env::current_exe().map_err(|e| {
            windows::core::Error::new(HRESULT(0x8000_4005u32 as i32), format!("current_exe: {e}"))
        })?;
        let mut cmd = Command::new(exe);
        #[cfg(test)]
        if path.is_none() {
            cmd.args(["--ignored", "--nocapture", "artwork::tests::decoder_probe_child"])
                .env("PILUNE_TEST_ART_CHILD", "1");
        } else {
            cmd.arg(WORKER_ARG);
        }
        #[cfg(not(test))]
        cmd.arg(WORKER_ARG);
        if let Some(path) = path {
            cmd.arg(u8::from(playing).to_string()).arg(path);
        }
        let mut child = cmd
            .env_remove(GUARD_PID_ENV)
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| {
                windows::core::Error::new(
                    HRESULT(0x8000_4005u32 as i32),
                    format!("spawn --motion-cover: {e}"),
                )
            })?;

        let job = attach_kill_on_close_job(&child);
        let Some(stdin) = child.stdin.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(windows::core::Error::new(HRESULT(0x8000_4005u32 as i32), "thiếu stdin"));
        };
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(windows::core::Error::new(HRESULT(0x8000_4005u32 as i32), "thiếu stdout"));
        };

        // Nhân bản handle tiến trình con để luồng đọc stdout có thể `DuplicateHandle` an toàn.
        let child_proc_dup = dup_current_handle(HANDLE(child.as_raw_handle()))?;

        let pending = Arc::new(Mutex::new(None));
        let failed = Arc::new(AtomicBool::new(false));
        let last_error = Arc::new(Mutex::new(None));
        let last_stat = Arc::new(Mutex::new(None));

        let pending_t = pending.clone();
        let failed_t = failed.clone();
        let err_t = last_error.clone();
        let stat_t = last_stat.clone();
        let cb = Arc::new(on_state);
        thread::Builder::new()
            .name("pilune-art-ipc".into())
            .spawn(move || {
                let proc_guard = child_proc_dup;
                let reader = BufReader::new(stdout);
                for line in reader.lines() {
                    let Ok(line) = line else {
                        break;
                    };
                    let trimmed = line.trim();
                    if let Some((seq, raw_handle, portrait)) = parse_ready_line(trimmed) {
                        let mut local = HANDLE::default();
                        // SAFETY: `proc_guard` là handle tiến trình con còn sống; `raw_handle` là
                        // handle DirectComposition swap chain do tiến trình con vừa cấp.
                        let dup = unsafe {
                            DuplicateHandle(
                                HANDLE(proc_guard.as_raw_handle()),
                                HANDLE(raw_handle as *mut c_void),
                                GetCurrentProcess(),
                                &mut local,
                                0,
                                false,
                                DUPLICATE_SAME_ACCESS,
                            )
                        };
                        match dup {
                            Ok(()) if !local.is_invalid() && !local.0.is_null() => {
                                // SAFETY: DuplicateHandle vừa tạo bản sao thuộc tiến trình này.
                                // Tự đóng cả khi luồng đọc nhận khung muộn sau khi bảng đã bỏ bộ phát.
                                let owned = unsafe { OwnedHandle::from_raw_handle(local.0) };
                                *pending_t.lock().unwrap_or_else(|e| e.into_inner()) = Some((seq, owned, portrait));
                                cb();
                            }
                            Ok(()) => {
                                set_err(&failed_t, &err_t, "DuplicateHandle trả về handle rỗng");
                                cb();
                            }
                            Err(e) => {
                                set_err(&failed_t, &err_t, &format!("DuplicateHandle: {e}"));
                                cb();
                            }
                        }
                    } else if let Some(msg) = trimmed.strip_prefix("err ") {
                        set_err(&failed_t, &err_t, msg);
                        cb();
                    } else if let Some(stat) = trimmed.strip_prefix("stat ")
                        && let Ok(mut g) = stat_t.lock()
                    {
                        *g = Some(stat.to_string());
                    }
                }
                // Ống stdout đóng: nếu chưa báo lỗi thì đánh dấu tiến trình phụ đã thoát.
                failed_t.store(true, Ordering::Release);
                cb();
            })
            .map_err(|e| {
                windows::core::Error::new(
                    HRESULT(0x8000_4005u32 as i32),
                    format!("spawn ipc thread: {e}"),
                )
            })?;

        Ok(Self {
            child,
            _job: job,
            stdin: Some(stdin),
            path: path.map(Path::to_path_buf).unwrap_or_default(),
            playing,
            seq: u64::from(path.is_some()),
            pending,
            portrait: false,
            failed,
            last_error,
            last_stat,
            surface: None,
            brush: None,
        })
    }

    /// Chuyển sang file khác trên cùng tiến trình phụ đang chạy (tránh mở tiến trình mới).
    pub fn switch(&mut self, path: &Path, playing: bool) -> bool {
        if self.failed() {
            return false;
        }
        self.seq = self.seq.saturating_add(1);
        self.path = path.to_path_buf();
        self.playing = playing;
        self.close_surface();
        let cmd = format_open_cmd(self.seq, playing, path);
        self.send_line(&cmd)
    }

    /// Gọi trên luồng giao diện: nếu tiến trình phụ đã gửi handle swap chain mới, tạo
    /// `ICompositionSurface` và `CompositionSurfaceBrush` rồi trả về `true`.
    pub fn poll_ready(&mut self, comp: &Compositor) -> bool {
        let taken = self.pending.lock().ok().and_then(|mut g| g.take());
        let Some((seq, raw_h, portrait)) = taken else {
            return false;
        };
        if seq != self.seq {
            return false;
        }
        let local_h = HANDLE(raw_h.as_raw_handle());
        let created = (|| -> windows::core::Result<(ICompositionSurface, CompositionSurfaceBrush)> {
            let interop: ICompositorInterop = comp.cast()?;
            // SAFETY: `local_h` là handle DirectComposition hợp lệ đã nhân bản sang tiến trình hiện tại.
            let surface = unsafe { interop.CreateCompositionSurfaceForHandle(local_h)? };
            let brush = comp.CreateSurfaceBrushWithSurface(&surface)?;
            brush.SetStretch(CompositionStretch::UniformToFill)?;
            brush.SetBitmapInterpolationMode(CompositionBitmapInterpolationMode::Linear)?;
            Ok((surface, brush))
        })();
        match created {
            Ok((surface, brush)) => {
                self.close_surface();
                self.surface = Some(surface);
                self.brush = Some(brush);
                self.portrait = portrait;
                true
            }
            Err(e) => {
                set_err(
                    &self.failed,
                    &self.last_error,
                    &format!("CreateCompositionSurfaceForHandle: {e}"),
                );
                false
            }
        }
    }

    pub fn portrait(&self) -> bool {
        self.portrait
    }

    pub fn brush(&self) -> Option<&CompositionSurfaceBrush> {
        if self.failed() {
            return None;
        }
        self.brush.as_ref()
    }

    pub fn ready(&self) -> bool {
        self.brush.is_some() && !self.failed()
    }

    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }

    pub fn last_error(&self) -> Option<String> {
        self.last_error.lock().ok().and_then(|g| g.clone())
    }

    pub fn set_playing(&mut self, playing: bool) {
        if self.playing == playing || self.failed() {
            return;
        }
        self.playing = playing;
        let _ = self.send_line(if playing { "play\n" } else { "pause\n" });
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Hỏi tiến trình phụ báo thời điểm phát hiện tại (dùng trong bài kiểm tra).
    pub fn request_stat(&mut self) {
        let _ = self.send_line("stat\n");
    }

    pub fn last_stat(&self) -> Option<String> {
        self.last_stat.lock().ok().and_then(|g| g.clone())
    }

    fn send_line(&mut self, line: &str) -> bool {
        let Some(stdin) = self.stdin.as_mut() else {
            return false;
        };
        if stdin.write_all(line.as_bytes()).is_err() || stdin.flush().is_err() {
            self.failed.store(true, Ordering::Release);
            return false;
        }
        true
    }

    fn close_surface(&mut self) {
        if let Some(brush) = self.brush.take() {
            let _ = brush.Close();
        }
        self.surface = None;
    }
}

impl Drop for ArtPlayer {
    fn drop(&mut self) {
        if let Some(mut stdin) = self.stdin.take() {
            let _ = stdin.write_all(b"quit\n");
            let _ = stdin.flush();
        }
        self.close_surface();
        let deadline = Instant::now() + Duration::from_millis(200);
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(5)),
                _ => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    break;
                }
            }
        }
    }
}

fn set_err(failed: &AtomicBool, slot: &Mutex<Option<String>>, msg: &str) {
    if let Ok(mut g) = slot.lock()
        && g.is_none()
    {
        *g = Some(msg.to_string());
    }
    failed.store(true, Ordering::Release);
}

fn format_open_cmd(seq: u64, playing: bool, path: &Path) -> String {
    let play_flag = u8::from(playing);
    let clean = path.to_string_lossy().replace(['\r', '\n'], "");
    format!("open {seq} {play_flag} {clean}\n")
}

fn parse_ready_line(line: &str) -> Option<(u64, usize, bool)> {
    let rest = line.strip_prefix("ready ")?;
    let mut parts = rest.split_whitespace();
    let seq: u64 = parts.next()?.parse().ok()?;
    let handle: usize = parts.next()?.parse().ok()?;
    Some((seq, handle, parts.next() == Some("portrait")))
}

fn attach_kill_on_close_job(child: &Child) -> Option<OwnedHandle> {
    let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: tạo Job Object vô danh và đặt cờ tắt tiến trình con khi handle job đóng.
    let job = unsafe {
        let h = CreateJobObjectW(None, None).ok()?;
        let owned = OwnedHandle::from_raw_handle(h.0);
        SetInformationJobObject(
            h,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const c_void,
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
        .ok()?;
        AssignProcessToJobObject(h, HANDLE(child.as_raw_handle())).ok()?;
        owned
    };
    Some(job)
}

fn dup_current_handle(src: HANDLE) -> windows::core::Result<OwnedHandle> {
    let mut out = HANDLE::default();
    // SAFETY: nhân bản handle tiến trình con trong chính tiến trình hiện tại để chia sẻ sang luồng IPC.
    unsafe {
        let me = GetCurrentProcess();
        DuplicateHandle(me, src, me, &mut out, 0, false, DUPLICATE_SAME_ACCESS)?;
        Ok(OwnedHandle::from_raw_handle(out.0))
    }
}

// ============================================================================
// Tiến trình phụ `--motion-cover`: giải mã H.264 bằng CPU, đưa hình qua WARP
//
// Bộ giải mã GPU và driver đồ hoạ chiếm hơn 60 MB, trong khi clip chỉ khoảng 0,2 triệu điểm ảnh. Bộ giải mã
// H.264 của Windows chạy một luồng CPU cùng swap chain WARP chỉ cần khoảng 16 MB và không đánh thức GPU.
// ============================================================================

const MF_VERSION: u32 = 0x0002_0070;
const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
/// `COMPOSITIONOBJECT_ALL_ACCESS` trong `dcomptypes.h`.
const SURFACE_ALL_ACCESS: u32 = 3;
/// Trễ quá mức này (máy vừa ngủ dậy, máy quá tải) thì bỏ qua, không phát dồn để đuổi.
const LATE: Duration = Duration::from_millis(100);

enum WorkerCmd {
    Open { seq: u64, play: bool, path: String },
    Play,
    Pause,
    Stat,
    Quit,
}

fn parse_worker_cmd(line: &str) -> Option<WorkerCmd> {
    let trimmed = line.trim();
    match trimmed {
        "play" => return Some(WorkerCmd::Play),
        "pause" => return Some(WorkerCmd::Pause),
        "stat" => return Some(WorkerCmd::Stat),
        "quit" => return Some(WorkerCmd::Quit),
        _ => {}
    }
    let (seq, rest) = trimmed.strip_prefix("open ")?.split_once(' ')?;
    let (play, path) = rest.split_once(' ')?;
    if path.is_empty() {
        return None;
    }
    Some(WorkerCmd::Open { seq: seq.parse().ok()?, play: play != "0", path: path.to_string() })
}

type CreateMemoryBuffer = unsafe extern "system" fn(u32, *mut *mut c_void) -> HRESULT;
type CreateSample = unsafe extern "system" fn(*mut *mut c_void) -> HRESULT;
type CreateReader = unsafe extern "system" fn(PCWSTR, *mut c_void, *mut *mut c_void) -> HRESULT;

/// Các hàm Media Foundation, tra lúc chạy để `pilune.exe` không nạp sẵn DLL của chúng ở tiến trình chính.
/// DLL ở lại tới khi tiến trình phụ thoát.
struct Mf {
    create_buffer: CreateMemoryBuffer,
    create_sample: CreateSample,
    create_reader: CreateReader,
}

impl Mf {
    fn load() -> windows::core::Result<Self> {
        // SAFETY: nạp DLL hệ thống; các kiểu hàm khớp khai báo C trong `mfapi.h` và `mfreadwrite.h`.
        unsafe {
            let plat = LoadLibraryW(w!("mfplat.dll"))?;
            let rw = LoadLibraryW(w!("mfreadwrite.dll"))?;
            let get = |dll, name| GetProcAddress(dll, name).ok_or_else(windows::core::Error::from_thread);
            let startup: unsafe extern "system" fn(u32, u32) -> HRESULT =
                std::mem::transmute(get(plat, s!("MFStartup"))?);
            startup(MF_VERSION, MFSTARTUP_LITE).ok()?;
            Ok(Self {
                create_buffer: std::mem::transmute::<unsafe extern "system" fn() -> isize, CreateMemoryBuffer>(get(plat, s!("MFCreateMemoryBuffer"))?),
                create_sample: std::mem::transmute::<unsafe extern "system" fn() -> isize, CreateSample>(get(plat, s!("MFCreateSample"))?),
                create_reader: std::mem::transmute::<unsafe extern "system" fn() -> isize, CreateReader>(get(rw, s!("MFCreateSourceReaderFromURL"))?),
            })
        }
    }

    fn reader(&self, path: &str) -> windows::core::Result<IMFSourceReader> {
        let url = HSTRING::from(path);
        let mut raw = ptr::null_mut();
        // SAFETY: `url` sống suốt lời gọi; `raw` nhận một tham chiếu khi thành công.
        unsafe {
            (self.create_reader)(PCWSTR(url.as_ptr()), ptr::null_mut(), &mut raw).ok()?;
            Ok(IMFSourceReader::from_raw(raw))
        }
    }

    /// Mẫu dùng lại cho mọi khung giải mã ra.
    fn sample(&self, bytes: u32) -> windows::core::Result<(IMFSample, IMFMediaBuffer)> {
        let (mut sample, mut buffer) = (ptr::null_mut(), ptr::null_mut());
        // SAFETY: mỗi con trỏ nhận một tham chiếu khi hàm tương ứng thành công.
        unsafe {
            (self.create_sample)(&mut sample).ok()?;
            let sample = IMFSample::from_raw(sample);
            (self.create_buffer)(bytes, &mut buffer).ok()?;
            let buffer = IMFMediaBuffer::from_raw(buffer);
            sample.AddBuffer(&buffer)?;
            Ok((sample, buffer))
        }
    }
}

/// Đổi NV12 (BT.709, dải 16–235) sang BGRA. `stride` và `rows` là cỡ thật của mặt phẳng sáng trong `src`.
fn nv12_to_bgra(src: &[u8], stride: usize, rows: usize, w: usize, out: &mut [u8]) {
    let (luma, chroma) = src.split_at(stride * rows);
    for (y, line) in out.chunks_exact_mut(w * 4).enumerate() {
        let ys = &luma[y * stride..][..w];
        let uvs = &chroma[y / 2 * stride..][..w];
        let done = bgra_blocks(ys, uvs, line);
        bgra_pairs(&ys[done..], &uvs[done..], &mut line[done * 4..]);
    }
}

fn bgra_pairs(ys: &[u8], uvs: &[u8], line: &mut [u8]) {
    let byte = |v: i32| (v >> 8).clamp(0, 255) as u8;
    for ((px, l), uv) in line.as_chunks_mut::<8>().0.iter_mut().zip(ys.as_chunks::<2>().0).zip(uvs.as_chunks::<2>().0) {
        let (u, v) = (i32::from(uv[0]) - 128, i32::from(uv[1]) - 128);
        let (r, g, b) = (459 * v + 128, 128 - 55 * u - 136 * v, 541 * u + 128);
        for (px, l) in px.as_chunks_mut::<4>().0.iter_mut().zip(l) {
            let l = 298 * (i32::from(*l) - 16);
            *px = [byte(l + b), byte(l + g), byte(l + r), 255];
        }
    }
}

/// Như [`bgra_pairs`], mỗi lượt 16 điểm, lệch tối đa 1 mức. Trả về số điểm đã đổi.
fn bgra_blocks(ys: &[u8], uvs: &[u8], line: &mut [u8]) -> usize {
    use std::arch::x86_64::*;
    let blocks = ys.as_chunks::<16>().0.iter().zip(uvs.as_chunks::<16>().0).zip(line.as_chunks_mut::<64>().0);
    // SAFETY: SSE2 luôn có trên x86-64. Mỗi khối đọc đúng 16 byte ở hai nguồn và ghi đúng 64 byte.
    unsafe {
        let k = |v: i16| _mm_set1_epi16(v);
        for ((l, uv), px) in blocks {
            let l = _mm_loadu_si128(l.as_ptr().cast());
            let uv = _mm_loadu_si128(uv.as_ptr().cast());
            // Nhân 128 trước, để `mulhi` giữ được 5 bit lẻ.
            let wide = |c, zero| _mm_slli_epi16::<7>(_mm_sub_epi16(c, k(zero)));
            let u = wide(_mm_and_si128(uv, k(255)), 128);
            let v = wide(_mm_srli_epi16::<8>(uv), 128);
            let r = _mm_add_epi16(_mm_mulhi_epi16(v, k(29376)), k(16));
            let g = _mm_add_epi16(_mm_mulhi_epi16(u, k(3520)), _mm_mulhi_epi16(v, k(8704)));
            let g = _mm_sub_epi16(k(16), g);
            let b = _mm_add_epi16(_mm_slli_epi16::<1>(_mm_mulhi_epi16(u, k(17312))), k(16));
            let zero = _mm_setzero_si128();
            let left = _mm_mulhi_epi16(wide(_mm_unpacklo_epi8(l, zero), 16), k(19072));
            let right = _mm_mulhi_epi16(wide(_mm_unpackhi_epi8(l, zero), 16), k(19072));
            let mix = |c| {
                _mm_packus_epi16(
                    _mm_srai_epi16::<5>(_mm_add_epi16(left, _mm_unpacklo_epi16(c, c))),
                    _mm_srai_epi16::<5>(_mm_add_epi16(right, _mm_unpackhi_epi16(c, c))),
                )
            };
            let (r, g, b, a) = (mix(r), mix(g), mix(b), _mm_set1_epi8(-1));
            let (bg0, bg1) = (_mm_unpacklo_epi8(b, g), _mm_unpackhi_epi8(b, g));
            let (ra0, ra1) = (_mm_unpacklo_epi8(r, a), _mm_unpackhi_epi8(r, a));
            let to: *mut __m128i = px.as_mut_ptr().cast();
            _mm_storeu_si128(to, _mm_unpacklo_epi16(bg0, ra0));
            _mm_storeu_si128(to.add(1), _mm_unpackhi_epi16(bg0, ra0));
            _mm_storeu_si128(to.add(2), _mm_unpacklo_epi16(bg1, ra1));
            _mm_storeu_si128(to.add(3), _mm_unpackhi_epi16(bg1, ra1));
        }
    }
    ys.len() / 16 * 16
}

fn warp_device() -> windows::core::Result<(ID3D11Device, ID3D11DeviceContext)> {
    let (mut device, mut context) = (None, None);
    // SAFETY: hai biến ra sống suốt lời gọi; WARP không cần adapter hay module phần mềm.
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_WARP,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
    }
    device.zip(context).ok_or_else(|| windows::core::Error::from(E_FAIL))
}

/// Một clip đang mở: đọc file, giải mã và đưa từng khung ra swap chain.
struct Clip {
    reader: IMFSourceReader,
    decoder: IMFTransform,
    sample: IMFSample,
    buffer: IMFMediaBuffer,
    context: ID3D11DeviceContext,
    chain: IDXGISwapChain1,
    handle: OwnedHandle,
    size: (usize, usize),
    /// Bước dòng và số dòng của khung giải mã, luôn tròn 16.
    coded: (usize, usize),
    pixels: Vec<u8>,
    step: Duration,
    shown: u32,
}

impl Clip {
    fn open(mf: &Mf, gpu: &(ID3D11Device, ID3D11DeviceContext), path: &str) -> windows::core::Result<Self> {
        let reader = mf.reader(path)?;
        // SAFETY: mọi đối tượng COM đều vừa tạo, dùng trên đúng luồng này.
        unsafe {
            let input = reader.GetNativeMediaType(VIDEO, 0)?;
            reader.SetCurrentMediaType(VIDEO, None, &input)?;
            let size = input.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let size = ((size >> 32) as usize & !1, size as u32 as usize & !1);
            let rate = input.GetUINT64(&MF_MT_FRAME_RATE)?;
            let (num, den) = ((rate >> 32) as u32, rate as u32);
            if size.0 == 0 || size.1 == 0 || num == 0 || den == 0 {
                return Err(MF_E_INVALIDMEDIATYPE.into());
            }

            let decoder: IMFTransform = CoCreateInstance(&CLSID_MSH264DecoderMFT, None, CLSCTX_INPROC_SERVER)?;
            // Mặc định bộ giải mã mở một luồng mỗi nhân và chờ bằng vòng lặp: tốn CPU gấp bốn lần một luồng.
            decoder.cast::<ICodecAPI>()?.SetValue(&CODECAPI_AVDecNumWorkerThreads, &VARIANT::from(1i32))?;
            let attrs = decoder.GetAttributes()?;
            attrs.SetUINT32(&CODECAPI_AVDecVideoAcceleration_H264, 0)?;
            attrs.SetUINT32(&MF_LOW_LATENCY, 1)?;
            decoder.SetInputType(0, &input, 0)?;
            let coded = Self::set_output(&decoder)?;
            decoder.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            let (sample, buffer) = mf.sample(decoder.GetOutputStreamInfo(0)?.cbSize)?;

            let handle = DCompositionCreateSurfaceHandle(SURFACE_ALL_ACCESS, None)?;
            let handle = OwnedHandle::from_raw_handle(handle.0);
            let factory: IDXGIFactoryMedia = gpu.0.cast::<IDXGIDevice>()?.GetAdapter()?.GetParent()?;
            let chain = factory.CreateSwapChainForCompositionSurfaceHandle(
                &gpu.0,
                Some(HANDLE(handle.as_raw_handle())),
                &DXGI_SWAP_CHAIN_DESC1 {
                    Width: size.0 as u32,
                    Height: size.1 as u32,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                    BufferCount: 2,
                    Scaling: DXGI_SCALING_STRETCH,
                    SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                    AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                    ..Default::default()
                },
                None,
            )?;
            Ok(Self {
                reader,
                decoder,
                sample,
                buffer,
                context: gpu.1.clone(),
                chain,
                handle,
                size,
                coded,
                pixels: vec![0; size.0 * size.1 * 4],
                step: Duration::from_secs_f64(f64::from(den) / f64::from(num)),
                shown: 0,
            })
        }
    }

    /// Chọn đầu ra NV12, trả về bước dòng và số dòng của khung.
    fn set_output(decoder: &IMFTransform) -> windows::core::Result<(usize, usize)> {
        // SAFETY: `decoder` đã có kiểu đầu vào; hết kiểu đầu ra thì `GetOutputAvailableType` báo lỗi.
        unsafe {
            let mut i = 0;
            let kind = loop {
                let kind = decoder.GetOutputAvailableType(0, i)?;
                if kind.GetGUID(&MF_MT_SUBTYPE)? == MFVideoFormat_NV12 {
                    break kind;
                }
                i += 1;
            };
            decoder.SetOutputType(0, &kind, 0)?;
            let size = kind.GetUINT64(&MF_MT_FRAME_SIZE)?;
            Ok(((size >> 32) as usize, size as u32 as usize))
        }
    }

    /// Giải mã tới khi có một khung mới trong `buffer`.
    fn decode(&mut self) -> windows::core::Result<()> {
        // SAFETY: các đối tượng COM thuộc `self`; `ManuallyDrop` của mẫu ra được thả đúng một lần sau mỗi lượt gọi.
        unsafe {
            let mut rewound = false;
            loop {
                self.buffer.SetCurrentLength(0)?;
                let mut out = [MFT_OUTPUT_DATA_BUFFER {
                    pSample: ManuallyDrop::new(Some(self.sample.clone())),
                    ..Default::default()
                }];
                let mut status = 0;
                let result = self.decoder.ProcessOutput(0, &mut out, &mut status);
                ManuallyDrop::drop(&mut out[0].pSample);
                ManuallyDrop::drop(&mut out[0].pEvents);
                match result {
                    Ok(()) => return Ok(()),
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                        self.coded = Self::set_output(&self.decoder)?;
                        continue;
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {}
                    Err(e) => return Err(e),
                }
                let (mut flags, mut input) = (0, None);
                self.reader.ReadSample(VIDEO, 0, None, Some(&mut flags), None, Some(&mut input))?;
                if let Some(input) = input {
                    self.decoder.ProcessInput(0, &input, 0)?;
                    rewound = false;
                }
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    // Bộ giải mã còn giữ 16 khung cuối. Nạp tiếp từ đầu mà không xoá để vòng lặp liền hình.
                    if rewound {
                        return Err(MF_E_END_OF_STREAM.into());
                    }
                    rewound = true;
                    self.reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(0i64))?;
                }
            }
        }
    }

    fn show_next(&mut self) -> windows::core::Result<()> {
        self.decode()?;
        let (stride, rows) = self.coded;
        let (w, h) = self.size;
        // SAFETY: vùng đệm chỉ được đọc giữa `Lock` và `Unlock`, đúng độ dài mà Media Foundation báo.
        unsafe {
            let (mut data, mut len) = (ptr::null_mut(), 0);
            self.buffer.Lock(&mut data, None, Some(&mut len))?;
            let whole = stride >= w && rows >= h && len as usize >= stride * rows * 3 / 2;
            if whole {
                let src = std::slice::from_raw_parts(data, len as usize);
                nv12_to_bgra(src, stride, rows, w, &mut self.pixels);
            }
            self.buffer.Unlock()?;
            if !whole {
                return Err(MF_E_BUFFERTOOSMALL.into());
            }
            let back: ID3D11Texture2D = self.chain.GetBuffer(0)?;
            self.context.UpdateSubresource(&back, 0, None, self.pixels.as_ptr().cast(), w as u32 * 4, 0);
            self.chain.Present(0, DXGI_PRESENT(0)).ok()?;
        }
        self.shown = self.shown.wrapping_add(1);
        Ok(())
    }
}

/// Điểm vào của tiến trình phụ `pilune.exe --motion-cover`.
pub fn run_worker() -> ExitCode {
    let emit = |line: String| {
        let mut out = io::stdout().lock();
        let _ = out.write_all(line.as_bytes());
        let _ = out.flush();
    };
    // SAFETY: khởi tạo COM MTA cho tiến trình phụ. Tiến trình thoát là Windows thu hồi hết, không cần gỡ.
    let started = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
        .ok()
        .and_then(|()| Ok((Mf::load()?, warp_device()?)));
    let (mf, gpu) = match started {
        Ok(v) => v,
        Err(e) => {
            emit(format!("err 0 {e}\n"));
            return ExitCode::FAILURE;
        }
    };

    // Luồng đọc lệnh từ stdin của tiến trình cha; ống đóng (cha chết) thì `rx` báo hết.
    let (tx, rx) = mpsc::channel();
    let args: Vec<String> = std::env::args().collect();
    if let Some(at) = args.iter().position(|a| a == WORKER_ARG)
        && let (Some(play), Some(path)) = (args.get(at + 1), args.get(at + 2))
    {
        let _ = tx.send(WorkerCmd::Open { seq: 1, play: play != "0", path: path.clone() });
    }
    let _ = thread::Builder::new().name("motion-cover-stdin".into()).spawn(move || {
        for line in io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if let Some(cmd) = parse_worker_cmd(&line)
                && tx.send(cmd).is_err()
            {
                break;
            }
        }
    });

    let mut clip: Option<Clip> = None;
    let (mut seq, mut playing, mut due) = (0, false, Instant::now());
    loop {
        // Đang phát thì chỉ ngó qua hàng lệnh; đứng yên thì ngủ hẳn.
        let cmd = if playing && clip.is_some() {
            match rx.try_recv() {
                Ok(cmd) => Some(cmd),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => break,
            }
        } else {
            match rx.recv() {
                Ok(cmd) => Some(cmd),
                Err(_) => break,
            }
        };
        let step = match cmd {
            Some(WorkerCmd::Quit) => break,
            Some(WorkerCmd::Play) => {
                (playing, due) = (true, Instant::now());
                continue;
            }
            Some(WorkerCmd::Pause) => {
                playing = false;
                continue;
            }
            Some(WorkerCmd::Stat) => {
                let at = clip.as_ref().map_or(0.0, |c| f64::from(c.shown) * c.step.as_secs_f64());
                emit(format!("stat {at:.3} {}\n", u8::from(!playing)));
                continue;
            }
            // Bỏ clip cũ trước khi mở clip mới, để không giữ hai bộ giải mã cùng lúc.
            Some(WorkerCmd::Open { seq: next, play, path }) => {
                clip = None;
                (seq, playing, due) = (next, play, Instant::now());
                Clip::open(&mf, &gpu, &path).and_then(|mut new| {
                    new.show_next()?;
                    let shape = if new.size.1 > new.size.0 { "portrait" } else { "square" };
                    emit(format!("ready {seq} {} {shape}\n", new.handle.as_raw_handle() as usize));
                    let step = new.step;
                    clip = Some(new);
                    Ok(step)
                })
            }
            None => match clip.as_mut() {
                Some(clip) => clip.show_next().map(|()| clip.step),
                None => continue,
            },
        };
        match step {
            Ok(step) => {
                let now = Instant::now();
                due = if now > due + LATE { now } else { due } + step;
                if playing {
                    thread::sleep(due.saturating_duration_since(now));
                }
            }
            Err(e) => {
                clip = None;
                emit(format!("err {seq} {e}\n"));
            }
        }
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ipc_protocol_lines_including_unicode_paths() {
        let p = Path::new(r"C:\Nhạc Việt\Đừng Làm Trái Tim Anh Đau (486).mp4");
        let line = format_open_cmd(7, true, p);
        match parse_worker_cmd(&line) {
            Some(WorkerCmd::Open { seq, play, path }) => {
                assert_eq!(seq, 7);
                assert!(play);
                assert_eq!(path, r"C:\Nhạc Việt\Đừng Làm Trái Tim Anh Đau (486).mp4");
            }
            _ => panic!("phải phân tích được lệnh open"),
        }
        assert!(matches!(parse_worker_cmd("play\n"), Some(WorkerCmd::Play)));
        assert!(matches!(parse_worker_cmd("pause"), Some(WorkerCmd::Pause)));
        assert!(matches!(parse_worker_cmd("quit"), Some(WorkerCmd::Quit)));
        assert_eq!(parse_ready_line("ready 3 4096 square"), Some((3, 4096, false)));
        assert_eq!(parse_ready_line("ready 3 4096 portrait"), Some((3, 4096, true)));
        assert_eq!(parse_ready_line("err 3 bad"), None);
    }

    #[test]
    #[ignore = "khởi tạo Media Foundation thật, không mở file hoặc cửa sổ"]
    fn prepared_worker_exits_when_released() {
        use windows::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows::Win32::System::Threading::WaitForSingleObject;
        let mut player = ArtPlayer::prepare(|| {}).unwrap();
        let process = dup_current_handle(HANDLE(player.child.as_raw_handle())).unwrap();
        player.request_stat();
        let deadline = Instant::now() + Duration::from_secs(8);
        while player.last_stat().is_none() && Instant::now() < deadline && !player.failed() {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(player.last_stat().is_some());
        // SAFETY: Bản sao handle tiến trình thuộc bài thử, còn sống sau khi bỏ bộ phát.
        let state = || unsafe { WaitForSingleObject(HANDLE(process.as_raw_handle()), 0) };
        assert_eq!(state(), WAIT_TIMEOUT);
        let start = Instant::now();
        drop(player);
        assert_eq!(state(), WAIT_OBJECT_0);
        eprintln!("Trả bộ giải mã mất {} ms", start.elapsed().as_millis());
    }

    #[test]
    fn converts_padded_nv12_to_opaque_bgra() {
        // Khung 2 × 2 nằm trong mặt phẳng rộng 4, cao 4: phần đệm không được lọt vào ảnh.
        let frame = |l: u8, u: u8, v: u8| {
            let mut src = vec![255u8; 4 * 4 * 3 / 2];
            for y in 0..2 {
                src[y * 4..][..2].fill(l);
            }
            src[16..18].copy_from_slice(&[u, v]);
            let mut out = [0u8; 16];
            nv12_to_bgra(&src, 4, 4, 2, &mut out);
            assert!(out.as_chunks::<4>().0.iter().all(|px| px == &out[..4]));
            [out[0], out[1], out[2], out[3]]
        };
        assert_eq!(frame(16, 128, 128), [0, 0, 0, 255]);
        assert_eq!(frame(235, 128, 128), [255, 255, 255, 255]);
        let [b, g, r, _] = frame(63, 102, 240);
        assert!(r > 250 && g < 5 && b < 5, "đỏ BT.709 ra {r} {g} {b}");
    }

    #[test]
    fn fast_colour_blocks_match_the_plain_formula() {
        // Mọi cặp màu với độ sáng trải đều, gồm cả giá trị ngoài dải 16–235.
        let uvs: Vec<u8> = (0..=255u8).flat_map(|u| (0..=255u8).flat_map(move |v| [u, v])).collect();
        for shift in [0usize, 5, 11] {
            let ys: Vec<u8> = (0..uvs.len()).map(|i| (i * 17 + shift * 23 + i / 512) as u8).collect();
            let (mut fast, mut plain) = (vec![0; ys.len() * 4], vec![0; ys.len() * 4]);
            assert_eq!(bgra_blocks(&ys, &uvs, &mut fast), ys.len());
            bgra_pairs(&ys, &uvs, &mut plain);
            assert!(fast.iter().zip(&plain).all(|(a, b)| a.abs_diff(*b) <= 1));
        }
    }
}
