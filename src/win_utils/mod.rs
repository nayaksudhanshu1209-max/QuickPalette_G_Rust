pub mod clipboard_io;
pub mod shell_ops;

use std::ffi::OsStr;
use std::fs;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, HWND, MAX_PATH, POINT, RECT, RPC_E_CHANGED_MODE, S_FALSE, S_OK,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
    MonitorFromWindow,
};
use windows::Win32::System::Com::{
    COINIT, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteValueW,
    RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Shell::{
    FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, SEE_MASK_INVOKEIDLIST,
    SHELLEXECUTEINFOW, SHFILEOPSTRUCTW, SHFileOperationW, ShellExecuteExW, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, GetCursorPos, GetForegroundWindow, GetWindowThreadProcessId, IsWindow,
    SW_SHOWNORMAL, SetForegroundWindow,
};
use windows::core::{PCWSTR, w};

const RUN_REG_SUBKEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_VALUE_NAME: PCWSTR = w!("QuickPalette");

/// Encodes a Rust `&str` as a NUL-terminated UTF-16 buffer for Win32 `W` APIs.
pub fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Encodes an `&OsStr` as a NUL-terminated UTF-16 buffer for Win32 `W` APIs.
pub fn os_to_wide_null(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// Converts a NUL-terminated UTF-16 slice into a Rust `String`.
pub fn from_wide_null(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// RAII guard pairing `CoInitializeEx` with `CoUninitialize` on the current thread.
pub struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    pub fn init_sta() -> Result<Self, String> {
        Self::init(COINIT_APARTMENTTHREADED)
    }

    pub fn init_mta() -> Result<Self, String> {
        Self::init(COINIT_MULTITHREADED)
    }

    fn init(mode: COINIT) -> Result<Self, String> {
        // SAFETY: Initializes COM for the calling thread; `should_uninit` guarantees balanced
        // teardown only when `CoInitializeEx` returned `S_OK` or `S_FALSE`.
        let hr = unsafe { CoInitializeEx(None, mode) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self { should_uninit: true })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self { should_uninit: false })
        } else {
            Err(format!("CoInitializeEx failed: 0x{:08X}", hr.0 as u32))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            // SAFETY: Paired 1-to-1 with a successful `CoInitializeEx` on the same thread.
            unsafe { CoUninitialize() };
        }
    }
}

/// RAII guard pairing `OleInitialize` with `OleUninitialize` on STA UI threads (for `DoDragDrop`).
pub struct OleGuard {
    should_uninit: bool,
}

impl OleGuard {
    pub fn init() -> Result<Self, String> {
        // SAFETY: `OleInitialize(None)` initializes STA COM + OLE drag-drop on the UI thread.
        let res = unsafe { OleInitialize(None) };
        match res {
            Ok(()) => Ok(Self { should_uninit: true }),
            Err(e) if e.code() == RPC_E_CHANGED_MODE => Ok(Self { should_uninit: false }),
            Err(e) => Err(format!("OleInitialize failed: {e}")),
        }
    }
}

impl Drop for OleGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            // SAFETY: Paired 1-to-1 with a successful `OleInitialize` on the same thread.
            unsafe { OleUninitialize() };
        }
    }
}

/// Monitor work area (excluding taskbar) and effective DPI scale for per-monitor anchoring.
#[derive(Debug, Clone, Copy)]
pub struct MonitorWorkArea {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub width: i32,
    pub height: i32,
    pub dpi: u32,
    pub scale: f32,
}

impl MonitorWorkArea {
    pub fn dip_to_px(&self, dip: f32) -> i32 {
        (dip * self.scale).round() as i32
    }
}

/// Resolves the monitor work area for `hwnd` (or the cursor's monitor if `hwnd` is `None`/invalid).
pub fn work_area_for_window(hwnd: Option<HWND>) -> MonitorWorkArea {
    let hmon: HMONITOR = unsafe {
        if let Some(h) = hwnd.filter(|h| !h.is_invalid() && IsWindow(Some(*h)).as_bool()) {
            MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST)
        } else {
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST)
        }
    };

    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let ok = unsafe { GetMonitorInfoW(hmon, &mut info) }.as_bool();
    let rc = if ok {
        info.rcWork
    } else {
        RECT { left: 0, top: 0, right: 1920, bottom: 1040 }
    };

    let mut dpi_x = 96u32;
    let mut dpi_y = 96u32;
    if unsafe { GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }.is_err()
        || dpi_x == 0
    {
        dpi_x = 96;
    }

    let width = (rc.right - rc.left).max(320);
    let height = (rc.bottom - rc.top).max(240);
    MonitorWorkArea {
        left: rc.left,
        top: rc.top,
        right: rc.right,
        bottom: rc.bottom,
        width,
        height,
        dpi: dpi_x,
        scale: (dpi_x as f32) / 96.0,
    }
}

