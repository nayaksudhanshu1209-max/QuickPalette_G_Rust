use std::collections::{HashMap, HashSet};

use crate::config::{AppConfig, SearchBucket};

use super::types::{ResultKind, SearchResult};

/// Curated domain synonym groups so users find Windows items using everyday vocabulary
/// (e.g. "wifi" -> "network", "sound" -> "audio", "uninstall" -> "apps", "calc" -> "calculator").
const SYNONYM_GROUPS: &[&[&str]] = &[
    &["wifi", "wi-fi", "wireless", "wlan", "internet", "network", "ethernet", "lan"],
    &["sound", "audio", "volume", "speaker", "speakers", "mic", "microphone", "headset"],
    &["display", "monitor", "screen", "resolution", "brightness", "refresh", "hdr", "night light"],
    &["bluetooth", "bt", "pair", "pairing", "earbuds", "headphones"],
    &["battery", "power", "energy", "charging", "sleep", "hibernate", "suspend"],
    &["wallpaper", "background", "theme", "dark", "light", "appearance", "personalize", "colors"],
    &["uninstall", "remove", "programs", "apps", "applications", "features", "software"],
    &["update", "updates", "upgrade", "patch", "windows update"],
    &["privacy", "security", "defender", "antivirus", "firewall", "virus", "protection"],
    &["storage", "disk", "drive", "drives", "space", "cleanup", "partition", "volumes"],
    &["mouse", "touchpad", "trackpad", "cursor", "pointer"],
    &["keyboard", "typing", "language", "ime", "layout", "autocorrect"],
    &["printer", "printers", "scanner", "scanners", "print"],
    &["camera", "webcam", "video"],
    &["time", "date", "clock", "timezone", "region"],
    &["account", "accounts", "user", "users", "password", "pin", "hello", "signin", "login"],
    &["startup", "autostart", "boot", "msconfig"],
    &["taskbar", "start", "tray", "autohide", "auto-hide"],
    &["restart", "reboot"],
    &["shutdown", "shut down", "power off", "turn off"],
    &["sign out", "signout", "logout", "log out", "logoff"],
    &["lock", "lock screen", "lock pc"],
    &["env", "environment", "path", "variables", "sysdm"],
    &["registry", "regedit"],
    &["services", "daemon", "daemons"],
    &["devices", "device manager", "drivers", "hardware", "devmgmt"],
    &["clipboard", "clip", "paste", "history"],
    &["calc", "calculator", "math"],
    &["terminal", "cmd", "powershell", "console", "shell", "prompt"],
    &["explorer", "files", "folders", "file manager"],
    &["proxy", "vpn", "dns", "hotspot", "airplane"],
    &["accessibility", "narrator", "magnifier", "captions", "contrast"],
    &["gaming", "game", "xbox", "captures"],
];

