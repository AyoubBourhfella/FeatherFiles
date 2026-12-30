//! Starting, stopping, and signalling the standalone launcher bar process (`rustyfiles.exe --launcher-bar`).

use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::settings::{AnimPref, DockMagnify, LauncherBarHideMode, LauncherBarMonitors, LauncherBarStyle, Settings};

/// Single-instance group name for the launcher bar process.
pub const APP: &str = "rustyfiles-launcher-bar";

const PIN_PREFIX: &str = "pin:";

/// Commands accepted on the launcher bar's named pipe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Stop,
    Reload,
    ReloadItems,
    PinPath(String),
    Nothing,
}

pub fn parse_command(line: &str) -> Command {
    let trimmed = line.trim();
    match trimmed {
        "stop" => Command::Stop,
        "reload" => Command::Reload,
        "reload-items" => Command::ReloadItems,
        _ => {
            if let Some(path) = trimmed.strip_prefix(PIN_PREFIX) {
                let p = path.trim();
                if !p.is_empty() {
                    return Command::PinPath(p.to_string());
                }
            }
            Command::Nothing
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Start,
    Stop,
    Reload,
    Nothing,
}

pub fn plan(wanted: bool, running: bool) -> Step {
    match (wanted, running) {
        (true, false) => Step::Start,
        (true, true) => Step::Reload,
        (false, true) => Step::Stop,
        (false, false) => Step::Nothing,
    }
}

/// Settings slice that affects the running launcher bar process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Keys {
    pub style: LauncherBarStyle,
    pub monitors: LauncherBarMonitors,
    pub monitor_name: String,
    pub autohide: LauncherBarHideMode,
    pub autohide_delay: u8,
    pub reveal_delay: u8,
    pub hide_fullscreen: bool,
    pub icon_size: u8,
    pub magnify: DockMagnify,
    pub reflection: bool,
    pub tooltips: bool,
    pub opaque: bool,
    pub opacity: Option<u8>,
    pub corner_radius: u8,
    pub performance: bool,
    pub lock_icons: bool,
    pub theme: crate::settings::ThemePref,
    pub animations: AnimPref,
    pub look: [u8; 4],
    pub low_resource_mode: bool,
    pub ultra_resource_mode: bool,
    pub game_mode_auto: bool,
    pub game_mode_manual: bool,
    pub battery_low_resource: bool,
}

impl Keys {
    pub fn of(s: &Settings) -> Keys {
        Keys {
            style: s.launcher_bar_style,
            monitors: s.launcher_bar_monitors,
            monitor_name: s.launcher_bar_monitor_name.trim().to_string(),
            autohide: s.launcher_bar_autohide,
            autohide_delay: s.launcher_bar_autohide_delay,
            reveal_delay: s.launcher_bar_reveal_delay,
            hide_fullscreen: s.launcher_bar_hide_fullscreen,
            icon_size: s.launcher_bar_icon_size,
            magnify: s.launcher_bar_magnify,
            reflection: s.launcher_bar_reflection,
            tooltips: s.launcher_bar_tooltips,
            opaque: s.launcher_bar_opaque,
            opacity: s.launcher_bar_opacity,
            corner_radius: s.launcher_bar_corner_radius,
            performance: s.launcher_bar_performance,
            lock_icons: s.launcher_bar_lock_icons,
            theme: s.theme,
            animations: s.animations,
            look: [s.hg_frost, s.hg_tint, s.hg_refraction, s.hg_saturation],
            low_resource_mode: s.low_resource_mode,
            ultra_resource_mode: s.ultra_resource_mode,
            game_mode_auto: s.game_mode_auto,
            game_mode_manual: s.game_mode_manual,
            battery_low_resource: s.battery_low_resource,
        }
    }
}

/// True when the Dock process should co-host the Launcher Bar instead of spawning a second process.
pub fn should_embed_in_dock(dock_enabled: bool, dock_active: bool) -> bool {
    dock_enabled && dock_active
}

fn disabled_by_env() -> bool {
    std::env::var_os("RUSTYFILES_NO_LAUNCHER_BAR").is_some_and(|v| !v.is_empty() && v != "0")
}

fn allowed() -> bool {
    !crate::background::side_process() && !disabled_by_env()
}

fn is_running() -> bool {
    rf_win::single_instance::send_to(APP, "ping")
}

fn start_process() -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    let exe = std::env::current_exe()?;
    std::process::Command::new(exe)
        .arg(super::ARG)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .spawn()
        .map(|_| ())
}

static BUSY: Mutex<()> = Mutex::new(());

struct Told {
    started: Option<Instant>,
    keys: Option<Keys>,
}

static TOLD: Mutex<Told> = Mutex::new(Told { started: None, keys: None });

fn needs_reload(told: &mut Option<Keys>, next: Keys) -> bool {
    if told.as_ref() == Some(&next) {
        return false;
    }
    *told = Some(next);
    true
}

fn may_still_be_starting(started: Option<Instant>, now: Instant) -> bool {
    started.is_some_and(|t| now.saturating_duration_since(t) < Duration::from_secs(8))
}

