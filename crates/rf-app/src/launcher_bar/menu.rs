//! Lightweight floating context menu, rename dialog, and STA file picker for the Launcher Bar.
//!
//! Opens below the clicked icon/point (clamped to the monitor work area) and holds `is_busy()` true
//! while open so auto-hide never tucks the bar during a menu interaction, rename, or file dialog.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName as L;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Icon, Sizable, h_flex, v_flex};
use gpui_kit::*;
use rf_win::dock::layout::Rect;
use rf_win::dock::panel as geo;
use rf_win::launcher_bar::LauncherItem;

use crate::glass_watch::{self, PopupGlass};
use crate::settings::{self, Settings};
use crate::t;

/// True while a Windows file/folder dialog is open on a background STA thread.
static PICKING: AtomicBool = AtomicBool::new(false);

const WATCH_EVERY: Duration = Duration::from_millis(60);
const MENU_W: f32 = 228.0;
const ROW_H: f32 = 30.0;
const DIV_H: f32 = 9.0;
const PAD_V: f32 = 6.0;
const RENAME_W: f32 = 290.0;
const RENAME_H: f32 = 112.0;

#[derive(Clone)]
pub enum MenuTarget {
    Entry {
        index: usize,
        name: String,
        target: String,
        has_custom_icon: bool,
        can_admin: bool,
    },
    Separator {
        index: usize,
    },
    Bar {
        lock_icons: bool,
    },
}

#[derive(Clone)]
enum MenuRow {
    Action {
        id: &'static str,
        icon: L,
        label: String,
        danger: bool,
        kind: ActionKind,
    },
    Divider,
}

#[derive(Clone)]
enum ActionKind {
    Launch { target: String, args: String, admin: bool },
    Reveal { target: String },
    Rename { index: usize, current: String },
    ChangeIcon { index: usize },
    ResetIcon { index: usize },
    AddSeparatorAfter { index: usize },
    Remove { index: usize },
    AddFile,
    AddFolder,
    AddSeparatorEnd,
    ToggleLock,
    OpenSettings,
}

#[derive(Default)]
struct MenuState {
    menu_win: Option<(WindowHandle<MenuView>, isize, WindowId)>,
    rename_win: Option<(WindowHandle<RenameView>, isize, WindowId)>,
    menu_open: bool,
    rename_open: bool,
    serial: u64,
    rect: Rect,
    opened_at: Option<Instant>,
    been_front: bool,
    mouse_was_down: bool,
    watcher: Option<Task<()>>,
}

impl Global for MenuState {}

fn state(cx: &mut App) -> &mut MenuState {
    if !cx.has_global::<MenuState>() {
        cx.set_global(MenuState::default());
    }
    cx.global_mut::<MenuState>()
}

/// True while the context menu, rename prompt, or a file picker is active.
pub fn is_busy(cx: &App) -> bool {
    if PICKING.load(Ordering::Relaxed) {
        return true;
    }
    cx.try_global::<MenuState>().is_some_and(|s| s.menu_open || s.rename_open)
}

/// Window IDs of any currently allocated menu or rename popups.
pub fn window_ids(cx: &App) -> Vec<WindowId> {
    let mut ids = Vec::new();
    if let Some(st) = cx.try_global::<MenuState>() {
        if let Some(m) = st.menu_win {
            ids.push(m.2);
        }
        if let Some(r) = st.rename_win {
            ids.push(r.2);
        }
    }
    ids
}

/// Closes any open menu or rename popup.
pub fn close_all(cx: &mut App) {
    close_menu(cx);
    close_rename(cx);
}

pub fn shutdown(cx: &mut App) {
    if !cx.has_global::<MenuState>() {
        return;
    }
    let st = cx.remove_global::<MenuState>();
    if let Some((h, _, _)) = st.menu_win {
        let _ = h.update(cx, |v, w, cx| {
            v.detach_glass(cx);
            w.remove_window();
        });
    }
    if let Some((h, _, _)) = st.rename_win {
        let _ = h.update(cx, |v, w, cx| {
            v.detach_glass(cx);
            w.remove_window();
        });
    }
}

