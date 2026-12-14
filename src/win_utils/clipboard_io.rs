use std::ffi::c_void;
use std::io::Cursor;
use std::mem::size_of;
use std::sync::OnceLock;
use std::thread;
use std::time::Duration;

use image::{ImageFormat, RgbaImage};
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::Graphics::Gdi::{
    BI_BITFIELDS, BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC,
    DIB_RGB_COLORS, DeleteDC, GetDIBits, GetObjectW, HBITMAP,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Ole::{CF_BITMAP, CF_DIB, CF_DIBV5, CF_UNICODETEXT};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY, VK_CONTROL, VK_MENU, VK_SHIFT, VK_V,
};
use windows::core::w;

/// Maximum UTF-8 byte length captured for a single text clipboard entry (512 KB).
pub const MAX_CLIPBOARD_TEXT_BYTES: usize = 512 * 1024;

/// Decoded clipboard image payload normalized to lossless PNG bytes.
#[derive(Debug, Clone)]
pub struct ClipboardImageData {
    pub png_bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// RAII guard for Win32 clipboard ownership with bounded retry against transient locks.
struct ClipboardGuard;

impl ClipboardGuard {
    fn open(owner: Option<HWND>) -> Result<Self, String> {
        const MAX_ATTEMPTS: usize = 10;
        for attempt in 0..MAX_ATTEMPTS {
            // SAFETY: `OpenClipboard` acquires the system clipboard mutex for the calling thread.
            if unsafe { OpenClipboard(owner) }.is_ok() {
                return Ok(Self);
            }
            if attempt + 1 < MAX_ATTEMPTS {
                thread::sleep(Duration::from_millis(8 + (attempt as u64) * 4));
            }
        }
        Err("OpenClipboard failed after retries (held by another process)".to_string())
    }
}

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        // SAFETY: Paired 1-to-1 with a successful `OpenClipboard` on this thread.
        let _ = unsafe { CloseClipboard() };
    }
}

/// Returns the registered clipboard format ID for native `"PNG"` payloads.
pub fn png_clipboard_format() -> u32 {
    static PNG_FMT: OnceLock<u32> = OnceLock::new();
    *PNG_FMT.get_or_init(|| unsafe { RegisterClipboardFormatW(w!("PNG")) })
}

/// Returns the monotonically increasing OS clipboard sequence number.
pub fn clipboard_sequence_number() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

/// Reads Unicode text from the clipboard (capped at `max_bytes`).
pub fn read_clipboard_text(max_bytes: usize) -> Option<String> {
    let fmt = CF_UNICODETEXT.0 as u32;
    if unsafe { IsClipboardFormatAvailable(fmt) }.is_err() {
        return None;
    }

    let _guard = ClipboardGuard::open(None).ok()?;
    let handle = unsafe { GetClipboardData(fmt) }.ok()?;
    if handle.is_invalid() {
        return None;
    }

    let hglobal = HGLOBAL(handle.0);
    let byte_len = unsafe { GlobalSize(hglobal) };
    if byte_len < 2 {
        return None;
    }

    let ptr = unsafe { GlobalLock(hglobal) };
    if ptr.is_null() {
        return None;
    }

    let max_u16 = (byte_len / 2).min(max_bytes.max(2));
    // SAFETY: `ptr` is locked global memory valid for at least `byte_len` bytes.
    let raw_slice = unsafe { std::slice::from_raw_parts(ptr.cast::<u16>(), max_u16) };
    let end = raw_slice.iter().position(|&c| c == 0).unwrap_or(raw_slice.len());
    let mut text = String::from_utf16_lossy(&raw_slice[..end]);
    let _ = unsafe { GlobalUnlock(hglobal) };

    if text.len() > max_bytes {
        let mut cut = max_bytes;
        while cut > 0 && !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text.truncate(cut);
    }

    (!text.is_empty()).then_some(text)
}

