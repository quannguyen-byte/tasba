//! Lịch tháng có âm lịch, sự kiện từ các lịch đã nối, và mặt trăng.

use super::lunar;
use super::time::{self, date_of, day_number, weekday_of};
use super::{Bit, Block, Button, Cell, Day, Do, End, Face, Glyph, Hero, Line, Mark, Month, Tone};
use crate::app::App;
use crate::data::Unix;
use crate::msg::Action;
use crate::settings;

/// Một sự kiện đã gộp từ lịch ICS và sự kiện tự thêm trong Pilune.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DayEvent {
    pub title: String,
    pub source: String,
    pub meeting: Option<String>,
    pub location: String,
    pub all_day: bool,
    pub start_day: i64,
    /// Không tính ngày cuối nếu kết thúc đúng nửa đêm.
    pub end_day: i64,
    pub start_unix: Unix,
    pub end_unix: Unix,
    pub start_hm: (u8, u8),
    pub end_hm: (u8, u8),
    /// `Some(id)` nếu là sự kiện của Pilune (xoá được).
    pub own_id: Option<u32>,
}

/// `None` là tiện ích này không thuộc file này.
pub fn face(app: &App, id: &str) -> Option<Face> {
    match id {
        "calendar" => Some(calendar(app)),
        "moon" => Some(moon(app)),
        _ => None,
    }
}

pub fn event_on_day(ev: &DayEvent, dn: i64) -> bool {
    ev.start_day <= dn && (dn < ev.end_day || (!ev.all_day && dn == ev.end_day && ev.end_hm != (0, 0)))
}

/// Gộp sự kiện từ các lịch ICS đã nối với sự kiện của chính Pilune.
pub fn merged_events(app: &App) -> Vec<DayEvent> {
    let mut out = Vec::with_capacity(app.widgets.time.events.len() + app.saved.widgets.time.events.len());
    for e in &app.widgets.time.events {
        out.push(DayEvent {
            title: e.title.clone(),
            source: e.source.clone(),
            meeting: e.meeting.clone(),
            location: e.location.clone(),
            all_day: e.all_day,
            start_day: e.start_day,
            end_day: e.end_day,
            start_unix: e.start_unix,
            end_unix: e.end_unix,
            start_hm: e.start_hm,
            end_hm: e.end_hm,
            own_id: None,
        });
    }
    let off_secs = i64::from(time::local_utc_offset(app)) * 60;
    for e in &app.saved.widgets.time.events {
        let start_unix = e.start_unix(off_secs);
        let start_day = i64::from(e.day);
        if e.all_day {
            out.push(DayEvent {
                title: e.title.clone(),
                source: String::new(),
                meeting: None,
                location: String::new(),
                all_day: true,
                start_day,
                end_day: start_day + 1,
                start_unix,
                end_unix: start_unix + 86_400,
                start_hm: (0, 0),
                end_hm: (0, 0),
                own_id: Some(e.id),
            });
        } else {
            let dur_secs = i64::from(e.minutes) * 60;
            let end_unix = start_unix + dur_secs;
            let local_e = end_unix + off_secs;
            let end_day = local_e.div_euclid(86_400);
            let e_rem = local_e.rem_euclid(86_400);
            out.push(DayEvent {
                title: e.title.clone(),
                source: String::new(),
                meeting: None,
                location: String::new(),
                all_day: false,
                start_day,
                end_day,
                start_unix,
                end_unix,
                start_hm: ((e.minute / 60) as u8, (e.minute % 60) as u8),
                end_hm: ((e_rem / 3_600) as u8, ((e_rem % 3_600) / 60) as u8),
                own_id: Some(e.id),
            });
        }
    }
    out.sort_by(|a, b| {
        a.start_unix
            .cmp(&b.start_unix)
            .then_with(|| b.all_day.cmp(&a.all_day))
            .then_with(|| a.title.cmp(&b.title))
    });
    out
}

/// Sự kiện của một ngày cụ thể (đã gộp lịch ICS và sự kiện Pilune), cả ngày đứng trước rồi theo giờ.
pub fn events_on_day(events: &[DayEvent], dn: i64) -> Vec<&DayEvent> {
    let mut list: Vec<_> = events.iter().filter(|e| event_on_day(e, dn)).collect();
    list.sort_by_key(|e| (!e.all_day, e.start_unix));
    list
}

/// Ngày đầu tuần hiện tại (`day_number`, theo `[calendar] week_start`) và ngày đang chọn trong thẻ Hôm nay.
pub fn home_week_picked(app: &App) -> (i64, (i32, u8, u8)) {
    let c = &app.clock;
    if c.year == 0 || c.month == 0 || c.day == 0 {
        return (0, (0, 0, 0));
    }
    let today_dn = day_number(c.year, c.month, c.day);
    let week_start_dn = today_dn - i64::from(app.config.calendar.week_start.offset(weekday_of(today_dn)));
    let picked = app
        .widgets
        .time
        .home_picked
        .filter(|&(y, m, d)| {
            let dn = day_number(y, m, d);
            dn >= week_start_dn && dn < week_start_dn + 7
        })
        .unwrap_or((c.year, c.month, c.day));
    (week_start_dn, picked)
}

