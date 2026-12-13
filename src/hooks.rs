use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::PtInRect;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY, VK_CONTROL, VK_DELETE, VK_DOWN, VK_ESCAPE, VK_LEFT,
    VK_LWIN, VK_MENU, VK_NEXT, VK_P, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_RWIN, VK_SHIFT, VK_TAB,
    VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetWindowRect, HC_ACTION, HHOOK, IsWindow, KBDLLHOOKSTRUCT, LLKHF_INJECTED,
    MSLLHOOKSTRUCT, PostMessageW, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL,
    WH_MOUSE_LL, WM_APP, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_MOUSEWHEEL,
    WM_RBUTTONDOWN, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_XBUTTONDOWN,
};

/// Custom Win32 application messages posted between host, hooks, background workers, and palette UI.
pub mod wm {
    use super::WM_APP;

    /// Show or toggle the palette window (from hotkey, solo Win-key, tray click, or second instance).
    pub const TOGGLE_PALETTE: u32 = WM_APP + 1;
    /// Explicitly show the palette window (sent by a second instance without `--silent`).
    pub const SHOW_PALETTE: u32 = WM_APP + 2;
    /// System tray icon callback message (`NOTIFYICONDATAW::uCallbackMessage`).
    pub const TRAY_CALLBACK: u32 = WM_APP + 3;
    /// Intercepted key forwarded to the no-focus `cb` palette (`wParam = vk`, `lParam = mod_bits`).
    pub const NOFOCUS_KEY: u32 = WM_APP + 10;
    /// Mouse click occurred outside the no-focus `cb` palette window -> dismiss `cb`.
    pub const NOFOCUS_DISMISS: u32 = WM_APP + 11;
    /// Mouse wheel scrolled while cursor hovered over no-focus `cb` (`wParam = i16 delta as u16`).
    pub const NOFOCUS_WHEEL: u32 = WM_APP + 12;
    /// AI worker pushed one or more `AiEvent`s into the lock-free/mutex queue.
    pub const AI_EVENT: u32 = WM_APP + 20;
    /// Background app/file indexer or async icon cache finished updating and requests repaint.
    pub const ICON_READY: u32 = WM_APP + 21;
    /// Settings GUI saved `config.toml` -> live-reload theme, hotkey, hooks, and plugins.
    pub const RELOAD_CONFIG: u32 = WM_APP + 22;
    /// Open or focus the 5-tab Settings window.
    pub const OPEN_SETTINGS: u32 = WM_APP + 23;
    /// Request clean application shutdown on the UI thread.
    pub const REQUEST_EXIT: u32 = WM_APP + 24;
    /// Clipboard listener captured a new item (host -> palette live refresh if `cb` is open).
    pub const CLIPBOARD_UPDATED: u32 = WM_APP + 25;
}

/// Modifier bitmask packed into `LPARAM` for `wm::NOFOCUS_KEY`.
pub const NOFOCUS_MOD_CTRL: usize = 1 << 0;
pub const NOFOCUS_MOD_SHIFT: usize = 1 << 1;

/// Magic `dwExtraInfo` tag stamped onto QuickPalette's synthetic dummy keystrokes.
const QP_SYNTHETIC_EXTRA_INFO: usize = 0x5150_4B42; // "QPKB"
/// Unassigned virtual key code used to suppress Windows Start Menu on solo Win-key tap.
const VK_START_SUPPRESS_DUMMY: u16 = 0xE8;

// Lock-free global state accessed inside low-level Win32 hook callbacks (must never block).
static HOST_HWND: AtomicIsize = AtomicIsize::new(0);
static PALETTE_HWND: AtomicIsize = AtomicIsize::new(0);
static KBD_HOOK: AtomicIsize = AtomicIsize::new(0);
static MOUSE_HOOK: AtomicIsize = AtomicIsize::new(0);

static WIN_KEY_ENABLED: AtomicBool = AtomicBool::new(false);
static NO_FOCUS_CB_ACTIVE: AtomicBool = AtomicBool::new(false);

// Solo Win-key state machine.
static WIN_KEY_DOWN_VK: AtomicU32 = AtomicU32::new(0);
static WIN_KEY_CHORDED: AtomicBool = AtomicBool::new(false);
// Tracks whether `Ctrl+P` keydown was swallowed so its matching `P` keyup is also swallowed.
static SWALLOWED_CTRL_P: AtomicBool = AtomicBool::new(false);

