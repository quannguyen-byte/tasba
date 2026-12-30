//! Đổi đơn vị: 10 nhóm (Dài, Nặng, Dung lượng 1000/1024, Thời gian, Nhiệt độ, Tốc độ, Diện tích, Thể tích, Góc, CSS).

use std::f64::consts::PI;

use super::Do;
use crate::app::App;
use crate::msg::Action;
use crate::widget::{Bit, Block, Choice, Do as WidgetDo, Face, Field, Hero, Line, Tone};

const CAT_COUNT: usize = 10;
const TEMP_CAT: usize = 4;
const CSS_CAT: usize = 9;

struct Unit {
    /// Ký hiệu hiển thị trong kết quả và trên thanh.
    sym: &'static str,
    /// Nhãn nút chọn đơn vị gốc (tránh ký tự quá mảnh).
    chip: &'static str,
    /// Tên tiếng Việt trên từng dòng.
    name: &'static str,
    /// Hệ số đổi sang đơn vị cơ sở (không dùng cho Nhiệt độ).
    factor: f64,
    /// Các cách gõ tắt nhận diện được (chữ thường).
    aliases: &'static [&'static str],
}

struct Category {
    name: &'static str,
    default_value: f64,
    default_from: usize,
    default_to: usize,
    units: &'static [Unit],
}

const fn u(sym: &'static str, name: &'static str, factor: f64, aliases: &'static [&'static str]) -> Unit {
    Unit { sym, chip: sym, name, factor, aliases }
}

const fn u_chip(
    sym: &'static str,
    chip: &'static str,
    name: &'static str,
    factor: f64,
    aliases: &'static [&'static str],
) -> Unit {
    Unit { sym, chip, name, factor, aliases }
}

