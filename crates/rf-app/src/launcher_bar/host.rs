//! Host lifecycle for the standalone top Launcher Bar process.
//!
//! Manages one frameless, always-on-top, non-activating GPUI popup window per selected monitor,
//! optional HyperGlass backdrop, pipe commands, fullscreen hiding, and top-edge auto-hide/smart-hide.
//! Never registers an AppBar or touches Windows' taskbar, desktop, hotkeys, or tray icons.

use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt;
use futures::channel::mpsc::UnboundedReceiver;
use gpui_kit::*;
use rf_win::dock::hit;
use rf_win::dock::island;
use rf_win::dock::layout::Rect;
use rf_win::dock::monitors::{self, Display};
use rf_win::dock::{DockSystem, SystemEvent};
use rf_win::glass::{GlassOptions, GlassState};
use rf_win::launcher_bar::{self, BarMetrics, BarPlacement, BarSlot, BarStyle, HideMode, LauncherItem, MonitorTarget};

use super::control::{self, Command};
use super::menu;
use super::view::LauncherBarView;
use crate::glass_watch::{Act, Machine};
use crate::settings::{AnimPref, DockMagnify, LauncherBarMonitors, Settings, ThemePref};

const SLIDE_FOR: Duration = Duration::from_millis(180);
const SLIDE_FRAME: Duration = Duration::from_millis(15);
const INSTANT_FLUSH: Duration = Duration::from_micros(500);
const POST_STARTUP_TRIM_DELAY: Duration = Duration::from_secs(4);
const IDLE_TRIM_POLL: Duration = Duration::from_secs(10);

/// Effective resource tier governing glass, animations, magnification, reflections, timers, and memory trimming.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResourceTier {
    Normal,
    Low,
    Ultra,
}

/// Pure tier classifier from settings and live runtime flags (Game Mode / Battery Low).
pub fn resource_tier_of(s: &Settings, live_low: bool, live_ultra: bool) -> ResourceTier {
    if s.ultra_resource_mode || live_ultra {
        ResourceTier::Ultra
    } else if s.low_resource_mode || live_low || s.launcher_bar_performance {
        ResourceTier::Low
    } else {
        ResourceTier::Normal
    }
}

/// Effective resource tier right now.
pub fn resource_tier(s: &Settings) -> ResourceTier {
    resource_tier_of(s, crate::settings::low_resource_mode(), crate::settings::ultra_resource_mode())
}

pub fn fullscreen_interval(tier: ResourceTier) -> Duration {
    match tier {
        ResourceTier::Normal => Duration::from_millis(500),
        ResourceTier::Low => Duration::from_millis(1200),
        ResourceTier::Ultra => Duration::from_millis(2000),
    }
}

pub fn autohide_interval(tier: ResourceTier, all_fullscreen: bool) -> Duration {
    if all_fullscreen {
        return Duration::from_millis(1000);
    }
    match tier {
        ResourceTier::Normal => Duration::from_millis(80),
        ResourceTier::Low => Duration::from_millis(140),
        ResourceTier::Ultra => Duration::from_millis(200),
    }
}

pub fn smart_cover_interval(tier: ResourceTier) -> Duration {
    match tier {
        ResourceTier::Normal => Duration::from_millis(400),
        ResourceTier::Low => Duration::from_millis(800),
        ResourceTier::Ultra => Duration::from_millis(1200),
    }
}

pub fn glass_poll_interval(all_settled: bool) -> Duration {
    if all_settled {
        Duration::from_millis(5000)
    } else {
        Duration::from_millis(200)
    }
}

pub fn trim_interval(tier: ResourceTier) -> Option<Duration> {
    match tier {
        ResourceTier::Ultra => Some(Duration::from_secs(20)),
        ResourceTier::Low => Some(Duration::from_secs(60)),
        ResourceTier::Normal => None,
    }
}

fn on_message_loop(cx: &mut App, f: impl FnOnce() + 'static) {
    cx.spawn(async move |_| f()).detach();
}

/// Releases unused working-set pages back to Windows off the UI thread.
pub(super) fn schedule_trim(cx: &mut App) {
    cx.background_executor().spawn(async { rf_win::memory::trim_working_set() }).detach();
}

fn schedule_post_startup_trim(cx: &mut App) {
    cx.spawn(async move |cx| {
        cx.background_executor().timer(POST_STARTUP_TRIM_DELAY).await;
        cx.background_executor().spawn(async { rf_win::memory::trim_working_set() }).await;
    })
    .detach();
}

/// Effective dark-mode boolean for the launcher bar.
pub fn is_dark(s: &Settings) -> bool {
    match s.theme {
        ThemePref::Dark | ThemePref::Black => true,
        ThemePref::Light => false,
        ThemePref::System => rf_win::accent::system_is_dark(),
    }
}

/// Effective magnification setting (forced off in Ultra Low / Game Mode / Performance mode).
pub fn effective_magnify(s: &Settings) -> DockMagnify {
    if resource_tier(s) == ResourceTier::Ultra || s.launcher_bar_performance {
        DockMagnify::Off
    } else {
        s.launcher_bar_magnify
    }
}

/// Effective reflection toggle (forced off in Ultra Low / Game Mode / Performance mode).
pub fn effective_reflection(s: &Settings) -> bool {
    if resource_tier(s) == ResourceTier::Ultra || s.launcher_bar_performance {
        false
    } else {
        s.launcher_bar_reflection
    }
}

/// True when only a single rest-size icon bitmap needs to be decoded and kept.
pub fn single_level_icons(s: &Settings) -> bool {
    effective_magnify(s) == DockMagnify::Off
}

/// Builds metrics from settings.
pub fn metrics_of(s: &Settings) -> BarMetrics {
    BarMetrics::new(f32::from(s.launcher_bar_icon_size), effective_reflection(s), s.launcher_bar_style.to_win())
}

