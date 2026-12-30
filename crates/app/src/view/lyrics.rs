//! Trang lời. Chỉ dựng vùng nhìn và vài câu đệm ở hai mép.
use super::panel::{HOME_HEADER_H, home_media};
use super::{Cx, ellipsis, icon_button, small_button};
use pilune_core::color::{MUTED, WHITE};
use pilune_core::lyrics::{LyricDo as Do, Lyrics, guess_words, media_position, track_key};
use pilune_core::msg::Action;
use pilune_core::t;
use pilune_ui::layout;
use pilune_ui::node::{
    Align, Gesture, Key, Kind, Len, Motion, Node, Sweep, TextStyle, col, icon, row, space, text,
};

pub(super) fn animating(cx: &Cx) -> bool {
    let app = cx.app;
    app.config.bar.slide != 0
        && !app.reduced_motion
        && !app.away
        && !app.fullscreen.get(cx.monitor).copied().unwrap_or(false)
}

fn header(cx: &Cx, w: f32) -> Node<Action> {
    // Là một trang của pill thì vuốt sang trang khác, không cần nút quay lại.
    let back = cx
        .app
        .lyrics_from_media()
        .then(|| icon_button("f-chevron-left", 16., t!("Quay lại", "Back"), Action::Back).radius(14.));
    let title = if cx.app.lyrics_from_media() { t!("Lời bài hát", "Lyrics").to_owned() }
        else { super::panel::page_title(cx, cx.app.page_index()) };
    let mut heading: Vec<_> = back.into_iter().collect();
    heading.push(ellipsis(title, 20., 650).grow());
    if cx.app.config.music.lyrics && cx.app.media.as_ref().and_then(track_key)
        .is_some_and(|k| matches!(cx.app.lyrics.get(&k), Some(Some(_)))) {
        heading.push(text("LRCLIB", 12., 600).color(MUTED));
    }
    let title = row(heading).gap(10.).size(w, HOME_HEADER_H).pad(20., 0., 20., 0.);
    if let Some(m) = &cx.app.media {
        let tile = row([home_media(cx, m, true).grow()]).w(Len::Px(w)).pad(18., 0., 18., 0.);
        col([title, tile])
    } else { title }
}

fn status(message: &'static str, action: Option<(&'static str, Do)>) -> Node<Action> {
    let mut nodes = vec![text(message, 16., 600).color(WHITE.alpha(0.8))];
    if let Some((label, a)) = action {
        nodes.push(small_button(label, Action::Lyric(a)));
    }
    col(nodes).center().gap(16.).pad(0., 0., 0., 36.)
}

pub fn lyrics(cx: &Cx, w: f32, max_h: f32) -> Node<Action> {
    let app = cx.app;
    let key = app.media.as_ref().and_then(track_key);
    let cached = key.as_ref().and_then(|k| app.lyrics.get(k));
    let ready = app.config.music.lyrics && matches!(cached, Some(Some(l)) if !l.lines.is_empty());
    let h = max_h.min(if ready { 510. } else if app.media.is_some() { 278. } else { 170. });
    let header = header(cx, w);
    let room = (h - layout(cx.ink, &header, w, h).rect.h).max(0.);
    let body = if !app.config.music.lyrics {
        status(t!("Đã tắt lời bài hát", "Lyrics are off"), Some((t!("Bật lời", "Enable lyrics"), Do::Enable)))
    } else if let Some(m) = &app.media
        && let Some(key) = key
    {
        match cached {
            None if !m.playing => status(t!("Nhạc đang tạm dừng", "Music paused"), None),
            None => status(t!("Đang tìm lời…", "Looking for lyrics…"), None),
            Some(Some(lyr)) if !lyr.lines.is_empty() => {
                let footer = footer(cx, lyr.plain);
                let footer_h = if footer.is_some() { 44_f32.min(room * 0.45) } else { 0. };
                let view = verses(cx, lyr, media_position(m, app.now), key.id(), w, room - footer_h);
                if let Some(footer) = footer { col([view, footer.size(w, footer_h)]) } else { view }
            }
            _ => {
                let msg = if app.lyrics.failed(&key) {
                    t!("Không kết nối được LRCLIB", "Cannot reach LRCLIB")
                } else {
                    t!("Không có lời bài hát", "No lyrics found")
                };
                status(msg, Some((t!("Tìm lại", "Try again"), Do::Retry)))
            }
        }
    } else {
        status(t!("Chưa phát nhạc", "No music playing"), None)
    };
    col([header, body.size(w, room)]).size(w, h).color(WHITE)
}

fn footer(cx: &Cx, plain: bool) -> Option<Node<Action>> {
    let state = &cx.app.lyrics;
    let mut kids = Vec::new();
    if let Some(i) = state.menu {
        let copy = |symbol, label: &str, all| {
            row([icon(symbol, 15.), text(label, 13., 600)]).gap(6.).center()
                .h(Len::Px(28.)).pad(10., 0., 10., 0.).radius(9.)
                .bg(WHITE.alpha(0.12)).hover(WHITE.alpha(0.18))
                .button(label, Action::Lyric(Do::Copy(all)))
        };
        kids.push(copy("f-copy", t!("Chép câu", "Copy line"), false));
        kids.push(copy("f-document-multiple", t!("Chép cả bài", "Copy all"), true));
        kids.push(icon_button("f-dismiss", 14., t!("Đóng", "Close"), Action::Lyric(Do::Menu(i))));
    } else if plain {
        kids.push(text(t!("Lời không theo nhạc", "Unsynced lyrics"), 13., 500).color(WHITE.alpha(0.72)));
    } else if state.preview.is_some() {
        kids.push(small_button(t!("Theo nhạc", "Follow"), Action::Lyric(Do::Follow)));
    } else {
        return None;
    }
    Some(row(kids).gap(8.).center().pad(24., 0., 24., 8.))
}

