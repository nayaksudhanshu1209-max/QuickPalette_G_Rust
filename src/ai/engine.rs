use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use parking_lot::{Mutex, RwLock};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{IsWindow, PostMessageW};

use crate::config::dpapi::dpapi_decrypt;
use crate::config::{AiModelProfile, AppConfig};
use crate::hooks::wm;

use super::transport::{StreamDelta, TransportRequest, stream_chat_completion, test_connection};
use super::types::{
    AiEvent, ChatMessage, ProviderError, ProviderErrorKind, build_wire_request,
};

const DEFAULT_RECEIVE_TIMEOUT_MS: i32 = 45_000;
/// Minimum interval between `PostMessageW(wm::AI_EVENT)` wakeups during token streaming (~60 FPS).
const STREAM_POST_COALESCE_MS: u64 = 16;

/// Zero-on-drop wrapper for plaintext API keys decrypted from DPAPI at request time.
struct ZeroizingSecret(String);

impl ZeroizingSecret {
    fn from_encrypted(dpapi_b64: &str) -> Result<Self, String> {
        let trimmed = dpapi_b64.trim();
        if trimmed.is_empty() {
            return Ok(Self(String::new()));
        }
        let plain = dpapi_decrypt(trimmed)?;
        Ok(Self(plain))
    }

    fn as_str(&self) -> &str {
        &self.0
    }
}

impl Drop for ZeroizingSecret {
    fn drop(&mut self) {
        // SAFETY: Overwriting UTF-8 string buffer bytes with zeros preserves valid UTF-8 (`\0`).
        unsafe {
            for b in self.0.as_bytes_mut() {
                std::ptr::write_volatile(b, 0);
            }
        }
        self.0.clear();
    }
}

/// Snapshot of a single configured BYOM profile ready for worker execution.
#[derive(Debug, Clone)]
struct CandidateProfile {
    id: String,
    label: String,
    model_name: String,
    endpoint_url: String,
    api_key_dpapi: String,
    system_prompt: String,
    max_completion_tokens: Option<u32>,
}

impl From<&AiModelProfile> for CandidateProfile {
    fn from(p: &AiModelProfile) -> Self {
        Self {
            id: p.id.clone(),
            label: p.label.clone(),
            model_name: p.model_request_name.clone(),
            endpoint_url: p.server_endpoint.clone(),
            api_key_dpapi: p.api_key_enc.clone().unwrap_or_default(),
            system_prompt: p.system_prompt.clone().unwrap_or_default(),
            max_completion_tokens: None,
        }
    }
}

/// Active in-flight generation handle supporting instant cancellation (`Esc` / `Ctrl+N` / shutdown).
struct ActiveGeneration {
    request_id: u64,
    session_id: String,
    cancel_flag: Arc<AtomicBool>,
}

/// Thread-safe BYOM AI engine managing streaming workers, failover cooldowns, and UI event delivery.
pub struct AiEngine {
    notify_hwnd: usize,
    shutdown_flag: Arc<AtomicBool>,
    next_request_id: AtomicU64,
    active_gen: Mutex<Option<ActiveGeneration>>,
    cooldowns: Arc<RwLock<HashMap<String, Instant>>>,
    events: Arc<Mutex<VecDeque<AiEvent>>>,
    notify_pending: Arc<AtomicBool>,
}

