#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod ai;
mod config;
mod hooks;
mod icons;
mod plugins;
mod ui;
mod win_utils;

use std::mem::size_of;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use parking_lot::RwLock;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT,
    POINT, WPARAM,
};
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, RemoveClipboardFormatListener,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey,
};
use windows::Win32::UI::Shell::{
    NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, FindWindowW, GWLP_USERDATA, GetCursorPos, GetMessageW, GetWindowLongPtrW,
    KillTimer, MF_SEPARATOR, MF_STRING, MSG, PostMessageW, PostQuitMessage, RegisterClassExW,
    SetForegroundWindow, SetTimer, SetWindowLongPtrW, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
    TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx, TranslateMessage,
    WINDOW_EX_STYLE, WM_CLIPBOARDUPDATE, WM_CLOSE, WM_DESTROY, WM_HOTKEY, WM_LBUTTONUP,
    WM_RBUTTONUP, WM_TIMER, WNDCLASSEXW, WS_OVERLAPPED,
};
use windows::core::{PCWSTR, w};

use crate::ai::AiRuntime;
use crate::ai::types::AiEvent;
use crate::config::AppConfig;
use crate::hooks::{HookManager, wm};
use crate::icons::IconEngine;
use crate::plugins::PluginRegistry;
use crate::plugins::clipboard::ClipboardPlugin;
use crate::plugins::types::Plugin;
use crate::ui::palette::PaletteWindow;
use crate::ui::settings::SettingsWindow;
use crate::win_utils::{OleGuard, to_wide_null};

const SINGLE_INSTANCE_MUTEX: PCWSTR = w!("Local\\QuickPalette_SingleInstance_Mutex_v1");
const HOST_CLASS_NAME: PCWSTR = w!("QuickPaletteHostWindowClass");
const GLOBAL_HOTKEY_ID: i32 = 1;
const TRAY_ICON_ID: u32 = 1;
const SESSION_PRUNE_TIMER_ID: usize = 9001;
const SESSION_PRUNE_INTERVAL_MS: u32 = 15 * 60 * 1_000;

const TRAY_CMD_SHOW: u32 = 101;
const TRAY_CMD_SETTINGS: u32 = 102;
const TRAY_CMD_RELOAD: u32 = 103;
const TRAY_CMD_EXIT: u32 = 104;

struct MutexGuard(HANDLE);

impl Drop for MutexGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

/// Top-level runtime container owned by the hidden Win32 host window on the UI thread.
struct QuickPaletteApp {
    host_hwnd: HWND,
    shutdown: Arc<AtomicBool>,
    config_lock: Arc<RwLock<AppConfig>>,
    plugins: Arc<PluginRegistry>,
    clipboard: Arc<ClipboardPlugin>,
    icons: Arc<IconEngine>,
    ai: Arc<AiRuntime>,
    palette: Box<PaletteWindow>,
    settings: Option<Box<SettingsWindow>>,
    hotkey_registered: bool,
    clip_listener_registered: bool,
    tray_registered: bool,
}

