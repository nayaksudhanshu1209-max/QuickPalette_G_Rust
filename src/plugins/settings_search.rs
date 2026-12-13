use crate::config::SearchBucket;
use crate::win_utils::shell_open;

use super::scoring::match_with_synonyms;
use super::types::{
    AppContext, ExecOutcome, IconHint, Plugin, ResultAction, ResultKind, SearchResult,
};

struct SettingEntry {
    id: &'static str,
    title: &'static str,
    section: &'static str,
    target: &'static str,
    args: Option<&'static str>,
    keywords: &'static [&'static str],
    icon: &'static str,
    is_admin_tool: bool,
}

const fn ms(
    id: &'static str,
    title: &'static str,
    section: &'static str,
    uri: &'static str,
    keywords: &'static [&'static str],
    icon: &'static str,
) -> SettingEntry {
    SettingEntry {
        id,
        title,
        section,
        target: uri,
        args: None,
        keywords,
        icon,
        is_admin_tool: false,
    }
}

const fn tool(
    id: &'static str,
    title: &'static str,
    section: &'static str,
    target: &'static str,
    args: Option<&'static str>,
    keywords: &'static [&'static str],
    icon: &'static str,
) -> SettingEntry {
    SettingEntry {
        id,
        title,
        section,
        target,
        args,
        keywords,
        icon,
        is_admin_tool: true,
    }
}

