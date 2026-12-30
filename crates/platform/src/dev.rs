//! Cổng đang mở trên máy và container Docker.

use pilune_core::{t, tf};
use std::{
    collections::{HashMap, HashSet, VecDeque}, ffi::c_void, io::{Read, Write},
    mem::{MaybeUninit, offset_of, size_of}, net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle}, path::Path,
    sync::{Arc, Mutex, Weak}, time::{Duration, Instant},
};

use pilune_core::{data::{Container, Pic, Port, Unix}, msg::{Emit, Event}};
use serde_json::Value;
use windows::{
    Wdk::System::Threading::{NtQueryInformationProcess, ProcessBasicInformation},
    Win32::{
        Foundation::{ERROR_INSUFFICIENT_BUFFER, FILETIME, HANDLE, UNICODE_STRING},
        NetworkManagement::IpHelper::*, Networking::WinSock::{AF_INET, AF_INET6},
        System::{Diagnostics::{Debug::ReadProcessMemory, ToolHelp::*}, Threading::*},
    },
    core::PWSTR,
};

use crate::{icons, repos::{find_in_path, run_hidden_with_timeout}, worker::{PollHandle, Worker}};

const MAX_ITEMS: usize = 12;
const DEV_EXES: &[&str] = &[
    "node", "bun", "deno", "python", "pythonw", "ruby", "php", "java", "dotnet", "cargo", "go",
    "postgres", "redis-server", "mongod", "mysqld", "nginx", "caddy", "ollama",
    "com.docker.backend", "wslrelay",
];
const DB_IMAGES: &[&str] = &[
    "postgres", "postgresql", "postgis", "redis", "valkey", "mongo", "mongodb", "mysql",
    "mariadb", "memcached", "cassandra", "clickhouse", "mssql",
];

#[derive(Clone)]
struct PortMeta { start: u64, docker: bool, container_id: Option<String> }
type DockerPorts = HashMap<u16, (String, String)>;

#[derive(Default)]
struct State {
    extra: Vec<String>,
    ports_poll: Option<PollHandle>, docker_poll: Option<PollHandle>,
    ports_busy: bool, docker_busy: bool,
    last_ports: Option<Vec<Port>>, last_containers: Option<Option<Vec<Container>>>,
    web_cache: HashMap<(u16, u32, u64), bool>, icons: HashMap<String, Option<Pic>>,
    known_ports: HashMap<(u16, u32), PortMeta>, docker_ports: DockerPorts,
    docker_at: Option<Instant>,
    parents: HashMap<(u32, u64), (u32, u64)>,
    agent_poll: Option<PollHandle>,
}

pub struct Dev { worker: Worker, emit: Emit, state: Arc<Mutex<State>> }

impl Dev {
    /// `extra` là tên file exe người dùng muốn hiện thêm.
    pub fn start(worker: &Worker, extra: Vec<String>, emit: Emit) -> Self {
        let extra = extra.into_iter().map(|s| norm_exe(&s)).filter(|s| !s.is_empty()).collect();
        Self { worker: worker.clone(), emit, state: Arc::new(Mutex::new(State { extra, ..State::default() })) }
    }

    /// Đọc cổng khi `ports`, đọc container khi `containers`. Cả hai tắt thì không chạy gì.
    pub fn look(&self, ports: bool, containers: bool) {
        let mut st = self.state.lock().unwrap();
        let make = |ticks, docker| {
            let (weak, w, emit) = (Arc::downgrade(&self.state), self.worker.clone(), self.emit.clone());
            self.worker.every(ticks, move || kick(&weak, &w, &emit, docker))
        };
        // ~5 giây và ~15 giây theo nhịp 2 giây của Worker.
        if ports { st.ports_poll.get_or_insert_with(|| make(3, false)); } else { st.ports_poll = None; st.icons.clear(); }
        if containers { st.docker_poll.get_or_insert_with(|| make(8, true)); } else { st.docker_poll = None; }
    }

    // Ghi nhận quan hệ cha con trước khi agent thoát, kể cả lúc thẻ cổng chưa mở.
    pub fn agents(&self, running: bool) {
        let mut st = self.state.lock().unwrap();
        if !running {
            st.agent_poll = None;
        } else if st.agent_poll.is_none() {
            let weak = Arc::downgrade(&self.state);
            st.agent_poll = Some(self.worker.on_bar(5, move || {
                let Some(state) = weak.upgrade() else { return };
                if state.lock().unwrap().ports_poll.is_some() {
                    return;
                }
                let Some(snapshot) = processes() else { return };
                let mut parents = HashMap::new();
                for l in tcp_listeners() {
                    let Some(h) = open_proc(PROCESS_QUERY_LIMITED_INFORMATION, l.pid) else {
                        continue;
                    };
                    if let Some(start) = handle_start(HANDLE(h.as_raw_handle())) {
                        forgotten(&snapshot, &mut parents, l.pid, start);
                    }
                }
                let mut st = state.lock().unwrap();
                st.parents.retain(|&(pid, _), _| snapshot.contains_key(&pid));
                st.parents.extend(parents);
            }));
        }
    }

    /// Tắt tiến trình đang giữ `port`, chỉ khi `pid` vẫn đang giữ cổng đó.
    pub fn kill(&self, port: u16, pid: u32) {
        let (weak, emit) = (Arc::downgrade(&self.state), self.emit.clone());
        self.worker.slow(move || {
            let Some(arc) = weak.upgrade() else { return };
            let Some(meta) = arc.lock().unwrap().known_ports.get(&(port, pid)).cloned() else {
                return emit(Event::Say(tf!("Không tắt được cổng {port}", "Could not close port {port}")));
            };
            let holds = |p| tcp_listeners().iter().any(|l| l.port == port && l.pid == p);
            let ok = if meta.docker {
                // Cổng Docker chỉ dừng container, không bao giờ tắt tiến trình Docker.
                meta.container_id.as_deref().is_some_and(|cid| holds(pid) && docker_action(cid, false))
            } else {
                kill_verified(pid, meta.start, holds)
            };
            if !ok { return emit(Event::Say(tf!("Không tắt được cổng {port}", "Could not close port {port}"))); }
            refresh_ports(&arc, &emit);
            if meta.docker { refresh_docker(&arc, &emit); }
        });
    }

