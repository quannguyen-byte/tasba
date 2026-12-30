//! Thực thi kế hoạch và hoàn tác bằng handle (`FileRenameInfoEx`), chép khác ổ an toàn và `IFileOperation` cho Thùng rác.

use pilune_core::{t, tf};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::windows::{
    ffi::OsStrExt,
    fs::{FileExt, OpenOptionsExt},
    io::AsRawHandle,
};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use pilune_core::sort::{
    FileId, HistoryEntry, MoveRecord, Plan, PlanItem, RunStatus, Skipped, ending_after,
    normalize_path, split_ext,
};
use windows::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, ERROR_DISK_FULL, ERROR_FILE_EXISTS, ERROR_INVALID_FUNCTION,
    ERROR_MORE_DATA, ERROR_NOT_SAME_DEVICE, ERROR_NOT_SUPPORTED, GENERIC_READ, GENERIC_WRITE,
    HANDLE, WIN32_ERROR,
};
use windows::Win32::Storage::FileSystem::{
    DELETE, FILE_ATTRIBUTE_READONLY, FILE_BASIC_INFO, FILE_DISPOSITION_FLAG_DELETE,
    FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE, FILE_DISPOSITION_INFO_EX,
    FILE_DISPOSITION_INFO_EX_FLAGS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY,
    FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_RENAME_INFO, FILE_SHARE_READ, FILE_STREAM_INFO,
    FILE_WRITE_ATTRIBUTES, FileBasicInfo, FileDispositionInfoEx, FileRenameInfoEx, FileStreamInfo,
    GetFileInformationByHandleEx, SYNCHRONIZE, SetFileInformationByHandle,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
use windows::Win32::UI::Shell::{
    FOF_ALLOWUNDO, FOF_NO_CONNECTED_ELEMENTS, FOF_NO_UI, FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE,
    FileOperation, IFileOperation, IFileOperationProgressSink, IFileOperationProgressSink_Impl,
    IShellItem, SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
};
use windows::core::{HRESULT, PCWSTR, Ref, implement};

use super::journal::{JournalStore, JournalWriter, PlannedMove, flush_file};
use super::scan::{
    FileStat, SHARE_ALL, SHARE_PIN, file_info, final_path_of, is_reparse, now_unix, open_no_follow,
    read_zone_bytes, strip_extended, to_extended, to_wide_shell,
};

const TEMP_PREFIX: &str = ".pilune-sort-tmp-";
fn user_moved_msg() -> &'static str { t!("Bạn đã dời file này", "You moved this file") }

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Giao diện tách riêng Thùng rác để kiểm thử không bao giờ đụng Thùng rác thật của Windows.
pub(crate) trait Trash: Send + Sync {
    fn recycle(&self, path: &Path, expected: FileId) -> io::Result<Option<PathBuf>>;
}

pub(crate) struct ShellTrash;

#[implement(IFileOperationProgressSink)]
struct RecycleSink {
    path: PathBuf,
    expected: FileId,
    trashed: Mutex<Option<PathBuf>>,
}

#[allow(non_snake_case)]
impl IFileOperationProgressSink_Impl for RecycleSink_Impl {
    fn StartOperations(&self) -> windows_core::Result<()> {
        Ok(())
    }
    fn FinishOperations(&self, _hrresult: HRESULT) -> windows_core::Result<()> {
        Ok(())
    }
    fn PreRenameItem(
        &self,
        _dwflags: u32,
        _psiitem: Ref<'_, IShellItem>,
        _psznewname: &PCWSTR,
    ) -> windows_core::Result<()> {
        Ok(())
    }
    fn PostRenameItem(
        &self,
        _dwflags: u32,
        _psiitem: Ref<'_, IShellItem>,
        _psznewname: &PCWSTR,
        _hrrename: HRESULT,
        _psinewlycreated: Ref<'_, IShellItem>,
    ) -> windows_core::Result<()> {
        Ok(())
    }
    fn PreMoveItem(
        &self,
        _dwflags: u32,
        _psiitem: Ref<'_, IShellItem>,
        _psidestinationfolder: Ref<'_, IShellItem>,
        _psznewname: &PCWSTR,
    ) -> windows_core::Result<()> {
        Ok(())
    }
    fn PostMoveItem(
        &self,
        _dwflags: u32,
        _psiitem: Ref<'_, IShellItem>,
        _psidestinationfolder: Ref<'_, IShellItem>,
        _psznewname: &PCWSTR,
        _hrmove: HRESULT,
        _psinewlycreated: Ref<'_, IShellItem>,
    ) -> windows_core::Result<()> {
        Ok(())
    }
    fn PreCopyItem(
        &self,
        _dwflags: u32,
        _psiitem: Ref<'_, IShellItem>,
        _psidestinationfolder: Ref<'_, IShellItem>,
        _psznewname: &PCWSTR,
    ) -> windows_core::Result<()> {
        Ok(())
    }
    fn PostCopyItem(
        &self,
        _dwflags: u32,
        _psiitem: Ref<'_, IShellItem>,
        _psidestinationfolder: Ref<'_, IShellItem>,
        _psznewname: &PCWSTR,
        _hrcopy: HRESULT,
        _psinewlycreated: Ref<'_, IShellItem>,
    ) -> windows_core::Result<()> {
        Ok(())
    }
    /// File lớn hơn Thùng rác, hoặc ổ đã tắt Thùng rác, thì Windows xoá hẳn mà không hỏi vì đang chạy không giao diện.
    /// Thà không làm: chỉ cho đi tiếp khi Windows báo là bỏ vào Thùng rác được.
    fn PreDeleteItem(&self, dwflags: u32, _psiitem: Ref<'_, IShellItem>) -> windows_core::Result<()> {
        if dwflags & windows::Win32::UI::Shell::TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 == 0
            || !open_no_follow(&self.path, FILE_READ_ATTRIBUTES.0, SHARE_ALL)
                .and_then(|f| file_info(&f))
                .is_ok_and(|st| !is_reparse(st.attrs) && !st.is_dir() && st.file_id == self.expected)
        {
            return Err(windows::Win32::Foundation::E_ABORT.into());
        }
        Ok(())
    }
    fn PostDeleteItem(
        &self,
        _dwflags: u32,
        _psiitem: Ref<'_, IShellItem>,
        hrdelete: HRESULT,
        psinewlycreated: Ref<'_, IShellItem>,
    ) -> windows_core::Result<()> {
        if hrdelete.is_ok()
            && let Some(item) = psinewlycreated.as_ref()
        {
            // SAFETY: `item` là `IShellItem` hợp lệ từ Shell; chuỗi `SIGDN_FILESYSPATH` giải phóng bằng `CoTaskMemFree`.
            unsafe {
                if let Ok(pw) = item.GetDisplayName(SIGDN_FILESYSPATH) {
                    if let Ok(text) = pw.to_string() {
                        *self.trashed.lock().unwrap() = Some(PathBuf::from(text));
                    }
                    CoTaskMemFree(Some(pw.0.cast()));
                }
            }
        }
        Ok(())
    }
    fn PreNewItem(
        &self,
        _dwflags: u32,
        _psidestinationfolder: Ref<'_, IShellItem>,
        _psznewname: &PCWSTR,
    ) -> windows_core::Result<()> {
        Ok(())
    }
    fn PostNewItem(
        &self,
        _dwflags: u32,
        _psidestinationfolder: Ref<'_, IShellItem>,
        _psznewname: &PCWSTR,
        _psztemplatename: &PCWSTR,
        _dwfileattributes: u32,
        _hrnew: HRESULT,
        _psinewitem: Ref<'_, IShellItem>,
    ) -> windows_core::Result<()> {
        Ok(())
    }
    fn UpdateProgress(&self, _iworktotal: u32, _iworksofar: u32) -> windows_core::Result<()> {
        Ok(())
    }
    fn ResetTimer(&self) -> windows_core::Result<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> windows_core::Result<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> windows_core::Result<()> {
        Ok(())
    }
}

impl Trash for ShellTrash {
    fn recycle(&self, path: &Path, expected: FileId) -> io::Result<Option<PathBuf>> {
        let _com = crate::icons::ComGuard::init();
        let wide = to_wide_shell(path);
        let sink_obj = RecycleSink { path: path.into(), expected, trashed: Mutex::new(None) };
        let sink_iface: IFileOperationProgressSink = sink_obj.into();
        // SAFETY: COM STA đã khởi tạo; `wide` kết thúc bằng NUL; mọi đối tượng COM được quản lý đúng vòng đời.
        unsafe {
            let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)
                .map_err(io::Error::from)?;
            let flags = FOF_NO_UI
                | FOF_ALLOWUNDO
                | FOFX_RECYCLEONDELETE
                | FOF_NO_CONNECTED_ELEMENTS
                | FOFX_EARLYFAILURE;
            op.SetOperationFlags(flags).map_err(io::Error::from)?;
            let cookie = op.Advise(&sink_iface).map_err(io::Error::from)?;
            let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None)
                .map_err(io::Error::from)?;
            let res = (|| -> io::Result<()> {
                op.DeleteItem(&item, None).map_err(io::Error::from)?;
                op.PerformOperations().map_err(io::Error::from)?;
                if op.GetAnyOperationsAborted().map_err(io::Error::from)?.as_bool() {
                    return Err(io::Error::other(t!("Thao tác chuyển vào Thùng rác bị hủy", "Move to Recycle Bin cancelled")));
                }
                Ok(())
            })();
            let _ = op.Unadvise(cookie);
            res?;
            // Đọc đường dẫn trong Thùng rác từ sink nếu Windows có trả về.
            let impl_ref: &RecycleSink = windows_core::AsImpl::as_impl(&sink_iface);
            let out = impl_ref.trashed.lock().unwrap().clone();
            Ok(out)
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ExecOpts<'a> {
    pub stop: Option<&'a AtomicBool>,
    #[cfg(test)]
    pub on_chunk: Option<fn()>,
    pub force_cross_drive: bool,
    pub max_copy_bytes: Option<u64>,
}

impl ExecOpts<'_> {
    fn stopped(self) -> bool {
        self.stop.is_some_and(|stop| stop.load(Ordering::Acquire))
    }

    fn check_stop(self) -> io::Result<()> {
        if self.stopped() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, t!("Đã dừng tự xếp", "Auto-sort stopped")));
        }
        Ok(())
    }
}

