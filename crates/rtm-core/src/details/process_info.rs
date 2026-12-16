//! Stage 1 of per-process detail collection: cheap facts fetched via
//! `PROCESS_QUERY_LIMITED_INFORMATION`.

use std::{ffi::c_void, mem::size_of, sync::Arc};

use windows_sys::{
    Wdk::System::Threading::{NtQueryInformationProcess, ProcessCommandLineInformation},
    Win32::{
        Foundation::{
            APPMODEL_ERROR_NO_PACKAGE, CloseHandle, ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS,
            FALSE, FILETIME, GetLastError, HANDLE, INVALID_HANDLE_VALUE, STATUS_BUFFER_OVERFLOW,
            STATUS_BUFFER_TOO_SMALL, STATUS_INFO_LENGTH_MISMATCH, UNICODE_STRING,
        },
        Storage::Packaging::Appx::GetPackageFullName,
        System::Threading::{
            GetProcessTimes, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW,
        },
    },
};

use crate::model::ProcessKey;

/// Maximum buffer size (in `u16` code units) for image paths and package names.
const MAX_WIDE_LEN: usize = 32_768;

/// Maximum buffer size (in bytes) for `ProcessCommandLineInformation`.
const MAX_CMDLINE_BYTES: usize = 1024 * 1024;

/// RAII wrapper for a Win32 `HANDLE` that closes it on drop.
pub(crate) struct OwnedHandle(HANDLE);

impl OwnedHandle {
    /// Wraps a raw handle, returning `None` if it is null or `INVALID_HANDLE_VALUE`.
    pub(crate) fn new(handle: HANDLE) -> Option<Self> {
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            None
        } else {
            Some(Self(handle))
        }
    }

    pub(crate) fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: `self.0` was checked to be a valid owned handle on construction
        // and is closed exactly once here.
        unsafe {
            CloseHandle(self.0);
        }
    }
}

/// Reusable scratch buffers kept on the details worker thread to avoid
/// per-process heap allocations during stage 1 queries.
pub(crate) struct Stage1Scratch {
    wide_buf: Vec<u16>,
    /// Stored as `usize` so the buffer is always pointer-aligned for `UNICODE_STRING`.
    nt_buf: Vec<usize>,
}

impl Stage1Scratch {
    pub(crate) fn new() -> Self {
        Self {
            wide_buf: vec![0u16; 512],
            nt_buf: vec![0usize; 128],
        }
    }
}

/// Output of stage 1 for one process.
#[derive(Debug, Default)]
pub(crate) struct CheapFacts {
    pub(crate) image_path: Option<Arc<str>>,
    pub(crate) command_line: Option<Arc<str>>,
    pub(crate) package_full_name: Option<Arc<str>>,
}

/// Queries cheap per-process facts using `PROCESS_QUERY_LIMITED_INFORMATION`.
///
/// Returns empty facts when access is denied (protected processes), the process
/// has exited, or the PID has been reused (creation time does not match `key`).
pub(crate) fn query_cheap_facts(key: ProcessKey, scratch: &mut Stage1Scratch) -> CheapFacts {
    if key.pid == 0 {
        return CheapFacts::default();
    }

    // SAFETY: `OpenProcess` is safe to call with any PID; a null handle means
    // the process is gone or access was denied.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, key.pid) };
    let Some(handle) = OwnedHandle::new(handle) else {
        return CheapFacts::default();
    };

    if query_creation_time(handle.raw()) != Some(key.create_time) {
        return CheapFacts::default();
    }

    let image_path = query_image_path(handle.raw(), &mut scratch.wide_buf);
    let command_line = query_command_line(handle.raw(), &mut scratch.nt_buf);
    let package_full_name = query_package_full_name(handle.raw(), &mut scratch.wide_buf);

    CheapFacts {
        image_path,
        command_line,
        package_full_name,
    }
}

/// Converts a Win32 `FILETIME` into a 64-bit tick count (100 ns intervals since 1601).
pub(crate) fn filetime_to_u64(ft: FILETIME) -> u64 {
    ((u64::from(ft.dwHighDateTime)) << 32) | u64::from(ft.dwLowDateTime)
}

/// Reads the creation time of an open process handle.
pub(crate) fn query_creation_time(handle: HANDLE) -> Option<u64> {
    let mut creation = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let mut exit = creation;
    let mut kernel = creation;
    let mut user = creation;

    // SAFETY: `handle` is a valid process handle with at least
    // `PROCESS_QUERY_LIMITED_INFORMATION`, and all four `FILETIME` pointers are valid.
    let ok = unsafe { GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) };
    if ok == FALSE {
        return None;
    }
    Some(filetime_to_u64(creation))
}

fn query_image_path(handle: HANDLE, buf: &mut Vec<u16>) -> Option<Arc<str>> {
    if buf.len() < 260 {
        buf.resize(260, 0);
    }

    for _ in 0..8 {
        let mut len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        // SAFETY: `handle` is a valid process handle and `buf` has space for `len` `u16` elements.
        let ok = unsafe {
            QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len)
        };
        if ok != FALSE {
            let used = (len as usize).min(buf.len());
            if used == 0 {
                return None;
            }
            return Some(Arc::from(String::from_utf16_lossy(&buf[..used])));
        }

        // SAFETY: `GetLastError` reads thread-local error state.
        let err = unsafe { GetLastError() };
        if err == ERROR_INSUFFICIENT_BUFFER && buf.len() < MAX_WIDE_LEN {
            let new_len = (buf.len() * 2).min(MAX_WIDE_LEN);
            buf.resize(new_len, 0);
            continue;
        }
        return None;
    }

    None
}

