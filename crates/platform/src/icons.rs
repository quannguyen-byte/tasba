//! Đổi `HICON` / `HBITMAP` sang `Pic` (BGRA nhân sẵn alpha) và lấy icon thật của ứng dụng.

use pilune_core::t;
use std::cell::OnceCell;
use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use std::io;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use pilune_core::data::{Bitmap, Pic};
use windows::Win32::Foundation::{HWND, LPARAM, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, GetDIBits, GetObjectW, HBITMAP, HDC, HGDIOBJ,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatPng, GUID_WICPixelFormat32bppBGRA,
    GUID_WICPixelFormat32bppPBGRA, IWICBitmapSource, IWICImagingFactory, WICBitmapDitherTypeNone,
    WICBitmapEncoderNoCache, WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom,
    WICDecodeMetadataCacheOnLoad,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
    CoInitializeEx, CoTaskMemFree, CoUninitialize, STREAM_SEEK_END, STREAM_SEEK_SET,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    ExtractIconExW, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_NODEREFERENCELINKS, FileOpenDialog,
    IFileOpenDialog, IShellItemImageFactory, SHCreateItemFromParsingName, SHCreateMemStream,
    SIGDN_FILESYSPATH, SIIGBF_ICONONLY, SIIGBF_RESIZETOFIT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, GCLP_HICON, GCLP_HICONSM, GetClassLongPtrW, GetIconInfo, HICON, ICON_BIG,
    ICON_SMALL, ICON_SMALL2, ICONINFO, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_GETICON,
};
use windows::core::{PCWSTR, w};

const MAX_ICON_SIDE: u32 = 4096;
const CUSTOM_ICON_MAX_PX: u32 = 128;
const MAX_CUSTOM_FILE_BYTES: u64 = 25 * 1024 * 1024;

/// Khởi tạo COM STA trong phạm vi gọi hiện tại và dọn sạch khi thoát nếu chính nó vừa khởi tạo.
pub(crate) struct ComGuard {
    uninit: bool,
}

impl ComGuard {
    pub(crate) fn init() -> Self {
        // SAFETY: Khởi tạo COM STA trên luồng hiện tại; nếu luồng đã ở chế độ MTA (RPC_E_CHANGED_MODE) thì bỏ qua CoUninitialize.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        Self { uninit: hr.is_ok() }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.uninit {
            // SAFETY: Khớp 1-1 với lời gọi CoInitializeEx đã trả về S_OK hoặc S_FALSE trên cùng luồng.
            unsafe { CoUninitialize() };
        }
    }
}

thread_local! {
    static WORKER_COM: OnceCell<ComGuard> = const { OnceCell::new() };
}

/// Giữ COM ấm trong lúc luồng chạy và trả đúng một lần khi luồng thoát.
pub(crate) fn ensure_worker_com() {
    WORKER_COM.with(|slot| { slot.get_or_init(ComGuard::init); });
}

pub(crate) fn encode_wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub(crate) fn looks_like_path(id: &str) -> bool {
    let bytes = id.as_bytes();
    id.contains('\\')
        || id.contains('/')
        || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
}

struct OwnedBitmap(HBITMAP);

impl Drop for OwnedBitmap {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            // SAFETY: HBITMAP thuộc sở hữu riêng của OwnedBitmap.
            unsafe {
                let _ = DeleteObject(HGDIOBJ(self.0.0));
            }
        }
    }
}

struct OwnedDc(HDC);

impl Drop for OwnedDc {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            // SAFETY: Memory DC tạo bởi CreateCompatibleDC, giải phóng bằng DeleteDC.
            unsafe {
                let _ = DeleteDC(self.0);
            }
        }
    }
}

struct OwnedIcon(HICON);

impl Drop for OwnedIcon {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            // SAFETY: HICON do ExtractIconExW cấp phát riêng cho OwnedIcon.
            unsafe {
                let _ = DestroyIcon(self.0);
            }
        }
    }
}

fn bitmap_dims(hbm: HBITMAP) -> Option<(u32, u32)> {
    let mut bm = BITMAP::default();
    // SAFETY: Truyền đúng kích thước struct BITMAP để đọc thông tin chiều rộng/cao của HBITMAP hợp lệ.
    let got = unsafe {
        GetObjectW(
            HGDIOBJ(hbm.0),
            size_of::<BITMAP>() as i32,
            Some((&raw mut bm).cast()),
        )
    };
    if got == 0 || bm.bmWidth <= 0 || bm.bmHeight == 0 {
        return None;
    }
    let w = bm.bmWidth as u32;
    let h = bm.bmHeight.unsigned_abs();
    if w == 0 || h == 0 || w > MAX_ICON_SIDE || h > MAX_ICON_SIDE {
        return None;
    }
    Some((w, h))
}

