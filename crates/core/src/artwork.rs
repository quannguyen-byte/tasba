//! Chuẩn hoá và khớp tên album/ca sĩ, đọc dữ liệu bìa động Apple Music, chọn mức HLS và kiểm tra MP4.
//!
//! Thuần logic, không gọi Windows hay mạng.

use std::collections::VecDeque;

use serde::Deserialize;
use serde_json::Value;

use crate::config::CoverQuality;
use crate::data::{Media, Pic};
use crate::search::bare;

/// Số bài gần nhất nhớ trạng thái bìa động trong RAM.
pub const CACHE_MAX: usize = 30;

/// Khoá định danh bài hát và độ nét cần tải bìa động.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ArtKey {
    pub artist: String,
    pub album: String,
    pub title: String,
    pub quality: CoverQuality,
}

impl ArtKey {
    /// Chỉ đoán một cửa hàng. Ưu tiên hệ chữ riêng hơn dấu Latin dùng chung.
    pub fn storefront(&self) -> Option<&'static str> {
        let mut vietnamese = false;
        for c in [&self.title, &self.artist, &self.album].into_iter().flat_map(|s| s.chars()) {
            match c {
                'ぁ'..='ゖ' | 'ァ'..='ヺ' | 'ｦ'..='ﾝ' => return Some("jp"),
                '가'..='힣' | 'ㄱ'..='ㅣ' | '\u{1100}'..='\u{11ff}' => return Some("kr"),
                'ก'..='๎' => return Some("th"),
                'Ạ'..='ỹ' | 'Ă' | 'ă' | 'Đ' | 'đ' | 'Ơ' | 'ơ' | 'Ư' | 'ư' | 'Ĩ' | 'ĩ' | 'Ũ' | 'ũ'
                | '\u{309}' | '\u{31b}' | '\u{323}' | '\u{306}' => vietnamese = true,
                c if c.to_lowercase().any(|v| "áàãâéèêíìóòõôúùý".contains(v)) => vietnamese = true,
                _ => {}
            }
        }
        vietnamese.then_some("vn")
    }

    /// Khi biết album, tên bài chỉ dùng để tìm dự phòng trên Apple.
    fn same_cover(&self, other: &Self) -> bool {
        self.quality == other.quality
            && self.artist.eq_ignore_ascii_case(&other.artist)
            && self.album.eq_ignore_ascii_case(&other.album)
            && (!self.album.is_empty() || self.title == other.title)
    }
}

/// Tạo khoá tìm bìa động từ thông tin bài đang phát. Cần có ca sĩ và ít nhất album hoặc tên bài.
pub fn art_key(media: &Media, quality: CoverQuality) -> Option<ArtKey> {
    let artist = media.artist.trim();
    let album = media.album.trim();
    let title = media.title.trim();
    if media.video || artist.is_empty() || (album.is_empty() && title.is_empty()) {
        return None;
    }
    Some(ArtKey {
        artist: artist.to_string(),
        album: album.to_string(),
        title: title.to_string(),
        quality,
    })
}

/// Bỏ dấu tiếng Việt và các dấu Latin phổ biến, chuyển thành chữ thường.
fn fold_diacritics(s: &str) -> String {
    let base = bare(s);
    let mut out = String::with_capacity(base.len());
    for c in base.chars() {
        match c {
            'ä' | 'å' => out.push('a'),
            'ë' => out.push('e'),
            'ï' | 'î' => out.push('i'),
            'ö' | 'ø' => out.push('o'),
            'ü' | 'û' => out.push('u'),
            'ñ' => out.push('n'),
            'ç' => out.push('c'),
            'ÿ' => out.push('y'),
            'ß' => out.push_str("ss"),
            'æ' => out.push_str("ae"),
            'œ' => out.push_str("oe"),
            other => out.push(other),
        }
    }
    out
}

/// Bỏ các cụm trong ngoặc tròn/vuông ở cuối chuỗi (ví dụ `(Deluxe)`, `[2019 Remastered]`, `(feat. …)`).
pub fn strip_trailing_groups(s: &str) -> &str {
    let mut cur = s.trim();
    for _ in 0..4 {
        let Some(close) = cur.chars().last() else {
            break;
        };
        let open = match close {
            ')' => '(',
            ']' => '[',
            _ => break,
        };
        let mut depth = 0usize;
        let mut cut = None;
        for (idx, ch) in cur.char_indices().rev() {
            if ch == close {
                depth += 1;
            } else if ch == open {
                depth -= 1;
                if depth == 0 {
                    cut = Some(idx);
                    break;
                }
            }
        }
        let Some(at) = cut else {
            break;
        };
        let head = cur[..at].trim_end();
        if head.is_empty() {
            break;
        }
        cur = head;
    }
    cur
}

const EDITION_SUFFIXES: [&str; 12] = [
    " - single",
    " - ep",
    " - deluxe",
    " - remastered",
    " - remaster",
    " - expanded",
    " - explicit",
    " - clean",
    " - live",
    " - acoustic",
    " feat. ",
    " ft. ",
];

fn strip_edition_tail(s: &str) -> String {
    let mut cur = strip_trailing_groups(s).to_string();
    loop {
        let lower = cur.to_lowercase();
        let mut cut_at: Option<usize> = None;
        for pat in EDITION_SUFFIXES {
            if let Some(pos) = lower.find(pat)
                && pos > 0
                && cur.is_char_boundary(pos)
            {
                cut_at = Some(cut_at.map_or(pos, |best| best.min(pos)));
            }
        }
        if let Some(pos) = lower.find(" featuring ")
            && pos > 0
            && cur.is_char_boundary(pos)
        {
            cut_at = Some(cut_at.map_or(pos, |best| best.min(pos)));
        }
        if let Some(pos) = cut_at {
            cur.truncate(pos);
            cur = strip_trailing_groups(&cur).to_string();
        } else {
            break;
        }
    }
    cur
}