    pub fn container(&self, id: &str, run: bool) {
        let (id, weak, emit) = (id.to_string(), Arc::downgrade(&self.state), self.emit.clone());
        self.worker.slow(move || {
            let Some(arc) = weak.upgrade() else { return };
            if !docker_action(&id, run) {
                emit(Event::Say(if run { t!("Không bật được container", "Could not start container") } else { t!("Không dừng được container", "Could not stop container") }.into()));
            }
            refresh_docker(&arc, &emit);
            if arc.lock().unwrap().ports_poll.is_some() { refresh_ports(&arc, &emit); }
        });
    }
}

fn kick(weak: &Weak<Mutex<State>>, worker: &Worker, emit: &Emit, docker: bool) {
    let Some(arc) = weak.upgrade() else { return };
    {
        let mut st = arc.lock().unwrap();
        let on = if docker { st.docker_poll.is_some() } else { st.ports_poll.is_some() };
        let busy = if docker { &mut st.docker_busy } else { &mut st.ports_busy };
        if *busy || !on { return; }
        *busy = true;
    }
    let (weak, emit) = (weak.clone(), emit.clone());
    worker.slow(move || if let Some(arc) = weak.upgrade() {
        if docker { refresh_docker(&arc, &emit) } else { refresh_ports(&arc, &emit) }
    });
}

fn port_icon(cache: &mut HashMap<String, Option<Pic>>, exe: &str, load: impl FnOnce() -> Option<Pic>) -> Option<Pic> {
    let key = exe.to_lowercase();
    if let Some(icon) = cache.get(&key) { return icon.clone(); }
    if cache.len() >= MAX_ITEMS { cache.clear(); }
    let icon = load();
    cache.insert(key, icon.clone());
    icon
}

fn refresh_ports(arc: &Arc<Mutex<State>>, emit: &Emit) {
    let snapshot = processes().unwrap_or_default();
    let mut parents = arc.lock().unwrap().parents.clone();
    let (extra, mut web_cache, mut icon_cache, mut docker_ports, stale) = {
        let st = arc.lock().unwrap();
        (st.extra.clone(), st.web_cache.clone(), st.icons.clone(), st.docker_ports.clone(), st.docker_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(15)))
    };
    let (mut infos, mut filtered, mut needs_docker) = (HashMap::new(), Vec::new(), false);
    for l in tcp_listeners() {
        let Some(info) = infos.entry(l.pid).or_insert_with(|| read_proc_info(l.pid)).as_ref() else { continue };
        if !is_dev_process(&info.exe, &extra) { continue; }
        needs_docker |= matches!(info.stem.as_str(), "com.docker.backend" | "wslrelay");
        filtered.push((l, info.clone()));
    }
    let refreshed_docker = needs_docker && stale;
    if refreshed_docker { docker_ports = fetch_docker(false).map_or_else(HashMap::new, |(_, map)| map); }
    // Hai tiến trình cùng giữ một cổng thì lần nào cũng phải chọn cùng một bên.
    filtered.sort_by_key(|(l, _)| (l.port, l.pid));

    let (mut active, mut by_port) = (HashSet::new(), HashMap::new());
    for (l, info) in filtered {
        if by_port.contains_key(&l.port) { continue; }
        let dmatch = matches!(info.stem.as_str(), "com.docker.backend" | "wslrelay").then(|| docker_ports.get(&l.port)).flatten();
        // `wslrelay` nối cổng cho cả WSL: tắt nó là đứt hết cổng của WSL, nên cũng không bao giờ tắt.
        let docker = matches!(info.stem.as_str(), "com.docker.backend" | "wslrelay");
        let db_port = matches!(l.port, 5432 | 6379 | 27017 | 3306 | 1433);
        let (name, logo, place, container_id, db) = if let Some((cid, img)) = dmatch {
            let (n, g) = docker_image_tool(img);
            (n, g, "Docker".into(), Some(cid.clone()), DB_IMAGES.contains(&image_base(img).to_ascii_lowercase().as_str()) || db_port)
        } else if info.stem == "com.docker.backend" {
            ("Docker".into(), Some("i-docker"), "Docker".into(), None, db_port)
        } else {
            let (n, g) = detect_tool(&info.exe, &info.cmdline);
            let p = if info.cwd.is_empty() { String::new() } else { find_project_place(Path::new(&info.cwd)) };
            (n, g, p, None, matches!(info.stem.as_str(), "postgres" | "redis-server" | "mongod" | "mysqld") || db_port)
        };
        let key = (l.port, l.pid, info.start);
        let mut place = place;
        if !docker && forgotten(&snapshot, &mut parents, l.pid, info.start) {
            place = t!("Agent để quên", "Idle agent").into();
        }
        active.insert(key);
        let web = !db && *web_cache.entry(key).or_insert_with(|| probe_http(l.port, l.v4, l.v6));
        if l.port >= 49_152 && !web { continue; }
        by_port.insert(l.port, (Port { port: l.port, pid: l.pid, logo, icon: None, name, place, web }, PortMeta { start: info.start, docker, container_id }));
    }
    web_cache.retain(|k, _| active.contains(k));
    let mut pairs: Vec<_> = by_port.into_values().collect();
    pairs.sort_by_key(|(p, _)| (!p.web, p.port));
    pairs.truncate(MAX_ITEMS);
    // Chỉ đọc icon của cổng hiện trên bảng, giữ lại những mục vẫn dùng.
    let visible: HashSet<_> = pairs.iter().filter(|(p, _)| p.logo.is_none())
        .filter_map(|(p, _)| infos.get(&p.pid)?.as_ref().map(|i| i.exe.to_lowercase())).collect();
    icon_cache.retain(|key, _| visible.contains(key));
    for (port, _) in &mut pairs {
        if port.logo.is_none() && let Some(Some(info)) = infos.get(&port.pid) {
            port.icon = port_icon(&mut icon_cache, &info.exe, || icons::icon_of(&info.exe, 32));
        }
    }
    let known: HashMap<_, _> = pairs.iter().map(|(p, m)| ((p.port, p.pid), m.clone())).collect();
    let ports: Vec<_> = pairs.into_iter().map(|(p, _)| p).collect();
    let send = {
        let mut st = arc.lock().unwrap();
        parents.retain(|&(pid, start), _| {
            infos
                .get(&pid)
                .and_then(Option::as_ref)
                .is_some_and(|i| i.start == start)
        });
        st.parents = parents;
        if st.ports_poll.is_none() { icon_cache.clear(); }
        (st.ports_busy, st.web_cache, st.icons, st.known_ports) = (false, web_cache, icon_cache, known);
        if refreshed_docker { (st.docker_ports, st.docker_at) = (docker_ports, Some(Instant::now())); }
        (st.ports_poll.is_some() && st.last_ports.as_ref() != Some(&ports)).then(|| { st.last_ports = Some(ports.clone()); ports })
    };
    if let Some(ports) = send { emit(Event::Ports(ports)); }
}

