//! Lightweight quick-annotation window for screen snips (`Düzenle` from the snip notice).
//!
//! Renders strokes into the BGRA frame on demand via [`rf_win::snip::annotate::render`] and drops
//! superseded GPU textures from the window atlas immediately so VRAM stays minimal.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use gpui_kit::assets::IconName as L;
use gpui_kit::component::{Icon, TitleBar, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rf_win::snip::annotate::{Stroke, Tool};
use rf_win::snip::encode::decode_png;
use rf_win::snip::frame::Frame;

use crate::settings::Settings;
use crate::t;
use crate::theme::{self, Palette};

const TITLE_H: f32 = 36.0;
const TOOLBAR_H: f32 = 46.0;
const FOOTER_H: f32 = 28.0;
const PAD: f32 = 12.0;

/// Preset colors in `[B, G, R, A]` order + swatch RGB hex for UI.
const COLORS: [([u8; 4], u32); 5] = [
    ([68, 68, 239, 255], 0xEF4444),   // Red
    ([32, 200, 245, 255], 0xF5C820),  // Amber
    ([94, 197, 34, 255], 0x22C55E),   // Green
    ([246, 130, 59, 255], 0x3B82F6),  // Blue
    ([245, 245, 245, 255], 0xF5F5F5), // White
];

/// Opens the screenshot quick-annotation editor window for `png`.
pub fn open(png: Arc<Vec<u8>>, cx: &mut App) {
    super::work_begin();
    let (tx, rx) = futures::channel::oneshot::channel();
    let spawned = std::thread::Builder::new().name("rf-snip-edit-decode".into()).spawn(move || {
        let res = decode_png(&png).and_then(|f| {
            let buf = image::RgbaImage::from_raw(f.width, f.height, f.bgra.clone())?;
            let img = Arc::new(RenderImage::new(vec![image::Frame::new(buf)]));
            Some((Arc::new(f), img))
        });
        let _ = tx.send(res);
    });
    if spawned.is_err() {
        super::WORKING.fetch_sub(1, Ordering::Relaxed);
        super::ended(cx);
        return;
    }
    cx.spawn(async move |cx| {
        let Ok(Some((base, img))) = rx.await else {
            cx.update(super::work_end);
            return;
        };
        cx.update(|cx| {
            let win_w = (base.width as f32 + PAD * 2.0).clamp(640.0, 1180.0);
            let win_h = (base.height as f32 + TITLE_H + TOOLBAR_H + FOOTER_H + PAD * 2.0).clamp(440.0, 820.0);
            let bounds = WindowBounds::centered(size(px(win_w), px(win_h)), cx);
            let opts = WindowOptions {
                window_bounds: Some(bounds),
                window_min_size: Some(size(px(540.), px(360.))),
                window_background: crate::theme::cleartype_material(WindowBackgroundAppearance::MicaBackdrop),
                ..TitleBar::window_options()
            };
            match cx.open_window(opts, move |window, cx| {
                window.set_window_title(t!("Alıntıyı düzenle"));
                cx.new(|cx| AnnotateView::new(base, img, window, cx))
            }) {
                Ok(_) => {}
                Err(e) => {
                    log::warn!("snip annotate: could not open window: {e:#}");
                    super::work_end(cx);
                }
            }
        });
    })
    .detach();
}

/// Maps window mouse coordinates `(mx, my)` into image pixel coordinates `(px_x, px_y)` within the fitted preview area.
pub(crate) fn map_canvas_point(
    mx: f32,
    my: f32,
    canvas_x: f32,
    canvas_y: f32,
    canvas_w: f32,
    canvas_h: f32,
    img_w: u32,
    img_h: u32,
) -> Option<(i32, i32)> {
    if canvas_w <= 1.0 || canvas_h <= 1.0 || img_w == 0 || img_h == 0 {
        return None;
    }
    let scale = (canvas_w / img_w as f32).min(canvas_h / img_h as f32).min(1.0);
    let draw_w = img_w as f32 * scale;
    let draw_h = img_h as f32 * scale;
    let ox = canvas_x + (canvas_w - draw_w) * 0.5;
    let oy = canvas_y + (canvas_h - draw_h) * 0.5;
    let rx = ((mx - ox) / scale).round() as i32;
    let ry = ((my - oy) / scale).round() as i32;
    Some((rx.clamp(0, img_w as i32 - 1), ry.clamp(0, img_h as i32 - 1)))
}

fn frame_to_render_image(f: &Frame) -> Option<Arc<RenderImage>> {
    let buf = image::RgbaImage::from_raw(f.width, f.height, f.bgra.clone())?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buf)])))
}