/// Bỏ cụm phiên bản/hợp tác, bỏ dấu, chuyển thường và gộp khoảng trắng.
pub fn normalize(s: &str) -> String {
    let cleaned = strip_edition_tail(s);
    collapse_alnum(&fold_diacritics(&cleaned))
}

fn collapse_alnum(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut need_space = false;
    for ch in s.chars() {
        if ch.is_alphanumeric() {
            if need_space && !out.is_empty() {
                out.push(' ');
            }
            out.push(ch);
            need_space = false;
        } else {
            need_space = true;
        }
    }
    out
}

/// Lấy ca sĩ chính (đoạn trước dấu phẩy / chấm phẩy / feat.) để ghép câu hỏi tìm kiếm.
pub fn primary_artist(artist: &str) -> String {
    let mut best = artist.trim();
    for sep in [",", ";", " feat.", " ft.", " featuring ", " Feat.", " Ft.", " Featuring "] {
        if let Some((head, _)) = best.split_once(sep) {
            let h = head.trim();
            if !h.is_empty() {
                best = h;
            }
        }
    }
    best.to_string()
}

fn split_artists(s: &str) -> Vec<String> {
    let folded = fold_diacritics(s);
    let mut parts = vec![folded];
    for sep in [",", ";", " feat. ", " feat ", " ft. ", " ft ", " featuring ", " & ", " × ", " x "] {
        let mut next = Vec::new();
        for p in parts {
            for piece in p.split(sep) {
                next.push(piece.to_string());
            }
        }
        parts = next;
    }
    parts
        .into_iter()
        .map(|p| collapse_alnum(&p))
        .filter(|p| !p.is_empty())
        .collect()
}

fn strip_the(s: &str) -> &str {
    s.strip_prefix("the ").filter(|rest| rest.chars().count() >= 3).unwrap_or(s)
}

const TRIBUTE_WORDS: [&str; 4] = ["tribute", "karaoke", "lullaby", "made famous"];

fn has_tribute_word(norm: &str) -> bool {
    TRIBUTE_WORDS.iter().any(|w| norm.contains(w))
}

/// Kiểm tra ca sĩ địa phương có khớp ca sĩ Apple trả về không.
pub fn artist_matches(local: &str, apple: &str) -> bool {
    let loc_full = collapse_alnum(&fold_diacritics(local));
    let app_full = collapse_alnum(&fold_diacritics(apple));
    if loc_full.is_empty() || app_full.is_empty() {
        return false;
    }
    if has_tribute_word(&app_full) && !has_tribute_word(&loc_full) {
        return false;
    }
    if strip_the(&loc_full) == strip_the(&app_full) {
        return true;
    }
    let loc_parts = split_artists(local);
    let app_parts = split_artists(apple);
    for lp in &loc_parts {
        let lt = strip_the(lp);
        for ap in &app_parts {
            if lt == strip_the(ap) {
                return true;
            }
        }
    }
    false
}

fn album_colon_base(s: &str) -> String {
    let stripped = strip_trailing_groups(s);
    let head = stripped.split_once(':').map_or(stripped, |(h, _)| h).trim();
    let mut norm = normalize(head);
    for tail in [" deluxe", " expanded", " remastered", " edition", " complete"] {
        if let Some(prefix) = norm.strip_suffix(tail)
            && !prefix.is_empty()
        {
            norm = prefix.trim().to_string();
        }
    }
    norm
}

/// Kiểm tra album địa phương có khớp tên album Apple trả về không.
pub fn album_matches(local: &str, apple: &str) -> bool {
    let l_full = normalize(local);
    let a_full = normalize(apple);
    if l_full.is_empty() || a_full.is_empty() {
        return false;
    }
    if has_tribute_word(&a_full) && !has_tribute_word(&l_full) {
        return false;
    }
    if l_full == a_full {
        return true;
    }
    let l_base = album_colon_base(local);
    let a_base = album_colon_base(apple);
    l_base.chars().count() >= 2 && l_base == a_base
}

