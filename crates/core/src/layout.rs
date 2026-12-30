//! Bố cục cửa sổ: xếp nhanh các cửa sổ của một màn hình, và nhớ chỗ đứng của mọi cửa sổ thành bố cục có tên.
//! Ở đây chỉ tính toán, `platform::arrange` mới chạm vào cửa sổ thật.

use serde::{Deserialize, Serialize};

use crate::app::App;
use crate::data::{AppEntry, MonitorId, Ms, Rect, WindowId};
use crate::msg::Effect;
use crate::search;

/// Khe giữa hai cửa sổ và giữa cửa sổ với mép, tính ở tỉ lệ 100 %.
pub const GAP: f32 = 8.0;
pub const MAX_LAYOUTS: usize = 12;
/// Chờ app vừa mở hiện cửa sổ.
const WAIT_MS: Ms = 10_000;
const FEEDBACK_MS: Ms = 1_500;

/// Phần của vùng làm việc: trái, trên, rộng, cao, đều từ 0 tới 1.
pub type Cell = [f32; 4];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grid {
    Halves,
    Thirds,
    Main,
    Quarters,
}

impl Grid {
    pub const ALL: [Grid; 4] = [Grid::Halves, Grid::Thirds, Grid::Main, Grid::Quarters];

    pub fn name(self) -> &'static str {
        match self {
            Grid::Halves => crate::t!("Hai cột", "Two columns"),
            Grid::Thirds => crate::t!("Ba cột", "Three columns"),
            Grid::Main => crate::t!("Một lớn hai nhỏ", "One large, two small"),
            Grid::Quarters => crate::t!("Bốn ô", "Grid"),
        }
    }

    /// Cửa sổ dùng gần nhất vào ô đầu tiên.
    pub fn cells(self) -> &'static [Cell] {
        const T: f32 = 1.0 / 3.0;
        match self {
            Grid::Halves => &[[0.0, 0.0, 0.5, 1.0], [0.5, 0.0, 0.5, 1.0]],
            Grid::Thirds => &[[0.0, 0.0, T, 1.0], [T, 0.0, T, 1.0], [2.0 * T, 0.0, T, 1.0]],
            Grid::Main => &[[0.0, 0.0, 0.6, 1.0], [0.6, 0.0, 0.4, 0.5], [0.6, 0.5, 0.4, 0.5]],
            Grid::Quarters => &[[0.0, 0.0, 0.5, 0.5], [0.5, 0.0, 0.5, 0.5], [0.0, 0.5, 0.5, 0.5], [0.5, 0.5, 0.5, 0.5]],
        }
    }
}

/// Chỗ của một ô trên màn hình, chừa `gap` px ở mép và giữa các ô.
pub fn place(cell: Cell, work: Rect, gap: i32) -> Rect {
    let (w, h) = ((work.w - gap) as f32, (work.h - gap) as f32);
    let at = |v: f32, room: f32| (v * room).round() as i32;
    let (x0, y0) = (at(cell[0], w), at(cell[1], h));
    let (x1, y1) = (at(cell[0] + cell[2], w), at(cell[1] + cell[3], h));
    Rect { x: work.x + gap + x0, y: work.y + gap + y0, w: x1 - x0 - gap, h: y1 - y0 - gap }
}

/// Đổi chỗ đứng thật ra phần của vùng làm việc, để màn hình khác cỡ vẫn dùng lại được.
pub fn cell_of(r: Rect, work: Rect) -> Cell {
    let (w, h) = (work.w.max(1) as f32, work.h.max(1) as f32);
    [(r.x - work.x) as f32 / w, (r.y - work.y) as f32 / h, r.w as f32 / w, r.h as f32 / h]
}

/// Chỗ thật của một phần vùng làm việc, luôn nằm trong vùng đó.
pub fn rect_of(cell: Cell, work: Rect) -> Rect {
    let size = |v: f32, room: i32| ((v * room as f32).round() as i32).clamp(1, room.max(1));
    let (w, h) = (size(cell[2], work.w), size(cell[3], work.h));
    let at = |v: f32, room: i32, len: i32| ((v * room as f32).round() as i32).clamp(0, room - len);
    Rect { x: work.x + at(cell[0], work.w, w), y: work.y + at(cell[1], work.h, h), w, h }
}

