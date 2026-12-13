use crate::config::{BangEntry, SearchBucket, UrlHabitEntry, now_epoch_secs};
use crate::win_utils::shell_open;

use super::scoring::fuzzy_score;
use super::types::{
    AppContext, ExecOutcome, IconHint, Plugin, ResultAction, ResultKind, SearchResult,
    url_encode_query,
};

/// Top-level domains recognized for bare direct URL launches (spec Section 5).
const DIRECT_URL_TLDS: &[&str] = &[
    "com", "org", "net", "in", "io", "dev", "edu", "gov", "ai", "co",
];

/// Single-owner plugin for custom web bangs, direct URL launches, and learned URL habits.
pub struct BangsPlugin;

impl BangsPlugin {
    pub fn new() -> Self {
        Self
    }

    /// Queries a specific active bang chip (`<trigger> + Space`).
    /// Empty queries launch the bang's homepage; non-empty queries fill `{query}`.
    pub fn query_for_bang(&self, trigger: &str, ctx: &AppContext<'_>) -> Vec<SearchResult> {
        let Some(bang) = find_bang(&ctx.config.bangs, trigger) else {
            return Vec::new();
        };

        let q = ctx.trimmed_query;
        if q.is_empty() {
            return vec![build_bang_homepage_result(bang, 980)];
        }

        let search_url = format_bang_url(bang, q);
        vec![
            SearchResult {
                id: format!("bang:search:{}", bang.trigger.to_ascii_lowercase()),
                title: format!("Search {} for \"{q}\"", bang.name),
                subtitle: search_url.clone(),
                badge: format!("!{}", bang.trigger),
                category: "Web".to_string(),
                bucket: SearchBucket::Other,
                kind: ResultKind::WebBang,
                icon: IconHint::Generic("globe"),
                score: 990,
                pinned: false,
                ghost_completion: None,
                action: ResultAction::OpenUrl {
                    url: search_url,
                    habit_key: None,
                },
            },
            build_bang_homepage_result(bang, 420),
        ]
    }
}

