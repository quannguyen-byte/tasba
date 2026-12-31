//! Kho tạm: 30 mục vừa chép giữ trong RAM (tổng ảnh tối đa 384 MB), tối đa 50 mục chữ đã ghim mã hoá DPAPI.

use pilune_core::{t, tf};
use std::{
    cell::RefCell,
    collections::VecDeque,
    ffi::c_void,
    fs,
    mem::size_of,
    path::{Path, PathBuf},
    sync::{Arc, Once, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use pilune_core::{
    clip_kind::{MAX_LINE_CHARS, classify, one_line},
    data::{Bitmap, Clip, ClipBody, ClipKind, Pic, Unix},
    msg::{Emit, Event},
};
use serde::{Deserialize, Serialize};
use windows::{
    Win32::{
        Foundation::{
            CloseHandle, E_ACCESSDENIED, ERROR_ACCESS_DENIED, GlobalFree, HANDLE, HGLOBAL, HLOCAL,
            HWND, LPARAM, LRESULT, LocalFree, POINT, WPARAM,
        },
        Graphics::{
            Gdi::{BI_BITFIELDS, BITMAPFILEHEADER},
            Imaging::*,
        },
        Security::{
            Cryptography::{
                CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
            },
            GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
        },
        System::{
            Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
            DataExchange::*,
            LibraryLoader::GetModuleHandleW,
            Memory::*,
            Ole::{CF_BITMAP, CF_LOCALE, CF_DIB, CF_DIBV5, CF_HDROP, CF_OEMTEXT, CF_TEXT, CF_UNICODETEXT},
            Threading::{
                GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
            },
        },
        UI::{
            Input::KeyboardAndMouse::{
                GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
                SendInput, VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT, VK_V,
            },
            Shell::{DROPFILES, DragQueryFileW, HDROP, SHCreateMemStream},
            WindowsAndMessaging::*,
        },
    },
    core::{BOOL, PCWSTR, w},
};

use crate::icons::ComGuard;

const MAX_UNPINNED: usize = 30;
const MAX_PINNED: usize = 50;
const MAX_ITEM_BYTES: usize = 8 * 1024 * 1024;
const MAX_TOTAL_BYTES: usize = 20 * 1024 * 1024;
const MAX_IMAGE_BYTES: usize = 32 * 1024 * 1024;
/// Tổng ảnh trong RAM: đủ 25 ảnh chụp 2560x1440 chưa nén, bằng số mục lịch sử Win+V của Windows.
const MAX_IMAGES_TOTAL_BYTES: usize = 384 * 1024 * 1024;
const PREVIEW_MAX_BYTES: usize = 200 * 1024;
const PREVIEW_IMAGE_SIDE: u32 = 1200;
const THUMB_SIDE: u32 = 64;
const WM_CMD: u32 = WM_APP + 1;
const CLASS_NAME: PCWSTR = w!("Pilune.ClipsHost");
const PIN_FILE: &str = "pinned-clips.bin";
const DPAPI_ENTROPY: &[u8] = b"Pilune.Clipboard.v1";
static REGISTER_CLASS: Once = Once::new();

enum Cmd {
    ImageBytes(mpsc::Sender<usize>),
    Copy(u32),
    Paste { id: u32, plain: bool, target: Option<isize> },
    AddPng(Vec<u8>),
    Pin(u32),
    Move { id: u32, to: usize },
    Drop(u32),
    Undo,
    CommitDrop,
    Read(u32),
    Clear,
    Quit,
}

pub struct Clips {
    tx: mpsc::Sender<Cmd>,
    hwnd: isize,
    thread: Option<JoinHandle<()>>,
}

impl Clips {
    pub fn start(local_dir: PathBuf, emit: Emit) -> Self {
        let ((tx, rx), (ready_tx, ready_rx)) = (mpsc::channel(), mpsc::sync_channel(1));
        let pin_path = local_dir.join(PIN_FILE);
        let thread = thread::Builder::new()
            .name("clipboard".into())
            .spawn(move || run_thread(rx, pin_path, emit, ready_tx))
            .ok();
        Self { tx, hwnd: ready_rx.recv().unwrap_or(0), thread }
    }

    fn send(&self, cmd: Cmd) {
        send_to(&self.tx, self.hwnd, cmd);
    }

    /// Hàm đưa ảnh PNG vừa chụp lên đầu kho mà không đổi clipboard, gọi được từ luồng khác.
    pub fn png_adder(&self) -> impl Fn(Vec<u8>) + Send + 'static {
        let (tx, hwnd) = (self.tx.clone(), self.hwnd);
        move |png| send_to(&tx, hwnd, Cmd::AddPng(png))
    }

    /// Đưa mục này trở lại clipboard và lên đầu danh sách (nếu chưa ghim).
    pub fn copy(&self, id: u32) {
        self.send(Cmd::Copy(id));
    }

    /// Chép (hoặc chữ trơn khi `plain`) rồi trả tiêu điểm và gửi `Ctrl+V` vào `target`.
    pub fn paste(&self, id: u32, plain: bool, target: Option<isize>) {
        self.send(Cmd::Paste { id, plain, target });
    }

    pub fn pin(&self, id: u32) {
        self.send(Cmd::Pin(id));
    }

    /// Chuyển mục đã ghim tới vị trí `to` trong các mục ghim.
    pub fn move_pin(&self, id: u32, to: usize) {
        self.send(Cmd::Move { id, to });
    }

    pub fn drop(&self, id: u32) {
        self.send(Cmd::Drop(id));
    }

    pub fn undo(&self) {
        self.send(Cmd::Undo);
    }

    pub fn commit_drop(&self) {
        self.send(Cmd::CommitDrop);
    }

    pub fn read(&self, id: u32) {
        self.send(Cmd::Read(id));
    }

    /// Đếm trên luồng kho tạm, không sao chép ảnh sang luồng giao diện.
    pub fn image_bytes(&self) -> mpsc::Receiver<usize> {
        let (tx, rx) = mpsc::channel();
        self.send(Cmd::ImageBytes(tx));
        rx
    }

    pub fn clear(&self) {
        self.send(Cmd::Clear);
    }
}

fn send_to(tx: &mpsc::Sender<Cmd>, hwnd: isize, cmd: Cmd) {
    let _ = tx.send(cmd);
    if hwnd != 0 {
        // SAFETY: Đánh thức vòng lặp tin của cửa sổ kho tạm trên luồng riêng.
        unsafe {
            let _ = PostMessageW(Some(HWND(hwnd as _)), WM_CMD, WPARAM(0), LPARAM(0));
        }
    }
}

impl Drop for Clips {
    fn drop(&mut self) {
        self.send(Cmd::Quit);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

// ---- Kho lưu trữ trong RAM và danh sách ghim mã hoá DPAPI ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ImageFmt {
    Png,
    DibV5,
    Dib,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Payload {
    Text(String),
    Image { fmt: ImageFmt, w: u32, h: u32, raw: Vec<u8> },
    Files(Vec<String>),
}

impl Payload {
    fn byte_len(&self) -> usize {
        match self {
            Self::Text(s) => s.len(),
            Self::Image { raw, .. } => raw.len(),
            Self::Files(paths) => paths.iter().map(String::len).sum(),
        }
    }

    fn is_image(&self) -> bool {
        matches!(self, Self::Image { .. })
    }
}

struct Entry {
    clip: Clip,
    payload: Payload,
    bytes: usize,
}

struct Deleted {
    entry: Entry,
    index: usize,
}

#[derive(Default)]
struct Store {
    next_id: u32,
    /// Mục đã ghim (chỉ đoạn chữ, tối đa 50), giữ nguyên chỗ khi có mục mới.
    pinned: Vec<Entry>,
    /// Mục chưa ghim (chỉ trong RAM, tối đa 30), mới nhất đứng trước.
    recent: VecDeque<Entry>,
    /// Mục vừa xoá, chờ hoàn tác tối đa 5 giây.
    undo: Option<Deleted>,
}

impl Store {
    fn alloc_id(&mut self) -> u32 {
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.next_id
    }

    fn image_bytes(&self) -> usize {
        self.pinned
            .iter()
            .chain(self.recent.iter())
            .filter(|e| e.payload.is_image())
            .map(|e| e.bytes)
            .sum()
    }

    fn non_image_recent_bytes(&self) -> usize {
        self.recent.iter().filter(|e| !e.payload.is_image()).map(|e| e.bytes).sum()
    }

    /// Đưa mục mới vào kho. Mục bị đánh dấu riêng tư bị bỏ qua hoàn toàn, không vào RAM hay đĩa.
    fn ingest(&mut self, payload: Payload, thumb: Option<Pic>, at: Unix, private: bool) -> bool {
        if private {
            return false;
        }
        self.push(payload, thumb, at)
    }

    fn push(&mut self, payload: Payload, thumb: Option<Pic>, at: Unix) -> bool {
        let bytes = payload.byte_len().saturating_add(thumb.as_ref().map_or(0, |p| p.0.px.len()));
        if bytes == 0 {
            return false;
        }
        // Mục đã ghim không đổi chỗ và không nhân đôi khi người dùng chép lại đúng nội dung đó.
        if let Some(e) = self.pinned.iter_mut().find(|e| e.payload == payload) {
            if e.clip.at == at {
                return false;
            }
            e.clip.at = at;
            return true;
        }
        if let Some(pos) = self.recent.iter().position(|e| e.payload == payload) {
            if pos == 0 && self.recent[0].clip.at == at {
                return false;
            }
            if let Some(mut e) = self.recent.remove(pos) {
                e.clip.at = at;
                self.recent.push_front(e);
                return true;
            }
        }
        let Some((kind, line)) = describe(&payload) else { return false };
        if payload.is_image() {
            if bytes > MAX_IMAGE_BYTES {
                return false;
            }
            while self.image_bytes().saturating_add(bytes) > MAX_IMAGES_TOTAL_BYTES {
                // Bỏ ảnh cũ nhất chưa ghim trước.
                let Some(pos) = self.recent.iter().rposition(|e| !e.clip.pinned && e.payload.is_image()) else {
                    break;
                };
                self.recent.remove(pos);
            }
            if self.image_bytes().saturating_add(bytes) > MAX_IMAGES_TOTAL_BYTES {
                return false;
            }
        } else {
            if payload.byte_len() > MAX_ITEM_BYTES || bytes > MAX_TOTAL_BYTES {
                return false;
            }
            while self.non_image_recent_bytes().saturating_add(bytes) > MAX_TOTAL_BYTES {
                let Some(pos) = self.recent.iter().rposition(|e| !e.clip.pinned && !e.payload.is_image()) else {
                    break;
                };
                self.recent.remove(pos);
            }
        }
        while self.recent.len() >= MAX_UNPINNED {
            self.recent.pop_back();
        }
        let id = self.alloc_id();
        self.recent.push_front(Entry {
            clip: Clip { id, kind, line, thumb, at, pinned: false },
            payload,
            bytes,
        });
        true
    }

    fn payload(&self, id: u32) -> Option<Payload> {
        self.pinned
            .iter()
            .chain(self.recent.iter())
            .find(|e| e.clip.id == id)
            .map(|e| e.payload.clone())
    }

    fn payload_for_paste(&self, id: u32, plain: bool) -> Option<Payload> {
        let p = self.payload(id)?;
        if !plain {
            return Some(p);
        }
        match p {
            Payload::Text(s) => Some(Payload::Text(s)),
            Payload::Files(paths) => Some(Payload::Text(paths.join("\n"))),
            other => Some(other),
        }
    }

    fn promote(&mut self, id: u32, at: Unix) -> bool {
        // Mục đã ghim giữ nguyên vị trí.
        if self.pinned.iter().any(|e| e.clip.id == id) {
            return false;
        }
        let Some(pos) = self.recent.iter().position(|e| e.clip.id == id) else { return false };
        let Some(mut e) = self.recent.remove(pos) else { return false };
        e.clip.at = at;
        self.recent.push_front(e);
        true
    }

    #[cfg(test)]
    fn toggle_pin(&mut self, id: u32) -> Result<bool, &'static str> {
        self.toggle_saved(id, |_| Ok(()))
    }

    fn edit_pin(&mut self, cmd: Cmd, save: impl FnOnce(&Store) -> std::io::Result<()>) -> Result<bool, &'static str> {
        match cmd {
            Cmd::Pin(id) => self.toggle_saved(id, save).map(|_| true),
            Cmd::Move { id, to } => {
                let Some(from) = self.pinned.iter().position(|e| e.clip.id == id) else { return Ok(false) };
                let to = to.min(self.pinned.len() - 1);
                if from == to {
                    return Ok(false);
                }
                let entry = self.pinned.remove(from);
                self.pinned.insert(to, entry);
                if save(self).is_err() {
                    let entry = self.pinned.remove(to);
                    self.pinned.insert(from, entry);
                    return Err(pin_error());
                }
                Ok(true)
            }
            Cmd::Drop(id) => {
                let previous = self.undo.take();
                let Some(pinned) = self.remove(id) else {
                    self.undo = previous;
                    return Ok(false);
                };
                if pinned && save(self).is_err() {
                    self.undo_remove();
                    self.undo = previous;
                    return Err(pin_error());
                }
                Ok(true)
            }
            Cmd::Undo => {
                let Some(deleted) = &self.undo else { return Ok(false) };
                let id = deleted.entry.clip.id;
                let Some(pinned) = self.undo_remove() else { return Ok(false) };
                if pinned && save(self).is_err() {
                    self.remove(id);
                    return Err(pin_error());
                }
                Ok(true)
            }
            _ => unreachable!(),
        }
    }

    fn toggle_saved(&mut self, id: u32, save: impl FnOnce(&Store) -> std::io::Result<()>) -> Result<bool, &'static str> {
        if let Some(pos) = self.pinned.iter().position(|e| e.clip.id == id) {
            let mut e = self.pinned.remove(pos);
            // Chỉ đẩy mục cũ khỏi kho sau khi đã lưu thành công.
            if save(self).is_err() {
                self.pinned.insert(pos, e);
                return Err(pin_error());
            }
            e.clip.pinned = false;
            while self.non_image_recent_bytes().saturating_add(e.bytes) > MAX_TOTAL_BYTES {
                let Some(old) = self.recent.iter().rposition(|x| !x.payload.is_image()) else { break };
                self.recent.remove(old);
            }
            while self.recent.len() >= MAX_UNPINNED {
                self.recent.pop_back();
            }
            self.recent.push_front(e);
            return Ok(false);
        }
        let Some(pos) = self.recent.iter().position(|e| e.clip.id == id) else {
            return Err(t!("Mục không còn trong kho", "Item no longer in Clipboard"));
        };
        if !matches!(self.recent[pos].payload, Payload::Text(_)) {
            return Err(t!("Chỉ ghim được đoạn chữ", "Only text can be pinned"));
        }
        if self.pinned.iter().any(|e| e.payload == self.recent[pos].payload) {
            self.recent.remove(pos);
            return Ok(true);
        }
        if self.pinned.len() >= MAX_PINNED {
            return Err(t!("Tối đa 50 mục ghim", "Pin up to 50 items"));
        }
        let mut e = self.recent.remove(pos).unwrap();
        e.clip.pinned = true;
        self.pinned.push(e);
        if save(self).is_err() {
            let mut e = self.pinned.pop().unwrap();
            e.clip.pinned = false;
            self.recent.insert(pos, e);
            return Err(pin_error());
        }
        Ok(true)
    }

    /// Xoá mục vào bộ nhớ hoàn tác; trả về `Some(was_pinned)` nếu xoá được.
    fn remove(&mut self, id: u32) -> Option<bool> {
        if let Some(pos) = self.pinned.iter().position(|e| e.clip.id == id) {
            let entry = self.pinned.remove(pos);
            self.undo = Some(Deleted { entry, index: pos });
            return Some(true);
        }
        if let Some(pos) = self.recent.iter().position(|e| e.clip.id == id) {
            let entry = self.recent.remove(pos)?;
            self.undo = Some(Deleted { entry, index: pos });
            return Some(false);
        }
        None
    }

    /// Khôi phục mục vừa xoá; trả về `Some(was_pinned)` nếu khôi phục được.
    fn undo_remove(&mut self) -> Option<bool> {
        let Deleted { entry, index } = self.undo.take()?;
        if entry.clip.pinned {
            if self.pinned.len() >= MAX_PINNED || !matches!(entry.payload, Payload::Text(_)) {
                return None;
            }
            let at = index.min(self.pinned.len());
            self.pinned.insert(at, entry);
            return Some(true);
        }
        if entry.payload.is_image() {
            while self.image_bytes().saturating_add(entry.bytes) > MAX_IMAGES_TOTAL_BYTES {
                let Some(pos) = self.recent.iter().rposition(|e| !e.clip.pinned && e.payload.is_image()) else {
                    break;
                };
                self.recent.remove(pos);
            }
            if self.image_bytes().saturating_add(entry.bytes) > MAX_IMAGES_TOTAL_BYTES {
                return None;
            }
        } else {
            while self.non_image_recent_bytes().saturating_add(entry.bytes) > MAX_TOTAL_BYTES {
                let Some(pos) = self.recent.iter().rposition(|e| !e.clip.pinned && !e.payload.is_image()) else {
                    break;
                };
                self.recent.remove(pos);
            }
        }
        while self.recent.len() >= MAX_UNPINNED {
            self.recent.pop_back();
        }
        let at = index.min(self.recent.len());
        self.recent.insert(at, entry);
        Some(false)
    }

    fn commit_drop(&mut self) {
        self.undo = None;
    }

    /// Xoá hết các mục chưa ghim; giữ nguyên mọi mục đã ghim.
    fn clear(&mut self) -> bool {
        let had = !self.recent.is_empty();
        self.recent.clear();
        self.undo = None;
        had
    }

    /// Mục vừa chép đứng đầu, các mục đã ghim nằm dưới.
    fn clips(&self) -> Vec<Clip> {
        self.recent.iter().chain(self.pinned.iter()).map(|e| e.clip.clone()).collect()
    }

    fn body(&self, id: u32) -> Option<ClipBody> {
        let entry = self.pinned.iter().chain(self.recent.iter()).find(|e| e.clip.id == id)?;
        match &entry.payload {
            Payload::Text(s) => {
                if s.len() <= PREVIEW_MAX_BYTES {
                    Some(ClipBody::Text { text: s.clone(), cut: false })
                } else {
                    let mut end = PREVIEW_MAX_BYTES;
                    while end > 0 && !s.is_char_boundary(end) {
                        end -= 1;
                    }
                    Some(ClipBody::Text { text: s[..end].to_string(), cut: true })
                }
            }
            Payload::Image { fmt, raw, .. } => {
                image_at(*fmt, raw, PREVIEW_IMAGE_SIDE).map(|(_, _, p)| ClipBody::Image(p))
            }
            Payload::Files(paths) => Some(ClipBody::Files(paths.join("\n"))),
        }
    }

    fn fits(&self, pins: &[SavedPin]) -> bool {
        let missing = pins.iter().filter(|p| {
            !self.pinned.iter().any(|e| matches!(&e.payload, Payload::Text(t) if *t == p.text))
        });
        self.pinned.len() + missing.count() <= MAX_PINNED
    }

    fn load_saved_pins(&mut self, saved: Vec<SavedPin>) {
        for item in saved.into_iter().take(MAX_PINNED) {
            if self.pinned.len() == MAX_PINNED { break; }
            if item.text.len() > MAX_ITEM_BYTES || item.text.trim().is_empty() {
                continue;
            }
            let payload = Payload::Text(item.text);
            if self.pinned.iter().any(|e| e.payload == payload) {
                continue;
            }
            let Some((kind, line)) = describe(&payload) else { continue };
            let bytes = payload.byte_len();
            let id = self.alloc_id();
            self.pinned.push(Entry {
                clip: Clip { id, kind, line, thumb: None, at: item.at, pinned: true },
                payload,
                bytes,
            });
        }
    }

    fn export_pins(&self) -> Vec<SavedPin> {
        self.pinned
            .iter()
            .filter_map(|e| match &e.payload {
                Payload::Text(s) if e.clip.pinned => Some(SavedPin { text: s.clone(), at: e.clip.at }),
                _ => None,
            })
            .take(MAX_PINNED)
            .collect()
    }
}

