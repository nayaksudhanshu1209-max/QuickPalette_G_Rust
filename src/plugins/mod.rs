pub mod apps;
pub mod bangs;
pub mod calculator;
pub mod clipboard;
pub mod commands;
pub mod commands_sys;
pub mod files;
pub mod scoring;
pub mod settings_search;
pub mod types;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use parking_lot::RwLock;
use windows::Win32::Foundation::HWND;

use crate::config::{AppConfig, SearchBucket, UrlHabitEntry, now_epoch_secs};
use crate::ui::palette::input::ModeChip;
use crate::ui::palette::layout::PaletteRowView;
use crate::win_utils::clipboard_io::{paste_text_no_focus, write_clipboard_text};
use crate::win_utils::shell_open;

use self::apps::{AppsPlugin, IndexedApp};
use self::bangs::BangsPlugin;
use self::calculator::CalculatorPlugin;
use self::commands::CommandsPlugin;
use self::files::FilesPlugin;
use self::scoring::rank_and_quota_root_results;
use self::settings_search::SettingsSearchPlugin;
use self::types::{
    AppContext, ExecOutcome, IconHint, Plugin, ResultAction, ResultKind, SearchResult,
    build_zero_match_fallbacks,
};

/// Window during which a freshly copied clip surfaces as a 1-row quick-paste prompt on empty root.
const RECENT_CLIP_WINDOW: Duration = Duration::from_secs(60);
/// Maximum persisted URL habit entries in `config.toml` (`[habits]`).
const MAX_URL_HABITS: usize = 200;

/// Snapshot of the most recently captured clipboard entry for the 60-second empty-root prompt.
#[derive(Debug, Clone)]
pub struct RecentClipHint {
    pub clip_id: String,
    pub preview: String,
    pub raw_text: Option<String>,
    pub is_image: bool,
    pub captured_at: Instant,
}

impl RecentClipHint {
    pub fn is_fresh(&self) -> bool {
        self.captured_at.elapsed() <= RECENT_CLIP_WINDOW
    }
}

/// Central single-owner plugin coordinator for QuickPalette.
///
/// Ownership boundaries:
/// - `CalculatorPlugin` -> Root-only math evaluation (`#1` pinned)
/// - `AppsPlugin` -> `FOLDERID_AppsFolder` Win32 & UWP apps (`app` / `a`)
/// - `FilesPlugin` -> Direct paths + `FindFirstFileExW` file index (`f` / `file`)
/// - `SettingsSearchPlugin` -> ~110 `ms-settings:` URIs + 28 `.msc`/`.cpl` admin tools (`set`)
/// - `CommandsPlugin` -> Live `PowrProf` power plans (`pwr`), 21 system quick actions, custom commands (`cmd`)
/// - `BangsPlugin` -> Custom bangs, direct URLs, learned URL habits (`<bang>` triggers)
pub struct PluginRegistry {
    calculator: CalculatorPlugin,
    apps: AppsPlugin,
    files: FilesPlugin,
    settings: SettingsSearchPlugin,
    commands: CommandsPlugin,
    bangs: BangsPlugin,
    recent_clip: RwLock<Option<RecentClipHint>>,
}

impl PluginRegistry {
    pub fn new(
        cfg: &AppConfig,
        shutdown_flag: Arc<AtomicBool>,
        notify_hwnd: HWND,
    ) -> Self {
        Self {
            calculator: CalculatorPlugin::new(),
            apps: AppsPlugin::new(Arc::clone(&shutdown_flag), notify_hwnd),
            files: FilesPlugin::new(cfg.indexed_folders.clone(), shutdown_flag, notify_hwnd),
            settings: SettingsSearchPlugin::new(),
            commands: CommandsPlugin::new(),
            bangs: BangsPlugin::new(),
            recent_clip: RwLock::new(None),
        }
    }

    /// Updates the 60-second recent-clip hint when `WM_CLIPBOARDUPDATE` captures a new clip.
    pub fn set_recent_clip(&self, hint: Option<RecentClipHint>) {
        *self.recent_clip.write() = hint;
    }

    /// Exposes indexed applications snapshot for Phase 3 Icon Studio & Settings UI.
    pub fn indexed_apps_snapshot(&self) -> Vec<IndexedApp> {
        self.apps.snapshot()
    }

    /// Looks up a single indexed application by canonical ID (`app:<aumid>`).
    pub fn find_app_by_id(&self, id: &str) -> Option<IndexedApp> {
        self.apps.find_by_id(id)
    }

    /// Synchronizes an inline rename directly into the in-memory file index.
    pub fn notify_file_renamed(&self, old_path: &Path, new_path: &Path) {
        self.files.update_renamed_path(old_path, new_path);
    }

