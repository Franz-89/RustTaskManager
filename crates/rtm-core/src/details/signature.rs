//! Stage 3 of per-process detail collection: offline Authenticode and Windows catalog
//! signature verification via `WinVerifyTrust` and `CryptCATAdmin*`.

use std::{
    ffi::c_void,
    mem::size_of,
    ptr::{null, null_mut},
    sync::Arc,
};

use windows_sys::{
    Win32::{
        Foundation::{
            ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER,
            ERROR_PATH_NOT_FOUND, ERROR_SHARING_VIOLATION, FALSE, GENERIC_READ, GetLastError,
            HANDLE, INVALID_HANDLE_VALUE, TRUST_E_NOSIGNATURE, TRUST_E_PROVIDER_UNKNOWN,
            TRUST_E_SUBJECT_FORM_UNKNOWN,
        },
        Security::{
            Cryptography::{
                CERT_NAME_SIMPLE_DISPLAY_TYPE,
                Catalog::{
                    CATALOG_INFO, CryptCATAdminAcquireContext2,
                    CryptCATAdminCalcHashFromFileHandle2, CryptCATAdminEnumCatalogFromHash,
                    CryptCATAdminReleaseCatalogContext, CryptCATAdminReleaseContext,
                    CryptCATCatalogInfoFromContext,
                },
                CertGetNameStringW,
            },
            WinTrust::{
                DRIVER_ACTION_VERIFY, WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_CATALOG_INFO,
                WINTRUST_DATA, WINTRUST_DATA_0, WINTRUST_FILE_INFO, WTD_CACHE_ONLY_URL_RETRIEVAL,
                WTD_CHOICE_CATALOG, WTD_CHOICE_FILE, WTD_REVOCATION_CHECK_NONE, WTD_REVOKE_NONE,
                WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UI_NONE, WTD_UICONTEXT_EXECUTE,
                WTHelperGetProvCertFromChain, WTHelperGetProvSignerFromChain,
                WTHelperProvDataFromStateData, WinVerifyTrust,
            },
        },
        Storage::FileSystem::{
            CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_DELETE, FILE_SHARE_READ,
            FILE_SHARE_WRITE, OPEN_EXISTING,
        },
    },
    core::GUID,
};

use crate::model::Signature;

use super::process_info::{OwnedHandle, to_wide_nul};

/// Wide `"SHA256\0"` algorithm identifier for `CryptCATAdminAcquireContext2`.
const SHA256_ALG_WIDE: [u16; 7] = [
    b'S' as u16,
    b'H' as u16,
    b'A' as u16,
    b'2' as u16,
    b'5' as u16,
    b'6' as u16,
    0,
];

/// Reusable Windows catalog admin context (SHA-256) owned by the worker thread.
pub(crate) struct CatalogContext {
    handle: isize,
}

impl CatalogContext {
    /// Acquires a SHA-256 catalog admin context for driver/system catalog lookups.
    pub(crate) fn acquire() -> Option<Self> {
        let mut handle: isize = 0;
        let subsystem = DRIVER_ACTION_VERIFY;
        // SAFETY: All pointers are valid for the duration of the call; `SHA256_ALG_WIDE` is
        // NUL-terminated UTF-16.
        let ok = unsafe {
            CryptCATAdminAcquireContext2(
                &mut handle,
                &subsystem,
                SHA256_ALG_WIDE.as_ptr(),
                null(),
                0,
            )
        };
        if ok == FALSE || handle == 0 {
            None
        } else {
            Some(Self { handle })
        }
    }

    fn raw(&self) -> isize {
        self.handle
    }
}

impl Drop for CatalogContext {
    fn drop(&mut self) {
        // SAFETY: `self.handle` was acquired by `CryptCATAdminAcquireContext2` and has not
        // been released yet.
        unsafe {
            CryptCATAdminReleaseContext(self.handle, 0);
        }
    }
}

/// Ensures `WTD_STATEACTION_CLOSE` is called for a `WINTRUST_DATA` verified with
/// `WTD_STATEACTION_VERIFY`.
struct WvtStateGuard<'a> {
    action: GUID,
    data: &'a mut WINTRUST_DATA,
}

