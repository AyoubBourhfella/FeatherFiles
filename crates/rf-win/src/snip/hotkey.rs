//! Kernel-level `Win+Shift+S` hotkey fallback for the screen snip (`rf_win::snip`).
//!
//! WHY: When the administrator helper's elevated keyboard hook is not running, a medium-IL `WH_KEYBOARD_LL` hook does not receive
//! keystrokes while an elevated window (such as Task Manager) holds the foreground. In shell-replacement mode (Explorer absent),
//! Windows has nothing registered on `Win+Shift+S`, so registering it via `RegisterHotKey` on a hidden message-only window lets
//! `win32k` deliver `WM_HOTKEY` regardless of foreground UIPI level, at zero idle CPU cost.

use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey, UnregisterHotKey,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, GetMessageW, HWND_MESSAGE, MSG, PM_NOREMOVE, PeekMessageW,
    PostThreadMessageW, TranslateMessage, WINDOW_EX_STYLE, WM_HOTKEY, WM_QUIT, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::w;

const SNIP_HOTKEY_ID: i32 = 0x5253; // "RS"
const VK_S: u32 = 0x53;
/// Virtual-key code for PrintScreen (`VK_SNAPSHOT`).
pub const VK_SNAPSHOT: u32 = 0x2C;

/// Registered `Win+Shift+S` hotkey thread. Dropping it unregisters the hotkey and stops the thread.
pub struct SnipHotkey {
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
}

impl SnipHotkey {
    /// Registers `Win+Shift+S` with `MOD_NOREPEAT` on a dedicated message-only window thread.
    /// Returns `None` if Windows refuses (e.g., Explorer or another program already registered it).
    pub fn start(on_trigger: Arc<dyn Fn() + Send + Sync>) -> Option<Self> {
        Self::start_with(MOD_WIN | MOD_SHIFT, VK_S, on_trigger)
    }

    /// Registers an arbitrary modifier + virtual-key shortcut with `MOD_NOREPEAT` on a dedicated message-only window thread.
    pub fn start_combo(mods: HOT_KEY_MODIFIERS, vk: u32, on_trigger: Arc<dyn Fn() + Send + Sync>) -> Option<Self> {
        Self::start_with(mods, vk, on_trigger)
    }

    /// Parses a snip shortcut specification (`"printscreen"`/`"prtsc"` without modifiers, or a GPUI combo like `"ctrl-alt-s"`).
    pub fn parse_snip_shortcut(spec: &str) -> Option<(HOT_KEY_MODIFIERS, u32)> {
        let trimmed = spec.trim().to_ascii_lowercase();
        if trimmed.is_empty() {
            return None;
        }
        if matches!(trimmed.as_str(), "printscreen" | "prtsc" | "print_screen" | "print screen") {
            return Some((HOT_KEY_MODIFIERS(0), VK_SNAPSHOT));
        }
        crate::hotkey::parse(&trimmed)
    }

    fn start_with(mods: HOT_KEY_MODIFIERS, vk: u32, on_trigger: Arc<dyn Fn() + Send + Sync>) -> Option<Self> {
        let (tx, rx) = std::sync::mpsc::channel::<Option<u32>>();
        let thread = std::thread::Builder::new()
            .name("rf-snip-hotkey".into())
            .spawn(move || {
                let Ok(hwnd) = (unsafe {
                    CreateWindowExW(
                        WINDOW_EX_STYLE(WS_EX_TOOLWINDOW.0),
                        w!("STATIC"),
                        w!("rf-snip-hotkey"),
                        WS_POPUP,
                        0,
                        0,
                        0,
                        0,
                        Some(HWND_MESSAGE),
                        None,
                        None,
                        None,
                    )
                }) else {
                    let _ = tx.send(None);
                    return;
                };
                if unsafe { RegisterHotKey(Some(hwnd), SNIP_HOTKEY_ID, mods | MOD_NOREPEAT, vk) }.is_err() {
                    unsafe {
                        let _ = DestroyWindow(hwnd);
                    }
                    let _ = tx.send(None);
                    return;
                }
                let mut probe = MSG::default();
                unsafe {
                    let _ = PeekMessageW(&mut probe, None, 0, 0, PM_NOREMOVE);
                }
                let _ = tx.send(Some(unsafe { GetCurrentThreadId() }));
                let mut msg = MSG::default();
                while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
                    if msg.message == WM_HOTKEY && msg.wParam.0 as i32 == SNIP_HOTKEY_ID {
                        on_trigger();
                        continue;
                    }
                    unsafe {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
                unsafe {
                    let _ = UnregisterHotKey(Some(hwnd), SNIP_HOTKEY_ID);
                    let _ = DestroyWindow(hwnd);
                }
            })
            .ok()?;

        match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Some(thread_id)) => Some(SnipHotkey { thread_id, thread: Some(thread) }),
            _ => {
                let _ = thread.join();
                None
            }
        }
    }
}

impl Drop for SnipHotkey {
    fn drop(&mut self) {
        if self.thread_id != 0 {
            unsafe {
                let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::Input::KeyboardAndMouse::{MOD_ALT, MOD_CONTROL};

    #[test]
    fn hotkey_thread_starts_and_drops_cleanly_on_unused_combo() {
        // Uses an unused combo (Ctrl+Alt+Shift+F23) so Win+Shift+S is never touched during tests.
        const VK_F23: u32 = 0x86;
        let hk = SnipHotkey::start_with(MOD_CONTROL | MOD_ALT | MOD_SHIFT, VK_F23, Arc::new(|| {}));
        assert!(hk.is_some(), "unused hotkey should register and start cleanly");
        drop(hk);
    }

    #[test]
    fn parses_printscreen_and_modifier_combos_for_snip_shortcut() {
        assert_eq!(SnipHotkey::parse_snip_shortcut(""), None);
        assert_eq!(SnipHotkey::parse_snip_shortcut("  "), None);
        assert_eq!(SnipHotkey::parse_snip_shortcut("PrintScreen"), Some((HOT_KEY_MODIFIERS(0), VK_SNAPSHOT)));
        assert_eq!(SnipHotkey::parse_snip_shortcut("prtsc"), Some((HOT_KEY_MODIFIERS(0), VK_SNAPSHOT)));
        assert_eq!(SnipHotkey::parse_snip_shortcut("ctrl-alt-s"), Some((MOD_CONTROL | MOD_ALT, 0x53)));
        assert_eq!(SnipHotkey::parse_snip_shortcut("s"), None);
    }
}