impl Default for BangsPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for BangsPlugin {
    fn id(&self) -> &'static str {
        "bangs"
    }

    fn query_root(&self, ctx: &AppContext<'_>) -> Vec<SearchResult> {
        let q = ctx.trimmed_query;
        if q.is_empty() {
            return Vec::new();
        }

        let mut out = Vec::new();

        // 1. Direct URL detection (`http(s)://...`, `localhost:port`, or bare domain + path).
        if let Some((normalized_url, host_key)) = detect_direct_url(q) {
            out.push(SearchResult {
                id: format!("url:direct:{host_key}"),
                title: format!("Open {normalized_url}"),
                subtitle: "Launch directly in default browser".to_string(),
                badge: "URL".to_string(),
                category: "Web".to_string(),
                bucket: SearchBucket::Other,
                kind: ResultKind::DirectUrl,
                icon: IconHint::Generic("globe"),
                score: 970,
                pinned: false,
                ghost_completion: None,
                action: ResultAction::OpenUrl {
                    url: normalized_url,
                    habit_key: Some(host_key),
                },
            });
        }

        // 2. Inline `!bang <query>` shortcut directly in root search (e.g. `!yt lo-fi`).
        if let Some(rest) = q.strip_prefix('!')
            && let Some((trig, tail)) = split_first_token(rest)
            && let Some(bang) = find_bang(&ctx.config.bangs, trig)
        {
            if tail.is_empty() {
                out.push(build_bang_homepage_result(bang, 940));
            } else {
                let url = format_bang_url(bang, tail);
                out.push(SearchResult {
                    id: format!("bang:inline:{}", bang.trigger.to_ascii_lowercase()),
                    title: format!("Search {} for \"{tail}\"", bang.name),
                    subtitle: url.clone(),
                    badge: format!("!{}", bang.trigger),
                    category: "Web".to_string(),
                    bucket: SearchBucket::Other,
                    kind: ResultKind::WebBang,
                    icon: IconHint::Generic("globe"),
                    score: 960,
                    pinned: false,
                    ghost_completion: None,
                    action: ResultAction::OpenUrl {
                        url,
                        habit_key: None,
                    },
                });
            }
            return out;
        }

        // 3. Learned URL habits (`[habits]` in `config.toml`, max 200 entries).
        if ctx.config.suggestion_limits.limit_other > 0 {
            let now = now_epoch_secs();
            for (habit_key, entry) in &ctx.config.habits {
                let id = format!("url:habit:{habit_key}");
                if ctx.config.is_hidden(&id) {
                    continue;
                }
                let score = score_url_habit(q, habit_key, entry, now);
                if score > 0 {
                    let display_host = strip_scheme(&entry.url);
                    let ghost = prefix_ghost_suffix(q, habit_key)
                        .or_else(|| prefix_ghost_suffix(q, display_host));
                    out.push(SearchResult {
                        id,
                        title: display_host.to_string(),
                        subtitle: format!("{}  •  Visited {}x", entry.url, entry.count),
                        badge: "Habit".to_string(),
                        category: "Web".to_string(),
                        bucket: SearchBucket::Other,
                        kind: ResultKind::DirectUrl,
                        icon: IconHint::Generic("globe"),
                        score,
                        pinned: false,
                        ghost_completion: ghost,
                        action: ResultAction::OpenUrl {
                            url: entry.url.clone(),
                            habit_key: Some(habit_key.clone()),
                        },
                    });
                }
            }

            // 4. Match configured bang names/triggers when typing a single word (e.g. "youtube").
            if !q.contains(' ') {
                for bang in &ctx.config.bangs {
                    let id = format!("bang:chip:{}", bang.trigger.to_ascii_lowercase());
                    if ctx.config.is_hidden(&id) {
                        continue;
                    }
                    let name_score = fuzzy_score(q, &bang.name);
                    let trig_score = if bang.trigger.eq_ignore_ascii_case(q) {
                        780
                    } else {
                        0
                    };
                    let best = name_score.max(trig_score);
                    if best >= 520 {
                        out.push(SearchResult {
                            id,
                            title: format!("{} ({} + Space)", bang.name, bang.trigger),
                            subtitle: format!("Open {} or press Space to search", bang.homepage),
                            badge: "Bang".to_string(),
                            category: "Web".to_string(),
                            bucket: SearchBucket::Other,
                            kind: ResultKind::WebBang,
                            icon: IconHint::Generic("globe"),
                            score: (best - 40).max(400),
                            pinned: false,
                            ghost_completion: None,
                            action: ResultAction::OpenUrl {
                                url: bang.homepage.clone(),
                                habit_key: None,
                            },
                        });
                    }
                }
            }
        }

        out.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.title.cmp(&b.title)));
        out
    }

    fn query_chip(&self, trigger: &str, ctx: &AppContext<'_>) -> Vec<SearchResult> {
        self.query_for_bang(trigger, ctx)
    }

    fn execute(&self, result: &SearchResult, _ctx: &AppContext<'_>) -> Result<ExecOutcome, String> {
        // Note: `habit_key` persistence is performed by `PluginRegistry`/`PaletteWindow`
        // right after `execute()` returns so we never upgrade a read lock to a write lock.
        match &result.action {
            ResultAction::OpenUrl { url, .. } => {
                shell_open(url, None, None, false)?;
                Ok(ExecOutcome::HideAndReset)
            }
            ResultAction::ShellOpen {
                target,
                args,
                work_dir,
                run_as_admin,
            } => {
                shell_open(target, args.as_deref(), work_dir.as_deref(), *run_as_admin)?;
                Ok(ExecOutcome::HideAndReset)
            }
            _ => Err("invalid action for BangsPlugin".to_string()),
        }
    }
}

fn find_bang<'a>(bangs: &'a [BangEntry], trigger: &str) -> Option<&'a BangEntry> {
    bangs
        .iter()
        .find(|b| b.trigger.eq_ignore_ascii_case(trigger.trim()))
}

fn format_bang_url(bang: &BangEntry, query: &str) -> String {
    let encoded = url_encode_query(query.trim());
    if bang.url_template.contains("{query}") {
        bang.url_template.replace("{query}", &encoded)
    } else if bang.url_template.contains("%s") {
        bang.url_template.replace("%s", &encoded)
    } else {
        format!("{}{encoded}", bang.url_template)
    }
}

fn build_bang_homepage_result(bang: &BangEntry, score: i32) -> SearchResult {
    SearchResult {
        id: format!("bang:home:{}", bang.trigger.to_ascii_lowercase()),
        title: format!("Open {}", bang.name),
        subtitle: bang.homepage.clone(),
        badge: format!("!{}", bang.trigger),
        category: "Web".to_string(),
        bucket: SearchBucket::Other,
        kind: ResultKind::WebBang,
        icon: IconHint::Generic("globe"),
        score,
        pinned: false,
        ghost_completion: None,
        action: ResultAction::OpenUrl {
            url: bang.homepage.clone(),
            habit_key: None,
        },
    }
}