static CATEGORIES: crate::lang::Table<Category> = crate::lang::table!(label, [
    Category {
        name: label("Dài", "Length"),
        default_value: 1.0,
        default_from: 3, // km
        default_to: 7,   // mi
        units: &[
            u("mm", label("Milimét", "Millimeter"), 0.001, &["mm", "milimet"]),
            u("cm", label("Centimét", "Centimeter"), 0.01, &["cm", "centimet"]),
            u("m", label("Mét", "Meter"), 1.0, &["m", "met", "mét", "meter", "meters"]),
            u("km", label("Kilômét", "Kilometer"), 1_000.0, &["km", "kilomet"]),
            u("in", "Inch", 0.0254, &["in", "inch", "inches"]),
            u("ft", "Foot", 0.3048, &["ft", "foot", "feet"]),
            u("yd", "Yard", 0.9144, &["yd", "yard", "yards"]),
            u("mi", label("Dặm", "Mile"), 1_609.344, &["mi", "mile", "miles", "dam", "dặm"]),
        ],
    },
    Category {
        name: label("Nặng", "Weight"),
        default_value: 1.0,
        default_from: 2, // kg
        default_to: 5,   // lb
        units: &[
            u("mg", label("Miligam", "Milligram"), 0.001, &["mg"]),
            u("g", label("Gam", "Gram"), 1.0, &["g", "gam", "gram", "grams"]),
            u("kg", label("Kilôgam", "Kilogram"), 1_000.0, &["kg", "kilo", "kilogam"]),
            u("t", label("Tấn", "Tonne"), 1_000_000.0, &["t", "tan", "tấn", "ton", "tonne"]),
            u("oz", "Ounce", 28.349_523_125, &["oz", "ounce", "ounces"]),
            u("lb", "Pound", 453.592_37, &["lb", "lbs", "pound", "pounds"]),
        ],
    },
    Category {
        name: label("Dung lượng", "Storage"),
        default_value: 1.0,
        default_from: 4, // GB
        default_to: 8,   // GiB
        units: &[
            u("bit", "Bit", 0.125, &["bit", "bits"]),
            u("B", "Byte", 1.0, &["b", "byte", "bytes"]),
            u("KB", "Kilobyte (1000)", 1e3, &["kb"]),
            u("MB", "Megabyte (1000)", 1e6, &["mb"]),
            u("GB", "Gigabyte (1000)", 1e9, &["gb"]),
            u("TB", "Terabyte (1000)", 1e12, &["tb"]),
            u("KiB", "Kibibyte (1024)", 1_024.0, &["kib"]),
            u("MiB", "Mebibyte (1024)", 1_048_576.0, &["mib"]),
            u("GiB", "Gibibyte (1024)", 1_073_741_824.0, &["gib"]),
            u("TiB", "Tebibyte (1024)", 1_099_511_627_776.0, &["tib"]),
        ],
    },
    Category {
        name: label("Thời gian", "Time"),
        default_value: 1.0,
        default_from: 3, // h
        default_to: 2,   // min
        units: &[
            u("ms", label("Mili giây", "Millisecond"), 0.001, &["ms", "msec"]),
            u("s", label("Giây", "Second"), 1.0, &["s", "sec", "giay", "giây"]),
            u("min", label("Phút", "Minute"), 60.0, &["min", "ph", "phut", "phút"]),
            u("h", label("Giờ", "Hour"), 3_600.0, &["h", "hr", "gio", "giờ", "hour"]),
            u(label("ngày", "d"), label("Ngày", "Day"), 86_400.0, &["d", "day", "days", "ngay", "ngày"]),
            u(label("tuần", "wk"), label("Tuần", "Week"), 604_800.0, &["wk", "week", "weeks", "tuan", "tuần"]),
        ],
    },
    Category {
        name: label("Nhiệt độ", "Temperature"),
        default_value: 25.0,
        default_from: 0, // °C
        default_to: 1,   // °F
        units: &[
            u("°C", label("Độ C", "Celsius"), 1.0, &["c", "°c", "celsius"]),
            u("°F", label("Độ F", "Fahrenheit"), 1.0, &["f", "°f", "fahrenheit"]),
            u("K", "Kelvin", 1.0, &["k", "kelvin"]),
        ],
    },
    Category {
        name: label("Tốc độ", "Speed"),
        default_value: 100.0,
        default_from: 1, // km/h
        default_to: 2,   // mph
        units: &[
            u("m/s", label("Mét/giây", "Meters/second"), 1.0, &["m/s", "mps"]),
            u("km/h", label("Kilômét/giờ", "Kilometers/hour"), 1_000.0 / 3_600.0, &["km/h", "kmh", "kph"]),
            u("mph", label("Dặm/giờ", "Miles/hour"), 1_609.344 / 3_600.0, &["mph"]),
            u("kn", label("Hải lý/giờ", "Knots"), 1_852.0 / 3_600.0, &["kn", "kt", "knot", "knots"]),
        ],
    },
    Category {
        name: label("Diện tích", "Area"),
        default_value: 1.0,
        default_from: 2, // m²
        default_to: 5,   // ft²
        units: &[
            u("mm²", label("Milimét vuông", "Square millimeter"), 1e-6, &["mm2", "mm²"]),
            u("cm²", label("Centimét vuông", "Square centimeter"), 1e-4, &["cm2", "cm²"]),
            u("m²", label("Mét vuông", "Square meter"), 1.0, &["m2", "m²", "sqm"]),
            u("ha", label("Hecta", "Hectare"), 10_000.0, &["ha", "hectare"]),
            u("km²", label("Kilômét vuông", "Square kilometer"), 1_000_000.0, &["km2", "km²"]),
            u("ft²", label("Foot vuông", "Square foot"), 0.092_903_04, &["ft2", "ft²", "sqft"]),
            u("acre", label("Mẫu Anh", "Acre"), 4_046.856_422_4, &["acre", "acres"]),
        ],
    },
    Category {
        name: label("Thể tích", "Volume"),
        default_value: 1.0,
        default_from: 1, // L
        default_to: 5,   // gal
        units: &[
            u("mL", label("Mililít", "Milliliter"), 0.001, &["ml", "mililit"]),
            u("L", label("Lít", "Liter"), 1.0, &["l", "lit", "lít", "liter", "litre"]),
            u("m³", label("Mét khối", "Cubic meter"), 1_000.0, &["m3", "m³"]),
            u("fl oz", "Fluid ounce", 0.029_573_529_562_5, &["fl oz", "floz"]),
            u("cup", label("Cốc Mỹ", "US cup"), 0.236_588_236_5, &["cup", "cups"]),
            u("gal", label("Gallon Mỹ", "US gallon"), 3.785_411_784, &["gal", "gallon", "gallons"]),
        ],
    },
    Category {
        name: label("Góc", "Angle"),
        default_value: 180.0,
        default_from: 0, // °
        default_to: 1,   // rad
        units: &[
            u_chip("°", label("độ", "deg"), label("Độ", "Degree"), 1.0, &["°", "deg", "độ", "do"]),
            u("rad", "Radian", 180.0 / PI, &["rad", "radian"]),
            u("grad", "Gradian", 0.9, &["grad", "gon"]),
            u(label("vòng", "turn"), label("Vòng quay", "Turn"), 360.0, &["turn", "vong", "vòng"]),
        ],
    },
    Category {
        name: "CSS",
        default_value: 16.0,
        default_from: 0, // px
        default_to: 1,   // rem
        units: &[
            u("px", "Pixel", 1.0, &["px"]),
            u("rem", "Root em", 16.0, &["rem"]),
            u("em", "Em", 16.0, &["em"]),
            u("pt", "Point", 4.0 / 3.0, &["pt"]),
        ],
    },
]);

