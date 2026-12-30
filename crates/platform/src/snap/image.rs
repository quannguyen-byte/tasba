//! Bộ giải/mã WIC qua Windows.Graphics.Imaging. Tạo khung mới để không mang theo EXIF/GPS.
use pilune_core::{
    snap::{Preset, SnapEvent, Source},
    t, tf,
};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
use windows::{Graphics::Imaging::*, Storage::Streams::*, core::Result};

const MAX_BYTES: u64 = 48 * 1024 * 1024;
fn dimensions(w: u32, h: u32, limit: u32) -> Option<(u32, u32)> {
    if w == 0 || h == 0 || w.max(h) > 16384 || u64::from(w) * u64::from(h) > 24_000_000 {
        return None;
    }
    let width = w.min(limit);
    Some((width, ((h * width + w / 2) / w).max(1)))
}
fn convert(bytes: &[u8], preset: Preset) -> Result<(Vec<u8>, bool)> {
    let stream = InMemoryRandomAccessStream::new()?;
    let writer = DataWriter::new()?;
    writer.WriteBytes(bytes)?;
    stream.WriteAsync(&writer.DetachBuffer()?)?.join()?;
    stream.Seek(0)?;
    let decoder = BitmapDecoder::CreateAsync(&stream)?.join()?;
    let w = decoder.OrientedPixelWidth()?;
    let h = decoder.OrientedPixelHeight()?;
    let jpeg = match preset {
        Preset::Png => false,
        Preset::Jpeg | Preset::Send => true,
        _ => decoder.DecoderInformation()?.CodecId()? == BitmapDecoder::JpegDecoderId()?,
    };
    let limit = match preset {
        Preset::Send | Preset::Small => 1280,
        Preset::Large => 1920,
        _ => u32::MAX,
    };
    let (width, height) = dimensions(w, h, limit).ok_or_else(|| {
        windows::core::Error::from_hresult(windows::Win32::Foundation::E_INVALIDARG)
    })?;
    let transform = BitmapTransform::new()?;
    let rotated = decoder.PixelWidth()? != w;
    transform.SetScaledWidth(if rotated { height } else { width })?;
    transform.SetScaledHeight(if rotated { width } else { height })?;
    transform.SetInterpolationMode(BitmapInterpolationMode::Fant)?;
    let format = BitmapPixelFormat::Bgra8;
    let alpha = if jpeg {
        BitmapAlphaMode::Ignore
    } else {
        BitmapAlphaMode::Straight
    };
    let pixels = decoder
        .GetPixelDataTransformedAsync(
            format,
            alpha,
            &transform,
            ExifOrientationMode::RespectExifOrientation,
            ColorManagementMode::ColorManageToSRgb,
        )?
        .join()?
        .DetachPixelData()?;
    let out = InMemoryRandomAccessStream::new()?;
    let codec = if jpeg {
        BitmapEncoder::JpegEncoderId()?
    } else {
        BitmapEncoder::PngEncoderId()?
    };
    let enc = BitmapEncoder::CreateAsync(codec, &out)?.join()?;
    enc.SetPixelData(format, alpha, width, height, 96., 96., &pixels)?;
    enc.FlushAsync()?.join()?;
    let n = out.Size()? as u32;
    out.Seek(0)?;
    let reader = DataReader::FromBuffer(
        &out.ReadAsync(&Buffer::Create(n)?, n, InputStreamOptions::None)?
            .join()?,
    )?;
    let mut result = vec![0; n as usize];
    reader.ReadBytes(&mut result)?;
    Ok((result, jpeg))
}
fn write_new(dir: &Path, stem: &str, ext: &str, data: &[u8]) -> io::Result<PathBuf> {
    for i in 1..=999 {
        let path = dir.join(format!("{stem}-pilune-{i}.{ext}"));
        match fs::File::create_new(&path) {
            Ok(mut file) => {
                if let Err(e) = file.write_all(data) {
                    drop(file);
                    let _ = fs::remove_file(path);
                    return Err(e);
                }
                return Ok(path);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}
fn size(n: usize) -> String {
    if n < 1048576 {
        pilune_core::fmt::bytes(n as u64)
    } else {
        format!("{:.1} MB", n as f64 / 1048576.).replace('.', t!(",", "."))
    }
}
fn process(source: Source, preset: Preset) -> Option<SnapEvent> {
    let _com = crate::icons::ComGuard::init();
    let (dir, stem, bytes, old) = match source {
        Source::File(s) => {
            let path = Path::new(&s);
            let mut data = Vec::new();
            fs::File::open(path)
                .ok()?
                .take(MAX_BYTES + 1)
                .read_to_end(&mut data)
                .ok()?;
            if data.len() as u64 > MAX_BYTES {
                return None;
            }
            let n = data.len();
            (
                path.parent()?.to_owned(),
                path.file_stem()?.to_str()?.to_owned(),
                data,
                n,
            )
        }
        Source::Clip(p) => {
            dimensions(p.0.w, p.0.h, u32::MAX)?;
            (
                crate::downloads::downloads_folder()?,
                "Tasba".to_owned(),
                super::encode_png(&p.0).ok()?,
                p.0.px.len(),
            )
        }
    };
    let (result, jpeg) = convert(&bytes, preset).ok()?;
    if result.len() > old {
        return Some(SnapEvent::Notice(
            t!("Ảnh mới nặng hơn, đã bỏ qua", "Larger image skipped").into(),
        ));
    }
    let path = write_new(&dir, &stem, if jpeg { "jpg" } else { "png" }, &result).ok()?;
    Some(SnapEvent::Converted(
        tf!("{} còn {}", "{} to {}", size(old), size(result.len())),
        path.to_string_lossy().into_owned(),
    ))
}
pub fn run(source: Source, preset: Preset) -> SnapEvent {
    process(source, preset).unwrap_or_else(|| {
        SnapEvent::Notice(
            t!(
                "Không xử lý được ảnh. Tối đa 24 MP, 48 MB",
                "Cannot process image. Limit 24 MP, 48 MB"
            )
            .into(),
        )
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rotate_exif_without_copying_metadata() {
        let _com = crate::icons::ComGuard::init();
        let png = super::super::encode_png(&pilune_core::data::Bitmap {
            w: 120,
            h: 60,
            px: vec![255; 120 * 60 * 4],
        })
        .unwrap();
        let (mut jpg, _) = convert(&png, Preset::Jpeg).unwrap();
        // APP1 EXIF little endian, orientation 6 (90°).
        let marker = [
            0xff, 0xe1, 0, 34, 69, 120, 105, 102, 0, 0, 73, 73, 42, 0, 8, 0, 0, 0, 1, 0, 18, 1, 3,
            0, 1, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 0,
        ];
        jpg.splice(2..2, marker);
        let (rotated, _) = convert(&jpg, Preset::Png).unwrap();
        let image = super::super::decode_png(&rotated).unwrap();
        assert_eq!((image.w, image.h), (60, 120));
        let (clean, _) = convert(&jpg, Preset::Jpeg).unwrap();
        assert!(!clean.windows(marker.len()).any(|s| s == marker));
    }

    #[test]
    fn size_limits() {
        assert_eq!(dimensions(2560, 1440, 1280), Some((1280, 720)));
        assert_eq!(dimensions(48, 96, 1920), Some((48, 96)));
        assert_eq!(dimensions(8000, 8000, 1280), None);
        assert_eq!(dimensions(u32::MAX, 1, 1280), None);
    }
    #[test]
    fn synthetic_image() {
        let dir = std::env::temp_dir().join(format!("pilune-test-image-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let p = write_new(
            &dir,
            "demo",
            "png",
            &super::super::encode_png(&pilune_core::data::Bitmap {
                w: 1600,
                h: 200,
                px: vec![255; 1600 * 200 * 4],
            })
            .unwrap(),
        )
        .unwrap();
        let original = fs::read(&p).unwrap();
        let _com = crate::icons::ComGuard::init();
        let (data, jpeg) = convert(&original, Preset::Small).unwrap();
        assert!(!jpeg);
        let bmp = super::super::decode_png(&data).unwrap();
        assert_eq!((bmp.w, bmp.h), (1280, 160));
        assert!(
            convert(&original, Preset::Jpeg)
                .unwrap()
                .0
                .starts_with(&[255, 216])
        );
        let next = write_new(&dir, "demo", "png", &data).unwrap();
        assert_ne!(p, next);
        assert_eq!(fs::read(&p).unwrap(), original);
        fs::remove_dir_all(dir).unwrap();
    }
}
