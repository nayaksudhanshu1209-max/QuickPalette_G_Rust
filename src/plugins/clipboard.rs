use std::collections::HashSet;
use std::fs;
use std::io::Cursor;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use image::codecs::png::PngEncoder;
use image::{ColorType, ImageEncoder, ImageReader};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{HANDLE, HGLOBAL, HWND};
use windows::Win32::Graphics::Gdi::{BI_RGB, BITMAPINFOHEADER};
use windows::Win32::Storage::FileSystem::{
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalFree, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Ole::{CF_DIB, CF_UNICODETEXT};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
    VIRTUAL_KEY, VK_CONTROL, VK_V,
};
use windows::core::{PCWSTR, w};

use crate::config::{AppConfig, SearchBucket, now_epoch_secs};
use crate::win_utils::{restore_foreground_window, to_wide_null};

use super::RecentClipHint;
use super::scoring::fuzzy_score;
use super::types::{
    AppContext, ExecOutcome, IconHint, Plugin, ResultAction, ResultKind, SearchResult,
};

const STORE_MAGIC: &[u8; 4] = b"QPCB";
const STORE_VERSION: u32 = 1;
const MAX_TEXT_CLIP_BYTES: usize = 256 * 1024;
const DEFAULT_MAX_CLIPS: usize = 50;
const CLIPBOARD_RETRIES: usize = 5;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClipKind {
    Text {
        content: String,
        char_count: usize,
        line_count: usize,
    },
    Image {
        file_name: String,
        width: u32,
        height: u32,
        byte_len: usize,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipEntry {
    pub id: String,
    pub hash: u64,
    pub created_epoch: u64,
    #[serde(default)]
    pub pinned: bool,
    pub kind: ClipKind,
}

impl ClipEntry {
    pub fn preview_title(&self) -> String {
        match &self.kind {
            ClipKind::Text { content, .. } => {
                let single: String = content.split_whitespace().collect::<Vec<_>>().join(" ");
                truncate_ellipsis(&single, 72)
            }
            ClipKind::Image { width, height, .. } => format!("Image ({width}×{height} PNG)"),
        }
    }

    pub fn subtitle(&self) -> String {
        match &self.kind {
            ClipKind::Text { char_count, line_count, .. } => {
                if *line_count > 1 {
                    format!("{line_count} lines • {char_count} chars")
                } else {
                    format!("{char_count} chars")
                }
            }
            ClipKind::Image { byte_len, .. } => format!("Lossless PNG • {} KB", (*byte_len / 1024).max(1)),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ClipboardDiskStore {
    version: u32,
    #[serde(default)]
    items: Vec<ClipEntry>,
}

/// Single-owner persistent clipboard history store (`clipboard.bin` + `clipboard_images/`).
pub struct ClipboardPlugin {
    base_dir: PathBuf,
    bin_path: PathBuf,
    images_dir: PathBuf,
    items: RwLock<Vec<ClipEntry>>,
    max_items: AtomicU32,
    last_seen_seq: AtomicU32,
    self_written_seq: AtomicU32,
}

impl ClipboardPlugin {
    pub fn new(cfg: &AppConfig) -> Self {
        let base_dir = AppConfig::config_path()
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let bin_path = base_dir.join("clipboard.bin");
        let images_dir = base_dir.join("clipboard_images");
        let _ = fs::create_dir_all(&images_dir);

        let loaded = load_store(&bin_path, &images_dir);
        let current_seq = unsafe { GetClipboardSequenceNumber() };

        let plugin = Self {
            base_dir,
            bin_path,
            images_dir,
            items: RwLock::new(loaded),
            max_items: AtomicU32::new(DEFAULT_MAX_CLIPS as u32),
            last_seen_seq: AtomicU32::new(current_seq),
            self_written_seq: AtomicU32::new(0),
        };
        plugin.on_reload_config(cfg);
        plugin.prune_orphan_images();
        plugin
    }

    /// Captures the latest Windows clipboard payload on `WM_CLIPBOARDUPDATE`.
    /// Returns a `RecentClipHint` for the 60-second empty-root quick-paste prompt.
    pub fn capture_from_system_clipboard(&self) -> Option<RecentClipHint> {
        let seq = unsafe { GetClipboardSequenceNumber() };
        if seq == 0
            || seq == self.last_seen_seq.load(Ordering::Acquire)
            || seq == self.self_written_seq.load(Ordering::Acquire)
        {
            return None;
        }
        self.last_seen_seq.store(seq, Ordering::Release);

        let captured = read_system_clipboard_payload()?;
        let now = now_epoch_secs();

        let (entry, raw_text, is_image) = match captured {
            CapturedPayload::Text(text) => {
                if text.trim().is_empty() {
                    return None;
                }
                let hash = fnv1a_64(text.as_bytes());
                let char_count = text.chars().count();
                let line_count = text.lines().count().max(1);
                let id = format!("txt_{now}_{:08x}", (hash & 0xFFFF_FFFF) as u32);
                let entry = ClipEntry {
                    id,
                    hash,
                    created_epoch: now,
                    pinned: false,
                    kind: ClipKind::Text {
                        content: text.clone(),
                        char_count,
                        line_count,
                    },
                };
                (entry, Some(text), false)
            }
            CapturedPayload::Png { bytes, width, height } => {
                let hash = fnv1a_64(&bytes);
                let id = format!("img_{now}_{:08x}", (hash & 0xFFFF_FFFF) as u32);
                let file_name = format!("{id}.png");
                let entry = ClipEntry {
                    id,
                    hash,
                    created_epoch: now,
                    pinned: false,
                    kind: ClipKind::Image {
                        file_name,
                        width,
                        height,
                        byte_len: bytes.len(),
                    },
                };
                let existing_same = self.items.read().iter().any(|e| e.hash == hash);
                if !existing_same {
                    let _ = fs::create_dir_all(&self.images_dir);
                    if let ClipKind::Image { file_name, .. } = &entry.kind {
                        let _ = atomic_write_file(&self.images_dir.join(file_name), &bytes);
                    }
                }
                (entry, None, true)
            }
        };

        let final_id = self.upsert_entry(entry);
        let preview = self
            .items
            .read()
            .iter()
            .find(|e| e.id == final_id)
            .map(ClipEntry::preview_title)
            .unwrap_or_default();

        Some(RecentClipHint {
            clip_id: final_id,
            preview,
            raw_text,
            is_image,
            captured_at: Instant::now(),
        })
    }

    /// Toggles the pinned flag (`Ctrl+P`), re-sorts pinned items to the top, and saves.
    pub fn toggle_pin(&self, clip_id: &str) -> bool {
        let mut changed = false;
        {
            let mut guard = self.items.write();
            if let Some(item) = guard.iter_mut().find(|e| e.id == clip_id) {
                item.pinned = !item.pinned;
                changed = true;
            }
            if changed {
                sort_clips(&mut guard);
            }
        }
        if changed {
            self.save_to_disk();
        }
        changed
    }

    /// Deletes a single clip (`Delete`) and cleans up its PNG file if it was an image.
    pub fn remove_clip(&self, clip_id: &str) -> bool {
        let removed_file = {
            let mut guard = self.items.write();
            let Some(pos) = guard.iter().position(|e| e.id == clip_id) else {
                return false;
            };
            let removed = guard.remove(pos);
            match removed.kind {
                ClipKind::Image { file_name, .. } => Some(file_name),
                ClipKind::Text { .. } => None,
            }
        };
        if let Some(fname) = removed_file {
            let _ = fs::remove_file(self.images_dir.join(fname));
        }
        self.save_to_disk();
        true
    }

    /// Clears all non-pinned items while keeping pinned clips intact.
    pub fn clear_unpinned(&self) {
        {
            let mut guard = self.items.write();
            guard.retain(|e| e.pinned);
        }
        self.save_to_disk();
        self.prune_orphan_images();
    }

    /// Writes the selected clip (text or dual-format PNG+DIB) to the clipboard and sends `Ctrl+V`
    /// to `target_hwnd` without stealing foreground focus.
    pub fn paste_clip(&self, clip_id: &str, target_hwnd: Option<HWND>) -> Result<(), String> {
        let entry = self
            .items
            .read()
            .iter()
            .find(|e| e.id == clip_id)
            .cloned()
            .ok_or_else(|| "clipboard item not found".to_string())?;

        match &entry.kind {
            ClipKind::Text { content, .. } => write_text_to_clipboard(content)?,
            ClipKind::Image { file_name, .. } => {
                let png_bytes = fs::read(self.images_dir.join(file_name))
                    .map_err(|e| format!("failed to read clip image: {e}"))?;
                write_image_to_clipboard(&png_bytes)?;
            }
        }

        let seq = unsafe { GetClipboardSequenceNumber() };
        self.self_written_seq.store(seq, Ordering::Release);
        self.last_seen_seq.store(seq, Ordering::Release);

        if let Some(fg) = target_hwnd {
            restore_foreground_window(fg);
            thread::sleep(Duration::from_millis(35));
            send_ctrl_v();
        }
        Ok(())
    }

    /// Returns the full disk path for an image clip (used by preview rendering & drag-and-drop).
    pub fn image_path_for(&self, clip_id: &str) -> Option<PathBuf> {
        self.items.read().iter().find(|e| e.id == clip_id).and_then(|e| match &e.kind {
            ClipKind::Image { file_name, .. } => Some(self.images_dir.join(file_name)),
            ClipKind::Text { .. } => None,
        })
    }

    fn upsert_entry(&self, new_entry: ClipEntry) -> String {
        let limit = self.max_items.load(Ordering::Acquire).max(10) as usize;
        let mut evicted_files = Vec::new();
        let kept_id;

        {
            let mut guard = self.items.write();
            if let Some(pos) = guard.iter().position(|e| e.hash == new_entry.hash) {
                let mut existing = guard.remove(pos);
                existing.created_epoch = new_entry.created_epoch;
                kept_id = existing.id.clone();
                guard.insert(0, existing);
            } else {
                kept_id = new_entry.id.clone();
                guard.insert(0, new_entry);
            }
            sort_clips(&mut guard);

            // Evict oldest unpinned clips once total exceeds configured limit.
            while guard.len() > limit {
                if let Some(evict_idx) = guard.iter().rposition(|e| !e.pinned) {
                    let removed = guard.remove(evict_idx);
                    if let ClipKind::Image { file_name, .. } = removed.kind {
                        evicted_files.push(file_name);
                    }
                } else {
                    break;
                }
            }
        }

        for fname in evicted_files {
            let _ = fs::remove_file(self.images_dir.join(fname));
        }
        self.save_to_disk();
        kept_id
    }

    fn save_to_disk(&self) {
        let snapshot = ClipboardDiskStore {
            version: STORE_VERSION,
            items: self.items.read().clone(),
        };
        let Ok(json) = serde_json::to_vec(&snapshot) else {
            return;
        };
        let mut buf = Vec::with_capacity(8 + json.len());
        buf.extend_from_slice(STORE_MAGIC);
        buf.extend_from_slice(&STORE_VERSION.to_le_bytes());
        buf.extend_from_slice(&json);
        let _ = atomic_write_file(&self.bin_path, &buf);
        let _ = &self.base_dir;
    }

    fn prune_orphan_images(&self) {
        let referenced: HashSet<String> = self
            .items
            .read()
            .iter()
            .filter_map(|e| match &e.kind {
                ClipKind::Image { file_name, .. } => Some(file_name.to_ascii_lowercase()),
                ClipKind::Text { .. } => None,
            })
            .collect();

        if let Ok(entries) = fs::read_dir(&self.images_dir) {
            for ent in entries.flatten() {
                if let Some(name) = ent.file_name().to_str()
                    && !referenced.contains(&name.to_ascii_lowercase())
                {
                    let _ = fs::remove_file(ent.path());
                }
            }
        }
    }
}

impl Plugin for ClipboardPlugin {
    fn id(&self) -> &'static str {
        "clipboard"
    }

    fn handled_triggers(&self) -> &'static [&'static str] {
        &["cb", "clip", "clipboard"]
    }

    fn query_root(&self, _ctx: &AppContext<'_>) -> Vec<SearchResult> {
        // Clipboard history lives exclusively inside `cb ` (and the 60s Recent Clip prompt).
        Vec::new()
    }

    fn query_chip(&self, _trigger: &str, ctx: &AppContext<'_>) -> Vec<SearchResult> {
        let q = ctx.trimmed_query;
        let guard = self.items.read();
        let mut results = Vec::with_capacity(guard.len());

        for (idx, item) in guard.iter().enumerate() {
            let score = if q.is_empty() {
                let pin_bonus = if item.pinned { 500 } else { 0 };
                (1_000 - (idx as i32).min(900)) + pin_bonus
            } else {
                let haystack = match &item.kind {
                    ClipKind::Text { content, .. } => content.as_str(),
                    ClipKind::Image { .. } => "image png screenshot picture",
                };
                let s = fuzzy_score(q, haystack);
                if s <= 0 {
                    continue;
                }
                s + if item.pinned { 80 } else { 0 }
            };

            let is_img = matches!(item.kind, ClipKind::Image { .. });
            let badge = if item.pinned {
                "Pinned".to_string()
            } else if is_img {
                "Image".to_string()
            } else {
                "Text".to_string()
            };

            results.push(SearchResult {
                id: format!("cb:{}", item.id),
                title: item.preview_title(),
                subtitle: item.subtitle(),
                badge,
                category: "Clipboard".to_string(),
                bucket: SearchBucket::Other,
                kind: ResultKind::ClipboardItem,
                icon: IconHint::Generic(if is_img { "image" } else { "clipboard" }),
                score,
                pinned: item.pinned,
                ghost_completion: None,
                action: ResultAction::PasteClipboardClip {
                    clip_id: item.id.clone(),
                },
            });
        }

        if !q.is_empty() {
            results.sort_by(|a, b| b.score.cmp(&a.score));
        }
        results
    }

    fn execute(&self, result: &SearchResult, ctx: &AppContext<'_>) -> Result<ExecOutcome, String> {
        let ResultAction::PasteClipboardClip { clip_id } = &result.action else {
            return Err("invalid action for ClipboardPlugin".to_string());
        };
        self.paste_clip(clip_id, ctx.prev_fg_hwnd)?;
        Ok(ExecOutcome::HideAndReset)
    }

    fn on_reload_config(&self, _cfg: &AppConfig) {
        self.max_items.store(DEFAULT_MAX_CLIPS as u32, Ordering::Release);
    }
}

enum CapturedPayload {
    Text(String),
    Png { bytes: Vec<u8>, width: u32, height: u32 },
}

fn open_clipboard_retry() -> bool {
    for _ in 0..CLIPBOARD_RETRIES {
        if unsafe { OpenClipboard(None) }.is_ok() {
            return true;
        }
        thread::sleep(Duration::from_millis(20));
    }
    false
}

fn read_system_clipboard_payload() -> Option<CapturedPayload> {
    if !open_clipboard_retry() {
        return None;
    }
    let result = unsafe { read_clipboard_locked() };
    let _ = unsafe { CloseClipboard() };
    result
}

unsafe fn read_clipboard_locked() -> Option<CapturedPayload> {
    let png_fmt = unsafe { RegisterClipboardFormatW(w!("PNG")) };
    if png_fmt != 0 && unsafe { IsClipboardFormatAvailable(png_fmt) }.is_ok()
        && let Some(raw) = unsafe { read_hglobal_bytes(png_fmt) }
        && let Ok(reader) = ImageReader::new(Cursor::new(&raw)).with_guessed_format()
        && let Ok((w, h)) = reader.into_dimensions()
    {
        return Some(CapturedPayload::Png { bytes: raw, width: w, height: h });
    }

    if unsafe { IsClipboardFormatAvailable(CF_DIB.0 as u32) }.is_ok()
        && let Some(dib) = unsafe { read_hglobal_bytes(CF_DIB.0 as u32) }
        && let Some((png, w, h)) = dib_to_lossless_png(&dib)
    {
        return Some(CapturedPayload::Png { bytes: png, width: w, height: h });
    }

    if unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT.0 as u32) }.is_ok()
        && let Some(raw) = unsafe { read_hglobal_bytes(CF_UNICODETEXT.0 as u32) }
    {
        let u16s: Vec<u16> = raw
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&u| u != 0)
            .collect();
        let mut text = String::from_utf16_lossy(&u16s);
        if text.len() > MAX_TEXT_CLIP_BYTES {
            let mut cut = MAX_TEXT_CLIP_BYTES;
            while !text.is_char_boundary(cut) {
                cut -= 1;
            }
            text.truncate(cut);
        }
        return Some(CapturedPayload::Text(text));
    }
    None
}