impl<'a> WvtStateGuard<'a> {
    fn verify(action: GUID, data: &'a mut WINTRUST_DATA) -> (i32, Self) {
        let mut guard = Self { action, data };
        // SAFETY: `guard.data` and its pointed-to file/catalog info struct remain valid
        // for the lifetime `'a`; `INVALID_HANDLE_VALUE` suppresses any UI.
        let status = unsafe {
            WinVerifyTrust(
                INVALID_HANDLE_VALUE,
                &mut guard.action,
                (guard.data as *mut WINTRUST_DATA).cast::<c_void>(),
            )
        };
        (status, guard)
    }

    fn state_data(&self) -> HANDLE {
        self.data.hWVTStateData
    }
}

impl Drop for WvtStateGuard<'_> {
    fn drop(&mut self) {
        self.data.dwStateAction = WTD_STATEACTION_CLOSE;
        // SAFETY: Paired with `WTD_STATEACTION_VERIFY` on the same `WINTRUST_DATA` to free
        // WinTrust's internal provider state.
        unsafe {
            WinVerifyTrust(
                INVALID_HANDLE_VALUE,
                &mut self.action,
                (self.data as *mut WINTRUST_DATA).cast::<c_void>(),
            );
        }
    }
}

/// RAII guard for a catalog info handle returned by `CryptCATAdminEnumCatalogFromHash`.
struct CatInfoGuard {
    admin: isize,
    info: isize,
}

impl CatInfoGuard {
    fn new(admin: isize, info: isize) -> Self {
        Self { admin, info }
    }

    /// Advances to the next catalog matching `hash`. Windows releases the previous
    /// `self.info` handle inside `CryptCATAdminEnumCatalogFromHash`.
    fn advance(&mut self, hash: &[u8]) -> bool {
        let Ok(cb_hash) = u32::try_from(hash.len()) else {
            return false;
        };
        let mut prev = self.info;
        // SAFETY: `self.admin` is a valid catalog admin handle; `hash` is valid for `cb_hash`
        // bytes; `prev` is either 0 or the previous handle returned by this function.
        let next = unsafe {
            CryptCATAdminEnumCatalogFromHash(self.admin, hash.as_ptr(), cb_hash, 0, &mut prev)
        };
        // `CryptCATAdminEnumCatalogFromHash` always releases `prev` when non-zero.
        self.info = next;
        next != 0
    }
}

impl Drop for CatInfoGuard {
    fn drop(&mut self) {
        if self.info != 0 {
            // SAFETY: `self.info` is a live catalog info handle not yet released by a
            // subsequent `CryptCATAdminEnumCatalogFromHash` call.
            unsafe {
                CryptCATAdminReleaseCatalogContext(self.admin, self.info, 0);
            }
        }
    }
}

/// Result of classifying a failed embedded `WinVerifyTrust` call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EmbeddedFailure {
    /// File has no embedded Authenticode signature — try catalog verification.
    NoEmbeddedSignature,
    /// Embedded signature is present but failed verification.
    Invalid,
    /// File could not be read or accessed.
    Unknown,
}

/// Verifies the Authenticode or catalog signature of `path` without any network access.
pub(crate) fn verify_signature(path: &str, catalog: Option<&CatalogContext>) -> Signature {
    let wide_path = to_wide_nul(path);

    // Open the file up front so access/missing-file errors map cleanly to `Unknown`
    // and we can share the handle between embedded verification and catalog hashing.
    // SAFETY: `wide_path` is NUL-terminated UTF-16.
    let raw_file = unsafe {
        CreateFileW(
            wide_path.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        )
    };
    let Some(file) = OwnedHandle::new(raw_file) else {
        return Signature::Unknown;
    };

    match verify_embedded(&wide_path, file.raw()) {
        Ok(sig) => return sig,
        Err(EmbeddedFailure::Invalid) => return Signature::Invalid,
        Err(EmbeddedFailure::Unknown) => return Signature::Unknown,
        Err(EmbeddedFailure::NoEmbeddedSignature) => {}
    }

    if let Some(cat) = catalog {
        verify_catalog(&wide_path, file.raw(), cat)
    } else if let Some(cat) = CatalogContext::acquire() {
        verify_catalog(&wide_path, file.raw(), &cat)
    } else {
        Signature::Unknown
    }
}

