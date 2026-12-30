//! View for one monitor's standalone top Launcher Bar.
//!
//! Renders icons top-aligned inside a floating glass pill / top-edge bar / minimal strip so hover
//! magnification grows smoothly downward into the window's bottom headroom with zero idle frames.
//! Supports: external file/shortcut/folder drag-and-drop with insertion indicator, drag-to-reorder,
//! `.url`/`.lnk` & custom icon loading off the UI thread, optional Nexus-style icon reflections,
//! hover tooltip pills, and right-click context menus.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use gpui_kit::assets::IconName as L;
use gpui_kit::component::{Icon, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rf_win::dock::iconpick;
use rf_win::dock::magnify::{self, Presence};
use rf_win::dock::monitors::Display;
use rf_win::launcher_bar::{self, BarMetrics, BarPlacement, BarSlot, BarStyle, LauncherItem};

use super::host;
use super::menu::{self, MenuTarget};
use crate::dock::icon_levels::LevelStore;
use crate::dock::icons::{self, IconCache};
use crate::settings::Settings;
use crate::t;

const DRAG_START_PX: f32 = 5.0;

pub struct LauncherBarView {
    mon_name: String,
    display: Display,
    placement: BarPlacement,
    items: Arc<Vec<LauncherItem>>,
    slots: Vec<BarSlot>,
    rest_spans: Vec<(f32, f32)>,
    rest_width: f32,
    metrics: BarMetrics,
    style: BarStyle,
    dark: bool,
    fallback: bool,
    plain: bool,
    opacity: Option<u8>,
    corner_radius: f32,
    show_tooltips: bool,
    show_reflection: bool,
    lock_icons: bool,
    animate: bool,
    mag_strength: magnify::Strength,
    single_level: bool,
    icon_scale: f32,
    icon_gen: u32,
    icons: IconCache,
    levels: LevelStore,
    reflections: HashMap<String, Arc<RenderImage>>,
    // Hover & magnification animation state (zero frames at rest).
    pointer_x: Option<f32>,
    hover_ix: Option<usize>,
    presence: Presence,
    animating: bool,
    t0: Instant,
    // Internal press / drag-to-reorder state.
    pressed_ix: Option<usize>,
    press_start_x: f32,
    dragging: Option<(usize, f32, usize)>, // (from_ix, cursor_x_in_pill, target_ix)
    swallow_click: bool,
    // External drag-and-drop insertion indicator slot index.
    ext_drop_slot: Option<usize>,
    // Last reported frame geometry to avoid redundant Win32 region/glass calls.
    last_glass: [f32; 4],
    last_extra: Vec<[f32; 4]>,
}

impl LauncherBarView {
    pub fn new(
        mon_name: String,
        items: Arc<Vec<LauncherItem>>,
        display: Display,
        placement: BarPlacement,
        s: &Settings,
        dark: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let metrics = host::metrics_of(s);
        let slots = BarSlot::from_items(&items);
        let (rest_spans, rest_width) =
            launcher_bar::rest_layout(&slots, &metrics, placement.max_glass_width_logical);
        let mut me = LauncherBarView {
            mon_name,
            display,
            placement,
            items,
            slots,
            rest_spans,
            rest_width,
            metrics,
            style: s.launcher_bar_style.to_win(),
            dark,
            fallback: host::plain_mode(s),
            plain: host::plain_mode(s),
            opacity: s.launcher_bar_opacity,
            corner_radius: f32::from(s.launcher_bar_corner_radius.min(32)),
            show_tooltips: s.launcher_bar_tooltips,
            show_reflection: host::effective_reflection(s),
            lock_icons: s.launcher_bar_lock_icons,
            animate: host::animations_on(s),
            mag_strength: host::effective_magnify(s).strength(),
            single_level: host::single_level_icons(s),
            icon_scale: 0.0,
            icon_gen: 0,
            icons: IconCache::default(),
            levels: LevelStore::default(),
            reflections: HashMap::new(),
            pointer_x: None,
            hover_ix: None,
            presence: Presence::new(if host::animations_on(s) { magnify::FADE_MS } else { 0 }),
            animating: false,
            t0: Instant::now(),
            pressed_ix: None,
            press_start_x: 0.0,
            dragging: None,
            swallow_click: false,
            ext_drop_slot: None,
            last_glass: [0.0; 4],
            last_extra: Vec::new(),
        };
        me.request_icons(cx);
        me
    }

    fn retire_images(images: Vec<Arc<RenderImage>>, cx: &mut Context<Self>) {
        if images.is_empty() {
            return;
        }
        cx.defer(move |cx| {
            for img in images {
                cx.drop_image(img, None);
            }
        });
    }

    /// Drops all cached icon and reflection textures from the GPU sprite atlas (called on window teardown).
    pub fn release_images(&mut self, cx: &mut Context<Self>) {
        let refls: Vec<Arc<RenderImage>> = self.reflections.drain().map(|(_, v)| v).collect();
        Self::retire_images(refls, cx);
        let empty = HashSet::new();
        let dropped = self.levels.prune(&empty, 0);
        crate::dock::icon_levels::retire(dropped, cx);
        self.icons.clear();
    }

    fn prune_caches(&mut self, cx: &mut Context<Self>) {
        let live: HashSet<String> = self
            .items
            .iter()
            .filter_map(Self::icon_cache_key)
            .collect();
        let mut dead_refls = Vec::new();
        self.reflections.retain(|k, img| {
            if live.contains(k) {
                true
            } else {
                dead_refls.push(img.clone());
                false
            }
        });
        Self::retire_images(dead_refls, cx);
        let dropped = self.levels.prune(&live, 0);
        crate::dock::icon_levels::retire(dropped, cx);
        self.icons.retain(|k| live.contains(k));
    }

    pub fn set_items(&mut self, items: Arc<Vec<LauncherItem>>, s: &Settings, cx: &mut Context<Self>) {
        self.items = items;
        self.metrics = host::metrics_of(s);
        self.slots = BarSlot::from_items(&self.items);
        let (spans, w) =
            launcher_bar::rest_layout(&self.slots, &self.metrics, self.placement.max_glass_width_logical);
        self.rest_spans = spans;
        self.rest_width = w;
        self.hover_ix = None;
        self.prune_caches(cx);
        self.request_icons(cx);
        cx.notify();
    }

    pub fn update_layout(
        &mut self,
        display: Display,
        placement: BarPlacement,
        s: &Settings,
        dark: bool,
        fallback: bool,
        cx: &mut Context<Self>,
    ) {
        let old_size = self.metrics.icon_size;
        let old_refl = self.show_reflection;
        let old_single = self.single_level;
        let new_refl = host::effective_reflection(s);
        let new_single = host::single_level_icons(s);
        let new_mag = host::effective_magnify(s).strength();
        self.display = display;
        self.placement = placement;
        self.metrics = host::metrics_of(s);
        self.style = s.launcher_bar_style.to_win();
        self.dark = dark;
        self.fallback = fallback;
        self.plain = host::plain_mode(s);
        self.opacity = s.launcher_bar_opacity;
        self.corner_radius = f32::from(s.launcher_bar_corner_radius.min(32));
        self.show_tooltips = s.launcher_bar_tooltips;
        self.show_reflection = new_refl;
        self.lock_icons = s.launcher_bar_lock_icons;
        self.animate = host::animations_on(s);
        self.presence.set_duration(if self.animate { magnify::FADE_MS } else { 0 });
        self.mag_strength = new_mag;
        self.single_level = new_single;
        if new_mag == magnify::Strength::Off {
            self.pointer_x = None;
            self.animating = false;
        }
        self.slots = BarSlot::from_items(&self.items);
        let (spans, w) =
            launcher_bar::rest_layout(&self.slots, &self.metrics, self.placement.max_glass_width_logical);
        self.rest_spans = spans;
        self.rest_width = w;

        if old_refl && !new_refl {
            let refls: Vec<Arc<RenderImage>> = self.reflections.drain().map(|(_, v)| v).collect();
            Self::retire_images(refls, cx);
        }
        if new_single && !old_single {
            let empty = HashSet::new();
            let dropped = self.levels.prune(&empty, 0);
            crate::dock::icon_levels::retire(dropped, cx);
        }

        let new_scale = self.display.info.scale().max(0.1);
        let need_reload = (new_scale - self.icon_scale).abs() > 0.01
            || (self.metrics.icon_size - old_size).abs() > 0.5
            || old_single != new_single
            || (!old_refl && new_refl);
        if need_reload {
            self.icon_gen = self.icon_gen.wrapping_add(1);
            self.icons.mark_stale();
            let refls: Vec<Arc<RenderImage>> = self.reflections.drain().map(|(_, v)| v).collect();
            Self::retire_images(refls, cx);
        }
        self.prune_caches(cx);
        self.request_icons(cx);
        cx.notify();
    }

    pub fn set_fallback(&mut self, fallback: bool, dark: bool, cx: &mut Context<Self>) {
        if self.fallback != fallback || self.dark != dark {
            self.fallback = fallback;
            self.dark = dark;
            cx.notify();
        }
    }

    fn icon_cache_key(item: &LauncherItem) -> Option<String> {
        match item {
            LauncherItem::Entry { target, custom_icon, .. } => {
                let custom = custom_icon.as_deref().unwrap_or("");
                Some(format!("{target}|{custom}"))
            }
            LauncherItem::Separator { .. } => None,
        }
    }

    fn request_icons(&mut self, cx: &mut Context<Self>) {
        let scale = self.display.info.scale().max(0.1);
        self.icon_scale = scale;
        let rest_px = (self.metrics.icon_size * scale).round().max(16.0) as u32;
        let single_level = self.single_level;
        let sizes = if single_level {
            vec![rest_px]
        } else {
            let peak_px = (self.metrics.icon_size * magnify::MAX_PEAK * scale).round().max(rest_px as f32) as u32;
            iconpick::level_sizes(rest_px, peak_px)
        };
        let icon_gen = self.icon_gen;
        let want_refl = self.show_reflection;
        let now = Instant::now();

        for item in self.items.iter() {
            let LauncherItem::Entry { target, custom_icon, .. } = item else { continue };
            let Some(key) = Self::icon_cache_key(item) else { continue };
            if !self.icons.start_loading(&key, now) {
                continue;
            }
            let target = target.clone();
            let custom_icon = custom_icon.clone();
            let sizes = sizes.clone();
            cx.spawn(async move |this, cx| {
                let loaded = cx
                    .background_executor()
                    .spawn(async move {
                        let max_px = sizes.iter().copied().max().unwrap_or(64);
                        if let Some(custom_path) = custom_icon.filter(|p| !p.trim().is_empty()) {
                            let img = crate::dock::start_button::load_custom_icon(&custom_path, max_px);
                            if let Some(img) = img {
                                // Also decode a small reflection bitmap if requested.
                                let refl = want_refl.then(|| {
                                    decode_custom_reflection(&custom_path, max_px)
                                }).flatten();
                                return Some((None, Some(img), refl));
                            }
                        }
                        let srcs = launcher_bar::icon_sources_for_target(std::path::Path::new(&target));
                        let levels_bgra = icons::load_levels(&srcs, &sizes)?;
                        let refl = if want_refl {
                            levels_bgra.last().map(launcher_bar::make_reflection)
                        } else {
                            None
                        };
                        Some((Some(levels_bgra), None, refl))
                    })
                    .await;

                let _ = this.update(cx, |me, cx| {
                    if me.icon_gen != icon_gen {
                        return;
                    }
                    match loaded {
                        Some((Some(bgra_levels), None, refl)) => {
                            if let Some(r) = refl.and_then(icons::to_image) {
                                if let Some(old_r) = me.reflections.insert(key.clone(), r) {
                                    Self::retire_images(vec![old_r], cx);
                                }
                            }
                            if single_level {
                                let img = bgra_levels.into_iter().next().and_then(icons::to_image);
                                me.icons.finish(&key, img, Instant::now());
                            } else if let Some(levels) = icons::to_levels(bgra_levels) {
                                let preview = levels.top().clone();
                                if let Some(old) = me.levels.insert(key.clone(), levels) {
                                    crate::dock::icon_levels::retire(vec![old], cx);
                                }
                                me.icons.finish(&key, Some(preview), Instant::now());
                            } else {
                                me.icons.finish(&key, None, Instant::now());
                            }
                        }
                        Some((None, Some(img), refl)) => {
                            if let Some(r) = refl.and_then(icons::to_image) {
                                if let Some(old_r) = me.reflections.insert(key.clone(), r) {
                                    Self::retire_images(vec![old_r], cx);
                                }
                            }
                            me.icons.finish(&key, Some(img), Instant::now());
                        }
                        _ => {
                            me.icons.finish(&key, None, Instant::now());
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
        }
    }

    fn now_ms(&self) -> u64 {
        self.t0.elapsed().as_millis() as u64
    }

    fn kick_animation(&mut self, cx: &mut Context<Self>) {
        if self.animating || !self.animate || self.mag_strength == magnify::Strength::Off {
            return;
        }
        self.animating = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(16)).await;
                let Ok(keep) = this.update(cx, |me, cx| {
                    let now = me.now_ms();
                    let settled = me.presence.settled(now);
                    cx.notify();
                    if settled {
                        me.animating = false;
                        false
                    } else {
                        true
                    }
                }) else {
                    break;
                };
                if !keep {
                    break;
                }
            }
        })
        .detach();
    }

    fn pointer_in_pill_x(&self, win_x: f32) -> f32 {
        win_x - self.placement.glass_origin_logical[0]
    }

    fn slot_at_x(&self, pill_x: f32) -> Option<usize> {
        self.rest_spans
            .iter()
            .position(|&(x, w)| pill_x >= x - 2.0 && pill_x <= x + w + 2.0)
    }

    fn insertion_index_for_x(&self, pill_x: f32) -> usize {
        for (i, &(x, w)) in self.rest_spans.iter().enumerate() {
            if pill_x < x + w * 0.5 {
                return i;
            }
        }
        self.items.len()
    }

    fn open_menu_for_slot(&self, ix: Option<usize>, win_x: f32, win_y: f32, cx: &mut App) {
        let scale = self.display.info.scale().max(0.1);
        let anchor_x = self.placement.window.left + (win_x * scale).round() as i32;
        let anchor_y = self.placement.window.top + (win_y * scale).round() as i32;
        let (target, args) = match ix.and_then(|i| self.items.get(i).map(|it| (i, it))) {
            Some((index, LauncherItem::Entry { name, target, args, custom_icon, .. })) => {
                let p = std::path::Path::new(target);
                let is_dir = p.is_dir();
                let ext = p.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase());
                let can_admin = !is_dir && matches!(ext.as_deref(), Some("exe" | "lnk" | "bat" | "cmd"));
                (
                    MenuTarget::Entry {
                        index,
                        name: name.clone(),
                        target: target.clone(),
                        has_custom_icon: custom_icon.as_ref().is_some_and(|c| !c.trim().is_empty()),
                        can_admin,
                    },
                    args.clone(),
                )
            }
            Some((index, LauncherItem::Separator { .. })) => (MenuTarget::Separator { index }, String::new()),
            None => (MenuTarget::Bar { lock_icons: self.lock_icons }, String::new()),
        };
        menu::open(
            target,
            args,
            anchor_x,
            anchor_y,
            self.display.info.work,
            scale,
            self.dark,
            self.plain,
            cx,
        );
    }

    fn handle_external_drop(&mut self, paths: Vec<PathBuf>, at_index: usize, cx: &mut Context<Self>) {
        self.ext_drop_slot = None;
        host::set_dragging(&self.mon_name, false, cx);
        if paths.is_empty() {
            cx.notify();
            return;
        }
        cx.spawn(async move |_, cx| {
            let changed = cx
                .background_executor()
                .spawn(async move {
                    let Some(store) = menu::store_path() else { return false };
                    let mut file = launcher_bar::load(&store);
                    let mut pos = at_index.min(file.items.len());
                    let mut added = false;
                    for path in paths {
                        let target_str = path.to_string_lossy().to_string();
                        if launcher_bar::contains_target(&file.items, &target_str) {
                            continue;
                        }
                        if let Some(entry) = launcher_bar::entry_from_path(&path) {
                            launcher_bar::insert_entry(&mut file.items, pos, entry);
                            pos += 1;
                            added = true;
                        }
                    }
                    if added {
                        if let Err(e) = launcher_bar::save(&store, &file) {
                            log::warn!("launcher-bar: cannot save {}: {e}", store.display());
                            return false;
                        }
                    }
                    added
                })
                .await;
            if changed {
                cx.update(host::reload_items_all);
            }
        })
        .detach();
        cx.notify();
    }

    fn pill_bg(&self) -> Hsla {
        if self.style == BarStyle::Minimal {
            return rgba(0x00000000).into();
        }
        if self.opacity == Some(0) {
            return rgba(0x00000000).into();
        }
        let rgb = if self.dark { 0x1C1C1E } else { 0xF5F5F7 };
        let alpha = if self.plain {
            self.opacity.map_or(0.95, |v| f32::from(v.min(100)) / 100.0)
        } else if self.fallback {
            self.opacity.map_or(if self.dark { 0.78 } else { 0.84 }, |v| f32::from(v.min(100)) / 100.0)
        } else {
            self.opacity.map_or(if self.dark { 0.22 } else { 0.34 }, |v| (f32::from(v.min(100)) / 100.0) * 0.45)
        };
        let mut c: Hsla = gpui_kit::rgb(rgb).into();
        c.a = alpha;
        c
    }

    fn pill_border(&self) -> Hsla {
        if self.style == BarStyle::Minimal || self.opacity == Some(0) {
            return rgba(0x00000000).into();
        }
        if self.dark { rgba(0xFFFFFF26).into() } else { rgba(0x0000001A).into() }
    }

    fn report_frame(&mut self, glass: [f32; 4], extra: Vec<[f32; 4]>, cx: &mut Context<Self>) {
        if glass != self.last_glass || extra != self.last_extra {
            self.last_glass = glass;
            self.last_extra = extra.clone();
            let name = self.mon_name.clone();
            cx.defer(move |cx| {
                host::update_frame(&name, glass, &extra, cx);
            });
        }
    }
}

fn decode_custom_reflection(path: &str, max_px: u32) -> Option<rf_win::thumbs::Bgra> {
    let bytes = std::fs::read(path).ok()?;
    let bgra_img = image::load_from_memory(&bytes).ok()?.thumbnail(max_px, max_px).to_rgba8();
    let (bw, bh) = (bgra_img.width(), bgra_img.height());
    let mut raw = bgra_img.into_raw();
    for p in raw.chunks_exact_mut(4) {
        p.swap(0, 2);
    }
    Some(launcher_bar::make_reflection(&rf_win::thumbs::Bgra { width: bw, height: bh, data: raw }))
}

impl Render for LauncherBarView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now_ms = self.now_ms();
        let presence = self.presence.value(now_ms);
        let [ox, oy] = self.placement.glass_origin_logical;
        let pill_h = self.metrics.pill_height();
        let dur = if self.animate { magnify::FADE_MS } else { 0 };
        self.presence.set_duration(dur);
        let px_ptr = self.pointer_x.unwrap_or(self.rest_width * 0.5);

        let frame = launcher_bar::magnified_frame(
            &self.slots,
            &self.rest_spans,
            self.rest_width,
            px_ptr,
            presence,
            self.mag_strength,
            self.placement.max_glass_width_logical,
            &self.metrics,
        );

        let glass_rect = [ox + frame.left, oy, frame.width, pill_h];
        let mut extra_rects: Vec<[f32; 4]> = Vec::new();

        // Compute tooltip rect if hovering an entry while tooltips are enabled.
        let tooltip_info: Option<(String, [f32; 4])> = if self.show_tooltips && self.dragging.is_none() {
            self.hover_ix.and_then(|ix| {
                let LauncherItem::Entry { name, .. } = self.items.get(ix)? else { return None };
                let &(sx, sw) = frame.spans.get(ix)?;
                let icon_bottom = oy + self.metrics.padding_y + sw;
                let tip_w = (name.chars().count() as f32 * 7.2 + 20.0).clamp(48.0, 220.0);
                let tip_h = 24.0;
                let center_x = ox + sx + sw * 0.5;
                let win_w = self.placement.window.width() as f32 / self.display.info.scale().max(0.1);
                let tip_x = (center_x - tip_w * 0.5).clamp(4.0, (win_w - tip_w - 4.0).max(4.0));
                let tip_y = icon_bottom + if self.show_reflection { 12.0 } else { 8.0 };
                Some((name.clone(), [tip_x, tip_y, tip_w, tip_h]))
            })
        } else {
            None
        };

        // Any magnified icon that sticks out below the pill must be in the hit region so it isn't clipped.
        for (ix, slot) in self.slots.iter().enumerate() {
            if *slot == BarSlot::Icon {
                if let Some(&(sx, sw)) = frame.spans.get(ix) {
                    let iy = oy + self.metrics.padding_y;
                    let ih = sw + if self.show_reflection { BarMetrics::REFLECTION_H } else { 0.0 };
                    if iy + ih > oy + pill_h {
                        extra_rects.push([ox + sx, iy, sw, ih]);
                    }
                }
            }
        }
        if let Some((_, tr)) = &tooltip_info {
            extra_rects.push(*tr);
        }
        self.report_frame(glass_rect, extra_rects, cx);

        let text_col: Hsla = if self.dark { rgba(0xFFFFFFEE).into() } else { rgba(0x141416EE).into() };
        let muted_col: Hsla = if self.dark { rgba(0xFFFFFF99).into() } else { rgba(0x00000077).into() };
        let sep_col: Hsla = if self.dark { rgba(0xFFFFFF30).into() } else { rgba(0x00000026).into() };
        let accent: Hsla = rgb(rf_win::accent::color()).into();
        let pill_bg = self.pill_bg();
        let pill_border = self.pill_border();
        let r = self.corner_radius;
        let is_edge = self.style == BarStyle::EdgeBar;
        let show_refl = self.show_reflection;

        let mut root = div()
            .id("lb-root")
            .relative()
            .size_full()
            .on_hover(cx.listener(move |me, over: &bool, _, cx| {
                if !*over && me.dragging.is_none() {
                    let had_hover = me.hover_ix.take().is_some();
                    if me.mag_strength != magnify::Strength::Off {
                        me.presence.set_duration(dur);
                        me.presence.leave(me.now_ms());
                        me.kick_animation(cx);
                        cx.notify();
                    } else if had_hover && me.show_tooltips {
                        cx.notify();
                    }
                }
            }))
            .on_mouse_move(cx.listener(move |me, ev: &MouseMoveEvent, _, cx| {
                let win_x = f32::from(ev.position.x);
                let pill_x = me.pointer_in_pill_x(win_x);
                if me.dragging.is_some() {
                    let next = me.insertion_index_for_x(pill_x).min(me.items.len().saturating_sub(1));
                    if let Some((_, _, target)) = me.dragging.as_mut() {
                        *target = next;
                    }
                    cx.notify();
                    return;
                }
                if let Some(p_ix) = me.pressed_ix {
                    if !me.lock_icons && (win_x - me.press_start_x).abs() > DRAG_START_PX {
                        me.dragging = Some((p_ix, win_x, p_ix));
                        host::set_dragging(&me.mon_name, true, cx);
                        cx.notify();
                        return;
                    }
                }
                let hovered = me.slot_at_x(pill_x);
                let hover_changed = hovered != me.hover_ix;
                if hover_changed {
                    me.hover_ix = hovered;
                }
                if me.mag_strength != magnify::Strength::Off {
                    if me.pointer_x.is_none() || (me.presence.settled(me.now_ms()) && presence < 0.01) {
                        me.presence.set_duration(dur);
                        me.presence.enter(me.now_ms());
                    }
                    me.pointer_x = Some(pill_x);
                    me.kick_animation(cx);
                    cx.notify();
                } else if hover_changed && me.show_tooltips {
                    cx.notify();
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|me, _, _, cx| {
                me.pressed_ix = None;
                if let Some((from, _, to)) = me.dragging.take() {
                    host::set_dragging(&me.mon_name, false, cx);
                    me.swallow_click = true;
                    if from != to {
                        cx.spawn(async move |_, cx| {
                            let changed = cx
                                .background_executor()
                                .spawn(async move {
                                    let Some(store) = menu::store_path() else { return false };
                                    let mut file = launcher_bar::load(&store);
                                    if launcher_bar::move_item(&mut file.items, from, to) {
                                        launcher_bar::save(&store, &file).is_ok()
                                    } else {
                                        false
                                    }
                                })
                                .await;
                            if changed {
                                cx.update(host::reload_items_all);
                            }
                        })
                        .detach();
                    }
                    cx.notify();
                }
            }))
            .on_drag_move::<ExternalPaths>(cx.listener(|me, ev: &DragMoveEvent<ExternalPaths>, _, cx| {
                if !ev.bounds.contains(&ev.event.position) {
                    if me.ext_drop_slot.take().is_some() {
                        host::set_dragging(&me.mon_name, false, cx);
                        cx.notify();
                    }
                    return;
                }
                let pill_x = me.pointer_in_pill_x(f32::from(ev.event.position.x));
                me.ext_drop_slot = Some(me.insertion_index_for_x(pill_x));
                host::set_dragging(&me.mon_name, true, cx);
                cx.notify();
            }))
            .on_drop(cx.listener(|me, paths: &ExternalPaths, _, cx| {
                let at = me.ext_drop_slot.unwrap_or(me.items.len());
                me.handle_external_drop(paths.paths().to_vec(), at, cx);
            }));

        // Pill background container.
        let mut pill = div()
            .id("lb-pill")
            .absolute()
            .left(px(glass_rect[0]))
            .top(px(glass_rect[1]))
            .w(px(glass_rect[2]))
            .h(px(glass_rect[3]))
            .bg(pill_bg)
            .border_1()
            .border_color(pill_border)
            .when(is_edge, |d| d.rounded_b(px(r)).rounded_t(px(0.)).border_t_0())
            .when(!is_edge, |d| d.rounded(px(r)))
            .on_mouse_up(MouseButton::Right, cx.listener(|me, ev: &MouseUpEvent, _, cx| {
                if me.dragging.is_some() {
                    me.dragging = None;
                    me.pressed_ix = None;
                    host::set_dragging(&me.mon_name, false, cx);
                    cx.notify();
                    return;
                }
                let wx = f32::from(ev.position.x);
                let wy = f32::from(ev.position.y);
                let slot = me.slot_at_x(me.pointer_in_pill_x(wx));
                me.open_menu_for_slot(slot, wx, wy, cx);
            }));

        // Empty state with friendly prompt + clickable `+` button.
        if self.items.is_empty() {
            let empty_row = h_flex()
                .size_full()
                .px(px(14.))
                .gap(px(10.))
                .items_center()
                .justify_between()
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(7.))
                        .items_center()
                        .child(Icon::new(L::Sparkles).size(px(14.)).text_color(muted_col).flex_shrink_0())
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(muted_col)
                                .truncate()
                                .child(t!("Uygulama, oyun veya klasör sürükleyin")),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .whitespace_nowrap()
                                .px(px(5.))
                                .py(px(1.))
                                .rounded_full()
                                .border_1()
                                .border_color(accent)
                                .text_size(px(9.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(accent)
                                .child(t!("Beta")),
                        ),
                )
                .child(
                    div()
                        .id("lb-empty-add")
                        .size(px(26.))
                        .rounded_full()
                        .bg(if self.dark { rgba(0xFFFFFF1C) } else { rgba(0x00000014) })
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .child(Icon::new(L::Plus).size(px(14.)).text_color(text_col))
                        .on_click(|_, _, cx| menu::pick_and_add_file(cx)),
                );
            pill = pill.child(empty_row);
            root = root.child(pill);
            return root;
        }

        root = root.child(pill);

        // Render items directly in root coords so magnified icons aren't clipped by pill bounds.
        let top_y = oy + self.metrics.padding_y;
        let drag_target = self.dragging.map(|(_, _, t)| t);
        let drag_from = self.dragging.map(|(f, _, _)| f);
        for (ix, item) in self.items.iter().enumerate() {
            let Some(&(sx, sw)) = frame.spans.get(ix) else { continue };
            let x = ox + sx;
            match item {
                LauncherItem::Separator { id } => {
                    let line_x = x + (sw - self.metrics.sep_w) * 0.5;
                    let sep_h = (self.metrics.icon_size * 0.62).max(18.0);
                    let sep_y = top_y + (self.metrics.icon_size - sep_h) * 0.5;
                    root = root.child(
                        div()
                            .id(SharedString::from(format!("lb-sep-{id}")))
                            .absolute()
                            .left(px(line_x))
                            .top(px(sep_y))
                            .w(px(self.metrics.sep_w))
                            .h(px(sep_h))
                            .bg(sep_col)
                            .on_mouse_down(MouseButton::Left, cx.listener(move |me, ev: &MouseDownEvent, _, _| {
                                me.pressed_ix = Some(ix);
                                me.press_start_x = f32::from(ev.position.x);
                            }))
                            .on_mouse_up(MouseButton::Right, cx.listener(move |me, ev: &MouseUpEvent, _, cx| {
                                me.open_menu_for_slot(Some(ix), f32::from(ev.position.x), f32::from(ev.position.y), cx);
                            })),
                    );
                }
                LauncherItem::Entry { id, name, target, args, run_as_admin, .. } => {
                    let key = Self::icon_cache_key(item).unwrap_or_default();
                    let drawn_px = sw * self.display.info.scale().max(0.1);
                    let icon_img = self
                        .levels
                        .get(&key)
                        .map(|lv| lv.pick(drawn_px).clone())
                        .or_else(|| self.icons.get(&key));
                    let refl_img = if show_refl { self.reflections.get(&key).cloned() } else { None };
                    let target_c = target.clone();
                    let args_c = args.clone();
                    let admin = *run_as_admin;
                    let initial = name.chars().next().unwrap_or('?').to_uppercase().to_string();
                    let pressed = self.pressed_ix == Some(ix);
                    let is_dragged = drag_from == Some(ix);
                    let draw_size = if pressed { sw * 0.90 } else { sw };
                    let draw_x = x + (sw - draw_size) * 0.5;
                    let draw_y = top_y + (sw - draw_size) * 0.5;

                    let mut slot_el = div()
                        .id(SharedString::from(format!("lb-item-{id}")))
                        .absolute()
                        .left(px(draw_x))
                        .top(px(draw_y))
                        .w(px(draw_size))
                        .h(px(draw_size))
                        .cursor_pointer()
                        .when(is_dragged, |d| d.opacity(0.6))
                        .on_mouse_down(MouseButton::Left, cx.listener(move |me, ev: &MouseDownEvent, _, cx| {
                            me.pressed_ix = Some(ix);
                            me.press_start_x = f32::from(ev.position.x);
                            cx.notify();
                        }))
                        .on_click(cx.listener(move |me, _, _, _| {
                            if std::mem::take(&mut me.swallow_click) {
                                return;
                            }
                            let t = target_c.clone();
                            let a = args_c.clone();
                            std::thread::spawn(move || {
                                if let Err(e) = launcher_bar::launch_entry(&t, &a, admin) {
                                    log::warn!("launcher-bar: launch failed for {t}: {e:#}");
                                }
                            });
                        }))
                        .on_mouse_up(MouseButton::Right, cx.listener(move |me, ev: &MouseUpEvent, _, cx| {
                            if me.dragging.is_some() {
                                return;
                            }
                            me.open_menu_for_slot(Some(ix), f32::from(ev.position.x), f32::from(ev.position.y), cx);
                        }));

                    if let Some(img_arc) = icon_img {
                        slot_el = slot_el.child(
                            img(img_arc)
                                .size(px(draw_size))
                                .object_fit(ObjectFit::Contain),
                        );
                    } else {
                        slot_el = slot_el.child(
                            div()
                                .size(px(draw_size))
                                .rounded(px(draw_size * 0.22))
                                .bg(if self.dark { rgba(0xFFFFFF22) } else { rgba(0x00000018) })
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(draw_size * 0.42))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(text_col)
                                .child(initial),
                        );
                    }
                    root = root.child(slot_el);

                    if let Some(refl) = refl_img {
                        let refl_h = (draw_size * 0.30).min(BarMetrics::REFLECTION_H + 4.0);
                        root = root.child(
                            img(refl)
                                .absolute()
                                .left(px(draw_x))
                                .top(px(draw_y + draw_size + 1.0))
                                .w(px(draw_size))
                                .h(px(refl_h))
                                .object_fit(ObjectFit::Fill),
                        );
                    }

                    if drag_target == Some(ix) && drag_from != Some(ix) {
                        root = root.child(
                            div()
                                .absolute()
                                .left(px(x - 3.0))
                                .top(px(top_y + 2.0))
                                .w(px(2.0))
                                .h(px(self.metrics.icon_size - 4.0))
                                .rounded_full()
                                .bg(accent),
                        );
                    }
                }
            }
        }

        // External drop insertion line.
        if let Some(drop_at) = self.ext_drop_slot {
            let ind_x = if let Some(&(sx, _)) = frame.spans.get(drop_at) {
                ox + sx - 4.0
            } else if let Some(&(sx, sw)) = frame.spans.last() {
                ox + sx + sw + 2.0
            } else {
                ox + self.metrics.padding_x
            };
            root = root.child(
                div()
                    .absolute()
                    .left(px(ind_x))
                    .top(px(top_y + 2.0))
                    .w(px(2.5))
                    .h(px(self.metrics.icon_size - 4.0))
                    .rounded_full()
                    .bg(accent),
            );
        }

        // Hover tooltip capsule inside bottom headroom.
        if let Some((label, tr)) = tooltip_info {
            let tip_bg: Hsla = if self.dark { rgba(0x1C1C1EE6).into() } else { rgba(0xF8F8FAEE).into() };
            let tip_border: Hsla = if self.dark { rgba(0xFFFFFF26).into() } else { rgba(0x00000018).into() };
            root = root.child(
                div()
                    .absolute()
                    .left(px(tr[0]))
                    .top(px(tr[1]))
                    .w(px(tr[2]))
                    .h(px(tr[3]))
                    .px(px(9.))
                    .rounded_full()
                    .bg(tip_bg)
                    .border_1()
                    .border_color(tip_border)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(11.5))
                    .text_color(text_col)
                    .truncate()
                    .child(label),
            );
        }

        root
    }
}
