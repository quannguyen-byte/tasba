//! Kệ file: danh sách đường dẫn cất tạm khi thả file vào pill.

use std::collections::HashSet;

use crate::app::App;
use crate::msg::{Action, Effect};
use crate::pill::FEEDBACK_MS;

/// Số file tối đa giữ trên kệ.
pub const MAX_ITEMS: usize = 50;

/// Lọc đường dẫn rỗng và trùng lặp (không phân biệt hoa thường trên Windows), giữ thứ tự đầu tiên.
pub fn unique_paths(paths: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in paths {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let key = trimmed.to_lowercase();
        if seen.insert(key) {
            out.push(trimmed.to_string());
        }
    }
    out
}

/// Đưa các đường dẫn mới lên đầu danh sách, bỏ trùng lặp và cắt tối đa [`MAX_ITEMS`]. Trả về số file hợp lệ vừa nhận.
pub fn merge_paths(current: &mut Vec<String>, incoming: &[String]) -> usize {
    let mut clean = unique_paths(incoming);
    if clean.is_empty() {
        return 0;
    }
    clean.truncate(MAX_ITEMS);
    let added = clean.len();
    let incoming_keys: HashSet<String> = clean.iter().map(|p| p.to_lowercase()).collect();
    current.retain(|p| !incoming_keys.contains(&p.to_lowercase()));
    clean.append(current);
    clean.truncate(MAX_ITEMS);
    *current = clean;
    added
}

/// Bỏ một đường dẫn khỏi danh sách (không phân biệt hoa thường). Trả về `true` nếu có thay đổi.
pub fn remove_path(current: &mut Vec<String>, path: &str) -> bool {
    let key = path.trim().to_lowercase();
    let before = current.len();
    current.retain(|p| p.to_lowercase() != key);
    current.len() != before
}

/// Tách tên file và tên thư mục cha từ đường dẫn Windows.
pub fn name_and_folder(path: &str) -> (String, String) {
    let trimmed = path.trim();
    let stripped = trimmed.trim_end_matches(['\\', '/']);
    let body = if stripped.is_empty() { trimmed } else { stripped };
    let Some(idx) = body.rfind(['\\', '/']) else {
        return (body.to_string(), String::new());
    };
    let name = body[idx + 1..].to_string();
    let parent = body[..idx].trim_end_matches(['\\', '/']);
    let folder = if parent.is_empty() {
        String::new()
    } else if parent.len() == 2 && parent.as_bytes()[1] == b':' {
        format!("{parent}\\")
    } else {
        parent.rsplit(['\\', '/']).next().unwrap_or(parent).to_string()
    };
    (name, folder)
}

/// Câu phản hồi trên pill sau khi thả file.
pub fn drop_feedback(count: usize) -> String {
    crate::tf!("Đã cất {count} file", "Stored {count} files")
}

#[derive(Clone, Debug)]
pub enum Preview {
    Loading,
    Text(String),
    Image(crate::data::Pic),
    Video(Option<crate::data::Pic>),
    Unavailable,
}

#[derive(Default)]
pub struct ShelfUi {
    pub selected: HashSet<String>,
    pub(crate) anchor: Option<String>,
    pub turn: u64,
    pub paused: bool,
    pub preview: Option<(String, Preview)>,
}

/// Each row shares the selection. Build the ordered Windows payload only when dragging.
#[derive(Clone, Debug, PartialEq)]
pub struct DragFiles {
    pub path: String,
    pub group: Option<std::sync::Arc<[String]>>,
}

impl DragFiles {
    pub fn paths(&self) -> Vec<String> {
        let mut paths = vec![self.path.clone()];
        if let Some(group) = &self.group {
            paths.extend(group.iter().filter(|p| *p != &self.path).cloned());
        }
        paths
    }
}

impl ShelfUi {
    fn load(&mut self, path: String, fx: &mut Vec<Effect>) {
        self.turn = self.turn.wrapping_add(1);
        self.paused = false;
        self.preview = Some((path.clone(), Preview::Loading));
        fx.push(Effect::PreviewFile(self.turn, path));
    }
}