/// Places a popup below `anchor_x, anchor_y`, clamped to `work`.
fn place_below(anchor_x: i32, anchor_y: i32, size_logical: (f32, f32), scale: f32, work: Rect) -> Rect {
    let w = (size_logical.0 * scale).round().max(1.0) as i32;
    let h = (size_logical.1 * scale).round().max(1.0) as i32;
    let left = (anchor_x - w / 2).clamp(work.left + 4, (work.right - w - 4).max(work.left + 4));
    let mut top = anchor_y + (6.0 * scale).round() as i32;
    if top + h > work.bottom - 4 {
        top = (work.bottom - h - 4).max(work.top + 4);
    }
    Rect::from_xywh(left, top, w, h)
}

fn build_rows(target: &MenuTarget, args: &str) -> Vec<MenuRow> {
    match target {
        MenuTarget::Entry { index, target: path, has_custom_icon, can_admin, .. } => {
            let mut rows = vec![MenuRow::Action {
                id: "launch",
                icon: L::Play,
                label: t!("Başlat").into(),
                danger: false,
                kind: ActionKind::Launch { target: path.clone(), args: args.to_string(), admin: false },
            }];
            if *can_admin {
                rows.push(MenuRow::Action {
                    id: "admin",
                    icon: L::ShieldCheck,
                    label: t!("Yönetici olarak çalıştır").into(),
                    danger: false,
                    kind: ActionKind::Launch { target: path.clone(), args: args.to_string(), admin: true },
                });
            }
            rows.push(MenuRow::Action {
                id: "reveal",
                icon: L::FolderOpen,
                label: t!("Dosya konumunu aç").into(),
                danger: false,
                kind: ActionKind::Reveal { target: path.clone() },
            });
            rows.push(MenuRow::Divider);
            let current_name = match target {
                MenuTarget::Entry { name, .. } => name.clone(),
                _ => String::new(),
            };
            rows.push(MenuRow::Action {
                id: "rename",
                icon: L::Pencil,
                label: t!("Yeniden adlandır…").into(),
                danger: false,
                kind: ActionKind::Rename { index: *index, current: current_name },
            });
            rows.push(MenuRow::Action {
                id: "icon",
                icon: L::Image,
                label: t!("Simgeyi değiştir…").into(),
                danger: false,
                kind: ActionKind::ChangeIcon { index: *index },
            });
            if *has_custom_icon {
                rows.push(MenuRow::Action {
                    id: "reset-icon",
                    icon: L::RotateCcw,
                    label: t!("Varsayılan simgeye dön").into(),
                    danger: false,
                    kind: ActionKind::ResetIcon { index: *index },
                });
            }
            rows.push(MenuRow::Action {
                id: "sep-after",
                icon: L::Columns2,
                label: t!("Sonrasına ayırıcı ekle").into(),
                danger: false,
                kind: ActionKind::AddSeparatorAfter { index: *index },
            });
            rows.push(MenuRow::Divider);
            rows.push(MenuRow::Action {
                id: "remove",
                icon: L::Trash,
                label: t!("Çubuktan kaldır").into(),
                danger: true,
                kind: ActionKind::Remove { index: *index },
            });
            rows
        }
        MenuTarget::Separator { index } => vec![MenuRow::Action {
            id: "remove-sep",
            icon: L::Trash,
            label: t!("Ayırıcıyı kaldır").into(),
            danger: true,
            kind: ActionKind::Remove { index: *index },
        }],
        MenuTarget::Bar { lock_icons } => vec![
            MenuRow::Action {
                id: "add-file",
                icon: L::Plus,
                label: t!("Uygulama veya kısayol ekle…").into(),
                danger: false,
                kind: ActionKind::AddFile,
            },
            MenuRow::Action {
                id: "add-folder",
                icon: L::FolderPlus,
                label: t!("Klasör ekle…").into(),
                danger: false,
                kind: ActionKind::AddFolder,
            },
            MenuRow::Action {
                id: "add-sep",
                icon: L::Columns2,
                label: t!("Ayırıcı ekle").into(),
                danger: false,
                kind: ActionKind::AddSeparatorEnd,
            },
            MenuRow::Divider,
            MenuRow::Action {
                id: "lock",
                icon: if *lock_icons { L::LockOpen } else { L::Lock },
                label: if *lock_icons { t!("Simge kilidini aç").into() } else { t!("Simge sırasını kilitle").into() },
                danger: false,
                kind: ActionKind::ToggleLock,
            },
            MenuRow::Action {
                id: "settings",
                icon: L::Settings,
                label: t!("Başlatıcı Çubuğu ayarları (Beta)…").into(),
                danger: false,
                kind: ActionKind::OpenSettings,
            },
        ],
    }
}

