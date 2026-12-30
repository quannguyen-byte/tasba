//! Ảnh trực tiếp của cửa sổ khác. Windows vẽ ảnh đè lên mọi thứ trong cửa sổ chứa nó và không bo góc được,
//! nên bốn góc của mỗi ảnh được che bằng một cửa sổ phụ nằm ngay trên, vẽ đúng màu nền ở đó.

use std::collections::HashMap;
use std::ffi::c_void;

use pilune_core::color::{BLACK, Color};
use pilune_core::data::WindowId;
use windows::Win32::Foundation::{HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Dwm::{
    DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION, DWM_TNP_RECTSOURCE, DWM_TNP_VISIBLE,
    DwmQueryThumbnailSourceSize, DwmRegisterThumbnail, DwmUnregisterThumbnail, DwmUpdateThumbnailProperties,
};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC,
    CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, HGDIOBJ, SelectObject,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, SW_SHOWNOACTIVATE, ShowWindow, ULW_ALPHA, UpdateLayeredWindow, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::w;

use crate::hit::rect_intersect;
use crate::layout::{Laid, RectF};
use crate::node::{Fill, Key, Kind, Node};

/// Độ mờ đổi trong 180 ms.
pub(crate) const FADE_STEPS: u8 = 6;
pub(crate) const FADE_STEP_MS: u32 = 30;

/// Chỗ đặt một ảnh, theo pixel logic của khung.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Slot {
    pub window: WindowId,
    pub rect: RectF,
    /// Phần còn thấy sau khi cuộn.
    pub clip: RectF,
    pub opacity: f32,
    pub radius: f32,
    /// Màu nền quanh bốn góc: trên trái, trên phải, dưới phải, dưới trái.
    pub corners: [Color; 4],
}

/// Mọi [`Kind::Window`] trong cây, kèm phần còn thấy. `fill` là nền của khung, `offset` là góc của khung.
pub(crate) fn slots<A>(
    node: &Node<A>,
    laid: &Laid,
    offset: (f32, f32),
    scrolls: &HashMap<Key, f32>,
    fill: &Fill,
) -> Vec<Slot> {
    let r = laid.rect;
    let clip = RectF { x: r.x + offset.0, y: r.y + offset.1, w: r.w, h: r.h };
    let mut out = Vec::new();
    collect(node, laid, offset, clip, 1.0, scrolls, &mut out);
    for s in &mut out {
        let at = |y: f32| color_at(fill, y - offset.1, r.h);
        let (top, bottom) = (at(s.rect.y + s.radius * 0.3), at(s.rect.y + s.rect.h - s.radius * 0.3));
        s.corners = [top, top, bottom, bottom];
    }
    out
}

fn collect<A>(
    n: &Node<A>,
    l: &Laid,
    offset: (f32, f32),
    clip: RectF,
    opacity: f32,
    scrolls: &HashMap<Key, f32>,
    out: &mut Vec<Slot>,
) {
    let rect = RectF { x: l.rect.x + offset.0, y: l.rect.y + offset.1, w: l.rect.w, h: l.rect.h };
    let opacity = opacity * n.opacity;
    match &n.kind {
        Kind::Window(window) => {
            if let Some(clip) = rect_intersect(rect, clip) {
                out.push(Slot { window: *window, rect, clip, opacity, radius: n.radius, corners: [BLACK; 4] });
            }
        }
        Kind::Row(kids) | Kind::Col(kids) | Kind::Stack(kids) => {
            let (mut offset, mut clip) = (offset, clip);
            if n.scroll {
                offset.1 -= n.key.and_then(|k| scrolls.get(&k).copied()).unwrap_or(0.0);
                let Some(c) = rect_intersect(rect, clip) else { return };
                clip = c;
            }
            for (n, l) in kids.iter().zip(&l.kids) {
                collect(n, l, offset, clip, opacity, scrolls, out);
            }
        }
        _ => {}
    }
}

