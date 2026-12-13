use std::collections::{HashSet, VecDeque};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use parking_lot::RwLock;
use windows::Win32::Foundation::{HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM, WPARAM};
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_ATTRIBUTE_SYSTEM, FIND_FIRST_EX_LARGE_FETCH, FindClose, FindExInfoBasic,
    FindExSearchNameMatch, FindFirstFileExW, FindNextFileW, WIN32_FIND_DATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{IsWindow, PostMessageW};
use windows::core::PCWSTR;

use crate::config::{AppConfig, SearchBucket};
use crate::hooks::wm;
use crate::win_utils::{expand_env_vars, from_wide_null, shell_open, to_wide_null};

use super::scoring::fuzzy_score;
use super::types::{
    AppContext, ExecOutcome, IconHint, Plugin, ResultAction, ResultKind, SearchResult,
};

/// Startup delay before initial background `FindFirstFileExW` scan (spec Section 5).
const INITIAL_SCAN_DELAY_MS: u64 = 3_500;
const MAX_SCAN_DEPTH: usize = 6;
const MAX_INDEXED_ITEMS: usize = 15_000;
const MAX_DIRECT_CHILDREN: usize = 40;

const SKIP_DIRS: &[&str] = &[
    "node_modules", ".git", ".svn", ".hg", "__pycache__", "$recycle.bin",
    "system volume information",
];

/// Single indexed file or directory discovered in the user's configured folders.
#[derive(Debug, Clone)]
pub struct IndexedFile {
    pub id: String,
    pub name: String,
    pub path: PathBuf,
    pub parent_display: String,
    pub ext: String,
    pub is_dir: bool,
}

/// RAII wrapper guaranteeing `FindClose` on every `FindFirstFileExW` handle.
struct FindHandleGuard(HANDLE);

impl Drop for FindHandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: Handle was returned by a successful `FindFirstFileExW` call.
            let _ = unsafe { FindClose(self.0) };
            self.0 = INVALID_HANDLE_VALUE;
        }
    }
}

/// Single-owner direct-path handler and background `FindFirstFileExW` file scanner.
pub struct FilesPlugin {
    entries: Arc<RwLock<Vec<IndexedFile>>>,
    shutdown_flag: Arc<AtomicBool>,
    scan_gen: Arc<AtomicU64>,
    notify_hwnd: usize,
}

impl FilesPlugin {
    pub fn new(
        initial_folders: Vec<String>,
        shutdown_flag: Arc<AtomicBool>,
        notify_hwnd: HWND,
    ) -> Self {
        let plugin = Self {
            entries: Arc::new(RwLock::new(Vec::new())),
            shutdown_flag,
            scan_gen: Arc::new(AtomicU64::new(0)),
            notify_hwnd: notify_hwnd.0 as usize,
        };
        plugin.spawn_scan(initial_folders, INITIAL_SCAN_DELAY_MS);
        plugin
    }

    pub fn trigger_reindex(&self, folders: Vec<String>) {
        self.spawn_scan(folders, 0);
    }

    /// Updates an in-memory entry immediately after an inline rename succeeds.
    pub fn update_renamed_path(&self, old_path: &Path, new_path: &Path) {
        let old_key = format!("file:{}", old_path.to_string_lossy().to_ascii_lowercase());
        let mut guard = self.entries.write();
        if let Some(entry) = guard.iter_mut().find(|e| e.id == old_key) {
            entry.id = format!("file:{}", new_path.to_string_lossy().to_ascii_lowercase());
            entry.name = new_path.file_name().and_then(|n| n.to_str()).unwrap_or_default().into();
            entry.ext = extract_ext(new_path, entry.is_dir);
            entry.path = new_path.to_path_buf();
        }
    }

    /// Removes an entry immediately after sending it to the Recycle Bin.
    pub fn remove_path(&self, path: &Path) {
        let key = format!("file:{}", path.to_string_lossy().to_ascii_lowercase());
        self.entries.write().retain(|e| e.id != key);
    }