fn read_dib_top_down(hbm: HBITMAP, w: u32, h: u32) -> Option<Vec<u8>> {
    let byte_len = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
    // SAFETY: Tạo memory DC tương thích với màn hình để gọi GetDIBits.
    let dc = OwnedDc(unsafe { CreateCompatibleDC(None) });
    if dc.0.0.is_null() {
        return None;
    }
    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            // Âm để nhận ảnh theo thứ tự từ trên xuống khớp Direct2D.
            biHeight: -(h as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut px = vec![0u8; byte_len];
    // SAFETY: Bộ đệm px có đúng w * h * 4 byte cho định dạng 32-bpp BGRA top-down.
    let lines = unsafe {
        GetDIBits(
            dc.0,
            hbm,
            0,
            h,
            Some(px.as_mut_ptr().cast()),
            &mut bmi,
            DIB_RGB_COLORS,
        )
    };
    (lines > 0).then_some(px)
}

fn premultiply_bgra(px: &mut [u8]) {
    for c in px.as_chunks_mut::<4>().0 {
        let a = u16::from(c[3]);
        if a == 0 {
            c[0] = 0;
            c[1] = 0;
            c[2] = 0;
        } else if a < 255 {
            c[0] = ((u16::from(c[0]) * a + 127) / 255) as u8;
            c[1] = ((u16::from(c[1]) * a + 127) / 255) as u8;
            c[2] = ((u16::from(c[2]) * a + 127) / 255) as u8;
        }
    }
}

fn has_visible_pixel(px: &[u8]) -> bool {
    px.as_chunks::<4>().0.iter().any(|c| c[3] != 0)
}

/// Đổi `HBITMAP` sang `Pic` (BGRA nhân sẵn alpha, thứ tự từ trên xuống).
pub(crate) fn from_hbitmap(hbm: HBITMAP) -> Option<Pic> {
    if hbm.0.is_null() {
        return None;
    }
    let (w, h) = bitmap_dims(hbm)?;
    let mut px = read_dib_top_down(hbm, w, h)?;

    if has_visible_pixel(&px) {
        // IShellItemImageFactory thường trả về BGRA đã nhân sẵn alpha, nhưng vài nguồn cũ trả alpha thẳng.
        let needs_premul = px
            .as_chunks::<4>()
            .0
            .iter()
            .any(|c| c[0] > c[3] || c[1] > c[3] || c[2] > c[3]);
        if needs_premul {
            premultiply_bgra(&mut px);
        }
    } else if px.iter().any(|&b| b != 0) {
        // Ảnh 24-bpp hoặc DIB 32-bpp không mang kênh alpha: coi toàn bộ là đục.
        for c in px.as_chunks_mut::<4>().0 {
            c[3] = 255;
        }
    } else {
        return None;
    }

    Some(Pic(Arc::new(Bitmap { w, h, px })))
}

/// Đổi `HICON` sang `Pic` (BGRA nhân sẵn alpha). Icon kiểu cũ không có kênh alpha thì dựng lại từ mặt nạ.
pub fn from_hicon(h: isize) -> Option<Pic> {
    if h == 0 {
        return None;
    }
    let hicon = HICON(h as *mut c_void);
    let mut info = ICONINFO::default();
    // SAFETY: GetIconInfo tạo bản sao hbmColor và hbmMask thuộc quyền sở hữu của người gọi.
    if unsafe { GetIconInfo(hicon, &mut info) }.is_err() {
        return None;
    }
    let color = OwnedBitmap(info.hbmColor);
    let mask = OwnedBitmap(info.hbmMask);

    if !color.0.0.is_null() {
        let (w, h) = bitmap_dims(color.0)?;
        let mut px = read_dib_top_down(color.0, w, h)?;

        if has_visible_pixel(&px) {
            // HICON 32-bpp tiêu chuẩn lưu kênh màu thẳng (chưa nhân alpha).
            premultiply_bgra(&mut px);
        } else if !mask.0.0.is_null() {
            let mask_px = read_dib_top_down(mask.0, w, h)?;
            for (dst, m) in px
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(mask_px.as_chunks::<4>().0.iter())
            {
                // Trong mặt nạ AND, bit 0 (đen) là điểm đục, bit 1 (trắng) là trong suốt.
                if m[0] == 0 && m[1] == 0 && m[2] == 0 {
                    dst[3] = 255;
                } else {
                    *dst = [0, 0, 0, 0];
                }
            }
        } else if px.iter().any(|&b| b != 0) {
            for c in px.as_chunks_mut::<4>().0 {
                c[3] = 255;
            }
        }

        if !has_visible_pixel(&px) {
            return None;
        }
        return Some(Pic(Arc::new(Bitmap { w, h, px })));
    }

    // Icon đơn sắc không có hbmColor: hbmMask cao gấp đôi, nửa trên là mặt nạ AND, nửa dưới là XOR.
    if mask.0.0.is_null() {
        return None;
    }
    let (w, mask_h) = bitmap_dims(mask.0)?;
    if mask_h < 2 || !mask_h.is_multiple_of(2) {
        return None;
    }
    let h = mask_h / 2;
    let mask_px = read_dib_top_down(mask.0, w, mask_h)?;
    let half = (w * h * 4) as usize;
    let (and_plane, xor_plane) = mask_px.split_at(half);
    let mut px = Vec::with_capacity(half);
    for (a, x) in and_plane
        .as_chunks::<4>()
        .0
        .iter()
        .zip(xor_plane.as_chunks::<4>().0.iter())
    {
        let and_bit = a[0] != 0;
        let xor_bit = x[0] != 0;
        let out = match (and_bit, xor_bit) {
            (false, false) => [0, 0, 0, 255],
            (false, true) | (true, true) => [255, 255, 255, 255],
            (true, false) => [0, 0, 0, 0],
        };
        px.extend_from_slice(&out);
    }
    if !has_visible_pixel(&px) {
        return None;
    }
    Some(Pic(Arc::new(Bitmap { w, h, px })))
}

fn shell_item_icon(parsing_name: &str, px: u32) -> Option<Pic> {
    let wide = encode_wide_nul(parsing_name);
    // SAFETY: COM đã khởi tạo qua ComGuard; wide kết thúc bằng NUL.
    let factory: IShellItemImageFactory =
        unsafe { SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None) }.ok()?;
    let size = SIZE {
        cx: px as i32,
        cy: px as i32,
    };
    // SAFETY: factory là đối tượng COM hợp lệ trên luồng hiện tại; HBITMAP trả về thuộc quyền sở hữu của OwnedBitmap.
    let hbm = unsafe {
        factory
            .GetImage(size, SIIGBF_ICONONLY)
            .or_else(|_| factory.GetImage(size, SIIGBF_RESIZETOFIT))
    }
    .ok()?;
    let owned = OwnedBitmap(hbm);
    from_hbitmap(owned.0)
}

