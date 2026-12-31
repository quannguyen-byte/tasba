//! Ngày dân sự, theo đồng hồ địa phương. Không giữ lịch sử giao dịch.
use super::time::{date_of, day_number, days_in};
use crate::{app::App, msg::Effect, t, tf};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    pub id: u32,
    pub name: String,
    pub amount: Option<u64>,
    pub unit: String,
    /// 0 là tuần, các giá trị khác là số tháng.
    pub months: u16,
    pub anchor: i32,
    pub lead: u16,
    pub note: String,
    pub paused: bool,
    pub trial: Option<i32>,
    pub warned: Option<i32>,
    pub notified: Option<i32>,
}

impl Plan {
    fn next(&self, from: i64) -> i64 {
        let start = i64::from(self.anchor);
        let from = from.max(self.trial.map(i64::from).unwrap_or(start));
        if from <= start {
            return start;
        }
        if self.months == 0 {
            return start + (from - start + 6) / 7 * 7;
        }
        let (y, m, d) = date_of(start);
        let (fy, fm, _) = date_of(from);
        let base = y * 12 + i32::from(m) - 1;
        let step = i32::from(self.months);
        let at = |n: i32| {
            let month = base + n * step;
            let year = month.div_euclid(12);
            let m = (month.rem_euclid(12) + 1) as u8;
            day_number(year, m, d.min(days_in(year, m)))
        };
        let n = (fy * 12 + i32::from(fm) - 1 - base) / step;
        let day = at(n);
        if day < from { at(n + 1) } else { day }
    }
    pub fn on(&self, dn: i64) -> bool {
        if self.paused {
            return false;
        }
        if let Some(end) = self.trial
            && dn <= i64::from(end)
        {
            return dn == i64::from(end);
        }
        let delta = dn - i64::from(self.anchor);
        if delta < 0 {
            return false;
        }
        if self.months == 0 {
            return delta % 7 == 0;
        }
        let (y, m, d) = date_of(dn);
        let (ay, am, ad) = date_of(self.anchor.into());
        d == ad.min(days_in(y, m))
            && ((y - ay) * 12 + i32::from(m) - i32::from(am)) % i32::from(self.months) == 0
    }
    pub fn price(&self) -> String {
        self.amount
            .map(|n| money(n.into(), &self.unit))
            .unwrap_or_default()
    }
    pub fn trial_on(&self, dn: i64) -> bool {
        self.trial.map(i64::from) == Some(dn)
    }
}

fn digits(unit: &str) -> usize {
    match unit {
        "VND" | "JPY" | "KRW" | "CLP" => 0,
        "KWD" | "BHD" | "OMR" => 3,
        _ => 2,
    }
}
fn decimal(n: u128, unit: &str) -> String {
    let k = digits(unit);
    let scale = 10u128.pow(k as u32);
    if k == 0 {
        n.to_string()
    } else {
        format!("{}.{:0k$}", n / scale, n % scale)
    }
}
pub fn money(n: u128, unit: &str) -> String {
    let s = decimal(n, unit);
    let (whole, frac) = s.split_once('.').unwrap_or((&s, ""));
    let mut result = String::new();
    for (i, ch) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i).is_multiple_of(3) {
            result.push(t!('.', ','))
        }
        result.push(ch);
    }
    if !frac.is_empty() {
        result.push(t!(',', '.'));
        result.push_str(frac)
    }
    format!("{result} {unit}")
}
fn amount(s: &str, unit: &str) -> Option<u64> {
    let k = digits(unit);
    // Người Việt gõ "99.000", người khác gõ "1,299.00". Nhóm ba chữ số sau dấu cuối là phân tách hàng nghìn.
    let (a, b) = match s.rsplit_once(['.', ',']) {
        Some((a, b)) if k > 0 && b.len() <= k => (a, b),
        Some((_, b)) if b.len() == 3 => (s, ""),
        Some(_) => return None,
        None => (s, ""),
    };
    let a = &a.replace(['.', ',', ' '], "");
    if b.len() > k
        || !b.bytes().all(|x| x.is_ascii_digit())
        || !a.bytes().all(|x| x.is_ascii_digit())
    {
        return None;
    }
    a.parse::<u64>()
        .ok()?
        .checked_mul(10u64.pow(k as u32))?
        .checked_add(format!("{b:0<k$}").parse().unwrap_or(0))
}
pub fn date(dn: i64) -> String {
    let (y, m, d) = date_of(dn);
    if super::time::month_first() { format!("{m:02}/{d:02}/{y}") } else { format!("{d:02}/{m:02}/{y}") }
}
pub fn parse_date(s: &str) -> Option<i32> {
    let mut parts = s.trim().split('/');
    let a = parts.next()?.parse().ok()?;
    let b = parts.next()?.parse().ok()?;
    let y = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1900..=9999).contains(&y) {
        return None;
    }
    let (d, m) = super::time::typed_day(a, b, y)?;
    Some(day_number(y, m, d) as i32)
}