impl App {
    pub(crate) fn update_shelf(
        &mut self, items: Vec<crate::data::ShelfItem>, changes: Vec<(String, String)>, fx: &mut Vec<Effect>,
    ) {
        // Resolve a batch once against the previous names, including swaps.
        let changed = |path: &str| changes.iter().find(|(old, _)| old == path).map(|(_, new)| new.clone());
        let ui = &mut self.shelf_ui;
        if !changes.is_empty() {
            ui.selected = ui.selected.drain().map(|p| changed(&p).unwrap_or(p)).collect();
            for path in [&mut ui.anchor, &mut self.shelf_menu].into_iter().flatten() {
                if let Some(new) = changed(path) { *path = new; }
            }
        }
        if matches!(self.open.as_ref().map(|o| &o.place), Some(crate::msg::Place::Panel(crate::msg::Page::Shelf)))
            && let Some((path, _)) = &ui.preview
        {
            let next = changed(path);
            let target = next.as_ref().unwrap_or(path);
            if !items.iter().any(|item| item.exists && &item.path == target) {
                ui.preview = None;
            } else if let Some(new) = next {
                ui.load(new, fx);
            }
        }
        self.shelf = items;
        self.prune_selection();
    }

    fn prune_selection(&mut self) {
        let valid = |p: &String| self.shelf.iter().any(|f| f.exists && &f.path == p);
        self.shelf_ui.selected.retain(valid);
        if self.shelf_ui.anchor.as_ref().is_some_and(|p| !valid(p)) {
            self.shelf_ui.anchor = None;
        }
        if self.shelf_menu.as_ref().is_some_and(|p| !valid(p)) {
            self.shelf_menu = None;
        }
    }

    pub fn shelf_drag_group(&self) -> std::sync::Arc<[String]> {
        self.shelf.iter()
            .filter(|f| f.exists && self.shelf_ui.selected.contains(&f.path))
            .map(|f| f.path.clone()).collect()
    }

