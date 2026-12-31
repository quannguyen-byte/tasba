//! Chụp màn hình, nhận chữ (OCR) và lưu lịch sử 20 ảnh gần nhất.

pub mod capture;
pub mod image;
pub mod naming;
pub mod ocr;
pub mod scroll;
pub mod store;

pub use capture::{Backend, CapturedScreen, ExcludeGuard, capture_all, capture_region, capture_window_wgc, process_memory_bytes, visible_windows};
pub use ocr::{OcrError, OcrOut, available_languages, count_words, recognize};
pub use scroll::{ScrollStitch, Step};
pub(crate) use store::dib_bytes;
pub use store::{
    ClipboardImage, HISTORY_LIMIT, build_clipboard_image, copy_image_to_clipboard, decode_png, encode_png,
    list_history, load_png_file, local_stamp_now, resolve_save_dir, save_history, save_unique_png,
};