    fn spawn_scan(&self, folders: Vec<String>, delay_ms: u64) {
        let entries_arc = Arc::clone(&self.entries);
        let shutdown = Arc::clone(&self.shutdown_flag);
        let gen_counter = Arc::clone(&self.scan_gen);
        let my_gen = gen_counter.fetch_add(1, Ordering::AcqRel) + 1;
        let hwnd_raw = self.notify_hwnd;

        let _ = thread::Builder::new()
            .name("qp-files-scanner".into())
            .spawn(move || {
                if !sleep_interruptible(delay_ms, &shutdown)
                    || gen_counter.load(Ordering::Acquire) != my_gen
                {
                    return;
                }
                let scanned = scan_configured_folders(&folders, &shutdown, &gen_counter, my_gen);
                if shutdown.load(Ordering::Acquire)
                    || gen_counter.load(Ordering::Acquire) != my_gen
                {
                    return;
                }
                *entries_arc.write() = scanned;
                if hwnd_raw != 0 {
                    let hwnd = HWND(hwnd_raw as *mut c_void);
                    unsafe {
                        if IsWindow(Some(hwnd)).as_bool() {
                            let _ = PostMessageW(Some(hwnd), wm::ICON_READY, WPARAM(0), LPARAM(0));
                        }
                    }
                }
            });
    }

    fn search_indexed(&self, ctx: &AppContext<'_>, allow_empty: bool) -> Vec<SearchResult> {
        let query = ctx.trimmed_query;
        let guard = self.entries.read();
        if guard.is_empty() {
            return Vec::new();
        }

        if query.is_empty() {
            if !allow_empty {
                return Vec::new();
            }
            let mut out: Vec<SearchResult> = guard
                .iter()
                .filter(|f| !ctx.config.is_hidden(&f.id))
                .take(80)
                .map(|f| build_file_result(f, 250 + ctx.config.frecency_boost(&f.id, ""), None))
                .collect();
            out.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.title.cmp(&b.title)));
            return out;
        }

        let mut scored = Vec::new();
        for item in guard.iter() {
            if ctx.config.is_hidden(&item.id) {
                continue;
            }
            let name_score = fuzzy_score(query, &item.name);
            let mut score = name_score;
            if score < 400 && query.len() >= 3 {
                score = score.max((fuzzy_score(query, &item.parent_display) * 60) / 100);
            }
            if score > 0 {
                if item.is_dir && name_score >= 550 {
                    score += 12;
                }
                scored.push(build_file_result(item, score, prefix_ghost_suffix(query, &item.name)));
            }
        }
        scored.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.title.cmp(&b.title)));
        scored.truncate(60);
        scored
    }
}

impl Plugin for FilesPlugin {
    fn id(&self) -> &'static str { "files" }
    fn handled_triggers(&self) -> &'static [&'static str] { &["f", "file"] }

    fn query_root(&self, ctx: &AppContext<'_>) -> Vec<SearchResult> {
        if ctx.trimmed_query.is_empty() {
            return Vec::new();
        }
        if looks_like_direct_path(ctx.trimmed_query) {
            let direct = query_direct_path(ctx.trimmed_query);
            if !direct.is_empty() {
                return direct;
            }
        }
        if ctx.config.suggestion_limits.limit_files == 0 {
            return Vec::new();
        }
        self.search_indexed(ctx, false)
    }

    fn query_chip(&self, _trigger: &str, ctx: &AppContext<'_>) -> Vec<SearchResult> {
        if !ctx.trimmed_query.is_empty() && looks_like_direct_path(ctx.trimmed_query) {
            let direct = query_direct_path(ctx.trimmed_query);
            if !direct.is_empty() {
                return direct;
            }
        }
        self.search_indexed(ctx, true)
    }

    fn execute(&self, result: &SearchResult, _ctx: &AppContext<'_>) -> Result<ExecOutcome, String> {
        let ResultAction::ShellOpen { target, args, work_dir, run_as_admin } = &result.action
        else {
            return Err("invalid action for FilesPlugin".to_string());
        };
        shell_open(target, args.as_deref(), work_dir.as_deref(), *run_as_admin)?;
        Ok(ExecOutcome::HideAndReset)
    }

    fn on_reload_config(&self, cfg: &AppConfig) {
        self.trigger_reindex(cfg.indexed_folders.clone());
    }
}

/// Returns `true` when `q` starts with a Windows drive path, UNC share, `~`, or `%ENV%` token.
pub fn looks_like_direct_path(q: &str) -> bool {
    let b = q.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        return b.len() == 2 || b[2] == b'\\' || b[2] == b'/';
    }
    q.starts_with("\\\\") || q.starts_with('~') || (q.starts_with('%') && q[1..].contains('%'))
}

