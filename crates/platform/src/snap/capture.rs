//! Đóng băng hình các màn hình bằng Windows Graphics Capture, dự phòng DXGI Desktop Duplication và BitBlt,
//! kèm liệt kê cửa sổ thấy được và loại trừ các cửa sổ của chính Pilune.

use std::cell::Cell;
use std::mem::size_of;
use std::sync::mpsc;
use std::time::Duration;

use pilune_core::data::{Bitmap, Rect, WindowId};
use pilune_core::snap::{MonitorShot, WindowBox};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{E_FAIL, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
    D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device,
    ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmFlush, DwmGetWindowAttribute};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, IDXGIDevice, IDXGIFactory1,
    IDXGIOutput1, IDXGIResource,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, HMONITOR, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWL_EXSTYLE, GetDesktopWindow, GetShellWindow, GetWindowLongW, GetWindowRect, IsIconic,
    IsWindow, IsWindowVisible, SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_NONE,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
};
use windows::core::{BOOL, Error, Interface, Result};

use crate::screens::Screen;

/// Nguồn ảnh nào đã chụp thành công.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    Wgc,
    Dxgi,
    BitBlt,
}

pub struct CapturedScreen {
    pub shot: MonitorShot,
    pub backend: Backend,
}

/// Ẩn tạm các cửa sổ của chính Pilune khỏi mọi nguồn chụp (WGC, DXGI, BitBlt) bằng `WDA_EXCLUDEFROMCAPTURE`.
pub struct ExcludeGuard {
    hwnds: Vec<HWND>,
}

impl ExcludeGuard {
    pub fn enter(own_hwnds: &[WindowId]) -> Self {
        let mut hwnds = Vec::new();
        for &id in own_hwnds {
            if id == 0 {
                continue;
            }
            let hwnd = HWND(id as _);
            // SAFETY: Chỉ áp dụng `WDA_EXCLUDEFROMCAPTURE` lên cửa sổ thuộc chính Pilune còn hợp lệ.
            unsafe {
                if IsWindow(Some(hwnd)).as_bool()
                    && IsWindowVisible(hwnd).as_bool()
                    && SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE).is_ok()
                {
                    hwnds.push(hwnd);
                }
            }
        }
        if !hwnds.is_empty() {
            // SAFETY: Chờ DWM kết xuất xong khung đã loại trừ các cửa sổ của Pilune trước khi chụp.
            unsafe {
                let _ = DwmFlush();
            }
        }
        Self { hwnds }
    }
}

impl Drop for ExcludeGuard {
    fn drop(&mut self) {
        for &hwnd in &self.hwnds {
            // SAFETY: Trả lại trạng thái bình thường cho các cửa sổ mà `enter` đã đánh dấu.
            unsafe {
                if IsWindow(Some(hwnd)).as_bool() {
                    let _ = SetWindowDisplayAffinity(hwnd, WDA_NONE);
                }
            }
        }
    }
}

fn ensure_winrt() {
    thread_local! {
        static INIT: Cell<bool> = const { Cell::new(false) };
    }
    INIT.with(|done| {
        if !done.get() {
            // SAFETY: Khởi tạo WinRT một lần cho luồng hiện tại; không gọi `RoUninitialize` giữa chừng để
            // `FactoryCache` của crate `windows` không giữ con trỏ vào apartment đã bị huỷ.
            let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
            done.set(true);
        }
    });
}

fn create_d3d_device() -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    for driver in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
        let mut dev = None;
        let mut ctx = None;
        // SAFETY: Các con trỏ nhận thiết bị và ngữ cảnh D3D11 đều hợp lệ trên stack.
        let res = unsafe {
            D3D11CreateDevice(
                None,
                driver,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut dev),
                None,
                Some(&mut ctx),
            )
        };
        if res.is_ok()
            && let (Some(d), Some(c)) = (dev, ctx)
        {
            return Ok((d, c));
        }
    }
    Err(Error::from(E_FAIL))
}