fn wildcard_word_match(word: &str, pattern: &str) -> bool {
    let w: Vec<char> = word.chars().collect();
    let p: Vec<char> = pattern.chars().collect();
    let (mut wi, mut pi) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_wi = 0usize;
    while wi < w.len() {
        if pi < p.len() && p[pi] == w[wi] {
            wi += 1;
            pi += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            star_wi = wi;
            pi += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_wi += 1;
            wi = star_wi;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn censored_words(s: &str) -> Vec<String> {
    let folded = fold_diacritics(&strip_edition_tail(s));
    let mut words = Vec::new();
    let mut cur = String::new();
    for ch in folded.chars() {
        if ch.is_alphanumeric() || ch == '*' {
            cur.push(ch);
        } else if !cur.is_empty() {
            words.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    words
}

/// Kiểm tra tên bài địa phương có khớp tên bài Apple trả về không (hỗ trợ tên bị che bằng `*`).
pub fn track_matches(local: &str, apple: &str) -> bool {
    let l = normalize(local);
    let a = normalize(apple);
    if l.is_empty() || a.is_empty() {
        return false;
    }
    if l == a {
        return true;
    }
    if apple.contains('*') {
        let lw = censored_words(local);
        let aw = censored_words(apple);
        if !lw.is_empty()
            && lw.len() == aw.len()
            && lw.iter().zip(&aw).all(|(w, pat)| wildcard_word_match(w, pat))
        {
            return true;
        }
    }
    false
}

/// Chỉ chấp nhận HTTPS tới các tên miền Apple cho phép:
/// `itunes.apple.com`, `*.itunes.apple.com`, `music.apple.com`, `*.mzstatic.com`.
pub fn is_allowed_apple_url(url: &str) -> bool {
    if url.is_empty() || url.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return false;
    }
    let Some((scheme, rest)) = url.split_once("://") else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("https") {
        return false;
    }
    let rest = rest.split('#').next().unwrap_or(rest);
    let authority = rest.split(['/', '?']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') || authority.contains('\\') {
        return false;
    }
    let host = if let Some((h, p)) = authority.split_once(':') {
        if p != "443" {
            return false;
        }
        h
    } else {
        authority
    };
    is_allowed_apple_host(host)
}

/// Kiểm tra tên miền (không kèm scheme/cổng) có thuộc danh sách Apple cho phép không.
pub fn is_allowed_apple_host(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    if h.is_empty() || h.starts_with('.') || h.ends_with('.') || h.contains("..") {
        return false;
    }
    if h == "itunes.apple.com" || h == "music.apple.com" {
        return true;
    }
    if let Some(sub) = h.strip_suffix(".itunes.apple.com") {
        return !sub.is_empty();
    }
    if let Some(sub) = h.strip_suffix(".mzstatic.com") {
        return !sub.is_empty();
    }
    false
}

fn resolve_url_with(base_url: &str, href: &str, allow: &dyn Fn(&str) -> bool) -> Option<String> {
    let href = href.trim();
    if href.is_empty() {
        return None;
    }
    let full = if href.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("https://"))
        || href.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("http://"))
    {
        href.to_string()
    } else if let Some(rest) = href.strip_prefix("//") {
        let scheme = base_url.split_once("://").map_or("https", |(s, _)| s);
        format!("{scheme}://{rest}")
    } else {
        let (scheme, rest) = base_url.split_once("://")?;
        let (origin, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        if href.starts_with('/') {
            format!("{scheme}://{origin}{href}")
        } else {
            let clean_path = path.split('?').next().unwrap_or("/");
            let dir = clean_path.rsplit_once('/').map_or("", |(d, _)| d);
            format!("{scheme}://{origin}{dir}/{href}")
        }
    };
    allow(&full).then_some(full)
}

#[derive(Deserialize)]
struct ItunesSearchReply {
    #[serde(default)]
    results: Vec<ItunesItem>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ItunesItem {
    #[serde(default)]
    collection_id: Option<u64>,
    #[serde(default)]
    artist_name: String,
    #[serde(default)]
    collection_name: String,
    #[serde(default)]
    track_name: String,
    artwork_url100: Option<String>,
}

/// Chọn `collectionId` khớp nhất từ JSON phản hồi của `itunes.apple.com/search?entity=album`.
pub fn pick_album_result(json: &[u8], artist: &str, album: &str) -> Option<u64> {
    let reply: ItunesSearchReply = serde_json::from_slice(json).ok()?;
    let norm_album = normalize(album);
    let mut fallback = None;
    for item in reply.results {
        let Some(id) = item.collection_id.filter(|&id| id > 0) else {
            continue;
        };
        if !artist_matches(artist, &item.artist_name) || !album_matches(album, &item.collection_name) {
            continue;
        }
        if normalize(&item.collection_name) == norm_album {
            return Some(id);
        }
        if fallback.is_none() {
            fallback = Some(id);
        }
    }
    fallback
}

/// Chọn `collectionId` khớp nhất từ JSON phản hồi của `itunes.apple.com/search?entity=song`.
pub fn pick_song_result(json: &[u8], artist: &str, title: &str, album: &str) -> Option<u64> {
    let reply: ItunesSearchReply = serde_json::from_slice(json).ok()?;
    let has_album = !album.trim().is_empty();
    for item in reply.results {
        let Some(id) = item.collection_id.filter(|&id| id > 0) else {
            continue;
        };
        if !artist_matches(artist, &item.artist_name) || !track_matches(title, &item.track_name) {
            continue;
        }
        if !has_album || album_matches(album, &item.collection_name) {
            return Some(id);
        }
    }
    None
}

/// Chỉ chọn một ứng viên khác bộ. Phải so ảnh trước khi lấy trang video.
pub fn alternate_song(json: &[u8], key: &ArtKey, excluded: &[u64]) -> Option<(u64, String)> {
    let reply: ItunesSearchReply = serde_json::from_slice(json).ok()?;
    reply.results.into_iter().find_map(|item| {
        let id = item.collection_id?;
        (id != 0 && !excluded.contains(&id)
            && artist_matches(&key.artist, &item.artist_name)
            && track_matches(&key.title, &item.track_name))
            .then_some((id, item.artwork_url100?))
    })
}

/// So khối màu theo vị trí, chấp nhận sai số JPEG nhỏ. Từ chối ảnh trống, quá nhỏ hoặc không vuông.
pub fn same_thumbnail(a: &Pic, b: &Pic) -> bool {
    const SIDE: u32 = 16;
    let valid = |p: &Pic| p.0.w == p.0.h && p.0.w >= SIDE
        && p.0.px.len() == p.0.w as usize * p.0.h as usize * 4;
    if !valid(a) || !valid(b) { return false; }
    let (a, b) = (a.0.shrunk(SIDE), b.0.shrunk(SIDE));
    let mut error = 0;
    for (l, r) in a.0.px.as_chunks::<4>().0.iter().zip(b.0.px.as_chunks::<4>().0) {
        if l[3] != 255 || r[3] != 255 { return false; }
        for c in 0..3 {
            error += u32::from(l[c].abs_diff(r[c])).pow(2);
        }
    }
    error <= 12 * 12 * SIDE * SIDE * 3
}

fn find_video_in_artwork_node(val: &Value, allow: &dyn Fn(&str) -> bool) -> Option<String> {
    match val {
        Value::Object(map) => {
            if let Some(tall) = map.get("motionDetailTall")
                && let Some(u) = find_video_in_artwork_node(tall, allow)
            {
                return Some(u);
            }
            if let Some(sq) = map.get("motionDetailSquare")
                && let Some(u) = find_video_in_artwork_node(sq, allow)
            {
                return Some(u);
            }
            if let Some(Value::String(u)) = map.get("video")
                && u.to_ascii_lowercase().contains(".m3u8")
                && allow(u)
            {
                return Some(u.clone());
            }
            for (k, v) in map {
                if k == "motionDetailTall" {
                    continue;
                }
                if let Some(u) = find_video_in_artwork_node(v, allow) {
                    return Some(u);
                }
            }
            None
        }
        Value::Array(arr) => arr.iter().find_map(|v| find_video_in_artwork_node(v, allow)),
        _ => None,
    }
}

fn find_square_video_in_json(val: &Value, allow: &dyn Fn(&str) -> bool) -> Option<String> {
    match val {
        Value::Object(map) => {
            if let Some(tall) = map.get("tallVideoArtwork")
                && let Some(u) = find_video_in_artwork_node(tall, allow)
            {
                return Some(u);
            }
            if let Some(art) = map.get("videoArtwork")
                && let Some(u) = find_video_in_artwork_node(art, allow)
            {
                return Some(u);
            }
            for (k, v) in map {
                if k == "tallVideoArtwork" || k == "videoArtwork" {
                    continue;
                }
                if let Some(u) = find_square_video_in_json(v, allow) {
                    return Some(u);
                }
            }
            None
        }
        Value::Array(arr) => arr.iter().find_map(|v| find_square_video_in_json(v, allow)),
        _ => None,
    }
}

/// Đọc trang HTML công khai của Apple Music, phân tích khối dữ liệu JSON (`<script type="application/json">`)
/// để lấy đường dẫn video, ưu tiên bìa dọc rồi đến bìa vuông.
pub fn extract_square_video_url(html: &str) -> Option<String> {
    extract_square_video_url_with(html, &is_allowed_apple_url)
}

/// Biến thể nhận hàm kiểm tra URL (dùng cho test máy chủ cục bộ).
pub fn extract_square_video_url_with(html: &str, allow: &dyn Fn(&str) -> bool) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let mut blocks: Vec<(bool, &str)> = Vec::new();
    let mut pos = 0usize;
    while let Some(rel_start) = lower[pos..].find("<script") {
        let tag_start = pos + rel_start;
        let Some(rel_gt) = lower[tag_start..].find('>') else {
            break;
        };
        let content_start = tag_start + rel_gt + 1;
        let open_tag = &lower[tag_start..content_start];
        let Some(rel_end) = lower[content_start..].find("</script>") else {
            break;
        };
        let content_end = content_start + rel_end;
        if open_tag.contains("application/json")
            && html.is_char_boundary(content_start)
            && html.is_char_boundary(content_end)
        {
            let preferred = open_tag.contains("serialized-server-data");
            blocks.push((preferred, html[content_start..content_end].trim()));
        }
        pos = content_end + "</script>".len();
    }
    blocks.sort_by_key(|(pref, _)| !*pref);
    for (_, raw_json) in blocks {
        if let Ok(val) = serde_json::from_str::<Value>(raw_json)
            && let Some(url) = find_square_video_in_json(&val, allow)
        {
            return Some(url);
        }
    }
    None
}

fn parse_hls_attrs(attrs: &str) -> Vec<(&str, &str)> {
    let mut out = Vec::new();
    let mut rest = attrs.trim();
    while !rest.is_empty() {
        let Some((k, after_eq)) = rest.split_once('=') else {
            break;
        };
        let key = k.trim().trim_start_matches(',');
        let after_eq = after_eq.trim_start();
        if let Some(after_q) = after_eq.strip_prefix('"') {
            let Some(end_q) = after_q.find('"') else {
                break;
            };
            out.push((key, &after_q[..end_q]));
            rest = after_q[end_q + 1..].trim_start().trim_start_matches(',');
        } else {
            match after_eq.find(',') {
                Some(c) => {
                    out.push((key, after_eq[..c].trim()));
                    rest = after_eq[c + 1..].trim_start();
                }
                None => {
                    out.push((key, after_eq.trim()));
                    break;
                }
            }
        }
    }
    out
}

/// Chọn mức H.264 (`avc1`) trong danh sách `.m3u8` tổng: cỡ gần nhất từ trên so với `target_height`,
/// bitrate thấp nhất của cỡ đó. Trả về URL đầy đủ đã kiểm tên miền Apple.
pub fn pick_hls_variant(master_m3u8: &str, base_url: &str, target_height: u32) -> Option<String> {
    pick_hls_variant_with(master_m3u8, base_url, target_height, &is_allowed_apple_url)
}

/// Biến thể nhận hàm kiểm tra URL (dùng cho test máy chủ cục bộ).
pub fn pick_hls_variant_with(
    master_m3u8: &str,
    base_url: &str,
    target_height: u32,
    allow: &dyn Fn(&str) -> bool,
) -> Option<String> {
    struct Variant {
        height: u32,
        bitrate: u64,
        url: String,
    }
    let mut variants = Vec::new();
    let mut pending: Option<(u32, u64)> = None;

    for raw in master_m3u8.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(attrs) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            let mut avc = false;
            let mut height = 0u32;
            let mut avg_bw = 0u64;
            let mut bw = 0u64;
            for (k, v) in parse_hls_attrs(attrs) {
                match k {
                    "CODECS" => avc = v.to_ascii_lowercase().contains("avc1"),
                    "RESOLUTION" => {
                        if let Some((_, h)) = v.split_once('x').or_else(|| v.split_once('X')) {
                            height = h.parse().unwrap_or(0);
                        }
                    }
                    "AVERAGE-BANDWIDTH" => avg_bw = v.parse().unwrap_or(0),
                    "BANDWIDTH" => bw = v.parse().unwrap_or(0),
                    _ => {}
                }
            }
            let bitrate = if avg_bw > 0 {
                avg_bw
            } else if bw > 0 {
                bw
            } else {
                u64::MAX
            };
            pending = (avc && height > 0).then_some((height, bitrate));
        } else if !line.starts_with('#') {
            if let Some((height, bitrate)) = pending.take()
                && let Some(url) = resolve_url_with(base_url, line, allow)
            {
                variants.push(Variant { height, bitrate, url });
            }
        } else if !line.starts_with("#EXT") {
            pending = None;
        }
    }

    if variants.is_empty() {
        return None;
    }
    let chosen_h = variants
        .iter()
        .filter(|v| v.height >= target_height)
        .map(|v| v.height)
        .min()
        .or_else(|| variants.iter().map(|v| v.height).max())?;

    variants
        .into_iter()
        .filter(|v| v.height == chosen_h)
        .min_by_key(|v| v.bitrate)
        .map(|v| v.url)
}

/// Lấy URL file `.mp4` duy nhất từ danh sách `.m3u8` của mức đã chọn (dùng `BYTERANGE`).
pub fn extract_mp4_url(media_m3u8: &str, base_url: &str) -> Option<String> {
    extract_mp4_url_with(media_m3u8, base_url, &is_allowed_apple_url)
}

/// Biến thể nhận hàm kiểm tra URL (dùng cho test máy chủ cục bộ).
pub fn extract_mp4_url_with(
    media_m3u8: &str,
    base_url: &str,
    allow: &dyn Fn(&str) -> bool,
) -> Option<String> {
    let mut map_uri: Option<String> = None;
    let mut saw_byterange = false;
    let mut segments: Vec<String> = Vec::new();

    for raw in media_m3u8.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(attrs) = line.strip_prefix("#EXT-X-MAP:") {
            for (k, v) in parse_hls_attrs(attrs) {
                if k == "URI" && !v.is_empty() {
                    map_uri = Some(v.to_string());
                } else if k == "BYTERANGE" {
                    saw_byterange = true;
                }
            }
        } else if line.starts_with("#EXT-X-BYTERANGE:") {
            saw_byterange = true;
        } else if !line.starts_with('#') {
            segments.push(line.to_string());
        }
    }

    let chosen = if saw_byterange {
        let target = map_uri.or_else(|| segments.first().cloned())?;
        // Mọi đoạn BYTERANGE đều phải trỏ vào cùng một file mp4 duy nhất.
        if !segments.is_empty() && !segments.iter().all(|s| s == &target) {
            return None;
        }
        target
    } else if segments.len() == 1 && map_uri.is_none() {
        segments.pop()?
    } else {
        return None;
    };

    if !chosen.to_ascii_lowercase().contains(".mp4") {
        return None;
    }
    resolve_url_with(base_url, &chosen, allow)
}