/// Resolves direct paths, expands `%ENV%` / `~`, browses exact directories, and offers
/// partial-path autocomplete with inline ghost-text suffixes.
fn query_direct_path(raw: &str) -> Vec<SearchResult> {
    let normalized = expand_user_path(raw).replace('/', "\\");
    let path = PathBuf::from(&normalized);
    let ends_with_sep = normalized.ends_with('\\');
    let mut out = Vec::new();

    if path.exists() {
        let is_dir = path.is_dir();
        let entry = make_indexed_file(path.clone(), is_dir);
        let mut res = build_file_result(&entry, 990, None);
        res.badge = if is_dir { "Open Folder" } else { "Open File" }.into();
        out.push(res);

        if is_dir && ends_with_sep {
            for (name, is_child_dir) in list_immediate_children(&path, MAX_DIRECT_CHILDREN) {
                let child = make_indexed_file(path.join(&name), is_child_dir);
                let ghost = Some(if is_child_dir { format!("{name}\\") } else { name });
                out.push(build_file_result(&child, 900, ghost));
            }
        }
        return out;
    }

    let Some(idx) = normalized.rfind('\\') else {
        return Vec::new();
    };
    let (parent_str, partial) = (&normalized[..=idx], &normalized[idx + 1..]);
    let parent_path = PathBuf::from(parent_str);
    if !parent_path.is_dir() {
        return Vec::new();
    }

    let partial_lower = partial.to_ascii_lowercase();
    for (name, is_dir) in list_immediate_children(&parent_path, 256) {
        let score = if partial_lower.is_empty() {
            850
        } else {
            let nl = name.to_ascii_lowercase();
            if nl.starts_with(&partial_lower) {
                920 - (nl.len().saturating_sub(partial_lower.len()).min(80) as i32)
            } else {
                fuzzy_score(partial, &name)
            }
        };
        if score <= 0 {
            continue;
        }
        let child = make_indexed_file(parent_path.join(&name), is_dir);
        let ghost = prefix_ghost_suffix(partial, &name)
            .map(|s| if is_dir { format!("{s}\\") } else { s });
        out.push(build_file_result(&child, score, ghost));
    }

    out.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.title.cmp(&b.title)));
    out.truncate(MAX_DIRECT_CHILDREN);
    out
}

fn expand_user_path(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"');
    if (trimmed == "~" || trimmed.starts_with("~\\") || trimmed.starts_with("~/"))
        && let Ok(home) = std::env::var("USERPROFILE")
    {
        return format!("{home}{}", &trimmed[1..]);
    }
    expand_env_vars(trimmed)
}

/// Iteratively scans configured folders via `FindFirstFileExW` (`FindExInfoBasic` +
/// `FIND_FIRST_EX_LARGE_FETCH`), enforcing depth 6 and 15,000-item cap while skipping
/// hidden, system, and reparse-point entries.
fn scan_configured_folders(
    folders: &[String],
    shutdown: &AtomicBool,
    gen_counter: &AtomicU64,
    my_gen: u64,
) -> Vec<IndexedFile> {
    let mut results = Vec::with_capacity(2_048);
    let mut seen: HashSet<String> = HashSet::with_capacity(2_048);
    let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::new();

    for raw in folders {
        let root = PathBuf::from(expand_user_path(raw));
        if root.is_dir() {
            queue.push_back((root, 0));
        }
    }

    while let Some((dir, depth)) = queue.pop_front() {
        if results.len() >= MAX_INDEXED_ITEMS
            || shutdown.load(Ordering::Acquire)
            || gen_counter.load(Ordering::Acquire) != my_gen
        {
            break;
        }
        for (name, is_dir) in list_immediate_children(&dir, usize::MAX) {
            if results.len() >= MAX_INDEXED_ITEMS || shutdown.load(Ordering::Acquire) {
                break;
            }
            let full_path = dir.join(&name);
            if !seen.insert(full_path.to_string_lossy().to_ascii_lowercase()) {
                continue;
            }
            results.push(make_indexed_file(full_path.clone(), is_dir));
            if is_dir && depth + 1 < MAX_SCAN_DEPTH {
                let lower = name.to_ascii_lowercase();
                if !SKIP_DIRS.contains(&lower.as_str()) {
                    queue.push_back((full_path, depth + 1));
                }
            }
        }
    }
    results
}

