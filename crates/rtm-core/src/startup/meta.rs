//! Version-resource metadata (description, company) of the executables behind entries.

use std::{
    collections::HashMap,
    ffi::c_void,
    path::{Path, PathBuf},
    ptr::null_mut,
    sync::Arc,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_VER_GET_NEUTRAL, GetFileVersionInfoExW, GetFileVersionInfoSizeExW, VerQueryValueW,
};

/// Largest version resource that is read.
const MAX_VERSION_BYTES: u32 = 4 * 1024 * 1024;

/// Display facts of one executable.
#[derive(Clone, Default, Debug)]
pub(super) struct Meta {
    pub(super) description: Option<Arc<str>>,
    pub(super) company: Option<Arc<str>>,
}

/// Per-enumeration cache so each executable is read once.
#[derive(Default)]
pub(super) struct MetaCache {
    map: HashMap<PathBuf, Meta>,
}

impl MetaCache {
    pub(super) fn get(&mut self, path: &Path) -> Meta {
        self.map
            .entry(path.to_path_buf())
            .or_insert_with(|| read(path))
            .clone()
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn read(path: &Path) -> Meta {
    let Some(p) = path.to_str() else {
        return Meta::default();
    };
    let wpath = wide(p);
    let mut dummy = 0u32;
    // SAFETY: `wpath` is NUL-terminated; `dummy` is a valid output location.
    let size =
        unsafe { GetFileVersionInfoSizeExW(FILE_VER_GET_NEUTRAL, wpath.as_ptr(), &mut dummy) };
    if size == 0 || size > MAX_VERSION_BYTES {
        return Meta::default();
    }
    let mut buf = vec![0u8; size as usize];
    // SAFETY: `buf` is writable for `size` bytes and `wpath` is NUL-terminated.
    let ok = unsafe {
        GetFileVersionInfoExW(
            FILE_VER_GET_NEUTRAL,
            wpath.as_ptr(),
            0,
            size,
            buf.as_mut_ptr().cast::<c_void>(),
        )
    };
    if ok == 0 {
        return Meta::default();
    }
    let mut langs: Vec<(u16, u16)> = translations(&buf);
    for fallback in [(0x0409, 0x04B0), (0x0409, 0x04E4)] {
        if !langs.contains(&fallback) {
            langs.push(fallback);
        }
    }
    Meta {
        description: string_field(&buf, &langs, "FileDescription"),
        company: string_field(&buf, &langs, "CompanyName"),
    }
}

fn query<'a>(buf: &'a [u8], sub_block: &str) -> Option<&'a [u8]> {
    let wsub = wide(sub_block);
    let mut ptr: *mut c_void = null_mut();
    let mut len = 0u32;
    // SAFETY: `buf` holds a version resource filled by GetFileVersionInfoExW and `wsub` is
    // NUL-terminated; on success `ptr` points inside `buf` for `len` units.
    let ok = unsafe { VerQueryValueW(buf.as_ptr().cast(), wsub.as_ptr(), &mut ptr, &mut len) };
    if ok == 0 || ptr.is_null() || len == 0 {
        return None;
    }
    let start = (ptr as usize).checked_sub(buf.as_ptr() as usize)?;
    // Both Translation (bytes) and string values (UTF-16 units) are bounded by the buffer.
    Some(&buf[start..])
}

fn translations(buf: &[u8]) -> Vec<(u16, u16)> {
    let wsub = wide(r"\VarFileInfo\Translation");
    let mut ptr: *mut c_void = null_mut();
    let mut len = 0u32;
    // SAFETY: as in `query`.
    let ok = unsafe { VerQueryValueW(buf.as_ptr().cast(), wsub.as_ptr(), &mut ptr, &mut len) };
    if ok == 0 || ptr.is_null() {
        return Vec::new();
    }
    // SAFETY: VerQueryValueW reported `len` readable bytes at `ptr`, inside `buf`.
    let bytes = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), len as usize) };
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| {
            (
                u16::from_le_bytes([c[0], c[1]]),
                u16::from_le_bytes([c[2], c[3]]),
            )
        })
        .collect()
}

fn string_field(buf: &[u8], langs: &[(u16, u16)], name: &str) -> Option<Arc<str>> {
    for &(lang, cp) in langs {
        let sub = format!(r"\StringFileInfo\{lang:04x}{cp:04x}\{name}");
        let Some(tail) = query(buf, &sub) else {
            continue;
        };
        let units: Vec<u16> = tail
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .take_while(|&u| u != 0)
            .collect();
        let text = String::from_utf16_lossy(&units);
        let text = text.trim();
        if !text.is_empty() {
            return Some(Arc::from(text));
        }
    }
    None
}
