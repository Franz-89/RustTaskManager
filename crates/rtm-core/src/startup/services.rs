//! Auto-start Win32 services that are not Microsoft's.
//!
//! Signature checking every service binary is slow, so the filter is the `CompanyName` of the
//! binary's version resource: services whose company starts with "Microsoft" are left out.
//! For services hosted by `svchost.exe` the binary is the `ServiceDll` registered under the
//! service's `Parameters` key, so a third-party service in a shared host is still found.
//! Delayed auto-start services are included (they are `SERVICE_AUTO_START` too).

use super::{
    Part, SourceFailure, StartupEntry, StartupSource, StartupState, cmdline, make_id,
    meta::MetaCache,
    reg::{Access, Key},
};
use std::sync::Arc;
use windows_sys::Win32::{
    Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_MORE_DATA, GetLastError},
    System::{
        Registry::HKEY_LOCAL_MACHINE,
        Services::{
            CloseServiceHandle, ENUM_SERVICE_STATUS_PROCESSW, EnumServicesStatusExW,
            OpenSCManagerW, OpenServiceW, QUERY_SERVICE_CONFIGW, QueryServiceConfigW,
            SC_ENUM_PROCESS_INFO, SC_HANDLE, SC_MANAGER_ENUMERATE_SERVICE, SERVICE_AUTO_START,
            SERVICE_QUERY_CONFIG, SERVICE_STATE_ALL, SERVICE_WIN32,
        },
    },
};

struct ScHandle(SC_HANDLE);

impl Drop for ScHandle {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful OpenSCManager/OpenService call.
        unsafe { CloseServiceHandle(self.0) };
    }
}

fn from_wide_ptr(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: the pointer comes from the service control manager and is NUL-terminated.
    unsafe {
        let mut len = 0;
        while *p.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
    }
}

/// Whether a `CompanyName` is Microsoft's.
pub(super) fn is_microsoft(company: &str) -> bool {
    company.trim().to_ascii_lowercase().starts_with("microsoft")
}

/// Lists auto-start services whose binary is not Microsoft's.
pub(super) fn list() -> Part {
    let mut part = Part::default();
    // SAFETY: null machine and database names mean the local active database.
    let scm = unsafe {
        OpenSCManagerW(
            std::ptr::null(),
            std::ptr::null(),
            SC_MANAGER_ENUMERATE_SERVICE,
        )
    };
    if scm.is_null() {
        part.failures.push(SourceFailure {
            source: "Service",
            // SAFETY: reads the calling thread's last error.
            message: format!("OpenSCManager failed ({})", unsafe { GetLastError() }),
        });
        return part;
    }
    let scm = ScHandle(scm);
    let mut cache = MetaCache::default();
    for (name, display) in enumerate(&scm) {
        let Some((binary, start_type)) = config(&scm, &name) else {
            continue;
        };
        if start_type != SERVICE_AUTO_START {
            continue;
        }
        let command_image = cmdline::resolve_image(&binary);
        let is_svchost = command_image
            .as_ref()
            .and_then(|p| p.file_name())
            .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("svchost.exe"));
        let image = if is_svchost {
            service_dll(&name).or(command_image)
        } else {
            command_image
        };
        let meta = image.as_deref().map(|p| cache.get(p)).unwrap_or_default();
        if meta.company.as_deref().is_some_and(is_microsoft) {
            continue;
        }
        let source = StartupSource::Service {
            name: Arc::from(name.as_str()),
        };
        part.entries.push(StartupEntry {
            id: make_id(&source),
            name: Arc::from(if display.is_empty() { &name } else { &display }.as_str()),
            command: Arc::from(binary.as_str()),
            image,
            publisher: meta.company,
            source,
            state: StartupState::Enabled,
            needs_admin: true,
        });
    }
    part
}

fn service_dll(name: &str) -> Option<std::path::PathBuf> {
    let key = Key::open(
        HKEY_LOCAL_MACHINE,
        &format!(r"SYSTEM\CurrentControlSet\Services\{name}\Parameters"),
        Access::READ,
    )
    .ok()?;
    let raw = key.value("ServiceDll")?.as_string()?;
    cmdline::resolve_image(&format!("\"{raw}\""))
}

/// `(key name, display name)` of every Win32 service.
fn enumerate(scm: &ScHandle) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut resume = 0u32;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let mut needed = 0u32;
        let mut count = 0u32;
        // SAFETY: `buf` is writable for its length; the out-parameters are valid.
        let ok = unsafe {
            EnumServicesStatusExW(
                scm.0,
                SC_ENUM_PROCESS_INFO,
                SERVICE_WIN32,
                SERVICE_STATE_ALL,
                buf.as_mut_ptr(),
                buf.len() as u32,
                &mut needed,
                &mut count,
                &mut resume,
                std::ptr::null(),
            )
        };
        // SAFETY: reads the calling thread's last error.
        let err = if ok == 0 {
            unsafe { GetLastError() }
        } else {
            0
        };
        if ok == 0 && err != ERROR_MORE_DATA {
            break;
        }
        let entries = buf.as_ptr().cast::<ENUM_SERVICE_STATUS_PROCESSW>();
        for i in 0..count as usize {
            // SAFETY: the API wrote `count` consecutive structures at the start of `buf`
            // (the allocation is byte-aligned only; read unaligned to be safe).
            let e = unsafe { entries.add(i).read_unaligned() };
            out.push((
                from_wide_ptr(e.lpServiceName),
                from_wide_ptr(e.lpDisplayName),
            ));
        }
        if ok != 0 {
            break;
        }
    }
    out
}

/// `(binary path, start type)` of a service.
fn config(scm: &ScHandle, name: &str) -> Option<(String, u32)> {
    let wname: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    // SAFETY: `scm` is a live handle and `wname` is NUL-terminated.
    let svc = unsafe { OpenServiceW(scm.0, wname.as_ptr(), SERVICE_QUERY_CONFIG) };
    if svc.is_null() {
        return None;
    }
    let svc = ScHandle(svc);
    let mut buf = vec![0u8; 8192];
    let mut needed = 0u32;
    // SAFETY: `buf` is writable for its length.
    let mut ok = unsafe {
        QueryServiceConfigW(
            svc.0,
            buf.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>(),
            buf.len() as u32,
            &mut needed,
        )
    };
    // SAFETY: reads the calling thread's last error.
    if ok == 0 && unsafe { GetLastError() } == ERROR_INSUFFICIENT_BUFFER {
        buf.resize(needed as usize, 0);
        // SAFETY: `buf` was resized to the size the API asked for.
        ok = unsafe {
            QueryServiceConfigW(
                svc.0,
                buf.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>(),
                buf.len() as u32,
                &mut needed,
            )
        };
    }
    if ok == 0 {
        return None;
    }
    // SAFETY: the API filled a QUERY_SERVICE_CONFIGW at the start of `buf`; its string
    // pointer points into the same buffer.
    let cfg = unsafe {
        buf.as_ptr()
            .cast::<QUERY_SERVICE_CONFIGW>()
            .read_unaligned()
    };
    Some((from_wide_ptr(cfg.lpBinaryPathName), cfg.dwStartType))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_microsoft_company_names() {
        assert!(is_microsoft("Microsoft Corporation"));
        assert!(is_microsoft(" microsoft windows "));
        assert!(!is_microsoft("Logitech, Inc."));
    }
}
