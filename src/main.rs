#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod ai;
mod config;
mod hooks;
mod icons;
mod plugins;
mod ui;
mod win_utils;

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use parking_lot::RwLock;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::{CreateMutexW, GetLastError, ERROR_ALREADY_EXISTS};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VK_CONTROL, VK_SHIFT,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, KillTimer, MSG, PostMessageW, PostQuitMessage, SetTimer,
    TranslateMessage, WM_APP, WM_CLOSE, WM_DESTROY, WM_HOTKEY, WM_TIMER,
};
use windows::core::{PCWSTR, w};

use crate::ai::AiRuntime;
use crate::ai::types::AiEvent;
use crate::config::AppConfig;
use crate::hooks::clipboard_listener::ClipboardListener;
use crate::hooks::hotkey_hook::HotkeyHook;
use crate::hooks::wm;
use crate::icons::IconEngine;
use crate::plugins::PluginRegistry;
use crate::plugins::clipboard::ClipboardPlugin;
use crate::plugins::types::{AppContext, ExecOutcome, ResultAction, SearchResult};
use crate::ui::context_menu::{
    ContextAction, move_to_recycle_bin, rename_file_inline, resolve_custom_icon_key,
    reveal_in_explorer, show_result_context_menu,
};
use crate::ui::palette::PaletteWindow;
use crate::ui::settings::SettingsWindow;
use crate::win_utils::clipboard_io::write_clipboard_text;
use crate::win_utils::{ComGuard, foreground_window, has_active_editable_caret, shell_open, to_wide_null};

const SINGLE_INSTANCE_MUTEX: PCWSTR = w!("Local\\QuickPalette_SingleInstance_Mutex_v1");
const TRAY_ICON_ID: u32 = 1;
const WM_TRAY_CALLBACK: u32 = WM_APP + 90;
const SESSION_PRUNE_TIMER_ID: usize = 9001;
const SESSION_PRUNE_INTERVAL_MS: u32 = 15 * 60 * 1_000;

/// Top-level runtime container owned on the main UI thread.
struct QuickPaletteApp {
    shutdown: Arc<AtomicBool>,
    config_lock: Arc<RwLock<AppConfig>>,
    plugins: PluginRegistry,
    clipboard: ClipboardPlugin,
    icons: Arc<IconEngine>,
    ai: Arc<AiRuntime>,
    palette: PaletteWindow,
    settings: Option<Box<SettingsWindow>>,
    hotkey: Option<HotkeyHook>,
    clip_listener: Option<ClipboardListener>,
    tray_registered: bool,
    last_results: Vec<SearchResult>,
    last_prev_fg: Option<HWND>,
    last_had_caret: bool,
}

impl QuickPaletteApp {
    fn new(shutdown: Arc<AtomicBool>) -> Result<Box<Self>, String> {
        let cfg = AppConfig::load_or_default();
        let config_lock = Arc::new(RwLock::new(cfg.clone()));

        let mut palette = PaletteWindow::new(&cfg, Arc::clone(&shutdown))?;
        let main_hwnd = palette.hwnd();

        let plugins = PluginRegistry::new(&cfg, Arc::clone(&shutdown), main_hwnd);
        let clipboard = ClipboardPlugin::new(&cfg);
        let icons = Arc::new(IconEngine::new(&cfg, Arc::clone(&shutdown), main_hwnd));
        let ai = Arc::new(AiRuntime::new(main_hwnd, Arc::clone(&shutdown)));

        let mut app = Box::new(Self {
            shutdown,
            config_lock,
            plugins,
            clipboard,
            icons,
            ai,
            palette,
            settings: None,
            hotkey: None,
            clip_listener: None,
            tray_registered: false,
            last_results: Vec::new(),
            last_prev_fg: None,
            last_had_caret: false,
        });

        app.install_hooks(&cfg)?;
        app.register_tray_icon();
        unsafe {
            let _ = SetTimer(Some(main_hwnd), SESSION_PRUNE_TIMER_ID, SESSION_PRUNE_INTERVAL_MS, None);
        }

        Ok(app)
    }