/// True when the bar should draw without HyperGlass (Low/Ultra/solid/minimal/performance/unavailable/0% opacity).
pub fn plain_mode(s: &Settings) -> bool {
    resource_tier(s) != ResourceTier::Normal
        || s.launcher_bar_opaque
        || s.launcher_bar_style.to_win() == BarStyle::Minimal
        || s.launcher_bar_opacity == Some(0)
        || !crate::settings::glass_available()
}

/// True if animations should run for magnification and slide transitions.
pub fn animations_on(s: &Settings) -> bool {
    if resource_tier(s) != ResourceTier::Normal {
        return false;
    }
    match s.animations {
        AnimPref::On => true,
        AnimPref::Off => false,
        AnimPref::System => rf_win::sysparams::client_area_animation(),
    }
}

fn monitor_target(s: &Settings) -> MonitorTarget {
    match s.launcher_bar_monitors {
        LauncherBarMonitors::Primary => MonitorTarget::Primary,
        LauncherBarMonitors::All => MonitorTarget::All,
        LauncherBarMonitors::Specific => MonitorTarget::Specific(s.launcher_bar_monitor_name.clone()),
    }
}

/// One monitor's launcher bar window and runtime state.
struct BarWindow {
    name: String,
    display: Display,
    handle: WindowHandle<LauncherBarView>,
    hwnd: isize,
    placement: Option<BarPlacement>,
    glass_attached: bool,
    glass_machine: Machine,
    glass_shape: [f32; 4],
    glass_radius_px: f32,
    glass_dark: bool,
    fullscreen: bool,
    tucked: bool,
    sliding: bool,
    slide_gen: u32,
    slide_p: f32,
    edge_since: Option<Instant>,
    away_since: Instant,
    dragging: bool,
    last_cover_check: Option<Instant>,
    last_covered: bool,
}

impl BarWindow {
    fn hidden(&self) -> bool {
        self.fullscreen || (self.tucked && !self.sliding)
    }

    fn detach_glass(&mut self) {
        if self.glass_attached {
            rf_win::glass::detach(self.hwnd);
            self.glass_attached = false;
        }
        self.glass_machine = Machine::default();
    }

    fn sync_glass(&mut self, s: &Settings, shape: [f32; 4], dark: bool) {
        self.glass_shape = shape;
        self.glass_dark = dark;
        let scale = self.display.info.scale().max(0.1);
        let radius_px = f32::from(s.launcher_bar_corner_radius.min(32)) * scale;
        self.glass_radius_px = radius_px;
        let want_glass = !plain_mode(s) && s.launcher_bar_style.to_win() != BarStyle::Minimal;
        if !want_glass {
            self.detach_glass();
            return;
        }
        let adjusted_shape = if s.launcher_bar_style.to_win() == BarStyle::EdgeBar {
            [shape[0], shape[1] - radius_px, shape[2], shape[3] + radius_px]
        } else {
            shape
        };
        let opts = GlassOptions {
            dark,
            radius_px: Some(radius_px),
            cut_corners: true,
            shape: Some(adjusted_shape),
            shadow: None,
        };
        if !self.glass_attached {
            if rf_win::glass::attach_with(self.hwnd, opts) {
                self.glass_attached = true;
                self.glass_machine = Machine::default();
            } else {
                rf_win::glass::detach(self.hwnd);
                self.glass_machine.attach_failed(0);
            }
        } else {
            rf_win::glass::set_options(self.hwnd, opts);
        }
        if let Some(op) = s.launcher_bar_opacity {
            let mut fx = rf_win::glass::GlassEffects::default();
            fx.opacity = f32::from(op.min(100)) / 100.0;
            rf_win::glass::set_effects(self.hwnd, fx);
        } else {
            rf_win::glass::set_effects(self.hwnd, rf_win::glass::GlassEffects::default());
        }
    }

    fn glass_fallback(&self, s: &Settings) -> bool {
        plain_mode(s) || !self.glass_attached || self.glass_machine.fallback()
    }
}

struct Host {
    embedded: bool,
    bars: Vec<BarWindow>,
    items: Arc<Vec<LauncherItem>>,
    dark: bool,
    last_tier: ResourceTier,
    _system: Option<DockSystem>,
    fullscreen_watch: Option<Task<()>>,
    autohide_watch: Option<Task<()>>,
    glass_watch: Option<Task<()>>,
    idle_trim_watch: Option<Task<()>>,
    idle_dirty: bool,
    _ipc: Option<Task<()>>,
    _sys_watch: Option<Task<()>>,
}

impl Global for Host {}

fn host_mut(cx: &mut App) -> Option<&mut Host> {
    cx.try_global::<Host>().is_some().then(|| cx.global_mut::<Host>())
}

/// Window IDs owned by the Launcher Bar (monitor bars + menu/rename popups).
pub fn window_ids(cx: &App) -> Vec<WindowId> {
    let mut ids: Vec<WindowId> = cx
        .try_global::<Host>()
        .map(|h| h.bars.iter().map(|b| b.handle.window_id()).collect())
        .unwrap_or_default();
    ids.extend(menu::window_ids(cx));
    ids
}

/// Starts, updates, or stops the Launcher Bar when hosted inside the Dock process.
/// Never starts a second `DockSystem` and never calls `cx.quit()`.
pub fn on_dock_settings(cx: &mut App) {
    let want = cx.try_global::<Settings>().is_some_and(|s| s.launcher_bar_enabled);
    match (want, cx.has_global::<Host>()) {
        (true, false) => {
            // Stop any lingering standalone `--launcher-bar` process so there are never duplicate bars.
            std::thread::spawn(|| {
                let _ = rf_win::single_instance::send_to(control::APP, "stop");
            });
            let s = cx.global::<Settings>().clone();
            let dark = is_dark(&s);
            let tier = resource_tier(&s);
            cx.set_global(Host {
                embedded: true,
                bars: Vec::new(),
                items: Arc::new(Vec::new()),
                dark,
                last_tier: tier,
                _system: None,
                fullscreen_watch: None,
                autohide_watch: None,
                glass_watch: None,
                idle_trim_watch: None,
                idle_dirty: false,
                _ipc: None,
                _sys_watch: None,
            });
            reconcile_monitors(cx);
            sync_watches(cx);
            // Load launcher-bar.json off the Dock's UI thread.
            reload_items_all(cx);
        }
        (true, true) => apply_settings_now(cx),
        (false, true) => stop_embedded(cx),
        (false, false) => {}
    }
}