fn is_exists_err(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::AlreadyExists
        || matches!(
            e.raw_os_error().map(|c| WIN32_ERROR(c as u32)),
            Some(ERROR_ALREADY_EXISTS | ERROR_FILE_EXISTS)
        )
}

fn is_cross_device_err(e: &io::Error) -> bool {
    e.raw_os_error().map(|c| WIN32_ERROR(c as u32)) == Some(ERROR_NOT_SAME_DEVICE)
}

/// Đổi tên/di chuyển file qua chính handle đã kiểm tra bằng `FileRenameInfoEx` (Flags = 0, tuyệt đối không ghi đè).
/// `dest_dir_handle` được mở không có `FILE_SHARE_DELETE` để khoá cứng cây thư mục đích, và luôn đối chiếu lại đường dẫn thật.
fn rename_by_handle(
    src_handle: &File,
    dest_dir: &Path,
    dest_dir_handle: &File,
    dest_leaf: &str,
) -> io::Result<()> {
    if dest_leaf.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, t!("Tên file đích trống", "Empty target filename")));
    }
    let expected_dir = normalize_path(&strip_extended(dest_dir));
    let actual_dir = final_path_of(dest_dir_handle)?;
    if !actual_dir.eq_ignore_ascii_case(&expected_dir) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            t!("Thư mục đích đã bị đổi tên hoặc thay thế", "Target folder renamed or replaced"),
        ));
    }
    let full_dest = to_extended(&Path::new(&actual_dir).join(dest_leaf));
    let wide: Vec<u16> = full_dest.as_os_str().encode_wide().collect();
    let name_bytes = wide.len() * 2;
    let header_off = std::mem::offset_of!(FILE_RENAME_INFO, FileName);
    let total_bytes = (header_off + name_bytes + 2).max(size_of::<FILE_RENAME_INFO>());
    let words = total_bytes.div_ceil(size_of::<u64>());
    let mut buf = vec![0u64; words];

    // SAFETY: `buf` căn theo `u64` (đủ cho `FILE_RENAME_INFO`) và có dung lượng `>= total_bytes`.
    unsafe {
        let info = buf.as_mut_ptr().cast::<FILE_RENAME_INFO>();
        (*info).Anonymous.Flags = 0;
        (*info).RootDirectory = HANDLE::default();
        (*info).FileNameLength = name_bytes as u32;
        let dst_name = buf.as_mut_ptr().cast::<u8>().add(header_off).cast::<u16>();
        std::ptr::copy_nonoverlapping(wide.as_ptr(), dst_name, wide.len());
        *dst_name.add(wide.len()) = 0;

        SetFileInformationByHandle(
            HANDLE(src_handle.as_raw_handle()),
            FileRenameInfoEx,
            buf.as_ptr().cast(),
            total_bytes as u32,
        )
        .map_err(io::Error::from)
    }
}

/// Xoá nguồn qua chính handle đang giữ (xử lý được cả file chỉ đọc như `sweep/guard.rs`).
fn delete_by_handle(f: &File) -> io::Result<()> {
    let info = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_INFO_EX_FLAGS(
            FILE_DISPOSITION_FLAG_DELETE.0 | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE.0,
        ),
    };
    // SAFETY: `f` là handle mở với quyền `DELETE`, `info` sống suốt lời gọi `SetFileInformationByHandle`.
    unsafe {
        SetFileInformationByHandle(
            HANDLE(f.as_raw_handle()),
            FileDispositionInfoEx,
            (&raw const info).cast(),
            size_of_val(&info) as u32,
        )
        .map_err(io::Error::from)
    }
}

/// Kiểm tra các luồng dữ liệu NTFS của chính handle nguồn: ngoài luồng chính `::$DATA` và `:Zone.Identifier:$DATA`,
/// nếu có luồng phụ lạ thì từ chối chuyển khác ổ để không làm mất dữ liệu.
fn check_cross_drive_streams(src_handle: &File) -> io::Result<bool> {
    let mut has_zone = false;
    let mut cap = 4096usize;
    let buf: Vec<u64> = loop {
        let words = cap.div_ceil(size_of::<u64>());
        let mut b = vec![0u64; words];
        // SAFETY: `src_handle` đang mở hợp lệ; `b` căn theo `u64` đủ cho `FILE_STREAM_INFO`.
        let res = unsafe {
            GetFileInformationByHandleEx(
                HANDLE(src_handle.as_raw_handle()),
                FileStreamInfo,
                b.as_mut_ptr().cast(),
                (words * size_of::<u64>()) as u32,
            )
        };
        match res {
            Ok(()) => break b,
            Err(e) if e.code() == ERROR_MORE_DATA.to_hresult() && cap < 1024 * 1024 => {
                cap *= 2;
            }
            Err(e)
                if e.code() == ERROR_INVALID_FUNCTION.to_hresult()
                    || e.code() == ERROR_NOT_SUPPORTED.to_hresult() =>
            {
                // Ổ nguồn không hỗ trợ NTFS ADS (ví dụ FAT32/exFAT): không có luồng phụ để mất.
                return Ok(false);
            }
            Err(e) => return Err(io::Error::from(e)),
        }
    };

    let bytes = buf.len() * size_of::<u64>();
    let base = buf.as_ptr().cast::<u8>();
    let name_off = std::mem::offset_of!(FILE_STREAM_INFO, StreamName);
    let mut offset = 0usize;
    loop {
        if offset + name_off > bytes {
            break;
        }
        // SAFETY: `offset` luôn căn theo cấu trúc kernel trả về và nằm trong vùng đệm `buf`.
        let (next, name_bytes) = unsafe {
            let entry = base.add(offset).cast::<FILE_STREAM_INFO>();
            ((*entry).NextEntryOffset as usize, (*entry).StreamNameLength as usize)
        };
        if name_bytes == 0 {
            break;
        }
        if offset + name_off + name_bytes > bytes || !name_bytes.is_multiple_of(2) {
            return Err(io::Error::other(t!("Không đọc được danh sách luồng dữ liệu NTFS", "Cannot list NTFS streams")));
        }
        // SAFETY: Vùng `StreamName` dài `name_bytes / 2` phần tử `u16` nằm gọn trong `buf`.
        let slice = unsafe {
            std::slice::from_raw_parts(
                base.add(offset + name_off).cast::<u16>(),
                name_bytes / 2,
            )
        };
        let stream_name = String::from_utf16_lossy(slice);
        if stream_name.eq_ignore_ascii_case(":Zone.Identifier:$DATA") {
            has_zone = true;
        } else if !stream_name.eq_ignore_ascii_case("::$DATA") {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                tf!("File có luồng dữ liệu phụ NTFS ({stream_name}), bỏ qua để tránh mất dữ liệu", "Skipped NTFS stream {stream_name} to avoid data loss"),
            ));
        }
        if next == 0 {
            break;
        }
        offset += next;
    }
    Ok(has_zone)
}

