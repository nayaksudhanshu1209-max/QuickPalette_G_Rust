use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use serde::{Deserialize, Serialize};

use crate::config::now_epoch_secs;

/// Maximum raw image file size accepted for base64 vision encoding (12 MB).
pub const MAX_IMAGE_FILE_BYTES: u64 = 12 * 1024 * 1024;
/// Retention window for persisted AI chat sessions before 24-hour automatic cleanup.
pub const AI_SESSION_RETENTION_SECS: u64 = 24 * 60 * 60;

/// Conversation turn role matching OpenAI Chat Completions wire values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AiRole {
    System,
    User,
    Assistant,
}

/// Single persisted turn inside an AI chat session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: String,
    pub role: AiRole,
    pub content: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reasoning: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub image_paths: Vec<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_label: Option<String>,
    pub timestamp_epoch: u64,
}

impl ChatMessage {
    pub fn user(content: String, image_paths: Vec<PathBuf>) -> Self {
        let ts = now_epoch_secs();
        Self {
            id: format!("u_{ts}_{:x}", content.len()),
            role: AiRole::User,
            content,
            reasoning: String::new(),
            image_paths,
            model_label: None,
            timestamp_epoch: ts,
        }
    }

    pub fn assistant_placeholder(model_label: String) -> Self {
        let ts = now_epoch_secs();
        Self {
            id: format!("a_{ts}"),
            role: AiRole::Assistant,
            content: String::new(),
            reasoning: String::new(),
            image_paths: Vec::new(),
            model_label: Some(model_label),
            timestamp_epoch: ts,
        }
    }
}

/// Persisted `?` Quick Answer chat session stored in `ai_sessions/<id>.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiChatSession {
    pub id: String,
    pub title: String,
    pub created_epoch: u64,
    pub updated_epoch: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_model_id: Option<String>,
    #[serde(default)]
    pub messages: Vec<ChatMessage>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub unsent_draft: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quoted_reply: Option<String>,
}

impl AiChatSession {
    pub fn new(first_prompt: &str, model_id: Option<String>) -> Self {
        let now = now_epoch_secs();
        let id = format!("chat_{now}_{:06x}", fnv1a_32(first_prompt.as_bytes()) & 0xFF_FFFF);
        Self {
            id,
            title: derive_chat_title(first_prompt),
            created_epoch: now,
            updated_epoch: now,
            last_model_id: model_id,
            messages: Vec::new(),
            unsent_draft: String::new(),
            quoted_reply: None,
        }
    }

    pub fn is_expired(&self, now: u64) -> bool {
        now.saturating_sub(self.updated_epoch) > AI_SESSION_RETENTION_SECS
    }

    pub fn touch(&mut self) {
        self.updated_epoch = now_epoch_secs();
    }
}

/// Events pushed by background WinHTTP AI workers and consumed on the UI thread via `wm::AI_EVENT`.
#[derive(Debug, Clone)]
pub enum AiEvent {
    Started {
        request_id: u64,
        session_id: String,
        model_id: String,
        model_label: String,
    },
    Failover {
        request_id: u64,
        session_id: String,
        from_label: String,
        to_label: String,
        reason: String,
    },
    Delta {
        request_id: u64,
        session_id: String,
        text: String,
    },
    ReasoningDelta {
        request_id: u64,
        session_id: String,
        text: String,
    },
    Completed {
        request_id: u64,
        session_id: String,
        model_id: String,
        model_label: String,
        elapsed_ms: u64,
    },
    Error {
        request_id: u64,
        session_id: String,
        message: String,
        retryable: bool,
    },
    Cancelled {
        request_id: u64,
        session_id: String,
    },
    TestConnectionResult {
        model_id: String,
        ok: bool,
        latency_ms: u64,
        detail: String,
    },
}

/// Classification of upstream provider failures driving cross-provider failover & cooldowns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderErrorKind {
    RateLimited,
    AuthFailed,
    ModelNotFound,
    ServerError,
    NetworkOrTimeout,
    BadRequest,
    Cancelled,
}

impl ProviderErrorKind {
    /// Whether the engine should automatically fail over to the next configured BYOM profile.
    pub fn should_failover(self) -> bool {
        matches!(
            self,
            Self::RateLimited
                | Self::AuthFailed
                | Self::ModelNotFound
                | Self::ServerError
                | Self::NetworkOrTimeout
        )
    }

    /// Cooldown duration applied to the failing profile before retrying it automatically.
    pub fn cooldown_duration(self) -> Duration {
        match self {
            Self::RateLimited => Duration::from_secs(60),
            Self::AuthFailed | Self::ModelNotFound => Duration::from_secs(300),
            Self::ServerError => Duration::from_secs(30),
            Self::NetworkOrTimeout => Duration::from_secs(20),
            Self::BadRequest | Self::Cancelled => Duration::ZERO,
        }
    }
}