    /// Removes a deleted path immediately from the in-memory file index.
    pub fn notify_file_removed(&self, path: &Path) {
        self.files.remove_path(path);
    }

    /// Propagates live `config.toml` reloads to every plugin (re-indexes apps, files, power plans).
    pub fn on_reload_config(&self, cfg: &AppConfig) {
        self.calculator.on_reload_config(cfg);
        self.apps.on_reload_config(cfg);
        self.files.on_reload_config(cfg);
        self.settings.on_reload_config(cfg);
        self.commands.on_reload_config(cfg);
        self.bangs.on_reload_config(cfg);
    }

    /// Main query entrypoint used by `PaletteWindow` for both root search and active Mode Chips.
    pub fn query(&self, chip: Option<&ModeChip>, ctx: &AppContext<'_>) -> Vec<SearchResult> {
        match chip {
            None => self.query_root(ctx),
            Some(ModeChip::Apps) => self.apps.query_chip("app", ctx),
            Some(ModeChip::Files) => self.files.query_chip("f", ctx),
            Some(ModeChip::Settings) => self.settings.query_chip("set", ctx),
            Some(ModeChip::Power) => self.commands.query_chip("pwr", ctx),
            Some(ModeChip::Commands) => self.commands.query_chip("cmd", ctx),
            Some(ModeChip::Bang { trigger, .. }) => self.bangs.query_for_bang(trigger, ctx),
            // Clipboard (`cb`) and AI (`?`) chips are populated by Phase 3 & Phase 4 stores.
            Some(ModeChip::Clipboard | ModeChip::Ask | ModeChip::Rename { .. }) => Vec::new(),
        }
    }

    /// Executes a `SearchResult`, records frecency & URL habits, and returns the UI `ExecOutcome`.
    pub fn execute_result(
        &self,
        result: &SearchResult,
        ctx: &AppContext<'_>,
        config_lock: &RwLock<AppConfig>,
    ) -> Result<ExecOutcome, String> {
        let outcome = match &result.action {
            ResultAction::CopyText(_) => self.calculator.execute(result, ctx)?,
            ResultAction::ActivatePowerPlan { .. } | ResultAction::SystemAction(_) => {
                self.commands.execute(result, ctx)?
            }
            ResultAction::OpenUrl { .. } => self.bangs.execute(result, ctx)?,
            ResultAction::AskAiImmediate { prompt } => {
                ExecOutcome::SwitchToAskAndSend(prompt.clone())
            }
            ResultAction::PasteClipboardClip { .. } => self.execute_recent_clip_paste(ctx)?,
            ResultAction::ShellOpen { .. } => self.execute_shell_result(result, ctx)?,
            ResultAction::OpenAiChat { .. } | ResultAction::ActivateChip { .. } => {
                ExecOutcome::HideKeepState
            }
        };

        self.record_telemetry(result, ctx.trimmed_query, config_lock);
        Ok(outcome)
    }

    fn query_root(&self, ctx: &AppContext<'_>) -> Vec<SearchResult> {
        // Empty root search: surface the 60s recent-clip prompt strictly when an editable caret is active.
        if ctx.trimmed_query.is_empty() {
            return self.build_recent_clip_prompt(ctx);
        }

        let mut raw = Vec::with_capacity(64);
        raw.extend(self.calculator.query_root(ctx));
        raw.extend(self.apps.query_root(ctx));
        raw.extend(self.files.query_root(ctx));
        raw.extend(self.settings.query_root(ctx));
        raw.extend(self.commands.query_root(ctx));
        raw.extend(self.bangs.query_root(ctx));

        let ranked = rank_and_quota_root_results(raw, ctx.trimmed_query, ctx.config);
        if ranked.is_empty() {
            return build_zero_match_fallbacks(ctx.trimmed_query, ctx.config);
        }
        ranked
    }

    fn build_recent_clip_prompt(&self, ctx: &AppContext<'_>) -> Vec<SearchResult> {
        if !ctx.has_editable_caret {
            return Vec::new();
        }
        let guard = self.recent_clip.read();
        let Some(clip) = guard.as_ref() else {
            return Vec::new();
        };
        if !clip.is_fresh() {
            return Vec::new();
        }

        let age_secs = clip.captured_at.elapsed().as_secs();
        let subtitle = if clip.is_image {
            format!("Copied {age_secs}s ago  •  Press Enter to paste image")
        } else {
            format!("Copied {age_secs}s ago  •  Press Enter to paste into active field")
        };

        vec![SearchResult {
            id: format!("clip:recent:{}", clip.clip_id),
            title: format!("Paste \"{}\"", clip.preview),
            subtitle,
            badge: "Recent Clip".to_string(),
            category: "Clipboard".to_string(),
            bucket: SearchBucket::Other,
            kind: ResultKind::RecentClipPaste,
            icon: IconHint::Generic("clipboard"),
            score: 1_000,
            pinned: false,
            ghost_completion: None,
            action: ResultAction::PasteClipboardClip {
                clip_id: clip.clip_id.clone(),
            },
        }]
    }

