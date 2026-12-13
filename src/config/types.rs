use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BorderStyle {
    None,
    #[default]
    Subtle,
    Accent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SearchBoxPosition {
    #[default]
    Top,
    Bottom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ListMode {
    #[default]
    Flat,
    Categorized,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SelectionStyle {
    #[default]
    Pill,
    Tint,
    Outline,
    Stripe,
    Glow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CaretStyle {
    #[default]
    Thin,
    Medium,
    Underline,
    Block,
    FocusChar,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DockStyle {
    #[default]
    RoundedPills,
    GhostText,
    IconOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DockPosition {
    #[default]
    Below,
    Above,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum IconMode {
    #[default]
    BrandAuto,
    Generic,
    Silhouette,
    Hidden,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum IconTint {
    #[default]
    Mono,
    Accent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SobelPreset {
    #[default]
    CrispOutline,
    BoldContour,
    FineDetail,
    MonochromeSilhouette,
    Generic,
}

impl SobelPreset {
    pub const ALL: [Self; 5] = [
        Self::CrispOutline,
        Self::BoldContour,
        Self::FineDetail,
        Self::MonochromeSilhouette,
        Self::Generic,
    ];

    pub fn display_name(self) -> &'static str {
        match self {
            Self::CrispOutline => "Crisp Outline",
            Self::BoldContour => "Bold Contour",
            Self::FineDetail => "Fine Detail",
            Self::MonochromeSilhouette => "Monochrome Silhouette",
            Self::Generic => "Generic",
        }
    }

    pub fn cache_tag(self) -> &'static str {
        match self {
            Self::CrispOutline => "crisp",
            Self::BoldContour => "bold",
            Self::FineDetail => "fine",
            Self::MonochromeSilhouette => "silh",
            Self::Generic => "gen",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ChatInputPosition {
    #[default]
    Bottom,
    Top,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ChatMessageStyle {
    #[default]
    UserPills,
    Hairline,
    Indented,
}

/// Root search result category buckets for the 2-pass quota engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchBucket {
    Apps,
    Settings,
    Files,
    Commands,
    Other,
}

impl SearchBucket {
    pub const DEFAULT_ORDER: [Self; 5] = [
        Self::Apps,
        Self::Settings,
        Self::Files,
        Self::Commands,
        Self::Other,
    ];

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Apps => "Apps",
            Self::Settings => "Settings",
            Self::Files => "Files",
            Self::Commands => "Commands",
            Self::Other => "Other",
        }
    }
}

/// Per-category quotas (`0..=10`) and drag-and-drop precedence order for root search.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SuggestionLimits {
    pub order: Vec<SearchBucket>,
    pub limit_apps: u32,
    pub limit_settings: u32,
    pub limit_files: u32,
    pub limit_commands: u32,
    pub limit_other: u32,
}

impl Default for SuggestionLimits {
    fn default() -> Self {
        Self {
            order: SearchBucket::DEFAULT_ORDER.to_vec(),
            limit_apps: 4,
            limit_settings: 2,
            limit_files: 2,
            limit_commands: 2,
            limit_other: 2,
        }
    }
}

impl SuggestionLimits {
    pub fn cap_for(&self, bucket: SearchBucket) -> u32 {
        match bucket {
            SearchBucket::Apps => self.limit_apps,
            SearchBucket::Settings => self.limit_settings,
            SearchBucket::Files => self.limit_files,
            SearchBucket::Commands => self.limit_commands,
            SearchBucket::Other => self.limit_other,
        }
        .min(10)
    }

    pub fn set_cap(&mut self, bucket: SearchBucket, value: u32) {
        let clamped = value.min(10);
        match bucket {
            SearchBucket::Apps => self.limit_apps = clamped,
            SearchBucket::Settings => self.limit_settings = clamped,
            SearchBucket::Files => self.limit_files = clamped,
            SearchBucket::Commands => self.limit_commands = clamped,
            SearchBucket::Other => self.limit_other = clamped,
        }
    }

    /// Ensures `order` contains all 5 buckets once and clamps caps to `0..=10`.
    pub fn normalize(&mut self) {
        let mut clean = Vec::with_capacity(5);
        for &b in &self.order {
            if !clean.contains(&b) {
                clean.push(b);
            }
        }
        for b in SearchBucket::DEFAULT_ORDER {
            if !clean.contains(&b) {
                clean.push(b);
            }
        }
        self.order = clean;
        for b in SearchBucket::DEFAULT_ORDER {
            self.set_cap(b, self.cap_for(b));
        }
    }
}

/// Pinned quick-launch button shown in the Quick-Dock strip.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DockItem {
    pub label: String,
    /// Action token: `chip:?`, `chip:cb`, `calc:`, `qp:settings`, `cmd:lock_pc`, or target path/AUMID.
    pub action: String,
}

impl DockItem {
    pub fn new(label: impl Into<String>, action: impl Into<String>) -> Self {
        Self { label: label.into(), action: action.into() }
    }

    pub fn parse_pipe_line(line: &str) -> Option<Self> {
        let (label, action) = line.trim().split_once('|')?;
        let (label, action) = (label.trim(), action.trim());
        (!label.is_empty() && !action.is_empty()).then(|| Self::new(label, action))
    }

    pub fn to_pipe_line(&self) -> String {
        format!("{}|{}", self.label, self.action)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct QuickDockConfig {
    pub enabled: bool,
    pub style: DockStyle,
    pub position: DockPosition,
    pub items: Vec<DockItem>,
}

impl Default for QuickDockConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            style: DockStyle::RoundedPills,
            position: DockPosition::Below,
            items: vec![
                DockItem::new("Ask AI", "chip:?"),
                DockItem::new("Clipboard", "chip:cb"),
                DockItem::new("Calculator", "calc:"),
                DockItem::new("Settings", "qp:settings"),
                DockItem::new("Lock PC", "cmd:lock_pc"),
            ],
        }
    }
}

/// Custom web search bang entry (e.g. `g`, `yt`, `w`, `gh`, `ddg`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BangEntry {
    pub trigger: String,
    pub name: String,
    pub url_template: String,
    pub homepage: String,
}

impl BangEntry {
    pub fn new(
        trigger: impl Into<String>,
        name: impl Into<String>,
        url_template: impl Into<String>,
        homepage: impl Into<String>,
    ) -> Self {
        Self {
            trigger: trigger.into(),
            name: name.into(),
            url_template: url_template.into(),
            homepage: homepage.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct IconConfig {
    pub mode: IconMode,
    pub tint: IconTint,
    pub size: u32,
    pub default_sobel_preset: SobelPreset,
    pub app_presets: BTreeMap<String, SobelPreset>,
}

impl Default for IconConfig {
    fn default() -> Self {
        Self {
            mode: IconMode::BrandAuto,
            tint: IconTint::Mono,
            size: 18,
            default_sobel_preset: SobelPreset::CrispOutline,
            app_presets: BTreeMap::new(),
        }
    }
}

/// Strongly-typed Brave-style Bring-Your-Own-Model (BYOM) AI profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AiModelProfile {
    pub id: String,
    pub label: String,
    pub model_request_name: String,
    pub server_endpoint: String,
    pub context_size: u32,
    /// DPAPI-encrypted hex blob (never plaintext on disk). `None` for local servers like Ollama.
    pub api_key_enc: Option<String>,
    pub supports_vision: bool,
    /// Optional: `None` (omitted), `"minimal"`, `"low"`, `"medium"`, `"high"`, `"xhigh"`.
    pub reasoning_effort: Option<String>,
    pub system_prompt: Option<String>,
}

impl Default for AiModelProfile {
    fn default() -> Self {
        Self {
            id: String::new(),
            label: String::new(),
            model_request_name: String::new(),
            server_endpoint: String::new(),
            context_size: 100_000,
            api_key_enc: None,
            supports_vision: true,
            reasoning_effort: None,
            system_prompt: None,
        }
    }
}

impl AiModelProfile {
    /// Extracts hostname (and optional port) for compact display in the Settings list.
    pub fn endpoint_host(&self) -> String {
        let trimmed = self.server_endpoint.trim();
        let stripped = trimmed
            .strip_prefix("https://")
            .or_else(|| trimmed.strip_prefix("http://"))
            .unwrap_or(trimmed);
        stripped.split('/').next().unwrap_or(stripped).to_string()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AiConfig {
    pub active_model_id: String,
    pub auto_fallback: bool,
    pub chat_input_position: ChatInputPosition,
    pub message_style: ChatMessageStyle,
    pub max_height_percent: u32,
}

impl Default for AiConfig {
    fn default() -> Self {
        Self {
            active_model_id: "gemini-2-5-flash".to_string(),
            auto_fallback: true,
            chat_input_position: ChatInputPosition::Bottom,
            message_style: ChatMessageStyle::UserPills,
            max_height_percent: 65,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClipboardConfig {
    pub enabled: bool,
    pub persist: bool,
    pub max_unpinned: u32,
}

impl Default for ClipboardConfig {
    fn default() -> Self {
        Self { enabled: true, persist: true, max_unpinned: 50 }
    }
}

/// Frecency launch counter for a global (`g|id`) or prefix (`p|prefix|id`) key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrecencyEntry {
    pub count: u32,
    pub last_used_epoch: u64,
}

/// Learned URL habit entry for direct browser launches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UrlHabitEntry {
    pub url: String,
    pub count: u32,
    pub last_used_epoch: u64,
}

/// Parsed Win32 global hotkey definition (e.g. `"Ctrl+Space"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotkeySpec {
    pub modifiers: u32,
    pub vk: u32,
}

impl HotkeySpec {
    pub fn parse(spec: &str) -> Option<Self> {
        const MOD_ALT: u32 = 0x0001;
        const MOD_CONTROL: u32 = 0x0002;
        const MOD_SHIFT: u32 = 0x0004;
        const MOD_WIN: u32 = 0x0008;

        let mut modifiers = 0u32;
        let mut vk: Option<u32> = None;

        for raw in spec.split('+') {
            let part = raw.trim().to_ascii_uppercase();
            if part.is_empty() {
                continue;
            }
            match part.as_str() {
                "CTRL" | "CONTROL" => modifiers |= MOD_CONTROL,
                "ALT" => modifiers |= MOD_ALT,
                "SHIFT" => modifiers |= MOD_SHIFT,
                "WIN" | "SUPER" => modifiers |= MOD_WIN,
                "SPACE" => vk = Some(0x20),
                "TAB" => vk = Some(0x09),
                "ENTER" | "RETURN" => vk = Some(0x0D),
                "ESC" | "ESCAPE" => vk = Some(0x1B),
                "BACKSPACE" => vk = Some(0x08),
                "DELETE" | "DEL" => vk = Some(0x2E),
                "INSERT" | "INS" => vk = Some(0x2D),
                "HOME" => vk = Some(0x24),
                "END" => vk = Some(0x23),
                "PGUP" | "PAGEUP" => vk = Some(0x21),
                "PGDN" | "PAGEDOWN" => vk = Some(0x22),
                "UP" => vk = Some(0x26),
                "DOWN" => vk = Some(0x28),
                "LEFT" => vk = Some(0x25),
                "RIGHT" => vk = Some(0x27),
                "OEM_3" | "`" | "~" => vk = Some(0xC0),
                "," => vk = Some(0xBC),
                "." => vk = Some(0xBE),
                "/" => vk = Some(0xBF),
                ";" => vk = Some(0xBA),
                s if s.starts_with('F') && s.len() >= 2 => {
                    if let Ok(n) = s[1..].parse::<u32>()
                        && (1..=24).contains(&n)
                    {
                        vk = Some(0x6F + n);
                    }
                }
                s if s.len() == 1 && s.as_bytes()[0].is_ascii_alphanumeric() => {
                    vk = Some(s.as_bytes()[0] as u32);
                }
                _ => return None,
            }
        }

        let vk = vk?;
        (modifiers != 0).then_some(Self { modifiers, vk })
    }
}
