use std::ffi::c_void;
use std::mem::size_of;
use std::thread;
use std::time::Duration;

use windows::Win32::Foundation::{
    CloseHandle, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, HANDLE, HLOCAL, HWND, LPARAM,
    LUID, LocalFree, WPARAM,
};
use windows::Win32::Security::{
    AdjustTokenPrivileges, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, SE_PRIVILEGE_ENABLED,
    SE_SHUTDOWN_NAME, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Power::{
    ACCESS_SCHEME, PowerEnumerate, PowerGetActiveScheme, PowerReadFriendlyName,
    PowerSetActiveScheme, SetSuspendState,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_DWORD, REG_VALUE_TYPE,
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows::Win32::System::Shutdown::{
    EWX_LOGOFF, EWX_POWEROFF, EWX_REBOOT, EXIT_WINDOWS_FLAGS, ExitWindowsEx, LockWorkStation,
    SHTDN_REASON_FLAG_PLANNED, SHTDN_REASON_MAJOR_OTHER,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_TERMINATE, TerminateProcess,
};
use windows::Win32::UI::Shell::{ABM_GETSTATE, ABM_SETSTATE, ABS_AUTOHIDE, APPBARDATA, SHAppBarMessage};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, FindWindowW, HWND_BROADCAST, PostMessageW, SC_MONITORPOWER,
    SMTO_ABORTIFHUNG, SendMessageTimeoutW, SendMessageW, WM_COMMAND, WM_SETTINGCHANGE,
    WM_SYSCOMMAND,
};
use windows::core::{BOOL, GUID, PCWSTR, w};

use crate::win_utils::{expand_env_vars, from_wide_null, shell_open};

use super::types::{ExecOutcome, SystemQuickAction};

/// Live Windows power scheme returned by native `PowrProf` enumeration.
#[derive(Debug, Clone)]
pub struct PowerPlanInfo {
    pub guid: String,
    pub name: String,
    pub is_active: bool,
}

/// Enumerates all live Windows power plans via `PowrProf::PowerEnumerate` without
/// duplicating or synthesizing schemes.
pub fn enumerate_power_plans() -> Vec<PowerPlanInfo> {
    let active_guid = get_active_power_guid();
    let mut plans = Vec::new();
    let mut index = 0u32;

    loop {
        let mut guid = GUID::zeroed();
        let mut size = size_of::<GUID>() as u32;
        let err = unsafe {
            PowerEnumerate(
                None,
                None,
                None,
                ACCESS_SCHEME,
                index,
                Some((&mut guid as *mut GUID).cast::<u8>()),
                &mut size,
            )
        };
        if err == ERROR_NO_MORE_ITEMS {
            break;
        }
        if err != ERROR_SUCCESS {
            index += 1;
            if index > 64 {
                break;
            }
            continue;
        }

        let guid_str = format_guid(&guid);
        let name = read_power_friendly_name(&guid).unwrap_or_else(|| guid_str.clone());
        let is_active = active_guid.as_ref().is_some_and(|a| *a == guid);
        plans.push(PowerPlanInfo {
            guid: guid_str,
            name,
            is_active,
        });
        index += 1;
    }

    plans.sort_by(|a, b| b.is_active.cmp(&a.is_active).then_with(|| a.name.cmp(&b.name)));
    plans
}

/// Activates a Windows power scheme by its canonical GUID string.
pub fn set_active_power_plan(guid_str: &str) -> Result<(), String> {
    let guid = parse_guid(guid_str).ok_or_else(|| format!("invalid power scheme GUID: {guid_str}"))?;
    let err = unsafe { PowerSetActiveScheme(None, Some(&guid)) };
    if err != ERROR_SUCCESS {
        return Err(format!("PowerSetActiveScheme failed ({})", err.0));
    }
    Ok(())
}

/// Executes one of the exact 21 approved inline system quick actions.
pub fn execute_system_action(action: SystemQuickAction) -> Result<ExecOutcome, String> {
    match action {
        SystemQuickAction::LockPc => {
            unsafe { LockWorkStation() }.map_err(|e| format!("LockWorkStation failed: {e}"))?;
            Ok(ExecOutcome::HideAndReset)
        }
        SystemQuickAction::SleepPc => {
            enable_shutdown_privilege()?;
            let ok = unsafe { SetSuspendState(false, false, false) };
            if !ok {
                return Err("SetSuspendState(Sleep) failed".to_string());
            }
            Ok(ExecOutcome::HideAndReset)
        }
        SystemQuickAction::HibernatePc => {
            enable_shutdown_privilege()?;
            let ok = unsafe { SetSuspendState(true, false, false) };
            if !ok {
                return Err("SetSuspendState(Hibernate) failed".to_string());
            }
            Ok(ExecOutcome::HideAndReset)
        }
        SystemQuickAction::TurnOffMonitor => {
            // Brief background delay prevents the Enter key-up from immediately waking the panel.
            thread::spawn(|| {
                thread::sleep(Duration::from_millis(250));
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND_BROADCAST),
                        WM_SYSCOMMAND,
                        WPARAM(SC_MONITORPOWER as usize),
                        LPARAM(2),
                    );
                }
            });
            Ok(ExecOutcome::HideAndReset)
        }
        SystemQuickAction::SignOut => {
            exit_windows(EWX_LOGOFF)?;
            Ok(ExecOutcome::HideAndReset)
        }
        SystemQuickAction::RestartPc => {
            enable_shutdown_privilege()?;
            exit_windows(EWX_REBOOT)?;
            Ok(ExecOutcome::HideAndReset)
        }
        SystemQuickAction::ShutDownPc => {
            enable_shutdown_privilege()?;
            exit_windows(EWX_POWEROFF)?;
            Ok(ExecOutcome::HideAndReset)
        }
        SystemQuickAction::ToggleDarkLightMode => {
            toggle_windows_dark_light_mode()?;
            Ok(ExecOutcome::HideAndReset)
        }
        SystemQuickAction::ToggleDesktopIcons => {
            toggle_desktop_icons()?;
            Ok(ExecOutcome::HideAndReset)
        }
        SystemQuickAction::ToggleTaskbarAutoHide => {
            toggle_taskbar_auto_hide()?;
            Ok(ExecOutcome::HideAndReset)
        }
        SystemQuickAction::RestartExplorer => {
            restart_explorer()?;
            Ok(ExecOutcome::HideAndReset)
        }
        SystemQuickAction::OpenTaskManager => {
            shell_open("taskmgr.exe", None, None, false)?;
            Ok(ExecOutcome::HideAndReset)
        }
        SystemQuickAction::ClearClipboard => {
            clear_system_clipboard()?;
            Ok(ExecOutcome::HideAndReset)
        }
        SystemQuickAction::OpenUserTemp => {
            let path = expand_env_vars("%TEMP%");
            shell_open(&path, None, None, false)?;
            Ok(ExecOutcome::HideAndReset)
        }
        SystemQuickAction::OpenWindowsTemp => {
            let path = expand_env_vars("%WINDIR%\\Temp");
            shell_open(&path, None, None, false)?;
            Ok(ExecOutcome::HideAndReset)
        }
        SystemQuickAction::OpenPrefetch => {
            let path = expand_env_vars("%WINDIR%\\Prefetch");
            shell_open(&path, None, None, false)?;
            Ok(ExecOutcome::HideAndReset)
        }
        SystemQuickAction::OpenBluetoothPanel => {
            shell_open("ms-settings:bluetooth", None, None, false)?;
            Ok(ExecOutcome::HideAndReset)
        }
        SystemQuickAction::OpenQpSettings => Ok(ExecOutcome::OpenSettings),
        SystemQuickAction::ReloadConfig => Ok(ExecOutcome::ReloadConfig),
        SystemQuickAction::ClearIconCache => Ok(ExecOutcome::ClearIconCache),
        SystemQuickAction::ExitQuickPalette => Ok(ExecOutcome::RequestExit),
    }
}

