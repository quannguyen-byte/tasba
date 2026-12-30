//! Bộ đếm theo byte, không thu nội dung hay tên đối tượng.
use std::cell::RefCell;

use pilune_core::{
    app::App,
    data::{ClipBody, Pic},
};
use windows::Win32::System::{
    Memory::{GetProcessHeap, HEAP_SUMMARY, HeapSummary},
    Threading::*,
    WindowsProgramming::QueryThreadCycleTime,
};

/// Heap mặc định của tiến trình. Ba số 0 nếu hệ thống không trả được số liệu.
pub fn heap() -> [usize; 3] {
    let mut s = HEAP_SUMMARY {
        cb: size_of::<HEAP_SUMMARY>() as u32,
        ..Default::default()
    };
    // SAFETY: Heap mặc định tồn tại suốt tiến trình, s có đủ kích thước và chỉ ghi trong lời gọi.
    unsafe {
        if let Ok(h) = GetProcessHeap()
            && HeapSummary(h, 0, &mut s).as_bool()
        {
            return [s.cbAllocated, s.cbCommitted, s.cbReserved];
        }
    }
    [0; 3]
}

pub(crate) fn due(now: u64, next: &mut u64) -> bool {
    if now < *next {
        return false;
    }
    *next = now + 30 * 60_000;
    true
}

thread_local! {
    /// Tên nhóm, số lần, chu kỳ CPU của luồng giao diện. Chỉ vài chục nhóm tên cố định.
    static COSTS: RefCell<Vec<(&'static str, u32, u64)>> = const { RefCell::new(Vec::new()) };
}

fn cycles() -> u64 {
    let mut n = 0;
    // SAFETY: Đọc bộ đếm của chính luồng này, n là vùng ghi hợp lệ.
    let _ = unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut n) };
    n
}

pub(crate) struct Cost(&'static str, u64);

/// Tính CPU từ đây tới khi thả vào nhóm `name`. Nhóm lồng nhau được tính cả hai.
pub(crate) fn cost(name: &'static str) -> Cost {
    Cost(name, cycles())
}

impl Drop for Cost {
    fn drop(&mut self) {
        let used = cycles().saturating_sub(self.1);
        COSTS.with_borrow_mut(|all| match all.iter_mut().find(|c| c.0 == self.0) {
            Some(c) => (c.1, c.2) = (c.1 + 1, c.2 + used),
            None => all.push((self.0, 1, used)),
        });
    }
}

/// Tổng của luồng giao diện từ lúc mở, rồi `nhóm=số lần/triệu chu kỳ` từ lần đọc trước.
pub(crate) fn take_costs() -> String {
    use std::fmt::Write;
    let mut all = COSTS.take();
    all.sort_by_key(|c| std::cmp::Reverse(c.2));
    let mut out = format!("tong {}", cycles() / 1_000_000);
    for (name, (count, used)) in pilune_ui::win::take_loop_cpu() {
        if count != 0 {
            let _ = write!(out, " {name}={count}/{}", used / 1_000_000);
        }
    }
    let (events, [(scans, scan), (calls, callback)]) = pilune_platform::apps::take_app_costs();
    let _ = write!(out, " | loc={events:?} quet={scans}/{} mau-sukien={calls}/{}",
        scan / 1_000_000, callback / 1_000_000);
    for (name, count, used) in all {
        let _ = write!(out, " {name}={count}/{}", used / 1_000_000);
    }
    out
}

pub(crate) fn images(app: &App) -> [usize; 7] {
    let mut seen = std::collections::HashSet::new();
    let mut bytes = |p: &Pic| {
        if seen.insert(std::sync::Arc::as_ptr(&p.0)) {
            p.0.px.capacity()
        } else {
            0
        }
    };
    let c = &app.coding;
    [
        app.apps
            .iter()
            .filter_map(|a| a.icon.as_ref())
            .chain(app.custom_icons.values())
            .chain(app.large_icons.values())
            .map(&mut bytes)
            .sum(),
        app.start.icons.values().map(&mut bytes).sum(),
        app.media
            .as_ref()
            .and_then(|m| m.cover.as_ref())
            .map_or(0, &mut bytes),
        c.walls
            .iter()
            .flat_map(|w| &w.list)
            .filter_map(|w| w.thumb.as_ref())
            .chain(app.themes.iter().flat_map(|t| {
                t.backdrop
                    .iter()
                    .chain(&t.thumb)
                    .chain(t.strip.iter().flatten())
            }))
            .map(&mut bytes)
            .sum(),
        c.clips
            .iter()
            .filter_map(|clip| clip.thumb.as_ref())
            .map(&mut bytes)
            .sum(),
        app.notices
            .iter()
            .filter_map(|n| n.icon.as_ref())
            .map(&mut bytes)
            .sum(),
        app.snap_history
            .iter()
            .filter_map(|h| h.thumb.as_ref())
            .map(&mut bytes)
            .sum::<usize>()
            + match c.clip_ui.preview.as_ref().and_then(|p| p.body.as_ref()) {
                Some(ClipBody::Image(pic)) => bytes(pic),
                _ => 0,
            },
    ]
}

pub(crate) fn line(
    [icons, start, cover, walls, thumbs, notices, preview]: [usize; 7],
    raw: usize,
    layers: usize,
    text: usize,
) -> String {
    let private = pilune_platform::snap::process_memory_bytes().0;
    let [used, committed, reserved] = heap();
    let mut handles = 0;
    // SAFETY: Handle giả của tiến trình hiện tại và con trỏ đầu ra hợp lệ.
    let (gdi, user) = unsafe {
        let h = GetCurrentProcess();
        let _ = GetProcessHandleCount(h, &mut handles);
        (
            GetGuiResources(h, GR_GDIOBJECTS),
            GetGuiResources(h, GR_USEROBJECTS),
        )
    };
    format!(
        "{private} {used} {committed} {reserved} {handles} {gdi} {user} {icons} {start} {cover} {walls} {thumbs} {raw} {notices} {preview} {layers} {text}"
    )
}

#[test]
fn ram_summary_and_deadline() {
    let [used, committed, reserved] = heap();
    assert!(used > 0 && used <= committed && committed <= reserved);
    let mut next = 60_000;
    assert!(!due(59_999, &mut next));
    assert!(due(60_000, &mut next));
    assert!(!due(1_859_999, &mut next));
    assert!(due(1_860_000, &mut next));
}

#[test]
fn costs_group_by_name_and_reset_after_reading() {
    take_costs();
    for _ in 0..3 {
        let _cost = cost("mail");
    }
    assert!(take_costs().contains(" mail=3/"));
    assert!(!take_costs().contains("mail"));
}