unsafe fn read_hglobal_bytes(format: u32) -> Option<Vec<u8>> {
    let handle = unsafe { GetClipboardData(format) }.ok()?;
    let hglobal = HGLOBAL(handle.0);
    let size = unsafe { GlobalSize(hglobal) };
    if size == 0 {
        return None;
    }
    let ptr = unsafe { GlobalLock(hglobal) } as *const u8;
    if ptr.is_null() {
        return None;
    }
    let bytes = unsafe { std::slice::from_raw_parts(ptr, size) }.to_vec();
    let _ = unsafe { GlobalUnlock(hglobal) };
    Some(bytes)
}

fn write_text_to_clipboard(text: &str) -> Result<(), String> {
    if !open_clipboard_retry() {
        return Err("Clipboard busy".to_string());
    }
    let wide = to_wide_null(text);
    let byte_len = wide.len() * 2;
    let res = unsafe {
        let _ = EmptyClipboard();
        let bytes = std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), byte_len);
        set_clipboard_format_bytes(CF_UNICODETEXT.0 as u32, bytes)
    };
    let _ = unsafe { CloseClipboard() };
    res
}

fn write_image_to_clipboard(png_bytes: &[u8]) -> Result<(), String> {
    let img = image::load_from_memory(png_bytes)
        .map_err(|e| format!("failed to decode PNG clip: {e}"))?
        .to_rgba8();
    let (w, h) = img.dimensions();
    let dib_bytes = rgba_to_dib(img.as_raw(), w, h);

    if !open_clipboard_retry() {
        return Err("Clipboard busy".to_string());
    }
    let res = unsafe {
        let _ = EmptyClipboard();
        let png_fmt = RegisterClipboardFormatW(w!("PNG"));
        if png_fmt != 0 {
            let _ = set_clipboard_format_bytes(png_fmt, png_bytes);
        }
        set_clipboard_format_bytes(CF_DIB.0 as u32, &dib_bytes)
    };
    let _ = unsafe { CloseClipboard() };
    res
}

