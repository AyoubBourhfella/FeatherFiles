//! Integrated media player state & inline renderer for the middle dock island.
//! Event-driven via Windows SMTC (`rf_win::sysstatus::media`): zero polling, zero extra window,
//! zero swap chain, and zero background thread when `dock_media_player` is off.

use std::sync::Arc;

use futures::StreamExt as _;
use futures::channel::mpsc::unbounded;
use gpui_kit::assets::IconName as L;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rf_win::sysstatus::media::{self, Artwork, Media, MediaSnapshot, Transport};

use super::host::{self, MonId};
use super::look::Palette;

/// Total horizontal space added inside the middle dock glass when media is active (dock units):
/// gap (8) + separator (1) + gap (8) + player content (206) = 223.
pub const MEDIA_SEP_GAP: f32 = 8.0;
pub const MEDIA_CONTENT_W: f32 = 206.0;
pub const MEDIA_INLINE_W: f32 = 2.0 * MEDIA_SEP_GAP + rf_win::dock::layout::SEPARATOR_WIDTH + MEDIA_CONTENT_W;

struct MediaState {
    media: Arc<Media>,
    snapshot: MediaSnapshot,
    cover_id: Option<u64>,
    cover: Option<Arc<RenderImage>>,
    _rx_task: Task<()>,
}

impl Global for MediaState {}

/// Width added inside the middle dock glass (0 when inactive, hidden, vertical, or in titles mode).
pub fn inline_width(active: bool, vertical: bool, titles: bool) -> f32 {
    if active && !vertical && !titles { MEDIA_INLINE_W } else { 0.0 }
}

/// Whether the inline player should currently be shown on `mon`.
pub(crate) fn extra_width_for(mon: MonId, vertical: bool, titles: bool, cx: &App) -> f32 {
    if !mon.is_home() || vertical || titles || host::any_fullscreen(cx) {
        return 0.0;
    }
    let active = cx
        .try_global::<MediaState>()
        .is_some_and(|st| st.snapshot.session.as_ref().is_some_and(|s| !s.title.is_empty()));
    inline_width(active, vertical, titles)
}

fn to_render_image(art: &Artwork) -> Option<Arc<RenderImage>> {
    let buf = image::RgbaImage::from_raw(art.size, art.size, art.bgra.clone())?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buf)])))
}

fn notify_middle(cx: &mut App) {
    let vertical = host::vertical(cx);
    let titles = super::thin::window_titles();
    let extra = extra_width_for(MonId::HOME, vertical, titles, cx);
    if let Some(mid) = host::middle_island_on(MonId::HOME, cx) {
        let _ = mid.update(cx, |m, cx| m.set_media_extra(extra, cx));
    }
}

/// Starts or stops the SMTC media listener according to `Settings::dock_media_player`.
pub(crate) fn on_settings(cx: &mut App) {
    let want = cx.try_global::<crate::settings::Settings>().is_some_and(|s| s.dock_media_player);
    match (want, cx.has_global::<MediaState>()) {
        (true, false) => start(cx),
        (false, true) => stop(cx),
        (true, true) => notify_middle(cx),
        _ => {}
    }
}

fn start(cx: &mut App) {
    if cx.has_global::<MediaState>() {
        return;
    }
    let (tx, mut rx) = unbounded::<MediaSnapshot>();
    let media = Arc::new(media::subscribe(move |snap| {
        let _ = tx.unbounded_send(snap.clone());
    }));
    let rx_task = cx.spawn(async move |cx| {
        while let Some(snap) = rx.next().await {
            let _ = cx.update(|cx| apply_snapshot(snap, cx));
        }
    });
    cx.set_global(MediaState {
        media,
        snapshot: MediaSnapshot::default(),
        cover_id: None,
        cover: None,
        _rx_task: rx_task,
    });
    notify_middle(cx);
}

fn stop(cx: &mut App) {
    if !cx.has_global::<MediaState>() {
        return;
    }
    // Removing `MediaState` drops `media`, stopping `rf-media` and removing SMTC handlers immediately.
    let _ = cx.remove_global::<MediaState>();
    notify_middle(cx);
}

fn apply_snapshot(snap: MediaSnapshot, cx: &mut App) {
    if !cx.has_global::<MediaState>() {
        return;
    }
    let changed = {
        let st = cx.global_mut::<MediaState>();
        let next_art_id = snap.session.as_ref().and_then(|s| s.artwork.as_ref().map(|a| a.id));
        let same_visible = st.snapshot.session.as_ref().map(|s| (&s.title, &s.artist, &s.app, s.playing))
            == snap.session.as_ref().map(|s| (&s.title, &s.artist, &s.app, s.playing))
            && st.snapshot.sources == snap.sources
            && st.cover_id == next_art_id;
        if same_visible {
            st.snapshot = snap;
            false
        } else {
            if next_art_id != st.cover_id {
                st.cover_id = next_art_id;
                st.cover = snap
                    .session
                    .as_ref()
                    .and_then(|s| s.artwork.as_deref())
                    .and_then(to_render_image);
            }
            st.snapshot = snap;
            true
        }
    };
    if changed {
        notify_middle(cx);
    }
}