/// Kiểm tra từng đoạn từ gốc ổ xuống `dest_dir`: không cho junction/reparse point và không cho file thế chỗ thư mục.
/// Tạo các thư mục còn thiếu, ghi nhận đường dẫn + `FileId` vào `created` và sổ, rồi trả về handle ghim không cho đổi tên (`SHARE_PIN`).
pub(super) fn ensure_safe_dir(
    dest_dir: &Path,
    created: &mut Vec<(String, Option<FileId>)>,
    mut jw: Option<&mut JournalWriter>,
) -> Result<(File, FileStat), String> {
    let clean = normalize_path(&strip_extended(dest_dir));
    let mut cur = PathBuf::new();
    let mut has_prefix = false;

    for comp in Path::new(&clean).components() {
        match comp {
            Component::Prefix(p) => {
                cur.push(p.as_os_str());
                has_prefix = true;
            }
            Component::RootDir => {
                cur.push(r"\");
            }
            Component::Normal(seg) => {
                if !has_prefix {
                    return Err(t!("Đường dẫn đích thiếu ổ đĩa", "Missing target drive").into());
                }
                cur.push(seg);
                let ext = to_extended(&cur);
                match open_no_follow(&cur, FILE_READ_ATTRIBUTES.0, SHARE_ALL) {
                    Ok(h) => {
                        let st = file_info(&h)
                            .map_err(|e| tf!("Không kiểm tra được thư mục đích: {e}", "Cannot check target folder: {e}"))?;
                        if is_reparse(st.attrs) {
                            return Err(t!("Đường dẫn đích chứa liên kết hoặc junction", "Link or junction in target path").into());
                        }
                        if !st.is_dir() {
                            return Err(t!("Thư mục đích bị thay bằng file", "File replaced target folder").into());
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {
                        fs::create_dir(&ext)
                            .map_err(|e| tf!("Không tạo được thư mục đích: {e}", "Cannot create target folder: {e}"))?;
                        let h = open_no_follow(&cur, FILE_READ_ATTRIBUTES.0, SHARE_PIN)
                            .map_err(|e| tf!("Không mở được thư mục vừa tạo: {e}", "Cannot open new folder: {e}"))?;
                        let st = file_info(&h)
                            .map_err(|e| tf!("Không kiểm tra được thư mục vừa tạo: {e}", "Cannot check new folder: {e}"))?;
                        if is_reparse(st.attrs) || !st.is_dir() {
                            return Err(t!("Thư mục đích vừa tạo không hợp lệ", "Invalid new folder").into());
                        }
                        let norm = normalize_path(&strip_extended(&cur));
                        if !created.iter().any(|(c, _)| c.eq_ignore_ascii_case(&norm)) {
                            created.push((norm.clone(), Some(st.file_id)));
                            if let Some(w) = jw.as_deref_mut() {
                                w.record_mkdir_with_id(&norm, Some(st.file_id))
                                    .map_err(|e| tf!("Không ghi được thư mục mới vào sổ: {e}", "Cannot log new folder: {e}"))?;
                            }
                        }
                    }
                    Err(e) => return Err(tf!("Không truy cập được thư mục đích: {e}", "Cannot access target: {e}")),
                }
            }
            Component::CurDir | Component::ParentDir => {
                return Err(t!("Đường dẫn đích chứa thành phần không hợp lệ", "Invalid target path component").into());
            }
        }
    }

    // Ghim thư mục đích bằng `FILE_LIST_DIRECTORY` + `SHARE_PIN` (không chia sẻ xoá): Windows bắt buộc chặn đổi tên/tráo junction.
    let final_h = open_no_follow(
        Path::new(&clean),
        FILE_LIST_DIRECTORY.0 | FILE_READ_ATTRIBUTES.0,
        SHARE_PIN,
    )
    .map_err(|e| tf!("Không mở được thư mục đích: {e}", "Cannot open target: {e}"))?;
    let final_st =
        file_info(&final_h).map_err(|e| tf!("Không đọc được thông tin thư mục đích: {e}", "Cannot read target details: {e}"))?;
    if is_reparse(final_st.attrs) {
        return Err(t!("Đường dẫn đích chứa liên kết hoặc junction", "Link or junction in target path").into());
    }
    if !final_st.is_dir() {
        return Err(t!("Thư mục đích bị thay bằng file", "File replaced target folder").into());
    }
    if !final_st.final_path.eq_ignore_ascii_case(&clean) {
        return Err(t!("Đường dẫn đích đã bị chuyển hướng", "Target redirected").into());
    }
    Ok((final_h, final_st))
}

fn copy_zone_identifier(src_bytes: &[u8], dest_path: &Path) -> io::Result<()> {
    if src_bytes.is_empty() {
        return Ok(());
    }
    let mut stream = to_extended(dest_path).into_os_string();
    stream.push(":Zone.Identifier");
    let mut file = File::create_new(stream)?;
    file.write_all(src_bytes)?;
    file.sync_all()
}

fn ft_to_i64(ft: windows::Win32::Foundation::FILETIME) -> i64 {
    ((u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime)) as i64
}

fn apply_basic_info(f: &File, src_stat: &FileStat) {
    let info = FILE_BASIC_INFO {
        CreationTime: ft_to_i64(src_stat.created_ft),
        LastAccessTime: ft_to_i64(src_stat.accessed_ft),
        LastWriteTime: ft_to_i64(src_stat.modified_ft),
        ChangeTime: 0,
        FileAttributes: if src_stat.is_readonly() { FILE_ATTRIBUTE_READONLY.0 } else { 0 },
    };
    // SAFETY: `f` đang mở quyền `FILE_WRITE_ATTRIBUTES`, `info` sống suốt lời gọi `SetFileInformationByHandle`.
    unsafe {
        let _ = SetFileInformationByHandle(
            HANDLE(f.as_raw_handle()),
            FileBasicInfo,
            (&raw const info).cast(),
            size_of_val(&info) as u32,
        );
    }
}

/// Chép khác ổ an toàn qua handle: khoá đọc nguồn, chặn luồng phụ NTFS lạ, tạo tệp tạm độc quyền,
/// ghi sổ đích + ID trước khi xoá nguồn, và chỉ dọn/hoàn tác bằng chính handle đã giữ.
#[allow(clippy::too_many_arguments)]
fn move_cross_drive(
    src_path: &Path,
    src_handle: &File,
    src_stat: &FileStat,
    dest_dir: &Path,
    dest_dir_handle: &File,
    dest_leaf: &str,
    orig_leaf: &str,
    allow_rename_on_collision: bool,
    mut jw: Option<&mut JournalWriter>,
    opts: ExecOpts<'_>,
) -> Result<(String, FileId), io::Error> {
    if src_stat.is_dir() {
        return Err(io::Error::other(t!("Không hỗ trợ chép thư mục khác ổ đĩa", "Cannot copy folders across drives")));
    }
    let zone = if check_cross_drive_streams(src_handle)? {
        read_zone_bytes(src_path).ok_or_else(|| io::Error::other(t!("Không đọc được Zone.Identifier", "Cannot read Zone.Identifier")))?
    } else { vec![] };

    let actual_dest_dir = final_path_of(dest_dir_handle)?;
    let expected_dest_dir = normalize_path(&strip_extended(dest_dir));
    if !actual_dest_dir.eq_ignore_ascii_case(&expected_dest_dir) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            t!("Thư mục đích đã bị đổi tên hoặc thay thế", "Target folder renamed or replaced"),
        ));
    }

    // Tạo mới file tạm độc quyền (không bao giờ xoá file trùng tên đã có từ trước).
    let mut created: Option<(PathBuf, File)> = None;
    for _ in 0..64 {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!("{TEMP_PREFIX}{}-{seq}.tmp", std::process::id());
        let candidate = Path::new(&actual_dest_dir).join(&tmp_name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .access_mode(
                GENERIC_READ.0 | GENERIC_WRITE.0 | DELETE.0 | FILE_WRITE_ATTRIBUTES.0 | SYNCHRONIZE.0,
            )
            .share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(to_extended(&candidate))
        {
            Ok(f) => {
                created = Some((candidate, f));
                break;
            }
            Err(e) if is_exists_err(&e) => continue,
            Err(e) => return Err(e),
        }
    }
    let Some((tmp_path, mut tmp_file)) = created else {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            t!("Không tạo được tệp tạm duy nhất ở đích", "No unique temporary target file"),
        ));
    };

    let res = (|| -> io::Result<(String, FileId)> {
        let tmp_stat = file_info(&tmp_file)?;
        if is_reparse(tmp_stat.attrs) || tmp_stat.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                t!("Tệp tạm vừa tạo không hợp lệ", "Invalid temporary file"),
            ));
        }
        let tmp_id = tmp_stat.file_id;
        if let Some(w) = jw.as_deref_mut() {
            w.record_temp(&normalize_path(&strip_extended(&tmp_path)), tmp_id)?;
        }

        // Chép trực tiếp từ chính `src_handle` đã khoá không chia sẻ ghi/xoá (không mở lại theo đường dẫn).
        let mut buf = [0u8; 64 * 1024];
        let mut total = 0u64;
        loop {
            opts.check_stop()?;
            let n = src_handle.seek_read(&mut buf, total)?;
            if n == 0 {
                break;
            }
            if let Some(limit) = opts.max_copy_bytes
                && total.saturating_add(n as u64) > limit
            {
                return Err(io::Error::from_raw_os_error(ERROR_DISK_FULL.0 as i32));
            }
            tmp_file.write_all(&buf[..n])?;
            #[cfg(test)]
            if let Some(on_chunk) = opts.on_chunk {
                on_chunk();
            }
            total = total.saturating_add(n as u64);
        }

        let now_src = file_info(src_handle)?;
        if total != src_stat.size
            || now_src.size != src_stat.size
            || now_src.modified != src_stat.modified
            || now_src.file_id != src_stat.file_id
        {
            return Err(io::Error::other(t!("File thay đổi trong lúc sao chép", "File changed during copy")));
        }

        flush_file(&mut tmp_file)?;
        copy_zone_identifier(&zone, &tmp_path)?;
        opts.check_stop()?;
        apply_basic_info(&tmp_file, src_stat);

        // Đổi tên trực tiếp bằng chính `tmp_file` đang giữ độc quyền (không đóng rồi mở lại).
        let (stem, ext) = split_ext(orig_leaf);
        let mut chosen = dest_leaf.to_string();
        let mut n = 1usize;
        loop {
            match rename_by_handle(&tmp_file, dest_dir, dest_dir_handle, &chosen) {
                Ok(()) => break,
                Err(e) if is_exists_err(&e) && allow_rename_on_collision && n < 10_000 => {
                    n += 1;
                    chosen = format!("{stem} {n}{ext}");
                }
                Err(e) => return Err(e),
            }
        }

        // Xác minh danh tính bản sao sau khi đổi tên trước khi ghi sổ và xoá nguồn.
        let after_rename = file_info(&tmp_file)?;
        if after_rename.file_id != tmp_id {
            return Err(io::Error::other(t!("Danh tính bản sao thay đổi bất thường", "Copy identity changed")));
        }

        // Ghi bền vững vị trí và ID đích thực vào sổ TRƯỚC KHI xoá nguồn để mất điện vẫn còn đường hoàn tác.
        if let Some(w) = jw.as_deref_mut() {
            let actual_to = format!("{actual_dest_dir}\\{chosen}");
            let rec = MoveRecord {
                from: normalize_path(&strip_extended(src_path)),
                to: actual_to,
                trash: false,
                trashed: String::new(),
                is_dir: false,
                size: src_stat.size,
                modified: src_stat.modified,
                file_id: tmp_id,
                undone: false,
            };
            w.prepare(&rec)?;
        }

        // Xoá nguồn bằng handle; nếu lỗi thì hoàn tác bản sao bằng CHÍNH `tmp_file` (không xoá theo tên đường dẫn).
        opts.check_stop()?;
        delete_by_handle(src_handle)?;
        Ok((chosen, tmp_id))
    })();

    if res.is_err() {
        let _ = delete_by_handle(&tmp_file);
    }
    drop(tmp_file);
    res
}