/// Kiểm tra nhanh đầu file có phải ISO BMFF / MP4 hợp lệ (`ftyp` + hộp kế tiếp hợp lệ).
pub fn is_valid_mp4(bytes: &[u8]) -> bool {
    if bytes.len() < 24 {
        return false;
    }
    let ftyp_size = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    if ftyp_size < 16 || ftyp_size + 8 > bytes.len() {
        return false;
    }
    if &bytes[4..8] != b"ftyp" {
        return false;
    }
    // Nhãn thương hiệu chính (4 byte sau `ftyp`) phải là ASCII in được.
    if !bytes[8..12].iter().all(|&b| (0x20..=0x7E).contains(&b)) {
        return false;
    }
    // Hộp kế tiếp sau `ftyp` phải có kích thước và tên hộp ASCII hợp lệ.
    let next = &bytes[ftyp_size..];
    let next_size = u32::from_be_bytes([next[0], next[1], next[2], next[3]]) as usize;
    let valid_size = next_size == 0 || next_size == 1 || (next_size >= 8 && ftyp_size + next_size <= bytes.len());
    let valid_kind = next[4..8].iter().all(|&b| (0x20..=0x7E).contains(&b));
    valid_size && valid_kind
}

/// Trạng thái bộ đệm bìa động trong RAM của [`crate::app::App`].
#[derive(Default)]
pub struct ArtworkState {
    cache: VecDeque<(ArtKey, Option<String>)>,
    pending: Option<ArtKey>,
    stills: VecDeque<(ArtKey, Pic)>,
}

