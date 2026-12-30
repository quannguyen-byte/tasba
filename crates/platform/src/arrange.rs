//! Đọc và đặt chỗ đứng của cửa sổ app khác. Mọi lệnh đổi chỗ đều gửi không chờ, nên app bị treo không kéo theo Pilune.
//! Gọi từ luồng riêng: có lúc phải chờ cửa sổ thôi phóng to.

use std::ffi::c_void;
use std::mem::size_of;
use std::sync::Mutex;
use std::time::Duration;

use pilune_core::data::{MonitorId, Rect, WindowId};
use pilune_core::layout::{self, Grid, Spot, cell_of, place, rect_of};
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_STYLE, GetWindowLongPtrW, GetWindowPlacement, GetWindowRect, IsIconic, IsWindow, IsZoomed, SHOW_WINDOW_CMD, SW_MAXIMIZE,
    SW_SHOWNOACTIVATE, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPlacement, SetWindowPos, ShowWindowAsync,
    WINDOWPLACEMENT, WPF_ASYNCWINDOWPLACEMENT, WS_CAPTION, WS_THICKFRAME,
};

/// Màn hình theo đúng thứ tự của `Event::Monitors`: khung và tỉ lệ.
pub type Screens = Vec<(Rect, f32)>;

enum Was {
    /// Khung đầy đủ, kể cả viền tàng hình.
    Normal(WindowId, RECT),
    /// Đang phóng to hoặc thu nhỏ: nhớ nguyên bản ghi của Windows, trong đó có cả cỡ lúc thường.
    Placement(WindowId, WINDOWPLACEMENT),
}

#[derive(Default)]
pub struct Arrange {
    /// Chỗ cũ của các cửa sổ trong lần xếp gần nhất.
    undo: Mutex<Vec<Was>>,
}

impl Arrange {
    pub fn enqueue(worker: &crate::worker::Worker, job: impl FnOnce() + Send + 'static) {
        worker.slow(job);
    }

    pub fn read(&self, ids: &[WindowId], screens: &Screens) -> Vec<(WindowId, Spot)> {
        let works = works(screens);
        ids.iter()
            .filter_map(|&id| {
                let h = hwnd(id);
                let max = zoomed(h);
                let r = visible(h)?;
                let (cx, cy) = (r.x + r.w / 2, r.y + r.h / 2);
                let inside = |m: &Rect| (m.x..m.x + m.w).contains(&cx) && (m.y..m.y + m.h).contains(&cy);
                let monitor = screens.iter().position(|s| inside(&s.0))?;
                Some((id, Spot { monitor, cell: cell_of(r, works[monitor]), max }))
            })
            .collect()
    }

    pub fn grid(&self, grid: Grid, monitor: MonitorId, ids: &[WindowId], screens: &Screens) {
        let Some(&(full, scale)) = screens.get(monitor) else { return };
        let work = works(screens)[monitor];
        let gap = (layout::GAP * scale).round() as i32;
        let usable = ids.iter().map(|&id| hwnd(id)).filter(|&h| resizable(h, full));
        let mut undo = self.undo.lock().unwrap();
        undo.clear();
        for (h, cell) in usable.zip(grid.cells()) {
            put(h, place(*cell, work, gap), false, &mut undo);
        }
    }

    pub fn put(&self, list: &[(WindowId, Spot)], fresh: bool, screens: &Screens) {
        let works = works(screens);
        let mut undo = self.undo.lock().unwrap();
        if fresh {
            undo.clear();
        }
        for &(id, spot) in list {
            // Màn hình đã rút thì về màn hình đầu tiên.
            if let Some(work) = works.get(spot.monitor).or(works.first()) {
                put(hwnd(id), rect_of(spot.cell, *work), spot.max, &mut undo);
            }
        }
    }