/// Reads an image from the clipboard, preserving full resolution and transparency as lossless PNG.
/// Priority order: native `"PNG"` → `CF_DIBV5` → `CF_DIB` → `CF_BITMAP`.
pub fn read_clipboard_image_png() -> Option<ClipboardImageData> {
    let png_fmt = png_clipboard_format();
    let has_png = png_fmt != 0 && unsafe { IsClipboardFormatAvailable(png_fmt) }.is_ok();
    let has_dibv5 = unsafe { IsClipboardFormatAvailable(CF_DIBV5.0 as u32) }.is_ok();
    let has_dib = unsafe { IsClipboardFormatAvailable(CF_DIB.0 as u32) }.is_ok();
    let has_bmp = unsafe { IsClipboardFormatAvailable(CF_BITMAP.0 as u32) }.is_ok();

    if !has_png && !has_dibv5 && !has_dib && !has_bmp {
        return None;
    }

    let _guard = ClipboardGuard::open(None).ok()?;

    if has_png && let Some(data) = read_raw_clipboard_bytes(png_fmt) {
        if let Ok(img) = image::load_from_memory(&data) {
            return Some(ClipboardImageData {
                png_bytes: data,
                width: img.width(),
                height: img.height(),
            });
        }
    }

    if has_dibv5
        && let Some(dib_bytes) = read_raw_clipboard_bytes(CF_DIBV5.0 as u32)
        && let Some(rgba) = decode_dib_to_rgba(&dib_bytes)
    {
        return encode_rgba_as_png(&rgba);
    }

    if has_dib
        && let Some(dib_bytes) = read_raw_clipboard_bytes(CF_DIB.0 as u32)
        && let Some(rgba) = decode_dib_to_rgba(&dib_bytes)
    {
        return encode_rgba_as_png(&rgba);
    }

    if has_bmp
        && let Ok(handle) = unsafe { GetClipboardData(CF_BITMAP.0 as u32) }
        && !handle.is_invalid()
        && let Some(rgba) = extract_hbitmap_to_rgba(HBITMAP(handle.0))
    {
        return encode_rgba_as_png(&rgba);
    }

    None
}

/// Writes UTF-8 text to the Windows clipboard as `CF_UNICODETEXT`.
pub fn write_clipboard_text(text: &str) -> Result<(), String> {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = unsafe {
        std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), wide.len() * size_of::<u16>())
    };

    let _guard = ClipboardGuard::open(None)?;
    unsafe { EmptyClipboard() }.map_err(|e| format!("EmptyClipboard failed: {e}"))?;
    set_clipboard_bytes(CF_UNICODETEXT.0 as u32, bytes)
}

/// Writes a lossless PNG image to the Windows clipboard in both `"PNG"` and `CF_DIB` formats
/// so both modern transparency-aware apps and legacy Win32 apps paste cleanly.
pub fn write_clipboard_image(png_bytes: &[u8]) -> Result<(), String> {
    let decoded = image::load_from_memory(png_bytes)
        .map_err(|e| format!("failed to decode PNG for clipboard: {e}"))?
        .to_rgba8();
    let dib_bytes = encode_rgba_to_dib32(&decoded);

    let _guard = ClipboardGuard::open(None)?;
    unsafe { EmptyClipboard() }.map_err(|e| format!("EmptyClipboard failed: {e}"))?;

    set_clipboard_bytes(CF_DIB.0 as u32, &dib_bytes)?;
    let png_fmt = png_clipboard_format();
    if png_fmt != 0 {
        let _ = set_clipboard_bytes(png_fmt, png_bytes);
    }
    Ok(())
}

/// Empties the Windows clipboard safely.
pub fn clear_clipboard() -> Result<(), String> {
    let _guard = ClipboardGuard::open(None)?;
    unsafe { EmptyClipboard() }.map_err(|e| format!("EmptyClipboard failed: {e}"))
}

/// Writes `text` to the clipboard, restores focus to `target_hwnd`, and sends `Ctrl+V`.
pub fn paste_text_no_focus(target_hwnd: HWND, text: &str) -> Result<(), String> {
    write_clipboard_text(text)?;
    crate::win_utils::restore_foreground_window(target_hwnd);
    thread::sleep(Duration::from_millis(35));
    send_ctrl_v_paste();
    Ok(())
}

