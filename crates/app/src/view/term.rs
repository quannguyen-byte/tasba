use pilune_core::t;
use pilune_core::{
    color::{BLACK, Color, MUTED, Theme, WARN, WHITE},
    term::{Cmd, Question, State, Tabs},
};
use pilune_platform::term::{
    Screen,
    vt::{
        grid::Dimensions,
        index::{Column, Line, Point},
        term::{TermDamage, cell::Flags},
        vte::ansi::{Color as Ansi, CursorShape, NamedColor},
    },
};
use pilune_ui::{
    Frame, RectF, Shadow,
    grid::{self, Cursor, Row, Style},
    node::*,
};

fn rgb(c: Ansi) -> u32 {
    let i = match c {
        Ansi::Spec(c) => return (c.r as u32) << 16 | (c.g as u32) << 8 | c.b as u32,
        Ansi::Named(n) => n as usize,
        Ansi::Indexed(n) => n as usize,
    };
    match i {
        0..16 => [
            0x151619, 0xff7373, 0x94dc96, 0xf5d480, 0x87afff, 0xda9bff, 0x77ddee, 0xdedee0,
            0x898991, 0xff9292, 0xb1efae, 0xffea99, 0xaccfff, 0xebbaff, 0x99eeff, 0xffffff,
        ][i],
        16..232 => {
            let v = |n: usize| match n % 6 {
                0 => 0,
                k => 55 + 40 * k as u32,
            };
            let n = i - 16;
            v(n / 36) << 16 | v(n / 6) << 8 | v(n)
        }
        232..256 => (8 + 10 * (i as u32 - 232)) * 0x10101,
        _ => 0xeaeaf0,
    }
}
pub fn update(rows: &mut Vec<Row>, s: &mut Screen, font: &str, size: f32, force: bool) {
    let t = &mut s.term;
    let n = t.screen_lines();
    let all = force || rows.len() != n;
    rows.resize_with(n, || Row::new(font, size));
    let dirty: Vec<_> = match t.damage() {
        TermDamage::Partial(lines) if !all => lines.map(|d| d.line).collect(),
        _ => (0..n).collect(),
    };
    t.reset_damage();
    let content = t.renderable_content();
    for y in dirty.into_iter().filter(|&y| y < n) {
        let line = Line(y as i32 - content.display_offset as i32);
        let mut row = Row::new(font, size);
        for i in 0..t.columns() {
            let p = Point::new(line, Column(i));
            let c = &t.grid()[p];
            let f = c.flags;
            if f.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            let mut style = Style {
                fg: rgb(c.fg),
                bg: (c.bg != Ansi::Named(NamedColor::Background)).then(|| rgb(c.bg)),
                bold: f.contains(Flags::BOLD),
                italic: f.contains(Flags::ITALIC),
                underline: f.intersects(Flags::ALL_UNDERLINES),
            };
            if f.contains(Flags::INVERSE) {
                let old = style.fg;
                style.fg = style.bg.unwrap_or(0x161618);
                style.bg = Some(old)
            }
            if content.selection.as_ref().is_some_and(|r| r.contains(p)) {
                style.bg = Some(0x36547a);
            }
            let wide = f.contains(Flags::WIDE_CHAR);
            if f.contains(Flags::HIDDEN) {
                row.push(if wide { "  " } else { " " }, 1 + wide as usize, style);
            } else {
                row.push(c.c.encode_utf8(&mut [0; 4]), 1 + wide as usize, style);
                for ch in c.zerowidth().unwrap_or_default() {
                    row.push(ch.encode_utf8(&mut [0; 4]), 0, style);
                }
            }
        }
        let cursor = &content.cursor;
        if cursor.point.line == line && cursor.shape != CursorShape::Hidden {
            row.cursor = Some((
                cursor.point.column.0,
                match cursor.shape {
                    CursorShape::Beam => Cursor::Beam,
                    CursorShape::Underline => Cursor::Underline,
                    CursorShape::HollowBlock => Cursor::Hollow,
                    _ => Cursor::Block,
                },
            ));
        }
        rows[y] = row;
    }
}