/// Stops an embedded Launcher Bar cleanly without quitting the host Dock process.
pub fn stop_embedded(cx: &mut App) {
    let is_embedded = cx.try_global::<Host>().is_some_and(|h| h.embedded);
    if !is_embedded {
        return;
    }
    shutdown(cx);
    if let Some(s) = cx.try_global::<Settings>() {
        if resource_tier(s) != ResourceTier::Normal {
            schedule_trim(cx);
        }
    }
}

pub fn on_system_layout_changed(cx: &mut App) {
    if cx.has_global::<Host>() {
        reconcile_monitors(cx);
    }
}

pub fn on_system_theme_changed(cx: &mut App) {
    if cx.has_global::<Host>() && cx.try_global::<Settings>().is_some_and(|s| s.theme == ThemePref::System) {
        apply_settings_now(cx);
    }
}

pub fn on_resource_mode_changed(cx: &mut App) {
    if !cx.has_global::<Host>() {
        return;
    }
    apply_settings_now(cx);
    if let Some(s) = cx.try_global::<Settings>() {
        if resource_tier(s) == ResourceTier::Ultra {
            schedule_trim(cx);
        }
    }
}

/// Pins a path asynchronously to `launcher-bar.json` and updates all bar windows.
pub fn pin_path_async(p: String, cx: &mut App) {
    cx.spawn(async move |cx| {
        let loaded = cx
            .background_executor()
            .spawn(async move {
                let path = menu::store_path()?;
                let mut file = launcher_bar::load(&path);
                if launcher_bar::contains_target(&file.items, &p) {
                    return None;
                }
                let entry = launcher_bar::entry_from_path(std::path::Path::new(&p))?;
                file.items.push(entry);
                launcher_bar::save(&path, &file).ok()?;
                Some(file.items)
            })
            .await;
        if let Some(items) = loaded {
            cx.update(|cx| set_items_all(items, cx));
        }
    })
    .detach();
}

pub fn run(messages: Option<UnboundedReceiver<String>>, cx: &mut App) {
    cx.on_app_quit(|cx| {
        shutdown(cx);
        futures::future::ready(())
    })
    .detach();

    let initial_items = Arc::new(
        menu::store_path()
            .map(|p| launcher_bar::load(&p).items)
            .unwrap_or_default(),
    );
    let s = cx.global::<Settings>().clone();
    rf_win::glass::set_look(s.hyperglass_look());
    let dark = is_dark(&s);
    let tier = resource_tier(&s);

    let (sys_tx, mut sys_rx) = futures::channel::mpsc::unbounded::<SystemEvent>();
    let system = match DockSystem::start(move |ev| {
        let _ = sys_tx.unbounded_send(ev);
    }) {
        Ok(sys) => Some(sys),
        Err(e) => {
            log::warn!("launcher-bar: system watcher failed to start: {e:#}");
            None
        }
    };

    cx.set_global(Host {
        embedded: false,
        bars: Vec::new(),
        items: initial_items,
        dark,
        last_tier: tier,
        _system: system,
        fullscreen_watch: None,
        autohide_watch: None,
        glass_watch: None,
        idle_trim_watch: None,
        idle_dirty: false,
        _ipc: None,
        _sys_watch: None,
    });

    reconcile_monitors(cx);
    sync_watches(cx);
    schedule_post_startup_trim(cx);

    // Watch system events (DPI, monitors, theme).
    let sys_task = cx.spawn(async move |cx| {
        while let Some(ev) = sys_rx.next().await {
            cx.update(|cx| match ev {
                SystemEvent::LayoutChanged => reconcile_monitors(cx),
                SystemEvent::ThemeChanged => {
                    let s = cx.global::<Settings>().clone();
                    if s.theme == ThemePref::System {
                        apply_settings_now(cx);
                    }
                }
                _ => {}
            });
        }
    });

    // Watch pipe commands from main FeatherFiles process.
    let ipc_task = messages.map(|mut rx| {
        cx.spawn(async move |cx| {
            while let Some(line) = rx.next().await {
                match control::parse_command(&line) {
                    Command::Stop => {
                        cx.update(|cx| {
                            shutdown(cx);
                            cx.quit();
                        });
                        break;
                    }
                    Command::Reload => {
                        let loaded = cx
                            .background_executor()
                            .spawn(async { Settings::load_followed() })
                            .await;
                        if let Some((s, file)) = loaded {
                            cx.update(|cx| {
                                Settings::follow_file(file);
                                s.apply_launcher_bar_effects();
                                cx.set_global(s);
                                crate::settings::apply_component_theme(cx);
                                apply_settings_now(cx);
                            });
                        }
                    }
                    Command::ReloadItems => {
                        let loaded = cx
                            .background_executor()
                            .spawn(async {
                                menu::store_path().map(|p| launcher_bar::load(&p).items).unwrap_or_default()
                            })
                            .await;
                        cx.update(|cx| set_items_all(loaded, cx));
                    }
                    Command::PinPath(p) => {
                        cx.update(|cx| pin_path_async(p, cx));
                    }
                    Command::Nothing => {}
                }
            }
        })
    });

    if let Some(h) = host_mut(cx) {
        h._sys_watch = Some(sys_task);
        h._ipc = ipc_task;
    }
}

fn shutdown(cx: &mut App) {
    menu::shutdown(cx);
    if !cx.has_global::<Host>() {
        return;
    }
    let mut host = cx.remove_global::<Host>();
    for bar in &mut host.bars {
        bar.detach_glass();
        let _ = bar.handle.update(cx, |v, w, cx| {
            v.release_images(cx);
            w.remove_window();
        });
    }
}