fn menu_height(rows: &[MenuRow]) -> f32 {
    let inner: f32 = rows
        .iter()
        .map(|r| match r {
            MenuRow::Action { .. } => ROW_H,
            MenuRow::Divider => DIV_H,
        })
        .sum();
    // Include 2 px for top + bottom `.border_1()` so the last row is never clipped.
    inner + PAD_V * 2.0 + 2.0
}

/// Opens the context menu below `(anchor_x, anchor_y)` (device px) on the given monitor work area.
pub fn open(
    target: MenuTarget,
    args: String,
    anchor_x: i32,
    anchor_y: i32,
    work: Rect,
    scale: f32,
    dark: bool,
    plain: bool,
    cx: &mut App,
) {
    close_rename(cx);
    let rows = build_rows(&target, &args);
    let h = menu_height(&rows);
    let rect = place_below(anchor_x, anchor_y, (MENU_W, h), scale, work);

    let (handle, hwnd) = if let Some((h, hw, _)) = cx.try_global::<MenuState>().and_then(|s| s.menu_win) {
        (h, hw)
    } else {
        let opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px((rect.left as f32) / scale), px((rect.top as f32) / scale)),
                size(px(MENU_W), px(h)),
            ))),
            titlebar: None,
            focus: true,
            show: false,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            inactive_frame_interval: None,
            ..Default::default()
        };
        let Ok(handle) = cx.open_window(opts, move |window, cx| cx.new(|cx| MenuView::new(dark, plain, window, cx))) else {
            log::warn!("launcher-bar: failed to open menu window");
            return;
        };
        let _ = handle.update(cx, |_, window, cx| {
            window.on_window_should_close(cx, |_, cx| {
                cx.defer(close_menu);
                false
            });
        });
        let hwnd = handle.update(cx, |_, w, _| crate::look::window::hwnd_of(w)).unwrap_or(0);
        if hwnd == 0 {
            return;
        }
        state(cx).menu_win = Some((handle, hwnd, handle.window_id()));
        (handle, hwnd)
    };

    let _ = handle.update(cx, |v, window, cx| {
        v.rows = rows.clone();
        v.dark = dark;
        v.plain = plain;
        v.anchor = (anchor_x, anchor_y, work, scale);
        v.ensure_glass(hwnd, dark, plain, window, cx);
        window.focus(&v.focus, cx);
        cx.notify();
    });

    let serial = {
        let st = state(cx);
        st.serial = st.serial.wrapping_add(1);
        st.menu_open = true;
        st.rect = rect;
        st.opened_at = Some(Instant::now());
        st.been_front = false;
        st.mouse_was_down = geo::any_button_down();
        st.serial
    };

    cx.spawn(async move |cx| {
        rf_win::window::set_dark_mode(hwnd, dark);
        geo::show_at(hwnd, rect);
        rf_win::window::bring_to_front_quietly(hwnd);
        cx.update(|cx| start_watcher(serial, hwnd, rect, false, cx));
    })
    .detach();
}

fn close_menu(cx: &mut App) {
    let Some(st) = cx.try_global::<MenuState>() else { return };
    if !st.menu_open {
        return;
    }
    let destroy = cx
        .try_global::<Settings>()
        .is_some_and(|s| super::host::resource_tier(s) != super::host::ResourceTier::Normal);
    let hwnd = st.menu_win.map(|m| m.1).unwrap_or(0);
    let handle = st.menu_win.map(|m| m.0);
    let st = state(cx);
    st.menu_open = false;
    st.serial = st.serial.wrapping_add(1);
    st.watcher = None;
    if destroy {
        st.menu_win = None;
    }
    // Always defer window updates/removal: close_menu() can be called from inside MenuView's own
    // on_click/on_key_down handler where GPUI holds a mutable borrow of the window.
    cx.defer(move |cx| {
        if destroy {
            let removed = handle.is_some_and(|h| {
                h.update(cx, |v, w, cx| {
                    v.detach_glass(cx);
                    w.remove_window();
                })
                .is_ok()
            });
            if !removed && hwnd != 0 {
                cx.spawn(async move |_| {
                    geo::hide(hwnd);
                })
                .detach();
            }
            super::host::schedule_trim(cx);
        } else {
            if let Some(h) = handle {
                let _ = h.update(cx, |v, _, cx| v.detach_glass(cx));
            }
            if hwnd != 0 {
                cx.spawn(async move |_| {
                    geo::hide(hwnd);
                })
                .detach();
            }
        }
    });
}