struct OpenedMember<'a> {
    item: &'a PlanItem,
    handle: File,
    stat: FileStat,
}

fn verify_and_open_item<'a>(item: &'a PlanItem) -> Result<OpenedMember<'a>, String> {
    let from = Path::new(&item.from);
    // File thường: mở đọc + xoá và KHÔNG chia sẻ ghi/xoá (`FILE_SHARE_READ`) để chặn app khác sửa trong suốt giao dịch.
    let (access, share) = if item.is_dir {
        (DELETE.0 | FILE_READ_ATTRIBUTES.0 | SYNCHRONIZE.0, SHARE_PIN)
    } else {
        (
            FILE_READ_DATA.0 | FILE_READ_ATTRIBUTES.0 | DELETE.0 | SYNCHRONIZE.0,
            FILE_SHARE_READ.0,
        )
    };
    let h = open_no_follow(from, access, share)
        .map_err(|_| t!("File đang được chương trình khác mở hoặc không truy cập được", "File in use or inaccessible").to_string())?;
    let st = file_info(&h).map_err(|e| tf!("Không đọc được thông tin file: {e}", "Cannot read file details: {e}"))?;
    if is_reparse(st.attrs) {
        return Err(t!("File là liên kết hoặc reparse point", "Link or reparse point").into());
    }
    if st.file_id != item.file_id {
        return Err(t!("File đã bị thay thế sau khi xem trước", "File replaced since preview").into());
    }
    if !item.is_dir && (st.size != item.size || st.modified != item.modified) {
        return Err(t!("File đã thay đổi sau khi xem trước", "File changed since preview").into());
    }
    if !st.final_path.eq_ignore_ascii_case(&normalize_path(&item.from)) {
        return Err(t!("Đường dẫn file đã thay đổi sau khi xem trước", "File path changed since preview").into());
    }
    Ok(OpenedMember { item, handle: h, stat: st })
}

fn leaf_name(path: &str) -> &str {
    path.rsplit_once(['\\', '/']).map_or(path, |(_, name)| name)
}

fn parent_dir(path: &str) -> Option<&str> {
    path.rsplit_once(['\\', '/']).map(|(dir, _)| dir)
}

