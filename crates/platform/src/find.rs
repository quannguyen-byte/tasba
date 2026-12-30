//! Tìm file: chỉ mục tìm kiếm của Windows, `git ls-files` của từng repo, và danh sách mở gần đây.

use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::mem::{offset_of, size_of};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use pilune_core::data::{FileHit, FileKind, Repo, Unix};
use pilune_core::msg::{Emit, Event};
use pilune_core::search::{bare, typed};
use windows::Win32::Foundation::FILETIME;
use windows::Win32::Storage::FileSystem::{GetDriveTypeW, WIN32_FIND_DATAW};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree, IPersistFile, STGM_READ,
};
use windows::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows::Win32::System::Search::{
    DBACCESSOR_ROWDATA, DBBINDING, DBMEMOWNER_CLIENTOWNED, DBPART_STATUS, DBPART_VALUE,
    DBSTATUS_S_OK, DBSTATUS_S_TRUNCATED, DBTYPE_FILETIME, DBTYPE_WSTR, HACCESSOR, IAccessor,
    ICommandText, IDBCreateCommand, IDBCreateSession, IDBInitialize, IDataInitialize, IRowset,
    MSDAINITIALIZE,
};
use windows::Win32::System::WindowsProgramming::DRIVE_REMOTE;
use windows::Win32::UI::Shell::{
    FOLDERID_Recent, IShellLinkW, KF_FLAG_DEFAULT, SHGetKnownFolderPath, SLGP_RAWPATH, ShellLink,
};
use windows::core::{GUID, HSTRING, IUnknown, Interface, PCWSTR};

use crate::icons::ComGuard;
use crate::repos::{find_in_path, git_dir_of, run_hidden_with_timeout};

const INDEX_LIMIT: usize = 20;
const REPO_LIMIT: usize = 8;
const FIND_LIMIT: usize = 6;
const RECENT_LIMIT: usize = 8;
const RECENT_SCAN_CAP: usize = 96;
// Giữ danh mục khi gõ liên tiếp, cùng thời hạn 15 giây với icon của Start.
const FIND_IDLE: Duration = Duration::from_secs(15);
const GIT_LS_TIMEOUT: Duration = crate::repos::git_timeout(3);
const NET_PROBE_TIMEOUT: Duration = Duration::from_millis(150);
const FILETIME_UNIX_DIFF_SECS: u64 = 11_644_473_600;

/// `DBGUID_DEFAULT` theo `<oledbguid.h>` của Windows SDK.
const DBGUID_DEFAULT: GUID = GUID::from_u128(0xc8b521fb_5cf3_11ce_ade5_00aa0044773d);
const SEARCH_CONN_STR: &str =
    "Provider=Search.CollatorDSO;Extended Properties='Application=Windows';";

struct FindReq {
    ticket: u64,
    seq: u32,
    query: String,
    repos: Vec<Repo>,
}

#[derive(Default)]
struct Pending {
    find: Option<FindReq>,
    recent: Option<Vec<Repo>>,
    stop: bool,
    worker: Option<JoinHandle<()>>,
    backend: Backend,
    recent_map: HashMap<String, Unix>,
}

struct Shared {
    latest_gen: AtomicU64,
    pending: Mutex<Pending>,
    wake: Condvar,
}

pub struct Finder {
    shared: Arc<Shared>,
    emit: Emit,
    idle: Duration,
}

#[cfg(test)]
type MockSearch = Box<
    dyn FnMut(&str, &[Repo], &HashMap<String, Unix>, &dyn Fn() -> bool) -> Vec<FileHit> + Send,
>;

#[derive(Default)]
enum Backend {
    #[default]
    Real,
    #[cfg(test)]
    Mock(MockSearch),
}

impl Finder {
    pub fn start(emit: Emit) -> Self {
        Self::start_with(emit, Backend::Real)
    }

    fn start_with(emit: Emit, backend: Backend) -> Self {
        let shared = Arc::new(Shared {
            latest_gen: AtomicU64::new(0),
            pending: Mutex::new(Pending { backend, ..Default::default() }),
            wake: Condvar::new(),
        });
        Self { shared, emit, idle: FIND_IDLE }
    }

    fn wake(&self, p: &mut Pending) {
        if p.worker.is_some() {
            self.shared.wake.notify_one();
            return;
        }
        let shared = self.shared.clone();
        let emit = self.emit.clone();
        let idle = self.idle;
        p.worker = Some(thread::Builder::new()
            .name("find-files".into())
            .spawn(move || worker_loop(&shared, &emit, idle))
            .expect("không tạo được luồng tìm file"));
    }

    /// Tìm ở luồng riêng, gửi `Event::Files` cùng số `seq`. Có lần tìm mới thì bỏ lần đang chạy.
    pub fn find(&self, seq: u32, query: String, repos: Vec<Repo>) {
        let ticket = self.shared.latest_gen.fetch_add(1, Ordering::AcqRel) + 1;
        let mut p = self.shared.pending.lock().unwrap();
        p.find = Some(FindReq {
            ticket,
            seq,
            query,
            repos,
        });
        self.wake(&mut p);
    }

    /// Đọc danh sách mở gần đây của Windows, gửi `Event::Recent`.
    pub fn recent(&self, repos: Vec<Repo>) {
        let mut p = self.shared.pending.lock().unwrap();
        p.recent = Some(repos);
        self.wake(&mut p);
    }
}

impl Drop for Finder {
    fn drop(&mut self) {
        self.shared.latest_gen.fetch_add(1, Ordering::AcqRel);
        let worker = {
            let mut p = self.shared.pending.lock().unwrap();
            p.stop = true;
            p.find = None;
            p.recent = None;
            p.worker.take()
        };
        self.shared.wake.notify_one();
        if let Some(handle) = worker {
            let _ = handle.join();
        }
    }
}

