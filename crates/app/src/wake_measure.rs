//! Đếm riêng lần hẹn giờ, không cài hook, không kích hoạt thanh, không phát lệnh hệ thống.
use super::*;
use pilune_core::data::{Bitmap, Pic};
use std::sync::atomic::AtomicUsize;
use windows::Win32::UI::WindowsAndMessaging::{GetMessageW, MSG, SetCoalescableTimer};

fn fixture() -> App {
    pilune_core::sample::app(&|_| {
        Pic(Arc::new(Bitmap {
            w: 8,
            h: 8,
            px: vec![255; 256],
        }))
    })
}

#[test]
fn sample_updates_only_the_machine_at_the_same_width() {
    let mut app = fixture();
    app.config.machine.show = vec!["cpu".into()];
    app.sample.cpu = 11;
    let ui = Ui::new().unwrap();
    let win = Win::new(&ui, false, |_| {}).unwrap();
    let mut cache = frames::bar(&Cx::new(&app, 0, ui.ink()), 1920.).0;
    win.set(cache.clone());
    for cpu in [34, 9, 67, 100] {
        app.sample.cpu = cpu;
        let cx = Cx::new(&app, 0, ui.ink());
        let updated = frames::update_machine(&cx, 1920., &win, &mut cache);
        assert_eq!(updated, cpu != 100);
        if updated {
            assert!(cache == frames::bar(&cx, 1920.).0);
        }
    }
}

#[test]
fn lyrics_yield_to_another_deadline() {
    use pilune_core::lyrics;
    let mut app = fixture();
    app.config.music.lyrics = true;
    let mut media = app.media.take().unwrap();
    media.position = 0;
    let key = lyrics::track_key(&media).unwrap();
    app.on(0, Msg::Event(Event::Media(Some(media))));
    app.on(
        0,
        Msg::Event(Event::Lyrics(
            key,
            Some(lyrics::parse_lrc("[00:00]A\n[00:01]B")),
        )),
    );
    let first = QuietBatch::begin(&app).unwrap();
    app.config.clock.seconds = true;
    let both = QuietBatch::begin(&app).unwrap();
    let fx = app.on(1000, Msg::Event(Event::Wake));
    assert_eq!(first.lyric_only(&app, &fx), Some(true));
    assert_eq!(both.lyric_only(&app, &fx), None);
    assert_eq!(app.current_lyric(), Some("B"));
}

#[test]
fn wave_only_where_media_is_drawn() {
    let mut app = fixture();
    assert!(wave_visible(&app, 0, true));
    assert!(!wave_visible(&app, 0, false));
    for place in [
        Place::Start,
        Place::Chat,
        Place::Panel(pilune_core::msg::Page::Home),
    ] {
        app.open = Some(Open {
            place,
            held: true,
            monitor: 0,
        });
        assert!(!wave_visible(&app, 0, true));
        assert!(wave_visible(&app, 1, true));
    }
    app.open = None;
    app.terminal_alert = Some(1);
    assert!(!wave_visible(&app, 0, true));
    app.terminal_alert = None;
    app.away = true;
    assert!(!wave_visible(&app, 0, true));
}

#[test]
#[ignore = "đo trong 60 giây"]
fn minute() {
    // Cùng cửa sổ thời gian cho các cảnh. Mỗi bộ đếm là một nguồn, không cộng
    // các nguồn dùng chung một luồng thành số lần chuyển ngữ cảnh của Windows.
    let worker = Worker::start();
    let game = Worker::start();
    let covered = bar_asleep(false, false, false);
    let away = bar_asleep(true, false, true);
    game.hide_bar(covered);
    let paused = Worker::start();
    paused.pause(true);
    let poll = |w: &Worker| {
        let count = Arc::new(AtomicUsize::new(0));
        let n = count.clone();
        let h = w.every(1, move || {
            n.fetch_add(1, Ordering::Relaxed);
        });
        (count, h)
    };
    let (normal, _h) = poll(&worker);
    let (off, _p) = poll(&paused);
    let (playing, _g) = poll(&game);
    let snapshots = Arc::new(AtomicUsize::new(0));
    let n = snapshots.clone();
    let task = TaskMgr::start(
        &worker,
        std::env::temp_dir().join(format!("pilune-{}", std::process::id())),
        false,
        Arc::new(move |ev| {
            if matches!(ev, Event::TaskMgr(taskmgr::Data::Snapshot { .. })) {
                n.fetch_add(1, Ordering::Relaxed);
            }
        }),
    );
    task.watch(taskmgr::WatchMode::Active {
        page: taskmgr::Page::Processes,
    });
    let mut app = fixture();
    let music = wave_visible(&app, 0, true);
    app.open = Some(Open {
        place: Place::Start,
        held: true,
        monitor: 0,
    });
    let start = wave_visible(&app, 0, true);
    app.open = None;
    app.terminal_alert = Some(1);
    let alert = wave_visible(&app, 0, true);
    let mut counts = [0; 11];
    let mut timers = HashMap::new();
    for (index, (on, ms)) in [
        (true, 6000),  // Phím, chỉ tái hiện timer, không gắn hook.
        (true, 60000), // Đồng hồ, một phút tròn.
        (music, WAVE_MS),
        (
            check_visibility(taskmgr::Page::Processes, false, false),
            TASKMGR_VIS_MS,
        ),
        (true, FS_EDGE_MS), // Tuỳ chọn chạm mép.
        (
            check_visibility(taskmgr::Page::Processes, false, true),
            TASKMGR_VIS_MS,
        ),
        (start, WAVE_MS),
        (alert, WAVE_MS),
    ]
    .into_iter()
    .enumerate()
    {
        if on {
            // SAFETY: Timer của luồng thử, không callback, huỷ hết trước khi thoát.
            let id = unsafe { SetTimer(None, 0, ms, None) };
            assert_ne!(id, 0);
            timers.insert(id, index);
        }
    }
    // Cùng chu kỳ và dung sai với TIMER_CHECK của khay. Không tạo Shell_TrayWnd.
    for (i, asleep) in [false, covered, away].into_iter().enumerate() {
        if !asleep {
            // SAFETY: Chỉ dùng hàng đợi của luồng thử, không cài callback.
            let tray = unsafe { SetCoalescableTimer(None, 0, 1_000, None, 100) };
            assert_ne!(tray, 0);
            timers.insert(tray, 8 + i);
        }
    }
    let t = Instant::now();
    let mut msg = MSG::default();
    while t.elapsed() < Duration::from_secs(60) {
        // SAFETY: Chỉ nhận WM_TIMER trên luồng đo vào MSG hợp lệ.
        assert!(unsafe { GetMessageW(&mut msg, None, WM_TIMER, WM_TIMER) }.as_bool());
        if let Some(&i) = timers.get(&msg.wParam.0) {
            counts[i] += 1;
        }
    }
    for id in timers.keys() {
        // SAFETY: Các mã do chính SetTimer trên luồng này cấp.
        unsafe {
            KillTimer(None, *id).unwrap();
        }
    }
    task.watch(taskmgr::WatchMode::Off);
    println!(
        "ms={} timer={counts:?} worker={} game={} nghỉ={} mẫu={}",
        t.elapsed().as_millis(),
        normal.load(Ordering::Relaxed),
        playing.load(Ordering::Relaxed),
        off.load(Ordering::Relaxed),
        snapshots.load(Ordering::Relaxed)
    );
}