/// Reloads `launcher-bar.json` off the UI thread and updates every monitor window.
pub fn reload_items_all(cx: &mut App) {
    cx.spawn(async move |cx| {
        let items = cx
            .background_executor()
            .spawn(async {
                menu::store_path().map(|p| launcher_bar::load(&p).items).unwrap_or_default()
            })
            .await;
        cx.update(|cx| set_items_all(items, cx));
    })
    .detach();
}

pub fn set_items_all(items: Vec<LauncherItem>, cx: &mut App) {
    let items = Arc::new(items);
    let Some(h) = host_mut(cx) else { return };
    h.items = items.clone();
    h.idle_dirty = true;
    let handles: Vec<(String, WindowHandle<LauncherBarView>)> =
        h.bars.iter().map(|b| (b.name.clone(), b.handle)).collect();
    let s = cx.global::<Settings>().clone();
    for (name, handle) in handles {
        let items_clone = items.clone();
        let _ = handle.update(cx, |v, _, cx| {
            v.set_items(items_clone, &s, cx);
        });
        relayout_bar(&name, cx);
    }
}

/// Applies current `Settings` global across all open launcher bar windows.
pub fn apply_settings_now(cx: &mut App) {
    let s = cx.global::<Settings>().clone();
    rf_win::glass::set_look(s.hyperglass_look());
    let dark = is_dark(&s);
    let tier = resource_tier(&s);
    let entered_lower_tier = if let Some(h) = host_mut(cx) {
        h.dark = dark;
        h.idle_dirty = true;
        let was = h.last_tier;
        h.last_tier = tier;
        (was == ResourceTier::Normal && tier != ResourceTier::Normal)
            || (was != ResourceTier::Ultra && tier == ResourceTier::Ultra)
    } else {
        false
    };
    reconcile_monitors(cx);
    let names: Vec<String> = cx
        .try_global::<Host>()
        .map(|h| h.bars.iter().map(|b| b.name.clone()).collect())
        .unwrap_or_default();
    for name in names {
        relayout_bar(&name, cx);
    }
    sync_watches(cx);
    if entered_lower_tier {
        schedule_trim(cx);
    }
}

fn reconcile_monitors(cx: &mut App) {
    let s = cx.global::<Settings>().clone();
    let all_displays = monitors::displays();
    let wanted = launcher_bar::select_monitors(&all_displays, &monitor_target(&s));

    let Some(h) = host_mut(cx) else { return };
    // Close windows whose monitor is no longer selected.
    let mut keep = Vec::new();
    let mut to_close = Vec::new();
    for bar in std::mem::take(&mut h.bars) {
        if wanted.iter().any(|d| d.name == bar.name) {
            keep.push(bar);
        } else {
            to_close.push(bar);
        }
    }
    h.bars = keep;
    for mut bar in to_close {
        bar.detach_glass();
        let _ = bar.handle.update(cx, |v, w, cx| {
            v.release_images(cx);
            w.remove_window();
        });
    }

    // Update existing monitors or open new ones.
    for disp in wanted {
        if let Some(h) = host_mut(cx) {
            if let Some(existing) = h.bars.iter_mut().find(|b| b.name == disp.name) {
                existing.display = disp.clone();
                let name = existing.name.clone();
                relayout_bar(&name, cx);
                continue;
            }
        }
        open_bar_window(disp, cx);
    }
}

fn open_bar_window(disp: Display, cx: &mut App) {
    let s = cx.global::<Settings>().clone();
    let items = cx.try_global::<Host>().map(|h| h.items.clone()).unwrap_or_default();
    let dark = is_dark(&s);
    let metrics = metrics_of(&s);
    let slots = BarSlot::from_items(&items);
    let scale = disp.info.scale().max(0.1);
    let max_w = (disp.info.rect.width() as f32 / scale - 120.0).max(280.0);
    let (_, rest_w) = launcher_bar::rest_layout(&slots, &metrics, max_w);
    let magnify_on = effective_magnify(&s) != DockMagnify::Off;
    let placement = launcher_bar::bar_placement_for(&disp.info, rest_w, &metrics, s.launcher_bar_tooltips, magnify_on);

    let win_w = placement.window.width() as f32 / scale;
    let win_h = placement.window.height() as f32 / scale;
    let win_x = placement.window.left as f32 / scale;
    let win_y = placement.window.top as f32 / scale;

    let name = disp.name.clone();
    let view_name = name.clone();
    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(win_x), px(win_y)),
            size(px(win_w), px(win_h)),
        ))),
        titlebar: None,
        focus: false,
        show: false,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        inactive_frame_interval: None,
        ..Default::default()
    };

    let view_disp = disp.clone();
    let view_settings = s.clone();
    let Ok(handle) = cx.open_window(opts, move |_window, cx| {
        cx.new(|cx| LauncherBarView::new(view_name, items, view_disp, placement, &view_settings, dark, cx))
    }) else {
        log::warn!("launcher-bar: failed to create window for {name}");
        return;
    };

    let _ = handle.update(cx, |_, window, cx| {
        window.on_window_should_close(cx, |_, _| false);
    });
    let hwnd = handle.update(cx, |_, w, _| crate::look::window::hwnd_of(w)).unwrap_or(0);
    if hwnd == 0 {
        let _ = handle.update(cx, |_, w, _| w.remove_window());
        return;
    }

    let shape = glass_shape_from_logical(placement.glass_origin_logical, placement.glass_size_logical, scale);
    let mut bar = BarWindow {
        name: name.clone(),
        display: disp,
        handle,
        hwnd,
        placement: Some(placement),
        glass_attached: false,
        glass_machine: Machine::default(),
        glass_shape: shape,
        glass_radius_px: 0.0,
        glass_dark: dark,
        fullscreen: false,
        tucked: false,
        sliding: false,
        slide_gen: 0,
        slide_p: 0.0,
        edge_since: None,
        away_since: Instant::now(),
        dragging: false,
        last_cover_check: None,
        last_covered: false,
    };
    bar.sync_glass(&s, shape, dark);
    let fallback = bar.glass_fallback(&s);
    if let Some(h) = host_mut(cx) {
        h.bars.push(bar);
    }

    let _ = handle.update(cx, |v, _, cx| {
        v.set_fallback(fallback, dark, cx);
    });

    let win_rect = placement.window;
    let init_parts = hit::parts(
        shape,
        f32::from(s.launcher_bar_corner_radius.min(32)) * scale,
        &[],
        win_rect.width(),
        win_rect.height(),
    );
    on_message_loop(cx, move || {
        let _ = island::make_island(hwnd);
        island::place(hwnd, win_rect);
        hit::set_region(hwnd, &init_parts);
        island::set_visible(hwnd, true);
    });
}

