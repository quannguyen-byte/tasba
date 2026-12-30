//! Nguồn thùng rác: hỏi 30 giây một lần bằng `SHQueryRecycleBinW`, mở và dọn theo đúng danh sách đã chụp.

use pilune_core::t;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

// Sau khi dọn, lần đọc thành công tiếp theo phải cập nhật cả khi số mục không đổi.
static GENERATION: AtomicU64 = AtomicU64::new(0);

use pilune_core::msg::{Emit, Event};
use pilune_core::widget::Data as WidgetData;
use pilune_core::widget::machine::{BinInfo, Data};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOFX_EARLYFAILURE,
    FOLDERID_RecycleBinFolder, FileOperation, IEnumShellItems, IFileOperation, ILFree, ILGetSize,
    IShellItem, KF_FLAG_DEFAULT, SHGetIDListFromObject, SHGetKnownFolderItem, SHQUERYRBINFO,
    SHQueryRecycleBinW, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{PCWSTR, w};

use super::{Ctx, Source};
use crate::worker::{self, PollHandle, Worker};

/// 15 nhịp × 2 giây = 30 giây.
const EVERY_TICKS: u32 = 15;



#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BinCleanOutcome {
    Cleaned,
    Changed,
    Failed,
}

struct BinSource {
    _poll: PollHandle,
}

impl Source for BinSource {}

pub(super) fn start(ctx: &Ctx) -> Box<dyn Source> {
    let emit = ctx.emit.clone();
    let mut last: Option<BinInfo> = None;
    let mut generation = GENERATION.load(Ordering::Relaxed);
    let poll = ctx.worker.every(EVERY_TICKS, move || {
        let current = GENERATION.load(Ordering::Relaxed);
        if current != generation {
            last = None;
            generation = current;
        }
        if let Some(info) = displayed_bin()
            && last.as_ref() != Some(&info)
        {
            last = Some(info.clone());
            emit(Event::Widget(WidgetData::Machine(Data::Bin(info))));
        }
    });
    Box::new(BinSource { _poll: poll })
}

pub(super) fn open() {
    worker::aside(|| {
        // SAFETY: Chuỗi tĩnh UTF-16 kết thúc NUL hợp lệ suốt lời gọi mở thư mục Thùng rác.
        unsafe {
            ShellExecuteW(
                None,
                w!("open"),
                w!("shell:RecycleBinFolder"),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            );
        }
    });
}

fn displayed_bin() -> Option<BinInfo> {
    let mut info = read_bin()?;
    let snapshot = snapshot_bin()?;
    if snapshot.len() as u64 != info.items {
        return None;
    }
    info.snapshot = Arc::new(snapshot);
    Some(info)
}

pub(super) fn empty(expected: Arc<Vec<Vec<u8>>>, worker: &Worker, emit: Emit) {
    worker.slow(move || {
        if clean_bin_matching(&expected) != BinCleanOutcome::Cleaned {
            emit(Event::Say(t!("Không dọn được Thùng rác. Hãy kiểm tra lại danh sách và xác nhận lại", "Could not empty Recycle Bin. Review and confirm again").into()));
        }
        if let Some(info) = displayed_bin() {
            emit(Event::Widget(WidgetData::Machine(Data::Bin(info))));
        }
        GENERATION.fetch_add(1, Ordering::Relaxed);
    });
}

