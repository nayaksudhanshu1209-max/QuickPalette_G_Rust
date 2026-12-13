use std::path::PathBuf;

use windows::Win32::Foundation::HWND;

use crate::config::{AppConfig, BangEntry, SearchBucket};

/// Semantic classification of a search result row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResultKind {
    Calculator,
    App,
    File,
    Folder,
    WindowsSetting,
    PowerPlan,
    SystemAction,
    CustomCommand,
    WebBang,
    DirectUrl,
    ClipboardItem,
    RecentClipPaste,
    AskAiFallback,
    AiChat,
}

/// Hint resolved by the Phase 3 vector & async Sobel icon engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IconHint {
    Generic(&'static str),
    Brand(&'static str),
    Extension(String),
    App {
        id: String,
        target_path: Option<PathBuf>,
    },
    File(PathBuf),
    Folder,
}

/// Exact 21 approved inline system quick actions owned exclusively by `CommandsPlugin`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SystemQuickAction {
    LockPc,
    SleepPc,
    HibernatePc,
    TurnOffMonitor,
    SignOut,
    RestartPc,
    ShutDownPc,
    ToggleDarkLightMode,
    ToggleDesktopIcons,
    ToggleTaskbarAutoHide,
    RestartExplorer,
    OpenTaskManager,
    ClearClipboard,
    OpenUserTemp,
    OpenWindowsTemp,
    OpenPrefetch,
    OpenBluetoothPanel,
    OpenQpSettings,
    ReloadConfig,
    ClearIconCache,
    ExitQuickPalette,
}

impl SystemQuickAction {
    pub fn slug(self) -> &'static str {
        match self {
            Self::LockPc => "lock_pc",
            Self::SleepPc => "sleep_pc",
            Self::HibernatePc => "hibernate_pc",
            Self::TurnOffMonitor => "turn_off_monitor",
            Self::SignOut => "sign_out",
            Self::RestartPc => "restart_pc",
            Self::ShutDownPc => "shut_down_pc",
            Self::ToggleDarkLightMode => "toggle_dark_light_mode",
            Self::ToggleDesktopIcons => "toggle_desktop_icons",
            Self::ToggleTaskbarAutoHide => "toggle_taskbar_auto_hide",
            Self::RestartExplorer => "restart_explorer",
            Self::OpenTaskManager => "open_task_manager",
            Self::ClearClipboard => "clear_clipboard",
            Self::OpenUserTemp => "open_user_temp",
            Self::OpenWindowsTemp => "open_windows_temp",
            Self::OpenPrefetch => "open_prefetch",
            Self::OpenBluetoothPanel => "open_bluetooth_panel",
            Self::OpenQpSettings => "open_qp_settings",
            Self::ReloadConfig => "reload_config",
            Self::ClearIconCache => "clear_icon_cache",
            Self::ExitQuickPalette => "exit_quickpalette",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug.trim().to_ascii_lowercase().as_str() {
            "lock_pc" | "lock" => Some(Self::LockPc),
            "sleep_pc" | "sleep" => Some(Self::SleepPc),
            "hibernate_pc" | "hibernate" => Some(Self::HibernatePc),
            "turn_off_monitor" | "monitor_off" => Some(Self::TurnOffMonitor),
            "sign_out" | "signout" => Some(Self::SignOut),
            "restart_pc" | "restart" => Some(Self::RestartPc),
            "shut_down_pc" | "shutdown" => Some(Self::ShutDownPc),
            "toggle_dark_light_mode" | "dark_mode" => Some(Self::ToggleDarkLightMode),
            "toggle_desktop_icons" | "desktop_icons" => Some(Self::ToggleDesktopIcons),
            "toggle_taskbar_auto_hide" | "taskbar_autohide" => Some(Self::ToggleTaskbarAutoHide),
            "restart_explorer" => Some(Self::RestartExplorer),
            "open_task_manager" | "taskmgr" => Some(Self::OpenTaskManager),
            "clear_clipboard" => Some(Self::ClearClipboard),
            "open_user_temp" | "temp" => Some(Self::OpenUserTemp),
            "open_windows_temp" | "wintemp" => Some(Self::OpenWindowsTemp),
            "open_prefetch" | "prefetch" => Some(Self::OpenPrefetch),
            "open_bluetooth_panel" | "bluetooth" => Some(Self::OpenBluetoothPanel),
            "open_qp_settings" | "settings" => Some(Self::OpenQpSettings),
            "reload_config" | "reload" => Some(Self::ReloadConfig),
            "clear_icon_cache" => Some(Self::ClearIconCache),
            "exit_quickpalette" | "exit" | "quit" => Some(Self::ExitQuickPalette),
            _ => None,
        }
    }
}

/// Strongly-typed action executed when the user presses Enter or clicks a result row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResultAction {
    CopyText(String),
    ShellOpen {
        target: String,
        args: Option<String>,
        work_dir: Option<String>,
        run_as_admin: bool,
    },
    OpenUrl {
        url: String,
        habit_key: Option<String>,
    },
    ActivatePowerPlan {
        guid: String,
        name: String,
    },
    SystemAction(SystemQuickAction),
    PasteClipboardClip {
        clip_id: String,
    },
    AskAiImmediate {
        prompt: String,
    },
    OpenAiChat {
        session_id: Option<String>,
    },
    ActivateChip {
        trigger: String,
        prefill: String,
    },
}