/// Hình tờ giấy trắng Windows đưa ra khi không biết icon, ví dụ với mã thông báo của Edge. So với icon của một file
/// chắc chắn không có loại.
fn is_blank_page(pic: &Pic, px: u32) -> bool {
    static BLANK: Mutex<Vec<(u32, Option<Pic>)>> = Mutex::new(Vec::new());
    let mut known = BLANK.lock().unwrap();
    if !known.iter().any(|k| k.0 == px) {
        if known.len() >= 8 { known.remove(0); }
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        known.push((px, shell_item_icon(&format!(r"{root}\System32\drivers\etc\hosts"), px)));
    }
    known.iter().any(|(at, blank)| *at == px && blank.as_ref().is_some_and(|b| b.0.px == pic.0.px))
}

/// Icon Windows hiện cho file này, kể cả khi file không nhúng icon nào.
pub(crate) fn plain_icon(path: &str, px: u32) -> Option<Pic> {
    let _com = ComGuard::init();
    shell_item_icon(path, px)
}

pub(crate) fn icon_from_exe(exe_path: &str, px: u32) -> Option<Pic> {
    if exe_path.is_empty() || px == 0 || !Path::new(exe_path).is_file() {
        return None;
    }
    let wide = encode_wide_nul(exe_path);
    // Kiểm tra file có thật sự nhúng icon hay không để tránh Windows trả về icon mặc định chung.
    // SAFETY: wide kết thúc bằng NUL; chỉ đếm số icon nhúng trong file.
    let embedded = unsafe { ExtractIconExW(PCWSTR(wide.as_ptr()), -1, None, None, 0) };
    if embedded == 0 {
        return None;
    }
    if let Some(pic) = shell_item_icon(exe_path, px) {
        return Some(pic);
    }

    let mut large = HICON::default();
    let mut small = HICON::default();
    // SAFETY: wide kết thúc bằng NUL; large và small sẽ được giải phóng bởi OwnedIcon.
    let count = unsafe {
        ExtractIconExW(
            PCWSTR(wide.as_ptr()),
            0,
            Some(&mut large),
            Some(&mut small),
            1,
        )
    };
    let large = OwnedIcon(large);
    let small = OwnedIcon(small);
    if count == 0 {
        return None;
    }
    let picked = if px >= 24 && !large.0.0.is_null() {
        large.0
    } else if !small.0.0.is_null() {
        small.0
    } else {
        large.0
    };
    from_hicon(picked.0 as isize)
}

/// Lấy icon thật từ chính cửa sổ (`WM_GETICON` có giới hạn thời gian rồi tới icon lớp cửa sổ).
pub(crate) fn from_window(hwnd: HWND) -> Option<Pic> {
    if hwnd.0.is_null() {
        return None;
    }
    for kind in [ICON_BIG, ICON_SMALL2, ICON_SMALL] {
        let mut raw = 0usize;
        // SAFETY: SMTO_ABORTIFHUNG tránh treo nếu cửa sổ đích không phản hồi; icon trả về thuộc sở hữu của cửa sổ đích.
        let ok = unsafe {
            SendMessageTimeoutW(
                hwnd,
                WM_GETICON,
                WPARAM(kind as usize),
                LPARAM(0),
                SMTO_ABORTIFHUNG,
                100,
                Some(&mut raw),
            )
        };
        if ok.0 != 0
            && raw != 0
            && let Some(pic) = from_hicon(raw as isize)
        {
            return Some(pic);
        }
    }
    for idx in [GCLP_HICON, GCLP_HICONSM] {
        // SAFETY: Chỉ đọc handle icon của lớp cửa sổ, không sở hữu hay huỷ handle.
        let raw = unsafe { GetClassLongPtrW(hwnd, idx) };
        if raw != 0
            && let Some(pic) = from_hicon(raw as isize)
        {
            return Some(pic);
        }
    }
    None
}

