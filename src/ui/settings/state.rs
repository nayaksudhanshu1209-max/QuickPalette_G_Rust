use std::collections::HashMap;

use crate::ai::types::parse_and_validate_endpoint;
use crate::config::dpapi::dpapi_encrypt;
use crate::config::{AiModelProfile, AppConfig, BangEntry, SearchBucket, now_epoch_secs};
use crate::icons::auto_cache::SobelPreset;
use crate::plugins::apps::IndexedApp;

/// Sidebar navigation tabs inside the QuickPalette Settings window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SettingsTab {
    General,
    SearchAndLimits,
    Appearance,
    AiModels,
    BangsAndCommands,
    IconStudio,
    HiddenAndData,
}

impl SettingsTab {
    pub const ALL: [Self; 7] = [
        Self::General,
        Self::SearchAndLimits,
        Self::Appearance,
        Self::AiModels,
        Self::BangsAndCommands,
        Self::IconStudio,
        Self::HiddenAndData,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::SearchAndLimits => "Search & Limits",
            Self::Appearance => "Appearance",
            Self::AiModels => "AI Models",
            Self::BangsAndCommands => "Bangs & Commands",
            Self::IconStudio => "Icon Studio",
            Self::HiddenAndData => "Hidden & Data",
        }
    }

    pub fn icon_name(self) -> &'static str {
        match self {
            Self::General => "settings",
            Self::SearchAndLimits => "search",
            Self::Appearance => "palette",
            Self::AiModels => "sparkles",
            Self::BangsAndCommands => "terminal",
            Self::IconStudio => "image",
            Self::HiddenAndData => "shield",
        }
    }
}

/// Identifies whichever editable text box currently owns keyboard focus in Settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SettingsTextField {
    FolderInput,
    AiSystemPrompt,
    ModelLabel,
    ModelName,
    ModelEndpoint,
    ModelApiKey,
    ModelMaxTokens,
    BangTrigger,
    BangName,
    BangUrlTemplate,
    BangHomepage,
    CmdName,
    CmdTarget,
    CmdArgs,
    CmdKeywords,
    IconSearch,
}

/// Quick-fill endpoint template for popular OpenAI-compatible BYOM providers.
#[derive(Debug, Clone, Copy)]
pub struct ProviderPreset {
    pub id: &'static str,
    pub label: &'static str,
    pub default_model: &'static str,
    pub endpoint_url: &'static str,
}

pub const PROVIDER_PRESETS: &[ProviderPreset] = &[
    ProviderPreset {
        id: "openai",
        label: "OpenAI",
        default_model: "gpt-4o-mini",
        endpoint_url: "https://api.openai.com/v1/chat/completions",
    },
    ProviderPreset {
        id: "openrouter",
        label: "OpenRouter",
        default_model: "openai/gpt-4o-mini",
        endpoint_url: "https://openrouter.ai/api/v1/chat/completions",
    },
    ProviderPreset {
        id: "groq",
        label: "Groq",
        default_model: "llama-3.3-70b-versatile",
        endpoint_url: "https://api.groq.com/openai/v1/chat/completions",
    },
    ProviderPreset {
        id: "gemini",
        label: "Gemini",
        default_model: "gemini-2.5-flash",
        endpoint_url: "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions",
    },
    ProviderPreset {
        id: "deepseek",
        label: "DeepSeek",
        default_model: "deepseek-chat",
        endpoint_url: "https://api.deepseek.com/v1/chat/completions",
    },
    ProviderPreset {
        id: "ollama",
        label: "Ollama (Local)",
        default_model: "llama3.2",
        endpoint_url: "http://localhost:11434/v1/chat/completions",
    },
];

/// Add/Edit form buffer for a Brave-style BYOM AI model profile.
#[derive(Debug, Clone, Default)]
pub struct ModelDraftForm {
    pub editing_id: Option<String>,
    pub label: String,
    pub model_name: String,
    pub endpoint_url: String,
    /// Plaintext API key only while actively editing; encrypted via DPAPI on save and cleared.
    pub raw_api_key: String,
    pub max_tokens_text: String,
    pub has_existing_key: bool,
}