/// Thực thi kế hoạch cho các mục được chọn. Ghi sổ trước khi chuyển file đầu tiên, Thùng rác chạy sau cùng.
pub(crate) fn execute_plan(
    plan: &Plan,
    selected_ids: &[String],
    auto: bool,
    store: &JournalStore,
    trash: &dyn Trash,
    opts: ExecOpts<'_>,
) -> Result<HistoryEntry, String> {
    let selected: HashSet<&str> = selected_ids.iter().map(String::as_str).collect();
    let chosen: Vec<&PlanItem> = plan.items.iter().filter(|i| selected.contains(i.id.as_str())).collect();

    let at = now_unix();
    let run_id = store.new_run_id(at);
    let planned: Vec<PlannedMove> = chosen
        .iter()
        .map(|i| PlannedMove {
            from: i.from.clone(),
            to: i.to.clone(),
            trash: i.trash,
            is_dir: i.is_dir,
            size: i.size,
            modified: i.modified,
            file_id: i.file_id,
        })
        .collect();

    let mut jw = JournalWriter::create(&store.dir, &run_id, &plan.folder, at, auto, None, planned)
        .map_err(|e| tf!("Không ghi được sổ giao dịch: {e}", "Cannot write journal: {e}"))?;

    // Gom theo nhóm file đi chung (file chính đứng đầu) và tách riêng nhóm vào Thùng rác để chạy sau cùng.
    let mut regular_groups: Vec<Vec<&PlanItem>> = Vec::new();
    let mut trash_groups: Vec<Vec<&PlanItem>> = Vec::new();
    let mut group_pos: HashMap<&str, (bool, usize)> = HashMap::new();

    for item in chosen {
        let lead = item.leader.as_deref().unwrap_or(&item.source);
        if let Some(&(is_trash, idx)) = group_pos.get(lead) {
            let list = if is_trash { &mut trash_groups[idx] } else { &mut regular_groups[idx] };
            if item.leader.is_none() {
                list.insert(0, item);
            } else {
                list.push(item);
            }
        } else if item.trash {
            let idx = trash_groups.len();
            trash_groups.push(vec![item]);
            group_pos.insert(lead, (true, idx));
        } else {
            let idx = regular_groups.len();
            regular_groups.push(vec![item]);
            group_pos.insert(lead, (false, idx));
        }
    }

    let mut moves = Vec::new();
    let mut created_dirs: Vec<(String, Option<FileId>)> = Vec::new();
    let mut skipped = Vec::new();
    let mut dest_cache: HashMap<String, (File, FileStat)> = HashMap::new();

    // 1. Chuyển các nhóm file thường trước.
    for group in regular_groups {
        if opts.stopped() {
            break;
        }
        // Kiểm tra và mở handle cho TẤT CẢ file trong nhóm đi chung trước khi chuyển bất kỳ file nào.
        let mut opened = Vec::with_capacity(group.len());
        let mut group_err: Option<String> = None;
        for item in &group {
            match verify_and_open_item(item) {
                Ok(m) => opened.push(m),
                Err(why) => {
                    group_err = Some(why);
                    break;
                }
            }
        }
        if let Some(reason) = group_err {
            drop(opened);
            for item in group {
                let s = Skipped { name: item.source.clone(), reason: reason.clone() };
                jw.record_skip(&s).map_err(|e| tf!("Lỗi ghi sổ: {e}", "Log error: {e}"))?;
                skipped.push(s);
            }
            continue;
        }

        let Some(dest_dir_str) = parent_dir(&group[0].to) else {
            for item in group {
                let s = Skipped { name: item.source.clone(), reason: t!("Đường dẫn đích không hợp lệ", "Invalid target path").into() };
                jw.record_skip(&s).map_err(|e| tf!("Lỗi ghi sổ: {e}", "Log error: {e}"))?;
                skipped.push(s);
            }
            continue;
        };
        let dest_key = dest_dir_str.to_lowercase();
        if !dest_cache.contains_key(&dest_key) {
            match ensure_safe_dir(Path::new(dest_dir_str), &mut created_dirs, Some(&mut jw)) {
                Ok(pair) => {
                    dest_cache.insert(dest_key.clone(), pair);
                }
                Err(reason) => {
                    drop(opened);
                    for item in group {
                        let s = Skipped { name: item.source.clone(), reason: reason.clone() };
                        jw.record_skip(&s).map_err(|e| tf!("Lỗi ghi sổ: {e}", "Log error: {e}"))?;
                        skipped.push(s);
                    }
                    continue;
                }
            }
        }
        let (dest_handle, dest_stat) = &dest_cache[&dest_key];

        // Dùng tên gốc của file chính để nếu phát sinh trùng tên lúc chạy sẽ tăng thành `tên 3.pdf` thay vì `tên 2 2.pdf`.
        let lead_src = opened[0].item.source.as_str();
        let (lead_stem, lead_ext) = if opened[0].item.is_dir {
            (lead_src, "")
        } else {
            split_ext(lead_src)
        };
        let endings: Vec<String> = opened
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let src_name = m.item.source.as_str();
                if i == 0 {
                    lead_ext.to_string()
                } else {
                    ending_after(lead_src, src_name)
                        .unwrap_or_else(|| split_ext(src_name).1)
                        .to_string()
                }
            })
            .collect();

        let cross_drive = opts.force_cross_drive
            || opened.iter().any(|m| m.stat.file_id.volume != dest_stat.file_id.volume);

        if cross_drive {
            if opened.len() > 1 {
                let reason = t!("Bỏ qua nhóm nhiều file vì không thể chuyển nguyên nhóm khác ổ", "Skipped group. Cannot move it across drives").to_string();
                drop(opened);
                for item in group {
                    let s = Skipped { name: item.source.clone(), reason: reason.clone() };
                    jw.record_skip(&s).map_err(|e| tf!("Lỗi ghi sổ: {e}", "Log error: {e}"))?;
                    skipped.push(s);
                }
                continue;
            }

            // Chép khác ổ từng file trong nhóm; `move_cross_drive` ghi sổ bền vững vị trí và ID đích trước khi xoá nguồn.
            let mut moved_group: Vec<MoveRecord> = Vec::new();
            let mut fail_reason: Option<String> = None;
            for m in &opened {
                if opts.stopped() {
                    fail_reason = Some(t!("Đã dừng tự xếp", "Auto-sort stopped").into());
                    break;
                }
                let leaf = leaf_name(&m.item.to);
                match move_cross_drive(
                    Path::new(&m.item.from),
                    &m.handle,
                    &m.stat,
                    Path::new(dest_dir_str),
                    dest_handle,
                    leaf,
                    &m.item.source,
                    true,
                    Some(&mut jw),
                    opts,
                ) {
                    Ok((chosen_leaf, new_id)) => {
                        let actual_to = format!("{dest_dir_str}\\{chosen_leaf}");
                        let rec = MoveRecord {
                            from: m.item.from.clone(),
                            to: actual_to,
                            trash: false,
                            trashed: String::new(),
                            is_dir: m.item.is_dir,
                            size: m.stat.size,
                            modified: m.stat.modified,
                            file_id: new_id,
                            undone: false,
                        };
                        jw.record_done(&rec).map_err(|e| tf!("Lỗi ghi sổ: {e}", "Log error: {e}"))?;
                        moved_group.push(rec);
                    }
                    Err(e) => {
                        fail_reason = Some(tf!("Không chuyển được sang ổ khác: {e}", "Cannot move across drives: {e}"));
                        break;
                    }
                }
            }
            drop(opened);
            if let Some(reason) = fail_reason {
                for item in group.iter().filter(|i| moved_group.iter().all(|m| m.from != i.from)) {
                    let s = Skipped { name: item.source.clone(), reason: reason.clone() };
                    jw.record_skip(&s).map_err(|e| tf!("Lỗi ghi sổ: {e}", "Log error: {e}"))?;
                    skipped.push(s);
                }
            }
            moves.extend(moved_group);
            continue;
        }

        // Cùng ổ đĩa: đổi tên nguyên tử bằng `FileRenameInfoEx`.
        let mut suffix = 1usize;
        let mut final_names: Vec<String> = opened.iter().map(|m| leaf_name(&m.item.to).to_string()).collect();
        let mut moved_indices: Vec<(usize, String)> = Vec::new();
        let mut stranded_records: Vec<MoveRecord> = Vec::new();
        let mut group_failed: Option<String> = None;

        'attempt: loop {
            moved_indices.clear();
            let mut collision = false;
            for (i, m) in opened.iter().enumerate() {
                if opts.stopped() {
                    group_failed = Some(t!("Đã dừng tự xếp", "Auto-sort stopped").into());
                    break;
                }
                if final_names[i] != leaf_name(&m.item.to) {
                    jw.prepare(&MoveRecord {
                        from: m.item.from.clone(), to: format!("{dest_dir_str}\\{}", final_names[i]),
                        trash: false, trashed: String::new(), is_dir: m.item.is_dir, size: m.stat.size,
                        modified: m.stat.modified, file_id: m.stat.file_id, undone: false,
                    }).map_err(|e| tf!("Lỗi ghi sổ: {e}", "Log error: {e}"))?;
                }
                match rename_by_handle(&m.handle, Path::new(dest_dir_str), dest_handle, &final_names[i]) {
                    Ok(()) => moved_indices.push((i, final_names[i].clone())),
                    Err(e) if is_exists_err(&e) => {
                        collision = true;
                        break;
                    }
                    Err(e) if is_cross_device_err(&e) => {
                        group_failed = Some(tf!("Không thể đổi tên qua ổ đĩa khác: {e}", "Cannot rename across drives: {e}"));
                        break;
                    }
                    Err(e) => {
                        group_failed = Some(tf!("Không chuyển được file: {e}", "Cannot move file: {e}"));
                        break;
                    }
                }
            }
            if !collision && group_failed.is_none() {
                break 'attempt;
            }
            // Trả các thành viên đã đổi tên trong cùng nhóm về chỗ cũ; nếu trả lại lỗi thì phải ghi nhận vị trí thực ở đích.
            let src_dir_res = open_no_follow(Path::new(&plan.folder), FILE_READ_ATTRIBUTES.0, SHARE_PIN);
            let mut rollback_failed = false;
            for &(idx, ref dest_leaf) in moved_indices.iter().rev() {
                let reverted = match &src_dir_res {
                    Ok(src_dir_h) => rename_by_handle(
                        &opened[idx].handle,
                        Path::new(&plan.folder),
                        src_dir_h,
                        &opened[idx].item.source,
                    )
                    .is_ok(),
                    Err(_) => false,
                };
                if !reverted {
                    rollback_failed = true;
                    let m = &opened[idx];
                    stranded_records.push(MoveRecord {
                        from: m.item.from.clone(),
                        to: format!("{dest_dir_str}\\{dest_leaf}"),
                        trash: false,
                        trashed: String::new(),
                        is_dir: m.item.is_dir,
                        size: m.stat.size,
                        modified: m.stat.modified,
                        file_id: m.stat.file_id,
                        undone: false,
                    });
                }
            }
            if rollback_failed {
                group_failed = Some(t!("Trùng tên ở đích và không trả lại được thành viên đã chuyển", "Name conflict. Cannot restore moved file").into());
                break 'attempt;
            }
            if group_failed.is_some() {
                break 'attempt;
            }
            suffix += 1;
            if suffix >= 10_000 {
                group_failed = Some(t!("Quá nhiều file trùng tên ở đích", "Too many name conflicts").into());
                break 'attempt;
            }
            final_names = endings
                .iter()
                .map(|end| format!("{lead_stem} {suffix}{end}"))
                .collect();
        }

        if let Some(reason) = group_failed {
            drop(opened);
            for rec in stranded_records {
                jw.record_done(&rec)
                    .map_err(|e| tf!("Lỗi ghi sổ giao dịch, dừng để giữ đường hoàn tác: {e}", "Journal error. Stopped to preserve undo: {e}"))?;
                moves.push(rec);
            }
            for item in group.iter().filter(|i| moves.iter().all(|m| m.from != i.from)) {
                let s = Skipped { name: item.source.clone(), reason: reason.clone() };
                jw.record_skip(&s).map_err(|e| tf!("Lỗi ghi sổ: {e}", "Log error: {e}"))?;
                skipped.push(s);
            }
        } else {
            let mut records = Vec::with_capacity(opened.len());
            for (m, dest_leaf) in opened.iter().zip(final_names) {
                let actual_to = format!("{dest_dir_str}\\{dest_leaf}");
                records.push(MoveRecord {
                    from: m.item.from.clone(),
                    to: actual_to,
                    trash: false,
                    trashed: String::new(),
                    is_dir: m.item.is_dir,
                    size: m.stat.size,
                    modified: m.stat.modified,
                    file_id: m.stat.file_id,
                    undone: false,
                });
            }
            drop(opened);
            for rec in records {
                jw.record_done(&rec)
                    .map_err(|e| tf!("Lỗi ghi sổ giao dịch, dừng để giữ đường hoàn tác: {e}", "Journal error. Stopped to preserve undo: {e}"))?;
                moves.push(rec);
            }
        }
    }

    // Thả handle thư mục đích để không giữ chân thư mục nếu cần dọn thư mục rỗng.
    drop(dest_cache);

    // 2. Thùng rác chạy SAU CÙNG. Không bao giờ tự đưa thư mục vào Thùng rác, giữ handle tới sát thao tác.
    for group in trash_groups {
        if opts.stopped() {
            break;
        }
        if group.iter().any(|i| i.is_dir) {
            for item in group {
                if item.is_dir {
                    let s = Skipped {
                        name: item.source.clone(),
                        reason: t!("Không tự đưa thư mục vào Thùng rác", "Cannot auto-delete folders").into(),
                    };
                    jw.record_skip(&s).map_err(|e| tf!("Lỗi ghi sổ: {e}", "Log error: {e}"))?;
                    skipped.push(s);
                }
            }
            continue;
        }
        let mut opened = Vec::with_capacity(group.len());
        let mut group_err = None;
        for item in &group {
            match verify_and_open_item(item) {
                Ok(m) => opened.push(m),
                Err(why) => {
                    group_err = Some(why);
                    break;
                }
            }
        }
        if let Some(reason) = group_err {
            drop(opened);
            for item in group {
                let s = Skipped { name: item.source.clone(), reason: reason.clone() };
                jw.record_skip(&s).map_err(|e| tf!("Lỗi ghi sổ: {e}", "Log error: {e}"))?;
                skipped.push(s);
            }
            continue;
        }
        // Giữ nguyên handle của các file còn lại trong nhóm, chỉ thả từng handle ngay sau khi xác minh sát thao tác.
        for m in opened {
            if opts.stopped() {
                break;
            }
            let item = m.item;
            let st = m.stat;
            let still_same = file_info(&m.handle).is_ok_and(|now| {
                !is_reparse(now.attrs)
                    && now.file_id == item.file_id
                    && now.size == item.size
                    && now.modified == item.modified
                    && now.final_path.eq_ignore_ascii_case(&normalize_path(&item.from))
            });
            drop(m.handle);
            if !still_same {
                let s = Skipped {
                    name: item.source.clone(),
                    reason: t!("File đã thay đổi ngay trước khi đưa vào Thùng rác", "File changed before deletion").into(),
                };
                jw.record_skip(&s).map_err(|e| tf!("Lỗi ghi sổ: {e}", "Log error: {e}"))?;
                skipped.push(s);
                continue;
            }
            match trash.recycle(Path::new(&item.from), st.file_id) {
                Ok(trashed_path) => {
                    let trashed_str = trashed_path
                        .as_deref()
                        .map(|p| normalize_path(&strip_extended(p)))
                        .unwrap_or_default();
                    let new_id = (!trashed_str.is_empty())
                        .then(|| {
                            open_no_follow(Path::new(&trashed_str), FILE_READ_ATTRIBUTES.0, SHARE_ALL)
                                .and_then(|f| file_info(&f))
                                .ok()
                                .filter(|s| !is_reparse(s.attrs))
                                .map(|s| s.file_id)
                        })
                        .flatten();
                    if new_id != Some(st.file_id) {
                        return Err(t!("Không xác minh được file trong Thùng rác, giữ sổ dở dang", "Cannot verify recycled file. Journal left open").into());
                    }
                    let rec = MoveRecord {
                        from: item.from.clone(),
                        to: String::new(),
                        trash: true,
                        trashed: trashed_str.clone(),
                        is_dir: item.is_dir,
                        size: st.size,
                        modified: st.modified,
                        file_id: st.file_id,
                        undone: false,
                    };
                    jw.record_done(&rec)
                        .map_err(|e| tf!("Lỗi ghi sổ giao dịch, dừng để giữ đường hoàn tác: {e}", "Journal error. Stopped to preserve undo: {e}"))?;
                    moves.push(rec);
                }
                Err(e) => {
                    let s = Skipped {
                        name: item.source.clone(),
                        reason: tf!("Không chuyển được vào Thùng rác: {e}", "Cannot move to Recycle Bin: {e}"),
                    };
                    jw.record_skip(&s).map_err(|e| tf!("Lỗi ghi sổ: {e}", "Log error: {e}"))?;
                    skipped.push(s);
                }
            }
        }
    }

    // Xoá các thư mục mình vừa tạo (khớp FileId) nhưng cuối cùng rỗng.
    remove_empty_dirs_verified(&created_dirs);
    let surviving_dirs: Vec<String> = created_dirs
        .into_iter()
        .map(|(d, _)| d)
        .filter(|d| to_extended(Path::new(d)).exists())
        .collect();

    jw.commit(RunStatus::Done)
        .map_err(|e| tf!("Không chốt được sổ giao dịch: {e}", "Cannot close journal: {e}"))?;
    store.prune();

    Ok(HistoryEntry {
        id: run_id,
        folder: plan.folder.clone(),
        at,
        auto,
        undo_of: None,
        status: RunStatus::Done,
        moves,
        created_dirs: surviving_dirs,
        skipped,
    })
}

