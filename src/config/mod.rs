pub mod dpapi;
pub mod themes;
pub mod types;

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub use dpapi::{
    atomic_write_bytes, atomic_write_string, dpapi_decrypt, dpapi_encrypt, exe_dir, portable_path,
};
pub use themes::{ResolvedTheme, Rgba, THEME_PRESETS, ThemePreset, find_preset};
pub use types::*;

pub const MAX_FRECENCY_ENTRIES: usize = 400;
pub const MAX_URL_HABITS: usize = 200;

/// Complete persisted QuickPalette configuration (`config.toml` next to `QuickPalette.exe`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    // 1. General
    pub hotkey: String,
    pub open_with_win_key: bool,
    pub run_at_startup: bool,
    pub max_results: u32,
    pub smooth_animations: bool,
    pub animation_speed: u32,

    // 2. Appearance & Layout
    pub theme_preset: String,
    pub bg_hex: String,
    pub accent_hex: String,
    pub custom_text_hex: Option<String>,
    pub opacity: u8,
    pub corner_radius: u32,
    pub border_style: BorderStyle,
    pub selection_style: SelectionStyle,
    pub win_width: u32,
    pub row_height: u32,
    pub y_offset_percent: u32,
    pub font_family: String,
    pub font_size: u32,
    pub search_box_position: SearchBoxPosition,
    pub list_mode: ListMode,
    pub caret_style: CaretStyle,
    pub quick_dock: QuickDockConfig,

    // 3. Icons
    pub icons: IconConfig,

    // 4. Search & Rules
    pub suggestion_limits: SuggestionLimits,
    pub indexed_folders: Vec<String>,
    pub bangs: Vec<BangEntry>,
    pub commands: BTreeMap<String, String>,
    pub hidden_ids: Vec<String>,

    // 5. AI & Clipboard
    pub ai: AiConfig,
    pub ai_models: Vec<AiModelProfile>,
    pub clipboard: ClipboardConfig,

    // Adaptive Ranking & Learned Habits
    pub frecency: BTreeMap<String, FrecencyEntry>,
    pub habits: BTreeMap<String, UrlHabitEntry>,
}

impl Default for AppConfig {
    fn default() -> Self {
        let preset = THEME_PRESETS[0];
        Self {
            hotkey: "Ctrl+Space".to_string(),
            open_with_win_key: true,
            run_at_startup: false,
            max_results: 8,
            smooth_animations: true,
            animation_speed: 6,

            theme_preset: preset.id.to_string(),
            bg_hex: preset.bg_hex.to_string(),
            accent_hex: preset.accent_hex.to_string(),
            custom_text_hex: None,
            opacity: preset.opacity,
            corner_radius: preset.corner_radius,
            border_style: preset.border_style,
            selection_style: preset.selection_style,
            win_width: 680,
            row_height: 46,
            y_offset_percent: 18,
            font_family: "Segoe UI".to_string(),
            font_size: 15,
            search_box_position: SearchBoxPosition::Top,
            list_mode: ListMode::Flat,
            caret_style: CaretStyle::Thin,
            quick_dock: QuickDockConfig::default(),

            icons: IconConfig::default(),

            suggestion_limits: SuggestionLimits::default(),
            indexed_folders: default_indexed_folders(),
            bangs: default_bangs(),
            commands: BTreeMap::new(),
            hidden_ids: Vec::new(),

            ai: AiConfig::default(),
            ai_models: default_ai_models(),
            clipboard: ClipboardConfig::default(),

            frecency: BTreeMap::new(),
            habits: BTreeMap::new(),
        }
    }
}

impl AppConfig {
    pub fn config_path() -> PathBuf {
        portable_path("config.toml")
    }