/// Enumerates visible, non-system, non-reparse children of `dir` via `FindFirstFileExW`.
fn list_immediate_children(dir: &Path, limit: usize) -> Vec<(String, bool)> {
    let mut pattern = dir.to_string_lossy().into_owned();
    if !pattern.ends_with('\\') {
        pattern.push('\\');
    }
    pattern.push('*');

    let wide_pattern = to_wide_null(&pattern);
    let mut data = WIN32_FIND_DATAW::default();

    // SAFETY: `wide_pattern` is NUL-terminated UTF-16; `data` is valid writable output storage.
    let Ok(handle) = (unsafe {
        FindFirstFileExW(
            PCWSTR(wide_pattern.as_ptr()),
            FindExInfoBasic,
            (&mut data as *mut WIN32_FIND_DATAW).cast::<c_void>(),
            FindExSearchNameMatch,
            None,
            FIND_FIRST_EX_LARGE_FETCH,
        )
    }) else {
        return Vec::new();
    };
    if handle.is_invalid() || handle == INVALID_HANDLE_VALUE {
        return Vec::new();
    }
    let _guard = FindHandleGuard(handle);

    let skip_mask =
        FILE_ATTRIBUTE_HIDDEN.0 | FILE_ATTRIBUTE_SYSTEM.0 | FILE_ATTRIBUTE_REPARSE_POINT.0;
    let mut out = Vec::new();

    loop {
        if out.len() >= limit {
            break;
        }
        let attrs = data.dwFileAttributes;
        if (attrs & skip_mask) == 0 {
            let name = from_wide_null(&data.cFileName);
            if !name.is_empty() && name != "." && name != ".." {
                out.push((name, (attrs & FILE_ATTRIBUTE_DIRECTORY.0) != 0));
            }
        }
        if unsafe { FindNextFileW(handle, &mut data) }.is_err() {
            break;
        }
    }
    out
}

fn make_indexed_file(path: PathBuf, is_dir: bool) -> IndexedFile {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    let parent_display = path.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = extract_ext(&path, is_dir);
    let id = format!("file:{}", path.to_string_lossy().to_ascii_lowercase());
    IndexedFile { id, name, path, parent_display, ext, is_dir }
}

fn build_file_result(file: &IndexedFile, score: i32, ghost: Option<String>) -> SearchResult {
    let target = file.path.to_string_lossy().into_owned();
    let work_dir = (!file.is_dir && !file.parent_display.is_empty()).then(|| file.parent_display.clone());
    let icon = if file.is_dir {
        IconHint::Folder
    } else if !file.ext.is_empty() {
        IconHint::Extension(file.ext.clone())
    } else {
        IconHint::File(file.path.clone())
    };
    let badge = if file.is_dir {
        "Folder".into()
    } else if !file.ext.is_empty() {
        file.ext.to_ascii_uppercase()
    } else {
        "File".into()
    };

    SearchResult {
        id: file.id.clone(),
        title: file.name.clone(),
        subtitle: file.parent_display.clone(),
        badge,
        category: "Files".into(),
        bucket: SearchBucket::Files,
        kind: if file.is_dir { ResultKind::Folder } else { ResultKind::File },
        icon,
        score,
        pinned: false,
        ghost_completion: ghost,
        action: ResultAction::ShellOpen { target, args: None, work_dir, run_as_admin: false },
    }
}

fn extract_ext(path: &Path, is_dir: bool) -> String {
    if is_dir {
        return String::new();
    }
    path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).unwrap_or_default()
}

fn prefix_ghost_suffix(prefix: &str, candidate: &str) -> Option<String> {
    if prefix.is_empty() {
        return None;
    }
    let p_chars: Vec<char> = prefix.chars().collect();
    let c_chars: Vec<char> = candidate.chars().collect();
    if c_chars.len() <= p_chars.len()
        || !p_chars.iter().zip(c_chars.iter()).all(|(a, b)| a.eq_ignore_ascii_case(b))
    {
        return None;
    }
    let rest: String = c_chars[p_chars.len()..].iter().collect();
    (!rest.is_empty()).then_some(rest)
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
