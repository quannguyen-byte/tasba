use crate::{
    RectF,
    node::{Key, Len, Motion, Node, Shape, col, shape},
    paint::solid_brush,
};
use pilune_core::color::Color;
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    sync::Arc,
};
use windows::{
    Win32::Graphics::{
        Direct2D::{
            Common::D2D_RECT_F, D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, ID2D1RenderTarget,
        },
        DirectWrite::*,
    },
    core::{HSTRING, w},
};

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Style {
    pub fg: u32,
    pub bg: Option<u32>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
}
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    font: String,
    size: f32,
    runs: Vec<(String, usize, Style)>,
    pub cursor: Option<(usize, Cursor)>,
}
#[derive(Debug, Clone, Copy, PartialEq, Hash)]
pub enum Cursor {
    Block,
    Beam,
    Underline,
    Hollow,
}

pub fn grid<A>(rows: &[Row], w: f32, h: f32) -> Node<A> {
    col(rows
        .iter()
        .enumerate()
        .map(|(i, row)| {
            shape(
                Shape::Terminal(Arc::new(row.clone())),
                Len::Px(w),
                Len::Px(h),
            )
            .key(Key::at("term-row", i), Motion::Jump)
        })
        .collect::<Vec<_>>())
}
pub fn width(font: &str, size: f32) -> f32 {
    thread_local! {static LAST:std::cell::RefCell<(String,f32,f32)>=const{std::cell::RefCell::new((String::new(),0.,0.))};}
    LAST.with_borrow_mut(|last| {
        if last.0 != font || last.1 != size {
            *last = (
                font.to_owned(),
                size,
                measure(font, size).unwrap_or(size * 0.6),
            );
        }
        last.2
    })
}
fn measure(font: &str, size: f32) -> windows::core::Result<f32> {
    // SAFETY: Chỉ đo khi mở lưới. Format và bộ đệm sống tới khi đọc xong kích thước.
    unsafe {
        let dw = DWriteCreateFactory::<IDWriteFactory>(DWRITE_FACTORY_TYPE_SHARED)?;
        let fmt = dw.CreateTextFormat(
            &HSTRING::from(font),
            None,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            w!("vi-VN"),
        )?;
        let layout = dw.CreateTextLayout(&[b'M' as u16; 16], &fmt, 2048., 128.)?;
        let mut m = DWRITE_TEXT_METRICS::default();
        layout.GetMetrics(&mut m)?;
        Ok((m.width / 16.).max(1.))
    }
}
impl Row {
    pub fn new(font: &str, size: f32) -> Self {
        Self {
            font: font.into(),
            size,
            runs: Vec::new(),
            cursor: None,
        }
    }
    pub fn push(&mut self, text: &str, cells: usize, style: Style) {
        if let Some((s, n, st)) = self.runs.last_mut()
            && *st == style
        {
            s.push_str(text);
            *n += cells;
        } else {
            self.runs.push((text.into(), cells, style))
        }
    }
    pub(crate) fn hash(&self) -> u64 {
        let mut h = DefaultHasher::new();
        self.font.hash(&mut h);
        self.size.to_bits().hash(&mut h);
        self.runs.hash(&mut h);
        self.cursor.hash(&mut h);
        h.finish()
    }
    pub(crate) fn draw(&self, rt: &ID2D1RenderTarget, r: RectF) {
        let cw = width(&self.font, self.size);
        let rect = |left, top, right, bottom| D2D_RECT_F {
            left,
            top,
            right,
            bottom,
        };
        let mut x = r.x;
        // SAFETY: Các COM object, vùng chữ UTF-16 và brush tồn tại trong suốt lần vẽ trên luồng UI.
        unsafe {
            let Ok(dw) = DWriteCreateFactory::<IDWriteFactory>(DWRITE_FACTORY_TYPE_SHARED) else {
                return;
            };
            let mut formats: [Option<IDWriteTextFormat>; 4] = Default::default();
            for (s, n, st) in &self.runs {
                let end = x + *n as f32 * cw;
                let area = rect(x, r.y, end, r.y + r.h);
                x = end;
                if let Some(bg) = st.bg.and_then(|c| solid_brush(rt, Color::rgb(c))) {
                    rt.FillRectangle(&area, &bg)
                }
                let Some(fg) = solid_brush(rt, Color::rgb(st.fg)) else {
                    continue;
                };
                if st.underline {
                    rt.FillRectangle(
                        &rect(area.left, area.bottom - 2., end, area.bottom - 1.),
                        &fg,
                    )
                }
                if s.trim().is_empty() {
                    continue;
                }
                let slot = &mut formats[st.bold as usize + 2 * st.italic as usize];
                if slot.is_none() {
                    *slot = dw
                        .CreateTextFormat(
                            &HSTRING::from(&self.font),
                            None,
                            if st.bold {
                                DWRITE_FONT_WEIGHT_BOLD
                            } else {
                                DWRITE_FONT_WEIGHT_NORMAL
                            },
                            if st.italic {
                                DWRITE_FONT_STYLE_ITALIC
                            } else {
                                DWRITE_FONT_STYLE_NORMAL
                            },
                            DWRITE_FONT_STRETCH_NORMAL,
                            self.size,
                            w!("vi-VN"),
                        )
                        .ok();
                    if let Some(fmt) = slot.as_ref() {
                        let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                        let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                    }
                }
                if let Some(fmt) = slot.as_ref() {
                    rt.DrawText(
                        &s.encode_utf16().collect::<Vec<_>>(),
                        fmt,
                        &area,
                        &fg,
                        D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                        DWRITE_MEASURING_MODE_NATURAL,
                    );
                }
            }
            if let Some((i, kind)) = self.cursor
                && let Some(b) = solid_brush(rt, Color::rgb(0xeeeeee).alpha(0.7))
            {
                let x = r.x + i as f32 * cw;
                let mut a = rect(x, r.y, x + cw, r.y + r.h);
                match kind {
                    Cursor::Beam => a.right = x + 2.,
                    Cursor::Underline => a.top = a.bottom - 2.,
                    Cursor::Block => {}
                    Cursor::Hollow => {
                        rt.DrawRectangle(&a, &b, 1., None);
                        return;
                    }
                }
                rt.FillRectangle(&a, &b);
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Ink, layer, layout, paint, save_png};
    #[test]
    fn dirty_rows() {
        let ink = Ink::new().unwrap();
        let sample = |line: &str| {
            let rows = [
                "PS > Write-Host Tasba",
                line,
                "Tiếng Việt • Vie\u{302}\u{323}t 😀",
            ]
            .map(|s| {
                let mut row = Row::new("Cascadia Mono", 16.);
                row.push(
                    s,
                    s.chars().count() + 2,
                    Style {
                        fg: 0x88ddbb,
                        ..Default::default()
                    },
                );
                row
            });
            grid::<()>(&rows, 520., 24.)
        };
        let tree = |s: &str| {
            let n = sample(s);
            let l = layout(&ink, &n, 520., 200.);
            layer::extract(Key::of("grid"), &n, &l)
        };
        let a = tree("một");
        let b = tree("two");
        assert_eq!(layer::diff(&a, &b).len(), 1);
        assert!(layer::diff(&a, &a).is_empty());
        if let Ok(dir) = std::env::var("PILUNE_OUT") {
            let n = sample("Tasba").bg(Color::rgb(0x151619));
            let l = layout(&ink, &n, 520., 200.);
            save_png(
                &paint(&ink, &n, &l, 1.),
                &std::path::Path::new(&dir).join("grid.png"),
            )
            .unwrap();
        }
    }
}