fn verify_embedded(wide_path: &[u16], file: HANDLE) -> Result<Signature, EmbeddedFailure> {
    let mut file_info = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: wide_path.as_ptr(),
        hFile: file,
        pgKnownSubject: null_mut(),
    };
    let mut wtd = base_wintrust_data(
        WTD_CHOICE_FILE,
        WINTRUST_DATA_0 {
            pFile: &mut file_info,
        },
    );

    let (status, guard) = WvtStateGuard::verify(WINTRUST_ACTION_GENERIC_VERIFY_V2, &mut wtd);
    if status == 0 {
        let signer = extract_signer_name(guard.state_data()).unwrap_or_else(|| Arc::from(""));
        return Ok(Signature::Signed { signer });
    }

    // SAFETY: `GetLastError` reads thread-local error state set by `WinVerifyTrust`.
    let last_err = unsafe { GetLastError() };
    Err(classify_embedded_failure(status, last_err))
}

fn verify_catalog(wide_path: &[u16], file: HANDLE, catalog: &CatalogContext) -> Signature {
    let Some(mut hash) = calc_file_hash(catalog.raw(), file) else {
        return Signature::Unsigned;
    };
    let member_tag = format_hash_member_tag(&hash);

    let mut cat_guard = CatInfoGuard::new(catalog.raw(), 0);
    let mut saw_catalog = false;

    while cat_guard.advance(&hash) {
        saw_catalog = true;
        let mut cat_info = CATALOG_INFO {
            cbStruct: size_of::<CATALOG_INFO>() as u32,
            wszCatalogFile: [0u16; 260],
        };
        // SAFETY: `cat_guard.info` is a valid catalog context and `cat_info.cbStruct` is set.
        if unsafe { CryptCATCatalogInfoFromContext(cat_guard.info, &mut cat_info, 0) } == FALSE {
            continue;
        }

        let mut wci = WINTRUST_CATALOG_INFO {
            cbStruct: size_of::<WINTRUST_CATALOG_INFO>() as u32,
            dwCatalogVersion: 0,
            pcwszCatalogFilePath: cat_info.wszCatalogFile.as_ptr(),
            pcwszMemberTag: member_tag.as_ptr(),
            pcwszMemberFilePath: wide_path.as_ptr(),
            hMemberFile: file,
            pbCalculatedFileHash: hash.as_mut_ptr(),
            cbCalculatedFileHash: hash.len() as u32,
            pcCatalogContext: null_mut(),
            hCatAdmin: catalog.raw(),
        };
        let mut wtd =
            base_wintrust_data(WTD_CHOICE_CATALOG, WINTRUST_DATA_0 { pCatalog: &mut wci });

        let (status, guard) = WvtStateGuard::verify(WINTRUST_ACTION_GENERIC_VERIFY_V2, &mut wtd);
        if status == 0 {
            let signer = extract_signer_name(guard.state_data()).unwrap_or_else(|| Arc::from(""));
            return Signature::Signed { signer };
        }
    }

    if saw_catalog {
        Signature::Invalid
    } else {
        Signature::Unsigned
    }
}

fn base_wintrust_data(union_choice: u32, payload: WINTRUST_DATA_0) -> WINTRUST_DATA {
    WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        pPolicyCallbackData: null_mut(),
        pSIPClientData: null_mut(),
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: union_choice,
        Anonymous: payload,
        dwStateAction: WTD_STATEACTION_VERIFY,
        hWVTStateData: null_mut(),
        pwszURLReference: null_mut(),
        // Strictly offline: no CRL/OCSP network fetches.
        dwProvFlags: WTD_REVOCATION_CHECK_NONE | WTD_CACHE_ONLY_URL_RETRIEVAL,
        dwUIContext: WTD_UICONTEXT_EXECUTE,
        pSignatureSettings: null_mut(),
    }
}

