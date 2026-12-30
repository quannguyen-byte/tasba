//! Phát lại trên desktop riêng. Chỉ bài khởi động đọc danh mục và tên, không in nội dung.
use super::*;
use pilune_core::{
    data::{Bitmap, Pic, Tool},
    lyrics,
    msg::Page,
    sample,
};
use pilune_ui::measure::{span, take};
use windows::Win32::{
    Foundation::FILETIME,
    System::{
        StationsAndDesktops::{CreateDesktopW, SetThreadDesktop},
        Threading::{GetCurrentThread, GetThreadTimes},
    },
    UI::WindowsAndMessaging::{DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage},
};

fn pump() {
    let _span = span("dispatch");
    let mut msg = MSG::default();
    // SAFETY: Chỉ xử lý tin của luồng thử.
    unsafe {
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn commit(ui: &Ui) {
    let pending = ui.compositor().RequestCommitAsync().unwrap();
    let start = Instant::now();
    while pending.Status().unwrap().0 == 0 {
        pump();
        assert!(start.elapsed() < Duration::from_secs(3));
        std::thread::yield_now();
    }
    pending.GetResults().unwrap();
}

fn cpu() -> Duration {
    let (kernel, user) = cpu_parts();
    kernel + user
}

fn cycles() -> u64 {
    let mut n = 0;
    // SAFETY: Chỉ đọc bộ đếm luồng thử, n là vùng ghi hợp lệ.
    unsafe {
        windows::Win32::System::WindowsProgramming::QueryThreadCycleTime(GetCurrentThread(), &mut n).unwrap();
    }
    n
}

struct CountCycles<'a>(&'a mut u64, u64);

impl Drop for CountCycles<'_> {
    fn drop(&mut self) {
        *self.0 += cycles() - self.1;
    }
}

fn cpu_parts() -> (Duration, Duration) {
    let [mut a, mut b, mut k, mut u] = [FILETIME::default(); 4];
    // SAFETY: Bốn vùng ghi còn sống, dùng handle giả của chính luồng đo.
    unsafe { GetThreadTimes(GetCurrentThread(), &mut a, &mut b, &mut k, &mut u).unwrap() };
    let ticks = |f: FILETIME| u64::from(f.dwHighDateTime) << 32 | u64::from(f.dwLowDateTime);
    (Duration::from_nanos(ticks(k) * 100), Duration::from_nanos(ticks(u) * 100))
}

fn scene(music: bool) -> App {
    let icon = Pic(Arc::new(Bitmap {
        w: 32,
        h: 32,
        px: vec![255; 4096],
    }));
    let mut app = sample::app(&|_| icon.clone());
    let mut second = app.monitors[0].clone();
    second.rect.x = 1920;
    app.monitors.push(second);
    app.themes.push(app.themes[0].clone());
    app.fullscreen.push(false);
    app.config.music.lyrics = true;
    app.config.start.alt_tab_delay = 0;
    app.config.machine.show = vec!["cpu".into(), "ram".into()];
    let media = music.then(|| {
        let mut m = app.media.take().unwrap();
        m.position = 0;
        m
    });
    app.on(0, Msg::Event(Event::Media(media)));
    if let Some(m) = &app.media {
        let key = lyrics::track_key(m).unwrap();
        let lines: String = (0..60)
            .step_by(4)
            .map(|t| format!("[00:{t:02}]Câu mẫu thứ {t} trên thanh\n"))
            .collect();
        app.on(
            0,
            Msg::Event(Event::Lyrics(key, Some(lyrics::parse_lrc(&lines)))),
        );
        assert!(app.current_lyric().is_some());
    }
    app
}

struct Display {
    win: Win<Action>,
    prev: Vec<Frame<Action>>,
}

impl Display {
    fn new(ui: &Rc<Ui>) -> Self {
        Self {
            win: Win::new(ui, false, |_| {}).unwrap(),
            prev: vec![],
        }
    }

    fn set(&mut self, frames: Vec<Frame<Action>>) {
        let _span = span("match+clone");
        if self.prev != frames {
            self.prev.clone_from(&frames);
            self.win.set(frames);
        }
    }
}

struct Pair {
    bar: Display,
    pill: Display,
    room: f32,
}

impl Pair {
    fn draw(&mut self, mut cx: Cx<'_>, only_pill: bool) {
        if !only_pill {
            let _span = span("bar");
            if matches!(cx.app.pill, Pill::Media(_)) && cx.app.lyric_for_width().is_some() {
                self.room = frames::steady_room(self.room, lyric_room(&cx, 1920.));
                cx.lyric_room = self.room;
            }
            self.bar.set(frames::bar(&cx, 1920.).0);
        }
        let _span = span("pill");
        self.pill.win.paging(0, 0, |_| Action::Dismiss);
        self.pill.set(frames::pill(&cx, 1920.));
    }
}