#[derive(Clone, Debug)]
struct Slot {
    value: f64,
    from: usize,
    to: usize,
}

#[derive(Clone, Debug)]
pub struct State {
    slots: [Slot; CAT_COUNT],
    pub error: Option<String>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            slots: std::array::from_fn(|i| Slot {
                value: CATEGORIES[i].default_value,
                from: CATEGORIES[i].default_from,
                to: CATEGORIES[i].default_to,
            }),
            error: None,
        }
    }
}

fn convert(cat: usize, from: usize, to: usize, v: f64) -> f64 {
    if from == to {
        return v;
    }
    if cat == TEMP_CAT {
        let c = match from {
            0 => v,
            1 => (v - 32.0) * 5.0 / 9.0,
            _ => v - 273.15,
        };
        return match to {
            0 => c,
            1 => c * 9.0 / 5.0 + 32.0,
            _ => c + 273.15,
        };
    }
    let units = CATEGORIES[cat].units;
    v * units[from].factor / units[to].factor
}

/// Viết số kiểu Việt Nam: dấu chấm ngăn hàng nghìn, dấu phẩy thập phân.
pub fn format_vn(v: f64) -> String {
    if !v.is_finite() {
        return "—".into();
    }
    let abs = v.abs();
    if abs == 0.0 {
        return "0".into();
    }
    if !(1e-6..1e12).contains(&abs) {
        let s = format!("{abs:.3e}");
        let (m, exp) = s.split_once('e').unwrap_or((&s, "0"));
        let m = m.trim_end_matches('0').trim_end_matches('.').replace('.', crate::t!(",", "."));
        let sign = if v < 0.0 { "-" } else { "" };
        return format!("{sign}{m}e{exp}");
    }
    let decimals = if abs < 0.01 { 6 } else { 4 };
    let text = format!("{abs:.decimals$}");
    let (whole, part) = text.split_once('.').unwrap_or((&text, ""));
    let part = part.trim_end_matches('0');
    let mut out = String::new();
    if v < 0.0 && (whole != "0" || !part.is_empty()) {
        out.push('-');
    }
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            out.push(crate::t!('.', ','));
        }
        out.push(c);
    }
    if !part.is_empty() {
        out.push(crate::t!(',', '.'));
        out.push_str(part);
    }
    out
}

