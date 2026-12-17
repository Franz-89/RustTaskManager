//! File version metadata extraction (`FileDescription`, `CompanyName`, `FileVersion`)
//! via the Win32 Version Information API.

use std::{ffi::c_void, mem::size_of, path::Path, ptr::null_mut, sync::Arc};

use windows_sys::Win32::{
    Foundation::FALSE,
    Storage::FileSystem::{
        FILE_VER_GET_NEUTRAL, GetFileVersionInfoExW, GetFileVersionInfoSizeExW, VS_FIXEDFILEINFO,
        VerQueryValueW,
    },
};

use super::process_info::to_wide_nul;

/// Maximum version resource size we are willing to read (16 MiB).
const MAX_VERSION_BYTES: usize = 16 * 1024 * 1024;

/// Fallback `(language, codepage)` translations tried after `\VarFileInfo\Translation`:
/// English (US) + Unicode (0x04B0) and English (US) + Windows-1252 (0x04E4).
const FALLBACK_TRANSLATIONS: [(u16, u16); 2] = [(0x0409, 0x04B0), (0x0409, 0x04E4)];

/// Version strings extracted from an executable's version resource.
#[derive(Debug, Default)]
pub(crate) struct VersionStrings {
    pub(crate) description: Option<Arc<str>>,
    pub(crate) company: Option<Arc<str>>,
    pub(crate) version: Option<Arc<str>>,
}

/// Reads `FileDescription`, `CompanyName`, and `FileVersion` from `path`, reusing `buf`.
pub(crate) fn query_version_info(path: &str, buf: &mut Vec<u8>) -> VersionStrings {
    let wide_path = to_wide_nul(path);
    let mut handle_dummy: u32 = 0;

    // SAFETY: `wide_path` is a valid NUL-terminated UTF-16 string and `handle_dummy` is valid.
    let size = unsafe {
        GetFileVersionInfoSizeExW(FILE_VER_GET_NEUTRAL, wide_path.as_ptr(), &mut handle_dummy)
    };
    if size == 0 || (size as usize) > MAX_VERSION_BYTES {
        return VersionStrings::default();
    }

    buf.clear();
    buf.resize(size as usize, 0);

    // SAFETY: `wide_path` is NUL-terminated and `buf` has length `size`.
    let ok = unsafe {
        GetFileVersionInfoExW(
            FILE_VER_GET_NEUTRAL,
            wide_path.as_ptr(),
            0,
            size,
            buf.as_mut_ptr().cast::<c_void>(),
        )
    };
    if ok == FALSE {
        return VersionStrings::default();
    }

    let parsed = query_translations(buf);
    let translations = candidate_translations(&parsed);

    let description = query_string_field(buf, &translations, "FileDescription");
    let company = query_string_field(buf, &translations, "CompanyName");
    let version = query_string_field(buf, &translations, "FileVersion")
        .or_else(|| query_fixed_file_version(buf));

    VersionStrings {
        description,
        company,
        version,
    }
}

/// Reads the fixed file version (`VS_FIXEDFILEINFO`) of the executable at `path` as `a.b.c.d`.
///
/// Returns `None` when the file has no version resource or its fixed version is all zeros.
pub fn file_version(path: &Path) -> Option<String> {
    let mut buf = Vec::new();
    // Fills `buf` with the raw version resource; the string fields are not needed here.
    query_version_info(&path.to_string_lossy(), &mut buf);
    if buf.is_empty() {
        return None;
    }
    query_fixed_file_version(&buf).map(|version| version.to_string())
}

/// Parses raw bytes from `\VarFileInfo\Translation` into `(lang_id, codepage)` pairs.
///
/// Each entry in Windows version resources is a `LANGANDCODEPAGE` struct of two
/// little-endian `u16` values (`wLanguage`, `wCodePage`). Trailing bytes fewer
/// than 4 are ignored.
pub(crate) fn parse_translations(bytes: &[u8]) -> Vec<(u16, u16)> {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| {
            let lang = u16::from_le_bytes([chunk[0], chunk[1]]);
            let codepage = u16::from_le_bytes([chunk[2], chunk[3]]);
            (lang, codepage)
        })
        .collect()
}

/// Builds the ordered list of `(lang_id, codepage)` pairs to probe, starting with
/// those reported by the binary and appending the standard English-US fallbacks
/// (`0409/04B0` and `0409/04E4`) without duplicates.
pub(crate) fn candidate_translations(parsed: &[(u16, u16)]) -> Vec<(u16, u16)> {
    let mut out = Vec::with_capacity(parsed.len() + FALLBACK_TRANSLATIONS.len());
    for &pair in parsed.iter().chain(FALLBACK_TRANSLATIONS.iter()) {
        if !out.contains(&pair) {
            out.push(pair);
        }
    }
    out
}

/// Formats `VS_FIXEDFILEINFO` `dwFileVersionMS` and `dwFileVersionLS` as `a.b.c.d`.
pub(crate) fn format_fixed_version(ms: u32, ls: u32) -> String {
    let major = (ms >> 16) & 0xFFFF;
    let minor = ms & 0xFFFF;
    let build = (ls >> 16) & 0xFFFF;
    let rev = ls & 0xFFFF;
    format!("{major}.{minor}.{build}.{rev}")
}