impl QuickPaletteApp {
    fn create(hinstance: HINSTANCE, shutdown: Arc<AtomicBool>) -> Result<Box<Self>, String> {
        register_host_class(hinstance)?;

        let host_hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                HOST_CLASS_NAME,
                w!("QuickPaletteHost"),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(hinstance),
                None,
            )
        }
        .map_err(|e| format!("CreateWindowExW(Host) failed: {e}"))?;

        let cfg = AppConfig::load_or_default();
        let config_lock = Arc::new(RwLock::new(cfg.clone()));

        let plugins = Arc::new(PluginRegistry::new(&cfg, Arc::clone(&shutdown), host_hwnd));
        let clipboard = Arc::new(ClipboardPlugin::new(&cfg));
        let icons = Arc::new(IconEngine::new(&cfg, Arc::clone(&shutdown), host_hwnd));
        let ai = Arc::new(AiRuntime::new(host_hwnd, Arc::clone(&shutdown)));

        let palette = PaletteWindow::create(
            hinstance,
            host_hwnd,
            Arc::clone(&config_lock),
            Arc::clone(&plugins),
            Arc::clone(&clipboard),
            Arc::clone(&icons),
            Arc::clone(&ai),
        )?;
        let palette_hwnd = palette.hwnd();

        HookManager::init(host_hwnd, palette_hwnd, cfg.open_with_win_key);

        let mut app = Box::new(Self {
            host_hwnd,
            shutdown,
            config_lock,
            plugins,
            clipboard,
            icons,
            ai,
            palette,
            settings: None,
            hotkey_registered: false,
            clip_listener_registered: false,
            tray_registered: false,
        });

        let ptr = (&mut *app as *mut Self) as isize;
        unsafe {
            let _ = SetWindowLongPtrW(host_hwnd, GWLP_USERDATA, ptr);
            let _ = SetTimer(
                Some(host_hwnd),
                SESSION_PRUNE_TIMER_ID,
                SESSION_PRUNE_INTERVAL_MS,
                None,
            );
        }

        app.register_hotkey(&cfg);
        app.register_clipboard_listener();
        app.register_tray_icon(&cfg);

        Ok(app)
    }

    fn register_hotkey(&mut self, cfg: &AppConfig) {
        if self.hotkey_registered {
            let _ = unsafe { UnregisterHotKey(Some(self.host_hwnd), GLOBAL_HOTKEY_ID) };
            self.hotkey_registered = false;
        }
        let spec = cfg.parsed_hotkey();
        let mods = HOT_KEY_MODIFIERS(spec.modifiers | MOD_NOREPEAT.0);
        if unsafe { RegisterHotKey(Some(self.host_hwnd), GLOBAL_HOTKEY_ID, mods, spec.vk) }.is_ok() {
            self.hotkey_registered = true;
        }
    }

    fn register_clipboard_listener(&mut self) {
        if !self.clip_listener_registered
            && unsafe { AddClipboardFormatListener(self.host_hwnd) }.is_ok()
        {
            self.clip_listener_registered = true;
        }
    }

    fn register_tray_icon(&mut self, cfg: &AppConfig) {
        if self.tray_registered {
            return;
        }
        let mut nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.host_hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: wm::TRAY_CALLBACK,
            ..Default::default()
        };
        let tip = to_wide_null(&format!("QuickPalette — {} to toggle", cfg.hotkey));
        let copy_len = tip.len().min(nid.szTip.len());
        nid.szTip[..copy_len].copy_from_slice(&tip[..copy_len]);

        if unsafe { Shell_NotifyIconW(NIM_ADD, &nid) }.as_bool() {
            self.tray_registered = true;
        }
    }

    fn remove_tray_icon(&mut self) {
        if !self.tray_registered {
            return;
        }
        let nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.host_hwnd,
            uID: TRAY_ICON_ID,
            ..Default::default()
        };
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        }
        self.tray_registered = false;
    }

    fn show_tray_menu(&mut self) {
        let Ok(hmenu) = (unsafe { CreatePopupMenu() }) else {
            return;
        };
        let add = |id: u32, text: &str| {
            let w = to_wide_null(text);
            let _ = unsafe { AppendMenuW(hmenu, MF_STRING, id as usize, PCWSTR(w.as_ptr())) };
        };
        add(TRAY_CMD_SHOW, "Toggle QuickPalette");
        add(TRAY_CMD_SETTINGS, "Settings…");
        add(TRAY_CMD_RELOAD, "Reload Config");
        let _ = unsafe { AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null()) };
        add(TRAY_CMD_EXIT, "Exit QuickPalette");

        let mut pt = POINT::default();
        let _ = unsafe { GetCursorPos(&mut pt) };
        let _ = unsafe { SetForegroundWindow(self.host_hwnd) };
        let flags = (TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY | TPM_LEFTALIGN | TPM_BOTTOMALIGN).0;
        let cmd = unsafe { TrackPopupMenuEx(hmenu, flags, pt.x, pt.y, self.host_hwnd, None) };
        let _ = unsafe { DestroyMenu(hmenu) };

        match cmd.0 as u32 {
            TRAY_CMD_SHOW => self.palette.toggle(),
            TRAY_CMD_SETTINGS => self.open_or_focus_settings(),
            TRAY_CMD_RELOAD => self.reload_configuration(),
            TRAY_CMD_EXIT => self.request_exit(),
            _ => {}
        }
    }

    fn on_clipboard_updated(&mut self) {
        if let Some(hint) = self.clipboard.capture_from_system_clipboard() {
            self.plugins.set_recent_clip(Some(hint));
            self.palette.on_clipboard_update();
        }
    }

    fn on_ai_events_ready(&mut self) {
        let events = self.ai.poll_events();
        let mut saw_chat_event = false;
        for ev in events {
            match ev {
                AiEvent::TestConnectionResult {
                    model_id,
                    ok,
                    detail,
                    ..
                } => {
                    if let Some(sw) = self.settings.as_mut()
                        && sw.is_alive()
                    {
                        sw.on_test_connection_result(&model_id, ok, detail);
                    }
                }
                _ => {
                    saw_chat_event = true;
                }
            }
        }
        if saw_chat_event {
            self.palette.on_ai_updated();
        }
    }

    fn open_or_focus_settings(&mut self) {
        if let Some(sw) = self.settings.as_mut() {
            if sw.is_alive() {
                sw.focus();
                return;
            }
            self.settings = None;
        }

        let apps = self.plugins.indexed_apps_snapshot();
        if let Ok(win) = SettingsWindow::open(
            self.host_hwnd,
            Arc::clone(&self.config_lock),
            Arc::clone(&self.icons),
            Arc::clone(&self.ai),
            apps,
            None,
        ) {
            self.settings = Some(win);
        }
    }

    fn reload_configuration(&mut self) {
        let fresh = AppConfig::load_or_default();
        *self.config_lock.write() = fresh.clone();
        self.register_hotkey(&fresh);
        HookManager::set_open_with_win_key(fresh.open_with_win_key);
        self.plugins.on_reload_config(&fresh);
        self.clipboard.on_reload_config(&fresh);
        self.icons.on_reload_config(&fresh);
        self.ai.clear_cooldowns();
        self.palette.reload_config();
    }

    fn teardown(&mut self) {
        HookManager::uninstall_all();
        self.shutdown.store(true, Ordering::Release);
        self.ai.cancel_active();
        self.icons.wake_for_shutdown();

        if self.hotkey_registered {
            let _ = unsafe { UnregisterHotKey(Some(self.host_hwnd), GLOBAL_HOTKEY_ID) };
            self.hotkey_registered = false;
        }
        if self.clip_listener_registered {
            let _ = unsafe { RemoveClipboardFormatListener(self.host_hwnd) };
            self.clip_listener_registered = false;
        }
        self.remove_tray_icon();
        if !self.host_hwnd.is_invalid() {
            let _ = unsafe { KillTimer(Some(self.host_hwnd), SESSION_PRUNE_TIMER_ID) };
        }
        self.palette.destroy();
    }

    fn request_exit(&mut self) {
        self.teardown();
        if !self.host_hwnd.is_invalid() {
            let _ = unsafe { DestroyWindow(self.host_hwnd) };
        }
    }
}

