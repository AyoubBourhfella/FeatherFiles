//! Pure BGRA software rasterizer for lightweight screenshot annotations (Arrow, Rectangle, Blur/Redact, Pen).

use super::frame::Frame;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Arrow,
    Rect,
    Blur,
    Pen,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stroke {
    pub tool: Tool,
    /// `[B, G, R, A]`.
    pub color: [u8; 4],
    pub thickness: u32,
    pub points: Vec<(i32, i32)>,
}

fn put_pixel(f: &mut Frame, x: i32, y: i32, color: [u8; 4]) {
    if x < 0 || y < 0 || x >= f.width as i32 || y >= f.height as i32 {
        return;
    }
    let idx = ((y as usize * f.width as usize) + x as usize) * 4;
    if idx + 4 > f.bgra.len() {
        return;
    }
    let a = color[3] as u32;
    if a == 255 {
        f.bgra[idx..idx + 4].copy_from_slice(&color);
    } else if a > 0 {
        let inv = 255 - a;
        f.bgra[idx] = ((f.bgra[idx] as u32 * inv + color[0] as u32 * a) / 255) as u8;
        f.bgra[idx + 1] = ((f.bgra[idx + 1] as u32 * inv + color[1] as u32 * a) / 255) as u8;
        f.bgra[idx + 2] = ((f.bgra[idx + 2] as u32 * inv + color[2] as u32 * a) / 255) as u8;
        f.bgra[idx + 3] = 255;
    }
}

fn draw_disc(f: &mut Frame, cx: i32, cy: i32, radius: i32, color: [u8; 4]) {
    let r = radius.max(0);
    let r2 = r * r;
    for dy in -r..=r {
        for dx in -r..=r {
            if dx * dx + dy * dy <= r2 {
                put_pixel(f, cx + dx, cy + dy, color);
            }
        }
    }
}

fn draw_segment(f: &mut Frame, p0: (i32, i32), p1: (i32, i32), thickness: u32, color: [u8; 4]) {
    let radius = (thickness.max(1) as i32) / 2;
    let dx = (p1.0 - p0.0) as f32;
    let dy = (p1.1 - p0.1) as f32;
    let steps = dx.abs().max(dy.abs()).ceil() as i32;
    if steps <= 0 {
        draw_disc(f, p0.0, p0.1, radius, color);
        return;
    }
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let x = (p0.0 as f32 + dx * t).round() as i32;
        let y = (p0.1 as f32 + dy * t).round() as i32;
        draw_disc(f, x, y, radius, color);
    }
}

fn fill_rect(f: &mut Frame, x0: i32, y0: i32, x1: i32, y1: i32, color: [u8; 4]) {
    let lx = x0.min(x1).max(0);
    let rx = x0.max(x1).min(f.width as i32 - 1);
    let ty = y0.min(y1).max(0);
    let by = y0.max(y1).min(f.height as i32 - 1);
    for y in ty..=by {
        for x in lx..=rx {
            put_pixel(f, x, y, color);
        }
    }
}

fn draw_rect_outline(f: &mut Frame, p0: (i32, i32), p1: (i32, i32), thickness: u32, color: [u8; 4]) {
    let t = thickness.max(1) as i32;
    let lx = p0.0.min(p1.0);
    let rx = p0.0.max(p1.0);
    let ty = p0.1.min(p1.1);
    let by = p0.1.max(p1.1);
    fill_rect(f, lx, ty, rx, ty + t - 1, color);
    fill_rect(f, lx, by - t + 1, rx, by, color);
    fill_rect(f, lx, ty, lx + t - 1, by, color);
    fill_rect(f, rx - t + 1, ty, rx, by, color);
}

fn fill_triangle(f: &mut Frame, a: (f32, f32), b: (f32, f32), c: (f32, f32), color: [u8; 4]) {
    let min_x = a.0.min(b.0).min(c.0).floor().max(0.0) as i32;
    let max_x = a.0.max(b.0).max(c.0).ceil().min((f.width as i32 - 1) as f32) as i32;
    let min_y = a.1.min(b.1).min(c.1).floor().max(0.0) as i32;
    let max_y = a.1.max(b.1).max(c.1).ceil().min((f.height as i32 - 1) as f32) as i32;
    let edge = |p: (f32, f32), q: (f32, f32), x: f32, y: f32| (x - p.0) * (q.1 - p.1) - (y - p.1) * (q.0 - p.0);
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let e1 = edge(a, b, fx, fy);
            let e2 = edge(b, c, fx, fy);
            let e3 = edge(c, a, fx, fy);
            if (e1 >= 0.0 && e2 >= 0.0 && e3 >= 0.0) || (e1 <= 0.0 && e2 <= 0.0 && e3 <= 0.0) {
                put_pixel(f, x, y, color);
            }
        }
    }
}

