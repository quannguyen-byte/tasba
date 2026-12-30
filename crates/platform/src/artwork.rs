//! Tải bìa album động thẳng từ Apple (`itunes.apple.com`, `music.apple.com`, `mvod.itunes.apple.com`),
//! lưu đệm tối đa 200 MB tại `%LOCALAPPDATA%\Pilune\motion-cover`, và phát ngoài tiến trình qua `pilune.exe --motion-cover`.

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use pilune_core::artwork::{
    self, ArtKey, extract_mp4_url_with, extract_square_video_url_with, is_allowed_apple_url,
    is_valid_mp4, normalize, pick_album_result, pick_hls_variant_with, pick_song_result,
    primary_artist,
};
use pilune_core::data::Pic;
use pilune_core::msg::{Emit, Event};
use serde::{Deserialize, Serialize};
use windows::Globalization::GeographicRegion;
use windows::Networking::Connectivity::{NetworkCostType, NetworkInformation};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

pub use crate::art_worker::{ArtPlayer, WORKER_ARG, run_worker};

use crate::http::{self, percent_encode};
use crate::worker;

/// Giới hạn bộ nhớ đệm đĩa mặc định: 200 MB.
pub const MAX_CACHE_BYTES: u64 = 200 * 1024 * 1024;
/// Thử lại sau một tuần vì đôi khi Apple bổ sung video sau ngày phát hành.
pub const NEGATIVE_TTL_SECS: u64 = 7 * 86_400;
/// Chờ bài hát đứng yên trước khi hỏi mạng.
pub const DEBOUNCE: Duration = Duration::from_millis(220);
/// Giới hạn tải: trang HTML 2 MB, JSON/m3u8 256 KB, clip MP4 12 MB.
pub const PAGE_LIMIT: usize = 2 * 1024 * 1024;
pub const PLAYLIST_LIMIT: usize = 256 * 1024;
pub const CLIP_LIMIT: usize = 12 * 1024 * 1024;
pub const HTTP_TIMEOUT: Duration = Duration::from_secs(10);

