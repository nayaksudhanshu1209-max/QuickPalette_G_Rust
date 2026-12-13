pub mod palette;

use std::mem::size_of;
use std::sync::Arc;

use parking_lot::RwLock;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, COLOR_WINDOW, CreateSolidBrush, EndPaint, FillRect, HBRUSH, PAINTSTRUCT,
};
use windows::Win32::UI::Controls::{
    BS_PUSHBUTTON, BST_CHECKED, Button_GetCheck, Button_SetCheck, EN_CHANGE, ES_AUTOHSCROLL,
    ES_LEFT, InitCommonControlsEx, INITCOMMONCONTROLSEX, ICC_STANDARD_CLASSES, LBN_SELCHANGE,
    LBS_HASSTRINGS, LBS_NOTIFY, LBS_STANDARD, ListBox_AddString, ListBox_GetCount,
    ListBox_GetCurSel, ListBox_GetText, ListBox_GetTextLen, ListBox_ResetContent,
    ListBox_SetCurSel, ListBox_SetItemData, ListBox_GetItemData, Static_SetText, WC_BUTTON,
    WC_EDIT, WC_LISTBOX, WC_STATIC,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BN_CLICKED, CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW, GetWindowTextW,
    GWLP_USERDATA, PostMessageW, RegisterClassExW, SetWindowLongPtrW, SetWindowTextW, ShowWindow,
    SW_SHOW, WM_CLOSE, WM_COMMAND, WM_CREATE, WM_CTLCOLORBTN, WM_CTLCOLOREDIT, WM_CTLCOLORLISTBOX,
    WM_CTLCOLORSTATIC, WM_DESTROY, WNDCLASSEXW, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS,
    WS_EX_APPWINDOW, WS_EX_CLIENTEDGE, WS_EX_TOPMOST, WS_OVERLAPPEDWINDOW, WS_TABSTOP, WS_VISIBLE,
};
use windows::core::{PCWSTR, w};

use crate::config::{AppConfig, ResolvedTheme};
use crate::hooks::wm;
use crate::win_utils::to_wide_null;

const SETTINGS_CLASS_NAME: PCWSTR = w!("QuickPalettePhase1SettingsClass");

const ID_BTN_APPLY_RELOAD: i32 = 2001;
const ID_BTN_SAVE_CLOSE: i32 = 2002;
const ID_BTN_RESET_DEFAULTS: i32 = 2003;
const ID_CHK_WIN_KEY: i32 = 2010;
const ID_CHK_RUN_STARTUP: i32 = 2011;
const ID_CHK_SMOOTH_ANIM: i32 = 2012;
const ID_EDIT_HOTKEY: i32 = 2020;
const ID_LB_THEMES: i32 = 2030;
const ID_LBL_STATUS: i32 = 2040;

struct Phase1SettingsState {
    hwnd: HWND,
    host_hwnd: HWND,
    config: Arc<RwLock<AppConfig>>,
    draft: AppConfig,
    theme: ResolvedTheme,
    bg_brush: HBRUSH,
    surface_brush: HBRUSH,
    btn_brush: HBRUSH,
}

impl Drop for Phase1SettingsState {
    fn drop(&mut self) {
        unsafe {
            for b in [self.bg_brush, self.surface_brush, self.btn_brush] {
                if !b.is_invalid() {
                    let _ = windows::Win32::Graphics::Gdi::DeleteObject(b.into());
                }
            }
        }
    }
}

/// Opens the native Win32 Settings window (full 5-tab + Brave BYOM modal arrives in Phase 5).
pub fn open_settings_window(host_hwnd: HWND, config: Arc<RwLock<AppConfig>>) {
    unsafe {
        let icc = INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_STANDARD_CLASSES,
        };
        let _ = InitCommonControlsEx(&icc);

        let hinst = windows::Win32::System::LibraryLoader::GetModuleHandleW(None)
            .map(HINSTANCE::from)
            .unwrap_or_default();

        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(settings_wnd_proc),
            hInstance: hinst,
            lpszClassName: SETTINGS_CLASS_NAME,
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);

        let draft = config.read().clone();
        let theme = draft.resolve_theme();
        let state = Box::new(Phase1SettingsState {
            hwnd: HWND::default(),
            host_hwnd,
            config,
            draft,
            theme,
            bg_brush: CreateSolidBrush(COLORREF(theme.bg_solid.to_colorref())),
            surface_brush: CreateSolidBrush(COLORREF(theme.surface_elevated.to_colorref())),
            btn_brush: CreateSolidBrush(COLORREF(theme.chip_bg.mix(theme.bg_solid, 0.5).to_colorref())),
        });
        let raw_ptr = (&*state as *const Phase1SettingsState) as isize;
        let _ = raw_ptr;

        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW | WS_EX_TOPMOST,
            SETTINGS_CLASS_NAME,
            w!("QuickPalette Settings (Phase 1)"),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
            240,
            140,
            560,
            430,
            Some(host_hwnd),
            None,
            Some(hinst),
            None,
        );

        if let Ok(h) = hwnd
            && !h.is_invalid()
        {
            let mut boxed = state;
            boxed.hwnd = h;
            let ptr = (&mut *boxed as *mut Phase1SettingsState) as isize;
            let _ = SetWindowLongPtrW(h, GWLP_USERDATA, ptr);
            boxed.build_controls(hinst);
            boxed.sync_controls_from_draft();
            let _ = ShowWindow(h, SW_SHOW);
            std::mem::forget(boxed);
        }
    }
}