    pub fn undo(&self) {
        let Ok(screens) = crate::screens::screens() else { return };
        let works: Vec<_> = screens.iter().map(|m| m.work).collect();
        for was in std::mem::take(&mut *self.undo.lock().unwrap()) {
            match was {
                Was::Normal(id, rect) => {
                    unzoom(hwnd(id));
                    set(hwnd(id), crate::screens::rect_to_win(layout::on_screen(from_win(rect), &works)));
                }
                Was::Placement(id, p) => restore(hwnd(id), p),
            }
        }
    }
}

fn special(h: HWND) -> bool {
    // SAFETY: Chỉ đọc trạng thái, handle cũ trả về false.
    zoomed(h) || unsafe { IsIconic(h).as_bool() }
}

fn remember(h: HWND) -> Option<Was> {
    let id = h.0 as WindowId;
    if special(h) {
        let mut p = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        // SAFETY: Bản ghi đủ cỡ và ghi được.
        unsafe { GetWindowPlacement(h, &mut p) }.ok()?;
        Some(Was::Placement(id, p))
    } else {
        Some(Was::Normal(id, frame(h)?))
    }
}

fn hwnd(id: WindowId) -> HWND {
    HWND(id as *mut c_void)
}

/// Vùng làm việc thật của từng màn hình, đã trừ chỗ của thanh.
fn works(screens: &Screens) -> Vec<Rect> {
    screens
        .iter()
        .map(|&(r, _)| {
            let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let mid = POINT { x: r.x + r.w / 2, y: r.y + r.h / 2 };
            // SAFETY: `info` có kích thước đúng và là vùng ghi hợp lệ.
            let ok = unsafe { GetMonitorInfoW(MonitorFromPoint(mid, MONITOR_DEFAULTTOPRIMARY), &mut info) }.as_bool();
            work_area(r, ok.then_some(info.rcWork))
        })
        .collect()
}

fn work_area(screen: Rect, work: Option<RECT>) -> Rect {
    work.map(from_win).filter(|r| r.w > 0 && r.h > 0).unwrap_or(screen)
}

#[test]
fn other_pc_empty_work_area_does_not_panic_when_restoring_a_layout() {
    let screen = Rect { x: -1920, y: 0, w: 1920, h: 1080 };
    let area = work_area(screen, Some(RECT::default()));
    assert_eq!(rect_of([0., 0., 1., 1.], area), screen);
}

fn from_win(r: RECT) -> Rect {
    Rect { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top }
}

fn zoomed(h: HWND) -> bool {
    // SAFETY: Chỉ hỏi trạng thái, handle cũ thì Windows trả `false`.
    unsafe { IsZoomed(h).as_bool() }
}

/// Khung đầy đủ của cửa sổ, kể cả viền tàng hình để kéo giãn.
fn frame(h: HWND) -> Option<RECT> {
    let mut r = RECT::default();
    // SAFETY: `r` là vùng ghi hợp lệ. Cửa sổ đã đóng thì trả lỗi.
    unsafe { (IsWindow(Some(h)).as_bool() && !IsIconic(h).as_bool() && GetWindowRect(h, &mut r).is_ok()).then_some(r) }
}

/// Phần mắt thấy của cửa sổ.
fn bounds(h: HWND) -> Option<RECT> {
    let mut r = RECT::default();
    // SAFETY: Thuộc tính này trả về đúng một `RECT`.
    unsafe {
        DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, (&raw mut r).cast(), size_of::<RECT>() as u32).ok()?;
    }
    Some(r)
}

fn visible(h: HWND) -> Option<Rect> {
    frame(h)?;
    bounds(h).map(from_win)
}

/// Cửa sổ kéo giãn được và không phải app đang toàn màn hình.
fn resizable(h: HWND, monitor: Rect) -> bool {
    // SAFETY: Chỉ đọc kiểu của cửa sổ.
    let style = unsafe { GetWindowLongPtrW(h, GWL_STYLE) } as u32;
    let full = frame(h).is_none_or(|r| from_win(r) == monitor && style & WS_CAPTION.0 != WS_CAPTION.0);
    style & WS_THICKFRAME.0 != 0 && !full
}

