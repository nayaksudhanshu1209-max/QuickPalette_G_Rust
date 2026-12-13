use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use windows::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_ADDREQ_FLAG_REPLACE,
    WINHTTP_DEFAULT_ACCEPT_TYPES, WINHTTP_FLAG_SECURE, WINHTTP_NO_PROXY_BYPASS,
    WINHTTP_NO_PROXY_NAME, WINHTTP_NO_REFERER, WINHTTP_QUERY_CONTENT_TYPE,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE, WinHttpAddRequestHeaders,
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetTimeouts,
};
use windows::core::{PCWSTR, w};

use crate::win_utils::to_wide_null;

use super::types::{
    ChatMessage, ParsedEndpoint, ProviderError, ProviderErrorKind, WireChatRequest,
    build_wire_request, parse_and_validate_endpoint, parse_sse_json_payload,
};

const RESOLVE_TIMEOUT_MS: i32 = 10_000;
const CONNECT_TIMEOUT_MS: i32 = 10_000;
const SEND_TIMEOUT_MS: i32 = 30_000;
const RECEIVE_TIMEOUT_MS: i32 = 45_000;
const TEST_RECEIVE_TIMEOUT_MS: i32 = 15_000;

/// Maximum error/non-streaming response body retained in memory (512 KB).
const MAX_BUFFERED_BODY_BYTES: usize = 512 * 1024;
const READ_CHUNK_SIZE: usize = 8 * 1024;

/// Callback invoked for each streamed text or reasoning delta from the provider.
pub enum StreamDelta<'a> {
    Content(&'a str),
    Reasoning(&'a str),
}

/// Configuration for a single WinHTTP chat-completion request.
pub struct TransportRequest<'a> {
    pub endpoint_url: &'a str,
    pub api_key: &'a str,
    pub payload: &'a WireChatRequest,
    pub receive_timeout_ms: i32,
}

/// RAII wrapper guaranteeing `WinHttpCloseHandle` on every WinHTTP handle.
struct HInternetGuard(*mut c_void);

impl HInternetGuard {
    fn new(raw: *mut c_void) -> Option<Self> {
        (!raw.is_null()).then_some(Self(raw))
    }

    #[inline]
    fn raw(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for HInternetGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Handle was returned by a WinHTTP open/connect/request call.
            let _ = unsafe { WinHttpCloseHandle(self.0) };
            self.0 = std::ptr::null_mut();
        }
    }
}

