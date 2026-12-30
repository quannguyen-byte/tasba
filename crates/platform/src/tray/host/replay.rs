use super::*;
use std::os::windows::io::AsRawHandle;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::WindowsProgramming::QueryThreadCycleTime;
use windows::Win32::UI::WindowsAndMessaging::{
    HWND_MESSAGE, IDI_APPLICATION, LoadIconW, SendMessageW, WM_QUIT,
};

static FORWARDED: AtomicIsize = AtomicIsize::new(0);

unsafe extern "system" fn sink(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if matches!(m, WM_COPYDATA | appbar::ASK_BUSY) {
        FORWARDED.fetch_add(1, Ordering::Relaxed);
        return LRESULT(37);
    }
    // SAFETY: Chuyển nguyên tham số cửa sổ riêng.
    unsafe { DefWindowProcW(h, m, w, l) }
}

unsafe extern "system" fn receiver(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if m == WM_USER + 1 {
        return STATE.with_borrow_mut(|slot| {
            let st = slot.as_mut().unwrap();
            LRESULT(isize::from(std::mem::take(&mut st.dirty)))
        });
    }
    // Không chạy các nhánh tìm taskbar, đặt vị trí hay khởi động lại Explorer.
    // SAFETY: Chỉ chuyển tin đồng bộ từ luồng thử.
    unsafe {
        if matches!(m, WM_COPYDATA | appbar::ASK_BUSY) {
            wnd_proc(h, m, w, l)
        } else {
            DefWindowProcW(h, m, w, l)
        }
    }
}

fn serve(tx: mpsc::Sender<usize>) {
    // SAFETY: Hai cửa sổ chỉ nhận tin, cùng luồng, đích tồn tại đến khi kết thúc phép đo.
    unsafe {
        let create = |name, proc: windows::Win32::UI::WindowsAndMessaging::WNDPROC| {
            let wc = WNDCLASSW {
                lpfnWndProc: proc,
                lpszClassName: name,
                ..Default::default()
            };
            assert_ne!(RegisterClassW(&wc), 0);
            CreateWindowExW(
                WS_EX_NOACTIVATE,
                name,
                None,
                WS_POPUP,
                -32000,
                -32000,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
            .unwrap()
        };
        let target = create(w!("Pilune.Test.Sink"), Some(sink));
        let h = create(w!("Pilune.Test.Replay"), Some(receiver));
        STATE.set(Some(HostState {
            emit: Arc::new(|_| {}),
            target: Some((target, pid_of(target))),
            win_dir: String::new(),
            created_msg: 0,
            launch_msg: 0,
            resume_msg: 0,
            recheck_msg: 0,
            resume_pending: false,
            resume_baseline_target: None,
            resume_slipped: false,
            slot_px: 20,
            store: Store::default(),
            dirty: false,
            emit_armed: false,
            check_ticks: 0,
            paused: Arc::new(AtomicBool::new(true)),
            appbar: Default::default(),
            busy: None,
            targets: Default::default(),
            placed: Default::default(),
            launch_queue: Default::default(),
        }));
        tx.send(h.0 as usize).unwrap();
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            DispatchMessageW(&msg);
        }
        STATE.set(None);
        DestroyWindow(h).unwrap();
        DestroyWindow(target).unwrap();
        UnregisterClassW(w!("Pilune.Test.Replay"), None).unwrap();
        UnregisterClassW(w!("Pilune.Test.Sink"), None).unwrap();
    }
}

