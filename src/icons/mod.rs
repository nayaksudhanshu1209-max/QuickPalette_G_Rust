pub mod auto_cache;
pub mod brands;
pub mod vectors;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use image::imageops::FilterType;
use parking_lot::RwLock;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES, ID2D1Bitmap,
    ID2D1DCRenderTarget, ID2D1Factory, ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

use crate::config::{AppConfig, Rgba};
use crate::plugins::types::IconHint;
use crate::ui::palette::layout::RectF;

use self::auto_cache::{AutoIconCache, MASK_BYTES, MASK_DIM, SobelPreset};
use self::brands::{detect_brand_for_app, detect_brand_for_url, draw_brand_icon};
use self::vectors::{draw_generic_icon, icon_for_extension};

/// Maximum decoded clipboard image thumbnails held in RAM simultaneously.
const MAX_THUMB_LRU: usize = 32;
/// Maximum pixel edge for decoded clipboard preview thumbnails.
const MAX_THUMB_EDGE: u32 = 256;

struct CachedThumb {
    width: u32,
    height: u32,
    premul_bgra: Arc<[u8]>,
    last_used: u64,
}

/// Unified Direct2D icon & clipboard-thumbnail rendering engine.
///
/// Resolution priority for every result row:
/// 1. User custom imported icon override (`custom_icons/<hash>.mask`)
/// 2. Built-in 20 crisp brand vector emblems (`brands.rs`)
/// 3. Cached/async 32×32 Sobel monochrome `.mask` tinted to theme color (`auto_cache.rs`)
/// 4. File-extension mapper & 28 built-in generic vector icons (`vectors.rs`)
pub struct IconEngine {
    auto_cache: AutoIconCache,
    custom_dir: PathBuf,
    thumbs: RwLock<HashMap<PathBuf, CachedThumb>>,
    thumb_tick: AtomicU64,
}

impl IconEngine {
    pub fn new(
        cfg: &AppConfig,
        shutdown_flag: Arc<AtomicBool>,
        notify_hwnd: HWND,
    ) -> Self {
        let base_dir = AppConfig::config_path()
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let custom_dir = base_dir.join("custom_icons");
        let preset = resolve_preset_from_config(cfg);
        let auto_cache = AutoIconCache::new(shutdown_flag, notify_hwnd, preset);

        Self {
            auto_cache,
            custom_dir,
            thumbs: RwLock::new(HashMap::with_capacity(MAX_THUMB_LRU)),
            thumb_tick: AtomicU64::new(1),
        }
    }

    pub fn preset(&self) -> SobelPreset {
        self.auto_cache.preset()
    }

    pub fn set_preset(&self, preset: SobelPreset) {
        self.auto_cache.set_preset(preset);
    }

    pub fn on_reload_config(&self, cfg: &AppConfig) {
        self.auto_cache.set_preset(resolve_preset_from_config(cfg));
    }

    /// Imports a user-selected image as a custom 32×32 monochrome icon override for `cache_key`.
    pub fn import_custom_icon(
        &self,
        cache_key: &str,
        image_path: &Path,
    ) -> Result<Arc<[u8; MASK_BYTES]>, String> {
        self.auto_cache.import_custom_icon(cache_key, image_path)
    }

    /// Removes a user custom icon override so the item reverts to automatic icon resolution.
    pub fn remove_custom_icon(&self, cache_key: &str) {
        self.auto_cache.remove_custom_icon(cache_key);
    }

    /// Returns `true` if a user custom override `.mask` exists for `cache_key`.
    pub fn has_custom_override(&self, cache_key: &str) -> bool {
        let hash = hash_cache_key(cache_key);
        self.custom_dir.join(format!("{hash}.mask")).exists()
    }

    /// Purges RAM LRU, thumbnail cache, and disk `.mask` cache (preserving `custom_icons/`).
    pub fn clear_cache(&self) {
        self.auto_cache.clear_cache();
        self.thumbs.write().clear();
    }

    /// Wakes the background COM extractor thread cleanly during shutdown teardown.
    pub fn wake_for_shutdown(&self) {
        self.auto_cache.wake_for_shutdown();
    }