/// Tra lại liên kết từ sự kiện hiện tại khi dựng pill.
pub fn join_url<'a>(app:&'a App,ev:&crate::pill::CalendarPill)->Option<&'a str>{
    app.widgets.time.events.iter().find(|e| e.start_unix==ev.starts_at && e.title==ev.title)?.meeting.as_deref()
}

pub(crate) fn reminder(app:&mut App,now:crate::data::Ms,fx:&mut Vec<crate::msg::Effect>){
    let cfg=&app.config.calendar;
    let time=&mut app.widgets.time;
    let unix=app.clock.unix;
    if unix<=0 || time.events.is_empty() || time.meeting_minute==Some(unix/60){return}
    let Some(event)=time.events.iter().find(|e|{
        let left=e.start_unix.saturating_sub(unix);
        !e.all_day && e.meeting.is_some() && left>0 && [cfg.early_reminder,cfg.final_reminder].into_iter().any(|m|m>0&&(left-1)/60==i64::from(m)-1)
    }) else{return};
    time.meeting_minute=Some(unix/60);
    let ev=crate::pill::CalendarPill{title:event.title.clone(),starts_at:event.start_unix};
    app.state.pill.push(now,crate::pill::News::Meeting(ev),false);
    if cfg.chime{fx.push(crate::msg::Effect::Chime);}
}

/// Máy vừa ngủ dậy mà việc mới qua chừng này giây thì vẫn báo, lâu hơn thì thôi.
const ALARM_LATE: i64 = 15 * 60;

/// Giờ bắt đầu của các việc tự thêm có giờ. Sự kiện từ lịch đã nối có phần nhắc riêng.
fn own_starts(app: &App) -> impl Iterator<Item = (Unix, &time::SavedEvent)> {
    let off = i64::from(time::local_utc_offset(app)) * 60;
    app.saved.widgets.time.events.iter().filter(|e| !e.all_day).map(move |e| (e.start_unix(off), e))
}

/// Báo thức mỗi việc đúng một lần khi tới giờ, kể cả lúc máy đang khoá.
pub(crate) fn alarms(app: &mut App, fx: &mut Vec<crate::msg::Effect>) {
    if app.clock.unix <= 0 {
        return;
    }
    let now = app.unix();
    let seen = app.widgets.time.alarm_seen.unwrap_or(now);
    // Đồng hồ được chỉnh lùi một chút thì giữ mốc cũ để không báo hai lần.
    app.widgets.time.alarm_seen = Some(if (now..now + 60).contains(&seen) { seen } else { now });
    if !app.config.calendar.alarm || now <= seen {
        return;
    }
    let from = seen.max(now - ALARM_LATE);
    let mut due: Vec<_> = own_starts(app).filter(|(at, _)| from < *at && *at <= now).collect();
    due.sort_by_key(|(at, _)| *at);
    if !due.is_empty() {
        let lines = due.iter().map(|(_, e)| format!("{:02}:{:02} · {}", e.minute / 60, e.minute % 60, e.title)).collect();
        fx.push(crate::msg::Effect::Alarm(lines));
    }
}

/// Lúc cần thức dậy cho báo thức kế tiếp trong 12 giờ tới.
pub(crate) fn alarm_wake(app: &App) -> Option<crate::data::Ms> {
    if app.clock.unix <= 0 || !app.config.calendar.alarm {
        return None;
    }
    let now = app.unix();
    let next = own_starts(app).map(|(at, _)| at).filter(|at| (now + 1..now + 12 * 3_600).contains(at)).min()?;
    Some(app.clock_at.saturating_add((next - app.clock.unix).max(0) as u64 * 1_000))
}

pub(crate) fn pill_event(app: &App) -> Option<crate::pill::CalendarPill> {
    let now_u = app.unix();
    if now_u <= 0 {
        return None;
    }
    let limit = now_u + 30 * 60;
    merged_events(app)
        .into_iter()
        .filter(|e| !e.all_day && e.start_unix > now_u && e.start_unix <= limit)
        .min_by_key(|e| e.start_unix)
        .map(|e| crate::pill::CalendarPill { title: e.title, starts_at: e.start_unix })
}

/// Sự kiện có giờ sắp tới trong hôm nay hoặc 12 giờ tới (đang diễn ra hoặc chưa bắt đầu).
fn upcoming_for_chip(app: &App, events: &[DayEvent]) -> Option<DayEvent> {
    let c = &app.clock;
    let now_u = app.unix();
    let today_dn = day_number(c.year, c.month, c.day);
    let horizon = now_u + 12 * 3_600;
    events
        .iter()
        .find(|e| {
            !e.all_day
                && ((e.start_unix >= now_u && (e.start_day == today_dn || e.start_unix <= horizon))
                    || (e.start_unix <= now_u && now_u < e.end_unix))
        })
        .or_else(|| events.iter().find(|e| e.all_day && event_on_day(e, today_dn)))
        .cloned()
}