fn get_active_power_guid() -> Option<GUID> {
    let mut ptr: *mut GUID = std::ptr::null_mut();
    let err = unsafe { PowerGetActiveScheme(None, &mut ptr) };
    if err != ERROR_SUCCESS || ptr.is_null() {
        return None;
    }
    let guid = unsafe { *ptr };
    // SAFETY: `PowerGetActiveScheme` allocates the GUID with `LocalAlloc`.
    unsafe {
        let _ = LocalFree(Some(HLOCAL(ptr.cast())));
    }
    Some(guid)
}

fn read_power_friendly_name(guid: &GUID) -> Option<String> {
    let mut size = 0u32;
    let err = unsafe { PowerReadFriendlyName(None, Some(guid), None, None, None, &mut size) };
    if (err != ERROR_SUCCESS && err != ERROR_MORE_DATA) || size < 2 {
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    let err2 = unsafe {
        PowerReadFriendlyName(None, Some(guid), None, None, Some(buf.as_mut_ptr()), &mut size)
    };
    if err2 != ERROR_SUCCESS {
        return None;
    }
    let wide: Vec<u16> = buf
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let text = from_wide_null(&wide);
    (!text.trim().is_empty()).then(|| text.trim().to_string())
}

fn format_guid(g: &GUID) -> String {
    format!(
        "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        g.data1,
        g.data2,
        g.data3,
        g.data4[0],
        g.data4[1],
        g.data4[2],
        g.data4[3],
        g.data4[4],
        g.data4[5],
        g.data4[6],
        g.data4[7],
    )
}

fn parse_guid(s: &str) -> Option<GUID> {
    let clean: String = s.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if clean.len() != 32 {
        return None;
    }
    let d1 = u32::from_str_radix(&clean[0..8], 16).ok()?;
    let d2 = u16::from_str_radix(&clean[8..12], 16).ok()?;
    let d3 = u16::from_str_radix(&clean[12..16], 16).ok()?;
    let mut d4 = [0u8; 8];
    for i in 0..8 {
        d4[i] = u8::from_str_radix(&clean[16 + i * 2..18 + i * 2], 16).ok()?;
    }
    Some(GUID {
        data1: d1,
        data2: d2,
        data3: d3,
        data4: d4,
    })
}

fn enable_shutdown_privilege() -> Result<(), String> {
    let mut token = HANDLE::default();
    unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        )
    }
    .map_err(|e| format!("OpenProcessToken failed: {e}"))?;

    struct HandleGuard(HANDLE);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                let _ = unsafe { CloseHandle(self.0) };
            }
        }
    }
    let _guard = HandleGuard(token);

    let mut luid = LUID::default();
    unsafe { LookupPrivilegeValueW(PCWSTR::null(), SE_SHUTDOWN_NAME, &mut luid) }
        .map_err(|e| format!("LookupPrivilegeValueW failed: {e}"))?;

    let tp = TOKEN_PRIVILEGES {
        PrivilegeCount: 1,
        Privileges: [LUID_AND_ATTRIBUTES {
            Luid: luid,
            Attributes: SE_PRIVILEGE_ENABLED,
        }],
    };
    unsafe { AdjustTokenPrivileges(token, false, Some(&tp), 0, None, None) }
        .map_err(|e| format!("AdjustTokenPrivileges failed: {e}"))?;
    Ok(())
}