    /// Loads `config.toml` next to `QuickPalette.exe`. Creates defaults if missing,
    /// or backs up a corrupt file to `config.toml.bak` before resetting.
    pub fn load_or_default() -> Self {
        let path = Self::config_path();
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Ok(mut cfg) = toml::from_str::<Self>(&raw) {
                cfg.normalize();
                return cfg;
            }
            let _ = fs::copy(&path, portable_path("config.toml.bak"));
        }
        let mut cfg = Self::default();
        cfg.normalize();
        let _ = cfg.save();
        cfg
    }

    /// Atomically persists `config.toml` next to `QuickPalette.exe`.
    pub fn save(&self) -> io::Result<()> {
        let serialized = toml::to_string_pretty(self)
            .map_err(|e| io::Error::other(format!("failed to serialize config.toml: {e}")))?;
        atomic_write_string(&Self::config_path(), &serialized)
    }

    /// Clamps every user-tunable numeric parameter into valid UI/engine bounds.
    pub fn normalize(&mut self) {
        self.max_results = self.max_results.clamp(3, 15);
        self.animation_speed = self.animation_speed.clamp(1, 10);
        self.opacity = self.opacity.clamp(120, 255);
        self.corner_radius = self.corner_radius.min(28);
        self.win_width = self.win_width.clamp(460, 1200);
        self.row_height = self.row_height.clamp(34, 72);
        self.y_offset_percent = self.y_offset_percent.min(45);
        self.font_size = self.font_size.clamp(11, 24);
        if self.font_family.trim().is_empty() {
            self.font_family = "Segoe UI".to_string();
        }
        if HotkeySpec::parse(&self.hotkey).is_none() {
            self.hotkey = "Ctrl+Space".to_string();
        }

        self.icons.size = self.icons.size.clamp(12, 22);
        self.suggestion_limits.normalize();
        self.ai.max_height_percent = self.ai.max_height_percent.clamp(35, 80);
        self.clipboard.max_unpinned = self.clipboard.max_unpinned.clamp(5, 100);

        if self.ai_models.is_empty() {
            self.ai_models = default_ai_models();
        }
        for model in &mut self.ai_models {
            if model.context_size == 0 {
                model.context_size = 100_000;
            }
            if model.id.trim().is_empty() {
                model.id = slugify_id(&model.label);
            }
        }
        if !self.ai_models.iter().any(|m| m.id == self.ai.active_model_id)
            && let Some(first) = self.ai_models.first()
        {
            self.ai.active_model_id = first.id.clone();
        }

        prune_by_recency(&mut self.frecency, MAX_FRECENCY_ENTRIES, |v| (v.last_used_epoch, v.count));
        prune_by_recency(&mut self.habits, MAX_URL_HABITS, |v| (v.last_used_epoch, v.count));
    }

    /// Applies one of the 8 built-in theme presets by ID or display name.
    pub fn apply_theme_preset(&mut self, id_or_name: &str) -> bool {
        let Some(preset) = find_preset(id_or_name) else {
            return false;
        };
        self.theme_preset = preset.id.to_string();
        self.bg_hex = preset.bg_hex.to_string();
        self.accent_hex = preset.accent_hex.to_string();
        self.custom_text_hex = None;
        self.opacity = preset.opacity;
        self.corner_radius = preset.corner_radius;
        self.border_style = preset.border_style;
        self.selection_style = preset.selection_style;
        true
    }

    pub fn resolve_theme(&self) -> ResolvedTheme {
        ResolvedTheme::resolve(
            &self.bg_hex,
            &self.accent_hex,
            self.custom_text_hex.as_deref(),
            self.opacity,
            self.border_style,
        )
    }

    pub fn parsed_hotkey(&self) -> HotkeySpec {
        HotkeySpec::parse(&self.hotkey).unwrap_or(HotkeySpec { modifiers: 0x0002, vk: 0x20 })
    }

    pub fn active_ai_model(&self) -> Option<&AiModelProfile> {
        self.ai_models
            .iter()
            .find(|m| m.id == self.ai.active_model_id)
            .or_else(|| self.ai_models.first())
    }

    pub fn set_active_ai_model(&mut self, model_id: &str) -> bool {
        if self.ai_models.iter().any(|m| m.id == model_id) {
            self.ai.active_model_id = model_id.to_string();
            true
        } else {
            false
        }
    }

    /// Decrypts a model's optional DPAPI-encrypted API key for in-memory Authorization headers.
    pub fn decrypt_model_api_key(profile: &AiModelProfile) -> Option<String> {
        let enc = profile.api_key_enc.as_deref()?.trim();
        if enc.is_empty() {
            return None;
        }
        dpapi_decrypt(enc).ok().filter(|plain| !plain.trim().is_empty())
    }

    /// Encrypts and stores a plaintext API key (or clears it when `None`/empty).
    pub fn set_model_api_key(
        profile: &mut AiModelProfile,
        plaintext: Option<&str>,
    ) -> Result<(), String> {
        profile.api_key_enc = match plaintext.map(str::trim).filter(|s| !s.is_empty()) {
            Some(secret) => Some(dpapi_encrypt(secret)?),
            None => None,
        };
        Ok(())
    }

    pub fn is_hidden(&self, canonical_id: &str) -> bool {
        self.hidden_ids.iter().any(|id| id.eq_ignore_ascii_case(canonical_id))
    }

    pub fn hide_id(&mut self, canonical_id: &str) {
        if !canonical_id.is_empty() && !self.is_hidden(canonical_id) {
            self.hidden_ids.push(canonical_id.to_string());
        }
    }

    pub fn unhide_all(&mut self) {
        self.hidden_ids.clear();
    }

    /// Records a launch for global (`g|id`) and optional query-prefix (`p|prefix|id`) frecency.
    pub fn record_frecency(&mut self, canonical_id: &str, query: &str) {
        if canonical_id.is_empty() {
            return;
        }
        let now = now_epoch_secs();
        bump_frecency(&mut self.frecency, format!("g|{canonical_id}"), now);
        let prefix = normalize_prefix(query);
        if !prefix.is_empty() {
            bump_frecency(&mut self.frecency, format!("p|{prefix}|{canonical_id}"), now);
        }
        prune_by_recency(&mut self.frecency, MAX_FRECENCY_ENTRIES, |v| (v.last_used_epoch, v.count));
    }

    /// Computes time-decayed frecency score boost (1h: 4x, 1d: 3x, 7d: 2x, older: 1x).
    pub fn frecency_boost(&self, canonical_id: &str, query: &str) -> i32 {
        let now = now_epoch_secs();
        let mut total = 0i32;
        if let Some(entry) = self.frecency.get(&format!("g|{canonical_id}")) {
            total += score_frecency_entry(*entry, now, 12);
        }
        let prefix = normalize_prefix(query);
        if !prefix.is_empty()
            && let Some(entry) = self.frecency.get(&format!("p|{prefix}|{canonical_id}"))
        {
            total += score_frecency_entry(*entry, now, 28);
        }
        total.min(350)
    }

    /// Records a direct URL launch habit (capped at 200 most recent/frequent entries).
    pub fn record_url_habit(&mut self, query_key: &str, url: &str) {
        let key = query_key.trim().to_ascii_lowercase();
        let url = url.trim();
        if key.is_empty() || url.is_empty() {
            return;
        }
        let now = now_epoch_secs();
        self.habits
            .entry(key)
            .and_modify(|e| {
                e.url = url.to_string();
                e.count = e.count.saturating_add(1);
                e.last_used_epoch = now;
            })
            .or_insert(UrlHabitEntry { url: url.to_string(), count: 1, last_used_epoch: now });
        prune_by_recency(&mut self.habits, MAX_URL_HABITS, |v| (v.last_used_epoch, v.count));
    }
}