    /// Draws the resolved icon for a row into `rect`, tinted to `tint` (typically theme
    /// accent on selected/pinned rows or muted/secondary text on unselected rows).
    pub fn draw_icon(
        &self,
        rt: &ID2D1DCRenderTarget,
        factory: &ID2D1Factory,
        brush: &ID2D1SolidColorBrush,
        hint: &IconHint,
        title_hint: &str,
        subtitle_hint: &str,
        tint: Rgba,
        rect: RectF,
    ) {
        // 1. Check user custom override first for any addressable key.
        if let Some(key) = custom_override_key(hint)
            && self.has_custom_override(key)
            && let Some(mask) = self.auto_cache.get_or_queue(key, "")
        {
            draw_tinted_mask(rt, &mask, tint, rect);
            return;
        }

        match hint {
            IconHint::Brand(name) => {
                if !draw_brand_icon(rt, factory, brush, name, rect) {
                    draw_generic_icon(rt, factory, brush, "apps", rect);
                }
            }
            IconHint::App { id, target_path } => {
                let target_str = target_path
                    .as_deref()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();

                // 2. Built-in 20 brand emblems take priority over noisy raster extractions.
                let brand_probe = if !target_str.is_empty() {
                    target_str.as_str()
                } else {
                    id.as_str()
                };
                if let Some(brand) = detect_brand_for_app(title_hint, brand_probe) {
                    let _ = draw_brand_icon(rt, factory, brush, brand, rect);
                    return;
                }

                // 3. Cached or queued background COM Sobel mask.
                let parse_target = build_app_parse_target(id, target_path.as_deref());
                if let Some(mask) = self.auto_cache.get_or_queue(id, &parse_target) {
                    draw_tinted_mask(rt, &mask, tint, rect);
                    return;
                }

                // 4. Crisp fallback while async extraction completes (`wm::ICON_READY` repaints).
                draw_generic_icon(rt, factory, brush, "apps", rect);
            }
            IconHint::File(path) => {
                let path_str = path.to_string_lossy();
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or_default();

                if ext.eq_ignore_ascii_case("exe") || ext.eq_ignore_ascii_case("lnk") {
                    let key = format!("file:{}", path_str.to_ascii_lowercase());
                    if let Some(mask) = self.auto_cache.get_or_queue(&key, &path_str) {
                        draw_tinted_mask(rt, &mask, tint, rect);
                        return;
                    }
                }
                draw_generic_icon(rt, factory, brush, icon_for_extension(ext), rect);
            }
            IconHint::Extension(ext) => {
                draw_generic_icon(rt, factory, brush, icon_for_extension(ext), rect);
            }
            IconHint::Folder => {
                draw_generic_icon(rt, factory, brush, "folder", rect);
            }
            IconHint::Generic(name) => {
                // Upgrade generic web/bang globe icons to crisp brand emblems when recognized.
                if *name == "globe"
                    && let Some(brand) = detect_brand_for_url(subtitle_hint)
                        .or_else(|| detect_brand_for_url(title_hint))
                {
                    let _ = draw_brand_icon(rt, factory, brush, brand, rect);
                    return;
                }
                draw_generic_icon(rt, factory, brush, name, rect);
            }
        }
    }

