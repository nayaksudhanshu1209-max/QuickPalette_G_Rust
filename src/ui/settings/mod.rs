pub mod renderer;
pub mod state;

use std::sync::Arc;

use parking_lot::RwLock;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT,
    D2D1_RENDER_TARGET_USAGE_NONE, D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWriteCreateFactory, IDWriteFactory,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, VIRTUAL_KEY, VK_BACK, VK_CONTROL, VK_DELETE,
    VK_ESCAPE, VK_LEFT, VK_MENU, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_V,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DestroyWindow,
    GWLP_USERDATA, GetClientRect, GetWindowLongPtrW, IDC_ARROW, IsWindow, KillTimer, LoadCursorW,
    PostMessageW, RegisterClassW, SW_SHOWNORMAL, SetForegroundWindow, SetTimer, SetWindowLongPtrW,
    ShowWindow, WINDOW_EX_STYLE, WM_CHAR, WM_CLOSE, WM_DESTROY, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_TIMER, WNDCLASSW, WS_CAPTION,
    WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU, WS_VISIBLE,
};
use windows::core::{PCWSTR, w};

use crate::ai::AiRuntime;
use crate::config::{AppConfig, ListMode, Rgba};
use crate::hooks::wm;
use crate::icons::IconEngine;
use crate::plugins::apps::IndexedApp;
use crate::ui::context_menu::pick_icon_image_file;
use crate::win_utils::clipboard_io::read_clipboard_text;

use self::renderer::{HitEntry, SettingsHit, SettingsPalette, SettingsRenderer};
use self::state::{PROVIDER_PRESETS, SettingsState, TestConnStatus};

const SETTINGS_CLASS: PCWSTR = w!("QuickPaletteSettingsWnd");
const WINDOW_W_DIP: f32 = 820.0;
const WINDOW_H_DIP: f32 = 600.0;
const CARET_TIMER_ID: usize = 1;

/// Callback invoked on the main thread when the user clicks **Save & Apply**.
pub type ApplyConfigCallback = Box<dyn Fn(&AppConfig) + 'static>;

/// Native Win32 Settings window controller.
pub struct SettingsWindow {
    hwnd: HWND,
    palette_hwnd: HWND,
    state: SettingsState,
    renderer: SettingsRenderer,
    rt: ID2D1DCRenderTarget,
    icons: Arc<IconEngine>,
    ai: Arc<AiRuntime>,
    config_lock: Arc<RwLock<AppConfig>>,
    hits: Vec<HitEntry>,
    caret_visible: bool,
    on_apply: Option<ApplyConfigCallback>,
}

