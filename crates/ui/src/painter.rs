//! Tầng vẽ Direct2D:
//! - Vẽ thẳng lên `CompositionDrawingSurface` qua một thiết bị D3D11 WARP dùng chung cho cả tiến trình.
//! - Vẽ ra [`Bitmap`] trong bộ nhớ qua WIC cho `paint`, `paint_layer` và công cụ so ảnh mẫu.

use std::time::Duration;

use pilune_core::data::Bitmap;
use windows::Foundation::Numerics::Matrix3x2;
use windows::Foundation::Size;
use windows::Graphics::DirectX::{DirectXAlphaMode, DirectXPixelFormat};
use windows::UI::Composition::{
    CompositionDrawingSurface, CompositionGraphicsDevice, Compositor,
};
use windows::Win32::Foundation::POINT;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_SOFTWARE,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateFactory, ID2D1Device, ID2D1DeviceContext,
    ID2D1Factory1, ID2D1RenderTarget,
};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1,
    D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGIDevice3};
use windows::Win32::Graphics::Imaging::{
    GUID_WICPixelFormat32bppPBGRA, IWICBitmap, IWICImagingFactory, WICBitmapCacheOnLoad,
    WICBitmapLockRead, WICRect,
};
use windows::Win32::System::Memory::{HeapOptimizeResources, HeapSetInformation};
use windows::Win32::System::SystemServices::{
    HEAP_OPTIMIZE_RESOURCES_CURRENT_VERSION, HEAP_OPTIMIZE_RESOURCES_INFORMATION,
};
use windows::Win32::System::WinRT::Composition::{
    ICompositionDrawingSurfaceInterop, ICompositorInterop,
};
use windows::core::Interface;

/// Bỏ một lúc chừng này bố cục chữ thì đáng trả bộ nhớ về cho Windows.
const MANY_SHAPES: usize = 40;
/// Hoặc khi các mặt vẽ đã bỏ cộng lại chừng này byte. Thanh đổi con số mỗi giây cũng bỏ mặt vẽ nhỏ, phải lâu mới tới ngưỡng.
const MUCH_FREED: usize = 4 << 20;

thread_local! {
    /// Số byte mặt vẽ đã bỏ kể từ lần dọn trước.
    static FREED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Ghi nhận một mặt vẽ vừa bỏ. WARP giữ lại bộ nhớ của nó tới khi được bảo dọn.
pub fn note_freed(bytes: usize) {
    FREED.with(|f| f.set(f.get() + bytes));
}

const FEATURE_LEVELS: &[D3D_FEATURE_LEVEL] = &[
    D3D_FEATURE_LEVEL_11_1,
    D3D_FEATURE_LEVEL_11_0,
    D3D_FEATURE_LEVEL_10_1,
    D3D_FEATURE_LEVEL_10_0,
];

pub(crate) fn create_d2d_factory() -> windows::core::Result<ID2D1Factory1> {
    // SAFETY: Tạo ID2D1Factory1 đơn luồng cho luồng hiện tại.
    unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) }
}

