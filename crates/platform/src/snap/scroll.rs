//! Ghép các khung chụp liên tiếp trong lúc người dùng cuộn thành một ảnh dài.
//! Thuật toán ghép là crate `snow-stitch-images` của dự án Snow Shot (GPL-3.0).

use pilune_core::data::Bitmap;
use snow_stitch_images::{Frame, MotionOutcome, PixelFormat, StitchBranch, StitchError, StitchOptions, Stitcher};

/// Giới hạn ảnh ghép (~240 MB pixel), để cuộn mãi không làm đầy bộ nhớ.
const MAX_PIXELS: u64 = 60_000_000;

/// Khung vừa đưa vào đã làm gì với ảnh ghép.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Ảnh dài thêm.
    Grew,
    /// Không có phần mới.
    Still,
    /// Không tìm được chỗ nối: cuộn quá nhanh hoặc nội dung đổi hẳn.
    Lost,
    /// Đã chạm giới hạn, không nhận thêm.
    Full,
}

pub struct ScrollStitch {
    inner: Stitcher,
}

impl ScrollStitch {
    pub fn new() -> Option<Self> {
        Self::with_limit(MAX_PIXELS)
    }

    fn with_limit(pixels: u64) -> Option<Self> {
        Stitcher::new_with_pixel_limit(StitchOptions::default(), pixels).ok().map(|inner| Self { inner })
    }

    /// Kênh màu giữ nguyên thứ tự BGRA: thuật toán chỉ so khớp nên không cần đổi sang RGBA.
    pub fn push(&mut self, shot: Bitmap) -> Step {
        let Ok(frame) = Frame::new(shot.w, shot.h, PixelFormat::Rgba8, shot.px) else { return Step::Lost };
        match self.inner.push(frame) {
            Ok(None) => Step::Grew,
            Ok(Some(d)) if d.growth > 0 => Step::Grew,
            Ok(Some(d)) if d.exact_duplicate => Step::Still,
            Ok(Some(d)) if d.branch == StitchBranch::Skip || d.motion == Some(MotionOutcome::Indeterminate) => Step::Lost,
            Ok(Some(_)) => Step::Still,
            Err(StitchError::OutputTooLarge { .. }) => Step::Full,
            Err(_) => Step::Lost,
        }
    }

    /// Cỡ ảnh ghép hiện tại.
    pub fn size(&self) -> (u32, u32) {
        self.inner.image_dimensions().unwrap_or((0, 0))
    }

    /// Phần cuối của ảnh ghép, thu nhỏ vừa trong `w × h`.
    pub fn tail(&self, w: u32, h: u32) -> Option<Bitmap> {
        let (iw, ih) = self.size();
        if iw == 0 || ih == 0 || w == 0 || h == 0 {
            return None;
        }
        let span = ((u64::from(iw) * u64::from(h)).div_ceil(u64::from(w)) as u32).clamp(1, ih);
        let out_h = ((u64::from(span) * u64::from(w) / u64::from(iw)) as u32).clamp(1, h);
        let frame = self.inner.render_scaled_axis(ih - span, span, w, out_h).ok()?;
        Some(bitmap(frame, w, out_h))
    }

    pub fn finish(self) -> Option<Bitmap> {
        let (w, h) = self.size();
        self.inner.finish().ok().map(|frame| bitmap(frame, w, h))
    }
}

fn bitmap(frame: Frame, w: u32, h: u32) -> Bitmap {
    Bitmap { w, h, px: frame.pixels().to_vec() }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Trang giả có "chữ" khác nhau ở mỗi dòng, nền trắng.
    fn page(w: u32, h: u32) -> Bitmap {
        let mut px = vec![255u8; (w * h * 4) as usize];
        let mut seed = 0x1234_5678u32;
        for line in 0..h / 20 {
            let mut x = 12;
            while x + 14 < w {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                let (gw, gh) = (3 + seed % 8, 5 + (seed >> 8) % 9);
                for y in 0..gh {
                    for dx in 0..gw {
                        let i = (((line * 20 + 3 + y) * w + x + dx) * 4) as usize;
                        px[i..i + 4].copy_from_slice(&[(seed >> 16) as u8 / 2, 40, (seed >> 24) as u8 / 2, 255]);
                    }
                }
                x += gw + 3 + (seed >> 12) % 6;
            }
        }
        Bitmap { w, h, px }
    }

    fn view(page: &Bitmap, top: u32, h: u32) -> Bitmap {
        let row = (page.w * 4) as usize;
        Bitmap { w: page.w, h, px: page.px[top as usize * row..(top + h) as usize * row].to_vec() }
    }

    #[test]
    fn scrolling_down_and_back_rebuilds_the_page_exactly() {
        let page = page(520, 2400);
        let mut s = ScrollStitch::new().unwrap();
        for top in [0, 0, 90, 210, 330, 250, 130, 330, 480, 640, 800, 960, 1120, 1280, 1440, 1600, 1760, 1900, 1900] {
            assert_ne!(s.push(view(&page, top, 500)), Step::Lost, "mất dấu ở {top}");
        }
        assert_eq!(s.size(), (520, 2400));
        let tail = s.tail(260, 150).unwrap();
        assert_eq!((tail.w, tail.h), (260, 150));
        let out = s.finish().unwrap();
        assert_eq!((out.w, out.h), (520, 2400));
        assert!(out.px == page.px, "ảnh ghép phải giống hệt trang gốc");
    }

    #[test]
    fn a_jump_without_overlap_is_reported_and_adds_nothing() {
        let page = page(520, 3000);
        let mut s = ScrollStitch::new().unwrap();
        s.push(view(&page, 0, 400));
        assert_eq!(s.push(view(&page, 2000, 400)), Step::Lost);
        assert_eq!(s.size(), (520, 400));
        assert_eq!(s.push(view(&page, 120, 400)), Step::Grew);
        assert_eq!(s.size(), (520, 520));
    }

    #[test]
    fn stops_at_the_size_limit_and_keeps_what_it_has() {
        let page = page(520, 1200);
        let mut s = ScrollStitch::with_limit(520 * 600).unwrap();
        s.push(view(&page, 0, 400));
        assert_eq!(s.push(view(&page, 150, 400)), Step::Grew);
        assert_eq!(s.push(view(&page, 300, 400)), Step::Full);
        assert_eq!(s.size(), (520, 550));
        assert_eq!(s.finish().unwrap().h, 550);
    }
}