/// Computes the clamped screen rectangle for the palette window on `work`.
pub fn compute_palette_rect(
    work: &MonitorWorkArea,
    desired_width_px: i32,
    desired_height_px: i32,
    y_offset_percent: u32,
    bottom_anchor: bool,
) -> RECT {
    let max_w = (work.width - 16).max(320);
    let max_h = (work.height - 16).max(64);
    let w = desired_width_px.clamp(320, max_w);
    let h = desired_height_px.clamp(48, max_h);

    let left = work.left + (work.width - w) / 2;
    let margin = ((work.height as f32) * (y_offset_percent.min(45) as f32 / 100.0)).round() as i32;

    let top = if bottom_anchor {
        let bottom_edge = work.bottom - margin;
        (bottom_edge - h).clamp(work.top + 8, work.bottom - h - 8)
    } else {
        (work.top + margin).clamp(work.top + 8, work.bottom - h - 8)
    };

    RECT { left, top, right: left + w, bottom: top + h }
}

/// Captures the currently active foreground window handle before showing QuickPalette.
pub fn capture_foreground_window() -> Option<HWND> {
    let hwnd = unsafe { GetForegroundWindow() };
    (!hwnd.is_invalid()).then_some(hwnd)
}

/// Restores focus back to a previously captured window (used when hiding or entering no-focus `cb`).
pub fn restore_foreground_window(hwnd: HWND) {
    if hwnd.is_invalid() {
        return;
    }
    unsafe {
        if IsWindow(Some(hwnd)).as_bool() {
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

/// Reliably activates `hwnd` even when triggered from a low-level keyboard hook or tray click.
pub fn force_foreground_window(hwnd: HWND) {
    if hwnd.is_invalid() {
        return;
    }
    unsafe {
        let fg = GetForegroundWindow();
        if fg == hwnd {
            return;
        }
        let cur_tid = GetCurrentThreadId();
        let fg_tid = if !fg.is_invalid() {
            GetWindowThreadProcessId(fg, None)
        } else {
            0
        };

        let attached = fg_tid != 0 && fg_tid != cur_tid
            && AttachThreadInput(cur_tid, fg_tid, true).as_bool();
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        if attached {
            let _ = AttachThreadInput(cur_tid, fg_tid, false);
        }
    }
}

/// Launches a file, URL, `ms-settings:` URI, or `shell:AppsFolder\<AUMID>` via `ShellExecuteW`.
pub fn shell_open(
    target: &str,
    args: Option<&str>,
    work_dir: Option<&str>,
    run_as_admin: bool,
) -> Result<(), String> {
    let verb_w = to_wide_null(if run_as_admin { "runas" } else { "open" });
    let target_w = to_wide_null(target);
    let args_w = args.map(to_wide_null);
    let dir_w = work_dir.map(to_wide_null);

    let res = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb_w.as_ptr()),
            PCWSTR(target_w.as_ptr()),
            args_w.as_ref().map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr())),
            dir_w.as_ref().map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr())),
            SW_SHOWNORMAL,
        )
    };
    if (res.0 as usize) > 32 {
        Ok(())
    } else {
        Err(format!("ShellExecuteW failed (code {}) for {target}", res.0 as usize))
    }
}

/// Opens the native Windows "Open With…" dialog for `path`.
pub fn shell_open_with(path: &Path) -> Result<(), String> {
    let arg = format!("shell32.dll,OpenAs_RunDLL {}", path.display());
    shell_open("rundll32.exe", Some(&arg), None, false)
}

/// Opens File Explorer with `path` selected.
pub fn shell_reveal_in_explorer(path: &Path) -> Result<(), String> {
    let arg = format!("/select,\"{}\"", path.display());
    shell_open("explorer.exe", Some(&arg), None, false)
}

/// Opens the native Windows Properties sheet for `path`.
pub fn shell_show_properties(hwnd: Option<HWND>, path: &Path) -> Result<(), String> {
    let verb_w = to_wide_null("properties");
    let file_w = os_to_wide_null(path.as_os_str());
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_INVOKEIDLIST,
        hwnd: hwnd.unwrap_or_default(),
        lpVerb: PCWSTR(verb_w.as_ptr()),
        lpFile: PCWSTR(file_w.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut info) }
        .map_err(|e| format!("failed to open properties for {}: {e}", path.display()))
}