/// Vẽ bằng Direct2D phần mềm lên `IWICBitmap` rồi trả về [`Bitmap`] BGRA nhân sẵn alpha.
pub(crate) fn render_wic(
    d2d: &ID2D1Factory1,
    wic: &IWICImagingFactory,
    w: u32,
    h: u32,
    draw: &dyn Fn(&ID2D1RenderTarget),
) -> windows::core::Result<Bitmap> {
    let w = w.max(1);
    let h = h.max(1);
    // SAFETY: Cấp phát bitmap WIC CPU 32bppPBGRA.
    let bitmap: IWICBitmap = unsafe {
        wic.CreateBitmap(w, h, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)?
    };
    let props = D2D1_RENDER_TARGET_PROPERTIES {
        r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        ..Default::default()
    };
    // SAFETY: CreateWicBitmapRenderTarget vẽ thuần CPU Direct2D trên `bitmap`.
    let rt: ID2D1RenderTarget = unsafe { d2d.CreateWicBitmapRenderTarget(&bitmap, &props)? };
    // SAFETY: Bắt đầu và kết thúc phiên vẽ Direct2D với khử răng cưa chuẩn.
    unsafe {
        rt.BeginDraw();
        rt.SetTransform(&Matrix3x2::identity());
        rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        if let Some(rp) = crate::text::rendering_params() {
            rt.SetTextRenderingParams(&rp);
        }
        rt.Clear(Some(&D2D1_COLOR_F {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        }));
        draw(&rt);
        rt.EndDraw(None, None)?;
    }

    let lock_rect = WICRect {
        X: 0,
        Y: 0,
        Width: w as i32,
        Height: h as i32,
    };
    // SAFETY: Khoá đọc toàn bộ ảnh WIC; con trỏ `ptr` hợp lệ trong suốt thời gian `lock` còn sống.
    unsafe {
        let lock = bitmap.Lock(&lock_rect, WICBitmapLockRead.0 as u32)?;
        let stride = lock.GetStride()? as usize;
        let mut buf_size = 0u32;
        let mut ptr = std::ptr::null_mut();
        lock.GetDataPointer(&mut buf_size, &mut ptr)?;
        let raw = std::slice::from_raw_parts(ptr, buf_size as usize);
        let row_bytes = (w as usize) * 4;
        let px = if stride == row_bytes {
            raw[..row_bytes * h as usize].to_vec()
        } else {
            let mut out = Vec::with_capacity(row_bytes * h as usize);
            for y in 0..h as usize {
                out.extend_from_slice(&raw[y * stride..y * stride + row_bytes]);
            }
            out
        };
        Ok(Bitmap { w, h, px })
    }
}

/// WARP và Direct2D đã thả bộ nhớ nhưng SegmentHeap còn giữ. Đo được 0,1–1,2 ms, trả 1–4 MB sau khi đóng cửa sổ lớn.
fn release_heap() {
    let info = HEAP_OPTIMIZE_RESOURCES_INFORMATION { Version: HEAP_OPTIMIZE_RESOURCES_CURRENT_VERSION, Flags: 0 };
    // SAFETY: Không chỉ định heap thì áp cho mọi heap của tiến trình, cấu trúc đúng kích thước và chỉ đọc trong lời gọi.
    unsafe {
        let _ = HeapSetInformation(None, HeapOptimizeResources, Some((&raw const info).cast()), size_of_val(&info));
    }
}

/// Thiết bị D3D11 WARP + Direct2D dùng chung cho cả tiến trình, vẽ thẳng lên `CompositionDrawingSurface`.
pub struct WarpPainter {
    d3d_device: ID3D11Device,
    _d2d_device: ID2D1Device,
    graphics_device: CompositionGraphicsDevice,
}