/// Giữ nguyên nếu còn kéo được thanh tiêu đề, kể cả khi khung trải qua hai màn hình.
pub fn on_screen(r: Rect, works: &[Rect]) -> Rect {
    let overlap = |x: i32, w: i32, a: i32, b: i32| (x + w).min(a + b) - x.max(a);
    let distance = |m: &&Rect| {
        let dx = overlap(r.x, r.w, m.x, m.w);
        let dy = overlap(r.y, r.h.min(32), m.y, m.h);
        i64::from(dx.min(0)).pow(2) + i64::from(dy.min(0)).pow(2)
    };
    if works.iter().any(|m| overlap(r.x, r.w, m.x, m.w) >= r.w.min(64) && overlap(r.y, r.h.min(32), m.y, m.h) >= r.h.min(16)) {
        return r;
    }
    let Some(m) = works.iter().min_by_key(distance) else { return r };
    let (w, h) = (r.w.min(m.w), r.h.min(m.h));
    Rect { x: r.x.clamp(m.x, m.x + m.w - w), y: r.y.clamp(m.y, m.y + m.h - h), w, h }
}

/// Chỗ đứng của một cửa sổ.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Spot {
    pub monitor: MonitorId,
    pub cell: Cell,
    /// Đang phóng to hết màn hình.
    pub max: bool,
}

/// Một cửa sổ trong bố cục đã lưu. Không giữ tên cửa sổ.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Seat {
    /// Mã băm của [`AppEntry::id`]: file lưu không được chứa đường dẫn của người dùng.
    pub app: String,
    pub spot: Spot,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Layout {
    pub id: u32,
    pub name: String,
    /// Cửa sổ dùng gần nhất đứng trước.
    pub seats: Vec<Seat>,
}

/// Phần chỉ sống trong RAM.
#[derive(Default)]
pub struct State {
    /// Vừa xếp xong, còn đưa về chỗ cũ được.
    pub undo: bool,
    /// Tên đang chờ đọc chỗ đứng của các cửa sổ.
    saving: Option<String>,
    /// Chỗ dành cho cửa sổ của app vừa mở, và hạn chờ.
    waiting: Option<(Vec<Seat>, Ms)>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Do {
    Grid(Grid),
    Undo,
    Save(String),
    Use(u32),
    Remove(u32),
}

/// Việc `platform` phải làm.
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    /// Đọc chỗ đứng, trả lời bằng [`crate::msg::Event::Spots`].
    Read(Vec<WindowId>),
    /// Xếp các cửa sổ này, dùng gần nhất đứng trước, vào các ô của màn hình.
    Grid(Grid, MonitorId, Vec<WindowId>),
    /// `false` là thêm vào lần xếp trước, để hoàn tác một lần là về hết.
    Put(Vec<(WindowId, Spot)>, bool),
    Undo,
}

/// Cửa sổ đang hiện, dùng gần nhất đứng trước, kèm app của nó.
fn shown(apps: &[AppEntry]) -> Vec<(&AppEntry, WindowId, MonitorId)> {
    let mut all: Vec<_> = apps.iter().flat_map(|a| a.windows.iter().filter(|w| !w.minimized).map(move |w| (a, w))).collect();
    all.sort_by_key(|(_, w)| std::cmp::Reverse((w.active, w.used)));
    all.into_iter().map(|(a, w)| (a, w.id, w.monitor)).collect()
}

/// Ghép chỗ đã lưu với cửa sổ đang mở của đúng app đó. Trả cả những chỗ chưa có cửa sổ.
fn seat(seats: &[Seat], apps: &[AppEntry], taken: &[WindowId]) -> (Vec<(WindowId, Spot)>, Vec<Seat>) {
    let mut put: Vec<(WindowId, Spot)> = Vec::new();
    let mut left = Vec::new();
    for s in seats {
        let free = apps
            .iter()
            .filter(|a| search::trace(&a.id) == s.app)
            .flat_map(|a| &a.windows)
            .filter(|w| !taken.contains(&w.id) && put.iter().all(|(id, _)| *id != w.id))
            .min_by_key(|w| w.minimized);
        match free {
            Some(w) => put.push((w.id, s.spot)),
            None => left.push(s.clone()),
        }
    }
    (put, left)
}

impl App {
    /// Số cửa sổ đang hiện trên một màn hình.
    pub fn windows_on(&self, monitor: MonitorId) -> usize {
        self.apps.iter().flat_map(|a| &a.windows).filter(|w| !w.minimized && w.monitor == monitor).count()
    }

