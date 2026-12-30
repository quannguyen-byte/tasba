//! Nhận chữ trong ảnh bằng `Windows.Media.Ocr` với các ngôn ngữ đã cài sẵn trên Windows.

use pilune_core::t;
use std::cell::Cell;

use pilune_core::data::Bitmap;
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapBufferAccessMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Win32::System::WinRT::{IMemoryBufferByteAccess, RO_INIT_MULTITHREADED, RoInitialize};
use windows::core::Interface;

/// Lý do không nhận được chữ.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OcrError {
    /// Windows trên máy chưa cài bất kỳ gói ngôn ngữ OCR nào.
    NoLanguagePack,
    Failed(String),
}

impl OcrError {
    /// Câu báo ngắn gọn cho người dùng trên pill.
    pub fn user_message(&self) -> String {
        match self {
            Self::NoLanguagePack => t!("Máy chưa cài gói ngôn ngữ để lấy chữ", "Install an OCR language pack").into(),
            Self::Failed(_) => t!("Không nhận được chữ trong ảnh", "No text found in image").into(),
        }
    }
}

/// Kết quả nhận chữ.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OcrOut {
    pub prominent: Option<usize>,
    pub text: String,
    pub words: usize,
    pub language: String,
}

fn ensure_winrt() {
    thread_local! {
        static INIT: Cell<bool> = const { Cell::new(false) };
    }
    INIT.with(|done| {
        if !done.get() {
            // SAFETY: Khởi tạo WinRT một lần cho luồng hiện tại; không gọi `RoUninitialize` giữa chừng để
            // `FactoryCache` của crate `windows` luôn còn hợp lệ ở các lần gọi tiếp theo.
            let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
            done.set(true);
        }
    });
}

/// Đếm số chữ (từ phân tách bằng khoảng trắng) để báo trên pill.
pub fn count_words(text: &str) -> usize {
    text.split_whitespace().count()
}

/// Danh sách mã ngôn ngữ OCR đang có trên máy (ví dụ `en-US`, `vi`).
pub fn available_languages() -> Vec<String> {
    ensure_winrt();
    let Ok(langs) = OcrEngine::AvailableRecognizerLanguages() else {
        return Vec::new();
    };
    let n = langs.Size().unwrap_or(0);
    let mut out = Vec::with_capacity(n as usize);
    for i in 0..n {
        if let Ok(lang) = langs.GetAt(i)
            && let Ok(tag) = lang.LanguageTag()
        {
            out.push(tag.to_string_lossy());
        }
    }
    out
}

fn to_software_bitmap(bmp: &Bitmap) -> Result<SoftwareBitmap, OcrError> {
    let max_dim = OcrEngine::MaxImageDimension().unwrap_or(2600).max(256);
    let shrunk;
    let src = if bmp.w > max_dim || bmp.h > max_dim {
        shrunk = bmp.shrunk(max_dim);
        &*shrunk.0
    } else {
        bmp
    };
    let (w, h) = (src.w as usize, src.h as usize);
    if w == 0 || h == 0 || src.px.len() < w * h * 4 {
        return Err(OcrError::Failed(t!("ảnh rỗng", "Empty image").into()));
    }

    let sb = SoftwareBitmap::CreateWithAlpha(
        BitmapPixelFormat::Bgra8,
        w as i32,
        h as i32,
        BitmapAlphaMode::Premultiplied,
    )
    .map_err(|e| OcrError::Failed(e.to_string()))?;

    {
        let buf = sb
            .LockBuffer(BitmapBufferAccessMode::Write)
            .map_err(|e| OcrError::Failed(e.to_string()))?;
        let plane = buf.GetPlaneDescription(0).map_err(|e| OcrError::Failed(e.to_string()))?;
        {
            let reference = buf.CreateReference().map_err(|e| OcrError::Failed(e.to_string()))?;
            let access: IMemoryBufferByteAccess = reference.cast().map_err(|e| OcrError::Failed(e.to_string()))?;
            let mut ptr = std::ptr::null_mut();
            let mut cap = 0u32;
            // SAFETY: `reference` giữ khoá bộ đệm `SoftwareBitmap` suốt lúc chép từng hàng vào `ptr` trong giới hạn `cap`.
            unsafe {
                access.GetBuffer(&mut ptr, &mut cap).map_err(|e| OcrError::Failed(e.to_string()))?;
                let start = plane.StartIndex.max(0) as usize;
                let stride = plane.Stride.max(0) as usize;
                let row_bytes = w * 4;
                if ptr.is_null() || start + h.saturating_sub(1) * stride + row_bytes > cap as usize {
                    return Err(OcrError::Failed(t!("bộ đệm ảnh không đủ cỡ", "Image buffer too small").into()));
                }
                for y in 0..h {
                    let dst = std::slice::from_raw_parts_mut(ptr.add(start + y * stride), row_bytes);
                    let s_off = y * row_bytes;
                    dst.copy_from_slice(&src.px[s_off..s_off + row_bytes]);
                }
            }
            drop(access);
            let _ = reference.Close();
        }
        let _ = buf.Close();
    }

    Ok(sb)
}