fn show(h: HWND, how: SHOW_WINDOW_CMD) {
    // SAFETY: Gửi không chờ. Cửa sổ quyền quản trị thì Windows từ chối và không có gì đổi.
    unsafe {
        let _ = ShowWindowAsync(h, how);
    }
}

/// Đang phóng to hoặc thu nhỏ thì đưa về cỡ thường và chờ cho xong, vì viền lúc phóng to khác lúc thường.
fn unzoom(h: HWND) {
    if !special(h) {
        return;
    }
    show(h, SW_SHOWNOACTIVATE);
    for _ in 0..30 {
        if !special(h) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn set(h: HWND, r: RECT) -> bool {
    let flags = SWP_ASYNCWINDOWPOS | SWP_NOACTIVATE | SWP_NOZORDER;
    // SAFETY: Chỉ gửi yêu cầu, handle cũ hoặc khác quyền thì Windows từ chối.
    unsafe { SetWindowPos(h, None, r.left, r.top, r.right - r.left, r.bottom - r.top, flags).is_ok() }
}

fn fit(h: HWND, to: Rect) -> Option<RECT> {
    let (full, seen) = (frame(h)?, bounds(h)?);
    Some(RECT {
        left: to.x - (seen.left - full.left),
        top: to.y - (seen.top - full.top),
        right: to.x + to.w + (full.right - seen.right),
        bottom: to.y + to.h + (full.bottom - seen.bottom),
    })
}

fn put(h: HWND, to: Rect, max: bool, undo: &mut Vec<Was>) {
    use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromRect, MonitorFromWindow};
    let Some(was) = remember(h) else { return };
    unzoom(h);
    // SAFETY: Chỉ tra màn hình gần nhất, khung đích hợp lệ trong lời gọi.
    let target = unsafe { MonitorFromRect(&crate::screens::rect_to_win(to), MONITOR_DEFAULTTONEAREST) };
    // SAFETY: Windows kiểm tra handle khi tra màn hình.
    let monitor = || unsafe { MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST) };
    let crossing = monitor() != target;
    if special(h) || !fit(h, to).is_some_and(|r| set(h, r)) {
        if let Was::Placement(_, p) = was {
            restore(h, p);
        }
        return;
    }
    undo.push(was);
    if crossing {
        // Đợi app xử lý đổi DPI rồi đo lại viền trên màn hình đích.
        for _ in 0..30 {
            std::thread::sleep(Duration::from_millis(10));
            if monitor() == target {
                if let Some(r) = fit(h, to) {
                    set(h, r);
                }
                break;
            }
        }
    }
    if max {
        show(h, SW_MAXIMIZE);
    }
}