/// Structured error returned by the WinHTTP OpenAI-compatible transport layer.
#[derive(Debug, Clone)]
pub struct ProviderError {
    pub kind: ProviderErrorKind,
    pub status_code: Option<u16>,
    pub message: String,
}

impl ProviderError {
    pub fn new(kind: ProviderErrorKind, status_code: Option<u16>, message: impl Into<String>) -> Self {
        Self {
            kind,
            status_code,
            message: message.into(),
        }
    }

    pub fn from_http(status: u16, body: &str) -> Self {
        let extracted = extract_api_error_message(body)
            .unwrap_or_else(|| format!("HTTP {status} from provider"));
        let kind = match status {
            401 | 403 => ProviderErrorKind::AuthFailed,
            404 => ProviderErrorKind::ModelNotFound,
            429 => ProviderErrorKind::RateLimited,
            500..=599 => ProviderErrorKind::ServerError,
            400 | 422 => ProviderErrorKind::BadRequest,
            _ => ProviderErrorKind::ServerError,
        };
        Self::new(kind, Some(status), extracted)
    }
}

// --- OpenAI Chat Completions Wire Payload (temperature intentionally omitted) ---

#[derive(Debug, Serialize)]
pub struct WireChatRequest {
    pub model: String,
    pub messages: Vec<WireMessage>,
    pub stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_completion_tokens: Option<u32>,
}

#[derive(Debug, Serialize)]
pub struct WireMessage {
    pub role: AiRole,
    pub content: WireContent,
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum WireContent {
    Text(String),
    Parts(Vec<WireContentPart>),
}

#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WireContentPart {
    Text { text: String },
    ImageUrl { image_url: WireImageUrl },
}

#[derive(Debug, Serialize)]
pub struct WireImageUrl {
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<&'static str>,
}

/// Builds a wire-ready OpenAI Chat Completions payload (omitting `temperature` completely).
pub fn build_wire_request(
    model_name: &str,
    system_prompt: &str,
    history: &[ChatMessage],
    stream: bool,
    max_completion_tokens: Option<u32>,
) -> Result<WireChatRequest, String> {
    let mut wire_msgs = Vec::with_capacity(history.len() + 1);
    let sys = system_prompt.trim();
    if !sys.is_empty() {
        wire_msgs.push(WireMessage {
            role: AiRole::System,
            content: WireContent::Text(sys.to_string()),
        });
    }

    for msg in history {
        if msg.role == AiRole::Assistant && msg.content.trim().is_empty() {
            continue;
        }
        let content = if msg.role == AiRole::User && !msg.image_paths.is_empty() {
            let mut parts = Vec::with_capacity(msg.image_paths.len() + 1);
            if !msg.content.trim().is_empty() {
                parts.push(WireContentPart::Text {
                    text: msg.content.clone(),
                });
            }
            for path in &msg.image_paths {
                let data_url = encode_image_data_url(path)?;
                parts.push(WireContentPart::ImageUrl {
                    image_url: WireImageUrl {
                        url: data_url,
                        detail: Some("auto"),
                    },
                });
            }
            WireContent::Parts(parts)
        } else {
            WireContent::Text(msg.content.clone())
        };
        wire_msgs.push(WireMessage {
            role: msg.role,
            content,
        });
    }

    Ok(WireChatRequest {
        model: model_name.trim().to_string(),
        messages: wire_msgs,
        stream,
        max_completion_tokens,
    })
}

/// Encodes a local image file into a `data:<mime>;base64,...` URI for multi-modal models.
pub fn encode_image_data_url(path: &Path) -> Result<String, String> {
    let meta = fs::metadata(path).map_err(|e| format!("cannot read image {}: {e}", path.display()))?;
    if meta.len() > MAX_IMAGE_FILE_BYTES {
        return Err(format!("image exceeds 12 MB limit: {}", path.display()));
    }
    let bytes = fs::read(path).map_err(|e| format!("failed reading image {}: {e}", path.display()))?;
    let mime = match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("bmp") => "image/bmp",
        _ => "image/png",
    };
    Ok(format!("data:{mime};base64,{}", BASE64_STD.encode(&bytes)))
}

// --- Streaming SSE Chunk Deserialization ---

#[derive(Debug, Deserialize)]
pub struct SseChunk {
    #[serde(default)]
    pub choices: Vec<SseChoice>,
    #[serde(default)]
    pub error: Option<SseErrorObject>,
}