fn run_engine(engine: &OcrEngine, sb: &SoftwareBitmap) -> Result<OcrOut, OcrError> {
    let op = engine.RecognizeAsync(sb).map_err(|e| OcrError::Failed(e.to_string()))?;
    let res = op.join().map_err(|e| OcrError::Failed(e.to_string()))?;
    let mut lines_out = Vec::new();
    let mut prominent=None;
    let mut tallest=0.0;
    if let Ok(lines) = res.Lines() {
        let n = lines.Size().unwrap_or(0);
        for i in 0..n {
            if let Ok(line) = lines.GetAt(i)
                && let Ok(t) = line.Text()
            {
                let s = t.to_string_lossy();
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    if trimmed.chars().filter(|c|c.is_alphanumeric()).count()>=3
                        && let Ok(words)=line.Words()
                        && let Ok(first)=words.GetAt(0)
                        && let Ok(rect)=first.BoundingRect()
                        && rect.Height>tallest {
                        tallest=rect.Height;
                        prominent=Some(lines_out.len());
                    }
                    lines_out.push(trimmed.to_string());
                }
            }
        }
    }
    let text = if !lines_out.is_empty() {
        lines_out.join("\r\n")
    } else {
        res.Text().map(|s| s.to_string_lossy().trim().to_string()).unwrap_or_default()
    };
    let language = engine
        .RecognizerLanguage()
        .and_then(|l| l.LanguageTag())
        .map(|s| s.to_string_lossy())
        .unwrap_or_default();
    let words = count_words(&text);
    Ok(OcrOut { text, words, language, prominent })
}