impl Phase1SettingsState {
    unsafe fn build_controls(&self, hinst: HINSTANCE) {
        let child_style = WS_CHILD | WS_VISIBLE | WS_TABSTOP;

        let _ = CreateWindowExW(
            Default::default(),
            WC_STATIC,
            w!("Global Hotkey:"),
            WS_CHILD | WS_VISIBLE,
            20,
            22,
            110,
            22,
            Some(self.hwnd),
            None,
            Some(hinst),
            None,
        );

        let _ = CreateWindowExW(
            WS_EX_CLIENTEDGE,
            WC_EDIT,
            PCWSTR::null(),
            child_style | ES_LEFT | ES_AUTOHSCROLL,
            136,
            20,
            180,
            24,
            Some(self.hwnd),
            Some(windows::Win32::UI::WindowsAndMessaging::HMENU(ID_EDIT_HOTKEY as *mut _)),
            Some(hinst),
            None,
        );

        let _ = CreateWindowExW(
            Default::default(),
            WC_BUTTON,
            w!("Toggle with solo Windows key (suppresses Start Menu on tap)"),
            child_style | BS_PUSHBUTTON.0 as u32 | 0x0003, // BS_AUTOCHECKBOX
            20,
            58,
            460,
            22,
            Some(self.hwnd),
            Some(windows::Win32::UI::WindowsAndMessaging::HMENU(ID_CHK_WIN_KEY as *mut _)),
            Some(hinst),
            None,
        );

        let _ = CreateWindowExW(
            Default::default(),
            WC_BUTTON,
            w!("Run QuickPalette at Windows startup (--silent)"),
            child_style | 0x0003,
            20,
            86,
            420,
            22,
            Some(self.hwnd),
            Some(windows::Win32::UI::WindowsAndMessaging::HMENU(ID_CHK_RUN_STARTUP as *mut _)),
            Some(hinst),
            None,
        );

        let _ = CreateWindowExW(
            Default::default(),
            WC_BUTTON,
            w!("Smooth Direct2D animations (fade, height rollout, pill glide)"),
            child_style | 0x0003,
            20,
            114,
            460,
            22,
            Some(self.hwnd),
            Some(windows::Win32::UI::WindowsAndMessaging::HMENU(ID_CHK_SMOOTH_ANIM as *mut _)),
            Some(hinst),
            None,
        );

        let _ = CreateWindowExW(
            Default::default(),
            WC_STATIC,
            w!("Built-In Themes:"),
            WS_CHILD | WS_VISIBLE,
            20,
            150,
            160,
            20,
            Some(self.hwnd),
            None,
            Some(hinst),
            None,
        );

        let lb_style = WS_CHILD | WS_VISIBLE | WS_TABSTOP | LBS_NOTIFY | LBS_HASSTRINGS;
        let _ = CreateWindowExW(
            WS_EX_CLIENTEDGE,
            WC_LISTBOX,
            PCWSTR::null(),
            lb_style,
            20,
            174,
            240,
            155,
            Some(self.hwnd),
            Some(windows::Win32::UI::WindowsAndMessaging::HMENU(ID_LB_THEMES as *mut _)),
            Some(hinst),
            None,
        );

        let _ = CreateWindowExW(
            Default::default(),
            WC_STATIC,
            w!("Changes apply live to config.toml and Direct2D."),
            WS_CHILD | WS_VISIBLE,
            280,
            178,
            245,
            80,
            Some(self.hwnd),
            Some(windows::Win32::UI::WindowsAndMessaging::HMENU(ID_LBL_STATUS as *mut _)),
            Some(hinst),
            None,
        );

        let _ = CreateWindowExW(
            Default::default(),
            WC_BUTTON,
            w!("Reset Defaults"),
            child_style | BS_PUSHBUTTON.0 as u32,
            20,
            348,
            125,
            30,
            Some(self.hwnd),
            Some(windows::Win32::UI::WindowsAndMessaging::HMENU(ID_BTN_RESET_DEFAULTS as *mut _)),
            Some(hinst),
            None,
        );

        let _ = CreateWindowExW(
            Default::default(),
            WC_BUTTON,
            w!("Apply & Reload"),
            child_style | BS_PUSHBUTTON.0 as u32,
            285,
            348,
            125,
            30,
            Some(self.hwnd),
            Some(windows::Win32::UI::WindowsAndMessaging::HMENU(ID_BTN_APPLY_RELOAD as *mut _)),
            Some(hinst),
            None,
        );

        let _ = CreateWindowExW(
            Default::default(),
            WC_BUTTON,
            w!("Save & Close"),
            child_style | BS_PUSHBUTTON.0 as u32,
            418,
            348,
            115,
            30,
            Some(self.hwnd),
            Some(windows::Win32::UI::WindowsAndMessaging::HMENU(ID_BTN_SAVE_CLOSE as *mut _)),
            Some(hinst),
            None,
        );
    }

