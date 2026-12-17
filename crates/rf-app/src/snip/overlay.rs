//! The overlay window of one monitor: the frozen picture of that monitor, dimmed, with the clear rectangle of the drag (or of the
//! window or the monitor under the pointer) cut out of the dim, an outline in the system accent and its size in pixels beside it.
//!
//! The view only feeds events into the shared model and draws what the model says; every decision is `rf_win::snip::model`'s. The
//! picture is drawn once, full size, and the dim is laid over it as strips around the clear rectangle (`plan::dim_strips`), so nothing
//! is drawn twice and nothing is clipped with tricks.

use std::sync::Arc;
use std::time::Instant;

use gpui_kit::component::h_flex;
use gpui_kit::*;
use rf_core::desktop::geom::Rect;
use rf_win::snip::geom::{self, Pt};
use rf_win::snip::model::{self, Outcome};

use super::{State, plan};
use crate::t;

/// How dark the dim is: black at this opacity over the frozen picture.
const DIM: f32 = 0.5;

pub struct OverlayView {
    ix: usize,
    state: Entity<State>,
    image: Arc<RenderImage>,
    /// The last pointer position handed to the model (device px): a move of less than a pixel is not news.
    last: Option<Pt>,
    /// Where the pointer is over this overlay (window px), for the drawn cross; `None` while it is over another monitor.
    pointer: Option<Point<Pixels>>,
    /// Most recently copied `#RRGGBB` pixel color + timestamp (for brief "Copied!" badge).
    copied_hex: Option<(String, Instant)>,
    _sub: Subscription,
}

impl OverlayView {
    pub fn new(ix: usize, state: Entity<State>, image: Arc<RenderImage>, cx: &mut Context<Self>) -> Self {
        // every overlay redraws when the model changes (a drag that began on another monitor shows here too)
        let sub = cx.observe(&state, |_, _, cx| cx.notify());
        OverlayView { ix, state, image, last: None, pointer: None, copied_hex: None, _sub: sub }
    }

    /// The window is going: its picture leaves the toolkit's atlas now (a screen is tens of megabytes).
    pub fn release_picture(&mut self, window: &mut Window) {
        let _ = window.drop_image(self.image.clone());
    }

    fn to_screen(&self, pos: Point<Pixels>, cx: &App) -> Pt {
        let m = self.state.read(cx).model.monitors()[self.ix];
        geom::to_screen(&m, (f32::from(pos.x), f32::from(pos.y)))
    }

    fn moved(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        if self.pointer != Some(pos) {
            self.pointer = Some(pos);
            cx.notify();
        }
        let p = self.to_screen(pos, cx);
        if self.last == Some(p) {
            return;
        }
        self.last = Some(p);
        self.state.update(cx, |s, cx| {
            s.model.pointer_moved(p);
            cx.notify();
        });
    }

    fn pressed(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let p = self.to_screen(pos, cx);
        self.last = Some(p);
        self.state.update(cx, |s, cx| {
            s.model.press(p);
            cx.notify();
        });
    }

    fn released(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let p = self.to_screen(pos, cx);
        self.last = Some(p);
        let outcome = self.state.update(cx, |s, cx| {
            let o = s.model.release(p);
            cx.notify();
            o
        });
        // (windows are closed from outside the handler of one of their own events)
        match outcome {
            Outcome::Take(region) => cx.defer(move |cx| super::take(region, cx)),
            Outcome::Cancel => cx.defer(super::cancel),
            Outcome::Pending => {}
        }
    }

    fn cancelled(&mut self, cx: &mut Context<Self>) {
        self.state.update(cx, |s, _| {
            s.model.cancel();
        });
        cx.defer(super::cancel);
    }

