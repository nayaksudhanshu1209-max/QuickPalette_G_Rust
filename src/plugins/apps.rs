use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use parking_lot::RwLock;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY;
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, IShellItem2, KF_FLAG_DEFAULT,
    SHGetKnownFolderItem, SIGDN_DESKTOPABSOLUTEPARSING, SIGDN_FILESYSPATH, SIGDN_NORMALDISPLAY,
};
use windows::Win32::UI::WindowsAndMessaging::{IsWindow, PostMessageW};
use windows::core::{GUID, Interface, PWSTR};

use crate::config::{AppConfig, SearchBucket};
use crate::hooks::wm;
use crate::win_utils::{ComGuard, shell_open};

use super::scoring::match_with_synonyms;
use super::types::{
    AppContext, ExecOutcome, IconHint, Plugin, ResultAction, ResultKind, SearchResult,
};

/// Startup delay before the initial background `FOLDERID_AppsFolder` scan (spec Section 5).
const INITIAL_SCAN_DELAY_MS: u64 = 2_500;

/// `System.AppUserModel.ID` (`{9F4C2855-9F79-4B39-A8D0-E1D42DE1D5F3}`, pid 5).
const PKEY_APPUSERMODEL_ID: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3),
    pid: 5,
};

/// `System.Link.TargetParsingPath` (`{B9B4B3FC-2B51-4A42-B5D8-324146AFCF25}`, pid 2).
const PKEY_LINK_TARGET_PATH: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xB9B4B3FC_2B51_4A42_B5D8-324146AFCF25),
    pid: 2,
};

/// Single indexed Win32 or UWP application discovered from `FOLDERID_AppsFolder`.
#[derive(Debug, Clone)]
pub struct IndexedApp {
    pub id: String,
    pub name: String,
    pub aumid: String,
    pub target_path: Option<PathBuf>,
    pub is_uwp: bool,
    pub search_keywords: Vec<String>,
}

impl IndexedApp {
    /// Returns the shell launch target (`shell:AppsFolder\<AUMID>`).
    pub fn launch_target(&self) -> String {
        format!("shell:AppsFolder\\{}", self.aumid)
    }

    /// Returns the target path if it points to a real file on disk (for Reveal / Properties).
    pub fn existing_file_path(&self) -> Option<&Path> {
        self.target_path.as_deref().filter(|p| p.exists())
    }
}

/// Single-owner background COM `FOLDERID_AppsFolder` indexer for Win32 & UWP applications.
pub struct AppsPlugin {
    apps: Arc<RwLock<Vec<IndexedApp>>>,
    shutdown_flag: Arc<AtomicBool>,
    scan_gen: Arc<AtomicU64>,
    notify_hwnd: usize,
}

impl AppsPlugin {
    pub fn new(shutdown_flag: Arc<AtomicBool>, notify_hwnd: HWND) -> Self {
        let plugin = Self {
            apps: Arc::new(RwLock::new(Vec::new())),
            shutdown_flag,
            scan_gen: Arc::new(AtomicU64::new(0)),
            notify_hwnd: notify_hwnd.0 as usize,
        };
        plugin.spawn_index_job(INITIAL_SCAN_DELAY_MS);
        plugin
    }

    /// Returns a cloned snapshot of all indexed apps (used by Icon Studio & Settings).
    pub fn snapshot(&self) -> Vec<IndexedApp> {
        self.apps.read().clone()
    }

    /// Looks up an indexed application by canonical result ID (`app:<aumid>`).
    pub fn find_by_id(&self, canonical_id: &str) -> Option<IndexedApp> {
        self.apps
            .read()
            .iter()
            .find(|a| a.id.eq_ignore_ascii_case(canonical_id))
            .cloned()
    }

    /// Schedules an asynchronous re-index on a low-priority background thread.
    pub fn trigger_reindex(&self) {
        self.spawn_index_job(0);
    }