/// Single scored candidate emitted by a plugin for root or chip search.
#[derive(Debug, Clone)]
pub struct SearchResult {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub badge: String,
    pub category: String,
    pub bucket: SearchBucket,
    pub kind: ResultKind,
    pub icon: IconHint,
    pub score: i32,
    pub pinned: bool,
    pub ghost_completion: Option<String>,
    pub action: ResultAction,
}

impl SearchResult {
    /// Canonical lowercase ID key used to prevent duplicate rows across plugins.
    pub fn canonical_dedup_key(&self) -> String {
        self.id.trim().to_ascii_lowercase()
    }

    /// Secondary normalized launch-target key so two plugins cannot emit the same target URI/exe.
    pub fn target_dedup_key(&self) -> Option<String> {
        match &self.action {
            ResultAction::ShellOpen { target, args, .. } => {
                let t = target.trim().to_ascii_lowercase();
                let a = args.as_deref().unwrap_or("").trim().to_ascii_lowercase();
                Some(if a.is_empty() { t } else { format!("{t}|{a}") })
            }
            ResultAction::OpenUrl { url, .. } => Some(url.trim().to_ascii_lowercase()),
            ResultAction::ActivatePowerPlan { guid, .. } => {
                Some(format!("pwr:{}", guid.trim().to_ascii_lowercase()))
            }
            ResultAction::SystemAction(act) => Some(format!("sys:{}", act.slug())),
            _ => None,
        }
    }
}

/// Side-effect instruction returned to `PaletteWindow` after executing a result row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecOutcome {
    HideAndReset,
    HideKeepState,
    KeepOpenStatus(String),
    SwitchToAskAndSend(String),
    OpenSettings,
    ReloadConfig,
    ClearIconCache,
    RequestExit,
}

/// Read-only query and execution context passed into plugins.
pub struct AppContext<'a> {
    pub config: &'a AppConfig,
    pub host_hwnd: HWND,
    pub palette_hwnd: HWND,
    pub prev_fg_hwnd: Option<HWND>,
    pub raw_query: &'a str,
    pub trimmed_query: &'a str,
    pub has_editable_caret: bool,
}

/// Contract implemented by every single-owner search/action plugin.
pub trait Plugin: Send + Sync {
    fn id(&self) -> &'static str;

    fn handled_triggers(&self) -> &'static [&'static str] {
        &[]
    }

    fn query_root(&self, ctx: &AppContext<'_>) -> Vec<SearchResult>;

    fn query_chip(&self, _trigger: &str, _ctx: &AppContext<'_>) -> Vec<SearchResult> {
        Vec::new()
    }

    fn execute(&self, result: &SearchResult, ctx: &AppContext<'_>) -> Result<ExecOutcome, String>;

    fn on_reload_config(&self, _cfg: &AppConfig) {}
}

/// Builds the ordered zero-match root fallback rows for a non-empty query:
/// - **#1:** `Search <DefaultBang> for "<query>"` (default Google bang; primary `Enter` action)
/// - **#2:** `Ask AI: "<query>"` (strictly lower precedence than web search; `Enter` switches to `?` and dispatches immediately)
pub fn build_zero_match_fallbacks(query: &str, cfg: &AppConfig) -> Vec<SearchResult> {
    let q = query.trim();
    if q.is_empty() {
        return Vec::new();
    }

    let default_bang = cfg
        .bangs
        .iter()
        .find(|b| b.trigger.eq_ignore_ascii_case("g"))
        .or_else(|| cfg.bangs.first())
        .cloned()
        .unwrap_or_else(|| {
            BangEntry::new(
                "g",
                "Google",
                "https://www.google.com/search?q={query}",
                "https://www.google.com",
            )
        });

    let encoded = url_encode_query(q);
    let search_url = default_bang.url_template.replace("{query}", &encoded);

    let model_label = cfg
        .active_ai_model()
        .map(|m| m.label.clone())
        .unwrap_or_else(|| "BYOM AI".to_string());

    vec![
        SearchResult {
            id: format!("fallback:web:{}", default_bang.trigger),
            title: format!("Search {} for \"{q}\"", default_bang.name),
            subtitle: format!("Open in browser ({})", default_bang.homepage),
            badge: "Web Search".to_string(),
            category: "Web".to_string(),
            bucket: SearchBucket::Other,
            kind: ResultKind::WebBang,
            icon: IconHint::Generic("globe"),
            score: 100,
            pinned: false,
            ghost_completion: None,
            action: ResultAction::OpenUrl {
                url: search_url,
                habit_key: None,
            },
        },
        SearchResult {
            id: "fallback:ask_ai".to_string(),
            title: format!("Ask AI: \"{q}\""),
            subtitle: format!("Send directly to {model_label}"),
            badge: "Ask AI".to_string(),
            category: "AI".to_string(),
            bucket: SearchBucket::Other,
            kind: ResultKind::AskAiFallback,
            icon: IconHint::Generic("sparkles"),
            score: 50,
            pinned: false,
            ghost_completion: None,
            action: ResultAction::AskAiImmediate {
                prompt: q.to_string(),
            },
        },
    ]
}

/// RFC 3986 percent-encoder for search query parameters in bang URLs.
pub fn url_encode_query(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len() * 2);
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else if b == b' ' {
            out.push('+');
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0F) as usize] as char);
        }
    }
    out
}
