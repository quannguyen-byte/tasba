//! Phân tích đường nét SVG (`d="..."`) sang `ID2D1PathGeometry` của Direct2D.

use windows::Foundation::Numerics::Vector2;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_SIZE_F, D2D1_BEZIER_SEGMENT, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED,
    D2D1_FIGURE_END_OPEN, D2D1_FILL_MODE_ALTERNATE, D2D1_FILL_MODE_WINDING,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_LARGE, D2D1_ARC_SIZE_SMALL, D2D1_QUADRATIC_BEZIER_SEGMENT,
    D2D1_SWEEP_DIRECTION_CLOCKWISE, D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE, ID2D1Factory,
    ID2D1PathGeometry,
};

struct SvgParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> SvgParser<'a> {
    fn new(s: &'a str) -> Self {
        Self {
            bytes: s.as_bytes(),
            pos: 0,
        }
    }

    fn skip_sep(&mut self) {
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b.is_ascii_whitespace() || b == b',' {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn has_number(&mut self) -> bool {
        self.skip_sep();
        matches!(self.peek(), Some(b'0'..=b'9' | b'.' | b'+' | b'-'))
    }

    fn next_cmd(&mut self) -> Option<u8> {
        self.skip_sep();
        let b = self.peek()?;
        if b.is_ascii_alphabetic() {
            self.pos += 1;
            Some(b)
        } else {
            None
        }
    }

    fn next_flag(&mut self) -> Result<bool, String> {
        self.skip_sep();
        let b = self
            .peek()
            .ok_or_else(|| format!("thiếu cờ arc tại {}", self.pos))?;
        self.pos += 1;
        match b {
            b'0' => Ok(false),
            b'1' => Ok(true),
            _ => Err(format!("cờ arc sai '{}' tại {}", b as char, self.pos)),
        }
    }

    fn next_f32(&mut self) -> Result<f32, String> {
        self.skip_sep();
        let start = self.pos;
        if matches!(self.peek(), Some(b'+' | b'-')) {
            self.pos += 1;
        }
        let mut seen_dot = false;
        let mut seen_digit = false;
        while let Some(b) = self.peek() {
            if b.is_ascii_digit() {
                seen_digit = true;
                self.pos += 1;
            } else if b == b'.' && !seen_dot {
                seen_dot = true;
                self.pos += 1;
            } else {
                break;
            }
        }
        if seen_digit && matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            while let Some(b) = self.peek() {
                if b.is_ascii_digit() {
                    self.pos += 1;
                } else {
                    break;
                }
            }
        }
        if !seen_digit {
            return Err(format!("thiếu số tại {start}"));
        }
        let text = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|e| format!("UTF-8 lỗi: {e}"))?;
        text.parse::<f32>()
            .map_err(|e| format!("số '{text}' lỗi: {e}"))
    }
}

