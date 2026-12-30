//! Lightweight standalone top-edge launcher bar ("Başlatıcı Çubuğu"): pure data model, atomic JSON
//! persistence, `.url`/`.lnk` icon resolution, launching, top-edge geometry, downward magnification,
//! monitor selection, auto-hide/smart-hide state machine, and icon reflection bitmap generation.
//!
//! Runs in its own process (`rustyfiles.exe --launcher-bar`), completely independent of the bottom
//! Dock/taskbar replacement: touches no Windows taskbar, desktop, Win-key, Alt+Tab, or tray icons.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::dock::layout::{Rect, px};
use crate::dock::magnify::{self, Frame, Strength};
use crate::dock::monitors::Display;
use crate::dock::system::MonitorInfo;
use crate::dock::IconSource;
use crate::thumbs::Bgra;

/// File name under the app settings directory.
pub const FILE: &str = "launcher-bar.json";

/// Current schema version.
pub const VERSION: u32 = 1;

fn default_version() -> u32 {
    VERSION
}

/// Visual presentation style of the top launcher bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum BarStyle {
    /// Floating rounded frosted glass pill near the top edge.
    #[default]
    GlassPill,
    /// Attached flush to the top edge with rounded bottom corners.
    EdgeBar,
    /// Frameless icons-only strip with no backdrop plate.
    Minimal,
}

/// Visibility / auto-hide behavior of the top launcher bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum HideMode {
    /// Always visible (unless hidden by a fullscreen app when that toggle is on).
    Off,
    /// Hide above the top edge when the pointer leaves; reveal when the pointer hits the top edge.
    #[default]
    AutoHide,
    /// Stay visible on the desktop and hide only while another window covers the bar.
    SmartHide,
}

/// Which monitor(s) show the launcher bar.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum MonitorTarget {
    #[default]
    Primary,
    All,
    Specific(String),
}

/// One item on the launcher bar.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LauncherItem {
    Entry {
        id: String,
        name: String,
        target: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        args: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        custom_icon: Option<String>,
        #[serde(default)]
        run_as_admin: bool,
    },
    Separator {
        id: String,
    },
}

impl LauncherItem {
    pub fn id(&self) -> &str {
        match self {
            LauncherItem::Entry { id, .. } | LauncherItem::Separator { id } => id,
        }
    }

    pub fn is_separator(&self) -> bool {
        matches!(self, LauncherItem::Separator { .. })
    }
}

/// On-disk JSON representation of `launcher-bar.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LauncherBarFile {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub items: Vec<LauncherItem>,
}

impl Default for LauncherBarFile {
    fn default() -> Self {
        LauncherBarFile { version: VERSION, items: Vec::new() }
    }
}

static ID_SEQ: AtomicU64 = AtomicU64::new(1);

/// Generates a unique item ID even when multiple items are dropped within the same millisecond.
pub fn new_id() -> String {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let seq = ID_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{ms:x}-{seq:x}")
}

/// Normalized key for comparing target paths case-insensitively on Windows.
pub fn normalize_target_key(target: &str) -> String {
    target.trim().trim_matches('"').replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

/// True if an entry with the same normalized target already exists in `items`.
pub fn contains_target(items: &[LauncherItem], target: &str) -> bool {
    let needle = normalize_target_key(target);
    if needle.is_empty() {
        return false;
    }
    items.iter().any(|item| match item {
        LauncherItem::Entry { target: t, .. } => normalize_target_key(t) == needle,
        LauncherItem::Separator { .. } => false,
    })
}

/// Builds a display name for a dropped path: strips `.lnk`/`.url`/`.exe` extension for those
/// shortcut/executable files; uses folder name (or drive root like `C:\`) for directories.
pub fn display_name_for_path(path: &Path) -> String {
    if path.is_dir() {
        if let Some(name) = path.file_name().and_then(|n| n.to_str()).filter(|s| !s.is_empty()) {
            return name.to_string();
        }
        return path.to_string_lossy().to_string();
    }
    let ext = path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase());
    if matches!(ext.as_deref(), Some("exe" | "lnk" | "url")) {
        if let Some(stem) = path.file_stem().and_then(|s| s.to_str()).filter(|s| !s.is_empty()) {
            return stem.to_string();
        }
    }
    path.file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| path.to_string_lossy().to_string())
}

/// Converts a filesystem path into a [`LauncherItem::Entry`] if the path exists (directory or file).
pub fn entry_from_path(path: &Path) -> Option<LauncherItem> {
    if path.as_os_str().is_empty() || !path.exists() {
        return None;
    }
    let target = path.to_string_lossy().to_string();
    let name = display_name_for_path(path);
    Some(LauncherItem::Entry {
        id: new_id(),
        name,
        target,
        args: String::new(),
        custom_icon: None,
        run_as_admin: false,
    })
}

/// Loads `launcher-bar.json`. Missing file returns an empty list; corrupt JSON logs a warning.
pub fn load(path: &Path) -> LauncherBarFile {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return LauncherBarFile::default(),
        Err(e) => {
            log::warn!("launcher-bar: cannot read {}: {e}", path.display());
            return LauncherBarFile::default();
        }
    };
    match serde_json::from_str::<LauncherBarFile>(&text) {
        Ok(file) => file,
        Err(e) => {
            log::warn!("launcher-bar: invalid JSON in {}: {e}", path.display());
            LauncherBarFile::default()
        }
    }
}