#[derive(Default, Debug, Clone)]
pub struct State {
    pub today: i64,
    pub order: Vec<(i64, usize)>,
    pub totals: BTreeMap<String, (u128, u128)>,
    pub draft: Option<Draft>,
    pub deleted: Option<Plan>,
    scanned_after_nine: Option<bool>,
    pending: Option<(usize, i32, bool)>,
}
pub fn today(app: &App) -> i64 {
    let c = app.clock;
    day_number(c.year, c.month, c.day)
}
pub fn state(app: &App) -> Option<&State> {
    app.widgets.time.billing.as_deref()
}
pub fn plans(app: &App) -> &[Plan] {
    &app.saved.widgets.time.plans
}

pub(crate) fn refresh(app: &mut App) {
    let day = today(app);
    let p = &app.saved.widgets.time.plans;
    let slot = &mut app.widgets.time.billing;
    if p.is_empty()
        && slot
            .as_ref()
            .is_none_or(|s| s.deleted.is_none() && s.draft.is_none())
    {
        *slot = None;
        return;
    }
    let s = slot.get_or_insert_with(Default::default);
    s.today = day;
    s.order.clear();
    s.totals.clear();
    s.pending = None;
    s.scanned_after_nine = None;
    let (y, m, _) = date_of(day);
    let first = day_number(y, m, 1);
    let next_month = first + i64::from(days_in(y, m));
    // Mười hai tháng tới, để gói vừa thêm cuối năm vẫn thấy đúng chi phí cả năm.
    let last = day + 365;
    for (i, item) in p.iter().enumerate() {
        let next = item.next(day);
        let due = item
            .trial
            .map(i64::from)
            .filter(|d| *d >= day)
            .unwrap_or(next);
        s.order.push((due, i));
        if item.paused {
            continue;
        }
        if let Some(price) = item.amount {
            let totals = s.totals.entry(item.unit.clone()).or_default();
            let mut dn = item.next(first);
            while dn < last {
                if dn >= day {
                    totals.1 += u128::from(price);
                }
                if dn < next_month {
                    totals.0 += u128::from(price)
                }
                dn = item.next(dn + 1);
            }
        }
    }
    s.order.sort_by_key(|&(d, i)| (p[i].paused, d));
}
pub(crate) fn clock(app: &mut App, fx: &mut Vec<Effect>) {
    if plans(app).is_empty() {
        return;
    }
    if state(app).is_none_or(|s| s.today != today(app)) {
        refresh(app)
    }
    if app.away || app.is_focus() || !app.state.pill.idle() || app.shelf_drag {
        return;
    }
    let Some(s) = app.widgets.time.billing.as_mut() else {
        return;
    };
    let after_nine = app.clock.hour >= 9;
    if s.pending.is_some() || s.scanned_after_nine == Some(after_nine) {
        return;
    }
    for &(day, i) in &s.order {
        let plan = &app.saved.widgets.time.plans[i];
        if plan.paused {
            break;
        }
        let due = day as i32;
        let early = day > s.today;
        let mark = if early { plan.warned } else { plan.notified };
        let when = day - if early { i64::from(plan.lead) } else { 0 };
        if mark.is_none_or(|last| last < due)
            && (when < s.today || when == s.today && app.clock.hour >= 9)
        {
            s.pending = Some((i, due, early));
            fx.push(Effect::Widget(super::Ask::Time(super::time::Ask::Quiet)));
            return;
        }
    }
    s.scanned_after_nine = Some(after_nine);
}
pub(crate) fn checked(app: &mut App, now: u64, quiet: bool, fx: &mut Vec<Effect>) {
    let Some((i, due, early)) = app
        .widgets
        .time
        .billing
        .as_mut()
        .and_then(|s| s.pending.take())
    else {
        return;
    };
    if quiet || app.away || app.is_focus() || !app.state.pill.idle() || app.shelf_drag {
        return;
    }
    let p = &mut app.saved.widgets.time.plans[i];
    if early {
        p.warned = Some(due)
    } else {
        p.notified = Some(due);
        p.warned = Some(due)
    }
    app.state
        .pill
        .push(now, crate::pill::News::Renewal(p.id, due), false);
    fx.push(Effect::Save(Box::new(app.saved.clone())));
}