/// Executes a streaming OpenAI-compatible Chat Completions request over WinHTTP.
///
/// Handles both `text/event-stream` SSE responses and single-shot `application/json`
/// responses transparently while checking `cancel_flag` between reads.
pub fn stream_chat_completion<F>(
    req: &TransportRequest<'_>,
    cancel_flag: &AtomicBool,
    mut on_delta: F,
) -> Result<(), ProviderError>
where
    F: FnMut(StreamDelta<'_>),
{
    if cancel_flag.load(Ordering::Acquire) {
        return Err(ProviderError::new(
            ProviderErrorKind::Cancelled,
            None,
            "Request cancelled",
        ));
    }

    let endpoint = parse_and_validate_endpoint(req.endpoint_url).map_err(|msg| {
        ProviderError::new(ProviderErrorKind::BadRequest, None, msg)
    })?;

    let body_bytes = serde_json::to_vec(req.payload).map_err(|e| {
        ProviderError::new(
            ProviderErrorKind::BadRequest,
            None,
            format!("Failed to serialize AI payload: {e}"),
        )
    })?;

    let (_session, _connect, request) =
        open_and_send_post(&endpoint, req.api_key, &body_bytes, req.receive_timeout_ms, true)?;

    let status = query_status_code(request.raw())?;
    if !(200..300).contains(&status) {
        let err_body = read_entire_body(request.raw(), cancel_flag, MAX_BUFFERED_BODY_BYTES)?;
        let err_text = String::from_utf8_lossy(&err_body);
        return Err(ProviderError::from_http(status, &err_text));
    }

    let content_type = query_content_type(request.raw()).unwrap_or_default();
    let is_sse = content_type.to_ascii_lowercase().contains("text/event-stream");

    if !is_sse && !req.payload.stream {
        let full = read_entire_body(request.raw(), cancel_flag, MAX_BUFFERED_BODY_BYTES)?;
        return emit_single_json_body(&full, &mut on_delta);
    }

    // Read stream incrementally with a UTF-8-safe line framer; if the server ignores
    // `stream: true` and sends plain JSON, fall back cleanly after EOF.
    let mut framer = SseLineFramer::new();
    let mut raw_fallback = Vec::new();
    let mut saw_sse_line = false;
    let mut chunk_buf = [0u8; READ_CHUNK_SIZE];

    loop {
        if cancel_flag.load(Ordering::Acquire) {
            return Err(ProviderError::new(
                ProviderErrorKind::Cancelled,
                None,
                "Generation stopped by user",
            ));
        }

        let mut avail = 0u32;
        unsafe { WinHttpQueryDataAvailable(request.raw(), &mut avail) }.map_err(|e| {
            ProviderError::new(
                ProviderErrorKind::NetworkOrTimeout,
                None,
                format!("WinHttpQueryDataAvailable failed: {e}"),
            )
        })?;

        if avail == 0 {
            break;
        }

        let to_read = (avail as usize).min(chunk_buf.len()) as u32;
        let mut bytes_read = 0u32;
        unsafe {
            WinHttpReadData(
                request.raw(),
                chunk_buf.as_mut_ptr().cast::<c_void>(),
                to_read,
                &mut bytes_read,
            )
        }
        .map_err(|e| {
            ProviderError::new(
                ProviderErrorKind::NetworkOrTimeout,
                None,
                format!("WinHttpReadData failed: {e}"),
            )
        })?;

        if bytes_read == 0 {
            break;
        }

        let slice = &chunk_buf[..bytes_read as usize];
        if !saw_sse_line && raw_fallback.len() < MAX_BUFFERED_BODY_BYTES {
            let room = MAX_BUFFERED_BODY_BYTES - raw_fallback.len();
            raw_fallback.extend_from_slice(&slice[..slice.len().min(room)]);
        }

        framer.push_bytes(slice);
        while let Some(line) = framer.next_line() {
            if let Some(done) = process_sse_line(&line, &mut saw_sse_line, &mut on_delta)?
                && done
            {
                return Ok(());
            }
        }
    }

    if let Some(tail) = framer.finish() {
        let _ = process_sse_line(&tail, &mut saw_sse_line, &mut on_delta)?;
    }

    if !saw_sse_line && !raw_fallback.is_empty() {
        return emit_single_json_body(&raw_fallback, &mut on_delta);
    }

    Ok(())
}

/// Runs the Brave-style `Test Connection` probe against a single BYOM model profile.
/// Returns `Ok((latency_ms, summary))` on a valid response or `Err(diagnostic)`.
pub fn test_connection(
    endpoint_url: &str,
    model_name: &str,
    api_key: &str,
    cancel_flag: &AtomicBool,
) -> Result<(u64, String), String> {
    let started = Instant::now();
    let probe_msg = ChatMessage::user("Reply with OK.".to_string(), Vec::new());
    let payload = build_wire_request(model_name, "", &[probe_msg], false, Some(16))?;

    let mut reply_preview = String::new();
    let req = TransportRequest {
        endpoint_url,
        api_key,
        payload: &payload,
        receive_timeout_ms: TEST_RECEIVE_TIMEOUT_MS,
    };

    stream_chat_completion(&req, cancel_flag, |delta| {
        if let StreamDelta::Content(text) = delta
            && reply_preview.len() < 80
        {
            reply_preview.push_str(text);
        }
    })
    .map_err(|e| match e.status_code {
        Some(code) => format!("HTTP {code}: {}", e.message),
        None => e.message,
    })?;

    let elapsed_ms = started.elapsed().as_millis() as u64;
    let clean: String = reply_preview.split_whitespace().collect::<Vec<_>>().join(" ");
    let detail = if clean.is_empty() {
        format!("Connected ({elapsed_ms} ms)")
    } else {
        format!("Connected ({elapsed_ms} ms) — \"{clean}\"")
    };
    Ok((elapsed_ms, detail))
}

fn open_and_send_post(
    endpoint: &ParsedEndpoint,
    api_key: &str,
    body: &[u8],
    receive_timeout_ms: i32,
    accept_sse: bool,
) -> Result<(HInternetGuard, HInternetGuard, HInternetGuard), ProviderError> {
    let session = HInternetGuard::new(unsafe {
        WinHttpOpen(
            w!("QuickPalette/1.0"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            WINHTTP_NO_PROXY_NAME,
            WINHTTP_NO_PROXY_BYPASS,
            0,
        )
    })
    .ok_or_else(|| {
        ProviderError::new(
            ProviderErrorKind::NetworkOrTimeout,
            None,
            "WinHttpOpen failed",
        )
    })?;

    unsafe {
        let _ = WinHttpSetTimeouts(
            session.raw(),
            RESOLVE_TIMEOUT_MS,
            CONNECT_TIMEOUT_MS,
            SEND_TIMEOUT_MS,
            receive_timeout_ms.max(5_000),
        );
    }

    let host_w = to_wide_null(&endpoint.host);
    let connect = HInternetGuard::new(unsafe {
        WinHttpConnect(session.raw(), PCWSTR(host_w.as_ptr()), endpoint.port, 0)
    })
    .ok_or_else(|| {
        ProviderError::new(
            ProviderErrorKind::NetworkOrTimeout,
            None,
            format!("Failed to connect to {}:{}", endpoint.host, endpoint.port),
        )
    })?;

    let path_w = to_wide_null(&endpoint.path_and_query);
    let flags = if endpoint.secure { WINHTTP_FLAG_SECURE } else { 0 };
    let request = HInternetGuard::new(unsafe {
        WinHttpOpenRequest(
            connect.raw(),
            w!("POST"),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            WINHTTP_NO_REFERER,
            WINHTTP_DEFAULT_ACCEPT_TYPES,
            flags,
        )
    })
    .ok_or_else(|| {
        ProviderError::new(
            ProviderErrorKind::NetworkOrTimeout,
            None,
            "WinHttpOpenRequest failed",
        )
    })?;

    let mut headers = String::from("Content-Type: application/json\r\n");
    if accept_sse {
        headers.push_str("Accept: text/event-stream, application/json\r\n");
    } else {
        headers.push_str("Accept: application/json\r\n");
    }
    let key = api_key.trim();
    if !key.is_empty() {
        headers.push_str("Authorization: Bearer ");
        headers.push_str(key);
        headers.push_str("\r\n");
    }

    let mut headers_w: Vec<u16> = headers.encode_utf16().collect();
    let add_res = unsafe {
        WinHttpAddRequestHeaders(
            request.raw(),
            &headers_w,
            WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
        )
    };
    // Zero temporary UTF-16 header buffer containing the Bearer secret immediately.
    for u in &mut headers_w {
        *u = 0;
    }
    add_res.map_err(|e| {
        ProviderError::new(
            ProviderErrorKind::BadRequest,
            None,
            format!("WinHttpAddRequestHeaders failed: {e}"),
        )
    })?;

    let body_len = u32::try_from(body.len()).map_err(|_| {
        ProviderError::new(ProviderErrorKind::BadRequest, None, "Payload too large")
    })?;

    unsafe {
        WinHttpSendRequest(
            request.raw(),
            None,
            Some(body.as_ptr().cast::<c_void>()),
            body_len,
            body_len,
            0,
        )
    }
    .map_err(|e| {
        ProviderError::new(
            ProviderErrorKind::NetworkOrTimeout,
            None,
            format!("WinHttpSendRequest failed: {e}"),
        )
    })?;

    unsafe { WinHttpReceiveResponse(request.raw(), std::ptr::null_mut()) }.map_err(|e| {
        ProviderError::new(
            ProviderErrorKind::NetworkOrTimeout,
            None,
            format!("WinHttpReceiveResponse failed: {e}"),
        )
    })?;

    Ok((session, connect, request))
}

fn query_status_code(hreq: *mut c_void) -> Result<u16, ProviderError> {
    let mut code = 0u32;
    let mut len = size_of::<u32>() as u32;
    unsafe {
        WinHttpQueryHeaders(
            hreq,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&mut code as *mut u32).cast::<c_void>()),
            &mut len,
            None,
        )
    }
    .map_err(|e| {
        ProviderError::new(
            ProviderErrorKind::NetworkOrTimeout,
            None,
            format!("Failed reading HTTP status: {e}"),
        )
    })?;
    Ok(code as u16)
}

