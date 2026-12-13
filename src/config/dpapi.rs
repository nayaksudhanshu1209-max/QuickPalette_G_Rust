use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use windows::Win32::Storage::FileSystem::{
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
};
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows::core::PCWSTR;

/// Application-specific DPAPI entropy salt so blobs are domain-separated to QuickPalette.
const DPAPI_ENTROPY: &[u8] = b"QuickPalette::BYOM::DPAPI::v1";

static EXE_DIR_CACHE: OnceLock<PathBuf> = OnceLock::new();

/// Resolves and caches the directory containing `QuickPalette.exe` via `GetModuleFileNameW`.
/// All config, caches, and histories are stored relative to this directory (100% portable).
pub fn exe_dir() -> &'static Path {
    EXE_DIR_CACHE
        .get_or_init(|| {
            resolve_exe_dir_win32().unwrap_or_else(|| {
                std::env::current_exe()
                    .ok()
                    .and_then(|p| p.parent().map(Path::to_path_buf))
                    .unwrap_or_else(|| PathBuf::from("."))
            })
        })
        .as_path()
}

/// Joins a relative path onto the portable executable directory.
pub fn portable_path(relative: impl AsRef<Path>) -> PathBuf {
    exe_dir().join(relative)
}

fn resolve_exe_dir_win32() -> Option<PathBuf> {
    let mut cap = 260usize;
    while cap <= 32_768 {
        let mut buf = vec![0u16; cap];
        // SAFETY: `buf` is valid writable UTF-16 memory of length `cap`; passing `None`
        // requests the current executable's full path.
        let len = unsafe { GetModuleFileNameW(None, &mut buf) } as usize;
        if len == 0 {
            return None;
        }
        if len < cap {
            let full = String::from_utf16_lossy(&buf[..len]);
            let path = PathBuf::from(full);
            return path.parent().map(Path::to_path_buf);
        }
        cap *= 2;
    }
    None
}