fn draw_arrow(f: &mut Frame, p0: (i32, i32), p1: (i32, i32), thickness: u32, color: [u8; 4]) {
    let dx = (p1.0 - p0.0) as f32;
    let dy = (p1.1 - p0.1) as f32;
    let len = (dx * dx + dy * dy).sqrt();
    if len < 2.0 {
        draw_segment(f, p0, p1, thickness, color);
        return;
    }
    let ux = dx / len;
    let uy = dy / len;
    let px = -uy;
    let py = ux;
    let head_len = ((thickness.max(1) * 4) as f32).max(12.0).min(len * 0.6);
    let head_half_w = head_len * 0.58;
    let shaft_end = (
        (p1.0 as f32 - ux * (head_len * 0.65)).round() as i32,
        (p1.1 as f32 - uy * (head_len * 0.65)).round() as i32,
    );
    draw_segment(f, p0, shaft_end, thickness, color);

    let tip = (p1.0 as f32, p1.1 as f32);
    let base_cx = p1.0 as f32 - ux * head_len;
    let base_cy = p1.1 as f32 - uy * head_len;
    let left = (base_cx + px * head_half_w, base_cy + py * head_half_w);
    let right = (base_cx - px * head_half_w, base_cy - py * head_half_w);
    fill_triangle(f, tip, left, right, color);
    put_pixel(f, p1.0, p1.1, color);
}

fn apply_blur(f: &mut Frame, p0: (i32, i32), p1: (i32, i32)) {
    const BLOCK: i32 = 10;
    let lx = p0.0.min(p1.0).max(0);
    let rx = p0.0.max(p1.0).min(f.width as i32 - 1);
    let ty = p0.1.min(p1.1).max(0);
    let by = p0.1.max(p1.1).min(f.height as i32 - 1);
    if lx > rx || ty > by {
        return;
    }
    let w = f.width as usize;
    let mut y = ty;
    while y <= by {
        let y_end = (y + BLOCK - 1).min(by);
        let mut x = lx;
        while x <= rx {
            let x_end = (x + BLOCK - 1).min(rx);
            let (mut sb, mut sg, mut sr, mut count) = (0u64, 0u64, 0u64, 0u64);
            for yy in y..=y_end {
                for xx in x..=x_end {
                    let idx = (yy as usize * w + xx as usize) * 4;
                    sb += f.bgra[idx] as u64;
                    sg += f.bgra[idx + 1] as u64;
                    sr += f.bgra[idx + 2] as u64;
                    count += 1;
                }
            }
            if count > 0 {
                let avg = [(sb / count) as u8, (sg / count) as u8, (sr / count) as u8, 255];
                for yy in y..=y_end {
                    for xx in x..=x_end {
                        let idx = (yy as usize * w + xx as usize) * 4;
                        f.bgra[idx..idx + 4].copy_from_slice(&avg);
                    }
                }
            }
            x += BLOCK;
        }
        y += BLOCK;
    }
}

/// Applies `strokes` over a clone of `base`, returning the composited BGRA frame.
pub fn render(base: &Frame, strokes: &[Stroke]) -> Frame {
    let mut out = base.clone();
    if !out.is_consistent() {
        return out;
    }
    for s in strokes {
        let Some(&first) = s.points.first() else { continue };
        let last = *s.points.last().unwrap_or(&first);
        match s.tool {
            Tool::Pen => {
                if s.points.len() == 1 {
                    draw_segment(&mut out, first, first, s.thickness, s.color);
                } else {
                    for pair in s.points.windows(2) {
                        draw_segment(&mut out, pair[0], pair[1], s.thickness, s.color);
                    }
                }
            }
            Tool::Rect => draw_rect_outline(&mut out, first, last, s.thickness, s.color),
            Tool::Arrow => draw_arrow(&mut out, first, last, s.thickness, s.color),
            Tool::Blur => apply_blur(&mut out, first, last),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canvas(w: u32, h: u32) -> Frame {
        let mut bgra = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) * 4) as usize;
                bgra[idx] = (x * 4) as u8;
                bgra[idx + 1] = (y * 5) as u8;
                bgra[idx + 2] = 200;
                bgra[idx + 3] = 255;
            }
        }
        Frame { width: w, height: h, bgra }
    }

    #[test]
    fn renders_all_four_tools_safely_within_bounds() {
        let base = canvas(48, 48);
        let red = [0, 0, 255, 255];
        let blue = [255, 0, 0, 255];
        let out = render(
            &base,
            &[
                Stroke { tool: Tool::Pen, color: red, thickness: 3, points: vec![(2, 2), (10, 2)] },
                Stroke { tool: Tool::Rect, color: blue, thickness: 2, points: vec![(15, 5), (30, 18)] },
                Stroke { tool: Tool::Arrow, color: red, thickness: 3, points: vec![(5, 35), (40, 35)] },
                Stroke { tool: Tool::Blur, color: red, thickness: 1, points: vec![(20, 22), (38, 32)] },
                // Empty and out-of-bounds must never panic
                Stroke { tool: Tool::Pen, color: red, thickness: 2, points: vec![] },
                Stroke { tool: Tool::Rect, color: red, thickness: 2, points: vec![(-5, -5), (100, 100)] },
            ],
        );
        assert_eq!(out.pixel(2, 2), red);
        assert_eq!(out.pixel(15, 5), blue);
        assert_eq!(out.pixel(38, 35), red);
        assert_eq!(out.pixel(40, 35), red);
        // Pixels inside blur block are uniform within the 10x10 block
        assert_eq!(out.pixel(20, 22), out.pixel(24, 25));
    }
}
