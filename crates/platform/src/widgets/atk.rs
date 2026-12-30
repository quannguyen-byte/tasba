//! Pin tai nghe ATK N9 Pro và N9 Ultra, hỏi qua cổng COM của đầu thu 2.4G hoặc dây USB.
//!
//! Chỉ gửi hai câu hỏi đọc: tai nghe có đang nối không, và còn bao nhiêu pin. Giao thức theo tài liệu của
//! Halo Battery (GPL-3.0, `docs/protocols.md`) và ibroxiim/atk-n9-mac.

use std::time::{Duration, Instant};

use pilune_core::data::DeviceKind;
use pilune_core::widget::machine::DeviceBattery;
use windows::Win32::Devices::Communication::{
    COMMTIMEOUTS, DCB, EscapeCommFunction, GetCommState, NOPARITY, ONESTOPBIT, PURGE_RXCLEAR, PurgeComm, SETDTR, SETRTS,
    SetCommState, SetCommTimeouts,
};
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_NONE, OPEN_EXISTING, ReadFile, WriteFile,
};
use windows::core::{GUID, HSTRING};

use crate::hid;

/// `GUID_DEVINTERFACE_COMPORT`.
const COM_PORTS: GUID = GUID::from_u128(0x86e0d1e0_8089_11d0_9ce4_08003e301f73);
/// Tai nghe tắt mà đầu thu vẫn cắm thì Windows không báo gì, nên phải hỏi lại theo nhịp.
pub(super) const EVERY: Duration = Duration::from_secs(60);
const FRAME: usize = 64;
const ANSWER: Duration = Duration::from_secs(1);
const LEVEL: u8 = 3;
const LINK: u8 = 4;

fn model(vid: u16, pid: u16) -> Option<&'static str> {
    match (vid, pid) {
        (0x373B, 0x11CB | 0x11CA) => Some("ATK N9 Pro"),
        (0x373B, 0x1204 | 0x1203) => Some("ATK N9 Ultra"),
        _ => None,
    }
}

struct Port(HANDLE);

