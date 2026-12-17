//! Pinned always-on-top floating screenshot window (`Sabitle` from snip notice or annotation editor).
//!
//! Decodes the kept PNG lazily on a worker thread, holds only the single GPU texture for the pinned
//! popup, and drops it cleanly on close so RAM returns immediately.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use gpui_kit::assets::IconName as L;
use gpui_kit::component::{Icon, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rf_win::snip::encode::decode_png;

use crate::t;

/// Opens an always-on-top floating pin window showing `png`.
pub fn open(png: Arc<Vec<u8>>, cx: &mut App) {
    super::work_begin();
    let (tx, rx) = futures::channel::oneshot::channel();
    let spawned = std::thread::Builder::new().name("rf-snip-pin-decode".into()).spawn(move || {
        let res = decode_png(&png).and_then(|f| {
            let (w, h) = (f.width, f.height);
            let buf = image::RgbaImage::from_raw(w, h, f.bgra)?;
            let img = Arc::new(RenderImage::new(vec![image::Frame::new(buf)]));
            Some((w, h, img, png))
        });
        let _ = tx.send(res);
    });
    if spawned.is_err() {
        super::WORKING.fetch_sub(1, Ordering::Relaxed);
        super::ended(cx);
        return;
    }
    cx.spawn(async move |cx| {
        let Ok(Some((w, h, img, png))) = rx.await else {
            cx.update(super::work_end);
            return;
        };
        cx.update(|cx| {
            let scale = cx
                .primary_display()
                .map_or(1.0_f32, |d| {
                    let b = d.bounds();
                    let _ = b;
                    1.0
                });
            let _ = scale;
            let (max_w, max_h) = cx.primary_display().map_or((960.0_f32, 640.0_f32), |d| {
                let b = d.bounds();
                (f32::from(b.size.width) * 0.72, f32::from(b.size.height) * 0.72)
            });
            let fit = (max_w / w.max(1) as f32).min(max_h / h.max(1) as f32).min(1.0);
            let base_w = ((w as f32) * fit).clamp(120.0, max_w);
            let base_h = ((h as f32) * fit).clamp(80.0, max_h);
            let bounds = WindowBounds::centered(size(px(base_w), px(base_h)), cx);
            let opts = WindowOptions {
                window_bounds: Some(bounds),
                titlebar: None,
                focus: true,
                show: false,
                kind: WindowKind::PopUp,
                is_movable: true,
                is_resizable: false,
                is_minimizable: false,
                window_background: WindowBackgroundAppearance::Opaque,
                ..Default::default()
            };
            match cx.open_window(opts, move |window, cx| {
                cx.new(|cx| PinnedSnipView::new(base_w, base_h, img, png, window, cx))
            }) {
                Ok(h) => {
                    if let Ok(hwnd) = h.update(cx, |_, window, _| crate::look::window::hwnd_of(window)) {
                        rf_win::snip::place::prepare_pinned(hwnd);
                    }
                }
                Err(e) => {
                    log::warn!("snip pin: could not open window: {e:#}");
                    super::work_end(cx);
                }
            }
        });
    })
    .detach();
}

pub struct PinnedSnipView {
    base_w: f32,
    base_h: f32,
    zoom: f32,
    opacity_step: u8,
    hovered: bool,
    hwnd: isize,
    image: Arc<RenderImage>,
    png: Arc<Vec<u8>>,
    focus: FocusHandle,
    closed: bool,
}

impl Drop for PinnedSnipView {
    fn drop(&mut self) {
        if !self.closed {
            self.closed = true;
            super::WORKING.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

impl PinnedSnipView {
    fn new(
        base_w: f32,
        base_h: f32,
        image: Arc<RenderImage>,
        png: Arc<Vec<u8>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let hwnd = crate::look::window::hwnd_of(window);
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        Self {
            base_w,
            base_h,
            zoom: 1.0,
            opacity_step: 0,
            hovered: false,
            hwnd,
            image,
            png,
            focus,
            closed: false,
        }
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.closed {
            self.closed = true;
            let _ = window.drop_image(self.image.clone());
            window.remove_window();
            cx.defer(super::work_end);
        }
    }

    fn cycle_opacity(&mut self, cx: &mut Context<Self>) {
        self.opacity_step = (self.opacity_step + 1) % 3;
        let alpha = match self.opacity_step {
            1 => 190,
            2 => 128,
            _ => 255,
        };
        rf_win::snip::place::set_window_opacity(self.hwnd, alpha);
        cx.notify();
    }

    fn scale_by(&mut self, dy: f32, window: &mut Window, cx: &mut Context<Self>) {
        let step = if dy > 0.0 { 1.1 } else { 0.9 };
        let next = (self.zoom * step).clamp(0.3, 3.0);
        if (next - self.zoom).abs() < 0.005 {
            return;
        }
        self.zoom = next;
        let (nw, nh) = ((self.base_w * self.zoom).round(), (self.base_h * self.zoom).round());
        window.on_next_frame(move |w, _| w.resize(size(px(nw), px(nh))));
        cx.notify();
    }

    fn copy(&self, cx: &mut Context<Self>) {
        let png = self.png.clone();
        cx.background_spawn(async move {
            if let Some(frame) = decode_png(&png) {
                let formats = rf_win::snip::encode::Formats::of(&frame);
                if let Ok(mut clip) = rf_win::snip::clip::SystemClipboard::new() {
                    let _ = rf_win::snip::clip::write(&mut clip, &formats);
                }
            }
        })
        .detach();
    }
}

impl Render for PinnedSnipView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let accent: Hsla = rgb(rf_win::accent::color()).into();
        let pct_label = match self.opacity_step {
            1 => "75%",
            2 => "50%",
            _ => "100%",
        };
        let bar_bg = hsla(0.0, 0.0, 0.08, 0.85);
        let btn_hover = hsla(0.0, 0.0, 1.0, 0.16);
        let text_col = hsla(0.0, 0.0, 1.0, 0.95);

        div()
            .id("snip-pin")
            .relative()
            .size_full()
            .track_focus(&self.focus)
            .overflow_hidden()
            .border_1()
            .border_color(accent)
            .bg(black())
            .on_hover(cx.listener(|this, on: &bool, _, cx| {
                this.hovered = *on;
                cx.notify();
            }))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key == "escape" {
                    this.close(window, cx);
                }
            }))
            .on_scroll(cx.listener(|this, ev: &ScrollWheelEvent, window, cx| {
                let dy = f32::from(ev.delta.pixel_delta(px(20.)).y);
                if dy.abs() > 0.01 {
                    this.scale_by(dy, window, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                    if ev.click_count >= 2 {
                        this.close(window, cx);
                    } else if this.hwnd != 0 {
                        rf_win::snip::place::drag_window(this.hwnd);
                    }
                }),
            )
            .child(img(self.image.clone()).size_full().object_fit(ObjectFit::Contain))
            .when(self.hovered, |d| {
                d.child(
                    h_flex()
                        .id("pin-controls")
                        .absolute()
                        .top(px(6.))
                        .right(px(6.))
                        .px(px(6.))
                        .h(px(28.))
                        .gap(px(4.))
                        .items_center()
                        .rounded(px(6.))
                        .bg(bar_bg)
                        .text_color(text_col)
                        .text_size(px(11.5))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .id("pin-opacity")
                                .px(px(6.))
                                .py(px(2.))
                                .rounded(px(4.))
                                .cursor_pointer()
                                .hover(move |s| s.bg(btn_hover))
                                .tooltip(|w, cx| gpui_kit::component::tooltip::Tooltip::new(t!("Opaklık")).build(w, cx))
                                .child(pct_label)
                                .on_click(cx.listener(|this, _, _, cx| this.cycle_opacity(cx))),
                        )
                        .child(
                            div()
                                .id("pin-copy")
                                .size(px(22.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(4.))
                                .cursor_pointer()
                                .hover(move |s| s.bg(btn_hover))
                                .tooltip(|w, cx| gpui_kit::component::tooltip::Tooltip::new(t!("Kopyala")).build(w, cx))
                                .child(Icon::new(L::Copy).size(px(13.)))
                                .on_click(cx.listener(|this, _, _, cx| this.copy(cx))),
                        )
                        .child(
                            div()
                                .id("pin-close")
                                .size(px(22.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(4.))
                                .cursor_pointer()
                                .hover(move |s| s.bg(btn_hover))
                                .tooltip(|w, cx| gpui_kit::component::tooltip::Tooltip::new(t!("Kapat")).build(w, cx))
                                .child(Icon::new(L::X).size(px(13.)))
                                .on_click(cx.listener(|this, _, window, cx| this.close(window, cx))),
                        ),
                )
            })
    }
}