pub(crate) fn build_svg_geometry(
    factory: &ID2D1Factory,
    d: &str,
    evenodd: bool,
) -> Result<ID2D1PathGeometry, String> {
    // SAFETY: Tạo ID2D1PathGeometry và mở GeometrySink từ factory hợp lệ.
    let geom = unsafe { factory.CreatePathGeometry() }
        .map_err(|e| format!("CreatePathGeometry lỗi: {e}"))?;
    // SAFETY: Mở sink ghi nét vẽ và luôn đóng trước khi trả về.
    let sink = unsafe { geom.Open() }.map_err(|e| format!("PathGeometry::Open lỗi: {e}"))?;
    let fill_mode = if evenodd {
        D2D1_FILL_MODE_ALTERNATE
    } else {
        D2D1_FILL_MODE_WINDING
    };
    // SAFETY: Đặt quy tắc tô theo `evenodd` của icon SVG.
    unsafe { sink.SetFillMode(fill_mode) };

    let mut p = SvgParser::new(d);
    let mut cur = Vector2 { x: 0.0, y: 0.0 };
    let mut start = cur;
    let mut last_cubic = cur;
    let mut last_quad = cur;
    let mut prev_cmd = 0u8;
    let mut in_figure = false;

    while let Some(cmd) = p.next_cmd() {
        let mut active = cmd;
        loop {
            match active {
                b'M' | b'm' => {
                    let (x, y) = (p.next_f32()?, p.next_f32()?);
                    let pt = if active == b'm' {
                        Vector2 {
                            x: cur.x + x,
                            y: cur.y + y,
                        }
                    } else {
                        Vector2 { x, y }
                    };
                    if in_figure {
                        // SAFETY: Kết thúc figure cũ trước khi mở figure mới.
                        unsafe { sink.EndFigure(D2D1_FIGURE_END_OPEN) };
                    }
                    // SAFETY: Mở figure tô đặc tại điểm bắt đầu `pt`.
                    unsafe { sink.BeginFigure(pt, D2D1_FIGURE_BEGIN_FILLED) };
                    in_figure = true;
                    cur = pt;
                    start = pt;
                    last_cubic = cur;
                    last_quad = cur;
                    prev_cmd = active;
                    active = if active == b'm' { b'l' } else { b'L' };
                }
                b'L' | b'l' => {
                    let (x, y) = (p.next_f32()?, p.next_f32()?);
                    let pt = if active == b'l' {
                        Vector2 {
                            x: cur.x + x,
                            y: cur.y + y,
                        }
                    } else {
                        Vector2 { x, y }
                    };
                    // SAFETY: sink đang mở trong một figure.
                    unsafe { sink.AddLine(pt) };
                    cur = pt;
                    last_cubic = cur;
                    last_quad = cur;
                    prev_cmd = active;
                }
                b'H' | b'h' => {
                    let x = p.next_f32()?;
                    let pt = Vector2 {
                        x: if active == b'h' { cur.x + x } else { x },
                        y: cur.y,
                    };
                    // SAFETY: sink đang mở trong một figure.
                    unsafe { sink.AddLine(pt) };
                    cur = pt;
                    last_cubic = cur;
                    last_quad = cur;
                    prev_cmd = active;
                }
                b'V' | b'v' => {
                    let y = p.next_f32()?;
                    let pt = Vector2 {
                        x: cur.x,
                        y: if active == b'v' { cur.y + y } else { y },
                    };
                    // SAFETY: sink đang mở trong một figure.
                    unsafe { sink.AddLine(pt) };
                    cur = pt;
                    last_cubic = cur;
                    last_quad = cur;
                    prev_cmd = active;
                }
                b'C' | b'c' => {
                    let (x1, y1, x2, y2, x, y) = (
                        p.next_f32()?,
                        p.next_f32()?,
                        p.next_f32()?,
                        p.next_f32()?,
                        p.next_f32()?,
                        p.next_f32()?,
                    );
                    let base = if active == b'c' {
                        cur
                    } else {
                        Vector2 { x: 0.0, y: 0.0 }
                    };
                    let seg = D2D1_BEZIER_SEGMENT {
                        point1: Vector2 {
                            x: base.x + x1,
                            y: base.y + y1,
                        },
                        point2: Vector2 {
                            x: base.x + x2,
                            y: base.y + y2,
                        },
                        point3: Vector2 {
                            x: base.x + x,
                            y: base.y + y,
                        },
                    };
                    // SAFETY: `seg` là con trỏ hợp lệ tới D2D1_BEZIER_SEGMENT.
                    unsafe { sink.AddBezier(&seg) };
                    last_cubic = seg.point2;
                    cur = seg.point3;
                    last_quad = cur;
                    prev_cmd = active;
                }
                b'S' | b's' => {
                    let (x2, y2, x, y) = (
                        p.next_f32()?,
                        p.next_f32()?,
                        p.next_f32()?,
                        p.next_f32()?,
                    );
                    let p1 = if matches!(prev_cmd, b'C' | b'c' | b'S' | b's') {
                        Vector2 {
                            x: 2.0 * cur.x - last_cubic.x,
                            y: 2.0 * cur.y - last_cubic.y,
                        }
                    } else {
                        cur
                    };
                    let base = if active == b's' {
                        cur
                    } else {
                        Vector2 { x: 0.0, y: 0.0 }
                    };
                    let seg = D2D1_BEZIER_SEGMENT {
                        point1: p1,
                        point2: Vector2 {
                            x: base.x + x2,
                            y: base.y + y2,
                        },
                        point3: Vector2 {
                            x: base.x + x,
                            y: base.y + y,
                        },
                    };
                    // SAFETY: `seg` là con trỏ hợp lệ tới D2D1_BEZIER_SEGMENT.
                    unsafe { sink.AddBezier(&seg) };
                    last_cubic = seg.point2;
                    cur = seg.point3;
                    last_quad = cur;
                    prev_cmd = active;
                }
                b'Q' | b'q' => {
                    let (x1, y1, x, y) = (
                        p.next_f32()?,
                        p.next_f32()?,
                        p.next_f32()?,
                        p.next_f32()?,
                    );
                    let base = if active == b'q' {
                        cur
                    } else {
                        Vector2 { x: 0.0, y: 0.0 }
                    };
                    let seg = D2D1_QUADRATIC_BEZIER_SEGMENT {
                        point1: Vector2 {
                            x: base.x + x1,
                            y: base.y + y1,
                        },
                        point2: Vector2 {
                            x: base.x + x,
                            y: base.y + y,
                        },
                    };
                    // SAFETY: `seg` là con trỏ hợp lệ tới D2D1_QUADRATIC_BEZIER_SEGMENT.
                    unsafe { sink.AddQuadraticBezier(&seg) };
                    last_quad = seg.point1;
                    cur = seg.point2;
                    last_cubic = cur;
                    prev_cmd = active;
                }
                b'T' | b't' => {
                    let (x, y) = (p.next_f32()?, p.next_f32()?);
                    let p1 = if matches!(prev_cmd, b'Q' | b'q' | b'T' | b't') {
                        Vector2 {
                            x: 2.0 * cur.x - last_quad.x,
                            y: 2.0 * cur.y - last_quad.y,
                        }
                    } else {
                        cur
                    };
                    let pt = if active == b't' {
                        Vector2 {
                            x: cur.x + x,
                            y: cur.y + y,
                        }
                    } else {
                        Vector2 { x, y }
                    };
                    let seg = D2D1_QUADRATIC_BEZIER_SEGMENT {
                        point1: p1,
                        point2: pt,
                    };
                    // SAFETY: `seg` là con trỏ hợp lệ tới D2D1_QUADRATIC_BEZIER_SEGMENT.
                    unsafe { sink.AddQuadraticBezier(&seg) };
                    last_quad = p1;
                    cur = pt;
                    last_cubic = cur;
                    prev_cmd = active;
                }
                b'A' | b'a' => {
                    let rx = p.next_f32()?.abs();
                    let ry = p.next_f32()?.abs();
                    let rot = p.next_f32()?;
                    let large = p.next_flag()?;
                    let sweep = p.next_flag()?;
                    let (x, y) = (p.next_f32()?, p.next_f32()?);
                    let pt = if active == b'a' {
                        Vector2 {
                            x: cur.x + x,
                            y: cur.y + y,
                        }
                    } else {
                        Vector2 { x, y }
                    };
                    let seg = D2D1_ARC_SEGMENT {
                        point: pt,
                        size: D2D_SIZE_F {
                            width: rx,
                            height: ry,
                        },
                        rotationAngle: rot,
                        sweepDirection: if sweep {
                            D2D1_SWEEP_DIRECTION_CLOCKWISE
                        } else {
                            D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE
                        },
                        arcSize: if large {
                            D2D1_ARC_SIZE_LARGE
                        } else {
                            D2D1_ARC_SIZE_SMALL
                        },
                    };
                    // SAFETY: `seg` là con trỏ hợp lệ tới D2D1_ARC_SEGMENT.
                    unsafe { sink.AddArc(&seg) };
                    cur = pt;
                    last_cubic = cur;
                    last_quad = cur;
                    prev_cmd = active;
                }
                b'Z' | b'z' => {
                    if in_figure {
                        // SAFETY: Đóng figure hiện tại.
                        unsafe { sink.EndFigure(D2D1_FIGURE_END_CLOSED) };
                        in_figure = false;
                    }
                    cur = start;
                    last_cubic = cur;
                    last_quad = cur;
                    prev_cmd = active;
                    break;
                }
                other => return Err(format!("lệnh SVG không hỗ trợ: '{}'", other as char)),
            }

            if !p.has_number() {
                break;
            }
        }
    }

    if in_figure {
        // SAFETY: Kết thúc figure cuối trước khi đóng sink.
        unsafe { sink.EndFigure(D2D1_FIGURE_END_OPEN) };
    }
    // SAFETY: Đóng GeometrySink để hoàn tất ID2D1PathGeometry.
    unsafe { sink.Close() }.map_err(|e| format!("GeometrySink::Close lỗi: {e}"))?;
    Ok(geom)
}