impl Drop for Port {
    fn drop(&mut self) {
        // SAFETY: Handle do `open` tạo, chỉ đóng một lần.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

impl Port {
    fn open(path: &str) -> windows::core::Result<Self> {
        // SAFETY: Đường dẫn sống suốt lời gọi, các cấu trúc đều nằm trên stack và đủ cỡ Windows yêu cầu.
        unsafe {
            let access = (GENERIC_READ | GENERIC_WRITE).0;
            let port = Self(CreateFileW(
                &HSTRING::from(path), access, FILE_SHARE_NONE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None,
            )?);
            let mut dcb = DCB { DCBlength: size_of::<DCB>() as u32, ..Default::default() };
            GetCommState(port.0, &mut dcb)?;
            (dcb.BaudRate, dcb.ByteSize, dcb.Parity, dcb.StopBits) = (9600, 8, NOPARITY, ONESTOPBIT);
            // Chỉ bật fBinary: không kiểm tra chẵn lẻ, không điều khiển luồng.
            dcb._bitfield = 1;
            SetCommState(port.0, &dcb)?;
            // Mọi lần đọc và ghi đều có hạn, để đầu thu treo không giữ luồng này mãi.
            let limits = COMMTIMEOUTS {
                ReadTotalTimeoutConstant: 100,
                WriteTotalTimeoutConstant: 500,
                ..Default::default()
            };
            SetCommTimeouts(port.0, &limits)?;
            EscapeCommFunction(port.0, SETDTR)?;
            EscapeCommFunction(port.0, SETRTS)?;
            Ok(port)
        }
    }

    fn ask(&self, command: u8) -> Option<u8> {
        let ask = request(command);
        let mut sent = 0u32;
        // SAFETY: Bộ đệm sống suốt lời gọi đồng bộ.
        unsafe {
            let _ = PurgeComm(self.0, PURGE_RXCLEAR);
            WriteFile(self.0, Some(&ask), Some(&mut sent), None).ok()?;
        }
        if sent as usize != FRAME {
            return None;
        }
        let (mut frame, mut have) = ([0u8; FRAME], 0);
        let end = Instant::now() + ANSWER;
        while Instant::now() < end {
            let mut got = 0u32;
            // SAFETY: Phần còn lại của `frame` nhận tối đa đúng số byte của nó.
            unsafe { ReadFile(self.0, Some(&mut frame[have..]), Some(&mut got), None) }.ok()?;
            have += got as usize;
            if have == FRAME {
                if let Some(v) = value(&frame, command) {
                    return Some(v);
                }
                have = 0;
            }
        }
        None
    }
}

fn request(command: u8) -> [u8; FRAME] {
    let mut frame = [0; FRAME];
    (frame[0], frame[2]) = (2, command);
    frame
}

/// Byte trả lời của đúng câu vừa hỏi. Khung của việc khác thì bỏ qua.
fn value(frame: &[u8; FRAME], command: u8) -> Option<u8> {
    ((4..=63).contains(&frame[0]) && frame[1] == 0 && frame[2] == command).then_some(frame[4])
}

/// Bảy bit thấp là phần trăm, bit cao là đang sạc.
fn power(value: u8) -> Option<(u8, bool)> {
    let percent = value & 0x7F;
    (percent <= 100).then_some((percent, value & 0x80 != 0))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answer {
    On(u8, bool),
    Off,
    /// Cổng đang bận hoặc đầu thu không trả lời: chưa biết gì mới.
    Silent,
}

fn read(path: &str) -> Answer {
    let Ok(port) = Port::open(path) else { return Answer::Silent };
    match port.ask(LINK) {
        Some(0) => Answer::Off,
        Some(1) => port.ask(LEVEL).and_then(power).map_or(Answer::Silent, |(p, c)| Answer::On(p, c)),
        _ => Answer::Silent,
    }
}

struct Seen {
    path: String,
    device: DeviceBattery,
    on: bool,
    /// Số lần im lặng liền nhau. Một hai lần thì giữ số cũ, lâu hơn là không còn tin được.
    silent: u8,
}

impl Seen {
    fn take(&mut self, answer: Answer) {
        match answer {
            Answer::On(percent, charging) => {
                (self.device.percent, self.device.charging) = (Some(percent), charging);
                (self.on, self.silent) = (true, 0);
            }
            Answer::Off => (self.on, self.silent) = (false, 0),
            Answer::Silent => {
                self.silent = self.silent.saturating_add(1);
                self.on &= self.silent < 3;
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Headsets {
    seen: Vec<Seen>,
    due: Option<Instant>,
}

impl Headsets {
    /// Tìm lại các đầu thu đang cắm.
    pub(super) fn scan(&mut self) {
        let mut old = std::mem::take(&mut self.seen);
        for (path, vid, pid) in hid::list_class(&COM_PORTS, |v, p| model(v, p).is_some()) {
            if let Some(i) = old.iter().position(|s| s.path == path) {
                self.seen.push(old.swap_remove(i));
                continue;
            }
            let Some(name) = model(vid, pid) else { continue };
            let device = DeviceBattery {
                id: format!("hid:atk:{pid:04x}"),
                name: name.into(),
                kind: DeviceKind::Headphones,
                percent: None,
                level: None,
                charging: false,
            };
            self.seen.push(Seen { path, device, on: false, silent: 0 });
        }
        self.due = (!self.seen.is_empty()).then(Instant::now);
    }

    /// Lần hỏi kế tiếp. `None` là không cắm đầu thu nào.
    pub(super) fn due(&self) -> Option<Instant> {
        self.due
    }

    pub(super) fn ask(&mut self, force: bool) {
        if self.due.is_none_or(|due| !force && due > Instant::now()) {
            return;
        }
        for s in &mut self.seen {
            s.take(read(&s.path));
        }
        self.due = Some(Instant::now() + EVERY);
    }

    /// Chỉ những tai nghe đang bật.
    pub(super) fn list(&self) -> impl Iterator<Item = DeviceBattery> {
        self.seen.iter().filter(|s| s.on).map(|s| s.device.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(head: &[u8]) -> [u8; FRAME] {
        let mut f = [0; FRAME];
        f[..head.len()].copy_from_slice(head);
        f
    }

    #[test]
    fn reads_frames_captured_from_a_real_n9_ultra() {
        assert_eq!(value(&frame(&[4, 0, 4, 0, 1]), LINK), Some(1));
        assert_eq!(value(&frame(&[4, 0, 3, 0, 0x14]), LEVEL).and_then(power), Some((20, false)));
        assert_eq!(power(0x80 | 55), Some((55, true)));
        assert_eq!(power(101), None);
        assert_eq!(value(&frame(&[4, 0, 4, 0, 1]), LEVEL), None, "trả lời của câu khác");
        assert_eq!(value(&frame(&[2, 0, 3]), LEVEL), None, "chính câu hỏi dội lại");
        assert_eq!(request(LEVEL)[..4], [2, 0, 3, 0]);
    }

    #[test]
    fn short_silence_keeps_the_level_but_power_off_hides_it() {
        let device = DeviceBattery {
            id: "x".into(), name: "N9".into(), kind: DeviceKind::Headphones, percent: None, level: None, charging: false,
        };
        let mut s = Seen { path: String::new(), device, on: false, silent: 0 };
        s.take(Answer::Silent);
        assert!(!s.on);
        s.take(Answer::On(20, false));
        s.take(Answer::Silent);
        s.take(Answer::Silent);
        assert!(s.on && s.device.percent == Some(20));
        s.take(Answer::Silent);
        assert!(!s.on);
        s.take(Answer::On(30, true));
        s.take(Answer::Off);
        assert!(!s.on);
    }

    #[test]
    #[ignore = "cần tai nghe ATK N9 đang bật"]
    fn asks_the_real_headset() {
        let mut h = Headsets::default();
        h.scan();
        for _ in 0..8 {
            h.ask(true);
            if h.list().next().is_some() { break; }
            std::thread::sleep(Duration::from_millis(700));
        }
        let list: Vec<_> = h.list().collect();
        println!("REAL {list:?}");
        assert!(list.iter().all(|d| d.percent.is_some()) && !list.is_empty());
    }
}
