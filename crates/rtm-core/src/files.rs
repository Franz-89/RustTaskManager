//! Which processes hold a file open, through the Windows Restart Manager.
//!
//! The Restart Manager reports applications and services that use a registered
//! file, including the ones that hold it through a memory mapping. It does not
//! support directories.

use std::{
    io,
    os::windows::ffi::OsStrExt,
    path::Path,
    ptr::{null, null_mut},
    sync::Arc,
};

use windows_sys::Win32::{
    Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS},
    System::RestartManager::{
        CCH_RM_SESSION_KEY, RM_PROCESS_INFO, RmConsole, RmCritical, RmEndSession, RmExplorer,
        RmGetList, RmMainWindow, RmOtherWindow, RmRegisterResources, RmService, RmStartSession,
    },
};

/// What kind of program holds the file, as the Restart Manager classifies it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileUserKind {
    /// A program with a main or other top-level window.
    Application,
    /// A Windows service.
    Service,
    /// Windows Explorer (the shell).
    Explorer,
    /// A console program.
    Console,
    /// A critical system process; it cannot be closed.
    Critical,
    /// The Restart Manager could not classify it.
    Unknown,
}

/// A process that uses a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileUser {
    pub pid: u32,
    /// Creation time as a FILETIME value; together with `pid` it matches a
    /// [`ProcessKey`](crate::model::ProcessKey).
    pub create_time: u64,
    /// Display name reported by the Restart Manager (window title or service
    /// display name).
    pub app_name: Arc<str>,
    /// Short service name, for services.
    pub service_name: Option<Arc<str>>,
    pub kind: FileUserKind,
}

/// Owns a Restart Manager session and ends it on drop.
struct Session(u32);

impl Session {
    fn start() -> io::Result<Self> {
        let mut handle = 0_u32;
        let mut key = [0_u16; CCH_RM_SESSION_KEY as usize + 1];
        // SAFETY: handle and key are writable; key holds the documented
        // CCH_RM_SESSION_KEY characters plus the terminator.
        let status = unsafe { RmStartSession(&mut handle, 0, key.as_mut_ptr()) };
        if status != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        Ok(Self(handle))
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: The handle came from a successful RmStartSession and is ended once.
        unsafe { RmEndSession(self.0) };
    }
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

fn text(buffer: &[u16]) -> String {
    let end = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..end])
}

#[allow(non_upper_case_globals)]
fn kind(application_type: i32) -> FileUserKind {
    match application_type {
        RmMainWindow | RmOtherWindow => FileUserKind::Application,
        RmService => FileUserKind::Service,
        RmExplorer => FileUserKind::Explorer,
        RmConsole => FileUserKind::Console,
        RmCritical => FileUserKind::Critical,
        _ => FileUserKind::Unknown,
    }
}

/// How many times the sizing and filling calls are repeated while the set of users grows.
const RETRIES: usize = 8;

/// Lists the processes that use any of `paths`.
///
/// Every path must name a file. A directory yields an error of kind
/// [`io::ErrorKind::Unsupported`], because the Restart Manager cannot report
/// directories. A process using several of the files appears once.
pub fn file_users(paths: &[&Path]) -> io::Result<Vec<FileUser>> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    if paths.iter().any(|path| path.is_dir()) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "the Restart Manager does not support directories",
        ));
    }
    let names: Vec<Vec<u16>> = paths.iter().map(|path| wide(path)).collect();
    let pointers: Vec<*const u16> = names.iter().map(|name| name.as_ptr()).collect();
    let session = Session::start()?;
    // SAFETY: pointers holds nul-terminated strings that outlive the call; the
    // application and service lists are empty, so their pointers may be null.
    let status = unsafe {
        RmRegisterResources(
            session.0,
            pointers.len() as u32,
            pointers.as_ptr(),
            0,
            null(),
            0,
            null(),
        )
    };
    if status != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(status as i32));
    }

    let mut list: Vec<RM_PROCESS_INFO> = Vec::new();
    let mut count = 0_u32;
    let mut complete = false;
    // The set of users can grow between the sizing call and the filling call.
    for _ in 0..RETRIES {
        let mut needed = 0_u32;
        let mut reasons = 0_u32;
        count = list.len() as u32;
        let buffer = if list.is_empty() {
            null_mut()
        } else {
            list.as_mut_ptr()
        };
        // SAFETY: buffer is null with a zero count, or points to `count` writable
        // RM_PROCESS_INFO entries.
        let status = unsafe { RmGetList(session.0, &mut needed, &mut count, buffer, &mut reasons) };
        match status {
            ERROR_SUCCESS => {
                complete = true;
                break;
            }
            ERROR_MORE_DATA => {
                list.clear();
                list.resize(needed as usize + 1, RM_PROCESS_INFO::default());
                count = 0;
            }
            error => return Err(io::Error::from_raw_os_error(error as i32)),
        }
    }
    // Only a call that ended in success has a list worth reading; running out of retries
    // while the set kept growing is an error, not an empty answer.
    if !complete {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "the list of file users kept changing; try again",
        ));
    }
    let mut users: Vec<FileUser> = Vec::new();
    for info in list.iter().take(count as usize) {
        let create_time = (u64::from(info.Process.ProcessStartTime.dwHighDateTime) << 32)
            | u64::from(info.Process.ProcessStartTime.dwLowDateTime);
        let service = text(&info.strServiceShortName);
        users.push(FileUser {
            pid: info.Process.dwProcessId,
            create_time,
            app_name: Arc::from(text(&info.strAppName)),
            service_name: (!service.is_empty()).then(|| Arc::from(service)),
            kind: kind(info.ApplicationType),
        });
    }
    Ok(users)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs::OpenOptions, os::windows::fs::OpenOptionsExt};

    fn temp_path(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("rtm-files-{}-{name}", std::process::id()))
    }

    #[test]
    fn finds_this_process_holding_a_file_exclusively() {
        let path = temp_path("held.bin");
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        let users = file_users(&[path.as_path()]);
        drop(file);
        std::fs::remove_file(&path).unwrap();
        let users = users.unwrap();
        let me = users
            .iter()
            .find(|user| user.pid == std::process::id())
            .unwrap_or_else(|| panic!("own pid missing from {users:?}"));
        assert!(me.create_time > 0);
        assert!(!me.app_name.is_empty());
    }

    #[test]
    fn unused_file_has_no_users() {
        let path = temp_path("idle.bin");
        std::fs::write(&path, b"x").unwrap();
        let users = file_users(&[path.as_path()]);
        std::fs::remove_file(&path).unwrap();
        assert!(users.unwrap().is_empty());
    }

    #[test]
    fn directories_are_unsupported() {
        let dir = std::env::temp_dir();
        let error = file_users(&[dir.as_path()]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Unsupported);
    }

    #[test]
    fn no_paths_means_no_users() {
        assert!(file_users(&[]).unwrap().is_empty());
    }
}
