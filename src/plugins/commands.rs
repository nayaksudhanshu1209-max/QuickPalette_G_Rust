use std::time::{Duration, Instant};

use parking_lot::RwLock;

use crate::config::{AppConfig, SearchBucket};
use crate::win_utils::{expand_env_vars, shell_open};

use super::commands_sys::{
    PowerPlanInfo, enumerate_power_plans, execute_system_action, set_active_power_plan,
};
use super::scoring::match_with_synonyms;
use super::types::{
    AppContext, ExecOutcome, IconHint, Plugin, ResultAction, ResultKind, SearchResult,
    SystemQuickAction,
};

/// Short cache TTL for `PowrProf` enumeration so rapid keystrokes avoid repeated Win32 calls.
const POWER_PLAN_CACHE_TTL: Duration = Duration::from_secs(5);

struct QuickActionDef {
    action: SystemQuickAction,
    title: &'static str,
    subtitle: &'static str,
    group: &'static str,
    keywords: &'static [&'static str],
    icon: &'static str,
}

/// Exact 21 approved inline system quick actions owned exclusively by `CommandsPlugin`.
const QUICK_ACTIONS: &[QuickActionDef] = &[
    // --- Power & Session (7) ---
    QuickActionDef {
        action: SystemQuickAction::LockPc,
        title: "Lock PC",
        subtitle: "Lock the current Windows session immediately",
        group: "Power",
        keywords: &["lock", "lock screen", "lock workstation", "win l"],
        icon: "lock",
    },
    QuickActionDef {
        action: SystemQuickAction::SleepPc,
        title: "Sleep PC",
        subtitle: "Put the computer into low-power sleep mode",
        group: "Power",
        keywords: &["sleep", "suspend", "standby"],
        icon: "moon",
    },
    QuickActionDef {
        action: SystemQuickAction::HibernatePc,
        title: "Hibernate PC",
        subtitle: "Save session to disk and power off",
        group: "Power",
        keywords: &["hibernate", "suspend to disk"],
        icon: "moon",
    },
    QuickActionDef {
        action: SystemQuickAction::TurnOffMonitor,
        title: "Turn Off Monitor",
        subtitle: "Put connected displays to sleep immediately",
        group: "Power",
        keywords: &["monitor off", "screen off", "display off", "blank screen"],
        icon: "monitor",
    },
    QuickActionDef {
        action: SystemQuickAction::SignOut,
        title: "Sign Out",
        subtitle: "Log off the current Windows user account",
        group: "Session",
        keywords: &["sign out", "signout", "log out", "logout", "logoff"],
        icon: "user",
    },
    QuickActionDef {
        action: SystemQuickAction::RestartPc,
        title: "Restart PC",
        subtitle: "Reboot Windows cleanly",
        group: "Power",
        keywords: &["restart", "reboot", "restart computer"],
        icon: "refresh",
    },
    QuickActionDef {
        action: SystemQuickAction::ShutDownPc,
        title: "Shut Down PC",
        subtitle: "Power off Windows cleanly",
        group: "Power",
        keywords: &["shutdown", "shut down", "power off", "turn off"],
        icon: "power",
    },
    // --- Windows UI & Shell Toggles (5) ---
    QuickActionDef {
        action: SystemQuickAction::ToggleDarkLightMode,
        title: "Toggle Dark / Light Mode",
        subtitle: "Switch Windows app and system theme immediately",
        group: "Appearance",
        keywords: &["dark mode", "light mode", "theme", "toggle theme"],
        icon: "palette",
    },
    QuickActionDef {
        action: SystemQuickAction::ToggleDesktopIcons,
        title: "Toggle Desktop Icons",
        subtitle: "Show or hide icons on the Windows desktop",
        group: "Shell",
        keywords: &["desktop icons", "hide desktop", "show desktop icons"],
        icon: "grid",
    },
    QuickActionDef {
        action: SystemQuickAction::ToggleTaskbarAutoHide,
        title: "Toggle Taskbar Auto-Hide",
        subtitle: "Enable or disable automatic taskbar hiding",
        group: "Shell",
        keywords: &["taskbar", "auto hide", "autohide taskbar"],
        icon: "window",
    },
    QuickActionDef {
        action: SystemQuickAction::RestartExplorer,
        title: "Restart Windows Explorer",
        subtitle: "Relaunch explorer.exe taskbar and desktop shell",
        group: "Shell",
        keywords: &["restart explorer", "explorer.exe", "shell", "taskbar frozen"],
        icon: "refresh",
    },
    QuickActionDef {
        action: SystemQuickAction::OpenTaskManager,
        title: "Task Manager",
        subtitle: "Open Windows Task Manager (taskmgr.exe)",
        group: "System",
        keywords: &["task manager", "taskmgr", "processes", "cpu", "ram", "kill"],
        icon: "cpu",
    },
    // --- Utilities & Quick Folders (5) ---
    QuickActionDef {
        action: SystemQuickAction::ClearClipboard,
        title: "Clear System Clipboard",
        subtitle: "Empty the active Windows clipboard contents",
        group: "Clipboard",
        keywords: &["clear clipboard", "empty clipboard", "wipe clipboard"],
        icon: "clipboard",
    },
    QuickActionDef {
        action: SystemQuickAction::OpenUserTemp,
        title: "Open User Temp Folder",
        subtitle: "Open %TEMP% in File Explorer",
        group: "Folders",
        keywords: &["temp", "%temp%", "user temp", "temporary files"],
        icon: "folder",
    },
    QuickActionDef {
        action: SystemQuickAction::OpenWindowsTemp,
        title: "Open Windows Temp Folder",
        subtitle: "Open %WINDIR%\\Temp in File Explorer",
        group: "Folders",
        keywords: &["windows temp", "wintemp", "c:\\windows\\temp"],
        icon: "folder",
    },
    QuickActionDef {
        action: SystemQuickAction::OpenPrefetch,
        title: "Open Prefetch Folder",
        subtitle: "Open %WINDIR%\\Prefetch in File Explorer",
        group: "Folders",
        keywords: &["prefetch", "windows prefetch"],
        icon: "folder",
    },
    QuickActionDef {
        action: SystemQuickAction::OpenBluetoothPanel,
        title: "Open Bluetooth Panel",
        subtitle: "Open Windows Bluetooth & devices settings",
        group: "Devices",
        keywords: &["bluetooth", "bt", "pair", "headphones", "earbuds"],
        icon: "bluetooth",
    },
    // --- QuickPalette Control (4) ---
    QuickActionDef {
        action: SystemQuickAction::OpenQpSettings,
        title: "QuickPalette Settings",
        subtitle: "Open QuickPalette preferences (Ctrl+,)",
        group: "QuickPalette",
        keywords: &["quickpalette settings", "qp settings", "preferences", "config"],
        icon: "settings",
    },
    QuickActionDef {
        action: SystemQuickAction::ReloadConfig,
        title: "Reload QuickPalette Config",
        subtitle: "Re-read config.toml, themes, hotkeys, and indexes",
        group: "QuickPalette",
        keywords: &["reload", "reload config", "refresh config", "config.toml"],
        icon: "refresh",
    },
    QuickActionDef {
        action: SystemQuickAction::ClearIconCache,
        title: "Clear QuickPalette Icon Cache",
        subtitle: "Purge cached Sobel icon masks and re-extract app icons",
        group: "QuickPalette",
        keywords: &["clear icon cache", "rebuild icons", "refresh icons"],
        icon: "sparkles",
    },
    QuickActionDef {
        action: SystemQuickAction::ExitQuickPalette,
        title: "Exit QuickPalette",
        subtitle: "Quit QuickPalette cleanly and unhook listeners",
        group: "QuickPalette",
        keywords: &["exit", "quit", "close quickpalette", "stop"],
        icon: "power",
    },
];