impl ModelDraftForm {
    pub fn clear(&mut self) {
        self.zeroize_key();
        self.editing_id = None;
        self.label.clear();
        self.model_name.clear();
        self.endpoint_url.clear();
        self.max_tokens_text.clear();
        self.has_existing_key = false;
    }

    pub fn load_profile(&mut self, p: &AiModelProfile) {
        self.zeroize_key();
        self.editing_id = Some(p.id.clone());
        self.label = p.label.clone();
        self.model_name = p.model_name.clone();
        self.endpoint_url = p.endpoint_url.clone();
        self.max_tokens_text = p.max_tokens.map(|n| n.to_string()).unwrap_or_default();
        self.has_existing_key = !p.api_key_dpapi.trim().is_empty();
    }

    pub fn apply_preset(&mut self, preset: &ProviderPreset) {
        self.label = preset.label.to_string();
        self.model_name = preset.default_model.to_string();
        self.endpoint_url = preset.endpoint_url.to_string();
    }

    pub fn zeroize_key(&mut self) {
        // SAFETY: Writing zero bytes over UTF-8 buffer preserves valid UTF-8.
        unsafe {
            for b in self.raw_api_key.as_bytes_mut() {
                std::ptr::write_volatile(b, 0);
            }
        }
        self.raw_api_key.clear();
    }
}

impl Drop for ModelDraftForm {
    fn drop(&mut self) {
        self.zeroize_key();
    }
}

/// Add/Edit form buffer for custom web search bangs (`[[bangs]]`).
#[derive(Debug, Clone, Default)]
pub struct BangDraftForm {
    pub editing_index: Option<usize>,
    pub trigger: String,
    pub name: String,
    pub url_template: String,
    pub homepage: String,
}

impl BangDraftForm {
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

/// Add/Edit form buffer for custom shell commands (`[[custom_commands]]`).
#[derive(Debug, Clone, Default)]
pub struct CommandDraftForm {
    pub editing_index: Option<usize>,
    pub name: String,
    pub target: String,
    pub args: String,
    pub keywords: String,
    pub run_as_admin: bool,
}

impl CommandDraftForm {
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

/// Drag-and-drop state for reordering `[suggestion_limits]` category precedence.
#[derive(Debug, Clone, Copy, Default)]
pub struct BucketDragState {
    pub dragging_index: Option<usize>,
    pub hover_index: Option<usize>,
    pub pointer_y: f32,
}

/// Live status badge for an async `Test Connection` check per model profile.
#[derive(Debug, Clone)]
pub enum TestConnStatus {
    Running,
    Success { detail: String },
    Failed { detail: String },
}

/// Interactive capture state for recording a new global activation hotkey.
#[derive(Debug, Clone, Default)]
pub struct HotkeyCaptureState {
    pub capturing: bool,
    pub preview: String,
}

/// Search, filter, and Sobel preset state for the Icon Studio tab.
#[derive(Debug, Clone)]
pub struct IconStudioState {
    pub search_query: String,
    pub selected_preset: SobelPreset,
    pub indexed_apps: Vec<IndexedApp>,
    pub selected_app_id: Option<String>,
}

impl Default for IconStudioState {
    fn default() -> Self {
        Self {
            search_query: String::new(),
            selected_preset: SobelPreset::CleanOutline,
            indexed_apps: Vec::new(),
            selected_app_id: None,
        }
    }
}

/// Complete mutable state owned by the Settings window while open.
pub struct SettingsState {
    pub draft: AppConfig,
    pub dirty: bool,
    pub active_tab: SettingsTab,
    pub scroll_y: f32,
    pub max_scroll_y: f32,
    pub focused_field: Option<SettingsTextField>,
    pub caret_char_idx: usize,
    pub folder_input: String,
    pub hotkey_capture: HotkeyCaptureState,
    pub bucket_drag: BucketDragState,
    pub model_form: ModelDraftForm,
    pub bang_form: BangDraftForm,
    pub cmd_form: CommandDraftForm,
    pub test_statuses: HashMap<String, TestConnStatus>,
    pub icon_studio: IconStudioState,
    pub toast: Option<(String, bool)>,
}

impl SettingsState {
    pub fn new(current_cfg: &AppConfig, apps: Vec<IndexedApp>, preset: SobelPreset) -> Self {
        Self {
            draft: current_cfg.clone(),
            dirty: false,
            active_tab: SettingsTab::General,
            scroll_y: 0.0,
            max_scroll_y: 0.0,
            focused_field: None,
            caret_char_idx: 0,
            folder_input: String::new(),
            hotkey_capture: HotkeyCaptureState::default(),
            bucket_drag: BucketDragState::default(),
            model_form: ModelDraftForm::default(),
            bang_form: BangDraftForm::default(),
            cmd_form: CommandDraftForm::default(),
            test_statuses: HashMap::new(),
            icon_studio: IconStudioState {
                search_query: String::new(),
                selected_preset: preset,
                indexed_apps: apps,
                selected_app_id: None,
            },
            toast: None,
        }
    }