#[derive(Serialize, Deserialize)]
struct SavedPin {
    text: String,
    at: Unix,
}

fn describe(payload: &Payload) -> Option<(ClipKind, String)> {
    match payload {
        Payload::Text(s) => {
            let (k, l) = classify(s);
            (!l.is_empty()).then_some((k, l))
        }
        Payload::Image { w, h, .. } => Some((ClipKind::Image(*w, *h), tf!("Ảnh {w} × {h}", "Image {w} × {h}"))),
        Payload::Files(paths) => {
            let first = paths.first()?;
            let name = Path::new(first)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| first.clone());
            let raw = if paths.len() == 1 {
                name
            } else {
                tf!("{name} và {} file khác", "{name} and {} more", paths.len() - 1)
            };
            Some((ClipKind::Files(paths.len() as u32), one_line(&raw, MAX_LINE_CHARS)))
        }
    }
}

fn is_private_clip(exclude_monitor: bool, viewer_ignore: bool, can_history: Option<u32>) -> bool {
    exclude_monitor || viewer_ignore || can_history == Some(0)
}

// ---- Mã hoá DPAPI cho danh sách ghim (tài khoản người dùng hiện tại) ----

fn dpapi_protect(plain: &[u8]) -> Option<Vec<u8>> {
    let mut data = plain.to_vec();
    let mut ent = DPAPI_ENTROPY.to_vec();
    let input = CRYPT_INTEGER_BLOB { cbData: u32::try_from(data.len()).ok()?, pbData: data.as_mut_ptr() };
    let entropy = CRYPT_INTEGER_BLOB { cbData: ent.len() as u32, pbData: ent.as_mut_ptr() };
    let mut output = CRYPT_INTEGER_BLOB::default();
    // SAFETY: Mã hoá DPAPI gắn tài khoản hiện tại (`CRYPTPROTECT_UI_FORBIDDEN`); vùng nhớ kết quả do Windows cấp và được trả bằng `LocalFree`.
    unsafe {
        CryptProtectData(
            &input,
            w!("Pilune.Clipboard"),
            Some(&entropy),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .ok()?;
        let bytes = if output.pbData.is_null() {
            Vec::new()
        } else {
            let s = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
            let _ = LocalFree(Some(HLOCAL(output.pbData.cast())));
            s
        };
        Some(bytes)
    }
}

fn dpapi_unprotect(cipher: &[u8]) -> Option<Vec<u8>> {
    if cipher.is_empty() {
        return None;
    }
    let mut data = cipher.to_vec();
    let mut ent = DPAPI_ENTROPY.to_vec();
    let input = CRYPT_INTEGER_BLOB { cbData: u32::try_from(data.len()).ok()?, pbData: data.as_mut_ptr() };
    let entropy = CRYPT_INTEGER_BLOB { cbData: ent.len() as u32, pbData: ent.as_mut_ptr() };
    let mut output = CRYPT_INTEGER_BLOB::default();
    // SAFETY: Giải mã DPAPI của tài khoản hiện tại; vùng nhớ kết quả do Windows cấp và được trả bằng `LocalFree`.
    unsafe {
        CryptUnprotectData(&input, None, Some(&entropy), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut output).ok()?;
        let bytes = if output.pbData.is_null() {
            Vec::new()
        } else {
            let s = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
            let _ = LocalFree(Some(HLOCAL(output.pbData.cast())));
            s
        };
        Some(bytes)
    }
}

fn pin_error() -> &'static str { t!("Không lưu được mục đã ghim", "Could not save pinned items") }

enum PinLoad {
    Ready { loaded: usize, disk: Option<Vec<u8>> },
    Blocked,
}

fn save_pins(
    path: &Path,
    store: &Store,
    writable: bool,
    last_disk: &mut Option<Vec<u8>>,
) -> std::io::Result<()> {
    if !writable {
        return Err(std::io::Error::other(t!("Không đọc được kho ghim lúc mở, tạm khoá ghi", "Could not load pins. Saving disabled")));
    }
    let _lock = crate::files::lock_store(path)?;
    let disk_now = match fs::read(path) {
        Ok(b) => Some(b),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    if disk_now != *last_disk {
        return Err(std::io::Error::other(t!("Kho ghim đã thay đổi ở phiên khác", "Pins changed in another session")));
    }
    let pins = store.export_pins();
    if pins.is_empty() {
        match fs::remove_file(path) {
            Ok(()) => {
                *last_disk = None;
                return Ok(());
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                *last_disk = None;
                return Ok(());
            }
            Err(e) => return Err(e),
        }
    }
    let json = serde_json::to_vec(&pins).map_err(std::io::Error::other)?;
    let cipher = dpapi_protect(&json).ok_or_else(|| std::io::Error::other(t!("Không mã hoá được danh sách ghim", "Could not encrypt pins")))?;
    crate::files::write_atomic(path, &cipher)?;
    *last_disk = Some(cipher);
    Ok(())
}

fn load_pins(path: &Path, store: &mut Store) -> PinLoad {
    let PinLoad::Ready { mut loaded, mut disk } = read_pins(path, store) else { return PinLoad::Blocked };
    for alt in crate::files::backups(path) {
        let mut extra = Store::default();
        if let PinLoad::Ready { .. } = read_pins(&alt, &mut extra) {
            let before = store.pinned.len();
            let pins = extra.export_pins();
            if !store.fits(&pins) { continue; }
            store.load_saved_pins(pins);
            loaded += store.pinned.len() - before;
            if save_pins(path, store, true, &mut disk).is_ok() && fs::remove_file(&alt).is_ok() {
                let _ = fs::remove_file(alt.with_added_extension("lock"));
            }
        }
    }
    PinLoad::Ready { loaded, disk }
}

fn read_pins(path: &Path, store: &mut Store) -> PinLoad {
    let Ok(_lock) = crate::files::lock_store(path) else {
        return PinLoad::Blocked;
    };
    let cipher = match fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return PinLoad::Ready { loaded: 0, disk: None };
        }
        Err(_) => return PinLoad::Blocked,
    };
    // DPAPI giải mã thất bại có thể do lỗi tạm thời hoặc sai ngữ cảnh: không xoá hay ghi đè kho cũ.
    let Some(plain) = dpapi_unprotect(&cipher) else {
        return PinLoad::Blocked;
    };
    let pins = match serde_json::from_slice::<Vec<SavedPin>>(&plain) {
        Ok(p) => p,
        Err(_) => {
            return match crate::files::quarantine_unique(path) {
                Ok(_) => PinLoad::Ready { loaded: 0, disk: None },
                Err(_) => PinLoad::Blocked,
            };
        }
    };
    let before = store.pinned.len();
    // Không ghi đè kho cũ bằng bản gộp bị cắt mất mục ở cuối.
    if before > 0 && !store.fits(&pins) { return PinLoad::Blocked; }
    store.load_saved_pins(pins);
    PinLoad::Ready { loaded: store.pinned.len().saturating_sub(before), disk: Some(cipher) }
}