/// Atomically writes `launcher-bar.json` via a sibling temporary file and rename.
pub fn save(path: &Path, file: &LauncherBarFile) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(file)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json)?;
    if let Err(e) = std::fs::rename(&tmp, path) {
        // On Windows, rename over an existing file can fail on older filesystems; replace safely.
        if path.exists() {
            let _ = std::fs::remove_file(path);
        }
        if let Err(e2) = std::fs::rename(&tmp, path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(if e2.kind() != std::io::ErrorKind::Other { e2 } else { e });
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- pure mutations

pub fn insert_entry(items: &mut Vec<LauncherItem>, index: usize, item: LauncherItem) {
    let at = index.min(items.len());
    items.insert(at, item);
}

pub fn insert_separator(items: &mut Vec<LauncherItem>, index: usize) -> String {
    let id = new_id();
    let at = index.min(items.len());
    items.insert(at, LauncherItem::Separator { id: id.clone() });
    id
}

pub fn remove_at(items: &mut Vec<LauncherItem>, index: usize) -> Option<LauncherItem> {
    (index < items.len()).then(|| items.remove(index))
}

pub fn move_item(items: &mut Vec<LauncherItem>, from: usize, to: usize) -> bool {
    if from >= items.len() || to >= items.len() || from == to {
        return false;
    }
    let item = items.remove(from);
    items.insert(to, item);
    true
}

pub fn rename_at(items: &mut [LauncherItem], index: usize, new_name: &str) -> bool {
    let trimmed = new_name.trim();
    if trimmed.is_empty() {
        return false;
    }
    if let Some(LauncherItem::Entry { name, .. }) = items.get_mut(index) {
        if name == trimmed {
            return false;
        }
        *name = trimmed.to_string();
        return true;
    }
    false
}

pub fn set_custom_icon(items: &mut [LauncherItem], index: usize, path: Option<String>) -> bool {
    let normalized = path.map(|p| p.trim().to_string()).filter(|p| !p.is_empty());
    if let Some(LauncherItem::Entry { custom_icon, .. }) = items.get_mut(index) {
        if *custom_icon == normalized {
            return false;
        }
        *custom_icon = normalized;
        return true;
    }
    false
}

// ---------------------------------------------------------------- .url / .lnk icon resolution

/// Decodes `.url` shortcut bytes (UTF-8 BOM, UTF-16LE BOM, UTF-16BE BOM, UTF-8, or lossy ANSI).
fn decode_url_bytes(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let units: Vec<u16> = rest
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let units: Vec<u16> = rest
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    let rest = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    String::from_utf8_lossy(rest).into_owned()
}

/// Parses `IconFile=` and optional `IconIndex=` from `[InternetShortcut]` text.
/// Expands `%VAR%` environment variables using the supplied lookup closure.
pub fn parse_url_icon_text_with(text: &str, lookup: impl Fn(&str) -> Option<String>) -> Option<(String, i32)> {
    let mut in_section = false;
    let mut icon_file: Option<String> = None;
    let mut icon_index: i32 = 0;

    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_section = line[1..line.len() - 1].trim().eq_ignore_ascii_case("InternetShortcut");
            continue;
        }
        if !in_section {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim();
            let val = v.trim().trim_matches('"');
            if key.eq_ignore_ascii_case("IconFile") && !val.is_empty() {
                icon_file = Some(crate::dock::pins::expand_vars(val, &lookup));
            } else if key.eq_ignore_ascii_case("IconIndex") {
                if let Ok(idx) = val.parse::<i32>() {
                    icon_index = idx;
                }
            }
        }
    }
    icon_file.map(|file| (file, icon_index))
}

/// Parses `IconFile=` and optional `IconIndex=` from `[InternetShortcut]` text using process env.
pub fn parse_url_icon_text(text: &str) -> Option<(String, i32)> {
    parse_url_icon_text_with(text, |name| std::env::var(name).ok())
}

/// Reads the icon location from a Windows `.url` shortcut (e.g. Steam, Epic, Battle.net game links).
pub fn parse_url_icon(path: &Path) -> Option<(PathBuf, i32)> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() > 1024 * 1024 {
        return None;
    }
    let text = decode_url_bytes(&bytes);
    let (file, index) = parse_url_icon_text(&text)?;
    Some((PathBuf::from(file), index))
}

fn is_image_or_ico(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "ico" | "png" | "jpg" | "jpeg" | "bmp" | "webp" | "svg"))
}