#[test]
#[ignore]
fn cycles() {
    let (tx, rx) = mpsc::channel();
    let join = thread::Builder::new()
        .name("tray-sample".into())
        .spawn(move || serve(tx))
        .unwrap();
    let h = HWND(rx.recv().unwrap() as _);
    let read = || {
        let mut n = 0;
        // SAFETY: Handle luồng còn hiệu lực đến join.
        unsafe { QueryThreadCycleTime(HANDLE(join.as_raw_handle()), &mut n).unwrap() };
        n
    };
    let measure = |label: &str, send: &dyn Fn(), forward: bool| {
        send();
        let mut samples = [0; 7];
        for sample in &mut samples {
            let prev = FORWARDED.load(Ordering::Relaxed);
            let start = read();
            for _ in 0..1000 {
                send();
            }
            *sample = (read() - start) / 1000;
            let count = FORWARDED.load(Ordering::Relaxed) - prev;
            if forward {
                assert_eq!(count, 1000);
            } else {
                assert!(count < 1000);
            }
        }
        samples.sort_unstable();
        eprintln!("{label}: {} {samples:?}", samples[3]);
    };
    // SAFETY: Gửi đồng bộ, bộ đệm còn sống đến khi cửa sổ riêng trả lời.
    let send = |m, w, l| {
        assert_eq!(
            // SAFETY: Bộ đệm sống suốt lời gọi đồng bộ.
            unsafe { SendMessageW(h, m, Some(WPARAM(w)), Some(l)) }.0,
            37
        )
    };
    let copy = |kind, data: &[u8]| {
        let c = COPYDATASTRUCT {
            dwData: kind,
            cbData: data.len() as _,
            lpData: data.as_ptr().cast_mut().cast(),
        };
        send(WM_COPYDATA, 0, LPARAM(std::ptr::from_ref(&c) as _));
    };
    measure("busy", &|| send(appbar::ASK_BUSY, 0, LPARAM(0)), false);

    measure(
        "busy-miss",
        &|| {
            let w = FORWARDED.load(Ordering::Relaxed) as usize + 1;
            send(appbar::ASK_BUSY, w, LPARAM(0));
        },
        true,
    );
    let mut ask = [0; 64];
    ask[40] = 4; // ABM_GETSTATE
    measure("appbar", &|| copy(0, &ask), false);
    let mut icon = [0u8; 964];
    // SAFETY: Mượn icon hệ thống, không huỷ.
    let raw = unsafe { LoadIconW(None, IDI_APPLICATION).unwrap() };
    for (i, n) in [
        0x34753423u32,
        0,
        956,
        h.0 as u32,
        1,
        7,
        WM_USER,
        raw.0 as u32,
    ]
    .iter()
    .enumerate()
    {
        icon[i * 4..i * 4 + 4].copy_from_slice(&n.to_le_bytes());
    }
    icon[32] = b'A';
    // SAFETY: Tin thử chỉ lấy cờ thay đổi trên luồng nhận, không truyền con trỏ.
    let dirty = || unsafe { SendMessageW(h, WM_USER + 1, None, None) }.0 != 0;
    copy(1, &icon);
    assert!(dirty());
    icon[4] = 1;
    icon[296] = b'B'; // szInfo
    for (label, flags) in [("tip", 4), ("balloon", 16), ("icon", 6)] {
        icon[20] = flags;
        measure(label, &|| copy(1, &icon), true);
        assert!(!dirty());
    }
    icon[20] = 4;
    icon[32] = b'C';
    copy(1, &icon);
    assert!(dirty());
    icon[20] = 8;
    icon[292] = 1;
    for hidden in [1, 0] {
        icon[288] = hidden;
        copy(1, &icon);
        assert!(dirty());
    }
    // SAFETY: Dừng vòng tin riêng, không gửi con trỏ.
    unsafe { PostMessageW(Some(h), WM_QUIT, WPARAM(0), LPARAM(0)).unwrap() };
    join.join().unwrap();
}

#[test]
fn dc_lives_only_on_the_reader_thread() {
    use windows::Win32::Graphics::Gdi::{GetCurrentObject, OBJ_BITMAP};
    let thread = thread::Builder::new()
        .name("read-icons".into())
        .spawn(|| {
            // SAFETY: Mượn icon hệ thống, không huỷ.
            let icon = unsafe { LoadIconW(None, IDI_APPLICATION).unwrap() };
            hicon_to_bitmap(icon, 20).unwrap();
            let dc = ICON_DC.with_borrow(|dc| dc.0);
            // SAFETY: Chỉ tra bitmap mặc định của DC trên luồng sở hữu.
            assert!(!unsafe { GetCurrentObject(dc, OBJ_BITMAP) }.is_invalid());
            hicon_to_bitmap(icon, 20).unwrap();
            assert_eq!(ICON_DC.with_borrow(|dc| dc.0), dc);
            dc.0 as usize
        })
        .unwrap();
    let dc = HDC(thread.join().unwrap() as _);
    // SAFETY: Chỉ tra bitmap. GetObjectType vẫn có thể trả OBJ_DC sau DeleteDC.
    assert!(unsafe { GetCurrentObject(dc, OBJ_BITMAP) }.is_invalid());
}
