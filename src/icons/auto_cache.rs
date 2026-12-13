use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::c_void;
use std::fs;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use image::imageops::FilterType;
use parking_lot::RwLock;
use windows::Win32::Foundation::{HWND, LPARAM, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, GetDIBits, GetObjectW, HBITMAP, HDC,
};
use windows::Win32::Storage::FileSystem::{
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY,
};
use windows::Win32::UI::WindowsAndMessaging::{IsWindow, PostMessageW};
use windows::core::PCWSTR;

use crate::config::AppConfig;
use crate::hooks::wm;
use crate::win_utils::{ComGuard, to_wide_null};

/// Cached alpha mask dimensions (`32 x 32` = exact 1,024-byte `.mask` files).
pub const MASK_DIM: usize = 32;
pub const MASK_BYTES: usize = MASK_DIM * MASK_DIM;
const MAX_RAM_LRU: usize = 64;
const EXTRACT_SOURCE_PX: i32 = 64;

/// 5 Sobel line-art & monochrome silhouette presets for extracted application/file icons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SobelPreset {
    CleanOutline,
    BoldInk,
    CrispEdge,
    SoftSilhouette,
    MinimalSketch,
}

impl SobelPreset {
    pub const ALL: [Self; 5] = [
        Self::CleanOutline,
        Self::BoldInk,
        Self::CrispEdge,
        Self::SoftSilhouette,
        Self::MinimalSketch,
    ];

    pub fn slug(self) -> &'static str {
        match self {
            Self::CleanOutline => "clean_outline",
            Self::BoldInk => "bold_ink",
            Self::CrispEdge => "crisp_edge",
            Self::SoftSilhouette => "soft_silhouette",
            Self::MinimalSketch => "minimal_sketch",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::CleanOutline => "Clean Outline",
            Self::BoldInk => "Bold Ink",
            Self::CrispEdge => "Crisp Edge",
            Self::SoftSilhouette => "Soft Silhouette",
            Self::MinimalSketch => "Minimal Sketch",
        }
    }

    pub fn from_name(name: &str) -> Self {
        match name.trim().to_ascii_lowercase().as_str() {
            "bold_ink" | "bold ink" | "bold" => Self::BoldInk,
            "crisp_edge" | "crisp edge" | "crisp" => Self::CrispEdge,
            "soft_silhouette" | "soft silhouette" | "silhouette" => Self::SoftSilhouette,
            "minimal_sketch" | "minimal sketch" | "sketch" => Self::MinimalSketch,
            _ => Self::CleanOutline,
        }
    }
}

struct LruEntry {
    mask: Arc<[u8; MASK_BYTES]>,
    last_used: u64,
}

struct ExtractJob {
    cache_key: String,
    parse_target: String,
    preset: SobelPreset,
}

struct WorkerQueue {
    jobs: VecDeque<ExtractJob>,
    in_flight: HashSet<String>,
}

/// Asynchronous COM icon extractor with 64-entry RAM LRU and 1 KB `.mask` disk cache.
pub struct AutoIconCache {
    cache_dir: PathBuf,
    custom_dir: PathBuf,
    preset: RwLock<SobelPreset>,
    lru: Arc<RwLock<HashMap<String, LruEntry>>>,
    failed: Arc<RwLock<HashSet<String>>>,
    tick: Arc<AtomicU64>,
    queue: Arc<(Mutex<WorkerQueue>, Condvar)>,
    shutdown_flag: Arc<AtomicBool>,
}