impl SettingsWindow {
    /// Opens (or focuses) the singleton Settings window.
    pub fn open(
        palette_hwnd: HWND,
        config_lock: Arc<RwLock<AppConfig>>,
        icons: Arc<IconEngine>,
        ai: Arc<AiRuntime>,
        indexed_apps: Vec<IndexedApp>,
        on_apply: Option<ApplyConfigCallback>,
    ) -> Result<Box<Self>, String> {
        register_class_once()?;

        let d2d_factory: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) }
                .map_err(|e| format!("D2D1CreateFactory failed: {e}"))?;
        let dwrite: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }
            .map_err(|e| format!("DWriteCreateFactory failed: {e}"))?;

        let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };
        let rt = unsafe { d2d_factory.CreateDCRenderTarget(&rt_props) }
            .map_err(|e| format!("CreateDCRenderTarget failed: {e}"))?;

        let renderer = SettingsRenderer::new(d2d_factory, dwrite)?;
        let cfg_snapshot = config_lock.read().clone();
        let state = SettingsState::new(&cfg_snapshot, indexed_apps, icons.preset());

        let hinst = unsafe { GetModuleHandleW(PCWSTR::null()) }
            .map_err(|e| format!("GetModuleHandleW failed: {e}"))?;
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_VISIBLE;

        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                SETTINGS_CLASS,
                w!("QuickPalette Settings"),
                style,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                WINDOW_W_DIP as i32,
                WINDOW_H_DIP as i32,
                None,
                None,
                Some(hinst.into()),
                None,
            )
        }
        .map_err(|e| format!("CreateWindowExW(Settings) failed: {e}"))?;

        let mut win = Box::new(Self {
            hwnd,
            palette_hwnd,
            state,
            renderer,
            rt,
            icons,
            ai,
            config_lock,
            hits: Vec::new(),
            caret_visible: true,
            on_apply,
        });

        let ptr = (&mut *win as *mut Self) as isize;
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr);
            let _ = SetTimer(Some(hwnd), CARET_TIMER_ID, 530, None);
            let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
            let _ = SetForegroundWindow(hwnd);
        }
        win.invalidate();
        Ok(win)
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn is_alive(&self) -> bool {
        !self.hwnd.is_invalid() && unsafe { IsWindow(Some(self.hwnd)).as_bool() }
    }

    pub fn focus(&self) {
        if self.is_alive() {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOWNORMAL);
                let _ = SetForegroundWindow(self.hwnd);
            }
        }
    }

    /// Updates an async `Test Connection` badge when `AiEvent::TestConnectionResult` arrives.
    pub fn on_test_connection_result(&mut self, model_id: &str, ok: bool, detail: String) {
        let status = if ok {
            TestConnStatus::Success { detail }
        } else {
            TestConnStatus::Failed { detail }
        };
        self.state.test_statuses.insert(model_id.to_string(), status);
        self.invalidate();
    }

    pub fn invalidate(&self) {
        if self.is_alive() {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    fn dpi_scale(&self) -> f32 {
        let dpi = unsafe { GetDpiForWindow(self.hwnd) };
        if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
    }

    fn on_paint(&mut self) {
        let mut ps = PAINTSTRUCT::default();
        let hdc = unsafe { BeginPaint(self.hwnd, &mut ps) };
        if hdc.is_invalid() {
            return;
        }
        let mut rc = RECT::default();
        if unsafe { GetClientRect(self.hwnd, &mut rc) }.is_ok() {
            let scale = self.dpi_scale();
            let w_dip = (rc.right - rc.left) as f32 / scale;
            let h_dip = (rc.bottom - rc.top) as f32 / scale;

            if unsafe { self.rt.BindDC(hdc, &rc) }.is_ok() {
                unsafe {
                    self.rt.SetDpi(96.0 * scale, 96.0 * scale);
                    self.rt.BeginDraw();
                }
                let pal = SettingsPalette::dark(Rgba { r: 99, g: 140, b: 255, a: 255 });
                self.hits = self.renderer.render(
                    &self.rt,
                    w_dip,
                    h_dip,
                    &mut self.state,
                    &self.icons,
                    &pal,
                    self.caret_visible,
                );
                let _ = unsafe { self.rt.EndDraw(None, None) };
            }
        }
        let _ = unsafe { EndPaint(self.hwnd, &ps) };
    }

    fn on_mouse_down(&mut self, x_dip: f32, y_dip: f32) {
        // Hit-test in reverse paint order so top-most controls (buttons/handles) win.
        let hit = self
            .hits
            .iter()
            .rev()
            .find(|e| e.rect.contains(x_dip, y_dip))
            .map(|e| e.hit.clone());

        let Some(action) = hit else {
            self.state.focused_field = None;
            self.state.hotkey_capture.capturing = false;
            self.invalidate();
            return;
        };

        self.handle_hit(action, y_dip);
        self.invalidate();
    }

    fn on_mouse_move(&mut self, y_dip: f32) {
        let Some(drag_idx) = self.state.bucket_drag.dragging_index else {
            return;
        };
        self.state.bucket_drag.pointer_y = y_dip;
        for entry in &self.hits {
            if let SettingsHit::BucketRowSlot(slot_idx) = entry.hit
                && y_dip >= entry.rect.y
                && y_dip <= entry.rect.y + entry.rect.h
                && slot_idx != drag_idx
            {
                self.state.reorder_bucket(drag_idx, slot_idx);
                self.state.bucket_drag.dragging_index = Some(slot_idx);
                self.state.bucket_drag.hover_index = Some(slot_idx);
                self.invalidate();
                break;
            }
        }
    }

    fn on_mouse_up(&mut self) {
        if self.state.bucket_drag.dragging_index.is_some() {
            self.state.bucket_drag.dragging_index = None;
            self.state.bucket_drag.hover_index = None;
            let _ = unsafe { ReleaseCapture() };
            self.invalidate();
        }
    }

    fn on_mouse_wheel(&mut self, wheel_delta: i16) {
        let step = -(f32::from(wheel_delta) / 120.0) * 44.0;
        self.state.scroll_y = (self.state.scroll_y + step).clamp(0.0, self.state.max_scroll_y);
        self.invalidate();
    }

    fn on_key_down(&mut self, vk: u16) {
        if self.state.hotkey_capture.capturing {
            if vk == VK_ESCAPE.0 {
                self.state.hotkey_capture.capturing = false;
                self.invalidate();
                return;
            }
            if let Some(combo) = format_captured_hotkey(vk) {
                self.state.draft.hotkey = combo.clone();
                self.state.hotkey_capture.capturing = false;
                self.state.hotkey_capture.preview.clear();
                self.state.dirty = true;
                self.state.set_toast(format!("Hotkey set to {combo}"), false);
                self.invalidate();
            }
            return;
        }

        let ctrl = is_key_down(VK_CONTROL);
        match vk {
            v if v == VK_ESCAPE.0 => {
                let _ = unsafe { DestroyWindow(self.hwnd) };
            }
            v if v == VK_BACK.0 => {
                self.state.backspace_focused();
                self.invalidate();
            }
            v if v == VK_DELETE.0 => {
                self.state.delete_forward_focused();
                self.invalidate();
            }
            v if v == VK_LEFT.0 => {
                self.state.move_caret(-1);
                self.invalidate();
            }
            v if v == VK_RIGHT.0 => {
                self.state.move_caret(1);
                self.invalidate();
            }
            v if v == VK_V.0 && ctrl => {
                if let Some(text) = read_clipboard_text(64 * 1024) {
                    self.state.paste_into_focused(&text);
                    self.invalidate();
                }
            }
            v if v == VK_RETURN.0 => {
                self.state.focused_field = None;
                self.invalidate();
            }
            _ => {}
        }
    }

    fn on_char(&mut self, ch: char) {
        if self.state.hotkey_capture.capturing || ch.is_control() {
            return;
        }
        self.state.insert_char(ch);
        self.caret_visible = true;
        self.invalidate();
    }

    fn handle_hit(&mut self, hit: SettingsHit, y_dip: f32) {
        match hit {
            SettingsHit::SelectTab(tab) => self.state.switch_tab(tab),
            SettingsHit::FocusField(f) => {
                self.state.focus_field(f);
                self.caret_visible = true;
            }
            SettingsHit::ToggleStartWithWindows => {
                self.state.draft.run_at_startup = !self.state.draft.run_at_startup;
                self.state.dirty = true;
            }
            SettingsHit::ToggleListMode => {
                self.state.draft.list_mode = match self.state.draft.list_mode {
                    ListMode::Categorized => ListMode::Flat,
                    ListMode::Flat => ListMode::Categorized,
                };
                self.state.dirty = true;
            }
            SettingsHit::ToggleAutoFailover => {
                self.state.draft.ai.auto_fallback = !self.state.draft.ai.auto_fallback;
                self.state.dirty = true;
            }
            SettingsHit::ToggleCmdAdmin => {
                self.state.cmd_form.run_as_admin = !self.state.cmd_form.run_as_admin;
            }
            SettingsHit::CaptureHotkey => {
                self.state.focused_field = None;
                self.state.hotkey_capture.capturing = !self.state.hotkey_capture.capturing;
                self.state.hotkey_capture.preview.clear();
            }
            SettingsHit::AdjustMaxResults(delta) => {
                let next = ((self.state.draft.max_results as i32) + delta).clamp(3, 15) as u32;
                self.state.draft.max_results = next;
                self.state.dirty = true;
            }
            SettingsHit::AdjustBucketCap(bucket, delta) => {
                self.state.adjust_bucket_cap(bucket, delta);
            }
            SettingsHit::DragBucketHandle(idx) => {
                self.state.bucket_drag.dragging_index = Some(idx);
                self.state.bucket_drag.pointer_y = y_dip;
                unsafe { let _ = SetCapture(self.hwnd); }
            }
            SettingsHit::BucketRowSlot(_) => {}
            SettingsHit::AddFolder => match self.state.add_indexed_folder() {
                Ok(()) => self.state.set_toast("Folder added to index", false),
                Err(e) => self.state.set_toast(e, true),
            },
            SettingsHit::RemoveFolder(idx) => self.state.remove_indexed_folder(idx),
            SettingsHit::SelectTheme(name) => {
                self.state.draft.apply_theme_preset(&name);
                self.state.dirty = true;
            }
            SettingsHit::AdjustOpacity(delta_pct) => {
                let cur = ((f32::from(self.state.draft.opacity) / 255.0) * 100.0).round() as i32;
                let next = (cur + delta_pct).clamp(50, 100);
                self.state.draft.opacity =
                    ((next as f32 / 100.0) * 255.0).round().clamp(120.0, 255.0) as u8;
                self.state.dirty = true;
            }
            SettingsHit::ApplyProviderPreset(idx) => {
                if let Some(p) = PROVIDER_PRESETS.get(idx) {
                    self.state.model_form.apply_preset(p);
                }
            }
            SettingsHit::SaveModelForm => match self.state.commit_model_form() {
                Ok(_) => self.state.set_toast("BYOM profile saved (DPAPI encrypted)", false),
                Err(e) => self.state.set_toast(e, true),
            },
            SettingsHit::ClearModelForm => self.state.model_form.clear(),
            SettingsHit::SetActiveModel(id) => self.state.set_active_model(&id),
            SettingsHit::EditModel(id) => {
                if let Some(p) = self.state.draft.ai_models.iter().find(|m| m.id == id).cloned() {
                    self.state.model_form.load_profile(&p);
                }
            }
            SettingsHit::TestModel(id) => {
                if let Some(p) = self.state.draft.ai_models.iter().find(|m| m.id == id).cloned() {
                    self.state
                        .test_statuses
                        .insert(id.clone(), TestConnStatus::Running);
                    self.ai.engine.spawn_test_connection(
                        p.id,
                        p.server_endpoint,
                        p.model_request_name,
                        p.api_key_enc.unwrap_or_default(),
                        true,
                    );
                }
            }
            SettingsHit::DeleteModel(id) => self.state.delete_model(&id),
            SettingsHit::SaveBangForm => match self.state.commit_bang_form() {
                Ok(()) => self.state.set_toast("Bang saved", false),
                Err(e) => self.state.set_toast(e, true),
            },
            SettingsHit::DeleteBang(idx) => self.state.delete_bang(idx),
            SettingsHit::SaveCommandForm => match self.state.commit_command_form() {
                Ok(()) => self.state.set_toast("Custom command saved", false),
                Err(e) => self.state.set_toast(e, true),
            },
            SettingsHit::DeleteCommand(idx) => self.state.delete_command(&idx),
            SettingsHit::SelectSobelPreset(preset) => {
                self.state.icon_studio.selected_preset = preset;
                self.icons.set_preset(preset);
                self.state.set_toast(format!("Sobel preset: {}", preset.label()), false);
            }
            SettingsHit::ImportAppIcon(app_id) => {
                if let Some(path) = pick_icon_image_file(self.hwnd) {
                    match self.icons.import_custom_icon(&app_id, &path) {
                        Ok(_) => self.state.set_toast("Custom icon imported", false),
                        Err(e) => self.state.set_toast(e, true),
                    }
                }
            }
            SettingsHit::ResetAppIcon(app_id) => {
                self.icons.remove_custom_icon(&app_id);
                self.state.set_toast("Custom icon reset", false);
            }
            SettingsHit::ClearIconCache => {
                self.icons.clear_cache();
                self.state.set_toast("Icon cache cleared", false);
            }
            SettingsHit::UnhideItem(id) => self.state.unhide_item(&id),
            SettingsHit::ClearFrecency => {
                self.state.draft.frecency.clear();
                self.state.dirty = true;
                self.state.set_toast("Frecency history cleared", false);
            }
            SettingsHit::ClearUrlHabits => {
                self.state.draft.habits.clear();
                self.state.dirty = true;
                self.state.set_toast("URL habits cleared", false);
            }
            SettingsHit::ClearAiSessions => {
                self.ai.store.clear_all();
                self.state.set_toast("AI chat sessions cleared", false);
            }
            SettingsHit::SaveAndApply => self.save_and_apply(),
            SettingsHit::CloseWindow => {
                let _ = unsafe { DestroyWindow(self.hwnd) };
            }
        }
    }

    fn save_and_apply(&mut self) {
        match self.state.draft.save() {
            Ok(()) => {
                *self.config_lock.write() = self.state.draft.clone();
                self.state.dirty = false;
                self.ai.clear_cooldowns();
                if let Some(cb) = &self.on_apply {
                    cb(&self.state.draft);
                }
                if !self.palette_hwnd.is_invalid() {
                    unsafe {
                        let _ = PostMessageW(
                            Some(self.palette_hwnd),
                            wm::RELOAD_CONFIG,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
                self.state.set_toast("Saved and applied", false);
            }
            Err(e) => self.state.set_toast(format!("Save failed: {e}"), true),
        }
    }
}

fn register_class_once() -> Result<(), String> {
    use std::sync::OnceLock;
    static REG: OnceLock<Result<(), String>> = OnceLock::new();
    REG.get_or_init(|| {
        let hinst = unsafe { GetModuleHandleW(PCWSTR::null()) }
            .map_err(|e| format!("GetModuleHandleW: {e}"))?;
        let cursor = unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default();
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(settings_wndproc),
            hInstance: hinst.into(),
            hCursor: cursor,
            lpszClassName: SETTINGS_CLASS,
            ..Default::default()
        };
        let atom = unsafe { RegisterClassW(&wc) };
        if atom == 0 {
            return Err("RegisterClassW(Settings) failed".to_string());
        }
        Ok(())
    })
    .clone()
}

unsafe extern "system" fn settings_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut SettingsWindow;
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let this = unsafe { &mut *ptr };

    match msg {
        WM_PAINT => {
            this.on_paint();
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let scale = this.dpi_scale();
            let x = (lparam.0 & 0xFFFF) as i16 as f32 / scale;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
            this.on_mouse_down(x, y);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let scale = this.dpi_scale();
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
            this.on_mouse_move(y);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            this.on_mouse_up();
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16;
            this.on_mouse_wheel(delta);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            this.on_key_down(wparam.0 as u16);
            LRESULT(0)
        }
        WM_CHAR => {
            if let Some(ch) = char::from_u32(wparam.0 as u32) {
                this.on_char(ch);
            }
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == CARET_TIMER_ID => {
            if this.state.focused_field.is_some() {
                this.caret_visible = !this.caret_visible;
                this.invalidate();
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = unsafe { KillTimer(Some(hwnd), CARET_TIMER_ID) };
            unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn is_key_down(vk: VIRTUAL_KEY) -> bool {
    (unsafe { GetKeyState(i32::from(vk.0)) } as u16 & 0x8000) != 0
}

fn format_captured_hotkey(vk: u16) -> Option<String> {
    // Ignore bare modifier presses until a primary key is struck.
    if matches!(vk, 0x10..=0x12 | 0x5B | 0x5C | 0xA0..=0xA5) {
        return None;
    }
    let mut parts = Vec::new();
    if is_key_down(VK_CONTROL) {
        parts.push("Ctrl".to_string());
    }
    if is_key_down(VK_MENU) {
        parts.push("Alt".to_string());
    }
    if is_key_down(VK_SHIFT) {
        parts.push("Shift".to_string());
    }
    if parts.is_empty() {
        return None;
    }
    let key_name = match vk {
        0x20 => "Space".to_string(),
        0x30..=0x39 | 0x41..=0x5A => (vk as u8 as char).to_string(),
        0x70..=0x7B => format!("F{}", vk - 0x6F),
        _ => return None,
    };
    parts.push(key_name);
    Some(parts.join("+"))
}
