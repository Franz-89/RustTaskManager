//! Terminal-services sessions and the user that owns each process.
//!
//! [`list_sessions`] is cheap (a handful of sessions). [`process_users`] uses one
//! `WTSEnumerateProcessesExW` call plus a `LookupAccountSidW` per distinct SID, cached
//! for the lifetime of the call.

use std::{
    collections::HashMap,
    fmt,
    ptr::null_mut,
    slice,
    sync::Arc,
    time::{Duration, SystemTime},
};
use windows_sys::Win32::{
    Foundation::{ERROR_ACCESS_DENIED, GetLastError},
    Security::{LookupAccountSidW, SID_NAME_USE},
    System::{
        RemoteDesktop::{
            ProcessIdToSessionId, WTS_CONNECTSTATE_CLASS, WTS_CURRENT_SERVER_HANDLE,
            WTS_PROCESS_INFO_EXW, WTS_SESSION_INFOW, WTSDisconnectSession, WTSDomainName,
            WTSEnumerateProcessesExW, WTSEnumerateSessionsW, WTSFreeMemory, WTSFreeMemoryExW,
            WTSINFOW, WTSLogoffSession, WTSQuerySessionInformationW, WTSSessionInfo,
            WTSTypeProcessInfoLevel1, WTSUserName,
        },
        Threading::GetCurrentProcessId,
    },
};

/// Connection state of a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionState {
    /// A user is logged on and attached to the console or a remote client.
    Active,
    /// Connected to a client, not yet logged on.
    Connected,
    /// Being connected to a client.
    ConnectQuery,
    /// Shadowing another session.
    Shadow,
    /// Logged on, client disconnected.
    Disconnected,
    /// Waiting for a client.
    Idle,
    /// The listener session.
    Listen,
    /// Being reset.
    Reset,
    /// Down after an error.
    Down,
    /// Initializing.
    Init,
}

impl SessionState {
    /// Maps a `WTS_CONNECTSTATE_CLASS` value.
    pub fn from_raw(raw: i32) -> Self {
        match raw {
            0 => Self::Active,
            1 => Self::Connected,
            2 => Self::ConnectQuery,
            3 => Self::Shadow,
            4 => Self::Disconnected,
            5 => Self::Idle,
            6 => Self::Listen,
            7 => Self::Reset,
            8 => Self::Down,
            _ => Self::Init,
        }
    }
}

/// One session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionInfo {
    pub id: u32,
    /// `DOMAIN\user`, `None` when nobody is logged on (services session, listener).
    pub user: Option<Arc<str>>,
    /// Window station name, for example `Console` or `RDP-Tcp#3`.
    pub station: Arc<str>,
    pub state: SessionState,
    /// The session this application runs in.
    pub is_current: bool,
    pub logon_time: Option<SystemTime>,
}

/// Why a session action failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionError {
    /// Win32 error code.
    pub code: u32,
}

impl SessionError {
    /// The caller lacks the right to act on this session.
    pub fn is_access_denied(&self) -> bool {
        self.code == ERROR_ACCESS_DENIED
    }
}

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let error = std::io::Error::from_raw_os_error(self.code as i32);
        write!(f, "{error}")
    }
}

impl std::error::Error for SessionError {}

/// Frees a buffer returned by the WTS API.
struct WtsBuffer(*mut u16);

impl Drop for WtsBuffer {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: The pointer was allocated by a WTS call and is freed once.
            unsafe { WTSFreeMemory(self.0.cast()) };
        }
    }
}

/// `FILETIME`-style 100 ns ticks since 1601 to `SystemTime`. Zero means "never".
fn filetime_to_system_time(ticks: i64) -> Option<SystemTime> {
    const UNIX_EPOCH_TICKS: i64 = 116_444_736_000_000_000;
    if ticks <= UNIX_EPOCH_TICKS {
        return None;
    }
    let since_unix = u64::try_from(ticks - UNIX_EPOCH_TICKS).ok()?;
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_nanos(since_unix.checked_mul(100)?))
}

/// Joins a domain and a user name; `None` when the user name is empty.
fn qualified_user(domain: &str, user: &str) -> Option<Arc<str>> {
    if user.is_empty() {
        None
    } else if domain.is_empty() {
        Some(user.into())
    } else {
        Some(format!("{domain}\\{user}").into())
    }
}

fn wide_to_string(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0;
    // SAFETY: The pointer comes from the OS as a NUL-terminated UTF-16 string.
    while unsafe { *ptr.add(len) } != 0 {
        len += 1;
    }
    // SAFETY: `len` units were just read from the same allocation.
    String::from_utf16_lossy(unsafe { slice::from_raw_parts(ptr, len) })
}