fn open_rename(index: usize, current: String, anchor_x: i32, anchor_y: i32, work: Rect, scale: f32, dark: bool, plain: bool, cx: &mut App) {
    close_menu(cx);
    let rect = place_below(anchor_x, anchor_y, (RENAME_W, RENAME_H), scale, work);
    let (handle, hwnd) = if let Some((h, hw, _)) = cx.try_global::<MenuState>().and_then(|s| s.rename_win) {
        (h, hw)
    } else {
        let opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px((rect.left as f32) / scale), px((rect.top as f32) / scale)),
                size(px(RENAME_W), px(RENAME_H)),
            ))),
            titlebar: None,
            focus: true,
            show: false,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            inactive_frame_interval: None,
            ..Default::default()
        };
        let Ok(handle) = cx.open_window(opts, move |window, cx| cx.new(|cx| RenameView::new(dark, plain, window, cx))) else {
            return;
        };
        let _ = handle.update(cx, |_, window, cx| {
            window.on_window_should_close(cx, |_, cx| {
                cx.defer(close_rename);
                false
            });
        });
        let hwnd = handle.update(cx, |_, w, _| crate::look::window::hwnd_of(w)).unwrap_or(0);
        if hwnd == 0 {
            return;
        }
        state(cx).rename_win = Some((handle, hwnd, handle.window_id()));
        (handle, hwnd)
    };

    let _ = handle.update(cx, |v, window, cx| {
        v.index = index;
        v.dark = dark;
        v.plain = plain;
        v.input.update(cx, |input, cx| {
            input.set_value(current.clone(), window, cx);
            input.select_all(window, cx);
        });
        v.ensure_glass(hwnd, dark, plain, window, cx);
        window.focus(&v.input.focus_handle(cx), cx);
        cx.notify();
    });

    let serial = {
        let st = state(cx);
        st.serial = st.serial.wrapping_add(1);
        st.rename_open = true;
        st.rect = rect;
        st.opened_at = Some(Instant::now());
        st.been_front = false;
        st.mouse_was_down = geo::any_button_down();
        st.serial
    };

    cx.spawn(async move |cx| {
        rf_win::window::set_dark_mode(hwnd, dark);
        geo::show_at(hwnd, rect);
        rf_win::window::bring_to_front_quietly(hwnd);
        cx.update(|cx| start_watcher(serial, hwnd, rect, true, cx));
    })
    .detach();
}

fn close_rename(cx: &mut App) {
    let Some(st) = cx.try_global::<MenuState>() else { return };
    if !st.rename_open {
        return;
    }
    let hwnd = st.rename_win.map(|m| m.1).unwrap_or(0);
    let handle = st.rename_win.map(|m| m.0);
    let should_trim = cx
        .try_global::<Settings>()
        .is_some_and(|s| super::host::resource_tier(s) != super::host::ResourceTier::Normal);
    let st = state(cx);
    st.rename_open = false;
    st.rename_win = None;
    st.serial = st.serial.wrapping_add(1);
    st.watcher = None;
    // Defer removal so closing from RenameView's own on_click/InputEvent never fails on an active borrow.
    cx.defer(move |cx| {
        let removed = handle.is_some_and(|h| {
            h.update(cx, |v, w, cx| {
                v.detach_glass(cx);
                w.remove_window();
            })
            .is_ok()
        });
        if !removed && hwnd != 0 {
            cx.spawn(async move |_| {
                geo::hide(hwnd);
            })
            .detach();
        }
        if should_trim {
            super::host::schedule_trim(cx);
        }
    });
}

/// Pure dismissal check: always close on an outside click; on lost foreground, keep the popup open
/// if it never obtained foreground while the pointer is actively inside its bounds (e.g. elevated
/// window refusing to yield focus).
fn should_dismiss(outside: bool, lost_fg: bool, been_front: bool, cursor_inside: bool) -> bool {
    outside || (lost_fg && (been_front || !cursor_inside))
}