impl ArtworkState {
    pub fn is_pending(&self, key: &ArtKey) -> bool {
        self.pending.as_ref().is_some_and(|k| k.same_cover(key))
    }

    pub fn still_of(&self, key: &ArtKey) -> Option<&Pic> {
        self.stills.iter().find(|(k, _)| k.same_cover(key)).map(|(_, pic)| pic)
    }

    pub fn insert_still(&mut self, key: ArtKey, pic: Pic) {
        self.stills.retain(|(k, _)| !k.same_cover(&key));
        self.stills.push_front((key, pic));
        self.stills.truncate(4);
    }

    pub fn path_of(&self, key: &ArtKey) -> Option<&str> {
        self.cache.iter().find(|(k, _)| k.same_cover(key)).and_then(|(_, v)| v.as_deref())
    }

    /// Đồng bộ khoá mong muốn. Trả `Some(Some(k))` khi cần gọi tải mới, `Some(None)` khi cần huỷ yêu cầu đang chờ.
    pub fn sync(&mut self, want: Option<ArtKey>) -> Option<Option<ArtKey>> {
        let Some(key) = want else {
            return self.pending.take().map(|_| None);
        };
        if let Some(pos) = self.cache.iter().position(|(k, _)| k.same_cover(&key)) {
            if pos > 0
                && let Some(entry) = self.cache.remove(pos)
            {
                self.cache.push_front(entry);
            }
            return self.pending.take().map(|_| None);
        }
        if self.is_pending(&key) {
            return None;
        }
        self.pending = Some(key.clone());
        Some(Some(key))
    }