    pub(crate) fn shelf_action(&mut self, now: u64, action: Action, fx: &mut Vec<Effect>) {
        match action {
            Action::ShelfDrag(on) => {
                self.shelf_drag = on;
            }
            Action::ShelfDrop(paths) => {
                self.shelf_drag = false;
                let mut clean = unique_paths(&paths);
                if clean.is_empty() {
                    return;
                }
                clean.truncate(MAX_ITEMS);
                let count = clean.len();
                fx.push(Effect::ShelfAdd(clean));
                self.state.pill.show_said(now, drop_feedback(count), FEEDBACK_MS);
            }
            Action::PreviewFile(path) => {
                self.shelf_menu = None;
                self.shelf_ui.load(path, fx);
            }
            Action::ShelfSelectAll => {
                self.shelf_ui.selected = self.shelf.iter().filter(|f| f.exists).map(|f| f.path.clone()).collect();
                self.shelf_ui.anchor = self.shelf.iter().find(|f| f.exists).map(|f| f.path.clone());
            }
            Action::ClosePreview => self.shelf_ui.preview = None,
            Action::TogglePreview => self.shelf_ui.paused = !self.shelf_ui.paused,
            Action::ShelfSelect { path, ctrl, shift } => {
                self.shelf_menu = None;
                let index = |p: &String| self.shelf.iter().position(|f| f.exists && &f.path == p);
                let Some(to) = index(&path) else { return };
                let ui = &mut self.shelf_ui;
                if !ctrl { ui.selected.clear(); }
                if shift && let Some(from) = ui.anchor.as_ref().and_then(index) {
                    ui.selected.extend(self.shelf[from.min(to)..=from.max(to)].iter()
                        .filter(|f| f.exists).map(|f| f.path.clone()));
                } else {
                    if !ui.selected.insert(path.clone()) { ui.selected.remove(&path); }
                    ui.anchor = Some(path);
                }
            }
            Action::ShelfOpen(path) => {
                self.shelf_menu = None;
                self.set_open(None, fx);
                fx.push(Effect::OpenFile(path));
            }
            Action::ShelfReveal(path) => {
                self.shelf_menu = None;
                self.set_open(None, fx);
                fx.push(Effect::RevealFile(path));
            }
            Action::ShelfRemove(path) => {
                self.shelf_menu = None;
                let key = path.to_lowercase();
                self.shelf.retain(|item| item.path.to_lowercase() != key);
                self.prune_selection();
                fx.push(Effect::ShelfRemove(path));
            }
            Action::ShelfClear => {
                self.shelf_menu = None;
                self.shelf.clear();
                self.prune_selection();
                fx.push(Effect::ShelfClear);
            }
            Action::ShelfMenu(path) => {
                self.shelf_menu = path;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Pill;
    use crate::config::Config;
    use crate::data::{Saved, ShelfItem};
    use crate::msg::{Event, Msg, Page, Place};

    #[test]
    fn merge_paths_dedups_case_insensitively_moves_to_front_and_caps_50() {
        let mut cur = vec![r"C:\docs\a.txt".into(), r"C:\docs\b.txt".into()];
        let added = merge_paths(&mut cur, &[r"c:\DOCS\B.TXT".into(), r"C:\docs\c.txt".into(), "  ".into()]);
        assert_eq!(added, 2);
        assert_eq!(cur, vec![r"c:\DOCS\B.TXT", r"C:\docs\c.txt", r"C:\docs\a.txt"]);

        let many: Vec<String> = (0..60).map(|i| format!(r"C:\tmp\f{i}.bin")).collect();
        let added = merge_paths(&mut cur, &many);
        assert_eq!(added, MAX_ITEMS);
        assert_eq!(cur.len(), MAX_ITEMS);
        assert_eq!(cur[0], r"C:\tmp\f0.bin");
        assert_eq!(cur[49], r"C:\tmp\f49.bin");
    }

    #[test]
    fn remove_path_ignores_case() {
        let mut cur = vec![r"C:\docs\A.pdf".into(), r"C:\docs\B.pdf".into()];
        assert!(remove_path(&mut cur, r"c:\docs\a.pdf"));
        assert_eq!(cur, vec![r"C:\docs\B.pdf"]);
        assert!(!remove_path(&mut cur, r"C:\docs\missing.pdf"));
    }

    #[test]
    fn name_and_folder_handles_nested_root_and_trailing_slash() {
        assert_eq!(
            name_and_folder(r"C:\Users\demo\Downloads\bao-cao.pdf"),
            ("bao-cao.pdf".into(), "Downloads".into())
        );
        assert_eq!(
            name_and_folder(r"C:\Users\demo\Projects\"),
            ("Projects".into(), "demo".into())
        );
        assert_eq!(
            name_and_folder(r"D:\notes.txt"),
            ("notes.txt".into(), r"D:\".into())
        );
    }

    #[test]
    fn shelf_range_toggle_and_drag_preserve_order_and_skip_missing() {
        let mut app = App::new(Config::default(), Saved::default());
        app.shelf = ["a", "b", "c", "d", "e"].into_iter().map(|s| ShelfItem {
            path: s.into(), name: s.into(), folder: String::new(), exists: s != "b", size: None, icon: None,
        }).collect();
        let select = |path: &str, ctrl, shift| Msg::Do(0, Action::ShelfSelect { path: path.into(), ctrl, shift });
        let drag = |app: &App, path: &str| DragFiles {
            path: path.into(), group: app.shelf_ui.selected.contains(path).then(|| app.shelf_drag_group()),
        }.paths();
        app.on(1, select("d", true, false));
        app.on(2, select("a", false, true));
        assert_eq!(drag(&app, "c"), ["c", "a", "d"]);
        assert_eq!(drag(&app, "e"), ["e"]);
        app.on(3, select("a", true, false));
        assert_eq!(drag(&app, "d"), ["d", "c"]);
        app.on(4, Msg::Do(0, Action::ShelfRemove("c".into())));
        assert_eq!(drag(&app, "d"), ["d"]);
        app.on(5, Msg::Do(0, Action::ShelfSelectAll));
        assert_eq!(drag(&app, "d"), ["d", "a", "e"]);
        app.on(6, Msg::Do(0, Action::Back));
        assert!(app.shelf_ui.selected.is_empty());
        app.on(7, select("a", true, false));
        app.on(8, Msg::Do(0, Action::ShelfClear));
        assert!(app.shelf_ui.selected.is_empty());
    }

    #[test]
    fn shelf_preview_ignores_late_results_and_escape_keeps_shelf_open() {
        let mut app = App::new(Config::default(), Saved::default());
        app.on(1, Msg::Do(0, Action::Open(Place::Panel(Page::Shelf))));
        let open = app.open.clone();
        for i in 1..=2 {
            let fx = app.on(i + 1, Msg::Do(0, Action::PreviewFile("file.rs".into())));
            assert!(fx.contains(&Effect::PreviewFile(i, "file.rs".into())));
        }
        app.on(4, Msg::Event(Event::FilePreview(1, Preview::Unavailable)));
        assert!(matches!(app.shelf_ui.preview, Some((_, Preview::Loading))));
        app.on(5, Msg::Do(0, Action::Back));
        app.on(6, Msg::Event(Event::FilePreview(2, Preview::Text("late".into()))));
        assert!(app.shelf_ui.preview.is_none());
        assert_eq!(app.open, open);
    }

    #[test]
    fn shelf_drag_drop_actions_and_widget_face() {
        let mut app = App::new(Config::default(), Saved::default());
        // Chưa có file: tiện ích `shelf` hiện số 0.
        let face0 = app.face("shelf").expect("tiện ích ke phải có mặt");
        assert_eq!(face0.chip, vec![crate::widget::Bit::Number("0".into())]);

        // Kéo file tới pill: pill chuyển sang DropFile.
        app.on(100, Msg::Do(0, Action::ShelfDrag(true)));
        assert_eq!(app.pill, Pill::DropFile);

        // Thả 2 file: thoát trạng thái kéo, phát ShelfAdd, pill báo "Đã cất 2 file".
        let fx = app.on(200, Msg::Do(0, Action::ShelfDrop(vec![r"C:\a.png".into(), r"C:\b.pdf".into()])));
        assert!(!app.shelf_drag);
        assert!(fx.contains(&Effect::ShelfAdd(vec![r"C:\a.png".into(), r"C:\b.pdf".into()])));
        assert_eq!(app.pill, Pill::Said("Đã cất 2 file".into()));

        // Nguồn gửi danh sách 2 file: tiện ích `shelf` hiện số 2.
        app.on(
            300,
            Msg::Event(Event::Shelf(vec![
                ShelfItem {
                    path: r"C:\a.png".into(),
                    name: "a.png".into(),
                    folder: r"C:\".into(),
                    size: Some(2048),
                    exists: true,
                    icon: None,
                },
                ShelfItem {
                    path: r"C:\b.pdf".into(),
                    name: "b.pdf".into(),
                    folder: r"C:\".into(),
                    size: None,
                    exists: false,
                    icon: None,
                },
            ], vec![])),
        );
        assert_eq!(app.face("shelf").unwrap().chip, vec![crate::widget::Bit::Number("2".into())]);

        // Mở trang Kệ file gửi ShelfRefresh; bấm mở file / mở thư mục / bỏ / bỏ hết phát đúng Effect.
        let fx_open = app.on(400, Msg::Do(0, Action::Open(Place::Panel(Page::Shelf))));
        assert!(fx_open.contains(&Effect::ShelfRefresh));

        let fx_file = app.on(500, Msg::Do(0, Action::ShelfOpen(r"C:\a.png".into())));
        assert!(fx_file.contains(&Effect::OpenFile(r"C:\a.png".into())));

        let fx_rev = app.on(600, Msg::Do(0, Action::ShelfReveal(r"C:\a.png".into())));
        assert!(fx_rev.contains(&Effect::RevealFile(r"C:\a.png".into())));

        let fx_rem = app.on(700, Msg::Do(0, Action::ShelfRemove(r"C:\a.png".into())));
        assert!(fx_rem.contains(&Effect::ShelfRemove(r"C:\a.png".into())));
        assert_eq!(app.shelf.len(), 1);

        let fx_clr = app.on(800, Msg::Do(0, Action::ShelfClear));
        assert!(fx_clr.contains(&Effect::ShelfClear));
        assert!(app.shelf.is_empty());
    }

    #[test]
    fn headset_pill_shows_5_seconds_priority_5_and_clicks_to_bluetooth() {
        use crate::data::{DeviceKind, Headset, TimerKind};
        use crate::msg::{Card, ControlPage};

        let mut app = App::new(Config::default(), Saved::default());
        let buds = Headset { name: "AirPods Pro".into(), kind: DeviceKind::Headphones, battery: Some(80) };

        let fx = app.on(1_000, Msg::Event(Event::Headset(buds.clone())));
        assert_eq!(app.pill, Pill::Headset(buds.clone()));
        assert!(fx.contains(&Effect::Wake(Some(6_000))));

        // Sau đúng 5 giây thì tắt.
        app.on(6_000, Msg::Event(Event::Wake));
        assert_eq!(app.pill, Pill::Date);

        // Trong phiên Tập trung, mức ưu tiên 5 bị lọc.
        app.on(6_100, Msg::Do(0, Action::StartTimer(TimerKind::Focus, 25)));
        app.on(6_200, Msg::Event(Event::Headset(buds.clone())));
        assert!(matches!(app.pill, Pill::Timer(_)));

        // Dừng Tập trung, nối tai nghe lại rồi bấm vào pill -> mở trang Bluetooth.
        app.on(6_300, Msg::Do(0, Action::StopTimer));
        app.on(6_400, Msg::Event(Event::Headset(buds)));
        app.on(6_500, Msg::Do(0, Action::PillClick));
        assert_eq!(
            app.open.as_ref().map(|o| &o.place),
            Some(&Place::Card(Card::Control(ControlPage::Bluetooth)))
        );
    }
}
