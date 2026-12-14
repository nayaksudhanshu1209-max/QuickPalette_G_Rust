use std::fs;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOS_FILEMUSTEXIST,
    FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FileOpenDialog, IFileOpenDialog, ILCreateFromPathW,
    ILFree, SHFILEOPSTRUCTW, SHFileOperationW, SHOpenFolderAndSelectItems, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, HMENU, MF_SEPARATOR, MF_STRING, TPM_LEFTALIGN,
    TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TPM_TOPALIGN, TrackPopupMenuEx,
};
use windows::core::{PCWSTR, PWSTR, w};

use crate::plugins::types::{IconHint, ResultAction, ResultKind, SearchResult};
use crate::win_utils::{shell_open, to_wide_null};

// Menu command IDs returned synchronously by `TrackPopupMenuEx(TPM_RETURNCMD)`.
const CMD_OPEN: u32 = 1001;
const CMD_RUN_AS_ADMIN: u32 = 1002;
const CMD_REVEAL_LOCATION: u32 = 1003;
const CMD_COPY_TARGET: u32 = 1004;
const CMD_INLINE_RENAME: u32 = 1005;
const CMD_RECYCLE_BIN: u32 = 1006;
const CMD_TOGGLE_PIN_CLIP: u32 = 1007;
const CMD_DELETE_CLIP: u32 = 1008;
const CMD_SET_CUSTOM_ICON: u32 = 1009;
const CMD_RESET_CUSTOM_ICON: u32 = 1010;
const CMD_HIDE_ITEM: u32 = 1011;

/// Action chosen by the user from a result row's right-click / `Apps`-key context menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextAction {
    Open,
    RunAsAdmin,
    OpenFileLocation(PathBuf),
    CopyTarget(String),
    BeginInlineRename(PathBuf),
    MoveToRecycleBin(PathBuf),
    TogglePinClip(String),
    DeleteClip(String),
    SetCustomIcon(String),
    ResetCustomIcon(String),
    HideItem(String),
}

/// RAII wrapper guaranteeing `DestroyMenu` on every Win32 `HMENU`.
struct MenuGuard(HMENU);

impl Drop for MenuGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            let _ = unsafe { DestroyMenu(self.0) };
            self.0 = HMENU::default();
        }
    }
}

/// Displays the native context menu for `result` at screen coordinates `(screen_x, screen_y)`
/// and returns the selected `ContextAction` (if any).
pub fn show_result_context_menu(
    owner: HWND,
    screen_x: i32,
    screen_y: i32,
    result: &SearchResult,
    has_custom_icon: bool,
) -> Option<ContextAction> {
    let hmenu = unsafe { CreatePopupMenu() }.ok()?;
    let _guard = MenuGuard(hmenu);

    let file_path = resolve_result_fs_path(result);
    let copy_payload = resolve_copy_target(result, file_path.as_deref());
    let icon_key = resolve_custom_icon_key(result);
    let can_elevate = supports_run_as_admin(result, file_path.as_deref());
    let is_real_fs_item = matches!(result.kind, ResultKind::File | ResultKind::Folder)
        && file_path.as_deref().is_some_and(Path::exists);
    let clip_id = match &result.action {
        ResultAction::PasteClipboardClip { clip_id } if result.kind == ResultKind::ClipboardItem => {
            Some(clip_id.clone())
        }
        _ => None,
    };
    let can_hide = is_hideable_kind(result.kind);

    // Primary section.
    let open_label = match result.kind {
        ResultKind::Calculator => "Copy Result\tEnter",
        ResultKind::ClipboardItem | ResultKind::RecentClipPaste => "Paste\tEnter",
        ResultKind::PowerPlan => "Activate Power Plan\tEnter",
        ResultKind::AskAiFallback => "Ask AI\tEnter",
        _ => "Open\tEnter",
    };
    append_item(hmenu, CMD_OPEN, open_label);

    if can_elevate {
        append_item(hmenu, CMD_RUN_AS_ADMIN, "Run as Administrator\tCtrl+Shift+Enter");
    }

    // File / path / clipboard utilities section.
    let mut added_mid_sep = false;
    let mut ensure_mid_sep = || {
        if !added_mid_sep {
            append_separator(hmenu);
            added_mid_sep = true;
        }
    };

    if file_path.as_deref().is_some_and(Path::exists) {
        ensure_mid_sep();
        append_item(hmenu, CMD_REVEAL_LOCATION, "Open File Location");
    }

    if copy_payload.is_some() {
        ensure_mid_sep();
        let copy_label = match result.kind {
            ResultKind::DirectUrl | ResultKind::WebBang => "Copy URL",
            ResultKind::File | ResultKind::Folder | ResultKind::App => "Copy Path",
            _ => "Copy Target",
        };
        append_item(hmenu, CMD_COPY_TARGET, copy_label);
    }

    if is_real_fs_item {
        ensure_mid_sep();
        append_item(hmenu, CMD_INLINE_RENAME, "Rename…\tF2");
        append_item(hmenu, CMD_RECYCLE_BIN, "Move to Recycle Bin\tDel");
    }

    if let Some(_) = &clip_id {
        ensure_mid_sep();
        let pin_label = if result.pinned {
            "Unpin Clip\tCtrl+P"
        } else {
            "Pin Clip\tCtrl+P"
        };
        append_item(hmenu, CMD_TOGGLE_PIN_CLIP, pin_label);
        append_item(hmenu, CMD_DELETE_CLIP, "Delete Clip\tDel");
    }

    // Customization & visibility section.
    if icon_key.is_some() || can_hide {
        append_separator(hmenu);
        if icon_key.is_some() {
            append_item(hmenu, CMD_SET_CUSTOM_ICON, "Set Custom Icon…");
            if has_custom_icon {
                append_item(hmenu, CMD_RESET_CUSTOM_ICON, "Reset Custom Icon");
            }
        }
        if can_hide {
            append_item(hmenu, CMD_HIDE_ITEM, "Hide from QuickPalette");
        }
    }

    let flags = (TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY | TPM_LEFTALIGN | TPM_TOPALIGN).0;
    let picked = unsafe { TrackPopupMenuEx(hmenu, flags, screen_x, screen_y, owner, None) };
    if picked.0 <= 0 {
        return None;
    }

    match picked.0 as u32 {
        CMD_OPEN => Some(ContextAction::Open),
        CMD_RUN_AS_ADMIN => Some(ContextAction::RunAsAdmin),
        CMD_REVEAL_LOCATION => file_path.map(ContextAction::OpenFileLocation),
        CMD_COPY_TARGET => copy_payload.map(ContextAction::CopyTarget),
        CMD_INLINE_RENAME => file_path.map(ContextAction::BeginInlineRename),
        CMD_RECYCLE_BIN => file_path.map(ContextAction::MoveToRecycleBin),
        CMD_TOGGLE_PIN_CLIP => clip_id.map(ContextAction::TogglePinClip),
        CMD_DELETE_CLIP => clip_id.map(ContextAction::DeleteClip),
        CMD_SET_CUSTOM_ICON => icon_key.map(ContextAction::SetCustomIcon),
        CMD_RESET_CUSTOM_ICON => icon_key.map(ContextAction::ResetCustomIcon),
        CMD_HIDE_ITEM => Some(ContextAction::HideItem(result.id.clone())),
        _ => None,
    }
}