pub struct AnnotateView {
    base: Arc<Frame>,
    strokes: Vec<Stroke>,
    active: Option<Stroke>,
    tool: Tool,
    color_ix: usize,
    thickness: u32,
    preview: Arc<RenderImage>,
    status: Option<String>,
    focus: FocusHandle,
    closed: bool,
}

impl Drop for AnnotateView {
    fn drop(&mut self) {
        if !self.closed {
            self.closed = true;
            super::WORKING.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

impl AnnotateView {
    fn new(base: Arc<Frame>, preview: Arc<RenderImage>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        Self {
            base,
            strokes: Vec::new(),
            active: None,
            tool: Tool::Arrow,
            color_ix: 0,
            thickness: 4,
            preview,
            status: None,
            focus,
            closed: false,
        }
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.closed {
            self.closed = true;
            let _ = window.drop_image(self.preview.clone());
            window.remove_window();
            cx.defer(super::work_end);
        }
    }

    fn rebuild_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut all = self.strokes.clone();
        if let Some(a) = &self.active {
            all.push(a.clone());
        }
        let rendered = rf_win::snip::annotate::render(&self.base, &all);
        if let Some(img) = frame_to_render_image(&rendered) {
            let old = std::mem::replace(&mut self.preview, img);
            let _ = window.drop_image(old);
            cx.notify();
        }
    }

    fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.strokes.pop().is_some() {
            self.status = None;
            self.rebuild_preview(window, cx);
        }
    }

    fn cycle_thickness(&mut self, cx: &mut Context<Self>) {
        self.thickness = match self.thickness {
            2 => 4,
            4 => 8,
            _ => 2,
        };
        cx.notify();
    }

    fn canvas_rect(window: &Window) -> (f32, f32, f32, f32) {
        let vs = window.viewport_size();
        let w = (f32::from(vs.width) - PAD * 2.0).max(1.0);
        let h = (f32::from(vs.height) - TITLE_H - TOOLBAR_H - FOOTER_H - PAD * 2.0).max(1.0);
        (PAD, TITLE_H + TOOLBAR_H + PAD, w, h)
    }

    fn point_of(&self, pos: Point<Pixels>, window: &Window) -> Option<(i32, i32)> {
        let (cx0, cy0, cw, ch) = Self::canvas_rect(window);
        map_canvas_point(f32::from(pos.x), f32::from(pos.y), cx0, cy0, cw, ch, self.base.width, self.base.height)
    }

    fn composed_frame(&self) -> Frame {
        rf_win::snip::annotate::render(&self.base, &self.strokes)
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        let frame = self.composed_frame();
        self.status = Some(t!("Kopyalanıyor…").into());
        cx.notify();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let formats = rf_win::snip::encode::Formats::of(&frame);
            let res = rf_win::snip::clip::SystemClipboard::new()
                .and_then(|mut c| rf_win::snip::clip::write(&mut c, &formats).map(|_| ()));
            let _ = tx.send(res);
        });
        cx.spawn(async move |this, cx| {
            let msg = match rx.await {
                Ok(Ok(())) => t!("Panoya kopyalandı").to_string(),
                _ => t!("Panoya kopyalanamadı").to_string(),
            };
            let _ = this.update(cx, |v, cx| {
                v.status = Some(msg);
                cx.notify();
            });
        })
        .detach();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let frame = self.composed_frame();
        let (fmt, custom_dir) = cx
            .try_global::<Settings>()
            .map_or((rf_win::snip::encode::FileFormat::Png, None), |s| {
                (
                    s.snip_format.to_win(),
                    (!s.snip_save_dir.trim().is_empty()).then(|| PathBuf::from(s.snip_save_dir.trim())),
                )
            });
        self.status = Some(t!("Kaydediliyor…").into());
        cx.notify();
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(super::finish::save_frame_now(&frame, fmt, custom_dir.as_deref()));
        });
        cx.spawn(async move |this, cx| {
            let msg = match rx.await {
                Ok(Ok(path)) => path
                    .file_name()
                    .map(|n| format!("{}: {}", t!("Kaydedildi"), n.to_string_lossy()))
                    .unwrap_or_else(|| t!("Kaydedildi").to_string()),
                _ => t!("Dosya kaydedilemedi").to_string(),
            };
            let _ = this.update(cx, |v, cx| {
                v.status = Some(msg);
                cx.notify();
            });
        })
        .detach();
    }

    fn pin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let frame = self.composed_frame();
        super::work_begin();
        let (tx, rx) = futures::channel::oneshot::channel();
        let spawned = std::thread::Builder::new().name("rf-snip-annotate-pin".into()).spawn(move || {
            let _ = tx.send(rf_win::snip::encode::png(&frame));
        });
        if let Err(e) = spawned {
            log::warn!("snip annotate: could not start pin encoder: {e}");
            super::work_end(cx);
            self.close(window, cx);
            return;
        }
        cx.spawn(async move |_, cx| {
            let png = rx.await;
            cx.update(|cx| {
                if let Ok(png) = png
                    && !png.is_empty()
                {
                    super::pin::open(Arc::new(png), cx);
                }
                super::work_end(cx);
            });
        })
        .detach();
        self.close(window, cx);
    }
}

