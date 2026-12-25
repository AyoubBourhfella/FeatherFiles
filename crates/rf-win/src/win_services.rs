//! Explicit user-triggered stop / start helpers for optional Windows processes and services
//! (Explorer, Windows Search, SysMain, Widgets, Xbox Game Bar, Telemetry).
//!
//! Nothing here runs automatically or on the UI thread: every function is intended to be called
//! from a background worker strictly in response to a user button click in Settings.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Windows component or service that the user can force-stop or re-enable from Settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WinTarget {
    Explorer,
    Search,
    SysMain,
    Widgets,
    GameBar,
    Telemetry,
}

impl WinTarget {
    pub const fn index(self) -> usize {
        match self {
            Self::Explorer => 0,
            Self::Search => 1,
            Self::SysMain => 2,
            Self::Widgets => 3,
            Self::GameBar => 4,
            Self::Telemetry => 5,
        }
    }
}

const STATE_UNKNOWN: u8 = 0;
const STATE_STOPPED: u8 = 1;
const STATE_RUNNING: u8 = 2;

static STATE_CACHE: [AtomicU8; 6] = [
    AtomicU8::new(STATE_UNKNOWN),
    AtomicU8::new(STATE_UNKNOWN),
    AtomicU8::new(STATE_UNKNOWN),
    AtomicU8::new(STATE_UNKNOWN),
    AtomicU8::new(STATE_UNKNOWN),
    AtomicU8::new(STATE_UNKNOWN),
];
static LAST_REFRESH_MS: AtomicU64 = AtomicU64::new(0);
static REFRESH_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Returns the last probed running state without blocking (`None` until first probe finishes).
pub fn cached_state(target: WinTarget) -> Option<bool> {
    match STATE_CACHE[target.index()].load(Ordering::Relaxed) {
        STATE_RUNNING => Some(true),
        STATE_STOPPED => Some(false),
        _ => None,
    }
}

fn store_state(target: WinTarget, running: bool) -> bool {
    let next = if running { STATE_RUNNING } else { STATE_STOPPED };
    STATE_CACHE[target.index()].swap(next, Ordering::Relaxed) != next
}

/// True when states have never been probed or the cached snapshot is older than `max_age_ms`.
pub fn needs_refresh(max_age_ms: u64) -> bool {
    if REFRESH_IN_FLIGHT.load(Ordering::Relaxed) {
        return false;
    }
    let last = LAST_REFRESH_MS.load(Ordering::Relaxed);
    last == 0 || now_ms().saturating_sub(last) >= max_age_ms
}

/// Probes all targets once (single process snapshot + `sc.exe query` for services) and updates the cache.
/// Returns `true` if any target's state changed or if this was the initial probe.
pub fn refresh_all() -> bool {
    if REFRESH_IN_FLIGHT.swap(true, Ordering::AcqRel) {
        return false;
    }
    let mut changed = LAST_REFRESH_MS.load(Ordering::Relaxed) == 0;
    #[cfg(windows)]
    {
        let running_procs = snapshot_process_names();
        for meta in TARGETS {
            let svc_running = meta.service_name.is_some_and(|svc| {
                run_hidden("sc.exe", &["query", svc])
                    .map(|o| parse_sc_running(&String::from_utf8_lossy(&o.stdout)))
                    .unwrap_or(false)
            });
            let proc_running = !meta.processes.is_empty()
                && meta.processes.iter().any(|p| running_procs.iter().any(|r| r.eq_ignore_ascii_case(p)));
            if store_state(meta.id, svc_running || proc_running) {
                changed = true;
            }
        }
    }
    #[cfg(not(windows))]
    {
        for meta in TARGETS {
            if store_state(meta.id, false) {
                changed = true;
            }
        }
    }
    LAST_REFRESH_MS.store(now_ms(), Ordering::Release);
    REFRESH_IN_FLIGHT.store(false, Ordering::Release);
    changed
}

/// Static metadata for a controllable Windows component or service.
#[derive(Clone, Copy, Debug)]
pub struct TargetInfo {
    pub id: WinTarget,
    pub key: &'static str,
    pub service_name: Option<&'static str>,
    pub processes: &'static [&'static str],
    pub needs_admin: bool,
    pub can_start: bool,
}