pub fn face(app: &App) -> super::Face {
    let mut chip = Vec::new();
    if let Some(s) = state(app)
        && let Some(&(dn, i)) = s.order.first()
        && !plans(app)[i].paused
    {
        let (_, m, d) = date_of(dn);
        chip.push(super::Bit::Text(
            tf!(
                "{} {m:02}/{d:02}",
                "{} {m}/{d}",
                plans(app)[i].name.chars().take(16).collect::<String>()
            ),
            super::Tone::Plain,
        ));
        for (unit, (month, _)) in &s.totals {
            chip.push(super::Bit::Text(money(*month, unit), super::Tone::Muted))
        }
    } else {
        chip.push(super::Bit::Text(
            t!("Gói đăng ký", "Subscriptions").into(),
            super::Tone::Plain,
        ))
    }
    super::Face { chip, card: vec![] }
}

#[derive(Debug, Clone)]
pub struct Draft {
    pub id: Option<u32>,
    pub fields: [String; 8],
    pub turn: u32,
    pub group: usize,
    pub calendar: Option<(usize, i64)>,
    pub error: &'static str,
}
#[derive(Debug, Clone, PartialEq)]
pub enum Do {
    Calendar(Option<(usize, i64)>),
    Edit(Option<u32>),
    Type(usize, String),
    Pick(usize, String),
    Group(usize),
    Save,
    Cancel,
    Toggle(u32),
    Remove(u32),
    Undo,
}
impl Draft {
    fn new(p: Option<&Plan>, day: i64) -> Self {
        let fields = if let Some(p) = p {
            [
                p.name.clone(),
                p.amount
                    .map(|n| decimal(n.into(), &p.unit))
                    .unwrap_or_default(),
                p.unit.clone(),
                p.months.to_string(),
                date(p.anchor.into()),
                p.lead.to_string(),
                p.trial.map(|d| date(d.into())).unwrap_or_default(),
                p.note.clone(),
            ]
        } else {
            [
                String::new(),
                String::new(),
                "VND".into(),
                "1".into(),
                date(day),
                "3".into(),
                String::new(),
                String::new(),
            ]
        };
        Self {
            id: p.map(|p| p.id),
            fields,
            turn: 0,
            group: 0,
            calendar: None,
            error: "",
        }
    }
    fn build(&self, old: Option<&Plan>, id: u32) -> Result<Plan, &'static str> {
        let [name, price, unit, cycle, start, lead, end, note] =
            self.fields.each_ref().map(|x| x.trim());
        let unit = unit.to_ascii_uppercase();
        if name.is_empty()
            || name.chars().count() > 80
            || note.chars().count() > 180
            || [name, note]
                .iter()
                .any(|s| s.chars().filter(char::is_ascii_digit).count() >= 13)
        {
            return Err(t!(
                "Kiểm tra tên, ghi chú. Không nhập số thẻ.",
                "Check name and note. Never enter card numbers."
            ));
        }
        if unit.len() != 3 || !unit.bytes().all(|x| x.is_ascii_uppercase()) {
            return Err(t!(
                "Nhập mã tiền như VND, USD, EUR.",
                "Enter a currency like VND, USD, EUR."
            ));
        }
        let amount = if price.is_empty() {
            None
        } else {
            Some(amount(price, &unit).ok_or(t!(
                "Kiểm tra số tiền. VND không có phần lẻ.",
                "Check amount. VND has no decimal places."
            ))?)
        };
        let months = cycle
            .parse()
            .map_err(|_| t!("Nhập số tháng, 0 là tuần.", "Enter months, 0 for weekly."))?;
        let lead = lead
            .parse()
            .map_err(|_| t!("Nhập số ngày nhắc trước.", "Enter days in advance."))?;
        let err = t!(
            "Ngày không hợp lệ. Dùng tháng/ngày/năm.",
            "Invalid date. Use MM/DD/YYYY."
        );
        let anchor = parse_date(start).ok_or(err)?;
        let trial = if end.is_empty() {
            None
        } else {
            Some(parse_date(end).ok_or(err)?)
        };
        let same = old.filter(|p| p.anchor == anchor && p.trial == trial && p.months == months);
        Ok(Plan {
            id,
            name: name.into(),
            amount,
            unit,
            months,
            anchor,
            lead,
            trial,
            note: note.into(),
            paused: old.is_some_and(|p| p.paused),
            warned: same.and_then(|p| p.warned),
            notified: same.and_then(|p| p.notified),
        })
    }
}
pub(crate) fn act(app: &mut App, what: Do, fx: &mut Vec<Effect>) {
    let day = today(app);
    let s = app
        .widgets
        .time
        .billing
        .get_or_insert_with(Default::default);
    let plans = &mut app.saved.widgets.time.plans;
    let picked = matches!(what, Do::Pick(..));
    match what {
        Do::Edit(id) => {
            s.draft = Some(Draft::new(plans.iter().find(|p| Some(p.id) == id), day));
            return;
        }
        Do::Calendar(view) => {
            if let Some(d) = &mut s.draft {
                d.calendar = view;
            }
            return;
        }
        Do::Group(g) => {
            if let Some(d) = &mut s.draft {
                d.group = g
            }
            return;
        }
        Do::Type(i, value) | Do::Pick(i, value) => {
            if let Some(d) = &mut s.draft
                && let Some(f) = d.fields.get_mut(i)
            {
                *f = value;
                d.error = "";
                if picked {
                    d.calendar = None;
                    d.turn = d.turn.wrapping_add(1)
                }
            }
            return;
        }
        Do::Cancel => {
            s.draft = None;
            refresh(app);
            return;
        }
        Do::Save => {
            let Some(d) = &mut s.draft else { return };
            let new_id = (1..)
                .find(|id| !plans.iter().chain(s.deleted.iter()).any(|p| p.id == *id))
                .unwrap();
            let old = plans.iter_mut().find(|p| Some(p.id) == d.id);
            let id = d.id.unwrap_or(new_id);
            match d.build(old.as_deref(), id) {
                Ok(item) => {
                    if let Some(p) = old {
                        *p = item
                    } else {
                        plans.push(item)
                    }
                }
                Err(e) => {
                    d.error = e;
                    return;
                }
            }
        }
        Do::Toggle(id) => {
            if let Some(p) = plans.iter_mut().find(|p| p.id == id) {
                p.paused = !p.paused
            }
        }
        Do::Remove(id) => {
            if let Some(i) = plans.iter().position(|p| p.id == id) {
                s.deleted = Some(plans.remove(i))
            }
        }
        Do::Undo => {
            if let Some(p) = s.deleted.take() {
                plans.push(p)
            }
        }
    }
    s.draft = None;
    refresh(app);
    fx.push(Effect::Save(Box::new(app.saved.clone())));
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> Plan {
        let mut d = Draft::new(None, day_number(2024, 1, 31));
        d.fields[0] = "Netflix".into();
        d.fields[1] = "90000".into();
        d.build(None, 1).unwrap()
    }
    #[test]
    fn from_anchor() {
        let mut p = sample();
        for months in [1, 3, 6, 12, 5] {
            p.months = months;
            let mut d = i64::from(p.anchor);
            for _ in 0..48 {
                d = p.next(d + 1);
                let (y, m, day) = date_of(d);
                assert_eq!(day, days_in(y, m));
                assert!(p.on(d))
            }
        }
        p.anchor = day_number(2024, 2, 29) as i32;
        p.months = 12;
        assert_eq!(date_of(p.next(day_number(2025, 1, 1))), (2025, 2, 28));
        assert_eq!(date_of(p.next(day_number(2028, 1, 1))), (2028, 2, 29));
        p.months = 0;
        assert_eq!(date_of(p.next(day_number(2024, 3, 1))), (2024, 3, 7));
    }
    #[test]
    fn totals_and_recovery() {
        assert_eq!(amount("1.5", "VND"), None);
        assert_eq!(amount("99.000", "VND"), Some(99_000));
        assert_eq!(amount("1.250.000", "VND"), Some(1_250_000));
        assert_eq!(amount("1,299.50", "USD"), Some(129_950));
        assert_eq!(amount("1.299", "EUR"), Some(129_900));
        assert_eq!(amount("12,30", "USD"), Some(1230));
        let mut a = App::new(Default::default(), Default::default());
        a.clock.year = 2024;
        a.clock.month = 2;
        a.clock.day = 26;
        let mut usd = sample();
        usd.unit = "USD".into();
        usd.amount = Some(1230);
        usd.id = 2;
        a.saved.widgets.time.plans = vec![sample(), usd];
        refresh(&mut a);
        let s = state(&a).unwrap();
        assert_eq!(s.totals["USD"], (1230, 14760));
        assert_eq!(s.totals["VND"], (90000, 1080000));
        let json = serde_json::to_string(&a.saved).unwrap();
        assert!(serde_json::from_str::<crate::data::Saved>(&json[..json.len() - 1]).is_err());
        let old = serde_json::from_str(&json).unwrap();
        a.saved = Default::default();
        a.saved.recover(old);
        assert_eq!(plans(&a).len(), 2);
        act(&mut a, Do::Remove(1), &mut vec![]);
        assert_eq!(plans(&a).len(), 1);
        act(&mut a, Do::Undo, &mut vec![]);
        assert_eq!(plans(&a).len(), 2);
    }
    #[test]
    fn catch_up_once() {
        let mut a = App::new(Default::default(), Default::default());
        a.clock.year = 2024;
        a.clock.month = 2;
        a.clock.day = 26;
        a.clock.hour = 8;
        a.saved.widgets.time.plans.push(sample());
        let mut fx = vec![];
        clock(&mut a, &mut fx);
        assert!(fx.is_empty());
        a.clock.day = 27;
        clock(&mut a, &mut fx);
        assert_eq!(fx.len(), 1);
        checked(&mut a, 1, true, &mut fx);
        assert!(plans(&a)[0].warned.is_none());
        clock(&mut a, &mut fx);
        checked(&mut a, 2, false, &mut fx);
        assert!(plans(&a)[0].warned.is_some());
        let mut b = App::new(Default::default(), a.saved.clone());
        b.clock = a.clock;
        fx.clear();
        clock(&mut b, &mut fx);
        assert!(fx.is_empty());
        b.clock.day = 29;
        b.clock.hour = 12;
        clock(&mut b, &mut fx);
        assert_eq!(fx.len(), 1);
        checked(&mut b, 3, false, &mut fx);
        assert_eq!(plans(&b)[0].notified, plans(&b)[0].warned);
    }
}