const INDEX_FILE: &str = "index.json";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct CacheIndex {
    /// Tên file `.mp4` -> mốc giây Unix lần dùng gần nhất.
    #[serde(default)]
    used: HashMap<String, u64>,
    /// Khoá album không có bìa động -> mốc giây Unix lần kiểm tra.
    #[serde(default)]
    miss: HashMap<String, u64>,
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn fnv1a_hex(s: &str) -> String {
    let h = s.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |acc, b| {
        (acc ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("{h:016x}")
}

fn album_cache_id(key: &ArtKey) -> String {
    let a = normalize(&key.artist);
    let b = if key.album.trim().is_empty() {
        normalize(&key.title)
    } else {
        normalize(&key.album)
    };
    fnv1a_hex(&format!("{a}|{b}"))
}

fn clip_file_name(key: &ArtKey) -> String {
    format!("{}_{}.mp4", album_cache_id(key), key.quality.key())
}

fn read_index(dir: &Path) -> CacheIndex {
    fs::read(dir.join(INDEX_FILE))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn write_index(dir: &Path, idx: &CacheIndex) {
    let _ = fs::create_dir_all(dir);
    let Ok(bytes) = serde_json::to_vec(idx) else {
        return;
    };
    let tmp = dir.join(format!("index.{}.tmp", std::process::id()));
    if fs::write(&tmp, &bytes).is_ok() {
        let _ = fs::rename(&tmp, dir.join(INDEX_FILE));
    }
}

fn looks_like_cached_mp4(path: &Path) -> bool {
    let Ok(mut f) = fs::File::open(path) else {
        return false;
    };
    let Ok(meta) = f.metadata() else {
        return false;
    };
    let len = meta.len() as usize;
    if !(24..=CLIP_LIMIT).contains(&len) {
        return false;
    }
    let mut head = [0u8; 64];
    let n = f.read(&mut head).unwrap_or(0);
    if n < 16 {
        return false;
    }
    let ftyp_size = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
    ftyp_size >= 16 && ftyp_size + 8 <= len && &head[4..8] == b"ftyp"
}

/// Kiểm tra kết nối hiện tại có đang tính tiền theo dung lượng (metered) hay không.
pub fn is_metered_network() -> bool {
    let _com = crate::icons::ComGuard::init();
    let Ok(profile) = NetworkInformation::GetInternetConnectionProfile() else {
        return false;
    };
    let Ok(cost) = profile.GetConnectionCost() else {
        return false;
    };
    let metered = matches!(
        cost.NetworkCostType(),
        Ok(NetworkCostType::Fixed | NetworkCostType::Variable)
    );
    metered || cost.OverDataLimit().unwrap_or(false) || cost.Roaming().unwrap_or(false)
}

/// Kiểm tra Windows có đang bật chế độ tiết kiệm pin hay không.
pub fn is_power_saver() -> bool {
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: `status` là struct cục bộ hợp lệ để `GetSystemPowerStatus` ghi vào.
    unsafe { GetSystemPowerStatus(&mut status).is_ok() && status.SystemStatusFlag == 1 }
}

/// Mã quốc gia hai chữ cái theo vùng của Windows (ví dụ `"vn"`, `"us"`).
fn windows_country() -> Option<String> {
    let _com = crate::icons::ComGuard::init();
    let code = GeographicRegion::new().ok()?.CodeTwoLetter().ok()?.to_string_lossy().to_ascii_lowercase();
    (code.len() == 2 && code.bytes().all(|b| b.is_ascii_lowercase())).then_some(code)
}

fn country_list(preferred: Option<&str>, key: &ArtKey) -> Vec<String> {
    let mut out = Vec::with_capacity(3);
    for c in [preferred, key.storefront(), Some("us")].into_iter().flatten() {
        if c.len() == 2 && c.bytes().all(|b| b.is_ascii_lowercase()) && !out.iter().any(|v| v == c) {
            out.push(c.to_string());
        }
    }
    out
}

/// Xoá các clip lâu không dùng nhất trong `dir` để tổng dung lượng không vượt `max_bytes`.
pub fn prune_cache(dir: &Path, max_bytes: u64) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut idx = read_index(dir);
    let now = now_unix();
    idx.miss.retain(|_, &mut ts| now.saturating_sub(ts) < NEGATIVE_TTL_SECS);

    let mut files: Vec<(String, PathBuf, u64, u64)> = Vec::new();
    let mut total = 0u64;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()).map(String::from) else {
            continue;
        };
        if !name.ends_with(".mp4") {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let size = meta.len();
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        let used_at = idx.used.get(&name).copied().unwrap_or(mtime);
        total = total.saturating_add(size);
        files.push((name, path, size, used_at));
    }

    // Xoá cũ nhất trước; nếu cùng giây thì giữ thứ tự theo tên để xác định.
    files.sort_by(|a, b| a.3.cmp(&b.3).then_with(|| a.0.cmp(&b.0)));
    for (name, path, size, _) in &files {
        if total <= max_bytes {
            break;
        }
        if fs::remove_file(path).is_ok() {
            total = total.saturating_sub(*size);
            idx.used.remove(name);
        }
    }
    let existing: HashMap<String, ()> = files
        .into_iter()
        .filter(|(_, p, _, _)| p.exists())
        .map(|(n, _, _, _)| (n, ()))
        .collect();
    idx.used.retain(|k, _| existing.contains_key(k));
    write_index(dir, &idx);
}

/// Xoá toàn bộ clip và bộ nhớ tạm trong thư mục đệm bìa động.
pub fn clear_cache(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.ends_with(".mp4") || name.ends_with(".tmp") || name == INDEX_FILE {
            let _ = fs::remove_file(&path);
        }
    }
}

struct ConfigNet {
    itunes_base: String,
    music_base: String,
    allow_url: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    debounce: Duration,
    max_cache_bytes: u64,
    clip_limit: usize,
    check_metered: bool,
    country: Option<String>,
}

impl ConfigNet {
    fn apple() -> Self {
        Self {
            itunes_base: "https://itunes.apple.com".into(),
            music_base: "https://music.apple.com".into(),
            allow_url: Arc::new(is_allowed_apple_url),
            debounce: DEBOUNCE,
            max_cache_bytes: MAX_CACHE_BYTES,
            clip_limit: CLIP_LIMIT,
            check_metered: true,
            country: windows_country(),
        }
    }
}

type DecodeStill = fn(&[u8], u32) -> Option<Pic>;

/// Nguồn tìm và tải bìa album động ở luồng nền, hỗ trợ huỷ giữa chừng khi đổi bài.
pub struct ArtworkSource {
    cache_dir: PathBuf,
    emit: Emit,
    seq: Arc<AtomicU64>,
    wake: Arc<(Mutex<u64>, Condvar)>,
    cache_lock: Arc<Mutex<()>>,
    net: Arc<ConfigNet>,
}

impl ArtworkSource {
    pub fn start(cache_dir: PathBuf, emit: Emit) -> Self {
        Self::with_net(cache_dir, emit, ConfigNet::apple())
    }

    fn with_net(cache_dir: PathBuf, emit: Emit, net: ConfigNet) -> Self {
        Self {
            cache_dir,
            emit,
            seq: Arc::new(AtomicU64::new(0)),
            wake: Arc::new((Mutex::new(0), Condvar::new())),
            cache_lock: Arc::new(Mutex::new(())),
            net: Arc::new(net),
        }
    }

    /// Yêu cầu tải bìa động cho `key`, hoặc `None` để huỷ yêu cầu đang chờ.
    pub fn fetch(&self, key: Option<ArtKey>) {
        self.fetch_with_still(key, None, |_| {});
    }

    /// Ảnh đang hiện để so với bộ khác. Chỉ tải bìa tĩnh thay thế khi GSMTC thiếu ảnh đủ lớn.
    /// Báo tối đa một lần khi Apple có video để bảng đang mở có thể chuẩn bị bộ giải mã.
    pub fn fetch_with_still(
        &self,
        key: Option<ArtKey>,
        images: Option<(Option<Pic>, DecodeStill)>,
        on_video: impl FnOnce(ArtKey) + Send + 'static,
    ) {
        let ticket = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        {
            let mut g = self.wake.0.lock().unwrap_or_else(|e| e.into_inner());
            *g = ticket;
            self.wake.1.notify_all();
        }
        let Some(key) = key else {
            return;
        };

        let seq = self.seq.clone();
        let wake = self.wake.clone();
        let cache_lock = self.cache_lock.clone();
        let cache_dir = self.cache_dir.clone();
        let emit = self.emit.clone();
        let net = self.net.clone();

        worker::aside(move || {
            let cancelled = || seq.load(Ordering::SeqCst) != ticket;

            // 1. Kiểm tra đệm đĩa ngay lập tức (không chờ và không cần mạng).
            if let Some(hit) = check_disk_cache(&cache_dir, &key, &cache_lock) {
                if !cancelled() {
                    emit(Event::Artwork(key, hit));
                }
                return;
            }

            // 2. Chờ bài hát đứng yên trước khi gọi mạng.
            if !net.debounce.is_zero() {
                let mut g = wake.0.lock().unwrap_or_else(|e| e.into_inner());
                let deadline = std::time::Instant::now() + net.debounce;
                while *g == ticket {
                    let Some(rem) = deadline.checked_duration_since(std::time::Instant::now()) else {
                        break;
                    };
                    let (ng, res) = wake.1.wait_timeout(g, rem).unwrap_or_else(|e| e.into_inner());
                    g = ng;
                    if res.timed_out() {
                        break;
                    }
                }
            }
            if cancelled() {
                return;
            }

            // 3. Mạng tính tiền theo dung lượng thì không tải (và không ghi âm tính).
            if net.check_metered && is_metered_network() {
                return;
            }

            // 4. Hỏi Apple và lưu đệm nếu thành công.
            let mut decode = images.as_ref().and_then(|(local, load)| {
                local.as_ref().is_none_or(|p| p.0.w.min(p.0.h) < 130).then_some(*load)
            });
            let reference = images.and_then(|(local, load)| local.map(|p| (p, load)));
            let still = |json: &[u8], id| {
                if decode.is_none() || cancelled() {
                    return;
                }
                let Some(url) = still_url(json, id) else { return };
                let Some(decode) = decode.take() else { return };
                let (seq, emit, key) = (seq.clone(), emit.clone(), key.clone());
                // Không làm chậm chuỗi tải clip. Tối đa một ảnh cho lần tìm này.
                worker::aside(move || {
                    let active = || seq.load(Ordering::SeqCst) == ticket;
                    if active() && !is_metered_network()
                        && let Ok(mut session) = http::Session::open()
                        && let Ok(r) = session.get_allowed(
                            &url, &[], 256 * 1024, HTTP_TIMEOUT, &is_allowed_apple_url, &|| !active(),
                        )
                        && r.status == 200 && active()
                        && let Some(pic) = decode(&r.body, 196)
                        && pic.0.w == pic.0.h && pic.0.w <= 196 && active()
                    {
                        emit(Event::ArtworkStill(key, pic));
                    }
                });
            };
            let video = || on_video(key.clone());
            match fetch_from_apple(&cache_dir, &key, &net, &cache_lock, cancelled, still, video, reference) {
                FetchOutcome::Found(path) if !cancelled() => {
                    emit(Event::Artwork(key, Some(path)));
                }
                FetchOutcome::NotFound if !cancelled() => {
                    emit(Event::Artwork(key, None));
                }
                _ => {}
            }
        });
    }

    pub fn clear_cache(&self) {
        let dir = self.cache_dir.clone();
        let lock = self.cache_lock.clone();
        worker::aside(move || {
            let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
            clear_cache(&dir);
        });
    }
}

enum FetchOutcome {
    Found(String),
    NotFound,
    Transient,
}

/// Kiểm tra đệm đĩa: `Some(Some(path))` là có clip, `Some(None)` là album còn hạn nhớ âm tính,
/// `None` là chưa có trong đệm.
fn check_disk_cache(dir: &Path, key: &ArtKey, lock: &Mutex<()>) -> Option<Option<String>> {
    let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
    let file_name = clip_file_name(key);
    let path = dir.join(&file_name);
    if looks_like_cached_mp4(&path) {
        let mut idx = read_index(dir);
        idx.used.insert(file_name, now_unix());
        write_index(dir, &idx);
        return Some(Some(path.to_string_lossy().into_owned()));
    }
    let idx = read_index(dir);
    let album_id = album_cache_id(key);
    if let Some(&ts) = idx.miss.get(&album_id)
        && now_unix().saturating_sub(ts) < NEGATIVE_TTL_SECS
    {
        return Some(None);
    }
    None
}

fn record_negative(dir: &Path, key: &ArtKey, lock: &Mutex<()>) {
    let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
    let mut idx = read_index(dir);
    let now = now_unix();
    idx.miss.retain(|_, &mut ts| now.saturating_sub(ts) < NEGATIVE_TTL_SECS);
    idx.miss.insert(album_cache_id(key), now);
    write_index(dir, &idx);
}

fn save_clip(dir: &Path, key: &ArtKey, bytes: &[u8], max_bytes: u64, lock: &Mutex<()>) -> Option<String> {
    let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
    fs::create_dir_all(dir).ok()?;
    let file_name = clip_file_name(key);
    let dest = dir.join(&file_name);
    let tmp = dir.join(format!("{file_name}.{}.tmp", std::process::id()));
    if fs::write(&tmp, bytes).is_err() {
        let _ = fs::remove_file(&tmp);
        return None;
    }
    if fs::rename(&tmp, &dest).is_err() {
        let _ = fs::remove_file(&tmp);
        return None;
    }
    let mut idx = read_index(dir);
    idx.miss.remove(&album_cache_id(key));
    idx.used.insert(file_name, now_unix());
    write_index(dir, &idx);
    prune_cache(dir, max_bytes);
    dest.exists().then(|| dest.to_string_lossy().into_owned())
}

/// Chỉ dùng ảnh của đúng kết quả đã khớp, không lấy bừa phần tử đầu.
fn still_url(json: &[u8], id: u64) -> Option<String> {
    let data: serde_json::Value = serde_json::from_slice(json).ok()?;
    let found = data["results"].as_array()?.iter().find(|v| v["collectionId"].as_u64() == Some(id))?;
    let url = found["artworkUrl100"].as_str()?.replace("/100x100bb.", "/196x196bb.");
    is_allowed_apple_url(&url).then_some(url)
}

/// Tránh chuyển hướng 301 từ /album/{id}. Chỉ dùng đúng trang album và vùng đã chọn.
fn album_page(json: &[u8], music: &str, cc: &str, id: u64) -> Option<String> {
    let data: serde_json::Value = serde_json::from_slice(json).ok()?;
    let found = data["results"].as_array()?.iter().find(|v| v["collectionId"].as_u64() == Some(id))?;
    let url = found["collectionViewUrl"].as_str()?.split(['?', '#']).next()?;
    let rest = url.strip_prefix(&format!("{music}/{cc}/album/"))?;
    let (slug, tail) = rest.split_once('/')?;
    (!slug.is_empty() && !matches!(slug, "." | "..") && tail == id.to_string()).then(|| url.to_owned())
}

// A landscape thumbnail with no album is often an upload by a label. Search
// the title once and still require both artist and track to match the result.
fn upload_credit<'a>(key: &'a ArtKey, thumbnail: Option<&Pic>) -> Option<(&'a str, &'a str)> {
    let pic = &thumbnail?.0;
    if !key.album.trim().is_empty() || pic.h == 0 || pic.w <= pic.h {
        return None;
    }
    crate::media::split_credit(&key.title)
}