/// Sends a file or directory to the Windows Recycle Bin using `SHFileOperationW`.
pub fn shell_recycle_path(hwnd: Option<HWND>, path: &Path) -> Result<(), String> {
    let mut from_w: Vec<u16> = path.as_os_str().encode_wide().collect();
    from_w.push(0);
    from_w.push(0); // SHFileOperationW requires double-NUL terminated list.

    let mut op = SHFILEOPSTRUCTW {
        hwnd: hwnd.unwrap_or_default(),
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from_w.as_ptr()),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI).0 as u16,
        ..Default::default()
    };
    let code = unsafe { SHFileOperationW(&mut op) };
    if code == 0 && !op.fAnyOperationsAborted.as_bool() {
        Ok(())
    } else {
        Err(format!("Recycle Bin delete failed (code {code}) for {}", path.display()))
    }
}

/// Validates a Windows filename and renames `path` in-place within its parent directory.
pub fn rename_file_safely(path: &Path, new_name: &str) -> Result<PathBuf, String> {
    let trimmed = new_name.trim();
    if trimmed.is_empty() {
        return Err("Filename cannot be empty.".to_string());
    }
    if trimmed.ends_with('.') || trimmed.ends_with(' ') {
        return Err("Filename cannot end with a dot or space.".to_string());
    }
    if trimmed
        .chars()
        .any(|c| matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control())
    {
        return Err("Filename contains illegal Windows characters.".to_string());
    }

    let stem = trimmed.split('.').next().unwrap_or(trimmed).to_ascii_uppercase();
    const RESERVED: &[&str] = &[
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7",
        "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    if RESERVED.contains(&stem.as_str()) {
        return Err(format!("\"{trimmed}\" is a reserved Windows device name."));
    }

    let parent = path
        .parent()
        .ok_or_else(|| "Cannot determine parent folder.".to_string())?;
    let dest = parent.join(trimmed);
    if dest == path {
        return Ok(dest);
    }
    if dest.exists() {
        return Err(format!("An item named \"{trimmed}\" already exists."));
    }
    fs::rename(path, &dest).map_err(|e| format!("Rename failed: {e}"))?;
    Ok(dest)
}

/// Expands Windows `%ENV%` placeholders (e.g. `%TEMP%`, `%USERPROFILE%`).
pub fn expand_env_vars(input: &str) -> String {
    if !input.contains('%') {
        return input.to_string();
    }
    let src_w = to_wide_null(input);
    let required = unsafe { ExpandEnvironmentStringsW(PCWSTR(src_w.as_ptr()), None) };
    if required == 0 {
        return input.to_string();
    }
    let mut buf = vec![0u16; required as usize];
    let written = unsafe { ExpandEnvironmentStringsW(PCWSTR(src_w.as_ptr()), Some(&mut buf)) };
    if written == 0 {
        return input.to_string();
    }
    from_wide_null(&buf)
}

/// Registers or removes `QuickPalette.exe --silent` under `HKCU\...\Run`.
pub fn set_run_at_startup(enabled: bool) -> Result<(), String> {
    let mut hkey = HKEY::default();
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            RUN_REG_SUBKEY,
            Some(0),
            KEY_SET_VALUE,
            &mut hkey,
        )
    };
    if status.is_err() {
        return Err(format!("Failed to open startup registry key: {status:?}"));
    }

    let result = if enabled {
        let exe_path = current_exe_path_string()?;
        let cmd = format!("\"{exe_path}\" --silent");
        let wide = to_wide_null(&cmd);
        let bytes = unsafe {
            std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), wide.len() * size_of::<u16>())
        };
        let st = unsafe { RegSetValueExW(hkey, RUN_VALUE_NAME, Some(0), REG_SZ, Some(bytes)) };
        st.ok().map_err(|e| format!("RegSetValueExW failed: {e}"))
    } else {
        let st = unsafe { RegDeleteValueW(hkey, RUN_VALUE_NAME) };
        if st.is_ok() || st == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            Err(format!("RegDeleteValueW failed: {st:?}"))
        }
    };

    unsafe {
        let _ = RegCloseKey(hkey);
    }
    result
}

/// Checks whether the `QuickPalette` startup entry currently exists in `HKCU\...\Run`.
pub fn is_run_at_startup_enabled() -> bool {
    let mut hkey = HKEY::default();
    let open = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            RUN_REG_SUBKEY,
            Some(0),
            KEY_QUERY_VALUE,
            &mut hkey,
        )
    };
    if open.is_err() {
        return false;
    }
    let exists =
        unsafe { RegQueryValueExW(hkey, RUN_VALUE_NAME, None, None, None, None) }.is_ok();
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    exists
}

fn current_exe_path_string() -> Result<String, String> {
    let mut buf = vec![0u16; MAX_PATH as usize * 4];
    let len = unsafe { GetModuleFileNameW(None, &mut buf) } as usize;
    if len == 0 {
        return Err("GetModuleFileNameW returned 0".to_string());
    }
    Ok(String::from_utf16_lossy(&buf[..len]))
}
