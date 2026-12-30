//! Lưu danh sách icon khay hiện tại, giữ khoá ổn định và tái dùng `Pic` khi ảnh không đổi.

use std::collections::HashMap;
use std::sync::Arc;

use pilune_core::data::{Bitmap, Pic, Rect, TrayIcon, TrayId};

use super::ARROW;
use super::parse::{IconKey, IconMsg, Op, format_guid, is_ignored_exe, is_ignored_guid};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProcMeta {
    pub exe: Option<String>,
    pub app: String,
    pub pid: u32,
    pub start: Option<u64>,
    pub can_kill: bool,
}

#[derive(Clone, Debug)]
pub struct FallbackEntry {
    pub key: String,
    pub exe: String,
    pub app: String,
    pub path: String,
    pub pid: u32,
    pub start: Option<u64>,
    pub can_kill: bool,
    pub tip: String,
    pub pic: Option<Pic>,
}

#[derive(Clone, Debug)]
pub enum ClickTarget {
    Live { hwnd: isize, uid: u32, version: u32, callback: u32, pid: u32, start: Option<u64>, can_kill: bool },
    Fallback { pid: u32, path: String, start: Option<u64>, can_kill: bool },
}

impl ClickTarget {
    pub fn kill_info(&self) -> Option<(u32, u64, isize)> {
        match *self {
            ClickTarget::Live { hwnd, pid, start: Some(start), can_kill: true, .. } if pid != 0 => {
                Some((pid, start, hwnd))
            }
            ClickTarget::Fallback { pid, start: Some(start), can_kill: true, .. } if pid != 0 => {
                Some((pid, start, 0))
            }
            _ => None,
        }
    }
}

struct LiveEntry {
    id: TrayId,
    stable_key: String,
    meta: ProcMeta,
    msg: IconMsg,
    pic: Option<Pic>,
    fingerprint: Option<u64>,
}

struct StoredFallback {
    id: TrayId,
    entry: FallbackEntry,
}

pub struct Store {
    next_id: TrayId,
    live: Vec<LiveEntry>,
    fallback: Vec<StoredFallback>,
}

impl Default for Store {
    fn default() -> Self {
        Self { next_id: 1, live: Vec::new(), fallback: Vec::new() }
    }
}

fn visible(m: &IconMsg) -> bool {
    m.hidden != Some(true)
}

fn same_bitmap(pic: &Option<Pic>, bmp: &Bitmap) -> bool {
    pic.as_ref()
        .is_some_and(|p| p.0.w == bmp.w && p.0.h == bmp.h && p.0.px == bmp.px)
}

fn build_stable_key(key: &IconKey, exe: Option<&str>) -> String {
    match key {
        IconKey::Guid(g) => format_guid(*g),
        IconKey::Window { hwnd, uid } => match exe {
            Some(name) if !name.is_empty() => format!("{name}:{uid}"),
            _ => format!("hwnd:{hwnd:#x}:{uid}"),
        },
    }
}

