//! Công cụ kiểm chứng ảnh mẫu (`feature = "sample"` hoặc `#[cfg(test)]`): ảnh mẫu, lưu PNG và so ảnh.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use pilune_core::data::{Bitmap, Pic};

use crate::hit::rect_intersect;
use crate::layer::{LayerOp, diff, extract};
use crate::layout::{Laid, RectF, layout};
use crate::node::{Fill, INK, Key, Kind, Node, Shape};
use crate::paint::{Ink, backdrop, draw_icon, find_color_icon, load};
use crate::painter::render_wic;

pub(crate) fn repo_root() -> Option<PathBuf> {
    let mut roots = vec![PathBuf::from(env!("CARGO_MANIFEST_DIR"))];
    if let Ok(cwd) = std::env::current_dir() {
        roots.push(cwd);
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        roots.push(dir.to_path_buf());
    }
    for root in roots {
        let mut cur = Some(root.as_path());
        for _ in 0..8 {
            let Some(dir) = cur else { break };
            if dir.join("docs").join("mockup").join("reference").is_dir() {
                return Some(dir.to_path_buf());
            }
            cur = dir.parent();
        }
    }
    None
}

pub fn sample_pic(ink: &Ink, name: &str) -> Pic {
    if let Some(hit) = ink.sample_cache.borrow().get(name) {
        return hit.clone();
    }
    let pic = match name {
        file if file == "cover" || file.ends_with("-small") => {
            let path = repo_root()
                .expect("không thấy thư mục gốc chứa docs/mockup")
                .join("docs")
                .join("mockup")
                .join("assets")
                .join(format!("{file}.png"));
            load(&path, (0, 0)).expect("WIC phải giải mã được ảnh mẫu")
        }
        "backdrop" => {
            let cover = sample_pic(ink, "cover");
            backdrop(&cover)
        }
        other => {
            if let Some((sz, px)) = find_color_icon(other, 64) {
                Pic(Arc::new(Bitmap {
                    w: sz,
                    h: sz,
                    px: px.to_vec(),
                }))
            } else if other.starts_with("f-") || other.starts_with("m-") {
                let bmp = render_wic(&ink.d2d, &ink.wic, 64, 64, &|rt| {
                    draw_icon(ink, rt, other, 0.0, 0.0, 64.0, 1.0, INK);
                })
                .unwrap_or(Bitmap {
                    w: 1,
                    h: 1,
                    px: vec![0, 0, 0, 0],
                });
                Pic(Arc::new(bmp))
            } else {
                Pic(Arc::new(Bitmap {
                    w: 1,
                    h: 1,
                    px: vec![0, 0, 0, 0],
                }))
            }
        }
    };
    ink.sample_cache
        .borrow_mut()
        .insert(name.to_string(), pic.clone());
    pic
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffff_u32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65521;
    let mut s1 = 1u32;
    let mut s2 = 0u32;
    for &b in data {
        s1 = (s1 + u32::from(b)) % MOD;
        s2 = (s2 + s1) % MOD;
    }
    (s2 << 16) | s1
}

