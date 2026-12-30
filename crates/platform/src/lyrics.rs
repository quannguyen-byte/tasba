//! Hỏi lời bài hát từ `lrclib.net` với `User-Agent: Pilune`.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use pilune_core::lyrics::{Lyrics, TrackKey, parse_lrc, parse_plain};
use pilune_core::msg::{Emit, Event};
use serde::Deserialize;

use crate::http::{self, Redirects, Reply, percent_encode};
use crate::worker;

const TIMEOUT: Duration = Duration::from_secs(8);
const MAX_BODY: usize = 512 * 1024;
const MAX_DURATION_DIFF_SECS: f64 = 3.0;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LrcReply {
    artist_name: String,
    track_name: String,
    plain_lyrics: Option<String>,
    #[serde(default)]
    duration: Option<f64>,
    #[serde(default)]
    instrumental: bool,
    #[serde(default)]
    synced_lyrics: Option<String>,
}

pub struct LyricsSource {
    emit: Emit,
    seq: Arc<AtomicU64>,
    base_url: String,
}

impl LyricsSource {
    pub fn start(emit: Emit) -> Self {
        Self::with_base(emit, "https://lrclib.net")
    }

    pub fn with_base(emit: Emit, base_url: impl Into<String>) -> Self {
        Self { emit, seq: Arc::new(AtomicU64::new(0)), base_url: base_url.into() }
    }

    pub fn fetch(&self, key: TrackKey) {
        let ticket = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let seq = self.seq.clone();
        let emit = self.emit.clone();
        let base = self.base_url.clone();
        worker::aside(move || {
            let cancelled = || seq.load(Ordering::Relaxed) != ticket;
            if cancelled() { return; }
            let result = if crate::artwork::is_metered_network() {
                Err(io::Error::other("Mạng tính phí"))
            } else {
                lookup(&base, &key, cancelled)
            };
            if !cancelled() {
                emit(match result {
                    Ok(lyrics) => Event::Lyrics(key, lyrics),
                    Err(_) => Event::LyricsFailed(key),
                });
            }
        });
    }
}

/// Tìm lời khớp nhất từ một địa chỉ gốc LRCLIB (dùng được với server giả trong test).
pub fn fetch_from(base: &str, key: &TrackKey, cancelled: impl Fn() -> bool) -> Option<Lyrics> {
    lookup(base, key, cancelled).ok().flatten()
}

fn clean(s: &str) -> &str {
    let s = s.trim();
    let lower = s.to_ascii_lowercase();
    let end = [
        " (official video)",
        " (official music video)",
        " [official video]",
        " - topic",
        " (feat.",
        " feat.",
        " ft.",
        " featuring ",
    ]
    .iter()
    .filter_map(|pat| lower.find(pat))
    .min()
    .unwrap_or(s.len());
    s[..end].trim()
}