/// Computes fuzzy match score between `query` and `candidate` (`0` = no match).
///
/// Scoring tiers (spec Section 4):
/// - Exact match: `1000`
/// - Prefix match: `820 - len_penalty`
/// - Word-boundary substring: `550+`
/// - Interior substring: `420+`
/// - Ordered subsequence: `240..410`
/// - Typo-tolerant word match via Damerau-Levenshtein (distance <= 2): `150..380`
pub fn fuzzy_score(query: &str, candidate: &str) -> i32 {
    let q = query.trim().to_ascii_lowercase();
    let c = candidate.trim().to_ascii_lowercase();
    if q.is_empty() || c.is_empty() {
        return 0;
    }

    // 1. Exact match.
    if q == c {
        return 1000;
    }

    // 2. Prefix match (`820 - len`, clamped safely above word-boundary tier).
    if c.starts_with(&q) {
        let excess = c.len().saturating_sub(q.len()).min(180) as i32;
        return (820 - excess).max(640);
    }

    // 3. Word-boundary substring vs interior substring.
    if let Some(pos) = c.find(&q) {
        let at_boundary = pos == 0 || is_sep(c.as_bytes()[pos - 1]);
        let excess = c.len().saturating_sub(q.len()).min(120) as i32;
        if at_boundary {
            let early_bonus = (40 - (pos as i32).min(40)).max(0);
            return (550 + early_bonus - (excess / 3)).max(550);
        }
        return (430 - (pos as i32).min(60) - (excess / 4)).max(340);
    }

    // 4. Multi-token query: every query word must match some candidate token or substring.
    let q_words: Vec<&str> = split_words(&q);
    let c_words: Vec<&str> = split_words(&c);
    if q_words.len() > 1 && !c_words.is_empty() {
        let mut total = 0i32;
        let mut all_matched = true;
        for qw in &q_words {
            let best_word = best_word_match(qw, &c_words, &c);
            if best_word <= 0 {
                all_matched = false;
                break;
            }
            total += best_word;
        }
        if all_matched {
            let avg = total / (q_words.len() as i32);
            return avg.clamp(220, 790);
        }
    }

    // 5. Ordered character subsequence (great for acronyms like "vsc" -> "Visual Studio Code").
    if let Some(sub_score) = subsequence_score(&q, &c) {
        return sub_score;
    }

    // 6. Single-word typo-tolerant Damerau-Levenshtein (distance <= 2).
    if q_words.len() == 1 && q.len() >= 3 {
        let mut best_typo = 0i32;
        for cw in &c_words {
            let score = typo_word_score(&q, cw);
            if score > best_typo {
                best_typo = score;
            }
        }
        let whole_typo = typo_word_score(&q, &c);
        best_typo = best_typo.max(whole_typo);
        if best_typo > 0 {
            return best_typo;
        }
    }

    0
}

/// Evaluates `fuzzy_score` against `primary`, `secondary` text, `keywords`, and expanded synonyms.
pub fn match_with_synonyms(
    query: &str,
    primary: &str,
    secondary: &str,
    keywords: &[&str],
) -> i32 {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return 0;
    }

    let mut best = fuzzy_score(&q, primary);
    if best >= 900 {
        return best;
    }

    if !secondary.is_empty() {
        let sec = (fuzzy_score(&q, secondary) * 82) / 100;
        best = best.max(sec);
    }

    for &kw in keywords {
        if !kw.is_empty() {
            let ks = (fuzzy_score(&q, kw) * 90) / 100;
            best = best.max(ks);
        }
    }

    // Expand synonyms when direct match is absent or weak (< 520).
    if best < 520 {
        let syns = expand_query_synonyms(&q);
        for syn in syns {
            let p_syn = (fuzzy_score(syn, primary) * 78) / 100;
            best = best.max(p_syn);
            if !secondary.is_empty() {
                let s_syn = (fuzzy_score(syn, secondary) * 68) / 100;
                best = best.max(s_syn);
            }
            for &kw in keywords {
                let k_syn = (fuzzy_score(syn, kw) * 76) / 100;
                best = best.max(k_syn);
            }
        }
    }

    best
}