fn minute(ui: &Rc<Ui>, music: bool) {
    let mut app = scene(music);
    let mut views = [(); 2].map(|_| Pair {
        bar: Display::new(ui),
        pill: Display::new(ui),
        room: LYRIC_W,
    });
    let mut wave = [0.; 4];
    for (i, v) in views.iter_mut().enumerate() {
        v.bar.win.origin(-16000, -16000, 1.);
        v.pill.win.origin(-16000, -16000, 1.);
        v.draw(
            Cx {
                wave,
                ..Cx::new(&app, i, ui.ink())
            },
            false,
        );
        v.bar.win.visible(true);
        v.pill.win.visible(true);
    }
    commit(ui);
    let queue = Queue::default();
    let mut tray = app.tray_hidden.clone();
    let mut agents = app.agents.clone().unwrap();
    let mut wake = Some(1);
    let mut steps = 0;
    let mut lines = 0;
    let mut last = String::new();
    take();
    let start = Instant::now();
    let before = cpu();
    let mut costs = [0u64; 6];
    let mut lyric_cost = 0;
    let mut lyric_draws = 0;
    let base = cycles();
    for tick in 1..=600 {
        let t = tick * u64::from(WAVE_MS);
        let mut batch = vec![];
        if t % 2000 == 0 {
            let mut sample = app.sample;
            sample.cpu = (tick % 37) as u8;
            batch.push(Event::Sample(sample));
        }
        if t % 1000 == 0 {
            tray[0].tip = t.to_string();
            batch.push(Event::Tray(tray.clone()));
        }
        if t % 5000 == 0 {
            agents[0].title = t.to_string();
            batch.push(Event::Agents(Some(agents.clone())));
        }
        if t % 10000 == 0
            && let Some(mut media) = app.media.clone()
        {
            media.position = t;
            media.at = t;
            batch.push(Event::Media(Some(media)));
        }
        if t == 30000 {
            batch.push(Event::Quota(
                Tool::Codex,
                app.quotas
                    .iter()
                    .filter(|q| q.tool == Tool::Codex)
                    .cloned()
                    .collect(),
            ));
            batch.push(Event::Notices(app.notices.clone()));
        }
        if t == 60000 {
            let mut clock = app.clock;
            clock.unix += 60;
            clock.minute += 1;
            batch.push(Event::Clock(clock));
        }
        if wake.is_some_and(|due| t >= due) {
            wake = None;
            batch.push(Event::Wake);
        }
        for event in batch {
            let kind = match event {
                Event::Sample(_) => 0,
                Event::Wake => 1,
                Event::Media(_) => 2,
                _ => 3,
            };
            let _count = CountCycles(&mut costs[kind], cycles());
            let _span = span("queue");
            queue.push(Item::Msg(Msg::Event(event)));
            let items = queue.take();
            drop(_span);
            let Item::Msg(msg) = items.into_iter().next().unwrap() else {
                unreachable!()
            };
            let sample = matches!(&msg, Msg::Event(Event::Sample(_))).then_some(app.sample);
            let quiet = matches!(msg, Msg::Event(Event::Sample(_) | Event::Wake))
                .then(|| QuietBatch::begin(&app))
                .flatten();
            let face = matches!(&msg, Msg::Event(Event::Tray(_) | Event::Agents(_)))
                .then(|| tray_agent_face(&app));
            let _span = span("on");
            let effects = app.on(t, msg);
            drop(_span);
            for fx in &effects {
                if let Effect::Wake(at) = fx {
                    wake = *at;
                }
            }
            if effects.is_empty()
                && (face.is_some_and(|old| !tray_agent_dirty(&app, old))
                    || sample.is_some_and(|old| !sample_dirty(&app, old, true)))
            {
                continue;
            }
            if let Some(line) = app.current_lyric()
                && last != line
            {
                lines += 1;
                last = line.into();
            }
            if let Some(lyrics) = quiet.and_then(|q| q.lyric_only(&app, &effects))
                && (sample.is_none()
                    || views.iter_mut().enumerate().all(|(i, v)| {
                        let _span = span("machine");
                        frames::update_machine(
                            &Cx::new(&app, i, ui.ink()),
                            1920.,
                            &v.bar.win,
                            &mut v.bar.prev,
                        )
                    }))
            {
                if lyrics {
                    let _cost = CountCycles(&mut lyric_cost, cycles());
                    lyric_draws += 1;
                    for (i, v) in views.iter_mut().enumerate() {
                        v.draw(
                            Cx {
                                wave,
                                lyric_room: v.room,
                                ..Cx::new(&app, i, ui.ink())
                            },
                            true,
                        );
                    }
                }
                continue;
            }
            for (i, v) in views.iter_mut().enumerate() {
                v.draw(
                    Cx {
                        wave,
                        lyric_room: v.room,
                        ..Cx::new(&app, i, ui.ink())
                    },
                    false,
                );
            }
        }
        let wave_start = cycles();
        if music && wave_visible(&app, 0, true) {
            steps += 1;
            let next = wave_levels(steps, (tick % 29) as f32 / 29.);
            if next != wave {
                wave = next;
                let heights = wave_heights(next);
                for (i, v) in views.iter_mut().enumerate() {
                    if v.pill.win.centered_heights(Key::of("pill"), &heights) {
                        continue;
                    }
                    v.draw(
                        Cx {
                            wave,
                            lyric_room: v.room,
                            ..Cx::new(&app, i, ui.ink())
                        },
                        true,
                    );
                }
            }
        }
        costs[4] += cycles() - wave_start;
        if music || t % 1000 == 0 {
            let dispatch = cycles();
            pump();
            costs[5] += cycles() - dispatch;
        }
    }
    eprintln!("cycles {music} {} {costs:?}", cycles() - base);
    eprintln!("lyric {lyric_draws} {lyric_cost}");
    let elapsed = start.elapsed();
    let main = cpu() - before;
    eprintln!("nhạc {music} sóng {steps} lời {lines} CPU {main:.2?} tổng {elapsed:.2?}");
    let totals = take();
    // Giữ dư địa cho sai khác nền tảng, nhưng không cho dựng lại theo từng nhịp.
    assert!(totals["pill"].0 <= if music { 50 } else { 10 });
    assert!(totals["bar"].0 <= if music { 22 } else { 10 });
    assert!(totals["paint"].0 <= if music { 220 } else { 120 });
    for (name, (n, dt)) in totals {
        eprintln!("{name:14} {n:6} {dt:.2?}");
    }
    if music {
        assert!(steps > 500 && lines >= 14);
    }
}