pub fn now_epoch_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn slugify_id(label: &str) -> String {
    let mut slug = String::with_capacity(label.len());
    let mut prev_dash = true;
    for ch in label.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash {
            slug.push('-');
            prev_dash = true;
        }
    }
    let trimmed = slug.trim_matches('-').to_string();
    if trimmed.is_empty() { format!("model-{}", now_epoch_secs()) } else { trimmed }
}

fn prune_by_recency<V, F>(map: &mut BTreeMap<String, V>, max_entries: usize, key_fn: F)
where
    F: Fn(&V) -> (u64, u32),
{
    if map.len() <= max_entries {
        return;
    }
    let mut ranked: Vec<(String, u64, u32)> = map
        .iter()
        .map(|(k, v)| {
            let (ts, cnt) = key_fn(v);
            (k.clone(), ts, cnt)
        })
        .collect();
    ranked.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.2.cmp(&b.2)));
    for (k, _, _) in ranked.into_iter().take(map.len() - max_entries) {
        map.remove(&k);
    }
}

fn bump_frecency(map: &mut BTreeMap<String, FrecencyEntry>, key: String, now: u64) {
    map.entry(key)
        .and_modify(|e| {
            e.count = e.count.saturating_add(1);
            e.last_used_epoch = now;
        })
        .or_insert(FrecencyEntry { count: 1, last_used_epoch: now });
}