    pub fn switch_tab(&mut self, tab: SettingsTab) {
        if self.active_tab != tab {
            self.active_tab = tab;
            self.scroll_y = 0.0;
            self.focused_field = None;
            self.hotkey_capture.capturing = false;
            self.bucket_drag = BucketDragState::default();
        }
    }

    pub fn set_toast(&mut self, msg: impl Into<String>, is_error: bool) {
        self.toast = Some((msg.into(), is_error));
    }

    pub fn focus_field(&mut self, field: SettingsTextField) {
        self.focused_field = Some(field);
        self.hotkey_capture.capturing = false;
        self.caret_char_idx = self.field_text(field).chars().count();
    }

    pub fn field_text(&self, field: SettingsTextField) -> &str {
        match field {
            SettingsTextField::FolderInput => &self.folder_input,
            SettingsTextField::AiSystemPrompt => &self.draft.ai.system_prompt,
            SettingsTextField::ModelLabel => &self.model_form.label,
            SettingsTextField::ModelName => &self.model_form.model_name,
            SettingsTextField::ModelEndpoint => &self.model_form.endpoint_url,
            SettingsTextField::ModelApiKey => &self.model_form.raw_api_key,
            SettingsTextField::ModelMaxTokens => &self.model_form.max_tokens_text,
            SettingsTextField::BangTrigger => &self.bang_form.trigger,
            SettingsTextField::BangName => &self.bang_form.name,
            SettingsTextField::BangUrlTemplate => &self.bang_form.url_template,
            SettingsTextField::BangHomepage => &self.bang_form.homepage,
            SettingsTextField::CmdName => &self.cmd_form.name,
            SettingsTextField::CmdTarget => &self.cmd_form.target,
            SettingsTextField::CmdArgs => &self.cmd_form.args,
            SettingsTextField::CmdKeywords => &self.cmd_form.keywords,
            SettingsTextField::IconSearch => &self.icon_studio.search_query,
        }
    }