/// Lấy icon thật của app theo AppUserModelID qua `shell:AppsFolder`, hoặc từ file exe.
/// Không lấy được thì trả về `None`, không thay bằng hình khác.
pub fn icon_of(id: &str, px: u32) -> Option<Pic> {
    if id.is_empty() || px == 0 {
        return None;
    }
    let _com = ComGuard::init();
    if looks_like_path(id) {
        icon_from_exe(id, px)
    } else {
        shell_item_icon(&format!("shell:AppsFolder\\{id}"), px).filter(|pic| !is_blank_page(pic, px))
    }
}

/// Thứ tự lấy icon thật cho app: AppUserModelID qua `shell:AppsFolder`, rồi icon exe, rồi icon cửa sổ.
pub(crate) fn icon_for_app(id: &str, exe: Option<&str>, hwnd: Option<HWND>, px: u32) -> Option<Pic> {
    app_image(id, exe, hwnd, px).map(|pic| fit_app_icon(pic, px))
}

fn app_image(id: &str, exe: Option<&str>, hwnd: Option<HWND>, px: u32) -> Option<Pic> {
    if let Some(pic) = icon_of(id, px) {
        return Some(pic);
    }
    if let Some(exe_path) = exe
        && !exe_path.eq_ignore_ascii_case(id)
    {
        let _com = ComGuard::init();
        if let Some(pic) = icon_from_exe(exe_path, px) {
            return Some(pic);
        }
    }
    hwnd.and_then(from_window)
}

fn is_safe_icon_filename(name: &str) -> bool {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains(['\\', '/', ':', '\0'])
    {
        return false;
    }
    Path::new(name).file_name().and_then(|s| s.to_str()) == Some(name)
}

pub(crate) fn decode_wic_bytes(bytes: &[u8], max_px: u32) -> Option<Pic> {
    if bytes.is_empty() || max_px == 0 {
        return None;
    }
    let _com = ComGuard::init();
    // SAFETY: COM STA đã khởi tạo; WIC giải mã khung ảnh phù hợp nhất trong bộ nhớ sang 32bppPBGRA.
    unsafe {
        let stream = SHCreateMemStream(Some(bytes))?;
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let decoder = factory
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnLoad)
            .ok()?;
        let count = decoder.GetFrameCount().ok()?.max(1);
        let mut best_idx = 0u32;
        let mut best_score: Option<(bool, u32)> = None;
        for idx in 0..count {
            if let Ok(frame) = decoder.GetFrame(idx) {
                let (mut w, mut h) = (0u32, 0u32);
                if frame.GetSize(&mut w, &mut h).is_ok()
                    && w > 0
                    && h > 0
                    && w <= MAX_ICON_SIDE
                    && h <= MAX_ICON_SIDE
                {
                    let side = w.max(h);
                    // Ưu tiên khung lớn nhất vẫn >= max_px (gần max_px nhất), không thì khung lớn nhất có sẵn.
                    let big_enough = side >= max_px;
                    let better = match best_score {
                        None => true,
                        Some((prev_ok, prev_side)) => match (big_enough, prev_ok) {
                            (true, false) => true,
                            (false, true) => false,
                            (true, true) => side < prev_side,
                            (false, false) => side > prev_side,
                        },
                    };
                    if better {
                        best_score = Some((big_enough, side));
                        best_idx = idx;
                    }
                }
            }
        }
        let frame = decoder.GetFrame(best_idx).ok()?;
        let (mut w, mut h) = (0u32, 0u32);
        frame.GetSize(&mut w, &mut h).ok()?;
        if w == 0 || h == 0 || w > MAX_ICON_SIDE || h > MAX_ICON_SIDE {
            return None;
        }
        let conv = factory.CreateFormatConverter().ok()?;
        conv.Initialize(
            &frame,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )
        .ok()?;
        let (dst_w, dst_h, source): (u32, u32, IWICBitmapSource) = if w > max_px || h > max_px {
            let scale = (max_px as f64 / w as f64).min(max_px as f64 / h as f64);
            let dw = ((w as f64 * scale).round() as u32).clamp(1, max_px);
            let dh = ((h as f64 * scale).round() as u32).clamp(1, max_px);
            let scaler = factory.CreateBitmapScaler().ok()?;
            scaler
                .Initialize(&conv, dw, dh, WICBitmapInterpolationModeFant)
                .ok()?;
            (dw, dh, scaler.into())
        } else {
            (w, h, conv.into())
        };
        let stride = dst_w.checked_mul(4)?;
        let len = (stride as usize).checked_mul(dst_h as usize)?;
        let mut px = vec![0u8; len];
        source.CopyPixels(std::ptr::null(), stride, &mut px).ok()?;
        if !has_visible_pixel(&px) {
            return None;
        }
        Some(Pic(Arc::new(Bitmap {
            w: dst_w,
            h: dst_h,
            px,
        })))
    }
}

pub(crate) fn decode_wic_file(path: &Path, max_px: u32) -> Option<Pic> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_CUSTOM_FILE_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    decode_wic_bytes(&bytes, max_px)
}