// ---- Trả tiêu điểm và gửi Ctrl+V vào cửa sổ trước đó ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PastePlan {
    SendCtrlV,
    AdminCopyOnly,
    CopyOnly,
}

fn decide_paste(target_valid: bool, target_elevated: bool, self_elevated: bool) -> PastePlan {
    if !target_valid {
        PastePlan::CopyOnly
    } else if target_elevated && !self_elevated {
        PastePlan::AdminCopyOnly
    } else {
        PastePlan::SendCtrlV
    }
}

pub(crate) fn is_token_elevated(token: HANDLE) -> Option<bool> {
    let mut elev = TOKEN_ELEVATION::default();
    let mut len = 0u32;
    // SAFETY: `token` là handle mở với `TOKEN_QUERY`; `elev` đúng cỡ `TOKEN_ELEVATION`.
    unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            Some((&raw mut elev).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
        .ok()?;
    }
    Some(elev.TokenIsElevated != 0)
}

pub(crate) fn is_self_elevated() -> bool {
    let mut token = HANDLE::default();
    // SAFETY: Mở token của chính tiến trình hiện tại chỉ để đọc quyền nâng cao rồi đóng ngay.
    let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_ok() };
    if !ok {
        return false;
    }
    let res = is_token_elevated(token).unwrap_or(false);
    // SAFETY: `token` vừa mở thành công ở trên.
    unsafe {
        let _ = CloseHandle(token);
    }
    res
}

fn is_window_elevated(hwnd: HWND) -> bool {
    let mut pid = 0u32;
    // SAFETY: Chỉ đọc PID của cửa sổ đích.
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid == 0 {
        return false;
    }
    // SAFETY: Mở tiến trình đích chỉ với quyền đọc giới hạn để kiểm tra token nâng cao; luôn đóng handle.
    let proc = match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
        Ok(h) => h,
        Err(e) => return e.code() == ERROR_ACCESS_DENIED.to_hresult() || e.code() == E_ACCESSDENIED,
    };
    let mut token = HANDLE::default();
    // SAFETY: `proc` hợp lệ vừa mở ở trên; luôn đóng cả `token` và `proc`.
    let res = match unsafe { OpenProcessToken(proc, TOKEN_QUERY, &mut token) } {
        Ok(()) => {
            let elevated = is_token_elevated(token).unwrap_or(false);
            // SAFETY: `token` vừa mở thành công ở trên.
            unsafe {
                let _ = CloseHandle(token);
            }
            elevated
        }
        Err(e) => e.code() == ERROR_ACCESS_DENIED.to_hresult() || e.code() == E_ACCESSDENIED,
    };
    // SAFETY: `proc` vừa mở thành công ở trên.
    unsafe {
        let _ = CloseHandle(proc);
    }
    res
}

fn same_clip(written: u32, current: u32) -> bool {
    written != 0 && written == current
}

fn send_ctrl_v(target: HWND, written: u32) -> bool {
    // Tay còn giữ Shift của `Shift+Enter` hay Win của `Win+V` thì `Ctrl+V` thành tổ hợp khác, nên đợi nhả hết mới gửi.
    // SAFETY: Trả tiêu điểm về cửa sổ đích nếu cần, còn lại chỉ đọc trạng thái phím.
    let ready = unsafe {
        if GetForegroundWindow() != target {
            let _ = SetForegroundWindow(target);
        }
        (0..50).any(|i| {
            if i > 0 {
                thread::sleep(Duration::from_millis(15));
            }
            GetForegroundWindow() == target
                && [VK_SHIFT, VK_CONTROL, VK_MENU, VK_LWIN, VK_RWIN]
                    .iter()
                    .all(|k| GetAsyncKeyState(i32::from(k.0)) >= 0)
        })
    };
    if !ready {
        return false;
    }
    let key = |vk: VIRTUAL_KEY, flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, dwFlags: flags, ..Default::default() } },
    };
    let keys = [
        key(VK_CONTROL, Default::default()),
        key(VK_V, Default::default()),
        key(VK_V, KEYEVENTF_KEYUP),
        key(VK_CONTROL, KEYEVENTF_KEYUP),
    ];
    // SAFETY: Mảng `INPUT` 4 phần tử hợp lệ suốt lời gọi `SendInput`; gửi dở thì nhả các phím để không kẹt Ctrl.
    unsafe {
        if !same_clip(written, GetClipboardSequenceNumber()) {
            return false;
        }
        let n = SendInput(&keys, size_of::<INPUT>() as i32);
        if n == 4 {
            return true;
        }
        if n > 0 {
            let _ = SendInput(&keys[2..], size_of::<INPUT>() as i32);
        }
        false
    }
}

// ---- Luồng cửa sổ ẩn và đọc/ghi clipboard Windows ----

struct Formats {
    png: u32,
    exclude: u32,
    ignore: u32,
    history: u32,
}

struct Runner {
    rx: mpsc::Receiver<Cmd>,
    pin_path: PathBuf,
    emit: Emit,
    store: Store,
    pins_writable: bool,
    retry_until: std::time::Instant,
    dirty: bool,
    last_pin_disk: Option<Vec<u8>>,
    last_seq: Option<u32>,
    fmts: Formats,
}

thread_local! { static RUNNER: RefCell<Option<Runner>> = const { RefCell::new(None) }; }

impl Runner {
    fn retry(&mut self, closing: bool) -> bool {
        if !self.pins_writable {
            match load_pins(&self.pin_path, &mut self.store) {
                PinLoad::Ready { disk, .. } => self.last_pin_disk = disk,
                PinLoad::Blocked => {
                    if !closing && std::time::Instant::now() < self.retry_until { return false; }
                    if !self.dirty || self.store.pinned.is_empty() { return true; }
                    let Ok(path) = crate::files::separate_store(&self.pin_path, &self.emit) else { return false };
                    self.pin_path = path;
                    self.last_pin_disk = Some(vec![]);
                }
            }
            self.pins_writable = true;
        }
        if self.dirty {
            self.dirty = save_pins(&self.pin_path, &self.store, true, &mut self.last_pin_disk).is_err();
        }
        !self.dirty
    }
}