/// Best-first icon sources for a launcher target (`.url`, `.lnk`, `.exe`, folder, or file).
/// Call on a worker thread (COM / disk reads).
pub fn icon_sources_for_target(target: &Path) -> Vec<IconSource> {
    let ext = target.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase());
    let mut srcs = Vec::new();
    match ext.as_deref() {
        Some("url") => {
            if let Some((file, index)) = parse_url_icon(target) {
                if file.exists() {
                    if is_image_or_ico(&file) {
                        srcs.push(IconSource::File(file));
                    } else {
                        srcs.push(IconSource::Resource { file, index });
                    }
                }
            }
            srcs.push(IconSource::File(target.to_path_buf()));
        }
        Some("lnk") => {
            crate::shell::ensure_com();
            if let Some(facts) = crate::dock::pins::read_link(target) {
                if !facts.icon_file.is_empty() {
                    let icon_path = PathBuf::from(&facts.icon_file);
                    if icon_path.exists() {
                        if is_image_or_ico(&icon_path) {
                            srcs.push(IconSource::File(icon_path));
                        } else {
                            srcs.push(IconSource::Resource { file: icon_path, index: facts.icon_index });
                        }
                    }
                }
                if !facts.target.as_os_str().is_empty() && facts.target.exists() {
                    srcs.push(IconSource::File(facts.target));
                }
                if let Some(aumid) = facts.aumid.filter(|a| !a.is_empty()) {
                    srcs.push(IconSource::Packaged(aumid));
                }
            }
            srcs.push(IconSource::File(target.to_path_buf()));
        }
        _ => {
            srcs.push(IconSource::File(target.to_path_buf()));
        }
    }
    srcs
}

// ---------------------------------------------------------------- launching / revealing (worker thread)

/// Launches a launcher entry via `ShellExecuteExW`. Directories open in FeatherFiles (unless
/// `as_admin` is set), falling back to the shell's default handler.
pub fn launch_entry(target: &str, args: &str, as_admin: bool) -> anyhow::Result<()> {
    let target = target.trim();
    anyhow::ensure!(!target.is_empty(), "empty target");
    let path = Path::new(target);
    crate::shell::ensure_com();

    if path.is_dir() && !as_admin {
        if let Ok(exe) = std::env::current_exe() {
            let quoted = if target.ends_with('\\') {
                format!("\"{target}\\\"")
            } else {
                format!("\"{target}\"")
            };
            if shell_exec(exe.as_os_str(), &quoted, None, false).is_ok() {
                return Ok(());
            }
        }
        return shell_exec(path.as_os_str(), args, None, false);
    }

    let is_exe = path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("exe"));
    let dir = if is_exe { path.parent() } else { None };
    shell_exec(path.as_os_str(), args, dir, as_admin)
}

fn shell_exec(file: &std::ffi::OsStr, args: &str, dir: Option<&Path>, as_admin: bool) -> anyhow::Result<()> {
    use windows::Win32::UI::Shell::{SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{PCWSTR, w};
    let file_w = crate::wide::wide(file);
    let args_w = (!args.trim().is_empty()).then(|| crate::wide::wide(args));
    let dir_w = dir.filter(|d| !d.as_os_str().is_empty()).map(crate::wide::wide);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC,
        lpVerb: if as_admin { w!("runas") } else { w!("open") },
        lpFile: PCWSTR(file_w.as_ptr()),
        lpParameters: args_w.as_ref().map_or(PCWSTR::null(), |a| PCWSTR(a.as_ptr())),
        lpDirectory: dir_w.as_ref().map_or(PCWSTR::null(), |d| PCWSTR(d.as_ptr())),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut info)? };
    Ok(())
}

/// Reveals the item's folder in FeatherFiles, falling back to `explorer.exe /select,"<target>"`.
pub fn reveal_entry(target: &str) -> anyhow::Result<()> {
    let target = target.trim();
    anyhow::ensure!(!target.is_empty(), "empty target");
    let path = Path::new(target);
    crate::shell::ensure_com();
    let folder = if path.is_dir() {
        path
    } else {
        path.parent().unwrap_or(path)
    };
    if let Ok(exe) = std::env::current_exe() {
        let folder_s = folder.to_string_lossy();
        let quoted = if folder_s.ends_with('\\') {
            format!("\"{folder_s}\\\"")
        } else {
            format!("\"{folder_s}\"")
        };
        if shell_exec(exe.as_os_str(), &quoted, None, false).is_ok() {
            return Ok(());
        }
    }
    let sys_root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let explorer = PathBuf::from(sys_root).join("explorer.exe");
    shell_exec(explorer.as_os_str(), &format!("/select,\"{target}\""), None, false)
}

/// Opens FeatherFiles Settings directly at the Launcher Bar sub-page.
pub fn open_launcher_settings() -> anyhow::Result<()> {
    let exe = std::env::current_exe()?;
    std::process::Command::new(exe)
        .arg("--settings=shell/launcherbar")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(Into::into)
}

// ---------------------------------------------------------------- pure top-edge geometry

/// Layout metrics in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BarMetrics {
    pub icon_size: f32,
    pub padding_x: f32,
    pub padding_y: f32,
    pub icon_gap: f32,
    pub sep_w: f32,
    pub sep_pad: f32,
    pub reflection: bool,
    pub style: BarStyle,
}

impl Default for BarMetrics {
    fn default() -> Self {
        Self::new(44.0, false, BarStyle::GlassPill)
    }
}

impl BarMetrics {
    pub const REFLECTION_H: f32 = 10.0;
    pub const EMPTY_WIDTH: f32 = 272.0;