fn glass_shape_from_logical(origin: [f32; 2], size: [f32; 2], scale: f32) -> [f32; 4] {
    [origin[0] * scale, origin[1] * scale, size[0] * scale, size[1] * scale]
}

fn relayout_bar(name: &str, cx: &mut App) {
    let s = cx.global::<Settings>().clone();
    let dark = is_dark(&s);
    let metrics = metrics_of(&s);
    let Some(h) = cx.try_global::<Host>() else { return };
    let items = h.items.clone();
    let Some(bar) = h.bars.iter().find(|b| b.name == name) else { return };
    let disp = bar.display.clone();
    let handle = bar.handle;
    let hwnd = bar.hwnd;
    let hidden = bar.hidden();

    let slots = BarSlot::from_items(&items);
    let scale = disp.info.scale().max(0.1);
    let max_w = (disp.info.rect.width() as f32 / scale - 120.0).max(280.0);
    let (_, rest_w) = launcher_bar::rest_layout(&slots, &metrics, max_w);
    let magnify_on = effective_magnify(&s) != DockMagnify::Off;
    let placement = launcher_bar::bar_placement_for(&disp.info, rest_w, &metrics, s.launcher_bar_tooltips, magnify_on);
    let shape = glass_shape_from_logical(placement.glass_origin_logical, placement.glass_size_logical, scale);

    let fallback = if let Some(h) = host_mut(cx) {
        if let Some(bar) = h.bars.iter_mut().find(|b| b.name == name) {
            bar.placement = Some(placement);
            bar.sync_glass(&s, shape, dark);
            bar.glass_fallback(&s)
        } else {
            return;
        }
    } else {
        return;
    };

    let _ = handle.update(cx, |v, _, cx| {
        v.update_layout(disp, placement, &s, dark, fallback, cx);
    });

    let win_rect = placement.window;
    let radius_px = f32::from(s.launcher_bar_corner_radius.min(32)) * scale;
    let parts = hit::parts(shape, radius_px, &[], win_rect.width(), win_rect.height());
    on_message_loop(cx, move || {
        island::place(hwnd, win_rect);
        hit::set_region(hwnd, &parts);
        island::set_visible(hwnd, !hidden);
    });
}

/// Called per magnification/hover frame by `LauncherBarView` to keep glass shape & window region synced.
pub fn update_frame(
    name: &str,
    glass_logical: [f32; 4],
    extra_rects_logical: &[[f32; 4]],
    cx: &mut App,
) {
    let s = cx.global::<Settings>().clone();
    let Some(h) = host_mut(cx) else { return };
    let Some(bar) = h.bars.iter_mut().find(|b| b.name == name) else { return };
    let Some(placement) = bar.placement else { return };
    let scale = bar.display.info.scale().max(0.1);
    let shape = [
        glass_logical[0] * scale,
        glass_logical[1] * scale,
        glass_logical[2] * scale,
        glass_logical[3] * scale,
    ];
    let adjusted = if s.launcher_bar_style.to_win() == BarStyle::EdgeBar {
        [shape[0], shape[1] - bar.glass_radius_px, shape[2], shape[3] + bar.glass_radius_px]
    } else {
        shape
    };
    if bar.glass_attached && shape != bar.glass_shape {
        bar.glass_shape = shape;
        rf_win::glass::set_options(
            bar.hwnd,
            GlassOptions {
                dark: bar.glass_dark,
                radius_px: Some(bar.glass_radius_px),
                cut_corners: true,
                shape: Some(adjusted),
                shadow: None,
            },
        );
    }
    let extra_px: Vec<[f32; 4]> = extra_rects_logical
        .iter()
        .map(|r| [r[0] * scale, r[1] * scale, r[2] * scale, r[3] * scale])
        .collect();
    let radius_px = if s.launcher_bar_style.to_win() == BarStyle::Minimal {
        0.0
    } else {
        f32::from(s.launcher_bar_corner_radius.min(32)) * scale
    };
    let parts = hit::parts(shape, radius_px, &extra_px, placement.window.width(), placement.window.height());
    let hwnd = bar.hwnd;
    on_message_loop(cx, move || {
        hit::set_region(hwnd, &parts);
    });
}

/// Called when an external or internal drag begins/ends on a bar so auto-hide waits.
pub fn set_dragging(name: &str, dragging: bool, cx: &mut App) {
    if let Some(h) = host_mut(cx) {
        if let Some(bar) = h.bars.iter_mut().find(|b| b.name == name) {
            bar.dragging = dragging;
            if !dragging {
                bar.away_since = Instant::now();
            }
        }
    }
}