    pub fn insert(&mut self, key: ArtKey, path: Option<String>) {
        if self.is_pending(&key) {
            self.pending = None;
        }
        if let Some(pos) = self.cache.iter().position(|(k, _)| k.same_cover(&key)) {
            self.cache.remove(pos);
        }
        self.cache.push_front((key, path));
        self.cache.truncate(CACHE_MAX);
    }

    pub fn clear(&mut self) {
        self.cache.clear();
        self.stills.clear();
        self.pending = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::App;
    use crate::config::{Config, DEFAULT, parse};
    use crate::data::Saved;
    use crate::msg::{Effect, Event, Msg};

    fn media(artist: &str, album: &str, title: &str, playing: bool) -> Media {
        Media {
            title: title.into(),
            artist: artist.into(),
            album: album.into(),
            cover: None,
            backdrop: None,
            playing,
            position: 0,
            at: 0,
            length: 180_000,
            can_prev: true,
            can_next: true,
            can_seek: true,
            video: false,
        }
    }

    #[test]
    fn videos_never_request_album_art() {
        let mut clip = media("Artist", "Album", "Clip", true);
        clip.video = true;
        assert!(art_key(&clip, CoverQuality::Medium).is_none());
    }

    #[test]
    fn config_music_defaults() {
        let old = parse("[music]\nlyrics = false\n").unwrap();
        assert!(!old.music.lyrics);
        assert!(old.music.motion_cover);
        assert_eq!(old.music.album_background, crate::config::AlbumBackground::WholePanel);
        assert_eq!(old.music.cover_quality, CoverQuality::Medium);

        let def = parse(DEFAULT).unwrap();
        assert_eq!(def.music, Config::default().music);
        assert!(DEFAULT.contains("motion_cover = true"));
        assert!(DEFAULT.contains(r#"album_background = "whole_panel""#));
        assert!(DEFAULT.contains("cover_quality = \"medium\""));

        let custom = parse("[music]\nmotion_cover = false\nalbum_background = false\ncover_quality = \"sharp\"\n").unwrap();
        assert!(!custom.music.motion_cover);
        assert_eq!(custom.music.album_background, crate::config::AlbumBackground::Off);
        assert_eq!(custom.music.cover_quality, CoverQuality::Sharp);
        assert_eq!(CoverQuality::Saver.height(), 360);
        assert_eq!(CoverQuality::Medium.height(), 486);
        assert_eq!(CoverQuality::Sharp.height(), 768);
    }

    #[test]
    fn normalize_and_match_handles_deluxe_remastered_feat_and_vietnamese() {
        assert_eq!(normalize("Dawn FM (Deluxe Edition)"), "dawn fm");
        assert_eq!(normalize("Abbey Road [2019 Remastered]"), "abbey road");
        assert_eq!(normalize("Lạc Trôi (feat. SlimV)"), "lac troi");
        assert_eq!(normalize("Đừng Làm Trái Tim Anh Đau - Single"), "dung lam trai tim anh dau");

        assert!(artist_matches("Sơn Tùng M-TP", "Son Tung M-TP"));
        assert!(artist_matches("Đen, JustaTee", "Đen"));
        assert!(artist_matches("Metro Boomin, The Weeknd, 21 Savage", "The Weeknd"));
        assert!(!artist_matches("Sơn Tùng M-TP", "Tùng Dương"));
        assert!(!artist_matches("The Weeknd", "Drake"));
        assert!(!artist_matches("The Weeknd", "The Weeknd Tribute Band"));

        assert!(album_matches("Dawn FM (Deluxe)", "Dawn FM"));
        assert!(album_matches("SOS Deluxe: LANA", "SOS"));
        assert!(album_matches("Abbey Road (Remastered)", "Abbey Road"));
        assert!(album_matches("Đừng Làm Trái Tim Anh Đau", "Dung Lam Trai Tim Anh Dau (Single)"));
        assert!(!album_matches("Red", "Red Pill Blues"));
        assert!(!album_matches("After Hours", "Dawn FM"));

        assert!(track_matches("Rich Nigga Shit", "Rich N***a Sh*t"));
        assert!(track_matches("Hãy Trao Cho Anh (feat. Snoop Dogg)", "Hãy Trao Cho Anh"));
        assert!(!track_matches("Nơi Này Có Anh", "Lạc Trôi"));
    }

    #[test]
    fn pick_album_and_song_results_reject_wrong_artist_or_wrong_album() {
        let album_json = br#"{
            "resultCount": 3,
            "results": [
                {"collectionId": 111, "artistName": "Other Artist", "collectionName": "Dawn FM"},
                {"collectionId": 222, "artistName": "The Weeknd", "collectionName": "After Hours"},
                {"collectionId": 1603164027, "artistName": "The Weeknd", "collectionName": "Dawn FM (Deluxe)"}
            ]
        }"#;
        assert_eq!(pick_album_result(album_json, "The Weeknd", "Dawn FM"), Some(1603164027));
        // Cùng tên album nhưng khác ca sĩ -> tuyệt đối không chọn.
        assert_eq!(pick_album_result(album_json, "Drake", "Dawn FM"), None);

        let song_json = r#"{
            "resultCount": 2,
            "results": [
                {"collectionId": 999, "artistName": "Ca Sĩ Khác", "collectionName": "Album Khác", "trackName": "Chạy Ngay Đi"},
                {"collectionId": 1380123456, "artistName": "Sơn Tùng M-TP", "collectionName": "Chạy Ngay Đi - Single", "trackName": "Chạy Ngay Đi"}
            ]
        }"#.as_bytes();
        assert_eq!(pick_song_result(song_json, "Son Tung M-TP", "Chay Ngay Di", ""), Some(1380123456));
        assert_eq!(pick_song_result(song_json, "Đen Vâu", "Chạy Ngay Đi", ""), None);
    }

    #[test]
    fn video_prefers_portrait_and_falls_back_to_square() {
        let with_both = r#"<!doctype html><html><head></head><body>
            <script type="application/json" id="serialized-server-data">
            {"data":[{"sections":[{"items":[{
                "tallVideoArtwork":{"dictionary":{"motionDetailTall":{"video":"https://mvod.itunes.apple.com/tall/P1_default.m3u8"}}},
                "videoArtwork":{"dictionary":{"motionDetailSquare":{"video":"https://mvod.itunes.apple.com/square/P2_default.m3u8"}}}
            }]}]}]}
            </script>
        </body></html>"#;
        assert_eq!(
            extract_square_video_url(with_both).as_deref(),
            Some("https://mvod.itunes.apple.com/tall/P1_default.m3u8")
        );

        let only_tall = r#"<html><script type="application/json" id="serialized-server-data">
            {"tallVideoArtwork":{"dictionary":{"motionDetailTall":{"video":"https://mvod.itunes.apple.com/tall/P1_default.m3u8"}}}}
        </script></html>"#;
        assert_eq!(extract_square_video_url(only_tall), extract_square_video_url(with_both));
        assert_eq!(extract_square_video_url(&with_both.replace("tallVideoArtwork", "unused")).as_deref(),
            Some("https://mvod.itunes.apple.com/square/P2_default.m3u8"));

        let untrusted = r#"<html><script type="application/json" id="serialized-server-data">
            {"videoArtwork":{"dictionary":{"motionDetailSquare":{"video":"https://evil.example.com/a.m3u8"}}}}
        </script></html>"#;
        assert_eq!(extract_square_video_url(untrusted), None);

        let no_video = r#"<html><script type="application/json" id="serialized-server-data">{"data":[]}</script></html>"#;
        assert_eq!(extract_square_video_url(no_video), None);
    }

    #[test]
    fn pick_hls_variant_chooses_avc1_closest_above_and_lowest_bitrate() {
        let master = "\
#EXTM3U
#EXT-X-I-FRAME-STREAM-INF:BANDWIDTH=621703,CODECS=\"avc1.64001f\",RESOLUTION=486x486,URI=\"iframes.m3u8\"
#EXT-X-STREAM-INF:AVERAGE-BANDWIDTH=683435,BANDWIDTH=883736,CODECS=\"hvc1.2.20000000.L123.B0\",RESOLUTION=486x486
https://mvod.itunes.apple.com/hevc_486.m3u8
#EXT-X-STREAM-INF:AVERAGE-BANDWIDTH=250756,BANDWIDTH=323190,CODECS=\"avc1.64001f\",RESOLUTION=360x360
https://mvod.itunes.apple.com/avc_360.m3u8
#EXT-X-STREAM-INF:AVERAGE-BANDWIDTH=1502840,BANDWIDTH=1940864,CODECS=\"avc1.64001f\",RESOLUTION=486x486
https://mvod.itunes.apple.com/avc_486_hi.m3u8
#EXT-X-STREAM-INF:AVERAGE-BANDWIDTH=738737,BANDWIDTH=936032,CODECS=\"avc1.64001f\",RESOLUTION=486x486
avc_486_lo.m3u8
#EXT-X-STREAM-INF:AVERAGE-BANDWIDTH=2047349,BANDWIDTH=2759272,CODECS=\"avc1.64001f\",RESOLUTION=768x768
https://mvod.itunes.apple.com/avc_768.m3u8
";
        let base = "https://mvod.itunes.apple.com/v4/master.m3u8";
        assert_eq!(
            pick_hls_variant(master, base, 360).as_deref(),
            Some("https://mvod.itunes.apple.com/avc_360.m3u8")
        );
        assert_eq!(
            pick_hls_variant(master, base, 486).as_deref(),
            Some("https://mvod.itunes.apple.com/v4/avc_486_lo.m3u8")
        );
        assert_eq!(
            pick_hls_variant(master, base, 768).as_deref(),
            Some("https://mvod.itunes.apple.com/avc_768.m3u8")
        );
        // Không có mức nào >= 1080 thì lấy mức avc1 cao nhất hiện có (768).
        assert_eq!(
            pick_hls_variant(master, base, 1080).as_deref(),
            Some("https://mvod.itunes.apple.com/avc_768.m3u8")
        );
    }

    #[test]
    fn extract_mp4_url_and_validate_apple_urls_and_mp4_magic() {
        let media_m3u8 = "\
#EXTM3U
#EXT-X-MAP:URI=\"clip_486-.mp4\",BYTERANGE=\"897@0\"
#EXTINF:3.0,
#EXT-X-BYTERANGE:241168@897
clip_486-.mp4
#EXTINF:3.0,
#EXT-X-BYTERANGE:338013@242065
clip_486-.mp4
#EXT-X-ENDLIST
";
        let base = "https://mvod.itunes.apple.com/itunes-assets/HLSMusic122/v4/x/var.m3u8";
        assert_eq!(
            extract_mp4_url(media_m3u8, base).as_deref(),
            Some("https://mvod.itunes.apple.com/itunes-assets/HLSMusic122/v4/x/clip_486-.mp4")
        );

        assert!(is_allowed_apple_url("https://itunes.apple.com/search?term=a"));
        assert!(is_allowed_apple_url("https://mvod.itunes.apple.com/a/b.mp4"));
        assert!(is_allowed_apple_url("https://music.apple.com/us/album/1603164027"));
        assert!(is_allowed_apple_url("https://is1-ssl.mzstatic.com/a.mp4"));
        for bad in [
            "http://itunes.apple.com/search",
            "https://artwork.m8tec.top/api/v1/artwork",
            "https://itunes.apple.com.evil.com/a.mp4",
            "https://evil-music.apple.com/us/album/1",
            "https://mzstatic.com.evil.org/x.mp4",
            "https://user@itunes.apple.com/x",
            "file:///C:/test.mp4",
        ] {
            assert!(!is_allowed_apple_url(bad), "phải từ chối {bad}");
        }

        // MP4 tối thiểu hợp lệ: hộp ftyp (20 byte) + hộp moov (8 byte).
        let mut mp4 = Vec::new();
        mp4.extend_from_slice(&20u32.to_be_bytes());
        mp4.extend_from_slice(b"ftypisom\0\0\x02\0isom");
        mp4.extend_from_slice(&8u32.to_be_bytes());
        mp4.extend_from_slice(b"moov");
        assert!(is_valid_mp4(&mp4));
        assert!(!is_valid_mp4(b"<html>not an mp4 file at all</html>"));
        assert!(!is_valid_mp4(b"\x00\x00\x00\x14ftyp"));
    }

    #[test]
    fn same_album_keeps_pending_download_and_ready_surface() {
        let mut state = ArtworkState::default();
        let key = |album: &str, title: &str| {
            art_key(&media("A", album, title, true), CoverQuality::Medium).unwrap()
        };
        let a = key("Album", "Một");
        let b = key("Album", "Hai");
        assert_eq!(state.sync(Some(a.clone())), Some(Some(a.clone())));
        assert_eq!(state.sync(Some(b.clone())), None);
        state.insert(a, Some("clip.mp4".into()));
        assert_eq!(state.path_of(&b), Some("clip.mp4"));
        assert_eq!(state.sync(Some(b.clone())), None);
        for other in [
            ArtKey { artist: "B".into(), ..b.clone() },
            ArtKey { quality: CoverQuality::Sharp, ..b },
            key("", "Một"),
            key("", "Hai"),
        ] {
            assert_eq!(state.path_of(&other), None);
            assert_eq!(state.sync(Some(other.clone())), Some(Some(other)));
        }
    }

    #[test]
    fn still_follows_album_and_respects_motion_settings() {
        use crate::data::Bitmap;
        let mut app = App::new(Config::default(), Saved::default());
        let pic = |side: u32| Pic(std::sync::Arc::new(Bitmap {
            w: side, h: side, px: vec![0; side as usize * side as usize * 4],
        }));
        let mut song = media("A", "Album", "Một", true);
        let key = art_key(&song, CoverQuality::Medium).unwrap();
        let small = pic(64);
        let sharp = pic(196);
        song.cover = Some(small.clone());
        app.on(1, Msg::Event(Event::Media(Some(song.clone()))));
        app.on(2, Msg::Event(Event::ArtworkStill(key, sharp.clone())));
        assert_eq!(app.current_cover(), Some(&sharp));
        song.title = "Hai".into();
        app.on(3, Msg::Event(Event::Media(Some(song.clone()))));
        assert_eq!(app.current_cover(), Some(&sharp));
        app.reduced_motion = true;
        assert_eq!(app.current_cover(), Some(&small));
        app.reduced_motion = false;
        song.album = "Khác".into();
        app.on(4, Msg::Event(Event::Media(Some(song))));
        assert_eq!(app.current_cover(), Some(&small));
    }

    #[test]
    fn app_respects_power_saver_reduced_motion_fullscreen_and_toggle() {
        let mut app = App::new(Config::default(), Saved::default());
        let m = media("The Weeknd", "Dawn FM", "Sacrifice", true);
        let key = art_key(&m, CoverQuality::Medium).unwrap();

        let fx = app.on(1_000, Msg::Event(Event::Media(Some(m.clone()))));
        assert!(fx.contains(&Effect::FetchArtwork(Some(key.clone()))));

        app.on(1_500, Msg::Event(Event::Artwork(key.clone(), Some("C:\\cache\\a.mp4".into()))));
        assert_eq!(app.current_artwork(), Some("C:\\cache\\a.mp4"));

        // Tiết kiệm pin, giảm chuyển động, toàn màn hình -> chỉ hiện ảnh tĩnh.
        app.power_saver = true;
        assert_eq!(app.current_artwork(), None);
        app.power_saver = false;
        assert_eq!(app.current_artwork(), Some("C:\\cache\\a.mp4"));

        app.on(2_000, Msg::Event(Event::ReducedMotion(true)));
        assert_eq!(app.current_artwork(), None);
        app.on(2_100, Msg::Event(Event::ReducedMotion(false)));
        assert_eq!(app.current_artwork(), Some("C:\\cache\\a.mp4"));

        app.on(2_200, Msg::Event(Event::Fullscreen(0, true)));
        assert_eq!(app.current_artwork(), None);
        app.on(2_300, Msg::Event(Event::Fullscreen(0, false)));
        assert_eq!(app.current_artwork(), Some("C:\\cache\\a.mp4"));

        // Tắt cấu hình -> không trả đường dẫn.
        let mut cfg = app.config.clone();
        cfg.music.motion_cover = false;
        app.on(2_400, Msg::Event(Event::Config(Box::new(cfg))));
        assert_eq!(app.current_artwork(), None);
    }
}