#[test]
#[ignore = "đo chu kỳ trên desktop riêng, dùng dữ liệu mẫu"]
fn closed_cycles() {
    let name = windows::core::HSTRING::from(format!("PiluneCycles{}", std::process::id()));
    // SAFETY: Chỉ tạo cửa sổ ngoài màn hình trên desktop không nhận nhập liệu.
    unsafe {
        let desk = CreateDesktopW(&name, None, None, Default::default(), 0x1ff, None).unwrap();
        SetThreadDesktop(desk).unwrap();
    }
    let ui = Ui::new().unwrap();
    for _ in 0..4 {
        minute(&ui, false);
        minute(&ui, true);
    }
}

fn opening(ui: &Rc<Ui>, app: &mut App) {
    let pill = Win::new(ui, false, |_| {}).unwrap();
    let switch = Win::new(ui, false, |_| {}).unwrap();
    let queue = Queue::default();
    for (name, action, close) in [
        ("Start", Action::Open(Place::Start), Action::Dismiss),
        (
            "Pill",
            Action::Open(Place::Panel(Page::Home)),
            Action::Dismiss,
        ),
        (
            "Cài đặt",
            Action::Settings(settings::Do::Open(settings::Tab::Bar)),
            Action::Settings(settings::Do::Close),
        ),
        (
            "Tác vụ",
            Action::TaskMgr(taskmgr::Do::Open { select: None }),
            Action::TaskMgr(taskmgr::Do::Close),
        ),
        (
            "Alt+Tab",
            Action::Hot(Hot::Switch { back: false }),
            Action::Hot(Hot::Cancel),
        ),
        (
            "Clipboard",
            Action::Open(Place::Panel(Page::Clips)),
            Action::Dismiss,
        ),
    ] {
        let mut samples = vec![];
        for turn in 0..6 {
            pill.set(frames::pill(&Cx::new(app, 0, ui.ink()), 1920.));
            pill.visible(true);
            commit(ui);
            take();
            queue.push(Item::Msg(Msg::Do(0, action.clone())));
            let start = Instant::now();
            let receiving = span("queue");
            let Item::Msg(msg) = queue.take().pop().unwrap() else {
                unreachable!()
            };
            drop(receiving);
            {
                let _span = span("on");
                app.on(app.now + 1000, msg);
            }
            let cx = Cx::new(app, 0, ui.ink());
            let build = |make: &dyn Fn() -> Vec<Frame<Action>>| {
                let _span = span("tree");
                make()
            };
            let dialog;
            let win = if let Some(s) = &app.settings {
                dialog = Win::window(ui, "Đo", |_| {}).unwrap();
                dialog.set(build(&|| vec![frames::settings(&cx, s)]));
                &dialog
            } else if let Some(tm) = &app.taskmgr {
                dialog = Win::window(ui, "Đo", |_| {}).unwrap();
                dialog.set(build(&|| vec![frames::taskmgr(&cx, tm)]));
                &dialog
            } else if app.visible_switch().is_some() {
                switch.set(build(&|| vec![frames::switch(&cx, 1920.)]));
                &switch
            } else {
                assert!(
                    matches!((&action, &app.open), (Action::Open(p), Some(o)) if *p == o.place)
                );
                pill.set(build(&|| frames::pill(&cx, 1920.)));
                &pill
            };
            win.visible(true);
            let submit = start.elapsed();
            commit(ui);
            samples.push((submit, start.elapsed()));
            if turn == 0 || turn == 5 {
                eprintln!("{name} lượt {} {:.2?}", turn + 1, take());
            }
            app.on(app.now + 500, Msg::Do(0, close.clone()));
            if name == "Alt+Tab" {
                switch.visible(false);
                switch.set(vec![]);
            }
        }
        eprintln!("{name} {samples:.2?}");
    }
}