fn tab_name<'a>(title: &'a str, shell: &'static str) -> &'a str {
    let value = title.trim().trim_matches('"');
    let path = value
        .split_once(": ")
        .map_or(value, |(_, path)| path)
        .trim_matches('"');
    let executable = std::path::Path::new(path).is_absolute()
        && (path.to_ascii_lowercase().contains(".exe")
            || path.ends_with('…')
            || path.ends_with("...")
            || title.chars().count() == 64);
    if value.is_empty()
        || executable
        || [
            "cmd.exe",
            "powershell.exe",
            "pwsh.exe",
            "bash.exe",
            "wsl.exe",
        ]
        .iter()
        .any(|s| value.eq_ignore_ascii_case(s))
    {
        shell
    } else {
        title
    }
}

fn question(id: u64, q: &Question, theme: &Theme, r: RectF) -> Node<Cmd> {
    let (title, yes) = match q {
        Question::Close => (
            t!(
                "Dừng lệnh đang chạy và đóng tab?",
                "Stop command and close tab?"
            ),
            t!("Đóng tab", "Close tab"),
        ),
        Question::Paste(_) => (
            t!(
                "Dán nhiều dòng có thể chạy lệnh ngay. Tiếp tục?",
                "Pasting lines may run commands. Continue?"
            ),
            t!("Dán", "Paste"),
        ),
    };
    let mut content = vec![text(title, 14., 600).color(WHITE)];
    if let Question::Paste(s) = q {
        let lines = s
            .split(['\n', '\r'])
            .filter(|s| !s.is_empty())
            .take(3)
            .map(|line| {
                let mut preview: String = line
                    .chars()
                    .take(55)
                    .map(|c| {
                        if c.is_control()
                            || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
                        {
                            ' '
                        } else {
                            c
                        }
                    })
                    .collect();
                if line.chars().nth(55).is_some() {
                    preview.push('…');
                }
                text(preview, 12., 400).color(MUTED)
            })
            .collect::<Vec<_>>();
        content.push(
            col(lines)
                .gap(2.)
                .grow()
                .pad(10., 6., 10., 6.)
                .bg(BLACK.alpha(0.24))
                .radius(6.),
        );
    }
    let cancel = t!("Huỷ", "Cancel");
    content.push(
        row([
            space().grow(),
            text(format!("{cancel}  ·  Esc"), 12., 500)
                .center()
                .size(108., 32.)
                .bg(WHITE.alpha(0.09))
                .hover(WHITE.alpha(0.15))
                .radius(7.)
                .button(cancel, Cmd::Answer(id, false)),
            text(format!("{yes}  ·  Enter"), 12., 600)
                .center()
                .size(136., 32.)
                .bg(theme.accent_light)
                .color(BLACK)
                .hover(theme.accent)
                .radius(7.)
                .button(yes, Cmd::Answer(id, true)),
        ])
        .gap(8.)
        .grow(),
    );
    let card = col(content)
        .gap(12.)
        .pad(16., 14., 16., 14.)
        .w(Len::Px((r.w - 32.).min(440.)))
        .bg(theme.surface.menu.alpha(1.))
        .radius(12. * theme.surface.corners.factor())
        .color(WHITE);
    row([card])
        .center()
        .size(r.w, r.h - 42.)
        .bg(BLACK.alpha(0.4))
        .key(Key::of("term-question"), Motion::Jump)
        .over()
}

