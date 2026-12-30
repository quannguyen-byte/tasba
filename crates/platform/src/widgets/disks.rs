//! Nguồn ổ đĩa: danh sách ổ và dung lượng trống; chỉ đọc tốc độ đọc/ghi và phần trăm bận khi thẻ mở.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use pilune_core::msg::Event;
use pilune_core::widget::Data as WidgetData;
use pilune_core::widget::machine::{Data, DiskActivity, Drive};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDiskFreeSpaceExW, GetDriveTypeW,
    GetLogicalDrives, GetVolumeInformationW, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{DISK_PERFORMANCE, IOCTL_DISK_PERFORMANCE};
use windows::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
use windows::Win32::System::WindowsProgramming::{DRIVE_FIXED, DRIVE_REMOVABLE};
use windows::core::HSTRING;

use super::{Ctx, Source};
use crate::worker::PollHandle;

/// Hỏi dung lượng ổ mỗi 15 nhịp (30 giây).
const DRIVE_TICKS: u32 = 15;

struct DisksSource {
    opened: Arc<AtomicBool>,
    _poll: PollHandle,
}

impl Source for DisksSource {
    fn open(&mut self, on: bool) {
        self.opened.store(on, Ordering::Release);
    }
}

pub(super) fn start(ctx: &Ctx) -> Box<dyn Source> {
    let opened = Arc::new(AtomicBool::new(false));
    let opened_poll = opened.clone();
    let emit = ctx.emit.clone();

    let mut tick = 0u32;
    let mut last_drives: Option<Vec<Drive>> = None;
    let mut prev_perf: Option<(Instant, Vec<(u32, PerfRow)>)> = None;
    let mut last_act: Option<DiskActivity> = None;

    let poll = ctx.worker.on_bar(1, move || {
        let is_open = opened_poll.load(Ordering::Acquire);
        if tick == 0 || tick.is_multiple_of(DRIVE_TICKS) {
            let drives = read_drives();
            if last_drives.as_ref() != Some(&drives) {
                last_drives = Some(drives.clone());
                emit(Event::Widget(WidgetData::Machine(Data::Drives(drives))));
            }
        }
        tick = tick.wrapping_add(1);

        if !is_open {
            prev_perf = None;
            last_act = None;
            return;
        }

        let fixed_letters: Vec<&str> = last_drives
            .as_ref()
            .into_iter()
            .flatten()
            .map(|d| d.letter.as_str())
            .collect();
        let curr = read_disk_perf(&fixed_letters);
        let now = Instant::now();
        if let Some((t, prev)) = prev_perf.replace((now, curr.clone())) {
            let secs = now.duration_since(t).as_secs_f64();
            if let Some(mut act) = disk_activity_delta(&prev, &curr, secs) {
                // Làm tròn 0,1% để số chưa đổi không gửi lại Event.
                act.busy = (act.busy * 10.0).round() / 10.0;
                if last_act != Some(act) {
                    last_act = Some(act);
                    emit(Event::Widget(WidgetData::Machine(Data::DiskActivity(Some(act)))));
                }
            }
        }
    });

    Box::new(DisksSource { opened, _poll: poll })
}

struct DisksBusySource {
    _poll: PollHandle,
}

impl Source for DisksBusySource {}

/// Poll busiest fixed-disk utilization for the bar (`disk_busy` source).
pub(super) fn start_busy(ctx: &Ctx) -> Box<dyn Source> {
    let emit = ctx.emit.clone();
    let mut prev_perf: Option<(Instant, Vec<(u32, PerfRow)>)> = None;
    let mut last: Option<u8> = None;
    let poll = ctx.worker.on_bar(1, move || {
        // SAFETY: Returns a bitmask of logical drive letters.
        let mask = unsafe { GetLogicalDrives() };
        let letters: Vec<String> = (0..26u8)
            .filter(|i| (mask & (1 << i)) != 0)
            .map(|i| format!("{}:", (b'A' + i) as char))
            .collect();
        let letter_refs: Vec<&str> = letters.iter().map(String::as_str).collect();
        let curr = read_disk_perf(&letter_refs);
        let now = Instant::now();
        let busy = if let Some((t, prev)) = prev_perf.replace((now, curr.clone())) {
            let secs = now.duration_since(t).as_secs_f64();
            disk_activity_delta(&prev, &curr, secs).map(|a| a.busy.round() as u8)
        } else {
            None
        };
        let busy = busy.unwrap_or(0);
        if last != Some(busy) {
            last = Some(busy);
            emit(Event::Widget(WidgetData::Machine(Data::DiskBusy(busy))));
        }
    });
    Box::new(DisksBusySource { _poll: poll })
}

