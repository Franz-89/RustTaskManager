//! The modules (DLLs and the executable) loaded in a process.
//!
//! Uses `EnumProcessModulesEx(LIST_MODULES_ALL)`, so the 32-bit modules of a
//! WOW64 process are listed together with the 64-bit ones. Version and company
//! strings are not read here: the helpers in `details` are private to that
//! module, so callers that need them ask the details worker for the path.

use std::{
    io,
    mem::size_of,
    os::windows::{
        ffi::OsStringExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::PathBuf,
    ptr::null_mut,
};

use windows_sys::Win32::{
    Foundation::HMODULE,
    System::{
        ProcessStatus::{
            EnumProcessModulesEx, GetModuleFileNameExW, GetModuleInformation, LIST_MODULES_ALL,
            MODULEINFO,
        },
        Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ},
    },
};

/// One loaded module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleInfo {
    /// Full path of the module file.
    pub path: PathBuf,
    /// Load address in the target process.
    pub base: u64,
    /// Size of the mapped image in bytes.
    pub size: u64,
}

impl ModuleInfo {
    /// The file name without the directory.
    pub fn name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}

/// Lists the modules of `pid`, sorted by base address.
///
/// Fails with `PermissionDenied` for processes that cannot be opened with
/// `PROCESS_VM_READ` (protected and system processes, other users' processes
/// without elevation). A process that is exiting can fail with a partial-copy
/// error (299); the caller should treat it as "gone".
pub fn modules(pid: u32) -> io::Result<Vec<ModuleInfo>> {
    // SAFETY: OpenProcess accepts any PID; the handle is owned on success.
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, 0, pid) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: OpenProcess returned a valid handle and transferred ownership.
    let process = unsafe { OwnedHandle::from_raw_handle(raw) };
    let handle = process.as_raw_handle();

    let mut list: Vec<HMODULE> = vec![null_mut(); 256];
    loop {
        let mut needed = 0_u32;
        let bytes = (list.len() * size_of::<HMODULE>()) as u32;
        // SAFETY: the buffer holds `bytes` writable bytes; `needed` is writable.
        let ok = unsafe {
            EnumProcessModulesEx(
                handle,
                list.as_mut_ptr(),
                bytes,
                &mut needed,
                LIST_MODULES_ALL,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let count = needed as usize / size_of::<HMODULE>();
        if count <= list.len() {
            list.truncate(count);
            break;
        }
        // Grow with headroom: modules may be loaded between the two calls.
        list.resize(count + 16, null_mut());
    }

    let mut result = Vec::with_capacity(list.len());
    let mut name = vec![0_u16; 1024];
    for module in list {
        let mut info = MODULEINFO {
            lpBaseOfDll: null_mut(),
            SizeOfImage: 0,
            EntryPoint: null_mut(),
        };
        // SAFETY: handle is live; `info` is writable and the size matches.
        if unsafe {
            GetModuleInformation(handle, module, &mut info, size_of::<MODULEINFO>() as u32)
        } == 0
        {
            continue; // unloaded since the enumeration
        }
        let path = loop {
            // SAFETY: the buffer holds `name.len()` writable UTF-16 units.
            let len = unsafe {
                GetModuleFileNameExW(handle, module, name.as_mut_ptr(), name.len() as u32)
            } as usize;
            if len == 0 {
                break None;
            }
            if len < name.len() {
                break Some(PathBuf::from(std::ffi::OsString::from_wide(&name[..len])));
            }
            if name.len() >= 32768 {
                break None;
            }
            name.resize(name.len() * 2, 0);
        };
        let Some(path) = path else { continue };
        result.push(ModuleInfo {
            path,
            base: info.lpBaseOfDll as usize as u64,
            size: u64::from(info.SizeOfImage),
        });
    }
    result.sort_by_key(|m| m.base);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_process_lists_its_executable_and_ntdll() {
        let list = modules(std::process::id()).expect("own modules");
        assert!(list.len() > 3);
        let exe = std::env::current_exe().expect("exe");
        assert!(list.iter().any(|m| m.path == exe), "executable listed");
        assert!(
            list.iter()
                .any(|m| m.name().eq_ignore_ascii_case("ntdll.dll"))
        );
        assert!(list.windows(2).all(|w| w[0].base <= w[1].base));
        assert!(list.iter().all(|m| m.size > 0));
    }

    #[test]
    fn nonexistent_pid_fails() {
        assert!(modules(0xFFFF_FFF0).is_err());
    }

    #[test]
    #[ignore = "measures a large process; run with --ignored --nocapture"]
    fn measure_big_processes() {
        for pid in biggest_pids() {
            let start = std::time::Instant::now();
            match modules(pid) {
                Ok(list) => eprintln!("pid {pid}: {} modules in {:?}", list.len(), start.elapsed()),
                Err(e) => eprintln!("pid {pid}: {e}"),
            }
        }
    }

    fn biggest_pids() -> Vec<u32> {
        let mut collector = crate::process::ProcessCollector::new();
        let sample = collector.sample().expect("sample");
        let mut by_memory: Vec<_> = sample.processes.iter().collect();
        by_memory.sort_by_key(|p| std::cmp::Reverse(p.working_set));
        by_memory.iter().take(5).map(|p| p.key.pid).collect()
    }
}
