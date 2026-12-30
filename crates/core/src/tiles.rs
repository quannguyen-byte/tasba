//! Các ô trong bảng chính của pill: có ô nào, xếp theo thứ tự nào.

use crate::app::{App, Open};
use crate::config::{Edit, Value, MAX_PAGES, PillPage, PillConfig};
use crate::msg::{Effect, Menu, Place, Sorted};
use crate::settings::code;
use crate::widget::{self, WidgetId};

/// Mã ô luôn có bit 1, nên các mốc thả trên thanh chọn trang không thể trùng ô.
pub fn page_slot(page: usize) -> u64 {
    4 * (page as u64 + 1)
}

impl PillConfig {
    fn list(&mut self, page: usize) -> &mut Vec<String> {
        if page == 0 { &mut self.tiles } else { &mut self.pages[page - 1].tiles }
    }

    fn remove_tile(&mut self, id: &str) {
        self.tiles.retain(|x| x != id);
        for p in &mut self.pages {
            p.tiles.retain(|x| x != id);
        }
    }
}

/// Ô đang được kéo đổi chỗ.
pub struct TileSorting {
    pub id: WidgetId,
    /// Đã ra khỏi bảng: thả tay là bỏ ô.
    pub away: bool,
    /// Kéo từ kho mục chưa có trong pill.
    from_spare: bool,
    before: PillConfig,
    page: usize,
}

impl App {
    pub fn page_index(&self) -> usize {
        self.pill_page.min(self.config.pill.pages.len())
    }

    pub fn extra_page(&self) -> Option<&PillPage> {
        self.config.pill.pages.get(self.page_index().checked_sub(1)?)
    }

    pub fn page_name(&self) -> &str {
        self.extra_page().map_or(&self.config.pill.name, |p| &p.name)
    }

    pub fn tile_page(&self, id: &str) -> Option<usize> {
        let pill = &self.config.pill;
        if id == "calendar" && !pill.today {
            return None;
        }
        if pill.tiles.iter().any(|x| x == id) {
            return Some(0);
        }
        pill.pages.iter().position(|p| p.id.is_empty() && p.tiles.iter().any(|x| x == id)).map(|i| i + 1)
    }

    /// Chỉ đọc nguồn cho trang hiện tại. Không giữ chuỗi lạ trong kho tên plugin.
    pub fn tiles(&self) -> Vec<WidgetId> {
        let ids = match self.extra_page() {
            Some(p) if !p.id.is_empty() => return vec![],
            Some(p) => &p.tiles,
            None => &self.config.pill.tiles,
        };
        let mut out = Vec::with_capacity(ids.len());
        for name in ids {
            let known = widget::find_tile(name).map(|i| i.id)
                .or_else(|| self.widgets.plugins.iter().find(|p| p.id == name).map(|p| p.id));
            if let Some(id) = known && !out.contains(&id) && self.tile_page(id) == Some(self.page_index()) {
                out.push(id);
            }
        }
        out
    }

    pub(crate) fn select_page(&mut self, page: usize) {
        self.pill_page = page.min(self.config.pill.pages.len());
        if let Some(s) = self.settings.as_mut().filter(|s| matches!(s.tab,crate::settings::Tab::Tiles | crate::settings::Tab::Pill)) {
            s.delete_page = false;
            s.editing = None;
            s.picked = None;
            s.pill_reveal = None;
        }
    }

    pub(crate) fn add_page(&mut self, lyrics: bool, fx: &mut Vec<Effect>) {
        let pages = &mut self.config.pill.pages;
        if pages.len() + 1 >= MAX_PAGES || (lyrics && pages.iter().any(|p| p.id == "lyrics")) {
            return;
        }
        if lyrics { self.config.pill.lyrics_page_removed = false; }
        pages.push(PillPage { id: if lyrics { "lyrics".into() } else { String::new() }, ..Default::default() });
        self.select_page(self.config.pill.pages.len());
        self.save_pages(None, fx);
    }