fn calendar(app: &App) -> Face {
    let c = &app.clock;
    if c.year == 0 || c.month == 0 || c.day == 0 {
        return Face {
            chip: vec![Bit::Text(crate::t!("Lịch", "Calendar").into(), Tone::Muted)],
            card: vec![Block::Note(crate::t!("Đang chờ đồng hồ hệ thống.", "Waiting for system clock").into())],
        };
    }

    let events = merged_events(app);
    let show_lunar = app.config.calendar.lunar;
    let today_lunar = lunar::from_solar(c.year, c.month, c.day);
    let chip = if let Some(ev) = upcoming_for_chip(app, &events) {
        if ev.all_day {
            vec![Bit::Text(ev.title, Tone::Plain)]
        } else {
            vec![
                Bit::Text(ev.title, Tone::Plain),
                Bit::Text(format!("{:02}:{:02}", ev.start_hm.0, ev.start_hm.1), Tone::Muted),
            ]
        }
    } else if show_lunar {
        vec![Bit::Text(crate::tf!("{1:02}/{0:02} · {2}", "{1}/{0} · {2}", c.day, c.month, today_lunar.short_label()), Tone::Plain)]
    } else {
        vec![Bit::Text(crate::tf!("{1:02}/{0:02}", "{1}/{0}", c.day, c.month), Tone::Plain)]
    };

    let (view_y, view_m) = app.widgets.time.cal_view.unwrap_or((c.year, c.month));
    let picked = app.widgets.time.cal_picked.unwrap_or((c.year, c.month, c.day));

    // Lưới 6 hàng × 7 ngày bắt đầu từ ngày đầu tuần (`[calendar] week_start`).
    let first_dn = day_number(view_y, view_m, 1);
    let start_dn = first_dn - i64::from(app.config.calendar.week_start.offset(weekday_of(first_dn)));
    let mut days = Vec::with_capacity(42);
    for i in 0..42i64 {
        let dn = start_dn + i;
        let (y, m, d) = date_of(dn);
        let l = lunar::from_solar(y, m, d);
        let has_event = !lunar::holidays(y, m, d, l).is_empty() || events.iter().any(|e| event_on_day(e, dn));
        days.push(Day {
            day: d,
            sub: if show_lunar { l.cell_label() } else { String::new() },
            dim: y != view_y || m != view_m,
            today: (y, m, d) == (c.year, c.month, c.day),
            picked: (y, m, d) == picked,
            dot: has_event,
            action: Action::Widget(Do::Time(time::Do::PickDay(y, m, d))),
        });
    }

    let month = Month {
        title: crate::t!(format!("Tháng {view_m}, {view_y}"), format!("{} {view_y}", crate::fmt::month(view_m))),
        days,
        back: Action::Widget(Do::Time(time::Do::MonthMove(-1))),
        next: Action::Widget(Do::Time(time::Do::MonthMove(1))),
    };

    let mut card = vec![Block::Month(month)];

    // Phần chi tiết ngày đang chọn.
    let (py, pm, pd) = picked;
    let picked_dn = day_number(py, pm, pd);
    let pw = weekday_of(picked_dn);
    let day_heading = if crate::lang::english() {
        let prefix = if picked == (c.year, c.month, c.day) { "Today" } else { cap_weekday(pw) };
        let month = crate::fmt::month(pm);
        if py == c.year { format!("{prefix}, {month} {pd}") } else { format!("{prefix}, {month} {pd}, {py}") }
    } else if picked == (c.year, c.month, c.day) {
        format!("Hôm nay, {pm:02}/{pd:02}")
    } else if py == c.year {
        format!("{}, {pm:02}/{pd:02}", cap_weekday(pw))
    } else {
        format!("{}, {pm:02}/{pd:02}/{py}", cap_weekday(pw))
    };
    card.push(Block::Section(day_heading));

    let picked_lunar = lunar::from_solar(py, pm, pd);
    if show_lunar {
        card.push(Block::Note(lunar::full_description(py, pm, pd, picked_lunar)));
    }

    let mut lines: Vec<Line> = lunar::holidays(py, pm, pd, picked_lunar)
        .into_iter()
        .map(|name| Line::new(name, crate::t!("Ngày lễ", "Holiday")).tone(Tone::Accent))
        .collect();

    let multi_source = app.config.calendar.sources.len() > 1;
    for ev in events_on_day(&events, picked_dn) {
        let time_val = if ev.all_day {
            crate::t!("Cả ngày", "All day").to_string()
        } else if ev.end_unix > ev.start_unix {
            format!("{:02}:{:02}–{:02}:{:02}", ev.start_hm.0, ev.start_hm.1, ev.end_hm.0, ev.end_hm.1)
        } else {
            format!("{:02}:{:02}", ev.start_hm.0, ev.start_hm.1)
        };
        let mut line = Line::new(&ev.title, time_val);
        let show_source = multi_source && !ev.source.is_empty();
        let sub = match (ev.location.is_empty(), show_source) {
            (false, true) => format!("{} · {}", ev.location, ev.source),
            (false, false) => ev.location.clone(),
            (true, true) => ev.source.clone(),
            (true, false) => String::new(),
        };
        if !sub.is_empty() {
            line = line.under(sub);
        }
        if let Some(url)=&ev.meeting{
            line=line.end(End::Button(crate::t!("Tham gia","Join"),Action::Url(url.clone())));
        }
        if let Some(id) = ev.own_id {
            line = line.end(End::Remove(Action::Widget(Do::Time(time::Do::EventRemove(id)))));
        }
        lines.push(line);
    }

    if !lines.is_empty() {
        card.push(Block::Lines(lines));
    } else if !app.config.calendar.sources.is_empty() || !app.saved.widgets.time.events.is_empty() {
        card.push(Block::Note(crate::t!("Không có sự kiện trong ngày này.", "No events on this day").into()));
    }

    if app.widgets.time.cal_failed {
        card.push(Block::Note(crate::t!("Không tải được một số lịch đã nối.", "Some calendars could not load").into()));
    }

    if app.config.calendar.sources.is_empty() {
        card.push(Block::Buttons(vec![Button::new(
            crate::t!("Nối lịch trong Cài đặt", "Link calendars in Settings"),
            Action::Settings(settings::Do::Open(settings::Tab::Calendar)),
        )]));
    }

    Face { chip, card }
}