impl AiEngine {
    pub fn new(notify_hwnd: HWND, shutdown_flag: Arc<AtomicBool>) -> Self {
        Self {
            notify_hwnd: notify_hwnd.0 as usize,
            shutdown_flag,
            next_request_id: AtomicU64::new(1),
            active_gen: Mutex::new(None),
            cooldowns: Arc::new(RwLock::new(HashMap::new())),
            events: Arc::new(Mutex::new(VecDeque::with_capacity(64))),
            notify_pending: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Drains all queued `AiEvent`s on the UI thread when `wm::AI_EVENT` arrives.
    pub fn drain_events(&self) -> Vec<AiEvent> {
        self.notify_pending.store(false, Ordering::Release);
        let mut guard = self.events.lock();
        guard.drain(..).collect()
    }

    /// Returns `true` if a streaming AI generation is currently in flight.
    pub fn is_generating(&self) -> bool {
        self.active_gen
            .lock()
            .as_ref()
            .is_some_and(|g| !g.cancel_flag.load(Ordering::Acquire))
    }

    /// Returns the active generation's `(request_id, session_id)` if running.
    pub fn active_request(&self) -> Option<(u64, String)> {
        self.active_gen
            .lock()
            .as_ref()
            .map(|g| (g.request_id, g.session_id.clone()))
    }

    /// Cancels any currently streaming request cooperatively.
    pub fn cancel_active(&self) {
        if let Some(active) = self.active_gen.lock().take() {
            active.cancel_flag.store(true, Ordering::Release);
            push_and_notify(
                &self.events,
                &self.notify_pending,
                self.notify_hwnd,
                AiEvent::Cancelled {
                    request_id: active.request_id,
                    session_id: active.session_id,
                },
            );
        }
    }

    /// Clears all provider cooldowns (e.g. after editing model profiles or clicking Reload).
    pub fn clear_cooldowns(&self) {
        self.cooldowns.write().clear();
    }

    /// Spawns a background streaming chat-completion worker with automatic cross-provider failover.
    /// Returns the monotonically increasing `request_id` on launch.
    pub fn send_chat(
        &self,
        session_id: String,
        history: Vec<ChatMessage>,
        cfg: &AppConfig,
    ) -> Result<u64, String> {
        let candidates = order_failover_candidates(cfg, &self.cooldowns.read());
        if candidates.is_empty() {
            return Err(
                "No AI models configured. Open Settings (Ctrl+,) -> AI Models to add an endpoint."
                    .to_string(),
            );
        }

        // Cancel any previous in-flight generation before starting a new turn.
        self.cancel_active();

        let request_id = self.next_request_id.fetch_add(1, Ordering::AcqRel);
        let cancel_flag = Arc::new(AtomicBool::new(false));
        *self.active_gen.lock() = Some(ActiveGeneration {
            request_id,
            session_id: session_id.clone(),
            cancel_flag: Arc::clone(&cancel_flag),
        });

        let system_prompt = String::new();
        let allow_failover = cfg.ai.auto_fallback;
        let events = Arc::clone(&self.events);
        let notify_pending = Arc::clone(&self.notify_pending);
        let cooldowns = Arc::clone(&self.cooldowns);
        let shutdown = Arc::clone(&self.shutdown_flag);
        let hwnd_raw = self.notify_hwnd;

        thread::Builder::new()
            .name(format!("qp-ai-req-{request_id}"))
            .spawn(move || {
                run_streaming_job(
                    request_id,
                    session_id,
                    system_prompt,
                    history,
                    candidates,
                    allow_failover,
                    cancel_flag,
                    shutdown,
                    cooldowns,
                    events,
                    notify_pending,
                    hwnd_raw,
                );
            })
            .map_err(|e| format!("Failed to spawn AI worker thread: {e}"))?;

        Ok(request_id)
    }

    /// Runs an asynchronous `Test Connection` probe for the Settings modal without blocking the UI.
    pub fn spawn_test_connection(
        &self,
        model_id: String,
        endpoint_url: String,
        model_name: String,
        raw_or_dpapi_key: String,
        key_is_dpapi: bool,
    ) {
        let events = Arc::clone(&self.events);
        let notify_pending = Arc::clone(&self.notify_pending);
        let shutdown = Arc::clone(&self.shutdown_flag);
        let hwnd_raw = self.notify_hwnd;

        let _ = thread::Builder::new()
            .name("qp-ai-test-conn".to_string())
            .spawn(move || {
                let secret = if key_is_dpapi {
                    match ZeroizingSecret::from_encrypted(&raw_or_dpapi_key) {
                        Ok(s) => s,
                        Err(e) => {
                            push_and_notify(
                                &events,
                                &notify_pending,
                                hwnd_raw,
                                AiEvent::TestConnectionResult {
                                    model_id,
                                    ok: false,
                                    latency_ms: 0,
                                    detail: format!("DPAPI key decrypt failed: {e}"),
                                },
                            );
                            return;
                        }
                    }
                } else {
                    ZeroizingSecret(raw_or_dpapi_key)
                };

                let event = match test_connection(&endpoint_url, &model_name, secret.as_str(), &shutdown) {
                    Ok((latency_ms, detail)) => AiEvent::TestConnectionResult {
                        model_id,
                        ok: true,
                        latency_ms,
                        detail,
                    },
                    Err(err) => AiEvent::TestConnectionResult {
                        model_id,
                        ok: false,
                        latency_ms: 0,
                        detail: err,
                    },
                };
                push_and_notify(&events, &notify_pending, hwnd_raw, event);
            });
    }
}

#[allow(clippy::too_many_arguments)]
fn run_streaming_job(
    request_id: u64,
    session_id: String,
    system_prompt: String,
    history: Vec<ChatMessage>,
    candidates: Vec<CandidateProfile>,
    allow_failover: bool,
    cancel_flag: Arc<AtomicBool>,
    shutdown_flag: Arc<AtomicBool>,
    cooldowns: Arc<RwLock<HashMap<String, Instant>>>,
    events: Arc<Mutex<VecDeque<AiEvent>>>,
    notify_pending: Arc<AtomicBool>,
    hwnd_raw: usize,
) {
    let combined_cancel = CombinedCancel::new(&cancel_flag, &shutdown_flag);
    let max_attempts = if allow_failover { candidates.len() } else { 1 };
    let mut last_error: Option<ProviderError> = None;

    for idx in 0..max_attempts {
        if combined_cancel.is_cancelled() {
            return;
        }
        let profile = &candidates[idx];

        if idx == 0 {
            push_and_notify(
                &events,
                &notify_pending,
                hwnd_raw,
                AiEvent::Started {
                    request_id,
                    session_id: session_id.clone(),
                    model_id: profile.id.clone(),
                    model_label: profile.label.clone(),
                },
            );
        }

        let started = Instant::now();
        let secret = match ZeroizingSecret::from_encrypted(&profile.api_key_dpapi) {
            Ok(s) => s,
            Err(e) => {
                let err = ProviderError::new(
                    ProviderErrorKind::AuthFailed,
                    None,
                    format!("API key decryption failed for {}: {e}", profile.label),
                );
                apply_cooldown(&cooldowns, &profile.id, err.kind);
                last_error = Some(err);
                if idx + 1 < max_attempts {
                    emit_failover(
                        &events,
                        &notify_pending,
                        hwnd_raw,
                        request_id,
                        &session_id,
                        &profile.label,
                        &candidates[idx + 1].label,
                        "DPAPI decrypt error",
                    );
                }
                continue;
            }
        };

        let eff_sys = if profile.system_prompt.trim().is_empty() {
            system_prompt.as_str()
        } else {
            profile.system_prompt.as_str()
        };
        let payload = match build_wire_request(
            &profile.model_name,
            eff_sys,
            &history,
            true,
            profile.max_completion_tokens,
        ) {
            Ok(p) => p,
            Err(msg) => {
                push_and_notify(
                    &events,
                    &notify_pending,
                    hwnd_raw,
                    AiEvent::Error {
                        request_id,
                        session_id,
                        message: msg,
                        retryable: false,
                    },
                );
                return;
            }
        };

        let req = TransportRequest {
            endpoint_url: &profile.endpoint_url,
            api_key: secret.as_str(),
            payload: &payload,
            receive_timeout_ms: DEFAULT_RECEIVE_TIMEOUT_MS,
        };

        let mut received_any_output = false;
        let mut last_post = Instant::now() - Duration::from_millis(STREAM_POST_COALESCE_MS);
        let worker_cancel = Arc::new(AtomicBool::new(false));

        let res = stream_chat_completion(&req, &worker_cancel, |delta| {
            if combined_cancel.is_cancelled() {
                worker_cancel.store(true, Ordering::Release);
                return;
            }
            received_any_output = true;
            let ev = match delta {
                StreamDelta::Content(t) => AiEvent::Delta {
                    request_id,
                    session_id: session_id.clone(),
                    text: t.to_string(),
                },
                StreamDelta::Reasoning(r) => AiEvent::ReasoningDelta {
                    request_id,
                    session_id: session_id.clone(),
                    text: r.to_string(),
                },
            };
            push_coalesced(&events, &notify_pending, hwnd_raw, ev, &mut last_post);
        });

        drop(secret);

        if combined_cancel.is_cancelled() {
            return;
        }

        match res {
            Ok(()) => {
                // Successful completion clears any stale cooldown on this profile.
                cooldowns.write().remove(&profile.id);
                push_and_notify(
                    &events,
                    &notify_pending,
                    hwnd_raw,
                    AiEvent::Completed {
                        request_id,
                        session_id,
                        model_id: profile.id.clone(),
                        model_label: profile.label.clone(),
                        elapsed_ms: started.elapsed().as_millis() as u64,
                    },
                );
                return;
            }
            Err(err) => {
                if err.kind == ProviderErrorKind::Cancelled {
                    return;
                }
                apply_cooldown(&cooldowns, &profile.id, err.kind);

                // Never fail over mid-stream once tokens have already been rendered to the user.
                let can_failover =
                    !received_any_output && err.kind.should_failover() && idx + 1 < max_attempts;
                if can_failover {
                    emit_failover(
                        &events,
                        &notify_pending,
                        hwnd_raw,
                        request_id,
                        &session_id,
                        &profile.label,
                        &candidates[idx + 1].label,
                        &err.message,
                    );
                    last_error = Some(err);
                    continue;
                }

                push_and_notify(
                    &events,
                    &notify_pending,
                    hwnd_raw,
                    AiEvent::Error {
                        request_id,
                        session_id,
                        message: format!("{}: {}", profile.label, err.message),
                        retryable: err.kind != ProviderErrorKind::BadRequest,
                    },
                );
                return;
            }
        }
    }

    if let Some(err) = last_error {
        push_and_notify(
            &events,
            &notify_pending,
            hwnd_raw,
            AiEvent::Error {
                request_id,
                session_id,
                message: format!("All configured AI models failed ({})", err.message),
                retryable: true,
            },
        );
    }
}

/// Orders profiles as: active model first, then non-cooled-down fallbacks, then cooled-down
/// fallbacks as a last resort so a single cooled-down profile never blocks the user completely.
fn order_failover_candidates(
    cfg: &AppConfig,
    cooldowns: &HashMap<String, Instant>,
) -> Vec<CandidateProfile> {
    let now = Instant::now();
    let active_id = cfg.ai.active_model_id.as_str();

    let mut ready = Vec::with_capacity(cfg.ai_models.len());
    let mut cooled = Vec::new();

    // Active model always evaluated first (if not in cooldown, it leads `ready`).
    let mut ordered_refs: Vec<&AiModelProfile> = Vec::with_capacity(cfg.ai_models.len());
    if let Some(active) = cfg.ai_models.iter().find(|m| m.id == active_id) {
        ordered_refs.push(active);
    }
    for m in &cfg.ai_models {
        if m.id != active_id {
            ordered_refs.push(m);
        }
    }

    for profile in ordered_refs {
        if profile.server_endpoint.trim().is_empty() || profile.model_request_name.trim().is_empty() {
            continue;
        }
        let in_cooldown = cooldowns.get(&profile.id).is_some_and(|&until| until > now);
        if in_cooldown {
            cooled.push(CandidateProfile::from(profile));
        } else {
            ready.push(CandidateProfile::from(profile));
        }
    }

    ready.extend(cooled);
    ready
}

fn apply_cooldown(
    cooldowns: &RwLock<HashMap<String, Instant>>,
    profile_id: &str,
    kind: ProviderErrorKind,
) {
    let dur = kind.cooldown_duration();
    if !dur.is_zero() {
        cooldowns
            .write()
            .insert(profile_id.to_string(), Instant::now() + dur);
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_failover(
    events: &Mutex<VecDeque<AiEvent>>,
    notify_pending: &AtomicBool,
    hwnd_raw: usize,
    request_id: u64,
    session_id: &str,
    from_label: &str,
    to_label: &str,
    reason: &str,
) {
    push_and_notify(
        events,
        notify_pending,
        hwnd_raw,
        AiEvent::Failover {
            request_id,
            session_id: session_id.to_string(),
            from_label: from_label.to_string(),
            to_label: to_label.to_string(),
            reason: reason.to_string(),
        },
    );
}

fn push_coalesced(
    events: &Mutex<VecDeque<AiEvent>>,
    notify_pending: &AtomicBool,
    hwnd_raw: usize,
    ev: AiEvent,
    last_post: &mut Instant,
) {
    {
        let mut q = events.lock();
        // Merge consecutive text deltas for the same request to keep queue memory tiny.
        if let (
            Some(AiEvent::Delta {
                request_id: prev_id,
                text: prev_text,
                ..
            }),
            AiEvent::Delta {
                request_id,
                text,
                ..
            },
        ) = (q.back_mut(), &ev)
            && *prev_id == *request_id
        {
            prev_text.push_str(text);
        } else {
            q.push_back(ev);
        }
    }

    if last_post.elapsed() >= Duration::from_millis(STREAM_POST_COALESCE_MS) {
        *last_post = Instant::now();
        post_ai_wakeup(notify_pending, hwnd_raw);
    }
}

fn push_and_notify(
    events: &Mutex<VecDeque<AiEvent>>,
    notify_pending: &AtomicBool,
    hwnd_raw: usize,
    ev: AiEvent,
) {
    events.lock().push_back(ev);
    post_ai_wakeup(notify_pending, hwnd_raw);
}

fn post_ai_wakeup(notify_pending: &AtomicBool, hwnd_raw: usize) {
    if hwnd_raw == 0 {
        return;
    }
    if notify_pending
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
    {
        let hwnd = HWND(hwnd_raw as *mut c_void);
        unsafe {
            if IsWindow(Some(hwnd)).as_bool() {
                let _ = PostMessageW(Some(hwnd), wm::AI_EVENT, WPARAM(0), LPARAM(0));
            }
        }
    }
}

struct CombinedCancel<'a> {
    req: &'a AtomicBool,
    shutdown: &'a AtomicBool,
}

impl<'a> CombinedCancel<'a> {
    fn new(req: &'a AtomicBool, shutdown: &'a AtomicBool) -> Self {
        Self { req, shutdown }
    }

    fn is_cancelled(&self) -> bool {
        self.req.load(Ordering::Acquire) || self.shutdown.load(Ordering::Acquire)
    }
}