/// Synchronizes the launcher bar process with the given settings (call from a worker thread).
pub fn sync_process(s: &Settings) {
    if !allowed() {
        return;
    }
    let _guard = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    let embedded = should_embed_in_dock(s.dock_enabled, crate::dock::control::is_active());
    let wanted = s.launcher_bar_enabled && !embedded;
    let running = is_running();
    let step = plan(wanted, running);
    let mut told = TOLD.lock().unwrap_or_else(|e| e.into_inner());
    match step {
        Step::Start => {
            if may_still_be_starting(told.started, Instant::now()) {
                return;
            }
            if let Err(e) = start_process() {
                log::warn!("launcher-bar: failed to start process: {e}");
            } else {
                told.started = Some(Instant::now());
                told.keys = Some(Keys::of(s));
            }
        }
        Step::Stop => {
            told.started = None;
            told.keys = None;
            let _ = rf_win::single_instance::send_to(APP, "stop");
        }
        Step::Reload => {
            if needs_reload(&mut told.keys, Keys::of(s)) {
                let _ = rf_win::single_instance::send_to(APP, "reload");
            }
        }
        Step::Nothing => {
            if !wanted {
                told.started = None;
                told.keys = None;
            }
        }
    }
}

/// Starts the launcher bar asynchronously at startup if enabled in settings and not co-hosted by the Dock.
pub fn start_if_wanted(s: &Settings) {
    if !s.launcher_bar_enabled || !allowed() {
        return;
    }
    let no_dock = std::env::var_os("RUSTYFILES_NO_DOCK").is_some_and(|v| !v.is_empty() && v != "0");
    if s.dock_enabled && !no_dock {
        return;
    }
    let s = s.clone();
    std::thread::spawn(move || sync_process(&s));
}

/// Stops the running launcher bar before applying an update.
pub fn stop_for_update() {
    if !allowed() {
        return;
    }
    let _ = rf_win::single_instance::send_to(APP, "stop");
}

/// Tells any running launcher bar (standalone or co-hosted in the Dock) to reload `launcher-bar.json`.
pub fn notify_items_changed() {
    let _ = rf_win::single_instance::send_to(APP, "reload-items");
    let _ = rf_win::single_instance::send_to(crate::dock::control::APP, "lb-reload-items");
}

/// Pins a path onto the launcher bar (sends to running process or Dock if alive; otherwise writes directly).
#[allow(dead_code)]
pub fn pin_path(path: &Path) {
    let s = path.to_string_lossy().to_string();
    if s.is_empty() {
        return;
    }
    if rf_win::single_instance::send_to(APP, &format!("{PIN_PREFIX}{s}")) {
        return;
    }
    if rf_win::single_instance::send_to(crate::dock::control::APP, &format!("lb-pin:{s}")) {
        return;
    }
    if let Some(dir) = crate::settings::app_dir() {
        let store = dir.join(rf_win::launcher_bar::FILE);
        let mut file = rf_win::launcher_bar::load(&store);
        if !rf_win::launcher_bar::contains_target(&file.items, &s) {
            if let Some(entry) = rf_win::launcher_bar::entry_from_path(path) {
                file.items.push(entry);
                let _ = rf_win::launcher_bar::save(&store, &file);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_commands_and_ignores_unknown() {
        assert_eq!(parse_command("stop"), Command::Stop);
        assert_eq!(parse_command(" reload \r\n"), Command::Reload);
        assert_eq!(parse_command("reload-items"), Command::ReloadItems);
        assert_eq!(parse_command("pin:C:\\Steam\\steam.exe"), Command::PinPath(r"C:\Steam\steam.exe".into()));
        assert_eq!(parse_command("pin:   "), Command::Nothing);
        assert_eq!(parse_command("ping"), Command::Nothing);
        assert_eq!(parse_command("unknown"), Command::Nothing);
    }

    #[test]
    fn plans_process_lifecycle() {
        assert_eq!(plan(true, false), Step::Start);
        assert_eq!(plan(true, true), Step::Reload);
        assert_eq!(plan(false, true), Step::Stop);
        assert_eq!(plan(false, false), Step::Nothing);
    }

    #[test]
    fn detects_only_relevant_setting_changes() {
        let base = Settings::default();
        let mut told = Some(Keys::of(&base));
        assert!(!needs_reload(&mut told, Keys::of(&base)));

        // Unrelated setting change does not trigger reload.
        let mut unrelated = base.clone();
        unrelated.show_hidden = !unrelated.show_hidden;
        assert!(!needs_reload(&mut told, Keys::of(&unrelated)));

        // Launcher bar setting changes trigger reload.
        for changed in [
            Settings { launcher_bar_style: LauncherBarStyle::EdgeBar, ..base.clone() },
            Settings { launcher_bar_icon_size: 56, ..base.clone() },
            Settings { launcher_bar_reflection: true, ..base.clone() },
            Settings { launcher_bar_autohide: LauncherBarHideMode::SmartHide, ..base.clone() },
            Settings { launcher_bar_monitors: LauncherBarMonitors::All, ..base.clone() },
            Settings { launcher_bar_opacity: Some(50), ..base.clone() },
            Settings { launcher_bar_corner_radius: 10, ..base.clone() },
            Settings { launcher_bar_lock_icons: true, ..base.clone() },
            Settings { launcher_bar_performance: true, ..base.clone() },
            Settings { low_resource_mode: true, ..base.clone() },
            Settings { ultra_resource_mode: true, ..base.clone() },
            Settings { game_mode_auto: !base.game_mode_auto, ..base.clone() },
            Settings { game_mode_manual: true, ..base.clone() },
            Settings { battery_low_resource: true, ..base.clone() },
        ] {
            let mut t = Some(Keys::of(&base));
            assert!(needs_reload(&mut t, Keys::of(&changed)));
        }
    }

    #[test]
    fn embeds_only_when_dock_enabled_and_active() {
        assert!(should_embed_in_dock(true, true));
        assert!(!should_embed_in_dock(true, false));
        assert!(!should_embed_in_dock(false, true));
        assert!(!should_embed_in_dock(false, false));
    }
}