pub(crate) fn system_drive() -> String {
    let mut buf = [0u16; 260];
    // SAFETY: Bộ đệm UTF-16 đủ lớn cho đường dẫn Windows.
    let len = unsafe { GetSystemWindowsDirectoryW(Some(&mut buf)) } as usize;
    if len >= 2 && len <= buf.len() {
        let s = String::from_utf16_lossy(&buf[..2]);
        return s.to_ascii_uppercase();
    }
    "C:".into()
}

fn read_drives() -> Vec<Drive> {
    let sys = system_drive();
    // SAFETY: Hàm chỉ trả mặt nạ bit 26 ký tự ổ đĩa.
    let mask = unsafe { GetLogicalDrives() };
    let mut out = Vec::new();
    for i in 0..26u8 {
        if (mask & (1 << i)) == 0 {
            continue;
        }
        let letter = format!("{}:", (b'A' + i) as char);
        let root = HSTRING::from(format!("{letter}\\"));
        // SAFETY: `root` là chuỗi UTF-16 kết thúc NUL hợp lệ.
        let kind = unsafe { GetDriveTypeW(&root) };
        if kind != DRIVE_FIXED && kind != DRIVE_REMOVABLE {
            continue;
        }
        let (mut free, mut total) = (0u64, 0u64);
        // SAFETY: Con trỏ đầu ra hợp lệ và sống hết lời gọi.
        if unsafe { GetDiskFreeSpaceExW(&root, Some(&mut free), Some(&mut total), None) }.is_err() || total == 0 {
            continue;
        }
        let mut label_buf = [0u16; 64];
        // SAFETY: Bộ đệm nhãn hợp lệ suốt lời gọi.
        let label = if unsafe { GetVolumeInformationW(&root, Some(&mut label_buf), None, None, None, None) }.is_ok() {
            let end = label_buf.iter().position(|&c| c == 0).unwrap_or(label_buf.len());
            String::from_utf16_lossy(&label_buf[..end]).trim().to_string()
        } else {
            String::new()
        };
        let system = letter.eq_ignore_ascii_case(&sys);
        out.push(Drive { letter, label, free, total, system });
    }
    out.sort_by(|a, b| (!a.system).cmp(&!b.system).then_with(|| a.letter.cmp(&b.letter)));
    out
}

#[derive(Clone, Copy)]
struct PerfRow {
    read_bytes: i64,
    write_bytes: i64,
    idle_time: i64,
    query_time: i64,
}

struct FileHandle(HANDLE);