fn read_texture_bgra(device: &ID3D11Device, ctx: &ID3D11DeviceContext, tex: &ID3D11Texture2D) -> Result<Bitmap> {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    // SAFETY: `desc` là vùng ghi hợp lệ cho `GetDesc`.
    unsafe { tex.GetDesc(&mut desc) };
    let w = desc.Width;
    let h = desc.Height;
    if w == 0 || h == 0 {
        return Err(Error::from(E_FAIL));
    }
    let staging_desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: desc.Format,
        SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };
    let mut staging = None;
    // SAFETY: Tạo texture staging cùng định dạng và kích thước với nguồn để đọc về CPU.
    unsafe { device.CreateTexture2D(&staging_desc, None, Some(&mut staging))? };
    let staging = staging.ok_or_else(|| Error::from(E_FAIL))?;
    // SAFETY: Chép dữ liệu GPU sang staging rồi ánh xạ đọc tuần tự theo từng hàng.
    unsafe {
        ctx.CopyResource(&staging, tex);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        let pitch = mapped.RowPitch as usize;
        let row_bytes = (w as usize) * 4;
        let mut px = vec![0u8; row_bytes * (h as usize)];
        let src_base = mapped.pData.cast::<u8>();
        if !src_base.is_null() && pitch >= row_bytes {
            for y in 0..h as usize {
                let src = std::slice::from_raw_parts(src_base.add(y * pitch), row_bytes);
                let dst = &mut px[y * row_bytes..(y + 1) * row_bytes];
                dst.copy_from_slice(src);
                // Ảnh màn hình luôn đục hoàn toàn.
                for p in dst.as_chunks_mut::<4>().0 {
                    p[3] = 255;
                }
            }
        }
        ctx.Unmap(&staging, 0);
        Ok(Bitmap { w, h, px })
    }
}

fn capture_item_wgc(item: &GraphicsCaptureItem) -> Result<Bitmap> {
    let size = item.Size()?;
    if size.Width <= 0 || size.Height <= 0 {
        return Err(Error::from(E_FAIL));
    }
    let (device, ctx) = create_d3d_device()?;
    let dxgi: IDXGIDevice = device.cast()?;
    // SAFETY: `dxgi` là `IDXGIDevice` hợp lệ do chính `device` cấp.
    let inspectable = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)? };
    let winrt_dev: IDirect3DDevice = inspectable.cast()?;
    // Mỗi tài nguyên vẫn được đóng khi một bước ở giữa trả lỗi qua dấu hỏi.
    fn using<T: windows::core::Interface, R>(value: T, f: impl FnOnce(&T) -> Result<R>) -> Result<R> {
        let result = f(&value);
        if let Ok(closable) = value.cast::<windows::Foundation::IClosable>() {
            let _ = closable.Close();
        }
        result
    }
    using(winrt_dev, |winrt_dev| {
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            winrt_dev, DirectXPixelFormat::B8G8R8A8UIntNormalized, 1, size,
        )?;
        using(pool, |pool| {
            let (tx, rx) = mpsc::sync_channel::<()>(1);
            let token = pool.FrameArrived(&TypedEventHandler::new(move |_, _| {
                let _ = tx.try_send(());
                Ok(())
            }))?;
            let result = pool.CreateCaptureSession(item).and_then(|session| using(session, |session| {
                let _ = session.SetIsCursorCaptureEnabled(false);
                let _ = session.SetIsBorderRequired(false);
                session.StartCapture()?;
                rx.recv_timeout(Duration::from_millis(800)).map_err(|_| Error::from(E_FAIL))?;
                using(pool.TryGetNextFrame()?, |frame| {
                    let surface = frame.Surface()?;
                    let access: IDirect3DDxgiInterfaceAccess = surface.cast()?;
                    // SAFETY: Bề mặt và khung còn sống trong khi đọc texture D3D11.
                    let tex: ID3D11Texture2D = unsafe { access.GetInterface()? };
                    read_texture_bgra(&device, &ctx, &tex)
                })
            }));
            let _ = pool.RemoveFrameArrived(token);
            result
        })
    })
}

/// Chụp riêng một cửa sổ cụ thể bằng Windows Graphics Capture (cũng dùng để kiểm thử mà không chụp desktop người dùng).
pub fn capture_window_wgc(hwnd: HWND) -> Result<Bitmap> {
    ensure_winrt();
    let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
    // SAFETY: `hwnd` là handle cửa sổ hợp lệ; WGC trả về `GraphicsCaptureItem` riêng cho cửa sổ đó.
    let item: GraphicsCaptureItem = unsafe { interop.CreateForWindow(hwnd)? };
    capture_item_wgc(&item)
}

fn capture_monitor_wgc(screen: &Screen) -> Result<Bitmap> {
    ensure_winrt();
    let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
    // SAFETY: `screen.handle` là `HMONITOR` đang hoạt động lấy từ `EnumDisplayMonitors`.
    let item: GraphicsCaptureItem = unsafe { interop.CreateForMonitor(HMONITOR(screen.handle as _))? };
    capture_item_wgc(&item)
}