fn query_string(session: u32, class: i32) -> String {
    let mut buffer = null_mut();
    let mut bytes = 0;
    // SAFETY: Both outputs are writable; the buffer is freed by `WtsBuffer`.
    let ok = unsafe {
        WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            session,
            class,
            &mut buffer,
            &mut bytes,
        )
    };
    if ok == 0 {
        return String::new();
    }
    let buffer = WtsBuffer(buffer.cast());
    wide_to_string(buffer.0)
}

fn logon_time(session: u32) -> Option<SystemTime> {
    let mut buffer = null_mut();
    let mut bytes = 0;
    // SAFETY: Both outputs are writable; the buffer is freed by `WtsBuffer`.
    let ok = unsafe {
        WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            session,
            WTSSessionInfo,
            &mut buffer,
            &mut bytes,
        )
    };
    if ok == 0 {
        return None;
    }
    let buffer = WtsBuffer(buffer.cast());
    if (bytes as usize) < size_of::<WTSINFOW>() {
        return None;
    }
    // SAFETY: For WTSSessionInfo the buffer holds a WTSINFOW of at least this size.
    let info = unsafe { &*buffer.0.cast::<WTSINFOW>() };
    filetime_to_system_time(info.LogonTime)
}

fn current_session() -> Option<u32> {
    let mut id = 0;
    // SAFETY: The output is writable.
    (unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut id) } != 0).then_some(id)
}

/// All sessions of this machine, ordered by id.
pub fn list_sessions() -> Vec<SessionInfo> {
    let mut sessions = null_mut::<WTS_SESSION_INFOW>();
    let mut count = 0;
    // SAFETY: Both outputs are writable; the array is freed by `WtsBuffer`.
    let ok = unsafe {
        WTSEnumerateSessionsW(WTS_CURRENT_SERVER_HANDLE, 0, 1, &mut sessions, &mut count)
    };
    if ok == 0 || sessions.is_null() {
        return Vec::new();
    }
    let _free = WtsBuffer(sessions.cast());
    // SAFETY: The call returned `count` contiguous entries.
    let entries = unsafe { slice::from_raw_parts(sessions, count as usize) };
    let current = current_session();
    let mut result: Vec<SessionInfo> = entries
        .iter()
        .map(|entry| {
            let id = entry.SessionId;
            let user = qualified_user(
                &query_string(id, WTSDomainName),
                &query_string(id, WTSUserName),
            );
            SessionInfo {
                id,
                station: wide_to_string(entry.pWinStationName).into(),
                state: SessionState::from_raw(entry.State as WTS_CONNECTSTATE_CLASS),
                is_current: current == Some(id),
                logon_time: user.as_ref().and_then(|_| logon_time(id)),
                user,
            }
        })
        .collect();
    result.sort_by_key(|session| session.id);
    result
}

/// Disconnects the session; its programs keep running.
pub fn disconnect(session: u32) -> Result<(), SessionError> {
    // SAFETY: Plain value arguments. `bWait` is false.
    if unsafe { WTSDisconnectSession(WTS_CURRENT_SERVER_HANDLE, session, 0) } == 0 {
        // SAFETY: Reads the calling thread's last error.
        return Err(SessionError {
            code: unsafe { GetLastError() },
        });
    }
    Ok(())
}

/// Logs the session off, closing its programs.
pub fn logoff(session: u32) -> Result<(), SessionError> {
    // SAFETY: Plain value arguments. `bWait` is false.
    if unsafe { WTSLogoffSession(WTS_CURRENT_SERVER_HANDLE, session, 0) } == 0 {
        // SAFETY: Reads the calling thread's last error.
        return Err(SessionError {
            code: unsafe { GetLastError() },
        });
    }
    Ok(())
}

/// Resolves SIDs to `DOMAIN\name`, caching the answer per SID.
struct SidNames {
    cache: HashMap<Vec<u8>, Option<Arc<str>>>,
}

impl SidNames {
    fn new() -> Self {
        Self {
            cache: HashMap::new(),
        }
    }

    /// `sid` must point to a valid SID.
    fn lookup(&mut self, sid: *mut std::ffi::c_void) -> Option<Arc<str>> {
        // SAFETY: A valid SID starts with a revision byte and a sub-authority count,
        // and its total length is 8 + 4 * count.
        let length = 8 + 4 * usize::from(unsafe { *(sid.cast::<u8>()).add(1) });
        // SAFETY: `length` bytes belong to the SID.
        let key = unsafe { slice::from_raw_parts(sid.cast::<u8>(), length) }.to_vec();
        if let Some(found) = self.cache.get(&key) {
            return found.clone();
        }
        let name = account_name(sid);
        self.cache.insert(key, name.clone());
        name
    }
}