fn push_png_chunk(out: &mut Vec<u8>, tag: &[u8; 4], payload: &[u8]) {
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(tag);
    out.extend_from_slice(payload);
    let crc = crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

pub fn save_png(b: &Bitmap, path: &Path) -> io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let row_bytes = (b.w as usize) * 4;
    let mut raw = Vec::with_capacity((row_bytes + 1) * (b.h as usize));
    for y in 0..b.h as usize {
        raw.push(0); // bộ lọc None
        let row = &b.px[y * row_bytes..(y + 1) * row_bytes];
        for px in row.as_chunks::<4>().0 {
            let a = px[3];
            if a == 0 {
                raw.extend_from_slice(&[0, 0, 0, 0]);
            } else if a == 255 {
                raw.extend_from_slice(&[px[2], px[1], px[0], 255]);
            } else {
                // Giải nhân sẵn alpha để đúng chuẩn RGBA của PNG.
                let a32 = u32::from(a);
                let unp = |c: u8| ((u32::from(c) * 255 + a32 / 2) / a32).min(255) as u8;
                raw.extend_from_slice(&[unp(px[2]), unp(px[1]), unp(px[0]), a]);
            }
        }
    }

    let mut zlib = Vec::with_capacity(raw.len() + 64);
    zlib.extend_from_slice(&[0x78, 0x01]);
    let mut offset = 0;
    while offset < raw.len() {
        let len = (raw.len() - offset).min(65535);
        let is_final = offset + len == raw.len();
        zlib.push(if is_final { 0x01 } else { 0x00 });
        let len16 = len as u16;
        zlib.extend_from_slice(&len16.to_le_bytes());
        zlib.extend_from_slice(&(!len16).to_le_bytes());
        zlib.extend_from_slice(&raw[offset..offset + len]);
        offset += len;
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&b.w.to_be_bytes());
    ihdr.extend_from_slice(&b.h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // RGBA 8-bit

    let mut png = Vec::with_capacity(zlib.len() + 128);
    png.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
    push_png_chunk(&mut png, b"IHDR", &ihdr);
    push_png_chunk(&mut png, b"IDAT", &zlib);
    push_png_chunk(&mut png, b"IEND", &[]);
    std::fs::write(path, png)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Diff {
    pub mean: f32,
    pub edge: f32,
}

fn parse_radius_px(bo: &str, w: f32, h: f32) -> [f32; 4] {
    let parse_one = |tok: &str| -> f32 {
        let t = tok.trim();
        if let Some(p) = t.strip_suffix('%') {
            p.parse::<f32>().unwrap_or(0.0) * 0.01 * w.min(h)
        } else {
            t.strip_suffix("px")
                .unwrap_or(t)
                .parse::<f32>()
                .unwrap_or(0.0)
        }
    };
    let vals: Vec<f32> = bo.split_whitespace().map(parse_one).collect();
    match vals.as_slice() {
        [a] => [*a; 4],
        [a, b] => [*a, *b, *a, *b],
        [a, b, c] => [*a, *b, *c, *b],
        [a, b, c, d, ..] => [*a, *b, *c, *d],
        [] => [0.0; 4],
    }
}

fn inside_rounded_rect(x: f32, y: f32, w: f32, h: f32, rad: [f32; 4], inset: f32) -> bool {
    if x < inset || y < inset || x > w - inset || y > h - inset {
        return false;
    }
    let max_r = (w * 0.5).min(h * 0.5);
    let r = if x < w * 0.5 && y < h * 0.5 {
        rad[0]
    } else if x >= w * 0.5 && y < h * 0.5 {
        rad[1]
    } else if x >= w * 0.5 {
        rad[2]
    } else {
        rad[3]
    }
    .min(max_r);
    if r <= inset {
        return true;
    }
    let cx = if x < r {
        r
    } else if x > w - r {
        w - r
    } else {
        return true;
    };
    let cy = if y < r {
        r
    } else if y > h - r {
        h - r
    } else {
        return true;
    };
    let dx = x - cx;
    let dy = y - cy;
    let lim = r - inset;
    dx * dx + dy * dy <= lim * lim
}

fn composite_on_gray128(px: [u8; 4]) -> [u8; 3] {
    let a = u32::from(px[3]);
    let inv = 255 - a;
    let blend = |p: u8| (u32::from(p) + (128 * inv + 127) / 255).min(255) as u8;
    [blend(px[2]), blend(px[1]), blend(px[0])]
}

fn edge_distance_field(edges: &[bool], w: usize, h: usize) -> Vec<f32> {
    let inf = (w + h) as f32;
    let mut dist = vec![inf; w * h];
    for i in 0..w * h {
        if edges[i] {
            dist[i] = 0.0;
        }
    }
    // Biến đổi khoảng cách Chamfer hai lượt (sai số < 0,1 px, chạy O(W*H)).
    const SQRT2: f32 = std::f32::consts::SQRT_2;
    for y in 0..h {
        for x in 0..w {
            let mut d = dist[y * w + x];
            if x > 0 {
                d = d.min(dist[y * w + x - 1] + 1.0);
            }
            if y > 0 {
                d = d.min(dist[(y - 1) * w + x] + 1.0);
                if x > 0 {
                    d = d.min(dist[(y - 1) * w + x - 1] + SQRT2);
                }
                if x + 1 < w {
                    d = d.min(dist[(y - 1) * w + x + 1] + SQRT2);
                }
            }
            dist[y * w + x] = d;
        }
    }
    for y in (0..h).rev() {
        for x in (0..w).rev() {
            let mut d = dist[y * w + x];
            if x + 1 < w {
                d = d.min(dist[y * w + x + 1] + 1.0);
            }
            if y + 1 < h {
                d = d.min(dist[(y + 1) * w + x] + 1.0);
                if x + 1 < w {
                    d = d.min(dist[(y + 1) * w + x + 1] + SQRT2);
                }
                if x > 0 {
                    d = d.min(dist[(y + 1) * w + x - 1] + SQRT2);
                }
            }
            dist[y * w + x] = d;
        }
    }
    dist
}

fn detect_edges(rgb: &[[u8; 3]], mask: &[bool], w: usize, h: usize) -> Vec<bool> {
    let mut out = vec![false; w * h];
    let luma = |x: usize, y: usize| -> f32 {
        let [r, g, b] = rgb[y * w + x];
        0.299 * f32::from(r) + 0.587 * f32::from(g) + 0.114 * f32::from(b)
    };
    for y in 1..h.saturating_sub(1) {
        for x in 1..w.saturating_sub(1) {
            let idx = y * w + x;
            if !(mask[idx]
                && mask[idx - 1]
                && mask[idx + 1]
                && mask[idx - w]
                && mask[idx + w])
            {
                continue;
            }
            let gx = (luma(x + 1, y) - luma(x - 1, y)).abs();
            let gy = (luma(x, y + 1) - luma(x, y - 1)).abs();
            if gx.hypot(gy) > 40.0 {
                out[idx] = true;
            }
        }
    }
    out
}

/// So ảnh vẽ được với `docs/mockup/reference/<name>.png` (kèm số đo `<name>.json`) và ghi ảnh so sánh vào `target/reference/<name>.png`.
pub fn compare_with(name: &str, b: &Bitmap, tolerance: Diff) -> Result<Diff, String> {
    let root = repo_root().ok_or_else(|| "không tìm thấy thư mục docs/mockup/reference".to_string())?;
    let reference_dir = root.join("docs").join("mockup").join("reference");
    let ref_png = load(&reference_dir.join(format!("{name}.png")), (0, 0))
        .map_err(|e| format!("không đọc được ảnh mẫu {name}.png: {e}"))?;
    let json_text = std::fs::read_to_string(reference_dir.join(format!("{name}.json")))
        .map_err(|e| format!("không đọc được {name}.json: {e}"))?;
    let meta: serde_json::Value = serde_json::from_str(&json_text)
        .map_err(|e| format!("lỗi phân tích {name}.json: {e}"))?;

    let ref_w = meta["width"].as_f64().unwrap_or(b.w as f64) as f32;
    let ref_h = meta["height"].as_f64().unwrap_or(b.h as f64) as f32;
    let is_bar = name.starts_with("bar-");

    let (crop_x, crop_y, w_ref, h_ref, rad) = if is_bar {
        let y0 = if b.h <= 34 && !name.ends_with("-notch") {
            10u32
        } else {
            0u32
        };
        (
            0u32,
            y0,
            b.w.min(ref_png.0.w),
            b.h.min(ref_png.0.h.saturating_sub(y0)),
            [0.0; 4],
        )
    } else {
        let w_r = (ref_w.round() as u32).min(ref_png.0.w.saturating_sub(24));
        let h_r = (ref_h.round() as u32).min(ref_png.0.h.saturating_sub(10));
        let radius = meta["parts"]
            .as_array()
            .and_then(|a| a.first())
            .and_then(|o| o["radius"].as_str())
            .unwrap_or("0px");
        // Mép trái trong mockup có thể rơi vào nửa pixel, khi đó Chrome làm tròn sang phải một cột.
        let cost = |x0: u32| -> u64 {
            let (cols, rows) = (w_r.min(b.w).min(ref_png.0.w - x0), h_r.min(b.h));
            let mut sum = 0;
            for (x, y) in (0..rows).flat_map(|y| (0..cols).map(move |x| (x, y))) {
                let want = ((y + 10) * ref_png.0.w + x0 + x) as usize * 4;
                let got = (y * b.w + x) as usize * 4;
                sum += (0..3).map(|c| u64::from(ref_png.0.px[want + c].abs_diff(b.px[got + c]))).sum::<u64>();
            }
            sum
        };
        let x0 = if cost(25) < cost(24) { 25 } else { 24 };
        (x0, 10u32, w_r, h_r, parse_radius_px(radius, ref_w, ref_h))
    };

    let cw = w_ref.min(b.w) as usize;
    let ch = h_ref.min(b.h) as usize;
    if cw == 0 || ch == 0 {
        return Err(format!("{name}: vùng so sánh rỗng"));
    }

    let mut ref_rgb = vec![[128u8; 3]; cw * ch];
    let mut got_rgb = vec![[128u8; 3]; cw * ch];
    let mut mask = vec![false; cw * ch];

    let mut sum_diff = 0u64;
    let mut masked_count = 0u64;

    for y in 0..ch {
        for x in 0..cw {
            let ri = ((crop_y as usize + y) * ref_png.0.w as usize + (crop_x as usize + x)) * 4;
            let r_px = [
                ref_png.0.px[ri + 2],
                ref_png.0.px[ri + 1],
                ref_png.0.px[ri],
            ];
            let bi = (y * b.w as usize + x) * 4;
            let g_px = composite_on_gray128([b.px[bi], b.px[bi + 1], b.px[bi + 2], b.px[bi + 3]]);

            let idx = y * cw + x;
            ref_rgb[idx] = r_px;
            got_rgb[idx] = g_px;

            let inside = if is_bar {
                true
            } else {
                inside_rounded_rect(
                    x as f32 + 0.5,
                    y as f32 + 0.5,
                    w_ref as f32,
                    h_ref as f32,
                    rad,
                    1.0,
                )
            };
            mask[idx] = inside;
            if inside {
                let dr = (i32::from(r_px[0]) - i32::from(g_px[0])).abs();
                let dg = (i32::from(r_px[1]) - i32::from(g_px[1])).abs();
                let db = (i32::from(r_px[2]) - i32::from(g_px[2])).abs();
                sum_diff += (dr + dg + db) as u64;
                masked_count += 1;
            }
        }
    }

    let mean = if masked_count > 0 {
        sum_diff as f32 / (masked_count as f32 * 3.0)
    } else {
        255.0
    };

    let size_edge = if is_bar {
        0.0
    } else {
        (b.w as f32 - ref_w).abs().max((b.h as f32 - ref_h).abs())
    };
    let e_ref = detect_edges(&ref_rgb, &mask, cw, ch);
    let e_got = detect_edges(&got_rgb, &mask, cw, ch);
    let any_ref = e_ref.iter().any(|&v| v);
    let any_got = e_got.iter().any(|&v| v);
    let content_edge = if any_ref && any_got {
        let d_got = edge_distance_field(&e_got, cw, ch);
        let d_ref = edge_distance_field(&e_ref, cw, ch);
        let mut dists = Vec::new();
        for i in 0..cw * ch {
            if e_ref[i] {
                dists.push(d_got[i]);
            }
            if e_got[i] {
                dists.push(d_ref[i]);
            }
        }
        dists.sort_by(f32::total_cmp);
        let p98 = ((dists.len() as f32 * 0.98).floor() as usize).min(dists.len() - 1);
        dists[p98]
    } else if any_ref != any_got {
        cw.max(ch) as f32
    } else {
        0.0
    };
    let edge = size_edge.max(content_edge);

    // Ghi ảnh so sánh ba cột (mẫu | bản vẽ | chênh lệch ×4) vào `target/reference/<name>.png`.
    let out_w = (cw * 3) as u32;
    let out_h = ch as u32;
    let mut strip = vec![0u8; (out_w * out_h * 4) as usize];
    for y in 0..ch {
        for x in 0..cw {
            let idx = y * cw + x;
            let r_px = ref_rgb[idx];
            let g_px = got_rgb[idx];
            let put = |buf: &mut [u8], col: usize, rgb: [u8; 3]| {
                let di = (y * (cw * 3) + col * cw + x) * 4;
                buf[di] = rgb[2];
                buf[di + 1] = rgb[1];
                buf[di + 2] = rgb[0];
                buf[di + 3] = 255;
            };
            put(&mut strip, 0, r_px);
            put(&mut strip, 1, g_px);
            let diff_px = if mask[idx] {
                [
                    ((i32::from(r_px[0]) - i32::from(g_px[0])).abs() * 4).min(255) as u8,
                    ((i32::from(r_px[1]) - i32::from(g_px[1])).abs() * 4).min(255) as u8,
                    ((i32::from(r_px[2]) - i32::from(g_px[2])).abs() * 4).min(255) as u8,
                ]
            } else {
                [32, 32, 32]
            };
            put(&mut strip, 2, diff_px);
        }
    }
    let out_path = root.join("target").join("reference").join(format!("{name}.png"));
    let _ = save_png(
        &Bitmap {
            w: out_w,
            h: out_h,
            px: strip,
        },
        &out_path,
    );

    let diff = Diff { mean, edge };
    if diff.mean <= tolerance.mean && diff.edge <= tolerance.edge {
        Ok(diff)
    } else {
        Err(format!(
            "{name}: mean={:.2} (giới hạn {:.2}), edge={:.2} px (giới hạn {:.2} px), xem {}",
            diff.mean,
            tolerance.mean,
            diff.edge,
            tolerance.edge,
            out_path.display()
        ))
    }
}

/// Những việc tầng cửa sổ sẽ làm khi nội dung của một khung đổi từ `old` sang `new`: lớp nào hiện, mất, dời, vẽ lại.
pub fn changes<A: Clone>(ink: &Ink, old: &Node<A>, new: &Node<A>, w: f32, h: f32) -> Vec<LayerOp> {
    let tree = |n: &Node<A>| {
        let mut n = n.clone();
        crate::layer::lift(&mut n, Key(0));
        let laid = layout(ink, &n, w, h);
        extract(Key(0), &n, &laid)
    };
    diff(&tree(old), &tree(new))
}

/// Những hình vẽ bị lớp có khoá che mất khi chạy thật. Lớp nằm trên mọi thứ không khoá của nút chứa nó, dù trong cây
/// nó đứng trước. [`crate::layer::lift`] lo phần lớn, hàm này tìm chỗ còn sót. [`crate::paint`] vẽ phẳng nên không lộ ra.
pub fn covered<A: Clone>(node: &Node<A>, laid: &Laid) -> Vec<String> {
    let mut lifted = node.clone();
    crate::layer::lift(&mut lifted, crate::node::Key(0));
    let node = &lifted;
    struct Seen {
        name: String,
        rect: RectF,
    }
    fn walk<A>(n: &Node<A>, l: &Laid, clip: RectF, owner: usize, layers: &mut Vec<Seen>, out: &mut Vec<String>) {
        let Some(rect) = rect_intersect(l.rect, clip) else { return };
        let clear = |f: &Fill| matches!(f, Fill::Color(c) if c.a <= 0.0);
        let filled = n.fill.as_ref().is_some_and(|f| !clear(f));
        let (what, draws) = match &n.kind {
            Kind::Text(s, _) => (format!("chữ '{s}'"), !s.is_empty()),
            Kind::Icon(i, _) => (format!("icon {}", i.0), true),
            Kind::Pic(_) => ("hình".into(), true),
            Kind::Surface(_) => ("mặt vẽ".into(), true),
            Kind::Shape(_) => ("hình vẽ".into(), true),
            Kind::Input { .. } => ("ô gõ".into(), true),
            _ => ("nền".into(), filled),
        };
        let own = n.key.is_some() || matches!(n.kind, Kind::Input { .. } | Kind::Surface(_));
        let mut owner = owner;
        if own {
            owner = layers.len();
            // Lớp chỉ che khi chính nó vẽ gì đó, tính cả con không khoá.
            layers.push(Seen { name: n.label.clone().unwrap_or(what.clone()), rect: RectF::default() });
        }
        // Vòng số liệu và viền rỗng ở giữa nên không che gì.
        let hollow = own && matches!(n.kind, Kind::Shape(Shape::Ring { .. } | Shape::Edge { .. }));
        if draws && n.opacity > 0.0 && !hollow {
            // Lớp đã gặp sau lớp chứa nút này thì nằm trên nút này.
            let above = layers.iter().skip(owner + 1).find(|s| rect_intersect(s.rect, rect).is_some());
            if let Some(s) = above.filter(|_| !own) {
                out.push(format!("{what} ở {:.0},{:.0} nằm dưới lớp {}", rect.x, rect.y, s.name));
            }
            let s = &mut layers[owner];
            s.rect = if s.rect.w > 0.0 { union(s.rect, rect) } else { rect };
        }
        let clips = n.scroll;
        if let Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) = &n.kind {
            for (n, l) in k.iter().zip(&l.kids) {
                walk(n, l, if clips { rect } else { clip }, owner, layers, out);
            }
        }
    }
    fn union(a: RectF, b: RectF) -> RectF {
        let (x, y) = (a.x.min(b.x), a.y.min(b.y));
        RectF { x, y, w: (a.x + a.w).max(b.x + b.w) - x, h: (a.y + a.h).max(b.y + b.h) - y }
    }
    let mut out = vec![];
    walk(node, laid, laid.rect, 0, &mut vec![Seen { name: "gốc".into(), rect: RectF::default() }], &mut out);
    out
}