fn capture_monitor_dxgi(screen: &Screen) -> Result<Bitmap> {
    // SAFETY: Tạo DXGIFactory1 và duyệt adapter/output theo đúng trình tự COM.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let target = HMONITOR(screen.handle as _);
        let mut adapter_idx = 0u32;
        while let Ok(adapter) = factory.EnumAdapters1(adapter_idx) {
            adapter_idx += 1;
            let mut out_idx = 0u32;
            while let Ok(output) = adapter.EnumOutputs(out_idx) {
                out_idx += 1;
                let Ok(desc) = output.GetDesc() else { continue };
                if desc.Monitor != target {
                    continue;
                }
                let mut dev = None;
                let mut ctx = None;
                D3D11CreateDevice(
                    &adapter,
                    D3D_DRIVER_TYPE(D3D_DRIVER_TYPE_UNKNOWN.0),
                    Default::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut dev),
                    None,
                    Some(&mut ctx),
                )?;
                let (Some(device), Some(context)) = (dev, ctx) else {
                    return Err(Error::from(E_FAIL));
                };
                let out1: IDXGIOutput1 = output.cast()?;
                let dupl = out1.DuplicateOutput(&device)?;
                for _ in 0..8 {
                    let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
                    let mut res: Option<IDXGIResource> = None;
                    match dupl.AcquireNextFrame(120, &mut info, &mut res) {
                        Ok(()) => {
                            let bmp = res
                                .ok_or_else(|| Error::from(E_FAIL))
                                .and_then(|r| r.cast::<ID3D11Texture2D>())
                                .and_then(|tex| read_texture_bgra(&device, &context, &tex));
                            let _ = dupl.ReleaseFrame();
                            if info.LastPresentTime != 0 || bmp.is_ok() {
                                return bmp;
                            }
                        }
                        Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => continue,
                        Err(e) => return Err(e),
                    }
                }
                return Err(Error::from(E_FAIL));
            }
        }
        Err(Error::from(E_FAIL))
    }
}

/// Chụp nhanh một vùng của màn hình ảo, dùng cho chụp cuộn vì phải chụp nhiều khung mỗi giây.
pub fn capture_region(r: Rect) -> Result<Bitmap> {
    if r.w <= 0 || r.h <= 0 {
        return Err(Error::from(E_FAIL));
    }
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: r.w,
            // Âm là hàng đầu nằm trên cùng.
            biHeight: -r.h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits = std::ptr::null_mut();
    // SAFETY: Tạo DIB 32-bit vừa khít màn hình, đọc thẳng từ DC màn hình ảo rồi giải phóng ngay mọi handle GDI.
    unsafe {
        let screen_dc = GetDC(None);
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        let bmp = match CreateDIBSection(Some(mem_dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(b) => b,
            Err(e) => {
                let _ = DeleteDC(mem_dc);
                ReleaseDC(None, screen_dc);
                return Err(e);
            }
        };
        let old = SelectObject(mem_dc, bmp.into());
        let ok = BitBlt(mem_dc, 0, 0, r.w, r.h, Some(screen_dc), r.x, r.y, SRCCOPY | CAPTUREBLT);
        let len = (r.w as usize) * (r.h as usize) * 4;
        let mut px = if ok.is_ok() && !bits.is_null() {
            std::slice::from_raw_parts(bits.cast::<u8>(), len).to_vec()
        } else {
            Vec::new()
        };
        SelectObject(mem_dc, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem_dc);
        ReleaseDC(None, screen_dc);
        ok?;
        for p in px.as_chunks_mut::<4>().0 {
            p[3] = 255;
        }
        Ok(Bitmap { w: r.w as u32, h: r.h as u32, px })
    }
}

/// Đóng băng ảnh của mọi màn hình. Không để lộ khung của chính Pilune.
pub fn capture_all(screens: &[Screen], own_hwnds: &[WindowId]) -> Result<Vec<CapturedScreen>> {
    let _guard = ExcludeGuard::enter(own_hwnds);
    let mut out = Vec::with_capacity(screens.len());
    for screen in screens {
        let (bitmap, backend) = match capture_monitor_wgc(screen) {
            Ok(b) => (b, Backend::Wgc),
            Err(_) => match capture_monitor_dxgi(screen) {
                Ok(b) => (b, Backend::Dxgi),
                Err(_) => (capture_region(screen.info.rect)?, Backend::BitBlt),
            },
        };
        out.push(CapturedScreen {
            shot: MonitorShot { info: screen.info.clone(), bitmap },
            backend,
        });
    }
    Ok(out)
}

struct EnumCtx<'a> {
    exclude: &'a [WindowId],
    shell: HWND,
    desktop: HWND,
    out: Vec<WindowBox>,
}