fn calc_file_hash(hcatadmin: isize, file: HANDLE) -> Option<Vec<u8>> {
    // SHA-256 is 32 bytes; start with 64 bytes to avoid a second pass in the common case.
    let mut hash = vec![0u8; 64];
    let mut cb_hash = hash.len() as u32;

    // SAFETY: `hcatadmin` and `file` are valid handles and `hash` has `cb_hash` writable bytes.
    let ok = unsafe {
        CryptCATAdminCalcHashFromFileHandle2(hcatadmin, file, &mut cb_hash, hash.as_mut_ptr(), 0)
    };
    if ok != FALSE {
        hash.truncate(cb_hash as usize);
        return if hash.is_empty() { None } else { Some(hash) };
    }

    // SAFETY: `GetLastError` reads thread-local error state.
    if unsafe { GetLastError() } == ERROR_INSUFFICIENT_BUFFER && cb_hash > 0 && cb_hash <= 1024 {
        hash.resize(cb_hash as usize, 0);
        // SAFETY: `hash` was resized to the required `cb_hash`.
        let ok2 = unsafe {
            CryptCATAdminCalcHashFromFileHandle2(
                hcatadmin,
                file,
                &mut cb_hash,
                hash.as_mut_ptr(),
                0,
            )
        };
        if ok2 != FALSE {
            hash.truncate(cb_hash as usize);
            return if hash.is_empty() { None } else { Some(hash) };
        }
    }

    None
}

fn extract_signer_name(state_data: HANDLE) -> Option<Arc<str>> {
    if state_data.is_null() {
        return None;
    }

    // SAFETY: `state_data` comes from a successful `WTD_STATEACTION_VERIFY` call and has not
    // yet been closed with `WTD_STATEACTION_CLOSE`.
    let prov_data = unsafe { WTHelperProvDataFromStateData(state_data) };
    if prov_data.is_null() {
        return None;
    }

    // SAFETY: `prov_data` is non-null and valid for the lifetime of `state_data`.
    let signer = unsafe { WTHelperGetProvSignerFromChain(prov_data, 0, FALSE, 0) };
    if signer.is_null() {
        return None;
    }

    // SAFETY: `signer` is non-null and valid for the lifetime of `state_data`.
    let prov_cert = unsafe { WTHelperGetProvCertFromChain(signer, 0) };
    if prov_cert.is_null() {
        return None;
    }

    // SAFETY: `prov_cert` was returned by `WTHelperGetProvCertFromChain`.
    let cert_ctx = unsafe { (*prov_cert).pCert };
    if cert_ctx.is_null() {
        return None;
    }

    // SAFETY: Querying required length by passing null buffer and 0 length is documented.
    let needed = unsafe {
        CertGetNameStringW(
            cert_ctx,
            CERT_NAME_SIMPLE_DISPLAY_TYPE,
            0,
            null(),
            null_mut(),
            0,
        )
    };
    if needed <= 1 {
        return None;
    }

    let mut buf = vec![0u16; needed as usize];
    // SAFETY: `buf` has space for `needed` `u16` characters.
    let written = unsafe {
        CertGetNameStringW(
            cert_ctx,
            CERT_NAME_SIMPLE_DISPLAY_TYPE,
            0,
            null(),
            buf.as_mut_ptr(),
            needed,
        )
    };
    if written <= 1 {
        return None;
    }

    let used = ((written as usize) - 1).min(buf.len());
    let name = String::from_utf16_lossy(&buf[..used]);
    let trimmed = name.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(Arc::from(trimmed))
    }
}