/// Applies frecency boost, canonical deduplication, Calculator #1 pinning, and the 2-pass
/// root search category quota engine (`[suggestion_limits]`) returning at most `cfg.max_results`.
pub fn rank_and_quota_root_results(
    mut candidates: Vec<SearchResult>,
    query: &str,
    cfg: &AppConfig,
) -> Vec<SearchResult> {
    let max_total = cfg.max_results.clamp(3, 15) as usize;
    if candidates.is_empty() {
        return Vec::new();
    }

    // 1. Filter hidden items, attach frecency boost, and deduplicate by canonical ID & target.
    let mut best_by_id: HashMap<String, SearchResult> = HashMap::with_capacity(candidates.len());
    for mut item in candidates.drain(..) {
        if cfg.is_hidden(&item.id) {
            continue;
        }
        if item.kind != ResultKind::Calculator {
            item.score = item
                .score
                .saturating_add(cfg.frecency_boost(&item.id, query));
        }

        let canon_id = item.canonical_dedup_key();
        match best_by_id.get(&canon_id) {
            Some(existing) if existing.score >= item.score => {}
            _ => {
                best_by_id.insert(canon_id, item);
            }
        }
    }

    // Secondary dedup on normalized launch target so two plugins never emit the same action.
    let mut seen_targets: HashSet<String> = HashSet::with_capacity(best_by_id.len());
    let mut all_items: Vec<SearchResult> = best_by_id.into_values().collect();
    all_items.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.title.cmp(&b.title)));

    let mut deduped = Vec::with_capacity(all_items.len());
    for item in all_items {
        if let Some(tkey) = item.target_dedup_key()
            && !seen_targets.insert(tkey)
        {
            continue;
        }
        deduped.push(item);
    }

    // 2. Pin Calculator result at slot #1 regardless of bucket caps.
    let mut final_list: Vec<SearchResult> = Vec::with_capacity(max_total);
    let mut buckets: HashMap<SearchBucket, Vec<SearchResult>> = HashMap::with_capacity(5);
    for b in SearchBucket::DEFAULT_ORDER {
        buckets.insert(b, Vec::new());
    }

    for item in deduped {
        if item.kind == ResultKind::Calculator && final_list.is_empty() {
            final_list.push(item);
        } else {
            let b = item.bucket;
            if let Some(vec) = buckets.get_mut(&b) {
                vec.push(item);
            }
        }
    }

    // Sort each bucket highest-score first.
    for vec in buckets.values_mut() {
        vec.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.title.cmp(&b.title)));
    }

    let limits = &cfg.suggestion_limits;
    let mut taken_per_bucket: HashMap<SearchBucket, usize> = HashMap::with_capacity(5);

    // 3. Pass 1: Walk buckets in user's drag-and-drop precedence order, taking up to each cap.
    // A cap of `0` completely disables that bucket in root search.
    for &bucket in &limits.order {
        if final_list.len() >= max_total {
            break;
        }
        let cap = limits.cap_for(bucket) as usize;
        if cap == 0 {
            continue;
        }
        if let Some(items) = buckets.get(&bucket) {
            let room = max_total - final_list.len();
            let take_n = cap.min(items.len()).min(room);
            for item in items.iter().take(take_n) {
                final_list.push(item.clone());
            }
            taken_per_bucket.insert(bucket, take_n);
        }
    }

    // 4. Pass 2 (Dynamic Refill): Fill remaining empty slots up to `max_results` from non-zero
    // buckets in the same precedence order (`0`-cap buckets never refill).
    if final_list.len() < max_total {
        for &bucket in &limits.order {
            if final_list.len() >= max_total {
                break;
            }
            if limits.cap_for(bucket) == 0 {
                continue;
            }
            let already = *taken_per_bucket.get(&bucket).unwrap_or(&0);
            if let Some(items) = buckets.get(&bucket)
                && already < items.len()
            {
                let room = max_total - final_list.len();
                let extra = (items.len() - already).min(room);
                for item in items.iter().skip(already).take(extra) {
                    final_list.push(item.clone());
                }
            }
        }
    }

    // Keep Calculator pinned at #1; within remaining results preserve score ordering if Flat,
    // or bucket precedence if Categorized.
    if cfg.list_mode == crate::config::ListMode::Flat {
        let start = usize::from(
            final_list
                .first()
                .is_some_and(|r| r.kind == ResultKind::Calculator),
        );
        final_list[start..].sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.title.cmp(&b.title)));
    }

    final_list
}

fn is_sep(b: u8) -> bool {
    matches!(b, b' ' | b'-' | b'_' | b'.' | b'/' | b'\\' | b':' | b'(' | b')')
}

fn split_words(s: &str) -> Vec<&str> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect()
}

fn best_word_match(qw: &str, c_words: &[&str], full_c: &str) -> i32 {
    let mut best = 0i32;
    for &cw in c_words {
        if cw == qw {
            return 880;
        }
        if cw.starts_with(qw) {
            best = best.max(720 - (cw.len().saturating_sub(qw.len()).min(80) as i32));
        } else if cw.contains(qw) {
            best = best.max(520);
        } else if qw.len() >= 3 {
            best = best.max(typo_word_score(qw, cw));
        }
    }
    if best == 0 && full_c.contains(qw) {
        best = 420;
    }
    best
}