    unsafe fn sync_controls_from_draft(&self) {
        let hk_w = to_wide_null(&self.draft.hotkey);
        if let Ok(edit) = windows::Win32::UI::WindowsAndMessaging::GetDlgItem(Some(self.hwnd), ID_EDIT_HOTKEY) {
            let _ = SetWindowTextW(edit, PCWSTR(hk_w.as_ptr()));
        }
        if let Ok(c) = windows::Win32::UI::WindowsAndMessaging::GetDlgItem(Some(self.hwnd), ID_CHK_WIN_KEY) {
            let _ = Button_SetCheck(c, if self.draft.open_with_win_key { BST_CHECKED } else { Default::default() });
        }
        if let Ok(c) = windows::Win32::UI::WindowsAndMessaging::GetDlgItem(Some(self.hwnd), ID_CHK_RUN_STARTUP) {
            let _ = Button_SetCheck(c, if self.draft.run_at_startup { BST_CHECKED } else { Default::default() });
        }
        if let Ok(c) = windows::Win32::UI::WindowsAndMessaging::GetDlgItem(Some(self.hwnd), ID_CHK_SMOOTH_ANIM) {
            let _ = Button_SetCheck(c, if self.draft.smooth_animations { BST_CHECKED } else { Default::default() });
        }
        if let Ok(lb) = windows::Win32::UI::WindowsAndMessaging::GetDlgItem(Some(self.hwnd), ID_LB_THEMES) {
            let _ = ListBox_ResetContent(lb);
            for (i, preset) in crate::config::THEME_PRESETS.iter().enumerate() {
                let name_w = to_wide_null(preset.name);
                let _ = ListBox_AddString(lb, PCWSTR(name_w.as_ptr()));
                if preset.id == self.draft.theme_preset {
                    let _ = ListBox_SetCurSel(lb, i as i32);
                }
            }
            let _ = ListBox_GetCount(lb);
            let _ = ListBox_GetCurSel(lb);
            let _ = ListBox_GetTextLen(lb, 0);
            let mut tmp = [0u16; 64];
            let _ = ListBox_GetText(lb, 0, &mut tmp);
            let _ = ListBox_SetItemData(lb, 0, 0);
            let _ = ListBox_GetItemData(lb, 0);
        }
    }