pub(crate) fn encode_png_wic(bmp: &Bitmap) -> io::Result<Vec<u8>> {
    let expected = (bmp.w as usize)
        .checked_mul(bmp.h as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, t!("kích thước ảnh tràn", "Image size overflow")))?;
    if bmp.w == 0 || bmp.h == 0 || bmp.px.len() < expected {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, t!("ảnh rỗng", "Empty image")));
    }
    let mut straight = Vec::with_capacity(expected);
    for c in bmp.px[..expected].as_chunks::<4>().0 {
        let a = c[3];
        if a == 0 {
            straight.extend_from_slice(&[0, 0, 0, 0]);
        } else if a == 255 {
            straight.extend_from_slice(c);
        } else {
            let a32 = u32::from(a);
            let unp = |v: u8| ((u32::from(v) * 255 + a32 / 2) / a32).min(255) as u8;
            straight.extend_from_slice(&[unp(c[0]), unp(c[1]), unp(c[2]), a]);
        }
    }
    let _com = ComGuard::init();
    // SAFETY: COM STA đã khởi tạo; ghi khung 32bppBGRA vào memory stream bằng WIC PNG encoder rồi đọc lại byte.
    unsafe {
        let stream = SHCreateMemStream(None)
            .ok_or_else(|| io::Error::other(t!("không tạo được luồng nhớ", "Could not create memory stream")))?;
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| io::Error::from_raw_os_error(e.code().0))?;
        let encoder = factory
            .CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())
            .map_err(|e| io::Error::from_raw_os_error(e.code().0))?;
        encoder
            .Initialize(&stream, WICBitmapEncoderNoCache)
            .map_err(|e| io::Error::from_raw_os_error(e.code().0))?;
        let mut frame = None;
        let mut props = None;
        encoder
            .CreateNewFrame(&mut frame, &mut props)
            .map_err(|e| io::Error::from_raw_os_error(e.code().0))?;
        let frame = frame.ok_or_else(|| io::Error::other(t!("thiếu khung PNG", "Missing PNG frame")))?;
        frame
            .Initialize(props.as_ref())
            .map_err(|e| io::Error::from_raw_os_error(e.code().0))?;
        frame
            .SetSize(bmp.w, bmp.h)
            .map_err(|e| io::Error::from_raw_os_error(e.code().0))?;
        let mut fmt = GUID_WICPixelFormat32bppBGRA;
        frame
            .SetPixelFormat(&mut fmt)
            .map_err(|e| io::Error::from_raw_os_error(e.code().0))?;
        if fmt != GUID_WICPixelFormat32bppBGRA {
            return Err(io::Error::other(t!("bộ mã hoá PNG không nhận định dạng 32bppBGRA", "PNG encoder rejected 32bppBGRA")));
        }
        frame
            .WritePixels(bmp.h, bmp.w * 4, &straight)
            .map_err(|e| io::Error::from_raw_os_error(e.code().0))?;
        frame
            .Commit()
            .map_err(|e| io::Error::from_raw_os_error(e.code().0))?;
        encoder
            .Commit()
            .map_err(|e| io::Error::from_raw_os_error(e.code().0))?;

        let mut end = 0u64;
        stream
            .Seek(0, STREAM_SEEK_END, Some(&mut end))
            .map_err(|e| io::Error::from_raw_os_error(e.code().0))?;
        let total = usize::try_from(end).map_err(|_| io::Error::other(t!("ảnh PNG quá lớn", "PNG too large")))?;
        stream
            .Seek(0, STREAM_SEEK_SET, None)
            .map_err(|e| io::Error::from_raw_os_error(e.code().0))?;
        let mut out = vec![0u8; total];
        let mut offset = 0usize;
        while offset < total {
            let mut got = 0u32;
            let want = (total - offset).min(u32::MAX as usize) as u32;
            let hr = stream.Read(out[offset..].as_mut_ptr().cast(), want, Some(&mut got));
            if hr.is_err() || got == 0 {
                return Err(io::Error::other(t!("không đọc đủ dữ liệu PNG", "Incomplete PNG data")));
            }
            offset += got as usize;
        }
        Ok(out)
    }
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Mở hộp thoại chọn file của Windows (`IFileOpenDialog`) cho `.png .ico .exe .lnk`.
/// Phải gọi trên luồng nền có COM STA, không chặn luồng giao diện.
pub fn pick_icon_file() -> Option<PathBuf> {
    let _com = ComGuard::init();
    // SAFETY: COM STA đã khởi tạo; chuỗi bộ lọc sống suốt lời gọi SetFileTypes và Show; PWSTR được giải phóng bằng CoTaskMemFree.
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let _ = dialog.SetTitle(t!(w!("Chọn icon"), w!("Choose icon")));
        if let Ok(opts) = dialog.GetOptions() {
            let _ = dialog.SetOptions(
                opts | FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM | FOS_NODEREFERENCELINKS,
            );
        }
        let specs = [COMDLG_FILTERSPEC {
            pszName: t!(w!("Icon và ứng dụng (*.png; *.ico; *.exe; *.lnk)"), w!("Icons and apps (*.png; *.ico; *.exe; *.lnk)")),
            pszSpec: w!("*.png;*.ico;*.exe;*.lnk"),
        }];
        let _ = dialog.SetFileTypes(&specs);
        crate::files::with_dialog_owner(|owner| dialog.Show(owner)).ok()?;
        let item = dialog.GetResult().ok()?;
        let raw = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = raw.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(raw.0.cast()));
        path
    }
}