impl Drop for QuickPaletteApp {
    fn drop(&mut self) {
        self.teardown();
    }
}

fn register_host_class(hinstance: HINSTANCE) -> Result<(), String> {
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(host_wnd_proc),
        hInstance: hinstance,
        lpszClassName: HOST_CLASS_NAME,
        ..Default::default()
    };
    if unsafe { RegisterClassExW(&wc) } == 0 {
        return Err("RegisterClassExW failed for QuickPaletteHostWindowClass".to_string());
    }
    Ok(())
}

unsafe extern "system" fn host_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut QuickPaletteApp;
    if !ptr.is_null() {
        let app = unsafe { &mut *ptr };

        if let Some(sw) = app.settings.as_ref()
            && !sw.is_alive()
        {
            app.settings = None;
        }

        match msg {
            WM_HOTKEY if wparam.0 as i32 == GLOBAL_HOTKEY_ID => {
                app.palette.toggle();
                return LRESULT(0);
            }
            WM_CLIPBOARDUPDATE => {
                app.on_clipboard_updated();
                return LRESULT(0);
            }
            m if m == wm::TOGGLE_PALETTE => {
                app.palette.toggle();
                return LRESULT(0);
            }
            m if m == wm::SHOW_PALETTE => {
                app.palette.show_root();
                return LRESULT(0);
            }
            m if m == wm::TRAY_CALLBACK => {
                let mouse_msg = (lparam.0 & 0xFFFF) as u32;
                if mouse_msg == WM_LBUTTONUP {
                    app.palette.toggle();
                } else if mouse_msg == WM_RBUTTONUP {
                    app.show_tray_menu();
                }
                return LRESULT(0);
            }
            m if m == wm::AI_EVENT => {
                app.on_ai_events_ready();
                return LRESULT(0);
            }
            m if m == wm::ICON_READY => {
                app.palette.on_icon_ready();
                return LRESULT(0);
            }
            m if m == wm::RELOAD_CONFIG => {
                app.reload_configuration();
                return LRESULT(0);
            }
            m if m == wm::OPEN_SETTINGS => {
                app.open_or_focus_settings();
                return LRESULT(0);
            }
            m if m == wm::REQUEST_EXIT => {
                app.request_exit();
                return LRESULT(0);
            }
            WM_TIMER if wparam.0 == SESSION_PRUNE_TIMER_ID => {
                app.ai.store.load_and_prune();
                return LRESULT(0);
            }
            WM_CLOSE => {
                app.request_exit();
                return LRESULT(0);
            }
            WM_DESTROY => {
                unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
                unsafe { PostQuitMessage(0) };
                return LRESULT(0);
            }
            _ => {}
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn ensure_single_instance(silent: bool) -> Option<MutexGuard> {
    let handle = unsafe { CreateMutexW(None, false, SINGLE_INSTANCE_MUTEX) }.ok()?;
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        let _ = unsafe { CloseHandle(handle) };
        if !silent
            && let Ok(existing) = unsafe { FindWindowW(HOST_CLASS_NAME, PCWSTR::null()) }
            && !existing.is_invalid()
        {
            let _ = unsafe { PostMessageW(Some(existing), wm::SHOW_PALETTE, WPARAM(0), LPARAM(0)) };
        }
        return None;
    }
    Some(MutexGuard(handle))
}

fn main() {
    let silent = std::env::args().any(|a| a.eq_ignore_ascii_case("--silent"));
    let Some(_instance_guard) = ensure_single_instance(silent) else {
        return;
    };

    let Ok(_ole) = OleGuard::init() else {
        return;
    };

    let Ok(hmod) = (unsafe { GetModuleHandleW(None) }) else {
        return;
    };
    let hinstance = HINSTANCE::from(hmod);

    let shutdown = Arc::new(AtomicBool::new(false));
    let Ok(mut app) = QuickPaletteApp::create(hinstance, Arc::clone(&shutdown)) else {
        return;
    };

    if !silent {
        app.palette.show_root();
    }

    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