impl AutoIconCache {
    pub fn new(
        shutdown_flag: Arc<AtomicBool>,
        notify_hwnd: HWND,
        initial_preset: SobelPreset,
    ) -> Self {
        let base_dir = AppConfig::config_path()
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let cache_dir = base_dir.join("icon_cache");
        let custom_dir = base_dir.join("custom_icons");
        let _ = fs::create_dir_all(&cache_dir);
        let _ = fs::create_dir_all(&custom_dir);

        let lru = Arc::new(RwLock::new(HashMap::with_capacity(MAX_RAM_LRU)));
        let failed = Arc::new(RwLock::new(HashSet::new()));
        let tick = Arc::new(AtomicU64::new(1));
        let queue = Arc::new((
            Mutex::new(WorkerQueue {
                jobs: VecDeque::new(),
                in_flight: HashSet::new(),
            }),
            Condvar::new(),
        ));

        spawn_extractor_worker(
            cache_dir.clone(),
            Arc::clone(&lru),
            Arc::clone(&failed),
            Arc::clone(&tick),
            Arc::clone(&queue),
            Arc::clone(&shutdown_flag),
            notify_hwnd.0 as usize,
        );

        Self {
            cache_dir,
            custom_dir,
            preset: RwLock::new(initial_preset),
            lru,
            failed,
            tick,
            queue,
            shutdown_flag,
        }
    }

    pub fn preset(&self) -> SobelPreset {
        *self.preset.read()
    }

    pub fn set_preset(&self, preset: SobelPreset) {
        let mut guard = self.preset.write();
        if *guard == preset {
            return;
        }
        *guard = preset;
        drop(guard);
        self.lru.write().clear();
        self.failed.write().clear();
    }

    /// Looks up a 32x32 alpha mask (custom override -> RAM LRU -> disk `.mask`).
    /// On a miss, schedules non-blocking background COM extraction and returns `None`.
    pub fn get_or_queue(&self, cache_key: &str, parse_target: &str) -> Option<Arc<[u8; MASK_BYTES]>> {
        let hash = hash_key(cache_key);
        let preset = *self.preset.read();
        let mem_key = format!("{}:{hash}", preset.slug());

        // 1. Check 64-entry RAM LRU.
        {
            let mut lru = self.lru.write();
            if let Some(entry) = lru.get_mut(&mem_key) {
                entry.last_used = self.tick.fetch_add(1, Ordering::Relaxed);
                return Some(Arc::clone(&entry.mask));
            }
        }

        // 2. Check user custom icon override first (`custom_icons/<hash>.mask`).
        let custom_path = self.custom_dir.join(format!("{hash}.mask"));
        if let Some(mask) = read_mask_file(&custom_path) {
            let arc = Arc::new(mask);
            insert_lru(&self.lru, &self.tick, mem_key, Arc::clone(&arc));
            return Some(arc);
        }

        // 3. Check persisted 1 KB preset disk cache (`icon_cache/<preset>/<hash>.mask`).
        let disk_path = preset_mask_path(&self.cache_dir, preset, &hash);
        if let Some(mask) = read_mask_file(&disk_path) {
            let arc = Arc::new(mask);
            insert_lru(&self.lru, &self.tick, mem_key, Arc::clone(&arc));
            return Some(arc);
        }

        // 4. Queue background extraction once (event-driven wake via Condvar).
        if parse_target.trim().is_empty() || self.failed.read().contains(&mem_key) {
            return None;
        }
        let (lock, cvar) = &*self.queue;
        if let Ok(mut q) = lock.lock()
            && q.in_flight.insert(mem_key)
        {
            q.jobs.push_back(ExtractJob {
                cache_key: cache_key.to_string(),
                parse_target: parse_target.to_string(),
                preset,
            });
            cvar.notify_one();
        }
        None
    }

    /// Imports a user-chosen PNG/ICO/JPG/WebP/BMP as a custom 32x32 monochrome icon mask.
    pub fn import_custom_icon(
        &self,
        cache_key: &str,
        image_path: &Path,
    ) -> Result<Arc<[u8; MASK_BYTES]>, String> {
        let img = image::open(image_path)
            .map_err(|e| format!("failed to open custom icon: {e}"))?
            .resize_exact(MASK_DIM as u32, MASK_DIM as u32, FilterType::Lanczos3)
            .to_rgba8();

        let mask = rgba_to_custom_mask(img.as_raw());
        let hash = hash_key(cache_key);
        let _ = fs::create_dir_all(&self.custom_dir);
        let dest = self.custom_dir.join(format!("{hash}.mask"));
        atomic_write_bytes(&dest, &mask)?;

        let arc = Arc::new(mask);
        let preset = *self.preset.read();
        let mem_key = format!("{}:{hash}", preset.slug());
        self.failed.write().remove(&mem_key);
        insert_lru(&self.lru, &self.tick, mem_key, Arc::clone(&arc));
        Ok(arc)
    }