fn worker_loop(shared: &Shared, emit: &Emit, idle: Duration) {
    let _com = ComGuard::init();
    let mut ole_db: Option<OleDbSearch> = None;
    let mut repo_cache: HashMap<String, CachedRepo> = HashMap::new();
    let (mut backend, mut recent_map) = {
        let mut p = shared.pending.lock().unwrap();
        (std::mem::take(&mut p.backend), std::mem::take(&mut p.recent_map))
    };

    loop {
        let (find_req, recent_repos) = {
            let p = shared.pending.lock().unwrap();
            let (mut p, _) = shared.wake.wait_timeout_while(p, idle, |p| {
                !p.stop && p.find.is_none() && p.recent.is_none()
            }).unwrap();
            if p.stop {
                return;
            }
            if p.find.is_none() && p.recent.is_none() {
                // Cùng khoá với wake để lệnh tới đúng hạn luôn có người nhận.
                // Chỉ giữ thứ tự file gần đây. Thả danh mục Git và OLE DB trên luồng này.
                p.backend = backend;
                p.recent_map = recent_map;
                p.worker = None;
                return;
            }
            // Ưu tiên tìm file hơn đọc gần đây để phản hồi gõ phím nhanh nhất.
            if let Some(req) = p.find.take() {
                (Some(req), None)
            } else {
                (None, p.recent.take())
            }
        };

        if let Some(req) = find_req {
            let stale = || shared.latest_gen.load(Ordering::Acquire) != req.ticket;
            if stale() {
                continue;
            }
            let hits = match &mut backend {
                Backend::Real => run_search(
                    &req.query,
                    &req.repos,
                    &mut ole_db,
                    &mut repo_cache,
                    &recent_map,
                    &stale,
                ),
                #[cfg(test)]
                Backend::Mock(f) => f(&req.query, &req.repos, &recent_map, &stale),
            };
            if !stale() {
                emit(Event::Files(req.seq, hits));
            }
        } else if let Some(repos) = recent_repos {
            let hits = recent_folder()
                .map(|dir| read_recent_in(&dir, &repos))
                .unwrap_or_default();
            recent_map.clear();
            for h in &hits {
                if let Some(ts) = h.used {
                    recent_map.insert(norm_key(&h.path), ts);
                }
            }
            emit(Event::Recent(hits));
        }
    }
}

fn run_search(
    query: &str,
    repos: &[Repo],
    ole_db: &mut Option<OleDbSearch>,
    repo_cache: &mut HashMap<String, CachedRepo>,
    recent_map: &HashMap<String, Unix>,
    stale: &dyn Fn() -> bool,
) -> Vec<FileHit> {
    let trimmed = query.trim();
    if trimmed.is_empty() || stale() {
        return Vec::new();
    }

    let index_hits = query_windows_index(ole_db, trimmed, repos, stale);
    if stale() {
        return Vec::new();
    }

    let repo_hits = search_repo_files(repos, trimmed, repo_cache, stale);
    if stale() {
        return Vec::new();
    }

    merge_and_rank(index_hits, repo_hits, recent_map, trimmed)
}

// ---- Chỉ mục Windows Search qua OLE DB (Search.CollatorDSO) ----

struct OleDbSearch {
    // Giữ sống kết nối dữ liệu trong suốt vòng đời phiên tạo lệnh.
    _db_init: IDBInitialize,
    create_cmd: IDBCreateCommand,
}

impl OleDbSearch {
    fn open() -> windows::core::Result<Self> {
        let init_str = HSTRING::from(SEARCH_CONN_STR);
        // SAFETY: COM STA đã khởi tạo trên luồng tìm file; mọi con trỏ giao diện tuân theo chuẩn OLE DB.
        unsafe {
            let data_init: IDataInitialize =
                CoCreateInstance(&MSDAINITIALIZE, None, CLSCTX_INPROC_SERVER)?;
            let mut ds: Option<IUnknown> = None;
            data_init.GetDataSource(
                None,
                CLSCTX_INPROC_SERVER.0,
                &init_str,
                &IDBInitialize::IID,
                &mut ds,
            )?;
            let db_init: IDBInitialize = ds
                .ok_or_else(|| windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL))?
                .cast()?;
            db_init.Initialize()?;
            let create_session: IDBCreateSession = db_init.cast()?;
            let session = create_session.CreateSession(None, &IDBCreateCommand::IID)?;
            let create_cmd: IDBCreateCommand = session.cast()?;
            Ok(Self {
                _db_init: db_init,
                create_cmd,
            })
        }
    }

    fn query(
        &self,
        sql: &str,
        repos: &[Repo],
        stale: &dyn Fn() -> bool,
    ) -> windows::core::Result<Vec<FileHit>> {
        let sql_w = HSTRING::from(sql);
        // SAFETY: Thực thi câu lệnh đọc trên Search.CollatorDSO với bộ đệm ClientOwned cố định và giải phóng đủ Accessor/Row.
        unsafe {
            let cmd_unk = self.create_cmd.CreateCommand(None, &ICommandText::IID)?;
            let cmd: ICommandText = cmd_unk.cast()?;
            cmd.SetCommandText(&DBGUID_DEFAULT, &sql_w)?;
            if stale() {
                return Ok(Vec::new());
            }
            let mut rowset_unk: Option<IUnknown> = None;
            cmd.Execute(None, &IRowset::IID, None, None, Some(&mut rowset_unk))?;
            let Some(unk) = rowset_unk else {
                return Ok(Vec::new());
            };
            let rowset: IRowset = unk.cast()?;
            let accessor: IAccessor = rowset.cast()?;
            let bindings = row_bindings();
            let mut haccessor = HACCESSOR::default();
            accessor.CreateAccessor(
                DBACCESSOR_ROWDATA.0 as u32,
                bindings.len(),
                bindings.as_ptr(),
                size_of::<RowBuf>(),
                &mut haccessor,
                None,
            )?;
            let _acc_guard = AccessorGuard {
                accessor: &accessor,
                handle: haccessor,
            };

            let mut out = Vec::with_capacity(INDEX_LIMIT);
            let mut row_handles = [0usize; INDEX_LIMIT];
            while out.len() < INDEX_LIMIT && !stale() {
                let want = (INDEX_LIMIT - out.len()) as isize;
                let mut obtained = 0usize;
                let mut rows_ptr = row_handles.as_mut_ptr();
                // Gọi thẳng vtable vì binding `GetNextRows` của crate windows ghép độ dài lát cắt vào `cRows`.
                let hr = (Interface::vtable(&rowset).GetNextRows)(
                    rowset.as_raw(),
                    0,
                    0,
                    want,
                    &mut obtained,
                    &mut rows_ptr,
                );
                if hr.is_err() || obtained == 0 {
                    break;
                }
                let _rows_guard = RowsGuard {
                    rowset: &rowset,
                    handles: &row_handles[..obtained],
                };
                for &hrow in &row_handles[..obtained] {
                    if stale() {
                        break;
                    }
                    let mut buf = RowBuf::default();
                    if rowset
                        .GetData(hrow, haccessor, (&raw mut buf).cast())
                        .is_err()
                    {
                        continue;
                    }
                    if let Some(hit) = row_to_file_hit(&buf, repos) {
                        out.push(hit);
                    }
                }
            }
            Ok(out)
        }
    }
}

