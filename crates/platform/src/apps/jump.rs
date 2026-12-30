//! Read only the Tasks category of a local Windows custom Jump List.
use super::*;
use std::io::Read;
use std::os::windows::process::CommandExt;
use windows::Win32::Storage::EnhancedStorage::PKEY_Title;
use windows::Win32::System::Com::IPersistStream;
use windows::Win32::UI::Shell::SHCreateMemStream;

const END: &[u8] = &[0xab, 0xfb, 0xbf, 0xba];
const LINK: &[u8] = &[
    1, 20, 2, 0, 0, 0, 0, 0, 192, 0, 0, 0, 0, 0, 0, 70, 76, 0, 0, 0, 1, 20, 2, 0, 0, 0, 0, 0, 192,
    0, 0, 0, 0, 0, 0, 70,
];

// Explorer's filename convention for an explicit AppUserModelID.
fn key(id: &str) -> u64 {
    let mut crc = u64::MAX;
    for byte in id.to_uppercase().encode_utf16().flat_map(u16::to_le_bytes) {
        crc ^= byte as u64;
        for _ in 0..8 {
            crc = (crc >> 1) ^ ((crc & 1) * 0x92c64265d32139a4);
        }
    }
    crc
}

fn category(data: &[u8]) -> Option<&[u8]> {
    if !data.starts_with(&2u32.to_le_bytes()) || !data.ends_with(END) {
        return None;
    }
    let mut rest = data.get(12..)?;
    for _ in 0..32 {
        let end = rest.windows(4).position(|w| w == END)?;
        let part = &rest[..end];
        if part.starts_with(&2u32.to_le_bytes()) {
            let count = u32::from_le_bytes(part.get(4..8)?.try_into().ok()?);
            return (1..=64).contains(&count).then_some(&part[8..]);
        }
        rest = &rest[end + 4..];
    }
    None
}

struct Task {
    title: String,
    args: String,
}

fn decode(bytes: &[u8], exe: &str) -> Option<Task> {
    // SAFETY: COM stays on this worker. Load from a bounded in-memory stream,
    // never resolve the link or execute its target via the shell.
    unsafe {
        let stream = SHCreateMemStream(Some(bytes))?;
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        link.cast::<IPersistStream>().ok()?.Load(&stream).ok()?;
        let mut buf = [0u16; 4096];
        link.GetPath(
            &mut buf,
            &mut WIN32_FIND_DATAW::default(),
            SLGP_RAWPATH.0 as u32,
        )
        .ok()?;
        let path = expand_env_vars(&utf16_nul_to_string(&buf));
        if path.to_lowercase() != exe.to_lowercase() {
            return None;
        }
        let store = link.cast::<IPropertyStore>().ok()?;
        let mut pv = store.GetValue(&PKEY_Title).ok()?;
        let title = PropVariantToStringAlloc(&pv)
            .ok()
            .and_then(take_cotask_pwstr);
        let _ = PropVariantClear(&mut pv);
        let title = title?.trim().to_owned();
        if title.is_empty() || title.len() > 512 || title.chars().any(char::is_control) {
            return None;
        }
        buf.fill(0);
        link.GetArguments(&mut buf).ok()?;
        if buf[buf.len() - 2] != 0 {
            return None;
        }
        Some(Task {
            title,
            args: utf16_nul_to_string(&buf),
        })
    }
}

fn parse(data: &[u8], exe: &str) -> Vec<Task> {
    let Some(part) = category(data) else {
        return vec![];
    };
    let mut starts: Vec<_> = part
        .windows(LINK.len())
        .enumerate()
        .filter_map(|(i, w)| (w == LINK).then_some(i))
        .take(65)
        .collect();
    if starts.first() != Some(&0) || starts.len() > 64 {
        return vec![];
    }
    starts.push(part.len());
    let mut tasks = Vec::new();
    for range in starts.windows(2) {
        if let Some(task) = decode(&part[range[0] + 16..range[1]], exe)
            && !tasks.iter().any(|t: &Task| t.title == task.title)
        {
            tasks.push(task);
            if tasks.len() == 12 {
                break;
            }
        }
    }
    tasks
}