    /// Removes a user custom icon override so the item reverts to automatic extraction.
    pub fn remove_custom_icon(&self, cache_key: &str) {
        let hash = hash_key(cache_key);
        let _ = fs::remove_file(self.custom_dir.join(format!("{hash}.mask")));
        self.lru.write().retain(|k, _| !k.ends_with(&hash));
        self.failed.write().retain(|k| !k.ends_with(&hash));
    }

    /// Purges RAM LRU and disk `.mask` cache while preserving `custom_icons/`.
    pub fn clear_cache(&self) {
        self.lru.write().clear();
        self.failed.write().clear();
        let _ = fs::remove_dir_all(&self.cache_dir);
        let _ = fs::create_dir_all(&self.cache_dir);
    }

    /// Wakes the background extractor thread so it exits promptly during teardown.
    pub fn wake_for_shutdown(&self) {
        self.shutdown_flag.store(true, Ordering::Release);
        let (_, cvar) = &*self.queue;
        cvar.notify_all();
    }
}

fn spawn_extractor_worker(
    cache_dir: PathBuf,
    lru: Arc<RwLock<HashMap<String, LruEntry>>>,
    failed: Arc<RwLock<HashSet<String>>>,
    tick: Arc<AtomicU64>,
    queue: Arc<(Mutex<WorkerQueue>, Condvar)>,
    shutdown: Arc<AtomicBool>,
    notify_hwnd_raw: usize,
) {
    let _ = thread::Builder::new()
        .name("qp-icon-extractor".to_string())
        .spawn(move || {
            let Ok(_com) = ComGuard::init_sta() else {
                return;
            };

            loop {
                let job = {
                    let (lock, cvar) = &*queue;
                    let Ok(mut guard) = lock.lock() else {
                        break;
                    };
                    while guard.jobs.is_empty() && !shutdown.load(Ordering::Acquire) {
                        guard = match cvar.wait(guard) {
                            Ok(g) => g,
                            Err(_) => return,
                        };
                    }
                    if shutdown.load(Ordering::Acquire) {
                        break;
                    }
                    guard.jobs.pop_front()
                };

                let Some(job) = job else { continue };
                let hash = hash_key(&job.cache_key);
                let mem_key = format!("{}:{hash}", job.preset.slug());

                if let Some((rgba, w, h)) = extract_shell_icon_rgba(&job.parse_target) {
                    let mask = process_sobel_mask(&rgba, w, h, job.preset);
                    let dest = preset_mask_path(&cache_dir, job.preset, &hash);
                    if let Some(parent) = dest.parent() {
                        let _ = fs::create_dir_all(parent);
                    }
                    let _ = atomic_write_bytes(&dest, &mask);
                    insert_lru(&lru, &tick, mem_key.clone(), Arc::new(mask));

                    if notify_hwnd_raw != 0 {
                        let hwnd = HWND(notify_hwnd_raw as *mut c_void);
                        unsafe {
                            if IsWindow(Some(hwnd)).as_bool() {
                                let _ = PostMessageW(Some(hwnd), wm::ICON_READY, WPARAM(0), LPARAM(0));
                            }
                        }
                    }
                } else {
                    failed.write().insert(mem_key.clone());
                }

                let (lock, _) = &*queue;
                if let Ok(mut guard) = lock.lock() {
                    guard.in_flight.remove(&mem_key);
                }
            }
        });
}