fn verses(cx: &Cx, lyr: &Lyrics, pos: u64, id: u64, w: f32, h: f32) -> Node<Action> {
    let app = cx.app;
    let m = app.media.as_ref().unwrap();
    let animated = app.config.bar.slide != 0 && !app.reduced_motion;
    let moving = m.playing && animating(cx);
    let active = lyr.lines.partition_point(|l| l.at <= pos).checked_sub(1);
    let focus = app.lyrics.preview.unwrap_or(if lyr.plain { 0 } else { active.unwrap_or(0) }).min(lyr.lines.len() - 1);
    let intro = !lyr.plain && active.is_none() && app.lyrics.preview.is_none();
    let style = TextStyle { lines: 12, line: 1.26, ..TextStyle::new(24., 700) };
    let mut items = Vec::new();
    let mut top = if lyr.plain { 0. } else { h * 0.37 };
    // Đo từ mốc giữa ra hai phía, không đo hay tạo lớp cho 500 câu mỗi lần đổi.
    // Không phụ thuộc ký tự chấm của phông. Mỗi chấm tự sáng trong một phần ba đoạn dạo.
    let dots = |key: Key, start: u64, end: u64, current: bool| {
        let span = end.saturating_sub(start);
        row((0..3).map(|i| {
            let a = start + span * i / 3;
            let b = start + span * (i + 1) / 3;
            let progress = if current && b > a {
                (pos.saturating_sub(a) as f32 / (b - a) as f32).min(1.)
            } else { 0. };
            let delay = a.saturating_sub(pos) as u32;
            let duration = if current && moving { b.saturating_sub(pos.max(a)) as u32 } else { 0 };
            space().size(8., 8.).radius(4.).bg(WHITE).color(WHITE).opacity(0.28 + 0.72 * progress)
                .key(Key::at("lyric-dot", key.0.wrapping_add(i)), Motion::Interlude { delay, duration })
        }).collect::<Vec<_>>()).h(Len::Px(46.)).gap(7.).pad(20., 0., 0., 0.)
    };
    let make = |i: usize| {
        let line = &lyr.lines[i];
        let key = Key::at("lyric-line", id.wrapping_add(i as u64));
        let mut n = if line.text.is_empty() {
            dots(key, line.at, lyr.lines.get(i + 1).map_or(m.length, |l| l.at), active == Some(i))
        } else {
            Node::new(Kind::Text(line.text.clone(), style))
                .pad(20., 9., 20., 9.).align(Align::Start).color(WHITE)
        }.w(Len::Px(w)).key(key,
            if animated { Motion::Lyric((i.abs_diff(focus).min(5) * 15) as u16) } else { Motion::Jump });
        if !line.text.is_empty() {
            n = n.on(Gesture::Right, Action::Lyric(Do::Menu(i)));
            if !lyr.plain && m.can_seek && m.length > 0 {
                n = n.button(&line.text, Action::Lyric(Do::Seek(id, i))).hover(WHITE.alpha(0.06)).radius(10.);
            }
        }
        let height = layout(cx.ink, &n, w, f32::INFINITY).rect.h;
        (n.h(Len::Px(height)), height)
    };
    let (center, ch) = make(focus);
    if !lyr.plain {
        top = (top - ch * 0.5).max(0.);
    }
    if intro {
        top += 46.;
    }
    let mut bottom = top + ch;
    items.push((focus, center, top, ch));
    for i in (0..focus).rev() {
        if top < -70. {
            break;
        }
        let (node, height) = make(i);
        top -= height;
        items.push((i, node, top, height));
    }
    items.reverse();
    for i in focus + 1..lyr.lines.len() {
        if bottom > h + 70. {
            break;
        }
        let (node, height) = make(i);
        items.push((i, node, bottom, height));
        bottom += height;
    }
    let mut nodes = Vec::new();
    if intro {
        top -= 46.;
        nodes.push(
            dots(Key::of("lyric-intro"), 0, lyr.lines[0].at, true)
                .key(Key::of("lyric-intro"), if animated { Motion::Slide } else { Motion::Jump }),
        );
    }
    for (i, mut n, y, height) in items {
        let selected = !lyr.plain && Some(i) == active;
        let mid = y + height * 0.5;
        let edge = if i == focus || selected && app.lyrics.preview.is_none() {
            1.
        } else {
            ((mid.min(h - mid) - height * 0.5 + 10.) / 52.).clamp(0., 1.)
        };
        let alpha = if selected {
            1.
        } else if lyr.plain {
            0.88
        } else {
            (0.77 - i.abs_diff(focus) as f32 * 0.115).max(0.24)
        };
        // Đừng đưa lớp đệm về đúng 0. Khi đó lớp bị coi là rỗng và phải vẽ lại lúc đi vào.
        n = n.opacity((alpha * edge).max(0.001));
        if animated && !lyr.plain {
            n = n.zoom(if selected { 1. } else { 0.95 }, height * 0.5);
        }
        if selected && animated && !lyr.lines[i].text.is_empty() {
            let line = &lyr.lines[i];
            let end = lyr.lines.get(i + 1).map_or(m.length, |l| l.at);
            let marks = if line.words.is_empty() { guess_words(&line.text, line.at, end) } else { line.words.clone() };
            n.sweep = (!marks.is_empty()).then(|| Box::new(Sweep { position: pos, playing: moving, marks }));
        }
        nodes.push(n);
    }
    col(nodes)
        .size(w, h)
        .pad(0., top, 0., 0.)
        .scroll()
        .pan_lines(|n| Action::Lyric(Do::Scroll(n)))
        .key(Key::of("lyrics-viewport"), Motion::Jump)
}