unsafe fn set_clipboard_format_bytes(format: u32, data: &[u8]) -> Result<(), String> {
    let hmem = unsafe { GlobalAlloc(GMEM_MOVEABLE, data.len()) }
        .map_err(|e| format!("GlobalAlloc failed: {e}"))?;
    let dst = unsafe { GlobalLock(hmem) } as *mut u8;
    if dst.is_null() {
        let _ = unsafe { GlobalFree(Some(hmem)) };
        return Err("GlobalLock failed".to_string());
    }
    unsafe {
        std::ptr::copy_nonoverlapping(data.as_ptr(), dst, data.len());
        let _ = GlobalUnlock(hmem);
        SetClipboardData(format, Some(HANDLE(hmem.0)))
            .map_err(|e| format!("SetClipboardData failed: {e}"))?;
    }
    Ok(())
}

fn dib_to_lossless_png(dib: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    if dib.len() < size_of::<BITMAPINFOHEADER>() {
        return None;
    }
    // Prepend a 14-byte BITMAPFILEHEADER so `image` decodes 24/32bpp/bitfields DIBs cleanly.
    let header_size = u32::from_le_bytes(dib[0..4].try_into().ok()?);
    let bit_count = u16::from_le_bytes(dib[14..16].try_into().ok()?);
    let compression = u32::from_le_bytes(dib[16..20].try_into().ok()?);
    let color_used = u32::from_le_bytes(dib[32..36].try_into().ok()?);
    let palette_bytes = if bit_count <= 8 {
        (if color_used == 0 { 1u32 << bit_count } else { color_used }) * 4
    } else if compression == 3 && header_size == 40 {
        12
    } else {
        color_used * 4
    };
    let pixel_offset = 14u32.saturating_add(header_size).saturating_add(palette_bytes);
    let file_size = 14u32.saturating_add(dib.len() as u32);

    let mut bmp = Vec::with_capacity(14 + dib.len());
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&file_size.to_le_bytes());
    bmp.extend_from_slice(&[0u8; 4]);
    bmp.extend_from_slice(&pixel_offset.to_le_bytes());
    bmp.extend_from_slice(dib);

    let dyn_img = image::load_from_memory_with_format(&bmp, image::ImageFormat::Bmp).ok()?;
    let rgba = dyn_img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut png_out = Vec::new();
    PngEncoder::new(&mut png_out)
        .write_image(rgba.as_raw(), w, h, ColorType::Rgba8.into())
        .ok()?;
    Some((png_out, w, h))
}