    fn field_text_mut(&mut self, field: SettingsTextField) -> &mut String {
        match field {
            SettingsTextField::FolderInput => &mut self.folder_input,
            SettingsTextField::AiSystemPrompt => &mut self.draft.ai.system_prompt,
            SettingsTextField::ModelLabel => &mut self.model_form.label,
            SettingsTextField::ModelName => &mut self.model_form.model_name,
            SettingsTextField::ModelEndpoint => &mut self.model_form.endpoint_url,
            SettingsTextField::ModelApiKey => &mut self.model_form.raw_api_key,
            SettingsTextField::ModelMaxTokens => &mut self.model_form.max_tokens_text,
            SettingsTextField::BangTrigger => &mut self.bang_form.trigger,
            SettingsTextField::BangName => &mut self.bang_form.name,
            SettingsTextField::BangUrlTemplate => &mut self.bang_form.url_template,
            SettingsTextField::BangHomepage => &mut self.bang_form.homepage,
            SettingsTextField::CmdName => &mut self.cmd_form.name,
            SettingsTextField::CmdTarget => &mut self.cmd_form.target,
            SettingsTextField::CmdArgs => &mut self.cmd_form.args,
            SettingsTextField::CmdKeywords => &mut self.cmd_form.keywords,
            SettingsTextField::IconSearch => &mut self.icon_studio.search_query,
        }
    }

    pub fn insert_char(&mut self, ch: char) {
        let Some(field) = self.focused_field else {
            return;
        };
        if field == SettingsTextField::ModelMaxTokens && !ch.is_ascii_digit() {
            return;
        }
        let pos = self.caret_char_idx;
        let text = self.field_text_mut(field);
        let byte_idx = char_to_byte_idx(text, pos);
        text.insert(byte_idx, ch);
        self.caret_char_idx = pos + 1;
        if field == SettingsTextField::AiSystemPrompt {
            self.dirty = true;
        }
    }

    pub fn paste_into_focused(&mut self, clip: &str) {
        let Some(field) = self.focused_field else {
            return;
        };
        let sanitized: String = if field == SettingsTextField::AiSystemPrompt {
            clip.replace("\r\n", "\n")
        } else {
            clip.replace(['\r', '\n'], " ")
        };
        let pos = self.caret_char_idx;
        let text = self.field_text_mut(field);
        let byte_idx = char_to_byte_idx(text, pos);
        text.insert_str(byte_idx, &sanitized);
        self.caret_char_idx = pos + sanitized.chars().count();
        if field == SettingsTextField::AiSystemPrompt {
            self.dirty = true;
        }
    }

    pub fn backspace_focused(&mut self) {
        let Some(field) = self.focused_field else {
            return;
        };
        if self.caret_char_idx == 0 {
            return;
        }
        let target = self.caret_char_idx - 1;
        let text = self.field_text_mut(field);
        let start = char_to_byte_idx(text, target);
        let end = char_to_byte_idx(text, target + 1);
        text.drain(start..end);
        self.caret_char_idx = target;
        if field == SettingsTextField::AiSystemPrompt {
            self.dirty = true;
        }
    }

    pub fn delete_forward_focused(&mut self) {
        let Some(field) = self.focused_field else {
            return;
        };
        let pos = self.caret_char_idx;
        let text = self.field_text_mut(field);
        if pos >= text.chars().count() {
            return;
        }
        let start = char_to_byte_idx(text, pos);
        let end = char_to_byte_idx(text, pos + 1);
        text.drain(start..end);
        if field == SettingsTextField::AiSystemPrompt {
            self.dirty = true;
        }
    }

    pub fn move_caret(&mut self, delta: isize) {
        let Some(field) = self.focused_field else {
            return;
        };
        let max_len = self.field_text(field).chars().count();
        self.caret_char_idx = (self.caret_char_idx as isize + delta).clamp(0, max_len as isize) as usize;
    }

    /// Adjusts a root suggestion bucket cap (`0..=15`; `0` disables that bucket in root search).
    pub fn adjust_bucket_cap(&mut self, bucket: SearchBucket, delta: i32) {
        let cur = i32::from(self.draft.suggestion_limits.cap_for(bucket));
        let next = (cur + delta).clamp(0, 15) as u8;
        match bucket {
            SearchBucket::Apps => self.draft.suggestion_limits.limit_apps = next,
            SearchBucket::Files => self.draft.suggestion_limits.limit_files = next,
            SearchBucket::Settings => self.draft.suggestion_limits.limit_settings = next,
            SearchBucket::Commands => self.draft.suggestion_limits.limit_commands = next,
            SearchBucket::Other => self.draft.suggestion_limits.limit_other = next,
        }
        self.dirty = true;
    }