/// Đọc icon từ `.png`, `.ico`, `.exe` hoặc `.lnk`, chép dạng PNG đặt tên theo mã băm vào `icon_dir`.
pub fn import_custom_icon(src: &Path, icon_dir: &Path) -> io::Result<(String, Pic)> {
    if !src.is_file() {
        return Err(io::Error::new(io::ErrorKind::NotFound, t!("không thấy file icon", "Icon file missing")));
    }
    let ext = src
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    let src_str = src
        .to_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, t!("đường dẫn không hợp lệ", "Invalid path")))?;
    let pic = match ext.as_str() {
        "png" => decode_wic_file(src, CUSTOM_ICON_MAX_PX),
        "ico" => {
            let _com = ComGuard::init();
            decode_wic_file(src, CUSTOM_ICON_MAX_PX)
                .or_else(|| shell_item_icon(src_str, CUSTOM_ICON_MAX_PX))
        }
        "exe" => {
            let _com = ComGuard::init();
            icon_from_exe(src_str, CUSTOM_ICON_MAX_PX).or_else(|| icon_from_exe(src_str, 48))
        }
        "lnk" => {
            let _com = ComGuard::init();
            shell_item_icon(src_str, CUSTOM_ICON_MAX_PX)
                .filter(|p| !is_blank_page(p, CUSTOM_ICON_MAX_PX))
                .or_else(|| shell_item_icon(src_str, 48).filter(|p| !is_blank_page(p, 48)))
        }
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                t!("chỉ nhận file .png, .ico, .exe hoặc .lnk", "Use .png, .ico, .exe or .lnk"),
            ));
        }
    }
    .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, t!("không đọc được hình từ file đã chọn", "Could not read selected image")))?;

    let png = encode_png_wic(&pic.0)?;
    let filename = format!("{:016x}.png", fnv1a_64(&png));
    std::fs::create_dir_all(icon_dir)?;
    let dst = icon_dir.join(&filename);
    if !dst.exists() {
        let tmp = icon_dir.join(format!("{filename}.{}.tmp", std::process::id()));
        std::fs::write(&tmp, &png)?;
        if std::fs::rename(&tmp, &dst).is_err() {
            let _ = std::fs::remove_file(&tmp);
            if !dst.exists() {
                std::fs::write(&dst, &png)?;
            }
        }
    }
    Ok((filename, pic))
}

/// Nạp icon riêng từ thư mục `icon_dir` theo tên file đã lưu trong cấu hình. File mất hoặc hỏng trả về `None`.
pub fn load_custom_icon(icon_dir: &Path, filename: &str, px: u32) -> Option<Pic> {
    if !is_safe_icon_filename(filename) || px == 0 {
        return None;
    }
    let path = icon_dir.join(filename);
    decode_wic_file(&path, px)
}

pub fn load_custom_icons(
    icon_dir: &Path,
    entries: &BTreeMap<String, String>,
    px: u32,
) -> HashMap<String, Pic> {
    let mut out = HashMap::new();
    for (id, file) in entries {
        if let Some(pic) = load_custom_icon(icon_dir, file, px) {
            out.insert(id.clone(), pic);
        }
    }
    out
}

fn fit_app_icon(pic: Pic, px: u32) -> Pic {
    // Chừa gấp đôi cỡ yêu cầu cho màn DPI cao, không phóng ảnh nhỏ.
    let side = px.saturating_mul(2).max(1);
    if pic.0.w.max(pic.0.h) > side {
        pic.0.shrunk(side)
    } else {
        pic
    }
}

/// Put a circular portrait on a premultiplied browser icon. The pale rim keeps
/// the portrait legible over a dark icon and at the 16 px preview size.
pub fn profile_badge(base: &Pic, portrait: &Pic) -> Pic {
    let (b, p) = (&base.0, &portrait.0);
    let side = b.w.min(b.h);
    let crop = p.w.min(p.h);
    if side < 4 || crop == 0 { return base.clone() }
    let d = (side * 9 / 16).max(2);
    let radius = d as f32 / 2.;
    let mut px = b.px.clone();
    for y in 0..d {
        for x in 0..d {
            let dist = (x as f32 + 0.5 - radius).hypot(y as f32 + 0.5 - radius);
            if dist > radius { continue }
            let src = (((p.h - crop) / 2 + y * crop / d) * p.w + (p.w - crop) / 2 + x * crop / d) as usize * 4;
            let dst = ((b.h - d + y) * b.w + b.w - d + x) as usize * 4;
            let out = &mut px[dst..dst + 4];
            out.fill(255);
            if dist <= radius - (side as f32 / 24.).max(1.) {
                for (ch, byte) in out[..3].iter_mut().enumerate() {
                    *byte = p.px[src + ch].saturating_add(255 - p.px[src + 3]);
                }
            }
        }
    }
    Pic(Arc::new(Bitmap { w: b.w, h: b.h, px }))
}