#[cfg(any(test, feature = "sample"))]
thread_local! {
    pub(crate) static PAINTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl WarpPainter {
    pub fn new(compositor: &Compositor, d2d_factory: &ID2D1Factory1) -> windows::core::Result<Self> {
        let mut device = None;
        // SAFETY: Tạo một thiết bị D3D11 phần mềm WARP hỗ trợ BGRA cho Direct2D/Composition.
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(FEATURE_LEVELS),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )?;
        }
        let d3d_device = device.expect("D3D11CreateDevice thành công nhưng không trả thiết bị");
        let dxgi_device: IDXGIDevice = d3d_device.cast()?;
        // SAFETY: `dxgi_device` tạo với cờ BGRA_SUPPORT nên hợp lệ để tạo ID2D1Device.
        let d2d_device = unsafe { d2d_factory.CreateDevice(&dxgi_device)? };
        // Sau khi đóng bảng, WARP vẫn giữ khoảng 11 MiB nếu D2D được tự chọn
        // dung lượng đệm texture. Giới hạn đệm không đổi kích thước mặt vẽ.
        // SAFETY: Thiết bị vừa tạo trên luồng vẽ, tham số tính theo byte.
        unsafe { d2d_device.SetMaximumTextureMemory(1 << 20) };
        let interop: ICompositorInterop = compositor.cast()?;
        // SAFETY: Gắn `d2d_device` vào `Compositor` của luồng hiện tại.
        let graphics_device = unsafe { interop.CreateGraphicsDevice(&d2d_device)? };
        Ok(Self {
            d3d_device,
            _d2d_device: d2d_device,
            graphics_device,
        })
    }

    /// Bỏ những bố cục chữ không dùng tới suốt `age`. Khi vừa bỏ nhiều chữ hoặc nhiều mặt vẽ, tức là một thẻ hay bảng đã
    /// đóng, thì trả luôn bộ nhớ tạm của DXGI/WARP. Đừng gọi thêm `ID2D1Device::ClearResources`: lần vẽ sau nó tạo lại gấp ba.
    pub fn trim(&self, age: Duration) -> bool {
        let shapes = crate::text::forget_unused(age);
        if shapes < MANY_SHAPES && FREED.get() < MUCH_FREED {
            return false;
        }
        FREED.set(0);
        if let Ok(dxgi3) = self.d3d_device.cast::<IDXGIDevice3>() {
            // SAFETY: `dxgi3` lấy trực tiếp từ `self.d3d_device` đang sống.
            unsafe {
                dxgi3.Trim();
            }
        }
        release_heap();
        true
    }

    /// Tạo mặt vẽ Composition cỡ `(ceil(w*scale) + 2*pad_px, ceil(h*scale) + 2*pad_px)` rồi vẽ thẳng Direct2D.
    /// Trả về `(surface, phys_w, phys_h)`.
    pub fn paint_surface(
        &self,
        logical_w: f32,
        logical_h: f32,
        pad_px: i32,
        scale: f32,
        draw: &dyn Fn(&ID2D1RenderTarget),
    ) -> windows::core::Result<(CompositionDrawingSurface, i32, i32)> {
        let s = if scale > 0.0 && scale.is_finite() {
            scale
        } else {
            1.0
        };
        let cw = (logical_w * s).ceil().max(1.0) as i32;
        let ch = (logical_h * s).ceil().max(1.0) as i32;
        let pad = pad_px.max(0);
        let pw = cw + pad * 2;
        let ph = ch + pad * 2;
        let surface = self.graphics_device.CreateDrawingSurface(
            Size {
                Width: pw as f32,
                Height: ph as f32,
            },
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            DirectXAlphaMode::Premultiplied,
        )?;
        self.repaint_surface(&surface, pad, s, draw)?;
        Ok((surface, pw, ph))
    }

    /// Vẽ lại trên mặt vẽ đã có mà không cấp phát lại texture.
    pub fn repaint_surface(
        &self,
        surface: &CompositionDrawingSurface,
        pad_px: i32,
        scale: f32,
        draw: &dyn Fn(&ID2D1RenderTarget),
    ) -> windows::core::Result<()> {
        let s = if scale > 0.0 && scale.is_finite() {
            scale
        } else {
            1.0
        };
        #[cfg(feature = "measure")]
        let _span = crate::measure::span("paint");
        #[cfg(any(test, feature = "sample"))]
        PAINTS.set(PAINTS.get() + 1);
        let dpi = 96.0 * s;
        let interop: ICompositionDrawingSurfaceInterop = surface.cast()?;
        let mut offset = POINT::default();
        // SAFETY: BeginDraw trả ID2D1DeviceContext và điểm lệch `offset` trong texture dùng chung của Composition.
        let ctx: ID2D1DeviceContext = unsafe { interop.BeginDraw(None, &mut offset)? };
        // SAFETY: Cấu hình DPI, dịch tâm vào sau vùng đệm trong suốt `pad_px`, vẽ rồi gọi EndDraw cân đối.
        unsafe {
            ctx.SetDpi(dpi, dpi);
            ctx.SetTransform(&Matrix3x2::translation(
                (offset.x + pad_px) as f32 / s,
                (offset.y + pad_px) as f32 / s,
            ));
            ctx.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            ctx.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            if let Some(rp) = crate::text::rendering_params() {
                ctx.SetTextRenderingParams(&rp);
            }
            ctx.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));
            draw(&ctx);
            drop(ctx);
            interop.EndDraw()?;
        }
        Ok(())
    }
}
