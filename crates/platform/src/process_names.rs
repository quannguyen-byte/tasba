//! Danh sách nhẹ khi chỉ cần PID, cha và tên, không cần thống kê từng luồng.
use windows::{
    Wdk::System::SystemInformation::{NtQuerySystemInformation, SYSTEM_INFORMATION_CLASS},
    Win32::{
        Foundation::{HANDLE, STATUS_INFO_LENGTH_MISMATCH, UNICODE_STRING},
        System::Diagnostics::ToolHelp::*,
    },
    core::{Owned, Result},
};

pub(crate) struct Process {
    pub pid: u32,
    pub parent: u32,
    pub name: String,
}

// SYSTEM_BASICPROCESS_INFORMATION trong winternl.h. Windows cũ dùng ToolHelp.
#[repr(C)]
struct Basic {
    next: u32,
    pid: HANDLE,
    parent: HANDLE,
    sequence: u64,
    name: UNICODE_STRING,
}

fn basic() -> Option<Vec<Process>> {
    let mut buf = vec![0u64; 8192];
    for _ in 0..3 {
        let mut used = 0;
        let cap = size_of_val(buf.as_slice());
        // SAFETY: Bộ đệm căn 8 byte, chỉ đọc khi hệ thống báo thành công.
        let status = unsafe {
            NtQuerySystemInformation(
                SYSTEM_INFORMATION_CLASS(252),
                buf.as_mut_ptr().cast(),
                cap as u32,
                &mut used,
            )
        };
        let len = used as usize;
        if status == STATUS_INFO_LENGTH_MISMATCH && len > cap && len <= 16 * 1024 * 1024 {
            buf.resize(len.div_ceil(8) + 512, 0);
            continue;
        }
        if status.is_err() || len > cap {
            return None;
        }
        return parse(&buf, len);
    }
    None
}

fn parse(buf: &[u64], len: usize) -> Option<Vec<Process>> {
    if len > size_of_val(buf) {
        return None;
    }
    let base = buf.as_ptr().cast::<u8>();
    let mut rows = Vec::new();
    let mut offset = 0usize;
    while offset.checked_add(size_of::<Basic>())? <= len {
        // SAFETY: Header nằm trọn trong phần đã ghi, không giả định căn hàng của offset.
        let row = unsafe { base.add(offset).cast::<Basic>().read_unaligned() };
        let bytes = row.name.Length as usize;
        let name = if bytes == 0 {
            String::new()
        } else {
            let pos = (row.name.Buffer.0 as usize).checked_sub(base as usize)?;
            if (pos | bytes) & 1 != 0 || pos.checked_add(bytes)? > len {
                return None;
            }
            // SAFETY: Tên UTF-16 đã kiểm tra biên và căn hàng, chỉ mượn trong lúc sao chép.
            let text =
                unsafe { std::slice::from_raw_parts(base.add(pos).cast::<u16>(), bytes / 2) };
            String::from_utf16_lossy(text)
        };
        rows.push(Process {
            pid: row.pid.0 as usize as u32,
            parent: row.parent.0 as usize as u32,
            name,
        });
        if row.next == 0 {
            return Some(rows);
        }
        if (row.next as usize) < size_of::<Basic>() {
            return None;
        }
        offset = offset.checked_add(row.next as usize)?;
    }
    None
}

fn toolhelp() -> Result<Vec<Process>> {
    let mut rows = Vec::new();
    // SAFETY: Đúng kích thước PROCESSENTRY32W, Owned đóng handle khi rời hàm.
    unsafe {
        let snap = Owned::new(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?);
        let mut e = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        Process32FirstW(*snap, &mut e)?;
        loop {
            let end = e
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(e.szExeFile.len());
            rows.push(Process {
                pid: e.th32ProcessID,
                parent: e.th32ParentProcessID,
                name: String::from_utf16_lossy(&e.szExeFile[..end]),
            });
            if Process32NextW(*snap, &mut e).is_err() {
                break;
            }
        }
    }
    Ok(rows)
}

pub(crate) fn list() -> Result<Vec<Process>> {
    basic().map_or_else(toolhelp, Ok)
}

#[test]
fn current_process_matches_toolhelp() {
    let current = |rows: Vec<Process>| {
        let row = rows
            .into_iter()
            .find(|r| r.pid == std::process::id())
            .unwrap();
        (row.parent, row.name)
    };
    assert_eq!(current(list().unwrap()), current(toolhelp().unwrap()));
    let mut data = [0u64; 16];
    data[0] = 1;
    assert!(parse(&data, size_of_val(&data)).is_none());
    assert!(parse(&data, 1).is_none());
    assert!(parse(&data, usize::MAX).is_none());
}

#[test]
#[ignore]
fn perf_poll_names() {
    crate::worker::measure_poll("ToolHelp", 6, 50, || toolhelp().unwrap());
    crate::worker::measure_poll("Basic", 6, 500, || basic().unwrap());
}