fn query_translations(buf: &[u8]) -> Vec<(u16, u16)> {
    let sub_block = to_wide_nul(r"\VarFileInfo\Translation");
    let mut ptr: *mut c_void = null_mut();
    let mut byte_len: u32 = 0;

    // SAFETY: `buf` holds a version resource returned by `GetFileVersionInfoExW` and
    // `sub_block` is NUL-terminated UTF-16.
    let ok = unsafe {
        VerQueryValueW(
            buf.as_ptr().cast::<c_void>(),
            sub_block.as_ptr(),
            &mut ptr,
            &mut byte_len,
        )
    };
    if ok == FALSE || ptr.is_null() || byte_len < 4 {
        return Vec::new();
    }

    let Some(bytes) = slice_within_buf(buf, ptr.cast::<u8>(), byte_len as usize) else {
        return Vec::new();
    };
    parse_translations(bytes)
}

fn query_string_field(buf: &[u8], translations: &[(u16, u16)], field: &str) -> Option<Arc<str>> {
    for &(lang, codepage) in translations {
        let query = format!(r"\StringFileInfo\{lang:04X}{codepage:04X}\{field}");
        let sub_block = to_wide_nul(&query);
        let mut ptr: *mut c_void = null_mut();
        let mut char_len: u32 = 0;

        // SAFETY: `buf` holds a version resource and `sub_block` is NUL-terminated UTF-16.
        let ok = unsafe {
            VerQueryValueW(
                buf.as_ptr().cast::<c_void>(),
                sub_block.as_ptr(),
                &mut ptr,
                &mut char_len,
            )
        };
        if ok == FALSE || ptr.is_null() || char_len == 0 {
            continue;
        }

        let Some(byte_len) = (char_len as usize).checked_mul(size_of::<u16>()) else {
            continue;
        };
        let Some(raw_bytes) = slice_within_buf(buf, ptr.cast::<u8>(), byte_len) else {
            continue;
        };

        // Read UTF-16 code units without assuming pointer alignment inside the resource blob.
        let mut wide = Vec::with_capacity(char_len as usize);
        for &chunk in raw_bytes.as_chunks::<2>().0 {
            let code = u16::from_le_bytes(chunk);
            if code == 0 {
                break;
            }
            wide.push(code);
        }

        let s = String::from_utf16_lossy(&wide);
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            return Some(Arc::from(trimmed));
        }
    }
    None
}

fn query_fixed_file_version(buf: &[u8]) -> Option<Arc<str>> {
    let sub_block = to_wide_nul(r"\");
    let mut ptr: *mut c_void = null_mut();
    let mut byte_len: u32 = 0;

    // SAFETY: `buf` holds a version resource and `sub_block` is NUL-terminated UTF-16.
    let ok = unsafe {
        VerQueryValueW(
            buf.as_ptr().cast::<c_void>(),
            sub_block.as_ptr(),
            &mut ptr,
            &mut byte_len,
        )
    };
    if ok == FALSE || ptr.is_null() || (byte_len as usize) < size_of::<VS_FIXEDFILEINFO>() {
        return None;
    }

    let raw = slice_within_buf(buf, ptr.cast::<u8>(), size_of::<VS_FIXEDFILEINFO>())?;
    // SAFETY: `raw` is verified to point inside `buf` with length `size_of::<VS_FIXEDFILEINFO>()`;
    // `read_unaligned` handles arbitrary alignment inside the version block.
    let fixed = unsafe { raw.as_ptr().cast::<VS_FIXEDFILEINFO>().read_unaligned() };
    if fixed.dwSignature != 0xFEEF_04BD {
        return None;
    }
    if fixed.dwFileVersionMS == 0 && fixed.dwFileVersionLS == 0 {
        return None;
    }
    Some(Arc::from(format_fixed_version(
        fixed.dwFileVersionMS,
        fixed.dwFileVersionLS,
    )))
}

/// Verifies that `[ptr .. ptr + len]` lies completely within `buf` and returns that subslice.
fn slice_within_buf(buf: &[u8], ptr: *const u8, len: usize) -> Option<&[u8]> {
    let start = buf.as_ptr() as usize;
    let end = start.checked_add(buf.len())?;
    let p = ptr as usize;
    let p_end = p.checked_add(len)?;
    if p < start || p_end > end {
        return None;
    }
    let offset = p - start;
    Some(&buf[offset..offset + len])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_translations_decodes_pairs_and_ignores_trailing_bytes() {
        // (0x0409, 0x04B0), (0x0410, 0x04E4), plus 2 trailing garbage bytes.
        let raw = [0x09, 0x04, 0xB0, 0x04, 0x10, 0x04, 0xE4, 0x04, 0xFF, 0xEE];
        assert_eq!(
            parse_translations(&raw),
            vec![(0x0409, 0x04B0), (0x0410, 0x04E4)]
        );
    }

    #[test]
    fn parse_translations_handles_empty_input() {
        assert!(parse_translations(&[]).is_empty());
        assert!(parse_translations(&[1, 2, 3]).is_empty());
    }

    #[test]
    fn candidate_translations_appends_fallbacks_without_duplicates() {
        assert_eq!(
            candidate_translations(&[(0x0410, 0x04B0), (0x0409, 0x04B0)]),
            vec![(0x0410, 0x04B0), (0x0409, 0x04B0), (0x0409, 0x04E4)]
        );
        assert_eq!(
            candidate_translations(&[]),
            vec![(0x0409, 0x04B0), (0x0409, 0x04E4)]
        );
    }

    #[test]
    fn format_fixed_version_formats_four_components() {
        assert_eq!(
            format_fixed_version(0x000A_0000, 0x585D_0001),
            "10.0.22621.1"
        );
    }

    #[test]
    fn live_kernel32_has_microsoft_version_info() {
        let mut buf = Vec::new();
        let info = query_version_info(r"C:\Windows\System32\kernel32.dll", &mut buf);
        assert!(info.company.as_deref().unwrap_or("").contains("Microsoft"));
        assert!(info.version.is_some());
        assert!(info.description.is_some());
    }
}