impl Drop for FileHandle {
    fn drop(&mut self) {
        // SAFETY: Handle mở từ `CreateFileW`, chỉ đóng một lần.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn read_disk_perf(letters: &[&str]) -> Vec<(u32, PerfRow)> {
    let mut out: Vec<(u32, PerfRow)> = Vec::new();
    for letter in letters {
        let root = HSTRING::from(format!("{letter}\\"));
        // SAFETY: `root` hợp lệ; chỉ hỏi hiệu năng với ổ cố định.
        if unsafe { GetDriveTypeW(&root) } != DRIVE_FIXED {
            continue;
        }
        let device = HSTRING::from(format!(r"\\.\{letter}"));
        // SAFETY: Mở thiết bị với `dwDesiredAccess = 0` (chỉ đọc metadata/IOCTL không cần quyền quản trị).
        let Ok(handle) = (unsafe {
            CreateFileW(
                &device,
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            )
        }) else {
            continue;
        };
        let handle = FileHandle(handle);
        let mut perf = DISK_PERFORMANCE::default();
        let mut returned = 0u32;
        // SAFETY: Bộ đệm đầu ra đúng kích thước `DISK_PERFORMANCE`, không có đầu vào.
        let ok = unsafe {
            DeviceIoControl(
                handle.0,
                IOCTL_DISK_PERFORMANCE,
                None,
                0,
                Some((&raw mut perf).cast()),
                size_of::<DISK_PERFORMANCE>() as u32,
                Some(&mut returned),
                None,
            )
        }
        .is_ok();
        if !ok || (returned as usize) < size_of::<DISK_PERFORMANCE>() {
            continue;
        }
        let id = perf.StorageDeviceNumber;
        // Hai phân vùng trên cùng một ổ vật lý dùng chung `StorageDeviceNumber`, chỉ giữ một.
        if out.iter().any(|(seen, _)| *seen == id) {
            continue;
        }
        out.push((
            id,
            PerfRow {
                read_bytes: perf.BytesRead,
                write_bytes: perf.BytesWritten,
                idle_time: perf.IdleTime,
                query_time: perf.QueryTime,
            },
        ));
    }
    out
}

fn disk_activity_delta(prev: &[(u32, PerfRow)], curr: &[(u32, PerfRow)], secs: f64) -> Option<DiskActivity> {
    if secs <= 0.0 || prev.is_empty() || curr.is_empty() {
        return None;
    }
    let mut read_total = 0u64;
    let mut write_total = 0u64;
    let mut max_busy = 0.0f32;
    let mut matched = false;
    for &(id, now) in curr {
        let Some(&(_, old)) = prev.iter().find(|&&(p, _)| p == id) else {
            continue;
        };
        matched = true;
        if now.read_bytes > old.read_bytes {
            read_total = read_total.saturating_add((now.read_bytes - old.read_bytes) as u64);
        }
        if now.write_bytes > old.write_bytes {
            write_total = write_total.saturating_add((now.write_bytes - old.write_bytes) as u64);
        }
        let dq = now.query_time.saturating_sub(old.query_time);
        if dq > 0 {
            let di = now.idle_time.saturating_sub(old.idle_time).clamp(0, dq);
            let busy = ((1.0 - di as f64 / dq as f64) * 100.0).clamp(0.0, 100.0) as f32;
            max_busy = max_busy.max(busy);
        }
    }
    matched.then_some(DiskActivity {
        read_bps: (read_total as f64 / secs).round() as u64,
        write_bps: (write_total as f64 / secs).round() as u64,
        busy: max_busy,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_windows_drive_first() {
        let list = read_drives();
        assert!(!list.is_empty(), "máy phải có ít nhất một ổ đĩa");
        assert!(list[0].system, "ổ Windows phải đứng đầu");
        assert!(list[0].total > 0);
    }

    #[test]
    fn computes_disk_activity_without_double_counting_partitions() {
        let prev = [(0, PerfRow { read_bytes: 1_000, write_bytes: 2_000, idle_time: 10_000_000, query_time: 100_000_000 })];
        let curr = [(0, PerfRow { read_bytes: 5_000, write_bytes: 4_000, idle_time: 26_000_000, query_time: 120_000_000 })];
        let act = disk_activity_delta(&prev, &curr, 2.0).unwrap();
        assert_eq!(act.read_bps, 2_000);
        assert_eq!(act.write_bps, 1_000);
        assert!((act.busy - 20.0).abs() < 0.2, "busy = {}", act.busy);
    }
}

#[test]
#[ignore = "Đo riêng chi phí đọc danh sách ổ"]
fn perf_poll_drives() {
    crate::worker::measure_poll("Ổ đĩa", 2, 500, read_drives);
}
