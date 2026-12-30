//! Tỷ giá tiền tệ và vàng (XAU).

use std::collections::BTreeMap;

use super::super::{Bit, Block, Button, Chart, Choice, Do as WidgetDo, Face, Field, Hero, Tone};
use super::{Do, MoneyReport};
use crate::app::App;
use crate::msg::Action;

pub static QUICK: crate::lang::Table<(&'static str, &'static str)> = crate::lang::table!(label, [
    ("VND", "VND"),
    ("USD", "USD"),
    ("EUR", "EUR"),
    ("JPY", "JPY"),
    ("KRW", "KRW"),
    ("CNY", "CNY"),
    ("GBP", "GBP"),
    ("SGD", "SGD"),
    ("THB", "THB"),
    ("XAU", label("Vàng", "Gold")),
]);

pub(super) fn active_pair(app: &App) -> (String, String) {
    let cfg_from = norm_code(&app.config.currency.from, "USD");
    let cfg_to = norm_code(&app.config.currency.to, "VND");
    let st = &app.widgets.online;
    (st.money_from.clone().unwrap_or(cfg_from), st.money_to.clone().unwrap_or(cfg_to))
}

fn norm_code(raw: &str, fallback: &str) -> String {
    let s = raw.trim().to_ascii_uppercase();
    if s.is_empty() { fallback.into() } else { s }
}

/// Đọc số tiền từ chuỗi người dùng gõ: hỗ trợ cả `100,5`, `100.5`, `1.000.000`, `1,000,000`, `1.234,5`.
pub fn parse_amount(raw: &str) -> Option<f64> {
    let s: String = raw.chars().filter(|c| !c.is_whitespace() && *c != '_').collect();
    if s.is_empty() {
        return None;
    }
    let dots = s.matches('.').count();
    let commas = s.matches(',').count();
    let clean = match (dots, commas) {
        (0, 0) => s,
        (d, 0) if d > 1 => s.replace('.', ""),
        (0, c) if c > 1 => s.replace(',', ""),
        // `100.000` là một trăm nghìn, còn `100.5` là số lẻ.
        (1, 0) if !crate::lang::english() && s.split_once('.').is_some_and(|(a, b)| (1..=3).contains(&a.len()) && a != "0" && b.len() == 3) => {
            s.replace('.', "")
        }
        (1, 0) => s,
        (0, 1) if crate::lang::english() && s.split_once(',').is_some_and(|(a, b)| (1..=3).contains(&a.len()) && a != "0" && b.len() == 3) => s.replace(',', ""),
        (0, 1) => s.replace(',', "."),
        _ => {
            if s.rfind(',') > s.rfind('.') {
                s.replace('.', "").replace(',', ".")
            } else {
                s.replace(',', "")
            }
        }
    };
    let v: f64 = clean.parse().ok()?;
    (v.is_finite() && v > 0.0).then_some(v)
}

/// Viết số tiền kiểu Việt: dấu `.` ngăn nghìn, dấu `,` thập phân.
pub fn fmt_amount(v: f64) -> String {
    if !v.is_finite() {
        return "—".into();
    }
    let neg = v < 0.0;
    let abs = v.abs();
    let decimals = if abs >= 1000.0 {
        0
    } else if abs >= 10.0 {
        2
    } else if abs >= 0.1 {
        4
    } else if abs > 0.0 {
        6
    } else {
        0
    };
    let raw = format!("{abs:.decimals$}");
    let (int_part, frac_part) = raw.split_once('.').unwrap_or((raw.as_str(), ""));
    let frac = frac_part.trim_end_matches('0');
    let grouped = crate::fmt::group_thousands(int_part);
    let sign = if neg { "−" } else { "" };
    if frac.is_empty() {
        format!("{sign}{grouped}")
    } else {
        crate::tf!("{sign}{grouped},{frac}", "{sign}{grouped}.{frac}")
    }
}

fn cross_rate(rates: &BTreeMap<String, f64>, from: &str, to: &str) -> Option<f64> {
    if from == to {
        return Some(1.0);
    }
    let a = *rates.get(from)?;
    let b = *rates.get(to)?;
    (a > 0.0 && b > 0.0).then_some(b / a)
}