fn lookup(base: &str, key: &TrackKey, cancelled: impl Fn() -> bool) -> io::Result<Option<Lyrics>> {
    let base = base.trim_end_matches('/');
    let artist = clean(&key.artist);
    let title = clean(&key.title);
    if artist.is_empty() || title.is_empty() || cancelled() {
        return Ok(None);
    }
    let query = format!("artist_name={}&track_name={}", percent_encode(artist), percent_encode(title));
    let mut best = None;
    let mut consider = |item: LrcReply| {
        if clean(&item.artist_name).to_lowercase() != artist.to_lowercase()
            || clean(&item.track_name).to_lowercase() != title.to_lowercase()
            || item.instrumental
        {
            return false;
        }
        let diff = if key.duration_s == 0 {
            0.
        } else {
            let Some(d) = item.duration else { return false };
            (d - f64::from(key.duration_s)).abs()
        };
        if diff > MAX_DURATION_DIFF_SECS {
            return false;
        }
        let Some(lyrics) = item
            .synced_lyrics
            .as_deref()
            .map(parse_lrc)
            .filter(|l| l.lines.iter().any(|line| !line.text.is_empty()))
            .or_else(|| item.plain_lyrics.as_deref().and_then(parse_plain))
        else {
            return false;
        };
        let rank = (lyrics.plain, diff);
        if best.as_ref().is_none_or(|(r, _)| rank < *r) {
            best = Some((rank, lyrics));
        }
        // /get có thể trả bản thu khác. Chỉ dừng sớm khi khớp tới giây làm tròn.
        !rank.0 && rank.1 <= 0.5
    };
    if key.duration_s > 0 {
        let reply = http_get(&format!("{base}/api/get?{query}&duration={}", key.duration_s))?;
        match reply.status {
            200 => {
                let item: LrcReply = serde_json::from_slice(&reply.body)?;
                if item.instrumental {
                    return Ok(None);
                }
                if consider(item) {
                    return Ok(best.map(|(_, l)| l));
                }
            }
            404 => {}
            _ => return Err(io::Error::other("LRCLIB")),
        }
    }
    if cancelled() {
        return Ok(None);
    }
    let result = http_get(&format!("{base}/api/search?{query}")).and_then(|reply| match reply.status {
        200 => Ok(serde_json::from_slice::<Vec<LrcReply>>(&reply.body)?),
        404 => Ok(Vec::new()),
        _ => Err(io::Error::other("LRCLIB")),
    });
    match result {
        Ok(items) => {
            for item in items {
                consider(item);
            }
        }
        Err(e) if best.is_none() => return Err(e),
        Err(_) => {}
    }
    Ok(best.map(|(_, lyr)| lyr))
}