fn subsequence_score(q: &str, c: &str) -> Option<i32> {
    let qb = q.as_bytes();
    let cb = c.as_bytes();
    if qb.len() < 2 || qb.len() > cb.len() {
        return None;
    }

    let mut qi = 0usize;
    let mut consecutive = 0i32;
    let mut boundary_hits = 0i32;
    let mut last_match: Option<usize> = None;

    for (ci, &ch) in cb.iter().enumerate() {
        if ch == qb[qi] {
            if ci == 0 || is_sep(cb[ci - 1]) {
                boundary_hits += 1;
            }
            if let Some(prev) = last_match
                && ci == prev + 1
            {
                consecutive += 1;
            }
            last_match = Some(ci);
            qi += 1;
            if qi == qb.len() {
                let density = ((qb.len() * 100) / cb.len().max(1)) as i32;
                let score = 230 + boundary_hits * 28 + consecutive * 16 + (density / 2);
                return Some(score.clamp(240, 415));
            }
        }
    }
    None
}

/// Optimal String Alignment (restricted Damerau-Levenshtein) distance with early exit > 2.
pub fn damerau_levenshtein_bounded(a: &str, b: &str, max_dist: usize) -> Option<usize> {
    let av: Vec<char> = a.chars().collect();
    let bv: Vec<char> = b.chars().collect();
    let (m, n) = (av.len(), bv.len());
    if m.abs_diff(n) > max_dist {
        return None;
    }
    if m == 0 {
        return Some(n);
    }
    if n == 0 {
        return Some(m);
    }

    let mut prev2 = vec![0usize; n + 1];
    let mut prev1: Vec<usize> = (0..=n).collect();
    let mut curr = vec![0usize; n + 1];

    for i in 1..=m {
        curr[0] = i;
        let mut row_min = i;
        for j in 1..=n {
            let cost = usize::from(av[i - 1] != bv[j - 1]);
            let mut val = (prev1[j] + 1).min(curr[j - 1] + 1).min(prev1[j - 1] + cost);
            if i > 1 && j > 1 && av[i - 1] == bv[j - 2] && av[i - 2] == bv[j - 1] {
                val = val.min(prev2[j - 2] + 1);
            }
            curr[j] = val;
            row_min = row_min.min(val);
        }
        if row_min > max_dist {
            return None;
        }
        std::mem::swap(&mut prev2, &mut prev1);
        std::mem::swap(&mut prev1, &mut curr);
    }

    let dist = prev1[n];
    (dist <= max_dist).then_some(dist)
}

fn typo_word_score(qw: &str, cw: &str) -> i32 {
    if qw.len() < 3 || cw.len() < 3 {
        return 0;
    }
    // Compare against full word and prefix of same length for prefix-with-typo matching.
    let max_d = if qw.len() <= 4 { 1 } else { 2 };
    let mut best_dist = damerau_levenshtein_bounded(qw, cw, max_d);

    if cw.len() > qw.len() + 1 {
        let prefix: String = cw.chars().take(qw.chars().count()).collect();
        if let Some(d) = damerau_levenshtein_bounded(qw, &prefix, 1) {
            best_dist = Some(best_dist.map_or(d, |cur| cur.min(d)));
        }
    }

    match best_dist {
        Some(0) => 420,
        Some(1) => 330,
        Some(2) => 220,
        _ => 0,
    }
}

fn expand_query_synonyms(q: &str) -> Vec<&'static str> {
    let mut out = Vec::new();
    let q_words = split_words(q);
    for group in SYNONYM_GROUPS {
        let hit = group
            .iter()
            .any(|&term| term == q || q_words.iter().any(|&w| w == term));
        if hit {
            for &term in *group {
                if term != q && !out.contains(&term) {
                    out.push(term);
                }
            }
        }
    }
    out
}