fn query_content_type(hreq: *mut c_void) -> Option<String> {
    let mut buf = [0u16; 128];
    let mut byte_len = (buf.len() * 2) as u32;
    unsafe {
        WinHttpQueryHeaders(
            hreq,
            WINHTTP_QUERY_CONTENT_TYPE,
            PCWSTR::null(),
            Some(buf.as_mut_ptr().cast::<c_void>()),
            &mut byte_len,
            None,
        )
    }
    .ok()?;
    let units = (byte_len as usize / 2).min(buf.len());
    Some(String::from_utf16_lossy(&buf[..units]))
}

fn read_entire_body(
    hreq: *mut c_void,
    cancel_flag: &AtomicBool,
    max_bytes: usize,
) -> Result<Vec<u8>, ProviderError> {
    let mut out = Vec::new();
    let mut tmp = [0u8; 4096];

    loop {
        if cancel_flag.load(Ordering::Acquire) {
            return Err(ProviderError::new(
                ProviderErrorKind::Cancelled,
                None,
                "Request cancelled",
            ));
        }
        let mut avail = 0u32;
        unsafe { WinHttpQueryDataAvailable(hreq, &mut avail) }.map_err(|e| {
            ProviderError::new(
                ProviderErrorKind::NetworkOrTimeout,
                None,
                format!("WinHttpQueryDataAvailable failed: {e}"),
            )
        })?;
        if avail == 0 {
            break;
        }

        let to_read = (avail as usize).min(tmp.len()) as u32;
        let mut read = 0u32;
        unsafe { WinHttpReadData(hreq, tmp.as_mut_ptr().cast::<c_void>(), to_read, &mut read) }
            .map_err(|e| {
                ProviderError::new(
                    ProviderErrorKind::NetworkOrTimeout,
                    None,
                    format!("WinHttpReadData failed: {e}"),
                )
            })?;
        if read == 0 {
            break;
        }
        let room = max_bytes.saturating_sub(out.len());
        if room > 0 {
            out.extend_from_slice(&tmp[..(read as usize).min(room)]);
        }
    }
    Ok(out)
}