/// Extracts a 64x64 RGBA icon bitmap via COM `IShellItemImageFactory`.
fn extract_shell_icon_rgba(parse_target: &str) -> Option<(Vec<u8>, u32, u32)> {
    let wide = to_wide_null(parse_target);
    let factory: IShellItemImageFactory =
        unsafe { SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None) }.ok()?;

    let size = SIZE {
        cx: EXTRACT_SOURCE_PX,
        cy: EXTRACT_SOURCE_PX,
    };
    let hbmp = unsafe { factory.GetImage(size, SIIGBF_BIGGERSIZEOK | SIIGBF_ICONONLY) }.ok()?;
    if hbmp.is_invalid() {
        return None;
    }

    struct BmpGuard(HBITMAP);
    impl Drop for BmpGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                let _ = unsafe { DeleteObject(self.0.into()) };
            }
        }
    }
    let _bmp_guard = BmpGuard(hbmp);

    let mut bm = BITMAP::default();
    let got = unsafe {
        GetObjectW(
            hbmp.into(),
            size_of::<BITMAP>() as i32,
            Some((&mut bm as *mut BITMAP).cast::<c_void>()),
        )
    };
    if got == 0 || bm.bmWidth <= 0 || bm.bmHeight <= 0 {
        return None;
    }
    let w = bm.bmWidth as u32;
    let h = bm.bmHeight as u32;

    let hdc = unsafe { CreateCompatibleDC(None) };
    if hdc.is_invalid() {
        return None;
    }
    struct DcGuard(HDC);
    impl Drop for DcGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                let _ = unsafe { DeleteDC(self.0) };
            }
        }
    }
    let _dc_guard = DcGuard(hdc);

    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: -(h as i32), // top-down BGRA
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut bgra = vec![0u8; (w * h * 4) as usize];
    let lines = unsafe {
        GetDIBits(
            hdc,
            hbmp,
            0,
            h,
            Some(bgra.as_mut_ptr().cast::<c_void>()),
            &mut bmi,
            DIB_RGB_COLORS,
        )
    };
    if lines == 0 {
        return None;
    }

    // Convert BGRA -> RGBA and normalize alpha if legacy HBITMAP has all-zero alpha bytes.
    let any_alpha = bgra.chunks_exact(4).any(|px| px[3] != 0);
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
        if !any_alpha && (px[0] | px[1] | px[2]) != 0 {
            px[3] = 255;
        }
    }
    Some((bgra, w, h))
}

/// Converts a raw RGBA shell icon into a 32x32 monochrome alpha mask using the chosen Sobel preset.
fn process_sobel_mask(rgba: &[u8], w: u32, h: u32, preset: SobelPreset) -> [u8; MASK_BYTES] {
    let resized = image::RgbaImage::from_raw(w, h, rgba.to_vec())
        .map(|img| image::imageops::resize(&img, MASK_DIM as u32, MASK_DIM as u32, FilterType::Lanczos3));
    let Some(img) = resized else {
        return [0u8; MASK_BYTES];
    };

    let mut luma = [0.0f32; MASK_BYTES];
    let mut alpha = [0.0f32; MASK_BYTES];
    for y in 0..MASK_DIM {
        for x in 0..MASK_DIM {
            let p = img.get_pixel(x as u32, y as u32).0;
            let a = f32::from(p[3]) / 255.0;
            let l = (0.299 * f32::from(p[0]) + 0.587 * f32::from(p[1]) + 0.114 * f32::from(p[2]))
                / 255.0;
            let idx = y * MASK_DIM + x;
            alpha[idx] = a;
            luma[idx] = l * a;
        }
    }

    let sample = |arr: &[f32; MASK_BYTES], x: isize, y: isize| -> f32 {
        if x < 0 || y < 0 || x >= MASK_DIM as isize || y >= MASK_DIM as isize {
            0.0
        } else {
            arr[(y as usize) * MASK_DIM + (x as usize)]
        }
    };

    let mut edge = [0.0f32; MASK_BYTES];
    let mut max_edge = 0.001f32;
    for y in 0..MASK_DIM as isize {
        for x in 0..MASK_DIM as isize {
            let mut gx_l = 0.0f32;
            let mut gy_l = 0.0f32;
            let mut gx_a = 0.0f32;
            let mut gy_a = 0.0f32;
            const KX: [[f32; 3]; 3] = [[-1.0, 0.0, 1.0], [-2.0, 0.0, 2.0], [-1.0, 0.0, 1.0]];
            const KY: [[f32; 3]; 3] = [[-1.0, -2.0, -1.0], [0.0, 0.0, 0.0], [1.0, 2.0, 1.0]];
            for ky in 0..3 {
                for kx in 0..3 {
                    let sx = x + kx as isize - 1;
                    let sy = y + ky as isize - 1;
                    let lv = sample(&luma, sx, sy);
                    let av = sample(&alpha, sx, sy);
                    gx_l += lv * KX[ky][kx];
                    gy_l += lv * KY[ky][kx];
                    gx_a += av * KX[ky][kx];
                    gy_a += av * KY[ky][kx];
                }
            }
            let mag = (gx_l * gx_l + gy_l * gy_l)
                .sqrt()
                .max((gx_a * gx_a + gy_a * gy_a).sqrt() * 0.9);
            let idx = (y as usize) * MASK_DIM + (x as usize);
            edge[idx] = mag;
            if mag > max_edge {
                max_edge = mag;
            }
        }
    }

    let mut out = [0u8; MASK_BYTES];
    for i in 0..MASK_BYTES {
        let e = (edge[i] / max_edge).clamp(0.0, 1.0);
        let a = alpha[i];
        let val = match preset {
            SobelPreset::CleanOutline => ((e - 0.14) * 1.45).clamp(0.0, 1.0).powf(0.85),
            SobelPreset::BoldInk => ((e - 0.08) * 1.95).clamp(0.0, 1.0).max(a * 0.22),
            SobelPreset::CrispEdge => if e > 0.24 { ((e - 0.16) * 2.2).clamp(0.0, 1.0) } else { 0.0 },
            SobelPreset::SoftSilhouette => (a * 0.55 + e * 0.65).clamp(0.0, 1.0),
            SobelPreset::MinimalSketch => ((e - 0.22) * 1.35).clamp(0.0, 1.0).powf(1.15),
        };
        out[i] = (val * 255.0).round().clamp(0.0, 255.0) as u8;
    }
    out
}