    pub(crate) fn rename_page(&mut self, text: &str, fx: &mut Vec<Effect>) {
        let name: String = text.trim().chars().take(48).collect();
        let page = self.page_index();
        if page == 0 {
            self.config.pill.name.clone_from(&name);
            fx.push(Effect::EditConfig(Edit::Put("pill".into(), "name".into(), Value::Text(name))));
        } else {
            self.config.pill.pages[page - 1].name = name;
            self.save_pages(None, fx);
        }
    }

    pub(crate) fn delete_page(&mut self, confirm: bool, fx: &mut Vec<Effect>) {
        if confirm && !self.settings.as_ref().is_some_and(|s| s.delete_page) {
            return;
        }
        let page = self.page_index();
        let Some(p) = self.extra_page() else { return };
        if !p.tiles.is_empty() && !confirm {
            if let Some(s) = &mut self.settings {
                s.delete_page = true;
            }
            return;
        }
        if self.config.pill.pages.remove(page - 1).id == "lyrics" {
            self.config.pill.lyrics_page_removed = true;
        }
        self.select_page(page);
        self.save_pages(Some(page - 1), fx);
    }

    /// Mọi thứ thêm được vào bảng chính mà chưa có trong đó. Hình nền và hàng app chỉ hợp với thanh.
    pub fn spare_tiles(&self) -> Vec<WidgetId> {
        let own = widget::PILL_ONLY.iter().chain(widget::ALL.iter()).map(|i| i.id);
        own.chain(self.widgets.plugins.iter().map(|p| p.id))
            .filter(|id| !matches!(*id, "wallpaper" | "apps") && self.tile_page(id).is_none())
            .collect()
    }

    pub(crate) fn put_tile(&mut self, id: WidgetId, on: bool, fx: &mut Vec<Effect>) {
        if matches!(self.open, Some(Open { place: Place::Menu(Menu::Cluster(_)), .. })) {
            self.set_open(None, fx);
        }
        let page = if self.extra_page().is_some_and(|p| !p.id.is_empty()) { 0 } else { self.page_index() };
        let pill = &mut self.config.pill;
        pill.remove_tile(id);
        if on {
            pill.list(page).push(id.into());
            // Người dùng từng tắt thẻ Hôm nay bằng khoá riêng của nó.
            if id == "calendar" && !pill.today {
                pill.today = true;
                fx.push(Effect::EditConfig(Edit::Put("pill".into(), "today".into(), Value::Bool(true))));
            }
            if let Some(s) = self.settings.as_mut().filter(|s| matches!(s.tab,crate::settings::Tab::Tiles | crate::settings::Tab::Pill)) {
                s.picked = Some(id);
                let turn = s.pill_reveal.map_or(1, |(_, t)| t.wrapping_add(1));
                s.pill_reveal = Some((id, turn));
            }
        } else if let Some(s) = self.settings.as_mut().filter(|s| s.picked == Some(id)) {
            s.picked = None;
        }
        self.save_tiles(fx);
    }

    fn save_tiles(&self, fx: &mut Vec<Effect>) {
        if self.config.pill.pages.iter().any(|p| p.id.is_empty()) {
            return self.save_pages(None, fx);
        }
        let list = Value::List(self.config.pill.tiles.clone());
        fx.push(Effect::EditConfig(Edit::Put("pill".into(), "tiles".into(), list)));
    }

    fn save_pages(&self, removed: Option<usize>, fx: &mut Vec<Effect>) {
        let pill = &self.config.pill;
        fx.push(Effect::EditConfig(Edit::PillPages { first: pill.tiles.clone(), pages: pill.pages.clone(), removed }));
    }

