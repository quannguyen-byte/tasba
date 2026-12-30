//! Đồng hồ riêng của luồng thử. Trừ thời gian khâu con khỏi khâu cha.
use std::{
    cell::RefCell,
    collections::BTreeMap,
    time::{Duration, Instant},
};

#[derive(Default)]
struct Stats {
    totals: BTreeMap<&'static str, (usize, Duration)>,
    stack: Vec<(Duration, u64)>,
    cycles: BTreeMap<&'static str, u64>,
}

thread_local! {
    static STATS: RefCell<Stats> = RefCell::default();
}

fn cycles() -> u64 {
    use windows::Win32::System::{Threading::GetCurrentThread, WindowsProgramming::QueryThreadCycleTime};
    let mut n = 0;
    // SAFETY: Chỉ đọc bộ đếm của luồng thử.
    unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut n).unwrap() };
    n
}

pub fn take_cycles() -> BTreeMap<&'static str, u64> {
    STATS.with_borrow_mut(|s| std::mem::take(&mut s.cycles))
}

pub struct Span(&'static str, Instant, u64);

pub fn span(name: &'static str) -> Span {
    STATS.with_borrow_mut(|s| s.stack.push((Duration::ZERO, 0)));
    Span(name, Instant::now(), cycles())
}

impl Drop for Span {
    fn drop(&mut self) {
        let dt = self.1.elapsed();
        STATS.with_borrow_mut(|s| {
            let used = cycles() - self.2;
            let (children, nested) = s.stack.pop().unwrap();
            *s.cycles.entry(self.0).or_default() += used.saturating_sub(nested);
            if let Some(parent) = s.stack.last_mut() {
                parent.0 += dt;
                parent.1 += used;
            }
            let (n, total) = s.totals.entry(self.0).or_default();
            *n += 1;
            *total += dt - children;
        });
    }
}

pub fn take() -> BTreeMap<&'static str, (usize, Duration)> {
    STATS.with_borrow_mut(|s| std::mem::take(&mut s.totals))
}

/// Chỉ ghi tên chặng cố định và thời gian tích luỹ, không ghi đường dẫn hoặc nội dung.
pub fn startup(stage: &'static str) {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    let elapsed = START.get_or_init(Instant::now).elapsed();
    eprintln!("[startup] {stage} {elapsed:.2?}");
}