    pub fn new(icon_size: f32, reflection: bool, style: BarStyle) -> Self {
        BarMetrics {
            icon_size: icon_size.clamp(32.0, 64.0),
            padding_x: 12.0,
            padding_y: 8.0,
            icon_gap: 8.0,
            sep_w: 1.0,
            sep_pad: 4.0,
            reflection,
            style,
        }
    }

    pub fn pill_height(&self) -> f32 {
        self.padding_y * 2.0 + self.icon_size + if self.reflection { Self::REFLECTION_H } else { 0.0 }
    }

    pub fn margin_top(&self) -> f32 {
        match self.style {
            BarStyle::EdgeBar => 0.0,
            BarStyle::GlassPill | BarStyle::Minimal => 6.0,
        }
    }

    pub fn window_margin_x(&self) -> f32 {
        self.window_margin_x_for(true)
    }

    /// Horizontal transparent margin around the pill (minimal when magnification is off to shrink the swapchain).
    pub fn window_margin_x_for(&self, magnify_on: bool) -> f32 {
        if magnify_on { 52.0 } else { 4.0 }
    }

    pub fn window_margin_top(&self) -> f32 {
        4.0
    }

    /// Downward headroom so magnified icons grow DOWN without clipping and hover tooltip pill fits cleanly.
    pub fn window_margin_bottom(&self, show_tooltips: bool) -> f32 {
        self.window_margin_bottom_for(show_tooltips, true)
    }

    /// Downward transparent margin tailored to whether magnification and tooltips are enabled.
    pub fn window_margin_bottom_for(&self, show_tooltips: bool, magnify_on: bool) -> f32 {
        if magnify_on {
            (self.icon_size * 0.6 + if show_tooltips { 36.0 } else { 14.0 }).max(44.0)
        } else if show_tooltips {
            36.0
        } else {
            4.0
        }
    }

    /// Width reserved for a separator slot (line + horizontal breathing room).
    pub fn sep_slot_width(&self) -> f32 {
        self.sep_w + 2.0 * self.sep_pad
    }
}

/// Slot kind for layout & magnification math.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarSlot {
    Icon,
    Separator,
}

impl BarSlot {
    pub fn from_items(items: &[LauncherItem]) -> Vec<BarSlot> {
        items
            .iter()
            .map(|i| if i.is_separator() { BarSlot::Separator } else { BarSlot::Icon })
            .collect()
    }
}

/// Minimum gap between slots when squeezed onto a narrow monitor.
const MIN_GAP: f32 = 2.0;

/// Rest layout: returns `(spans, width)` in logical px relative to the pill's left edge.
pub fn rest_layout(slots: &[BarSlot], metrics: &BarMetrics, max_width: f32) -> (Vec<(f32, f32)>, f32) {
    let max_width = max_width.max(metrics.padding_x * 2.0 + 40.0);
    if slots.is_empty() {
        return (Vec::new(), BarMetrics::EMPTY_WIDTH.min(max_width));
    }
    let seps = slots.iter().filter(|s| **s == BarSlot::Separator).count();
    let icons = slots.len() - seps;
    let natural_icons = icons as f32 * metrics.icon_size;
    let natural_seps = seps as f32 * metrics.sep_slot_width();
    let gaps = slots.len().saturating_sub(1);
    let natural_w = 2.0 * metrics.padding_x + natural_icons + natural_seps + gaps as f32 * metrics.icon_gap;
    let width = natural_w.min(max_width);
    let sizes = vec![metrics.icon_size; icons];
    let spans = fit_slots(slots, &sizes, width, metrics);
    (spans, width)
}

fn fit_slots(slots: &[BarSlot], icon_sizes: &[f32], width: f32, metrics: &BarMetrics) -> Vec<(f32, f32)> {
    if slots.is_empty() {
        return Vec::new();
    }
    let inner = (width - 2.0 * metrics.padding_x).max(0.0);
    let seps = slots.iter().filter(|s| **s == BarSlot::Separator).count();
    let sep_total = seps as f32 * metrics.sep_slot_width();
    let icon_total: f32 = icon_sizes.iter().sum();
    let gaps = slots.len() - 1;
    let fixed = icon_total + sep_total;
    let (gap, k) = if gaps == 0 {
        (0.0, if icon_total > inner && icon_total > 0.0 { inner / icon_total } else { 1.0 })
    } else {
        let gap = ((inner - fixed) / gaps as f32).min(metrics.icon_gap);
        if gap >= MIN_GAP {
            (gap, 1.0)
        } else {
            let room = inner - sep_total - gaps as f32 * MIN_GAP;
            (MIN_GAP, if icon_total > 0.0 { (room / icon_total).clamp(0.0, 1.0) } else { 1.0 })
        }
    };
    let mut x = metrics.padding_x;
    let mut icon_ix = 0usize;
    let mut out = Vec::with_capacity(slots.len());
    for (i, slot) in slots.iter().enumerate() {
        if i > 0 {
            x += gap;
        }
        let w = match slot {
            BarSlot::Icon => {
                let s = icon_sizes.get(icon_ix).copied().unwrap_or(metrics.icon_size) * k;
                icon_ix += 1;
                s
            }
            BarSlot::Separator => metrics.sep_slot_width(),
        };
        out.push((x, w));
        x += w;
    }
    out
}