impl Render for AnnotateView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::for_window(window);
        let tools = [
            (Tool::Arrow, L::ArrowUpRight, t!("Ok")),
            (Tool::Rect, L::Square, t!("Kutu")),
            (Tool::Blur, L::EyeOff, t!("Bulanıklaştır")),
            (Tool::Pen, L::Pencil, t!("Kalem")),
        ];
        let mut bar = h_flex().h(px(TOOLBAR_H)).px(px(12.)).gap(px(6.)).items_center().border_b_1().border_color(p.divider);
        for (i, (tool, icon, label)) in tools.into_iter().enumerate() {
            let active = self.tool == tool;
            bar = bar.child(
                h_flex()
                    .id(("ann-tool", i))
                    .h(px(30.))
                    .px(px(10.))
                    .gap(px(5.))
                    .items_center()
                    .rounded(theme::RADIUS_SM)
                    .cursor_pointer()
                    .text_xs()
                    .when(active, |d| d.bg(p.accent).text_color(p.accent_text))
                    .when(!active, |d| d.bg(p.hover).hover(|s| s.bg(p.pressed)))
                    .child(Icon::new(icon).size(px(14.)))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.tool = tool;
                        cx.notify();
                    })),
            );
        }

        bar = bar.child(div().w(px(1.)).h(px(20.)).mx(px(4.)).bg(p.divider));
        for (ix, (_, swatch)) in COLORS.iter().enumerate() {
            let sel = self.color_ix == ix;
            bar = bar.child(
                div()
                    .id(("ann-color", ix))
                    .size(px(20.))
                    .rounded_full()
                    .bg(rgb(*swatch))
                    .border_2()
                    .border_color(if sel { p.text } else { hsla(0.0, 0.0, 0.0, 0.25) })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.color_ix = ix;
                        cx.notify();
                    })),
            );
        }

        let thick_label = format!("{}px", self.thickness);
        bar = bar
            .child(
                h_flex()
                    .id("ann-thick")
                    .h(px(28.))
                    .px(px(8.))
                    .items_center()
                    .rounded(theme::RADIUS_SM)
                    .bg(p.hover)
                    .hover(|s| s.bg(p.pressed))
                    .cursor_pointer()
                    .text_xs()
                    .child(thick_label)
                    .on_click(cx.listener(|this, _, _, cx| this.cycle_thickness(cx))),
            )
            .child(div().flex_1())
            .child(
                h_flex()
                    .id("ann-undo")
                    .h(px(28.))
                    .px(px(8.))
                    .gap(px(4.))
                    .items_center()
                    .rounded(theme::RADIUS_SM)
                    .bg(p.hover)
                    .when(!self.strokes.is_empty(), |d| d.cursor_pointer().hover(|s| s.bg(p.pressed)))
                    .when(self.strokes.is_empty(), |d| d.opacity(0.45))
                    .text_xs()
                    .child(Icon::new(L::Undo2).size(px(13.)))
                    .child(t!("Geri al"))
                    .on_click(cx.listener(|this, _, window, cx| this.undo(window, cx))),
            )
            .child(
                h_flex()
                    .id("ann-copy")
                    .h(px(28.))
                    .px(px(10.))
                    .gap(px(4.))
                    .items_center()
                    .rounded(theme::RADIUS_SM)
                    .bg(p.hover)
                    .hover(|s| s.bg(p.pressed))
                    .cursor_pointer()
                    .text_xs()
                    .child(Icon::new(L::Copy).size(px(13.)))
                    .child(t!("Kopyala"))
                    .on_click(cx.listener(|this, _, _, cx| this.copy(cx))),
            )
            .child(
                h_flex()
                    .id("ann-save")
                    .h(px(28.))
                    .px(px(10.))
                    .gap(px(4.))
                    .items_center()
                    .rounded(theme::RADIUS_SM)
                    .bg(p.accent)
                    .text_color(p.accent_text)
                    .cursor_pointer()
                    .text_xs()
                    .child(Icon::new(L::Save).size(px(13.)))
                    .child(t!("Kaydet"))
                    .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
            )
            .child(
                h_flex()
                    .id("ann-pin")
                    .h(px(28.))
                    .px(px(8.))
                    .gap(px(4.))
                    .items_center()
                    .rounded(theme::RADIUS_SM)
                    .bg(p.hover)
                    .hover(|s| s.bg(p.pressed))
                    .cursor_pointer()
                    .text_xs()
                    .child(Icon::new(L::Pin).size(px(13.)))
                    .child(t!("Sabitle"))
                    .on_click(cx.listener(|this, _, window, cx| this.pin(window, cx))),
            );

        let (_, _, cw, ch) = Self::canvas_rect(window);
        let scale = (cw / self.base.width.max(1) as f32).min(ch / self.base.height.max(1) as f32).min(1.0);
        let draw_w = self.base.width as f32 * scale;
        let draw_h = self.base.height as f32 * scale;

        v_flex()
            .id("snip-annotate-root")
            .size_full()
            .track_focus(&self.focus)
            .bg(p.content_bg)
            .text_color(p.text)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key == "escape" {
                    this.close(window, cx);
                } else if ev.keystroke.modifiers.control && ev.keystroke.key == "z" {
                    this.undo(window, cx);
                }
            }))
            .child(
                TitleBar::new()
                    .h(px(TITLE_H))
                    .bg(p.titlebar_bg)
                    .border_color(transparent_black())
                    .child(div().text_xs().text_color(p.text_secondary).child(t!("Alıntıyı düzenle"))),
            )
            .child(bar)
            .child(
                div()
                    .id("ann-canvas")
                    .flex_1()
                    .min_h_0()
                    .p(px(PAD))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_crosshair()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                            if let Some(pt) = this.point_of(ev.position, window) {
                                this.active = Some(Stroke {
                                    tool: this.tool,
                                    color: COLORS[this.color_ix].0,
                                    thickness: this.thickness,
                                    points: vec![pt, pt],
                                });
                                this.rebuild_preview(window, cx);
                            }
                        }),
                    )
                    .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, window, cx| {
                        let Some(pt) = this.point_of(ev.position, window) else { return };
                        let Some(ref mut st) = this.active else { return };
                        match st.tool {
                            Tool::Pen => {
                                if st.points.last() != Some(&pt) {
                                    st.points.push(pt);
                                }
                            }
                            Tool::Arrow | Tool::Rect | Tool::Blur => {
                                if st.points.len() >= 2 {
                                    st.points[1] = pt;
                                } else {
                                    st.points.push(pt);
                                }
                            }
                        }
                        this.rebuild_preview(window, cx);
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            if let Some(st) = this.active.take() {
                                this.strokes.push(st);
                                this.status = None;
                                this.rebuild_preview(window, cx);
                            }
                        }),
                    )
                    .child(
                        div()
                            .w(px(draw_w))
                            .h(px(draw_h))
                            .border_1()
                            .border_color(p.border)
                            .child(img(self.preview.clone()).size_full().object_fit(ObjectFit::Fill)),
                    ),
            )
            .child(
                h_flex()
                    .h(px(FOOTER_H))
                    .px(px(12.))
                    .items_center()
                    .justify_between()
                    .text_xs()
                    .text_color(p.text_secondary)
                    .child(format!("{} × {}", self.base.width, self.base.height))
                    .child(self.status.clone().unwrap_or_else(|| t!("Geri almak için Ctrl+Z").to_string())),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::map_canvas_point;

    #[test]
    fn maps_centered_canvas_coordinates_to_image_pixels() {
        // Canvas 400x300, image 200x100 (scale = 1.0 -> centered at x=[100..300], y=[100..200])
        assert_eq!(map_canvas_point(100.0, 100.0, 0.0, 0.0, 400.0, 300.0, 200, 100), Some((0, 0)));
        assert_eq!(map_canvas_point(200.0, 150.0, 0.0, 0.0, 400.0, 300.0, 200, 100), Some((100, 50)));
        assert_eq!(map_canvas_point(0.0, 0.0, 0.0, 0.0, 400.0, 300.0, 200, 100), Some((0, 0)));
        assert_eq!(map_canvas_point(399.0, 299.0, 0.0, 0.0, 400.0, 300.0, 200, 100), Some((199, 99)));
    }
}