/// Curated Windows 10/11 Settings (`ms-settings:`) and essential `.msc`/`.cpl` admin tools.
/// Strictly excludes Power Plans, Bluetooth Panel, Task Manager, and QuickPalette Settings.
const SETTINGS_CATALOG: &[SettingEntry] = &[
    // --- System (23) ---
    ms("home", "Windows Settings", "System", "ms-settings:home", &["settings", "preferences", "windows"], "settings"),
    ms("display", "Display Settings", "System", "ms-settings:display", &["monitor", "screen", "resolution", "scale", "hdr", "brightness"], "monitor"),
    ms("nightlight", "Night Light", "System", "ms-settings:nightlight", &["blue light", "warm", "tint", "eye care", "display"], "moon"),
    ms("graphics", "Graphics & GPU Settings", "System", "ms-settings:display-advancedgraphics", &["gpu", "hardware acceleration", "performance", "video"], "monitor"),
    ms("display_adv", "Advanced Display & Refresh Rate", "System", "ms-settings:display-advanced", &["hz", "fps", "refresh rate", "bit depth", "monitor"], "monitor"),
    ms("sound", "Sound Settings", "System", "ms-settings:sound", &["audio", "volume", "output", "input", "speakers", "microphone"], "volume"),
    ms("sound_dev", "Manage Sound Devices", "System", "ms-settings:sound-devices", &["audio", "playback", "recording", "headset"], "volume"),
    ms("sound_mixer", "Volume Mixer", "System", "ms-settings:apps-volume", &["app volume", "audio", "sound", "per app"], "volume"),
    ms("notifications", "Notifications & Actions", "System", "ms-settings:notifications", &["alerts", "banners", "toast", "dnd"], "bell"),
    ms("focus", "Focus & Do Not Disturb", "System", "ms-settings:quiethours", &["focus assist", "quiet hours", "dnd", "notifications"], "bell"),
    ms("screen_sleep", "Screen & Sleep Timeouts", "System", "ms-settings:powersleep", &["timeout", "idle", "screen off", "suspend"], "battery"),
    ms("battery", "Battery & Energy Saver", "System", "ms-settings:batterysaver", &["battery saver", "charge", "usage", "laptop"], "battery"),
    ms("battery_usage", "Battery Usage Details", "System", "ms-settings:batterysaver-usagedetails", &["drain", "apps", "battery", "laptop"], "battery"),
    ms("storage", "Storage Settings", "System", "ms-settings:storagesense", &["disk", "space", "cleanup", "drives", "temporary"], "drive"),
    ms("storage_sense", "Storage Sense", "System", "ms-settings:storagepolicies", &["auto cleanup", "temp files", "recycle bin"], "drive"),
    ms("save_loc", "Where New Content Is Saved", "System", "ms-settings:savelocations", &["default drive", "storage", "install location"], "drive"),
    ms("disks_vol", "Disks & Volumes", "System", "ms-settings:disksandvolumes", &["partition", "nvme", "ssd", "drive", "storage"], "drive"),
    ms("multitasking", "Multitasking & Snap Windows", "System", "ms-settings:multitasking", &["snap", "alt tab", "virtual desktops", "title bar"], "window"),
    ms("activation", "Windows Activation", "System", "ms-settings:activation", &["license", "product key", "digital"], "shield"),
    ms("troubleshoot", "Troubleshoot", "System", "ms-settings:troubleshoot", &["fix", "repair", "diagnostics", "issues"], "wrench"),
    ms("recovery", "Recovery & Reset This PC", "System", "ms-settings:recovery", &["reset", "reinstall", "advanced startup", "go back"], "refresh"),
    ms("remotedesktop", "Remote Desktop", "System", "ms-settings:remotedesktop", &["rdp", "remote", "connect"], "monitor"),
    ms("clipboard_win", "Windows Clipboard Settings", "System", "ms-settings:clipboard", &["sync", "cloud clipboard", "history"], "clipboard"),
    ms("about", "About This PC", "System", "ms-settings:about", &["specs", "ram", "cpu", "windows version", "rename pc"], "info"),
    // --- Devices (8 — Bluetooth Panel excluded; owned by CommandsPlugin) ---
    ms("devices", "Devices & Connected Hardware", "Devices", "ms-settings:connecteddevices", &["peripherals", "dongle", "hardware"], "cpu"),
    ms("printers", "Printers & Scanners", "Devices", "ms-settings:printers", &["print", "scanner", "queue", "fax"], "printer"),
    ms("mouse", "Mouse Settings", "Devices", "ms-settings:mousetouchpad", &["cursor speed", "scroll", "pointer", "buttons"], "mouse"),
    ms("touchpad", "Touchpad Settings", "Devices", "ms-settings:devices-touchpad", &["trackpad", "gestures", "tap", "precision"], "mouse"),
    ms("typing", "Typing & Autocorrect", "Devices", "ms-settings:typing", &["spellcheck", "suggestions", "keyboard", "touch keyboard"], "keyboard"),
    ms("pen", "Pen & Windows Ink", "Devices", "ms-settings:pen", &["stylus", "handwriting", "tablet"], "edit"),
    ms("autoplay", "AutoPlay", "Devices", "ms-settings:autoplay", &["usb", "sd card", "removable", "media"], "usb"),
    ms("usb", "USB Settings", "Devices", "ms-settings:usb", &["usb4", "battery saver", "notifications", "port"], "usb"),
    ms("cameras", "Cameras", "Devices", "ms-settings:camera", &["webcam", "video", "integrated camera"], "camera"),
    // --- Network & Internet (10) ---
    ms("net_status", "Network & Internet", "Network", "ms-settings:network-status", &["connection", "internet", "adapter", "reset network"], "wifi"),
    ms("wifi", "Wi-Fi Settings", "Network", "ms-settings:network-wifi", &["wireless", "wlan", "ssid", "network", "known networks"], "wifi"),
    ms("wifi_adv", "Hardware & Wi-Fi Properties", "Network", "ms-settings:network-wifisettings", &["random mac", "wifi", "wireless"], "wifi"),
    ms("ethernet", "Ethernet Settings", "Network", "ms-settings:network-ethernet", &["lan", "wired", "ip", "dns", "cable"], "network"),
    ms("vpn", "VPN Settings", "Network", "ms-settings:network-vpn", &["virtual private network", "tunnel", "wireguard"], "shield"),
    ms("hotspot", "Mobile Hotspot", "Network", "ms-settings:network-mobilehotspot", &["tether", "share internet", "wifi hotspot"], "wifi"),
    ms("airplane", "Airplane Mode", "Network", "ms-settings:network-airplanemode", &["flight mode", "offline", "radio"], "wifi"),
    ms("proxy", "Proxy Settings", "Network", "ms-settings:network-proxy", &["http proxy", "pac", "manual proxy"], "network"),
    ms("datausage", "Data Usage", "Network", "ms-settings:datausage", &["bandwidth", "traffic", "metered", "network"], "network"),
    ms("dialup", "Dial-Up Connections", "Network", "ms-settings:network-dialup", &["pppoe", "broadband", "modem"], "network"),
    // --- Personalization (10) ---
    ms("personalize", "Personalization", "Personalization", "ms-settings:personalization", &["appearance", "look", "customize"], "palette"),
    ms("background", "Background & Wallpaper", "Personalization", "ms-settings:personalization-background", &["wallpaper", "desktop picture", "slideshow", "spotlight"], "image"),
    ms("colors", "Colors & Transparency", "Personalization", "ms-settings:colors", &["accent color", "transparency", "dark", "light", "theme"], "palette"),
    ms("themes", "Windows Themes", "Personalization", "ms-settings:themes", &["desktop icons", "cursors", "sounds", "theme"], "palette"),
    ms("lockscreen", "Lock Screen Settings", "Personalization", "ms-settings:lockscreen", &["screensaver", "spotlight", "widgets", "signin"], "lock"),
    ms("start_menu", "Start Menu Settings", "Personalization", "ms-settings:personalization-start", &["pinned", "recommended", "folders", "start"], "grid"),
    ms("taskbar", "Taskbar Settings", "Personalization", "ms-settings:taskbar", &["alignment", "system tray", "search box", "widgets", "autohide"], "window"),
    ms("fonts", "Fonts", "Personalization", "ms-settings:fonts", &["typeface", "install font", "ttf", "otf"], "text"),
    ms("dyn_light", "Dynamic Lighting", "Personalization", "ms-settings:personalization-lighting", &["rgb", "led", "keyboard lighting", "ambient"], "sparkles"),
    ms("touch_kbd", "Touch Keyboard Theme", "Personalization", "ms-settings:personalization-touchkeyboard", &["onscreen keyboard", "layout"], "keyboard"),
    // --- Apps (8) ---
    ms("installed_apps", "Installed Apps", "Apps", "ms-settings:appsfeatures", &["uninstall", "remove", "programs", "software", "modify"], "apps"),
    ms("default_apps", "Default Apps", "Apps", "ms-settings:defaultapps", &["file associations", "browser", "pdf", "protocol", "extensions"], "apps"),
    ms("opt_features", "Optional Features", "Apps", "ms-settings:optionalfeatures", &["openssh", "rsat", "add feature", "components"], "apps"),
    ms("offline_maps", "Offline Maps", "Apps", "ms-settings:maps", &["download maps", "navigation"], "globe"),
    ms("apps_web", "Apps for Websites", "Apps", "ms-settings:appsforwebsites", &["url handler", "deep links", "browser"], "globe"),
    ms("video_play", "Video Playback Settings", "Apps", "ms-settings:videoplayback", &["hdr video", "streaming", "battery"], "play"),
    ms("startup_apps", "Startup Apps", "Apps", "ms-settings:startupapps", &["autostart", "boot", "login items", "launch on startup"], "rocket"),
    ms("adv_app", "Advanced App Settings", "Apps", "ms-settings:apps-advanced", &["sideload", "aliases", "execution aliases", "archive"], "apps"),
    // --- Accounts (8) ---
    ms("your_info", "Your Info & Account", "Accounts", "ms-settings:yourinfo", &["profile", "picture", "microsoft account", "local account"], "user"),
    ms("email_accts", "Email & Accounts", "Accounts", "ms-settings:emailandaccounts", &["mail", "calendar", "microsoft account"], "user"),
    ms("signin", "Sign-In Options", "Accounts", "ms-settings:signinoptions", &["password", "pin", "windows hello", "fingerprint", "face"], "key"),
    ms("workplace", "Access Work or School", "Accounts", "ms-settings:workplace", &["azure", "entra", "domain", "mdm", "organization"], "user"),
    ms("other_users", "Other Users & Accounts", "Accounts", "ms-settings:otherusers", &["add user", "admin", "guest", "standard account"], "user"),
    ms("family", "Family Options", "Accounts", "ms-settings:family-group", &["parental controls", "kids", "screen time"], "user"),
    ms("win_backup", "Windows Backup", "Accounts", "ms-settings:backup", &["sync", "onedrive", "remember preferences", "credentials"], "refresh"),
    ms("passkeys", "Passkeys", "Accounts", "ms-settings:passkeys", &["fido2", "webauthn", "security key", "login"], "key"),
    // --- Time & Language (5) ---
    ms("datetime", "Date & Time", "Time & Language", "ms-settings:dateandtime", &["clock", "timezone", "ntp", "sync time", "24 hour"], "clock"),
    ms("lang_region", "Language & Region", "Time & Language", "ms-settings:regionlanguage", &["display language", "keyboard layout", "country", "ime"], "globe"),
    ms("region_fmt", "Regional Format", "Time & Language", "ms-settings:regionformatting", &["date format", "currency", "first day of week"], "clock"),
    ms("speech", "Speech Settings", "Time & Language", "ms-settings:speech", &["voice", "tts", "text to speech", "recognition"], "volume"),
    ms("kbd_lang", "Hardware Keyboard & Input", "Time & Language", "ms-settings:typing-hardwarekeyboard", &["ime", "input method", "text suggestions"], "keyboard"),
    // --- Gaming (3) ---
    ms("gamebar", "Game Bar", "Gaming", "ms-settings:gaming-gamebar", &["xbox", "controller", "overlay"], "gamepad"),
    ms("captures", "Gaming Captures", "Gaming", "ms-settings:gaming-gamedvr", &["screen record", "dvr", "clips", "screenshots"], "camera"),
    ms("gamemode", "Game Mode", "Gaming", "ms-settings:gaming-gamemode", &["fps", "optimize", "gaming performance"], "gamepad"),
    // --- Accessibility (11) ---
    ms("a11y_text", "Text Size", "Accessibility", "ms-settings:easeofaccess-display", &["font size", "larger text", "readability"], "text"),
    ms("a11y_fx", "Visual Effects", "Accessibility", "ms-settings:easeofaccess-visualeffects", &["animations", "transparency", "scrollbars"], "sparkles"),
    ms("a11y_ptr", "Mouse Pointer & Touch", "Accessibility", "ms-settings:easeofaccess-mousepointer", &["cursor size", "cursor color", "pointer"], "mouse"),
    ms("a11y_cur", "Text Cursor", "Accessibility", "ms-settings:easeofaccess-cursor", &["caret thickness", "indicator"], "text"),
    ms("a11y_mag", "Magnifier", "Accessibility", "ms-settings:easeofaccess-magnifier", &["zoom", "lens", "screen magnifier"], "search"),
    ms("a11y_col", "Color Filters", "Accessibility", "ms-settings:easeofaccess-colorfilter", &["grayscale", "colorblind", "inverted"], "palette"),
    ms("a11y_hc", "Contrast Themes", "Accessibility", "ms-settings:easeofaccess-highcontrast", &["high contrast", "accessibility"], "palette"),
    ms("a11y_nar", "Narrator", "Accessibility", "ms-settings:easeofaccess-narrator", &["screen reader", "voice", "accessibility"], "volume"),
    ms("a11y_aud", "Mono Audio & Flash Alerts", "Accessibility", "ms-settings:easeofaccess-audio", &["mono", "audio alerts", "hearing"], "volume"),
    ms("a11y_cap", "Captions & Live Captions", "Accessibility", "ms-settings:easeofaccess-closedcaptioning", &["subtitles", "cc", "captions"], "text"),
    ms("a11y_kbd", "Sticky, Filter & Toggle Keys", "Accessibility", "ms-settings:easeofaccess-keyboard", &["on screen keyboard", "sticky keys", "accessibility"], "keyboard"),
    // --- Privacy & Security (15) ---
    ms("security", "Windows Security", "Privacy & Security", "ms-settings:windowsdefender", &["defender", "antivirus", "virus", "threat", "firewall"], "shield"),
    ms("find_dev", "Find My Device", "Privacy & Security", "ms-settings:findmydevice", &["locate", "lost laptop", "tracking"], "globe"),
    ms("dev_mode", "For Developers (Developer Mode)", "Privacy & Security", "ms-settings:developers", &["developer mode", "symlinks", "sudo", "terminal", "powershell"], "terminal"),
    ms("bitlocker", "Device Encryption", "Privacy & Security", "ms-settings:deviceencryption", &["bitlocker", "encrypt", "drive security"], "lock"),
    ms("priv_gen", "General Privacy Settings", "Privacy & Security", "ms-settings:privacy-general", &["advertising id", "tracking", "ads"], "shield"),
    ms("priv_diag", "Diagnostics & Feedback", "Privacy & Security", "ms-settings:privacy-feedback", &["telemetry", "diagnostic data", "delete data"], "shield"),
    ms("priv_loc", "Location Permissions", "Privacy & Security", "ms-settings:privacy-location", &["gps", "geolocation", "privacy"], "globe"),
    ms("priv_cam", "Camera Privacy Permissions", "Privacy & Security", "ms-settings:privacy-webcam", &["webcam access", "privacy", "camera"], "camera"),
    ms("priv_mic", "Microphone Privacy Permissions", "Privacy & Security", "ms-settings:privacy-microphone", &["mic access", "audio privacy"], "volume"),
    ms("priv_notif", "Notification Permissions", "Privacy & Security", "ms-settings:privacy-notifications", &["app notifications", "privacy"], "bell"),
    ms("priv_docs", "Documents Folder Permissions", "Privacy & Security", "ms-settings:privacy-documents", &["file privacy", "app access"], "folder"),
    ms("priv_pics", "Pictures Folder Permissions", "Privacy & Security", "ms-settings:privacy-pictures", &["photos privacy", "app access"], "image"),
    ms("priv_fs", "File System Permissions", "Privacy & Security", "ms-settings:privacy-broadfilesystemaccess", &["broad file access", "privacy"], "folder"),
    ms("search_perm", "Search Permissions & SafeSearch", "Privacy & Security", "ms-settings:search-permissions", &["windows search", "cloud content", "history"], "search"),
    ms("search_idx", "Searching Windows (Indexer)", "Privacy & Security", "ms-settings:cortana-windowssearch", &["search index", "exclude folders", "find my files"], "search"),
    // --- Windows Update (5) ---
    ms("win_update", "Windows Update", "Windows Update", "ms-settings:windowsupdate", &["check for updates", "patch", "upgrade", "drivers"], "refresh"),
    ms("upd_hist", "Update History", "Windows Update", "ms-settings:windowsupdate-history", &["installed updates", "uninstall update", "kb"], "clock"),
    ms("upd_adv", "Windows Update Advanced Options", "Windows Update", "ms-settings:windowsupdate-options", &["optional updates", "active hours", "restart"], "refresh"),
    ms("deliv_opt", "Delivery Optimization", "Windows Update", "ms-settings:delivery-optimization", &["bandwidth limit", "p2p updates", "download"], "network"),
    ms("insider", "Windows Insider Program", "Windows Update", "ms-settings:windowsinsider", &["beta", "canary", "dev channel", "preview"], "sparkles"),
    // --- Core Windows Admin Tools & Control Panel Applets (28) ---
    tool("control_panel", "Control Panel", "Admin Tools", "control.exe", None, &["control", "classic settings", "cpl"], "settings"),
    tool("devmgmt", "Device Manager", "Admin Tools", "devmgmt.msc", None, &["drivers", "hardware", "usb", "gpu", "devices"], "cpu"),
    tool("diskmgmt", "Disk Management", "Admin Tools", "diskmgmt.msc", None, &["partitions", "format", "volumes", "shrink", "drive letter"], "drive"),
    tool("services", "Services", "Admin Tools", "services.msc", None, &["daemons", "background services", "start", "stop", "restart"], "wrench"),
    tool("eventvwr", "Event Viewer", "Admin Tools", "eventvwr.msc", None, &["logs", "crash", "errors", "bsod", "system log"], "info"),
    tool("taskschd", "Task Scheduler", "Admin Tools", "taskschd.msc", None, &["cron", "scheduled tasks", "automation", "triggers"], "clock"),
    tool("regedit", "Registry Editor", "Admin Tools", "regedit.exe", None, &["registry", "hkcu", "hklm", "reg"], "wrench"),
    tool("ncpa", "Network Connections", "Admin Tools", "ncpa.cpl", None, &["adapters", "ethernet", "wifi", "dns", "ipv4", "change adapter"], "network"),
    tool("appwiz", "Programs and Features", "Admin Tools", "appwiz.cpl", None, &["uninstall", "remove program", "classic apps"], "apps"),
    tool("optfeat_exe", "Turn Windows Features On or Off", "Admin Tools", "optionalfeatures.exe", None, &["wsl", "hyper-v", "sandbox", "dotnet", "iis", "features"], "apps"),
    tool("mmsys", "Classic Sound Control Panel", "Admin Tools", "mmsys.cpl", None, &["playback", "recording", "audio properties", "communications"], "volume"),
    tool("wf_msc", "Windows Firewall (Advanced Security)", "Admin Tools", "wf.msc", None, &["inbound", "outbound", "ports", "rules", "firewall"], "shield"),
    tool("resmon", "Resource Monitor", "Admin Tools", "resmon.exe", None, &["cpu", "memory", "disk io", "network monitor", "handles"], "cpu"),
    tool("perfmon", "Performance Monitor", "Admin Tools", "perfmon.msc", None, &["counters", "benchmarks", "diagnostics", "reliability"], "cpu"),
    tool("msinfo32", "System Information", "Admin Tools", "msinfo32.exe", None, &["bios", "motherboard", "hardware", "specs", "secure boot"], "info"),
    tool("dxdiag", "DirectX Diagnostic Tool", "Admin Tools", "dxdiag.exe", None, &["directx", "gpu", "vram", "display", "sound"], "monitor"),
    tool("cleanmgr", "Disk Cleanup", "Admin Tools", "cleanmgr.exe", None, &["free space", "temp", "windows.old", "cleanup"], "drive"),
    tool("msconfig", "System Configuration", "Admin Tools", "msconfig.exe", None, &["boot", "safe mode", "diagnostic startup", "services"], "wrench"),
    tool("env_vars", "Environment Variables", "Admin Tools", "rundll32.exe", Some("sysdm.cpl,EditEnvironmentVariables"), &["path", "env", "system variables", "user variables"], "terminal"),
    tool("sysdm", "System Properties", "Admin Tools", "sysdm.cpl", None, &["computer name", "domain", "virtual memory", "pagefile", "performance"], "settings"),
    tool("compmgmt", "Computer Management", "Admin Tools", "compmgmt.msc", None, &["shared folders", "local users", "storage", "admin"], "wrench"),
    tool("gpedit", "Local Group Policy Editor", "Admin Tools", "gpedit.msc", None, &["policy", "gpo", "admin templates"], "shield"),
    tool("secpol", "Local Security Policy", "Admin Tools", "secpol.msc", None, &["audit", "user rights", "security"], "shield"),
    tool("lusrmgr", "Local Users and Groups", "Admin Tools", "lusrmgr.msc", None, &["users", "administrators", "groups"], "user"),
    tool("certmgr", "Certificates (Current User)", "Admin Tools", "certmgr.msc", None, &["ssl", "tls", "root ca", "certificates"], "key"),
    tool("certlm", "Certificates (Local Computer)", "Admin Tools", "certlm.msc", None, &["machine certificates", "trusted root", "ca"], "key"),
    tool("inetcpl", "Internet Options", "Admin Tools", "inetcpl.cpl", None, &["proxy", "lan settings", "tls", "certificates"], "globe"),
    tool("main_cpl", "Classic Mouse Properties", "Admin Tools", "main.cpl", None, &["enhance pointer precision", "double click", "cursors"], "mouse"),
];