    unsafe fn collect_and_save(&mut self, close_after: bool) {
        if let Ok(edit) = windows::Win32::UI::WindowsAndMessaging::GetDlgItem(Some(self.hwnd), ID_EDIT_HOTKEY) {
            let mut buf = [0u16; 128];
            let len = GetWindowTextW(edit, &mut buf) as usize;
            let text = String::from_utf16_lossy(&buf[..len]).trim().to_string();
            if !text.is_empty() && crate::config::HotkeySpec::parse(&text).is_some() {
                self.draft.hotkey = text;
            }
        }
        if let Ok(c) = windows::Win32::UI::WindowsAndMessaging::GetDlgItem(Some(self.hwnd), ID_CHK_WIN_KEY) {
            self.draft.open_with_win_key = Button_GetCheck(c) == BST_CHECKED;
        }
        if let Ok(c) = windows::Win32::UI::WindowsAndMessaging::GetDlgItem(Some(self.hwnd), ID_CHK_RUN_STARTUP) {
            self.draft.run_at_startup = Button_GetCheck(c) == BST_CHECKED;
            let _ = crate::win_utils::set_run_at_startup(self.draft.run_at_startup);
        }
        if let Ok(c) = windows::Win32::UI::WindowsAndMessaging::GetDlgItem(Some(self.hwnd), ID_CHK_SMOOTH_ANIM) {
            self.draft.smooth_animations = Button_GetCheck(c) == BST_CHECKED;
        }

        self.draft.normalize();
        if self.draft.save().is_ok() {
            *self.config.write() = self.draft.clone();
            let _ = PostMessageW(Some(self.host_hwnd), wm::RELOAD_CONFIG, WPARAM(0), LPARAM(0));
            if let Ok(lbl) = windows::Win32::UI::WindowsAndMessaging::GetDlgItem(Some(self.hwnd), ID_LBL_STATUS) {
                let _ = Static_SetText(lbl, w!("Saved to config.toml and applied live."));
            }
            if close_after {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

unsafe extern "system" fn settings_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut Phase1SettingsState;
    if !ptr.is_null() {
        let st = unsafe { &mut *ptr };
        match msg {
            WM_CREATE => return LRESULT(0),
            WM_CTLCOLORSTATIC => {
                let hdc = windows::Win32::Graphics::Gdi::HDC(wparam.0 as *mut _);
                let _ = windows::Win32::Graphics::Gdi::SetTextColor(hdc, COLORREF(st.theme.text_primary.to_colorref()));
                let _ = windows::Win32::Graphics::Gdi::SetBkColor(hdc, COLORREF(st.theme.bg_solid.to_colorref()));
                return LRESULT(st.bg_brush.0 as isize);
            }
            WM_CTLCOLOREDIT => {
                let hdc = windows::Win32::Graphics::Gdi::HDC(wparam.0 as *mut _);
                let _ = windows::Win32::Graphics::Gdi::SetTextColor(hdc, COLORREF(st.theme.text_primary.to_colorref()));
                let _ = windows::Win32::Graphics::Gdi::SetBkColor(hdc, COLORREF(st.theme.surface_elevated.to_colorref()));
                return LRESULT(st.surface_brush.0 as isize);
            }
            WM_CTLCOLORLISTBOX => {
                let hdc = windows::Win32::Graphics::Gdi::HDC(wparam.0 as *mut _);
                let _ = windows::Win32::Graphics::Gdi::SetTextColor(hdc, COLORREF(st.theme.text_primary.to_colorref()));
                let _ = windows::Win32::Graphics::Gdi::SetBkColor(hdc, COLORREF(st.theme.surface_elevated.to_colorref()));
                return LRESULT(st.surface_brush.0 as isize);
            }
            WM_CTLCOLORBTN => {
                let hdc = windows::Win32::Graphics::Gdi::HDC(wparam.0 as *mut _);
                let _ = windows::Win32::Graphics::Gdi::SetTextColor(hdc, COLORREF(st.theme.text_primary.to_colorref()));
                let _ = windows::Win32::Graphics::Gdi::SetBkColor(hdc, COLORREF(st.theme.bg_solid.to_colorref()));
                return LRESULT(st.btn_brush.0 as isize);
            }
            WM_COMMAND => {
                let ctrl_id = (wparam.0 & 0xFFFF) as i32;
                let notify = ((wparam.0 >> 16) & 0xFFFF) as u16;
                match ctrl_id {
                    ID_BTN_RESET_DEFAULTS if notify == BN_CLICKED => {
                        st.draft = AppConfig::default();
                        st.draft.normalize();
                        unsafe { st.sync_controls_from_draft() };
                    }
                    ID_BTN_APPLY_RELOAD if notify == BN_CLICKED => unsafe {
                        st.collect_and_save(false);
                    },
                    ID_BTN_SAVE_CLOSE if notify == BN_CLICKED => unsafe {
                        st.collect_and_save(true);
                    },
                    ID_LB_THEMES if notify == LBN_SELCHANGE => {
                        let lb = HWND(lparam.0 as *mut _);
                        let sel = unsafe { ListBox_GetCurSel(lb) };
                        if sel >= 0
                            && let Some(preset) = crate::config::THEME_PRESETS.get(sel as usize)
                        {
                            st.draft.apply_theme_preset(preset.id);
                        }
                    }
                    ID_EDIT_HOTKEY if notify == EN_CHANGE => {}
                    _ => {}
                }
                return LRESULT(0);
            }
            WM_CLOSE => {
                let _ = unsafe { DestroyWindow(hwnd) };
                return LRESULT(0);
            }
            WM_DESTROY => {
                let cleared = unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
                if cleared != 0 {
                    // SAFETY: Reclaims the `Box<Phase1SettingsState>` allocated in `open_settings_window`.
                    let _ = unsafe { Box::from_raw(cleared as *mut Phase1SettingsState) };
                }
                return LRESULT(0);
            }
            _ => {}
        }
    }
    let _ = COLOR_WINDOW;
    let _ = PAINTSTRUCT::default();
    let _ = RECT::default();
    let _ = BeginPaint;
    let _ = EndPaint;
    let _ = FillRect;
    DefWindowProcW(hwnd, msg, wparam, lparam)
}