struct AccessorGuard<'a> {
    accessor: &'a IAccessor,
    handle: HACCESSOR,
}

impl Drop for AccessorGuard<'_> {
    fn drop(&mut self) {
        // SAFETY: `handle` được tạo bởi `CreateAccessor` trên cùng `accessor`.
        unsafe {
            let _ = self.accessor.ReleaseAccessor(self.handle, None);
        }
    }
}

struct RowsGuard<'a> {
    rowset: &'a IRowset,
    handles: &'a [usize],
}

impl Drop for RowsGuard<'_> {
    fn drop(&mut self) {
        // SAFETY: `handles` là các HROW do `GetNextRows` trả về trên cùng `rowset`.
        unsafe {
            let _ = self.rowset.ReleaseRows(
                self.handles.len(),
                self.handles.as_ptr(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
        }
    }
}

#[repr(C)]
struct RowBuf {
    path_status: u32,
    path: [u16; 1024],
    name_status: u32,
    name: [u16; 260],
    date_status: u32,
    date: FILETIME,
    item_type_status: u32,
    item_type: [u16; 64],
}

impl Default for RowBuf {
    fn default() -> Self {
        Self {
            path_status: 0,
            path: [0; 1024],
            name_status: 0,
            name: [0; 260],
            date_status: 0,
            date: FILETIME::default(),
            item_type_status: 0,
            item_type: [0; 64],
        }
    }
}

fn binding(ordinal: usize, ob_status: usize, ob_value: usize, max_len: usize, wtype: u16) -> DBBINDING {
    DBBINDING {
        iOrdinal: ordinal,
        obStatus: ob_status,
        obValue: ob_value,
        dwPart: (DBPART_VALUE.0 | DBPART_STATUS.0) as u32,
        dwMemOwner: DBMEMOWNER_CLIENTOWNED.0 as u32,
        cbMaxLen: max_len,
        wType: wtype,
        ..Default::default()
    }
}

fn row_bindings() -> [DBBINDING; 4] {
    [
        binding(
            1,
            offset_of!(RowBuf, path_status),
            offset_of!(RowBuf, path),
            size_of::<[u16; 1024]>(),
            DBTYPE_WSTR.0 as u16,
        ),
        binding(
            2,
            offset_of!(RowBuf, name_status),
            offset_of!(RowBuf, name),
            size_of::<[u16; 260]>(),
            DBTYPE_WSTR.0 as u16,
        ),
        binding(
            3,
            offset_of!(RowBuf, date_status),
            offset_of!(RowBuf, date),
            size_of::<FILETIME>(),
            DBTYPE_FILETIME.0 as u16,
        ),
        binding(
            4,
            offset_of!(RowBuf, item_type_status),
            offset_of!(RowBuf, item_type),
            size_of::<[u16; 64]>(),
            DBTYPE_WSTR.0 as u16,
        ),
    ]
}

fn wide_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn filetime_to_unix(ft: FILETIME) -> Option<Unix> {
    let ticks = (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime);
    let secs = ticks / 10_000_000;
    secs.checked_sub(FILETIME_UNIX_DIFF_SECS).map(|s| s as Unix)
}

fn row_to_file_hit(buf: &RowBuf, repos: &[Repo]) -> Option<FileHit> {
    if buf.path_status != DBSTATUS_S_OK.0 as u32 {
        return None;
    }
    let path_str = wide_to_string(&buf.path);
    if path_str.is_empty() || !is_local_windows_path(&path_str) {
        return None;
    }
    let path = Path::new(&path_str);
    if network_root(&path_str).is_none() && !path.exists() {
        return None;
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            (buf.name_status == DBSTATUS_S_OK.0 as u32
                || buf.name_status == DBSTATUS_S_TRUNCATED.0 as u32)
                .then(|| wide_to_string(&buf.name))
                .filter(|s| !s.is_empty())
        })?;

    let used = (buf.date_status == DBSTATUS_S_OK.0 as u32)
        .then(|| filetime_to_unix(buf.date))
        .flatten();
    let is_dir = (buf.item_type_status == DBSTATUS_S_OK.0 as u32
        || buf.item_type_status == DBSTATUS_S_TRUNCATED.0 as u32)
        && wide_to_string(&buf.item_type).eq_ignore_ascii_case("Directory");

    Some(FileHit {
        folder: repo_folder_name(path, repos),
        kind: classify_kind(path, is_dir),
        path: path_str,
        name,
        used,
    })
}

fn query_windows_index(
    ole_db: &mut Option<OleDbSearch>,
    query: &str,
    repos: &[Repo],
    stale: &dyn Fn() -> bool,
) -> Vec<FileHit> {
    let sql = build_search_sql(query);
    if sql.is_empty() {
        return Vec::new();
    }
    if ole_db.is_none() {
        *ole_db = OleDbSearch::open().ok();
    }
    let Some(conn) = ole_db.as_ref() else {
        return Vec::new();
    };
    match conn.query(&sql, repos, stale) {
        Ok(hits) => hits,
        Err(_) => {
            // Dịch vụ tìm kiếm có thể vừa khởi động lại; thử mở lại một lần.
            *ole_db = OleDbSearch::open().ok();
            ole_db
                .as_ref()
                .and_then(|c| c.query(&sql, repos, stale).ok())
                .unwrap_or_default()
        }
    }
}