    fn spawn_index_job(&self, delay_ms: u64) {
        let apps_arc = Arc::clone(&self.apps);
        let shutdown = Arc::clone(&self.shutdown_flag);
        let gen_counter = Arc::clone(&self.scan_gen);
        let my_gen = gen_counter.fetch_add(1, Ordering::AcqRel) + 1;
        let hwnd_raw = self.notify_hwnd;

        let _ = thread::Builder::new()
            .name("qp-apps-indexer".to_string())
            .spawn(move || {
                if !sleep_interruptible(delay_ms, &shutdown) {
                    return;
                }
                if gen_counter.load(Ordering::Acquire) != my_gen {
                    return;
                }

                let Ok(_com) = ComGuard::init_sta() else {
                    return;
                };

                let scanned = enumerate_apps_folder(&shutdown);
                if shutdown.load(Ordering::Acquire)
                    || gen_counter.load(Ordering::Acquire) != my_gen
                {
                    return;
                }

                {
                    let mut guard = apps_arc.write();
                    *guard = scanned;
                }

                if hwnd_raw != 0 {
                    let hwnd = HWND(hwnd_raw as *mut std::ffi::c_void);
                    unsafe {
                        if IsWindow(Some(hwnd)).as_bool() {
                            let _ = PostMessageW(Some(hwnd), wm::ICON_READY, WPARAM(0), LPARAM(0));
                        }
                    }
                }
            });
    }

    fn build_result(app: &IndexedApp, query: &str, score: i32) -> SearchResult {
        let subtitle = if let Some(path) = app.existing_file_path() {
            path.to_string_lossy().into_owned()
        } else if app.is_uwp {
            "Microsoft Store App".to_string()
        } else {
            "Application".to_string()
        };

        let ghost_completion = compute_ghost_suffix(query, &app.name);
        SearchResult {
            id: app.id.clone(),
            title: app.name.clone(),
            subtitle,
            badge: "App".to_string(),
            category: "Apps".to_string(),
            bucket: SearchBucket::Apps,
            kind: ResultKind::App,
            icon: IconHint::App {
                id: app.id.clone(),
                target_path: app.target_path.clone(),
            },
            score,
            pinned: false,
            ghost_completion,
            action: ResultAction::ShellOpen {
                target: app.launch_target(),
                args: None,
                work_dir: None,
                run_as_admin: false,
            },
        }
    }

    fn search_apps(&self, ctx: &AppContext<'_>, allow_empty: bool) -> Vec<SearchResult> {
        let query = ctx.trimmed_query;
        let guard = self.apps.read();
        if guard.is_empty() {
            return Vec::new();
        }

        if query.is_empty() {
            if !allow_empty {
                return Vec::new();
            }
            let mut results: Vec<SearchResult> = guard
                .iter()
                .filter(|app| !ctx.config.is_hidden(&app.id))
                .map(|app| {
                    let boost = ctx.config.frecency_boost(&app.id, "");
                    Self::build_result(app, "", 300 + boost)
                })
                .collect();
            results.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.title.cmp(&b.title)));
            return results;
        }

        let mut results = Vec::new();
        for app in guard.iter() {
            if ctx.config.is_hidden(&app.id) {
                continue;
            }
            let kw_refs: Vec<&str> = app.search_keywords.iter().map(String::as_str).collect();
            let secondary = app
                .target_path
                .as_deref()
                .and_then(|p| p.file_stem())
                .and_then(|s| s.to_str())
                .unwrap_or("");
            let score = match_with_synonyms(query, &app.name, secondary, &kw_refs);
            if score > 0 {
                results.push(Self::build_result(app, query, score));
            }
        }

        results.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.title.cmp(&b.title)));
        results
    }
}