    pub(crate) fn sort_tile(&mut self, carried: u64, step: Sorted, fx: &mut Vec<Effect>) {
        if step == Sorted::Start {
            let found = self
                .tiles()
                .into_iter()
                .find(|id| code(id) == carried)
                .map(|id| (id, false))
                .or_else(|| self.spare_tiles().into_iter().find(|id| code(id) == carried).map(|id| (id, true)));
            if let Some((id, from_spare)) = found {
                self.tile_sorting = Some(TileSorting {
                    id,
                    away: from_spare,
                    from_spare,
                    before: self.config.pill.clone(),
                    page: self.page_index(),
                });
                self.keep_panel(true);
            }
            return;
        }
        let page = self.page_index();
        let Some(sorting) = &mut self.tile_sorting else { return };
        let id = sorting.id;
        match step {
            Sorted::Start | Sorted::Over(_) => {}
            Sorted::Near(slot, after) => {
                sorting.away = false;
                if id == "calendar" && !self.config.pill.today {
                    self.config.pill.today = true;
                }
                let dest = (0..=self.config.pill.pages.len()).find(|&i| page_slot(i) == slot).unwrap_or(page);
                if dest > 0 && !self.config.pill.pages[dest - 1].id.is_empty() {
                    return;
                }
                self.config.pill.remove_tile(id);
                let o = self.config.pill.list(dest);
                let at = o.iter().position(|x| code(x) == slot).map_or(o.len(), |i| i + usize::from(after));
                o.insert(at, id.into());
                if page != dest { self.select_page(dest); }
            }
            Sorted::Away => {
                sorting.away = true;
                if sorting.from_spare {
                    self.config.pill.tiles.clone_from(&sorting.before.tiles);
                    self.config.pill.pages.clone_from(&sorting.before.pages);
                    self.config.pill.today = sorting.before.today;
                } else {
                    self.config.pill.remove_tile(id);
                }
            }
            Sorted::Cancel => {
                self.config.pill.tiles = std::mem::take(&mut sorting.before.tiles);
                self.config.pill.pages = std::mem::take(&mut sorting.before.pages);
                self.config.pill.today = sorting.before.today;
                self.pill_page = sorting.page;
            }
            Sorted::Drop => {
                let today_changed = self.config.pill.today != sorting.before.today;
                let moved = sorting.before.tiles != self.config.pill.tiles || sorting.before.pages != self.config.pill.pages;
                let away = sorting.away;
                if today_changed {
                    fx.push(Effect::EditConfig(Edit::Put(
                        "pill".into(),
                        "today".into(),
                        Value::Bool(self.config.pill.today),
                    )));
                }
                if moved {
                    self.save_tiles(fx);
                }
                if away
                    && let Some(s) = self.settings.as_mut().filter(|s| s.picked == Some(id))
                {
                    s.picked = None;
                }
            }
        }
        if matches!(step, Sorted::Drop | Sorted::Cancel) {
            self.tile_sorting = None;
            self.keep_panel(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{self, Config};
    use crate::data::Saved;
    use crate::msg::{Action, Msg, Page};
    use crate::settings::{Do, Tab};

    fn app() -> App {
        let mut app = App::new(Config::default(), Saved::default());
        app.config.pill.pages.clear();
        app.config.pill.tiles = ["agent", "todos", "shelf", "calendar"].map(String::from).into();
        app
    }

    fn run(app: &mut App, what: Do) -> Vec<Effect> {
        app.on(app.now + 10, Msg::Do(0, Action::Settings(what)))
    }

    fn step(app: &mut App, id: &str, step: Sorted) -> Vec<Effect> {
        run(app, Do::TileSort { id: code(id), step })
    }

    fn put(key: &str, value: Value) -> Effect {
        Effect::EditConfig(Edit::Put("pill".into(), key.into(), value))
    }

    fn list(ids: &[&str]) -> Value {
        Value::List(ids.iter().map(|s| s.to_string()).collect())
    }

    #[test]
    fn pages_round_trip_without_losing_comments_or_loading_missing_plugins() {
        let src = "[pill]\ntiles = ['todos'] # đầu\n[[pill.pages]]\nname = 'Máy' # tên\ntiles = ['todos','network','plugin-da-go']\n";
        let mut app = App::new(config::parse(src).unwrap(), Saved::default());
        assert_eq!(app.tiles(), ["todos"]);
        run(&mut app, Do::PillPage(2));
        assert_eq!(app.tiles(), ["network"]);
        assert!(!app.spare_tiles().contains(&"todos"));
        let mut fx = vec![];
        app.rename_page("Mạng", &mut fx);
        let Effect::EditConfig(edit) = &fx[0] else { panic!() };
        let out = config::edit(src, edit).unwrap();
        assert!(out.contains("# tên") && out.contains("# đầu"));
        assert_eq!(config::parse(&out).unwrap().pill, app.config.pill);
        for _ in 0..8 {
            run(&mut app, Do::AddPage(true));
            run(&mut app, Do::AddPage(false));
        }
        assert_eq!(app.config.pill.pages.len(), 5);
        assert_eq!(app.config.pill.pages.iter().filter(|p| p.id == "lyrics").count(), 1);
    }

    #[test]
    fn default_lyrics_migrate_once_respect_capacity_and_stay_deleted() {
        for src in ["", "[pill]\n", config::DEFAULT] {
            assert_eq!(config::parse(src).unwrap().pill.pages, Config::default().pill.pages);
        }
        let custom = "[[pill.pages]]\nname = 'Máy' # ghi chú\ntiles = ['network']\n";
        let full = custom.repeat(MAX_PAGES - 1);
        let pages = config::parse(&full).unwrap().pill.pages;
        assert_eq!(pages.len(), MAX_PAGES - 1);
        assert!(pages.iter().all(|p| p.name == "Máy"));
        let mut src = custom.to_string();
        let mut app = App::new(config::parse(&src).unwrap(), Saved::default());
        assert_eq!(app.config.pill.pages[0].id, "lyrics");
        assert_eq!(app.config.pill.pages[1].name, "Máy");
        for action in [Do::PillPage(1), Do::DeletePage(false), Do::AddPage(true), Do::AddPage(true)] {
            for effect in run(&mut app, action) {
                if let Effect::EditConfig(e) = effect { src = config::edit(&src, &e).unwrap(); }
            }
            let cfg = config::parse(&src).unwrap();
            assert_eq!(cfg.pill, app.config.pill);
            assert!(src.contains("# ghi chú"));
            app = App::new(cfg, Saved::default());
            app.select_page(1);
        }
        assert_eq!(app.config.pill.pages.len(), 2);
        assert_eq!(app.config.pill.pages[1].id, "lyrics");
    }

    #[test]
    fn adding_and_deleting_pages_keeps_adjacent_notes() {
        let mut src = "[pill]\ntiles = [\n # còn ở trang đầu\n 'todos',\n]\n[t3code]\nenabled = false\n".to_owned();
        let mut app = App::new(config::parse(&src).unwrap(), Saved::default());
        for action in [Do::AddPage(false), Do::AddPage(true), Do::PillPage(1), Do::DeletePage(false), Do::DeletePage(false)] {
            for effect in run(&mut app, action) {
                if let Effect::EditConfig(edit) = effect {
                    src = config::edit(&src, &edit).unwrap();
                }
            }
            assert_eq!(config::parse(&src).unwrap().pill, app.config.pill);
            assert!(src.contains("# còn ở trang đầu") && src.contains("[t3code]"));
        }
        assert!(!src.contains("[[pill.pages]]"));
    }

    #[test]
    fn page_confirmation_cannot_delete_the_replacement_page_after_reload() {
        use crate::msg::Event;
        let mut app = app();
        run(&mut app, Do::Tiles(None));
        run(&mut app, Do::AddPage(false));
        run(&mut app, Do::Tile("network", true));
        run(&mut app, Do::DeletePage(false));
        assert!(app.settings.as_ref().unwrap().delete_page);
        let mut fresh = app.config.clone();
        fresh.pill.pages[0].tiles = vec!["music".into()];
        app.on(50, Msg::Event(Event::Config(Box::new(fresh.clone()))));
        assert!(!app.settings.as_ref().unwrap().delete_page);
        run(&mut app, Do::DeletePage(true));
        assert_eq!(app.config.pill, fresh.pill);
    }

    #[test]
    fn reloading_pages_during_sort_cannot_restore_a_deleted_page() {
        use crate::msg::Event;
        for end in [Sorted::Cancel, Sorted::Drop] {
            let mut app = app();
            run(&mut app, Do::Tiles(None));
            run(&mut app, Do::AddPage(false));
            run(&mut app, Do::PillPage(0));
            step(&mut app, "todos", Sorted::Start);
            step(&mut app, "todos", Sorted::Near(page_slot(1), false));
            let mut fresh = Config::default();
            fresh.pill.pages.clear();
            app.on(50, Msg::Event(Event::Config(Box::new(fresh.clone()))));
            step(&mut app, "todos", Sorted::Away);
            let fx = step(&mut app, "todos", end);
            assert_eq!(app.config.pill, fresh.pill);
            assert!(!fx.iter().any(|e| matches!(e, Effect::EditConfig(_))));
            assert!(app.tile_sorting.is_none());
        }
    }

    #[test]
    fn move_between_pages_cancel_confirm_delete_and_return_to_stock() {
        let mut app = app();
        run(&mut app, Do::Tiles(None));
        run(&mut app, Do::AddPage(false));
        for end in [Sorted::Cancel, Sorted::Drop] {
            run(&mut app, Do::PillPage(0));
            step(&mut app, "todos", Sorted::Start);
            step(&mut app, "todos", Sorted::Near(page_slot(1), false));
            assert_eq!(app.tiles(), ["todos"]);
            assert!(!app.config.pill.tiles.iter().any(|x| x == "todos"));
            step(&mut app, "todos", end);
            assert_eq!(app.tile_page("todos"), Some(usize::from(end == Sorted::Drop)));
        }
        run(&mut app, Do::DeletePage(false));
        assert!(app.settings.as_ref().unwrap().delete_page);
        assert_eq!(app.page_index(), 1);
        run(&mut app, Do::DeletePage(true));
        assert_eq!(app.page_index(), 0);
        assert!(app.spare_tiles().contains(&"todos"));
    }

    #[test]
    fn code_sources_follow_the_visible_page() {
        let mut app = app();
        app.config.pill.tiles = vec!["project".into()];
        app.config.pill.pages.push(PillPage { tiles: vec!["dev_ports".into()], ..Default::default() });
        app.on(1, Msg::Do(0, Action::Open(Place::Panel(Page::Home))));
        let look = app.coding.private.look;
        assert!(look.project && !look.ports && !look.containers);
        run(&mut app, Do::PillPage(1));
        let look = app.coding.private.look;
        assert!(!look.project && look.ports && look.containers);
    }

    #[test]
    fn page_only_widget_sleeps_offscreen_and_selection_survives_dismiss() {
        let mut app = app();
        app.config.pill.pages.push(PillPage { tiles: vec!["network".into()], ..Default::default() });
        let open = Msg::Do(0, Action::Open(Place::Panel(Page::Home)));
        app.on(1, open.clone());
        assert!(!app.tile_visible("network"));
        run(&mut app, Do::PillPage(1));
        assert!(app.tile_visible("network"));
        app.on(30, Msg::Do(0, Action::Dismiss));
        assert!(!app.tile_visible("network"));
        app.on(40, open);
        assert!(app.tile_visible("network"));
    }

    #[test]
    fn default_order_reads_the_same_from_the_sample_file_and_from_an_old_one() {
        let usual = Config::default().pill.tiles;
        assert_eq!(config::parse(config::DEFAULT).unwrap().pill.tiles, usual);
        assert_eq!(config::parse("[pill]\nopen_by = \"click\"\n").unwrap().pill.tiles, usual);
        assert!(usual.iter().all(|id| widget::find_tile(id).is_some()), "{usual:?}");

        // Người đã tắt thẻ Hôm nay bằng khoá cũ thì vẫn tắt.
        let mut app = App::new(config::parse("[pill]\ntoday = false\n").unwrap(), Saved::default());
        assert!(!app.tiles().contains(&"calendar"));
        assert!(app.spare_tiles().contains(&"calendar"));
        let fx = run(&mut app, Do::Tile("calendar", true));
        assert!(fx.contains(&put("today", Value::Bool(true))));
        assert_eq!(app.tiles().last(), Some(&"calendar"));
    }

    #[test]
    fn a_tile_moves_while_dragged_and_is_saved_when_dropped() {
        let mut app = app();
        step(&mut app, "shelf", Sorted::Start);
        assert_eq!(step(&mut app, "shelf", Sorted::Near(code("agent"), false)), [], "chưa thả thì chưa ghi file");
        assert_eq!(app.tiles(), ["shelf", "agent", "todos", "calendar"]);
        step(&mut app, "shelf", Sorted::Near(code("agent"), true));
        assert_eq!(app.tiles(), ["agent", "shelf", "todos", "calendar"]);
        assert_eq!(step(&mut app, "shelf", Sorted::Drop), [put("tiles", list(&["agent", "shelf", "todos", "calendar"]))]);
        assert!(app.tile_sorting.is_none());

        step(&mut app, "todos", Sorted::Start);
        step(&mut app, "todos", Sorted::Away);
        assert_eq!(app.tiles(), ["agent", "shelf", "calendar"]);
        assert_eq!(step(&mut app, "todos", Sorted::Cancel), []);
        assert_eq!(app.tiles(), ["agent", "shelf", "todos", "calendar"]);

        step(&mut app, "todos", Sorted::Start);
        step(&mut app, "todos", Sorted::Away);
        assert_eq!(step(&mut app, "todos", Sorted::Drop), [put("tiles", list(&["agent", "shelf", "calendar"]))]);
        assert!(app.spare_tiles().contains(&"todos"));
    }

    #[test]
    fn dragging_a_tile_out_keeps_the_panel_open_until_the_drop() {
        let mut app = app();
        app.on(0, Msg::Do(0, Action::PillEnter));
        app.on(1_000, Msg::Event(crate::msg::Event::Wake));
        let open = |app: &App| matches!(app.open, Some(Open { place: Place::Panel(Page::Home), .. }));
        assert!(open(&app));
        step(&mut app, "shelf", Sorted::Start);
        step(&mut app, "shelf", Sorted::Away);
        let now = app.now;
        app.on(now, Msg::Do(0, Action::PillLeave));
        app.on(now + 5_000, Msg::Event(crate::msg::Event::Wake));
        assert!(open(&app), "đang kéo thì bảng không được đóng");
        step(&mut app, "shelf", Sorted::Drop);
        let now = app.now;
        app.on(now + 5_000, Msg::Event(crate::msg::Event::Wake));
        assert!(!open(&app), "thả ở ngoài thì bảng đóng như khi rời pill");
    }

    #[test]
    fn widgets_in_the_pill_are_read_only_while_the_home_page_is_open() {
        let mut app = app();
        app.config.pill.tiles = ["network", "todos"].map(String::from).into();
        let wanted = |fx: &[Effect]| {
            fx.iter().rev().find_map(|e| match e {
                Effect::Widgets(on, _) => Some(on.contains(&"network")),
                _ => None,
            })
        };
        let open = |page| Msg::Do(0, Action::Open(Place::Panel(page)));
        assert_eq!(wanted(&app.on(10, open(Page::Home))), Some(true));
        assert_eq!(wanted(&app.on(20, open(Page::Todos))), Some(false));
        app.on(30, open(Page::Home));
        assert_eq!(wanted(&app.on(40, Msg::Do(0, Action::Dismiss))), Some(false));
    }

    #[test]
    fn a_tile_opens_its_own_line_in_settings_and_removing_it_clears_the_pick() {
        let mut app = app();
        run(&mut app, Do::Tiles(Some("shelf")));
        let s = app.settings.as_ref().unwrap();
        assert_eq!((s.tab, s.picked), (Tab::Tiles, Some("shelf")));
        run(&mut app, Do::Tile("shelf", false));
        assert_eq!(app.settings.as_ref().unwrap().picked, None);
        assert_eq!(app.tiles(), ["agent", "todos", "calendar"]);
    }

    #[test]
    fn dragging_a_spare_tile_into_the_middle_outside_or_cancelling() {
        let mut app = app();
        let edits = |fx: Vec<Effect>| fx.into_iter().filter(|e| matches!(e, Effect::EditConfig(_))).collect::<Vec<_>>();
        assert!(app.spare_tiles().contains(&"network"));

        // Kéo từ kho vào giữa pill rồi thả: nằm đúng chỗ và ghi file.
        assert_eq!(edits(step(&mut app, "network", Sorted::Start)), []);
        assert!(app.tile_sorting.as_ref().expect("phải nhận mục đang ở kho").away);
        assert_eq!(app.tiles(), ["agent", "todos", "shelf", "calendar"]);
        assert_eq!(edits(step(&mut app, "network", Sorted::Near(code("todos"), false))), []);
        assert!(!app.tile_sorting.as_ref().unwrap().away);
        assert_eq!(app.tiles(), ["agent", "network", "todos", "shelf", "calendar"]);
        assert_eq!(
            edits(step(&mut app, "network", Sorted::Drop)),
            [put("tiles", list(&["agent", "network", "todos", "shelf", "calendar"]))]
        );
        assert!(app.tile_sorting.is_none());

        // Kéo từ kho vào pill rồi ra ngoài và thả: không đổi gì, không ghi file.
        step(&mut app, "disks", Sorted::Start);
        step(&mut app, "disks", Sorted::Near(code("shelf"), true));
        assert_eq!(app.tiles(), ["agent", "network", "todos", "shelf", "disks", "calendar"]);
        step(&mut app, "disks", Sorted::Away);
        assert_eq!(app.tiles(), ["agent", "network", "todos", "shelf", "calendar"]);
        assert_eq!(edits(step(&mut app, "disks", Sorted::Drop)), []);
        assert!(app.spare_tiles().contains(&"disks"));

        // Kéo từ kho rồi thả ngay ngoài pill: không đổi gì.
        step(&mut app, "disks", Sorted::Start);
        assert_eq!(edits(step(&mut app, "disks", Sorted::Drop)), []);
        assert_eq!(app.tiles(), ["agent", "network", "todos", "shelf", "calendar"]);

        // Kéo từ kho vào pill rồi bấm Esc: trả lại như trước, không ghi file.
        step(&mut app, "disks", Sorted::Start);
        step(&mut app, "disks", Sorted::Near(code("agent"), false));
        assert_eq!(app.tiles()[0], "disks");
        assert_eq!(edits(step(&mut app, "disks", Sorted::Cancel)), []);
        assert_eq!(app.tiles(), ["agent", "network", "todos", "shelf", "calendar"]);
        assert!(app.tile_sorting.is_none());
    }

    #[test]
    fn dragging_calendar_from_spare_re_enables_today_only_when_dropped_inside() {
        let mut app = App::new(config::parse("[pill]\ntoday = false\n").unwrap(), Saved::default());
        app.config.pill.tiles = ["agent", "todos", "calendar"].map(String::from).into();
        let edits = |fx: Vec<Effect>| fx.into_iter().filter(|e| matches!(e, Effect::EditConfig(_))).collect::<Vec<_>>();
        assert!(!app.tiles().contains(&"calendar"));
        assert!(app.spare_tiles().contains(&"calendar"));

        // Kéo vào rồi Esc -> vẫn tắt today, không đổi gì.
        step(&mut app, "calendar", Sorted::Start);
        step(&mut app, "calendar", Sorted::Near(code("agent"), false));
        assert!(app.tiles().contains(&"calendar"), "đang kéo trong pill phải thấy ô Lịch");
        assert_eq!(edits(step(&mut app, "calendar", Sorted::Cancel)), []);
        assert!(!app.config.pill.today);
        assert!(!app.tiles().contains(&"calendar"));

        // Kéo vào rồi kéo ra ngoài thả -> không đổi gì, không ghi gì.
        step(&mut app, "calendar", Sorted::Start);
        step(&mut app, "calendar", Sorted::Near(code("agent"), false));
        step(&mut app, "calendar", Sorted::Away);
        assert!(!app.tiles().contains(&"calendar"));
        assert_eq!(edits(step(&mut app, "calendar", Sorted::Drop)), []);
        assert!(!app.config.pill.today);

        // Kéo vào giữa rồi thả -> bật lại today và ghi đúng vị trí mới.
        step(&mut app, "calendar", Sorted::Start);
        step(&mut app, "calendar", Sorted::Near(code("agent"), true));
        let fx = edits(step(&mut app, "calendar", Sorted::Drop));
        assert!(app.config.pill.today);
        assert_eq!(app.tiles(), ["agent", "calendar", "todos"]);
        assert!(fx.contains(&put("today", Value::Bool(true))), "{fx:?}");
        assert!(fx.contains(&put("tiles", list(&["agent", "calendar", "todos"]))), "{fx:?}");
    }

    #[test]
    fn clicking_a_spare_tile_on_pill_tab_appends_picks_and_requests_reveal() {
        let mut app = app();
        run(&mut app, Do::Open(Tab::Pill));
        let fx = run(&mut app, Do::Tile("network", true));
        assert!(fx.contains(&put("tiles", list(&["agent", "todos", "shelf", "calendar", "network"]))));
        let s = app.settings.as_ref().unwrap();
        assert_eq!(s.picked, Some("network"));
        assert_eq!(s.pill_reveal.map(|(id, _)| id), Some("network"));
        let t1 = s.pill_reveal.unwrap().1;
        run(&mut app, Do::Tile("disks", true));
        let s = app.settings.as_ref().unwrap();
        assert_eq!(s.picked, Some("disks"));
        assert_eq!(s.pill_reveal, Some(("disks", t1 + 1)));
    }

    #[test]
    fn pill_preview_in_settings_polls_pill_widgets_and_ticks_media_until_left() {
        use crate::data::Media;
        let mut app = app();
        app.config.pill.tiles = ["music", "network", "todos"].map(String::from).into();
        app.media = Some(Media {
            title: "Bài mẫu".into(),
            artist: "Ca sĩ".into(),
            album: String::new(),
            cover: None,
            backdrop: None,
            playing: true,
            can_prev: true,
            can_next: true,
            can_seek: true,
            video: false,
            position: 5_200,
            length: 120_000,
            at: 0,
        });
        let wanted = |fx: &[Effect]| {
            fx.iter().rev().find_map(|e| match e {
                Effect::Widgets(on, _) => Some(on.contains(&"network")),
                _ => None,
            })
        };
        let wakes = |fx: &[Effect]| {
            fx.iter().rev().find_map(|e| match e {
                Effect::Wake(t) => Some(*t),
                _ => None,
            })
        };
        // Mở Cài đặt -> Pill ("Sắp xếp ô"): bật nguồn tiện ích trong pill và đặt hẹn giờ giây kế cho nhạc.
        let fx = app.on(100, Msg::Do(0, Action::Settings(Do::Tiles(None))));
        assert_eq!(wanted(&fx), Some(true));
        assert_eq!(wakes(&fx), Some(Some(800)), "phải đánh thức đúng mốc giây kế của bài hát");

        // Chuyển sang "Kiểu dáng": dừng đọc nguồn chỉ dùng cho pill giả lập.
        let fx = app.on(200, Msg::Do(0, Action::Settings(Do::Arrange(false))));
        assert_eq!(wanted(&fx), Some(false));
    }
}
