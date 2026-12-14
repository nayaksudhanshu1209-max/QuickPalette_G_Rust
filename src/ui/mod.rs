pub mod context_menu;
pub mod markdown;
pub mod palette;
pub mod settings;

use std::sync::Arc;

use parking_lot::RwLock;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::config::AppConfig;
use crate::hooks::wm;

/// Signals the host window to open or focus the Direct2D Settings window.
pub fn open_settings_window(host_hwnd: HWND, _config: Arc<RwLock<AppConfig>>) {
    if !host_hwnd.is_invalid() {
        unsafe {
            let _ = PostMessageW(Some(host_hwnd), wm::OPEN_SETTINGS, WPARAM(0), LPARAM(0));
        }
    }
}