/// Synthesizes a clean `Ctrl+V` keystroke into the currently focused background window.
pub fn send_ctrl_v_paste() {
    let mut inputs: Vec<INPUT> = Vec::with_capacity(8);

    // Release Alt/Shift if physically held so the target app sees a pure Ctrl+V.
    unsafe {
        if (GetAsyncKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0 {
            inputs.push(kbd_input(VK_MENU, KEYEVENTF_KEYUP));
        }
        if (GetAsyncKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0 {
            inputs.push(kbd_input(VK_SHIFT, KEYEVENTF_KEYUP));
        }
    }

    inputs.push(kbd_input(VK_CONTROL, KEYBD_EVENT_FLAGS(0)));
    inputs.push(kbd_input(VK_V, KEYBD_EVENT_FLAGS(0)));
    inputs.push(kbd_input(VK_V, KEYEVENTF_KEYUP));
    inputs.push(kbd_input(VK_CONTROL, KEYEVENTF_KEYUP));

    // SAFETY: `inputs` is a contiguous slice of initialized `INPUT` structs.
    unsafe {
        let _ = SendInput(&inputs, size_of::<INPUT>() as i32);
    }
}

fn kbd_input(vk: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn read_raw_clipboard_bytes(format: u32) -> Option<Vec<u8>> {
    let handle = unsafe { GetClipboardData(format) }.ok()?;
    if handle.is_invalid() {
        return None;
    }
    let hglobal = HGLOBAL(handle.0);
    let size = unsafe { GlobalSize(hglobal) };
    if size == 0 {
        return None;
    }
    let ptr = unsafe { GlobalLock(hglobal) };
    if ptr.is_null() {
        return None;
    }
    // SAFETY: `ptr` is locked global memory valid for `size` bytes.
    let bytes = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), size) }.to_vec();
    let _ = unsafe { GlobalUnlock(hglobal) };
    Some(bytes)
}

fn set_clipboard_bytes(format: u32, data: &[u8]) -> Result<(), String> {
    let hglobal = unsafe { GlobalAlloc(GMEM_MOVEABLE, data.len()) }
        .map_err(|e| format!("GlobalAlloc failed: {e}"))?;
    let ptr = unsafe { GlobalLock(hglobal) };
    if ptr.is_null() {
        let _ = unsafe { GlobalFree(Some(hglobal)) };
        return Err("GlobalLock returned null".to_string());
    }

    // SAFETY: `ptr` points to `data.len()` writable bytes owned by `hglobal`.
    unsafe {
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr.cast::<u8>(), data.len());
        let _ = GlobalUnlock(hglobal);
    }

    // On success, the OS takes ownership of `hglobal`; on failure we must free it.
    if let Err(e) = unsafe { SetClipboardData(format, Some(HANDLE(hglobal.0))) } {
        let _ = unsafe { GlobalFree(Some(hglobal)) };
        return Err(format!("SetClipboardData({format}) failed: {e}"));
    }
    Ok(())
}

fn encode_rgba_as_png(rgba: &RgbaImage) -> Option<ClipboardImageData> {
    let mut cursor = Cursor::new(Vec::new());
    rgba.write_to(&mut cursor, ImageFormat::Png).ok()?;
    Some(ClipboardImageData {
        png_bytes: cursor.into_inner(),
        width: rgba.width(),
        height: rgba.height(),
    })
}

