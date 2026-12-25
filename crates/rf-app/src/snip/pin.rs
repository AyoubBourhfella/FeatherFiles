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

pub(crate) fn pin_logical_size(w: u32, h: u32, scale: f32, disp_w: f32, disp_h: f32) -> (f32, f32) {
    let s = scale.max(1.0);
    let lw = w.max(1) as f32 / s;
    let lh = h.max(1) as f32 / s;
    let max_w = (disp_w * 0.72).max(120.0);
    let max_h = (disp_h * 0.72).max(80.0);
    let fit = (max_w / lw).min(max_h / lh).min(1.0);
    ((lw * fit).clamp(120.0, max_w), (lh * fit).clamp(80.0, max_h))
}

pub(crate) fn opacity_for_step(step: u8) -> f32 {
    match step {
        1 => 0.75,
        2 => 0.50,
        _ => 1.0,
    }
}

/// Opens an always-on-top floating pin window showing `png`.
pub fn open(png: Arc<Vec<u8>>, cx: &mut App) {
    super::pin_begin();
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
        super::pin_end(cx);
        return;
    }
    cx.spawn(async move |cx| {
        let Ok(Some((w, h, img, png))) = rx.await else {
            cx.update(super::pin_end);
            return;
        };
        let hwnd = cx.update(|cx| {
            let monitors = rf_win::desktop::monitors::list();
            let scale = monitors
                .iter()
                .find(|m| m.primary)
                .or_else(|| monitors.first())
                .map_or(1.0_f32, |m| (m.dpi as f32 / 96.0).max(1.0));
            let (disp_w, disp_h) = cx.primary_display().map_or((1333.0_f32, 888.0_f32), |d| {
                let b = d.bounds();
                (f32::from(b.size.width), f32::from(b.size.height))
            });
            let (base_w, base_h) = pin_logical_size(w, h, scale, disp_w, disp_h);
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
                window_background: WindowBackgroundAppearance::Transparent,
                ..Default::default()
            };
            match cx.open_window(opts, move |window, cx| {
                cx.new(|cx| PinnedSnipView::new(base_w, base_h, img, png, window, cx))
            }) {
                Ok(h) => match h.update(cx, |_, window, _| crate::look::window::hwnd_of(window)) {
                    Ok(hwnd) => Some(hwnd),
                    Err(_) => {
                        super::pin_end(cx);
                        None
                    }
                },
                Err(e) => {
                    log::warn!("snip pin: could not open window: {e:#}");
                    super::pin_end(cx);
                    None
                }
            }
        });
        // Run SetWindowPos / SWP_FRAMECHANGED outside GPUI's AppCell borrow so Win32 messages cannot re-enter while AppCell is borrowed.
        if let Some(hwnd) = hwnd {
            rf_win::snip::place::prepare_pinned(hwnd);
        }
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
    drag_task: Option<Task<()>>,
}

impl Drop for PinnedSnipView {
    fn drop(&mut self) {
        if !self.closed {
            self.closed = true;
            super::PINNED.fetch_sub(1, Ordering::Relaxed);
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
        let view = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            if let Some(v) = view.upgrade() {
                v.update(cx, |this, cx| this.close(window, cx));
            }
            false
        });
        cx.on_release(|this: &mut Self, cx| {
            if !this.closed {
                this.closed = true;
                cx.drop_image(this.image.clone(), None);
                cx.defer(super::pin_end);
            }
        })
        .detach();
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
            drag_task: None,
        }
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.closed {
            self.closed = true;
            self.drag_task = None;
            let _ = window.drop_image(self.image.clone());
            window.remove_window();
            cx.defer(super::pin_end);
        }
    }

    fn start_drag(&mut self, cx: &mut Context<Self>) {
        let hwnd = self.hwnd;
        if hwnd == 0 || self.closed {
            return;
        }
        let Some((start_cur, start_win)) = rf_win::snip::place::cursor_and_window_pos(hwnd) else {
            return;
        };
        // Track cursor deltas via SetWindowPos without entering a modal WM_NCLBUTTONDOWN loop or fighting GPUI capture.
        self.drag_task = Some(cx.spawn(async move |this, cx| {
            let mut last = start_cur;
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(8)).await;
                if !rf_win::snip::place::left_button_down() {
                    break;
                }
                let Some(cur) = rf_win::snip::place::cursor_pos() else {
                    break;
                };
                if cur != last {
                    last = cur;
                    let (nx, ny) = rf_win::snip::place::dragged_origin(start_win, start_cur, cur);
                    if !rf_win::snip::place::move_window_to(hwnd, nx, ny) {
                        break;
                    }
                }
                if this.update(cx, |me, _| me.closed).unwrap_or(true) {
                    break;
                }
            }
            let _ = this.update(cx, |me, _| me.drag_task = None);
        }));
    }

    fn cycle_opacity(&mut self, cx: &mut Context<Self>) {
        self.opacity_step = (self.opacity_step + 1) % 3;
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
            .opacity(opacity_for_step(self.opacity_step))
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
                cx.listener(|this, _ev: &MouseDownEvent, _window, cx| {
                    this.start_drag(cx);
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

#[cfg(test)]
mod tests {
    use super::{opacity_for_step, pin_logical_size};

    #[test]
    fn pin_logical_size_scales_for_dpi_and_preserves_aspect_when_clamped() {
        assert_eq!(pin_logical_size(600, 400, 1.0, 1920.0, 1080.0), (600.0, 400.0));
        assert_eq!(pin_logical_size(600, 400, 1.5, 1920.0, 1080.0), (400.0, 266.66666));
        assert_eq!(pin_logical_size(600, 400, 2.0, 1920.0, 1080.0), (300.0, 200.0));

        let (cw, ch) = pin_logical_size(4000, 2000, 1.0, 1000.0, 1000.0);
        assert!((cw - 720.0).abs() < 0.01 && (ch - 360.0).abs() < 0.01, "got {cw}x{ch}");
    }

    #[test]
    fn opacity_cycles_between_full_three_quarters_and_half() {
        assert_eq!(opacity_for_step(0), 1.0);
        assert_eq!(opacity_for_step(1), 0.75);
        assert_eq!(opacity_for_step(2), 0.50);
    }
}