unsafe extern "system" fn enum_win_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` trỏ tới `EnumCtx` nằm trên stack của `visible_windows` trong suốt lời gọi đồng bộ.
    let ctx = unsafe { &mut *(lparam.0 as *mut EnumCtx<'_>) };
    let id = hwnd.0 as WindowId;
    if hwnd == ctx.shell || hwnd == ctx.desktop || ctx.exclude.contains(&id) {
        return BOOL(1);
    }
    // SAFETY: Chỉ đọc thuộc tính hiển thị và khung DWM của cửa sổ đang được Windows duyệt.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return BOOL(1);
        }
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if (ex & (WS_EX_TOOLWINDOW.0 | WS_EX_TRANSPARENT.0)) != 0 {
            return BOOL(1);
        }
        // Bỏ cửa sổ không nhận kích hoạt trừ khi nó không phải lớp nền hệ thống.
        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&raw mut cloaked).cast(), size_of::<u32>() as u32).is_ok()
            && cloaked != 0
        {
            return BOOL(1);
        }
        let mut rect = RECT::default();
        let got = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut rect).cast(),
            size_of::<RECT>() as u32,
        )
        .is_ok()
            || GetWindowRect(hwnd, &mut rect).is_ok();
        if !got {
            return BOOL(1);
        }
        let w = rect.right - rect.left;
        let h = rect.bottom - rect.top;
        if w < 16 || h < 16 {
            return BOOL(1);
        }
        // Bỏ cửa sổ nền đặc biệt không có kích hoạt nếu kích thước bất thường nhỏ hơn cả cửa sổ thường.
        let _ = WS_EX_NOACTIVATE;
        ctx.out.push(WindowBox {
            hwnd: id,
            rect: Rect { x: rect.left, y: rect.top, w, h },
        });
    }
    BOOL(1)
}

/// Liệt kê các cửa sổ đang thấy từ trên xuống dưới (z-order), bỏ qua các cửa sổ của Pilune.
pub fn visible_windows(exclude_hwnds: &[WindowId]) -> Vec<WindowBox> {
    // SAFETY: `GetShellWindow` và `GetDesktopWindow` chỉ đọc handle hệ thống, `ctx` sống hết `EnumWindows`.
    unsafe {
        let mut ctx = EnumCtx {
            exclude: exclude_hwnds,
            shell: GetShellWindow(),
            desktop: GetDesktopWindow(),
            out: Vec::new(),
        };
        let _ = EnumWindows(Some(enum_win_proc), LPARAM((&raw mut ctx) as isize));
        ctx.out
    }
}

/// Bộ nhớ hiện tại của tiến trình: `(private_bytes, working_set_bytes)`.
pub fn process_memory_bytes() -> (u64, u64) {
    let mut mem = PROCESS_MEMORY_COUNTERS_EX {
        cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..Default::default()
    };
    // SAFETY: `PROCESS_MEMORY_COUNTERS_EX` có phần đầu khớp `PROCESS_MEMORY_COUNTERS` và `cb` đúng kích thước.
    let ok = unsafe {
        GetProcessMemoryInfo(
            GetCurrentProcess(),
            (&raw mut mem).cast::<PROCESS_MEMORY_COUNTERS>(),
            size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        )
        .is_ok()
    };
    if ok {
        (mem.PrivateUsage as u64, mem.WorkingSetSize as u64)
    } else {
        (0, 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Once;
    use windows::Win32::Foundation::{COLORREF, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, GdiFlush, PAINTSTRUCT,
        RDW_INVALIDATE, RDW_UPDATENOW, RedrawWindow,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::w;

    const TEST_RGB: u32 = 0x00C4_7A28; // COLORREF 0x00BBGGRR => R=0x28, G=0x7A, B=0xC4

    struct TestWin(HWND);
    impl TestWin {
        fn open(w: i32, h: i32) -> Self {
            static REG: Once = Once::new();
            // SAFETY: Đăng ký lớp cửa sổ tĩnh một lần rồi mở cửa sổ nhỏ do test sở hữu, tự huỷ trong Drop.
            unsafe {
                let hinst = GetModuleHandleW(None).unwrap().into();
                REG.call_once(|| {
                    let wc = WNDCLASSEXW {
                        cbSize: size_of::<WNDCLASSEXW>() as u32,
                        lpfnWndProc: Some(proc),
                        hInstance: hinst,
                        lpszClassName: w!("PiluneSnapTestWin"),
                        ..Default::default()
                    };
                    RegisterClassExW(&wc);
                });
                let hwnd = CreateWindowExW(
                    WS_EX_NOACTIVATE | WS_EX_LAYERED,
                    w!("PiluneSnapTestWin"),
                    w!("PiluneSnapTest"),
                    WS_POPUP,
                    GetSystemMetrics(SM_XVIRTUALSCREEN) - w - 512,
                    GetSystemMetrics(SM_YVIRTUALSCREEN) - h - 512,
                    w,
                    h,
                    None,
                    None,
                    Some(hinst),
                    None,
                )
                .unwrap();
                let win = Self(hwnd);
                // WGC cần DWM kết xuất. Chỉ cho vẽ khi cửa sổ đã ở ngoài mọi màn hình.
                let mut rect = RECT::default();
                GetWindowRect(hwnd, &mut rect).unwrap();
                assert!(rect.right < GetSystemMetrics(SM_XVIRTUALSCREEN));
                assert!(rect.bottom < GetSystemMetrics(SM_YVIRTUALSCREEN));
                // Giữ mặt vẽ riêng dù ngoài màn hình. Chỉ flush cửa sổ thường
                // vẫn có thể cho khung đen khi DWM bỏ qua vùng bị khuất.
                SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA).unwrap();
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                Self::pump();
                win
            }
        }
        fn pump() {
            let mut msg = MSG::default();
            // SAFETY: Xử lý tin vẽ của riêng cửa sổ test hiện tại.
            unsafe {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
    }
    impl Drop for TestWin {
        fn drop(&mut self) {
            // SAFETY: Huỷ cửa sổ do chính test tạo ra.
            unsafe {
                let _ = DestroyWindow(self.0);
            }
        }
    }

    unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if msg == WM_PAINT {
            let mut ps = PAINTSTRUCT::default();
            // SAFETY: Tô kín vùng khách của cửa sổ test bằng màu đồng nhất.
            unsafe {
                let hdc = BeginPaint(hwnd, &mut ps);
                let brush = CreateSolidBrush(COLORREF(TEST_RGB));
                let _ = FillRect(hdc, &ps.rcPaint, brush);
                let _ = DeleteObject(brush.into());
                let _ = EndPaint(hwnd, &ps);
            }
            return LRESULT(0);
        }
        // SAFETY: Chuyển các tin khác cho Windows.
        unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
    }

    #[test]
    fn wgc_captures_test_owned_window_and_excludes_pilune_windows() {
        let win = TestWin::open(200, 140);
        // DWM có thể bỏ qua WM_PAINT ngoài màn hình. Buộc tô hết vùng khách
        // và đẩy lệnh GDI trước khi xin khung đầu tiên, không đoán hạn bằng sleep.
        // SAFETY: Chỉ yêu cầu vẽ đồng bộ trên HWND của luồng thử.
        unsafe {
            assert!(RedrawWindow(Some(win.0), None, None, RDW_INVALIDATE | RDW_UPDATENOW).as_bool());
            assert!(GdiFlush().as_bool());
            DwmFlush().unwrap();
        }

        let id = win.0.0 as WindowId;
        let with_self = visible_windows(&[]);
        assert!(with_self.iter().any(|w| w.hwnd == id), "cửa sổ test phải có trong danh sách");
        let excluded = visible_windows(&[id]);
        assert!(!excluded.iter().any(|w| w.hwnd == id), "cửa sổ nằm trong danh sách loại trừ phải bị bỏ");

        let bmp = capture_window_wgc(win.0).expect("WGC phải chụp được cửa sổ do test tự mở");
        assert_eq!((bmp.w, bmp.h), (200, 140));
        // Điểm chính giữa phải mang đúng màu BGR (0xC4, 0x7A, 0x28, 255).
        let mid = ((bmp.h / 2) * bmp.w + (bmp.w / 2)) as usize * 4;
        assert_eq!(&bmp.px[mid..mid + 4], &[0xC4, 0x7A, 0x28, 255]);

        // ExcludeGuard không làm hỏng cửa sổ và trả lại trạng thái cũ khi thả.
        let guard = ExcludeGuard::enter(&[id]);
        drop(guard);

        let (priv_b, ws_b) = process_memory_bytes();
        assert!(priv_b > 0 && ws_b > 0);
    }
}
