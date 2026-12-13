pub mod engine;
pub mod transport;
pub mod types;

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use parking_lot::RwLock;
use windows::Win32::Foundation::HWND;
use windows::Win32::Storage::FileSystem::{
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
};
use windows::core::PCWSTR;

use crate::config::{AppConfig, now_epoch_secs};
use crate::win_utils::to_wide_null;

use self::engine::AiEngine;
use self::types::{AiChatSession, AiEvent, AiRole, ChatMessage, MAX_IMAGE_FILE_BYTES};

/// Maximum persisted recent chat sessions retained concurrently in `ai_sessions/`.
const MAX_PERSISTED_SESSIONS: usize = 50;

/// Lightweight summary row used by the `?` recent-chats picker and palette history list.
#[derive(Debug, Clone)]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    pub message_count: usize,
    pub updated_epoch: u64,
    pub last_model_id: Option<String>,
}

/// Disk-backed store for `?` Quick Answer sessions (`ai_sessions/<id>.json`) and
/// temporary pasted/dropped vision attachments (`ai_attachments/`).
pub struct AiSessionStore {
    sessions_dir: PathBuf,
    attachments_dir: PathBuf,
    sessions: RwLock<Vec<AiChatSession>>,
}

impl AiSessionStore {
    pub fn new() -> Self {
        let base_dir = AppConfig::config_path()
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let sessions_dir = base_dir.join("ai_sessions");
        let attachments_dir = base_dir.join("ai_attachments");
        let _ = fs::create_dir_all(&sessions_dir);
        let _ = fs::create_dir_all(&attachments_dir);

        let store = Self {
            sessions_dir,
            attachments_dir,
            sessions: RwLock::new(Vec::new()),
        };
        store.load_and_prune();
        store
    }

    /// Loads valid sessions from disk, deletes sessions older than 24 hours,
    /// enforces the 50-session cap, and removes unreferenced attachment files.
    pub fn load_and_prune(&self) {
        let now = now_epoch_secs();
        let mut loaded = Vec::new();

        if let Ok(entries) = fs::read_dir(&self.sessions_dir) {
            for ent in entries.flatten() {
                let path = ent.path();
                if path.extension().and_then(|e| e.to_str()) != Some("json") {
                    continue;
                }
                match fs::read(&path)
                    .ok()
                    .and_then(|b| serde_json::from_slice::<AiChatSession>(&b).ok())
                {
                    Some(session) if !session.is_expired(now) => loaded.push(session),
                    _ => {
                        let _ = fs::remove_file(&path);
                    }
                }
            }
        }

        loaded.sort_by(|a, b| b.updated_epoch.cmp(&a.updated_epoch));
        if loaded.len() > MAX_PERSISTED_SESSIONS {
            for evicted in loaded.drain(MAX_PERSISTED_SESSIONS..) {
                let _ = fs::remove_file(self.session_path(&evicted.id));
            }
        }

        *self.sessions.write() = loaded;
        self.prune_orphan_attachments();
    }

    /// Lists all active (non-expired) chat sessions ordered newest-first.
    pub fn list_summaries(&self) -> Vec<SessionSummary> {
        self.sessions
            .read()
            .iter()
            .map(|s| SessionSummary {
                id: s.id.clone(),
                title: s.title.clone(),
                message_count: s.messages.len(),
                updated_epoch: s.updated_epoch,
                last_model_id: s.last_model_id.clone(),
            })
            .collect()
    }

    /// Returns a cloned snapshot of a session by ID.
    pub fn get(&self, session_id: &str) -> Option<AiChatSession> {
        self.sessions
            .read()
            .iter()
            .find(|s| s.id == session_id)
            .cloned()
    }

    /// Returns the most recently updated session if one exists.
    pub fn most_recent(&self) -> Option<AiChatSession> {
        self.sessions.read().first().cloned()
    }

    /// Inserts or updates a session in memory and persists it atomically to disk.
    pub fn upsert(&self, mut session: AiChatSession) {
        session.touch();
        let id = session.id.clone();
        let evicted_ids = {
            let mut guard = self.sessions.write();
            if let Some(pos) = guard.iter().position(|s| s.id == id) {
                guard[pos] = session.clone();
            } else {
                guard.push(session.clone());
            }
            guard.sort_by(|a, b| b.updated_epoch.cmp(&a.updated_epoch));
            if guard.len() > MAX_PERSISTED_SESSIONS {
                guard
                    .drain(MAX_PERSISTED_SESSIONS..)
                    .map(|s| s.id)
                    .collect::<Vec<_>>()
            } else {
                Vec::new()
            }
        };

        let _ = self.write_session_file(&session);
        for old_id in evicted_ids {
            let _ = fs::remove_file(self.session_path(&old_id));
        }
        if !self.sessions.read().is_empty() {
            self.prune_orphan_attachments();
        }
    }