/// Starts or stops background timers so there are zero idle timers when features are off.
fn sync_watches(cx: &mut App) {
    let s = cx.global::<Settings>().clone();
    let tier = resource_tier(&s);
    let want_fs = s.launcher_bar_hide_fullscreen;
    let want_ah = s.launcher_bar_autohide != LauncherBarHideMode_off();
    let want_glass = !plain_mode(&s);

    let (embedded, has_fs, has_ah, has_glass, has_trim) = match cx.try_global::<Host>() {
        Some(h) => (
            h.embedded,
            h.fullscreen_watch.is_some(),
            h.autohide_watch.is_some(),
            h.glass_watch.is_some(),
            h.idle_trim_watch.is_some(),
        ),
        None => return,
    };
    let want_trim = !embedded && trim_interval(tier).is_some();

    if want_fs && !has_fs {
        let task = cx.spawn(async move |cx| {
            loop {
                let wait = cx
                    .update(|cx| {
                        let s = cx.global::<Settings>();
                        fullscreen_interval(resource_tier(s))
                    });
                cx.background_executor().timer(wait).await;
                if !cx.update(fullscreen_step) {
                    break;
                }
            }
        });
        if let Some(h) = host_mut(cx) {
            h.fullscreen_watch = Some(task);
        }
    } else if !want_fs && has_fs {
        let mut to_show = Vec::new();
        if let Some(h) = host_mut(cx) {
            h.fullscreen_watch = None;
            for bar in &mut h.bars {
                if bar.fullscreen {
                    bar.fullscreen = false;
                    if !bar.hidden() {
                        to_show.push(bar.hwnd);
                    }
                }
            }
        }
        on_message_loop(cx, move || {
            for hwnd in to_show {
                island::set_visible(hwnd, true);
            }
        });
    }

    if want_ah && !has_ah {
        let now = Instant::now();
        if let Some(h) = host_mut(cx) {
            for bar in &mut h.bars {
                bar.away_since = now;
            }
        }
        let task = cx.spawn(async move |cx| {
            loop {
                let wait = cx.update(|cx| {
                    let s = cx.global::<Settings>();
                    let all_fs = cx
                        .try_global::<Host>()
                        .is_some_and(|h| !h.bars.is_empty() && h.bars.iter().all(|b| b.fullscreen));
                    autohide_interval(resource_tier(s), all_fs)
                });
                cx.background_executor().timer(wait).await;
                if !cx.update(autohide_step) {
                    break;
                }
            }
        });
        if let Some(h) = host_mut(cx) {
            h.autohide_watch = Some(task);
        }
    } else if !want_ah && has_ah {
        let mut to_show = Vec::new();
        if let Some(h) = host_mut(cx) {
            h.autohide_watch = None;
            for bar in &mut h.bars {
                if bar.tucked || bar.sliding {
                    bar.tucked = false;
                    bar.sliding = false;
                    bar.slide_p = 0.0;
                    bar.slide_gen = bar.slide_gen.wrapping_add(1);
                    if let Some(p) = bar.placement {
                        to_show.push((bar.hwnd, p.window, !bar.fullscreen));
                    }
                }
            }
        }
        on_message_loop(cx, move || {
            for (hwnd, r, vis) in to_show {
                island::place(hwnd, r);
                island::set_visible(hwnd, vis);
            }
        });
    }

    if want_glass && !has_glass {
        let task = cx.spawn(async move |cx| {
            loop {
                let wait = cx.update(|cx| {
                    let all_settled = cx.try_global::<Host>().is_some_and(|h| {
                        h.bars.iter().all(|b| {
                            !b.glass_attached
                                || matches!(b.glass_machine.phase, crate::glass_watch::Phase::Running)
                        })
                    });
                    glass_poll_interval(all_settled)
                });
                cx.background_executor().timer(wait).await;
                if !cx.update(glass_poll_step) {
                    break;
                }
            }
        });
        if let Some(h) = host_mut(cx) {
            h.glass_watch = Some(task);
        }
    } else if !want_glass && has_glass {
        if let Some(h) = host_mut(cx) {
            h.glass_watch = None;
        }
    }

    if want_trim && !has_trim {
        let task = cx.spawn(async move |cx| {
            let mut last_trim = Instant::now();
            let mut trimmed_while_idle = false;
            loop {
                cx.background_executor().timer(IDLE_TRIM_POLL).await;
                let action = cx.update(|cx| {
                    let s = cx.global::<Settings>();
                    let interval = trim_interval(resource_tier(s))?;
                    let busy = menu::is_busy(cx);
                    let h = host_mut(cx)?;
                    if h.embedded {
                        return None;
                    }
                    if h.idle_dirty {
                        h.idle_dirty = false;
                        trimmed_while_idle = false;
                    }
                    let sliding = h.bars.iter().any(|b| b.sliding || b.dragging);
                    if busy || sliding {
                        trimmed_while_idle = false;
                        return Some(false);
                    }
                    let due = !trimmed_while_idle && last_trim.elapsed() >= interval;
                    Some(due)
                });
                let Some(due) = action else { break };
                if due {
                    cx.background_executor().spawn(async { rf_win::memory::trim_working_set() }).await;
                    last_trim = Instant::now();
                    trimmed_while_idle = true;
                }
            }
        });
        if let Some(h) = host_mut(cx) {
            h.idle_trim_watch = Some(task);
        }
    } else if !want_trim && has_trim {
        if let Some(h) = host_mut(cx) {
            h.idle_trim_watch = None;
        }
    }
}

#[allow(non_snake_case)]
fn LauncherBarHideMode_off() -> crate::settings::LauncherBarHideMode {
    crate::settings::LauncherBarHideMode::Off
}

fn glass_poll_step(cx: &mut App) -> bool {
    let s = cx.global::<Settings>().clone();
    if plain_mode(&s) {
        return false;
    }
    let now_ms = {
        static START: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);
        START.elapsed().as_millis() as u64
    };
    let mut updates = Vec::new();
    let Some(h) = host_mut(cx) else { return false };
    for bar in &mut h.bars {
        if !bar.glass_attached {
            continue;
        }
        let before = bar.glass_machine.fallback();
        let st = rf_win::glass::state(bar.hwnd);
        match bar.glass_machine.observe(&st, now_ms) {
            Act::GiveUp(why) => {
                log::warn!("launcher-bar glass: {why}");
                bar.detach_glass();
            }
            Act::Retry => {
                if let Some(p) = bar.placement {
                    let scale = bar.display.info.scale().max(0.1);
                    let shape = glass_shape_from_logical(p.glass_origin_logical, p.glass_size_logical, scale);
                    bar.sync_glass(&s, shape, h.dark);
                }
            }
            Act::Nothing => {}
        }
        let after = bar.glass_fallback(&s);
        if before != after {
            updates.push((bar.handle, after, h.dark));
        }
        if matches!(st, GlassState::Running) {
            bar.glass_machine.phase = crate::glass_watch::Phase::Running;
        }
    }
    for (handle, fallback, dark) in updates {
        let _ = handle.update(cx, |v, _, cx| v.set_fallback(fallback, dark, cx));
    }
    true
}