fn process_sse_line<F>(
    line: &str,
    saw_sse_line: &mut bool,
    on_delta: &mut F,
) -> Result<Option<bool>, ProviderError>
where
    F: FnMut(StreamDelta<'_>),
{
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with(':') {
        return Ok(None);
    }
    let Some(data) = trimmed.strip_prefix("data:") else {
        return Ok(None);
    };
    *saw_sse_line = true;
    let payload = data.trim();
    if payload == "[DONE]" {
        return Ok(Some(true));
    }

    let (text, reasoning, err) = parse_sse_json_payload(payload);
    if let Some(msg) = err {
        return Err(ProviderError::new(ProviderErrorKind::ServerError, None, msg));
    }
    if let Some(r) = reasoning {
        on_delta(StreamDelta::Reasoning(&r));
    }
    if let Some(t) = text {
        on_delta(StreamDelta::Content(&t));
    }
    Ok(Some(false))
}

fn emit_single_json_body<F>(bytes: &[u8], on_delta: &mut F) -> Result<(), ProviderError>
where
    F: FnMut(StreamDelta<'_>),
{
    let text = String::from_utf8_lossy(bytes);
    let (content, reasoning, err) = parse_sse_json_payload(text.trim());
    if let Some(msg) = err {
        return Err(ProviderError::new(ProviderErrorKind::ServerError, None, msg));
    }
    if let Some(r) = reasoning {
        on_delta(StreamDelta::Reasoning(&r));
    }
    if let Some(c) = content {
        on_delta(StreamDelta::Content(&c));
    }
    Ok(())
}

/// Incremental byte-to-UTF-8 SSE line framer that preserves split multi-byte UTF-8
/// characters cleanly across arbitrary WinHTTP chunk boundaries.
struct SseLineFramer {
    buf: Vec<u8>,
}

impl SseLineFramer {
    fn new() -> Self {
        Self {
            buf: Vec::with_capacity(2048),
        }
    }

    fn push_bytes(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    fn next_line(&mut self) -> Option<String> {
        let nl_pos = self.buf.iter().position(|&b| b == b'\n')?;
        let mut line_bytes: Vec<u8> = self.buf.drain(..=nl_pos).collect();
        if line_bytes.ends_with(b"\n") {
            line_bytes.pop();
        }
        if line_bytes.ends_with(b"\r") {
            line_bytes.pop();
        }
        Some(String::from_utf8_lossy(&line_bytes).into_owned())
    }

    fn finish(&mut self) -> Option<String> {
        if self.buf.is_empty() {
            return None;
        }
        let rem = std::mem::take(&mut self.buf);
        let s = String::from_utf8_lossy(&rem).trim_end_matches('\r').to_string();
        (!s.is_empty()).then_some(s)
    }
}