/// Detects explicit `http(s)://` URLs, `localhost:<port>`, and bare domains ending in
/// `.com/.org/.net/.in/.io/.dev/.edu/.gov/.ai/.co`, returning `(normalized_url, habit_key)`.
pub fn detect_direct_url(input: &str) -> Option<(String, String)> {
    let raw = input.trim();
    if raw.is_empty() || raw.contains(char::is_whitespace) {
        return None;
    }

    let lower = raw.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        let rest = strip_scheme(raw);
        let host = extract_host(rest);
        if is_valid_host(host) {
            let habit_key = canonical_habit_key(host);
            return Some((raw.to_string(), habit_key));
        }
        return None;
    }

    // Bare `localhost:port` or `127.0.0.1:port`.
    if lower.starts_with("localhost:")
        || lower == "localhost"
        || lower.starts_with("127.0.0.1:")
    {
        let host = extract_host(raw);
        if is_valid_host(host) {
            return Some((format!("http://{raw}"), host.to_ascii_lowercase()));
        }
        return None;
    }

    // Bare domain with recognized TLD (e.g. `github.com`, `docs.rs`? No — spec TLD list).
    let host_port = raw.split(['/', '?', '#']).next().unwrap_or(raw);
    let host_only = host_port.split(':').next().unwrap_or(host_port);
    if !is_valid_host(host_only) {
        return None;
    }

    let tld = host_only.rsplit('.').next()?.to_ascii_lowercase();
    let label_count = host_only.split('.').count();
    if label_count < 2 || !DIRECT_URL_TLDS.contains(&tld.as_str()) {
        return None;
    }

    // Ensure optional port is numeric.
    if let Some((_, port)) = host_port.split_once(':')
        && (port.is_empty() || !port.chars().all(|c| c.is_ascii_digit()))
    {
        return None;
    }

    let normalized = format!("https://{raw}");
    let habit_key = canonical_habit_key(host_only);
    Some((normalized, habit_key))
}

fn is_valid_host(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 || host.starts_with('.') || host.ends_with('.') {
        return false;
    }
    if host.contains("..") {
        return false;
    }
    host.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':'))
}

fn extract_host(without_scheme: &str) -> &str {
    let authority = without_scheme.split(['/', '?', '#']).next().unwrap_or(without_scheme);
    authority.rsplit('@').next().unwrap_or(authority)
}

fn strip_scheme(url: &str) -> &str {
    url.strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url)
}

fn canonical_habit_key(host: &str) -> String {
    let lower = host.to_ascii_lowercase();
    lower.strip_prefix("www.").unwrap_or(&lower).to_string()
}

fn score_url_habit(query: &str, habit_key: &str, entry: &UrlHabitEntry, now: u64) -> i32 {
    let url_no_scheme = strip_scheme(&entry.url);
    let key_score = fuzzy_score(query, habit_key);
    let url_score = (fuzzy_score(query, url_no_scheme) * 90) / 100;
    let base = key_score.max(url_score);
    if base < 320 {
        return 0;
    }

    let age = now.saturating_sub(entry.last_used_epoch);
    let recency_bonus = match age {
        0..=3_600 => 45,
        3_601..=86_400 => 30,
        86_401..=604_800 => 15,
        _ => 5,
    };
    let freq_bonus = (entry.count.min(25) as i32) * 4;
    (base + recency_bonus + freq_bonus).min(960)
}

fn split_first_token(s: &str) -> Option<(&str, &str)> {
    let trimmed = s.trim_start();
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.find(char::is_whitespace) {
        Some(idx) => Some((&trimmed[..idx], trimmed[idx..].trim())),
        None => Some((trimmed, "")),
    }
}

fn prefix_ghost_suffix(prefix: &str, candidate: &str) -> Option<String> {
    if prefix.is_empty() {
        return None;
    }
    let p_chars: Vec<char> = prefix.chars().collect();
    let c_chars: Vec<char> = candidate.chars().collect();
    if c_chars.len() <= p_chars.len()
        || !p_chars
            .iter()
            .zip(c_chars.iter())
            .all(|(a, b)| a.eq_ignore_ascii_case(b))
    {
        return None;
    }
    let rest: String = c_chars[p_chars.len()..].iter().collect();
    (!rest.is_empty()).then_some(rest)
}