fn exit_windows(flags: EXIT_WINDOWS_FLAGS) -> Result<(), String> {
    unsafe { ExitWindowsEx(flags, SHTDN_REASON_MAJOR_OTHER | SHTDN_REASON_FLAG_PLANNED) }
        .map_err(|e| format!("ExitWindowsEx failed: {e}"))
}

/// Flips both `AppsUseLightTheme` and `SystemUsesLightTheme` in HKCU and broadcasts `WM_SETTINGCHANGE`.
fn toggle_windows_dark_light_mode() -> Result<(), String> {
    const SUBKEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    let mut hkey = HKEY::default();
    let err = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            SUBKEY,
            Some(0),
            KEY_QUERY_VALUE | KEY_SET_VALUE,
            &mut hkey,
        )
    };
    if err != ERROR_SUCCESS {
        return Err(format!("RegOpenKeyExW(Personalize) failed ({})", err.0));
    }

    let current = query_reg_dword(hkey, w!("AppsUseLightTheme")).unwrap_or(0);
    let next: u32 = if current == 0 { 1 } else { 0 };
    let bytes = next.to_le_bytes();

    unsafe {
        let _ = RegSetValueExW(hkey, w!("AppsUseLightTheme"), Some(0), REG_DWORD, Some(&bytes));
        let _ = RegSetValueExW(
            hkey,
            w!("SystemUsesLightTheme"),
            Some(0),
            REG_DWORD,
            Some(&bytes),
        );
        let _ = RegCloseKey(hkey);

        let mut _res = 0usize;
        let _ = SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            WPARAM(0),
            LPARAM(w!("ImmersiveColorSet").as_ptr() as isize),
            SMTO_ABORTIFHUNG,
            1_000,
            Some(&mut _res),
        );
    }
    Ok(())
}