/// Resolves an existing local filesystem path associated with `result`, if any.
pub fn resolve_result_fs_path(result: &SearchResult) -> Option<PathBuf> {
    match &result.icon {
        IconHint::App {
            target_path: Some(p),
            ..
        } if p.exists() => return Some(p.clone()),
        IconHint::File(p) if p.exists() => return Some(p.clone()),
        _ => {}
    }
    if let ResultAction::ShellOpen { target, .. } = &result.action {
        let p = PathBuf::from(target);
        if p.exists() {
            return Some(p);
        }
    }
    None
}

/// Resolves the addressable cache key for user custom icon overrides (Apps & Brand items).
pub fn resolve_custom_icon_key(result: &SearchResult) -> Option<String> {
    match &result.icon {
        IconHint::App { id, .. } => Some(id.clone()),
        IconHint::Brand(name) => Some((*name).to_string()),
        _ => None,
    }
}

/// Opens File Explorer with `path` pre-selected via `SHOpenFolderAndSelectItems`,
/// falling back to `explorer.exe /select,"<path>"` if PIDL creation fails.
pub fn reveal_in_explorer(path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Err(format!("Path no longer exists: {}", path.display()));
    }
    let wide = to_wide_null(&path.to_string_lossy());
    let pidl = unsafe { ILCreateFromPathW(PCWSTR(wide.as_ptr())) };
    if !pidl.is_null() {
        let res = unsafe { SHOpenFolderAndSelectItems(pidl, None, 0) };
        unsafe { ILFree(Some(pidl.cast())) };
        if res.is_ok() {
            return Ok(());
        }
    }

    let arg = format!("/select,\"{}\"", path.display());
    shell_open("explorer.exe", Some(&arg), None, false)
}

/// Sends a file or directory safely to the Windows Recycle Bin (`FO_DELETE` + `FOF_ALLOWUNDO`).
pub fn move_to_recycle_bin(owner: HWND, path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Err(format!("Path does not exist: {}", path.display()));
    }
    // `SHFileOperationW` requires a double-NUL-terminated (`\0\0`) UTF-16 path list.
    let mut wide: Vec<u16> = path.to_string_lossy().encode_utf16().collect();
    wide.push(0);
    wide.push(0);

    let mut op = SHFILEOPSTRUCTW {
        hwnd: owner,
        wFunc: FO_DELETE,
        pFrom: PCWSTR(wide.as_ptr()),
        pTo: PCWSTR::null(),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI).0 as u16,
        ..Default::default()
    };

    let code = unsafe { SHFileOperationW(&mut op) };
    if code != 0 || op.fAnyOperationsAborted.as_bool() {
        return Err(format!("Move to Recycle Bin failed (code {code})"));
    }
    Ok(())
}

