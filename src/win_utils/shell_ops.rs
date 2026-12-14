use std::mem::size_of;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree, IDataObject,
};
use windows::Win32::System::Ole::{DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationValuePattern, UIA_DocumentControlTypeId,
    UIA_EditControlTypeId, UIA_TextEditPatternId, UIA_ValuePatternId,
};
use windows::Win32::UI::Shell::Common::{COMDLG_FILTERSPEC, ITEMIDLIST};
use windows::Win32::UI::Shell::{
    CMF_EXPLORE, CMF_NORMAL, CMIC_MASK_PTINVOKE, CMINVOKECOMMANDINFO,
    CMINVOKECOMMANDINFOEX, FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM,
    FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, FileOpenDialog, IContextMenu, IFileOpenDialog,
    IShellFolder, SEE_MASK_UNICODE, SHBindToParent, SHDoDragDrop, SHParseDisplayName,
    SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, DestroyMenu, GUI_CARETBLINKING, GUITHREADINFO, GetGUIThreadInfo,
    GetWindowThreadProcessId, HMENU, IsWindow, SW_SHOWNORMAL, TPM_NONOTIFY, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, TrackPopupMenuEx,
};
use windows::core::{PCSTR, PCWSTR, PWSTR, w};

use super::to_wide_null;

/// RAII wrapper for shell PIDLs allocated via `SHParseDisplayName`.
struct PidlGuard(*mut ITEMIDLIST);

impl Drop for PidlGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: PIDL was allocated by the shell task allocator and must be freed via `CoTaskMemFree`.
            unsafe { CoTaskMemFree(Some(self.0.cast())) };
            self.0 = std::ptr::null_mut();
        }
    }
}

/// RAII wrapper for Win32 popup menu handles.
struct HMenuGuard(HMENU);

impl Drop for HMenuGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is an owned popup menu handle created by `CreatePopupMenu`.
            let _ = unsafe { DestroyMenu(self.0) };
        }
    }
}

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

/// Parses a filesystem path or shell parsing name (e.g. `shell:AppsFolder\<AUMID>`) into a PIDL
/// and binds its parent `IShellFolder` plus relative child PIDL.
fn bind_shell_object(parsing_name: &str) -> Result<(PidlGuard, IShellFolder, *const ITEMIDLIST), String> {
    let wide = to_wide_null(parsing_name);
    let mut raw_pidl: *mut ITEMIDLIST = std::ptr::null_mut();

    // SAFETY: `wide` is a NUL-terminated UTF-16 string; `raw_pidl` is wrapped immediately in `PidlGuard`.
    unsafe { SHParseDisplayName(PCWSTR(wide.as_ptr()), None, &mut raw_pidl, 0, None) }
        .map_err(|e| format!("SHParseDisplayName failed for {parsing_name}: {e}"))?;

    if raw_pidl.is_null() {
        return Err(format!("SHParseDisplayName returned null PIDL for {parsing_name}"));
    }
    let guard = PidlGuard(raw_pidl);

    let mut child_pidl: *mut ITEMIDLIST = std::ptr::null_mut();
    // SAFETY: `guard.0` is a valid absolute PIDL; `child_pidl` borrows into `guard.0`.
    let parent: IShellFolder = unsafe { SHBindToParent(guard.0, Some(&mut child_pidl)) }
        .map_err(|e| format!("SHBindToParent failed for {parsing_name}: {e}"))?;

    if child_pidl.is_null() {
        return Err(format!("SHBindToParent returned null child PIDL for {parsing_name}"));
    }

    Ok((guard, parent, child_pidl as *const ITEMIDLIST))
}