/// Manages low-level keyboard (`WH_KEYBOARD_LL`) and on-demand mouse (`WH_MOUSE_LL`) hooks.
pub struct HookManager;

impl HookManager {
    pub fn init(host_hwnd: HWND, palette_hwnd: HWND, open_with_win_key: bool) {
        HOST_HWND.store(host_hwnd.0 as isize, Ordering::Release);
        PALETTE_HWND.store(palette_hwnd.0 as isize, Ordering::Release);
        WIN_KEY_ENABLED.store(open_with_win_key, Ordering::Release);
        NO_FOCUS_CB_ACTIVE.store(false, Ordering::Release);
        reset_key_state();
        Self::sync_keyboard_hook();
    }

    pub fn set_palette_hwnd(palette_hwnd: HWND) {
        PALETTE_HWND.store(palette_hwnd.0 as isize, Ordering::Release);
    }

    pub fn set_open_with_win_key(enabled: bool) {
        WIN_KEY_ENABLED.store(enabled, Ordering::Release);
        if !enabled {
            WIN_KEY_DOWN_VK.store(0, Ordering::Release);
            WIN_KEY_CHORDED.store(false, Ordering::Release);
        }
        Self::sync_keyboard_hook();
    }

    /// Enables or disables no-focus clipboard interception.
    /// Installs `WH_MOUSE_LL` *only* while `active == true` and unhooks it immediately on hide.
    pub fn set_no_focus_cb_active(active: bool) {
        let prev = NO_FOCUS_CB_ACTIVE.swap(active, Ordering::AcqRel);
        if !active {
            SWALLOWED_CTRL_P.store(false, Ordering::Release);
        }
        if active && !prev {
            Self::sync_keyboard_hook();
            Self::install_mouse_hook();
        } else if !active && prev {
            Self::uninstall_mouse_hook();
            Self::sync_keyboard_hook();
        }
    }

    /// Unhooks both LL hooks immediately (Step 1 of clean shutdown teardown order).
    pub fn uninstall_all() {
        NO_FOCUS_CB_ACTIVE.store(false, Ordering::Release);
        WIN_KEY_ENABLED.store(false, Ordering::Release);
        Self::uninstall_mouse_hook();
        Self::uninstall_keyboard_hook();
        reset_key_state();
    }

    fn sync_keyboard_hook() {
        let needed =
            WIN_KEY_ENABLED.load(Ordering::Acquire) || NO_FOCUS_CB_ACTIVE.load(Ordering::Acquire);
        if needed {
            Self::install_keyboard_hook();
        } else {
            Self::uninstall_keyboard_hook();
        }
    }

    fn install_keyboard_hook() {
        if KBD_HOOK.load(Ordering::Acquire) != 0 {
            return;
        }
        // SAFETY: `keyboard_hook_proc` is a valid low-level keyboard hook callback with `hmod = None`
        // and `dwThreadId = 0` (global LL hook serviced by this UI thread's message pump).
        if let Ok(hhook) =
            unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook_proc), None, 0) }
        {
            KBD_HOOK.store(hhook.0 as isize, Ordering::Release);
        }
    }

    fn uninstall_keyboard_hook() {
        let raw = KBD_HOOK.swap(0, Ordering::AcqRel);
        if raw != 0 {
            // SAFETY: `raw` was returned by `SetWindowsHookExW` and is unhooked at most once.
            let _ = unsafe { UnhookWindowsHookEx(HHOOK(raw as *mut c_void)) };
        }
    }

    fn install_mouse_hook() {
        if MOUSE_HOOK.load(Ordering::Acquire) != 0 {
            return;
        }
        // SAFETY: Temporary `WH_MOUSE_LL` active strictly while no-focus `cb` is visible.
        if let Ok(hhook) =
            unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook_proc), None, 0) }
        {
            MOUSE_HOOK.store(hhook.0 as isize, Ordering::Release);
        }
    }

    fn uninstall_mouse_hook() {
        let raw = MOUSE_HOOK.swap(0, Ordering::AcqRel);
        if raw != 0 {
            // SAFETY: `raw` was returned by `SetWindowsHookExW` and is unhooked at most once.
            let _ = unsafe { UnhookWindowsHookEx(HHOOK(raw as *mut c_void)) };
        }
    }
}