    /// Reorders `[suggestion_limits].order` after a drag-and-drop release or arrow nudge.
    pub fn reorder_bucket(&mut self, from_idx: usize, to_idx: usize) {
        let order = &mut self.draft.suggestion_limits.order;
        if from_idx < order.len() && to_idx < order.len() && from_idx != to_idx {
            let item = order.remove(from_idx);
            order.insert(to_idx, item);
            self.dirty = true;
        }
    }

    /// Adds a folder path to `draft.indexed_folders` if non-empty and not already present.
    pub fn add_indexed_folder(&mut self) -> Result<(), String> {
        let raw = self.folder_input.trim().trim_matches('"').to_string();
        if raw.is_empty() {
            return Err("Enter a folder path first (e.g. %USERPROFILE%\\Projects)".to_string());
        }
        if self
            .draft
            .indexed_folders
            .iter()
            .any(|f| f.eq_ignore_ascii_case(&raw))
        {
            return Err("Folder is already indexed".to_string());
        }
        self.draft.indexed_folders.push(raw);
        self.folder_input.clear();
        self.dirty = true;
        Ok(())
    }

    pub fn remove_indexed_folder(&mut self, idx: usize) {
        if idx < self.draft.indexed_folders.len() {
            self.draft.indexed_folders.remove(idx);
            self.dirty = true;
        }
    }

    /// Validates `model_form`, encrypts any newly entered API key with Windows DPAPI,
    /// and upserts the profile into `draft.ai_models`.
    pub fn commit_model_form(&mut self) -> Result<String, String> {
        let label = self.model_form.label.trim().to_string();
        let model_name = self.model_form.model_name.trim().to_string();
        let endpoint_url = self.model_form.endpoint_url.trim().to_string();
        if label.is_empty() {
            return Err("Profile label is required".to_string());
        }
        if model_name.is_empty() {
            return Err("Model name is required (e.g. gpt-4o-mini)".to_string());
        }
        parse_and_validate_endpoint(&endpoint_url)?;

        let max_tokens = if self.model_form.max_tokens_text.trim().is_empty() {
            None
        } else {
            let parsed = self
                .model_form
                .max_tokens_text
                .trim()
                .parse::<u32>()
                .map_err(|_| "Max tokens must be a positive integer".to_string())?;
            Some(parsed.clamp(64, 131_072))
        };

        let existing_dpapi = self
            .model_form
            .editing_id
            .as_deref()
            .and_then(|id| self.draft.ai_models.iter().find(|m| m.id == id))
            .map(|m| m.api_key_dpapi.clone())
            .unwrap_or_default();

        let api_key_dpapi = if !self.model_form.raw_api_key.trim().is_empty() {
            dpapi_encrypt(self.model_form.raw_api_key.trim())?
        } else {
            existing_dpapi
        };

        let id = self
            .model_form
            .editing_id
            .clone()
            .unwrap_or_else(|| format!("model_{}_{}", now_epoch_secs(), self.draft.ai_models.len()));

        let profile = AiModelProfile {
            id: id.clone(),
            label,
            model_name,
            endpoint_url,
            api_key_dpapi,
            max_tokens,
        };

        if let Some(slot) = self.draft.ai_models.iter_mut().find(|m| m.id == id) {
            *slot = profile;
        } else {
            self.draft.ai_models.push(profile);
        }
        if self.draft.ai.active_model_id.is_empty() {
            self.draft.ai.active_model_id = id.clone();
        }

        self.model_form.clear();
        self.dirty = true;
        Ok(id)
    }