fn format_qty(v: f64, sym: &str) -> String {
    if sym == "°" { format!("{}°", format_vn(v)) } else { format!("{} {sym}", format_vn(v)) }
}

fn unit_input(s: String) -> Action {
    Action::Widget(WidgetDo::Tools(Do::UnitInput(s)))
}

pub fn face(app: &App) -> Face {
    let cat_idx = app.tab("unit_converter").min(CAT_COUNT - 1);
    let cat = &CATEGORIES[cat_idx];
    let slot = &app.widgets.tools.units.slots[cat_idx];
    let from = slot.from.min(cat.units.len() - 1);
    let to = if slot.to < cat.units.len() && slot.to != from { slot.to } else { usize::from(from == 0) };
    let target_val = convert(cat_idx, from, to, slot.value);

    let from_text = format_qty(slot.value, cat.units[from].sym);
    let to_text = format_qty(target_val, cat.units[to].sym);
    let chip = vec![Bit::Text(format!("{from_text} = {to_text}"), Tone::Plain)];

    let cat_choices: Vec<Choice> = CATEGORIES
        .iter()
        .enumerate()
        .map(|(i, c)| Choice { label: c.name.into(), on: i == cat_idx, action: Action::Widget(WidgetDo::Tab("unit_converter", i)) })
        .collect();

    let hero_note = if cat_idx == CSS_CAT {
        crate::tf!("{from_text} · cỡ gốc 16 px", "{from_text} · base 16 px")
    } else {
        from_text
    };
    let hero = Hero::new(format_vn(target_val), hero_note).unit(cat.units[to].sym);

    let unit_choices: Vec<Choice> = cat
        .units
        .iter()
        .enumerate()
        .map(|(i, unit)| Choice {
            label: unit.chip.into(),
            on: i == from,
            action: Action::Widget(WidgetDo::Tools(Do::UnitSource(cat_idx, i))),
        })
        .collect();

    let lines: Vec<Line> = cat
        .units
        .iter()
        .enumerate()
        .filter(|&(i, _)| i != from)
        .map(|(i, unit)| {
            let val = convert(cat_idx, from, i, slot.value);
            let mut l = Line::new(unit.name, format_qty(val, unit.sym))
                .action(Action::Widget(WidgetDo::Tools(Do::UnitCopy(cat_idx, i))));
            if i == to {
                l = l.tone(Tone::Accent);
            }
            l
        })
        .collect();

    let mut card = vec![
        Block::Choices(cat_choices),
        Block::Hero(hero),
        Block::Field(Field { hint: crate::t!("Gõ số, ví dụ 5 km, 1,5 GB, 72 F", "Enter e.g. 5 km, 1.5 GB, 72 F").into(), make: unit_input }),
    ];
    if let Some(err) = &app.widgets.tools.units.error {
        card.push(Block::Note(err.clone()));
    }
    card.push(Block::Choices(unit_choices));
    card.push(Block::Lines(lines));
    Face { chip, card }
}

pub fn set_input(app: &mut App, raw: &str) {
    let s = raw.trim();
    if s.is_empty() {
        return;
    }
    let Some((num, unit_part)) = split_number_unit(s) else {
        app.widgets.tools.units.error = Some(crate::tf!("Không đọc được \"{s}\" — thử kiểu 5 km, 1,5 GB, 72 F.", "Invalid input “{s}”. Try 5 km, 1.5 GB, 72 F."));
        return;
    };
    let cur_cat = app.tab("unit_converter").min(CAT_COUNT - 1);
    if unit_part.is_empty() {
        app.widgets.tools.units.slots[cur_cat].value = num;
        app.widgets.tools.units.error = None;
        return;
    }
    let Some((cat, u_idx)) = find_unit(cur_cat, unit_part) else {
        app.widgets.tools.units.error = Some(crate::tf!("Không nhận ra đơn vị \"{unit_part}\".", "Unknown unit “{unit_part}”"));
        return;
    };
    app.widgets.tools.units.error = None;
    if cat != cur_cat {
        app.back = cat < cur_cat;
        app.widgets.tab.insert("unit_converter", cat);
    }
    let slot = &mut app.widgets.tools.units.slots[cat];
    slot.value = num;
    if slot.to == u_idx {
        slot.to = if slot.from != u_idx { slot.from } else { usize::from(u_idx == 0) };
    }
    slot.from = u_idx;
}

