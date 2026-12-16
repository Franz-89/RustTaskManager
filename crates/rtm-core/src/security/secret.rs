//! Storing the user's API key encrypted with DPAPI (current-user scope).
//!
//! The file holds only the `CryptProtectData` blob: it can be decrypted solely
//! by the same Windows user on the same machine, and the plain key never
//! touches the disk. A fixed application entropy binds the blob to this
//! program (it is not a secret, it only stops other DPAPI users from reading
//! the file by accident).

use std::{fs, io, path::Path, ptr::null};

use windows_sys::{
    Win32::{
        Foundation::{HLOCAL, LocalFree},
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
        },
    },
    w,
};

const ENTROPY: &[u8] = b"RustTaskManager.api-key.v1";
const MAX_KEY_LEN: usize = 256;

fn blob(bytes: &[u8]) -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr().cast_mut(),
    }
}

/// Copies and frees a blob returned by DPAPI.
fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
    // SAFETY: on success DPAPI returns `cbData` readable bytes at `pbData`.
    let bytes = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) }.to_vec();
    // SAFETY: the buffer was allocated by DPAPI with LocalAlloc.
    unsafe { LocalFree(out.pbData as HLOCAL) };
    bytes
}

fn protect(plain: &[u8]) -> io::Result<Vec<u8>> {
    let input = blob(plain);
    let entropy = blob(ENTROPY);
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    // SAFETY: the blobs point into live slices; the output is writable.
    let ok = unsafe {
        CryptProtectData(
            &input,
            w!("RustTaskManager API key"),
            &entropy,
            null(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(take(out))
}

fn unprotect(cipher: &[u8]) -> io::Result<Vec<u8>> {
    let input = blob(cipher);
    let entropy = blob(ENTROPY);
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    // SAFETY: the blobs point into live slices; the description output is not
    // requested; the output blob is writable.
    let ok = unsafe {
        CryptUnprotectData(
            &input,
            std::ptr::null_mut(),
            &entropy,
            null(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(take(out))
}

/// Encrypts `key` with DPAPI and writes it to `path` (parent folders are
/// created). The key is trimmed; it must be non-empty printable ASCII.
pub fn save_api_key(key: &str, path: &Path) -> io::Result<()> {
    let key = key.trim();
    if key.is_empty() || key.len() > MAX_KEY_LEN || !key.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the API key must be 1-256 printable ASCII characters",
        ));
    }
    let cipher = protect(key.as_bytes())?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temp = path.with_extension("tmp");
    fs::write(&temp, cipher)?;
    fs::rename(&temp, path)
}

/// Reads and decrypts the key saved by [`save_api_key`].
///
/// A missing file is `NotFound`; a file that another Windows user (or another
/// machine) wrote fails with the DPAPI error.
pub fn load_api_key(path: &Path) -> io::Result<String> {
    let plain = unprotect(&fs::read(path)?)?;
    String::from_utf8(plain)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "stored key is not text"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("rtm-dpapi-{tag}-{}.bin", std::process::id()))
    }

    #[test]
    fn round_trip_never_stores_the_plain_key() {
        let path = temp("roundtrip");
        save_api_key("  dummy-key-for-test \n", &path).unwrap();
        let stored = fs::read(&path).unwrap();
        assert!(
            !stored
                .windows(b"dummy-key-for-test".len())
                .any(|w| w == b"dummy-key-for-test"),
            "plain key found in the file"
        );
        assert_eq!(load_api_key(&path).unwrap(), "dummy-key-for-test");
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn rejects_bad_keys_and_missing_files() {
        let path = temp("bad");
        for bad in ["", "   ", "has space", "tab\tin", "caffè"] {
            assert_eq!(
                save_api_key(bad, &path).unwrap_err().kind(),
                io::ErrorKind::InvalidInput,
                "{bad:?}"
            );
        }
        assert!(!path.exists());
        assert_eq!(
            load_api_key(&path).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }

    #[test]
    fn tampered_file_fails_to_load() {
        let path = temp("tamper");
        save_api_key("dummy-key-for-test", &path).unwrap();
        let mut bytes = fs::read(&path).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0xFF;
        fs::write(&path, bytes).unwrap();
        assert!(load_api_key(&path).is_err());
        let _ = fs::remove_file(&path);
    }
}