/// Màu của nền khung ở độ cao `y`.
fn color_at(fill: &Fill, y: f32, h: f32) -> Color {
    let (stops, at) = match fill {
        Fill::Color(c) => return *c,
        Fill::Down(stops) => (stops, y),
        Fill::Fade(stops) => (stops, y / h.max(1.0)),
        Fill::Pic(_) => return BLACK,
        Fill::Glass(inner) => return color_at(inner, y, h),
    };
    let Some(next) = stops.iter().position(|s| s.0 >= at) else {
        return stops.last().map_or(BLACK, |s| s.1);
    };
    if next == 0 {
        return stops[0].1;
    }
    let ((y0, a), (y1, b)) = (stops[next - 1], stops[next]);
    let t = (at - y0) / (y1 - y0).max(1e-3);
    let mix = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * t).round() as u8;
    Color { r: mix(a.r, b.r), g: mix(a.g, b.g), b: mix(a.b, b.b), a: 1.0 }
}

/// Vùng hiện trên cửa sổ chứa và vùng tương ứng của cửa sổ nguồn: phủ kín `slot`, thừa thì cắt đều hai bên,
/// rồi chỉ giữ phần nằm trong `clip`.
fn cover(src: SIZE, slot: RECT, clip: RECT) -> Option<(RECT, RECT)> {
    let (w, h) = ((slot.right - slot.left) as f64, (slot.bottom - slot.top) as f64);
    let (sw, sh) = (f64::from(src.cx), f64::from(src.cy));
    if w < 1.0 || h < 1.0 || sw < 1.0 || sh < 1.0 {
        return None;
    }
    let dest = RECT {
        left: slot.left.max(clip.left),
        top: slot.top.max(clip.top),
        right: slot.right.min(clip.right),
        bottom: slot.bottom.min(clip.bottom),
    };
    if dest.left >= dest.right || dest.top >= dest.bottom {
        return None;
    }
    let scale = (w / sw).max(h / sh);
    let (x0, y0) = ((sw - w / scale) / 2.0, (sh - h / scale) / 2.0);
    let x = |v: i32| (x0 + f64::from(v - slot.left) / scale).round() as i32;
    let y = |v: i32| (y0 + f64::from(v - slot.top) / scale).round() as i32;
    Some((dest, RECT { left: x(dest.left), top: y(dest.top), right: x(dest.right), bottom: y(dest.bottom) }))
}

struct Thumb {
    window: WindowId,
    id: isize,
    /// Độ mờ đang hiện, độ mờ muốn tới, và số nấc còn lại.
    opacity: (u8, u8, u8),
    placed: Option<(RECT, RECT, u8)>,
    area: Option<(RECT, RECT)>,
}

impl Thumb {
    fn new(host: HWND, window: WindowId) -> Option<Self> {
        // SAFETY: `host` là cửa sổ cấp cao của luồng này, DWM tự kiểm tra cửa sổ nguồn.
        let id = unsafe { DwmRegisterThumbnail(host, HWND(window as *mut c_void)) }.ok()?;
        Some(Self { window, id, opacity: (0, 0, 0), placed: None, area: None })
    }

    fn apply(&mut self) {
        let next = self.area.map(|(dest, src)| (dest, src, self.opacity.0));
        if next == self.placed {
            return;
        }
        let (dest, src, opacity) = next.unwrap_or_default();
        let props = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_RECTSOURCE | DWM_TNP_VISIBLE | DWM_TNP_OPACITY,
            rcDestination: dest,
            rcSource: src,
            opacity,
            fVisible: next.is_some().into(),
            ..Default::default()
        };
        // SAFETY: `id` còn đăng ký tới khi `Drop`, `props` sống hết lời gọi.
        if unsafe { DwmUpdateThumbnailProperties(self.id, &props) }.is_ok() {
            self.placed = next;
        }
    }
}

impl Drop for Thumb {
    fn drop(&mut self) {
        // SAFETY: `id` do `DwmRegisterThumbnail` trả về và chỉ huỷ ở đây.
        _ = unsafe { DwmUnregisterThumbnail(self.id) };
    }
}