fn start_watcher(serial: u64, hwnd: isize, rect: Rect, is_rename: bool, cx: &mut App) {
    let task = cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(WATCH_EVERY).await;
            let keep = cx.update(|cx| {
                let Some(st) = cx.try_global::<MenuState>() else { return false };
                if st.serial != serial {
                    return false;
                }
                let open = if is_rename { st.rename_open } else { st.menu_open };
                if !open {
                    return false;
                }
                let front = rf_win::dock::foreground_root();
                let elapsed = st.opened_at.map_or(0, |t| t.elapsed().as_millis() as u64);
                let been_front = st.been_front || front == hwnd;
                let down = geo::any_button_down();
                let cursor = geo::cursor().unwrap_or((0, 0));
                let cursor_inside = rect.contains(cursor.0, cursor.1);
                let outside = geo::outside_click(st.mouse_was_down, down, cursor, rect, Rect::new(0, 0, 0, 0));
                let lost = geo::lost_foreground(hwnd, front, been_front, elapsed);
                let st_mut = state(cx);
                st_mut.been_front = been_front;
                st_mut.mouse_was_down = down;
                if should_dismiss(outside, lost, been_front, cursor_inside) {
                    if is_rename {
                        close_rename(cx);
                    } else {
                        close_menu(cx);
                    }
                    return false;
                }
                true
            });
            if !keep {
                break;
            }
        }
    });
    state(cx).watcher = Some(task);
}

// ---------------------------------------------------------------- item mutation helpers

pub fn store_path() -> Option<std::path::PathBuf> {
    crate::settings::app_dir().map(|d| d.join(rf_win::launcher_bar::FILE))
}

fn mutate_items(cx: &mut App, f: impl FnOnce(&mut Vec<LauncherItem>) -> bool + Send + 'static) {
    cx.spawn(async move |cx| {
        let changed = cx
            .background_executor()
            .spawn(async move {
                let Some(path) = store_path() else { return false };
                let mut file = rf_win::launcher_bar::load(&path);
                if f(&mut file.items) {
                    if let Err(e) = rf_win::launcher_bar::save(&path, &file) {
                        log::warn!("launcher-bar: cannot save {}: {e}", path.display());
                        return false;
                    }
                    true
                } else {
                    false
                }
            })
            .await;
        if changed {
            cx.update(super::host::reload_items_all);
        }
    })
    .detach();
}

pub fn pick_and_add_file(cx: &mut App) {
    if PICKING.swap(true, Ordering::AcqRel) {
        return;
    }
    cx.spawn(async move |cx| {
        let picked = cx
            .background_executor()
            .spawn(async move {
                let title = t!("Uygulama veya kısayol ekle");
                let filters = [
                    (t!("Uygulamalar ve kısayollar"), "*.exe;*.lnk;*.url"),
                    (t!("Tüm dosyalar"), "*.*"),
                ];
                let res = rf_win::sta::call(Duration::from_secs(300), move || {
                    let hwnd = windows::Win32::Foundation::HWND(std::ptr::null_mut());
                    rf_win::dialogs::pick(hwnd, title, rf_win::dialogs::Pick::File { filters: &filters })
                })
                .flatten();
                PICKING.store(false, Ordering::Release);
                res
            })
            .await;
        if let Some(path) = picked {
            cx.update(|cx| {
                mutate_items(cx, move |items| {
                    if rf_win::launcher_bar::contains_target(items, &path.to_string_lossy()) {
                        return false;
                    }
                    if let Some(entry) = rf_win::launcher_bar::entry_from_path(&path) {
                        items.push(entry);
                        true
                    } else {
                        false
                    }
                });
            });
        }
    })
    .detach();
}