fn to_wide_null(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// Atomically writes `data` to `target` using a sibling `.tmp` file, `sync_all()`,
/// and `MoveFileExW(MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)`.
pub fn atomic_write_bytes(target: &Path, data: &[u8]) -> io::Result<()> {
    if let Some(parent) = target.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("data");
    let pid = std::process::id();
    let tmp_path = target.with_file_name(format!("{file_name}.{pid}.tmp"));

    let write_res = (|| -> io::Result<()> {
        let mut file = File::create(&tmp_path)?;
        file.write_all(data)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    let src_w = to_wide_null(tmp_path.as_os_str());
    let dst_w = to_wide_null(target.as_os_str());
    // SAFETY: Both `src_w` and `dst_w` are NUL-terminated UTF-16 buffers valid for the call.
    let move_res = unsafe {
        MoveFileExW(
            PCWSTR(src_w.as_ptr()),
            PCWSTR(dst_w.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };

    if let Err(win_err) = move_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(io::Error::other(format!(
            "MoveFileExW failed for {}: {win_err}",
            target.display()
        )));
    }
    Ok(())
}

/// Atomically writes UTF-8 text to `target`.
pub fn atomic_write_string(target: &Path, text: &str) -> io::Result<()> {
    atomic_write_bytes(target, text.as_bytes())
}

/// RAII guard ensuring DPAPI-allocated `LocalAlloc` buffers are scrubbed and freed.
struct LocalBlobGuard {
    blob: CRYPT_INTEGER_BLOB,
    scrub: bool,
}

impl Drop for LocalBlobGuard {
    fn drop(&mut self) {
        if !self.blob.pbData.is_null() {
            // SAFETY: `pbData` was allocated by `CryptProtectData` / `CryptUnprotectData`
            // with length `cbData` bytes and must be released with `LocalFree`.
            unsafe {
                if self.scrub && self.blob.cbData > 0 {
                    let slice =
                        std::slice::from_raw_parts_mut(self.blob.pbData, self.blob.cbData as usize);
                    for byte in slice {
                        std::ptr::write_volatile(byte, 0);
                    }
                }
                let _ = LocalFree(Some(HLOCAL(self.blob.pbData.cast())));
            }
            self.blob.pbData = std::ptr::null_mut();
            self.blob.cbData = 0;
        }
    }
}

/// Encrypts a UTF-8 API key for the current Windows user with DPAPI and returns a hex string.
pub fn dpapi_encrypt(plaintext: &str) -> Result<String, String> {
    if plaintext.is_empty() {
        return Ok(String::new());
    }

    let bytes = plaintext.as_bytes();
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(bytes.len()).map_err(|_| "secret too large".to_string())?,
        pbData: bytes.as_ptr().cast_mut(),
    };
    let entropy_blob = CRYPT_INTEGER_BLOB {
        cbData: DPAPI_ENTROPY.len() as u32,
        pbData: DPAPI_ENTROPY.as_ptr().cast_mut(),
    };
    let mut out_guard = LocalBlobGuard {
        blob: CRYPT_INTEGER_BLOB::default(),
        scrub: false,
    };

    // SAFETY: Input and entropy blobs point to live slices for the duration of the call;
    // output buffer ownership is immediately held by `out_guard`.
    unsafe {
        CryptProtectData(
            &in_blob,
            PCWSTR::null(),
            Some(&entropy_blob),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_guard.blob,
        )
    }
    .map_err(|e| format!("DPAPI CryptProtectData failed: {e}"))?;

    if out_guard.blob.pbData.is_null() || out_guard.blob.cbData == 0 {
        return Err("DPAPI returned an empty ciphertext buffer".to_string());
    }

    // SAFETY: `CryptProtectData` succeeded and populated `pbData` with `cbData` bytes.
    let cipher = unsafe {
        std::slice::from_raw_parts(out_guard.blob.pbData, out_guard.blob.cbData as usize)
    };
    Ok(encode_hex(cipher))
}

/// Decrypts a DPAPI hex blob produced by `dpapi_encrypt` back into a UTF-8 secret.
pub fn dpapi_decrypt(hex_blob: &str) -> Result<String, String> {
    let trimmed = hex_blob.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }

    let raw = decode_hex(trimmed)?;
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(raw.len()).map_err(|_| "ciphertext too large".to_string())?,
        pbData: raw.as_ptr().cast_mut(),
    };
    let entropy_blob = CRYPT_INTEGER_BLOB {
        cbData: DPAPI_ENTROPY.len() as u32,
        pbData: DPAPI_ENTROPY.as_ptr().cast_mut(),
    };
    let mut out_guard = LocalBlobGuard {
        blob: CRYPT_INTEGER_BLOB::default(),
        scrub: true,
    };

    // SAFETY: Input and entropy blobs point to live buffers; plaintext output buffer
    // is scrubbed and freed by `out_guard` on drop.
    unsafe {
        CryptUnprotectData(
            &in_blob,
            None,
            Some(&entropy_blob),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_guard.blob,
        )
    }
    .map_err(|e| format!("DPAPI CryptUnprotectData failed: {e}"))?;

    if out_guard.blob.pbData.is_null() {
        return Ok(String::new());
    }

    // SAFETY: `CryptUnprotectData` succeeded and populated `pbData` with `cbData` bytes.
    let plain_bytes = unsafe {
        std::slice::from_raw_parts(out_guard.blob.pbData, out_guard.blob.cbData as usize)
    };
    String::from_utf8(plain_bytes.to_vec())
        .map_err(|e| format!("decrypted API key is not valid UTF-8: {e}"))
}

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0F) as usize] as char);
    }
    out
}

fn decode_hex(s: &str) -> Result<Vec<u8>, String> {
    if !s.len().is_multiple_of(2) {
        return Err("invalid hex length in encrypted API key".to_string());
    }
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for chunk in bytes.chunks_exact(2) {
        let hi = hex_nibble(chunk[0]).ok_or_else(|| "invalid hex character".to_string())?;
        let lo = hex_nibble(chunk[1]).ok_or_else(|| "invalid hex character".to_string())?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
