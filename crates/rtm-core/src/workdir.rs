//! The current directory of another process, read from its PEB.
//!
//! `NtQueryInformationProcess` gives the address of the target's PEB; the PEB points at
//! `RTL_USER_PROCESS_PARAMETERS`, whose `CurrentDirectory.DosPath` is a `UNICODE_STRING` in the
//! target's memory. Both layouts are read for 64-bit targets and for 32-bit (WOW64) targets,
//! whose 32-bit PEB address comes from `ProcessWow64Information`. These structures are not
//! documented as stable, so every offset is bounds-checked and any surprise is an error, never
//! a panic. Needs `PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ`: protected processes
//! and processes of other users (without administrator rights) fail with `PermissionDenied`.

use std::{
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
};

use windows_sys::Wdk::System::Threading::{
    NtQueryInformationProcess, ProcessBasicInformation, ProcessWow64Information,
};
use windows_sys::Win32::{
    Foundation::{FILETIME, HANDLE},
    System::{
        Diagnostics::Debug::ReadProcessMemory,
        Threading::{
            GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
        },
    },
};

use crate::model::ProcessKey;

/// A directory longer than this (in UTF-16 units) is not a directory.
const MAX_CHARS: usize = 32_768;

/// Where the fields are in each layout.
struct Layout {
    /// `PEB.ProcessParameters`.
    parameters_in_peb: usize,
    /// `RTL_USER_PROCESS_PARAMETERS.CurrentDirectory.DosPath`.
    directory_in_parameters: usize,
    /// Pointer width of the target.
    pointer: usize,
}

const NATIVE: Layout = Layout {
    parameters_in_peb: 0x20,
    directory_in_parameters: 0x38,
    pointer: 8,
};
const WOW64: Layout = Layout {
    parameters_in_peb: 0x10,
    directory_in_parameters: 0x24,
    pointer: 4,
};

/// The current directory of the identified process, without a trailing backslash (except for
/// a drive root such as `C:\`).
pub fn current_directory(key: ProcessKey) -> io::Result<String> {
    // SAFETY: OpenProcess accepts any PID. The returned handle is owned on success.
    let raw = unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ,
            0,
            key.pid,
        )
    };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: OpenProcess returned a valid handle and transferred ownership.
    let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
    let process = handle.as_raw_handle();
    if create_time(process)? != key.create_time {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "process identity changed",
        ));
    }
    let peb32 = query_usize(process, ProcessWow64Information)?;
    let (peb, layout) = if peb32 != 0 {
        (peb32, WOW64)
    } else {
        // PROCESS_BASIC_INFORMATION: ExitStatus, PebBaseAddress, AffinityMask, BasePriority,
        // UniqueProcessId, InheritedFromUniqueProcessId (six pointer-sized fields).
        let mut basic = [0_usize; 6];
        let mut returned = 0_u32;
        // SAFETY: the output is a writable buffer of the stated size.
        let status = unsafe {
            NtQueryInformationProcess(
                process,
                ProcessBasicInformation,
                basic.as_mut_ptr().cast(),
                size_of_val(&basic) as u32,
                &mut returned,
            )
        };
        if status < 0 {
            return Err(io::Error::other(format!(
                "NtQueryInformationProcess failed: {status:#x}"
            )));
        }
        (basic[1], NATIVE)
    };
    if peb == 0 {
        return Err(io::Error::other("no PEB"));
    }
    let parameters = read_pointer(process, peb + layout.parameters_in_peb, layout.pointer)?;
    if parameters == 0 {
        return Err(io::Error::other("no process parameters"));
    }
    let directory = parameters + layout.directory_in_parameters;
    // UNICODE_STRING: Length (u16), MaximumLength (u16), [padding on 64-bit], Buffer.
    let mut head = [0_u8; 16];
    let head_len = 4 + layout.pointer + if layout.pointer == 8 { 4 } else { 0 };
    read(process, directory, &mut head[..head_len])?;
    let (length, buffer) = parse_unicode_string(&head[..head_len], layout.pointer)
        .ok_or_else(|| io::Error::other("invalid current directory"))?;
    let mut raw_text = vec![0_u8; length];
    read(process, buffer, &mut raw_text)?;
    let units: Vec<u16> = raw_text
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    Ok(trim_directory(&String::from_utf16_lossy(&units)))
}

/// Reads `(byte length, buffer address)` out of a `UNICODE_STRING` of the given pointer width.
fn parse_unicode_string(bytes: &[u8], pointer: usize) -> Option<(usize, usize)> {
    let length = usize::from(u16::from_le_bytes([*bytes.first()?, *bytes.get(1)?]));
    let offset = if pointer == 8 { 8 } else { 4 };
    let raw = bytes.get(offset..offset + pointer)?;
    let buffer = if pointer == 8 {
        usize::try_from(u64::from_le_bytes(raw.try_into().ok()?)).ok()?
    } else {
        u32::from_le_bytes(raw.try_into().ok()?) as usize
    };
    (length != 0 && length % 2 == 0 && length / 2 <= MAX_CHARS && buffer != 0)
        .then_some((length, buffer))
}