/// Single-owner plugin for live Windows Power Plans, the 21 inline system quick actions,
/// and user-defined `[[custom_commands]]`.
pub struct CommandsPlugin {
    power_cache: RwLock<Option<(Instant, Vec<PowerPlanInfo>)>>,
}

impl CommandsPlugin {
    pub fn new() -> Self {
        Self {
            power_cache: RwLock::new(None),
        }
    }

    /// Returns cached live Windows power plans, refreshing via `PowrProf` when expired.
    pub fn power_plans(&self) -> Vec<PowerPlanInfo> {
        {
            let guard = self.power_cache.read();
            if let Some((ts, plans)) = guard.as_ref()
                && ts.elapsed() < POWER_PLAN_CACHE_TTL
            {
                return plans.clone();
            }
        }
        let fresh = enumerate_power_plans();
        *self.power_cache.write() = Some((Instant::now(), fresh.clone()));
        fresh
    }

    pub fn invalidate_power_cache(&self) {
        *self.power_cache.write() = None;
    }

    fn query_power_plans(&self, ctx: &AppContext<'_>, allow_empty: bool) -> Vec<SearchResult> {
        let query = ctx.trimmed_query;
        let plans = self.power_plans();
        let mut out = Vec::with_capacity(plans.len());

        for plan in plans {
            let id = format!("pwr:{}", plan.guid.to_ascii_lowercase());
            if ctx.config.is_hidden(&id) {
                continue;
            }

            let score = if query.is_empty() {
                if !allow_empty {
                    continue;
                }
                let active_bonus = if plan.is_active { 120 } else { 0 };
                300 + active_bonus + ctx.config.frecency_boost(&id, "")
            } else {
                let s = match_with_synonyms(
                    query,
                    &plan.name,
                    "Power Plan",
                    &["power plan", "power scheme", "battery", "performance", "pwr"],
                );
                if s <= 0 {
                    continue;
                }
                s
            };

            let subtitle = if plan.is_active {
                format!("Currently active Windows power plan  •  {}", plan.guid)
            } else {
                format!("Switch active Windows power plan  •  {}", plan.guid)
            };

            out.push(SearchResult {
                id,
                title: plan.name.clone(),
                subtitle,
                badge: if plan.is_active { "Active" } else { "Power Plan" }.to_string(),
                category: "Power Plan".to_string(),
                bucket: SearchBucket::Commands,
                kind: ResultKind::PowerPlan,
                icon: IconHint::Generic("battery"),
                score,
                pinned: plan.is_active,
                ghost_completion: None,
                action: ResultAction::ActivatePowerPlan {
                    guid: plan.guid,
                    name: plan.name,
                },
            });
        }

        out.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.title.cmp(&b.title)));
        out
    }

    fn query_quick_and_custom(&self, ctx: &AppContext<'_>, allow_empty: bool) -> Vec<SearchResult> {
        let query = ctx.trimmed_query;
        let mut out = Vec::new();

        // 1. Built-in 21 inline system quick actions.
        for def in QUICK_ACTIONS {
            let id = format!("cmd:{}", def.action.slug());
            if ctx.config.is_hidden(&id) {
                continue;
            }

            let score = if query.is_empty() {
                if !allow_empty {
                    continue;
                }
                260 + ctx.config.frecency_boost(&id, "")
            } else {
                let s = match_with_synonyms(query, def.title, def.group, def.keywords);
                if s <= 0 {
                    continue;
                }
                s
            };

            out.push(SearchResult {
                id,
                title: def.title.to_string(),
                subtitle: def.subtitle.to_string(),
                badge: def.group.to_string(),
                category: "Commands".to_string(),
                bucket: SearchBucket::Commands,
                kind: ResultKind::SystemAction,
                icon: IconHint::Generic(def.icon),
                score,
                pinned: false,
                ghost_completion: None,
                action: ResultAction::SystemAction(def.action),
            });
        }

        // 2. User-defined `[[custom_commands]]` from `config.toml`.
        for (idx, cmd) in ctx.config.custom_commands.iter().enumerate() {
            let name = cmd.name.trim();
            let target = cmd.target.trim();
            if name.is_empty() || target.is_empty() {
                continue;
            }
            let id = format!("cmd:custom:{}:{}", idx, name.to_ascii_lowercase());
            if ctx.config.is_hidden(&id) {
                continue;
            }

            let kw_refs: Vec<&str> = cmd.keywords.iter().map(String::as_str).collect();
            let score = if query.is_empty() {
                if !allow_empty {
                    continue;
                }
                280 + ctx.config.frecency_boost(&id, "")
            } else {
                let s = match_with_synonyms(query, name, target, &kw_refs);
                if s <= 0 {
                    continue;
                }
                s
            };

            let args_opt = (!cmd.args.trim().is_empty()).then(|| cmd.args.clone());
            let subtitle = match &args_opt {
                Some(a) => format!("{target} {a}"),
                None => target.to_string(),
            };

            out.push(SearchResult {
                id,
                title: name.to_string(),
                subtitle,
                badge: if cmd.run_as_admin { "Admin Cmd" } else { "Custom" }.to_string(),
                category: "Commands".to_string(),
                bucket: SearchBucket::Commands,
                kind: ResultKind::CustomCommand,
                icon: IconHint::Generic("terminal"),
                score,
                pinned: false,
                ghost_completion: None,
                action: ResultAction::ShellOpen {
                    target: target.to_string(),
                    args: args_opt,
                    work_dir: None,
                    run_as_admin: cmd.run_as_admin,
                },
            });
        }

        out.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.title.cmp(&b.title)));
        out
    }
}