fn forget_recycle_meta(trashed: &Path) {
    if let Some(name) = trashed.file_name().and_then(|n| n.to_str())
        && let Some(rest) = name.strip_prefix("$R")
    {
        let _ = fs::remove_file(to_extended(&trashed.with_file_name(format!("$I{rest}"))));
    }
}

fn move_back_one(
    cur_path: &Path,
    orig_from: &Path,
    expected_id: FileId,
    is_trash: bool,
    is_dir: bool,
    opts: ExecOpts<'_>,
    jw: &mut JournalWriter,
) -> Result<MoveRecord, String> {
    let (access, share) = if is_dir {
        (DELETE.0 | FILE_READ_ATTRIBUTES.0 | SYNCHRONIZE.0, SHARE_PIN)
    } else {
        (
            FILE_READ_DATA.0 | FILE_READ_ATTRIBUTES.0 | DELETE.0 | SYNCHRONIZE.0,
            FILE_SHARE_READ.0,
        )
    };
    let h = open_no_follow(cur_path, access, share).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            user_moved_msg().to_string()
        } else {
            tf!("Không mở được file để hoàn tác: {e}", "Cannot open file for undo: {e}")
        }
    })?;
    let st = file_info(&h).map_err(|e| tf!("Không đọc được thông tin file: {e}", "Cannot read file details: {e}"))?;
    if is_reparse(st.attrs) {
        return Err(t!("File tại đích là liên kết, không hoàn tác", "Undo blocked. Target is a link").into());
    }
    if expected_id.index != 0 && st.file_id != expected_id {
        return Err(user_moved_msg().into());
    }
    if to_extended(orig_from).exists() {
        return Err(t!("Tên cũ đã có file khác, không ghi đè", "Original name taken. No overwrite").into());
    }
    let Some(parent) = orig_from.parent() else {
        return Err(t!("Đường dẫn cũ không hợp lệ", "Invalid original path").into());
    };
    let mut ignored_created = Vec::new();
    let (dest_h, dest_st) = ensure_safe_dir(parent, &mut ignored_created, None)?;
    let leaf = leaf_name(&orig_from.to_string_lossy()).to_string();

    let result_id = if opts.force_cross_drive || st.file_id.volume != dest_st.file_id.volume {
        // Cấm tự đánh số khi hoàn tác khác ổ: trùng tên gốc phải dừng và báo lỗi.
        let (_, new_id) =
            move_cross_drive(cur_path, &h, &st, parent, &dest_h, &leaf, &leaf, false, Some(jw), opts)
                .map_err(|e| {
                    if is_exists_err(&e) {
                        t!("Tên cũ đã có file khác, không ghi đè", "Original name taken. No overwrite").into()
                    } else {
                        tf!("Không đưa file về ổ cũ được: {e}", "Cannot restore drive: {e}")
                    }
                })?;
        new_id
    } else {
        rename_by_handle(&h, parent, &dest_h, &leaf).map_err(|e| {
            if is_exists_err(&e) {
                t!("Tên cũ đã có file khác, không ghi đè", "Original name taken. No overwrite").into()
            } else {
                tf!("Không đưa file về chỗ cũ được: {e}", "Cannot restore file: {e}")
            }
        })?;
        st.file_id
    };
    drop(h);
    if is_trash {
        forget_recycle_meta(cur_path);
    }
    Ok(MoveRecord {
        from: normalize_path(&strip_extended(cur_path)),
        to: normalize_path(&strip_extended(orig_from)),
        trash: false,
        trashed: String::new(),
        is_dir: st.is_dir(),
        size: st.size,
        modified: st.modified,
        file_id: result_id,
        undone: false,
    })
}