#[allow(clippy::too_many_arguments)]
fn fetch_from_apple(
    cache_dir: &Path,
    key: &ArtKey,
    net: &ConfigNet,
    cache_lock: &Mutex<()>,
    cancelled: impl Fn() -> bool,
    mut matched: impl FnMut(&[u8], u64),
    on_video: impl FnOnce(),
    reference: Option<(Pic, DecodeStill)>,
) -> FetchOutcome {
    let mut on_video = Some(on_video);
    let allow = net.allow_url.as_ref();
    let Ok(mut session) = http::Session::open() else { return FetchOutcome::Transient };
    let mut get = |url: &str, limit: usize| {
        #[cfg(test)]
        let start = std::time::Instant::now();
        let reply = session.get_allowed(
            url,
            &[("Accept", "*/*"), ("Accept-Language", "en-US,en;q=0.9")],
            limit,
            HTTP_TIMEOUT,
            allow,
            &cancelled,
        );
        #[cfg(test)]
        if net.check_metered {
            eprintln!("  {} ms, HTTP {:?}", start.elapsed().as_millis(), reply.as_ref().map(|r| (r.status, r.body.len())).map_err(|e| e.kind()));
        }
        reply
    };

    let countries = country_list(net.country.as_deref(), key);
    let prim_artist = primary_artist(&key.artist);
    let credit = upload_credit(key, reference.as_ref().map(|(pic, _)| pic));
    let itunes = net.itunes_base.trim_end_matches('/');
    let music = net.music_base.trim_end_matches('/');
    let mut saw_clean_200 = false;
    let mut any_network_err = false;

    // Trước đây mỗi vùng có tối đa một lượt tìm album, một lượt tìm bài và một trang.
    // Cả vùng đoán lẫn bộ dự phòng (kể cả ảnh nhỏ) dùng chung đúng hai lượt bổ sung.
    let regions = if net.country.as_ref().is_some_and(|c| c != "us") { 2 } else { 1 };
    let has_album = !key.album.trim().is_empty();
    let has_song = !key.title.trim().is_empty();
    let mut lookups = regions * (1 + usize::from(has_album) + usize::from(has_song)) + 2;
    let mut streams = regions;
    let mut checked = Vec::new();
    let mut retry = None;
    for region in countries.iter().map(Some).chain([None]) {
        if cancelled() {
            return FetchOutcome::Transient;
        }
        let alternate = region.is_none();
        let Some(cc) = region.or(retry) else { break };
        if lookups < if alternate { 3 } else { 2 } { break; }
        let mut collection_id = None;
        let mut page_url = None;

        // Bước 1a: tìm theo album nếu có tên album.
        if has_album && !alternate {
            lookups -= 1;
            let term = format!("{prim_artist} {}", artwork::strip_trailing_groups(&key.album));
            let url = format!(
                "{itunes}/search?term={}&entity=album&country={cc}&limit=5",
                percent_encode(&term)
            );
            match get(&url, PLAYLIST_LIMIT) {
                Ok(r) if r.status == 200 => {
                    saw_clean_200 = true;
                    collection_id = pick_album_result(&r.body, &key.artist, &key.album);
                    if let Some(id) = collection_id {
                        page_url = album_page(&r.body, music, cc, id);
                        matched(&r.body, id);
                    }
                }
                Ok(_) => {}
                Err(_) => any_network_err = true,
            }
        }

        if cancelled() {
            return FetchOutcome::Transient;
        }

        // Bước 1b: không có album khớp thì tìm theo bài hát (`entity=song`).
        let by_album = collection_id.is_some();
        if !by_album && has_song && lookups >= 2 {
            lookups -= 1;
            let (artist, song) = credit.unwrap_or((&prim_artist, &key.title));
            let term = format!("{artist} {}", artwork::strip_trailing_groups(song));
            let url = format!(
                "{itunes}/search?term={}&entity=song&country={cc}&limit=5",
                percent_encode(&term)
            );
            match get(&url, PLAYLIST_LIMIT) {
                Ok(r) if r.status == 200 => {
                    saw_clean_200 = true;
                    if alternate {
                        let Some((pic, decode)) = &reference else { break };
                        let Some((id, thumb)) = artwork::alternate_song(&r.body, key, &checked) else { break };
                        if cancelled() || !allow(&thumb) { break; }
                        lookups -= 1;
                        let image = match get(&thumb, PLAYLIST_LIMIT) {
                            Ok(image) if image.status == 200 => image,
                            _ => return FetchOutcome::Transient,
                        };
                        if cancelled() || !decode(&image.body, 100).is_some_and(|p| artwork::same_thumbnail(pic, &p)) {
                            break;
                        }
                        collection_id = Some(id);
                    } else {
                        collection_id = pick_song_result(&r.body, &key.artist, &key.title, &key.album)
                            .or_else(|| credit.and_then(|(artist, title)| pick_song_result(&r.body, artist, title, "")));
                    }
                    if let Some(id) = collection_id {
                        page_url = album_page(&r.body, music, cc, id);
                        if !alternate { matched(&r.body, id); }
                    }
                }
                Ok(_) => {}
                Err(_) => any_network_err = true,
            }
        }

        let Some(cid) = collection_id else {
            continue;
        };
        if cancelled() {
            return FetchOutcome::Transient;
        }

        // Bước 2: lấy trang công khai Apple Music và đọc khối JSON `videoArtwork`.
        lookups -= 1;
        checked.push(cid);
        let page_url = page_url.unwrap_or_else(|| format!("{music}/{cc}/album/{cid}"));
        let page = match get(&page_url, PAGE_LIMIT) {
            Ok(r) if r.status == 200 => r,
            Ok(_) => continue,
            Err(_) => {
                any_network_err = true;
                continue;
            }
        };
        let html = String::from_utf8_lossy(&page.body);
        let Some(master_url) = extract_square_video_url_with(&html, allow) else {
            saw_clean_200 = true;
            if by_album && has_song && reference.is_some() && retry.is_none() {
                retry = Some(cc);
            }
            continue;
        };
        if cancelled() {
            return FetchOutcome::Transient;
        }

        if streams == 0 { return FetchOutcome::Transient; }
        streams -= 1;
        if let Some(start) = on_video.take() {
            start();
        }

        // Bước 3: lấy danh sách `.m3u8` tổng và chọn mức H.264 phù hợp.
        let master = match get(&master_url, PLAYLIST_LIMIT) {
            Ok(r) if r.status == 200 => r,
            _ => {
                any_network_err = true;
                continue;
            }
        };
        let master_text = String::from_utf8_lossy(&master.body);
        let Some(variant_url) =
            pick_hls_variant_with(&master_text, &master_url, key.quality.height(), allow)
        else {
            continue;
        };
        if cancelled() {
            return FetchOutcome::Transient;
        }

        // Bước 4: lấy danh sách mức đã chọn và tải thẳng một file MP4 duy nhất.
        let variant = match get(&variant_url, PLAYLIST_LIMIT) {
            Ok(r) if r.status == 200 => r,
            _ => {
                any_network_err = true;
                continue;
            }
        };
        let variant_text = String::from_utf8_lossy(&variant.body);
        let Some(mp4_url) = extract_mp4_url_with(&variant_text, &variant_url, allow) else {
            continue;
        };
        if cancelled() {
            return FetchOutcome::Transient;
        }

        let clip = match get(&mp4_url, net.clip_limit) {
            Ok(r) if r.status == 200 => r,
            _ => {
                any_network_err = true;
                continue;
            }
        };
        if cancelled() || !is_valid_mp4(&clip.body) {
            return FetchOutcome::Transient;
        }
        if let Some(saved) = save_clip(cache_dir, key, &clip.body, net.max_cache_bytes, cache_lock) {
            return FetchOutcome::Found(saved);
        }
        return FetchOutcome::Transient;
    }

    if saw_clean_200 && !any_network_err {
        record_negative(cache_dir, key, cache_lock);
        FetchOutcome::NotFound
    } else {
        FetchOutcome::Transient
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::thread;
    use std::time::Instant;

    use pilune_core::config::CoverQuality;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let p = std::env::temp_dir().join(format!(
                "pilune-art-test-{}-{}-{n}",
                tag,
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&p);
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn fake_mp4(extra_pad: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(28 + extra_pad);
        out.extend_from_slice(&20u32.to_be_bytes());
        out.extend_from_slice(b"ftypisom\0\0\x02\0isom");
        let moov_len = (8 + extra_pad) as u32;
        out.extend_from_slice(&moov_len.to_be_bytes());
        out.extend_from_slice(b"moov");
        out.resize(28 + extra_pad, 0x42);
        out
    }

    fn mock_net(port: u16, debounce: Duration, clip_limit: usize) -> ConfigNet {
        let base = format!("http://127.0.0.1:{port}");
        let prefix = format!("{base}/");
        ConfigNet {
            itunes_base: base.clone(),
            music_base: base,
            allow_url: Arc::new(move |u| u.starts_with(&prefix)),
            debounce,
            max_cache_bytes: MAX_CACHE_BYTES,
            clip_limit,
            check_metered: false,
            country: Some("us".into()),
        }
    }

    #[test]
    fn http_get_allowed_blocks_untrusted_host_and_external_redirect() {
        let other = TcpListener::bind("127.0.0.1:0").unwrap();
        let other_port = other.local_addr().unwrap().port();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            if let Ok((mut s, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf);
                let resp = format!(
                    "HTTP/1.1 302 Found\r\nLocation: http://localhost:{other_port}/evil.mp4\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = s.write_all(resp.as_bytes());
            }
        });

        let start = format!("http://127.0.0.1:{port}/ok");
        let err = crate::http::get_allowed(
            &start,
            &[],
            1024,
            Duration::from_secs(3),
            &|u| u.starts_with(&format!("http://127.0.0.1:{port}/")),
        )
        .err()
        .expect("chuyển hướng sang tên miền ngoài phải bị chặn");
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);

        let err2 = crate::http::get_allowed(
            "https://artwork.m8tec.top/api",
            &[],
            1024,
            Duration::from_secs(3),
            &is_allowed_apple_url,
        )
        .err()
        .expect("tên miền lạ phải bị chặn ngay trước khi kết nối");
        assert_eq!(err2.kind(), std::io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn storefront_uses_all_fields_once_and_negative_expires_after_seven_days() {
        let mut key = ArtKey {
            title: "ひかり".into(), artist: "Band".into(), album: "Live".into(), quality: CoverQuality::Medium,
        };
        assert_eq!(country_list(Some("vn"), &key), ["vn", "jp", "us"]);
        assert_eq!(country_list(Some("jp"), &key), ["jp", "us"]);
        key.title = "Change".into();
        key.artist = "서울".into();
        assert_eq!(country_list(Some("us"), &key), ["us", "kr"]);
        key.artist = "Band".into();
        key.album = "เพลง".into();
        assert_eq!(country_list(None, &key), ["th", "us"]);
        key.album = "Dòng sông".into();
        assert_eq!(country_list(Some("gb"), &key), ["gb", "vn", "us"]);
        key.album = "Live".into();
        assert_eq!(country_list(None, &key), ["us"]);
        let dir = TempDir::new("week");
        let lock = Mutex::new(());
        for (days, expected) in [(6, Some(None)), (7, None)] {
            let mut index = CacheIndex::default();
            index.miss.insert(album_cache_id(&key), now_unix() - days * 86_400);
            write_index(&dir.0, &index);
            assert_eq!(check_disk_cache(&dir.0, &key, &lock), expected);
        }
    }

    #[test]
    fn alternate_album_requires_matching_pixels_and_shares_request_budget() {
        fn decode(bytes: &[u8], _: u32) -> Option<Pic> {
            let v = *bytes.first()?;
            let px = (0..256).flat_map(|i| [v, (i % 16 * 12) as u8, 64, 255]).collect();
            Some(Pic(Arc::new(pilune_core::data::Bitmap { w: 16, h: 16, px })))
        }
        for (pixel, expected) in [(210, 4), (23, 5)] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let hits = Arc::new(Mutex::new(Vec::new()));
            let log = hits.clone();
            thread::spawn(move || {
                for mut stream in listener.incoming().take(expected).flatten() {
                    let mut buf = [0; 4096];
                    let n = stream.read(&mut buf).unwrap();
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let url = req.split_whitespace().nth(1).unwrap();
                    log.lock().unwrap().push(url.to_owned());
                    let body = if url.contains("entity=album") {
                        br#"{"results":[{"artistName":"Band","collectionName":"Album","collectionId":1}]}"#.to_vec()
                    } else if url.contains("entity=song") {
                        format!(r#"{{"results":[
                            {{"artistName":"Band","trackName":"Title","collectionId":1,"artworkUrl100":"invalid"}},
                            {{"artistName":"Band","trackName":"Other","collectionId":2,"artworkUrl100":"invalid"}},
                            {{"artistName":"Other","trackName":"Title","collectionId":3,"artworkUrl100":"invalid"}},
                            {{"artistName":"Band","trackName":"Title","collectionId":4,
                              "artworkUrl100":"http://127.0.0.1:{port}/thumb"}}
                        ]}}"#).into_bytes()
                    } else if url == "/thumb" {
                        vec![pixel]
                    } else {
                        b"<html></html>".to_vec()
                    };
                    write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
                    stream.write_all(&body).unwrap();
                }
            });
            let key = ArtKey {
                artist: "Band".into(), album: "Album".into(), title: "Title".into(), quality: CoverQuality::Medium,
            };
            let dir = TempDir::new("alternate");
            let lock = Mutex::new(());
            let result = fetch_from_apple(
                &dir.0, &key, &mock_net(port, Duration::ZERO, CLIP_LIMIT), &lock,
                || false, |_, id| assert_eq!(id, 1), || panic!(), Some((decode(&[20], 16).unwrap(), decode)),
            );
            assert!(matches!(result, FetchOutcome::NotFound));
            let hits = hits.lock().unwrap();
            assert_eq!(hits.len(), expected);
            assert_eq!(hits[3], "/thumb");
            assert_eq!(hits.iter().any(|url| url == "/us/album/4"), expected == 5);
            assert_eq!(check_disk_cache(&dir.0, &key, &lock), Some(None));
        }
    }

    #[test]
    fn landscape_upload_can_match_the_artist_instead_of_the_channel() {
        let mut key = ArtKey {
            title: "Band - Song".into(), artist: "Label".into(), album: String::new(), quality: CoverQuality::Medium,
        };
        let thumb = |h| Pic(Arc::new(pilune_core::data::Bitmap { w: 150, h, px: vec![] }));
        assert_eq!(upload_credit(&key, Some(&thumb(150))), None);
        let (artist, title) = upload_credit(&key, Some(&thumb(83))).unwrap();
        let json = br#"{"results":[{"collectionId":1,"artistName":"Other","trackName":"Song"},
            {"collectionId":2,"artistName":"Band","trackName":"Song","artworkUrl100":"https://is1-ssl.mzstatic.com/test/100x100bb.jpg"}]}"#;
        let id = pick_song_result(json, artist, title, "").unwrap();
        assert_eq!(id, 2);
        assert!(still_url(json, id).unwrap().ends_with("/196x196bb.jpg"));
        key.album = "Album".into();
        assert_eq!(upload_credit(&key, Some(&thumb(83))), None);
    }

    #[test]
    fn still_matches_selected_album_and_allowed_host() {
        let json = br#"{"results":[
            {"collectionId":1,"artworkUrl100":"https://example.org/100x100bb.jpg"},
            {"collectionId":2,"artworkUrl100":"https://is1-ssl.mzstatic.com/cover/100x100bb.jpg"}
        ]}"#;
        assert_eq!(still_url(json, 1), None);
        assert_eq!(still_url(json, 3), None);
        assert_eq!(still_url(json, 2).as_deref(), Some("https://is1-ssl.mzstatic.com/cover/196x196bb.jpg"));
    }

    #[test]
    fn album_page_requires_matching_region_id_and_host() {
        let music = "https://music.apple.com";
        let data = br#"{"results":[{"collectionId":42,"collectionViewUrl":"https://music.apple.com/us/album/slug/42?i=123&uo=4"}]}"#;
        assert_eq!(album_page(data, music, "us", 42).as_deref(), Some("https://music.apple.com/us/album/slug/42"));
        assert_eq!(album_page(data, music, "vn", 42), None);
        assert_eq!(album_page(data, music, "us", 43), None);
        assert_eq!(album_page(data, "https://example.org", "us", 42), None);
    }

    #[test]
    fn cache_prunes_least_recently_used_and_clears_all() {
        let dir = TempDir::new("lru");
        let a = dir.0.join("aaa.mp4");
        let b = dir.0.join("bbb.mp4");
        let c = dir.0.join("ccc.mp4");
        fs::write(&a, fake_mp4(60)).unwrap();
        fs::write(&b, fake_mp4(60)).unwrap();
        fs::write(&c, fake_mp4(60)).unwrap();
        let mut idx = CacheIndex::default();
        idx.used.insert("aaa.mp4".into(), 100);
        idx.used.insert("bbb.mp4".into(), 300);
        idx.used.insert("ccc.mp4".into(), 200);
        write_index(&dir.0, &idx);

        // Tổng 3 file = 3 * 88 = 264 byte. Cắt về 180 byte -> bỏ `aaa.mp4` (cũ nhất = 100).
        prune_cache(&dir.0, 180);
        assert!(!a.exists(), "file cũ nhất phải bị xoá");
        assert!(b.exists() && c.exists(), "hai file dùng gần hơn phải còn");

        clear_cache(&dir.0);
        assert!(!b.exists() && !c.exists(), "clear_cache phải xoá sạch");
        assert!(!dir.0.join(INDEX_FILE).exists());
    }

    #[test]
    fn debounce_and_mid_download_track_switch_drops_stale_result() {
        let dir = TempDir::new("switch");
        let (tx, rx) = mpsc::channel();
        let emit: Emit = Arc::new(move |ev| {
            let _ = tx.send(ev);
        });
        let hits = Arc::new(Mutex::new(Vec::<String>::new()));
        let hits_srv = hits.clone();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let mp4_bytes = fake_mp4(64);
        let mp4_srv = mp4_bytes.clone();
        thread::spawn(move || {
            for _ in 0..20 {
                let Ok((mut s, _)) = listener.accept() else { break };
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/")
                    .to_string();
                hits_srv.lock().unwrap().push(path.clone());

                let (ctype, body): (&str, Vec<u8>) = if path.starts_with("/search?") && path.contains("Slow") {
                    thread::sleep(Duration::from_millis(250));
                    (
                        "application/json",
                        br#"{"results":[{"collectionId":1,"artistName":"Slow","collectionName":"SlowAlbum"}]}"#.to_vec(),
                    )
                } else if path.starts_with("/search?") && path.contains("Fast") {
                    (
                        "application/json",
                        br#"{"results":[{"collectionId":2,"artistName":"Fast","collectionName":"FastAlbum"}]}"#.to_vec(),
                    )
                } else if path.starts_with("/us/album/2") {
                    let html = format!(
                        r#"<html><script type="application/json" id="serialized-server-data">{{"videoArtwork":{{"dictionary":{{"motionDetailSquare":{{"video":"http://127.0.0.1:{port}/master.m3u8"}}}}}}}}</script></html>"#
                    );
                    ("text/html", html.into_bytes())
                } else if path == "/master.m3u8" {
                    let m = format!(
                        "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=900000,CODECS=\"avc1.64001f\",RESOLUTION=486x486\nhttp://127.0.0.1:{port}/var.m3u8\n"
                    );
                    ("application/vnd.apple.mpegurl", m.into_bytes())
                } else if path == "/var.m3u8" {
                    let v = "#EXTM3U\n#EXT-X-MAP:URI=\"clip.mp4\",BYTERANGE=\"20@0\"\n#EXT-X-BYTERANGE:72@20\nclip.mp4\n";
                    ("application/vnd.apple.mpegurl", v.as_bytes().to_vec())
                } else if path == "/clip.mp4" {
                    ("video/mp4", mp4_srv.clone())
                } else {
                    ("text/plain", b"not found".to_vec())
                };
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(head.as_bytes());
                let _ = s.write_all(&body);
            }
        });

        let src = ArtworkSource::with_net(
            dir.0.clone(),
            emit,
            mock_net(port, Duration::from_millis(120), CLIP_LIMIT),
        );
        let k_skip = ArtKey {
            artist: "Skipped".into(),
            album: "SkippedAlbum".into(),
            title: "T0".into(),
            quality: CoverQuality::Medium,
        };
        let k_slow = ArtKey {
            artist: "Slow".into(),
            album: "SlowAlbum".into(),
            title: "T1".into(),
            quality: CoverQuality::Medium,
        };
        let k_fast = ArtKey {
            artist: "Fast".into(),
            album: "FastAlbum".into(),
            title: "T2".into(),
            quality: CoverQuality::Medium,
        };
        // Đổi bài liên tục trong cửa sổ chờ: `Skipped` không bao giờ chạm mạng.
        src.fetch(Some(k_skip));
        thread::sleep(Duration::from_millis(30));
        src.fetch(Some(k_slow));
        // Chờ `Slow` bắt đầu tải rồi đổi sang `Fast` giữa lúc tải.
        thread::sleep(Duration::from_millis(180));
        let (tx_video, rx_video) = mpsc::channel();
        src.fetch_with_still(Some(k_fast.clone()), None, move |key| {
            tx_video.send(key).unwrap();
        });

        let start = Instant::now();
        let ev = rx.recv_timeout(Duration::from_secs(5)).expect("phải nhận được kết quả cho bài cuối");
        assert!(start.elapsed() < Duration::from_secs(5));
        let Event::Artwork(got_key, got_path) = ev else { panic!("sai loại Event") };
        assert_eq!(got_key, k_fast);
        assert_eq!(rx_video.try_recv(), Ok(k_fast.clone()));
        let saved = got_path.expect("phải lưu được file mp4");
        assert!(Path::new(&saved).exists());
        assert_eq!(fs::read(&saved).unwrap(), mp4_bytes);
        // Không nhận nhầm kết quả trễ của bài `Slow`.
        assert!(rx.recv_timeout(Duration::from_millis(250)).is_err());
        // Cùng album đã có trên đĩa: không hỏi Apple, không phát tín hiệu chuẩn bị lần hai.
        let before = hits.lock().unwrap().len();
        let next = ArtKey { title: "T3".into(), ..k_fast };
        src.fetch_with_still(Some(next.clone()), None, |_| panic!("không cần chuẩn bị khi đã có file"));
        let Event::Artwork(key, path) = rx.recv_timeout(Duration::from_secs(2)).unwrap() else {
            panic!("thiếu kết quả đệm");
        };
        assert_eq!((key, path), (next, Some(saved)));
        let recorded = hits.lock().unwrap();
        assert_eq!(recorded.len(), before);
        assert!(
            !recorded.iter().any(|p| p.contains("Skipped")),
            "bài bị lướt qua trong thời gian chờ không được gọi mạng: {recorded:?}"
        );
    }

    #[test]
    fn rejects_oversized_clip_non_mp4_and_caches_negative_result() {
        let dir = TempDir::new("limits");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let calls = Arc::new(AtomicU64::new(0));
        let calls_srv = calls.clone();
        thread::spawn(move || {
            for _ in 0..20 {
                let Ok((mut s, _)) = listener.accept() else { break };
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/")
                    .to_string();
                calls_srv.fetch_add(1, Ordering::Relaxed);
                let body: Vec<u8> = if path.starts_with("/search?") && path.contains("NoAnim") {
                    br#"{"results":[{"collectionId":10,"artistName":"NoAnim","collectionName":"Plain"}]}"#.to_vec()
                } else if path == "/us/album/10" {
                    br#"<html><script type="application/json" id="serialized-server-data">{"data":[]}</script></html>"#.to_vec()
                } else if path.starts_with("/search?") && path.contains("BadFile") {
                    br#"{"results":[{"collectionId":11,"artistName":"BadFile","collectionName":"Fake"}]}"#.to_vec()
                } else if path == "/us/album/11" {
                    format!(
                        r#"<html><script type="application/json" id="serialized-server-data">{{"videoArtwork":{{"dictionary":{{"motionDetailSquare":{{"video":"http://127.0.0.1:{port}/m.m3u8"}}}}}}}}</script></html>"#
                    )
                    .into_bytes()
                } else if path == "/m.m3u8" {
                    format!("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=500000,CODECS=\"avc1.64001f\",RESOLUTION=486x486\nhttp://127.0.0.1:{port}/v.m3u8\n").into_bytes()
                } else if path == "/v.m3u8" {
                    b"#EXTM3U\n#EXT-X-MAP:URI=\"bad.mp4\",BYTERANGE=\"10@0\"\n#EXT-X-BYTERANGE:40@10\nbad.mp4\n".to_vec()
                } else if path == "/bad.mp4" {
                    b"<html>not a real mp4 clip at all!</html>".to_vec()
                } else if path.starts_with("/search?") && path.contains("BigFile") {
                    br#"{"results":[{"collectionId":12,"artistName":"BigFile","collectionName":"Huge"}]}"#.to_vec()
                } else if path == "/us/album/12" {
                    format!(
                        r#"<html><script type="application/json" id="serialized-server-data">{{"videoArtwork":{{"dictionary":{{"motionDetailSquare":{{"video":"http://127.0.0.1:{port}/m2.m3u8"}}}}}}}}</script></html>"#
                    )
                    .into_bytes()
                } else if path == "/m2.m3u8" {
                    format!("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=500000,CODECS=\"avc1.64001f\",RESOLUTION=486x486\nhttp://127.0.0.1:{port}/v2.m3u8\n").into_bytes()
                } else if path == "/v2.m3u8" {
                    b"#EXTM3U\n#EXT-X-MAP:URI=\"huge.mp4\",BYTERANGE=\"20@0\"\n#EXT-X-BYTERANGE:500@20\nhuge.mp4\n".to_vec()
                } else if path == "/huge.mp4" {
                    fake_mp4(500)
                } else {
                    Vec::new()
                };
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(head.as_bytes());
                let _ = s.write_all(&body);
            }
        });

        let lock = Mutex::new(());
        let net = mock_net(port, Duration::ZERO, 120);

        // 1. Không phải MP4 -> bị từ chối, không lưu file.
        let k_bad = ArtKey {
            artist: "BadFile".into(),
            album: "Fake".into(),
            title: "T".into(),
            quality: CoverQuality::Medium,
        };
        assert!(matches!(
            fetch_from_apple(&dir.0, &k_bad, &net, &lock, || false, |_, _| {}, || {}, None),
            FetchOutcome::Transient
        ));

        // 2. File vượt giới hạn clip_limit (120 byte) -> bị từ chối.
        let k_big = ArtKey {
            artist: "BigFile".into(),
            album: "Huge".into(),
            title: "T".into(),
            quality: CoverQuality::Medium,
        };
        assert!(matches!(
            fetch_from_apple(&dir.0, &k_big, &net, &lock, || false, |_, _| {}, || {}, None),
            FetchOutcome::Transient
        ));

        // 3. Album không có bìa động -> ghi nhớ âm tính, lần sau không gọi mạng nữa.
        let k_no = ArtKey {
            artist: "NoAnim".into(),
            album: "Plain".into(),
            title: "T".into(),
            quality: CoverQuality::Medium,
        };
        assert!(matches!(
            fetch_from_apple(&dir.0, &k_no, &net, &lock, || false, |_, _| {}, || {}, None),
            FetchOutcome::NotFound
        ));
        let before = calls.load(Ordering::Relaxed);
        assert_eq!(check_disk_cache(&dir.0, &k_no, &lock), Some(None));
        assert_eq!(calls.load(Ordering::Relaxed), before);
    }

    #[test]
    #[ignore]
    fn live_apple_dawn_fm_downloads_valid_mp4() {
        assert!(!is_metered_network());
        let dir = TempDir::new("live-apple");
        let lock = Mutex::new(());
        let mut net = ConfigNet::apple();
        net.debounce = Duration::ZERO;
        net.check_metered = false;
        let key = ArtKey {
            artist: "The Weeknd".into(),
            album: "Dawn FM".into(),
            title: "Sacrifice".into(),
            quality: CoverQuality::Medium,
        };
        match fetch_from_apple(&dir.0, &key, &net, &lock, || false, |_, _| {}, || {}, None) {
            FetchOutcome::Found(path) => {
                let bytes = fs::read(&path).expect("đọc được file mp4 vừa tải");
                assert!(bytes.len() > 100_000, "clip quá nhỏ: {} byte", bytes.len());
                assert!(is_valid_mp4(&bytes), "clip tải từ Apple phải là MP4 hợp lệ");
            }
            FetchOutcome::NotFound => panic!("Dawn FM phải tìm được bìa động trên Apple Music"),
            FetchOutcome::Transient => panic!("lỗi mạng hoặc phân tích khi tải Dawn FM"),
        }
    }

    // Tiến trình thử không cửa sổ, chỉ nhận đường dẫn bìa qua stdin.
    #[test]
    #[ignore]
    fn decoder_probe_child() {
        if std::env::var_os("PILUNE_TEST_ART_CHILD").is_some() {
            assert_eq!(run_worker(), std::process::ExitCode::SUCCESS);
        }
    }

    #[test]
    #[ignore = "gọi Apple với ba album công khai và giải mã bìa bằng Media Foundation"]
    fn live_apple_latency() {
        let _com = crate::icons::ComGuard::init();
        assert!(!is_metered_network(), "bỏ qua trên mạng tính tiền");
        use windows::Win32::System::WinRT::{
            CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT, DispatcherQueueOptions,
        };
        let opts = DispatcherQueueOptions {
            dwSize: size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_STA,
        };
        // SAFETY: Luồng thử STA chưa có hàng đợi. Không tạo cửa sổ.
        let _dispatcher = unsafe { CreateDispatcherQueueController(opts) }.unwrap();
        let comp = windows::UI::Composition::Compositor::new().unwrap();
        let dir = TempDir::new("latency");
        let (tx, rx) = mpsc::channel();
        let src = ArtworkSource::start(dir.0.clone(), Arc::new(move |event| {
            if let Event::Artwork(_, path) = event {
                tx.send(path).unwrap();
            }
        }));
        let mut count = 0;
        let only = std::env::var("PILUNE_ART_SAMPLE").ok().and_then(|s| s.parse::<usize>().ok());
        for (i, (artist, album, title)) in [
            ("The Weeknd", "Dawn FM", "Sacrifice"),
            ("The Weeknd", "After Hours", "Blinding Lights"),
            ("Taylor Swift", "Midnights", "Anti-Hero"),
        ].into_iter().enumerate() {
            if only.is_some_and(|idx| idx != i) { continue; }
            let key = ArtKey {
                artist: artist.into(), album: album.into(), title: title.into(),
                quality: CoverQuality::Medium,
            };
            for cached in [false, true] {
                let start = Instant::now();
                let (video_tx, video_rx) = mpsc::channel();
                src.fetch_with_still(Some(key.clone()), None, move |_| {
                    let _ = video_tx.send(());
                });
                let (ready_tx, ready_rx) = mpsc::channel();
                let spawn = || ArtPlayer::prepare(move || { let _ = ready_tx.send(()); }).unwrap();
                let timeout = Duration::from_secs(25);
                // Bảng mở khi bìa chưa có: nạp D3D trong lúc tải HLS. Có đệm: khởi tạo sau khi đọc file.
                let (mut player, path, file) = if cached {
                    let path = rx.recv_timeout(timeout).unwrap().unwrap();
                    let file = start.elapsed();
                    (spawn(), path, file)
                } else {
                    video_rx.recv_timeout(timeout).expect("không có video");
                    let player = spawn();
                    let path = rx.recv_timeout(timeout).unwrap().unwrap();
                    (player, path, start.elapsed())
                };
                assert!(player.switch(Path::new(&path), true));
                ready_rx.recv_timeout(Duration::from_secs(8)).unwrap();
                assert!(player.poll_ready(&comp), "{:?}", player.last_error());
                let total = start.elapsed();
                player.set_playing(false);
                player.request_stat();
                for _ in 0..100 {
                    if player.last_stat().is_some() { break; }
                    thread::sleep(Duration::from_millis(5));
                }
                assert!(player.last_stat().is_some_and(|stat| stat.ends_with(" 1")));
                let resume = Instant::now();
                player.set_playing(true);
                let _brush = player.brush().unwrap().clone();
                eprintln!("mẫu {i} đệm={cached} file={} giải mã={} tổng={} ms, dùng lại cọ={} µs",
                    file.as_millis(), (total - file).as_millis(), total.as_millis(), resume.elapsed().as_micros());
                count += 1;
            }
        }
        assert_eq!(count, if only.is_some() { 2 } else { 6 });
    }
}