    fn copy_color_at(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let (m, px_pt) = {
            let m = self.state.read(cx).model.monitors()[self.ix];
            (m, geom::to_screen(&m, (f32::from(pos.x), f32::from(pos.y))))
        };
        let rel_x = px_pt.0 - m.rect.left;
        let rel_y = px_pt.1 - m.rect.top;
        let bytes = self.image.as_bytes(0).unwrap_or(&[]);
        let (sw, sh) = {
            let st = self.state.read(cx);
            st.sources.get(self.ix).map_or((0, 0), |s| (s.width, s.height))
        };
        if let (Some(rgb_px), _) = sample_bgra_grid(bytes, sw, sh, rel_x, rel_y, 0) {
            let hex = format_hex(rgb_px);
            cx.write_to_clipboard(ClipboardItem::new_string(hex.clone()));
            self.copied_hex = Some((hex, Instant::now()));
            cx.notify();
        }
    }
}

/// Samples a `(2*radius + 1)^2` grid around `(px_x, px_y)` from BGRA bytes, returning `(center_rgb, grid_rgb)`.
pub(crate) fn sample_bgra_grid(bytes: &[u8], w: u32, h: u32, px_x: i32, px_y: i32, radius: i32) -> (Option<[u8; 3]>, Vec<[u8; 3]>) {
    if w == 0 || h == 0 || bytes.len() < (w as usize) * (h as usize) * 4 {
        return (None, Vec::new());
    }
    let read_rgb = |x: i32, y: i32| -> [u8; 3] {
        let cx = x.clamp(0, w as i32 - 1) as usize;
        let cy = y.clamp(0, h as i32 - 1) as usize;
        let i = (cy * w as usize + cx) * 4;
        [bytes[i + 2], bytes[i + 1], bytes[i]]
    };
    let center = (px_x >= 0 && px_y >= 0 && px_x < w as i32 && px_y < h as i32).then(|| read_rgb(px_x, px_y));
    let mut grid = Vec::with_capacity(((radius * 2 + 1) * (radius * 2 + 1)) as usize);
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            grid.push(read_rgb(px_x + dx, px_y + dy));
        }
    }
    (center, grid)
}

/// Uppercase `#RRGGBB` formatting for the magnifier color picker.
pub(crate) fn format_hex(c: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2])
}

/// Positions the magnifier loupe card near the cursor without clipping outside `(0..win_w, 0..win_h)`.
pub(crate) fn loupe_place(cursor_x: f32, cursor_y: f32, win_w: f32, win_h: f32, box_w: f32, box_h: f32) -> (f32, f32) {
    let gap = 22.0;
    let x = if cursor_x + gap + box_w <= win_w - 8.0 { cursor_x + gap } else { (cursor_x - gap - box_w).max(8.0) };
    let y = if cursor_y + gap + box_h <= win_h - 8.0 { cursor_y + gap } else { (cursor_y - gap - box_h).max(8.0) };
    (x, y)
}

/// The accent as a toolkit colour.
fn accent() -> Hsla {
    rgb(rf_win::accent::color()).into()
}