/// Thoát ký tự đặc biệt trong mẫu `LIKE` của Windows Search SQL (`'`, `[`, `%`, `_`).
fn escape_like(query: &str) -> String {
    let mut out = String::with_capacity(query.len() + 8);
    for c in query.chars() {
        if c == '\0' || c.is_control() {
            continue;
        }
        match c {
            '\'' => out.push_str("''"),
            '[' => out.push_str("[[]"),
            '%' => out.push_str("[%]"),
            '_' => out.push_str("[_]"),
            _ => out.push(c),
        }
    }
    out
}

fn build_search_sql(query: &str) -> String {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut terms = Vec::with_capacity(5);
    let mut seen = HashSet::new();
    let mut push_term = |t: String| {
        let escaped = escape_like(&t);
        if !escaped.is_empty() && seen.insert(escaped.to_lowercase()) {
            terms.push(escaped);
        }
    };
    push_term(trimmed.to_string());
    if !trimmed.is_ascii() {
        push_term(bare(trimmed));
        for way in typed(trimmed) {
            push_term(way);
        }
    }
    if terms.is_empty() {
        return String::new();
    }
    let predicate = if terms.len() == 1 {
        format!("System.ItemNameDisplay LIKE '%{}%'", terms[0])
    } else {
        let parts: Vec<String> = terms
            .iter()
            .map(|t| format!("System.ItemNameDisplay LIKE '%{t}%'"))
            .collect();
        format!("({})", parts.join(" OR "))
    };
    format!(
        "SELECT TOP {INDEX_LIMIT} System.ItemPathDisplay, System.ItemNameDisplay, System.DateModified, System.ItemType \
         FROM SystemIndex WHERE scope='file:' AND {predicate} ORDER BY System.DateModified DESC"
    )
}

// ---- `git ls-files` cho 8 repo đầu, nhớ tới khi `.git/index` đổi ----

#[derive(Clone, Debug, PartialEq, Eq)]
struct IndexStamp {
    modified: Option<SystemTime>,
    len: u64,
}

struct CachedRepo {
    stamp: IndexStamp,
    // Hai dãy cùng thứ tự, phân cách bằng NUL như git ls-files -z.
    // Chỉ hai vùng nhớ cho cả kho thay vì ba String cho từng file.
    paths: String,
    bare_names: String,
}

fn index_stamp(repo: &Path) -> Option<IndexStamp> {
    let index = git_dir_of(repo)?.join("index");
    let meta = fs::metadata(index).ok()?;
    Some(IndexStamp {
        modified: meta.modified().ok(),
        len: meta.len(),
    })
}

fn list_repo_files(
    git_exe: &Path,
    repo: &Path,
    stamp: IndexStamp,
    stale: &dyn Fn() -> bool,
) -> Option<CachedRepo> {
    let raw = run_hidden_with_timeout(
        git_exe,
        &["-c", "core.quotepath=false", "ls-files", "-z"],
        Some(repo),
        &[("GIT_OPTIONAL_LOCKS", "0")],
        GIT_LS_TIMEOUT,
        Some(stale),
    )?;
    let mut paths = String::with_capacity(raw.len());
    let mut bare_names = String::new();
    for part in raw.split(|&b| b == 0).filter(|s| !s.is_empty()) {
        let rel = String::from_utf8_lossy(part).replace('/', "\\");
        let Some(name) = Path::new(&rel).file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        paths.push_str(&rel);
        paths.push('\0');
        bare_names.push_str(&bare(name));
        bare_names.push('\0');
    }
    bare_names.shrink_to_fit();
    Some(CachedRepo { stamp, paths, bare_names })
}

fn search_repo_files(
    repos: &[Repo],
    query: &str,
    cache: &mut HashMap<String, CachedRepo>,
    stale: &dyn Fn() -> bool,
) -> Vec<FileHit> {
    let Some(git) = find_in_path("git", &["exe"]) else {
        return Vec::new();
    };
    let ways = query_ways(query);
    if ways.is_empty() {
        return Vec::new();
    }

    let keep: HashSet<_> = repos.iter().take(REPO_LIMIT).map(|r| norm_key(&r.path)).collect();
    cache.retain(|k, _| keep.contains(k));
    let mut out = Vec::new();
    for repo in repos.iter().take(REPO_LIMIT) {
        if stale() {
            return Vec::new();
        }
        let repo_path = Path::new(&repo.path);
        if !repo_path.is_dir() {
            continue;
        }
        let key = norm_key(&repo.path);
        // Repo chưa có `.git/index` thì chưa có file nào được git theo dõi.
        let Some(stamp) = index_stamp(repo_path) else {
            continue;
        };
        let need_reload = cache.get(&key).is_none_or(|c| c.stamp != stamp);
        if need_reload {
            let Some(entry) = list_repo_files(&git, repo_path, stamp, stale) else {
                if stale() {
                    return Vec::new();
                }
                continue;
            };
            cache.insert(key.clone(), entry);
        }

        let Some(entry) = cache.get(&key) else {
            continue;
        };
        // Chỉ lấy tối đa 12 file khớp tốt nhất mỗi repo rồi mới đọc mtime trên đĩa.
        let mut matched = Vec::new();
        let paths = entry.paths.split_terminator('\0');
        for (rel, folded) in paths.zip(entry.bare_names.split_terminator('\0')) {
            if let Some(score) = match_bare(folded, &ways) {
                let name = rel.rsplit('\\').next().unwrap_or(rel);
                matched.push((score, rel, name));
            }
        }
        matched.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.2.len().cmp(&b.2.len())));
        // File đã xoá mà git còn theo dõi thì vẫn có trong danh sách, nên phải xem trên đĩa.
        let on_disk = matched.into_iter().filter_map(|(_, rel, name)| {
            let full = repo_path.join(rel);
            let meta = fs::metadata(&full).ok().filter(fs::Metadata::is_file)?;
            Some((name, full, meta))
        });
        for (name, full, meta) in on_disk.take(12) {
            if stale() {
                return Vec::new();
            }
            let used = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as Unix);
            let kind = classify_kind(&full, false);
            out.push(FileHit {
                path: full.to_string_lossy().into_owned(),
                name: name.to_owned(),
                folder: repo.name.clone(),
                kind,
                used,
            });
        }
    }
    out
}