fn reset_key_state() {
    WIN_KEY_DOWN_VK.store(0, Ordering::Release);
    WIN_KEY_CHORDED.store(false, Ordering::Release);
    SWALLOWED_CTRL_P.store(false, Ordering::Release);
}

#[inline]
fn is_key_down(vk: VIRTUAL_KEY) -> bool {
    // SAFETY: `GetAsyncKeyState` is safe to invoke for any virtual key code.
    (unsafe { GetAsyncKeyState(vk.0 as i32) } as u16 & 0x8000) != 0
}

#[inline]
fn load_hwnd(slot: &AtomicIsize) -> Option<HWND> {
    let raw = slot.load(Ordering::Acquire);
    if raw == 0 {
        return None;
    }
    let hwnd = HWND(raw as *mut c_void);
    // SAFETY: Validates that the handle still refers to a live window before posting.
    unsafe { IsWindow(Some(hwnd)) }.as_bool().then_some(hwnd)
}

/// Injects an unassigned dummy key (`0xE8`) down+up so Windows suppresses the Start Menu
/// when releasing a solo `LWin`/`RWin` tap.
fn suppress_start_menu() {
    let inputs = [
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(VK_START_SUPPRESS_DUMMY),
                    wScan: 0,
                    dwFlags: KEYBD_EVENT_FLAGS(0),
                    time: 0,
                    dwExtraInfo: QP_SYNTHETIC_EXTRA_INFO,
                },
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(VK_START_SUPPRESS_DUMMY),
                    wScan: 0,
                    dwFlags: KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: QP_SYNTHETIC_EXTRA_INFO,
                },
            },
        },
    ];
    // SAFETY: `inputs` is an initialized stack array of 2 `INPUT` structs.
    unsafe {
        let _ = SendInput(&inputs, size_of::<INPUT>() as i32);
    }
}

/// Handles no-focus clipboard navigation & `Ctrl+P` pinning. Returns `true` if the key must be swallowed.
fn handle_no_focus_cb_key(vk: u32, is_keydown: bool) -> bool {
    if !NO_FOCUS_CB_ACTIVE.load(Ordering::Acquire) {
        return false;
    }

    let ctrl = is_key_down(VK_CONTROL);
    let alt = is_key_down(VK_MENU);
    let shift = is_key_down(VK_SHIFT);

    // Always swallow matching `P` keyup if `Ctrl+P` was intercepted on keydown.
    if vk == VK_P.0 as u32 && !is_keydown && SWALLOWED_CTRL_P.swap(false, Ordering::AcqRel) {
        return true;
    }

    // Intercept `Ctrl+P` (without Alt) for pin/unpin so it never leaks to the background app as Print.
    if vk == VK_P.0 as u32 && ctrl && !alt {
        if is_keydown {
            SWALLOWED_CTRL_P.store(true, Ordering::Release);
            if let Some(palette) = load_hwnd(&PALETTE_HWND) {
                let mut mods = NOFOCUS_MOD_CTRL;
                if shift {
                    mods |= NOFOCUS_MOD_SHIFT;
                }
                // SAFETY: Non-blocking post to our own palette window.
                let _ = unsafe {
                    PostMessageW(Some(palette), wm::NOFOCUS_KEY, WPARAM(vk as usize), LPARAM(mods as isize))
                };
            }
        }
        return true;
    }

    // Intercept navigation/action keys strictly when neither Ctrl nor Alt is held.
    let is_nav_key = matches!(
        vk as u16,
        x if x == VK_UP.0
            || x == VK_DOWN.0
            || x == VK_LEFT.0
            || x == VK_RIGHT.0
            || x == VK_RETURN.0
            || x == VK_ESCAPE.0
            || x == VK_DELETE.0
            || x == VK_TAB.0
            || x == VK_PRIOR.0
            || x == VK_NEXT.0
    );

    if is_nav_key && !ctrl && !alt {
        if is_keydown && let Some(palette) = load_hwnd(&PALETTE_HWND) {
            let mods = if shift { NOFOCUS_MOD_SHIFT } else { 0 };
            // SAFETY: Non-blocking post to our own palette window.
            let _ = unsafe {
                PostMessageW(Some(palette), wm::NOFOCUS_KEY, WPARAM(vk as usize), LPARAM(mods as isize))
            };
        }
        return true;
    }

    false
}