/// Liệt kê toàn bộ mục hiện có trong Thùng rác kèm PIDL thô làm danh tính từng mục.
/// Yêu cầu luồng gọi đã khởi tạo COM STA.
fn enumerate_bin_items() -> Option<Vec<(Vec<u8>, IShellItem)>> {
    // SAFETY: COM STA đã khởi tạo trên luồng hiện tại; mở FOLDERID_RecycleBinFolder chỉ đọc.
    let enumerator: IEnumShellItems = unsafe {
        let folder: IShellItem =
            SHGetKnownFolderItem(&FOLDERID_RecycleBinFolder, KF_FLAG_DEFAULT, None).ok()?;
        folder.BindToHandler(None, &BHID_EnumItems).ok()?
    };

    let mut entries = Vec::new();
    let mut batch: [Option<IShellItem>; 32] = std::array::from_fn(|_| None);
    loop {
        let mut fetched = 0u32;
        // SAFETY: `enumerator` hợp lệ trên luồng COM hiện tại; mỗi phần tử trong `batch` được lấy ra sạch.
        unsafe { enumerator.Next(&mut batch, Some(&mut fetched)) }.ok()?;
        if fetched == 0 {
            break;
        }
        for slot in batch.iter_mut().take(fetched as usize) {
            let Some(item) = slot.take() else {
                continue;
            };
            // SAFETY: `item` hợp lệ; PIDL do Shell cấp phát được sao chép xong giải phóng ngay bằng `ILFree`.
            let bytes = unsafe {
                let pidl = SHGetIDListFromObject(&item).ok()?;
                if pidl.is_null() {
                    return None;
                }
                let len = ILGetSize(Some(pidl)) as usize;
                let out = if len > 0 {
                    Some(std::slice::from_raw_parts(pidl.cast::<u8>(), len).to_vec())
                } else {
                    None
                };
                ILFree(Some(pidl));
                out?
            };
            entries.push((bytes, item));
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    Some(entries)
}

pub(crate) fn snapshot_bin() -> Option<Vec<Vec<u8>>> {
    let _com = crate::icons::ComGuard::init();
    Some(enumerate_bin_items()?.into_iter().map(|(k, _)| k).collect())
}

pub(crate) fn same_bin<'a>(before: &[Vec<u8>], now: impl Iterator<Item = &'a Vec<u8>>) -> bool {
    now.eq(before)
}

/// So sánh danh sách mục trong Thùng rác với bản chụp lúc quét; chỉ xoá đúng các mục đã khớp.
pub(crate) fn clean_bin_matching(expected: &[Vec<u8>]) -> BinCleanOutcome {
    if expected.is_empty() {
        return BinCleanOutcome::Cleaned;
    }
    let _com = crate::icons::ComGuard::init();
    let Some(entries) = enumerate_bin_items() else {
        return BinCleanOutcome::Failed;
    };
    if !same_bin(expected, entries.iter().map(|(key, _)| key)) {
        return BinCleanOutcome::Changed;
    }
    // SAFETY: COM STA đã khởi tạo; chỉ xếp đúng các `IShellItem` khớp bản chụp để xoá vĩnh viễn khỏi Thùng rác.
    unsafe {
        let Ok(op): windows::core::Result<IFileOperation> =
            CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)
        else {
            return BinCleanOutcome::Failed;
        };
        if op
            .SetOperationFlags(
                FOF_SILENT | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOFX_EARLYFAILURE,
            )
            .is_err()
        {
            return BinCleanOutcome::Failed;
        }
        for (_, item) in &entries {
            if op.DeleteItem(item, None).is_err() {
                return BinCleanOutcome::Failed;
            }
        }
        if op.PerformOperations().is_ok() {
            BinCleanOutcome::Cleaned
        } else {
            BinCleanOutcome::Failed
        }
    }
}

pub(crate) fn read_bin() -> Option<BinInfo> {
    let mut info = SHQUERYRBINFO { cbSize: size_of::<SHQUERYRBINFO>() as u32, ..Default::default() };
    // SAFETY: `cbSize` khớp cấu trúc `SHQUERYRBINFO`; `PCWSTR::null()` hỏi tổng mọi ổ.
    unsafe { SHQueryRecycleBinW(PCWSTR::null(), &mut info) }.ok()?;
    Some(BinInfo { snapshot: Default::default(), items: info.i64NumItems.max(0) as u64, bytes: info.i64Size.max(0) as u64 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "Đọc Thùng rác thật"]
    fn reads_recycle_bin_without_mutating() {
        assert!(read_bin().is_some(), "SHQueryRecycleBinW phải đọc được");
        assert!(snapshot_bin().is_some(), "Liệt kê mục Thùng rác phải đọc được chỉ đọc");
    }
}

#[test]
#[ignore = "Đo riêng nguồn dữ liệu khi nghỉ"]
fn perf_poll_displayed_bin() {
    let _com = crate::icons::ComGuard::init();
    crate::worker::measure_poll("Thùng rác", 2, 30, displayed_bin);
}
