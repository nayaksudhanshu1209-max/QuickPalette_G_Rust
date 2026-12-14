use std::mem::size_of;
use std::path::PathBuf;

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationValuePattern, UIA_DocumentControlTypeId,
    UIA_EditControlTypeId, UIA_TextEditPatternId, UIA_ValuePatternId,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST,
    FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GUI_CARETBLINKING, GUITHREADINFO, GetGUIThreadInfo, GetWindowThreadProcessId, IsWindow,
};
use windows::core::{PWSTR, w};

/// RAII wrapper for COM-allocated wide strings (`IShellItem::GetDisplayName`).
struct CoTaskWideGuard(PWSTR);

impl Drop for CoTaskWideGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: String buffer was allocated via `CoTaskMemAlloc` by Shell APIs.
            unsafe { CoTaskMemFree(Some(self.0.0.cast())) };
            self.0 = PWSTR::null();
        }
    }
}

/// Detects whether `target_hwnd` currently has an active editable text caret so QuickPalette
/// can offer the smart 60-second recent-clip paste row on empty open.
///
/// Fast path: `GetGUIThreadInfo` (`hwndCaret` / `GUI_CARETBLINKING`).
/// Fallback: COM `IUIAutomation` focused element inspection (Chromium, Electron, VS Code, WPF).
pub fn has_active_editable_caret(target_hwnd: HWND) -> bool {
    if target_hwnd.is_invalid() || !unsafe { IsWindow(Some(target_hwnd)) }.as_bool() {
        return false;
    }

    // 1. Sub-millisecond Win32 GDI/Win32-control caret check.
    let tid = unsafe { GetWindowThreadProcessId(target_hwnd, None) };
    if tid != 0 {
        let mut info = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        if unsafe { GetGUIThreadInfo(tid, &mut info) }.is_ok() {
            if !info.hwndCaret.is_invalid() || (info.flags.0 & GUI_CARETBLINKING.0) != 0 {
                return true;
            }
        }
    }

    // 2. UIAutomation fallback for modern webviews, browsers, VS Code, and Electron apps.
    uia_focused_element_is_editable()
}

fn uia_focused_element_is_editable() -> bool {
    let Ok(uia) =
        (unsafe { CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER) })
    else {
        return false;
    };

    let Ok(elem) = (unsafe { uia.GetFocusedElement() }) else {
        return false;
    };

    if let Ok(enabled) = unsafe { elem.CurrentIsEnabled() }
        && !enabled.as_bool()
    {
        return false;
    }

    if unsafe { elem.GetCurrentPattern(UIA_TextEditPatternId) }.is_ok() {
        return true;
    }

    if let Ok(val_pat) =
        unsafe { elem.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) }
        && let Ok(read_only) = unsafe { val_pat.CurrentIsReadOnly() }
    {
        if read_only.as_bool() {
            return false;
        }
        if let Ok(ctrl) = unsafe { elem.CurrentControlType() }
            && (ctrl == UIA_EditControlTypeId || ctrl == UIA_DocumentControlTypeId)
        {
            return true;
        }
    }

    if let Ok(ctrl) = unsafe { elem.CurrentControlType() }
        && (ctrl == UIA_EditControlTypeId || ctrl == UIA_DocumentControlTypeId)
    {
        return true;
    }

    false
}

/// Opens a native Vista+ multi-file dialog filtered to supported image formats (up to `max_files`).
pub fn pick_image_files(owner_hwnd: Option<HWND>, max_files: usize) -> Vec<PathBuf> {
    let Ok(dialog) =
        (unsafe { CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) })
    else {
        return Vec::new();
    };

    let _ = unsafe { dialog.SetTitle(w!("Select Image(s)")) };
    let filters = [COMDLG_FILTERSPEC {
        pszName: w!("Images (*.png;*.jpg;*.jpeg;*.webp;*.bmp;*.ico)"),
        pszSpec: w!("*.png;*.jpg;*.jpeg;*.webp;*.bmp;*.ico"),
    }];
    let _ = unsafe { dialog.SetFileTypes(&filters) };

    if let Ok(mut opts) = unsafe { dialog.GetOptions() } {
        opts |= FOS_FILEMUSTEXIST | FOS_PATHMUSTEXIST | FOS_FORCEFILESYSTEM;
        if max_files > 1 {
            opts |= FOS_ALLOWMULTISELECT;
        }
        let _ = unsafe { dialog.SetOptions(opts) };
    }

    if unsafe { dialog.Show(owner_hwnd) }.is_err() {
        return Vec::new();
    }

    let Ok(results) = (unsafe { dialog.GetResults() }) else {
        return Vec::new();
    };
    let count = unsafe { results.GetCount() }.unwrap_or(0) as usize;
    let take_n = count.min(max_files.max(1));
    let mut paths = Vec::with_capacity(take_n);

    for i in 0..take_n {
        if let Ok(item) = unsafe { results.GetItemAt(i as u32) }
            && let Ok(pwstr) = unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) }
        {
            let guard = CoTaskWideGuard(pwstr);
            if let Ok(s) = unsafe { guard.0.to_string() }
                && !s.is_empty()
            {
                paths.push(PathBuf::from(s));
            }
        }
    }

    paths
}