/// Chỉ xoá thư mục rỗng bằng handle khi khớp đúng `FileId` đã ghi trong sổ của chính lần xếp này.
fn remove_empty_dirs_verified(dirs: &[(String, Option<FileId>)]) {
    let mut sorted = dirs.to_vec();
    sorted.sort_by_key(|(d, _)| std::cmp::Reverse(d.len()));
    for (d, expected_id) in sorted {
        let Ok(h) = open_no_follow(Path::new(&d), FILE_READ_ATTRIBUTES.0 | DELETE.0, 0) else {
            continue;
        };
        let Ok(st) = file_info(&h) else {
            continue;
        };
        if is_reparse(st.attrs) || !st.is_dir() {
            continue;
        }
        if expected_id != Some(st.file_id)
        {
            continue;
        }
        let _ = delete_by_handle(&h);
    }
}

/// Chỉ xoá tệp tạm đã được chính giao dịch ghi vào sổ và khớp đúng `FileId` bằng handle.
fn clean_recorded_temps(temps: &[(String, FileId)]) {
    for (path, expected_id) in temps {
        let Ok(h) = open_no_follow(Path::new(path), FILE_READ_ATTRIBUTES.0 | DELETE.0, 0) else {
            continue;
        };
        let Ok(st) = file_info(&h) else {
            continue;
        };
        if is_reparse(st.attrs) || st.is_dir() || st.file_id != *expected_id {
            continue;
        }
        let _ = delete_by_handle(&h);
    }
}

/// Hoàn tác cả một lần xếp hoặc một file riêng lẻ (`only_to`).
pub(crate) fn execute_undo(
    run_id: &str,
    only_to: Option<&str>,
    store: &JournalStore,
    opts: ExecOpts<'_>,
) -> Result<HistoryEntry, String> {
    let orig = store
        .find(run_id)
        .ok_or_else(|| tf!("Không tìm thấy lần xếp {run_id}", "Sort {run_id} missing"))?;
    if orig.entry.status != RunStatus::Done {
        return Err(t!("Chỉ hoàn tác được lần xếp đã hoàn tất", "Only completed sorts can be undone").into());
    }

    let targets: Vec<&MoveRecord> = orig
        .entry
        .moves
        .iter()
        .filter(|m| !m.undone)
        .filter(|m| {
            only_to.is_none_or(|want| {
                m.to.eq_ignore_ascii_case(want)
                    || (!m.trashed.is_empty() && m.trashed.eq_ignore_ascii_case(want))
                    || m.from.eq_ignore_ascii_case(want)
            })
        })
        .collect();

    let at = now_unix();
    if targets.is_empty() {
        return Ok(HistoryEntry {
            id: store.new_run_id(at),
            folder: orig.entry.folder,
            at,
            auto: false,
            undo_of: Some(run_id.to_string()),
            status: RunStatus::Done,
            moves: vec![],
            created_dirs: vec![],
            skipped: vec![Skipped {
                name: orig.entry.id,
                reason: t!("Lần xếp này đã được hoàn tác", "Sort already undone").into(),
            }],
        });
    }

    let undo_id = store.new_run_id(at);
    let planned: Vec<PlannedMove> = targets
        .iter()
        .rev()
        .map(|m| PlannedMove {
            from: if m.trash { m.trashed.clone() } else { m.to.clone() },
            to: m.from.clone(),
            trash: false,
            is_dir: m.is_dir,
            size: m.size,
            modified: m.modified,
            file_id: m.file_id,
        })
        .collect();

    let mut jw = JournalWriter::create(
        &store.dir,
        &undo_id,
        &orig.entry.folder,
        at,
        false,
        Some(run_id.to_string()),
        planned,
    )
    .map_err(|e| tf!("Không ghi được sổ hoàn tác: {e}", "Cannot log undo: {e}"))?;

    let mut moves = Vec::new();
    let mut skipped = Vec::new();

    for m in targets.into_iter().rev() {
        let cur = if m.trash {
            if m.trashed.is_empty() {
                let s = Skipped {
                    name: leaf_name(&m.from).into(),
                    reason: t!("File nằm trong Thùng rác và không rõ đường dẫn khôi phục", "Unknown restore path for recycled file").into(),
                };
                jw.record_skip(&s).map_err(|e| tf!("Lỗi ghi sổ: {e}", "Log error: {e}"))?;
                skipped.push(s);
                continue;
            }
            m.trashed.as_str()
        } else {
            m.to.as_str()
        };

        match move_back_one(Path::new(cur), Path::new(&m.from), m.file_id, m.trash, m.is_dir, opts, &mut jw) {
            Ok(rec) => {
                jw.record_done(&rec)
                    .map_err(|e| tf!("Lỗi ghi sổ hoàn tác: {e}", "Undo log error: {e}"))?;
                moves.push(rec);
            }
            Err(reason) => {
                let s = Skipped { name: leaf_name(&m.from).into(), reason };
                jw.record_skip(&s).map_err(|e| tf!("Lỗi ghi sổ: {e}", "Log error: {e}"))?;
                skipped.push(s);
            }
        }
    }

    remove_empty_dirs_verified(&orig.created_dir_ids);

    jw.commit(RunStatus::Done)
        .map_err(|e| tf!("Không chốt được sổ hoàn tác: {e}", "Cannot close undo log: {e}"))?;
    store.prune();

    Ok(HistoryEntry {
        id: undo_id,
        folder: orig.entry.folder,
        at,
        auto: false,
        undo_of: Some(run_id.to_string()),
        status: RunStatus::Done,
        moves,
        created_dirs: vec![],
        skipped,
    })
}