    /// Mutates a session in place and optionally flushes it to disk.
    pub fn update_in_place<F>(&self, session_id: &str, persist: bool, mutate: F) -> bool
    where
        F: FnOnce(&mut AiChatSession),
    {
        let snapshot = {
            let mut guard = self.sessions.write();
            let Some(pos) = guard.iter().position(|s| s.id == session_id) else {
                return false;
            };
            mutate(&mut guard[pos]);
            guard[pos].touch();
            let cloned = persist.then(|| guard[pos].clone());
            guard.sort_by(|a, b| b.updated_epoch.cmp(&a.updated_epoch));
            cloned
        };
        if let Some(s) = snapshot {
            let _ = self.write_session_file(&s);
        }
        true
    }

    /// Deletes a single session file and cleans up any orphaned image attachments.
    pub fn delete(&self, session_id: &str) -> bool {
        let removed = {
            let mut guard = self.sessions.write();
            if let Some(pos) = guard.iter().position(|s| s.id == session_id) {
                guard.remove(pos);
                true
            } else {
                false
            }
        };
        if removed {
            let _ = fs::remove_file(self.session_path(session_id));
            self.prune_orphan_attachments();
        }
        removed
    }

    /// Deletes all persisted sessions and temporary attachments.
    pub fn clear_all(&self) {
        let ids: Vec<String> = {
            let mut guard = self.sessions.write();
            let out = guard.iter().map(|s| s.id.clone()).collect();
            guard.clear();
            out
        };
        for id in ids {
            let _ = fs::remove_file(self.session_path(&id));
        }
        self.prune_orphan_attachments();
    }

    /// Stages a pasted PNG buffer or dropped image file into `ai_attachments/` so it
    /// remains readable across multi-turn follow-ups until the session expires.
    pub fn stage_attachment_bytes(&self, bytes: &[u8], ext: &str) -> Result<PathBuf, String> {
        if bytes.is_empty() {
            return Err("Image attachment is empty".to_string());
        }
        if bytes.len() as u64 > MAX_IMAGE_FILE_BYTES {
            return Err("Image attachment exceeds 12 MB limit".to_string());
        }
        let clean_ext = match ext.trim().trim_start_matches('.').to_ascii_lowercase().as_str() {
            "jpg" | "jpeg" => "jpg",
            "webp" => "webp",
            "gif" => "gif",
            "bmp" => "bmp",
            _ => "png",
        };
        let _ = fs::create_dir_all(&self.attachments_dir);
        let stamp = now_epoch_secs();
        let hash = fnv1a_64(bytes);
        let dest = self
            .attachments_dir
            .join(format!("att_{stamp}_{:08x}.{clean_ext}", (hash & 0xFFFF_FFFF) as u32));
        atomic_write_bytes(&dest, bytes)?;
        Ok(dest)
    }

    /// Copies a user-selected or drag-and-dropped local image into `ai_attachments/`.
    pub fn stage_attachment_file(&self, src_path: &Path) -> Result<PathBuf, String> {
        let meta = fs::metadata(src_path)
            .map_err(|e| format!("Cannot access image {}: {e}", src_path.display()))?;
        if meta.len() > MAX_IMAGE_FILE_BYTES {
            return Err("Image attachment exceeds 12 MB limit".to_string());
        }
        let bytes = fs::read(src_path)
            .map_err(|e| format!("Cannot read image {}: {e}", src_path.display()))?;
        let ext = src_path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("png");
        self.stage_attachment_bytes(&bytes, ext)
    }

    fn session_path(&self, session_id: &str) -> PathBuf {
        let safe: String = session_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
            .collect();
        self.sessions_dir.join(format!("{safe}.json"))
    }

    fn write_session_file(&self, session: &AiChatSession) -> Result<(), String> {
        let _ = fs::create_dir_all(&self.sessions_dir);
        let json = serde_json::to_vec_pretty(session)
            .map_err(|e| format!("Failed serializing AI session: {e}"))?;
        atomic_write_bytes(&self.session_path(&session.id), &json)
    }

    fn prune_orphan_attachments(&self) {
        let referenced: HashSet<PathBuf> = self
            .sessions
            .read()
            .iter()
            .flat_map(|s| s.messages.iter())
            .flat_map(|m| m.image_paths.iter().cloned())
            .collect();

        if let Ok(entries) = fs::read_dir(&self.attachments_dir) {
            for ent in entries.flatten() {
                let path = ent.path();
                if path.is_file() && !referenced.contains(&path) {
                    let _ = fs::remove_file(path);
                }
            }
        }
    }
}

impl Default for AiSessionStore {
    fn default() -> Self {
        Self::new()
    }
}

