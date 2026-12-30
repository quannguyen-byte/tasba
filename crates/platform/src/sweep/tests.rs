use super::*;
use std::{
    fs::{self, OpenOptions},
    os::windows::fs::OpenOptionsExt,
    path::Path,
    process::Command,
};
struct Tree(PathBuf);
impl Tree {
    fn new() -> Self {
        // SAFETY: tạo tên duy nhất cho cây test.
        let p = std::env::temp_dir().join(format!(
            "Pilune-test-{:032x}",
            // SAFETY: tạo GUID không cần tham số.
            unsafe { windows::Win32::System::Com::CoCreateGuid() }
                .unwrap()
                .to_u128()
        ));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
    fn dir(&self, n: &str) -> PathBuf {
        let p = self.0.join(n);
        fs::create_dir_all(&p).unwrap();
        p
    }
}
impl Drop for Tree {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn junction(link: &Path, dest: &Path) {
    assert!(
        Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(link)
            .arg(dest)
            .output()
            .unwrap()
            .status
            .success()
    )
}
fn walk(root: &Root, delete: bool) -> Row {
    let mut r = Row::default();
    root.walk(delete, &Default::default(), &mut r);
    r
}
#[test]
fn junction_and_swap() {
    let t = Tree::new();
    let inner = t.dir(r"cache\sub");
    let outside = t.dir("other");
    let alias = t.0.join("alias");
    junction(&alias, &t.0.join("cache"));
    junction(&alias.join("link"), &outside);
    let keep = outside.join("data");
    fs::write(&keep, b"keep").unwrap();
    fs::write(inner.join("old"), b"old").unwrap();
    assert!(Root::new(&alias,false,&[]).is_none());
    assert!(Root::new(&alias.join("sub"),false,&[]).is_none());
    let root = Root::new(&t.0.join("cache"), false, &[]).unwrap();
    assert_eq!(walk(&root, false).bytes, 3);
    fs::rename(&inner, t.0.join("old")).unwrap();
    junction(&inner, &outside);
    assert_eq!(walk(&root, true).bytes, 0);
    assert!(keep.exists());
    assert!(alias.join("link").exists());
    fs::rename(t.0.join("cache"), t.0.join("moved")).unwrap();
    junction(&t.0.join("cache"), &outside);
    assert_eq!(walk(&root, true).bytes, 0);
    assert!(keep.exists());
}
#[test]
fn readonly_locked_long_unicode_age_and_exclusions() {
    let t = Tree::new();
    let p = t.dir("cache");
    let long = t
        .dir(&format!("cache/{}", "abcdefghij/".repeat(28)))
        .join("dữ liệu 🚀.tmp");
    fs::write(&long, b"ok").unwrap();
    let mut perm = fs::metadata(&long).unwrap().permissions();
    perm.set_readonly(true);
    fs::set_permissions(&long, perm).unwrap();
    let busy = p.join("busy");
    fs::write(&busy, b"busy").unwrap();
    let _lock = OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&busy)
        .unwrap();
    let skip = t.dir("cache/skip");
    fs::write(skip.join("x"), b"keep").unwrap();
    let fresh = Root::new(&p, true, &[]).unwrap();
    assert_eq!(walk(&fresh, true).bytes, 0);
    assert!(long.exists());
    let root = Root::new(&p, false, &[skip.display().to_string()]).unwrap();
    // File nhỏ không thử mở lúc quét nên vẫn tính cả file đang bận, tới lúc dọn mới giữ lại.
    assert_eq!(walk(&root, false).bytes, 6);
    assert_eq!(walk(&root, true).bytes, 2);
    assert!(!long.exists() && busy.exists() && skip.join("x").exists());
    assert!(
        Root::new(
            &PathBuf::from(std::env::var_os("USERPROFILE").unwrap()),
            false,
            &[]
        )
        .is_none()
    )
}
#[test]
fn a_big_busy_file_is_left_out_of_the_scan() {
    let t = Tree::new();
    let p = t.dir("cache");
    let big = p.join("data");
    fs::write(&big, vec![1; 2 << 20]).unwrap();
    let root = Root::new(&p, false, &[]).unwrap();
    assert_eq!(walk(&root, false).bytes, 2 << 20);
    let _lock = OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&big)
        .unwrap();
    assert_eq!(walk(&root, false).bytes, 0);
    assert_eq!(walk(&root, false).kept, 2 << 20);
}
/// App bung ra Temp rồi chạy từ đó: file phụ không bị khoá nhưng xoá đi là app hỏng.
#[test]
fn temp_folder_of_a_running_program_is_kept_whole() {
    let t = Tree::new();
    let p = t.dir("temp");
    for n in ["running", "closed"] {
        let d = t.dir(&format!("temp/{n}"));
        fs::copy(
            r"C:\Windows\System32\ping.exe".replace("C:", &crate::widgets::disks::system_drive()),
            d.join("app.exe"),
        )
        .unwrap();
        fs::write(d.join("data.txt"), b"abc").unwrap();
    }
    let mut child = Command::new(p.join("running/app.exe"))
        .args(["-n", "30", "127.0.0.1"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let mut root = Root::new(&p, true, &[]).unwrap();
    root.set_before(std::time::SystemTime::now() + Duration::from_secs(5));
    let found = walk(&root, false).files;
    let gone = walk(&root, true).files;
    let kept = p.join("running/data.txt").exists();
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(kept);
    assert_eq!((found, gone), (2, 2));
    assert!(!p.join("closed").exists());
}
#[test]
fn project_checks_tracked_and_open() {
    let t = Tree::new();
    let p = &t.0;
    let git = |args: &[&str]| {
        assert!(
            Command::new("git")
                .args(args)
                .current_dir(p)
                .output()
                .unwrap()
                .status
                .success()
        )
    };
    git(&["init"]);
    t.dir("target");
    fs::write(p.join("target/CACHEDIR.TAG"), b"test").unwrap();
    fs::write(p.join(".gitignore"), b"target/\n").unwrap();
    git(&["add", "-f", "target/CACHEDIR.TAG"]);
    t.dir(".git/logs");
    fs::write(p.join(".git/logs/HEAD"), b"test").unwrap();
    let old = std::time::SystemTime::now() - Duration::from_secs(86400 * 31);
    for f in ["index", "HEAD", "logs/HEAD"] {
        OpenOptions::new()
            .write(true)
            .open(p.join(".git").join(f))
            .unwrap()
            .set_modified(old)
            .unwrap()
    }
    let ok = |current| catalog::project_ok(p, "target", 30, current, &Default::default());
    assert!(!ok(None));
    git(&["rm", "--cached", "target/CACHEDIR.TAG"]);
    OpenOptions::new()
        .write(true)
        .open(p.join(".git/index"))
        .unwrap()
        .set_modified(old)
        .unwrap();
    assert!(ok(None));
    assert!(!ok(p.to_str()))
}
#[test]
#[ignore]
fn measure_scan() {
    let start = Instant::now();
    let (tx, rx) = std::sync::mpsc::channel();
    let mut session = Session::default();
    session.ask(
        Ask::Scan(1, Default::default(), vec![]),
        Arc::new(move |ev| {
            if let Event::Sweep(b) = ev {
                let _ = tx.send(b);
            }
        }),
        None,
    );
    let (mut files, mut bytes) = (0, 0);
    loop {
        let b = rx.recv_timeout(Duration::from_secs(600)).unwrap();
        for r in b.rows {
            println!("{:>6} ms · {} · {} file", start.elapsed().as_millis(), r.name, r.files);
            files += r.files;
            bytes += r.bytes
        }
        if b.done {
            break;
        }
    }
    use windows::Win32::System::{ProcessStatus::*, Threading::GetCurrentProcess};
    let mut mem = PROCESS_MEMORY_COUNTERS::default();
    // SAFETY: đọc bộ đếm của chính test.
    unsafe {
        GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut mem,
            size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        )
    }
    .unwrap();
    println!(
        "files={files} bytes={bytes} ms={} peak={}",
        start.elapsed().as_millis(),
        mem.PeakWorkingSetSize
    )
}

#[test]
fn writer_survives_cleanup() {
    let t = Tree::new();
    let p = t.0.join("log");
    fs::write(&p, b"old").unwrap();
    // Ứng dụng mở ghi với FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE (7).
    let writer = OpenOptions::new().write(true).share_mode(7).open(&p).unwrap();
    let mut root = Root::new(&t.0, true, &[]).unwrap();
    root.set_before(std::time::SystemTime::now() + Duration::from_secs(2));
    assert_eq!(walk(&root, true).bytes, 0);
    drop(writer);
    assert!(p.exists());

    // File lớn đang mở ghi với share_mode(7) cũng phải bị bỏ qua ngay lúc quét.
    let big = t.0.join("big.log");
    fs::write(&big, vec![1u8; 2 << 20]).unwrap();
    let big_writer = OpenOptions::new().write(true).share_mode(7).open(&big).unwrap();
    let scan = walk(&root, false);
    assert_eq!(scan.bytes, 3);
    assert_eq!(scan.kept, 2 << 20);
    drop(big_writer);

    // Thư mục con trong Temp có file đang mở ghi với share_mode(7) phải giữ nguyên cả thư mục.
    let sub = t.dir("app_run");
    let sub_log = sub.join("live.log");
    let sub_other = sub.join("helper.dat");
    fs::write(&sub_log, b"run").unwrap();
    fs::write(&sub_other, b"keep").unwrap();
    let live = OpenOptions::new().write(true).share_mode(7).open(&sub_log).unwrap();
    let _ = walk(&root, true);
    drop(live);
    assert!(sub_log.exists() && sub_other.exists());
}

#[test]
fn shared_cache_only_known_children() {
    let t = Tree::new();
    let pip = t.dir("http-v2");
    let http = t.dir("http");
    let wheels = t.dir("wheels");
    t.dir("v3/files/other");
    assert!(catalog::tool_dirs("pnpm", &t.0).is_empty());
    let hash = t.dir("v10/files/ab");
    assert_eq!(catalog::tool_dirs("pnpm", &t.0), vec![hash]);
    let shell = t.dir("chromium_headless_shell-124");
    fs::write(shell.join("INSTALLATION_COMPLETE"), b"").unwrap();
    assert_eq!(catalog::tool_dirs("Playwright", &t.0), vec![shell]);
    let firefox = t.dir("firefox/win64-stable_133.0.3");
    let nightly = t.dir("firefox/win64-133.0a1");
    assert_eq!(catalog::tool_dirs("Puppeteer", &t.0), vec![nightly, firefox]);
    t.dir("archive-video");
    t.dir("anh@@@2026");
    assert!(catalog::tool_dirs("Bun", &t.0).is_empty());
    assert!(catalog::tool_dirs("uv", &t.0).is_empty());
    t.dir("Backup");
    assert_eq!(catalog::tool_dirs("pip", &t.0), vec![http, pip, wheels]);

    let t_go = Tree::new();
    fs::write(t_go.0.join("trim.txt"), b"0").unwrap();
    let hex_dir = t_go.dir("ab");
    t_go.dir("Backup");
    assert_eq!(catalog::tool_dirs("Go build", &t_go.0), vec![hex_dir]);

    let t_pw = Tree::new();
    let browser = t_pw.dir("chromium-1148");
    fs::write(browser.join("INSTALLATION_COMPLETE"), b"").unwrap();
    t_pw.dir("chromium-notes");
    t_pw.dir("Backup");
    assert_eq!(catalog::tool_dirs("Playwright", &t_pw.0), vec![browser]);

    let t_nu = Tree::new();
    let _pkg = t_nu.dir("microsoft.example");
    let ver = t_nu.dir("microsoft.example/1.0.0");
    fs::write(ver.join(".nupkg.metadata"), b"{}").unwrap();
    t_nu.dir("Backup");
    assert_eq!(catalog::tool_dirs("NuGet", &t_nu.0), vec![ver]);

    let t_pptr = Tree::new();
    t_pptr.dir("chrome/winter");
    let chrome = t_pptr.dir("chrome/win64-123");
    t_pptr.dir("Backup");
    assert_eq!(catalog::tool_dirs("Puppeteer", &t_pptr.0), vec![chrome]);

    // Gốc là junction tới thư mục cache: bị chặn trước khi chuẩn hoá.
    let outside = Tree::new();
    outside.dir("http-v2");
    let link = t.0.join("pip-link");
    junction(&link, &outside.0);
    assert!(!no_reparse_in_path(&link));
    assert!(!no_reparse_in_path(&link.join("http-v2")));
}

#[test]
fn offline_is_opt_in() {
    let profile = PathBuf::from(r"C:\Fake\Profile");
    assert!(
        !catalog::chromium_cache_dirs(&profile)
            .iter()
            .any(|x| x.ends_with("CacheStorage"))
    );
    // Lỗi liệt kê tiến trình phải coi như app đang chạy.
    assert!(catalog::process_running_conservative(None, "chrome.exe"));
    assert!(!catalog::process_running_conservative(
        Some(&[(1, "notepad.exe".into())]),
        "chrome.exe"
    ));
    assert!(catalog::process_running_conservative(
        Some(&[(1, "CHROME.EXE".into())]),
        "chrome.exe"
    ));

    // Khi dọn mục ngoại tuyến mà tiến trình đang chạy (dùng tên chính tiến trình test), không được xoá.
    let t = Tree::new();
    let cs = t.dir("Service Worker/CacheStorage");
    fs::write(cs.join("offline.bin"), b"offline-data").unwrap();
    let cur_exe = std::env::current_exe()
        .unwrap()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let leaked: &'static str = Box::leak(cur_exe.into_boxed_str());
    let root = Root::new(&cs, false, &[]).unwrap().with_exe(leaked);
    let mut job = Job {
        row: Row {
            id: "Dữ liệu ngoại tuyến của trang web".into(),
            name: "Dữ liệu ngoại tuyến của trang web".into(),
            group: 3,
            default: false,
            ..Row::default()
        },
        roots: vec![root],
        kind: Kind::Files,
    };
    let (scanned, _) = job.run(false, None, &Default::default());
    assert_eq!(scanned.bytes, 12);
    let (cleaned, _) = job.run(true, None, &Default::default());
    assert_eq!(cleaned.bytes, 0);
    assert!(cs.join("offline.bin").exists());
}

#[test]
fn bin_same_size_different_item() {
    use crate::widgets::bin::{BinCleanOutcome, same_bin};
    let a = vec![b"item-A".to_vec()];
    let b = [b"item-B".to_vec()];
    assert!(!same_bin(&a, b.iter()));
    assert!(same_bin(
        &[b"x".to_vec(), b"y".to_vec()],
        [b"x".to_vec(), b"y".to_vec()].iter()
    ));

    // Cùng dung lượng 4096 byte nhưng danh sách mục đã đổi: phải dừng, không gọi xoá và báo changed.
    let mut called = false;
    let (freed, kept, changed) = clean_bin_with(
        Some(&a),
        4096,
        || Some(4096),
        |expected| {
            called = true;
            if same_bin(expected, b.iter()) {
                BinCleanOutcome::Cleaned
            } else {
                BinCleanOutcome::Changed
            }
        },
    );
    assert!(called);
    assert_eq!((freed, kept, changed), (0, 4096, true));

    // Không có bản chụp (lỗi liệt kê lúc quét): dừng ngay, không được gọi xoá.
    let mut called_none = false;
    let (freed, kept, changed) = clean_bin_with(
        None,
        4096,
        || Some(4096),
        |_| {
            called_none = true;
            BinCleanOutcome::Cleaned
        },
    );
    assert!(!called_none);
    assert_eq!((freed, kept, changed), (0, 4096, true));

    // Danh sách giữ nguyên: chỉ xoá đúng các mục đã quét.
    let mut sizes = [4096u64, 0u64].into_iter();
    let mut deleted: Vec<Vec<u8>> = vec![];
    let (freed, kept, changed) = clean_bin_with(
        Some(&a),
        4096,
        || sizes.next(),
        |expected| {
            deleted = expected.to_vec();
            BinCleanOutcome::Cleaned
        },
    );
    assert_eq!(deleted, a);
    assert_eq!((freed, kept, changed), (4096, 0, false));
}

#[test]
fn synthetic_roots() {
    let tree = Tree::new();
    let dirs: Vec<_> = (0..256).map(|i| {
        let dir = tree.dir(&format!("{i:02x}"));
        fs::write(dir.join("data"), b"x").unwrap();
        dir
    }).collect();
    for cached in [false, true] {
        let start = Instant::now();
        let protected = protected().unwrap();
        for dir in &dirs {
            let root = if cached { Root::checked(dir, false, &[], &protected) } else { Root::new(dir, false, &[]) }.unwrap();
            assert_eq!(walk(&root, false).files, 1);
        }
        println!("synthetic cached={cached} {:?}", start.elapsed());
    }
}