fn send_transport(t: Transport, cx: &mut App) {
    if let Some(st) = cx.try_global::<MediaState>() {
        st.media.transport(t);
    }
}

fn cycle_source(cx: &mut App) {
    if let Some(st) = cx.try_global::<MediaState>() {
        st.media.next_source();
    }
}

/// Renders the integrated inline media section positioned inside the middle dock glass right next to the icons.
pub(crate) fn inline_element(left: f32, top: f32, height: Pixels, k: f32, sq_icon: f32, pal: Palette, cx: &App) -> Option<AnyElement> {
    let st = cx.try_global::<MediaState>()?;
    let sess = st.snapshot.session.as_ref()?;
    if sess.title.is_empty() {
        return None;
    }
    let cover = st.cover.clone();
    let can_switch = st.snapshot.sources > 1;
    let title = sess.title.clone();
    let subtitle = match (sess.artist.trim().is_empty(), sess.app.trim().is_empty()) {
        (false, false) => format!("{} · {}", sess.artist.trim(), sess.app.trim()),
        (false, true) => sess.artist.trim().to_string(),
        (true, false) => sess.app.trim().to_string(),
        (true, true) => String::new(),
    };
    let play_icon = if sess.playing { L::Pause } else { L::Play };
    let text = pal.text().hsla();
    let sub = pal.text_secondary().hsla();
    let hover = pal.hover_fill().hsla();
    let sep = pal.separator().hsla();
    let accent: Hsla = rgb(rf_win::accent::color()).into();
    let art_side = (34.0 * sq_icon * k).max(20.0);

    let art_el: AnyElement = match cover {
        Some(img) => gpui_kit::img(img).size(px(art_side)).rounded(px(7. * k)).flex_shrink_0().into_any_element(),
        None => div()
            .size(px(art_side))
            .rounded(px(7. * k))
            .flex_shrink_0()
            .bg(accent.opacity(0.2))
            .flex()
            .items_center()
            .justify_center()
            .child(Icon::new(L::Music).size(px(15. * sq_icon * k)).text_color(accent))
            .into_any_element(),
    };

    let btn = |id: &'static str, icon: L, t: Transport, primary: bool| {
        let side = (if primary { 26.0 } else { 22.0 } * sq_icon).max(18.0) * k;
        let glyph = (if primary { 13.0 } else { 11.5 } * sq_icon).max(10.0) * k;
        div()
            .id(id)
            .size(px(side))
            .rounded_full()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .when(primary, |d| d.bg(accent).hover(move |s| s.opacity(0.88)))
            .when(!primary, |d| d.hover(move |s| s.bg(hover)))
            .child(Icon::new(icon).size(px(glyph)).text_color(if primary { white() } else { text }))
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                cx.stop_propagation();
                send_transport(t, cx);
            })
            .on_click(|_, _, cx| cx.stop_propagation())
    };

    Some(
        h_flex()
            .id("dock-inline-media")
            .absolute()
            .left(px(left * k))
            .top(px(top * k))
            .w(px(MEDIA_INLINE_W * k))
            .h(height)
            .items_center()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .ml(px(MEDIA_SEP_GAP * k))
                    .mr(px(MEDIA_SEP_GAP * k))
                    .w(px(rf_win::dock::layout::SEPARATOR_WIDTH * k))
                    .h(px(36.0 * sq_icon * k))
                    .flex_shrink_0()
                    .bg(sep),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .pr(px(10.0 * k))
                    .gap(px(8.0 * k))
                    .items_center()
                    .child(art_el)
                    .child(
                        v_flex()
                            .id("dock-inline-media-info")
                            .flex_1()
                            .min_w_0()
                            .when(can_switch, |d| {
                                d.cursor_pointer().on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                    cycle_source(cx);
                                })
                            })
                            .child(div().text_size(px(11.5 * k)).line_height(px(14.0 * k)).font_weight(FontWeight::SEMIBOLD).text_color(text).truncate().child(title))
                            .when(!subtitle.is_empty(), |d| {
                                d.child(div().text_size(px(10.0 * k)).line_height(px(12.5 * k)).text_color(sub).truncate().child(subtitle))
                            }),
                    )
                    .child(
                        h_flex()
                            .gap(px(2.0 * k))
                            .items_center()
                            .flex_shrink_0()
                            .child(btn("dock-media-prev", L::SkipBack, Transport::Previous, false))
                            .child(btn("dock-media-toggle", play_icon, Transport::PlayPause, true))
                            .child(btn("dock-media-next", L::SkipForward, Transport::Next, false)),
                    ),
            )
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::{MEDIA_INLINE_W, inline_width};

    #[test]
    fn inline_width_is_zero_unless_horizontal_normal_and_active() {
        assert_eq!(inline_width(false, false, false), 0.0);
        assert_eq!(inline_width(true, true, false), 0.0);
        assert_eq!(inline_width(true, false, true), 0.0);
        assert_eq!(inline_width(true, false, false), MEDIA_INLINE_W);
    }
}