impl Store {
    fn alloc_id(&mut self) -> TrayId {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1).max(1);
        id
    }

    pub fn len(&self) -> usize {
        self.live.iter().filter(|e| visible(&e.msg)).count() + self.fallback.len()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        !self.live.iter().any(|e| visible(&e.msg)) && self.fallback.is_empty()
    }

    pub fn contains(&self, key: &IconKey) -> bool {
        self.live.iter().any(|e| e.msg.key == *key)
    }

    pub fn has_live_exe(&self, exe: &str) -> bool {
        self.live.iter().any(|e| e.meta.exe.as_deref() == Some(exe))
    }

    pub fn has_key(&self, stable_key: &str) -> bool {
        self.live.iter().any(|e| e.stable_key == stable_key)
            || self.fallback.iter().any(|f| f.entry.key == stable_key)
    }

    // Đổi hình hoặc chú thích không làm thay đổi nơi nhận cú nhấp.
    pub fn targets_change(&self, m: &IconMsg) -> bool {
        if m.op != Op::Modify {
            return m.op != Op::SetFocus;
        }
        let Some(old) = self.live.iter().find(|e| e.msg.key == m.key).map(|e| &e.msg) else {
            return true;
        };
        m.hwnd != old.hwnd || m.uid != old.uid
            || m.callback.is_some_and(|cb| Some(cb) != old.callback)
            || m.hidden.is_some_and(|hidden| hidden != old.hidden.unwrap_or(false))
    }

    pub fn fingerprint(&self, key: &IconKey) -> Option<u64> {
        self.live.iter().find(|e| &e.msg.key == key)?.fingerprint
    }

    #[cfg(test)]
    pub fn apply(
        &mut self, m: IconMsg, bmp: Option<Bitmap>, proc_of: impl Fn(isize) -> ProcMeta,
    ) -> bool {
        self.apply_icon(m, bmp, None, proc_of)
    }

    /// Áp dụng một tin khay. Chỉ gửi Event::Tray khi danh sách hiển thị đổi.
    pub fn apply_icon(
        &mut self,
        mut m: IconMsg,
        bmp: Option<Bitmap>,
        fingerprint: Option<u64>,
        proc_of: impl Fn(isize) -> ProcMeta,
    ) -> bool {
        if let IconKey::Guid(g) = m.key
            && is_ignored_guid(g)
        {
            return false;
        }

        let Some(idx) = self.live.iter().position(|old| old.msg.key == m.key) else {
            // Icon bị lỡ lúc khởi động: tin sửa có đủ cách báo bấm thì coi như thêm mới.
            let missed = m.op == Op::Modify && m.callback.is_some() && m.icon.is_some();
            if m.op != Op::Add && !missed {
                return m.op == Op::Modify && self.refresh_fallback(&m, bmp, proc_of);
            }
            let mut meta = proc_of(m.hwnd);
            meta.exe = meta.exe.map(|s| s.to_ascii_lowercase());
            if meta.exe.as_deref().is_some_and(is_ignored_exe) {
                return false;
            }
            let stable_key = build_stable_key(&m.key, meta.exe.as_deref());

            // Nếu trước đó đang dùng bản lưu registry cho cùng app thì thay thế và giữ nguyên TrayId.
            let mut reused_id = None;
            let mut reused_pic: Option<Pic> = None;
            let mut replaced_fallback = false;
            if let Some(fi) = self.fallback.iter().position(|f| f.entry.key == stable_key) {
                let removed = self.fallback.remove(fi);
                reused_id = Some(removed.id);
                reused_pic = removed.entry.pic;
                replaced_fallback = true;
            } else if let Some(ref exe_name) = meta.exe {
                let before = self.fallback.len();
                self.fallback.retain(|f| f.entry.exe != *exe_name);
                replaced_fallback = self.fallback.len() != before;
            }

            let pic = match bmp {
                Some(b) if same_bitmap(&reused_pic, &b) => reused_pic,
                Some(b) => Some(Pic(Arc::new(b))),
                None => None,
            };
            let id = reused_id.unwrap_or_else(|| self.alloc_id());
            let show = visible(&m);
            self.live.push(LiveEntry { id, stable_key, meta, msg: m, pic, fingerprint });
            return show || replaced_fallback;
        };

        let old = &mut self.live[idx];
        let was = visible(&old.msg);
        match m.op {
            Op::Delete => {
                self.live.remove(idx);
                was
            }
            Op::SetFocus => false,
            Op::SetVersion => {
                old.msg.version = m.version;
                false
            }
            Op::Modify | Op::Add => {
                if m.op == Op::Modify {
                    if matches!(m.key, IconKey::Guid(_)) {
                        if m.hwnd == 0 {
                            m.hwnd = old.msg.hwnd;
                        }
                        if m.uid == 0 {
                            m.uid = old.msg.uid;
                        }
                    }
                    m.hidden = m.hidden.or(old.msg.hidden);
                    m.version = old.msg.version;
                    m.callback = m.callback.or(old.msg.callback);
                    if m.tip.is_none() {
                        m.tip = old.msg.tip.clone();
                    }
                    m.icon = m.icon.or(old.msg.icon);
                }
                if m.hwnd != 0 && m.hwnd != old.msg.hwnd {
                    let mut next = proc_of(m.hwnd);
                    next.exe = next.exe.map(|s| s.to_ascii_lowercase());
                    old.meta = next;
                }

                let mut icon_changed = false;
                let next_pic = if m.icon.is_some() {
                    if let Some(new_bmp) = bmp {
                        old.fingerprint = fingerprint;
                        if same_bitmap(&old.pic, &new_bmp) {
                            old.pic.clone()
                        } else {
                            icon_changed = true;
                            Some(Pic(Arc::new(new_bmp)))
                        }
                    } else if m.icon == Some(0) {
                        old.fingerprint = None;
                        icon_changed = old.pic.is_some();
                        None
                    } else {
                        old.pic.clone()
                    }
                } else {
                    old.pic.clone()
                };

                let now_visible = visible(&m);
                let tip_changed = old.msg.tip != m.tip;
                let changed = was != now_visible || (now_visible && (icon_changed || tip_changed));
                old.msg = m;
                old.pic = next_pic;
                changed
            }
        }
    }

    /// App chỉ báo hình hoặc tên mới mà không báo cách bấm: cập nhật bản lưu đang hiện.
    fn refresh_fallback(&mut self, m: &IconMsg, bmp: Option<Bitmap>, proc_of: impl Fn(isize) -> ProcMeta) -> bool {
        let exe = proc_of(m.hwnd).exe.map(|s| s.to_ascii_lowercase());
        let key = build_stable_key(&m.key, exe.as_deref());
        let Some(f) = self.fallback.iter_mut().find(|f| f.entry.key == key) else {
            return false;
        };
        let mut changed = false;
        if let Some(b) = bmp
            && !same_bitmap(&f.entry.pic, &b)
        {
            f.entry.pic = Some(Pic(Arc::new(b)));
            changed = true;
        }
        if let Some(tip) = &m.tip
            && f.entry.tip != *tip
        {
            f.entry.tip.clone_from(tip);
            changed = true;
        }
        changed
    }

    /// Nạp bản lưu registry cho các app đang chạy nhưng chưa gửi lại icon sau 3 giây.
    pub fn apply_fallback(&mut self, entries: Vec<FallbackEntry>) -> bool {
        let mut changed = false;
        for entry in entries {
            if self.has_key(&entry.key) || self.has_live_exe(&entry.exe) {
                continue;
            }
            let id = self.alloc_id();
            self.fallback.push(StoredFallback { id, entry });
            changed = true;
        }
        changed
    }

    /// Dọn icon của cửa sổ đã chết hoặc tiến trình fallback đã thoát.
    pub fn drop_dead(
        &mut self,
        win_alive: impl Fn(isize) -> bool,
        proc_alive: impl Fn(u32) -> bool,
    ) -> bool {
        let before = self.len();
        self.live.retain(|e| win_alive(e.msg.hwnd));
        self.fallback.retain(|f| proc_alive(f.entry.pid));
        before != self.len()
    }

    /// Kiểm tra xem còn icon nào của cửa sổ hoặc tiến trình đã chết hay không.
    pub fn has_dead(
        &self,
        win_alive: impl Fn(isize) -> bool,
        proc_alive: impl Fn(u32) -> bool,
    ) -> bool {
        self.live.iter().any(|e| !win_alive(e.msg.hwnd))
            || self.fallback.iter().any(|f| !proc_alive(f.entry.pid))
    }

    /// Danh sách đầy đủ các icon đang hiện để gửi qua `Event::Tray`.
    pub fn snapshot(&self) -> Vec<TrayIcon> {
        let mut out = Vec::with_capacity(self.len());
        for e in &self.live {
            if visible(&e.msg) {
                let tip = e.msg.tip.clone().unwrap_or_default();
                let app = if !e.meta.app.is_empty() {
                    e.meta.app.clone()
                } else {
                    e.meta
                        .exe
                        .as_deref()
                        .map(|s| s.strip_suffix(".exe").unwrap_or(s).to_string())
                        .unwrap_or_else(|| tip.clone())
                };
                out.push(TrayIcon {
                    id: e.id,
                    key: e.stable_key.clone(),
                    app,
                    tip,
                    icon: e.pic.clone(),
                    can_kill: e.meta.can_kill,
                });
            }
        }
        for f in &self.fallback {
            out.push(TrayIcon {
                id: f.id,
                key: f.entry.key.clone(),
                app: f.entry.app.clone(),
                tip: f.entry.tip.clone(),
                icon: f.entry.pic.clone(),
                can_kill: f.entry.can_kill,
            });
        }
        out
    }

    /// Bảng tra nhanh mục tiêu bấm theo `TrayId` để xử lý bấm ngay trên luồng gọi.
    pub fn click_targets(&self) -> HashMap<TrayId, ClickTarget> {
        let mut map = HashMap::with_capacity(self.live.len() + self.fallback.len());
        for e in &self.live {
            if visible(&e.msg)
                && let Some(cb) = e.msg.callback
            {
                map.insert(
                    e.id,
                    ClickTarget::Live {
                        hwnd: e.msg.hwnd,
                        uid: e.msg.uid,
                        version: e.msg.version.unwrap_or(0),
                        callback: cb,
                        pid: e.meta.pid,
                        start: e.meta.start,
                        can_kill: e.meta.can_kill,
                    },
                );
            }
        }
        for f in &self.fallback {
            map.insert(
                f.id,
                ClickTarget::Fallback {
                    pid: f.entry.pid,
                    path: f.entry.path.clone(),
                    start: f.entry.start,
                    can_kill: f.entry.can_kill,
                },
            );
        }
        map
    }

    /// Tra vị trí màn hình cho `Shell_NotifyIconGetRect`: có ô riêng thì trả ô đó, ẩn thì trả ô mũi tên (`ARROW`).
    pub fn resolve_rect(&self, query_key: &IconKey, placed: &HashMap<TrayId, Rect>) -> Option<Rect> {
        let id = self
            .live
            .iter()
            .find(|e| visible(&e.msg) && e.msg.key == *query_key)
            .or_else(|| {
                if let IconKey::Window { hwnd, uid } = *query_key {
                    self.live
                        .iter()
                        .find(|e| visible(&e.msg) && e.msg.hwnd == hwnd && e.msg.uid == uid)
                } else {
                    None
                }
            })
            .map(|e| e.id)
            .or_else(|| {
                if let IconKey::Guid(g) = *query_key {
                    let gkey = format_guid(g);
                    self.fallback.iter().find(|f| f.entry.key == gkey).map(|f| f.id)
                } else {
                    None
                }
            })?;
        let valid = |r: &&Rect| r.w > 0 && r.h > 0;
        placed.get(&id).filter(valid).or_else(|| placed.get(&ARROW).filter(valid)).copied()
    }

    /// Dùng trong test để kiểm tra thông tin callback của icon thật theo thứ tự bắt đầu từ 1.
    #[cfg(test)]
    pub fn get_live(&self, index: usize) -> Option<(isize, u32, Option<u32>)> {
        self.live
            .iter()
            .filter(|e| visible(&e.msg))
            .nth(index.checked_sub(1)?)
            .map(|e| (e.msg.hwnd, e.msg.uid, e.msg.callback))
    }
}