/// Decodes a Windows `CF_DIB` or `CF_DIBV5` memory block into an RGBA image.
fn decode_dib_to_rgba(dib: &[u8]) -> Option<RgbaImage> {
    if dib.len() < size_of::<BITMAPINFOHEADER>() {
        return None;
    }

    let hdr_size = u32::from_le_bytes(dib[0..4].try_into().ok()?) as usize;
    let width_i32 = i32::from_le_bytes(dib[4..8].try_into().ok()?);
    let height_i32 = i32::from_le_bytes(dib[8..12].try_into().ok()?);
    let bit_count = u16::from_le_bytes(dib[14..16].try_into().ok()?);
    let compression = u32::from_le_bytes(dib[16..20].try_into().ok()?);
    let clr_used = u32::from_le_bytes(dib[32..36].try_into().ok()?) as usize;

    if hdr_size < 40 || width_i32 <= 0 || height_i32 == 0 {
        return None;
    }
    let width = width_i32 as u32;
    let top_down = height_i32 < 0;
    let height = height_i32.unsigned_abs();
    if width > 16_384 || height > 16_384 {
        return None;
    }

    // For BI_RGB/BI_BITFIELDS 24-bit and 32-bit DIBs, decode directly so alpha is preserved.
    let extra_masks = if hdr_size == 40 && compression == BI_BITFIELDS.0 {
        12usize
    } else {
        0usize
    };
    let palette_bytes = if bit_count <= 8 {
        (if clr_used == 0 { 1usize << bit_count } else { clr_used }) * 4
    } else {
        clr_used * 4
    };
    let pixel_offset = hdr_size.checked_add(extra_masks)?.checked_add(palette_bytes)?;

    if (bit_count == 32 || bit_count == 24)
        && (compression == BI_RGB.0 || compression == BI_BITFIELDS.0)
        && pixel_offset < dib.len()
    {
        let bpp = (bit_count / 8) as usize;
        let stride = ((width as usize * bpp) + 3) & !3;
        let required = pixel_offset.checked_add(stride.checked_mul(height as usize)?)?;
        if dib.len() >= required {
            let mut out = vec![0u8; (width as usize) * (height as usize) * 4];
            let mut any_non_zero_alpha = false;

            for y in 0..(height as usize) {
                let src_y = if top_down { y } else { (height as usize) - 1 - y };
                let src_row = &dib[pixel_offset + src_y * stride..];
                let dst_row = &mut out[y * (width as usize) * 4..];

                for x in 0..(width as usize) {
                    let s = x * bpp;
                    let d = x * 4;
                    dst_row[d] = src_row[s + 2];     // R
                    dst_row[d + 1] = src_row[s + 1]; // G
                    dst_row[d + 2] = src_row[s];     // B
                    let a = if bpp == 4 { src_row[s + 3] } else { 255 };
                    if bpp == 4 && a != 0 {
                        any_non_zero_alpha = true;
                    }
                    dst_row[d + 3] = a;
                }
            }

            // Legacy 32-bit GDI DIBs often leave the alpha channel zeroed; treat all-zero as opaque.
            if bit_count == 32 && !any_non_zero_alpha {
                for px in out.chunks_exact_mut(4) {
                    px[3] = 255;
                }
            }
            return RgbaImage::from_raw(width, height, out);
        }
    }

    // Fallback for indexed/RLE/exotic DIBs: prepend a 14-byte BITMAPFILEHEADER and use `image`.
    let file_size = (14usize).checked_add(dib.len())? as u32;
    let data_offset = (14usize).checked_add(pixel_offset)? as u32;
    let mut bmp = Vec::with_capacity(14 + dib.len());
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&file_size.to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    bmp.extend_from_slice(&data_offset.to_le_bytes());
    bmp.extend_from_slice(dib);
    image::load_from_memory_with_format(&bmp, ImageFormat::Bmp)
        .ok()
        .map(|img| img.to_rgba8())
}

fn extract_hbitmap_to_rgba(hbmp: HBITMAP) -> Option<RgbaImage> {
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
    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: bm.bmWidth,
            biHeight: -bm.bmHeight, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
    let hdc = unsafe { CreateCompatibleDC(None) };
    if hdc.is_invalid() {
        return None;
    }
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
    let _ = unsafe { DeleteDC(hdc) };
    if lines == 0 {
        return None;
    }

    let mut any_alpha = false;
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2); // BGRA -> RGBA
        if px[3] != 0 {
            any_alpha = true;
        }
    }
    if !any_alpha {
        for px in bgra.chunks_exact_mut(4) {
            px[3] = 255;
        }
    }
    RgbaImage::from_raw(w, h, bgra)
}

/// Encodes an RGBA image as a standard bottom-up 32-bit BGRA `CF_DIB` block.
fn encode_rgba_to_dib32(img: &RgbaImage) -> Vec<u8> {
    let w = img.width() as usize;
    let h = img.height() as usize;
    let hdr_size = size_of::<BITMAPINFOHEADER>();
    let mut out = Vec::with_capacity(hdr_size + w * h * 4);

    out.extend_from_slice(&(hdr_size as u32).to_le_bytes());
    out.extend_from_slice(&(img.width() as i32).to_le_bytes());
    out.extend_from_slice(&(img.height() as i32).to_le_bytes()); // positive = bottom-up
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&32u16.to_le_bytes()); // 32bpp BGRA
    out.extend_from_slice(&BI_RGB.0.to_le_bytes());
    out.extend_from_slice(&((w * h * 4) as u32).to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());

    let raw = img.as_raw();
    for y in (0..h).rev() {
        let row = &raw[y * w * 4..(y + 1) * w * 4];
        for px in row.chunks_exact(4) {
            out.push(px[2]); // B
            out.push(px[1]); // G
            out.push(px[0]); // R
            out.push(px[3]); // A
        }
    }
    out
}
