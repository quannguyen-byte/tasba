//! Lấy màu: định dạng HEX, RGB, HSL, OKLCH, độ tương phản với trắng và đen theo chuẩn AA.

use super::Do;
use crate::app::App;
use crate::color::{BLACK, Color, WHITE};
use crate::msg::Action;
use crate::widget::{Bit, Block, Button, Do as WidgetDo, Face, Glyph, Hero, Line, Mark, Tone};

pub const MAX_COLORS: usize = 8;

pub fn hex(c: Color) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b)
}

pub fn rgb_str(c: Color) -> String {
    format!("rgb({}, {}, {})", c.r, c.g, c.b)
}

pub fn hsl_str(c: Color) -> String {
    let (r, g, b) = (f64::from(c.r) / 255.0, f64::from(c.g) / 255.0, f64::from(c.b) / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let l = (max + min) * 0.5;
    let (h, s) = if d == 0.0 {
        (0.0, 0.0)
    } else {
        let s = d / (1.0 - (2.0 * l - 1.0).abs());
        let h = if (max - r).abs() < f64::EPSILON {
            (g - b) / d + if g < b { 6.0 } else { 0.0 }
        } else if (max - g).abs() < f64::EPSILON {
            (b - r) / d + 2.0
        } else {
            (r - g) / d + 4.0
        };
        ((h * 60.0).rem_euclid(360.0), s)
    };
    let h = (h.round() as u32) % 360;
    let s = (s * 100.0).round() as u32;
    let l = (l * 100.0).round() as u32;
    format!("hsl({h}, {s}%, {l}%)")
}

fn srgb_to_linear(v: u8) -> f64 {
    let c = f64::from(v) / 255.0;
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

/// Chuyển sRGB sang OKLCH theo công thức OKLab của Björn Ottosson (CSS Color 4).
pub fn oklch_str(c: Color) -> String {
    let (lr, lg, lb) = (srgb_to_linear(c.r), srgb_to_linear(c.g), srgb_to_linear(c.b));
    let l = 0.412_221_470_8 * lr + 0.536_332_536_3 * lg + 0.051_445_992_9 * lb;
    let m = 0.211_903_498_2 * lr + 0.680_699_545_1 * lg + 0.107_396_956_6 * lb;
    let s = 0.088_302_461_9 * lr + 0.281_718_837_6 * lg + 0.629_978_700_5 * lb;
    let (l_, m_, s_) = (l.cbrt(), m.cbrt(), s.cbrt());

    let ok_l = (0.210_454_255_3 * l_ + 0.793_617_785_0 * m_ - 0.004_072_046_8 * s_).clamp(0.0, 1.0);
    let ok_a = 1.977_998_495_1 * l_ - 2.428_592_205_0 * m_ + 0.450_593_709_9 * s_;
    let ok_b = 0.025_904_037_1 * l_ + 0.782_771_766_2 * m_ - 0.808_675_766_0 * s_;

    let chroma = ok_a.hypot(ok_b);
    if chroma < 0.0005 {
        let l_txt = if ok_l < 0.0005 {
            "0".to_string()
        } else if ok_l > 0.9995 {
            "1".to_string()
        } else {
            format!("{ok_l:.3}")
        };
        return format!("oklch({l_txt} 0 0)");
    }
    let hue = ok_b.atan2(ok_a).to_degrees().rem_euclid(360.0);
    format!("oklch({ok_l:.3} {chroma:.3} {hue:.1})")
}

/// Tỉ lệ tương phản theo WCAG 2.1 (từ 1:1 tới 21:1).
pub fn contrast_ratio(a: Color, b: Color) -> f64 {
    let lum = |c: Color| 0.2126 * srgb_to_linear(c.r) + 0.7152 * srgb_to_linear(c.g) + 0.0722 * srgb_to_linear(c.b);
    let (l1, l2) = (lum(a), lum(b));
    (l1.max(l2) + 0.05) / (l1.min(l2) + 0.05)
}

fn contrast_line(name: &str, ratio: f64) -> Line {
    let ratio_txt = format!("{ratio:.2}").trim_end_matches('0').trim_end_matches('.').replace('.', crate::t!(",", "."));
    let (verdict, tone) = if ratio >= 4.5 {
        (crate::t!("Đạt AA", "AA pass"), Tone::Good)
    } else if ratio >= 3.0 {
        (crate::t!("AA chữ lớn", "AA large"), Tone::Warn)
    } else {
        (crate::t!("Chưa đạt AA", "AA fail"), Tone::Bad)
    };
    Line::new(name, format!("{ratio_txt}:1 · {verdict}")).tone(tone)
}

pub fn face(app: &App) -> Face {
    let saved = &app.saved.widgets.tools.colors;
    let pick_btn = Block::Buttons(vec![
        Button::new(crate::t!("Lấy màu", "Pick color"), Action::Widget(WidgetDo::Tools(Do::PickColor))).main(),
    ]);
    let Some(&latest) = saved.first() else {
        return Face {
            chip: vec![],
            card: vec![
                pick_btn,
                Block::Note(crate::t!("Chưa lấy màu nào. Bấm nút trên rồi chọn một điểm trên màn hình.", "Click above, then pick a color on your screen.").into()),
            ],
        };
    };

    let latest_color = Color::rgb(latest);
    let chip = vec![Bit::Glyph(Glyph::Swatch(latest_color)), Bit::Text(hex(latest_color), Tone::Plain)];

    let idx = app.widgets.tools.color_idx.min(saved.len() - 1);
    let current = Color::rgb(saved[idx]);
    let hex_s = hex(current);
    let rgb_s = rgb_str(current);
    let hsl_s = hsl_str(current);
    let oklch_s = oklch_str(current);

    let formats = vec![
        Line::new("HEX", hex_s.clone()).action(Action::Copy(hex_s.clone())),
        Line::new("RGB", rgb_s.clone()).action(Action::Copy(rgb_s)),
        Line::new("HSL", hsl_s.clone()).action(Action::Copy(hsl_s)),
        Line::new("OKLCH", oklch_s.clone()).action(Action::Copy(oklch_s)),
    ];

    let contrast = vec![
        contrast_line(crate::t!("Với trắng", "On white"), contrast_ratio(current, WHITE)),
        contrast_line(crate::t!("Với đen", "On black"), contrast_ratio(current, BLACK)),
    ];

    let mut card = vec![
        Block::Hero(Hero::new(hex_s, crate::t!("Bấm dòng để chép", "Click to copy")).mark(Mark::Glyph(Glyph::Swatch(current)))),
        pick_btn,
        Block::Lines(formats),
        Block::Section(crate::t!("Độ tương phản", "Contrast").into()),
        Block::Lines(contrast),
    ];

    if saved.len() > 1 {
        let recent: Vec<Line> = saved
            .iter()
            .take(MAX_COLORS)
            .enumerate()
            .map(|(i, &rgb)| {
                let c = Color::rgb(rgb);
                let mut l = Line::new(hex(c), if i == idx { crate::t!("đang chọn", "picking") } else { "" })
                    .mark(Glyph::Swatch(c))
                    .action(Action::Widget(WidgetDo::Tools(Do::ColorSelect(i))));
                if i == idx {
                    l = l.tone(Tone::Accent);
                }
                l
            })
            .collect();
        card.push(Block::Section(crate::t!("Gần đây", "Recent").into()));
        card.push(Block::Lines(recent));
    }

    Face { chip, card }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_formats_match_reference() {
        let blue = Color::rgb(0x4aa8ff);
        assert_eq!(hex(blue), "#4aa8ff");
        assert_eq!(rgb_str(blue), "rgb(74, 168, 255)");
        assert_eq!(hsl_str(blue), "hsl(209, 100%, 65%)");
        assert_eq!(oklch_str(blue), "oklch(0.715 0.155 249.4)");

        assert_eq!(oklch_str(BLACK), "oklch(0 0 0)");
        assert_eq!(oklch_str(WHITE), "oklch(1 0 0)");
        assert_eq!(oklch_str(Color::rgb(0xff0000)), "oklch(0.628 0.258 29.2)");
    }

    #[test]
    fn wcag_contrast_ratios() {
        assert!((contrast_ratio(BLACK, WHITE) - 21.0).abs() < 0.01);
        assert!((contrast_ratio(WHITE, WHITE) - 1.0).abs() < 0.01);
        let blue = Color::rgb(0x4aa8ff);
        let vs_white = contrast_ratio(blue, WHITE);
        let vs_black = contrast_ratio(blue, BLACK);
        assert!((2.4..4.5).contains(&vs_white), "vs_white={vs_white}");
        assert!((8.0..8.6).contains(&vs_black), "vs_black={vs_black}");
    }
}