/// Nhận chữ từ ảnh BGRA bằng `Windows.Media.Ocr`.
/// Ưu tiên ngôn ngữ theo cấu hình người dùng, sau đó thử các ngôn ngữ OCR khác có trên máy nếu chưa thấy chữ.
pub fn recognize(bmp: &Bitmap) -> Result<OcrOut, OcrError> {
    ensure_winrt();
    let langs = OcrEngine::AvailableRecognizerLanguages().map_err(|e| OcrError::Failed(e.to_string()))?;
    let count = langs.Size().unwrap_or(0);
    if count == 0 {
        return Err(OcrError::NoLanguagePack);
    }

    let sb = to_software_bitmap(bmp)?;
    let result = (|| {
        let mut best: Option<OcrOut> = None;
        let mut tried_tag = String::new();

        if let Ok(engine) = OcrEngine::TryCreateFromUserProfileLanguages() {
            let out = run_engine(&engine, &sb)?;
            tried_tag.clone_from(&out.language);
            if out.words > 0 {
                return Ok(out);
            }
            best = Some(out);
        }

        for i in 0..count {
            let Ok(lang) = langs.GetAt(i) else { continue };
            let tag = lang.LanguageTag().map(|t| t.to_string_lossy()).unwrap_or_default();
            if !tried_tag.is_empty() && tag.eq_ignore_ascii_case(&tried_tag) {
                continue;
            }
            let Ok(engine) = OcrEngine::TryCreateFromLanguage(&lang) else { continue };
            if let Ok(out) = run_engine(&engine, &sb) {
                if out.words > 0 {
                    return Ok(out);
                }
                if best.is_none() {
                    best = Some(out);
                }
            }
        }

        best.ok_or(OcrError::NoLanguagePack)
    })();

    let _ = sb.Close();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::size_of;
    use windows::Win32::Foundation::{COLORREF, RECT};
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, CreateFontW,
        CreateSolidBrush, DIB_RGB_COLORS, DT_CENTER, DT_SINGLELINE, DT_VCENTER, DeleteDC, DeleteObject,
        DrawTextW, FONT_CHARSET, FONT_CLIP_PRECISION, FONT_OUTPUT_PRECISION, FONT_QUALITY, FW_BOLD,
        FillRect, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
    };
    use windows::core::w;

    /// Dựng ảnh nền trắng chữ đen hoàn toàn trong bộ nhớ (không chạm màn hình thật) để thử `Windows.Media.Ocr`.
    fn synthetic_text_bitmap(label: &str, w: i32, h: i32) -> Bitmap {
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
        let mut bits = std::ptr::null_mut();
        let mut wide: Vec<u16> = label.encode_utf16().collect();
        // SAFETY: Vẽ chữ vào DIB nội bộ do chính test cấp phát, sau đó giải phóng hết handle GDI.
        unsafe {
            let dc = CreateCompatibleDC(None);
            let bmp = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
            let old_bmp = SelectObject(dc, bmp.into());
            let white = CreateSolidBrush(COLORREF(0x00FF_FFFF));
            let mut rect = RECT { left: 0, top: 0, right: w, bottom: h };
            let _ = FillRect(dc, &rect, white);
            let _ = DeleteObject(white.into());
            let font = CreateFontW(
                64,
                0,
                0,
                0,
                FW_BOLD.0 as i32,
                0,
                0,
                0,
                FONT_CHARSET(0),
                FONT_OUTPUT_PRECISION(0),
                FONT_CLIP_PRECISION(0),
                FONT_QUALITY(4),
                0,
                w!("Segoe UI"),
            );
            let old_font = SelectObject(dc, font.into());
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, COLORREF(0x0000_0000));
            let _ = DrawTextW(dc, &mut wide, &mut rect, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            let len = (w as usize) * (h as usize) * 4;
            let mut px = std::slice::from_raw_parts(bits.cast::<u8>(), len).to_vec();
            for p in px.as_chunks_mut::<4>().0 {
                p[3] = 255;
            }
            SelectObject(dc, old_font);
            let _ = DeleteObject(font.into());
            SelectObject(dc, old_bmp);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(dc);
            Bitmap { w: w as u32, h: h as u32, px }
        }
    }

    #[test]
    fn counts_words_and_formats_missing_pack_message() {
        assert_eq!(count_words(""), 0);
        assert_eq!(count_words("   \n\t "), 0);
        assert_eq!(count_words("Xin chào thế giới 2026"), 5);
        assert!(OcrError::NoLanguagePack.user_message().contains("gói ngôn ngữ"));
    }

    #[test]
    fn recognizes_synthetic_text_bitmap_or_reports_missing_language_pack() {
        let bmp = synthetic_text_bitmap("HELLO 2026", 520, 160);
        let langs = available_languages();
        match recognize(&bmp) {
            Ok(out) => {
                assert!(!langs.is_empty());
                let upper = out.text.to_uppercase();
                assert!(
                    upper.contains("HELLO") || upper.contains("2026"),
                    "OCR phải đọc được chữ trên hình giả, nhận được: {:?}",
                    out.text
                );
                assert!(out.words >= 1);
            }
            Err(OcrError::NoLanguagePack) => {
                assert!(langs.is_empty(), "chỉ được báo thiếu gói khi máy thật sự không có ngôn ngữ OCR nào");
            }
            Err(e) => panic!("lỗi OCR không mong đợi: {e:?}"),
        }
    }
}