fn query_reg_dword(hkey: HKEY, name: PCWSTR) -> Option<u32> {
    let mut ty = REG_VALUE_TYPE(0);
    let mut val = 0u32;
    let mut len = size_of::<u32>() as u32;
    let err = unsafe {
        RegQueryValueExW(
            hkey,
            name,
            None,
            Some(&mut ty),
            Some((&mut val as *mut u32).cast::<u8>()),
            Some(&mut len),
        )
    };
    (err == ERROR_SUCCESS && ty == REG_DWORD).then_some(val)
}

/// Toggles desktop icons via Explorer's `SHELLDLL_DefView` command `0x7402`.
fn toggle_desktop_icons() -> Result<(), String> {
    let def_view = find_desktop_def_view()
        .ok_or_else(|| "Could not locate desktop SHELLDLL_DefView".to_string())?;
    unsafe {
        let _ = SendMessageW(def_view, WM_COMMAND, Some(WPARAM(0x7402)), Some(LPARAM(0)));
    }
    Ok(())
}

fn find_desktop_def_view() -> Option<HWND> {
    unsafe {
        if let Ok(progman) = FindWindowW(w!("Progman"), PCWSTR::null())
            && !progman.is_invalid()
            && let Ok(view) = FindWindowExW(Some(progman), None, w!("SHELLDLL_DefView"), PCWSTR::null())
            && !view.is_invalid()
        {
            return Some(view);
        }

        let mut found = HWND::default();
        let _ = EnumWindows(Some(enum_workerw_proc), LPARAM((&mut found as *mut HWND) as isize));
        (!found.is_invalid()).then_some(found)
    }
}

unsafe extern "system" fn enum_workerw_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if let Ok(view) =
        unsafe { FindWindowExW(Some(hwnd), None, w!("SHELLDLL_DefView"), PCWSTR::null()) }
        && !view.is_invalid()
    {
        let out = lparam.0 as *mut HWND;
        if !out.is_null() {
            unsafe { *out = view };
        }
        return BOOL(0);
    }
    BOOL(1)
}

/// Toggles Windows Taskbar Auto-Hide via `SHAppBarMessage(ABM_GETSTATE / ABM_SETSTATE)`.
fn toggle_taskbar_auto_hide() -> Result<(), String> {
    let tray = unsafe { FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) }
        .map_err(|e| format!("FindWindowW(Shell_TrayWnd) failed: {e}"))?;
    let mut abd = APPBARDATA {
        cbSize: size_of::<APPBARDATA>() as u32,
        hWnd: tray,
        ..Default::default()
    };
    let state = unsafe { SHAppBarMessage(ABM_GETSTATE, &mut abd) } as u32;
    let next = if (state & ABS_AUTOHIDE) != 0 {
        state & !ABS_AUTOHIDE
    } else {
        state | ABS_AUTOHIDE
    };
    abd.lParam = LPARAM(next as isize);
    unsafe {
        let _ = SHAppBarMessage(ABM_SETSTATE, &mut abd);
    }
    Ok(())
}

/// Terminates running `explorer.exe` instances cleanly and relaunches Windows Explorer.
fn restart_explorer() -> Result<(), String> {
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }
        .map_err(|e| format!("CreateToolhelp32Snapshot failed: {e}"))?;
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };

    if unsafe { Process32FirstW(snap, &mut entry) }.is_ok() {
        loop {
            let exe = from_wide_null(&entry.szExeFile);
            if exe.eq_ignore_ascii_case("explorer.exe")
                && let Ok(proc_h) = unsafe { OpenProcess(PROCESS_TERMINATE, false, entry.th32ProcessID) }
            {
                let _ = unsafe { TerminateProcess(proc_h, 0) };
                let _ = unsafe { CloseHandle(proc_h) };
            }
            if unsafe { Process32NextW(snap, &mut entry) }.is_err() {
                break;
            }
        }
    }
    let _ = unsafe { CloseHandle(snap) };

    thread::spawn(|| {
        thread::sleep(Duration::from_millis(350));
        let _ = shell_open("explorer.exe", None, None, false);
    });
    Ok(())
}

fn clear_system_clipboard() -> Result<(), String> {
    for _ in 0..5 {
        if unsafe { OpenClipboard(None) }.is_ok() {
            let res = unsafe { EmptyClipboard() };
            let _ = unsafe { CloseClipboard() };
            return res.map_err(|e| format!("EmptyClipboard failed: {e}"));
        }
        thread::sleep(Duration::from_millis(20));
    }
    Err("Clipboard busy; could not clear".to_string())
}