impl Render for OverlayView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let size = window.viewport_size();
        let (w, h) = (f32::from(size.width), f32::from(size.height));
        let (m, target, limit, mode) = {
            let st = self.state.read(cx);
            (st.model.monitors()[self.ix], st.model.highlight(), st.model.limit(), st.model.mode())
        };
        let hole = target.map(|r| geom::to_local(&m, r));
        let dim: Hsla = hsla(0.0, 0.0, 0.0, DIM);

        let mut root = div()
            .id(("snip-overlay", self.ix))
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(black())
            .cursor_crosshair()
            .child(img(self.image.clone()).absolute().top_0().left_0().size_full().object_fit(ObjectFit::Fill));
        for (x, y, sw, sh) in plan::dim_strips(w, h, hole) {
            root = root.child(div().absolute().left(px(x)).top(px(y)).w(px(sw)).h(px(sh)).bg(dim));
        }
        if let Some((x, y, hw, hh)) = hole.and_then(|r| plan::clip_to(r, w, h)) {
            // the outline: thicker in the window mode (it points at a thing) than around a region
            let outline = div().absolute().left(px(x)).top(px(y)).w(px(hw)).h(px(hh)).border_color(accent());
            root = root.child(if mode == model::Mode::Window { outline.border_4() } else { outline.border_1() });
        }
        if let Some(r) = target {
            // the label goes to the overlay that holds its corner
            let text = plan::size_text(r.width(), r.height());
            let lw = (plan::label_width(text.chars().count()) * m.scale).round() as i32;
            let lh = (plan::LABEL_H * m.scale).round() as i32;
            let at = model::label_place(r, (lw, lh), &limit);
            if self.state.read(cx).model.monitors().get(self.ix).is_some_and(|mm| mm.rect.contains(at.0, at.1)) {
                let (lx, ly, ..) = geom::to_local(&m, Rect::new(at.0, at.1, at.0 + 1, at.1 + 1));
                root = root.child(
                    div()
                        .absolute()
                        .left(px(lx))
                        .top(px(ly))
                        .h(px(plan::LABEL_H))
                        .w(px(plan::label_width(text.chars().count())))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(6.))
                        .bg(hsla(0.0, 0.0, 0.0, 0.78))
                        .text_color(hsla(0.0, 0.0, 1.0, 0.95))
                        .text_size(px(12.5))
                        .child(text),
                );
            }
        }
        if let Some(at) = self.pointer {
            root = root.children(cross_at(at));
            if mode == model::Mode::Region {
                let (sw, sh) = {
                    let st = self.state.read(cx);
                    st.sources.get(self.ix).map_or((0, 0), |s| (s.width, s.height))
                };
                let pt = self.to_screen(at, cx);
                let rel_x = pt.0 - m.rect.left;
                let rel_y = pt.1 - m.rect.top;
                let (center, grid) = sample_bgra_grid(self.image.as_bytes(0).unwrap_or(&[]), sw, sh, rel_x, rel_y, 4);
                if let Some(c_rgb) = center {
                    const BOX_W: f32 = 116.0;
                    const BOX_H: f32 = 148.0;
                    let (lx, ly) = loupe_place(f32::from(at.x), f32::from(at.y), w, h, BOX_W, BOX_H);
                    let hex = format_hex(c_rgb);
                    let copied = self
                        .copied_hex
                        .as_ref()
                        .is_some_and(|(h_s, when)| *h_s == hex && when.elapsed().as_millis() < 1500);
                    let mut rows_el = div().flex().flex_col().border_1().border_color(hsla(0.0, 0.0, 1.0, 0.25));
                    for r in 0..9usize {
                        let mut row_el = h_flex();
                        for col in 0..9usize {
                            let c = grid[r * 9 + col];
                            let col_u32 = ((c[0] as u32) << 16) | ((c[1] as u32) << 8) | (c[2] as u32);
                            let cell = div().size(px(9.)).bg(rgb(col_u32));
                            row_el = row_el.child(if r == 4 && col == 4 {
                                cell.border_1().border_color(hsla(0.0, 0.0, 1.0, 0.95))
                            } else {
                                cell
                            });
                        }
                        rows_el = rows_el.child(row_el);
                    }
                    let swatch_u32 = ((c_rgb[0] as u32) << 16) | ((c_rgb[1] as u32) << 8) | (c_rgb[2] as u32);
                    root = root.child(
                        div()
                            .absolute()
                            .left(px(lx))
                            .top(px(ly))
                            .w(px(BOX_W))
                            .p(px(8.))
                            .rounded(px(8.))
                            .bg(hsla(0.0, 0.0, 0.06, 0.88))
                            .border_1()
                            .border_color(hsla(0.0, 0.0, 1.0, 0.18))
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(5.))
                            .child(rows_el)
                            .child(
                                h_flex()
                                    .gap(px(5.))
                                    .items_center()
                                    .child(div().size(px(12.)).rounded(px(3.)).border_1().border_color(hsla(0.0, 0.0, 1.0, 0.4)).bg(rgb(swatch_u32)))
                                    .child(div().text_size(px(11.5)).text_color(hsla(0.0, 0.0, 1.0, 0.95)).child(if copied { t!("Kopyalandı!").to_string() } else { hex })),
                            )
                            .child(div().text_size(px(10.)).text_color(hsla(0.0, 0.0, 1.0, 0.65)).child(format!("{rel_x}, {rel_y} · {}", t!("Orta tık")))),
                    );
                }
            }
        }
        root.on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| this.moved(ev.position, cx)))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if !*hovered && this.pointer.take().is_some() {
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    this.pressed(ev.position, cx);
                }),
            )
            .on_mouse_down(MouseButton::Middle, cx.listener(|this, ev: &MouseDownEvent, _, cx| this.copy_color_at(ev.position, cx)))
            .on_mouse_down(MouseButton::Right, cx.listener(|this, _: &MouseDownEvent, _, cx| this.cancelled(cx)))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, ev: &MouseUpEvent, _, cx| this.released(ev.position, cx)))
            // (a drag is delivered to the window it began in, also when the button comes up beyond its edge)
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, ev: &MouseUpEvent, _, cx| this.released(ev.position, cx)))
    }
}