/// Magnification bell scaled to `metrics.icon_size`.
fn bell_scaled(distance: f32, reach: f32) -> f32 {
    if reach <= 0.0 {
        return 0.0;
    }
    let u = (distance.abs() / reach).min(1.0);
    0.5 * (1.0 + (std::f32::consts::PI * u).cos())
}

/// One magnified frame centered around the rest pill, with icons top-aligned so they grow DOWN.
pub fn magnified_frame(
    slots: &[BarSlot],
    rest: &[(f32, f32)],
    rest_width: f32,
    pointer_x: f32,
    presence: f32,
    strength: Strength,
    max_width: f32,
    metrics: &BarMetrics,
) -> Frame {
    if slots.is_empty() || rest.len() != slots.len() {
        return Frame::at_rest(rest, rest_width);
    }
    let presence = presence.clamp(0.0, 1.0);
    if presence <= 0.0 || strength == Strength::Off {
        return Frame::at_rest(rest, rest_width);
    }
    let reach = magnify::REACH_SLOTS * (metrics.icon_size + metrics.icon_gap);
    let sizes: Vec<f32> = slots
        .iter()
        .zip(rest)
        .filter(|(s, _)| **s == BarSlot::Icon)
        .map(|(_, &(x, w))| {
            let f = 1.0 + (strength.peak() - 1.0) * presence * bell_scaled(pointer_x - (x + w * 0.5), reach);
            w * f
        })
        .collect();
    let max_width = max_width.max(rest_width);
    let grown: f32 = slots
        .iter()
        .zip(rest)
        .filter(|(s, _)| **s == BarSlot::Icon)
        .map(|(_, &(_, w))| w)
        .zip(&sizes)
        .map(|(rest_w, &now)| now - rest_w)
        .sum();
    let width = (rest_width + grown.max(0.0)).clamp(rest_width, max_width);
    let left = (rest_width - width) * 0.5;
    let spans = fit_slots(slots, &sizes, width, metrics)
        .into_iter()
        .map(|(x, w)| (x + left, w))
        .collect();
    Frame { spans, left, width }
}

/// Device-px placement for a top-edge launcher bar window and its inner glass pill.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BarPlacement {
    /// Window rectangle in screen device px.
    pub window: Rect,
    /// Rest glass rectangle in screen device px.
    pub glass: Rect,
    /// Glass offset inside the window in logical px: `[left, top]`.
    pub glass_origin_logical: [f32; 2],
    /// Rest glass size in logical px: `[width, height]`.
    pub glass_size_logical: [f32; 2],
    /// Maximum width the glass may expand to while magnifying (logical px).
    pub max_glass_width_logical: f32,
}

/// Computes the top-edge centered placement for a monitor (with full magnification margins).
pub fn bar_placement(
    monitor: &MonitorInfo,
    rest_width: f32,
    metrics: &BarMetrics,
    show_tooltips: bool,
) -> BarPlacement {
    bar_placement_for(monitor, rest_width, metrics, show_tooltips, true)
}

/// Computes the top-edge centered placement for a monitor, shrinking the transparent window
/// margins (and D3D11 swapchain) when `magnify_on` is false.
pub fn bar_placement_for(
    monitor: &MonitorInfo,
    rest_width: f32,
    metrics: &BarMetrics,
    show_tooltips: bool,
    magnify_on: bool,
) -> BarPlacement {
    let scale = monitor.scale().max(0.1);
    let pill_h = metrics.pill_height();
    let pill_w_px = px(rest_width, scale).max(1);
    let pill_h_px = px(pill_h, scale).max(1);
    let margin_top_px = px(metrics.margin_top(), scale);

    let center_x = monitor.rect.left + monitor.rect.width() / 2;
    let glass_left = (center_x - pill_w_px / 2)
        .max(monitor.rect.left)
        .min((monitor.rect.right - pill_w_px).max(monitor.rect.left));
    let glass_top = monitor.rect.top + margin_top_px;
    let glass = Rect::from_xywh(glass_left, glass_top, pill_w_px, pill_h_px);

    let mx = px(metrics.window_margin_x_for(magnify_on), scale);
    let mt = px(metrics.window_margin_top(), scale);
    let mb = px(metrics.window_margin_bottom_for(show_tooltips, magnify_on), scale);

    let win_left = (glass.left - mx).max(monitor.rect.left);
    let win_right = (glass.right + mx).min(monitor.rect.right);
    let win_top = (glass.top - mt).max(monitor.rect.top);
    let win_bottom = (glass.bottom + mb).min(monitor.rect.bottom);
    let window = Rect::new(win_left, win_top, win_right.max(win_left + 1), win_bottom.max(win_top + 1));

    let origin_x = (glass.left - window.left) as f32 / scale;
    let origin_y = (glass.top - window.top) as f32 / scale;
    let max_glass_width_logical = (window.width() as f32 / scale - 8.0).max(rest_width);

    BarPlacement {
        window,
        glass,
        glass_origin_logical: [origin_x, origin_y],
        glass_size_logical: [rest_width, pill_h],
        max_glass_width_logical,
    }
}

// ---------------------------------------------------------------- monitor selection