    /// Draws an aspect-preserving lossless PNG thumbnail (used by `cb ` image previews and
    /// `?` attached image chips) backed by a 32-entry RAM LRU.
    pub fn draw_image_thumbnail(
        &self,
        rt: &ID2D1DCRenderTarget,
        path: &Path,
        dest: RectF,
        opacity: f32,
    ) -> bool {
        let Some((w, h, bgra)) = self.get_or_load_thumbnail(path) else {
            return false;
        };
        if w == 0 || h == 0 || dest.w <= 1.0 || dest.h <= 1.0 {
            return false;
        }

        let Some(bmp) = create_d2d_bitmap(rt, w, h, &bgra) else {
            return false;
        };

        // Fit inside `dest` preserving original aspect ratio.
        let scale = (dest.w / w as f32).min(dest.h / h as f32);
        let draw_w = (w as f32 * scale).max(1.0);
        let draw_h = (h as f32 * scale).max(1.0);
        let draw_x = dest.x + (dest.w - draw_w) * 0.5;
        let draw_y = dest.y + (dest.h - draw_h) * 0.5;
        let fitted = D2D_RECT_F {
            left: draw_x,
            top: draw_y,
            right: draw_x + draw_w,
            bottom: draw_y + draw_h,
        };

        unsafe {
            rt.DrawBitmap(
                &bmp,
                Some(&fitted),
                opacity.clamp(0.0, 1.0),
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
        }
        true
    }

    /// Evicts a single thumbnail (e.g. after deleting an image clip from history).
    pub fn invalidate_thumbnail(&self, path: &Path) {
        self.thumbs.write().remove(path);
    }

    fn get_or_load_thumbnail(&self, path: &Path) -> Option<(u32, u32, Arc<[u8]>)> {
        {
            let mut guard = self.thumbs.write();
            if let Some(entry) = guard.get_mut(path) {
                entry.last_used = self.thumb_tick.fetch_add(1, Ordering::Relaxed);
                return Some((entry.width, entry.height, Arc::clone(&entry.premul_bgra)));
            }
        }

        let dyn_img = image::open(path).ok()?;
        let resized = if dyn_img.width() > MAX_THUMB_EDGE || dyn_img.height() > MAX_THUMB_EDGE {
            dyn_img.resize(MAX_THUMB_EDGE, MAX_THUMB_EDGE, FilterType::Triangle)
        } else {
            dyn_img
        };
        let rgba = resized.to_rgba8();
        let (w, h) = rgba.dimensions();
        let premul = rgba_to_premultiplied_bgra(rgba.as_raw());
        let arc: Arc<[u8]> = Arc::from(premul);

        let mut guard = self.thumbs.write();
        let stamp = self.thumb_tick.fetch_add(1, Ordering::Relaxed);
        guard.insert(
            path.to_path_buf(),
            CachedThumb {
                width: w,
                height: h,
                premul_bgra: Arc::clone(&arc),
                last_used: stamp,
            },
        );
        if guard.len() > MAX_THUMB_LRU
            && let Some(oldest) = guard
                .iter()
                .min_by_key(|(_, v)| v.last_used)
                .map(|(k, _)| k.clone())
        {
            guard.remove(&oldest);
        }

        Some((w, h, arc))
    }
}

/// Renders a 32×32 monochrome alpha mask tinted to `tint` into `rect` via Direct2D.
pub fn draw_tinted_mask(
    rt: &ID2D1DCRenderTarget,
    mask: &[u8; MASK_BYTES],
    tint: Rgba,
    rect: RectF,
) {
    let mut bgra = [0u8; MASK_BYTES * 4];
    let r = u32::from(tint.r);
    let g = u32::from(tint.g);
    let b = u32::from(tint.b);
    let base_a = u32::from(tint.a);

    for (i, &m) in mask.iter().enumerate() {
        let a = (u32::from(m) * base_a + 127) / 255;
        let off = i * 4;
        // Premultiplied BGRA8 for `D2D1_ALPHA_MODE_PREMULTIPLIED`.
        bgra[off] = ((b * a + 127) / 255) as u8;
        bgra[off + 1] = ((g * a + 127) / 255) as u8;
        bgra[off + 2] = ((r * a + 127) / 255) as u8;
        bgra[off + 3] = a as u8;
    }

    let Some(bmp) = create_d2d_bitmap(rt, MASK_DIM as u32, MASK_DIM as u32, &bgra) else {
        return;
    };
    let dest = rect.to_d2d();
    unsafe {
        rt.DrawBitmap(
            &bmp,
            Some(&dest),
            1.0,
            D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
            None,
        );
    }
}

fn create_d2d_bitmap(
    rt: &ID2D1DCRenderTarget,
    width: u32,
    height: u32,
    premul_bgra: &[u8],
) -> Option<ID2D1Bitmap> {
    let expected = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    if premul_bgra.len() < expected {
        return None;
    }
    let props = D2D1_BITMAP_PROPERTIES {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
    };
    let size = D2D_SIZE_U { width, height };
    let pitch = width.saturating_mul(4);
    unsafe { rt.CreateBitmap(size, Some(premul_bgra.as_ptr().cast()), pitch, &props) }.ok()
}

fn rgba_to_premultiplied_bgra(rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rgba.len());
    for px in rgba.chunks_exact(4) {
        let a = u32::from(px[3]);
        let r = (u32::from(px[0]) * a + 127) / 255;
        let g = (u32::from(px[1]) * a + 127) / 255;
        let b = (u32::from(px[2]) * a + 127) / 255;
        out.extend_from_slice(&[b as u8, g as u8, r as u8, px[3]]);
    }
    out
}

fn custom_override_key(hint: &IconHint) -> Option<&str> {
    match hint {
        IconHint::App { id, .. } => Some(id.as_str()),
        IconHint::Brand(name) => Some(*name),
        _ => None,
    }
}

fn build_app_parse_target(id: &str, target_path: Option<&Path>) -> String {
    if let Some(p) = target_path
        && p.exists()
    {
        return p.to_string_lossy().into_owned();
    }
    if let Some(aumid) = id.strip_prefix("app:") {
        return format!("shell:AppsFolder\\{aumid}");
    }
    String::new()
}

fn resolve_preset_from_config(_cfg: &AppConfig) -> SobelPreset {
    // Wired to `cfg.icon_preset` in Phase 5 Settings UI; defaults to CleanOutline.
    SobelPreset::CleanOutline
}

fn hash_cache_key(key: &str) -> String {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in key.to_ascii_lowercase().as_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}