/// High-level coordinator pairing `AiEngine` (WinHTTP workers + failover) with
/// `AiSessionStore` (24-hour persisted sessions + live streaming message state).
pub struct AiRuntime {
    pub engine: AiEngine,
    pub store: AiSessionStore,
    active_session_id: RwLock<Option<String>>,
    status_banner: RwLock<Option<String>>,
}

impl AiRuntime {
    pub fn new(notify_hwnd: HWND, shutdown_flag: Arc<AtomicBool>) -> Self {
        let store = AiSessionStore::new();
        let initial_id = store.most_recent().map(|s| s.id);
        Self {
            engine: AiEngine::new(notify_hwnd, shutdown_flag),
            store,
            active_session_id: RwLock::new(initial_id),
            status_banner: RwLock::new(None),
        }
    }

    pub fn active_session(&self) -> Option<AiChatSession> {
        let id = self.active_session_id.read().clone()?;
        self.store.get(&id)
    }

    pub fn active_session_id(&self) -> Option<String> {
        self.active_session_id.read().clone()
    }

    pub fn status_banner(&self) -> Option<String> {
        self.status_banner.read().clone()
    }

    pub fn is_generating(&self) -> bool {
        self.engine.is_generating()
    }

    /// Starts a fresh empty `?` chat context (`Ctrl+N`), cancelling any active stream.
    pub fn start_new_chat(&self) {
        self.engine.cancel_active();
        *self.active_session_id.write() = None;
        *self.status_banner.write() = None;
    }

    /// Switches the active `?` view to an existing recent session.
    pub fn select_session(&self, session_id: &str) -> bool {
        if self.store.get(session_id).is_none() {
            return false;
        }
        self.engine.cancel_active();
        *self.active_session_id.write() = Some(session_id.to_string());
        *self.status_banner.write() = None;
        true
    }

    /// Deletes a session; clears `active_session_id` if it was currently selected.
    pub fn delete_session(&self, session_id: &str) {
        if self.active_session_id.read().as_deref() == Some(session_id) {
            self.engine.cancel_active();
            *self.active_session_id.write() = None;
        }
        self.store.delete(session_id);
    }

    /// Persists the current unsent input draft and optional quoted reply snippet on the active session.
    pub fn save_draft(&self, draft: &str, quoted_reply: Option<String>) {
        if let Some(id) = self.active_session_id.read().clone() {
            self.store.update_in_place(&id, true, |s| {
                s.unsent_draft = draft.to_string();
                s.quoted_reply = quoted_reply;
            });
        }
    }

    /// Submits a user prompt (optionally with staged vision images and a quoted reply block)
    /// into the active session (or creates a new session) and launches background streaming.
    pub fn submit_prompt(
        &self,
        prompt: &str,
        image_paths: Vec<PathBuf>,
        quoted_reply: Option<&str>,
        cfg: &AppConfig,
    ) -> Result<u64, String> {
        let clean_prompt = prompt.trim();
        if clean_prompt.is_empty() && image_paths.is_empty() {
            return Err("Prompt cannot be empty".to_string());
        }

        let composed = match quoted_reply.map(str::trim).filter(|q| !q.is_empty()) {
            Some(quote) => format!("> {}\n\n{clean_prompt}", quote.replace('\n', "\n> ")),
            None => clean_prompt.to_string(),
        };

        let active_model = cfg.active_ai_model();
        let active_model_id = active_model.map(|m| m.id.clone());
        let active_model_label = active_model
            .map(|m| m.label.clone())
            .unwrap_or_else(|| "AI".to_string());

        let mut session = self
            .active_session()
            .unwrap_or_else(|| AiChatSession::new(clean_prompt, active_model_id.clone()));

        if session.messages.is_empty() {
            session.title = AiChatSession::new(clean_prompt, active_model_id.clone()).title;
        }
        session.last_model_id = active_model_id;
        session.unsent_draft.clear();
        session.quoted_reply = None;

        session
            .messages
            .push(ChatMessage::user(composed, image_paths));
        let history_for_wire = session.messages.clone();
        session
            .messages
            .push(ChatMessage::assistant_placeholder(active_model_label));

        let session_id = session.id.clone();
        self.store.upsert(session);
        *self.active_session_id.write() = Some(session_id.clone());
        *self.status_banner.write() = Some("Connecting…".to_string());

        self.engine.send_chat(session_id, history_for_wire, cfg)
    }