/// Xử lý sổ dở dang lúc mở app: `rollback = true` ("Trả về chỗ cũ") hoặc `false` ("Để nguyên").
pub(crate) fn execute_recover(
    run_id: &str,
    rollback: bool,
    store: &JournalStore,
) -> Result<HistoryEntry, String> {
    let run = store
        .find(run_id)
        .ok_or_else(|| tf!("Không tìm thấy sổ dở dang {run_id}", "Open journal {run_id} missing"))?;
    if run.entry.status != RunStatus::Pending {
        return Ok(run.entry);
    }

    // Chỉ dọn đúng tệp tạm đã được chính giao dịch này ghi ID vào sổ (tuyệt đối không quét tiền tố).
    clean_recorded_temps(&run.temps);

    if !rollback {
        store
            .append_commit(&run.file_path, RunStatus::Dismissed)
            .map_err(|e| tf!("Không cập nhật được sổ: {e}", "Cannot update log: {e}"))?;
        store.prune();
        let mut entry = run.entry;
        entry.status = RunStatus::Dismissed;
        return Ok(entry);
    }

    let mut to_restore: Vec<(String, String, FileId, bool, bool)> = Vec::new();
    let mut seen_from: HashSet<String> = HashSet::new();
    let mut skipped: Vec<Skipped> = Vec::new();

    for m in run.entry.moves.iter().rev() {
        let cur = if m.trash { m.trashed.clone() } else { m.to.clone() };
        if seen_from.insert(m.from.to_lowercase()) {
            if cur.is_empty() {
                skipped.push(Skipped {
                    name: leaf_name(&m.from).into(),
                    reason: t!("Không rõ đường dẫn khôi phục trong Thùng rác", "Unknown Recycle Bin restore path").into(),
                });
            } else {
                to_restore.push((cur, m.from.clone(), m.file_id, m.trash, m.is_dir));
            }
        }
    }
    for p in run.planned.iter().rev() {
        if !seen_from.insert(p.from.to_lowercase()) {
            continue;
        }
        // Nếu file gốc vẫn còn ở đúng chỗ cũ thì không cần khôi phục mục này.
        if let Ok(h) = open_no_follow(Path::new(&p.from), FILE_READ_ATTRIBUTES.0, SHARE_ALL)
            && let Ok(st) = file_info(&h)
            && !is_reparse(st.attrs)
            && (st.file_id == p.file_id || run.prepared.iter().any(|r|
                r.to.eq_ignore_ascii_case(&p.from) && r.file_id == st.file_id))
        {
            continue;
        }
        let prepared = run.prepared.iter().rev().find(|r| r.from.eq_ignore_ascii_case(&p.from));
        let (to, id) = prepared.map_or((&p.to, p.file_id), |r| (&r.to, r.file_id));
        if !p.trash
            && !to.is_empty()
            && let Ok(h) = open_no_follow(Path::new(to), FILE_READ_ATTRIBUTES.0, SHARE_ALL)
            && let Ok(st) = file_info(&h)
            && !is_reparse(st.attrs)
            && st.file_id == id
        {
            to_restore.push((to.clone(), p.from.clone(), id, false, p.is_dir));
        } else {
            // File đã rời chỗ cũ nhưng không đối soát được ở đích dự kiến: báo rõ và giữ Pending.
            skipped.push(Skipped {
                name: leaf_name(&p.from).into(),
                reason: tf!(
                    "Không đối soát được vị trí hiện tại (đích dự kiến: {})", "Cannot verify location (expected {})",
                    if p.trash { t!("Thùng rác", "Recycle bin") } else { to }
                ),
            });
        }
    }

    let mut jw = JournalWriter::append(&run.file_path).map_err(|e| tf!("Không mở được sổ: {e}", "Cannot open log: {e}"))?;
    let mut restored = Vec::new();
    for (cur, orig_from, fid, is_trash, is_dir) in to_restore {
        // Nếu đã được khôi phục trong lần chạy trước (đích không còn và gốc đã có đúng ID), bỏ qua.
        if !to_extended(Path::new(&cur)).exists()
            && let Ok(h) = open_no_follow(Path::new(&orig_from), FILE_READ_ATTRIBUTES.0, SHARE_ALL)
            && let Ok(st) = file_info(&h)
            && !is_reparse(st.attrs)
            && (st.file_id == fid || run.prepared.iter().any(|r|
                r.from.eq_ignore_ascii_case(&cur) && r.to.eq_ignore_ascii_case(&orig_from) && r.file_id == st.file_id))
        {
            continue;
        }
        match move_back_one(
            Path::new(&cur),
            Path::new(&orig_from),
            fid,
            is_trash,
            is_dir,
            ExecOpts::default(),
            &mut jw,
        ) {
            Ok(rec) => restored.push(rec),
            Err(reason) => {
                jw.check().map_err(|e| e.to_string())?;
                skipped.push(Skipped { name: leaf_name(&orig_from).into(), reason });
            }
        }
    }

    // Chỉ xoá thư mục rỗng có bản ghi `mkdir` và khớp `FileId` của chính lần xếp này.
    remove_empty_dirs_verified(&run.created_dir_ids);

    // Chỉ chốt `RolledBack` khi mọi mục đều đã đối soát và hoàn tác xong; còn mục lỗi thì giữ `Pending`.
    drop(jw);
    let final_status = if skipped.is_empty() {
        store
            .append_commit(&run.file_path, RunStatus::RolledBack)
            .map_err(|e| tf!("Không chốt được sổ khôi phục: {e}", "Cannot close recovery log: {e}"))?;
        store.prune();
        RunStatus::RolledBack
    } else {
        RunStatus::Pending
    };

    Ok(HistoryEntry {
        id: run.entry.id,
        folder: run.entry.folder,
        at: run.entry.at,
        auto: run.entry.auto,
        undo_of: run.entry.undo_of,
        status: final_status,
        moves: restored,
        created_dirs: vec![],
        skipped,
    })
}

#[test]
fn keep_directory_without_journal_id() {
    let dir = std::env::temp_dir().join(format!("pilune-no-id-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    remove_empty_dirs_verified(&[(dir.to_string_lossy().into_owned(), None)]);
    assert!(dir.is_dir());
    std::fs::remove_dir(dir).unwrap();
}