fn fullscreen_step(cx: &mut App) -> bool {
    let s = cx.global::<Settings>().clone();
    if !s.launcher_bar_hide_fullscreen {
        return false;
    }
    let Some(h) = cx.try_global::<Host>() else { return false };
    let checks: Vec<(String, Rect, bool, isize)> = h
        .bars
        .iter()
        .map(|b| (b.name.clone(), b.display.info.rect, b.fullscreen, b.hwnd))
        .collect();
    let mut changed = Vec::new();
    for (name, rect, was_fs, hwnd) in checks {
        let is_fs = rf_win::dock::fullscreen::on_monitor(rect);
        if is_fs != was_fs {
            changed.push((name, hwnd, is_fs));
        }
    }
    if changed.is_empty() {
        return true;
    }
    let mut vis_ops = Vec::new();
    let (embedded, any_fs) = if let Some(h) = host_mut(cx) {
        for (name, hwnd, is_fs) in changed {
            if let Some(bar) = h.bars.iter_mut().find(|b| b.name == name) {
                bar.fullscreen = is_fs;
                if is_fs {
                    bar.sliding = false;
                    bar.slide_gen = bar.slide_gen.wrapping_add(1);
                }
                vis_ops.push((hwnd, !bar.hidden()));
            }
        }
        (h.embedded, h.bars.iter().any(|b| b.fullscreen))
    } else {
        return false;
    };
    let hiding_any = vis_ops.iter().any(|(_, v)| !*v);
    if hiding_any {
        menu::close_all(cx);
    }
    on_message_loop(cx, move || {
        for (hwnd, visible) in vis_ops {
            island::set_visible(hwnd, visible);
        }
    });
    if !embedded && s.game_mode_auto {
        let was = crate::settings::set_game_mode_active(any_fs);
        if was != any_fs {
            on_resource_mode_changed(cx);
        }
    }
    if hiding_any {
        schedule_trim(cx);
    }
    true
}

fn autohide_step(cx: &mut App) -> bool {
    let s = cx.global::<Settings>().clone();
    let mode = s.launcher_bar_autohide.to_win();
    if mode == HideMode::Off {
        return false;
    }
    let Some((cx_px, cy_px)) = rf_win::dock::panel::cursor() else { return true };
    let busy = menu::is_busy(cx);
    let hide_after = Duration::from_millis(u64::from(s.launcher_bar_autohide_delay) * 100);
    let reveal_after = Duration::from_millis(u64::from(s.launcher_bar_reveal_delay) * 10);
    let animate = animations_on(&s);
    let cover_every = smart_cover_interval(resource_tier(&s));
    let now = Instant::now();

    let mut slide_targets = Vec::new();
    let Some(h) = host_mut(cx) else { return false };
    for bar in &mut h.bars {
        if bar.fullscreen {
            continue;
        }
        let Some(p) = bar.placement else { continue };
        let r = bar.display.info.rect;
        let in_x = cx_px >= r.left && cx_px < r.right;
        // Strictly inside this monitor's top 2 px so stacked monitors never false-trigger.
        let at_edge_raw = in_x && cy_px >= r.top && cy_px <= r.top + 2;
        let near = in_x && cy_px >= r.top && cy_px <= p.glass.bottom + 20;
        let kept = busy || bar.dragging;

        bar.edge_since = if at_edge_raw {
            Some(bar.edge_since.unwrap_or(now))
        } else {
            None
        };
        let at_edge = bar.edge_since.is_some_and(|t| now.duration_since(t) >= reveal_after);
        if !bar.tucked && (near || kept) {
            bar.away_since = now;
        }
        let covered = if mode == HideMode::SmartHide {
            let need_check = if bar.tucked && !at_edge {
                bar.last_cover_check.is_none_or(|t| now.duration_since(t) >= cover_every)
            } else {
                true
            };
            if need_check {
                bar.last_covered = rf_win::dock::covered::window_over(&[p.glass]);
                bar.last_cover_check = Some(now);
            }
            bar.last_covered
        } else {
            true
        };
        if let Some(tuck) = launcher_bar::autohide_decision(
            mode,
            bar.tucked,
            at_edge,
            near,
            kept,
            covered,
            bar.away_since,
            now,
            hide_after,
        ) {
            bar.tucked = tuck;
            slide_targets.push((bar.name.clone(), tuck));
        }
    }

    for (name, tuck) in slide_targets {
        slide_bar(&name, tuck, animate, cx);
    }
    true
}