pub fn frame(
    tabs: &Tabs,
    rows: &[Row],
    theme: &Theme,
    r: RectF,
    h: f32,
    now: u64,
) -> Frame<Cmd> {
    let mut buttons = Vec::new();
    let w = ((r.w - 160.) / tabs.list.len().max(1) as f32).clamp(48., 200.);
    for t in &tabs.list {
        let active = t.id == tabs.active;
        let name = tab_name(&t.title, t.shell);
        let (mark, color) = match t.state {
            Some(State::Busy) => (
                ["◐", "◓", "◑", "◒"][(now / 140 % 4) as usize],
                theme.accent_light,
            ),
            Some(State::Wait) => ("●", WARN),
            Some(State::Done) => (
                "✓",
                WHITE.alpha(t.seen.map_or(1., |ms| {
                    (1. - now.saturating_sub(ms) as f32 / 1200.).max(0.)
                })),
            ),
            None => ("", MUTED),
        };
        let mut parts = Vec::new();
        if t.admin {
            parts.push(icon("f-shield-checkmark", 16.).color(theme.accent_light));
        }
        if !mark.is_empty() {
            parts.push(text(mark, 12., 550).color(color));
        }
        parts.push(
            text(name, 12., 500)
                .color(if t.admin {
                    theme.accent_light
                } else if active {
                    WHITE
                } else {
                    MUTED
                })
                .grow(),
        );
        let label = row(parts)
            .gap(6.)
            .align(Align::Center)
            .grow()
            .h(Len::Px(30.))
            .button(t!("Chọn tab", "Select tab"), Cmd::Select(t.id));
        let close = text("×", 15., 500)
            .size(26., 30.)
            .center()
            .button(t!("Đóng tab", "Close tab"), Cmd::Close);
        let mut group = vec![label];
        if active {
            group.push(close);
        }
        buttons.push(
            row(group)
                .size(w, 32.)
                .pad(8., 0., 0., 0.)
                .align(Align::Center)
                .radius(8.)
                .bg(if active && t.admin {
                    theme.accent.alpha(0.22)
                } else if active {
                    WHITE.alpha(0.09)
                } else {
                    WHITE.alpha(0.)
                })
                .hover(WHITE.alpha(0.07))
                .key(Key::at("term-tab", t.id), Motion::Slide)
                .sort(t.id, Some(Cmd::Sort)),
        );
    }
    buttons.push(
        text("+", 18., 500)
            .center()
            .size(32., 32.)
            .button(t!("Thêm tab", "New tab"), Cmd::New),
    );
    let admin = t!("Tab quyền quản trị", "Administrator tab");
    buttons.push(
        row([icon("f-shield-checkmark", 18.)])
            .center()
            .size(32., 32.)
            .color(theme.accent_light)
            .radius(8.)
            .hover(WHITE.alpha(0.09))
            .button(admin, Cmd::Admin)
            .tip(format!("{admin} · Ctrl+Shift+A")),
    );
    buttons.push(space().grow());
    buttons.push(
        text(
            if tabs.pinned {
                t!("Bỏ ghim", "Unpin")
            } else {
                t!("Ghim", "Pin")
            },
            12.,
            500,
        )
        .center()
        .size(62., 32.)
        .color(if tabs.pinned {
            theme.accent_light
        } else {
            MUTED
        })
        .button(t!("Ghim terminal", "Pin terminal"), Cmd::Pin),
    );
    let head = row(buttons).size(r.w - 24., 32.).align(Align::Center);
    let grid = grid::grid(rows, r.w - 24., h);
    let grid = if theme.surface.light { grid.bg(Color::rgb(0x151619)) } else { grid };
    let body = col([head, grid])
        .gap(8.)
        .pad(12., 8., 12., 8.)
        .size(r.w, r.h)
        .color(WHITE);
    let body = if let Some(q) = &tabs.question {
        let overlay =
            col([space().size(r.w, 42.), question(tabs.active, q, theme, r)]).size(r.w, r.h);
        stack([body, overlay]).size(r.w, r.h)
    } else {
        body
    };
    let from = RectF {
        y: r.y - 32.,
        h: 1.,
        ..r
    };
    let rad = crate::frames::scale_frame_radius(r, [16.; 4], theme.surface.corners.factor());
    let content = if theme.surface.thin_border {
        let border = shape(
            Shape::Edge {
                width: 1.0,
                value: 1.0,
                color: WHITE.alpha(0.14),
            },
            Len::Px(r.w),
            Len::Px(r.h),
        )
        .radius(rad[0]);
        stack([body, border]).size(r.w, r.h)
    } else {
        body
    };
    let mut content = content;
    if theme.surface.light {
        crate::frames::light_content(&mut content);
    }
    Frame {
        id: Key::of("terminal"),
        rect: r,
        radius: rad,
        fill: Fill::Color(theme.deep),
        shadow: Shadow::Large,
        background_opacity: 1.,
        opacity: 1.,
        from: Some(from),
        into: Some(from),
        content,
        enter: None,
        leave: None,
    }
}
#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use pilune_platform::term::{Session, Size};
    use pilune_ui::{Ink, layout, paint, save_png};
    use std::time::{Duration, Instant};
    #[test]
    fn titles() {
        assert_eq!(
            tab_name(
                r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
                "PowerShell"
            ),
            "PowerShell"
        );
        assert_eq!(
            tab_name(r"Administrator: C:\WINDOWS\system32\cmd.exe", "cmd"),
            "cmd"
        );
        assert_eq!(
            tab_name(r"C:\WINDOWS\System32\Windo...", "PowerShell"),
            "PowerShell"
        );
        assert_eq!(tab_name("Claude Code", "WSL"), "Claude Code");
        let title = r"Claude Code: C:\demo";
        assert_eq!(tab_name(title, "cmd"), title);
        assert_eq!(tab_name("bash.exe", "Git Bash"), "Git Bash");
    }
    #[test]
    pub(in crate::view) fn prompts_and_admin() {
        use pilune_ui::hit;
        let ink = Ink::new().unwrap();
        let mut tabs = Tabs::default();
        tabs.add(String::new());
        let id = tabs.add(String::new());
        let tab = tabs.get(id).unwrap();
        tab.admin = true;
        tab.title = "Claude Code".into();
        let mut screen = Screen::new(Size(96, 10));
        screen.feed(b"PS C:\\demo> cargo test\r\n\x1b[1;32m     Running\x1b[0m tests\r\n");
        let mut rows = Vec::new();
        update(&mut rows, &mut screen, "Cascadia Mono", 14., true);
        let r = RectF {
            x: 0.,
            y: 0.,
            w: 840.,
            h: 256.,
        };
        for (name,q) in [("admin", None),("close",Some(Question::Close)),("paste",Some(Question::Paste("cd demo\r\ncargo test\r\ncargo clippy --workspace --all-targets -- -D warnings --verbose\r\nexit".into())))] {
            tabs.question = q;
            let f = frame(&tabs,&rows,&super::super::FALLBACK_THEME,r,20.,200);
            let n = f.content.fill(f.fill).radius(16.);
            let l = layout(&ink,&n,r.w,r.h);
            let hits = hit::build(&n,&l,(0.,0.),&Default::default());
            let check = |cmd| {
                let target = hits.targets.iter().find(|t| t.on.iter().any(|(_,c)| *c==cmd)).unwrap();
                let r = target.rect;
                assert_eq!(hit::at(&hits,r.x+r.w/2.,r.y+r.h/2.).unwrap().on[0].1,cmd);
            };
            check(Cmd::Admin);
            check(Cmd::Select(1));
            if tabs.question.is_some() {
                check(Cmd::Answer(id,true));
                check(Cmd::Answer(id,false));
            }
            if let Ok(dir) = std::env::var("PILUNE_OUT") {
                let lang = if pilune_core::lang::english() { "en" } else { "vi" };
                save_png(&paint(&ink,&n,&l,1.),&std::path::Path::new(&dir).join(format!("{name}-{lang}.png"))).unwrap();
            }
        }
    }
    #[test]
    fn pictures() {
        let ink = Ink::new().unwrap();
        let mut tabs = Tabs::default();
        let id = tabs.add(String::new());
        let mut screen = Screen::new(Size(96, 10));
        screen.feed(b"\x1b[38;2;141;193;255mPS C:\\demo>\x1b[0m Write-Host \x1b[33m'Tasba'\x1b[0m\r\n\x1b[1;32mPilune\x1b[0m\r\n");
        let mut rows = vec![];
        for name in ["powershell", "tabs", "viet"] {
            if name == "tabs" {
                let b = tabs.add(String::new());
                let c = tabs.add(String::new());
                tabs.show(id, 0);
                tabs.get(b).unwrap().title = "Kiểm thử".into();
                tabs.get(c).unwrap().title = "Biên dịch".into();
                tabs.signal(id, State::Busy, 0);
                tabs.signal(b, State::Wait, 0);
                tabs.signal(c, State::Done, 0);
            }
            if name == "viet" {
                screen.feed("Tiếng Việt   Tie\u{302}\u{301}ng Vie\u{302}\u{323}t   🚀  😀   東京\r\n\x1b[3;4mDòng chữ nghiêng, gạch chân\x1b[0m\r\n".as_bytes());
            }
            update(&mut rows, &mut screen, "Cascadia Mono", 14., false);
            let r = RectF {
                x: 0.,
                y: 0.,
                w: 840.,
                h: 256.,
            };
            let f = frame(&tabs, &rows, &super::super::FALLBACK_THEME, r, 20., 200);
            let n = f.content.fill(f.fill).radius(16.);
            let l = layout(&ink, &n, r.w, r.h);
            let b = paint(&ink, &n, &l, 1.);
            if let Ok(dir) = std::env::var("PILUNE_OUT") {
                save_png(&b, &std::path::Path::new(&dir).join(format!("{name}.png"))).unwrap();
            }
        }
    }
    #[test]
    #[ignore = "Đo riêng để loại nhiễu từ test khác"]
    fn measure() {
        use windows::Win32::{
            Foundation::FILETIME,
            System::{ProcessStatus::*, Threading::*},
        };
        fn usage() -> (usize, u64) {
            // SAFETY: Đọc số liệu chính tiến trình thử, đủ kích thước vùng nhận.
            unsafe {
                let mut m = PROCESS_MEMORY_COUNTERS::default();
                let p = GetCurrentProcess();
                GetProcessMemoryInfo(p, &mut m, size_of_val(&m) as u32).unwrap();
                let [mut a, mut b, mut k, mut u] = [FILETIME::default(); 4];
                GetProcessTimes(p, &mut a, &mut b, &mut k, &mut u).unwrap();
                let ticks =
                    |v: FILETIME| (u64::from(v.dwHighDateTime) << 32) + u64::from(v.dwLowDateTime);
                (m.WorkingSetSize / 1024, ticks(k) + ticks(u))
            }
        }
        let base = usage().0;
        let p = Session::open("cmd.exe /d /q", "", Size(120, 30), || {}).unwrap();
        std::thread::sleep(Duration::from_millis(400));
        let ui = pilune_ui::Ui::new().unwrap();
        let mut tabs = Tabs::default();
        tabs.add(String::new());
        let mut rows = vec![];
        let win = pilune_ui::Win::new(&ui, false, |_: pilune_ui::Input<Cmd>| {}).unwrap();
        let r = RectF {
            x: 0.,
            y: 0.,
            w: 960.,
            h: 626.,
        };
        let draw = |rows: &mut Vec<Row>| {
            update(
                rows,
                &mut p.screen.lock().unwrap(),
                "Cascadia Mono",
                13.,
                false,
            );
            win.set(vec![frame(
                &tabs,
                rows,
                &super::super::FALLBACK_THEME,
                r,
                19.,
                0,
            )]);
        };
        draw(&mut rows);
        let opened = usage();
        std::thread::sleep(Duration::from_secs(1));
        let idle = usage();
        eprintln!(
            "base={} KiB, after_paint={} KiB, idle={} KiB, cpu_ticks={}",
            base,
            opened.0,
            idle.0,
            idle.1 - opened.1
        );
        let path = std::env::temp_dir().join(format!("pilune-bench-{}.txt", std::process::id()));
        let lines = (1..=20000).map(|i| format!("{i}\r\n")).collect::<String>();
        let mut file = std::fs::File::create_new(&path).unwrap();
        std::io::Write::write_all(&mut file, lines.as_bytes()).unwrap();
        drop(file);
        let start = Instant::now();
        p.write(format!("type \"{}\"\r", path.display()));
        let mut frames = 0;
        loop {
            draw(&mut rows);
            frames += 1;
            {
                let s = p.screen.lock().unwrap();
                if (0..30).any(|i| s.line(i).trim() == "20000") {
                    break;
                }
            }
            assert!(start.elapsed() < Duration::from_secs(25));
            std::thread::sleep(Duration::from_millis(16));
        }
        eprintln!("type_ms={}, frames={}", start.elapsed().as_millis(), frames);
        std::fs::remove_file(path).unwrap();
        drop(win);
        drop(rows);
        eprintln!("hidden={} KiB", usage().0);
        let start = Instant::now();
        p.write("for /L %i in (1,1,20000) do @echo line%i\r".into());
        loop {
            {
                let s = p.screen.lock().unwrap();
                if (0..30).any(|i| s.line(i).trim() == "line20000") {
                    break;
                }
            }
            assert!(start.elapsed() < Duration::from_secs(25));
            std::thread::sleep(Duration::from_millis(5));
        }
        eprintln!("conpty_ms={}", start.elapsed().as_millis());
        let mut s = Screen::new(Size(120, 30));
        let data = "Tasba\r\n".repeat(20000);
        let start = Instant::now();
        s.feed(data.as_bytes());
        eprintln!("parse_ms={}", start.elapsed().as_millis());
    }
}
