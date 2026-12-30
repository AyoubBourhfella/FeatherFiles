//! Standalone lightweight top-edge launcher bar (`rustyfiles.exe --launcher-bar`).
//!
//! Completely independent of the bottom Dock/taskbar replacement: touches no Windows taskbar,
//! desktop, Win-key, Alt+Tab, or tray icons. Defaults to off (`launcher_bar_enabled = false`).

pub mod control;
mod host;
mod menu;
mod view;

use futures::channel::mpsc::UnboundedReceiver;
use gpui_kit::App;

pub use host::{
    on_dock_settings, on_resource_mode_changed, on_system_layout_changed,
    on_system_theme_changed, pin_path_async, reload_items_all as reload_items,
    stop_embedded, window_ids,
};

/// Command-line flag that starts the standalone launcher bar process.
pub const ARG: &str = "--launcher-bar";

/// Acquires the launcher bar's single-instance slot. Returns `None` if another copy is already running.
pub fn acquire() -> Option<(rf_win::single_instance::InstanceGuard, UnboundedReceiver<String>)> {
    match rf_win::single_instance::acquire_app(control::APP, "hello") {
        rf_win::single_instance::Role::Forwarded => None,
        rf_win::single_instance::Role::Primary(guard) => {
            if rf_win::single_instance::is_announced(control::APP) {
                log::warn!("launcher-bar: another instance is already running; exiting");
                return None;
            }
            if let Some(here) = rf_win::single_instance::announce(control::APP) {
                std::mem::forget(here);
            }
            let (tx, rx) = futures::channel::mpsc::unbounded::<String>();
            rf_win::single_instance::serve_app(control::APP, move |m| {
                let _ = tx.unbounded_send(m);
            });
            Some((guard, rx))
        }
    }
}

/// Runs the standalone launcher bar process until stopped.
pub fn run(messages: Option<UnboundedReceiver<String>>, cx: &mut App) {
    host::run(messages, cx);
}