/// Single-owner Windows Settings (`ms-settings:`) and core `.msc`/`.cpl` admin tools plugin.
pub struct SettingsSearchPlugin;

impl SettingsSearchPlugin {
    pub fn new() -> Self {
        Self
    }

    fn search_catalog(&self, ctx: &AppContext<'_>, allow_empty: bool) -> Vec<SearchResult> {
        let query = ctx.trimmed_query;
        let mut results = Vec::new();

        for entry in SETTINGS_CATALOG {
            let full_id = format!("winset:{}", entry.id);
            if ctx.config.is_hidden(&full_id) {
                continue;
            }

            let score = if query.is_empty() {
                if !allow_empty {
                    continue;
                }
                280 + ctx.config.frecency_boost(&full_id, "")
            } else {
                let s = match_with_synonyms(query, entry.title, entry.section, entry.keywords);
                if s <= 0 {
                    continue;
                }
                // Give a gentle edge when user explicitly types the exact `.msc`/`.cpl` name.
                if entry.is_admin_tool && entry.target.eq_ignore_ascii_case(query) {
                    1000
                } else {
                    s
                }
            };

            let subtitle = if entry.is_admin_tool {
                match entry.args {
                    Some(a) => format!("{}  •  {} {}", entry.section, entry.target, a),
                    None => format!("{}  •  {}", entry.section, entry.target),
                }
            } else {
                format!("Windows Settings  •  {}", entry.section)
            };

            results.push(SearchResult {
                id: full_id,
                title: entry.title.to_string(),
                subtitle,
                badge: if entry.is_admin_tool { "Admin" } else { "Settings" }.to_string(),
                category: "Settings".to_string(),
                bucket: SearchBucket::Settings,
                kind: ResultKind::WindowsSetting,
                icon: IconHint::Generic(entry.icon),
                score,
                pinned: false,
                ghost_completion: None,
                action: ResultAction::ShellOpen {
                    target: entry.target.to_string(),
                    args: entry.args.map(str::to_string),
                    work_dir: None,
                    run_as_admin: false,
                },
            });
        }

        results.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.title.cmp(&b.title)));
        results
    }
}

impl Default for SettingsSearchPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for SettingsSearchPlugin {
    fn id(&self) -> &'static str {
        "settings_search"
    }

    fn handled_triggers(&self) -> &'static [&'static str] {
        &["set", "settings"]
    }

    fn query_root(&self, ctx: &AppContext<'_>) -> Vec<SearchResult> {
        if ctx.trimmed_query.is_empty() || ctx.config.suggestion_limits.limit_settings == 0 {
            return Vec::new();
        }
        self.search_catalog(ctx, false)
    }

    fn query_chip(&self, _trigger: &str, ctx: &AppContext<'_>) -> Vec<SearchResult> {
        self.search_catalog(ctx, true)
    }

    fn execute(&self, result: &SearchResult, _ctx: &AppContext<'_>) -> Result<ExecOutcome, String> {
        let ResultAction::ShellOpen {
            target,
            args,
            work_dir,
            run_as_admin,
        } = &result.action
        else {
            return Err("invalid action for SettingsSearchPlugin".to_string());
        };
        shell_open(target, args.as_deref(), work_dir.as_deref(), *run_as_admin)?;
        Ok(ExecOutcome::HideAndReset)
    }
}