/// Drops the trailing backslash the loader keeps, except on a drive root.
fn trim_directory(path: &str) -> String {
    let trimmed = path.trim_end_matches('\\');
    if (trimmed.len() <= 2 && trimmed.ends_with(':')) || trimmed.is_empty() {
        path.to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn read_pointer(process: HANDLE, address: usize, width: usize) -> io::Result<usize> {
    let mut bytes = [0_u8; 8];
    read(process, address, &mut bytes[..width])?;
    Ok(if width == 8 {
        usize::try_from(u64::from_le_bytes(bytes)).map_err(|_| io::Error::other("bad pointer"))?
    } else {
        u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize
    })
}

fn read(process: HANDLE, address: usize, buffer: &mut [u8]) -> io::Result<()> {
    let mut done = 0_usize;
    // SAFETY: the buffer is writable for its length; a bad remote address makes the call fail.
    let ok = unsafe {
        ReadProcessMemory(
            process,
            address as *const _,
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            &mut done,
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else if done != buffer.len() {
        Err(io::Error::other("short read"))
    } else {
        Ok(())
    }
}

fn query_usize(process: HANDLE, class: i32) -> io::Result<usize> {
    let mut value = 0_usize;
    let mut returned = 0_u32;
    // SAFETY: the output is a writable pointer-sized value of the stated size.
    let status = unsafe {
        NtQueryInformationProcess(
            process,
            class,
            (&mut value as *mut usize).cast(),
            size_of::<usize>() as u32,
            &mut returned,
        )
    };
    if status < 0 {
        Err(io::Error::other(format!(
            "NtQueryInformationProcess failed: {status:#x}"
        )))
    } else {
        Ok(value)
    }
}

fn create_time(process: HANDLE) -> io::Result<u64> {
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: the handle is live and the four outputs are writable.
    let ok = unsafe { GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        path::PathBuf,
        process::{Child, Command, Stdio},
    };

    fn key_of(child: &Child) -> ProcessKey {
        let key = crate::actions::key_of_pid(child.id()).expect("child key");
        assert_eq!(key.pid, child.id());
        key
    }

    fn canonical(path: PathBuf) -> String {
        let text = std::fs::canonicalize(path)
            .expect("canonical")
            .display()
            .to_string();
        text.strip_prefix(r"\\?\").unwrap_or(&text).to_owned()
    }

    #[test]
    fn unicode_string_layouts() {
        let mut wide = [0_u8; 16];
        wide[0..2].copy_from_slice(&6_u16.to_le_bytes());
        wide[8..16].copy_from_slice(&0x1234_5678_9abc_u64.to_le_bytes());
        assert_eq!(parse_unicode_string(&wide, 8), Some((6, 0x1234_5678_9abc)));
        let mut narrow = [0_u8; 8];
        narrow[0..2].copy_from_slice(&8_u16.to_le_bytes());
        narrow[4..8].copy_from_slice(&0x4000_u32.to_le_bytes());
        assert_eq!(parse_unicode_string(&narrow, 4), Some((8, 0x4000)));
        assert_eq!(parse_unicode_string(&narrow[..6], 4), None);
        // Empty, odd, or null-buffer strings are rejected.
        assert_eq!(parse_unicode_string(&[0; 16], 8), None);
        narrow[0] = 7;
        assert_eq!(parse_unicode_string(&narrow, 4), None);
    }

    #[test]
    fn trims_the_trailing_backslash_but_keeps_roots() {
        assert_eq!(
            trim_directory(r"C:\Windows\System32\"),
            r"C:\Windows\System32"
        );
        assert_eq!(trim_directory(r"C:\Tools"), r"C:\Tools");
        assert_eq!(trim_directory(r"C:\"), r"C:\");
    }

    #[test]
    fn reads_the_directory_of_a_child_process() {
        let dir = std::env::temp_dir();
        let mut child = Command::new("ping")
            .args(["-n", "6", "127.0.0.1"])
            .current_dir(&dir)
            .stdout(Stdio::null())
            .spawn()
            .expect("spawn ping");
        let result = current_directory(key_of(&child));
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(
            canonical(PathBuf::from(result.expect("read"))),
            canonical(dir)
        );
    }

    #[test]
    fn reads_the_directory_of_a_32_bit_process() {
        let wow = PathBuf::from(r"C:\Windows\SysWOW64\ping.exe");
        if !wow.is_file() {
            return;
        }
        let dir = std::env::temp_dir();
        let mut child = Command::new(wow)
            .args(["-n", "6", "127.0.0.1"])
            .current_dir(&dir)
            .stdout(Stdio::null())
            .spawn()
            .expect("spawn 32-bit ping");
        let result = current_directory(key_of(&child));
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(
            canonical(PathBuf::from(result.expect("read"))),
            canonical(dir)
        );
    }

    #[test]
    fn a_changed_identity_is_refused() {
        let mut key = crate::actions::current_key().expect("own key");
        key.create_time ^= 1;
        assert_eq!(
            current_directory(key).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }
}