/// Validates a new leaf filename and renames `old_path` in place inside its parent folder.
pub fn rename_file_inline(old_path: &Path, new_name: &str) -> Result<PathBuf, String> {
    let trimmed = new_name.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return Err("Filename cannot be empty".to_string());
    }
    if trimmed.chars().any(is_invalid_win_filename_char) {
        return Err("Filename contains invalid Windows characters (< > : \" / \\ | ? *)".to_string());
    }
    if trimmed.ends_with('.') || trimmed.ends_with(' ') {
        return Err("Windows filenames cannot end with a dot or space".to_string());
    }

    let parent = old_path
        .parent()
        .ok_or_else(|| "Cannot rename a root drive".to_string())?;
    let new_path = parent.join(trimmed);

    if new_path == old_path {
        return Ok(new_path);
    }
    // Allow case-only renames on NTFS while preventing accidental overwrites of distinct files.
    let case_only = new_path
        .to_string_lossy()
        .eq_ignore_ascii_case(&old_path.to_string_lossy());
    if !case_only && new_path.exists() {
        return Err(format!("\"{trimmed}\" already exists in this folder"));
    }

    fs::rename(old_path, &new_path).map_err(|e| format!("Rename failed: {e}"))?;
    Ok(new_path)
}

/// Opens the native Windows Vista+ `IFileOpenDialog` filtered to supported icon image formats.
pub fn pick_icon_image_file(owner: HWND) -> Option<PathBuf> {
    let dialog: IFileOpenDialog =
        unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) }.ok()?;

    let filters = [
        COMDLG_FILTERSPEC {
            pszName: w!("Icon Images (*.png;*.ico;*.jpg;*.webp;*.bmp)"),
            pszSpec: w!("*.png;*.ico;*.jpg;*.jpeg;*.webp;*.bmp"),
        },
        COMDLG_FILTERSPEC {
            pszName: w!("All Files (*.*)"),
            pszSpec: w!("*.*"),
        },
    ];

    unsafe {
        let _ = dialog.SetTitle(w!("Choose Custom Icon"));
        let _ = dialog.SetFileTypes(&filters);
        let _ = dialog.SetFileTypeIndex(1);
        if let Ok(opts) = dialog.GetOptions() {
            let _ = dialog.SetOptions(
                opts | FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR,
            );
        }
        if dialog.Show(Some(owner)).is_err() {
            return None;
        }
        let item = dialog.GetResult().ok()?;
        let pwstr: PWSTR = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        if pwstr.is_null() {
            return None;
        }
        let text = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0.cast()));
        text.filter(|s| !s.is_empty()).map(PathBuf::from)
    }
}

fn append_item(hmenu: HMENU, id: u32, label: &str) {
    let wide = to_wide_null(label);
    let _ = unsafe { AppendMenuW(hmenu, MF_STRING, id as usize, PCWSTR(wide.as_ptr())) };
}

fn append_separator(hmenu: HMENU) {
    let _ = unsafe { AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null()) };
}

fn resolve_copy_target(result: &SearchResult, fs_path: Option<&Path>) -> Option<String> {
    if let Some(p) = fs_path {
        return Some(p.to_string_lossy().into_owned());
    }
    match &result.action {
        ResultAction::OpenUrl { url, .. } => Some(url.clone()),
        ResultAction::CopyText(t) => Some(t.clone()),
        ResultAction::ShellOpen { target, .. } if !target.trim().is_empty() => Some(target.clone()),
        _ => None,
    }
}

fn supports_run_as_admin(result: &SearchResult, fs_path: Option<&Path>) -> bool {
    match result.kind {
        ResultKind::App | ResultKind::CustomCommand => true,
        ResultKind::File => fs_path
            .and_then(|p| p.extension())
            .and_then(|e| e.to_str())
            .is_some_and(|ext| {
                matches!(
                    ext.to_ascii_lowercase().as_str(),
                    "exe" | "msi" | "bat" | "cmd" | "ps1" | "msc" | "vbs"
                )
            }),
        _ => false,
    }
}

fn is_hideable_kind(kind: ResultKind) -> bool {
    matches!(
        kind,
        ResultKind::App
            | ResultKind::File
            | ResultKind::Folder
            | ResultKind::WindowsSetting
            | ResultKind::PowerPlan
            | ResultKind::SystemAction
            | ResultKind::CustomCommand
            | ResultKind::DirectUrl
            | ResultKind::WebBang
    )
}

fn is_invalid_win_filename_char(c: char) -> bool {
    c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
}