/// Handles solo `LWin`/`RWin` tap detection while passing every `Win+<key>` chord through untouched.
fn handle_solo_win_key(vk: u32, is_keydown: bool, is_keyup: bool) {
    if !WIN_KEY_ENABLED.load(Ordering::Acquire) {
        return;
    }

    let is_win_vk = vk == VK_LWIN.0 as u32 || vk == VK_RWIN.0 as u32;
    let active_win = WIN_KEY_DOWN_VK.load(Ordering::Acquire);

    if is_win_vk {
        if is_keydown {
            if active_win == 0 {
                let other_mods = is_key_down(VK_CONTROL) || is_key_down(VK_MENU) || is_key_down(VK_SHIFT);
                WIN_KEY_DOWN_VK.store(vk, Ordering::Release);
                WIN_KEY_CHORDED.store(other_mods, Ordering::Release);
            }
        } else if is_keyup && active_win == vk {
            let chorded = WIN_KEY_CHORDED.swap(false, Ordering::AcqRel);
            WIN_KEY_DOWN_VK.store(0, Ordering::Release);

            if !chorded {
                suppress_start_menu();
                if let Some(host) = load_hwnd(&HOST_HWND) {
                    // SAFETY: Non-blocking post to our hidden host window.
                    let _ = unsafe { PostMessageW(Some(host), wm::TOGGLE_PALETTE, WPARAM(0), LPARAM(0)) };
                }
            }
        }
    } else if active_win != 0 && is_keydown {
        // Any key pressed while Win is held marks it as a system chord (Win+D, Win+E, Win+Shift+S, etc.).
        WIN_KEY_CHORDED.store(true, Ordering::Release);
    }
}

unsafe extern "system" fn keyboard_hook_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code == HC_ACTION as i32 && lparam.0 != 0 {
        // SAFETY: For `HC_ACTION`, Win32 guarantees `lparam` points to a valid `KBDLLHOOKSTRUCT`.
        let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };

        let is_injected = (kb.flags.0 & LLKHF_INJECTED.0) != 0
            || kb.dwExtraInfo == QP_SYNTHETIC_EXTRA_INFO;

        if !is_injected {
            let msg = wparam.0 as u32;
            let is_keydown = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
            let is_keyup = msg == WM_KEYUP || msg == WM_SYSKEYUP;

            if (is_keydown || is_keyup) && handle_no_focus_cb_key(kb.vkCode, is_keydown) {
                return LRESULT(1);
            }

            if is_keydown || is_keyup {
                handle_solo_win_key(kb.vkCode, is_keydown, is_keyup);
            }
        }
    }

    // SAFETY: Standard Win32 hook chain continuation.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn mouse_hook_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code == HC_ACTION as i32 && lparam.0 != 0 && NO_FOCUS_CB_ACTIVE.load(Ordering::Acquire) {
        // SAFETY: For `HC_ACTION`, Win32 guarantees `lparam` points to a valid `MSLLHOOKSTRUCT`.
        let ms = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        let msg = wparam.0 as u32;

        if let Some(palette) = load_hwnd(&PALETTE_HWND) {
            let mut rc = RECT::default();
            let got_rect = unsafe { GetWindowRect(palette, &mut rc) }.is_ok();
            let inside = got_rect && unsafe { PtInRect(&rc, ms.pt) }.as_bool();

            match msg {
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN => {
                    if !inside {
                        // Dismiss no-focus `cb` without swallowing the user's outside click.
                        let _ = unsafe {
                            PostMessageW(Some(palette), wm::NOFOCUS_DISMISS, WPARAM(0), LPARAM(0))
                        };
                    }
                }
                WM_MOUSEWHEEL => {
                    if inside {
                        let delta = (ms.mouseData >> 16) as u16;
                        let packed_pt =
                            ((ms.pt.x as i16 as u16 as usize) | ((ms.pt.y as i16 as u16 as usize) << 16))
                                as isize;
                        let _ = unsafe {
                            PostMessageW(
                                Some(palette),
                                wm::NOFOCUS_WHEEL,
                                WPARAM(delta as usize),
                                LPARAM(packed_pt),
                            )
                        };
                        return LRESULT(1);
                    }
                }
                _ => {}
            }
        }
    }

    // SAFETY: Standard Win32 hook chain continuation.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}