    fn execute_shell_result(
        &self,
        result: &SearchResult,
        ctx: &AppContext<'_>,
    ) -> Result<ExecOutcome, String> {
        match result.kind {
            ResultKind::App => self.apps.execute(result, ctx),
            ResultKind::File | ResultKind::Folder => self.files.execute(result, ctx),
            ResultKind::WindowsSetting => self.settings.execute(result, ctx),
            ResultKind::CustomCommand => self.commands.execute(result, ctx),
            _ => {
                if let ResultAction::ShellOpen {
                    target,
                    args,
                    work_dir,
                    run_as_admin,
                } = &result.action
                {
                    shell_open(target, args.as_deref(), work_dir.as_deref(), *run_as_admin)?;
                    Ok(ExecOutcome::HideAndReset)
                } else {
                    Err("unsupported shell action".to_string())
                }
            }
        }
    }

    fn execute_recent_clip_paste(&self, ctx: &AppContext<'_>) -> Result<ExecOutcome, String> {
        let clip = self.recent_clip.read().clone();
        let Some(clip) = clip else {
            return Ok(ExecOutcome::HideAndReset);
        };
        if let Some(text) = &clip.raw_text {
            if let Some(fg) = ctx.prev_fg_hwnd {
                paste_text_no_focus(fg, text)?;
            } else {
                write_clipboard_text(text)?;
            }
        }
        Ok(ExecOutcome::HideAndReset)
    }

    fn record_telemetry(
        &self,
        result: &SearchResult,
        query: &str,
        config_lock: &RwLock<AppConfig>,
    ) {
        let should_track_frecency = !matches!(
            result.kind,
            ResultKind::Calculator | ResultKind::RecentClipPaste | ResultKind::AskAiFallback
        );
        let url_habit = match &result.action {
            ResultAction::OpenUrl {
                url,
                habit_key: Some(key),
            } => Some((key.clone(), url.clone())),
            _ => None,
        };

        if !should_track_frecency && url_habit.is_none() {
            return;
        }

        let mut cfg = config_lock.write();
        if should_track_frecency {
            cfg.record_frecency(&result.id, query);
        }
        if let Some((key, url)) = url_habit {
            upsert_url_habit(&mut cfg, &key, &url);
        }
        let _ = cfg.save();
    }
}

/// Converts a scored `SearchResult` into a renderable `PaletteRowView` for `PaletteRenderer`.
pub fn result_to_row_view(res: &SearchResult) -> PaletteRowView {
    PaletteRowView {
        id: res.id.clone(),
        title: res.title.clone(),
        subtitle: res.subtitle.clone(),
        badge: res.badge.clone(),
        category: (!res.category.is_empty()).then(|| res.category.clone()),
        pinned: res.pinned,
        icon: Some(res.icon.clone()),
        thumb_path: None,
    }
}

/// Extracts the leading inline ghost-text completion from the top ranked result (if any).
pub fn top_ghost_suffix(results: &[SearchResult]) -> String {
    results
        .first()
        .and_then(|r| r.ghost_completion.clone())
        .unwrap_or_default()
}

fn upsert_url_habit(cfg: &mut AppConfig, key: &str, url: &str) {
    let now = now_epoch_secs();
    let norm_key = key.trim().to_ascii_lowercase();
    if norm_key.is_empty() {
        return;
    }

    match cfg.habits.get_mut(&norm_key) {
        Some(entry) => {
            entry.url = url.to_string();
            entry.count = entry.count.saturating_add(1);
            entry.last_used_epoch = now;
        }
        None => {
            cfg.habits.insert(
                norm_key,
                UrlHabitEntry {
                    url: url.to_string(),
                    count: 1,
                    last_used_epoch: now,
                },
            );
        }
    }

    // Enforce the 200-entry cap by evicting the oldest, lowest-count habit entries.
    if cfg.habits.len() > MAX_URL_HABITS {
        let mut keys: Vec<(String, u64, u32)> = cfg
            .habits
            .iter()
            .map(|(k, v)| (k.clone(), v.last_used_epoch, v.count))
            .collect();
        keys.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.2.cmp(&b.2)));
        let remove_count = cfg.habits.len() - MAX_URL_HABITS;
        for (k, _, _) in keys.into_iter().take(remove_count) {
            cfg.habits.remove(&k);
        }
    }
}