pub const TARGETS: &[TargetInfo] = &[
    TargetInfo {
        id: WinTarget::Explorer,
        key: "explorer",
        service_name: None,
        processes: &["explorer.exe"],
        needs_admin: false,
        can_start: true,
    },
    TargetInfo {
        id: WinTarget::Search,
        key: "search",
        service_name: Some("WSearch"),
        processes: &["SearchHost.exe"],
        needs_admin: true,
        can_start: true,
    },
    TargetInfo {
        id: WinTarget::SysMain,
        key: "sysmain",
        service_name: Some("SysMain"),
        processes: &[],
        needs_admin: true,
        can_start: true,
    },
    TargetInfo {
        id: WinTarget::Widgets,
        key: "widgets",
        service_name: None,
        processes: &["Widgets.exe", "WidgetService.exe"],
        needs_admin: false,
        can_start: false,
    },
    TargetInfo {
        id: WinTarget::GameBar,
        key: "gamebar",
        service_name: None,
        processes: &["GameBar.exe", "GameBarPresenceWriter.exe"],
        needs_admin: false,
        can_start: false,
    },
    TargetInfo {
        id: WinTarget::Telemetry,
        key: "telemetry",
        service_name: Some("DiagTrack"),
        processes: &[],
        needs_admin: true,
        can_start: true,
    },
];

pub fn info(target: WinTarget) -> &'static TargetInfo {
    TARGETS.iter().find(|t| t.id == target).expect("every WinTarget is listed in TARGETS")
}

/// Parses `sc query <service>` output and returns `true` when the service is `RUNNING`.
pub fn parse_sc_running(output: &str) -> bool {
    output.lines().any(|line| {
        let up = line.trim().to_ascii_uppercase();
        up.starts_with("STATE") && up.contains("RUNNING")
    })
}

/// Builds a compact `cmd /C ...` script that stops the target's service/processes.
pub fn stop_script(target: WinTarget) -> String {
    let meta = info(target);
    let mut parts: Vec<String> = Vec::new();
    if let Some(svc) = meta.service_name {
        parts.push(format!("sc.exe stop {svc}"));
    }
    if !meta.processes.is_empty() {
        let mut args = String::from("taskkill.exe /F");
        for proc in meta.processes {
            args.push_str(&format!(" /IM {proc}"));
        }
        parts.push(args);
    }
    parts.join(" & ")
}

/// Builds a compact `cmd /C ...` script that re-enables and starts a service target.
pub fn start_service_script(target: WinTarget) -> Option<String> {
    let svc = info(target).service_name?;
    Some(format!("sc.exe config {svc} start= delayed-auto & sc.exe start {svc}"))
}

#[cfg(windows)]
fn run_hidden(program: &str, args: &[&str]) -> std::io::Result<std::process::Output> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    std::process::Command::new(program)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
}

#[cfg(windows)]
fn run_elevated_cmd(script: &str) -> Result<(), String> {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
    use windows::core::{PCWSTR, w};

    let params: Vec<u16> = format!("/C {script}").encode_utf16().chain(std::iter::once(0)).collect();
    let res = unsafe {
        ShellExecuteW(
            None,
            w!("runas"),
            w!("cmd.exe"),
            PCWSTR(params.as_ptr()),
            PCWSTR::null(),
            SW_HIDE,
        )
    };
    if (res.0 as isize) <= 32 {
        Err(format!("elevation refused or failed ({})", res.0 as isize))
    } else {
        Ok(())
    }
}