/// Displays the native Windows Explorer shell context menu (`IContextMenu`) for `path`
/// at `(screen_x, screen_y)` and invokes the user's chosen command.
pub fn show_shell_context_menu(
    owner_hwnd: HWND,
    path: &Path,
    screen_x: i32,
    screen_y: i32,
) -> Result<(), String> {
    const CMD_FIRST: u32 = 1;
    const CMD_LAST: u32 = 0x7FFF;

    let display = path.to_string_lossy();
    let (_pidl_guard, parent, child_pidl) = bind_shell_object(&display)?;

    // SAFETY: `child_pidl` lives as long as `_pidl_guard`; queries `IContextMenu` for 1 item.
    let ctx_menu: IContextMenu =
        unsafe { parent.GetUIObjectOf(owner_hwnd, &[child_pidl], None) }
            .map_err(|e| format!("GetUIObjectOf(IContextMenu) failed: {e}"))?;

    let hmenu = unsafe { CreatePopupMenu() }
        .map_err(|e| format!("CreatePopupMenu failed: {e}"))?;
    let _menu_guard = HMenuGuard(hmenu);

    let qcm_hr = unsafe {
        ctx_menu.QueryContextMenu(hmenu, 0, CMD_FIRST, CMD_LAST, CMF_NORMAL | CMF_EXPLORE)
    };
    if qcm_hr.is_err() {
        return Err(format!("QueryContextMenu failed: 0x{:08X}", qcm_hr.0 as u32));
    }

    let flags = (TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY).0;
    let selected = unsafe {
        TrackPopupMenuEx(hmenu, flags, screen_x, screen_y, owner_hwnd, None)
    };
    let cmd_id = selected.0 as u32;
    if cmd_id < CMD_FIRST || cmd_id > CMD_LAST {
        return Ok(());
    }

    let offset = (cmd_id - CMD_FIRST) as usize;
    let info = CMINVOKECOMMANDINFOEX {
        cbSize: size_of::<CMINVOKECOMMANDINFOEX>() as u32,
        fMask: SEE_MASK_UNICODE | CMIC_MASK_PTINVOKE,
        hwnd: owner_hwnd,
        lpVerb: PCSTR(offset as *const u8),
        lpVerbW: PCWSTR(offset as *const u16),
        nShow: SW_SHOWNORMAL.0,
        ptInvoke: POINT { x: screen_x, y: screen_y },
        ..Default::default()
    };

    // SAFETY: `CMINVOKECOMMANDINFOEX` is layout-compatible with `CMINVOKECOMMANDINFO` when `cbSize` is set.
    unsafe { ctx_menu.InvokeCommand((&info as *const CMINVOKECOMMANDINFOEX).cast::<CMINVOKECOMMANDINFO>()) }
        .map_err(|e| format!("IContextMenu::InvokeCommand failed: {e}"))
}

/// Starts a native Windows OLE drag-and-drop operation (`DROPEFFECT_COPY | DROPEFFECT_LINK`)
/// for a filesystem path or `shell:AppsFolder\<AUMID>` target using `SHDoDragDrop`.
pub fn start_ole_drag(owner_hwnd: Option<HWND>, parsing_name: &str) -> Result<(), String> {
    let (_pidl_guard, parent, child_pidl) = bind_shell_object(parsing_name)?;
    let hwnd = owner_hwnd.unwrap_or_default();

    // SAFETY: `child_pidl` borrows into `_pidl_guard`; obtains the Shell's native `IDataObject`.
    let data_obj: IDataObject = unsafe { parent.GetUIObjectOf(hwnd, &[child_pidl], None) }
        .map_err(|e| format!("GetUIObjectOf(IDataObject) failed for {parsing_name}: {e}"))?;

    let allowed = DROPEFFECT(DROPEFFECT_COPY.0 | DROPEFFECT_LINK.0);
    // SAFETY: Passing `None` for `IDropSource` lets Shell provide the default drag source
    // and translucent Explorer drag thumbnail while running the modal OLE drag loop.
    unsafe { SHDoDragDrop(owner_hwnd, &data_obj, None, allowed) }
        .map(|_| ())
        .map_err(|e| format!("SHDoDragDrop failed: {e}"))
}

/// Starts OLE drag-and-drop for a local file or folder path.
pub fn start_ole_file_drag(owner_hwnd: Option<HWND>, path: &Path) -> Result<(), String> {
    start_ole_drag(owner_hwnd, &path.to_string_lossy())
}

/// Starts OLE drag-and-drop for an indexed Windows app AUMID via `shell:AppsFolder\<AUMID>`.
pub fn start_ole_app_drag(owner_hwnd: Option<HWND>, aumid: &str) -> Result<(), String> {
    let parsing = if aumid.to_ascii_lowercase().starts_with("shell:") {
        aumid.to_string()
    } else {
        format!("shell:AppsFolder\\{aumid}")
    };
    start_ole_drag(owner_hwnd, &parsing)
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

    // TextEditPattern is exposed specifically by editable rich-text surfaces (Edge/Chrome/VS Code).
    if unsafe { elem.GetCurrentPattern(UIA_TextEditPatternId) }.is_ok() {
        return true;
    }

    // ValuePattern indicates read/write status when present.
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

/// Opens a native Vista+ folder browser dialog (used by Settings → Search & Rules → Indexed Folders).
pub fn pick_folder(owner_hwnd: Option<HWND>, title: &str) -> Option<PathBuf> {
    let dialog =
        unsafe { CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) }
            .ok()?;

    let title_w = to_wide_null(title);
    let _ = unsafe { dialog.SetTitle(PCWSTR(title_w.as_ptr())) };
    if let Ok(mut opts) = unsafe { dialog.GetOptions() } {
        opts |= FOS_PICKFOLDERS | FOS_PATHMUSTEXIST | FOS_FORCEFILESYSTEM;
        let _ = unsafe { dialog.SetOptions(opts) };
    }

    unsafe { dialog.Show(owner_hwnd) }.ok()?;
    let item = unsafe { dialog.GetResult() }.ok()?;
    let pwstr = unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) }.ok()?;
    let guard = CoTaskWideGuard(pwstr);
    let s = unsafe { guard.0.to_string() }.ok()?;
    (!s.is_empty()).then(|| PathBuf::from(s))
}