pub fn pick_source(app: &mut App, cat: usize, unit: usize) {
    if cat >= CAT_COUNT || unit >= CATEGORIES[cat].units.len() {
        return;
    }
    app.widgets.tools.units.error = None;
    let slot = &mut app.widgets.tools.units.slots[cat];
    if slot.from == unit {
        return;
    }
    if slot.to == unit {
        slot.to = slot.from;
    }
    slot.from = unit;
}

/// Chọn dòng kết quả làm cặp chính trên thanh và trả chuỗi để chép.
pub fn pick_target(app: &mut App, cat: usize, unit: usize) -> Option<String> {
    if cat >= CAT_COUNT || unit >= CATEGORIES[cat].units.len() {
        return None;
    }
    let slot = &mut app.widgets.tools.units.slots[cat];
    if unit == slot.from {
        return None;
    }
    slot.to = unit;
    let val = convert(cat, slot.from, unit, slot.value);
    Some(format_qty(val, CATEGORIES[cat].units[unit].sym))
}

fn split_number_unit(s: &str) -> Option<(f64, &str)> {
    let s = s.trim();
    let (neg, rest) = match s.chars().next()? {
        '-' | '−' => (true, &s[s.chars().next()?.len_utf8()..]),
        '+' => (false, &s[1..]),
        _ => (false, s),
    };
    let rest = rest.trim_start();
    let end = rest.find(|c: char| !c.is_ascii_digit() && c != '.' && c != ',').unwrap_or(rest.len());
    if end == 0 {
        return None;
    }
    let mut num = parse_vn_number(&rest[..end])?;
    if !num.is_finite() {
        return None;
    }
    if neg {
        num = -num;
    }
    Some((num, rest[end..].trim()))
}

fn parse_vn_number(s: &str) -> Option<f64> {
    let digits = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    let (whole, part) = match s.split_once(crate::t!(',', '.')) {
        Some((w, p)) => (w, digits(p).then_some(p)?),
        None => (s, ""),
    };
    if whole.is_empty() && !part.is_empty() {
        return format!("0.{part}").parse().ok();
    }
    let mut groups = whole.split(crate::t!('.', ','));
    let first = groups.next()?;
    let rest: Vec<&str> = groups.collect();
    if rest.is_empty() {
        if !digits(first) {
            return None;
        }
        return format!("{first}.{part}0").parse().ok();
    }
    if first.is_empty() && rest.len() == 1 && part.is_empty() && digits(rest[0]) {
        return format!("0.{}", rest[0]).parse().ok();
    }
    if !digits(first) || !rest.iter().all(|g| digits(g)) {
        return None;
    }
    let thousands = first.len() <= 3 && first != "0" && rest.iter().all(|g| g.len() == 3);
    let text = match rest.as_slice() {
        _ if thousands => format!("{first}{}.{part}0", rest.concat()),
        [one] if part.is_empty() => format!("{first}.{one}"),
        _ => return None,
    };
    text.parse().ok()
}