impl Plugin for AppsPlugin {
    fn id(&self) -> &'static str {
        "apps"
    }

    fn handled_triggers(&self) -> &'static [&'static str] {
        &["app", "a"]
    }

    fn query_root(&self, ctx: &AppContext<'_>) -> Vec<SearchResult> {
        if ctx.trimmed_query.is_empty() || ctx.config.suggestion_limits.limit_apps == 0 {
            return Vec::new();
        }
        self.search_apps(ctx, false)
    }

    fn query_chip(&self, _trigger: &str, ctx: &AppContext<'_>) -> Vec<SearchResult> {
        self.search_apps(ctx, true)
    }

    fn execute(&self, result: &SearchResult, _ctx: &AppContext<'_>) -> Result<ExecOutcome, String> {
        let ResultAction::ShellOpen {
            target,
            args,
            work_dir,
            run_as_admin,
        } = &result.action
        else {
            return Err("invalid action for AppsPlugin".to_string());
        };

        // Elevation (`runas`) works most reliably directly against the resolved Win32 executable.
        if *run_as_admin
            && let Some(app) = self.find_by_id(&result.id)
            && let Some(path) = app.existing_file_path()
        {
            let dir = path.parent().map(|p| p.to_string_lossy().into_owned());
            shell_open(&path.to_string_lossy(), args.as_deref(), dir.as_deref(), true)?;
            return Ok(ExecOutcome::HideAndReset);
        }

        shell_open(target, args.as_deref(), work_dir.as_deref(), *run_as_admin)?;
        Ok(ExecOutcome::HideAndReset)
    }

    fn on_reload_config(&self, _cfg: &AppConfig) {
        self.trigger_reindex();
    }
}

/// RAII wrapper releasing COM-allocated UTF-16 strings (`CoTaskMemFree`).
struct CoTaskWideGuard(PWSTR);

impl CoTaskWideGuard {
    fn into_string(self) -> Option<String> {
        if self.0.is_null() {
            return None;
        }
        let s = unsafe { self.0.to_string() }.ok()?;
        let trimmed = s.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    }
}

impl Drop for CoTaskWideGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: String was allocated by Shell COM APIs via `CoTaskMemAlloc`.
            unsafe { CoTaskMemFree(Some(self.0.0.cast())) };
            self.0 = PWSTR::null();
        }
    }
}

/// Enumerates all Win32 and UWP apps registered under `FOLDERID_AppsFolder`.
fn enumerate_apps_folder(shutdown: &AtomicBool) -> Vec<IndexedApp> {
    let Ok(folder) =
        (unsafe { SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None) })
    else {
        return Vec::new();
    };

    let Ok(enum_items) = (unsafe { folder.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems) })
    else {
        return Vec::new();
    };

    let mut out = Vec::with_capacity(128);
    let mut seen_aumids: HashSet<String> = HashSet::with_capacity(128);
    let mut seen_names: HashSet<String> = HashSet::with_capacity(128);

    loop {
        if shutdown.load(Ordering::Acquire) {
            break;
        }
        let mut batch: [Option<IShellItem>; 32] = std::array::from_fn(|_| None);
        let mut fetched = 0u32;
        if unsafe { enum_items.Next(&mut batch, Some(&mut fetched)) }.is_err() || fetched == 0 {
            break;
        }

        for slot in batch.into_iter().take(fetched as usize) {
            let Some(item) = slot else { continue };
            if let Some(app) = inspect_shell_app(&item) {
                if should_exclude_duplicate_owner(&app) {
                    continue;
                }
                let aumid_key = app.aumid.to_ascii_lowercase();
                let name_key = app.name.to_ascii_lowercase();
                if seen_aumids.insert(aumid_key) && seen_names.insert(name_key) {
                    out.push(app);
                }
            }
        }
    }

    out.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    out
}

fn inspect_shell_app(item: &IShellItem) -> Option<IndexedApp> {
    let name = unsafe { item.GetDisplayName(SIGDN_NORMALDISPLAY) }
        .ok()
        .and_then(|p| CoTaskWideGuard(p).into_string())?;

    let item2 = item.cast::<IShellItem2>().ok();

    // Primary identifier: `PKEY_AppUserModel_ID`; fallback to desktop parsing name.
    let aumid = item2
        .as_ref()
        .and_then(|i2| unsafe { i2.GetString(&PKEY_APPUSERMODEL_ID) }.ok())
        .and_then(|p| CoTaskWideGuard(p).into_string())
        .or_else(|| {
            unsafe { item.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING) }
                .ok()
                .and_then(|p| CoTaskWideGuard(p).into_string())
        })?;

    // Optional filesystem target path for Win32 desktop applications.
    let target_path = item2
        .as_ref()
        .and_then(|i2| unsafe { i2.GetString(&PKEY_LINK_TARGET_PATH) }.ok())
        .and_then(|p| CoTaskWideGuard(p).into_string())
        .or_else(|| {
            unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) }
                .ok()
                .and_then(|p| CoTaskWideGuard(p).into_string())
        })
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty());

    let is_uwp = aumid.contains('!') && target_path.as_deref().is_none_or(|p| !p.exists());
    let search_keywords = build_app_keywords(&name, &aumid, target_path.as_deref());

    Some(IndexedApp {
        id: format!("app:{}", aumid.to_ascii_lowercase()),
        name,
        aumid,
        target_path,
        is_uwp,
        search_keywords,
    })
}