fn rgba_to_dib(rgba: &[u8], w: u32, h: u32) -> Vec<u8> {
    let hdr = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w as i32,
        biHeight: -(h as i32), // top-down 32bpp BGRA
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        biSizeImage: w * h * 4,
        ..Default::default()
    };
    let mut out = Vec::with_capacity(size_of::<BITMAPINFOHEADER>() + (w * h * 4) as usize);
    let hdr_bytes = unsafe {
        std::slice::from_raw_parts((&hdr as *const BITMAPINFOHEADER).cast::<u8>(), size_of::<BITMAPINFOHEADER>())
    };
    out.extend_from_slice(hdr_bytes);
    for px in rgba.chunks_exact(4) {
        out.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
    }
    out
}

fn send_ctrl_v() {
    let mk = |vk: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: vk, dwFlags: flags, ..Default::default() },
        },
    };
    let inputs = [
        mk(VK_CONTROL, KEYBD_EVENT_FLAGS(0)),
        mk(VK_V, KEYBD_EVENT_FLAGS(0)),
        mk(VK_V, KEYEVENTF_KEYUP),
        mk(VK_CONTROL, KEYEVENTF_KEYUP),
    ];
    unsafe {
        let _ = SendInput(&inputs, size_of::<INPUT>() as i32);
    }
}

fn load_store(bin_path: &Path, images_dir: &Path) -> Vec<ClipEntry> {
    let Ok(raw) = fs::read(bin_path) else {
        return Vec::new();
    };
    if raw.len() < 8 || &raw[0..4] != STORE_MAGIC {
        return Vec::new();
    }
    let Ok(mut store) = serde_json::from_slice::<ClipboardDiskStore>(&raw[8..]) else {
        return Vec::new();
    };
    store.items.retain(|e| match &e.kind {
        ClipKind::Image { file_name, .. } => images_dir.join(file_name).exists(),
        ClipKind::Text { content, .. } => !content.is_empty(),
    });
    sort_clips(&mut store.items);
    store.items
}

fn sort_clips(items: &mut [ClipEntry]) {
    items.sort_by(|a, b| b.pinned.cmp(&a.pinned).then_with(|| b.created_epoch.cmp(&a.created_epoch)));
}

fn atomic_write_file(dest: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = dest.with_extension("tmp");
    fs::write(&tmp, bytes).map_err(|e| format!("temp write failed: {e}"))?;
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
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn truncate_ellipsis(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(max_chars.saturating_sub(1)).collect::<String>())
    }
}