fn run_thread(rx: mpsc::Receiver<Cmd>, pin_path: PathBuf, emit: Emit, ready: mpsc::SyncSender<isize>) {
    let _com = ComGuard::init();
    let Some(hwnd) = create_clip_window() else {
        let _ = ready.send(0);
        return;
    };
    // SAFETY: Đăng ký 4 tên định dạng clipboard tĩnh chuẩn Windows.
    let fmts = unsafe {
        Formats {
            png: RegisterClipboardFormatW(w!("PNG")),
            exclude: RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing")),
            ignore: RegisterClipboardFormatW(w!("Clipboard Viewer Ignore")),
            history: RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory")),
        }
    };
    // SAFETY: Gắn nghe sự kiện clipboard cho cửa sổ ẩn của luồng này; gỡ trong `WM_DESTROY`.
    if unsafe { AddClipboardFormatListener(hwnd) }.is_err() {
        // SAFETY: Huỷ cửa sổ vừa tạo nếu không gắn nghe được.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        let _ = ready.send(0);
        return;
    }
    let mut store = Store::default();
    let (loaded, pins_writable, last_pin_disk) = match load_pins(&pin_path, &mut store) {
        PinLoad::Ready { loaded, disk } => (loaded, true, disk),
        PinLoad::Blocked => (0, false, None),
    };
    if !pins_writable {
        // SAFETY: Cửa sổ nhận tin còn sống trên luồng này.
        unsafe { SetTimer(Some(hwnd), 1, 2000, None); }
    }
    let initial = (loaded > 0).then(|| (emit.clone(), store.clips()));
    RUNNER.set(Some(Runner {
        rx,
        pin_path,
        emit,
        store,
        pins_writable,
        retry_until: std::time::Instant::now() + Duration::from_secs(30),
        dirty: false,
        last_pin_disk,
        last_seq: None,
        fmts,
    }));
    let _ = ready.send(hwnd.0 as isize);
    if let Some((emit, clips)) = initial {
        emit(Event::Clips(clips));
    }
    let mut msg = MSG::default();
    // SAFETY: Vòng lặp tin chuẩn của luồng cửa sổ ẩn.
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        // SAFETY: Xử lý tin vừa nhận cho cửa sổ của luồng này.
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    RUNNER.set(None);
}