/// Excludes system items strictly owned by `CommandsPlugin` or `SettingsSearchPlugin`
/// so root search never displays duplicate Task Manager / QuickPalette entries.
fn should_exclude_duplicate_owner(app: &IndexedApp) -> bool {
    let lower_name = app.name.trim().to_ascii_lowercase();
    let lower_aumid = app.aumid.to_ascii_lowercase();
    if lower_name == "task manager" || lower_aumid.ends_with("taskmgr.exe") {
        return true;
    }
    if let Some(p) = app.target_path.as_deref()
        && p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("taskmgr.exe") || n.eq_ignore_ascii_case("quickpalette.exe"))
    {
        return true;
    }
    false
}

fn build_app_keywords(name: &str, aumid: &str, target: Option<&Path>) -> Vec<String> {
    let mut kws = Vec::new();

    // Add initialism acronym for multi-word names (e.g. "Visual Studio Code" -> "vsc").
    let acronym: String = name
        .split(|c: char| !c.is_alphanumeric())
        .filter_map(|w| w.chars().next())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if acronym.len() >= 2 {
        kws.push(acronym);
    }

    if let Some(stem) = target.and_then(|p| p.file_stem()).and_then(|s| s.to_str()) {
        let lower = stem.to_ascii_lowercase();
        if !lower.is_empty() && lower != name.to_ascii_lowercase() {
            kws.push(lower);
        }
    }

    // Add common shorthand aliases for popular developer & productivity apps.
    let ln = name.to_ascii_lowercase();
    let la = aumid.to_ascii_lowercase();
    if ln.contains("visual studio code") || la.contains("vscode") {
        kws.extend(["code".into(), "vscode".into(), "editor".into()]);
    } else if ln.contains("windows terminal") {
        kws.extend(["wt".into(), "terminal".into(), "shell".into()]);
    } else if ln.contains("command prompt") {
        kws.extend(["cmd".into(), "terminal".into()]);
    } else if ln.contains("powershell") {
        kws.extend(["pwsh".into(), "ps".into(), "shell".into()]);
    } else if ln.contains("microsoft edge") {
        kws.extend(["browser".into(), "edge".into()]);
    } else if ln.contains("google chrome") {
        kws.extend(["browser".into(), "chrome".into()]);
    }

    kws
}

fn compute_ghost_suffix(query: &str, title: &str) -> Option<String> {
    if query.is_empty() || title.len() <= query.len() {
        return None;
    }
    let q_chars: Vec<char> = query.chars().collect();
    let t_chars: Vec<char> = title.chars().collect();
    if t_chars.len() <= q_chars.len() {
        return None;
    }
    for (qc, tc) in q_chars.iter().zip(t_chars.iter()) {
        if !qc.eq_ignore_ascii_case(tc) {
            return None;
        }
    }
    let suffix: String = t_chars[q_chars.len()..].iter().collect();
    (!suffix.is_empty()).then_some(suffix)
}

fn sleep_interruptible(total_ms: u64, shutdown: &AtomicBool) -> bool {
    if total_ms == 0 {
        return !shutdown.load(Ordering::Acquire);
    }
    let mut elapsed = 0u64;
    while elapsed < total_ms {
        if shutdown.load(Ordering::Acquire) {
            return false;
        }
        let step = (total_ms - elapsed).min(50);
        thread::sleep(Duration::from_millis(step));
        elapsed += step;
    }
    !shutdown.load(Ordering::Acquire)
}