fn http_get(url: &str) -> io::Result<Reply> {
    http::send("GET", url, &[("User-Agent", "Tasba")], None, MAX_BODY, TIMEOUT, Redirects::Follow)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::thread;

    fn start_mock(responses: Vec<(u16, String)>) -> (String, mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            for (status, body) in responses {
                let Ok((mut s, _)) = listener.accept() else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).unwrap_or(0);
                let _ = tx.send(String::from_utf8_lossy(&buf[..n]).into_owned());
                let reason = if status == 200 { "OK" } else { "Not Found" };
                let reply = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(reply.as_bytes());
            }
        });
        (format!("http://127.0.0.1:{port}"), rx)
    }

    /// Soi một bài thật: đặt `PILUNE_SONG` là `ca sĩ|tên bài|số giây`.
    #[test]
    #[ignore = "gọi lrclib.net thật"]
    fn real_song_reads_cleanly() {
        let song = std::env::var("PILUNE_SONG").unwrap();
        let part: Vec<_> = song.split('|').collect();
        let key = TrackKey { artist: part[0].into(), title: part[1].into(), duration_s: part[2].parse().unwrap() };
        let l = fetch_from("https://lrclib.net", &key, || false).expect("có lời");
        let long = l.lines.iter().map(|l| l.text.chars().count()).max().unwrap();
        println!("{} câu, dài nhất {long}, {} câu có mốc từng chữ, thường {}", l.lines.len(), l.lines.iter().filter(|l| !l.words.is_empty()).count(), l.plain);
        assert!(l.lines.iter().all(|l| !l.text.contains("{agent") && !l.text.contains("[0")) && long < 200);
    }

    #[test]
    fn percent_encode_escapes_vietnamese_and_reserved_chars() {
        assert_eq!(percent_encode("A & B+C"), "A%20%26%20B%2BC");
        assert_eq!(percent_encode("Đêm"), "%C4%90%C3%AAm");
    }

    #[test]
    fn fetch_uses_pilune_ua_and_get_endpoint_first() {
        let body = r#"{"artistName":"Ca sĩ","trackName":"Bài hát","duration":200.0,"instrumental":false,"syncedLyrics":"[00:10.00] Xin chào"}"#.into();
        let (base, rx) = start_mock(vec![(200, body)]);
        let key = TrackKey { title: "Bài hát".into(), artist: "Ca sĩ".into(), duration_s: 200 };

        let lyr = fetch_from(&base, &key, || false).expect("phải lấy được lời từ /api/get");
        assert_eq!(lyr.line_at(10_000), Some("Xin chào"));

        let req = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(req.starts_with("GET /api/get?"), "phải gọi /api/get trước: {req}");
        assert!(req.contains("duration=200"), "{req}");
        assert!(req.contains("User-Agent: Tasba\r\n"), "phải gửi User-Agent: Tasba: {req}");
    }

    #[test]
    fn fetch_falls_back_to_search_and_picks_synced_within_3_seconds() {
        let search_body = r#"[
            {"artistName":"Band","trackName":"Song","duration":205.0,"instrumental":false,"syncedLyrics":"[00:01.00] Lệch quá 3 giây"},
            {"artistName":"Band","trackName":"Song","duration":201.0,"instrumental":false,"syncedLyrics":null},
            {"artistName":"Band","trackName":"Song","duration":202.4,"instrumental":false,"syncedLyrics":"[00:05.00] Khớp gần đúng"},
            {"artistName":"Band","trackName":"Song","duration":200.5,"instrumental":false,"syncedLyrics":"[00:05.00] Khớp sát nhất"}
        ]"#.into();
        let (base, rx) = start_mock(vec![(404, "{}".into()), (200, search_body)]);
        let key = TrackKey { title: "Song".into(), artist: "Band".into(), duration_s: 200 };

        let lyr = fetch_from(&base, &key, || false).expect("phải tìm được bản khớp từ /api/search");
        assert_eq!(lyr.line_at(5_000), Some("Khớp sát nhất"));

        let req1 = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let req2 = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(req1.starts_with("GET /api/get?"));
        assert!(req2.starts_with("GET /api/search?"));
        assert!(req2.contains("User-Agent: Tasba\r\n"));
    }

    #[test]
    fn approximate_get_does_not_hide_a_better_synced_version() {
        let key = TrackKey { title: "Song".into(), artist: "Band".into(), duration_s: 200 };
        let near = r#"{"artistName":"Band","trackName":"Song","duration":202.5,"syncedLyrics":"[00:05]A"}"#;
        let exact = r#"[{"artistName":"Band","trackName":"Song","duration":200,"syncedLyrics":"[00:02]B"}]"#;
        let (url, _requests) = start_mock(vec![(200, near.into()), (200, exact.into())]);
        assert_eq!(fetch_from(&url, &key, || false).unwrap().line_at(2000), Some("B"));
    }

    #[test]
    fn strict_match_and_plain_fallback() {
        let key = TrackKey { title: "Song (Official Video)".into(), artist: "Band - Topic".into(), duration_s: 200 };
        let bad = r#"{"artistName":"Other","trackName":"Song","duration":200,"syncedLyrics":"[00:01]Sai"}"#;
        let plain = r#"{"artistName":"Band","trackName":"Song","duration":200,"plainLyrics":"A\nB"}"#;
        let good = r#"{"artistName":"Band feat. B","trackName":"Song","duration":203,"syncedLyrics":"[00:01]Đúng"}"#;
        for (get, list, timed) in [(bad, format!("[{plain},{bad}]"), false), (plain, format!("[{good}]"), true)] {
            let (base, rx) = start_mock(vec![(200, get.into()), (200, list)]);
            let lyr = lookup(&base, &key, || false).unwrap().unwrap();
            assert_eq!(lyr.plain, !timed);
            assert_eq!(lyr.line_at(1000), timed.then_some("Đúng"));
            assert!(rx.recv().unwrap().contains("artist_name=Band&track_name=Song&"));
        }
    }

    #[test]
    fn errors_are_not_empty_lyrics() {
        let key = TrackKey { title: "M".into(), artist: "N".into(), duration_s: 180 };
        for status in [200, 429, 503] {
            let (base, _) = start_mock(vec![(status, "?!".into())]);
            assert!(lookup(&base, &key, || false).is_err());
        }
        let (base, _) = start_mock(vec![(404, "{}".into()), (404, "{}".into())]);
        assert_eq!(lookup(&base, &key, || false).unwrap(), None);
        assert!(lookup(&base, &key, || false).is_err());
    }
}