    /// App của một chỗ đã lưu, nếu máy còn app đó.
    pub fn seat_app(&self, seat: &Seat) -> Option<&str> {
        let ids = self.apps.iter().map(|a| a.id.as_str()).chain(self.start.apps.iter().map(|a| a.id.as_str()));
        ids.into_iter().find(|id| search::trace(id) == seat.app)
    }

    pub(crate) fn layout_do(&mut self, now: Ms, monitor: MonitorId, what: Do, fx: &mut Vec<Effect>) {
        match what {
            Do::Grid(grid) => {
                self.layout.waiting = None;
                let here = shown(&self.apps).into_iter().filter(|w| w.2 == monitor).map(|w| w.1).collect::<Vec<_>>();
                if !here.is_empty() {
                    self.layout.undo = true;
                    fx.push(Effect::Layout(Ask::Grid(grid, monitor, here)));
                }
            }
            Do::Undo => {
                self.layout.undo = false;
                self.layout.waiting = None;
                fx.push(Effect::Layout(Ask::Undo));
            }
            Do::Save(name) => {
                let ids: Vec<WindowId> = shown(&self.apps).into_iter().map(|w| w.1).collect();
                let name = name.trim();
                let free = || (1..).map(|i| crate::tf!("Bố cục {i}", "Layout {i}")).find(|n| self.saved.layouts.iter().all(|l| l.name != *n));
                let name = if name.is_empty() { free().unwrap_or_default() } else { name.chars().take(40).collect() };
                if ids.is_empty() || (self.saved.layouts.len() >= MAX_LAYOUTS && self.saved.layouts.iter().all(|l| l.name != name)) {
                    let why = if ids.is_empty() {
                        crate::t!("Chưa có cửa sổ nào để nhớ", "No windows to save")
                    } else {
                        crate::t!("Đã đủ 12 bố cục, bỏ bớt một cái", "Limit of 12 layouts. Remove one first.")
                    };
                    self.state.pill.show_said(now, why.into(), FEEDBACK_MS);
                    return;
                }
                self.layout.saving = Some(name);
                fx.push(Effect::Layout(Ask::Read(ids)));
            }
            Do::Use(id) => {
                let Some(l) = self.saved.layouts.iter().find(|l| l.id == id) else { return };
                let (put, left) = seat(&l.seats, &self.apps, &[]);
                let mut opened = Vec::new();
                for s in &left {
                    // Mỗi app mở một lần: cửa sổ thứ hai của nó thường do chính nó mở lại.
                    if let Some(app) = self.seat_app(s).map(str::to_string)
                        && !opened.contains(&app)
                    {
                        opened.push(app);
                    }
                }
                let name = l.name.clone();
                self.layout.undo = !put.is_empty() || !opened.is_empty();
                self.layout.waiting = (!opened.is_empty()).then_some((left, now + WAIT_MS));
                fx.push(Effect::Layout(Ask::Put(put, true)));
                fx.extend(opened.into_iter().map(Effect::Launch));
                self.set_open(None, fx);
                self.state.pill.show_said(now, name, FEEDBACK_MS);
            }
            Do::Remove(id) => {
                self.saved.layouts.retain(|l| l.id != id);
                fx.push(Effect::Save(Box::new(self.saved.clone())));
            }
        }
    }

    /// Đã đọc xong chỗ đứng của các cửa sổ cho bố cục đang lưu.
    pub(crate) fn layout_read(&mut self, now: Ms, spots: Vec<(WindowId, Spot)>, fx: &mut Vec<Effect>) {
        let Some(name) = self.layout.saving.take() else { return };
        let owner = |id: WindowId| self.apps.iter().find(|a| a.windows.iter().any(|w| w.id == id));
        let seats: Vec<Seat> =
            spots.into_iter().filter_map(|(id, spot)| Some(Seat { app: search::trace(&owner(id)?.id), spot })).collect();
        if seats.is_empty() {
            return;
        }
        // Trùng tên là lưu đè, để cập nhật một bố cục đã có.
        match self.saved.layouts.iter_mut().find(|l| l.name == name) {
            Some(l) => l.seats = seats,
            None => {
                let id = self.saved.layouts.iter().map(|l| l.id).max().unwrap_or(0) + 1;
                self.saved.layouts.push(Layout { id, name, seats });
            }
        }
        fx.push(Effect::Save(Box::new(self.saved.clone())));
        self.state.pill.show_said(now, crate::t!("Đã nhớ bố cục", "Layout saved").into(), FEEDBACK_MS);
    }