fn score_frecency_entry(entry: FrecencyEntry, now: u64, base_weight: i32) -> i32 {
    let age = now.saturating_sub(entry.last_used_epoch);
    let mult = match age {
        0..=3_600 => 4,
        3_601..=86_400 => 3,
        86_401..=604_800 => 2,
        _ => 1,
    };
    ((entry.count.min(20) as i32) * base_weight * mult) / 4
}

fn normalize_prefix(query: &str) -> String {
    query.trim().chars().take(16).collect::<String>().to_ascii_lowercase()
}

fn default_indexed_folders() -> Vec<String> {
    let Ok(profile) = std::env::var("USERPROFILE") else {
        return Vec::new();
    };
    let base = PathBuf::from(profile);
    ["Desktop", "Documents", "Downloads"]
        .into_iter()
        .map(|sub| base.join(sub))
        .filter(|p| p.exists())
        .map(|p| p.to_string_lossy().into_owned())
        .collect()
}

fn default_bangs() -> Vec<BangEntry> {
    vec![
        BangEntry::new("g", "Google", "https://www.google.com/search?q={query}", "https://www.google.com"),
        BangEntry::new("yt", "YouTube", "https://www.youtube.com/results?search_query={query}", "https://www.youtube.com"),
        BangEntry::new("w", "Wikipedia", "https://en.wikipedia.org/w/index.php?search={query}", "https://en.wikipedia.org"),
        BangEntry::new("gh", "GitHub", "https://github.com/search?q={query}", "https://github.com"),
        BangEntry::new("ddg", "DuckDuckGo", "https://duckduckgo.com/?q={query}", "https://duckduckgo.com"),
    ]
}

fn default_ai_models() -> Vec<AiModelProfile> {
    vec![
        AiModelProfile {
            id: "gemini-2-5-flash".to_string(),
            label: "Gemini 2.5 Flash".to_string(),
            model_request_name: "gemini-2.5-flash".to_string(),
            server_endpoint: "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions".to_string(),
            context_size: 100_000,
            api_key_enc: None,
            supports_vision: true,
            reasoning_effort: None,
            system_prompt: None,
        },
        AiModelProfile {
            id: "groq-llama-3-3-70b".to_string(),
            label: "Groq Llama 3.3 70B".to_string(),
            model_request_name: "llama-3.3-70b-versatile".to_string(),
            server_endpoint: "https://api.groq.com/openai/v1/chat/completions".to_string(),
            context_size: 100_000,
            api_key_enc: None,
            supports_vision: false,
            reasoning_effort: None,
            system_prompt: None,
        },
        AiModelProfile {
            id: "ollama-local".to_string(),
            label: "Ollama Local (Qwen 2.5)".to_string(),
            model_request_name: "qwen2.5:7b".to_string(),
            server_endpoint: "http://localhost:11434/v1/chat/completions".to_string(),
            context_size: 32_768,
            api_key_enc: None,
            supports_vision: false,
            reasoning_effort: None,
            system_prompt: None,
        },
    ]
}