fn query_ways(query: &str) -> Vec<String> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut ways = vec![bare(trimmed)];
    for w in typed(trimmed) {
        if !ways.contains(&w) {
            ways.push(w);
        }
    }
    ways.retain(|w| !w.is_empty());
    ways
}

fn match_bare(bare_name: &str, ways: &[String]) -> Option<u8> {
    let mut best = 0u8;
    for q in ways {
        let score = if bare_name == q {
            4
        } else if bare_name.starts_with(q) {
            3
        } else if bare_name
            .split(|c: char| !c.is_alphanumeric())
            .any(|part| !part.is_empty() && part.starts_with(q))
        {
            2
        } else if bare_name.contains(q) {
            1
        } else {
            0
        };
        best = best.max(score);
    }
    (best > 0).then_some(best)
}

fn merge_and_rank(
    index_hits: Vec<FileHit>,
    repo_hits: Vec<FileHit>,
    recent_map: &HashMap<String, Unix>,
    query: &str,
) -> Vec<FileHit> {
    let ways = query_ways(query);
    let mut by_path: HashMap<String, (bool, u8, FileHit)> = HashMap::new();

    for mut hit in index_hits.into_iter().chain(repo_hits) {
        let key = norm_key(&hit.path);
        let bare_name = bare(&hit.name);
        let score = match_bare(&bare_name, &ways).unwrap_or(0);
        // Nếu cả tên từ chỉ mục cũng không khớp sau khi bỏ dấu, vẫn giữ mức 1 nếu Windows Search trả về.
        let recent_ts = recent_map.get(&key).copied();
        let is_recent = recent_ts.is_some();
        if let Some(ts) = recent_ts {
            hit.used = Some(hit.used.map_or(ts, |u| u.max(ts)));
        }

        match by_path.get_mut(&key) {
            Some((old_recent, old_score, old_hit)) => {
                *old_recent |= is_recent;
                *old_score = (*old_score).max(score);
                if old_hit.used.is_none() {
                    old_hit.used = hit.used;
                }
            }
            None => {
                by_path.insert(key, (is_recent, score, hit));
            }
        }
    }

    let mut ranked: Vec<(bool, u8, FileHit)> = by_path.into_values().collect();
    ranked.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| b.2.used.cmp(&a.2.used))
            .then_with(|| a.2.name.len().cmp(&b.2.name.len()))
            .then_with(|| a.2.name.cmp(&b.2.name))
    });
    ranked.truncate(FIND_LIMIT);
    ranked.into_iter().map(|(_, _, h)| h).collect()
}

// ---- Danh sách mở gần đây của Windows (`FOLDERID_Recent`) ----

fn recent_folder() -> Option<PathBuf> {
    // SAFETY: SHGetKnownFolderPath cấp phát chuỗi UTF-16 qua COM task allocator, giải phóng ngay bằng CoTaskMemFree.
    let known = unsafe {
        SHGetKnownFolderPath(&FOLDERID_Recent, KF_FLAG_DEFAULT, None)
            .ok()
            .map(|pw| {
                let s = pw.to_string().unwrap_or_default();
                CoTaskMemFree(Some(pw.0.cast()));
                s
            })
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
    };
    if let Some(p) = known
        && p.is_dir()
    {
        return Some(p);
    }
    let fallback = PathBuf::from(env::var_os("APPDATA")?).join(r"Microsoft\Windows\Recent");
    fallback.is_dir().then_some(fallback)
}

fn read_recent_in(dir: &Path, repos: &[Repo]) -> Vec<FileHit> {
    let _com = ComGuard::init();
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut links: Vec<(SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            if !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"))
            {
                return None;
            }
            let modified = e.metadata().and_then(|m| m.modified()).ok()?;
            Some((modified, path))
        })
        .collect();
    links.sort_by_key(|a| std::cmp::Reverse(a.0));

    // SAFETY: COM STA đã khởi tạo; tạo một thể hiện ShellLink để tái sử dụng cho mọi shortcut trong thư mục Recent.
    let Ok(link) = (unsafe { CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER) }) else {
        return Vec::new();
    };
    let Ok(persist) = link.cast::<IPersistFile>() else {
        return Vec::new();
    };

    let mut out = Vec::with_capacity(RECENT_LIMIT);
    let mut seen = HashSet::new();
    let mut dead_net_roots = HashSet::new();

    for (lnk_time, lnk_path) in links.into_iter().take(RECENT_SCAN_CAP) {
        if out.len() >= RECENT_LIMIT {
            break;
        }
        let Some(target) = resolve_lnk_target(&link, &persist, &lnk_path) else {
            continue;
        };
        let key = norm_key(&target);
        if !seen.insert(key) {
            continue;
        }
        let target_path = Path::new(&target);
        if !is_existing_file_fast(target_path, &mut dead_net_roots) {
            continue;
        }
        let Some(name) = target_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
        else {
            continue;
        };
        let used = lnk_time
            .duration_since(UNIX_EPOCH)
            .ok()
            .map(|d| d.as_secs() as Unix);
        out.push(FileHit {
            folder: repo_folder_name(target_path, repos),
            kind: classify_kind(target_path, false),
            path: target,
            name,
            used,
        });
    }
    out
}