    /// Danh sách cửa sổ vừa đổi: app đang chờ hiện ra thì đưa vào chỗ của nó.
    pub(crate) fn layout_apps(&mut self, now: Ms, before: &[WindowId], fx: &mut Vec<Effect>) {
        let Some((seats, until)) = self.layout.waiting.take() else { return };
        if now > until {
            return;
        }
        let (put, left) = seat(&seats, &self.apps, before);
        if !put.is_empty() {
            fx.push(Effect::Layout(Ask::Put(put, false)));
        }
        if !left.is_empty() {
            self.layout.waiting = Some((left, until));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::data::{AppWindow, Saved};
    use crate::msg::{Action, Event, Msg};

    const WORK: Rect = Rect { x: 0, y: 48, w: 1920, h: 1032 };

    #[test]
    fn cells_fill_the_work_area_with_one_gap_everywhere() {
        for (work, gap) in [(WORK, 8), (Rect { x: -2560, y: -300, w: 2560, h: 1368 }, 10), (Rect { x: 0, y: 0, w: 1535, h: 815 }, 12)] {
            for grid in Grid::ALL {
                let all: Vec<Rect> = grid.cells().iter().map(|c| place(*c, work, gap)).collect();
                for (i, a) in all.iter().enumerate() {
                    assert!(a.x >= work.x + gap && a.y >= work.y + gap && a.w > 0 && a.h > 0, "{grid:?} {a:?}");
                    assert!(a.x + a.w <= work.x + work.w - gap && a.y + a.h <= work.y + work.h - gap, "{grid:?} {a:?}");
                    for b in &all[i + 1..] {
                        let apart = a.x + a.w + gap <= b.x || b.x + b.w + gap <= a.x || a.y + a.h + gap <= b.y || b.y + b.h + gap <= a.y;
                        assert!(apart, "{grid:?} {a:?} {b:?}");
                    }
                }
                let right = all.iter().map(|r| r.x + r.w).max().unwrap();
                let bottom = all.iter().map(|r| r.y + r.h).max().unwrap();
                assert_eq!((right, bottom), (work.x + work.w - gap, work.y + work.h - gap), "{grid:?} sát hai mép");
            }
        }
    }

    #[test]
    fn a_spot_survives_a_change_of_screen() {
        let r = Rect { x: 100, y: 148, w: 900, h: 600 };
        assert_eq!(rect_of(cell_of(r, WORK), WORK), r);
        // Màn hình nhỏ hơn: vẫn nằm trọn bên trong.
        let small = Rect { x: 1920, y: 0, w: 1280, h: 672 };
        let far = Rect { x: 1700, y: 900, w: 900, h: 600 };
        let got = rect_of(cell_of(far, WORK), small);
        assert!(got.x >= 1920 && got.x + got.w <= 3200 && got.y >= 0 && got.y + got.h <= 672, "{got:?}");
    }

    fn entry(id: &str, windows: &[(WindowId, u64)]) -> AppEntry {
        let win = |&(id, used): &(WindowId, u64)| AppWindow {
            id,
            title: "Bí mật".into(),
            monitor: 0,
            minimized: false,
            active: false,
            attention: false,
            used,
        };
        AppEntry { id: id.into(), name: id.into(), icon: None, windows: windows.iter().map(win).collect() }
    }

    fn app(list: Vec<AppEntry>) -> App {
        let mut app = App::new(Config::default(), Saved::default());
        app.on(0, Msg::Event(Event::Apps(list)));
        app
    }

    fn run(app: &mut App, now: Ms, what: Do) -> Vec<Ask> {
        asks(app.on(now, Msg::Do(0, Action::Layout(what))))
    }

    fn asks(fx: Vec<Effect>) -> Vec<Ask> {
        fx.into_iter().filter_map(|e| if let Effect::Layout(a) = e { Some(a) } else { None }).collect()
    }

    #[test]
    fn a_grid_takes_the_most_recent_windows_first() {
        let mut app = app(vec![entry("a", &[(1, 5), (2, 9)]), entry("b", &[(3, 7)])]);
        assert_eq!(run(&mut app, 1, Do::Grid(Grid::Halves)), [Ask::Grid(Grid::Halves, 0, vec![2, 3, 1])]);
        assert!(app.layout.undo);
        assert_eq!(run(&mut app, 2, Do::Undo), [Ask::Undo]);
        assert!(!app.layout.undo);
    }

    #[test]
    fn a_saved_layout_opens_what_is_missing_and_keeps_no_titles() {
        let spot = |x: f32| Spot { monitor: 0, cell: [x, 0.0, 0.5, 1.0], max: false };
        let mut app = app(vec![entry(r"c:\users\an\code.exe", &[(1, 5)]), entry("term", &[(2, 4)])]);
        assert_eq!(run(&mut app, 1, Do::Save(" Viết code ".into())), [Ask::Read(vec![1, 2])]);
        app.on(2, Msg::Event(Event::Spots(vec![(1, spot(0.0)), (2, spot(0.5))])));
        let kept = serde_json::to_string(&app.saved.layouts).unwrap();
        assert!(kept.contains("Viết code") && !kept.contains("Bí mật") && !kept.contains("users"), "{kept}");

        // `term` đã đóng nhưng còn ghim: mở lại, và cửa sổ mới của nó về đúng chỗ.
        app.on(3, Msg::Event(Event::Apps(vec![entry(r"c:\users\an\code.exe", &[(1, 5)]), entry("term", &[])])));
        let fx = app.on(4, Msg::Do(0, Action::Layout(Do::Use(1))));
        assert!(fx.contains(&Effect::Launch("term".into())));
        assert_eq!(asks(fx), [Ask::Put(vec![(1, spot(0.0))], true)]);
        let list = vec![entry(r"c:\users\an\code.exe", &[(1, 5)]), entry("term", &[(9, 6)])];
        assert_eq!(asks(app.on(900, Msg::Event(Event::Apps(list.clone())))), [Ask::Put(vec![(9, spot(0.5))], false)]);
        assert!(asks(app.on(950, Msg::Event(Event::Apps(list)))).is_empty(), "chỉ đặt một lần");

        run(&mut app, 5_000, Do::Remove(1));
        assert!(app.saved.layouts.is_empty());
    }

    #[test]
    fn a_window_that_never_shows_up_is_given_up_on() {
        let spot = Spot { monitor: 0, cell: [0.0, 0.0, 1.0, 1.0], max: true };
        let mut app = app(vec![entry("term", &[])]);
        app.saved.layouts = vec![Layout { id: 1, name: "a".into(), seats: vec![Seat { app: search::trace("term"), spot }] }];
        run(&mut app, 0, Do::Use(1));
        let list = vec![entry("term", &[(9, 6)])];
        assert!(asks(app.on(WAIT_MS + 1, Msg::Event(Event::Apps(list)))).is_empty());
    }

    #[test]
    fn undo_keeps_reachable_titles_and_rescues_lost_ones() {
        let left = Rect { x: -1200, y: 0, w: 1200, h: 900 };
        let r = Rect { x: -1000, y: 30, w: 600, h: 400 };
        assert_eq!(on_screen(r, &[WORK, left]), r);
        assert_eq!(on_screen(r, &[WORK]), Rect { x: 0, y: 48, ..r });
        assert_eq!(on_screen(Rect { x: -3000, ..r }, &[WORK, left]), Rect { x: -1200, ..r });
        assert_eq!(on_screen(Rect { x: 50, y: -100, ..r }, &[WORK]), Rect { x: 50, y: 48, ..r });
        assert_eq!(on_screen(Rect { x: -4000, w: 3000, h: 2000, ..r }, &[WORK]), WORK);
    }

    #[test]
    fn prefer_visible_then_minimized() {
        let mut e = entry("a", &[(1, 1), (2, 2)]);
        e.windows[0].minimized = true;
        let spot = Spot { monitor: 0, cell: Grid::Halves.cells()[0], max: false };
        let s = Seat { app: search::trace("a"), spot };
        assert_eq!(seat(&[s.clone(), s], &[e], &[]).0, [(2, spot), (1, spot)]);
    }

    #[test]
    fn new_grid_cancels_pending_launch() {
        let mut app = app(vec![entry("a", &[(1, 1)])]);
        app.layout.waiting = Some((vec![], WAIT_MS));
        run(&mut app, 1, Do::Grid(Grid::Halves));
        assert!(app.layout.waiting.is_none());
    }

    #[test]
    fn overwrite_at_limit() {
        let mut app = app(vec![entry("a", &[(1, 1)])]);
        app.saved.layouts = (1..=MAX_LAYOUTS as u32).map(|id| Layout { id, name: id.to_string(), seats: vec![] }).collect();
        assert!(run(&mut app, 1, Do::Save("13".into())).is_empty());
        assert_eq!(run(&mut app, 2, Do::Save(" 12 ".into())), [Ask::Read(vec![1])]);
    }
}