    pub fn delete_model(&mut self, model_id: &str) {
        self.draft.ai_models.retain(|m| m.id != model_id);
        self.test_statuses.remove(model_id);
        if self.draft.ai.active_model_id == model_id {
            self.draft.ai.active_model_id = self
                .draft
                .ai_models
                .first()
                .map(|m| m.id.clone())
                .unwrap_or_default();
        }
        self.dirty = true;
    }

    pub fn set_active_model(&mut self, model_id: &str) {
        if self.draft.ai_models.iter().any(|m| m.id == model_id) {
            self.draft.ai.active_model_id = model_id.to_string();
            self.dirty = true;
        }
    }

    /// Commits `bang_form` into `draft.bangs` after validating trigger & URL template.
    pub fn commit_bang_form(&mut self) -> Result<(), String> {
        let trigger = self.bang_form.trigger.trim().trim_start_matches('!').to_ascii_lowercase();
        let name = self.bang_form.name.trim().to_string();
        let url_template = self.bang_form.url_template.trim().to_string();
        let homepage = self.bang_form.homepage.trim().to_string();
        if trigger.is_empty() || trigger.contains(char::is_whitespace) {
            return Err("Bang trigger must be a single word (e.g. yt, gh, mdn)".to_string());
        }
        if name.is_empty() || url_template.is_empty() {
            return Err("Name and URL template are required".to_string());
        }
        let home = if homepage.is_empty() {
            url_template.split('?').next().unwrap_or(&url_template).to_string()
        } else {
            homepage
        };
        let entry = BangEntry::new(&trigger, &name, &url_template, &home);
        match self.bang_form.editing_index {
            Some(idx) if idx < self.draft.bangs.len() => self.draft.bangs[idx] = entry,
            _ => self.draft.bangs.push(entry),
        }
        self.bang_form.clear();
        self.dirty = true;
        Ok(())
    }

    pub fn delete_bang(&mut self, idx: usize) {
        if idx < self.draft.bangs.len() {
            self.draft.bangs.remove(idx);
            self.dirty = true;
        }
    }

    /// Commits `cmd_form` into `draft.custom_commands`.
    pub fn commit_command_form(&mut self) -> Result<(), String> {
        let name = self.cmd_form.name.trim().to_string();
        let target = self.cmd_form.target.trim().to_string();
        if name.is_empty() || target.is_empty() {
            return Err("Command name and target executable/URI are required".to_string());
        }
        let keywords: Vec<String> = self
            .cmd_form
            .keywords
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();

        let entry = crate::config::CustomCommandEntry {
            name,
            target,
            args: self.cmd_form.args.trim().to_string(),
            keywords,
            run_as_admin: self.cmd_form.run_as_admin,
        };
        match self.cmd_form.editing_index {
            Some(idx) if idx < self.draft.custom_commands.len() => {
                self.draft.custom_commands[idx] = entry;
            }
            _ => self.draft.custom_commands.push(entry),
        }
        self.cmd_form.clear();
        self.dirty = true;
        Ok(())
    }

    pub fn delete_command(&mut self, idx: usize) {
        if idx < self.draft.custom_commands.len() {
            self.draft.custom_commands.remove(idx);
            self.dirty = true;
        }
    }

    pub fn unhide_item(&mut self, id: &str) {
        let before = self.draft.hidden_items.len();
        self.draft.hidden_items.retain(|x| !x.eq_ignore_ascii_case(id));
        if self.draft.hidden_items.len() != before {
            self.dirty = true;
        }
    }

    /// Filters indexed apps for the Icon Studio list using the current search box.
    pub fn filtered_icon_apps(&self) -> Vec<&IndexedApp> {
        let q = self.icon_studio.search_query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return self.icon_studio.indexed_apps.iter().collect();
        }
        self.icon_studio
            .indexed_apps
            .iter()
            .filter(|a| {
                a.name.to_ascii_lowercase().contains(&q) || a.aumid.to_ascii_lowercase().contains(&q)
            })
            .collect()
    }
}

fn char_to_byte_idx(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or(s.len())
}