fn find_unit(prefer_cat: usize, raw: &str) -> Option<(usize, usize)> {
    let trimmed = raw.trim();
    let lower = trimmed.to_lowercase();
    let check_cat = |c: usize, exact: bool| -> Option<(usize, usize)> {
        for (i, unit) in CATEGORIES[c].units.iter().enumerate() {
            if exact {
                if unit.sym == trimmed || unit.chip == trimmed {
                    return Some((c, i));
                }
            } else if unit.sym.to_lowercase() == lower || unit.aliases.contains(&lower.as_str())
                || (crate::lang::active() > 1 && unit.name.to_lowercase() == lower)
                || CATEGORIES.vi[c].units[i].name.to_lowercase() == lower
                || CATEGORIES.en[c].units[i].name.to_lowercase() == lower {
                return Some((c, i));
            }
        }
        None
    };
    // Ưu tiên khớp đúng hoa/thường trong nhóm đang chọn, rồi mọi nhóm, cuối cùng mới bỏ hoa/thường.
    if let Some(hit) = check_cat(prefer_cat, true) {
        return Some(hit);
    }
    for c in 0..CAT_COUNT {
        if let Some(hit) = check_cat(c, true) {
            return Some(hit);
        }
    }
    if let Some(hit) = check_cat(prefer_cat, false) {
        return Some(hit);
    }
    for c in 0..CAT_COUNT {
        if let Some(hit) = check_cat(c, false) {
            return Some(hit);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::data::Saved;

    fn mk_app() -> App {
        App::new(Config::default(), Saved::default())
    }

    #[test]
    fn default_chip_is_one_km_to_miles() {
        let app = mk_app();
        let f = face(&app);
        assert_eq!(f.chip, vec![Bit::Text("1 km = 0,6214 mi".into(), Tone::Plain)]);
    }

    #[test]
    fn parses_inputs_with_units_across_categories() {
        let mut app = mk_app();
        set_input(&mut app, "5 km");
        assert_eq!(app.tab("unit_converter"), 0);
        let f = face(&app);
        assert_eq!(f.chip, vec![Bit::Text("5 km = 3,1069 mi".into(), Tone::Plain)]);

        // "1,5 GB" tự chuyển sang nhóm Dung lượng và có cả hệ 1000 lẫn 1024.
        set_input(&mut app, "1,5 GB");
        assert_eq!(app.tab("unit_converter"), 2);
        let f = face(&app);
        let lines: Vec<(String, String)> = f
            .card
            .iter()
            .filter_map(|b| match b {
                Block::Lines(l) => Some(l.iter().map(|x| (x.title.clone(), x.value.clone())).collect::<Vec<_>>()),
                _ => None,
            })
            .flatten()
            .collect();
        assert!(lines.iter().any(|(_, v)| v == "1.500 MB"), "{lines:?}");
        assert!(lines.iter().any(|(_, v)| v == "1,397 GiB"), "{lines:?}");

        // "72 F" tự chuyển sang Nhiệt độ.
        set_input(&mut app, "72 F");
        assert_eq!(app.tab("unit_converter"), 4);
        let f = face(&app);
        let lines: Vec<String> = f
            .card
            .iter()
            .filter_map(|b| match b {
                Block::Lines(l) => Some(l.iter().map(|x| x.value.clone()).collect::<Vec<_>>()),
                _ => None,
            })
            .flatten()
            .collect();
        assert!(lines.iter().any(|v| v == "22,2222 °C"), "{lines:?}");
        assert!(lines.iter().any(|v| v == "295,3722 K"), "{lines:?}");

        // Nhiệt độ âm: -40 C = -40 F.
        set_input(&mut app, "-40 C");
        assert_eq!(convert(TEMP_CAT, 0, 1, -40.0), -40.0);

        // CSS gốc 16: 16 px = 1 rem = 1 em = 12 pt.
        set_input(&mut app, "16 px");
        assert_eq!(app.tab("unit_converter"), 9);
        let f = face(&app);
        let lines: Vec<String> = f
            .card
            .iter()
            .filter_map(|b| match b {
                Block::Lines(l) => Some(l.iter().map(|x| x.value.clone()).collect::<Vec<_>>()),
                _ => None,
            })
            .flatten()
            .collect();
        assert!(lines.iter().any(|v| v == "1 rem"), "{lines:?}");
        assert!(lines.iter().any(|v| v == "1 em"), "{lines:?}");
        assert!(lines.iter().any(|v| v == "12 pt"), "{lines:?}");
    }
}