fn restore(h: HWND, mut p: WINDOWPLACEMENT) {
    p.flags |= WPF_ASYNCWINDOWPLACEMENT;
    // SAFETY: Bản ghi do Windows trả về cho chính cửa sổ này.
    unsafe {
        let _ = SetWindowPlacement(h, &p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DispatchMessageW, GetMessageW, GetSystemMetrics, LWA_ALPHA, MSG, PostThreadMessageW, SM_CXSCREEN, SM_CYSCREEN,
        SetLayeredWindowAttributes, ShowWindow, WM_QUIT, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
        WS_OVERLAPPEDWINDOW,
    };
    use windows::core::w;

    /// Các cửa sổ thật của chính bài thử, trong suốt và bấm xuyên qua được, chạy vòng tin ở luồng riêng như app khác.
    fn test_windows(count: i32) -> (Vec<WindowId>, u32, std::thread::JoinHandle<()>) {
        let (tx, rx) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            // SAFETY: Cửa sổ của luồng này, tự huỷ khi luồng kết thúc.
            unsafe {
                SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
                let make = |i: i32| {
                    let ex = WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_TRANSPARENT;
                    let at = 200 + i * 60;
                    let h = CreateWindowExW(ex, w!("STATIC"), w!("test"), WS_OVERLAPPEDWINDOW, at, at, 500, 400, None, None, None, None);
                    let h = h.unwrap();
                    SetLayeredWindowAttributes(h, Default::default(), 0, LWA_ALPHA).unwrap();
                    let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
                    h.0 as WindowId
                };
                tx.send(((0..count).map(make).collect(), GetCurrentThreadId())).unwrap();
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    DispatchMessageW(&msg);
                }
            }
        });
        let (ids, tid) = rx.recv().unwrap();
        (ids, tid, thread)
    }

    #[test]
    fn layout_commands_wait_for_each_other() {
        let worker = crate::worker::Worker::start();
        let (release, blocked) = mpsc::channel();
        let (done, next) = mpsc::channel();
        Arrange::enqueue(&worker, move || {
            let _ = blocked.recv();
        });
        Arrange::enqueue(&worker, move || {
            let _ = done.send(());
        });
        assert!(next.recv_timeout(Duration::from_millis(200)).is_err());
        release.send(()).unwrap();
        next.recv_timeout(Duration::from_secs(2)).unwrap();
    }

    #[test]
    fn grid_only_remembers_filled_cells() {
        let (ids, tid, thread) = test_windows(3);
        let arrange = Arrange::default();
        let screens = vec![(Rect { x: 0, y: 0, w: 1200, h: 800 }, 1.0)];
        arrange.grid(Grid::Halves, 0, &ids, &screens);
        // SAFETY: Kết thúc vòng tin của luồng thử.
        unsafe { PostThreadMessageW(tid, WM_QUIT, Default::default(), Default::default()).unwrap() };
        thread.join().unwrap();
        assert_eq!(arrange.undo.lock().unwrap().len(), 2);
    }

    #[test]
    fn windows_go_into_the_grid_and_back() {
        // SAFETY: Chỉ đổi cách tính toạ độ của luồng này và đọc cỡ màn hình.
        let full = unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            Rect { x: 0, y: 0, w: GetSystemMetrics(SM_CXSCREEN), h: GetSystemMetrics(SM_CYSCREEN) }
        };
        let screens: Screens = vec![(full, 1.0)];
        let work = works(&screens)[0];
        let (ids, tid, thread) = test_windows(2);
        let seen = || ids.iter().map(|&id| visible(hwnd(id))).collect::<Vec<_>>();
        let wait = |stage: &str, ready: &dyn Fn() -> bool| {
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            while !ready() {
                assert!(std::time::Instant::now() < deadline, "{stage}: {:?}", seen());
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        wait("initial frames", &|| seen().iter().all(Option::is_some));
        let before = seen();
        let arrange = Arrange::default();
        arrange.grid(Grid::Halves, 0, &ids, &screens);
        let want: Vec<_> = Grid::Halves.cells().iter().map(|c| Some(place(*c, work, 8))).collect();
        wait("grid", &|| seen() == want);
        let spots = arrange.read(&ids, &screens);
        assert!(!spots[0].1.max && spots[0].1.monitor == 0);

        arrange.undo();
        wait("undo", &|| seen() == before);
        show(hwnd(ids[0]), SW_MAXIMIZE);
        wait("maximize", &|| zoomed(hwnd(ids[0])));
        arrange.put(&spots, true, &screens);
        wait("grid after maximize", &|| seen() == want);
        arrange.undo();
        wait("undo maximize", &|| zoomed(hwnd(ids[0])) && !zoomed(hwnd(ids[1])) && seen()[1] == before[1]);

        show(hwnd(ids[1]), windows::Win32::UI::WindowsAndMessaging::SW_SHOWMINNOACTIVE);
        wait("minimize", &|| frame(hwnd(ids[1])).is_none());
        arrange.put(&spots[1..], true, &screens);
        wait("grid after minimize", &|| visible(hwnd(ids[1])) == want[1]);
        arrange.undo();
        wait("undo minimize", &|| frame(hwnd(ids[1])).is_none());
        // SAFETY: Kết thúc vòng tin của luồng thử.
        unsafe { PostThreadMessageW(tid, WM_QUIT, Default::default(), Default::default()).unwrap() };
        thread.join().unwrap();
    }
}