fn refresh_docker(arc: &Arc<Mutex<State>>, emit: &Emit) {
    let (containers, map) = fetch_docker(true).map_or((None, HashMap::new()), |(l, m)| (Some(l), m));
    let send = {
        let mut st = arc.lock().unwrap();
        (st.docker_busy, st.docker_ports, st.docker_at) = (false, map, Some(Instant::now()));
        (st.docker_poll.is_some() && st.last_containers.as_ref() != Some(&containers)).then(|| { st.last_containers = Some(containers.clone()); containers })
    };
    if let Some(list) = send { emit(Event::Containers(list)); }
}

// ---- Bảng TCP, PEB và tắt cây tiến trình ----

#[derive(Clone, Copy)]
struct TcpListener { port: u16, pid: u32, v4: bool, v6: bool }
#[derive(Clone)]
struct ProcInfo { exe: String, stem: String, start: u64, cmdline: String, cwd: String }

fn tcp_rows<T: Copy>(af: u32, offset: usize) -> Vec<T> {
    let mut size = 0u32;
    // SAFETY: Hỏi kích thước bộ đệm cần thiết trước khi cấp phát.
    if unsafe { GetExtendedTcpTable(None, &mut size, false, af, TCP_TABLE_OWNER_PID_LISTENER, 0) } != ERROR_INSUFFICIENT_BUFFER.0 || size == 0 {
        return vec![];
    }
    for _ in 0..3 {
        let mut buf = vec![0u32; (size as usize).div_ceil(4) + 16];
        let mut cap = (buf.len() * 4) as u32;
        // SAFETY: `buf` căn lề 4 byte và đủ `cap` byte cho bảng TCP.
        let err = unsafe { GetExtendedTcpTable(Some(buf.as_mut_ptr().cast()), &mut cap, false, af, TCP_TABLE_OWNER_PID_LISTENER, 0) };
        if err == 0 {
            let n = (buf[0] as usize).min((cap as usize).saturating_sub(offset) / size_of::<T>());
            // SAFETY: Đã kiểm tra kích thước trả về chứa đủ `n` phần tử kiểu `T` căn lề 4 byte tại `offset`.
            return unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>().add(offset).cast::<T>(), n) }.to_vec();
        }
        if err != ERROR_INSUFFICIENT_BUFFER.0 { return vec![]; }
        size = cap;
    }
    vec![]
}

fn tcp_listeners() -> Vec<TcpListener> {
    let (mut map, listen) = (HashMap::<(u16, u32), TcpListener>::new(), MIB_TCP_STATE_LISTEN.0 as u32);
    let mut add = |port, pid, v4, v6| {
        if port > 0 && pid > 0 {
            let e = map.entry((port, pid)).or_insert(TcpListener { port, pid, v4: false, v6: false });
            e.v4 |= v4;
            e.v6 |= v6;
        }
    };
    for r in tcp_rows::<MIB_TCPROW_OWNER_PID>(u32::from(AF_INET.0), offset_of!(MIB_TCPTABLE_OWNER_PID, table)) {
        if r.dwState == listen { add(u16::from_be(r.dwLocalPort as u16), r.dwOwningPid, r.dwLocalAddr == 0 || (r.dwLocalAddr & 0xff) == 127, false); }
    }
    for r in tcp_rows::<MIB_TCP6ROW_OWNER_PID>(u32::from(AF_INET6.0), offset_of!(MIB_TCP6TABLE_OWNER_PID, table)) {
        let a = Ipv6Addr::from(r.ucLocalAddr);
        if r.dwState == listen { add(u16::from_be(r.dwLocalPort as u16), r.dwOwningPid, false, a.is_unspecified() || a.is_loopback()); }
    }
    map.into_values().collect()
}

/// Khớp bố cục `RTL_USER_PROCESS_PARAMETERS` để đọc cả `CurrentDirectory.DosPath` và `CommandLine`.
#[repr(C)]
struct ProcParams {
    _head: [u8; 16], _handles: [*const c_void; 5], cwd: UNICODE_STRING, _cwd_h: *const c_void,
    _dll: UNICODE_STRING, _img: UNICODE_STRING, cmd_line: UNICODE_STRING,
}

fn open_proc(rights: PROCESS_ACCESS_RIGHTS, pid: u32) -> Option<OwnedHandle> {
    // SAFETY: Handle tiến trình thuộc sở hữu riêng của `OwnedHandle`.
    unsafe { OpenProcess(rights, false, pid).ok().map(|h| OwnedHandle::from_raw_handle(h.0)) }
}
fn handle_start(h: HANDLE) -> Option<u64> {
    let (mut c, mut e, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    // SAFETY: Handle còn sống, 4 cấu trúc `FILETIME` nằm trên ngăn xếp.
    unsafe { GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u).ok()? };
    Some((u64::from(c.dwHighDateTime) << 32) | u64::from(c.dwLowDateTime))
}
fn read_remote_us(h: HANDLE, us: UNICODE_STRING) -> Option<String> {
    let bytes = usize::from(us.Length);
    if bytes == 0 || !bytes.is_multiple_of(2) || bytes > 32_768 || us.Buffer.is_null() { return None; }
    let mut buf = vec![0u16; bytes / 2];
    // SAFETY: Đọc `bytes` byte từ tiến trình đích vào bộ đệm riêng đủ chỗ.
    unsafe { ReadProcessMemory(h, us.Buffer.0.cast(), buf.as_mut_ptr().cast(), bytes, None).ok()? };
    Some(String::from_utf16_lossy(&buf).trim_end_matches('\0').to_string())
}