    /// Regenerates the latest assistant turn in the active session using the currently active model.
    pub fn retry_last_turn(&self, cfg: &AppConfig) -> Result<u64, String> {
        let mut session = self
            .active_session()
            .ok_or_else(|| "No active chat session to retry".to_string())?;

        // Drop trailing assistant placeholder/response so the last user turn is re-dispatched.
        if session
            .messages
            .last()
            .is_some_and(|m| m.role == AiRole::Assistant)
        {
            session.messages.pop();
        }
        if session.messages.is_empty() {
            return Err("No prompt to retry".to_string());
        }

        let model_label = cfg
            .active_ai_model()
            .map(|m| m.label.clone())
            .unwrap_or_else(|| "AI".to_string());
        let history_for_wire = session.messages.clone();
        session
            .messages
            .push(ChatMessage::assistant_placeholder(model_label));

        let session_id = session.id.clone();
        self.store.upsert(session);
        *self.status_banner.write() = Some("Retrying…".to_string());

        self.engine.send_chat(session_id, history_for_wire, cfg)
    }

    pub fn cancel_active(&self) {
        self.engine.cancel_active();
    }

    /// Drains all pending `AiEvent`s from `AiEngine`, updates persisted session state,
    /// and returns the events so the UI layer can refresh banners or Settings test status.
    pub fn poll_events(&self) -> Vec<AiEvent> {
        let drained = self.engine.drain_events();
        for ev in &drained {
            match ev {
                AiEvent::Started {
                    session_id,
                    model_id,
                    model_label,
                    ..
                } => {
                    *self.status_banner.write() = Some(format!("Streaming from {model_label}…"));
                    self.store.update_in_place(session_id, false, |s| {
                        s.last_model_id = Some(model_id.clone());
                        if let Some(last) = s.messages.last_mut()
                            && last.role == AiRole::Assistant
                        {
                            last.model_label = Some(model_label.clone());
                        }
                    });
                }
                AiEvent::Failover {
                    session_id,
                    from_label,
                    to_label,
                    ..
                } => {
                    *self.status_banner.write() =
                        Some(format!("{from_label} unavailable → switching to {to_label}…"));
                    self.store.update_in_place(session_id, false, |s| {
                        if let Some(last) = s.messages.last_mut()
                            && last.role == AiRole::Assistant
                        {
                            last.model_label = Some(to_label.clone());
                        }
                    });
                }
                AiEvent::Delta {
                    session_id, text, ..
                } => {
                    self.store.update_in_place(session_id, false, |s| {
                        if let Some(last) = s.messages.last_mut()
                            && last.role == AiRole::Assistant
                        {
                            last.content.push_str(text);
                        }
                    });
                }
                AiEvent::ReasoningDelta {
                    session_id, text, ..
                } => {
                    self.store.update_in_place(session_id, false, |s| {
                        if let Some(last) = s.messages.last_mut()
                            && last.role == AiRole::Assistant
                        {
                            last.reasoning.push_str(text);
                        }
                    });
                }
                AiEvent::Completed {
                    session_id,
                    model_id,
                    model_label,
                    elapsed_ms,
                    ..
                } => {
                    let secs = (*elapsed_ms as f32) / 1000.0;
                    *self.status_banner.write() = Some(format!("{model_label} • {secs:.1}s"));
                    self.store.update_in_place(session_id, true, |s| {
                        s.last_model_id = Some(model_id.clone());
                        if let Some(last) = s.messages.last_mut()
                            && last.role == AiRole::Assistant
                        {
                            last.model_label = Some(model_label.clone());
                        }
                    });
                }
                AiEvent::Error {
                    session_id,
                    message,
                    ..
                } => {
                    *self.status_banner.write() = Some(format!("Error: {message}"));
                    self.store.update_in_place(session_id, true, |s| {
                        if let Some(last) = s.messages.last_mut()
                            && last.role == AiRole::Assistant
                            && last.content.trim().is_empty()
                        {
                            last.content = format!("**Error:** {message}");
                        }
                    });
                }
                AiEvent::Cancelled { session_id, .. } => {
                    *self.status_banner.write() = Some("Stopped".to_string());
                    self.store.update_in_place(session_id, true, |s| {
                        if let Some(last) = s.messages.last_mut()
                            && last.role == AiRole::Assistant
                            && last.content.trim().is_empty()
                        {
                            s.messages.pop();
                        }
                    });
                }
                AiEvent::TestConnectionResult { .. } => {}
            }
        }
        drained
    }

    pub fn clear_cooldowns(&self) {
        self.engine.clear_cooldowns();
    }
}

fn atomic_write_bytes(dest: &Path, data: &[u8]) -> Result<(), String> {
    let tmp = dest.with_extension("tmp");
    fs::write(&tmp, data).map_err(|e| format!("temp write failed: {e}"))?;
    let src_w = to_wide_null(&tmp.to_string_lossy());
    let dst_w = to_wide_null(&dest.to_string_lossy());
    unsafe {
        MoveFileExW(
            PCWSTR(src_w.as_ptr()),
            PCWSTR(dst_w.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    }
    .map_err(|e| format!("MoveFileExW failed: {e}"))
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}