    fn install_hooks(&mut self, cfg: &AppConfig) -> Result<(), String> {
        let main_hwnd = self.palette.hwnd();

        if let Some(prev) = self.hotkey.take() {
            prev.uninstall();
        }
        let hk = HotkeyHook::install(main_hwnd, &cfg.hotkey)?;
        self.hotkey = Some(hk);

        if self.clip_listener.is_none() {
            let cl = ClipboardListener::install(main_hwnd)?;
            self.clip_listener = Some(cl);
        }
        Ok(())
    }

    fn register_tray_icon(&mut self) {
        if self.tray_registered {
            return;
        }
        let mut nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.palette.hwnd(),
            uID: TRAY_ICON_ID,
            uFlags: NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: WM_TRAY_CALLBACK,
            ..Default::default()
        };
        let tip = to_wide_null("QuickPalette — Alt+Space to toggle");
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
            hWnd: self.palette.hwnd(),
            uID: TRAY_ICON_ID,
            ..Default::default()
        };
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        }
        self.tray_registered = false;
    }

    fn toggle_palette(&mut self) {
        if self.palette.is_visible() {
            self.ai.cancel_active();
            self.palette.hide();
        } else {
            let fg = foreground_window();
            let prev_fg = (fg != self.palette.hwnd() && !fg.is_invalid()).then_some(fg);
            let had_caret = has_active_editable_caret();
            self.last_prev_fg = prev_fg;
            self.last_had_caret = had_caret;

            self.palette.show_at_active_monitor(prev_fg, had_caret);
            self.refresh_query();
        }
    }

    fn refresh_query(&mut self) {
        let cfg_guard = self.config_lock.read();
        let chip = self.palette.active_chip();
        let trimmed = self.palette.trimmed_query();
        let raw_query = self.palette.raw_query();

        let ctx = AppContext {
            raw_query: &raw_query,
            trimmed_query: &trimmed,
            config: &cfg_guard,
            prev_fg_hwnd: self.last_prev_fg,
            has_editable_caret: self.last_had_caret,
        };

        let results = self.plugins.query(chip.as_ref(), &ctx);
        let max_rows = cfg_guard.max_results.clamp(3, 15) as usize;
        let capped: Vec<SearchResult> = results.into_iter().take(max_rows).collect();
        self.last_results = capped.clone();
        drop(cfg_guard);

        self.palette.set_results(capped, &self.icons);
    }

    fn execute_selected(&mut self, index: usize, force_admin: bool) {
        let Some(mut result) = self.last_results.get(index).cloned() else {
            return;
        };
        if force_admin
            && let ResultAction::ShellOpen { run_as_admin, .. } = &mut result.action
        {
            *run_as_admin = true;
        }

        let cfg_guard = self.config_lock.read();
        let trimmed = self.palette.trimmed_query();
        let raw_query = self.palette.raw_query();
        let ctx = AppContext {
            raw_query: &raw_query,
            trimmed_query: &trimmed,
            config: &cfg_guard,
            prev_fg_hwnd: self.last_prev_fg,
            has_editable_caret: self.last_had_caret,
        };

        let outcome = self
            .plugins
            .execute_result(&result, &ctx, &self.config_lock);
        drop(cfg_guard);

        match outcome {
            Ok(ExecOutcome::HideAndReset) => {
                self.ai.cancel_active();
                self.palette.hide_and_reset();
                self.last_results.clear();
            }
            Ok(ExecOutcome::HideKeepState) => {
                self.palette.hide();
            }
            Ok(ExecOutcome::SwitchToAskAndSend(prompt)) => {
                self.palette.enter_ask_mode_and_send(&prompt);
                let cfg_snap = self.config_lock.read().clone();
                let _ = self.ai.submit_prompt(&prompt, Vec::new(), None, &cfg_snap);
            }
            Ok(ExecOutcome::OpenSettings) => {
                self.palette.hide();
                self.open_or_focus_settings();
            }
            Ok(ExecOutcome::ReloadConfig) => {
                self.reload_configuration();
            }
            Ok(ExecOutcome::ClearIconCache) => {
                self.icons.clear_cache();
                self.palette.invalidate();
            }
            Ok(ExecOutcome::RequestExit) => {
                self.request_exit();
            }
            Err(err) => {
                self.palette.set_status_banner(Some(&err));
                self.palette.invalidate();
            }
        }
    }

    fn on_context_menu_requested(&mut self, index: usize, screen_x: i32, screen_y: i32) {
        let Some(result) = self.last_results.get(index).cloned() else {
            return;
        };
        let has_custom = resolve_custom_icon_key(&result)
            .is_some_and(|k| self.icons.has_custom_override(&k));

        let chosen = show_result_context_menu(
            self.palette.hwnd(),
            screen_x,
            screen_y,
            &result,
            has_custom,
        );
        let Some(action) = chosen else {
            return;
        };

        match action {
            ContextAction::Open => {
                let admin = is_key_down(VK_CONTROL) && is_key_down(VK_SHIFT);
                self.execute_selected(index, admin);
            }
            ContextAction::RunAsAdmin => {
                self.execute_selected(index, true);
            }
            ContextAction::OpenFileLocation(path) => {
                let _ = reveal_in_explorer(&path);
                self.palette.hide_and_reset();
            }
            ContextAction::CopyTarget(text) => {
                let _ = write_clipboard_text(&text);
                self.palette.hide_and_reset();
            }
            ContextAction::BeginInlineRename(path) => {
                self.palette.begin_inline_rename(path);
            }
            ContextAction::MoveToRecycleBin(path) => {
                if move_to_recycle_bin(self.palette.hwnd(), &path).is_ok() {
                    self.plugins.notify_file_removed(&path);
                    self.refresh_query();
                }
            }
            ContextAction::TogglePinClip(clip_id) => {
                self.clipboard.toggle_pin(&clip_id);
                self.refresh_query();
            }
            ContextAction::DeleteClip(clip_id) => {
                if let Some(img_path) = self.clipboard.image_path_for(&clip_id) {
                    self.icons.invalidate_thumbnail(&img_path);
                }
                self.clipboard.remove_clip(&clip_id);
                self.refresh_query();
            }
            ContextAction::SetCustomIcon(key) => {
                if let Some(img_path) = pick_icon_image_file(self.palette.hwnd())
                    && self.icons.import_custom_icon(&key, &img_path).is_ok()
                {
                    self.palette.invalidate();
                }
            }
            ContextAction::ResetCustomIcon(key) => {
                self.icons.remove_custom_icon(&key);
                self.palette.invalidate();
            }
            ContextAction::HideItem(id) => {
                let mut cfg = self.config_lock.write();
                if !cfg.hidden_items.iter().any(|h| h.eq_ignore_ascii_case(&id)) {
                    cfg.hidden_items.push(id);
                    let _ = cfg.save();
                }
                drop(cfg);
                self.refresh_query();
            }
        }
    }

    fn commit_inline_rename(&mut self, old_path: &PathBuf, new_name: &str) {
        match rename_file_inline(old_path, new_name) {
            Ok(new_path) => {
                self.plugins.notify_file_renamed(old_path, &new_path);
                self.palette.finish_inline_rename(None);
                self.refresh_query();
            }
            Err(err) => {
                self.palette.set_status_banner(Some(&err));
                self.palette.invalidate();
            }
        }
    }

    fn on_clipboard_updated(&mut self) {
        if let Some(hint) = self.clipboard.capture_from_system_clipboard() {
            self.plugins.set_recent_clip(Some(hint));
            if self.palette.is_visible() && self.palette.trimmed_query().is_empty() {
                self.refresh_query();
            }
        }
    }

    fn on_ai_events_ready(&mut self) {
        let events = self.ai.poll_events();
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
                    if let Some(banner) = self.ai.status_banner() {
                        self.palette.set_status_banner(Some(&banner));
                    }
                    self.palette.invalidate();
                }
            }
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
        let palette_hwnd = self.palette.hwnd();
        let cfg_lock = Arc::clone(&self.config_lock);
        let icons = Arc::clone(&self.icons);
        let ai = Arc::clone(&self.ai);

        let on_apply = Box::new(move |new_cfg: &AppConfig| {
            let _ = shell_open("", None, None, false); // keep closure clean below
            let _ = new_cfg;
        });

        match SettingsWindow::open(palette_hwnd, cfg_lock, icons, ai, apps, Some(on_apply)) {
            Ok(win) => {
                self.settings = Some(win);
            }
            Err(err) => {
                self.palette.set_status_banner(Some(&err));
                self.palette.invalidate();
            }
        }
    }

    fn reload_configuration(&mut self) {
        let fresh = AppConfig::load_or_default();
        *self.config_lock.write() = fresh.clone();
        self.plugins.on_reload_config(&fresh);
        self.clipboard.on_reload_config(&fresh);
        self.icons.on_reload_config(&fresh);
        self.ai.clear_cooldowns();
        let _ = self.install_hooks(&fresh);
        self.palette.apply_config(&fresh);
        self.refresh_query();
    }

    fn request_exit(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        self.ai.cancel_active();
        self.icons.wake_for_shutdown();
        if let Some(hk) = self.hotkey.take() {
            hk.uninstall();
        }
        if let Some(cl) = self.clip_listener.take() {
            cl.uninstall();
        }
        self.remove_tray_icon();
        let main_hwnd = self.palette.hwnd();
        if !main_hwnd.is_invalid() {
            unsafe {
                let _ = KillTimer(Some(main_hwnd), SESSION_PRUNE_TIMER_ID);
                let _ = PostMessageW(Some(main_hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }
}

impl Drop for QuickPaletteApp {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        self.ai.cancel_active();
        self.icons.wake_for_shutdown();
        if let Some(hk) = self.hotkey.take() {
            hk.uninstall();
        }
        if let Some(cl) = self.clip_listener.take() {
            cl.uninstall();
        }
        self.remove_tray_icon();
    }
}

fn is_key_down(vk: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY) -> bool {
    (unsafe { GetKeyState(i32::from(vk.0)) } as u16 & 0x8000) != 0
}

fn ensure_single_instance() -> Option<windows::Win32::Foundation::HANDLE> {
    let handle = unsafe { CreateMutexW(None, false, SINGLE_INSTANCE_MUTEX) }.ok()?;
    let last_err = unsafe { GetLastError() };
    if last_err == ERROR_ALREADY_EXISTS {
        return None;
    }
    Some(handle)
}

fn main() {
    let Some(_instance_mutex) = ensure_single_instance() else {
        return;
    };

    let Ok(_com) = ComGuard::init_sta() else {
        return;
    };

    let shutdown = Arc::new(AtomicBool::new(false));
    let Ok(mut app) = QuickPaletteApp::new(Arc::clone(&shutdown)) else {
        return;
    };

    let main_hwnd = app.palette.hwnd();
    let mut app_ptr_map: HashMap<usize, *mut QuickPaletteApp> = HashMap::new();
    app_ptr_map.insert(main_hwnd.0 as usize, &mut *app as *mut QuickPaletteApp);

    // Pump Win32 message loop, dispatching `wm::*` signals from the palette/hook layer
    // onto `QuickPaletteApp` cleanly while keeping Settings window messages routed.
    let mut msg = MSG::default();
    while !shutdown.load(Ordering::Acquire) {
        let ret = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if ret.0 <= 0 {
            break;
        }

        // Clean up destroyed Settings window pointer if closed.
        if let Some(sw) = app.settings.as_ref()
            && !sw.is_alive()
        {
            app.settings = None;
        }

        match msg.message {
            WM_HOTKEY => {
                app.toggle_palette();
                continue;
            }
            m if m == wm::CLIPBOARD_UPDATED => {
                app.on_clipboard_updated();
                continue;
            }
            m if m == wm::AI_EVENT => {
                app.on_ai_events_ready();
                continue;
            }
            m if m == wm::RELOAD_CONFIG => {
                app.reload_configuration();
                continue;
            }
            m if m == wm::OPEN_SETTINGS => {
                app.open_or_focus_settings();
                continue;
            }
            WM_TIMER if msg.hwnd == main_hwnd && msg.wParam.0 == SESSION_PRUNE_TIMER_ID => {
                app.ai.store.load_and_prune();
                continue;
            }
            WM_DESTROY if msg.hwnd == main_hwnd => {
                shutdown.store(true, Ordering::Release);
                unsafe { PostQuitMessage(0) };
                break;
            }
            _ => {}
        }

        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        // Give background workers a micro-yield only if shutdown was just triggered.
        let _ = &app_ptr_map;
        let _ = Duration::from_millis(0);
        let _ = thread::yield_now();
    }

    let _ = LRESULT(0);
    let _ = c_void::default();
}