/// Đọc đường dẫn đích từ `.lnk` mà không gọi hộp thoại hay dò mạng của Shell.
fn resolve_lnk_target(link: &IShellLinkW, persist: &IPersistFile, lnk_path: &Path) -> Option<String> {
    let lnk_w = HSTRING::from(lnk_path.as_os_str());
    let mut buf = [0u16; 1024];
    let mut fd = WIN32_FIND_DATAW::default();
    // SAFETY: `link` và `persist` là COM hợp lệ trên luồng STA hiện tại; chỉ gọi Load + GetPath, không gọi Resolve.
    unsafe {
        persist.Load(&lnk_w, STGM_READ).ok()?;
        let got = link
            .GetPath(&mut buf, &mut fd, SLGP_RAWPATH.0 as u32)
            .ok()
            .map(|()| wide_to_string(&buf))
            .filter(|s| !s.is_empty())
            .or_else(|| {
                buf.fill(0);
                link.GetPath(&mut buf, &mut fd, 0)
                    .ok()
                    .map(|()| wide_to_string(&buf))
                    .filter(|s| !s.is_empty())
            })?;
        let expanded = if got.contains('%') {
            expand_env(&got).unwrap_or(got)
        } else {
            got
        };
        let clean = strip_verbatim(&expanded);
        (!clean.is_empty()).then_some(clean)
    }
}

fn expand_env(s: &str) -> Option<String> {
    let wide = HSTRING::from(s);
    // SAFETY: Đo kích thước rồi mở rộng biến môi trường vào bộ đệm đúng độ dài.
    unsafe {
        let need = ExpandEnvironmentStringsW(&wide, None);
        if need == 0 {
            return None;
        }
        let mut buf = vec![0u16; need as usize];
        let written = ExpandEnvironmentStringsW(&wide, Some(&mut buf));
        if written == 0 {
            return None;
        }
        Some(wide_to_string(&buf))
    }
}

fn is_existing_file_fast(path: &Path, dead_net_roots: &mut HashSet<String>) -> bool {
    let s = path.to_string_lossy();
    if let Some(root) = network_root(&s) {
        if dead_net_roots.contains(&root) {
            return false;
        }
        let owned = path.to_path_buf();
        let (tx, rx) = mpsc::sync_channel(1);
        let _ = thread::Builder::new().name("find-network".into()).spawn(move || {
            let ok = fs::metadata(&owned).is_ok_and(|m| m.is_file());
            let _ = tx.send(ok);
        });
        match rx.recv_timeout(NET_PROBE_TIMEOUT) {
            Ok(ok) => ok,
            Err(_) => {
                dead_net_roots.insert(root);
                false
            }
        }
    } else {
        fs::metadata(path).is_ok_and(|m| m.is_file())
    }
}

/// Trả về gốc chia sẻ/ổ mạng nếu đường dẫn nằm trên UNC hoặc ổ ánh xạ `DRIVE_REMOTE`.
fn network_root(path: &str) -> Option<String> {
    if let Some(rest) = path.strip_prefix(r"\\") {
        let mut parts = rest.split('\\').filter(|p| !p.is_empty());
        let server = parts.next()?.to_lowercase();
        let share = parts.next().unwrap_or("").to_lowercase();
        return Some(format!(r"\\{server}\{share}"));
    }
    let bytes = path.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let root_str = format!("{}:\\", (bytes[0] as char).to_ascii_uppercase());
        let root_w = HSTRING::from(root_str.as_str());
        // SAFETY: `root_w` là chuỗi gốc ổ đĩa kết thúc NUL hợp lệ.
        let kind = unsafe { GetDriveTypeW(PCWSTR(root_w.as_ptr())) };
        if kind == DRIVE_REMOTE {
            return Some(root_str);
        }
    }
    None
}

// ---- Tiện ích chung: tên thư mục/dự án và phân loại file ----

fn is_local_windows_path(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
}