fn short_date(iso: &str) -> String {
    let mut parts = iso.split('-');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(_), Some(m), Some(d)) => crate::tf!("{d}/{m}", "{m}/{d}"),
        _ => iso.into(),
    }
}

fn amount_action(s: String) -> Action {
    Action::Widget(WidgetDo::Online(Do::MoneyAmount(s)))
}

fn bar_chip(app: &App, rep: &MoneyReport) -> Vec<Bit> {
    let from_code = norm_code(&app.config.currency.from, "USD");
    let to_code = norm_code(&app.config.currency.to, "VND");
    let Some(rate) = cross_rate(&rep.rates, &from_code, &to_code) else {
        return vec![Bit::Text(from_code, Tone::Muted), Bit::Text("—".into(), Tone::Muted)];
    };
    let mut chip = vec![Bit::Text(from_code, Tone::Muted), Bit::Number(fmt_amount(rate))];
    if to_code != "VND" {
        chip.push(Bit::Text(to_code, Tone::Muted));
    }
    chip
}

pub fn face(app: &App) -> Face {
    let st = &app.widgets.online;
    let Some(rep) = &st.money else {
        if let Some(err) = &st.money_err {
            return Face {
                chip: vec![Bit::Text(crate::t!("Lỗi mạng", "Network error").into(), Tone::Warn)],
                card: vec![Block::Note(crate::tf!("Không đọc được tỷ giá ({err}).", "Could not load rates ({err})"))],
            };
        }
        return Face {
            chip: vec![Bit::Text(crate::t!("Tỷ giá", "Rates").into(), Tone::Muted)],
            card: vec![Block::Note(crate::t!("Đang tải tỷ giá…", "Loading rates…").into())],
        };
    };

    let chip = bar_chip(app, rep);
    let (from, to) = active_pair(app);
    let amount = st.money_amount.unwrap_or(1.0);
    let rate = cross_rate(&rep.rates, &from, &to);

    let hero = match rate {
        Some(r) => {
            let result = fmt_amount(amount * r);
            let from_label = if from == "XAU" { crate::t!("XAU (vàng)", "XAU (gold)") } else { from.as_str() };
            let note = if (amount - 1.0).abs() < 1e-9 {
                format!("1 {from_label}")
            } else {
                format!("{} {from_label} · 1 {from} = {} {to}", fmt_amount(amount), fmt_amount(r))
            };
            Hero::new(result, note).unit(to.clone())
        }
        None => Hero::new("—", crate::tf!("Chưa có tỷ giá {from} → {to}", "No rate for {from} → {to}")),
    };

    let choices = QUICK
        .iter()
        .map(|&(code, label)| Choice {
            label: label.into(),
            on: code == from,
            action: Action::Widget(WidgetDo::Online(Do::MoneyPick(code.into()))),
        })
        .collect();

    let mut card = vec![
        Block::Hero(hero),
        Block::Field(Field { hint: crate::tf!("Nhập số tiền ({from}), rồi Enter", "Enter amount ({from}), press Enter"), make: amount_action }),
        Block::Buttons(vec![Button::new(crate::tf!("Đổi chiều {from} ↔ {to}", "Swap {from} ↔ {to}"), Action::Widget(WidgetDo::Online(Do::MoneySwap)))]),
        Block::Choices(choices),
    ];

    let series: Vec<(&str, f64)> = rep
        .history
        .iter()
        .filter_map(|p| Some((p.date.as_str(), cross_rate(&p.rates, &from, &to)?)))
        .collect();
    let date_tag = short_date(&rep.date);
    let mut footer = if rep.stale {
        crate::tf!("Mất mạng · ngày {date_tag}", "Offline · {date_tag}")
    } else {
        crate::tf!("Cập nhật ngày {date_tag}", "Updated {date_tag}")
    };

    if series.len() >= 2 {
        let min = series.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
        let max = series.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max);
        let span = max - min;
        let points: Vec<f32> = series
            .iter()
            .map(|&(_, v)| if span < 1e-12 { 0.5 } else { (0.12 + 0.76 * (v - min) / span) as f32 })
            .collect();
        let labels = vec![
            short_date(series.first().unwrap().0),
            short_date(series[series.len() / 2].0),
            short_date(series.last().unwrap().0),
        ];
        card.push(Block::Chart(Chart { points, bars: false, labels, picked: None, actions: None }));
        let tail = if rep.stale { crate::tf!("mất mạng, {date_tag}", "offline, {date_tag}") } else { crate::tf!("ngày {date_tag}", "as of {date_tag}") };
        footer = crate::tf!("30 ngày: {} – {} {to} · {tail}", "30 days: {} – {} {to} · {tail}", fmt_amount(min), fmt_amount(max));
    }
    card.push(Block::Note(footer));

    Face { chip, card }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::config::Config;
    use crate::data::Saved;
    use crate::msg::{Action, Event, Msg};
    use crate::widget::online::{self, MoneyPoint, MoneyReport};
    use crate::widget::{Bit, Block, Data, Do};

    #[test]
    fn formats_and_parses_vietnamese_and_standard_numbers() {
        assert_eq!(fmt_amount(26_345.4), "26.345");
        assert_eq!(fmt_amount(94_922_913.2), "94.922.913");
        assert_eq!(fmt_amount(150.6), "150,6");
        assert_eq!(fmt_amount(0.92), "0,92");
        assert_eq!(fmt_amount(0.000277), "0,000277");

        assert_eq!(parse_amount("100"), Some(100.0));
        assert_eq!(parse_amount("100,5"), Some(100.5));
        assert_eq!(parse_amount("100.5"), Some(100.5));
        assert_eq!(parse_amount("100.000"), Some(100_000.0));
        assert_eq!(parse_amount("0.125"), Some(0.125));
        assert_eq!(parse_amount("1.000.000"), Some(1_000_000.0));
        assert_eq!(parse_amount("1,000,000"), Some(1_000_000.0));
        assert_eq!(parse_amount("1.234,5"), Some(1234.5));
        assert_eq!(parse_amount("0"), None);
        assert_eq!(parse_amount("-5"), None);
        assert_eq!(parse_amount("abc"), None);
    }

    #[test]
    fn money_card_supports_amount_swap_quick_pick_and_chart() {
        let mut app = App::new(Config::default(), Saved::default());
        let mut rates = BTreeMap::new();
        rates.insert("USD".into(), 1.0);
        rates.insert("VND".into(), 26_345.0);
        rates.insert("EUR".into(), 0.92);
        rates.insert("XAU".into(), 0.000277);
        let history = (0..10)
            .map(|i| {
                let mut r = rates.clone();
                r.insert("VND".into(), 26_000.0 + f64::from(i) * 40.0);
                MoneyPoint { date: format!("2026-12-{:02}", 15 + i), rates: r }
            })
            .collect();
        let rep = MoneyReport { base: "USD".into(), date: "2026-12-24".into(), read_at: 1000, stale: false, rates, history };
        app.on(1, Msg::Event(Event::Widget(Data::Online(online::Data::Money(Some(rep), None)))));

        let f = face(&app);
        assert!(f.chip.iter().any(|b| matches!(b, Bit::Number(n) if n == "26.345")));
        assert!(f.card.iter().any(|b| matches!(b, Block::Field(_))));
        assert!(f.card.iter().any(|b| matches!(b, Block::Choices(c) if c.len() == 10)));
        assert!(f.card.iter().any(|b| matches!(b, Block::Chart(c) if !c.bars && c.points.len() == 10)));

        app.on(2, Msg::Do(0, Action::Widget(Do::Online(online::Do::MoneyAmount("100".into())))));
        let f2 = face(&app);
        assert!(f2.card.iter().any(|b| matches!(b, Block::Hero(h) if h.value == "2.634.500")));

        app.on(3, Msg::Do(0, Action::Widget(Do::Online(online::Do::MoneySwap))));
        let f3 = face(&app);
        assert!(f3.card.iter().any(|b| matches!(b, Block::Hero(h) if h.unit == "USD")));

        app.on(4, Msg::Do(0, Action::Widget(Do::Online(online::Do::MoneyPick("EUR".into())))));
        let f4 = face(&app);
        assert!(f4.card.iter().any(|b| matches!(b, Block::Hero(h) if h.note.contains("EUR"))));
    }
}