fn pick_and_add_folder(cx: &mut App) {
    if PICKING.swap(true, Ordering::AcqRel) {
        return;
    }
    cx.spawn(async move |cx| {
        let picked = cx
            .background_executor()
            .spawn(async move {
                let title = t!("Klasör ekle");
                let res = rf_win::sta::call(Duration::from_secs(300), move || {
                    let hwnd = windows::Win32::Foundation::HWND(std::ptr::null_mut());
                    rf_win::dialogs::pick(hwnd, title, rf_win::dialogs::Pick::Folder)
                })
                .flatten();
                PICKING.store(false, Ordering::Release);
                res
            })
            .await;
        if let Some(path) = picked {
            cx.update(|cx| {
                mutate_items(cx, move |items| {
                    if rf_win::launcher_bar::contains_target(items, &path.to_string_lossy()) {
                        return false;
                    }
                    if let Some(entry) = rf_win::launcher_bar::entry_from_path(&path) {
                        items.push(entry);
                        true
                    } else {
                        false
                    }
                });
            });
        }
    })
    .detach();
}

fn pick_custom_icon(index: usize, cx: &mut App) {
    if PICKING.swap(true, Ordering::AcqRel) {
        return;
    }
    cx.spawn(async move |cx| {
        let picked = cx
            .background_executor()
            .spawn(async move {
                let title = t!("Simge seç");
                let filters = [
                    (t!("Resim dosyaları"), "*.png;*.svg;*.ico;*.jpg;*.jpeg;*.webp;*.bmp"),
                    (t!("Tüm dosyalar"), "*.*"),
                ];
                let res = rf_win::sta::call(Duration::from_secs(300), move || {
                    let hwnd = windows::Win32::Foundation::HWND(std::ptr::null_mut());
                    rf_win::dialogs::pick(hwnd, title, rf_win::dialogs::Pick::File { filters: &filters })
                })
                .flatten();
                PICKING.store(false, Ordering::Release);
                res
            })
            .await;
        if let Some(path) = picked {
            let p_str = path.to_string_lossy().to_string();
            cx.update(|cx| {
                mutate_items(cx, move |items| rf_win::launcher_bar::set_custom_icon(items, index, Some(p_str)));
            });
        }
    })
    .detach();
}

fn run_action(kind: ActionKind, anchor: (i32, i32, Rect, f32), dark: bool, plain: bool, cx: &mut App) {
    let other = match kind {
        ActionKind::Rename { index, current } => {
            open_rename(index, current, anchor.0, anchor.1, anchor.2, anchor.3, dark, plain, cx);
            return;
        }
        other => {
            close_menu(cx);
            other
        }
    };
    match other {
        ActionKind::Launch { target, args, admin } => {
            std::thread::spawn(move || {
                if let Err(e) = rf_win::launcher_bar::launch_entry(&target, &args, admin) {
                    log::warn!("launcher-bar: launch failed for {target}: {e:#}");
                }
            });
        }
        ActionKind::Reveal { target } => {
            std::thread::spawn(move || {
                if let Err(e) = rf_win::launcher_bar::reveal_entry(&target) {
                    log::warn!("launcher-bar: reveal failed for {target}: {e:#}");
                }
            });
        }
        ActionKind::ChangeIcon { index } => pick_custom_icon(index, cx),
        ActionKind::ResetIcon { index } => {
            mutate_items(cx, move |items| rf_win::launcher_bar::set_custom_icon(items, index, None));
        }
        ActionKind::AddSeparatorAfter { index } => {
            mutate_items(cx, move |items| {
                rf_win::launcher_bar::insert_separator(items, index + 1);
                true
            });
        }
        ActionKind::Remove { index } => {
            mutate_items(cx, move |items| rf_win::launcher_bar::remove_at(items, index).is_some());
        }
        ActionKind::AddFile => pick_and_add_file(cx),
        ActionKind::AddFolder => pick_and_add_folder(cx),
        ActionKind::AddSeparatorEnd => {
            mutate_items(cx, |items| {
                let end = items.len();
                rf_win::launcher_bar::insert_separator(items, end);
                true
            });
        }
        ActionKind::ToggleLock => {
            let next = !cx.global::<Settings>().launcher_bar_lock_icons;
            cx.update_global::<Settings, _>(|s, _| s.launcher_bar_lock_icons = next);
            let snapshot = cx.global::<Settings>().clone();
            std::thread::spawn(move || {
                snapshot.save();
            });
            super::host::apply_settings_now(cx);
        }
        ActionKind::OpenSettings => {
            std::thread::spawn(|| {
                if let Err(e) = rf_win::launcher_bar::open_launcher_settings() {
                    log::warn!("launcher-bar: failed to open settings: {e:#}");
                }
            });
        }
        ActionKind::Rename { .. } => {}
    }
}