/// Classifies a non-zero `WinVerifyTrust` return value for an embedded file check.
pub(crate) fn classify_embedded_failure(status: i32, last_error: u32) -> EmbeddedFailure {
    if status == TRUST_E_NOSIGNATURE {
        let last_hr = last_error as i32;
        if last_hr == TRUST_E_NOSIGNATURE
            || last_hr == TRUST_E_SUBJECT_FORM_UNKNOWN
            || last_hr == TRUST_E_PROVIDER_UNKNOWN
        {
            return EmbeddedFailure::NoEmbeddedSignature;
        }
        if last_error == ERROR_ACCESS_DENIED
            || last_error == ERROR_FILE_NOT_FOUND
            || last_error == ERROR_PATH_NOT_FOUND
            || last_error == ERROR_SHARING_VIOLATION
        {
            return EmbeddedFailure::Unknown;
        }
        return EmbeddedFailure::Invalid;
    }

    if status == TRUST_E_SUBJECT_FORM_UNKNOWN || status == TRUST_E_PROVIDER_UNKNOWN {
        return EmbeddedFailure::NoEmbeddedSignature;
    }

    EmbeddedFailure::Invalid
}

/// Encodes a file hash as a NUL-terminated uppercase hex UTF-16 catalog member tag.
pub(crate) fn format_hash_member_tag(hash: &[u8]) -> Vec<u16> {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = Vec::with_capacity(hash.len() * 2 + 1);
    for &b in hash {
        out.push(u16::from(HEX[(b >> 4) as usize]));
        out.push(u16::from(HEX[(b & 0x0F) as usize]));
    }
    out.push(0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Foundation::TRUST_E_BAD_DIGEST;

    #[test]
    fn format_hash_member_tag_produces_uppercase_hex_nul_terminated() {
        let tag = format_hash_member_tag(&[0x00, 0x0A, 0xFE, 0x91]);
        let expected: Vec<u16> = "000AFE91\0".encode_utf16().collect();
        assert_eq!(tag, expected);
    }

    #[test]
    fn classify_embedded_failure_distinguishes_unsigned_invalid_and_access_errors() {
        assert_eq!(
            classify_embedded_failure(TRUST_E_NOSIGNATURE, TRUST_E_NOSIGNATURE as u32),
            EmbeddedFailure::NoEmbeddedSignature
        );
        assert_eq!(
            classify_embedded_failure(TRUST_E_NOSIGNATURE, TRUST_E_SUBJECT_FORM_UNKNOWN as u32),
            EmbeddedFailure::NoEmbeddedSignature
        );
        assert_eq!(
            classify_embedded_failure(TRUST_E_NOSIGNATURE, ERROR_ACCESS_DENIED),
            EmbeddedFailure::Unknown
        );
        assert_eq!(
            classify_embedded_failure(TRUST_E_NOSIGNATURE, TRUST_E_BAD_DIGEST as u32),
            EmbeddedFailure::Invalid
        );
        assert_eq!(
            classify_embedded_failure(TRUST_E_BAD_DIGEST, 0),
            EmbeddedFailure::Invalid
        );
    }

    #[test]
    fn live_kernel32_is_catalog_signed_by_microsoft() {
        let cat = CatalogContext::acquire();
        let sig = verify_signature(r"C:\Windows\System32\kernel32.dll", cat.as_ref());
        match sig {
            Signature::Signed { signer } => {
                assert!(
                    signer.contains("Microsoft"),
                    "expected Microsoft signer, got: {signer:?}"
                );
            }
            other => panic!("expected kernel32.dll to be Signed, got: {other:?}"),
        }
    }

    #[test]
    fn live_missing_file_returns_unknown() {
        let sig = verify_signature(r"C:\__rtm_nonexistent_file_12345__.exe", None);
        assert_eq!(sig, Signature::Unknown);
    }

    #[test]
    fn live_unsigned_temp_file_returns_unsigned() {
        let path =
            std::env::temp_dir().join(format!("rtm_unsigned_test_{}.bin", std::process::id()));
        std::fs::write(&path, b"not a signed binary").expect("write temp file");
        let sig = verify_signature(path.to_str().expect("utf-8 temp path"), None);
        let _ = std::fs::remove_file(&path);
        assert_eq!(sig, Signature::Unsigned);
    }
}