/// Selects which monitors should display a launcher bar.
/// `Specific(name)` falls back to the primary monitor when that display is disconnected.
pub fn select_monitors(displays: &[Display], mode: &MonitorTarget) -> Vec<Display> {
    if displays.is_empty() {
        return Vec::new();
    }
    match mode {
        MonitorTarget::Primary => displays
            .iter()
            .find(|d| d.primary)
            .or_else(|| displays.first())
            .cloned()
            .into_iter()
            .collect(),
        MonitorTarget::All => displays.to_vec(),
        MonitorTarget::Specific(name) => {
            if let Some(found) = displays.iter().find(|d| d.name.eq_ignore_ascii_case(name.trim())) {
                vec![found.clone()]
            } else {
                displays
                    .iter()
                    .find(|d| d.primary)
                    .or_else(|| displays.first())
                    .cloned()
                    .into_iter()
                    .collect()
            }
        }
    }
}

// ---------------------------------------------------------------- auto-hide / smart-hide

/// Pure auto-hide / smart-hide transition decision.
/// Returns `Some(true)` to tuck away above the top edge, `Some(false)` to reveal, `None` to keep state.
#[allow(clippy::too_many_arguments)]
pub fn autohide_decision(
    mode: HideMode,
    tucked: bool,
    at_edge: bool,
    near: bool,
    kept: bool,
    covered: bool,
    away_since: Instant,
    now: Instant,
    hide_after: Duration,
) -> Option<bool> {
    match mode {
        HideMode::Off => tucked.then_some(false),
        HideMode::AutoHide => {
            if tucked {
                (at_edge || kept).then_some(false)
            } else if near || kept {
                None
            } else {
                (now.duration_since(away_since) >= hide_after).then_some(true)
            }
        }
        HideMode::SmartHide => {
            if tucked {
                (at_edge || kept || !covered).then_some(false)
            } else if near || kept || !covered {
                None
            } else {
                (now.duration_since(away_since) >= hide_after).then_some(true)
            }
        }
    }
}

/// Vertical Y offset (device px) for a top-edge slide animation: `0` when shown, negative when tucked.
pub fn slide_offset_top(screen: Rect, window_rect: Rect, p: f32) -> i32 {
    let travel = (window_rect.bottom - screen.top).max(0);
    -((travel as f32 * p.clamp(0.0, 1.0)).round() as i32)
}

// ---------------------------------------------------------------- icon reflection bitmap

/// Generates a vertically flipped reflection of the bottom ~35% of `src`, fading alpha smoothly
/// from `0.26` at the top row down to `0.0` at the bottom row. Ready for GPUI `RenderImage`.
pub fn make_reflection(src: &Bgra) -> Bgra {
    if src.width == 0 || src.height == 0 || src.data.len() < (src.width * src.height * 4) as usize {
        return Bgra { width: src.width.max(1), height: 1, data: vec![0; (src.width.max(1) * 4) as usize] };
    }
    let w = src.width as usize;
    let h = src.height as usize;
    let refl_h = ((h as f32 * 0.35).round() as usize).clamp(1, h);
    let mut data = vec![0u8; w * refl_h * 4];
    const MAX_ALPHA: f32 = 0.26;
    for ry in 0..refl_h {
        let sy = h - 1 - ry;
        let t = if refl_h <= 1 { 0.0 } else { ry as f32 / (refl_h - 1) as f32 };
        // Smooth quadratic fade-out toward the bottom of the reflection.
        let fade = MAX_ALPHA * (1.0 - t) * (1.0 - t);
        let src_row = &src.data[sy * w * 4..(sy + 1) * w * 4];
        let dst_row = &mut data[ry * w * 4..(ry + 1) * w * 4];
        for x in 0..w {
            let i = x * 4;
            dst_row[i] = src_row[i];
            dst_row[i + 1] = src_row[i + 1];
            dst_row[i + 2] = src_row[i + 2];
            dst_row[i + 3] = (src_row[i + 3] as f32 * fade).round().clamp(0.0, 255.0) as u8;
        }
    }
    Bgra { width: src.width, height: refl_h as u32, data }
}