#[derive(Default)]
pub(crate) struct Thumbs {
    list: Vec<Thumb>,
    corners: Option<Corners>,
    /// Ảnh mới thì hiện dần thay vì hiện ngay.
    pub soft: bool,
}

impl Thumbs {
    /// Ảnh của cửa sổ này có đang hiện không.
    pub fn shows(&self, window: WindowId) -> bool {
        self.list.iter().any(|t| t.window == window && t.placed.is_some())
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// Đặt ảnh vào đúng chỗ. `origin` là gốc toạ độ của khung tính trên màn hình, `client` là góc vùng vẽ của `host`.
    /// Trả `true` khi độ mờ còn phải đổi dần. `still` là Windows đang tắt hiệu ứng động.
    pub fn sync(
        &mut self,
        host: HWND,
        slots: &[Slot],
        origin: (i32, i32),
        client: (i32, i32),
        scale: f32,
        still: bool,
    ) -> bool {
        self.list.retain(|t| slots.iter().any(|s| s.window == t.window));
        let mut patches = Vec::new();
        for s in slots {
            let at = match self.list.iter().position(|t| t.window == s.window) {
                Some(i) => i,
                // Cửa sổ vừa đóng, hoặc Windows không cho lấy ảnh.
                None => match Thumb::new(host, s.window) {
                    Some(t) => {
                        self.list.push(t);
                        self.list.len() - 1
                    }
                    None => continue,
                },
            };
            let t = &mut self.list[at];
            let to = |r: RectF, o: (i32, i32)| RECT {
                left: (r.x * scale).round() as i32 + o.0,
                top: (r.y * scale).round() as i32 + o.1,
                right: ((r.x + r.w) * scale).round() as i32 + o.0,
                bottom: ((r.y + r.h) * scale).round() as i32 + o.1,
            };
            let local = (origin.0 - client.0, origin.1 - client.1);
            // SAFETY: `t.id` còn đăng ký.
            let size = unsafe { DwmQueryThumbnailSourceSize(t.id) }.unwrap_or_default();
            t.area = cover(size, to(s.rect, local), to(s.clip, local));
            let want = (s.opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
            if t.placed.is_none() && self.soft && !still {
                t.opacity = (0, want, FADE_STEPS);
            } else if t.placed.is_none() || still {
                t.opacity = (want, want, 0);
            } else if t.opacity.1 != want {
                t.opacity = (t.opacity.0, want, FADE_STEPS);
            }
            t.apply();
            if t.placed.is_some() {
                patches.push(Patch {
                    rect: to(s.rect, origin),
                    clip: to(s.clip, origin),
                    radius: s.radius * scale,
                    colors: s.corners,
                });
            }
        }
        if patches.is_empty() {
            self.corners = None;
        } else if self.corners.as_ref().is_none_or(|c| c.patches != patches) {
            // Đổi kích thước cửa sổ phụ thì chỉ cần vẽ lại, không phải tạo lại.
            let corners = self.corners.take().or_else(|| Corners::new(host));
            self.corners = corners.map(|mut c| {
                c.draw(patches);
                c
            });
        }
        self.fading()
    }

    /// Một nấc đổi độ mờ. Trả `true` khi còn nấc nữa.
    pub fn step(&mut self) -> bool {
        for t in &mut self.list {
            let (now, to, left) = t.opacity;
            if left > 0 {
                let next = i32::from(now) + (i32::from(to) - i32::from(now)) / i32::from(left);
                t.opacity = (next as u8, to, left - 1);
                t.apply();
            }
        }
        self.fading()
    }

    fn fading(&self) -> bool {
        self.list.iter().any(|t| t.opacity.2 > 0)
    }

    #[cfg(test)]
    pub fn ids(&self) -> Vec<isize> {
        self.list.iter().map(|t| t.id).collect()
    }

    #[cfg(test)]
    pub fn opacity(&self) -> Option<u8> {
        self.list.first().map(|t| t.opacity.0)
    }

    pub fn clear(&mut self) {
        self.list.clear();
        self.corners = None;
    }
}

/// Bốn góc của một ảnh, theo toạ độ màn hình.
#[derive(Clone, Debug, PartialEq)]
struct Patch {
    rect: RECT,
    clip: RECT,
    radius: f32,
    colors: [Color; 4],
}

/// Cửa sổ trong suốt chỉ có các miếng góc, luôn nằm trên cửa sổ chứa ảnh vì được nó sở hữu.
struct Corners {
    hwnd: HWND,
    patches: Vec<Patch>,
}

impl Corners {
    fn new(host: HWND) -> Option<Self> {
        let style = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST;
        // SAFETY: Lớp STATIC có sẵn của Windows, `host` thuộc luồng này.
        let hwnd =
            unsafe { CreateWindowExW(style, w!("STATIC"), w!(""), WS_POPUP, 0, 0, 1, 1, Some(host), None, None, None) };
        Some(Self { hwnd: hwnd.ok()?, patches: vec![] })
    }

    fn draw(&mut self, patches: Vec<Patch>) {
        let fold = |f: fn(&RECT) -> i32, pick: fn(i32, i32) -> i32| patches.iter().map(|p| f(&p.clip)).reduce(pick);
        let (Some(left), Some(top), Some(right), Some(bottom)) = (
            fold(|r| r.left, i32::min),
            fold(|r| r.top, i32::min),
            fold(|r| r.right, i32::max),
            fold(|r| r.bottom, i32::max),
        ) else {
            return;
        };
        let (w, h) = ((right - left).max(1), (bottom - top).max(1));
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut::<c_void>();
        // SAFETY: `bits` nhận vùng nhớ w×h pixel 32 bit, sống tới `DeleteObject`. Mọi đối tượng GDI được trả lại.
        unsafe {
            let dc = CreateCompatibleDC(None);
            if let Ok(bitmap) = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                let px = std::slice::from_raw_parts_mut(bits.cast::<[u8; 4]>(), (w * h) as usize);
                px.fill([0; 4]);
                for p in &patches {
                    paint_patch(px, (left, top, w), p);
                }
                let old = SelectObject(dc, HGDIOBJ(bitmap.0));
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                    ..Default::default()
                };
                _ = UpdateLayeredWindow(
                    self.hwnd,
                    None,
                    Some(&POINT { x: left, y: top }),
                    Some(&SIZE { cx: w, cy: h }),
                    Some(dc),
                    Some(&POINT::default()),
                    Default::default(),
                    Some(&blend),
                    ULW_ALPHA,
                );
                SelectObject(dc, old);
                _ = DeleteObject(HGDIOBJ(bitmap.0));
            }
            _ = DeleteDC(dc);
            _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
        }
        self.patches = patches;
    }
}