fn load(id: &str, wins: &[WindowId]) -> Option<(String, Vec<Task>)> {
    if crate::clips::is_self_elevated() {
        return None;
    }
    let _com = ComGuard::init();
    let link = is_shortcut(Path::new(id))
        .then(|| read_shortcut(Path::new(id)))
        .flatten();
    let appid = link.as_ref().and_then(|l| l.aumid.as_deref()).unwrap_or(id);
    let dir = PathBuf::from(std::env::var_os("APPDATA")?)
        .join(r"Microsoft\Windows\Recent\CustomDestinations");
    let file =
        std::fs::File::open(dir.join(format!("{:x}.customDestinations-ms", key(appid)))).ok()?;
    let mut data = Vec::new();
    file.take(1_048_577).read_to_end(&mut data).ok()?;
    if data.len() > 1_048_576 || category(&data).is_none() {
        return None;
    }
    let exe = if let Some(l) = link {
        l.target?
    } else if looks_like_path(id) {
        id.to_owned()
    } else {
        wins.iter()
            .find_map(|&w| {
                let h = HWND(w as _);
                let (aid, path) = query_process_identity(effective_window_pid(h)?);
                let actual = window_aumid(h).or(aid)?;
                actual.eq_ignore_ascii_case(id).then_some(path)?
            })
            .or_else(|| link_target(id))
            .or_else(|| shortcut_for(&shortcuts(), id)?.target.clone())?
    };
    if exe.as_bytes().get(1..3) != Some(b":\\")
        || !exe.to_ascii_lowercase().ends_with(".exe")
        || !Path::new(&exe).is_file()
    {
        return None;
    }
    let tasks = parse(&data, &exe);
    Some((exe, tasks))
}

pub fn titles(id: &str, wins: &[WindowId]) -> Vec<String> {
    load(id, wins)
        .map(|(_, tasks)| tasks.into_iter().map(|t| t.title).collect())
        .unwrap_or_default()
}

pub fn run(id: &str, wins: &[WindowId], title: &str) -> io::Result<()> {
    let (exe, tasks) = load(id, wins).ok_or(io::ErrorKind::NotFound)?;
    let task = tasks
        .into_iter()
        .find(|t| t.title == title)
        .ok_or(io::ErrorKind::NotFound)?;
    std::process::Command::new(exe)
        .raw_arg(task.args)
        .spawn()
        .map(|_| ())
}

#[test]
fn jump_list_names_and_malformed_categories() {
    assert_eq!(key("Chrome"), 0x5d696d521de238c3);
    assert_eq!(key("msedge"), 0xccba5a5986c77e43);
    for len in 0..64 {
        assert!(category(&vec![0; len]).is_none());
    }
    let mut bytes = vec![2, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0];
    bytes.extend(END);
    bytes.extend([2, 0, 0, 0, 1, 0, 0, 0, 42]);
    bytes.extend(END);
    assert_eq!(category(&bytes), Some(&[42][..]));
    assert!(parse(&bytes, "test.exe").is_empty());
}

#[test]
#[ignore = "requires a local Jump List and matching executable"]
fn read_local_tasks_without_launching() {
    let _com = ComGuard::init();
    let id = std::env::var("PILUNE_TEST_APPID").unwrap();
    let exe = std::env::var("PILUNE_TEST_EXE").unwrap();
    let path = PathBuf::from(std::env::var_os("APPDATA").unwrap())
        .join(r"Microsoft\Windows\Recent\CustomDestinations")
        .join(format!("{:x}.customDestinations-ms", key(&id)));
    let data = std::fs::read(path).unwrap();
    let tasks = parse(&data, &exe);
    assert!(!tasks.is_empty());
    assert!(parse(&data, "unrelated.exe").is_empty());
    eprintln!("{} matching tasks", tasks.len());
}