fn strip_verbatim(path: &str) -> String {
    if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else {
        path.strip_prefix(r"\\?\").unwrap_or(path).to_string()
    }
}

fn norm_key(path: &str) -> String {
    let unified = strip_verbatim(path).replace('/', "\\");
    if unified.len() > 3 {
        unified.trim_end_matches('\\').to_lowercase()
    } else {
        unified.to_lowercase()
    }
}

/// Ưu tiên tên dự án nếu file nằm trong một repo đã biết (so khớp theo ranh giới thư mục, chọn repo sâu nhất).
fn repo_folder_name(path: &Path, repos: &[Repo]) -> String {
    let target = norm_key(&path.to_string_lossy());
    let mut best: Option<(usize, &str)> = None;
    for r in repos {
        let root = norm_key(&r.path);
        if root.is_empty() {
            continue;
        }
        let under = target.strip_prefix(&root).is_some_and(|rest| {
            rest.starts_with('\\') || (root.ends_with('\\') && !rest.is_empty())
        });
        if under && best.is_none_or(|(len, _)| root.len() > len) {
            best = Some((root.len(), r.name.as_str()));
        }
    }
    if let Some((_, name)) = best {
        return name.to_string();
    }
    path.parent()
        .and_then(|p| p.file_name().or(Some(p.as_os_str())))
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn classify_kind(path: &Path, is_dir: bool) -> FileKind {
    if is_dir {
        return FileKind::Folder;
    }
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return FileKind::Other;
    };
    match ext.to_ascii_lowercase().as_str() {
        "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "py" | "go" | "c" | "h" | "cpp"
        | "hpp" | "cc" | "cs" | "java" | "kt" | "swift" | "rb" | "php" | "lua" | "zig" | "sh"
        | "bash" | "ps1" | "cmd" | "bat" | "sql" | "html" | "htm" | "css" | "scss" | "less"
        | "vue" | "svelte" | "json" | "toml" | "yaml" | "yml" | "xml" | "ini" | "cfg"
        | "cmake" | "gradle" => FileKind::Code,
        "md" | "txt" | "pdf" | "doc" | "docx" | "rtf" | "odt" | "xls" | "xlsx" | "ods" | "csv"
        | "ppt" | "pptx" | "odp" | "epub" | "tex" => FileKind::Document,
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "ico" | "svg" | "tif" | "tiff"
        | "heic" | "heif" | "avif" | "psd" => FileKind::Image,
        _ => FileKind::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::time::Instant;

    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let n = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "pilune-find-test-{}-{}-{n}",
                std::process::id(),
                tag
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("tạo thư mục tạm thất bại");
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn create_shortcut(lnk: &Path, target: &Path) {
        let _com = ComGuard::init();
        let target_w = HSTRING::from(target.as_os_str());
        let lnk_w = HSTRING::from(lnk.as_os_str());
        // SAFETY: COM STA đã khởi tạo; tạo ShellLink tạm rồi lưu ra thư mục tạm của bài test.
        unsafe {
            let link: IShellLinkW =
                CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).expect("tạo ShellLink");
            link.SetPath(&target_w).expect("đặt đích shortcut");
            let persist: IPersistFile = link.cast().expect("lấy IPersistFile");
            persist.Save(&lnk_w, true).expect("lưu shortcut");
        }
    }

    #[test]
    fn quote_in_query_is_escaped() {
        let escaped = escape_like("it's 100%_");
        assert_eq!(escaped, "it''s 100[%][_]");
        assert_eq!(escape_like("a[b]"), "a[[]b]");

        let sql = build_search_sql("it's 100%_");
        assert!(sql.contains("FROM SystemIndex"), "thiếu FROM SystemIndex");
        assert!(
            sql.contains("System.ItemNameDisplay LIKE '%it''s 100[%][_]%'"),
            "câu lệnh chưa thoát đúng từ khoá"
        );
    }

    #[test]
    fn system_index_accepts_escaped_query() {
        let sql = build_search_sql("it's 100%_");
        let _com = ComGuard::init();
        if let Ok(conn) = OleDbSearch::open() {
            let res = conn.query(&sql, &[], &|| false);
            assert!(res.is_ok(), "SystemIndex từ chối câu lệnh đã thoát: {res:?}");
        }
    }

    #[test]
    fn finder_sleeps_without_a_thread_and_restarts_with_recent_ranking() {
        let (tx, rx) = mpsc::channel();
        let mut finder = Finder::start_with(
            Arc::new(move |e| {
                if let Event::Files(seq, _) = e {
                    tx.send(seq).unwrap();
                }
            }),
            Backend::Mock(Box::new(|_, _, recent, _| {
                assert_eq!(recent.get("mau"), Some(&42));
                vec![]
            })),
        );
        finder.idle = Duration::from_millis(20);
        {
            let mut p = finder.shared.pending.lock().unwrap();
            assert!(p.worker.is_none());
            p.recent_map.insert("mau".into(), 42);
        }
        for seq in 1..=3 {
            finder.find(seq, "mau".into(), vec![]);
            assert_eq!(rx.recv_timeout(Duration::from_secs(3)).unwrap(), seq);
            let start = Instant::now();
            while finder.shared.pending.lock().unwrap().worker.is_some() {
                assert!(start.elapsed() < Duration::from_secs(3));
                thread::sleep(Duration::from_millis(5));
            }
        }
    }

    #[test]
    fn newer_search_cancels_older() {
        let (tx, rx) = mpsc::channel();
        let emit: Emit = Arc::new(move |ev| {
            let _ = tx.send(ev);
        });
        let (started_tx, started_rx) = mpsc::sync_channel(1);
        let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancelled_clone = cancelled.clone();

        let finder = Finder::start_with(
            emit,
            Backend::Mock(Box::new(move |query, _repos, _recent, stale| {
                if query == "old-scan" {
                    let _ = started_tx.send(());
                    let deadline = Instant::now() + Duration::from_secs(2);
                    while Instant::now() < deadline {
                        if stale() {
                            cancelled_clone.store(true, Ordering::Release);
                            return Vec::new();
                        }
                        thread::sleep(Duration::from_millis(5));
                    }
                    return vec![FileHit {
                        path: r"C:\tmp\cu.txt".into(),
                        name: "old.txt".into(),
                        folder: "tmp".into(),
                        kind: FileKind::Document,
                        used: None,
                    }];
                }
                vec![FileHit {
                    path: r"C:\tmp\moi.rs".into(),
                    name: "new.rs".into(),
                    folder: "tmp".into(),
                    kind: FileKind::Code,
                    used: None,
                }]
            })),
        );

        // Chờ lần tìm 1 thật sự bắt đầu chạy rồi mới gửi lần tìm 2 đè lên.
        finder.find(1, "old-scan".into(), vec![]);
        started_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("lần tìm cũ không bắt đầu");
        finder.find(2, "new-scan".into(), vec![]);

        let ev = rx
            .recv_timeout(Duration::from_secs(1))
            .expect("phải nhận được kết quả của lần tìm mới nhất");
        match ev {
            Event::Files(seq, hits) => {
                assert_eq!(seq, 2, "lần tìm cũ không được phát sự kiện");
                assert_eq!(hits.len(), 1);
                assert_eq!(hits[0].name, "new.rs");
            }
            other => panic!("sự kiện ngoài ý muốn: {other:?}"),
        }
        assert!(
            cancelled.load(Ordering::Acquire),
            "lần tìm cũ phải dừng sớm khi thấy lượt mới"
        );
        assert!(
            rx.recv_timeout(Duration::from_millis(100)).is_err(),
            "không được phát thêm kết quả cũ"
        );
    }

    #[test]
    fn recent_prefers_repo_name() {
        let tmp = TempDir::new("recent");
        let recent_dir = tmp.0.join("recent");
        fs::create_dir_all(&recent_dir).unwrap();

        let repo_dir = tmp.0.join("pilune-demo");
        let nested = repo_dir.join("src").join("views");
        fs::create_dir_all(&nested).unwrap();
        let in_repo = nested.join("start.rs");
        fs::write(&in_repo, "fn main() {}\n").unwrap();

        // Thư mục cùng tiền tố nhưng không thuộc repo.
        let sibling = tmp.0.join("pilune-demo-other");
        fs::create_dir_all(&sibling).unwrap();
        let in_sibling = sibling.join("notes.md");
        fs::write(&in_sibling, "# ghi chu\n").unwrap();

        // Thư mục thường ngoài repo.
        let docs = tmp.0.join("TaiLieu");
        fs::create_dir_all(&docs).unwrap();
        let outside = docs.join("picture.png");
        fs::write(&outside, b"png").unwrap();

        // File đã xoá và thư mục: phải bị bỏ qua.
        let gone = docs.join("deleted.txt");
        fs::write(&gone, "bye").unwrap();

        create_shortcut(&recent_dir.join("outside.lnk"), &outside);
        thread::sleep(Duration::from_millis(30));
        create_shortcut(&recent_dir.join("sibling.lnk"), &in_sibling);
        thread::sleep(Duration::from_millis(30));
        create_shortcut(&recent_dir.join("in_repo.lnk"), &in_repo);
        create_shortcut(&recent_dir.join("dir.lnk"), &docs);
        create_shortcut(&recent_dir.join("gone.lnk"), &gone);
        fs::remove_file(&gone).unwrap();

        let repos = vec![Repo {
            // Như lúc quét repo, dùng tên dài để khớp với đường dẫn Shell trả về.
            path: strip_verbatim(&repo_dir.canonicalize().unwrap().to_string_lossy()),
            name: "pilune-demo".into(),
            branch: "main".into(),
            dirty: 0,
            ahead: 0,
            used: 100,
        }];

        let hits = read_recent_in(&recent_dir, &repos);
        assert_eq!(hits.len(), 3, "phải bỏ thư mục và file đã xoá");
        assert_eq!(hits[0].name, "start.rs");
        assert_eq!(hits[0].folder, "pilune-demo");
        assert_eq!(hits[0].kind, FileKind::Code);

        assert_eq!(hits[1].name, "notes.md");
        assert_eq!(hits[1].folder, "pilune-demo-other");
        assert_eq!(hits[1].kind, FileKind::Document);

        assert_eq!(hits[2].name, "picture.png");
        assert_eq!(hits[2].folder, "TaiLieu");
        assert_eq!(hits[2].kind, FileKind::Image);
    }

    #[test]
    fn repo_ls_files_cache_refreshes_on_index_change_and_recent_ranks_first() {
        let Some(git) = find_in_path("git", &["exe"]) else {
            return;
        };
        let tmp = TempDir::new("ls-files");
        let repo_dir = tmp.0.join("sample-repo");
        fs::create_dir_all(&repo_dir).unwrap();

        let run_git = |args: &[&str]| {
            let st = Command::new(&git)
                .args(args)
                .current_dir(&repo_dir)
                .env("GIT_OPTIONAL_LOCKS", "0")
                .status()
                .expect("chạy git thất bại");
            assert!(st.success(), "git {args:?} thất bại");
        };
        run_git(&["init", "-q"]);
        fs::write(repo_dir.join("Báo cáo một.md"), "# 1\r\n").unwrap();
        fs::write(repo_dir.join("Báo cáo hai.md"), "# 2\r\n").unwrap();
        run_git(&["-c", "core.autocrlf=false", "add", "."]);

        let repos = vec![Repo {
            path: repo_dir.to_string_lossy().into_owned(),
            name: "sample-repo".into(),
            branch: "main".into(),
            dirty: 0,
            ahead: 0,
            used: 100,
        }];
        let mut cache = HashMap::new();
        let first = search_repo_files(&repos, "bao cao", &mut cache, &|| false);
        assert_eq!(first.len(), 2, "phải tìm được tên tiếng Việt bằng core::search::bare");

        // File mở gần đây phải xếp trên khi gộp kết quả.
        let mut recent_map = HashMap::new();
        recent_map.insert(norm_key(&repo_dir.join("Báo cáo hai.md").to_string_lossy()), 999);
        let ranked = merge_and_rank(Vec::new(), first, &recent_map, "bao cao");
        assert_eq!(ranked[0].name, "Báo cáo hai.md");

        // Thêm file mới vào index: cache phải tự cập nhật khi `.git/index` đổi.
        let before = index_stamp(&repo_dir).unwrap();
        fs::write(repo_dir.join("Báo cáo ba.md"), "# 3\r\n").unwrap();
        run_git(&["-c", "core.autocrlf=false", "add", "."]);
        assert!(index_stamp(&repo_dir).unwrap() != before);
        let second = search_repo_files(&repos, "bao cao", &mut cache, &|| false);
        assert_eq!(second.len(), 3, "cache phải đọc lại khi .git/index đổi");
        assert_eq!(cache.len(), 1);
        search_repo_files(&[], "bao cao", &mut cache, &|| false);
        assert!(cache.is_empty(), "không giữ kho đã bỏ khỏi Start");
    }

    #[test]
    fn measures_windows_search_timing_without_printing_paths() {
        let _com = ComGuard::init();
        let started = Instant::now();
        let mut ole_db = OleDbSearch::open().ok();
        let open_ms = started.elapsed().as_millis();
        let q1 = Instant::now();
        let hits1 = query_windows_index(&mut ole_db, "cargo", &[], &|| false);
        let q1_ms = q1.elapsed().as_millis();
        let q2 = Instant::now();
        let hits2 = query_windows_index(&mut ole_db, "rs", &[], &|| false);
        let q2_ms = q2.elapsed().as_millis();
        let rec_start = Instant::now();
        let rec = recent_folder().map(|d| read_recent_in(&d, &[])).unwrap_or_default();
        let rec_ms = rec_start.elapsed().as_millis();
        // Chỉ in số lượng và thời gian, tuyệt đối không in tên file hay đường dẫn.
        println!(
            "do-tim: san_sang={}, mo={}ms, tim_tu={}ms({}), tim_ngan={}ms({}), gan_day={}ms({})",
            ole_db.is_some(),
            open_ms,
            q1_ms,
            hits1.len(),
            q2_ms,
            hits2.len(),
            rec_ms,
            rec.len()
        );
        assert!(hits1.len() <= INDEX_LIMIT);
        assert!(hits2.len() <= INDEX_LIMIT);
        assert!(rec.len() <= RECENT_LIMIT);
    }
}