pub(crate) fn read_peb(h: HANDLE, command: bool) -> Option<(String, String)> {
    const { assert!(size_of::<ProcParams>() == size_of::<RTL_USER_PROCESS_PARAMETERS>()) };
    let (mut pbi, mut ret, mut peb) = (PROCESS_BASIC_INFORMATION::default(), 0u32, PEB::default());
    // SAFETY: Đọc địa chỉ PEB rồi đọc struct `PEB` và `ProcParams` (khớp `RTL_USER_PROCESS_PARAMETERS`) từ tiến trình đích.
    let params = unsafe {
        if NtQueryInformationProcess(h, ProcessBasicInformation, (&raw mut pbi).cast(), size_of::<PROCESS_BASIC_INFORMATION>() as u32, &mut ret).is_err() || pbi.PebBaseAddress.is_null() { return None; }
        ReadProcessMemory(h, pbi.PebBaseAddress.cast(), (&raw mut peb).cast(), size_of::<PEB>(), None).ok()?;
        if peb.ProcessParameters.is_null() { return None; }
        let mut p = MaybeUninit::<ProcParams>::zeroed();
        ReadProcessMemory(h, peb.ProcessParameters.cast(), p.as_mut_ptr().cast(), size_of::<ProcParams>(), None).ok()?;
        p.assume_init()
    };
    Some((
        if command {
            read_remote_us(h, params.cmd_line).unwrap_or_default()
        } else {
            String::new()
        },
        read_remote_us(h, params.cwd).unwrap_or_default(),
    ))
}

fn read_proc_info(pid: u32) -> Option<ProcInfo> {
    let (h, vm) = open_proc(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, pid).map(|h| (h, true))
        .or_else(|| open_proc(PROCESS_QUERY_LIMITED_INFORMATION, pid).map(|h| (h, false)))?;
    let raw = HANDLE(h.as_raw_handle());
    let exe = process_image(raw)?;
    let start = handle_start(raw)?;
    let stem = norm_exe(Path::new(&exe).file_name()?.to_str().unwrap_or_default());
    let (cmdline, cwd) = if vm {
        read_peb(raw, true).unwrap_or_default()
    } else {
        Default::default()
    };
    Some(ProcInfo {
        exe,
        stem,
        start,
        cmdline,
        cwd,
    })
}

fn process_image(raw: HANDLE) -> Option<String> {
    let (mut buf, mut len) = (vec![0u16; 512], 512u32);
    // SAFETY: Bộ đệm UTF-16 đủ `len` phần tử cho `QueryFullProcessImageNameW`.
    unsafe { QueryFullProcessImageNameW(raw, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).ok()? };
    Some(String::from_utf16_lossy(&buf[..len as usize]))
}

fn kill_verified(pid: u32, expected_start: u64, still_holds: impl FnOnce(u32) -> bool) -> bool {
    let Some(root) = open_proc(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, pid) else { return false };
    let raw = HANDLE(root.as_raw_handle());
    if handle_start(raw) != Some(expected_start) || !still_holds(pid) { return false; }
    let children = descendant_handles(pid, expected_start);
    // SAFETY: Đã xác nhận đúng PID, đúng giờ bắt đầu và đang giữ cổng.
    let ok = unsafe { TerminateProcess(raw, 1) }.is_ok();
    for ch in children {
        // SAFETY: Tiến trình con thuộc cây của `pid` và tạo không trước `expected_start`.
        unsafe { let _ = TerminateProcess(HANDLE(ch.as_raw_handle()), 1); }
    }
    // Chờ tiến trình tắt hẳn rồi mới trả lời, không thì lần đọc lại ngay sau đó vẫn thấy cổng còn mở.
    // SAFETY: Handle còn sống và có quyền chờ.
    if ok { unsafe { WaitForSingleObject(raw, 2_000) }; }
    ok
}

fn descendant_handles(root_pid: u32, root_start: u64) -> Vec<OwnedHandle> {
    let mut by_parent: HashMap<u32, Vec<u32>> = HashMap::new();
    // SAFETY: Snapshot tiến trình do `OwnedHandle` quản lý; đặt `dwSize` đúng chuẩn trước khi duyệt.
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return vec![] };
        let _snap = OwnedHandle::from_raw_handle(snap.0);
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        if Process32FirstW(snap, &mut e).is_ok() {
            loop {
                if e.th32ProcessID != e.th32ParentProcessID { by_parent.entry(e.th32ParentProcessID).or_default().push(e.th32ProcessID); }
                if Process32NextW(snap, &mut e).is_err() { break; }
            }
        }
    }
    let (mut out, mut seen, mut q) = (Vec::new(), HashSet::from([root_pid]), VecDeque::from([root_pid]));
    while let Some(cur) = q.pop_front() {
        for &cid in by_parent.get(&cur).into_iter().flatten() {
            if seen.insert(cid) && let Some(h) = open_proc(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE, cid)
                && handle_start(HANDLE(h.as_raw_handle())).is_some_and(|t| t >= root_start)
            { out.push(h); q.push_back(cid); }
        }
    }
    out
}

// ---- Phân loại công cụ, dự án, HTTP và Docker ----

fn norm_exe(name: &str) -> String { let s = name.trim().to_ascii_lowercase(); s.strip_suffix(".exe").unwrap_or(&s).to_string() }

