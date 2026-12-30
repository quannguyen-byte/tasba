//! Hình nền từng màn hình (`IDesktopWallpaper`) và tính bộ màu (`Theme`).
//!
//! Dùng chung cửa sổ ẩn trên luồng giao diện với `status.rs` để nhận `WM_SETTINGCHANGE`,
//! gộp các tin đổi hình nền liên tiếp trong 300 ms, và chỉ giữ dấu đường dẫn + giờ sửa chứ không giữ ảnh gốc trong RAM.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use pilune_core::color::{self, Theme};
use pilune_core::data::{Bitmap, MonitorId, Pic, Rect};
use pilune_core::msg::{Emit, Event};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree};
use windows::Win32::UI::Shell::{DesktopWallpaper, IDesktopWallpaper};
use windows::core::{PCWSTR, PWSTR};

use crate::screens::{Screen, ensure_dpi_aware};
use crate::status::{ComGuard, WallpaperHook, register_wallpaper_hook};
use crate::wallpaper_engine::Engine;
use crate::worker::Worker;

/// Cỡ giải mã nhỏ nhất đủ cho `color::theme` (lưới 32×18) và `blur` (nền mờ tối đa 128×256).
const DECODE_MAX: (u32, u32) = (256, 256);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum WallpaperSource {
    Solid,
    File(PathBuf, Option<SystemTime>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SlotStamp {
    device: String,
    source: WallpaperSource,
}

#[derive(Default)]
pub(crate) struct WallpaperTracker {
    stamps: Vec<Option<SlotStamp>>,
}

impl WallpaperTracker {
    pub(crate) fn set_screens(&mut self, screens: &[Screen]) {
        self.stamps.truncate(screens.len());
        while self.stamps.len() < screens.len() {
            self.stamps.push(None);
        }
        for (slot, screen) in self.stamps.iter_mut().zip(screens) {
            if slot.as_ref().is_some_and(|st| st.device != screen.device) {
                *slot = None;
            }
        }
    }

    /// Tìm các màn hình cần tính lại `Theme` mà chưa giữ khoá khi giải mã ảnh.
    fn changed_slots(
        &mut self,
        screens: &[Screen],
        sources: &[WallpaperSource],
    ) -> Vec<(MonitorId, SlotStamp)> {
        self.set_screens(screens);
        let mut needed = Vec::new();
        for (mon, (screen, source)) in screens.iter().zip(sources).enumerate() {
            let stamp = SlotStamp { device: screen.device.clone(), source: source.clone() };
            if self.stamps[mon].as_ref() != Some(&stamp) {
                needed.push((mon, stamp));
            }
        }
        needed
    }

    fn commit(&mut self, committed: &[(MonitorId, SlotStamp)]) {
        for (mon, stamp) in committed {
            if let Some(slot) = self.stamps.get_mut(*mon) {
                *slot = Some(stamp.clone());
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn update(
        &mut self,
        screens: &[Screen],
        sources: &[WallpaperSource],
        decode: fn(&Path, (u32, u32)) -> Option<Pic>,
        blur: fn(&Pic) -> Pic,
    ) -> Vec<(MonitorId, Theme)> {
        let needed = self.changed_slots(screens, sources);
        let themes = compute_needed(&needed, decode, blur);
        self.commit(&needed);
        themes
    }
}

fn compute_needed(
    needed: &[(MonitorId, SlotStamp)],
    decode: fn(&Path, (u32, u32)) -> Option<Pic>,
    blur: fn(&Pic) -> Pic,
) -> Vec<(MonitorId, Theme)> {
    // Nếu nhiều màn dùng chung một hình nền trong cùng lượt quét, chỉ giải mã và làm mờ một lần.
    let mut computed: HashMap<WallpaperSource, Theme> = HashMap::new();
    needed
        .iter()
        .map(|(mon, stamp)| {
            let theme = computed
                .entry(stamp.source.clone())
                .or_insert_with(|| compute_theme(&stamp.source, decode, blur))
                .clone();
            (*mon, theme)
        })
        .collect()
}

/// Đủ nét cho cụm ở góc trái và ô xem trước trong Cài đặt.
const THUMB: u32 = 320;

fn default_theme() -> Theme {
    // Nền một màu cũng phải có cụm ở góc trái, để mở được thẻ hình nền.
    let plain = Pic(Arc::new(Bitmap { w: 1, h: 1, px: vec![0x20, 0x20, 0x20, 255] }));
    Theme { thumb: Some(plain), ..color::theme(&Bitmap { w: 0, h: 0, px: Vec::new() }, None) }
}

fn compute_theme(
    source: &WallpaperSource,
    decode: fn(&Path, (u32, u32)) -> Option<Pic>,
    blur: fn(&Pic) -> Pic,
) -> Theme {
    match source {
        WallpaperSource::Solid => default_theme(),
        WallpaperSource::File(path, _) => {
            let Some(small) = decode(path, DECODE_MAX) else {
                return default_theme();
            };
            let backdrop = blur(&small);
            // `small` rơi khỏi phạm vi ngay sau dòng này, chỉ giữ ảnh mờ nhỏ trong `Theme`.
            let (thumb, strip) = (Some(small.0.shrunk(THUMB)), color::strip(&small.0));
            Theme { thumb, strip, ..color::theme(&small.0, Some(backdrop)) }
        }
    }
}

pub(crate) fn match_monitor_wallpapers(
    screens: &[Screen],
    entries: &[(Rect, PathBuf)],
    fallback: Option<&Path>,
) -> Vec<Option<PathBuf>> {
    let fallback_path = fallback.filter(|p| !p.as_os_str().is_empty());
    screens
        .iter()
        .map(|s| {
            if let Some((_, p)) = entries.iter().find(|(r, _)| *r == s.info.rect) {
                (!p.as_os_str().is_empty()).then(|| p.clone())
            } else {
                fallback_path.map(Path::to_path_buf)
            }
        })
        .collect()
}

struct Shared {
    worker: Worker,
    decode: fn(&Path, (u32, u32)) -> Option<Pic>,
    blur: fn(&Pic) -> Pic,
    emit: Emit,
    dead: AtomicBool,
    pending: AtomicBool,
    state: Mutex<InnerState>,
}

struct InnerState {
    screens: Vec<Screen>,
    tracker: WallpaperTracker,
}

impl Shared {
    fn schedule(self: &Arc<Self>) {
        if self.dead.load(Ordering::Acquire) {
            return;
        }
        if self.pending.swap(true, Ordering::AcqRel) {
            return;
        }
        let s = self.clone();
        self.worker.run(move || {
            s.pending.store(false, Ordering::Release);
            if s.dead.load(Ordering::Acquire) {
                return;
            }
            let screens = s.state.lock().unwrap().screens.clone();
            if screens.is_empty() {
                return;
            }
            let sources = query_wallpaper_sources(&screens);
            let needed = {
                let mut st = s.state.lock().unwrap();
                // Nếu danh sách màn hình vừa thay đổi trong lúc đang đọc COM thì bỏ lượt cũ.
                if st.screens != screens {
                    return;
                }
                st.tracker.changed_slots(&screens, &sources)
            };
            if needed.is_empty() || s.dead.load(Ordering::Acquire) {
                return;
            }
            // Giải mã và làm mờ ngoài khoá để `Wallpaper::screens()` không bao giờ bị chặn.
            let updates = compute_needed(&needed, s.decode, s.blur);
            {
                let mut st = s.state.lock().unwrap();
                if st.screens != screens {
                    return;
                }
                st.tracker.commit(&needed);
            }
            if s.dead.load(Ordering::Acquire) {
                return;
            }
            for (mon, theme) in updates {
                (s.emit)(Event::Theme(mon, theme));
            }
        });
    }
}

/// Theo dõi hình nền từng màn hình và phát `Event::Theme` khi đổi đường dẫn hoặc giờ sửa file.
pub struct Wallpaper {
    shared: Arc<Shared>,
    _hook: Option<WallpaperHook>,
}

impl Wallpaper {
    pub fn start(
        worker: &Worker,
        screens: &[Screen],
        decode: fn(&Path, (u32, u32)) -> Option<Pic>,
        blur: fn(&Pic) -> Pic,
        emit: Emit,
    ) -> Self {
        let mut tracker = WallpaperTracker::default();
        tracker.set_screens(screens);
        let shared = Arc::new(Shared {
            worker: worker.clone(),
            decode,
            blur,
            emit,
            dead: AtomicBool::new(false),
            pending: AtomicBool::new(false),
            state: Mutex::new(InnerState { screens: screens.to_vec(), tracker }),
        });

        let for_hook = shared.clone();
        let hook = register_wallpaper_hook(move || {
            for_hook.schedule();
        });

        shared.schedule();
        Self { shared, _hook: hook }
    }

    pub fn screens(&self, s: &[Screen]) {
        {
            let mut st = self.shared.state.lock().unwrap();
            st.screens = s.to_vec();
            st.tracker.set_screens(s);
        }
        self.shared.schedule();
    }
}

impl Drop for Wallpaper {
    fn drop(&mut self) {
        self.shared.dead.store(true, Ordering::Release);
    }
}

fn take_cotask_string(pw: PWSTR) -> String {
    if pw.0.is_null() {
        return String::new();
    }
    // SAFETY: Chuỗi UTF-16 kết thúc NUL do COM cấp phát bằng CoTaskMemAlloc; giải phóng ngay sau khi đọc.
    unsafe {
        let s = pw.to_string().unwrap_or_default();
        CoTaskMemFree(Some(pw.0.cast()));
        s
    }
}

fn query_wallpaper_sources(screens: &[Screen]) -> Vec<WallpaperSource> {
    ensure_dpi_aware();
    let _com = ComGuard::init();
    let engine = Engine::running();

    let mut entries = Vec::new();
    let mut fallback: Option<PathBuf> = None;

    // SAFETY: Truy vấn IDesktopWallpaper trên luồng worker đã khởi tạo COM.
    unsafe {
        if let Ok(wp) = CoCreateInstance::<_, IDesktopWallpaper>(&DesktopWallpaper, None, CLSCTX_ALL)
        {
            if let Ok(count) = wp.GetMonitorDevicePathCount() {
                for i in 0..count {
                    let Ok(id_pw) = wp.GetMonitorDevicePathAt(i) else {
                        continue;
                    };
                    if id_pw.0.is_null() {
                        continue;
                    }
                    let id_pcw = PCWSTR(id_pw.0);
                    let device_path = id_pcw.to_string().unwrap_or_default();
                    let rect_res = wp.GetMonitorRECT(id_pcw);
                    let wall_res = wp.GetWallpaper(id_pcw);
                    CoTaskMemFree(Some(id_pw.0.cast()));

                    let Ok(r) = rect_res else {
                        if let Ok(w) = wall_res {
                            let _ = take_cotask_string(w);
                        }
                        continue;
                    };
                    let mut path_str = wall_res.map(take_cotask_string).unwrap_or_default();
                    if let Some(preview) = engine.as_ref().and_then(|e| e.preview(&device_path)) {
                        path_str = preview.to_string_lossy().into_owned();
                    }
                    let rect = Rect {
                        x: r.left,
                        y: r.top,
                        w: r.right - r.left,
                        h: r.bottom - r.top,
                    };
                    entries.push((rect, PathBuf::from(path_str)));
                }
            }
            if let Ok(global_pw) = wp.GetWallpaper(PCWSTR::null()) {
                let s = take_cotask_string(global_pw);
                if !s.is_empty() {
                    fallback = Some(PathBuf::from(s));
                }
            }
        }
    }

    match_monitor_wallpapers(screens, &entries, fallback.as_deref())
        .into_iter()
        .map(|opt| match opt {
            None => WallpaperSource::Solid,
            Some(path) => {
                let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
                WallpaperSource::File(path, mtime)
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::sync::Arc;
    use std::time::{Duration, UNIX_EPOCH};

    use pilune_core::color;
    use pilune_core::data::{Bitmap, MonitorInfo};

    use super::*;

    fn fake_screen(x: i32, device: &str) -> Screen {
        let rect = Rect { x, y: 0, w: 1920, h: 1080 };
        Screen {
            info: MonitorInfo { rect, scale: 1.0, hz: 60 },
            work: rect,
            handle: 1,
            adapter: (1, 0),
            device: device.into(),
            key: String::new(),
        }
    }

    thread_local! {
        static DECODE_CALLS: Cell<usize> = const { Cell::new(0) };
        static BLUR_CALLS: Cell<usize> = const { Cell::new(0) };
    }

    fn fake_decode(path: &Path, max: (u32, u32)) -> Option<Pic> {
        DECODE_CALLS.with(|c| c.set(c.get() + 1));
        if path.to_string_lossy().contains("broken") {
            return None;
        }
        let w = max.0.clamp(4, 16);
        let h = max.1.clamp(4, 16);
        // Xanh dương bão hoà (BGRA: B=240, G=120, R=30, A=255)
        let mut px = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..(w * h) {
            px.extend_from_slice(&[240, 120, 30, 255]);
        }
        Some(Pic(Arc::new(Bitmap { w, h, px })))
    }

    fn fake_blur(_src: &Pic) -> Pic {
        BLUR_CALLS.with(|c| c.set(c.get() + 1));
        Pic(Arc::new(Bitmap { w: 8, h: 8, px: vec![128; 8 * 8 * 4] }))
    }

    #[test]
    fn match_wallpapers_by_monitor_rect_and_fallback() {
        let screens = vec![fake_screen(0, r"\\.\DISPLAY1"), fake_screen(1920, r"\\.\DISPLAY2")];
        let entries = vec![
            (Rect { x: 1920, y: 0, w: 1920, h: 1080 }, PathBuf::from(r"C:\walls\right.jpg")),
            (Rect { x: 0, y: 0, w: 1920, h: 1080 }, PathBuf::from("")),
        ];
        let matched = match_monitor_wallpapers(&screens, &entries, Some(Path::new(r"C:\walls\fb.jpg")));
        assert_eq!(matched, vec![None, Some(PathBuf::from(r"C:\walls\right.jpg"))]);

        // Màn không nằm trong danh sách trả về -> dùng ảnh chung fallback.
        let unmatched = match_monitor_wallpapers(&screens, &[], Some(Path::new(r"C:\walls\fb.jpg")));
        assert_eq!(
            unmatched,
            vec![
                Some(PathBuf::from(r"C:\walls\fb.jpg")),
                Some(PathBuf::from(r"C:\walls\fb.jpg")),
            ]
        );
    }

    #[test]
    fn tracker_skips_unchanged_recomputes_on_mtime_and_shares_duplicate_file() {
        DECODE_CALLS.with(|c| c.set(0));
        BLUR_CALLS.with(|c| c.set(0));

        let s0 = fake_screen(0, r"\\.\DISPLAY1");
        let s1 = fake_screen(1920, r"\\.\DISPLAY2");
        let screens = vec![s0.clone(), s1.clone()];
        let t1 = Some(UNIX_EPOCH + Duration::from_secs(100));
        let t2 = Some(UNIX_EPOCH + Duration::from_secs(200));
        let same_wall = WallpaperSource::File(PathBuf::from(r"C:\walls\a.jpg"), t1);

        let mut tracker = WallpaperTracker::default();
        tracker.set_screens(&screens);

        // Hai màn cùng dùng một file -> chỉ giải mã và làm mờ đúng 1 lần, cả hai chia sẻ cùng Pic.
        let out = tracker.update(&screens, &[same_wall.clone(), same_wall.clone()], fake_decode, fake_blur);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].0, 0);
        assert_eq!(out[1].0, 1);
        assert_eq!(out[0].1.backdrop, out[1].1.backdrop);
        assert!(out[0].1.backdrop.is_some());
        assert_ne!(out[0].1.accent, default_theme().accent);
        assert_eq!(DECODE_CALLS.with(Cell::get), 1);
        assert_eq!(BLUR_CALLS.with(Cell::get), 1);

        // Không đổi đường dẫn và giờ sửa -> không phát lại Event::Theme.
        let out2 = tracker.update(&screens, &[same_wall.clone(), same_wall.clone()], fake_decode, fake_blur);
        assert!(out2.is_empty());
        assert_eq!(DECODE_CALLS.with(Cell::get), 1);

        // Cùng đường dẫn nhưng đổi giờ sửa (TranscodedWallpaper ghi đè) -> phải tính và phát lại.
        let updated = WallpaperSource::File(PathBuf::from(r"C:\walls\a.jpg"), t2);
        let out3 = tracker.update(&screens, &[same_wall.clone(), updated], fake_decode, fake_blur);
        assert_eq!(out3.len(), 1);
        assert_eq!(out3[0].0, 1);
        assert_eq!(DECODE_CALLS.with(Cell::get), 2);
    }

    #[test]
    fn solid_and_unreadable_wallpapers_use_default_theme() {
        let screens = vec![fake_screen(0, r"\\.\DISPLAY1"), fake_screen(1920, r"\\.\DISPLAY2")];
        let mut tracker = WallpaperTracker::default();
        tracker.set_screens(&screens);

        let expected = color::theme(&Bitmap { w: 0, h: 0, px: Vec::new() }, None);
        let sources = vec![
            WallpaperSource::Solid,
            WallpaperSource::File(PathBuf::from(r"C:\walls\broken.jpg"), None),
        ];
        let out = tracker.update(&screens, &sources, fake_decode, fake_blur);
        assert_eq!(out.len(), 2);
        for (_, theme) in out {
            // Vẫn có ảnh nhỏ một màu, để mở được thẻ hình nền từ thanh.
            assert!(theme.thumb.is_some());
            assert_eq!(Theme { thumb: None, strip: None, ..theme }, expected);
        }
    }

    #[test]
    fn replugging_or_reordering_screens_emits_theme_for_changed_slot() {
        let s0 = fake_screen(0, r"\\.\DISPLAY1");
        let s1 = fake_screen(1920, r"\\.\DISPLAY2");
        let t1 = Some(UNIX_EPOCH + Duration::from_secs(10));
        let w0 = WallpaperSource::File(PathBuf::from(r"C:\walls\a.jpg"), t1);

        let mut tracker = WallpaperTracker::default();
        tracker.set_screens(&[s0.clone(), s1.clone()]);
        let _ = tracker.update(&[s0.clone(), s1.clone()], &[w0.clone(), w0.clone()], fake_decode, fake_blur);

        // Rút màn phụ rồi cắm lại -> màn phụ (index 1) phải phát lại Theme.
        tracker.set_screens(std::slice::from_ref(&s0));
        tracker.set_screens(&[s0.clone(), s1.clone()]);
        let out = tracker.update(&[s0, s1], &[w0.clone(), w0], fake_decode, fake_blur);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].0, 1);
    }
}