#[test]
fn perf_icon() {
    let big = Pic(Arc::new(Bitmap { w: 256, h: 256, px: vec![255; 256 * 256 * 4] }));
    let small = fit_app_icon(big, 48);
    assert_eq!(small.0.px.len(), 96 * 96 * 4);
    assert!(Arc::ptr_eq(&small.0, &fit_app_icon(small.clone(), 48).0));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blank_page_is_not_an_app_icon() {
        let _com = ComGuard::init();
        let file = std::env::temp_dir().join(format!("pilune-untyped-{}", std::process::id()));
        std::fs::write(&file, b"x").unwrap();
        let page = shell_item_icon(&file.to_string_lossy(), 48).unwrap();
        std::fs::remove_file(&file).unwrap();
        assert!(is_blank_page(&page, 48));
        let real = icon_of("windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel", 48);
        assert!(!is_blank_page(&real.expect("app Cài đặt của Windows"), 48));
    }
    use windows::Win32::Graphics::Gdi::{CreateBitmap, CreateDIBSection};
    use windows::Win32::UI::WindowsAndMessaging::CreateIconIndirect;

    fn make_dib_32(w: u32, h: u32, bgra: &[[u8; 4]]) -> HBITMAP {
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        // SAFETY: Truyền header 32-bpp hợp lệ cho CreateDIBSection và chép đủ w*h điểm ảnh.
        unsafe {
            let hbm = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
                .expect("CreateDIBSection thất bại");
            assert!(!bits.is_null());
            let dst = std::slice::from_raw_parts_mut(bits as *mut u8, (w * h * 4) as usize);
            for (i, px) in bgra.iter().enumerate() {
                dst[i * 4..i * 4 + 4].copy_from_slice(px);
            }
            hbm
        }
    }

    fn make_mono_bitmap(w: u32, h: u32, rows_msb: &[u16]) -> HBITMAP {
        // SAFETY: rows_msb chứa đúng h hàng 16-bit (stride chẵn 2 byte cho w <= 16).
        unsafe { CreateBitmap(w as i32, h as i32, 1, 1, Some(rows_msb.as_ptr().cast())) }
    }

    fn make_test_icon(color: Option<HBITMAP>, mask: HBITMAP) -> OwnedIcon {
        let info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: color.unwrap_or_default(),
        };
        // SAFETY: ICONINFO chứa HBITMAP hợp lệ, giải phóng ngay sau khi CreateIconIndirect sao chép.
        unsafe {
            let icon = CreateIconIndirect(&info).expect("CreateIconIndirect thất bại");
            if let Some(c) = color {
                let _ = DeleteObject(HGDIOBJ(c.0));
            }
            let _ = DeleteObject(HGDIOBJ(mask.0));
            OwnedIcon(icon)
        }
    }

    #[test]
    fn from_hicon_null_returns_none() {
        assert!(from_hicon(0).is_none());
    }

    #[test]
    fn from_hicon_premultiplies_32bpp_straight_alpha() {
        let color = make_dib_32(2, 1, &[[200, 100, 255, 128], [255, 255, 255, 0]]);
        let mask = make_mono_bitmap(2, 1, &[0x0000]);
        let icon = make_test_icon(Some(color), mask);

        let pic = from_hicon(icon.0.0 as isize).expect("phải đổi được HICON 32-bpp");
        assert_eq!((pic.0.w, pic.0.h), (2, 1));
        assert_eq!(&pic.0.px[0..4], &[100, 50, 128, 128]);
        assert_eq!(&pic.0.px[4..8], &[0, 0, 0, 0]);
    }

    #[test]
    fn from_hicon_legacy_reconstructs_alpha_from_mask() {
        let color = make_dib_32(2, 1, &[[10, 20, 30, 0], [99, 88, 77, 0]]);
        let mask_bytes: [u16; 1] = [u16::from_le_bytes([0b0100_0000, 0])];
        let mask = make_mono_bitmap(2, 1, &mask_bytes);
        let icon = make_test_icon(Some(color), mask);

        let pic = from_hicon(icon.0.0 as isize).expect("phải dựng được alpha từ mặt nạ");
        assert_eq!((pic.0.w, pic.0.h), (2, 1));
        assert_eq!(&pic.0.px[0..4], &[10, 20, 30, 255]);
        assert_eq!(&pic.0.px[4..8], &[0, 0, 0, 0]);
    }

    #[test]
    fn from_hicon_monochrome_without_color_bitmap() {
        let rows = [
            u16::from_le_bytes([0b0100_0000, 0]),
            u16::from_le_bytes([0b1000_0000, 0]),
        ];
        let mask = make_mono_bitmap(2, 2, &rows);
        let icon = make_test_icon(None, mask);

        let pic = from_hicon(icon.0.0 as isize).expect("phải đổi được icon đơn sắc");
        assert_eq!((pic.0.w, pic.0.h), (2, 1));
        assert_eq!(&pic.0.px[0..4], &[255, 255, 255, 255]);
        assert_eq!(&pic.0.px[4..8], &[0, 0, 0, 0]);
    }

    #[test]
    fn icon_of_missing_returns_none() {
        assert!(icon_of("Pilune.DoesNotExist.AppId!App", 32).is_none());
        assert!(icon_of(r"c:\khong-ton-tai-pilune\khong-co.exe", 32).is_none());
    }

    #[test]
    fn icon_of_system_exe_and_aumid_returns_valid_pic() {
        let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
        let explorer = Path::new(&windir).join("explorer.exe");
        let explorer_str = explorer.to_str().expect("đường dẫn WINDIR hợp lệ");
        let pic = icon_of(explorer_str, 32).expect("explorer.exe phải có icon nhúng");
        assert!(pic.0.w > 0 && pic.0.h > 0);
        assert_eq!(pic.0.px.len(), (pic.0.w * pic.0.h * 4) as usize);
        assert!(has_visible_pixel(&pic.0.px));

        // File chạy của chính bài test không nhúng icon phải trả về None, không thay bằng hình mặc định.
        if let Ok(self_exe) = std::env::current_exe()
            && let Some(path) = self_exe.to_str()
        {
            assert!(icon_of(path, 32).is_none());
        }
    }

    #[test]
    fn custom_icon_import_and_load_png_ico_exe_lnk_and_reject_corrupt_or_traversal() {
        let dir = std::env::temp_dir().join(format!("pilune-icon-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = dir.join("store");

        // 1. Tạo file .ico 1x1 32-bpp hợp lệ (BMP DIB bên trong ICO).
        let mut ico = Vec::new();
        ico.extend_from_slice(&[0, 0, 1, 0, 1, 0]); // ICONDIR
        let dib_size: u32 = 40 + 4 + 4; // BITMAPINFOHEADER + 1 px BGRA + 1 row AND mask (4B aligned)
        ico.extend_from_slice(&[1, 1, 0, 0, 1, 0, 32, 0]); // w=1, h=1, colors=0, res=0, planes=1, bpp=32
        ico.extend_from_slice(&dib_size.to_le_bytes());
        ico.extend_from_slice(&22u32.to_le_bytes()); // offset = 6 + 16
        ico.extend_from_slice(&40u32.to_le_bytes()); // biSize
        ico.extend_from_slice(&1i32.to_le_bytes()); // biWidth
        ico.extend_from_slice(&2i32.to_le_bytes()); // biHeight (color + mask)
        ico.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
        ico.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
        ico.extend_from_slice(&[0u8; 24]); // compression..important
        ico.extend_from_slice(&[40, 160, 255, 255]); // 1 pixel BGRA đục
        ico.extend_from_slice(&[0, 0, 0, 0]); // AND mask = 0 (đục)
        let ico_path = dir.join("sample.ico");
        std::fs::write(&ico_path, &ico).unwrap();

        let (ico_name, ico_pic) = import_custom_icon(&ico_path, &store).expect("nhập .ico phải đạt");
        assert!(ico_name.ends_with(".png") && !ico_name.contains(['\\', '/']));
        assert!(has_visible_pixel(&ico_pic.0.px));
        let loaded_ico = load_custom_icon(&store, &ico_name, 48).expect("đọc lại icon vừa nhập");
        assert!(has_visible_pixel(&loaded_ico.0.px));

        // 2. Nhập chính file .png vừa sinh làm nguồn .png -> ra cùng mã băm nội dung.
        let png_src = store.join(&ico_name);
        let (png_name, png_pic) = import_custom_icon(&png_src, &store).expect("nhập .png phải đạt");
        assert!(png_name.ends_with(".png"));
        assert!(has_visible_pixel(&png_pic.0.px));

        // 3. Nhập .exe (explorer.exe).
        let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
        let explorer = Path::new(&windir).join("explorer.exe");
        let (exe_name, exe_pic) = import_custom_icon(&explorer, &store).expect("nhập .exe phải đạt");
        assert!(exe_name.ends_with(".png") && has_visible_pixel(&exe_pic.0.px));
        assert!(load_custom_icon(&store, &exe_name, 48).is_some());

        // 4. Tạo .lnk tạm trỏ tới explorer.exe bằng IShellLinkW rồi nhập.
        let lnk_path = dir.join("sample.lnk");
        {
            use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile};
            use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
            use windows::core::Interface;
            let _com = ComGuard::init();
            // SAFETY: Tạo lối tắt tạm trong thư mục test rồi giải phóng COM theo ComGuard.
            unsafe {
                let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
                let target_w = encode_wide_nul(explorer.to_str().unwrap());
                link.SetPath(PCWSTR(target_w.as_ptr())).unwrap();
                let persist: IPersistFile = link.cast().unwrap();
                let lnk_w = encode_wide_nul(lnk_path.to_str().unwrap());
                persist.Save(PCWSTR(lnk_w.as_ptr()), true).unwrap();
            }
        }
        let (lnk_name, lnk_pic) = import_custom_icon(&lnk_path, &store).expect("nhập .lnk phải đạt");
        assert!(lnk_name.ends_with(".png") && has_visible_pixel(&lnk_pic.0.px));

        // 5. Từ chối đuôi lạ, file hỏng, file mất và tên file leo thư mục.
        let txt_path = dir.join("invalid.txt");
        std::fs::write(&txt_path, b"hello").unwrap();
        assert!(import_custom_icon(&txt_path, &store).is_err());

        let corrupt_png = store.join("broken.png");
        std::fs::write(&corrupt_png, b"not a png").unwrap();
        assert!(import_custom_icon(&corrupt_png, &store).is_err());
        assert!(load_custom_icon(&store, "broken.png", 48).is_none());
        assert!(load_custom_icon(&store, "missing.png", 48).is_none());
        assert!(load_custom_icon(&store, r"..\mau.ico", 48).is_none());
        assert!(load_custom_icon(&store, "a/b.png", 48).is_none());
        assert!(load_custom_icon(&store, r"C:\Windows\explorer.exe", 48).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