fn is_dev_process(exe_path: &str, extra: &[String]) -> bool {
    let lower = exe_path.to_ascii_lowercase();
    let stem = norm_exe(Path::new(&lower).file_name().and_then(|s| s.to_str()).unwrap_or_default());
    DEV_EXES.contains(&stem.as_str()) || extra.iter().any(|e| norm_exe(e) == stem)
        || lower.contains(r"\target\debug\") || lower.contains(r"\target\release\") || lower.contains(r"\node_modules\")
}

fn detect_tool(exe_path: &str, cmdline: &str) -> (String, Option<&'static str>) {
    let (lower_exe, stem_orig) = (exe_path.to_ascii_lowercase(), Path::new(exe_path).file_stem().and_then(|s| s.to_str()).unwrap_or(""));
    let stem = stem_orig.to_ascii_lowercase();
    let rt = match stem.as_str() {
        "node" => Some("i-node"), "python" | "pythonw" => Some("i-python"), "cargo" => Some("i-rust"),
        "postgres" => Some("i-postgres"), "redis-server" => Some("i-redis"), "ollama" => Some("i-ollama"),
        "com.docker.backend" => Some("i-docker"),
        _ if lower_exe.contains(r"\target\debug\") || lower_exe.contains(r"\target\release\") => Some("i-rust"),
        _ if lower_exe.contains(r"\node_modules\") => Some("i-node"),
        _ => None,
    };
    let (mut tokens, mut cur, mut q) = (Vec::new(), String::new(), false);
    for ch in cmdline.chars() {
        match ch {
            '"' => q = !q,
            c if c.is_whitespace() && !q => if !cur.is_empty() { tokens.push(std::mem::take(&mut cur).to_ascii_lowercase()); },
            c => cur.push(c),
        }
    }
    if !cur.is_empty() { tokens.push(cur.to_ascii_lowercase()); }
    let segs: Vec<&str> = tokens.iter().flat_map(|t| t.split(['\\', '/'])).collect();
    let has = |want: &[&str]| segs.iter().any(|s| want.contains(s));
    // Kiểm tra các framework dùng Vite (Remix/Nuxt/Astro) trước Vite để không nhận nhầm.
    for &(keys, name, logo) in &[
        (&["@remix-run", "remix", "remix.js"][..], "Remix", rt), (&["next", "next.js", "next-server"], "Next.js", rt),
        (&["nuxt", "nuxt.mjs", "nuxt.js", "nuxi"], "Nuxt", rt), (&["astro", "astro.js", "astro.mjs"], "Astro", rt),
        (&["webpack", "webpack.js", "webpack-dev-server", "webpack-dev-server.js"], "webpack", rt), (&["@angular"], "Angular", rt),
        (&["vite", "vite.js", "vite.mjs", "vite.exe"], "Vite", Some("i-vite")),
        (&["uvicorn", "uvicorn.exe", "fastapi", "fastapi.exe"], "FastAPI", Some("i-fastapi")),
        (&["manage.py", "django", "django-admin"], "Django", Some("i-python")), (&["flask", "flask.exe"], "Flask", Some("i-python")),
        (&["jupyter", "jupyter-lab", "jupyter-notebook", "jupyter.exe"], "Jupyter", Some("i-python")),
        (&["rails", "puma"], "Rails", None), (&["artisan", "laravel"], "Laravel", None), (&["spring"], "Spring", None),
    ] { if has(keys) { return (name.into(), logo); } }
    if has(&["ng", "ng.js"]) && tokens.iter().any(|t| t == "serve") { return ("Angular".into(), rt); }
    if tokens.iter().any(|t| t.contains("spring-boot") || t.contains("springframework")) { return ("Spring".into(), None); }
    let name = match stem.as_str() {
        "node" => "Node", "bun" => "Bun", "deno" => "Deno", "python" | "pythonw" => "Python",
        "ruby" => "Ruby", "php" => "PHP", "java" => "Java", "dotnet" => ".NET",
        "cargo" => "Cargo", "go" => "Go", "postgres" => "Postgres", "redis-server" => "Redis",
        "mongod" => "MongoDB", "mysqld" => "MySQL", "nginx" => "nginx", "caddy" => "Caddy",
        "ollama" => "Ollama", "com.docker.backend" => "Docker", "wslrelay" => "WSL", _ => stem_orig,
    };
    (name.to_string(), rt)
}

fn find_project_place(cwd: &Path) -> String {
    cwd.ancestors().find(|d| d.join(".git").exists() || d.join("package.json").is_file() || d.join("Cargo.toml").is_file() || d.join("pyproject.toml").is_file())
        .and_then(|d| d.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn image_base(image: &str) -> &str { image.rsplit('/').next().unwrap_or(image).split([':', '@']).next().unwrap_or(image) }

fn docker_image_tool(image: &str) -> (String, Option<&'static str>) {
    let base = image_base(image);
    match base.to_ascii_lowercase().as_str() {
        "postgres" | "postgresql" | "postgis" => ("Postgres".into(), Some("i-postgres")),
        "redis" | "valkey" => ("Redis".into(), Some("i-redis")),
        "ollama" => ("Ollama".into(), Some("i-ollama")),
        "node" => ("Node".into(), Some("i-node")), "python" => ("Python".into(), Some("i-python")),
        "mongo" | "mongodb" => ("MongoDB".into(), Some("i-docker")),
        "mysql" | "mariadb" => ("MySQL".into(), Some("i-docker")),
        "nginx" => ("nginx".into(), Some("i-docker")),
        _ => (base.to_string(), Some("i-docker")),
    }
}

fn probe_http(port: u16, try_v4: bool, try_v6: bool) -> bool {
    let deadline = Instant::now() + Duration::from_millis(300);
    for addr in [try_v4.then_some(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)), try_v6.then_some(SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), port))].into_iter().flatten() {
        let Some(rem) = deadline.checked_duration_since(Instant::now()) else { break };
        let Ok(mut s) = TcpStream::connect_timeout(&addr, rem) else { continue };
        let Some(rem) = deadline.checked_duration_since(Instant::now()) else { break };
        let _ = (s.set_write_timeout(Some(rem)), s.set_read_timeout(Some(rem)));
        let mut buf = [0u8; 16];
        if s.write_all(b"HEAD / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").is_ok()
            && s.read(&mut buf).is_ok_and(|n| n >= 5 && &buf[..5] == b"HTTP/")
        { return true; }
    }
    false
}

/// Docker có đang chạy không, xem qua kênh của nó. Chưa chạy thì khỏi gọi lệnh `docker`, mỗi lần mở bảng đỡ một tiến trình.
fn docker_up() -> bool {
    const PIPES: [&str; 3] = ["docker_engine", "dockerDesktopLinuxEngine", "dockerDesktopWindowsEngine"];
    std::env::var_os("DOCKER_HOST").is_some()
        || std::fs::read_dir(r"\\.\pipe\").is_ok_and(|d| d.flatten().any(|e| PIPES.iter().any(|p| e.file_name() == *p)))
}

fn fetch_docker(with_inspect: bool) -> Option<(Vec<Container>, DockerPorts)> {
    if !docker_up() { return None; }
    let docker = find_in_path("docker", &["exe"])?;
    let raw = run_hidden_with_timeout(&docker, &["ps", "-a", "--format", "json", "--no-trunc"], None, &[], Duration::from_secs(10), None)?;
    let all = parse_docker_ps(Some(&raw), &HashMap::new(), None)?;
    let (mut port_map, mut running_ids) = (HashMap::new(), Vec::new());
    for c in all.iter().filter(|c| c.since.is_some()) {
        for &p in &c.ports { port_map.entry(p).or_insert_with(|| (c.id.clone(), c.image.clone())); }
        if running_ids.len() < MAX_ITEMS { running_ids.push(c.id.clone()); }
    }
    let started = if with_inspect && !running_ids.is_empty() {
        let mut args = vec!["inspect", "--format", "{{.Id}} {{.State.StartedAt}}"];
        args.extend(running_ids.iter().map(String::as_str));
        run_hidden_with_timeout(&docker, &args, None, &[], Duration::from_secs(5), None).map(|out| {
            String::from_utf8_lossy(&out).lines().filter_map(|l| { let (id, ts) = l.trim().split_once(' ')?; Some((id.to_string(), parse_timestamp(ts.trim())?)) }).collect()
        }).unwrap_or_default()
    } else { HashMap::new() };
    Some((parse_docker_ps(Some(&raw), &started, Some(MAX_ITEMS))?, port_map))
}

fn docker_action(id: &str, run: bool) -> bool {
    if id.is_empty() || id.starts_with('-') { return false; }
    let Some(docker) = find_in_path("docker", &["exe"]) else { return false };
    run_hidden_with_timeout(&docker, &[if run { "start" } else { "stop" }, id], None, &[], Duration::from_secs(15), None).is_some()
}

fn parse_docker_ps(raw: Option<&[u8]>, started: &HashMap<String, Unix>, limit: Option<usize>) -> Option<Vec<Container>> {
    let text = String::from_utf8_lossy(raw?);
    let trimmed = text.trim();
    if trimmed.is_empty() { return Some(vec![]); }
    let objs: Vec<Value> = if trimmed.starts_with('[') { serde_json::from_str(trimmed).ok()? }
    else { trimmed.lines().filter(|l| !l.trim().is_empty()).filter_map(|l| serde_json::from_str(l).ok()).collect() };
    let mut rows: Vec<_> = objs.into_iter().filter_map(|v| {
        let id = v["ID"].as_str().filter(|s| !s.is_empty())?.to_string();
        let name = v["Names"].as_str().unwrap_or_default().split(',').next().unwrap_or_default().trim_start_matches('/').to_string();
        let image = v["Image"].as_str().unwrap_or_default().to_string();
        let running = v["State"].as_str().map_or_else(|| v["Status"].as_str().is_some_and(|s| s.starts_with("Up ")), |s| s.eq_ignore_ascii_case("running"));
        let since = running.then(|| started.get(&id).copied().or_else(|| v["StartedAt"].as_str().and_then(parse_timestamp)).or_else(|| v["CreatedAt"].as_str().and_then(parse_timestamp)).unwrap_or(0));
        let mut ports = Vec::new();
        for part in v["Ports"].as_str().unwrap_or_default().split(',') {
            let Some(p) = part.trim().split_once("->").and_then(|(h, _)| h.rsplit(':').next()) else { continue };
            if let Some((a, b)) = p.split_once('-') { if let (Ok(s), Ok(e)) = (a.parse::<u16>(), b.parse::<u16>()) { ports.extend(s..=e.min(s.saturating_add(15))); } }
            else if let Ok(port) = p.parse::<u16>() { ports.push(port); }
        }
        ports.sort_unstable();
        ports.dedup();
        Some((running, Container { id, name, image, since, ports }))
    }).collect();
    rows.sort_by_key(|(running, _)| !*running);
    if let Some(n) = limit { rows.truncate(n); }
    Some(rows.into_iter().map(|(_, c)| c).collect())
}

/// Đọc mốc RFC3339 (`2026-12-24T05:05:00Z`) hoặc `CreatedAt` của Docker (`2026-12-24 12:05:00 +0700 +07`).
fn parse_timestamp(s: &str) -> Option<Unix> {
    let b = s.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || b[13] != b':' || b[16] != b':' { return None; }
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, m, d, hh, mm, ss) = (n(0..4)?, n(5..7)?, n(8..10)?, n(11..13)?, n(14..16)?, n(17..19)?);
    if y < 1970 || !(1..=12).contains(&m) || !(1..=31).contains(&d) || hh > 23 || mm > 59 || ss > 60 { return None; }
    let mut rest = s[19..].trim_start();
    if let Some(after) = rest.strip_prefix('.') { rest = after.trim_start_matches(|c: char| c.is_ascii_digit()).trim_start(); }
    let offset = match rest.as_bytes().first() {
        Some(&sign @ (b'+' | b'-')) => {
            let dig: String = rest[1..].chars().take_while(|c| c.is_ascii_digit() || *c == ':').filter(|&c| c != ':').collect();
            let secs = dig.get(0..2)?.parse::<i64>().ok()? * 3_600 + dig.get(2..4)?.parse::<i64>().ok()? * 60;
            if sign == b'+' { secs } else { -secs }
        }
        _ => 0,
    };
    let (y0, yoe) = (y - i64::from(m <= 2), (y - i64::from(m <= 2)).rem_euclid(400));
    let days = y0.div_euclid(400) * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + (153 * ((m + 9) % 12) + 2) / 5 + d - 719_469;
    Some(days * 86_400 + hh * 3_600 + mm * 60 + ss - offset)
}


#[test]
#[ignore]
fn perf_poll_parents() {
    crate::worker::measure_poll("cha", 6, 60, processes);
    crate::worker::measure_poll("NT", 6, 60, || crate::procs::query_system_processes(&mut Vec::new()).unwrap());
    crate::worker::measure_poll("TCP", 6, 100, tcp_listeners);
}

fn processes() -> Option<HashMap<u32, (u32, String)>> {
    Some(crate::process_names::list().ok()?.into_iter()
        .map(|p| (p.pid, (p.parent, norm_exe(&p.name)))).collect())
}

pub(crate) fn process_dirs() -> Option<Vec<std::path::PathBuf>> {
    let mut paths = vec![];
    for &pid in processes()?.keys() {
        let Some(h) = open_proc(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, pid)
            .or_else(|| open_proc(PROCESS_QUERY_LIMITED_INFORMATION, pid))
        else {
            continue;
        };
        let raw = HANDLE(h.as_raw_handle());
        if let Some(exe) = process_image(raw) {
            paths.push(exe.into());
        }
        if let Some((_, cwd)) = read_peb(raw, false)
            && !cwd.is_empty()
        {
            paths.push(cwd.into());
        }
    }
    Some(paths)
}

// Chỉ gắn nhãn khi đã thấy tiến trình cha còn sống. PID có thể được dùng lại.
fn forgotten(
    snapshot: &HashMap<u32, (u32, String)>,
    parents: &mut HashMap<(u32, u64), (u32, u64)>,
    pid: u32,
    start: u64,
) -> bool {
    let born = |id| {
        let h = open_proc(PROCESS_QUERY_LIMITED_INFORMATION, id)?;
        handle_start(HANDLE(h.as_raw_handle()))
    };
    if let Some(&(parent, time)) = parents.get(&(pid, start)) {
        return !snapshot.is_empty() && (!snapshot.contains_key(&parent) || born(parent).is_some_and(|t| t != time));
    }
    let mut current = pid;
    let mut limit = start;
    for _ in 0..12 {
        let Some(&(parent, _)) = snapshot.get(&current) else {
            break;
        };
        let Some((_, name)) = snapshot.get(&parent) else { break };
        let Some(time) = born(parent).filter(|t| *t <= limit) else {
            break;
        };
        if matches!(name.as_str(), "claude" | "codex") {
            parents.insert((pid, start), (parent, time));
            break;
        }
        current = parent;
        limit = time;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, net::TcpListener as StdTcpListener, os::windows::process::CommandExt, path::PathBuf, process::{Child, Command, Stdio}, thread};

    struct TempDir(PathBuf);
    impl Drop for TempDir { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }
    struct ChildGuard(Child);
    impl Drop for ChildGuard { fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); } }

    #[test]
    fn ram_port_icons_are_bounded() {
        let mut cache = HashMap::new();
        for n in 0..500 {
            port_icon(&mut cache, &n.to_string(), || None);
        }
        assert!(cache.len() <= MAX_ITEMS, "{}", cache.len());
        port_icon(&mut cache, "499", || panic!());
    }

    #[test]
    fn orphan_requires_observed_parent_and_same_listener() {
        let mut parents = HashMap::from([((11, 100), (10, 90))]);
        let snapshot = HashMap::from([(11, (10, "node".into()))]);
        assert!(forgotten(&snapshot, &mut parents, 11, 100));
        assert!(!forgotten(&snapshot, &mut parents, 11, 200));
        assert!(!forgotten(&HashMap::new(), &mut parents, 11, 100));
    }

    #[test]
    fn filters_dev_processes_and_detects_tools() {
        let extra = vec!["myserver.exe".into(), "air".into()];
        for ok in [r"C:\node\node.exe", r"C:\p\target\debug\api.exe", r"D:\w\node_modules\.bin\esbuild.exe", r"C:\t\myserver.exe", r"C:\t\air.exe", r"C:\d\com.docker.backend.exe"] {
            assert!(is_dev_process(ok, &extra), "{ok}");
        }
        assert!(!is_dev_process(r"C:\Windows\System32\svchost.exe", &extra) && !is_dev_process(r"C:\Chrome\chrome.exe", &extra));
        let cases: &[(&str, &str, &str, Option<&str>)] = &[
            (r"C:\node\node.exe", r#"node "D:\web\node_modules\vite\bin\vite.js""#, "Vite", Some("i-vite")),
            (r"C:\node\node.exe", r"node node_modules/next/dist/bin/next dev", "Next.js", Some("i-node")),
            (r"C:\node\node.exe", r"node node_modules/nuxt/bin/nuxt.mjs dev", "Nuxt", Some("i-node")),
            (r"C:\node\node.exe", r"node node_modules/astro/astro.js dev", "Astro", Some("i-node")),
            (r"C:\node\node.exe", r"node node_modules/webpack-dev-server/bin/webpack-dev-server.js", "webpack", Some("i-node")),
            (r"C:\node\node.exe", r"node node_modules/@angular/cli/bin/ng.js serve", "Angular", Some("i-node")),
            (r"C:\node\node.exe", r"node node_modules/@remix-run/dev/dist/cli.js vite:dev", "Remix", Some("i-node")),
            (r"C:\py\python.exe", r"python -m uvicorn app.main:app --reload", "FastAPI", Some("i-fastapi")),
            (r"C:\py\python.exe", r"python manage.py runserver 8000", "Django", Some("i-python")),
            (r"C:\py\python.exe", r"python -m flask run", "Flask", Some("i-python")),
            (r"C:\py\python.exe", r"python -m jupyter lab", "Jupyter", Some("i-python")),
            (r"C:\ruby\ruby.exe", r"ruby bin/rails server", "Rails", None),
            (r"C:\php\php.exe", r"php artisan serve", "Laravel", None),
            (r"C:\jdk\java.exe", r"java -jar target/demo-spring-boot.jar", "Spring", None),
            (r"C:\node\node.exe", r"node D:\next-project\server.js", "Node", Some("i-node")),
            (r"D:\app\target\debug\api.exe", r"api.exe --port 8080", "api", Some("i-rust")),
        ];
        for &(exe, cmd, name, logo) in cases { assert_eq!(detect_tool(exe, cmd), (name.to_string(), logo), "cmd={cmd}"); }
        assert_eq!(docker_image_tool("postgres:17"), ("Postgres".into(), Some("i-postgres")));
        assert_eq!(docker_image_tool("redis:8-alpine"), ("Redis".into(), Some("i-redis")));
        assert_eq!(docker_image_tool("axllent/mailpit:latest"), ("mailpit".into(), Some("i-docker")));
    }

    #[test]
    fn finds_project_folder_walking_up() {
        let dir = std::env::temp_dir().join(format!("pilune-dev-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let tmp = TempDir(dir);
        let (deep, sub, bare) = (tmp.0.join("web-app/src/pages"), tmp.0.join("api-server/crates/api"), tmp.0.join("nothing-here/sub"));
        for d in [&deep, &sub, &bare] { fs::create_dir_all(d).unwrap(); }
        fs::write(tmp.0.join("web-app/package.json"), "{}").unwrap();
        fs::write(tmp.0.join("api-server/Cargo.toml"), "[package]").unwrap();
        assert_eq!((find_project_place(&deep).as_str(), find_project_place(&sub).as_str(), find_project_place(&bare).as_str()), ("web-app", "api-server", ""));
    }

    #[test]
    fn parses_docker_ps_json_and_stopped_docker() {
        assert_eq!(parse_docker_ps(None, &HashMap::new(), Some(MAX_ITEMS)), None);
        assert_eq!(parse_docker_ps(Some(b""), &HashMap::new(), Some(MAX_ITEMS)), Some(vec![]));
        assert_eq!(parse_timestamp("2026-12-24T05:05:00.123Z"), Some(1_798_088_700));
        assert_eq!(parse_timestamp("2026-12-24 12:05:00 +0700 +07"), Some(1_798_088_700));
        assert_eq!(parse_timestamp("0001-01-01T00:00:00Z"), None);
        let json = concat!(
            r#"{"ID":"aaa111","Names":"mailpit","Image":"axllent/mailpit","State":"exited","Status":"Exited (0) 2 hours ago","Ports":""}"#, "\n",
            r#"{"ID":"bbb222","Names":"/api-server-db","Image":"postgres:17","State":"running","Status":"Up 2 hours","Ports":"0.0.0.0:5432->5432/tcp, [::]:5432->5432/tcp, 5433/tcp"}"#, "\n",
            r#"{"ID":"ccc333","Names":"api-server-cache","Image":"redis:8","State":"running","Status":"Up 30 minutes","Ports":"127.0.0.1:6379->6379/tcp"}"#, "\n",
        );
        let started = HashMap::from([("bbb222".into(), 1_798_088_700), ("ccc333".into(), 1_798_094_100)]);
        let list = parse_docker_ps(Some(json.as_bytes()), &started, Some(MAX_ITEMS)).expect("docker chạy phải trả Some");
        assert_eq!((list.len(), list[0].name.as_str(), list[0].since, list[0].ports.as_slice()), (3, "api-server-db", Some(1_798_088_700), &[5432][..]));
        assert_eq!((list[1].name.as_str(), list[1].ports.as_slice(), list[2].name.as_str(), list[2].since), ("api-server-cache", &[6379][..], "mailpit", None));
    }

    #[test]
    fn reads_own_peb_and_tcp_table_and_probes_http() {
        assert_eq!(offset_of!(ProcParams, cmd_line), offset_of!(RTL_USER_PROCESS_PARAMETERS, CommandLine));
        let info = read_proc_info(std::process::id()).expect("đọc PEB chính mình phải thành công");
        assert!(!info.cmdline.is_empty());
        assert_eq!(Path::new(&info.cwd).canonicalize().ok(), std::env::current_dir().and_then(|d| d.canonicalize()).ok());
        let listener = StdTcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(tcp_listeners().iter().any(|l| l.port == port && l.pid == std::process::id() && l.v4));
        let srv = thread::spawn(move || if let Ok((mut s, _)) = listener.accept() {
            let _ = (s.read(&mut [0u8; 64]), s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n"));
        });
        assert!(probe_http(port, true, false));
        let _ = srv.join();
        let bad = StdTcpListener::bind("127.0.0.1:0").unwrap();
        let bad_port = bad.local_addr().unwrap().port();
        let s2 = thread::spawn(move || if let Ok((mut s, _)) = bad.accept() { let _ = s.write_all(b"REDIS\r\n"); });
        assert!(!probe_http(bad_port, true, false));
        let _ = s2.join();
    }

    #[test]
    fn reused_pid_is_not_killed_and_real_child_tree_is_killed() {
        let mut guard = ChildGuard(
            Command::new("cmd.exe").args(["/C", "ping -n 30 127.0.0.1 >nul"]).creation_flags(CREATE_NO_WINDOW.0)
                .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap(),
        );
        let pid = guard.0.id();
        thread::sleep(Duration::from_millis(250));
        let start = read_proc_info(pid).expect("đọc giờ bắt đầu tiến trình con thất bại").start;
        assert!(!kill_verified(pid, start.wrapping_sub(1), |_| true) && guard.0.try_wait().unwrap().is_none());
        assert!(!kill_verified(pid, start, |_| false) && guard.0.try_wait().unwrap().is_none());
        assert!(kill_verified(pid, start, |_| true));
        let deadline = Instant::now() + Duration::from_secs(2);
        // Windows tắt tiến trình con không tức thì, nên phải chờ cả cây.
        let mut gone = || guard.0.try_wait().unwrap().is_some() && descendant_handles(pid, start).is_empty();
        while !gone() && Instant::now() < deadline { thread::sleep(Duration::from_millis(30)); }
        assert!(gone());
    }
}