fn cap_weekday(w: u8) -> &'static str {
    match w % 7 {
        0 => crate::t!("Thứ 2", "Mon"),
        1 => crate::t!("Thứ 3", "Tue"),
        2 => crate::t!("Thứ 4", "Wed"),
        3 => crate::t!("Thứ 5", "Thu"),
        4 => crate::t!("Thứ 6", "Fri"),
        5 => crate::t!("Thứ 7", "Sat"),
        _ => crate::t!("Chủ nhật", "Sun"),
    }
}

fn short_weekday(w: u8) -> &'static str {
    crate::config::WeekStart::Monday.names()[usize::from(w % 7)]
}

fn moon(app: &App) -> Face {
    let c = &app.clock;
    if c.year == 0 || c.month == 0 || c.day == 0 {
        return Face {
            chip: vec![Bit::Text(crate::t!("Mặt trăng", "Moon").into(), Tone::Muted)],
            card: vec![Block::Note(crate::t!("Đang chờ đồng hồ hệ thống.", "Waiting for system clock").into())],
        };
    }

    let now_moon = lunar::moon_phase(c.year, c.month, c.day);
    let now_lunar = lunar::from_solar(c.year, c.month, c.day);
    let chip = vec![
        Bit::Glyph(Glyph::Icon(now_moon.icon)),
        Bit::Text(now_moon.name.into(), Tone::Plain),
        Bit::Number(format!("{}%", now_moon.illumination)),
    ];

    let today_dn = day_number(c.year, c.month, c.day);
    let strip: Vec<Cell> = (0..7i64)
        .map(|i| {
            let dn = today_dn + i;
            let (y, m, d) = date_of(dn);
            let mp = lunar::moon_phase(y, m, d);
            Cell {
                top: if i == 0 { crate::t!("Nay", "Today").into() } else { short_weekday(weekday_of(dn)).into() },
                mark: Some(Glyph::Icon(mp.icon)),
                bottom: format!("{}%", mp.illumination),
                on: i == 0,
            }
        })
        .collect();

    let (fy, fm, fd, fdays) = lunar::next_lunar_day(c.year, c.month, c.day, 15);
    let (ny, nm, nd, ndays) = lunar::next_lunar_day(c.year, c.month, c.day, 1);
    let upcoming = |y, m, d, days: i64| {
        let w = cap_weekday(weekday_of(day_number(y, m, d)));
        match days {
            0 => crate::tf!("Hôm nay, {m:02}/{d:02}", "Today, {m}/{d}"),
            1 => crate::tf!("{w}, {m:02}/{d:02} · ngày mai", "{w}, {m}/{d} · tomorrow"),
            n => crate::tf!("{w}, {m:02}/{d:02} · {n} ngày nữa", "{w}, {m}/{d} · in {n}d"),
        }
    };
    let age = format!("{:.1}", now_moon.age_days).replace('.', crate::t!(",", "."));

    Face {
        chip,
        card: vec![
            Block::Hero(
                Hero::new(now_moon.name, crate::tf!("sáng {}% · ngày {} âm", "{}% lit · lunar day {}", now_moon.illumination, now_lunar.day))
                    .mark(Mark::Glyph(Glyph::Icon(now_moon.icon))),
            ),
            Block::Strip(strip),
            Block::Lines(vec![
                Line::new(crate::t!("Rằm sắp tới", "Next full moon"), upcoming(fy, fm, fd, fdays)),
                Line::new(crate::t!("Mùng 1 sắp tới", "Next new moon"), upcoming(ny, nm, nd, ndays)),
                Line::new(crate::t!("Tuổi trăng", "Moon age"), crate::tf!("{age} / 29,5 ngày", "{age} / 29.5 days")),
            ]),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::data::{Clock, Saved};
    use crate::msg::{Action, Event, Msg};
    use crate::widget::{Bit, Block, Do};

    fn test_app() -> App {
        let mut app = App::new(Config::default(), Saved::default());
        app.on(0, Msg::Event(Event::Clock(Clock {
            unix: 1_798_182_300,
            year: 2026,
            month: 12,
            day: 25,
            weekday: 4,
            hour: 14,
            minute: 5,
        })));
        app
    }

    #[test]
    fn calendar_chip_and_month_card_show_lunar_and_settings_button() {
        let app = test_app();
        let f = face(&app, "calendar").expect("phải có mặt lịch");
        let chip_text: String = f
            .chip
            .iter()
            .filter_map(|b| match b {
                Bit::Text(s, _) | Bit::Number(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" ");
        assert!(chip_text.contains("12/25") && chip_text.contains("17/11 âm"), "chip: {chip_text}");

        let month = f
            .card
            .iter()
            .find_map(|b| match b {
                Block::Month(m) => Some(m),
                _ => None,
            })
            .expect("phải có khối lịch tháng");
        assert_eq!(month.title, "Tháng 12, 2026");
        assert_eq!(month.days.len(), 42);
        // 1/12/2026 là thứ 3 (ô index 1).
        assert_eq!(month.days[1].day, 1);
        assert!(!month.days[1].dim);
        // 9/12/2026 là mùng 1 tháng 11 âm nên sub phải ghi cả tháng "1/11".
        let d9 = month.days.iter().find(|d| !d.dim && d.day == 9).unwrap();
        assert_eq!(d9.sub, "1/11");
        // 25/12/2026 là ngày 17 âm, chỉ ghi số ngày.
        let d25 = month.days.iter().find(|d| !d.dim && d.day == 25).unwrap();
        assert!(d25.today);
        assert_eq!(d25.sub, "17");

        // Có tên ngày âm đầy đủ (năm can chi, ngày can chi) và nút mở Cài đặt trang Lịch.
        let all_notes: String = f
            .card
            .iter()
            .filter_map(|b| match b {
                Block::Note(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" ");
        assert!(all_notes.contains("Bính Ngọ"), "phải có can chi năm: {all_notes}");
        let has_settings_btn = f.card.iter().any(|b| match b {
            Block::Buttons(btns) => btns.iter().any(|btn| {
                matches!(btn.action, Action::Settings(crate::settings::Do::Open(crate::settings::Tab::Calendar)))
            }),
            _ => false,
        });
        assert!(has_settings_btn, "chưa nối lịch phải có nút mở Cài đặt trang Lịch");
    }

    #[test]
    fn calendar_can_switch_month_and_pick_day() {
        let mut app = test_app();
        let f = face(&app, "calendar").unwrap();
        let next = f
            .card
            .iter()
            .find_map(|b| match b {
                Block::Month(m) => Some(m.next.clone()),
                _ => None,
            })
            .unwrap();
        app.on(10, Msg::Do(0, next));
        let f2 = face(&app, "calendar").unwrap();
        let m2 = f2
            .card
            .iter()
            .find_map(|b| match b {
                Block::Month(m) => Some(m),
                _ => None,
            })
            .unwrap();
        assert_eq!(m2.title, "Tháng 1, 2027");
        // Bấm ngày 1/1/2027 (Tết Dương lịch).
        let d1 = m2.days.iter().find(|d| !d.dim && d.day == 1).unwrap();
        assert!(d1.dot);
        app.on(20, Msg::Do(0, d1.action.clone()));
        let f3 = face(&app, "calendar").unwrap();
        let has_new_year = f3.card.iter().any(|b| match b {
            Block::Lines(ls) => ls.iter().any(|l| l.title.contains("Tết Dương lịch")),
            _ => false,
        });
        assert!(has_new_year, "bấm 1/1 phải hiện Tết Dương lịch");
        let _ = Do::Time;
    }

    #[test]
    fn calendar_reopens_on_this_month() {
        let mut app = test_app();
        let toggle = Action::Toggle(crate::msg::Place::Card(crate::msg::Card::Widget("calendar")));
        let title = |app: &App| face(app, "calendar").unwrap().card.iter().find_map(|b| match b {
            Block::Month(m) => Some((m.title.clone(), m.next.clone())),
            _ => None,
        }).unwrap();
        app.on(10, Msg::Do(0, toggle.clone()));
        assert!(app.open.is_some());
        let (now, next) = title(&app);
        app.on(20, Msg::Do(0, next));
        assert_ne!(title(&app).0, now, "đổi tháng khi đang mở");
        app.on(30, Msg::Do(0, toggle.clone()));
        assert!(app.open.is_none(), "bấm lần nữa thì đóng");
        app.on(40, Msg::Do(0, toggle));
        assert_eq!(title(&app).0, now);
    }

    #[test]
    fn moon_widget_shows_hero_seven_nights_and_upcoming_full_and_new() {
        let app = test_app();
        let f = face(&app, "moon").expect("phải có mặt trăng");
        assert!(!f.chip.is_empty());
        assert!(f.card.iter().any(|b| matches!(b, Block::Hero(_))));
        let strip_len = f
            .card
            .iter()
            .find_map(|b| match b {
                Block::Strip(cells) => Some(cells.len()),
                _ => None,
            })
            .expect("phải có dải bảy đêm tới");
        assert_eq!(strip_len, 7);
        let titles: Vec<&str> = f
            .card
            .iter()
            .flat_map(|b| match b {
                Block::Lines(ls) => ls.iter().map(|l| l.title.as_str()).collect::<Vec<_>>(),
                _ => vec![],
            })
            .collect();
        assert!(titles.iter().any(|t| t.contains("Rằm")), "titles: {titles:?}");
        assert!(titles.iter().any(|t| t.contains("Mùng 1")), "titles: {titles:?}");
    }

    #[test]
    fn calendar_shows_upcoming_event_on_chip_and_selected_day_events_in_card() {
        let mut app = test_app();
        app.config.calendar.sources = vec!["Công việc".into()];
        let ev = crate::widget::ics::CalendarEvent {
            title: "Họp nhóm".into(),
            source: "Công việc".into(),
            meeting: None,
            location: "Phòng 3A".into(),
            all_day: false,
            start_day: day_number(2026, 12, 25),
            end_day: day_number(2026, 12, 25),
            start_unix: 1_798_182_300 + 25 * 60, // 14:30
            end_unix: 1_798_182_300 + 85 * 60,   // 15:30
            start_hm: (14, 30),
            end_hm: (15, 30),
        };
        app.on(10, Msg::Event(Event::Widget(crate::widget::Data::Time(time::Data::Calendar {
            events: vec![ev],
            failed: false,
        }))));
        let f = face(&app, "calendar").unwrap();
        let chip: String = f
            .chip
            .iter()
            .filter_map(|b| match b {
                Bit::Text(s, _) | Bit::Number(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" ");
        assert!(chip.contains("Họp nhóm") && chip.contains("14:30"), "chip: {chip}");
        let has_ev = f.card.iter().any(|b| match b {
            Block::Lines(ls) => ls.iter().any(|l| l.title == "Họp nhóm" && l.value.contains("14:30")),
            _ => false,
        });
        assert!(has_ev, "phải hiện sự kiện của ngày đang chọn");
        // Đã nối lịch thì không hiện nút mở Cài đặt nữa.
        let has_btn = f.card.iter().any(|b| matches!(b, Block::Buttons(_)));
        assert!(!has_btn, "đã nối lịch rồi không nên hiện nút nối lịch");
    }

    #[test]
    fn a_bare_time_sets_an_alarm_from_today_and_todo() {
        use crate::msg::Effect;
        for text in ["15:50", "15h50", "15:50 ", "lúc 15:50", "3:50pm"] {
            let mut app = test_app();
            app.on(0, Msg::Do(0, Action::Widget(Do::Time(time::Do::HomeAdd(text.into())))));
            let e = &app.saved.widgets.time.events;
            assert_eq!((e.len(), app.saved.todos.len()), (1, 0), "{text}");
            assert_eq!((e[0].minute, e[0].title.as_str()), (15 * 60 + 50, "Báo thức"), "{text}");
            // 14:05 tới 15:50 là 105 phút.
            let fx = app.on(105 * 60_000, Msg::Event(Event::Wake));
            assert!(fx.contains(&Effect::Alarm(vec!["15:50 · Báo thức".into()])), "{text}");
        }
        let mut app = test_app();
        for text in ["gọi khách 15:50", "15:50", "mua sữa", "phòng 1550", "25:90"] {
            app.on(0, Msg::Do(0, Action::TodoAdd(text.into())));
        }
        assert_eq!(app.saved.todos.len(), 5, "việc vẫn nằm trong danh sách");
        let e = &app.saved.widgets.time.events;
        assert_eq!(e.iter().map(|e| e.title.as_str()).collect::<Vec<_>>(), ["gọi khách", "Báo thức"]);
    }

    #[test]
    fn a_timed_task_rings_once_at_its_time() {
        use crate::msg::Effect;
        let rings = |fx: Vec<Effect>| fx.into_iter().filter_map(|f| match f { Effect::Alarm(l) => Some(l), _ => None }).collect::<Vec<_>>();
        let add = |app: &mut App, now, s: &str| rings(app.on(now, Msg::Do(0, Action::Widget(Do::Time(time::Do::HomeAdd(s.into()))))));
        // 14:05, thứ Sáu 25/12/2026.
        let mut app = test_app();
        assert!(add(&mut app, 0, "khám răng 14h07").is_empty());
        assert!(add(&mut app, 0, "mua sữa").is_empty(), "việc không có giờ thì không báo");
        assert_eq!(app.saved.widgets.time.events.len(), 1);
        assert_eq!(alarm_wake(&app), Some(120_000));
        assert!(rings(app.on(119_000, Msg::Event(Event::Wake))).is_empty());
        assert_eq!(rings(app.on(120_000, Msg::Event(Event::Wake))), [["14:07 · khám răng".to_string()]]);
        assert!(rings(app.on(121_000, Msg::Event(Event::Wake))).is_empty());
        assert!(rings(app.on(180_000, Msg::Event(Event::Wake))).is_empty());
        assert_eq!(alarm_wake(&app), None);
        // Thêm giờ đã qua thì không kêu ngay.
        assert!(add(&mut app, 180_000, "họp 14h06").is_empty());
        assert!(rings(app.on(240_000, Msg::Event(Event::Wake))).is_empty());
        // Máy khoá vẫn kêu, ngủ dậy trễ quá thì thôi, tắt trong Cài đặt thì không kêu.
        add(&mut app, 240_000, "gọi khách 14h10");
        app.away = true;
        assert_eq!(rings(app.on(300_000, Msg::Event(Event::Wake))).len(), 1);
        app.away = false;
        add(&mut app, 300_000, "trễ 14h12");
        assert!(rings(app.on(3_600_000, Msg::Event(Event::Wake))).is_empty());
        add(&mut app, 3_600_000, "tắt 15h06");
        app.config.calendar.alarm = false;
        assert!(rings(app.on(3_660_000, Msg::Event(Event::Wake))).is_empty());
    }

    #[test]
    fn meeting_reminders_fire_once_per_minute(){
        let mut app=test_app();
        let u=app.clock.unix;
        let d=day_number(2026,12,25);
        app.widgets.time.events.push(crate::widget::ics::CalendarEvent{
            title:"Demo".into(),source:String::new(),location:String::new(),meeting:Some("https://meet.jit.si/test".into()),
            all_day:false,start_day:d,end_day:d,start_unix:u+300,end_unix:u+600,start_hm:(14,10),end_hm:(14,15),
        });
        let mut fx=vec![];
        reminder(&mut app,0,&mut fx);
        reminder(&mut app,1,&mut fx);
        assert_eq!(fx,[crate::msg::Effect::Chime]);
        app.clock.unix+=240;
        reminder(&mut app,240000,&mut fx);
        assert_eq!(fx.len(),2);
    }

    #[test]
    fn pill_shows_upcoming_event_within_30m_ahead_of_media_and_opens_calendar_on_click() {
        use crate::app::{CalendarPill, Pill};
        use crate::data::{Media, TimerKind};
        use crate::msg::{Card, Place};

        let mut app = test_app();
        let now_u = 1_798_182_300;
        let media = Media {
            title: "Bài hát".into(),
            artist: "Ca sĩ".into(),
            album: String::new(),
            cover: None,
            backdrop: None,
            playing: true,
            position: 0,
            at: 0,
            length: 120_000,
            can_prev: false,
            can_next: false,
            can_seek: false,
            video: false,
        };
        app.on(0, Msg::Event(Event::Media(Some(media.clone()))));

        let ev = crate::widget::ics::CalendarEvent {
            title: "Họp nhóm".into(),
            source: "Công việc".into(),
            meeting: None,
            location: String::new(),
            all_day: false,
            start_day: day_number(2026, 12, 25),
            end_day: day_number(2026, 12, 25),
            start_unix: now_u + 12 * 60, // 12 phút nữa
            end_unix: now_u + 72 * 60,
            start_hm: (14, 17),
            end_hm: (15, 17),
        };
        app.on(10, Msg::Event(Event::Widget(crate::widget::Data::Time(time::Data::Calendar {
            events: vec![ev.clone()],
            failed: false,
        }))));

        // Chưa đặt `calendar` trên thanh và chưa nối lịch -> sự kiện sắp tới trong 30 phút vẫn hiện trên pill, đứng trước nhạc.
        assert_eq!(app.pill, Pill::Calendar(CalendarPill { title: "Họp nhóm".into(), starts_at: now_u + 12 * 60 }));
        assert!(!app.pill.is_news(), "nhắc lịch là nội dung nền ngang mục 6");

        // Bấm vào pill mở thẻ Lịch.
        app.on(30, Msg::Do(0, Action::PillClick));
        assert_eq!(app.open.as_ref().map(|o| &o.place), Some(&Place::Card(Card::Widget("calendar"))));

        // Hẹn giờ (mục 6) đang chạy -> không bị nhạc đè, ưu tiên giữ Timer.
        app.on(40, Msg::Do(0, Action::StartTimer(TimerKind::Timer, 5)));
        assert!(matches!(app.pill, Pill::Timer(_)));
        app.on(50, Msg::Do(0, Action::StopTimer));
        assert!(matches!(app.pill, Pill::Calendar(_)));

        // Sự kiện còn 35 phút nữa (ngoài cửa sổ 30 phút) -> không hiện trên pill, trả về nhạc.
        let far = crate::widget::ics::CalendarEvent { start_unix: now_u + 35 * 60, ..ev };
        app.on(60, Msg::Event(Event::Widget(crate::widget::Data::Time(time::Data::Calendar {
            events: vec![far],
            failed: false,
        }))));
        assert_eq!(app.pill, Pill::Media(media));
    }

    #[test]
    fn pilune_events_merge_with_ics_in_card_chip_pill_and_have_remove_button() {
        use crate::app::{CalendarPill, Pill};

        let mut app = test_app();
        let now_u = 1_798_182_300;
        // Không nối lịch ICS nào, không đặt cụm Lịch lên thanh.
        assert!(app.config.calendar.sources.is_empty());
        assert!(app.side_of("calendar").is_none());

        // Thêm một sự kiện Pilune sắp tới trong 20 phút, và một sự kiện ICS sau đó 1 tiếng.
        app.saved.widgets.time.events.push(time::SavedEvent {
            id: 1,
            title: "Khám răng".into(),
            day: day_number(2026, 12, 25) as i32,
            minute: 14 * 60 + 25,
            minutes: 45,
            all_day: false,
        });
        let ics_ev = crate::widget::ics::CalendarEvent {
            title: "Họp nhóm".into(),
            source: "Công việc".into(),
            meeting: None,
            location: String::new(),
            all_day: false,
            start_day: day_number(2026, 12, 25),
            end_day: day_number(2026, 12, 25),
            start_unix: now_u + 80 * 60,
            end_unix: now_u + 140 * 60,
            start_hm: (15, 25),
            end_hm: (16, 25),
        };
        app.on(10, Msg::Event(Event::Widget(crate::widget::Data::Time(time::Data::Calendar {
            events: vec![ics_ev],
            failed: false,
        }))));

        // 1. Nhắc trên pill chạy ngay dù chưa nối lịch và cụm Lịch không ở trên thanh.
        assert_eq!(app.pill, Pill::Calendar(CalendarPill { title: "Khám răng".into(), starts_at: now_u + 20 * 60 }));

        // 2. Chip hiện sự kiện sớm nhất (Khám răng 14:25).
        let f = face(&app, "calendar").unwrap();
        let chip: String = f
            .chip
            .iter()
            .filter_map(|b| match b {
                Bit::Text(s, _) | Bit::Number(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" ");
        assert!(chip.contains("Khám răng") && chip.contains("14:25"), "chip: {chip}");

        // 3. Thẻ Lịch gộp cả hai sự kiện; chỉ sự kiện của Pilune có nút xoá.
        let lines = f
            .card
            .iter()
            .find_map(|b| match b {
                Block::Lines(ls) => Some(ls),
                _ => None,
            })
            .unwrap();
        let own = lines.iter().find(|l| l.title == "Khám răng").expect("phải có sự kiện Tasba");
        let ics = lines.iter().find(|l| l.title == "Họp nhóm").expect("phải có sự kiện ICS");
        assert!(matches!(own.end, End::Remove(_)), "sự kiện Tasba phải có nút xoá");
        assert!(matches!(ics.end, End::None), "sự kiện ICS không có nút xoá");

        // 4. Bấm nút xoá -> bỏ sự kiện Pilune, giữ sự kiện ICS.
        let End::Remove(act) = own.end.clone() else { unreachable!() };
        app.on(20, Msg::Do(0, act));
        assert!(app.saved.widgets.time.events.is_empty());
        assert_ne!(app.pill, Pill::Calendar(CalendarPill { title: "Khám răng".into(), starts_at: now_u + 20 * 60 }));
    }

    #[test]
    fn civil_clock_and_overnight() {
        let mut app = test_app();
        let day = day_number(2026, 12, 25);
        for text in ["trực 23h-01h", "ca 23h-00h", "nghỉ mai", "họp mai 9h"] {
            let w = crate::when::parse(text, &app.clock).unwrap();
            time::add_event(&mut app, w, &mut vec![]);
        }
        assert_eq!(events_on_day(&merged_events(&app), day + 1).len(), 3);
        app.clock.unix += 3600;
        let events = merged_events(&app);
        let list = events_on_day(&events, day + 1);
        assert!(list.iter().any(|e| e.all_day && e.start_day == day + 1));
        assert!(list.iter().any(|e| e.start_hm == (9, 0) && e.start_unix == (day + 1) * 86400 + 3 * 3600));
    }

    #[test]
    fn week_start_sunday_shifts_month_grid_and_home_week() {
        let mut app = test_app();
        // 25/12/2026 là Thứ 6 (weekday == 4). 1/12/2026 là Thứ 3 (weekday == 1).
        app.config.calendar.week_start = crate::config::WeekStart::Monday;
        let (mon_start, _) = home_week_picked(&app);
        assert_eq!(date_of(mon_start), (2026, 12, 21));
        let face_mon = calendar(&app);
        let Block::Month(m_mon) = &face_mon.card[0] else { panic!("phải có lưới tháng") };
        assert_eq!(m_mon.days[0].day, 30); // T2 30/11/2026
        assert_eq!(m_mon.days[1].day, 1); // T3 1/12/2026

        app.config.calendar.week_start = crate::config::WeekStart::Sunday;
        let (sun_start, _) = home_week_picked(&app);
        assert_eq!(date_of(sun_start), (2026, 12, 20)); // CN 20/12/2026
        let face_sun = calendar(&app);
        let Block::Month(m_sun) = &face_sun.card[0] else { panic!("phải có lưới tháng") };
        assert_eq!(m_sun.days[0].day, 29); // CN 29/11/2026
        assert_eq!(m_sun.days[1].day, 30); // T2 30/11/2026
        assert_eq!(m_sun.days[2].day, 1); // T3 1/12/2026
    }
}