impl Default for CommandsPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for CommandsPlugin {
    fn id(&self) -> &'static str {
        "commands"
    }

    fn handled_triggers(&self) -> &'static [&'static str] {
        &["pwr", "power", "cmd", "sys"]
    }

    fn query_root(&self, ctx: &AppContext<'_>) -> Vec<SearchResult> {
        if ctx.trimmed_query.is_empty()
            || ctx.config.suggestion_limits.cap_for(SearchBucket::Commands) == 0
        {
            return Vec::new();
        }
        let mut results = self.query_quick_and_custom(ctx, false);
        results.extend(self.query_power_plans(ctx, false));
        results.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.title.cmp(&b.title)));
        results
    }

    fn query_chip(&self, trigger: &str, ctx: &AppContext<'_>) -> Vec<SearchResult> {
        match trigger.to_ascii_lowercase().as_str() {
            "pwr" | "power" => self.query_power_plans(ctx, true),
            _ => self.query_quick_and_custom(ctx, true),
        }
    }

    fn execute(&self, result: &SearchResult, _ctx: &AppContext<'_>) -> Result<ExecOutcome, String> {
        match &result.action {
            ResultAction::ActivatePowerPlan { guid, .. } => {
                set_active_power_plan(guid)?;
                self.invalidate_power_cache();
                Ok(ExecOutcome::HideAndReset)
            }
            ResultAction::SystemAction(act) => execute_system_action(*act),
            ResultAction::ShellOpen {
                target,
                args,
                work_dir,
                run_as_admin,
            } => {
                let expanded_target = expand_env_vars(target);
                let expanded_args = args.as_deref().map(expand_env_vars);
                let expanded_dir = work_dir.as_deref().map(expand_env_vars);
                shell_open(
                    &expanded_target,
                    expanded_args.as_deref(),
                    expanded_dir.as_deref(),
                    *run_as_admin,
                )?;
                Ok(ExecOutcome::HideAndReset)
            }
            _ => Err("invalid action for CommandsPlugin".to_string()),
        }
    }

    fn on_reload_config(&self, _cfg: &AppConfig) {
        self.invalidate_power_cache();
    }
}