fn account_name(sid: *mut std::ffi::c_void) -> Option<Arc<str>> {
    let (mut name_len, mut domain_len) = (0_u32, 0_u32);
    let mut kind: SID_NAME_USE = 0;
    // SAFETY: A first call with empty buffers reports the required sizes.
    unsafe {
        LookupAccountSidW(
            std::ptr::null(),
            sid,
            null_mut(),
            &mut name_len,
            null_mut(),
            &mut domain_len,
            &mut kind,
        )
    };
    if name_len == 0 {
        return None;
    }
    let mut name = vec![0_u16; name_len as usize];
    let mut domain = vec![0_u16; domain_len.max(1) as usize];
    // SAFETY: The buffers have the sizes reported by the first call.
    let ok = unsafe {
        LookupAccountSidW(
            std::ptr::null(),
            sid,
            name.as_mut_ptr(),
            &mut name_len,
            domain.as_mut_ptr(),
            &mut domain_len,
            &mut kind,
        )
    };
    if ok == 0 {
        return None;
    }
    qualified_user(
        &String::from_utf16_lossy(&domain[..domain_len as usize]),
        &String::from_utf16_lossy(&name[..name_len as usize]),
    )
}

/// The session and the owning account of every process the caller may enumerate.
/// Processes without a SID (System Idle Process) are omitted.
pub fn process_users() -> HashMap<u32, (u32, Arc<str>)> {
    let mut level = 1_u32;
    let mut buffer = null_mut::<u16>();
    let mut count = 0_u32;
    // SAFETY: All outputs are writable; the buffer is freed below.
    let ok = unsafe {
        WTSEnumerateProcessesExW(
            WTS_CURRENT_SERVER_HANDLE,
            &mut level,
            0xFFFF_FFFE, // WTS_ANY_SESSION
            &mut buffer,
            &mut count,
        )
    };
    let mut users = HashMap::new();
    if ok == 0 || buffer.is_null() {
        return users;
    }
    // SAFETY: At level 1 the buffer holds `count` WTS_PROCESS_INFO_EXW structures.
    let entries =
        unsafe { slice::from_raw_parts(buffer.cast::<WTS_PROCESS_INFO_EXW>(), count as usize) };
    let mut names = SidNames::new();
    for entry in entries {
        if entry.pUserSid.is_null() {
            continue;
        }
        if let Some(name) = names.lookup(entry.pUserSid) {
            users.insert(entry.ProcessId, (entry.SessionId, name));
        }
    }
    // SAFETY: The buffer came from WTSEnumerateProcessesExW at level 1 with this count.
    unsafe { WTSFreeMemoryExW(WTSTypeProcessInfoLevel1, buffer.cast(), count) };
    users
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_mapping() {
        assert_eq!(SessionState::from_raw(0), SessionState::Active);
        assert_eq!(SessionState::from_raw(4), SessionState::Disconnected);
        assert_eq!(SessionState::from_raw(6), SessionState::Listen);
        assert_eq!(SessionState::from_raw(99), SessionState::Init);
    }

    #[test]
    fn qualified_names() {
        assert_eq!(qualified_user("PC", "ann").as_deref(), Some("PC\\ann"));
        assert_eq!(qualified_user("", "ann").as_deref(), Some("ann"));
        assert_eq!(qualified_user("PC", ""), None);
    }

    #[test]
    fn filetime_conversion() {
        assert_eq!(filetime_to_system_time(0), None);
        assert_eq!(
            filetime_to_system_time(116_444_736_000_000_000 + 10_000_000),
            Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1))
        );
    }

    #[test]
    fn live_sessions_include_the_current_one() {
        let sessions = list_sessions();
        assert!(!sessions.is_empty());
        assert!(sessions.iter().any(|s| s.is_current), "{sessions:?}");
        assert!(sessions.windows(2).all(|w| w[0].id < w[1].id));
    }

    #[test]
    fn live_process_users_know_this_process() {
        let started = std::time::Instant::now();
        let users = process_users();
        eprintln!(
            "process_users: {} entries in {:?}",
            users.len(),
            started.elapsed()
        );
        let (session, name) = users
            .get(&std::process::id())
            .expect("own process is listed");
        assert!(name.contains('\\'), "{name}");
        assert_eq!(Some(*session), current_session());
    }
}
