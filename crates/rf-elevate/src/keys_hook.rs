//! Elevated low-level keyboard hook server and client (`rf-elevate`).
//!
//! Runs inside `rustyfiles-elevated.exe` (High IL) when requested over the admin pipe (`Request::KeyHook`) so `Win`,
//! `Win+E`, `Win+S`, `Win+D`, `Win+1..9`, `Win+Shift+S`, `Win+R/I/X/Space/./V`, and `Alt+Tab` keep working even when
//! an elevated window (such as Task Manager) holds the foreground.
//!
//! Security rules (same as `rf_win::winkey`):
//! - Never logs, buffers, or forwards raw virtual-key codes, scan codes, or typed text over the pipe.
//! - Only pushes `Posted` event codes (32-bit action enums) when a configured shortcut triggers.
//! - Never swallows modifiers (`Win`, `Alt`, `Shift`, `Ctrl`); fails open whenever the UI heartbeat is stale.

use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, HANDLE, LPARAM, LRESULT,
    WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::Security::SECURITY_ATTRIBUTES;
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_FLAGS_AND_ATTRIBUTES, FILE_GENERIC_READ,
    FILE_GENERIC_WRITE, FILE_SHARE_NONE, OPEN_EXISTING, PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_IDENTIFICATION,
    SECURITY_SQOS_PRESENT, WriteFile,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
    PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::Threading::{
    AttachThreadInput, CreateEventW, GetCurrentThread, GetCurrentThreadId, ResetEvent, SetThreadPriority,
    THREAD_PRIORITY_TIME_CRITICAL, WaitForSingleObject,
};
use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, CallNextHookEx, DispatchMessageW, GetForegroundWindow, GetMessageW,
    GetWindowThreadProcessId, KBDLLHOOKSTRUCT, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, SetWindowsHookExW,
    TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_KEYDOWN, WM_QUIT, WM_SYSKEYDOWN,
};
use windows::core::HSTRING;

use crate::keys_proto::{CTRL_FRAME_LEN, EVENT_FRAME_LEN, KeysCtrl, KeysState};
use crate::pipe_sddl;
use crate::switcher::chord::{Chord, Effect, Key, KeyInput};
use crate::win::{CallError, Sd, installed_exe, same_file, server_image, user_sid};
use crate::winkey::machine::{
    Combo, VK_D, VK_E, VK_I, VK_LWIN, VK_OEM_PERIOD, VK_Q, VK_R, VK_RWIN, VK_S, VK_SPACE, VK_V, VK_X, WinMachine,
    WinOutcome, is_win,
};
use crate::winkey::mask::{MASK_TAG, MaskSender, SendInputMask};
use crate::winkey::queue::Posted;
use crate::winkey::shared::{Clock, HEARTBEAT_EVERY_MS, Shared, Tracked};

// ---------------------------------------------------------------- key translation & state machine

const VK_TAB: u32 = 0x09;
const VK_RETURN: u32 = 0x0D;
const VK_SHIFT: u32 = 0x10;
const VK_CONTROL: u32 = 0x11;
const VK_MENU: u32 = 0x12;
const VK_ESCAPE: u32 = 0x1B;
const VK_LEFT: u32 = 0x25;
const VK_UP: u32 = 0x26;
const VK_RIGHT: u32 = 0x27;
const VK_DOWN: u32 = 0x28;
const VK_DELETE: u32 = 0x2E;
const VK_W: u32 = 0x57;
const VK_LSHIFT: u32 = 0xA0;
const VK_RSHIFT: u32 = 0xA1;
const VK_LCONTROL: u32 = 0xA2;
const VK_RCONTROL: u32 = 0xA3;
const VK_LMENU: u32 = 0xA4;
const VK_RMENU: u32 = 0xA5;

const SCAN_ABOVE_TAB: u32 = 0x29;
const LLKHF_INJECTED: u32 = 0x10;
const LLKHF_ALTDOWN: u32 = 0x20;

const COMBO_NONE: u8 = 0;
const COMBO_PHYSICAL: u8 = 1;
const COMBO_INJECTED: u8 = 2;

fn is_modifier(vk: u32) -> bool {
    matches!(vk, VK_SHIFT | VK_LSHIFT | VK_RSHIFT | VK_CONTROL | VK_LCONTROL | VK_RCONTROL | VK_MENU | VK_LMENU | VK_RMENU)
}