// ---------------------------------------------------------------- MenuView

struct MenuView {
    rows: Vec<MenuRow>,
    dark: bool,
    plain: bool,
    anchor: (i32, i32, Rect, f32),
    focus: FocusHandle,
    glass: Option<PopupGlass>,
    _watch: Option<Task<()>>,
}

fn popup_bg(dark: bool, fallback: bool, plain: bool) -> Hsla {
    let mut c = glass_watch::panel_fill(dark, fallback);
    if fallback && plain {
        c.a = 1.0;
    }
    c
}

impl MenuView {
    fn new(dark: bool, plain: bool, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        MenuView {
            rows: Vec::new(),
            dark,
            plain,
            anchor: (0, 0, Rect::default(), 1.0),
            focus: cx.focus_handle(),
            glass: None,
            _watch: None,
        }
    }

    fn ensure_glass(&mut self, hwnd: isize, dark: bool, plain: bool, _window: &mut Window, cx: &mut Context<Self>) {
        if plain || !settings::glass_available() {
            self.detach_glass(cx);
            return;
        }
        if self.glass.is_none() {
            self.glass = Some(PopupGlass::start_panel(hwnd, dark));
            self._watch = Some(glass_watch::watch(cx, |v| v.glass.as_mut()));
        } else {
            rf_win::glass::set_dark(hwnd, dark);
        }
    }

    fn detach_glass(&mut self, _cx: &mut Context<Self>) {
        self._watch = None;
        if let Some(mut g) = self.glass.take() {
            g.release();
        }
    }
}

impl Render for MenuView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let fallback = self.plain || self.glass.as_ref().is_none_or(|g| g.fallback());
        let bg = popup_bg(self.dark, fallback, self.plain);
        let text = if self.dark { rgba(0xFFFFFFEE) } else { rgba(0x141416EE) };
        let muted = if self.dark { rgba(0xFFFFFF88) } else { rgba(0x00000077) };
        let border = if self.dark { rgba(0xFFFFFF22) } else { rgba(0x00000018) };
        let hover = if self.dark { rgba(0xFFFFFF18) } else { rgba(0x00000012) };
        let danger_fg = if self.dark { rgb(0xFF7B7B) } else { rgb(0xC62828) };
        let anchor = self.anchor;
        let dark = self.dark;
        let plain = self.plain;

        let mut list = v_flex()
            .id("lb-menu")
            .track_focus(&self.focus)
            .size_full()
            .p(px(PAD_V))
            .rounded(px(10.))
            .bg(bg)
            .border_1()
            .border_color(border)
            .on_key_down(|ev: &KeyDownEvent, _, cx| {
                if ev.keystroke.key == "escape" {
                    close_menu(cx);
                }
            });

        for row in self.rows.clone() {
            match row {
                MenuRow::Divider => {
                    list = list.child(div().my(px(4.)).mx(px(8.)).h(px(1.)).bg(border));
                }
                MenuRow::Action { id, icon, label, danger, kind } => {
                    let fg = if danger { danger_fg.into() } else { text };
                    let icon_col = if danger { danger_fg.into() } else { muted };
                    list = list.child(
                        h_flex()
                            .id(id)
                            .h(px(ROW_H))
                            .px(px(10.))
                            .gap(px(9.))
                            .rounded(px(6.))
                            .items_center()
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover))
                            .child(Icon::new(icon).size(px(14.)).text_color(icon_col))
                            .child(div().text_size(px(12.5)).text_color(fg).truncate().child(label))
                            .on_click(move |_, _, cx| {
                                run_action(kind.clone(), anchor, dark, plain, cx);
                            }),
                    );
                }
            }
        }
        list
    }
}

// ---------------------------------------------------------------- RenameView

struct RenameView {
    index: usize,
    dark: bool,
    plain: bool,
    input: Entity<InputState>,
    glass: Option<PopupGlass>,
    _watch: Option<Task<()>>,
    _sub: Subscription,
}