impl Drop for Corners {
    fn drop(&mut self) {
        // SAFETY: Cửa sổ do chính luồng này tạo. Nếu cửa sổ chứa đã bị huỷ thì Windows đã huỷ theo, gọi lại vô hại.
        _ = unsafe { DestroyWindow(self.hwnd) };
    }
}

/// Tô phần nằm ngoài cung tròn ở bốn góc, mép mượt theo độ phủ của từng pixel.
fn paint_patch(px: &mut [[u8; 4]], (left, top, w): (i32, i32, i32), p: &Patch) {
    let n = p.radius.ceil() as i32;
    let centers = [
        (p.rect.left, p.rect.top, p.rect.left as f32 + p.radius, p.rect.top as f32 + p.radius),
        (p.rect.right - n, p.rect.top, p.rect.right as f32 - p.radius, p.rect.top as f32 + p.radius),
        (p.rect.right - n, p.rect.bottom - n, p.rect.right as f32 - p.radius, p.rect.bottom as f32 - p.radius),
        (p.rect.left, p.rect.bottom - n, p.rect.left as f32 + p.radius, p.rect.bottom as f32 - p.radius),
    ];
    for ((x0, y0, cx, cy), color) in centers.into_iter().zip(p.colors) {
        for (x, y) in (y0..y0 + n).flat_map(|y| (x0..x0 + n).map(move |x| (x, y))) {
            if x < p.clip.left || x >= p.clip.right || y < p.clip.top || y >= p.clip.bottom {
                continue;
            }
            let far = (x as f32 + 0.5 - cx).hypot(y as f32 + 0.5 - cy);
            let a = (far - p.radius + 0.5).clamp(0.0, 1.0);
            let c = |v: u8| (f32::from(v) * a).round() as u8;
            if let Some(out) = px.get_mut(((y - top) * w + x - left) as usize) {
                *out = [c(color.b), c(color.g), c(color.r), (a * 255.0).round() as u8];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Ink;
    use crate::layout::layout;
    use crate::node::{col, row};

    fn rect(left: i32, top: i32, w: i32, h: i32) -> RECT {
        RECT { left, top, right: left + w, bottom: top + h }
    }

    #[test]
    fn cover_crop_keeps_the_middle() {
        let slot = rect(10, 20, 246, 150);
        // Nguồn rộng hơn: cắt đều hai bên. Nguồn cao hơn: cắt đều trên dưới.
        let (dest, src) = cover(SIZE { cx: 1600, cy: 900 }, slot, slot).unwrap();
        assert_eq!((dest, src), (slot, rect(62, 0, 1476, 900)));
        let (_, src) = cover(SIZE { cx: 900, cy: 1600 }, slot, slot).unwrap();
        assert_eq!(src, rect(0, 526, 900, 548));
        // Cuộn khuất nửa trên thì nguồn cũng mất nửa trên.
        let (dest, src) = cover(SIZE { cx: 1640, cy: 1000 }, slot, rect(0, 95, 900, 900)).unwrap();
        assert_eq!((dest, src), (rect(10, 95, 246, 75), rect(0, 500, 1640, 500)));
        assert!(cover(SIZE { cx: 1640, cy: 1000 }, slot, rect(0, 400, 900, 900)).is_none());
        assert!(cover(SIZE::default(), slot, slot).is_none());
    }

    #[test]
    fn slots_follow_scroll_opacity_and_background() {
        let ink = Ink::new().unwrap();
        let shot = |id| Node::<()>::new(Kind::Window(id)).size(100.0, 80.0).radius(12.0);
        let list = col([shot(1), shot(2).opacity(0.5), shot(3)]).size(100.0, 120.0).key(Key::of("list"), Default::default());
        let node = row([list.scroll()]).pad(10.0, 10.0, 10.0, 10.0);
        let laid = layout(&ink, &node, 400.0, 400.0);
        let fill = Fill::Down(vec![(0.0, Color::rgb(0x640000)), (100.0, BLACK)]);
        let got = slots(&node, &laid, (5.0, 7.0), &HashMap::from([(Key::of("list"), 60.0)]), &fill);
        let seen: Vec<_> = got.iter().map(|s| (s.window, s.rect.y, s.clip.y, s.clip.h, s.opacity)).collect();
        assert_eq!(seen, [(1, -43.0, 17.0, 20.0, 1.0), (2, 37.0, 37.0, 80.0, 0.5), (3, 117.0, 117.0, 20.0, 1.0)]);
        // Góc trên của ảnh thứ hai ở độ cao 30 + 3,6 trong khung.
        assert_eq!(got[1].corners[0].r, 66);
        assert_eq!(got[2].corners[2], BLACK);
    }

    #[test]
    fn corner_pixels_are_covered_and_the_middle_is_clear() {
        let area = rect(100, 50, 40, 30);
        let p = Patch { rect: area, clip: area, radius: 12.0, colors: [Color::rgb(0xff0000); 4] };
        let mut px = vec![[0u8; 4]; 40 * 30];
        paint_patch(&mut px, (100, 50, 40), &p);
        for (x, y) in [(0, 0), (39, 0), (39, 29), (0, 29)] {
            assert_eq!(px[y * 40 + x], [0, 0, 255, 255], "{x},{y}");
        }
        assert_eq!(px[15 * 40 + 20], [0; 4]);
        assert_eq!(px[20], [0; 4]);
        // Mép cung có pixel phủ một phần.
        assert!(px.iter().any(|p| p[3] > 0 && p[3] < 255));
    }
}