fn create_clip_window() -> Option<HWND> {
    // SAFETY: Lấy handle module và đăng ký lớp cửa sổ tĩnh một lần.
    let hinst = unsafe { GetModuleHandleW(None).ok()?.into() };
    REGISTER_CLASS.call_once(|| {
        let wc = WNDCLASSW {
            lpfnWndProc: Some(clip_wnd_proc),
            hInstance: hinst,
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        // SAFETY: `CLASS_NAME` và `clip_wnd_proc` sống hết tiến trình.
        unsafe {
            let _ = RegisterClassW(&wc);
        }
    });
    // SAFETY: Tạo cửa sổ `HWND_MESSAGE` chỉ nhận tin, không hiện trên màn hình.
    unsafe {
        CreateWindowExW(
            Default::default(),
            CLASS_NAME,
            None,
            Default::default(),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(hinst),
            None,
        )
        .ok()
    }
}

unsafe extern "system" fn clip_wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_CLIPBOARDUPDATE => {
            let send = RUNNER.with_borrow_mut(|slot| {
                let r = slot.as_mut()?;
                // SAFETY: Chỉ đọc số thứ tự clipboard hiện tại.
                if r.last_seq == Some(unsafe { GetClipboardSequenceNumber() }) || written_by_ime() {
                    return None;
                }
                let (payload, thumb) = read_clipboard(hwnd, &r.fmts)?;
                r.store.ingest(payload, thumb, now_unix(), false).then(|| (r.emit.clone(), r.store.clips()))
            });
            if let Some((emit, clips)) = send {
                emit(Event::Clips(clips));
            }
            LRESULT(0)
        }
        WM_TIMER => {
            RUNNER.with_borrow_mut(|slot| {
                let Some(r) = slot.as_mut() else { return };
                let before = r.store.pinned.len();
                if r.retry(false) {
                    // SAFETY: Hẹn giờ thuộc cửa sổ đang xử lý tin.
                    unsafe { let _ = KillTimer(Some(hwnd), 1); }
                }
                if before != r.store.pinned.len() { (r.emit)(Event::Clips(r.store.clips())); }
            });
            LRESULT(0)
        }
        WM_CMD => {
            let (mut quit, mut events) = (false, Vec::<(Emit, Event)>::new());
            RUNNER.with_borrow_mut(|slot| {
                let Some(r) = slot.as_mut() else { return };
                let mut clips_dirty = false;
                let mut restore_undo = false;
                while let Ok(cmd) = r.rx.try_recv() {
                    match cmd {
                        Cmd::Copy(id) => {
                            if let Some(p) = r.store.payload(id)
                                && let Some(seq) = write_clipboard(hwnd, &r.fmts, &p)
                            {
                                r.last_seq = Some(seq);
                                if r.store.promote(id, now_unix()) {
                                    clips_dirty = true;
                                }
                            }
                        }
                        Cmd::Paste { id, plain, target } => {
                            if let Some(p) = r.store.payload_for_paste(id, plain)
                                && let Some(seq) = write_clipboard(hwnd, &r.fmts, &p)
                            {
                                r.last_seq = Some(seq);
                                if r.store.promote(id, now_unix()) {
                                    clips_dirty = true;
                                }
                                let target_hwnd = target.map(|h| HWND(h as *mut c_void));
                                // SAFETY: Kiểm tra handle cửa sổ đích còn hợp lệ trước khi tra quyền nâng cao.
                                let valid = target_hwnd
                                    .is_some_and(|h| !h.0.is_null() && unsafe { IsWindow(Some(h)).as_bool() });
                                let elev = valid && target_hwnd.is_some_and(is_window_elevated);
                                match decide_paste(valid, elev, is_self_elevated()) {
                                    PastePlan::SendCtrlV => {
                                        if let Some(h) = target_hwnd
                                            && !send_ctrl_v(h, seq)
                                        {
                                            events.push((r.emit.clone(), Event::Say(t!("Đã chép", "Copied").into())));
                                        }
                                    }
                                    PastePlan::AdminCopyOnly => {
                                        if let Some(h) = target_hwnd {
                                            // SAFETY: Chỉ trả tiêu điểm về cửa sổ đích, không gửi phím.
                                            unsafe { let _ = SetForegroundWindow(h); }
                                        }
                                        events.push((
                                            r.emit.clone(),
                                            Event::Say(t!("Đã chép, bấm Ctrl+V để dán", "Copied. Press Ctrl+V to paste").into()),
                                        ));
                                    }
                                    PastePlan::CopyOnly => {
                                        events.push((r.emit.clone(), Event::Say(t!("Đã chép", "Copied").into())));
                                    }
                                }
                            }
                        }
                        Cmd::AddPng(png) => {
                            if let Some((p, thumb)) = image_payload(ImageFmt::Png, png) {
                                clips_dirty |= r.store.ingest(p, Some(thumb), now_unix(), false);
                            }
                        }
                        Cmd::Pin(_) | Cmd::Move { .. } | Cmd::Drop(_) | Cmd::Undo => {
                            let dropping = matches!(cmd, Cmd::Drop(_) | Cmd::Undo);
                            // Giao diện đã đổi chỗ trước, nên luôn gửi lại thứ tự thật, kể cả khi không lưu được.
                            clips_dirty |= matches!(cmd, Cmd::Move { .. });
                            match r.store.edit_pin(cmd, |store| {
                                if r.pins_writable {
                                    save_pins(&r.pin_path, store, true, &mut r.last_pin_disk)
                                } else {
                                    r.dirty = !store.pinned.is_empty();
                                    // SAFETY: Cửa sổ còn sống, dùng lại cùng mã hẹn giờ.
                                    unsafe { SetTimer(Some(hwnd), 1, 2000, None); }
                                    Ok(())
                                }
                            }) {
                                Ok(changed) => clips_dirty |= changed,
                                Err(msg) => {
                                    // Giao diện đã bỏ dòng hoặc nút hoàn tác trước khi nhận kết quả.
                                    restore_undo |= dropping;
                                    events.push((r.emit.clone(), Event::Say(msg.into())));
                                }
                            }
                        }
                        Cmd::CommitDrop => r.store.commit_drop(),
                        Cmd::Read(id) => {
                            let body = r.store.body(id);
                            events.push((r.emit.clone(), Event::ClipBody(id, body)));
                        }
                        Cmd::ImageBytes(tx) => {
                            let bytes = r.store.recent.iter().chain(r.store.undo.iter().map(|d| &d.entry))
                                .filter(|e| e.payload.is_image()).map(|e| e.bytes).sum();
                            let _ = tx.send(bytes);
                        }
                        Cmd::Clear => {
                            if r.store.clear() {
                                clips_dirty = true;
                            }
                        }
                        Cmd::Quit => {
                            if r.dirty { r.retry(true); }
                            quit = true;
                        }
                    }
                }
                if restore_undo {
                    let line = r.store.undo.as_ref().map(|d| d.entry.clip.line.clone());
                    events.push((r.emit.clone(), Event::ClipUndoRestored(line)));
                }
                if clips_dirty || restore_undo {
                    events.insert(0, (r.emit.clone(), Event::Clips(r.store.clips())));
                }
            });
            for (emit, ev) in events {
                emit(ev);
            }
            if quit {
                // SAFETY: Huỷ cửa sổ do chính luồng này tạo.
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            // SAFETY: Gỡ bộ nghe clipboard và dừng vòng lặp tin của luồng này.
            unsafe {
                let _ = RemoveClipboardFormatListener(hwnd);
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        // SAFETY: Giao các tin khác cho Windows xử lý mặc định.
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

struct ClipGuard;
impl Drop for ClipGuard {
    fn drop(&mut self) {
        // SAFETY: Khớp 1-1 với `OpenClipboard` thành công trên cùng luồng.
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

fn open_clipboard(hwnd: HWND) -> Option<ClipGuard> {
    for i in 0..5 {
        // SAFETY: Mở clipboard gắn với cửa sổ ẩn của luồng này.
        if unsafe { OpenClipboard(Some(hwnd)) }.is_ok() {
            return Some(ClipGuard);
        }
        if i < 4 {
            thread::sleep(Duration::from_millis(30));
        }
    }
    None
}

fn read_global(fmt: u32, max: usize) -> Option<Vec<u8>> {
    // SAFETY: Clipboard đang mở; kiểm tra `GlobalSize` trước khi khoá để không chép khối quá lớn.
    unsafe {
        let g = HGLOBAL(GetClipboardData(fmt).ok()?.0);
        let size = GlobalSize(g);
        if size == 0 || size > max {
            return None;
        }
        let ptr = GlobalLock(g).cast::<u8>();
        if ptr.is_null() {
            return None;
        }
        let out = std::slice::from_raw_parts(ptr, size).to_vec();
        let _ = GlobalUnlock(g);
        Some(out)
    }
}

/// Bộ gõ tiếng Việt ở chế độ "dùng clipboard" chép từng chữ vừa gõ rồi trả lại nội dung cũ, không phải người dùng chép.
fn written_by_ime() -> bool {
    let mut pid = 0u32;
    // SAFETY: Chỉ hỏi cửa sổ đang giữ clipboard và PID của nó.
    unsafe {
        let Ok(owner) = GetClipboardOwner() else { return false };
        GetWindowThreadProcessId(owner, Some(&mut pid));
    }
    pid != 0
        && crate::apps::query_exe_and_start(pid)
            .and_then(|(exe, _)| Some(Path::new(&exe).file_name()?.to_string_lossy().to_lowercase()))
            .is_some_and(|name| pilune_core::data::is_vietnamese_ime(&name))
}

fn read_clipboard(hwnd: HWND, fmts: &Formats) -> Option<(Payload, Option<Pic>)> {
    let guard = open_clipboard(hwnd)?;
    // SAFETY: Clipboard đang mở trên luồng này; kiểm tra định dạng riêng tư trước khi đọc nội dung.
    let (ex, ig, hist) = unsafe {
        let ex = fmts.exclude != 0 && IsClipboardFormatAvailable(fmts.exclude).is_ok();
        let ig = fmts.ignore != 0 && IsClipboardFormatAvailable(fmts.ignore).is_ok();
        let hist = (fmts.history != 0 && IsClipboardFormatAvailable(fmts.history).is_ok())
            .then(|| read_global(fmts.history, 16))
            .flatten()
            .and_then(|b| (b.len() >= 4).then(|| u32::from_le_bytes([b[0], b[1], b[2], b[3]])));
        (ex, ig, hist)
    };
    if is_private_clip(ex, ig, hist) {
        return None;
    }
    // SAFETY: Clipboard đang mở trên luồng này.
    if unsafe { IsClipboardFormatAvailable(u32::from(CF_HDROP.0)) }.is_ok() {
        return read_hdrop().map(|paths| (Payload::Files(paths), None));
    }
    // Chữ trước ảnh: Excel, Word chép ô hay đoạn văn kèm cả một bức ảnh chụp chính chữ đó.
    // SAFETY: Clipboard đang mở trên luồng này.
    if unsafe { IsClipboardFormatAvailable(u32::from(CF_UNICODETEXT.0)) }.is_ok()
        && let Some(bytes) = read_global(u32::from(CF_UNICODETEXT.0), MAX_ITEM_BYTES * 2 + 2)
    {
        let u16s: Vec<_> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_le_bytes(c))
            .take_while(|&c| c != 0)
            .collect();
        let text = String::from_utf16_lossy(&u16s);
        if text.len() <= MAX_ITEM_BYTES && !text.trim().is_empty() {
            return Some((Payload::Text(text), None));
        }
    }
    for (id, kind) in [
        (fmts.png, ImageFmt::Png),
        (u32::from(CF_DIBV5.0), ImageFmt::DibV5),
        (u32::from(CF_DIB.0), ImageFmt::Dib),
    ] {
        if id != 0
            // SAFETY: Clipboard đang mở trên luồng này.
            && unsafe { IsClipboardFormatAvailable(id) }.is_ok()
            && let Some(raw) = read_global(id, MAX_IMAGE_BYTES)
        {
            // Trả clipboard trước khi giải mã, ảnh lớn mất cả trăm mili giây.
            drop(guard);
            return image_payload(kind, raw).map(|(p, thumb)| (p, Some(thumb)));
        }
    }
    None
}

fn image_payload(fmt: ImageFmt, mut raw: Vec<u8>) -> Option<(Payload, Pic)> {
    if fmt == ImageFmt::Png {
        raw.truncate(png_len(&raw));
    }
    let (w, h, thumb) = decode_image(fmt, &raw)?;
    Some((Payload::Image { fmt, w, h, raw }, thumb))
}

/// Độ dài thật của PNG. `GlobalSize` có thể làm tròn lên, phần thừa khiến cùng một ảnh thành hai mục.
fn png_len(raw: &[u8]) -> usize {
    let mut at = 8usize;
    while let Some(head) = raw.get(at..at.saturating_add(8)) {
        let len = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
        let Some(end) = at.checked_add(12).and_then(|n| n.checked_add(len)).filter(|n| *n <= raw.len()) else { break };
        if &head[4..] == b"IEND" {
            return end;
        }
        at = end;
    }
    raw.len()
}

fn read_hdrop() -> Option<Vec<String>> {
    // SAFETY: Clipboard đang mở; chỉ đọc handle `CF_HDROP` không giải phóng và đếm số file.
    let (hdrop, count) = unsafe {
        let h = HDROP(GetClipboardData(u32::from(CF_HDROP.0)).ok()?.0);
        (h, DragQueryFileW(h, u32::MAX, None))
    };
    if count == 0 {
        return None;
    }
    let (mut paths, mut buf, mut total) = (Vec::with_capacity(count.min(256) as usize), Vec::new(), 0usize);
    for i in 0..count {
        // SAFETY: Đọc độ dài đường dẫn file thứ `i` rồi chép vào `buf` đủ chỗ kể cả NUL.
        let got = unsafe {
            let len = DragQueryFileW(hdrop, i, None) as usize;
            if len == 0 {
                continue;
            }
            buf.resize(len + 1, 0);
            DragQueryFileW(hdrop, i, Some(&mut buf)) as usize
        };
        let path = String::from_utf16_lossy(&buf[..got]);
        total = total.saturating_add(path.len());
        if total > MAX_ITEM_BYTES {
            return None;
        }
        paths.push(path);
    }
    (!paths.is_empty()).then_some(paths)
}

/// Cỡ thật của ảnh và hình nhỏ. WIC thu nhỏ ngay lúc giải mã, vì ảnh PNG vài trăm KB có thể bung ra cả GB.
fn decode_image(fmt: ImageFmt, raw: &[u8]) -> Option<(u32, u32, Pic)> {
    image_at(fmt, raw, THUMB_SIDE).filter(|(w, h, _)| *w >= 3 && *h >= 3)
}

fn image_at(fmt: ImageFmt, raw: &[u8], side: u32) -> Option<(u32, u32, Pic)> {
    let owned_bmp;
    let data = match fmt {
        ImageFmt::Png => raw,
        ImageFmt::DibV5 | ImageFmt::Dib => {
            owned_bmp = dib_to_bmp(raw)?;
            &owned_bmp
        }
    };
    // SAFETY: COM đã khởi tạo qua `ComGuard`; WIC giải mã ảnh trong bộ nhớ sang 32bppPBGRA.
    unsafe {
        let factory: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let stream = SHCreateMemStream(Some(data))?;
        let frame = factory
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnLoad)
            .ok()?
            .GetFrame(0)
            .ok()?;
        let (mut w, mut h) = (0u32, 0u32);
        frame.GetSize(&mut w, &mut h).ok()?;
        if w == 0 || h == 0 {
            return None;
        }
        let long = w.max(h).max(side);
        let fit = |v: u32| ((u64::from(v) * u64::from(side) / u64::from(long)) as u32).max(1);
        let (tw, th) = (fit(w), fit(h));
        let scaler = factory.CreateBitmapScaler().ok()?;
        scaler.Initialize(&frame, tw, th, WICBitmapInterpolationModeFant).ok()?;
        let conv = factory.CreateFormatConverter().ok()?;
        conv.Initialize(
            &scaler,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )
        .ok()?;
        let mut px = vec![0u8; (tw * th * 4) as usize];
        conv.CopyPixels(std::ptr::null(), tw * 4, &mut px).ok()?;
        Some((w, h, Pic(Arc::new(Bitmap { w: tw, h: th, px }))))
    }
}

fn dib_to_bmp(dib: &[u8]) -> Option<Vec<u8>> {
    if dib.len() < 40 {
        return None;
    }
    let bi_size = u32::from_le_bytes([dib[0], dib[1], dib[2], dib[3]]);
    if bi_size < 40 || bi_size as usize > dib.len() {
        return None;
    }
    let (bpp, comp, clr) = (
        u16::from_le_bytes([dib[14], dib[15]]),
        u32::from_le_bytes([dib[16], dib[17], dib[18], dib[19]]),
        u32::from_le_bytes([dib[32], dib[33], dib[34], dib[35]]),
    );
    let pal = if clr > 0 {
        clr.checked_mul(4)?
    } else if bpp <= 8 {
        (1u32 << bpp).checked_mul(4)?
    } else {
        0
    };
    let hdr = size_of::<BITMAPFILEHEADER>() as u32;
    let off = hdr
        .checked_add(bi_size)?
        .checked_add(pal)?
        .checked_add(if bi_size == 40 && comp == BI_BITFIELDS.0 { 12 } else { 0 })?;
    let total = hdr.checked_add(u32::try_from(dib.len()).ok()?)?;
    let mut bmp = Vec::with_capacity(total as usize);
    for part in [
        &0x4D42_u16.to_le_bytes()[..],
        &total.to_le_bytes(),
        &0u32.to_le_bytes(),
        &off.to_le_bytes(),
        dib,
    ] {
        bmp.extend_from_slice(part);
    }
    Some(bmp)
}

fn terminal_formats() -> Formats {
    // SAFETY: Tên tĩnh kết thúc NUL. Người dùng chủ động dán, không ghi lịch sử.
    Formats { png: unsafe { RegisterClipboardFormatW(w!("PNG")) }, exclude: 0, ignore: 0, history: 0 }
}

pub fn terminal_copy(hwnd: HWND, text: String) -> bool {
    write_clipboard(hwnd, &terminal_formats(), &Payload::Text(text)).is_some()
}

pub fn terminal_paste(hwnd: HWND) -> Option<String> {
    match read_clipboard(hwnd, &terminal_formats())?.0 {
        Payload::Text(s) => Some(s),
        Payload::Files(paths) => Some(paths.join(" ")),
        Payload::Image { fmt, w, h, raw } => {
            if w.checked_mul(h)? > 32_000_000 {
                return None;
            }
            let (_, _, pic) = image_at(fmt, &raw, w.max(h))?;
            let data = crate::icons::encode_png_wic(&pic.0).ok()?;
            let dir = std::env::temp_dir().join("Tasba");
            fs::create_dir_all(&dir).ok()?;
            let stamp = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_nanos();
            let path = dir.join(format!("paste-{stamp}.png"));
            let mut file = fs::File::create_new(&path).ok()?;
            std::io::Write::write_all(&mut file, &data).ok()?;
            Some(path.to_string_lossy().into_owned())
        }
    }
}

struct OwnedGlobal(Option<HGLOBAL>);

impl Drop for OwnedGlobal {
    fn drop(&mut self) {
        if let Some(block) = self.0.take() {
            // SAFETY: Khối `HGLOBAL` vẫn thuộc quyền sở hữu của ta vì chưa giao cho `SetClipboardData`.
            unsafe {
                let _ = GlobalFree(Some(block));
            }
        }
    }
}

fn alloc_global(bytes: &[u8]) -> Option<OwnedGlobal> {
    // SAFETY: Cấp khối `GMEM_MOVEABLE` đúng `bytes.len()`, sao chép và mở khoá; nếu lỗi thì `OwnedGlobal` tự giải phóng.
    unsafe {
        let block = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).ok()?;
        let owned = OwnedGlobal(Some(block));
        let dst = GlobalLock(block).cast::<u8>();
        if dst.is_null() {
            return None;
        }
        dst.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
        let _ = GlobalUnlock(block);
        Some(owned)
    }
}

fn prepare_clipboard_payload(fmts: &Formats, payload: &Payload) -> Option<(u32, OwnedGlobal)> {
    match payload {
        Payload::Text(s) => {
            let bytes: Vec<u8> = s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
            Some((u32::from(CF_UNICODETEXT.0), alloc_global(&bytes)?))
        }
        Payload::Image { fmt, raw, .. } => {
            let id = match fmt {
                ImageFmt::Png => fmts.png,
                ImageFmt::DibV5 => u32::from(CF_DIBV5.0),
                ImageFmt::Dib => u32::from(CF_DIB.0),
            };
            if id == 0 {
                return None;
            }
            Some((id, alloc_global(raw)?))
        }
        Payload::Files(paths) => {
            let hdr = DROPFILES {
                pFiles: size_of::<DROPFILES>() as u32,
                pt: POINT::default(),
                fNC: BOOL(0),
                fWide: BOOL(1),
            };
            let mut bytes = Vec::with_capacity(size_of::<DROPFILES>() + paths.len() * 64);
            // SAFETY: `DROPFILES` là struct POD đóng gói 1 byte không chứa padding chưa khởi tạo.
            bytes.extend_from_slice(unsafe {
                std::slice::from_raw_parts((&raw const hdr).cast::<u8>(), size_of::<DROPFILES>())
            });
            for p in paths {
                bytes.extend(p.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
            }
            bytes.extend_from_slice(&0u16.to_le_bytes());
            Some((u32::from(CF_HDROP.0), alloc_global(&bytes)?))
        }
    }
}

/// Chỉ sao lưu các định dạng HGLOBAL chuẩn/an toàn (tránh handle GDI hay render trễ) để khôi phục khi ghi thất bại.
fn snapshot_safe_clipboard_formats() -> Option<Vec<(u32, OwnedGlobal)>> {
    const MAX_BACKUP_BYTES: usize = 16 * 1024 * 1024;
    let allowed = [CF_UNICODETEXT, CF_TEXT, CF_OEMTEXT, CF_LOCALE, CF_HDROP, CF_DIBV5, CF_DIB];
    // SAFETY: Luồng gọi giữ clipboard mở trong suốt lúc chụp và phục hồi.
    let count = usize::try_from(unsafe { CountClipboardFormats() }).ok()?;
    let mut saved = Vec::new();
    let mut used = 0usize;
    let mut fmt = 0u32;
    let mut bitmap = false;
    for _ in 0..count {
        // SAFETY: Liệt kê khi clipboard đang mở.
        fmt = unsafe { EnumClipboardFormats(fmt) };
        if fmt == u32::from(CF_BITMAP.0) {
            bitmap = true;
            continue;
        }
        // Định dạng đăng ký (kể cả RTF) dùng HGLOBAL. Không suy đoán các loại handle khác.
        if fmt < 0xc000 && !allowed.iter().any(|f| u32::from(f.0) == fmt) {
            return None;
        }
        // SAFETY: Chỉ đọc HGLOBAL của Windows trong lúc khoá, luôn mở khoá trước khi trả lỗi.
        unsafe {
            let global = HGLOBAL(GetClipboardData(fmt).ok()?.0);
            let len = GlobalSize(global);
            used = used.checked_add(len)?;
            if len == 0 || used > MAX_BACKUP_BYTES { return None; }
            let ptr = GlobalLock(global).cast::<u8>();
            if ptr.is_null() { return None; }
            let copy = alloc_global(std::slice::from_raw_parts(ptr, len));
            let _ = GlobalUnlock(global);
            saved.push((fmt, copy?));
        }
    }
    if bitmap && !saved.iter().any(|(f, _)| *f == u32::from(CF_DIB.0) || *f == u32::from(CF_DIBV5.0)) {
        return None;
    }
    Some(saved)
}

fn restore_clipboard_formats(saved: Vec<(u32, OwnedGlobal)>) {
    for (fmt, mut block) in saved {
        if let Some(raw) = block.0 {
            // SAFETY: Chuyển quyền sở hữu khối đã chuẩn bị cho Windows khi ghi thành công.
            if unsafe { SetClipboardData(fmt, Some(HANDLE(raw.0))) }.is_ok() {
                block.0 = None;
            }
        }
    }
}

fn write_clipboard_with<F>(hwnd: HWND, fmts: &Formats, payload: &Payload, set_data: F) -> Option<u32>
where
    F: FnOnce(u32, HGLOBAL) -> bool,
{
    // Chuẩn bị xong toàn bộ dữ liệu và khối nhớ trước khi đụng vào clipboard hiện tại.
    let (format, mut block) = prepare_clipboard_payload(fmts, payload)?;
    let guard = open_clipboard(hwnd)?;
    let backup = snapshot_safe_clipboard_formats()?;
    // SAFETY: Clipboard đang mở trên luồng này.
    unsafe { EmptyClipboard() }.ok()?;
    let raw = block.0?;
    let written = if set_data(format, raw) {
        block.0 = None;
        true
    } else {
        drop(block);
        restore_clipboard_formats(backup);
        false
    };
    // Lúc đóng, Windows tự thêm các định dạng đi kèm và số thứ tự tăng theo, nên phải đóng rồi mới đọc.
    drop(guard);
    // SAFETY: Chỉ đọc. Đọc số trước rồi mới xem chủ: vẫn là cửa sổ này thì số vừa đọc đúng là của lần ghi này.
    written.then(|| unsafe {
        let seq = GetClipboardSequenceNumber();
        if GetClipboardOwner().is_ok_and(|owner| owner == hwnd) { seq } else { 0 }
    })
}

/// Trả về số thứ tự clipboard của lần ghi này, hoặc 0 khi ghi xong đã có app khác chép đè.
fn write_clipboard(hwnd: HWND, fmts: &Formats, payload: &Payload) -> Option<u32> {
    // Paint và nhiều app chat không đọc `"PNG"`, nên ảnh PNG đặt kèm bản `CF_DIB`.
    let mut dib = match payload {
        Payload::Image { fmt: ImageFmt::Png, raw, .. } => {
            crate::snap::decode_png(raw).ok().and_then(|bmp| alloc_global(&crate::snap::dib_bytes(&bmp)))
        }
        _ => None,
    };
    write_clipboard_with(hwnd, fmts, payload, |format, raw| {
        // SAFETY: Clipboard đang mở sau `EmptyClipboard`; các khối là `HGLOBAL` hợp lệ của `GMEM_MOVEABLE`, đặt được thì thuộc về Windows.
        unsafe {
            if SetClipboardData(format, Some(HANDLE(raw.0))).is_err() {
                return false;
            }
            if let Some(block) = &mut dib
                && let Some(h) = block.0
                && SetClipboardData(u32::from(CF_DIB.0), Some(HANDLE(h.0))).is_ok()
            {
                block.0 = None;
            }
        }
        true
    })
}

fn now_unix() -> Unix {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as Unix
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use windows::Win32::System::StationsAndDesktops::{CreateDesktopW, CreateWindowStationW, SetProcessWindowStation, SetThreadDesktop};

    static SEQ: AtomicU64 = AtomicU64::new(0);
    /// Trạm không tên được Windows đặt tên theo phiên đăng nhập, nên hai tiến trình con chạy cùng lúc sẽ chung một clipboard.
    static STATION: std::sync::Mutex<()> = std::sync::Mutex::new(());

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("pilune-clips-{}-{tag}-{n}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Chạy trong tiến trình con có trạm cửa sổ riêng, vì mỗi trạm có một clipboard: không đụng clipboard đang dùng.
    #[test]
    fn a_written_clip_can_be_pasted_until_someone_else_copies() {
        const CHILD: &str = "PILUNE_TEST_CLIPBOARD";
        if std::env::var_os(CHILD).is_none() {
            let name = "clips::tests::a_written_clip_can_be_pasted_until_someone_else_copies";
            let _turn = STATION.lock().unwrap_or_else(|e| e.into_inner());
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", name, "--test-threads=1", "--nocapture"])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            return;
        }
        // SAFETY: Tiến trình con này chỉ chạy đúng một test, trạm và desktop riêng của nó mất theo khi nó thoát.
        unsafe {
            let station = CreateWindowStationW(None, 0, 0x37f, None).unwrap();
            SetProcessWindowStation(station).unwrap();
            let desktop = CreateDesktopW(w!("PiluneCheck"), None, None, Default::default(), 0x1ff, None).unwrap();
            SetThreadDesktop(desktop).unwrap();
        }
        let hwnd = create_clip_window().unwrap();
        // SAFETY: Chỉ đọc số thứ tự.
        let now = || unsafe { GetClipboardSequenceNumber() };
        for payload in [Payload::Text("chữ có dấu".into()), Payload::Files(vec![r"C:\a.txt".into()])] {
            let seq = write_clipboard(hwnd, &terminal_formats(), &payload).unwrap();
            assert!(same_clip(seq, now()), "ghi xong mà số đã khác thì không bao giờ dán được");
            assert!(write_clipboard(hwnd, &terminal_formats(), &Payload::Text("khác".into())).is_some());
            assert!(!same_clip(seq, now()));
        }
        // Ảnh chụp dán được cả ở app chỉ đọc `CF_DIB`, và vẫn là đúng một ảnh khi đọc lại.
        let _com = ComGuard::init();
        let png = crate::snap::encode_png(&Bitmap { w: 8, h: 4, px: vec![255; 8 * 4 * 4] }).unwrap();
        let (payload, _) = image_payload(ImageFmt::Png, png).unwrap();
        assert!(write_clipboard(hwnd, &terminal_formats(), &payload).is_some());
        // SAFETY: Chỉ hỏi định dạng đang có.
        assert!(unsafe { IsClipboardFormatAvailable(u32::from(CF_DIB.0)) }.is_ok());
        assert_eq!(read_clipboard(hwnd, &terminal_formats()).map(|(p, _)| p), Some(payload));
    }

    #[test]
    fn paste_requires_same_sequence() {
        assert!(same_clip(17, 17));
        assert!(!same_clip(17, 18));
        assert!(!same_clip(0, 0));
    }

    #[test]
    fn failed_pin_writes_keep_store_and_undo() {
        let mut store = Store::default();
        store.push(Payload::Text("a".into()), None, 1);
        let id = store.clips()[0].id;
        let fail = |_: &Store| Err(std::io::Error::other("lỗi"));
        assert!(store.edit_pin(Cmd::Pin(id), fail).is_err());
        assert!(!store.clips()[0].pinned);
        store.toggle_pin(id).unwrap();
        store.push(Payload::Text("b".into()), None, 2);
        let other = store.clips()[0].id;
        store.remove(other);
        for cmd in [Cmd::Pin(id), Cmd::Drop(id)] {
            assert!(store.edit_pin(cmd, fail).is_err());
            assert!(store.clips()[0].pinned);
            assert_eq!(store.undo.as_ref().unwrap().entry.clip.id, other);
        }
        store.remove(id);
        assert!(store.edit_pin(Cmd::Undo, fail).is_err());
        assert!(store.clips().is_empty());
        assert_eq!(store.undo_remove(), Some(true));
    }

    #[test]
    fn moving_a_pin_is_saved_and_undone_when_saving_fails() {
        let tmp = TempDir::new("move");
        let path = tmp.0.join(PIN_FILE);
        let mut store = Store::default();
        for text in ["a", "b", "c", "chưa ghim"] {
            store.push(Payload::Text(text.into()), None, 1);
            if text.len() == 1 {
                let id = store.recent[0].clip.id;
                store.toggle_pin(id).unwrap();
            }
        }
        let lines = |s: &Store| s.clips().into_iter().map(|c| c.line).collect::<Vec<_>>();
        let id = |s: &Store, line: &str| s.clips().into_iter().find(|c| c.line == line).unwrap().id;
        let mut disk = None;
        save_pins(&path, &store, true, &mut disk).unwrap();

        let a = id(&store, "a");
        assert_eq!(store.edit_pin(Cmd::Move { id: a, to: 1 }, |s| save_pins(&path, s, true, &mut disk)), Ok(true));
        assert_eq!(lines(&store), ["chưa ghim", "b", "a", "c"]);
        // Vị trí quá cuối thì dừng ở cuối nhóm ghim, không lẫn vào mục chưa ghim.
        assert_eq!(store.edit_pin(Cmd::Move { id: a, to: 99 }, |s| save_pins(&path, s, true, &mut disk)), Ok(true));
        assert_eq!(lines(&store), ["chưa ghim", "b", "c", "a"]);
        let mut reopened = Store::default();
        assert!(matches!(load_pins(&path, &mut reopened), PinLoad::Ready { loaded: 3, .. }));
        assert_eq!(lines(&reopened), ["b", "c", "a"]);

        // Không đổi chỗ, mục chưa ghim, hoặc mã lạ thì không ghi file.
        let never = |_: &Store| -> std::io::Result<()> { panic!("không được ghi") };
        let loose = id(&store, "chưa ghim");
        for (id, to) in [(a, 2), (loose, 0), (9_999, 0)] {
            assert_eq!(store.edit_pin(Cmd::Move { id, to }, never), Ok(false));
        }
        assert!(store.edit_pin(Cmd::Move { id: a, to: 0 }, |_| Err(std::io::Error::other("lỗi"))).is_err());
        assert_eq!(lines(&store), ["chưa ghim", "b", "c", "a"]);
    }

    #[test]
    fn a_saved_and_copied_capture_is_one_newest_item() {
        let _com = ComGuard::init();
        let shot = |seed: u8| {
            let px = (0..64 * 48 * 4).map(|i| if i % 4 == 3 { 255 } else { (i as u8).wrapping_mul(seed) }).collect();
            crate::snap::encode_png(&Bitmap { w: 64, h: 48, px }).unwrap()
        };
        let mut store = Store::default();
        let mut add = |raw: Vec<u8>, at| {
            let (p, thumb) = image_payload(ImageFmt::Png, raw).unwrap();
            store.ingest(p, Some(thumb), at, false)
        };
        assert!(add(shot(3), 1));
        assert!(add(shot(7), 2));
        // Cùng ảnh đó đọc lại từ clipboard, khối nhớ dài hơn PNG vài byte.
        let mut padded = shot(3);
        padded.extend([0; 5]);
        assert!(add(padded, 3));
        let list = store.clips();
        assert_eq!(list.iter().map(|c| (&c.kind, c.at)).collect::<Vec<_>>(), [
            (&ClipKind::Image(64, 48), 3),
            (&ClipKind::Image(64, 48), 2),
        ]);
        assert!(list.iter().all(|c| c.thumb.is_some()));
        assert_eq!((png_len(b""), png_len(&[0; 40])), (0, 40));
        assert!(image_payload(ImageFmt::Png, vec![1, 2, 3]).is_none());
    }

    #[test]
    fn enforces_unpinned_limits_and_dedup() {
        let mut store = Store::default();
        for i in 1..=35_u32 {
            assert!(store.push(Payload::Text(format!("mục {i}")), None, i64::from(i)));
        }
        let list = store.clips();
        assert_eq!((list.len(), list[0].line.as_str(), list[29].line.as_str()), (30, "mục 35", "mục 6"));
        let old_id = list[5].id;
        assert!(store.push(Payload::Text("mục 30".into()), None, 100));
        let list2 = store.clips();
        assert_eq!((list2.len(), list2[0].id, list2[0].line.as_str()), (30, old_id, "mục 30"));
        assert!(store.remove(old_id).is_some() && store.clips().len() == 29 && store.clear() && store.clips().is_empty());

        let mut big = Store::default();
        assert!(!big.push(Payload::Text("a".repeat(MAX_ITEM_BYTES + 1)), None, 1) && big.clips().is_empty());
        let chunk = 7 * 1024 * 1024;
        for (k, c) in [(1, 'a'), (2, 'b'), (3, 'c')] {
            assert!(big.push(Payload::Text(format!("{k}{}", c.to_string().repeat(chunk - 1))), None, k));
        }
        assert!(big.clips().len() == 2 && big.non_image_recent_bytes() <= MAX_TOTAL_BYTES);
    }

    #[test]
    fn private_clips_are_never_stored_pinned_or_written_to_disk() {
        let tmp = TempDir::new("private");
        let path = tmp.0.join(PIN_FILE);
        assert!(is_private_clip(true, false, None));
        assert!(is_private_clip(false, true, None));
        assert!(is_private_clip(false, false, Some(0)));
        assert!(!is_private_clip(false, false, Some(1)) && !is_private_clip(false, false, None));

        let mut store = Store::default();
        let secret = "secret-password-998877";
        for (ex, ig, hist) in [(true, false, None), (false, true, None), (false, false, Some(0))] {
            let priv_flag = is_private_clip(ex, ig, hist);
            assert!(!store.ingest(Payload::Text(secret.into()), None, 10, priv_flag));
        }
        assert!(store.clips().is_empty());
        assert!(store.toggle_pin(1).is_err());
        let mut disk = None;
        save_pins(&path, &store, true, &mut disk).unwrap();
        assert!(!path.exists(), "mục riêng tư không bao giờ được ghi ra đĩa");

        // Ngay cả khi có mục thường được ghim, nội dung riêng tư không xuất hiện trong file đĩa.
        assert!(store.ingest(Payload::Text("ghi chú công khai".into()), None, 11, false));
        let id = store.clips()[0].id;
        assert_eq!(store.toggle_pin(id), Ok(true));
        assert!(!store.ingest(Payload::Text(secret.into()), None, 12, true));
        save_pins(&path, &store, true, &mut disk).unwrap();
        let mut reloaded = Store::default();
        assert!(matches!(load_pins(&path, &mut reloaded), PinLoad::Ready { loaded: 1, .. }));
        assert!(!reloaded.clips().iter().any(|c| c.line.contains(secret)));
    }

    #[test]
    fn pins_persist_encrypted_across_restart_keep_position_and_cap_at_50() {
        let tmp = TempDir::new("pins");
        let path = tmp.0.join(PIN_FILE);
        let mut store = Store::default();
        assert!(store.push(Payload::Text("Đoạn tiếng Việt có dấu".into()), None, 10));
        assert!(store.push(Payload::Text(r#"{"khoá": "giá trị"}"#.into()), None, 20));
        assert!(store.push(Payload::Text("Chỉ nằm trong RAM".into()), None, 30));
        assert!(store.push(Payload::Image { fmt: ImageFmt::Png, w: 100, h: 100, raw: vec![1, 2, 3] }, None, 40));
        assert!(store.push(Payload::Files(vec![r"D:\code\a.rs".into()]), None, 50));

        let by_line = |s: &Store, needle: &str| s.clips().into_iter().find(|c| c.line.contains(needle)).unwrap().id;
        let id_vi = by_line(&store, "tiếng Việt");
        let id_json = by_line(&store, "khoá");
        let id_img = by_line(&store, "Ảnh");
        let id_file = by_line(&store, "a.rs");

        // Ảnh và file không ghim được.
        assert!(store.toggle_pin(id_img).is_err());
        assert!(store.toggle_pin(id_file).is_err());
        assert_eq!(store.toggle_pin(id_vi), Ok(true));
        assert_eq!(store.toggle_pin(id_json), Ok(true));

        // Mục đã ghim không đổi chỗ khi có mục mới hoặc khi chép lại chính nó.
        let before_pins: Vec<u32> = store.clips().iter().filter(|c| c.pinned).map(|c| c.id).collect();
        assert_eq!(before_pins, [id_vi, id_json]);
        assert!(store.push(Payload::Text("Mục mới sau cùng".into()), None, 60));
        assert!(store.push(Payload::Text("Đoạn tiếng Việt có dấu".into()), None, 65));
        assert!(!store.promote(id_json, 70));
        let after = store.clips();
        assert_eq!((after[4].id, after[5].id), (id_vi, id_json));
        assert_eq!(after[0].line, "Mục mới sau cùng");

        // Lưu ra đĩa bằng DPAPI: file không chứa chữ trơn, mở lại chỉ giữ đúng 2 mục đã ghim.
        let mut disk_snap = None;
        save_pins(&path, &store, true, &mut disk_snap).unwrap();
        let disk = fs::read(&path).unwrap();
        assert!(!disk.windows("Đoạn tiếng Việt".len()).any(|w| w == "Đoạn tiếng Việt".as_bytes()));
        assert!(!disk.windows("RAM".len()).any(|w| w == b"RAM"));

        let mut reopened = Store::default();
        assert!(matches!(load_pins(&path, &mut reopened), PinLoad::Ready { loaded: 2, .. }));
        let list = reopened.clips();
        assert_eq!(list.len(), 2);
        assert!(list.iter().all(|c| c.pinned));
        assert_eq!((&list[0].kind, list[0].line.as_str()), (&ClipKind::Text, "Đoạn tiếng Việt có dấu"));
        assert_eq!((&list[1].kind, list[1].line.as_str()), (&ClipKind::Json, r#"{"khoá": "giá trị"}"#));

        // Giới hạn tối đa 50 mục ghim.
        for i in 0..55 {
            assert!(reopened.push(Payload::Text(format!("pin-{i}")), None, 100 + i));
            let id = reopened.clips().iter().find(|c| c.line == format!("pin-{i}")).unwrap().id;
            let res = reopened.toggle_pin(id);
            if i < 48 {
                assert_eq!(res, Ok(true));
            } else {
                assert!(res.is_err(), "vượt 50 mục ghim phải bị chặn ở i={i}");
            }
        }
        assert_eq!(reopened.pinned.len(), MAX_PINNED);
    }

    #[test]
    fn corrupted_pin_file_loads_cleanly_without_panic() {
        let tmp = TempDir::new("corrupt");
        let path = tmp.0.join(PIN_FILE);

        // File rác ngẫu nhiên: chặn ghi, không xoá bản gốc.
        fs::write(&path, b"not-dpapi-garbage-1234567890").unwrap();
        let mut s = Store::default();
        assert!(matches!(load_pins(&path, &mut s), PinLoad::Blocked));
        assert!(s.clips().is_empty());
        assert!(path.exists());

        // File rỗng: chặn ghi.
        fs::write(&path, b"").unwrap();
        assert!(matches!(load_pins(&path, &mut s), PinLoad::Blocked));

        // File DPAPI hợp lệ nhưng bên trong là JSON hỏng: cách ly sang tên .broken rồi mới cho ghi mới.
        let bad_json = dpapi_protect(b"{json hong").unwrap();
        fs::write(&path, &bad_json).unwrap();
        assert!(matches!(load_pins(&path, &mut s), PinLoad::Ready { loaded: 0, disk: None }));
        assert!(s.clips().is_empty());
        assert!(!path.exists());

        // File DPAPI bị cắt dở: chặn ghi.
        fs::write(&path, &bad_json[..bad_json.len() / 2]).unwrap();
        assert!(matches!(load_pins(&path, &mut s), PinLoad::Blocked));
    }

    #[test]
    fn keeps_as_many_screenshots_as_windows() {
        // Windows giữ 25 mục; ảnh chụp 2560x1440 chưa nén nặng khoảng 14 MB mỗi tấm.
        let mut store = Store::default();
        let len = 2560 * 1440 * 4 + 124;
        for i in 1..=25_u8 {
            let raw = vec![i; len];
            assert!(store.push(Payload::Image { fmt: ImageFmt::DibV5, w: 2560, h: 1440, raw }, None, i64::from(i)));
        }
        assert_eq!(store.recent.len(), 25);
    }

    #[test]
    fn enforces_total_image_memory_limit_evicting_oldest_unpinned_first() {
        let mut store = Store::default();
        assert!(store.push(Payload::Text("Ghim giữ nguyên".into()), None, 1));
        let pin_id = store.clips()[0].id;
        assert_eq!(store.toggle_pin(pin_id), Ok(true));

        let thirty_mb = 30 * 1024 * 1024;
        for i in 1..=14_u32 {
            let raw = vec![i as u8; thirty_mb];
            assert!(store.push(Payload::Image { fmt: ImageFmt::Png, w: 1920, h: 1080, raw }, None, i64::from(i + 10)));
        }
        assert!(store.image_bytes() <= MAX_IMAGES_TOTAL_BYTES, "tổng ảnh {} > 384 MB", store.image_bytes());
        let imgs: Vec<u8> = store
            .recent
            .iter()
            .filter_map(|e| match &e.payload {
                Payload::Image { raw, .. } => Some(raw[0]),
                _ => None,
            })
            .collect();
        // 14 ảnh x 30 MB: còn 12 ảnh mới nhất, 2 ảnh cũ nhất (1, 2) đã bị bỏ.
        assert_eq!(imgs, (3..=14).rev().collect::<Vec<u8>>());
        assert!(store.pinned.iter().any(|e| e.clip.id == pin_id));

        // Một ảnh vượt 32 MB bị từ chối.
        assert!(!store.push(
            Payload::Image { fmt: ImageFmt::Png, w: 4000, h: 4000, raw: vec![9; MAX_IMAGE_BYTES + 1] },
            None,
            99,
        ));
    }

    #[test]
    fn undo_restores_deleted_item_and_preview_caps_text_at_200kb_utf8_safe() {
        let mut store = Store::default();
        assert!(store.push(Payload::Text("một".into()), None, 1));
        assert!(store.push(Payload::Text("two".into()), None, 2));
        let id_two = store.clips()[0].id;
        assert_eq!(store.remove(id_two), Some(false));
        assert_eq!(store.clips().len(), 1);
        assert_eq!(store.undo_remove(), Some(false));
        assert_eq!(store.clips()[0].id, id_two);

        // Chữ tiếng Việt dài quá 200 KB: cắt đúng biên UTF-8 và đặt `cut = true`.
        let long_vi = "Tiếng Việt ".repeat(25_000);
        assert!(long_vi.len() > PREVIEW_MAX_BYTES);
        assert!(store.push(Payload::Text(long_vi), None, 3));
        let long_id = store.clips()[0].id;
        match store.body(long_id).unwrap() {
            ClipBody::Text { text, cut } => {
                assert!(cut);
                assert!(text.len() <= PREVIEW_MAX_BYTES);
                assert!(!text.is_empty());
            }
            other => panic!("phải là Text: {other:?}"),
        }

        // Dán chữ trơn chuyển danh sách file thành đường dẫn từng dòng.
        assert!(store.push(Payload::Files(vec![r"D:\a.rs".into(), r"D:\b.rs".into()]), None, 4));
        let fid = store.clips()[0].id;
        assert_eq!(store.payload_for_paste(fid, true), Some(Payload::Text("D:\\a.rs\nD:\\b.rs".into())));
    }

    #[test]
    fn paste_plan_handles_admin_windows_without_sending_keys() {
        assert_eq!(decide_paste(true, false, false), PastePlan::SendCtrlV);
        assert_eq!(decide_paste(true, true, false), PastePlan::AdminCopyOnly);
        assert_eq!(decide_paste(true, true, true), PastePlan::SendCtrlV);
        assert_eq!(decide_paste(false, false, false), PastePlan::CopyOnly);
        assert_eq!(decide_paste(false, true, false), PastePlan::CopyOnly);
    }

    #[test]
    fn decodes_dib_to_thumbnail_and_preview_without_touching_clipboard() {
        let _com = ComGuard::init();
        let (w, h) = (128u32, 64u32);
        let mut dib = vec![0u8; 40 + (w * h * 4) as usize];
        dib[0..4].copy_from_slice(&40u32.to_le_bytes());
        dib[4..8].copy_from_slice(&(w as i32).to_le_bytes());
        dib[8..12].copy_from_slice(&(h as i32).to_le_bytes());
        dib[12..14].copy_from_slice(&1u16.to_le_bytes());
        dib[14..16].copy_from_slice(&32u16.to_le_bytes());
        for p in dib[40..].as_chunks_mut::<4>().0 {
            p.copy_from_slice(&[20, 40, 200, 255]);
        }
        for (width, height) in [(1i32, 1i32), (2, 64), (64, 2), (3, 3)] {
            let mut small = dib.clone();
            small[4..8].copy_from_slice(&width.to_le_bytes());
            small[8..12].copy_from_slice(&height.to_le_bytes());
            small.truncate(40 + (width * height * 4) as usize);
            assert_eq!(decode_image(ImageFmt::Dib, &small).is_some(), width >= 3 && height >= 3);
        }
        let (iw, ih, thumb) = decode_image(ImageFmt::Dib, &dib).expect("giải mã DIB qua WIC phải đạt");
        assert_eq!((iw, ih, thumb.0.w, thumb.0.h), (128, 64, 64, 32));
        assert_eq!(thumb.0.px[..4], [20, 40, 200, 255]);

        let mut store = Store::default();
        assert!(store.push(Payload::Image { fmt: ImageFmt::Dib, w, h, raw: dib }, Some(thumb), 10));
        let id = store.clips()[0].id;
        match store.body(id).unwrap() {
            ClipBody::Image(p) => assert_eq!((p.0.w, p.0.h), (128, 64)),
            other => panic!("phải là Image: {other:?}"),
        }
    }

    #[test]
    fn failed_clipboard_write_preserves_existing_clipboard() {
        const CHILD: &str = "PILUNE_TEST_CLIPBOARD_KEEP";
        if std::env::var_os(CHILD).is_none() {
            let name = "clips::tests::failed_clipboard_write_preserves_existing_clipboard";
            let _turn = STATION.lock().unwrap_or_else(|e| e.into_inner());
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", name, "--test-threads=1", "--nocapture"])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            return;
        }
        // SAFETY: Tiến trình con dùng trạm và desktop riêng, không đụng clipboard đang dùng của người dùng.
        unsafe {
            let station = CreateWindowStationW(None, 0, 0x37f, None).unwrap();
            SetProcessWindowStation(station).unwrap();
            let desktop = CreateDesktopW(w!("PiluneKeep"), None, None, Default::default(), 0x1ff, None).unwrap();
            SetThreadDesktop(desktop).unwrap();
        }
        let hwnd = create_clip_window().unwrap();
        let fmts = terminal_formats();
        assert!(write_clipboard(hwnd, &fmts, &Payload::Text("private-password".into())).is_some());
        // Định dạng PNG = 0 khiến ghi thất bại: clipboard cũ tuyệt đối không được bị xoá rỗng.
        let bad_fmts = Formats { png: 0, exclude: 0, ignore: 0, history: 0 };
        let res = write_clipboard(
            hwnd,
            &bad_fmts,
            &Payload::Image { fmt: ImageFmt::Png, w: 1, h: 1, raw: vec![1, 2, 3] },
        );
        assert!(res.is_none());
        let kept = read_clipboard(hwnd, &fmts).map(|(p, _)| p);
        assert_eq!(kept, Some(Payload::Text("private-password".into())));

        // Ngay cả khi SetClipboardData lỗi sau EmptyClipboard, nội dung văn bản cũ vẫn được khôi phục.
        let res2 = write_clipboard_with(hwnd, &fmts, &Payload::Text("new".into()), |_, _| false);
        assert!(res2.is_none());
        let kept2 = read_clipboard(hwnd, &fmts).map(|(p, _)| p);
        assert_eq!(kept2, Some(Payload::Text("private-password".into())));

        // SAFETY: Chỉ dùng trạm riêng của tiến trình con, giao quyền khối nhớ khi ghi thành công.
        let rtf = unsafe {
            let _guard = open_clipboard(hwnd).unwrap();
            let fmt = RegisterClipboardFormatW(w!("Rich Text Format"));
            let mut old = alloc_global(b"{rtf}\0").unwrap();
            EmptyClipboard().unwrap();
            SetClipboardData(fmt, Some(HANDLE(old.0.unwrap().0))).unwrap();
            old.0 = None;
            fmt
        };
        assert!(write_clipboard_with(hwnd, &fmts, &Payload::Text("mới".into()), |_, _| false).is_none());
        let _guard = open_clipboard(hwnd).unwrap();
        // SAFETY: Clipboard riêng đang mở, chỉ kiểm tra định dạng.
        assert!(unsafe { GetClipboardData(rtf) }.is_ok());
    }

    #[test]
    fn v37_pin_backup_and_unpinned_drop() {
        let dir = TempDir::new("pin-retry");
        let path = dir.0.join("pins.bin");
        let alt = dir.0.join("pins.new-1-2-3.bin");
        let mut store = Store::default();
        store.push(Payload::Text("a".into()), None, 1);
        let id = store.clips()[0].id;
        store.edit_pin(Cmd::Drop(id), |_| panic!("Ghi nhầm kho ghim")).unwrap();
        store.edit_pin(Cmd::Undo, |_| panic!("Ghi nhầm kho ghim")).unwrap();
        store.edit_pin(Cmd::Pin(id), |s| save_pins(&alt, s, true, &mut None)).unwrap();
        for _ in 0..2 {
            let mut reopened = Store::default();
            assert!(matches!(load_pins(&path, &mut reopened), PinLoad::Ready { loaded: 1, .. }));
            assert!(!alt.exists());
            assert!(!alt.with_added_extension("lock").exists());
        }
    }

    #[test]
    fn v37_duplicate() {
        let mut store = Store::default();
        store.push(Payload::Text("abc".into()), None, 1);
        let id = store.clips()[0].id;
        store.load_saved_pins(vec![SavedPin { text: "abc".into(), at: 2 }]);
        store.edit_pin(Cmd::Pin(id), |_| Ok(())).unwrap();
        assert_eq!(store.pinned.len(), 1);
    }

    #[test]
    fn undecryptable_pins_block_writes_without_overwriting() {
        let dir = TempDir::new("bad-pins");
        let path = dir.0.join("pins.bin");
        fs::write(&path, b"not-a-valid-dpapi-blob").unwrap();
        let mut store = Store::default();
        assert!(matches!(load_pins(&path, &mut store), PinLoad::Blocked));
        assert!(store.push(Payload::Text("abc".into()), None, 1));
        let id = store.clips()[0].id;
        let mut last_disk = None;
        let err = store.edit_pin(Cmd::Pin(id), |s| save_pins(&path, s, false, &mut last_disk));
        assert!(err.is_err());
        assert_eq!(fs::read(&path).unwrap(), b"not-a-valid-dpapi-blob");
    }

    #[test]
    fn concurrent_pin_change_on_disk_is_not_clobbered() {
        let dir = TempDir::new("race-pins");
        let path = dir.0.join("pins.bin");
        let mut s1 = Store::default();
        assert!(s1.push(Payload::Text("pin-1".into()), None, 1));
        let id1 = s1.clips()[0].id;
        let mut disk1 = None;
        s1.edit_pin(Cmd::Pin(id1), |s| save_pins(&path, s, true, &mut disk1)).unwrap();

        // Phiên khác đã sửa ghim.bin trên đĩa.
        let mut s2 = Store::default();
        let mut disk2 = match load_pins(&path, &mut s2) {
            PinLoad::Ready { disk, .. } => disk,
            PinLoad::Blocked => panic!("phải đọc được ghim hợp lệ"),
        };
        assert!(s2.push(Payload::Text("pin-2".into()), None, 2));
        let id2 = s2.clips().iter().find(|c| c.line == "pin-2").unwrap().id;
        s2.edit_pin(Cmd::Pin(id2), |s| save_pins(&path, s, true, &mut disk2)).unwrap();
        let disk_after_s2 = fs::read(&path).unwrap();

        // Phiên 1 cầm snapshot cũ không được ghi đè mất pin-2 của phiên 2.
        assert!(s1.push(Payload::Text("pin-3".into()), None, 3));
        let id3 = s1.clips().iter().find(|c| c.line == "pin-3").unwrap().id;
        let res = s1.edit_pin(Cmd::Pin(id3), |s| save_pins(&path, s, true, &mut disk1));
        assert!(res.is_err());
        assert_eq!(fs::read(&path).unwrap(), disk_after_s2);
    }
}