fn key_of(vk: u32, scan: u32) -> Key {
    match vk {
        _ if scan == SCAN_ABOVE_TAB && !is_modifier(vk) => Key::Grave,
        VK_TAB => Key::Tab,
        VK_LEFT => Key::Left,
        VK_RIGHT => Key::Right,
        VK_UP => Key::Up,
        VK_DOWN => Key::Down,
        VK_RETURN => Key::Enter,
        VK_ESCAPE => Key::Escape,
        VK_DELETE | VK_W => Key::Close,
        VK_MENU | VK_LMENU | VK_RMENU => Key::Alt,
        _ => Key::Other,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Mods {
    lshift: bool,
    rshift: bool,
    lctrl: bool,
    rctrl: bool,
}

impl Mods {
    fn seeded(lshift: bool, rshift: bool, lctrl: bool, rctrl: bool) -> Self {
        Mods { lshift, rshift, lctrl, rctrl }
    }

    fn observe(&mut self, vk: u32, down: bool) {
        match vk {
            VK_LSHIFT | VK_SHIFT => self.lshift = down,
            VK_RSHIFT => self.rshift = down,
            VK_LCONTROL | VK_CONTROL => self.lctrl = down,
            VK_RCONTROL => self.rctrl = down,
            _ => {}
        }
    }

    fn shift(&self) -> bool {
        self.lshift || self.rshift
    }

    fn ctrl(&self) -> bool {
        self.lctrl || self.rctrl
    }

    fn reconcile_released(&mut self, vk: u32, down: bool, is_down: &dyn Fn(u32) -> bool) {
        if self.lshift && !(down && matches!(vk, VK_LSHIFT | VK_SHIFT)) && !is_down(VK_LSHIFT) && !is_down(VK_SHIFT) {
            self.lshift = false;
        }
        if self.rshift && !(down && vk == VK_RSHIFT) && !is_down(VK_RSHIFT) && !is_down(VK_SHIFT) {
            self.rshift = false;
        }
        if self.lctrl && !(down && matches!(vk, VK_LCONTROL | VK_CONTROL)) && !is_down(VK_LCONTROL) && !is_down(VK_CONTROL) {
            self.lctrl = false;
        }
        if self.rctrl && !(down && vk == VK_RCONTROL) && !is_down(VK_RCONTROL) && !is_down(VK_CONTROL) {
            self.rctrl = false;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RawKey {
    pub vk: u32,
    pub scan: u32,
    pub flags: u32,
    pub extra: usize,
    pub down: bool,
    pub mods: Mods,
}

impl RawKey {
    const fn raw_injected(&self) -> bool {
        self.flags & LLKHF_INJECTED != 0
    }

    const fn self_injected(&self) -> bool {
        self.raw_injected() && self.extra == MASK_TAG
    }

    const fn injected(&self) -> bool {
        self.raw_injected() && (self.extra == MASK_TAG || self.scan == 0)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct RawTracker {
    mods: Mods,
}

impl RawTracker {
    const fn seeded(mods: Mods) -> Self {
        RawTracker { mods }
    }

    fn observe_ex(&mut self, vk: u32, scan: u32, flags: u32, extra: usize, down: bool) -> RawKey {
        self.mods.observe(vk, down);
        RawKey { vk, scan, flags, extra, down, mods: self.mods }
    }

    fn reconcile_released(&mut self, vk: u32, down: bool, is_down: &dyn Fn(u32) -> bool) {
        self.mods.reconcile_released(vk, down, is_down);
    }
}

fn translate_raw(k: &RawKey) -> KeyInput {
    let key = match key_of(k.vk, k.scan) {
        Key::Alt => Key::Alt,
        _ if k.down && k.mods.ctrl() => Key::Other,
        other => other,
    };
    KeyInput { key, down: k.down, shift: k.mods.shift(), alt: k.flags & LLKHF_ALTDOWN != 0, injected: k.injected() }
}

#[derive(Clone, Copy, Debug, Default)]
struct Held {
    lwin: bool,
    rwin: bool,
    lalt: bool,
    ralt: bool,
}

impl Held {
    fn tracked(&self) -> Tracked {
        Tracked { win: self.lwin || self.rwin, alt: self.lalt || self.ralt }
    }
}

pub(crate) struct ElevatedLayer {
    shared: Arc<Shared>,
    mask: Arc<dyn MaskSender>,
    win: WinMachine,
    chord: Chord,
    seq: u16,
    given_up: bool,
    held: Held,
    combo_down: [u8; 19],
    win_hold_physical: bool,
    combo_masked: bool,
}

impl ElevatedLayer {
    pub(crate) fn new(shared: Arc<Shared>, mask: Arc<dyn MaskSender>, win_left: bool, win_right: bool) -> Self {
        ElevatedLayer {
            shared,
            mask,
            win: WinMachine::seeded(win_left, win_right),
            chord: Chord::new(),
            seq: 0,
            given_up: false,
            held: Held { lwin: win_left, rwin: win_right, ..Held::default() },
            combo_down: [COMBO_NONE; 19],
            win_hold_physical: false,
            combo_masked: false,
        }
    }

    pub(crate) fn on_event(&mut self, k: &RawKey, is_down: &dyn Fn(u32) -> bool) -> bool {
        self.shared.note_hook_called();
        let mut k = *k;
        k.mods.reconcile_released(k.vk, k.down, is_down);
        let k = &k;

        if let Some(r) = self.shared.take_reset()
            && r.seq == self.seq
        {
            self.chord.closed_elsewhere();
            if r.give_up {
                self.given_up = true;
            }
        }

        let stand_down = self.shared.standing_down();
        let stale = self.shared.stale();
        let log_only = self.shared.log_only();

        if let Some(slot) = combo_slot(k.vk)
            && self.combo_down[slot] != COMBO_NONE
        {
            if !k.self_injected() {
                let matches_source = if self.combo_down[slot] == COMBO_PHYSICAL { !k.raw_injected() } else { !k.injected() };
                if matches_source {
                    if !k.down {
                        self.combo_down[slot] = COMBO_NONE;
                        self.win.feed(k.vk, false, false, false);
                    }
                    return !log_only;
                }
            }
        }

        let mut taken = false;
        let win_key = self.shared.win_on();
        if (win_key || self.shared.win_e_on() || self.shared.search_on()) && !stale {
            if !k.self_injected() {
                let shell_combos = win_key && self.shared.combos_on();
                let effective_injected = k.injected() || (k.raw_injected() && !is_win(k.vk) && self.win.any_down() && self.win_hold_physical);
                if k.down
                    && !effective_injected
                    && (is_win(k.vk) || (combo_slot(k.vk).is_some() && (shell_combos || !matches!(k.vk, VK_OEM_PERIOD | VK_V | VK_SPACE))))
                    && self.win.any_down()
                    && !is_down(VK_LWIN)
                    && !is_down(VK_RWIN)
                {
                    self.win.forget_held();
                    self.win_hold_physical = false;
                    self.held.lwin = false;
                    self.held.rwin = false;
                    self.shared.set_believed(self.held.tracked());
                }
                let was_down = self.win.any_down();
                let alt = k.flags & LLKHF_ALTDOWN != 0;
                let modifier_held = k.mods.shift() || k.mods.ctrl() || alt;
                let shift_only = k.mods.shift() && !k.mods.ctrl() && !alt;
                match self.win.feed_ex(k.vk, k.down, effective_injected, modifier_held, shift_only, shell_combos) {
                    WinOutcome::Tap if win_key => {
                        self.send_mask(log_only);
                        self.shared.post(Posted::StartTap);
                    }
                    WinOutcome::Combo(c)
                        if (shell_combos && c != Combo::Search)
                            || (c == Combo::Explorer && self.shared.win_e_on())
                            || (matches!(c, Combo::App(_)) && win_key && self.shared.digits_on())
                            || (c == Combo::Search && self.shared.search_on()) =>
                    {
                        if !self.combo_masked {
                            self.combo_masked = true;
                            self.send_mask(log_only);
                        }
                        if let Some(slot) = combo_slot(k.vk) {
                            self.combo_down[slot] = if k.raw_injected() { COMBO_INJECTED } else { COMBO_PHYSICAL };
                        }
                        self.shared.post(Posted::WinCombo(c));
                        taken = true;
                    }
                    _ => {}
                }
                if !was_down && self.win.any_down() && is_win(k.vk) && k.down && !effective_injected {
                    self.win_hold_physical = !k.raw_injected();
                }
                if !self.win.any_down() {
                    self.combo_masked = false;
                    self.win_hold_physical = false;
                }
            }
        } else if !k.self_injected() {
            self.win.observe_unseen(k.vk, k.down, k.injected());
            if !self.win.any_down() {
                self.combo_masked = false;
                self.win_hold_physical = false;
            }
        }

        if taken {
            return !log_only;
        }

        let swallow = self.chord_step(k, stand_down, log_only);
        let swallow = swallow && !log_only;
        self.note(k, swallow);
        self.shared.set_chord_held(self.chord.is_open_held());
        swallow
    }

    fn chord_step(&mut self, k: &RawKey, stand_down: bool, log_only: bool) -> bool {
        let input = translate_raw(k);
        if !k.down {
            let r = self.chord.feed(input);
            if input.key == Key::Alt && !input.injected {
                self.given_up = false;
            }
            if r.mask_alt {
                self.send_mask(log_only);
            }
            if let Some(e) = r.effect {
                self.post_effect(e);
            }
            return r.swallow;
        }
        if self.shared.alt_on() && !stand_down && !self.given_up {
            let r = self.chord.feed(input);
            if let Some(e) = r.effect {
                if matches!(e, Effect::Open { .. }) {
                    self.seq = self.shared.next_seq();
                }
                self.post_effect(e);
            }
            return r.swallow;
        }
        if self.chord.is_open() {
            self.chord.closed_elsewhere();
            self.shared.post(Posted::Lost);
        }
        false
    }

    fn post_effect(&self, effect: Effect) {
        self.shared.post(Posted::Chord { effect, seq: self.seq });
    }

    fn send_mask(&self, log_only: bool) {
        if !log_only && !self.mask.send() {
            self.shared.note_mask_failed();
        }
    }

    fn note(&mut self, k: &RawKey, swallowed: bool) {
        if swallowed {
            return;
        }
        let slot = match k.vk {
            VK_LWIN => &mut self.held.lwin,
            VK_RWIN => &mut self.held.rwin,
            VK_LMENU | VK_MENU => &mut self.held.lalt,
            VK_RMENU => &mut self.held.ralt,
            _ => return,
        };
        if *slot != k.down {
            *slot = k.down;
            self.shared.set_believed(self.held.tracked());
        }
    }
}

fn combo_slot(vk: u32) -> Option<usize> {
    match vk {
        VK_E => Some(0),
        VK_D => Some(1),
        VK_S => Some(2),
        0x31..=0x39 => Some(3 + (vk - 0x31) as usize),
        VK_OEM_PERIOD => Some(12),
        VK_V => Some(13),
        VK_R => Some(14),
        VK_SPACE => Some(15),
        VK_I => Some(16),
        VK_X => Some(17),
        VK_Q => Some(18),
        _ => None,
    }
}

// ---------------------------------------------------------------- overlapped named pipe helpers

struct OvEvent(HANDLE);

impl OvEvent {
    fn new() -> Option<Self> {
        let h = unsafe { CreateEventW(None, true, false, None) }.ok()?;
        (!h.is_invalid()).then_some(OvEvent(h))
    }
}

impl Drop for OvEvent {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn read_exact_ov(pipe: HANDLE, ev: HANDLE, mut buf: &mut [u8]) -> bool {
    while !buf.is_empty() {
        if unsafe { ResetEvent(ev) }.is_err() {
            return false;
        }
        let mut ov = OVERLAPPED { hEvent: ev, ..Default::default() };
        let res = unsafe { ReadFile(pipe, Some(buf), None, Some(&mut ov)) };
        let mut n = 0u32;
        match res {
            Ok(()) => {
                if unsafe { GetOverlappedResult(pipe, &ov, &mut n, false) }.is_err() || n == 0 {
                    return false;
                }
            }
            Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {
                if unsafe { GetOverlappedResult(pipe, &ov, &mut n, true) }.is_err() || n == 0 {
                    return false;
                }
            }
            Err(_) => return false,
        }
        buf = &mut buf[n as usize..];
    }
    true
}

fn write_all_ov(pipe: HANDLE, ev: HANDLE, mut buf: &[u8]) -> bool {
    while !buf.is_empty() {
        if unsafe { ResetEvent(ev) }.is_err() {
            return false;
        }
        let mut ov = OVERLAPPED { hEvent: ev, ..Default::default() };
        let res = unsafe { WriteFile(pipe, Some(buf), None, Some(&mut ov)) };
        let mut n = 0u32;
        match res {
            Ok(()) => {
                if unsafe { GetOverlappedResult(pipe, &ov, &mut n, false) }.is_err() || n == 0 {
                    return false;
                }
            }
            Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {
                if unsafe { GetOverlappedResult(pipe, &ov, &mut n, true) }.is_err() || n == 0 {
                    return false;
                }
            }
            Err(_) => return false,
        }
        buf = &buf[n as usize..];
    }
    true
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ConnectWait {
    Connected,
    TimedOut,
    Error,
}

fn connect_ov(pipe: HANDLE, ev: HANDLE, timeout_ms: u32) -> ConnectWait {
    if unsafe { ResetEvent(ev) }.is_err() {
        return ConnectWait::Error;
    }
    let mut ov = OVERLAPPED { hEvent: ev, ..Default::default() };
    match unsafe { ConnectNamedPipe(pipe, Some(&mut ov)) } {
        Ok(()) => ConnectWait::Connected,
        Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => ConnectWait::Connected,
        Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {
            if unsafe { WaitForSingleObject(ev, timeout_ms) } == WAIT_OBJECT_0 {
                let mut n = 0u32;
                if unsafe { GetOverlappedResult(pipe, &ov, &mut n, false) }.is_ok() {
                    ConnectWait::Connected
                } else {
                    ConnectWait::Error
                }
            } else {
                // Drain cancelled I/O before `ov` leaves the stack frame.
                let _ = unsafe { CancelIoEx(pipe, Some(&ov)) };
                let mut n = 0u32;
                let _ = unsafe { GetOverlappedResult(pipe, &ov, &mut n, true) };
                ConnectWait::TimedOut
            }
        }
        Err(_) => ConnectWait::Error,
    }
}

// ---------------------------------------------------------------- WH_KEYBOARD_LL hook thread

fn async_down(vk: u32) -> bool {
    (unsafe { GetAsyncKeyState(vk as i32) } as u16 & 0x8000) != 0
}

struct HookCtx {
    tracker: RefCell<RawTracker>,
    layer: RefCell<ElevatedLayer>,
}

static HOOK_CTX: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

struct HookCtxGuard;

impl Drop for HookCtxGuard {
    fn drop(&mut self) {
        HOOK_CTX.store(std::ptr::null_mut(), Ordering::SeqCst);
    }
}

unsafe extern "system" fn hook_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 {
        let ptr = HOOK_CTX.load(Ordering::Acquire) as *const HookCtx;
        if !ptr.is_null() {
            // SAFETY: `ptr` points to the stack-pinned `HookCtx` of this hook thread while the hook is active,
            // cleared on exit before the stack frame unwinds.
            let ctx = unsafe { &*ptr };
            let info = unsafe { &*(lp.0 as *const KBDLLHOOKSTRUCT) };
            let down = matches!(wp.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
            let swallow = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let Ok(mut tracker) = ctx.tracker.try_borrow_mut() else { return false };
                tracker.reconcile_released(info.vkCode, down, &async_down);
                let raw = tracker.observe_ex(info.vkCode, info.scanCode, info.flags.0, info.dwExtraInfo, down);
                let Ok(mut layer) = ctx.layer.try_borrow_mut() else { return false };
                layer.on_event(&raw, &async_down)
            }))
            .unwrap_or(false);
            if swallow {
                return LRESULT(1);
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wp, lp) }
}

fn post_quit(thread_id: u32) {
    if thread_id != 0 {
        unsafe {
            let _ = PostThreadMessageW(thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}

// ---------------------------------------------------------------- foreground activation + dispatcher

fn needs_foreground(p: Posted) -> bool {
    match p {
        Posted::StartTap => true,
        Posted::Chord { effect: Effect::Open { .. }, .. } => true,
        Posted::WinCombo(
            Combo::Explorer
            | Combo::Search
            | Combo::Run
            | Combo::Settings
            | Combo::SystemMenu
            | Combo::Snip
            | Combo::App(_)
            | Combo::InputPanel(_),
        ) => true,
        _ => false,
    }
}

fn allow_foreground() {
    unsafe {
        if AllowSetForegroundWindow(ASFW_ANY).is_ok() {
            return;
        }
        let front = GetForegroundWindow();
        if front.0.is_null() {
            return;
        }
        let theirs = GetWindowThreadProcessId(front, None);
        let mine = GetCurrentThreadId();
        let attached = theirs != 0 && theirs != mine && AttachThreadInput(mine, theirs, true).as_bool();
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        if attached {
            let _ = AttachThreadInput(mine, theirs, false);
        }
    }
}

fn apply_state(shared: &Shared, s: KeysState) {
    shared.set_wanted(s.win, s.alt);
    shared.set_combos(s.combos);
    shared.set_win_e(s.win_e);
    shared.set_digits(s.digits);
    shared.set_search(s.search);
    shared.set_log_only(s.log_only);
    shared.beat(s.fullscreen);
}

fn run_keys_session(pipe: HANDLE) {
    let shared = Arc::new(Shared::new(Arc::new(Clock::real()), false));
    let stop = Arc::new(AtomicBool::new(false));
    let hook_tid = Arc::new(AtomicU32::new(0));

    let Some(write_ev) = OvEvent::new() else { return };
    let Some(read_ev) = OvEvent::new() else { return };

    // Wait for initial KeysState before installing the hook so settings & heartbeat are seeded first.
    let mut buf = [0u8; CTRL_FRAME_LEN];
    loop {
        if !read_exact_ov(pipe, read_ev.0, &mut buf) {
            return;
        }
        match KeysCtrl::decode(buf) {
            Some(KeysCtrl::State(s)) => {
                apply_state(&shared, s);
                break;
            }
            Some(KeysCtrl::Stop) => return,
            Some(KeysCtrl::Reset { .. }) => {}
            None => return,
        }
    }

    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<bool>();
    let hook_shared = shared.clone();
    let hook_tid_pub = hook_tid.clone();
    let hook_thread = std::thread::Builder::new().name("rf-elevated-hook".into()).spawn(move || {
        unsafe {
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
        }
        let tracker = RawTracker::seeded(Mods::seeded(
            async_down(VK_LSHIFT),
            async_down(VK_RSHIFT),
            async_down(VK_LCONTROL),
            async_down(VK_RCONTROL),
        ));
        let layer = ElevatedLayer::new(
            hook_shared,
            Arc::new(SendInputMask),
            async_down(VK_LWIN),
            async_down(VK_RWIN),
        );
        let ctx = HookCtx { tracker: RefCell::new(tracker), layer: RefCell::new(layer) };
        HOOK_CTX.store((&ctx as *const HookCtx) as *mut c_void, Ordering::Release);
        let _guard = HookCtxGuard;

        let Ok(hook) = (unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), None, 0) }) else {
            let _ = ready_tx.send(false);
            return;
        };
        let mut probe = MSG::default();
        unsafe {
            let _ = PeekMessageW(&mut probe, None, 0, 0, PM_NOREMOVE);
        }
        hook_tid_pub.store(unsafe { GetCurrentThreadId() }, Ordering::Release);
        let _ = ready_tx.send(true);

        let mut msg = MSG::default();
        while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        unsafe {
            let _ = UnhookWindowsHookEx(hook);
        }
    });

    let Ok(hook_thread) = hook_thread else { return };
    if !ready_rx.recv_timeout(Duration::from_secs(5)).unwrap_or(false) {
        stop.store(true, Ordering::Release);
        post_quit(hook_tid.load(Ordering::Acquire));
        let _ = hook_thread.join();
        return;
    }

    let disp_shared = shared.clone();
    let disp_stop = stop.clone();
    let pipe_addr = pipe.0 as usize;
    let write_ev_addr = write_ev.0.0 as usize;
    let disp_thread = std::thread::Builder::new().name("rf-elevated-dispatch".into()).spawn(move || {
        let pipe = HANDLE(pipe_addr as *mut _);
        let write_ev = HANDLE(write_ev_addr as *mut _);
        let mut chord_strikes = 0u32;
        while !disp_stop.load(Ordering::Acquire) {
            let mut wrote = false;
            if disp_shared.take_lost() {
                wrote = true;
                if !write_all_ov(pipe, write_ev, &Posted::Lost.encode().to_le_bytes()) {
                    disp_stop.store(true, Ordering::Release);
                    break;
                }
            }
            while let Some(p) = disp_shared.pop() {
                wrote = true;
                if needs_foreground(p) {
                    allow_foreground();
                }
                if !write_all_ov(pipe, write_ev, &p.encode().to_le_bytes()) {
                    disp_stop.store(true, Ordering::Release);
                    break;
                }
            }
            if disp_stop.load(Ordering::Acquire) {
                break;
            }
            if !wrote {
                std::thread::park_timeout(Duration::from_millis(HEARTBEAT_EVERY_MS));
                if disp_stop.load(Ordering::Acquire) {
                    break;
                }
                if disp_shared.chord_held() && !async_down(VK_LMENU) && !async_down(VK_RMENU) {
                    chord_strikes = chord_strikes.saturating_add(1);
                    if chord_strikes == 2 {
                        disp_shared.close_current_chord();
                        if !write_all_ov(pipe, write_ev, &Posted::Lost.encode().to_le_bytes()) {
                            disp_stop.store(true, Ordering::Release);
                            break;
                        }
                    }
                } else {
                    chord_strikes = 0;
                }
            }
        }
    });

    let Ok(disp_thread) = disp_thread else {
        stop.store(true, Ordering::Release);
        post_quit(hook_tid.load(Ordering::Acquire));
        let _ = hook_thread.join();
        return;
    };
    shared.set_waker(disp_thread.thread().clone());

    while !stop.load(Ordering::Acquire) && read_exact_ov(pipe, read_ev.0, &mut buf) {
        match KeysCtrl::decode(buf) {
            Some(KeysCtrl::State(s)) => apply_state(&shared, s),
            Some(KeysCtrl::Reset { seq, give_up }) => {
                if give_up {
                    shared.give_up(seq);
                } else {
                    shared.chord_closed(seq);
                }
            }
            Some(KeysCtrl::Stop) | None => break,
        }
    }

    stop.store(true, Ordering::Release);
    let _ = unsafe { CancelIoEx(pipe, None) };
    post_quit(hook_tid.load(Ordering::Acquire));
    disp_thread.thread().unpark();
    let _ = hook_thread.join();
    let _ = disp_thread.join();
}

struct PipeCleanup {
    pipe: HANDLE,
    active: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
}

impl Drop for PipeCleanup {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.pipe) };
        self.active.store(false, Ordering::Release);
        self.running.store(false, Ordering::Release);
    }
}

/// Hosts `\\.\pipe\rustyfiles-elevated-keys-<sid>` inside the elevated helper process.
pub(crate) fn serve_keys_pipe(sid: String, running: Arc<AtomicBool>, active: Arc<AtomicBool>) {
    let Some(sd) = Sd::new(&pipe_sddl(&sid)) else {
        active.store(false, Ordering::Release);
        running.store(false, Ordering::Release);
        return;
    };
    let sa = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.0.0,
        bInheritHandle: false.into(),
    };
    let pipe = unsafe {
        CreateNamedPipeW(
            &HSTRING::from(crate::keys_pipe_name(&sid)),
            FILE_FLAGS_AND_ATTRIBUTES(PIPE_ACCESS_DUPLEX.0 | FILE_FLAG_OVERLAPPED.0 | FILE_FLAG_FIRST_PIPE_INSTANCE.0),
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            4096,
            4096,
            0,
            Some(&sa),
        )
    };
    if pipe.is_invalid() {
        active.store(false, Ordering::Release);
        running.store(false, Ordering::Release);
        return;
    }
    let _cleanup = PipeCleanup { pipe, active: active.clone(), running };
    let Some(connect_ev) = OvEvent::new() else { return };

    let mut idle_started = Instant::now();
    loop {
        match connect_ov(pipe, connect_ev.0, 5_000) {
            ConnectWait::Connected => {
                active.store(true, Ordering::Release);
                run_keys_session(pipe);
                active.store(false, Ordering::Release);
                let _ = unsafe { DisconnectNamedPipe(pipe) };
                idle_started = Instant::now();
            }
            ConnectWait::TimedOut => {
                if idle_started.elapsed().as_millis() as u64 > crate::IDLE_EXIT_MS {
                    break;
                }
            }
            ConnectWait::Error => break,
        }
    }
}

// ---------------------------------------------------------------- client handle (for rf-app)

/// Client connection to the elevated helper's keyboard-hook pipe.
pub struct ElevatedKeysClient {
    pipe: HANDLE,
    write_lock: std::sync::Mutex<()>,
    read_lock: std::sync::Mutex<()>,
    write_ev: OvEvent,
    read_ev: OvEvent,
}

// SAFETY: the pipe HANDLE is valid for the lifetime of ElevatedKeysClient, writes and reads are serialized by
// `write_lock` / `read_lock`, and concurrent read + write use independent OVERLAPPED structs and events.
unsafe impl Send for ElevatedKeysClient {}
unsafe impl Sync for ElevatedKeysClient {}

impl Drop for ElevatedKeysClient {
    fn drop(&mut self) {
        let _ = unsafe { CancelIoEx(self.pipe, None) };
        let _ = unsafe { CloseHandle(self.pipe) };
    }
}

impl ElevatedKeysClient {
    pub fn send_ctrl(&self, ctrl: KeysCtrl) -> bool {
        let Ok(_guard) = self.write_lock.lock() else { return false };
        write_all_ov(self.pipe, self.write_ev.0, &ctrl.encode())
    }

    pub fn read_event(&self) -> Option<u32> {
        let Ok(_guard) = self.read_lock.lock() else { return None };
        let mut buf = [0u8; EVENT_FRAME_LEN];
        read_exact_ov(self.pipe, self.read_ev.0, &mut buf).then(|| u32::from_le_bytes(buf))
    }

    pub fn close(&self) {
        let _ = unsafe { CancelIoEx(self.pipe, None) };
    }
}

/// Ensures the elevated helper's keyboard-hook pipe server is running and connects to it.
pub fn connect_keys() -> Result<ElevatedKeysClient, CallError> {
    let sid = user_sid().ok_or(CallError::NoTask)?;
    let answer = crate::win::call(&crate::Request::KeyHook)?;
    if answer.trim() != "ok" {
        return Err(CallError::NoAnswer);
    }
    let name = HSTRING::from(crate::keys_pipe_name(&sid));
    let deadline = Instant::now() + Duration::from_secs(3);
    let pipe = loop {
        let h = unsafe {
            CreateFileW(
                &name,
                (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(FILE_FLAG_OVERLAPPED.0 | SECURITY_SQOS_PRESENT.0 | SECURITY_IDENTIFICATION.0),
                None,
            )
        };
        match h {
            Ok(h) => break h,
            Err(e) if e.code() == ERROR_PIPE_BUSY.to_hresult() || e.code() == ERROR_FILE_NOT_FOUND.to_hresult() => {
                if Instant::now() >= deadline {
                    return Err(CallError::NotReached);
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(_) => return Err(CallError::NotReached),
        }
    };
    if !server_image(pipe).is_some_and(|img| same_file(&img, &installed_exe())) {
        let _ = unsafe { CloseHandle(pipe) };
        return Err(CallError::WrongServer);
    }
    let (Some(write_ev), Some(read_ev)) = (OvEvent::new(), OvEvent::new()) else {
        let _ = unsafe { CloseHandle(pipe) };
        return Err(CallError::NotReached);
    };
    Ok(ElevatedKeysClient {
        pipe,
        write_lock: std::sync::Mutex::new(()),
        read_lock: std::sync::Mutex::new(()),
        write_ev,
        read_ev,
    })
}

// ---------------------------------------------------------------- tests (pure, no real Win32 hook)

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::sync::atomic::AtomicUsize;

    struct FakeMask(AtomicUsize);

    impl MaskSender for FakeMask {
        fn send(&self) -> bool {
            self.0.fetch_add(1, Ordering::Relaxed);
            true
        }
    }

    const SCAN_E: u32 = 0x12;
    const SCAN_D: u32 = 0x20;
    const SCAN_S: u32 = 0x1F;
    const SCAN_TAB: u32 = 0x0F;
    const KEY_E: u32 = VK_E;
    const KEY_D: u32 = VK_D;

    fn rig() -> (Arc<Shared>, Arc<Clock>, Arc<FakeMask>, RawTracker, ElevatedLayer) {
        let clock = Arc::new(Clock::manual());
        let shared = Arc::new(Shared::new(clock.clone(), false));
        shared.set_wanted(true, true);
        shared.set_combos(true);
        shared.set_win_e(true);
        shared.set_search(true);
        shared.beat(false);
        let mask = Arc::new(FakeMask(AtomicUsize::new(0)));
        let tracker = RawTracker::seeded(Mods::default());
        let layer = ElevatedLayer::new(shared.clone(), mask.clone(), false, false);
        (shared, clock, mask, tracker, layer)
    }

    fn drain(shared: &Shared) -> Vec<Posted> {
        let mut out = Vec::new();
        while let Some(p) = shared.pop() {
            out.push(p);
        }
        out
    }

    #[test]
    fn elevated_layer_handles_win_tap_win_e_win_s_win_d_and_alt_tab() {
        let (shared, _clock, mask, mut tracker, mut layer) = rig();
        let none_down = |_: u32| false;

        // Win tap -> StartTap
        let k = tracker.observe_ex(VK_LWIN, 0x5B, 0, 0, true);
        assert!(!layer.on_event(&k, &none_down));
        let k = tracker.observe_ex(VK_LWIN, 0x5B, 0, 0, false);
        assert!(!layer.on_event(&k, &none_down));
        assert_eq!(drain(&shared), vec![Posted::StartTap]);
        assert_eq!(mask.0.load(Ordering::Relaxed), 1);

        // Win+E, Win+S, Win+D -> swallow letter press/release, never swallow LWIN
        for (vk, scan, expected) in [
            (KEY_E, SCAN_E, Combo::Explorer),
            (VK_S, SCAN_S, Combo::Search),
            (KEY_D, SCAN_D, Combo::Desktop),
        ] {
            let win_held = |q: u32| q == VK_LWIN;
            let k = tracker.observe_ex(VK_LWIN, 0x5B, 0, 0, true);
            assert!(!layer.on_event(&k, &win_held));
            let k = tracker.observe_ex(vk, scan, 0, 0, true);
            assert!(layer.on_event(&k, &win_held));
            let k = tracker.observe_ex(vk, scan, 0, 0, false);
            assert!(layer.on_event(&k, &win_held));
            let k = tracker.observe_ex(VK_LWIN, 0x5B, 0, 0, false);
            assert!(!layer.on_event(&k, &none_down));
            assert_eq!(drain(&shared), vec![Posted::WinCombo(expected)]);
        }

        // Alt+Tab -> open, step, release chooses
        let k = tracker.observe_ex(VK_LMENU, 0x38, LLKHF_ALTDOWN, 0, true);
        assert!(!layer.on_event(&k, &none_down));
        let k = tracker.observe_ex(VK_TAB, SCAN_TAB, LLKHF_ALTDOWN, 0, true);
        assert!(layer.on_event(&k, &none_down));
        let k = tracker.observe_ex(VK_TAB, SCAN_TAB, LLKHF_ALTDOWN, 0, false);
        assert!(layer.on_event(&k, &none_down));
        let k = tracker.observe_ex(VK_LMENU, 0x38, 0, 0, false);
        assert!(!layer.on_event(&k, &none_down));
        assert_eq!(
            drain(&shared),
            vec![
                Posted::Chord { effect: Effect::Open { scope: crate::switcher::chord::Scope::AllWindows, backwards: false }, seq: 1 },
                Posted::Chord { effect: Effect::Choose, seq: 1 },
            ]
        );
    }

    #[test]
    fn elevated_layer_heals_stale_ctrl_shift_and_fails_open_when_heartbeat_stale() {
        let (shared, clock, _mask, mut tracker, mut layer) = rig();
        let down: HashSet<u32> = [VK_LWIN].into_iter().collect();
        let probe = |q: u32| down.contains(&q);

        // Simulate Ctrl+Shift stuck in RawKey mods when OS says neither is held.
        let mut stale_mods = Mods::default();
        stale_mods.observe(VK_LCONTROL, true);
        stale_mods.observe(VK_LSHIFT, true);
        let k = RawKey { vk: VK_LWIN, scan: 0x5B, flags: 0, extra: 0, down: true, mods: stale_mods };
        assert!(!layer.on_event(&k, &probe));
        let k = RawKey { vk: VK_LWIN, scan: 0x5B, flags: 0, extra: 0, down: false, mods: stale_mods };
        assert!(!layer.on_event(&k, &|_q: u32| false));
        assert_eq!(drain(&shared), vec![Posted::StartTap]);

        // Advance clock past STALE_AFTER_MS -> fails open, swallows nothing.
        clock.set(5_000);
        let k = tracker.observe_ex(VK_LWIN, 0x5B, 0, 0, true);
        assert!(!layer.on_event(&k, &probe));
        let k = tracker.observe_ex(KEY_E, SCAN_E, 0, 0, true);
        assert!(!layer.on_event(&k, &probe));
        let k = tracker.observe_ex(KEY_E, SCAN_E, 0, 0, false);
        assert!(!layer.on_event(&k, &probe));
        let k = tracker.observe_ex(VK_LWIN, 0x5B, 0, 0, false);
        assert!(!layer.on_event(&k, &|_q: u32| false));
        assert!(drain(&shared).is_empty());
    }

    #[test]
    fn elevated_layer_preserves_generic_vk_shift_for_win_shift_s() {
        let (shared, _clock, _mask, mut tracker, mut layer) = rig();
        let probe = |q: u32| q == VK_SHIFT || q == VK_LWIN;
        let k = tracker.observe_ex(VK_SHIFT, 0x2A, 0, 0, true);
        assert!(!layer.on_event(&k, &probe));
        let k = tracker.observe_ex(VK_LWIN, 0x5B, 0, 0, true);
        assert!(!layer.on_event(&k, &probe));
        let k = tracker.observe_ex(VK_S, SCAN_S, 0, 0, true);
        assert!(layer.on_event(&k, &probe));
        let k = tracker.observe_ex(VK_S, SCAN_S, 0, 0, false);
        assert!(layer.on_event(&k, &probe));
        let k = tracker.observe_ex(VK_LWIN, 0x5B, 0, 0, false);
        assert!(!layer.on_event(&k, &|q: u32| q == VK_SHIFT));
        let k = tracker.observe_ex(VK_SHIFT, 0x2A, 0, 0, false);
        assert!(!layer.on_event(&k, &|_q: u32| false));
        assert_eq!(drain(&shared), vec![Posted::WinCombo(Combo::Snip)]);
    }
}