#[test]
#[ignore = "Đo riêng để không tranh CPU với bài khác"]
fn measured() {
    replay(None);
}

#[test]
#[ignore = "Đo đọc Start và tên trên desktop riêng, không in dữ liệu"]
fn measured_startup() {
    replay(Some(std::env::var_os("PILUNE_MEASURE_SERIAL").is_some()));
}

fn replay(serial: Option<bool>) {
    let name = windows::core::HSTRING::from(format!("PiluneTimings{}", std::process::id()));
    // SAFETY: Desktop riêng trên luồng chưa tạo HWND, không chuyển desktop nhập liệu.
    unsafe {
        let desk = CreateDesktopW(&name, None, None, Default::default(), 0x1ff, None).unwrap();
        SetThreadDesktop(desk).unwrap();
    }
    let start = Instant::now();
    let worker = serial.map(|_| Worker::start());
    let (tx, rx) = std::sync::mpsc::channel();
    if serial == Some(false) {
        worker.as_ref().unwrap().run(move || {
            let _ = tx.send((Catalog::cached(&Files::local_dir()), desktop::display_name()));
        });
    }
    let ui = Ui::new().unwrap();
    let ready = start.elapsed();
    if let Some(serial) = serial {
        // Files đã lấy thư mục này ở cả hai bản, chỉ tính phần đọc bổ sung.
        let dir = Files::local_dir();
        let wait = Instant::now();
        let data = if serial {
            (Catalog::cached(&dir), desktop::display_name())
        } else {
            rx.recv().unwrap()
        };
        std::hint::black_box(data);
        eprintln!("UI chờ Start {:.3?}", wait.elapsed());
    }
    let mut app = scene(true);
    let state = start.elapsed();
    let mut views = [(); 2].map(|_| Pair {
        bar: Display::new(&ui),
        pill: Display::new(&ui),
        room: LYRIC_W,
    });
    let windows = start.elapsed();
    for (i, v) in views.iter_mut().enumerate() {
        v.draw(Cx::new(&app, i, ui.ink()), false);
        v.bar.win.visible(true);
        v.pill.win.visible(true);
    }
    let show = start.elapsed();
    commit(&ui);
    eprintln!(
        "UI {ready:.2?} mẫu {state:.2?} cửa sổ {windows:.2?} hiện {show:.2?} commit {:.2?}",
        start.elapsed()
    );
    drop(views);
    opening(&ui, &mut app);
    if serial.is_some() { return; }
    for _ in 0..3 {
        minute(&ui, true);
        minute(&ui, false);
    }
}