fn query_command_line(handle: HANDLE, buf: &mut Vec<usize>) -> Option<Arc<str>> {
    if buf.len() < 64 {
        buf.resize(64, 0);
    }

    for _ in 0..4 {
        let byte_len = buf.len() * size_of::<usize>();
        let Ok(byte_len_u32) = u32::try_from(byte_len) else {
            return None;
        };
        let mut return_len: u32 = 0;

        // SAFETY: `handle` is a valid process handle with limited query access;
        // `buf` is pointer-aligned (`Vec<usize>`) and has `byte_len_u32` writable bytes.
        let status = unsafe {
            NtQueryInformationProcess(
                handle,
                ProcessCommandLineInformation,
                buf.as_mut_ptr().cast::<c_void>(),
                byte_len_u32,
                &mut return_len,
            )
        };

        if status == STATUS_INFO_LENGTH_MISMATCH
            || status == STATUS_BUFFER_TOO_SMALL
            || status == STATUS_BUFFER_OVERFLOW
        {
            let needed = (return_len as usize).max(byte_len * 2);
            if needed > MAX_CMDLINE_BYTES {
                return None;
            }
            let words = needed.div_ceil(size_of::<usize>());
            buf.resize(words, 0);
            continue;
        }

        if status < 0 || byte_len < size_of::<UNICODE_STRING>() {
            return None;
        }

        // SAFETY: `buf` is aligned to `align_of::<usize>() >= align_of::<UNICODE_STRING>()`
        // and its byte length is at least `size_of::<UNICODE_STRING>()`.
        let unicode = unsafe { *(buf.as_ptr().cast::<UNICODE_STRING>()) };
        if unicode.Length == 0 || unicode.Buffer.is_null() || unicode.Length % 2 != 0 {
            return None;
        }

        let buf_start = buf.as_ptr() as usize;
        let buf_end = buf_start.checked_add(byte_len)?;
        let str_start = unicode.Buffer as usize;
        let str_bytes = usize::from(unicode.Length);
        let str_end = str_start.checked_add(str_bytes)?;

        if str_start < buf_start || str_end > buf_end || !str_start.is_multiple_of(2) {
            return None;
        }

        let char_count = str_bytes / 2;
        // SAFETY: We verified `unicode.Buffer` is non-null, 2-byte aligned, and the entire
        // `char_count` `u16` slice lies within our owned `buf`.
        let wide = unsafe { std::slice::from_raw_parts(unicode.Buffer, char_count) };
        let trimmed = trim_trailing_nuls(wide);
        if trimmed.is_empty() {
            return None;
        }
        return Some(Arc::from(String::from_utf16_lossy(trimmed)));
    }

    None
}

fn query_package_full_name(handle: HANDLE, buf: &mut Vec<u16>) -> Option<Arc<str>> {
    if buf.len() < 128 {
        buf.resize(128, 0);
    }

    for _ in 0..2 {
        let mut len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        // SAFETY: `handle` is a valid process handle and `buf` has space for `len` `u16` elements.
        let err = unsafe { GetPackageFullName(handle, &mut len, buf.as_mut_ptr()) };
        if err == ERROR_SUCCESS {
            let used = (len as usize).min(buf.len());
            let trimmed = trim_at_nul(&buf[..used]);
            if trimmed.is_empty() {
                return None;
            }
            return Some(Arc::from(String::from_utf16_lossy(trimmed)));
        }
        if err == ERROR_INSUFFICIENT_BUFFER {
            let needed = len as usize;
            if needed == 0 || needed > MAX_WIDE_LEN {
                return None;
            }
            buf.resize(needed, 0);
            continue;
        }
        if err == APPMODEL_ERROR_NO_PACKAGE {
            return None;
        }
        return None;
    }

    None
}

fn trim_trailing_nuls(mut slice: &[u16]) -> &[u16] {
    while let Some(&0) = slice.last() {
        slice = &slice[..slice.len() - 1];
    }
    slice
}

fn trim_at_nul(slice: &[u16]) -> &[u16] {
    match slice.iter().position(|&c| c == 0) {
        Some(pos) => &slice[..pos],
        None => slice,
    }
}

/// Converts a Rust string to a NUL-terminated UTF-16 buffer for Win32 wide APIs.
pub(crate) fn to_wide_nul(s: &str) -> Vec<u16> {
    let mut out: Vec<u16> = Vec::with_capacity(s.len() + 1);
    out.extend(s.encode_utf16());
    out.push(0);
    out
}

/// Returns the current process's `ProcessKey` (used by tests).
#[cfg(test)]
pub(crate) fn current_process_key() -> ProcessKey {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId};
    // SAFETY: `GetCurrentProcessId` and `GetCurrentProcess` have no preconditions.
    let pid = unsafe { GetCurrentProcessId() };
    // SAFETY: `GetCurrentProcess` returns a valid pseudo-handle.
    let create_time = query_creation_time(unsafe { GetCurrentProcess() }).unwrap_or(0);
    ProcessKey { pid, create_time }
}