impl RenameView {
    fn new(dark: bool, plain: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Öğe adı")));
        let _sub = cx.subscribe(&input, |me, input, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                let text = input.read(cx).value().to_string();
                let idx = me.index;
                close_rename(cx);
                mutate_items(cx, move |items| rf_win::launcher_bar::rename_at(items, idx, &text));
            }
        });
        RenameView {
            index: 0,
            dark,
            plain,
            input,
            glass: None,
            _watch: None,
            _sub,
        }
    }

    fn ensure_glass(&mut self, hwnd: isize, dark: bool, plain: bool, _window: &mut Window, cx: &mut Context<Self>) {
        if plain || !settings::glass_available() {
            self.detach_glass(cx);
            return;
        }
        if self.glass.is_none() {
            self.glass = Some(PopupGlass::start_panel(hwnd, dark));
            self._watch = Some(glass_watch::watch(cx, |v| v.glass.as_mut()));
        } else {
            rf_win::glass::set_dark(hwnd, dark);
        }
    }

    fn detach_glass(&mut self, _cx: &mut Context<Self>) {
        self._watch = None;
        if let Some(mut g) = self.glass.take() {
            g.release();
        }
    }
}

impl Render for RenameView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let fallback = self.plain || self.glass.as_ref().is_none_or(|g| g.fallback());
        let bg = popup_bg(self.dark, fallback, self.plain);
        let text = if self.dark { rgba(0xFFFFFFEE) } else { rgba(0x141416EE) };
        let border = if self.dark { rgba(0xFFFFFF22) } else { rgba(0x00000018) };
        let btn_bg = if self.dark { rgba(0xFFFFFF16) } else { rgba(0x00000010) };
        let accent = Hsla::from(rgb(rf_win::accent::color()));
        let idx = self.index;
        let input = self.input.clone();

        v_flex()
            .id("lb-rename")
            .size_full()
            .p(px(12.))
            .gap(px(10.))
            .rounded(px(10.))
            .bg(bg)
            .border_1()
            .border_color(border)
            .on_key_down(|ev: &KeyDownEvent, _, cx| {
                if ev.keystroke.key == "escape" {
                    close_rename(cx);
                }
            })
            .child(div().text_size(px(12.5)).font_weight(FontWeight::SEMIBOLD).text_color(text).child(t!("Yeniden adlandır")))
            .child(Input::new(&self.input).small())
            .child(
                h_flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        div()
                            .id("lb-rename-cancel")
                            .px(px(12.))
                            .py(px(5.))
                            .rounded(px(6.))
                            .bg(btn_bg)
                            .text_size(px(12.))
                            .text_color(text)
                            .cursor_pointer()
                            .child(t!("İptal"))
                            .on_click(|_, _, cx| close_rename(cx)),
                    )
                    .child(
                        div()
                            .id("lb-rename-ok")
                            .px(px(12.))
                            .py(px(5.))
                            .rounded(px(6.))
                            .bg(accent)
                            .text_size(px(12.))
                            .text_color(rgb(0xFFFFFF))
                            .cursor_pointer()
                            .child(t!("Kaydet"))
                            .on_click(move |_, _, cx| {
                                let text = input.read(cx).value().to_string();
                                close_rename(cx);
                                mutate_items(cx, move |items| rf_win::launcher_bar::rename_at(items, idx, &text));
                            }),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::rust_2021::test;

    #[test]
    fn menu_height_includes_borders_and_padding() {
        let rows = vec![
            MenuRow::Action { id: "a", icon: L::Play, label: "A".into(), danger: false, kind: ActionKind::AddSeparatorEnd },
            MenuRow::Divider,
            MenuRow::Action { id: "b", icon: L::Trash, label: "B".into(), danger: true, kind: ActionKind::ToggleLock },
        ];
        assert_eq!(menu_height(&rows), ROW_H * 2.0 + DIV_H + PAD_V * 2.0 + 2.0);
    }

    #[test]
    fn should_dismiss_keeps_menu_open_while_hovering_without_foreground() {
        assert!(should_dismiss(true, false, false, false), "outside click always closes");
        assert!(should_dismiss(true, true, true, false));
        assert!(!should_dismiss(false, true, false, true), "never had focus, pointer is inside menu");
        assert!(should_dismiss(false, true, false, false), "never had focus, pointer left menu");
        assert!(should_dismiss(false, true, true, true), "had focus and lost it to another window");
        assert!(!should_dismiss(false, false, true, true));
    }
}
