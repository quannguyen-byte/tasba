use pilune_core::{t, tf};
use super::*;
use crate::repos::{find_in_path, git_dir_of, run_hidden_with_timeout};
use std::{
    env, fs,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    time::SystemTime,
};
fn env_dir(k: &str) -> Option<PathBuf> {
    env::var_os(k).map(PathBuf::from)
}
fn children(p: &Path) -> impl Iterator<Item = PathBuf> {
    fs::read_dir(p)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            e.metadata()
                .is_ok_and(|m| m.is_dir() && m.file_attributes() & 1024 == 0)
        })
        .map(|e| e.path())
}
fn setting(p: &Path, key: &str) -> Option<PathBuf> {
    use std::io::{BufRead, BufReader};
    for line in BufReader::new(fs::File::open(p).ok()?)
        .lines()
        .map_while(Result::ok)
    {
        if let Some((k, v)) = line.split_once('=')
            && k.trim().eq_ignore_ascii_case(key)
        {
            return Some(v.trim().trim_matches('"').into());
        }
    }
    None
}
pub fn project_ok(p: &Path, name: &str, days: u32, current: Option<&str>, c: &Cancel) -> bool {
    if current.is_some_and(|x| {
        x.eq_ignore_ascii_case(&p.to_string_lossy())
            || fs::canonicalize(x).ok() == fs::canonicalize(p).ok()
    }) {
        return false;
    }
    let Some(g) = git_dir_of(p) else { return false };
    let age = Duration::from_secs(
        86400
            * u64::from(if [30, 60, 90].contains(&days) {
                days
            } else {
                30
            }),
    );
    if !["index", "HEAD", "logs/HEAD"].iter().all(|f| {
        fs::metadata(g.join(f))
            .and_then(|m| m.modified())
            .is_ok_and(|t| SystemTime::now().duration_since(t).is_ok_and(|d| d >= age))
    }) {
        return false;
    }
    let b = p.join(name);
    if !b.is_dir() || fs::symlink_metadata(&b).map_or(true, |m| m.file_attributes() & 1024 != 0) {
        return false;
    }
    match name {
        "target" if !b.join("CACHEDIR.TAG").is_file() && !b.join(".rustc_info.json").is_file() => {
            return false;
        }
        "node_modules" if !p.join("package.json").is_file() => return false,
        ".venv" if !b.join("pyvenv.cfg").is_file() => return false,
        _ => (),
    }
    let Some(git) = find_in_path("git", &["exe"]) else {
        return false;
    };
    let run = |args: &[&str]| {
        run_hidden_with_timeout(
            &git,
            args,
            Some(p),
            &[("GIT_OPTIONAL_LOCKS", "0")],
            Duration::from_secs(4),
            Some(&|| stopped(c)),
        )
    };
    run(&["check-ignore", "--", name]).is_some()
        && run(&["ls-files", "--", name]).is_some_and(|x| x.is_empty())
}
fn is_plain_dir(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok_and(|m| m.is_dir() && m.file_attributes() & 1024 == 0)
}
pub(super) fn process_running_conservative(procs: Option<&[(u32, String)]>, exe: &str) -> bool {
    // Lỗi liệt kê tiến trình thì coi như app đang chạy để tránh xoá kho đang mở.
    procs.is_none_or(|list| list.iter().any(|(_, n)| n.eq_ignore_ascii_case(exe)))
}
/// Chỉ các thư mục cache thuần của nhân Chromium; tuyệt đối không gồm Service Worker/CacheStorage.
pub(super) fn chromium_cache_dirs(p: &Path) -> Vec<PathBuf> {
    [
        "Cache",
        "Code Cache",
        "GPUCache",
        "DawnCache",
        "GrShaderCache",
        "ShaderCache",
    ]
    .map(|x| p.join(x))
    .into()
}
fn numbered(name: &str, prefixes: &[&str]) -> bool {
    prefixes.iter().any(|p| name.strip_prefix(p).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())))
}
/// Chỉ trả về các thư mục con thuộc đúng công cụ bên trong `real`, bỏ qua thư mục lạ dùng chung gốc.
pub(super) fn tool_dirs(name: &str, real: &Path) -> Vec<PathBuf> {
    let exact = |names: &[&str]| -> Vec<PathBuf> {
        names
            .iter()
            .map(|n| real.join(n))
            .filter(|p| is_plain_dir(p))
            .collect()
    };
    let mut out = match name {
        "pnpm" => exact(&["v3/files", "v10/files", "v11/files"]).into_iter()
            .flat_map(|d| children(&d).filter(|p| {
                let n = p.file_name().unwrap_or_default().to_string_lossy();
                n.len() == 2 && n.bytes().all(|b| b.is_ascii_hexdigit())
            }).collect::<Vec<_>>()).collect(),
        "Yarn" => exact(&["v6", "v4"]).into_iter().flat_map(|d| {
            children(&d).filter(|p| p.file_name().unwrap_or_default().to_string_lossy().starts_with("npm-")
                && is_plain_dir(&p.join("node_modules"))).collect::<Vec<_>>()
        }).collect(),
        // Bun dùng tên gói tuỳ ý, không có thư mục con cố định để dọn an toàn.
        "pip" if is_plain_dir(&real.join("http-v2")) => exact(&["http-v2", "http", "wheels"]),
        "uv" if real.join("CACHEDIR.TAG").is_file() => children(real).filter(|d| {
            numbered(&d.file_name().unwrap_or_default().to_string_lossy(),
                &["archive-v", "wheels-v", "simple-v", "sdists-v", "built-wheels-v", "builds-v"])
        }).collect(),
        "Go build" => {
            if !real.join("trim.txt").is_file() {
                vec![]
            } else {
                children(real)
                    .filter(|d| {
                        let n = d.file_name().unwrap_or_default().to_string_lossy();
                        n.len() == 2 && n.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                    })
                    .collect()
            }
        }
        "NuGet" => children(real).flat_map(|d| {
            children(&d).filter(|v| v.join(".nupkg.metadata").is_file()).collect::<Vec<_>>()
        }).collect(),
        "Gradle" if is_plain_dir(&real.join("modules-2/files-2.1")) => children(real)
            .filter(|d| {
                let n = d.file_name().unwrap_or_default().to_string_lossy();
                n == "modules-2" || numbered(&n, &["jars-", "transforms-", "build-cache-"])
            }).collect(),
        "Playwright" => {
            let valid = |d: &Path, prefixes: &[&str]| numbered(&d.file_name().unwrap_or_default().to_string_lossy(), prefixes)
                && d.join("INSTALLATION_COMPLETE").is_file();
            let kids: Vec<PathBuf> = children(real).collect();
            let has_browser = kids
                .iter()
                .any(|d| valid(d, &["chromium-", "chromium_headless_shell-", "firefox-", "webkit-"]));
            if !has_browser {
                vec![]
            } else {
                kids.into_iter()
                    .filter(|d| {
                        valid(
                            d,
                            &[
                                "chromium-",
                                "chromium_headless_shell-",
                                "firefox-",
                                "webkit-",
                                "ffmpeg-",
                            ],
                        )
                    })
                    .collect()
            }
        }
        "Puppeteer" => exact(&["chrome", "chrome-headless-shell", "firefox", "chromedriver"])
            .into_iter()
            .flat_map(|d| children(&d).filter(|c| {
                let n = c.file_name().unwrap_or_default().to_string_lossy();
                let Some(mut v) = n.strip_prefix("win32-").or_else(|| n.strip_prefix("win64-")) else { return false };
                if d.ends_with("firefox") {
                    v = ["stable_", "beta_", "nightly_"].iter().find_map(|p| v.strip_prefix(p)).unwrap_or(v);
                    if let Some((base, build)) = v.rsplit_once(['a', 'b'])
                        && !build.is_empty() && build.bytes().all(|b| b.is_ascii_digit())
                    {
                        v = base;
                    }
                }
                v.split('.').all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            }).collect::<Vec<_>>()).collect(),
        _ => vec![],
    };
    out.sort();
    out
}
pub fn list(cfg: &Config, repos: Vec<String>, current: Option<&str>, c: &Cancel) -> Vec<Job> {
    let (Some(l), Some(a), Some(h)) = (
        env_dir("LOCALAPPDATA"),
        env_dir("APPDATA"),
        env_dir("USERPROFILE"),
    ) else {
        return vec![];
    };
    let procs = crate::clean::processes().ok();
    let running = |exe: &str| process_running_conservative(procs.as_deref(), exe);
    let running_confirmed = |exe: &str| {
        procs
            .as_deref()
            .is_some_and(|list| list.iter().any(|(_, n)| n.eq_ignore_ascii_case(exe)))
    };
    let mut jobs = vec![];
    let protected = protected();
    let mut seen = std::collections::HashSet::new();
    let mut add =
        |name: &str, group, default, note: &str, paths: Vec<PathBuf>, kind: Kind, exe: &str| {
            if stopped(c) {
                return;
            }
            let mut roots = vec![];
            for p in paths {
                let Some(protected) = &protected else { break };
                if let Some(root) = Root::checked(&p, name == "File tạm của bạn", &cfg.ignored, protected) {
                    if root.path.join(".git").exists()
                        || root.path.join("Cargo.toml").is_file()
                        || root.path.join("package.json").is_file()
                    {
                        continue;
                    }
                    let leaf = |p: &Path| {
                        p.file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .to_lowercase()
                    };
                    if leaf(&root.path) != leaf(&p) {
                        continue;
                    }
                    if seen.insert(root.path.clone()) {
                        roots.push(root)
                    }
                }
            }
            if roots.is_empty() && matches!(kind, Kind::Files | Kind::Project(..)) {
                return;
            }
            let id = match &kind {
                Kind::Project(p, _) => format!("repo:{}", p.display()),
                _ => name.into(),
            };
            // Giữ nguyên id và tên thư mục dự án khi đổi ngôn ngữ.
            let name = match (group, name) {
                (0, "File tạm của bạn") => t!("File tạm của bạn", "Your temp files"),
                (0, "Ảnh thu nhỏ") => t!("Ảnh thu nhỏ", "Thumbnails"),
                (0, "Cache shader") => t!("Cache shader", "Shader cache"),
                (0, "Báo lỗi app") => t!("Báo lỗi app", "App error reports"),
                (0, "Thùng rác") => t!("Thùng rác", "Recycle bin"),
                (2, "Log npm") => t!("Log npm", "npm logs"),
                _ => name,
            };
            let note = if !exe.is_empty() && running(exe) {
                tf!("{note} · Đóng {name} để dọn được nhiều hơn", "{note} · Close {name} to remove more")
            } else {
                note.to_owned()
            };
            jobs.push(Job {
                row: Row {
                    name: name.into(),
                    group,
                    default,
                    note,
                    id,
                    pending: true,
                    ..Row::default()
                },
                roots,
                kind,
            });
        };
    let temp = env::temp_dir();
    if temp
        .file_name()
        .is_some_and(|x| ["temp", "tmp"].contains(&x.to_string_lossy().to_lowercase().as_str()))
    {
        add(
            "File tạm của bạn",
            0,
            true,
            t!("An toàn · Cũ hơn 24 giờ", "Safe · Over 24 hours old"),
            vec![temp],
            Kind::Files,
            "",
        )
    }
    add(
        "Ảnh thu nhỏ",
        0,
        true,
        t!("An toàn · Windows tạo lại", "Safe · Windows rebuilds"),
        vec![],
        Kind::Handler("Thumbnail Cache"),
        "",
    );
    add(
        "Cache shader",
        0,
        true,
        t!("An toàn · Đồ hoạ", "Safe · Graphics"),
        ["NVIDIA/DXCache", "NVIDIA/GLCache", "AMD/DxCache"]
            .map(|x| l.join(x))
            .into(),
        Kind::Handler("D3D Shader Cache"),
        "",
    );
    add(
        "Báo lỗi app",
        0,
        true,
        t!("Mất hẳn · Bản ghi sự cố", "Permanent · Crash logs"),
        vec![l.join("CrashDumps")],
        Kind::Handler("Windows Error Reporting Files"),
        "",
    );
    add(
        "Thùng rác",
        0,
        false,
        t!("Mất hẳn · Tất cả ổ đĩa", "Permanent · All drives"),
        vec![],
        Kind::Bin(None),
        "",
    );
    let npm = env_dir("npm_config_cache")
        .or_else(|| setting(&h.join(".npmrc"), "cache"))
        .unwrap_or(l.join("npm-cache"));
    let cargo = env_dir("CARGO_HOME").unwrap_or(h.join(".cargo"));
    let pn = env_dir("PNPM_HOME").unwrap_or(l.join("pnpm"));
    let pip = env_dir("PIP_CACHE_DIR")
        .or_else(|| setting(&a.join("pip/pip.ini"), "cache-dir"))
        .or_else(|| setting(&h.join("pip/pip.ini"), "cache-dir"))
        .unwrap_or(l.join("pip/Cache"));
    let tool = t!("Tải lại · Cache công cụ", "Download again · Tool cache");
    if npm.join("_cacache/index-v5").is_dir() {
        add(
            "npm",
            2,
            false,
            tool,
            vec![npm.join("_cacache"), npm.join("_npx")],
            Kind::Files,
            "",
        );
        add(
            "Log npm",
            2,
            true,
            t!("An toàn · Nhật ký", "Safe · Logs"),
            vec![npm.join("_logs")],
            Kind::Files,
            "",
        )
    }
    if cargo.join("registry/index").is_dir() {
        add(
            "Cargo",
            2,
            false,
            tool,
            ["registry/cache", "registry/src", "git/checkouts"]
                .map(|x| cargo.join(x))
                .into(),
            Kind::Files,
            "",
        )
    }
    for (name, p) in [
        (
            "pnpm",
            env_dir("npm_config_store_dir")
                .or_else(|| setting(&h.join(".npmrc"), "store-dir"))
                .unwrap_or(pn.join("store")),
        ),
        (
            "Yarn",
            env_dir("YARN_CACHE_FOLDER").unwrap_or(l.join("Yarn/Cache")),
        ),
        ("pip", pip),
        (
            "uv",
            env_dir("UV_CACHE_DIR").unwrap_or(l.join("uv/cache")),
        ),
        (
            "Go build",
            env_dir("GOCACHE").unwrap_or(l.join("go-build")),
        ),
        (
            "NuGet",
            env_dir("NUGET_PACKAGES").unwrap_or(h.join(".nuget/packages")),
        ),
        (
            "Gradle",
            env_dir("GRADLE_USER_HOME")
                .unwrap_or(h.join(".gradle"))
                .join("caches"),
        ),
        (
            "Playwright",
            env_dir("PLAYWRIGHT_BROWSERS_PATH").unwrap_or(l.join("ms-playwright")),
        ),
        (
            "Puppeteer",
            env_dir("PUPPETEER_CACHE_DIR").unwrap_or(h.join(".cache/puppeteer")),
        ),
    ] {
        if !no_reparse_in_path(&p) || p == h {
            continue;
        }
        let Some(real) = fs::canonicalize(&p).ok() else {
            continue;
        };
        let leaf = real
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase();
        let tool_name = name
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_lowercase();
        if !(leaf.contains(&tool_name)
            || leaf.contains("cache")
            || matches!(
                (name, leaf.as_str()),
                ("pnpm", "store") | ("NuGet", "packages") | ("Gradle", "caches")
            ))
        {
            continue;
        }
        if real.join(".git").exists()
            || real.join("package.json").exists()
            || real.join("Cargo.toml").exists()
        {
            continue;
        }
        let dirs = tool_dirs(name, &real);
        if !dirs.is_empty() {
            add(name, 2, false, tool, dirs, Kind::Files, "")
        }
    }
    let cache = t!("An toàn · App tạo lại", "Safe · App rebuilds");
    let mut offline_targets: Vec<(PathBuf, &'static str)> = vec![];
    // Chỉ các thư mục cache thuần của nhân Chromium. Cookie, phiên đăng nhập, Local Storage và CacheStorage không nằm ở mục chọn sẵn.
    let mut collect_chromium = |p: PathBuf, exe: &'static str| {
        offline_targets.push((p.join("Service Worker/CacheStorage"), exe));
        chromium_cache_dirs(&p)
    };
    for (name, dir, exe) in [
        ("VS Code", "Code", "Code.exe"),
        ("Cursor", "Cursor", "Cursor.exe"),
        ("Windsurf", "Windsurf", "Windsurf.exe"),
        ("VSCodium", "VSCodium", "VSCodium.exe"),
    ] {
        add(
            name,
            2,
            true,
            cache,
            [
                "Cache",
                "CachedData",
                "CachedExtensionVSIXs",
                "Code Cache",
                "GPUCache",
                "logs",
            ]
            .map(|x| a.join(dir).join(x))
            .into(),
            Kind::Files,
            exe,
        )
    }
    let mut versions = std::collections::BTreeMap::<String, Vec<(Vec<u32>, PathBuf)>>::new();
    for p in children(&l.join("JetBrains")) {
        let n = p.file_name().unwrap_or_default().to_string_lossy();
        if let Some(i) = n.find(|c: char| c.is_ascii_digit())
            && let Ok(v) = n[i..]
                .split('.')
                .map(str::parse)
                .collect::<Result<Vec<u32>, _>>()
        {
            versions.entry(n[..i].into()).or_default().push((v, p))
        }
    }
    for (brand, mut v) in versions {
        v.sort();
        v.pop();
        add(
            &format!("JetBrains {brand}"),
            2,
            true,
            t!("An toàn · Bản cũ", "Safe · Old versions"),
            v.into_iter()
                .flat_map(|(_, p)| [p.join("caches"), p.join("log")])
                .collect(),
            Kind::Files,
            "",
        )
    }
    if running_confirmed("dockerd.exe") || running_confirmed("com.docker.backend.exe") {
        add(
            "Docker",
            2,
            false,
            t!("Tải lại · Build cache", "Download again · Build cache"),
            vec![],
            Kind::Docker,
            "",
        )
    }
    for (name, dir, exe) in [
        ("Edge", "Microsoft/Edge/User Data", "msedge.exe"),
        ("Chrome", "Google/Chrome/User Data", "chrome.exe"),
        (
            "Brave",
            "BraveSoftware/Brave-Browser/User Data",
            "brave.exe",
        ),
        ("Vivaldi", "Vivaldi/User Data", "vivaldi.exe"),
        ("Opera", "Opera Software/Opera Stable", "opera.exe"),
        ("Cốc Cốc", "CocCoc/Browser/User Data", "browser.exe"),
        (
            "Arc",
            "Packages/TheBrowserCompany.Arc_ttt1ap7aakyb4/LocalCache/Local/Arc/User Data",
            "Arc.exe",
        ),
        ("Discord", "discord", "discord.exe"),
        ("Slack", "Slack", "slack.exe"),
        ("Teams", "Microsoft/Teams", "ms-teams.exe"),
    ] {
        let base = if ["Discord", "Slack", "Teams"].contains(&name) {
            a.join(dir)
        } else {
            l.join(dir)
        };
        let mut profiles = vec![base.clone()];
        if name == "Opera" {
            profiles.push(a.join(dir));
        }
        if name == "Teams" {
            profiles.push(l.join(
                "Packages/MSTeams_8wekyb3d8bbwe/LocalCache/Microsoft/MSTeams/EBWebView/Default",
            ))
        }
        profiles.extend(children(&base).filter(|p| {
            p.join("Preferences").is_file()
                || p.file_name()
                    .is_some_and(|x| x == "Default" || x.to_string_lossy().starts_with("Profile "))
        }));
        add(
            name,
            3,
            true,
            cache,
            profiles
                .into_iter()
                .flat_map(|p| collect_chromium(p, exe))
                .collect(),
            Kind::Files,
            exe,
        )
    }
    for (n, d, exe) in [
        ("Firefox", "Mozilla/Firefox/Profiles", "firefox.exe"),
        ("Zen", "zen/Profiles", "zen.exe"),
    ] {
        add(
            n,
            3,
            true,
            cache,
            children(&l.join(d))
                .flat_map(|p| [p.join("cache2"), p.join("startupCache")])
                .collect(),
            Kind::Files,
            exe,
        )
    }
    add(
        "Spotify",
        3,
        true,
        cache,
        // `Storage` là chỗ nhạc đã tải về nghe ngoại tuyến, không phải cache.
        [l.join("Spotify/Data")]
            .into_iter()
            .chain(collect_chromium(l.join("Spotify/Browser"), "Spotify.exe"))
            .collect(),
        Kind::Files,
        "Spotify.exe",
    );
    add(
        "Epic",
        3,
        true,
        cache,
        children(&l.join("EpicGamesLauncher/Saved"))
            .filter(|p| {
                p.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .starts_with("webcache")
            })
            .flat_map(|p| collect_chromium(p, "EpicGamesLauncher.exe"))
            .collect(),
        Kind::Files,
        "EpicGamesLauncher.exe",
    );
    add(
        "Steam",
        3,
        true,
        cache,
        [l.join("Steam/htmlcache"), l.join("Steam/htmlcache/Default")]
            .into_iter()
            .flat_map(|p| collect_chromium(p, "steam.exe"))
            .collect(),
        Kind::Files,
        "steam.exe",
    );
    for repo in repos {
        if stopped(c) {
            break;
        }
        let p = PathBuf::from(repo);
        let paths = [
            "target",
            "node_modules",
            ".next",
            ".nuxt",
            ".svelte-kit",
            ".turbo",
            ".parcel-cache",
            ".gradle",
            "__pycache__",
            ".pytest_cache",
            ".mypy_cache",
            ".venv",
        ]
        .into_iter()
        .filter(|n| p.join(n).is_dir() && project_ok(&p, n, cfg.project_days, current, c))
        .map(|n| p.join(n))
        .collect();
        add(
            &p.file_name().unwrap_or_default().to_string_lossy(),
            4,
            false,
            t!("Tải lại · Thư mục build", "Download again · Build folders"),
            paths,
            Kind::Project(p.clone(), cfg.project_days),
            "",
        )
    }
    if !stopped(c) {
        let mut offline_roots = vec![];
        for (p, exe) in offline_targets {
            if running(exe) {
                continue;
            }
            if let Some(protected) = &protected
                && let Some(root) = Root::checked(&p, false, &cfg.ignored, protected)
                && seen.insert(root.path.clone())
            {
                offline_roots.push(root.with_exe(exe));
            }
        }
        if !offline_roots.is_empty() {
            jobs.push(Job {
                row: Row {
                    id: "Dữ liệu ngoại tuyến của trang web".into(),
                    name: t!("Dữ liệu ngoại tuyến của trang web", "Offline site data").into(),
                    group: 3,
                    default: false,
                    note: t!("Có thể mất dữ liệu ngoại tuyến của trang web · Đóng trình duyệt trước khi dọn", "May delete offline site data · Close browser before cleanup")
                        .into(),
                    pending: true,
                    ..Row::default()
                },
                roots: offline_roots,
                kind: Kind::Files,
            });
        }
    }
    jobs
}