fn slide_bar(name: &str, down_tuck: bool, animate: bool, cx: &mut App) {
    let Some(h) = host_mut(cx) else { return };
    let Some(bar) = h.bars.iter_mut().find(|b| b.name == name) else { return };
    let Some(p) = bar.placement else { return };
    let hwnd = bar.hwnd;
    let screen = bar.display.info.rect;
    let win_rect = p.window;
    let fs = bar.fullscreen;
    if fs {
        return;
    }

    bar.slide_gen = bar.slide_gen.wrapping_add(1);
    let my_gen = bar.slide_gen;
    if !animate {
        bar.sliding = false;
        bar.slide_p = if down_tuck { 1.0 } else { 0.0 };
        let should_trim = down_tuck && resource_tier(cx.global::<Settings>()) != ResourceTier::Normal;
        on_message_loop(cx, move || {
            island::place(hwnd, win_rect);
            island::set_visible(hwnd, !down_tuck);
        });
        if should_trim {
            schedule_trim(cx);
        }
        return;
    }

    let from = if bar.sliding { bar.slide_p } else if down_tuck { 0.0 } else { 1.0 };
    bar.sliding = true;
    if !down_tuck {
        let dy = launcher_bar::slide_offset_top(screen, win_rect, from);
        on_message_loop(cx, move || {
            island::place(hwnd, Rect::new(win_rect.left, win_rect.top + dy, win_rect.right, win_rect.bottom + dy));
            island::set_visible(hwnd, true);
        });
    }

    let start_t = if down_tuck { from.sqrt() } else { 1.0 - from.sqrt() };
    let began = Instant::now() - SLIDE_FOR.mul_f32(start_t.clamp(0.0, 1.0));
    let name = name.to_string();
    cx.spawn(async move |cx| {
        loop {
            let waited = cx
                .background_spawn(async {
                    let at = Instant::now();
                    rf_win::dock::band_backdrop::wait_vsync();
                    at.elapsed()
                })
                .await;
            if waited < INSTANT_FLUSH {
                cx.background_executor().timer(SLIDE_FRAME).await;
            }
            let t = (began.elapsed().as_secs_f32() / SLIDE_FOR.as_secs_f32()).clamp(0.0, 1.0);
            let done = t >= 1.0;
            let p = if down_tuck {
                t * t
            } else {
                let u = 1.0 - t;
                u * u
            };
            let keep_going = cx.update(|cx| {
                let mut should_trim = false;
                let cont = {
                    let Some(h) = host_mut(cx) else { return false };
                    let Some(bar) = h.bars.iter_mut().find(|b| b.name == name) else { return false };
                    if bar.slide_gen != my_gen || bar.fullscreen {
                        return false;
                    }
                    bar.slide_p = p;
                    if done {
                        bar.sliding = false;
                        should_trim = down_tuck;
                    }
                    let dy = launcher_bar::slide_offset_top(screen, win_rect, p);
                    on_message_loop(cx, move || {
                        if done && down_tuck {
                            island::set_visible(hwnd, false);
                            island::place(hwnd, win_rect);
                        } else {
                            island::place(hwnd, Rect::new(win_rect.left, win_rect.top + dy, win_rect.right, win_rect.bottom + dy));
                        }
                    });
                    !done
                };
                if should_trim && resource_tier(cx.global::<Settings>()) != ResourceTier::Normal {
                    schedule_trim(cx);
                }
                cont
            });
            if !keep_going {
                break;
            }
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::rust_2021::test;

    #[test]
    fn resource_tier_classifies_modes_correctly() {
        let mut s = Settings::default();
        assert_eq!(resource_tier_of(&s, false, false), ResourceTier::Normal);
        assert_eq!(resource_tier_of(&s, true, false), ResourceTier::Low);
        assert_eq!(resource_tier_of(&s, false, true), ResourceTier::Ultra);
        assert_eq!(resource_tier_of(&s, true, true), ResourceTier::Ultra);

        s.launcher_bar_performance = true;
        assert_eq!(resource_tier_of(&s, false, false), ResourceTier::Low);
        assert_eq!(resource_tier_of(&s, false, true), ResourceTier::Ultra);

        s.launcher_bar_performance = false;
        s.low_resource_mode = true;
        assert_eq!(resource_tier_of(&s, false, false), ResourceTier::Low);

        s.ultra_resource_mode = true;
        assert_eq!(resource_tier_of(&s, false, false), ResourceTier::Ultra);
    }

    #[test]
    fn effective_features_scale_down_in_low_ultra_and_performance_modes() {
        let mut s = Settings::default();
        s.launcher_bar_magnify = DockMagnify::Full;
        s.launcher_bar_reflection = true;

        assert_eq!(effective_magnify(&s), DockMagnify::Full);
        assert!(effective_reflection(&s));
        assert!(!single_level_icons(&s));

        s.launcher_bar_performance = true;
        assert!(plain_mode(&s));
        assert!(!animations_on(&s));
        assert_eq!(effective_magnify(&s), DockMagnify::Off);
        assert!(!effective_reflection(&s));
        assert!(single_level_icons(&s));

        s.launcher_bar_performance = false;
        s.ultra_resource_mode = true;
        assert!(plain_mode(&s));
        assert!(!animations_on(&s));
        assert_eq!(effective_magnify(&s), DockMagnify::Off);
        assert!(!effective_reflection(&s));
        assert!(single_level_icons(&s));
    }

    #[test]
    fn adaptive_intervals_relax_in_low_and_ultra_tiers() {
        assert!(fullscreen_interval(ResourceTier::Normal) < fullscreen_interval(ResourceTier::Low));
        assert!(fullscreen_interval(ResourceTier::Low) < fullscreen_interval(ResourceTier::Ultra));

        assert!(autohide_interval(ResourceTier::Normal, false) < autohide_interval(ResourceTier::Low, false));
        assert!(autohide_interval(ResourceTier::Low, false) < autohide_interval(ResourceTier::Ultra, false));
        assert_eq!(autohide_interval(ResourceTier::Normal, true), Duration::from_millis(1000));

        assert!(smart_cover_interval(ResourceTier::Normal) < smart_cover_interval(ResourceTier::Low));
        assert!(smart_cover_interval(ResourceTier::Low) < smart_cover_interval(ResourceTier::Ultra));

        assert_eq!(glass_poll_interval(false), Duration::from_millis(200));
        assert_eq!(glass_poll_interval(true), Duration::from_millis(5000));

        assert_eq!(trim_interval(ResourceTier::Normal), None);
        assert_eq!(trim_interval(ResourceTier::Low), Some(Duration::from_secs(60)));
        assert_eq!(trim_interval(ResourceTier::Ultra), Some(Duration::from_secs(20)));
    }
}