fn rgba_to_custom_mask(rgba: &[u8]) -> [u8; MASK_BYTES] {
    let mut out = [0u8; MASK_BYTES];
    let has_transparency = rgba.chunks_exact(4).any(|px| px[3] < 245);
    for (i, px) in rgba.chunks_exact(4).take(MASK_BYTES).enumerate() {
        out[i] = if has_transparency {
            px[3]
        } else {
            let luma = (0.299 * f32::from(px[0]) + 0.587 * f32::from(px[1]) + 0.114 * f32::from(px[2]))
                as u8;
            255u8.saturating_sub(luma)
        };
    }
    out
}

fn insert_lru(
    lru: &RwLock<HashMap<String, LruEntry>>,
    tick: &AtomicU64,
    key: String,
    mask: Arc<[u8; MASK_BYTES]>,
) {
    let mut map = lru.write();
    let stamp = tick.fetch_add(1, Ordering::Relaxed);
    map.insert(key, LruEntry { mask, last_used: stamp });
    if map.len() > MAX_RAM_LRU
        && let Some(oldest) = map
            .iter()
            .min_by_key(|(_, v)| v.last_used)
            .map(|(k, _)| k.clone())
    {
        map.remove(&oldest);
    }
}

fn preset_mask_path(cache_dir: &Path, preset: SobelPreset, hash: &str) -> PathBuf {
    cache_dir.join(preset.slug()).join(format!("{hash}.mask"))
}

fn read_mask_file(path: &Path) -> Option<[u8; MASK_BYTES]> {
    let bytes = fs::read(path).ok()?;
    if bytes.len() != MASK_BYTES {
        return None;
    }
    let mut arr = [0u8; MASK_BYTES];
    arr.copy_from_slice(&bytes);
    Some(arr)
}

fn atomic_write_bytes(dest: &Path, data: &[u8]) -> Result<(), String> {
    let tmp = dest.with_extension("tmp");
    fs::write(&tmp, data).map_err(|e| format!("mask write failed: {e}"))?;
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

fn hash_key(key: &str) -> String {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in key.to_ascii_lowercase().as_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}