/// Half the length of the drawn cross's arms, window px.
const CROSS_ARM: f32 = 11.0;

/// A cross drawn at the pointer: a white line with a dark edge on both sides. Windows' own cross cursor inverts what is under it, and
/// over the frozen picture of the screen it did not show on white (a user, 2026-12-14: "on white parts of the background the cross is
/// not visible"); this one shows on any colour, and lies over the system's cross where that one does show.
fn cross_at(at: Point<Pixels>) -> Vec<Div> {
    let (x, y) = (f32::from(at.x).round(), f32::from(at.y).round());
    let edge = hsla(0.0, 0.0, 0.0, 0.65);
    let line = hsla(0.0, 0.0, 1.0, 0.95);
    let bar = |left: f32, top: f32, w: f32, h: f32, c: Hsla| div().absolute().left(px(left)).top(px(top)).w(px(w)).h(px(h)).bg(c);
    let a = CROSS_ARM;
    vec![
        bar(x - a - 1.0, y - 1.0, 2.0 * a + 3.0, 3.0, edge),
        bar(x - 1.0, y - a - 1.0, 3.0, 2.0 * a + 3.0, edge),
        bar(x - a, y, 2.0 * a + 1.0, 1.0, line),
        bar(x, y - a, 1.0, 2.0 * a + 1.0, line),
    ]
}

#[cfg(test)]
mod tests {
    use super::{format_hex, loupe_place, sample_bgra_grid};

    #[test]
    fn loupe_samples_center_and_formats_hex() {
        let mut bytes = vec![0u8; 4 * 4 * 4];
        // Pixel (1, 2): B=0x33, G=0x77, R=0xAA, A=255
        let idx = (2 * 4 + 1) * 4;
        bytes[idx..idx + 4].copy_from_slice(&[0x33, 0x77, 0xAA, 255]);
        let (center, grid) = sample_bgra_grid(&bytes, 4, 4, 1, 2, 1);
        assert_eq!(center, Some([0xAA, 0x77, 0x33]));
        assert_eq!(format_hex(center.unwrap()), "#AA7733");
        assert_eq!(grid.len(), 9);
        assert_eq!(grid[4], [0xAA, 0x77, 0x33]);
    }

    #[test]
    fn loupe_flips_away_from_screen_edges() {
        assert_eq!(loupe_place(100.0, 100.0, 1920.0, 1080.0, 116.0, 148.0), (122.0, 122.0));
        let (x, y) = loupe_place(1900.0, 1060.0, 1920.0, 1080.0, 116.0, 148.0);
        assert!(x + 116.0 < 1900.0 && y + 148.0 < 1060.0);
    }
}