/// Stops the requested target (elevates via UAC prompt only if a service command gets Access Denied).
#[cfg(windows)]
pub fn stop_target(target: WinTarget) -> Result<(), String> {
    let script = stop_script(target);
    let out = run_hidden("cmd.exe", &["/C", &script]).map_err(|e| e.to_string())?;
    let combined = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let access_denied = info(target).needs_admin
        && !out.status.success()
        && (combined.contains("ERROR 5")
            || combined.contains("Access is denied")
            || combined.contains("5:")
            || out.status.code() == Some(5));
    if access_denied {
        run_elevated_cmd(&script)
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
pub fn stop_target(_target: WinTarget) -> Result<(), String> {
    Ok(())
}

/// Starts or re-enables the requested target (`explorer.exe` directly, services via `sc.exe`).
#[cfg(windows)]
pub fn start_target(target: WinTarget) -> Result<(), String> {
    if target == WinTarget::Explorer {
        if is_running(WinTarget::Explorer) {
            return Ok(());
        }
        let root = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        std::process::Command::new(root.join("explorer.exe"))
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())?;
        return Ok(());
    }
    let Some(script) = start_service_script(target) else {
        return Ok(());
    };
    let out = run_hidden("cmd.exe", &["/C", &script]).map_err(|e| e.to_string())?;
    let combined = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let access_denied = !out.status.success()
        && (combined.contains("ERROR 5")
            || combined.contains("Access is denied")
            || combined.contains("5:")
            || out.status.code() == Some(5));
    if access_denied {
        run_elevated_cmd(&script)
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
pub fn start_target(_target: WinTarget) -> Result<(), String> {
    Ok(())
}

/// Force-stops the non-essential background services/hosts (Search, SysMain, Widgets, Game Bar, Telemetry).
/// Deliberately excludes `Explorer` so the user's taskbar/desktop is never killed unless clicked explicitly.
pub fn stop_background_bundle() -> Vec<(&'static str, Result<(), String>)> {
    #[cfg(windows)]
    {
        let script = [WinTarget::Search, WinTarget::SysMain, WinTarget::Telemetry]
            .into_iter()
            .map(stop_script)
            .chain([stop_script(WinTarget::Widgets), stop_script(WinTarget::GameBar)])
            .collect::<Vec<_>>()
            .join(" & ");
        let out = run_hidden("cmd.exe", &["/C", &script]);
        match out {
            Ok(o) => {
                let combined = format!("{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
                if !o.status.success() && (combined.contains("ERROR 5") || combined.contains("Access is denied")) {
                    let res = run_elevated_cmd(&script);
                    vec![("bundle", res)]
                } else {
                    vec![("bundle", Ok(()))]
                }
            }
            Err(e) => vec![("bundle", Err(e.to_string()))],
        }
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Re-enables Explorer (if stopped) and core services (`Search`, `SysMain`).
pub fn start_core_bundle() -> Result<(), String> {
    let _ = start_target(WinTarget::Explorer);
    #[cfg(windows)]
    {
        let script = [WinTarget::Search, WinTarget::SysMain]
            .into_iter()
            .filter_map(start_service_script)
            .collect::<Vec<_>>()
            .join(" & ");
        let out = run_hidden("cmd.exe", &["/C", &script]).map_err(|e| e.to_string())?;
        let combined = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        if !out.status.success() && (combined.contains("ERROR 5") || combined.contains("Access is denied")) {
            return run_elevated_cmd(&script);
        }
    }
    Ok(())
}

/// Checks whether a target's process or Windows service is currently running.
#[cfg(windows)]
pub fn is_running(target: WinTarget) -> bool {
    let meta = info(target);
    if let Some(svc) = meta.service_name {
        if let Ok(out) = run_hidden("sc.exe", &["query", svc]) {
            if parse_sc_running(&String::from_utf8_lossy(&out.stdout)) {
                return true;
            }
        }
    }
    if meta.processes.is_empty() {
        return false;
    }
    let names: Vec<String> = meta.processes.iter().map(|p| p.to_ascii_lowercase()).collect();
    any_process_running(&names)
}

#[cfg(not(windows))]
pub fn is_running(_target: WinTarget) -> bool {
    false
}

#[cfg(windows)]
fn snapshot_process_names() -> Vec<String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
    };

    let mut out = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return out;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
                out.push(String::from_utf16_lossy(&entry.szExeFile[..len]));
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    out
}

#[cfg(windows)]
fn any_process_running(targets_lower: &[String]) -> bool {
    let procs = snapshot_process_names();
    procs.iter().any(|name| {
        let lower = name.to_ascii_lowercase();
        targets_lower.iter().any(|t| t == &lower)
    })
}

#[cfg(test)]
mod tests {
    use super::{TARGETS, WinTarget, cached_state, info, parse_sc_running, start_service_script, stop_script, store_state};

    #[test]
    fn parses_sc_query_running_state() {
        let running = "SERVICE_NAME: WSearch\n        STATE              : 4  RUNNING\n";
        let stopped = "SERVICE_NAME: WSearch\n        STATE              : 1  STOPPED\n";
        assert!(parse_sc_running(running));
        assert!(!parse_sc_running(stopped));
        assert!(!parse_sc_running(""));
    }

    #[test]
    fn builds_expected_stop_and_start_scripts() {
        assert_eq!(stop_script(WinTarget::Explorer), "taskkill.exe /F /IM explorer.exe");
        assert!(stop_script(WinTarget::Search).contains("sc.exe stop WSearch"));
        assert!(stop_script(WinTarget::Search).contains("SearchHost.exe"));
        assert_eq!(start_service_script(WinTarget::Explorer), None);
        assert!(start_service_script(WinTarget::Search).unwrap().contains("sc.exe start WSearch"));
        assert_eq!(TARGETS.len(), 6);
        assert!(info(WinTarget::SysMain).needs_admin);
    }

    #[test]
    fn caches_state_per_target_with_unique_indices() {
        let mut indices: Vec<usize> = TARGETS.iter().map(|t| t.id.index()).collect();
        indices.sort_unstable();
        assert_eq!(indices, vec![0, 1, 2, 3, 4, 5]);

        let _ = store_state(WinTarget::Widgets, true);
        assert_eq!(cached_state(WinTarget::Widgets), Some(true));
        assert!(store_state(WinTarget::Widgets, false));
        assert_eq!(cached_state(WinTarget::Widgets), Some(false));
    }
}