#[derive(Debug, Deserialize)]
pub struct SseChoice {
    #[serde(default)]
    pub delta: SseDelta,
    #[serde(default)]
    pub message: Option<SseDelta>,
    #[serde(default)]
    pub finish_reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct SseDelta {
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub reasoning_content: Option<String>,
    #[serde(default)]
    pub reasoning: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SseErrorObject {
    #[serde(default)]
    pub message: Option<String>,
}

/// Parses a single SSE `data:` JSON payload into `(content_delta, reasoning_delta, error_msg)`.
pub fn parse_sse_json_payload(json_str: &str) -> (Option<String>, Option<String>, Option<String>) {
    let Ok(chunk) = serde_json::from_str::<SseChunk>(json_str) else {
        return (None, None, None);
    };
    if let Some(err) = chunk.error.and_then(|e| e.message) {
        return (None, None, Some(err));
    }
    let Some(choice) = chunk.choices.into_iter().next() else {
        return (None, None, None);
    };
    let delta = if choice.delta.content.is_some()
        || choice.delta.reasoning_content.is_some()
        || choice.delta.reasoning.is_some()
    {
        choice.delta
    } else {
        choice.message.unwrap_or_default()
    };

    let text = delta.content.filter(|s| !s.is_empty());
    let reasoning = delta
        .reasoning_content
        .or(delta.reasoning)
        .filter(|s| !s.is_empty());
    (text, reasoning, None)
}

/// Parsed and security-validated WinHTTP target endpoint.
#[derive(Debug, Clone)]
pub struct ParsedEndpoint {
    pub secure: bool,
    pub host: String,
    pub port: u16,
    pub path_and_query: String,
}

/// Validates that an endpoint uses `https://` for remote hosts or `http://` strictly for
/// loopback (`localhost`, `127.0.0.1`, `[::1]`) and parses host, port, and request path.
pub fn parse_and_validate_endpoint(raw_url: &str) -> Result<ParsedEndpoint, String> {
    let trimmed = raw_url.trim();
    let (secure, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        (false, r)
    } else {
        return Err("Endpoint URL must start with https:// (or http://localhost)".to_string());
    };

    let (authority, path_part) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/v1/chat/completions"),
    };
    if authority.is_empty() || authority.contains('@') {
        return Err("Invalid endpoint host".to_string());
    }

    let (host, port) = split_host_port(authority, if secure { 443 } else { 80 })?;
    let host_lower = host.to_ascii_lowercase();
    let is_loopback = host_lower == "localhost"
        || host_lower == "127.0.0.1"
        || host_lower == "::1"
        || host_lower == "[::1]";

    if !secure && !is_loopback {
        return Err("Plain http:// is only allowed for localhost/127.0.0.1; use https://".to_string());
    }

    let clean_path = if path_part.is_empty() || path_part == "/" {
        "/v1/chat/completions".to_string()
    } else {
        path_part.to_string()
    };

    Ok(ParsedEndpoint {
        secure,
        host: host.trim_matches(|c| c == '[' || c == ']').to_string(),
        port,
        path_and_query: clean_path,
    })
}

fn split_host_port(authority: &str, default_port: u16) -> Result<(&str, u16), String> {
    if let Some(rest) = authority.strip_prefix('[') {
        let end = rest.find(']').ok_or_else(|| "Unclosed IPv6 host bracket".to_string())?;
        let host = &authority[..=end + 1];
        let tail = &rest[end + 1..];
        if let Some(p_str) = tail.strip_prefix(':') {
            let port = p_str.parse::<u16>().map_err(|_| "Invalid port number".to_string())?;
            return Ok((host, port));
        }
        return Ok((host, default_port));
    }
    if let Some((h, p_str)) = authority.rsplit_once(':') {
        let port = p_str.parse::<u16>().map_err(|_| "Invalid port number".to_string())?;
        return Ok((h, port));
    }
    Ok((authority, default_port))
}

fn extract_api_error_message(body: &str) -> Option<String> {
    let val: serde_json::Value = serde_json::from_str(body).ok()?;
    let msg = val
        .get("error")
        .and_then(|e| e.get("message").or(Some(e)))
        .and_then(|m| m.as_str())
        .or_else(|| val.get("message").and_then(|m| m.as_str()))?;
    let trimmed = msg.trim();
    (!trimmed.is_empty()).then(|| trimmed.chars().take(240).collect())
}

fn derive_chat_title(prompt: &str) -> String {
    let single: String = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
    if single.is_empty() {
        return "New Chat".to_string();
    }
    if single.chars().count() <= 48 {
        single
    } else {
        format!("{}…", single.chars().take(47).collect::<String>())
    }
}

fn fnv1a_32(bytes: &[u8]) -> u32 {
    let mut h = 0x811c_9dc5u32;
    for &b in bytes {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}