#[test]
#[ignore = "đo chu kỳ trên desktop riêng"]
fn cpu_working() {
    use pilune_ui::measure::take_cycles;
    use windows::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_MOUSEMOVE, WM_NCHITTEST, WM_NULL};
    let name = windows::core::HSTRING::from(format!("PiluneWork{}", std::process::id()));
    // SAFETY: Desktop mới, không thay đổi desktop nhập liệu.
    unsafe {
        let desk = CreateDesktopW(&name, None, None, Default::default(), 0x1ff, None).unwrap();
        SetThreadDesktop(desk).unwrap();
    }
    let ui = Ui::new().unwrap();
    let mut app = scene(false);
    let mut pair = Pair { bar: Display::new(&ui), pill: Display::new(&ui), room: 0. };
    pair.bar.win.origin(-16000, -16000, 1.);
    pair.pill.win.origin(-16000, -16000, 1.);
    ui.set_glass_blur(20.);
    pair.draw(Cx::new(&app, 0, ui.ink()), false);
    commit(&ui);
    eprintln!("init {:?}", take_cycles());
    take();
    for hz in [125, 1000] {
        for msg in [WM_NULL, WM_NCHITTEST, WM_MOUSEMOVE] {
            let start = cycles();
            for i in 0..10 * hz {
                let offset = if msg == WM_NCHITTEST { -16000 } else { 0 };
                let pt = ((offset + 16) << 16) | ((offset + i % 1920) & 65535);
                // SAFETY: Chỉ gửi số nguyên vào HWND thử.
                unsafe { SendMessageW(pair.bar.win.hwnd(), msg, Some(WPARAM(0)), Some(LPARAM(pt))) };
            }
            eprintln!("msg {msg} {hz} {}", cycles() - start);
        }
    }
    let tray = app.tray_hidden.clone();
    let start = cycles();
    for i in 0..1000 {
        let old = tray_agent_face(&app);
        app.on(i, Msg::Event(Event::Tray(tray.clone())));
        if tray_agent_dirty(&app, old) {
            pair.draw(Cx::new(&app, 0, ui.ink()), false);
        }
    }
    eprintln!("tray {} {:?}", cycles() - start, take_cycles());
    let mut list = app.apps.clone();
    assert!(list.iter().any(|a| !a.windows.is_empty()));
    take();
    let start = cycles();
    for i in 0..125 {
        let _render = span("render");
        list.iter_mut().flat_map(|a| &mut a.windows).next().unwrap().title = format!("sample-{i}");
        let old = TitleBatch::begin(&app);
        let effects = app.on(1000 + i * 80, Msg::Event(Event::Apps(list.clone())));
        if old.is_none_or(|old| old.dirty(&app, &effects)) {
            pair.draw(Cx::new(&app, 0, ui.ink()), false);
        }
    }
    let stats = take();
    eprintln!("titles {} {:?} {:?}", cycles() - start, take_cycles(), stats);
    assert!(stats.get("bar").is_none_or(|s| s.0 <= 1));
    assert!(stats.get("layout").is_none_or(|s| s.0 <= 10));
    assert!(!stats.contains_key("paint"));
}

#[test]
#[ignore = "Tách CPU nhân và ứng dụng trên desktop riêng"]
fn measured_messages() {
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, GetWindowThreadProcessId, WM_NULL};
    let name = windows::core::HSTRING::from(format!("PiluneMessages{}", std::process::id()));
    // SAFETY: Chỉ tạo cửa sổ mẫu trên desktop mới, không chuyển desktop nhập liệu.
    unsafe {
        let desk = CreateDesktopW(&name, None, None, Default::default(), 0x1ff, None).unwrap();
        SetThreadDesktop(desk).unwrap();
    }
    let ui = Ui::new().unwrap();
    let win = Win::<Action>::new(&ui, false, |_| {}).unwrap();
    win.visible(true);
    commit(&ui);
    let hwnd = win.hwnd();
    let measure = |label: &str, n: usize, f: &mut dyn FnMut()| {
        let (k, u) = cpu_parts();
        for _ in 0..n {
            f();
        }
        let (kernel, user) = cpu_parts();
        eprintln!("UI {label} {n} lượt, nhân {:?}, ứng dụng {:?}", kernel - k, user - u);
    };
    measure("bơm rỗng", 100_000, &mut pump);
    // SAFETY: Mọi thao tác giới hạn ở HWND mẫu thuộc luồng thử.
    unsafe {
        measure("gửi và bơm", 100_000, &mut || {
            PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0)).unwrap();
            pump();
        });
        measure("hẹn và huỷ", 100_000, &mut || {
            SetTimer(Some(hwnd), 12345, 1000, None);
            let _ = KillTimer(Some(hwnd), 12345);
        });
        measure("hỏi cửa sổ", 100_000, &mut || {
            let mut rect = Default::default();
            GetWindowRect(hwnd, &mut rect).unwrap();
            GetWindowThreadProcessId(hwnd, None);
        });
    }
    measure("đưa lên", 10_000, &mut || raise(&win));
}