// ---------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;

    fn disp(name: &str, left: i32, primary: bool) -> Display {
        Display {
            name: name.to_string(),
            info: MonitorInfo {
                handle: 0,
                rect: Rect::from_xywh(left, 0, 1920, 1080),
                work: Rect::from_xywh(left, 0, 1920, 1040),
                dpi: 96,
            },
            primary,
        }
    }

    #[test]
    fn json_round_trip_and_atomic_save_load() {
        let dir = std::env::temp_dir().join(format!("rf-lb-test-{}", new_id()));
        let path = dir.join(FILE);
        assert!(load(&path).items.is_empty());

        let file = LauncherBarFile {
            version: VERSION,
            items: vec![
                LauncherItem::Entry {
                    id: "1".into(),
                    name: "Steam".into(),
                    target: r"C:\Steam\steam.exe".into(),
                    args: "-silent".into(),
                    custom_icon: Some(r"C:\icons\steam.png".into()),
                    run_as_admin: true,
                },
                LauncherItem::Separator { id: "s1".into() },
            ],
        };
        save(&path, &file).expect("save should succeed");
        let loaded = load(&path);
        assert_eq!(loaded, file);
        assert!(!path.with_extension("json.tmp").exists(), "temp file should be gone after rename");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn entry_names_and_deduplication() {
        assert_eq!(display_name_for_path(Path::new(r"C:\Games\Valorant.lnk")), "Valorant");
        assert_eq!(display_name_for_path(Path::new(r"C:\Games\CS2.url")), "CS2");
        assert_eq!(display_name_for_path(Path::new(r"C:\Program Files\App\app.exe")), "app");
        assert_eq!(display_name_for_path(Path::new(r"C:\Users\Me\notes.txt")), "notes.txt");

        let items = vec![LauncherItem::Entry {
            id: "1".into(),
            name: "App".into(),
            target: r"C:\Tools\App.exe".into(),
            args: String::new(),
            custom_icon: None,
            run_as_admin: false,
        }];
        assert!(contains_target(&items, r"c:/tools/app.exe"));
        assert!(!contains_target(&items, r"c:\tools\other.exe"));

        // Ensure unique IDs even in a tight loop.
        let ids: std::collections::HashSet<_> = (0..10).map(|_| new_id()).collect();
        assert_eq!(ids.len(), 10);
    }

    #[test]
    fn mutations_work_cleanly() {
        let mut items = vec![
            LauncherItem::Entry {
                id: "a".into(),
                name: "A".into(),
                target: "a.exe".into(),
                args: String::new(),
                custom_icon: None,
                run_as_admin: false,
            },
            LauncherItem::Entry {
                id: "b".into(),
                name: "B".into(),
                target: "b.exe".into(),
                args: String::new(),
                custom_icon: None,
                run_as_admin: false,
            },
        ];
        insert_separator(&mut items, 1);
        assert!(items[1].is_separator());
        assert!(move_item(&mut items, 2, 0));
        assert_eq!(items[0].id(), "b");
        assert!(rename_at(&mut items, 0, "  Beta  "));
        assert!(matches!(&items[0], LauncherItem::Entry { name, .. } if name == "Beta"));
        assert!(set_custom_icon(&mut items, 0, Some(r"C:\b.png".into())));
        assert!(set_custom_icon(&mut items, 0, None));
        assert!(remove_at(&mut items, 2).is_some());
        assert_eq!(items.len(), 2);
    }

    #[test]
    fn parse_url_icon_handles_steam_utf16_missing_index_and_env() {
        let steam = "[InternetShortcut]\r\nURL=steam://rungameid/730\r\nIconFile=C:\\Steam\\games\\cs2.ico\r\nIconIndex=0\r\n";
        assert_eq!(parse_url_icon_text(steam), Some((r"C:\Steam\games\cs2.ico".into(), 0)));

        let no_idx = "[InternetShortcut]\nIconFile=%WINDIR%\\System32\\shell32.dll\n";
        let got = parse_url_icon_text_with(no_idx, |k| (k.eq_ignore_ascii_case("WINDIR")).then(|| r"C:\Windows".into()));
        assert_eq!(got, Some((r"C:\Windows\System32\shell32.dll".into(), 0)));

        let mut utf16 = vec![0xFFu8, 0xFE];
        for unit in "[InternetShortcut]\nIconFile=C:\\game.exe\nIconIndex=2\n".encode_utf16() {
            utf16.extend_from_slice(&unit.to_le_bytes());
        }
        let decoded = decode_url_bytes(&utf16);
        assert_eq!(parse_url_icon_text(&decoded), Some((r"C:\game.exe".into(), 2)));

        assert_eq!(parse_url_icon_text("[Other]\nIconFile=C:\\no.ico\n"), None);
    }

    #[test]
    fn layout_and_magnification_are_symmetric() {
        let metrics = BarMetrics::new(44.0, true, BarStyle::GlassPill);
        assert_eq!(metrics.pill_height(), 8.0 * 2.0 + 44.0 + 10.0);

        let (empty_spans, empty_w) = rest_layout(&[], &metrics, 1200.0);
        assert!(empty_spans.is_empty());
        assert_eq!(empty_w, BarMetrics::EMPTY_WIDTH);

        let slots = vec![BarSlot::Icon, BarSlot::Icon, BarSlot::Icon];
        let (rest, rest_w) = rest_layout(&slots, &metrics, 1200.0);
        assert_eq!(rest.len(), 3);
        let center_x = rest[1].0 + rest[1].1 * 0.5;
        let frame = magnified_frame(&slots, &rest, rest_w, center_x, 1.0, Strength::Full, 1200.0, &metrics);
        assert!(frame.width > rest_w);
        assert!((frame.left + (rest_w - frame.width) * -0.5).abs() < 0.01);
        assert!((frame.spans[0].1 - frame.spans[2].1).abs() < 0.01, "side icons grow symmetrically");
        assert!(frame.spans[1].1 > frame.spans[0].1, "hovered icon grows largest");
    }

    #[test]
    fn bar_placement_centers_on_primary_and_negative_origin_monitors() {
        let metrics = BarMetrics::new(44.0, false, BarStyle::GlassPill);
        let primary = MonitorInfo {
            handle: 1,
            rect: Rect::from_xywh(0, 0, 1920, 1080),
            work: Rect::from_xywh(0, 0, 1920, 1040),
            dpi: 96,
        };
        let p = bar_placement(&primary, 300.0, &metrics, true);
        assert_eq!(p.glass.top, 6);
        assert_eq!(p.glass.left + p.glass.right, 1920);
        assert!(p.window.covers(&p.glass));
        assert!(p.window.bottom > p.glass.bottom + 40);

        let left_mon = MonitorInfo {
            handle: 2,
            rect: Rect::from_xywh(-1920, 0, 1920, 1080),
            work: Rect::from_xywh(-1920, 0, 1920, 1040),
            dpi: 96,
        };
        let pl = bar_placement(&left_mon, 300.0, &metrics, true);
        assert_eq!(pl.glass.left + pl.glass.right, -1920);
        assert!(left_mon.rect.covers(&pl.window));
    }

    #[test]
    fn select_monitors_handles_all_modes_and_fallback() {
        let ds = vec![disp(r"\\.\DISPLAY1", 0, true), disp(r"\\.\DISPLAY2", 1920, false)];
        assert_eq!(select_monitors(&ds, &MonitorTarget::Primary).len(), 1);
        assert_eq!(select_monitors(&ds, &MonitorTarget::Primary)[0].name, r"\\.\DISPLAY1");
        assert_eq!(select_monitors(&ds, &MonitorTarget::All).len(), 2);
        assert_eq!(select_monitors(&ds, &MonitorTarget::Specific(r"\\.\DISPLAY2".into()))[0].name, r"\\.\DISPLAY2");
        assert_eq!(select_monitors(&ds, &MonitorTarget::Specific(r"\\.\DISPLAY9".into()))[0].name, r"\\.\DISPLAY1");
    }

    #[test]
    fn autohide_and_slide_offset_behave_as_specified() {
        let t0 = Instant::now();
        let delay = Duration::from_millis(800);
        // Off never tucks, and untucks if tucked.
        assert_eq!(autohide_decision(HideMode::Off, false, false, false, false, true, t0, t0 + delay, delay), None);
        assert_eq!(autohide_decision(HideMode::Off, true, false, false, false, true, t0, t0, delay), Some(false));
        // AutoHide tucks after delay when away and not kept.
        assert_eq!(autohide_decision(HideMode::AutoHide, false, false, false, false, true, t0, t0 + Duration::from_millis(400), delay), None);
        assert_eq!(autohide_decision(HideMode::AutoHide, false, false, false, false, true, t0, t0 + delay, delay), Some(true));
        assert_eq!(autohide_decision(HideMode::AutoHide, true, true, false, false, true, t0, t0, delay), Some(false));
        assert_eq!(autohide_decision(HideMode::AutoHide, true, false, false, false, true, t0, t0, delay), None);
        // SmartHide stays visible when uncovered, tucks when covered, reveals when uncovered again.
        assert_eq!(autohide_decision(HideMode::SmartHide, false, false, false, false, false, t0, t0 + delay, delay), None);
        assert_eq!(autohide_decision(HideMode::SmartHide, false, false, false, false, true, t0, t0 + delay, delay), Some(true));
        assert_eq!(autohide_decision(HideMode::SmartHide, true, false, false, false, false, t0, t0, delay), Some(false));

        let screen = Rect::from_xywh(0, 0, 1920, 1080);
        let win = Rect::from_xywh(500, 2, 1400, 120);
        assert_eq!(slide_offset_top(screen, win, 0.0), 0);
        assert_eq!(slide_offset_top(screen, win, 1.0), -122);
    }

    #[test]
    fn reflection_flips_and_fades_alpha_to_zero() {
        let mut data = Vec::with_capacity(4 * 10 * 4);
        for y in 0..10u8 {
            for _ in 0..4 {
                data.extend_from_slice(&[y * 20, 100, 200, 255]);
            }
        }
        let src = Bgra { width: 4, height: 10, data };
        let refl = make_reflection(&src);
        assert_eq!(refl.width, 4);
        assert_eq!(refl.height, 4); // round(10 * 0.35) = 4
        // Top row of reflection comes from bottom row of src (y = 9 -> B = 180).
        assert_eq!(refl.data[0], 180);
        // Top row alpha ~ 0.26 * 255 = 66; bottom row fades to 0.
        assert!((refl.data[3] as i32 - 66).abs() <= 1);
        assert_eq!(refl.data[refl.data.len() - 1], 0);
    }

    #[test]
    fn bar_placement_shrinks_swapchain_when_magnify_is_off() {
        let mon = MonitorInfo {
            handle: 1,
            rect: Rect::from_xywh(0, 0, 1920, 1080),
            work: Rect::from_xywh(0, 0, 1920, 1040),
            dpi: 96,
        };
        let metrics = BarMetrics::new(40.0, false, BarStyle::GlassPill);
        let mag = bar_placement_for(&mon, 300.0, &metrics, false, true);
        let flat = bar_placement_for(&mon, 300.0, &metrics, false, false);
        let flat_tips = bar_placement_for(&mon, 300.0, &metrics, true, false);
        assert_eq!(mag.glass, flat.glass);
        assert_eq!(mag.glass, flat_tips.glass);
        assert!(flat.window.width() < mag.window.width() - 80);
        assert!(flat.window.height() < mag.window.height() - 30);
        assert!(flat_tips.window.height() > flat.window.height());
    }
}
