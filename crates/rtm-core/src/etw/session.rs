//! Thin, safe-ish wrappers over the ETW session APIs (StartTrace, ControlTrace, EnableTrace,
//! OpenTrace, ProcessTrace).

use std::{ffi::c_void, mem::size_of, ptr};

use windows_sys::{
    Win32::{
        Foundation::{
            CloseHandle, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_INVALID_PARAMETER,
            ERROR_MORE_DATA, FILETIME, GetLastError, HANDLE,
        },
        Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation},
        System::{
            Diagnostics::Etw::{
                CONTROLTRACE_HANDLE, CloseTrace, ControlTraceW, EVENT_CONTROL_CODE_ENABLE_PROVIDER,
                EVENT_RECORD, EVENT_TRACE_CONTROL_STOP, EVENT_TRACE_LOGFILEW,
                EVENT_TRACE_PROPERTIES, EVENT_TRACE_REAL_TIME_MODE, EnableTraceEx2, OpenTraceW,
                PROCESS_TRACE_MODE_EVENT_RECORD, PROCESS_TRACE_MODE_REAL_TIME, PROCESSTRACE_HANDLE,
                ProcessTrace, QueryAllTracesW, StartTraceW, TRACE_LEVEL_INFORMATION,
                WNODE_FLAG_TRACED_GUID,
            },
            Threading::{
                GetCurrentProcess, GetProcessTimes, OpenProcess, OpenProcessToken,
                PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
            },
        },
    },
    core::GUID,
};

use super::EtwError;

/// Prefix of the session names we create (`RustTaskManager-<pid>`).
pub(crate) const SESSION_PREFIX: &str = "RustTaskManager-";

/// Microsoft-Windows-Kernel-Network.
pub(crate) const KERNEL_NETWORK: GUID = GUID::from_u128(0x7dd42a49_5329_4832_8dfd_43d979153a88);
/// Microsoft-Windows-Kernel-File.
pub(crate) const KERNEL_FILE: GUID = GUID::from_u128(0xedd08927_9cc4_4e65_b970_c2560fb5c289);

/// Keywords of Kernel-Network: IPv4 (0x10) and IPv6 (0x20).
pub(crate) const NETWORK_KEYWORDS: u64 = 0x30;
/// Keywords of Kernel-File: READ (0x100) and WRITE (0x200).
pub(crate) const FILE_KEYWORDS: u64 = 0x300;

/// Whether the current process token is elevated.
pub(crate) fn is_elevated() -> bool {
    let mut token: HANDLE = ptr::null_mut();
    // SAFETY: GetCurrentProcess returns a pseudo handle; `token` is a valid out pointer.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return false;
    }
    let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut returned = 0u32;
    // SAFETY: the buffer is a TOKEN_ELEVATION and its size is passed; `token` is open.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            ptr::from_mut(&mut elevation).cast::<c_void>(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        )
    };
    // SAFETY: `token` was opened above and is closed once.
    unsafe { CloseHandle(token) };
    ok != 0 && elevation.TokenIsElevated != 0
}

/// An `EVENT_TRACE_PROPERTIES` followed by room for the logger name and log file name.
struct Properties {
    /// u64 storage keeps the structure 8-byte aligned.
    buffer: Vec<u64>,
}

const NAME_CAPACITY: usize = 1024; // wide characters for each of the two names

impl Properties {
    fn new() -> Self {
        let bytes = size_of::<EVENT_TRACE_PROPERTIES>() + 2 * NAME_CAPACITY * 2;
        Self {
            buffer: vec![0; bytes.div_ceil(8)],
        }
    }

    fn as_ptr(&mut self) -> *mut EVENT_TRACE_PROPERTIES {
        self.buffer.as_mut_ptr().cast()
    }

    fn total_bytes(&self) -> u32 {
        (self.buffer.len() * 8) as u32
    }

    /// Prepares the structure for a real-time session. The logger name is copied after the
    /// structure by StartTrace itself; only the offsets are set here.
    fn init(&mut self, realtime: bool) {
        let total = self.total_bytes();
        let props = self.as_ptr();
        // SAFETY: the buffer is at least size_of::<EVENT_TRACE_PROPERTIES>() bytes, aligned.
        unsafe {
            (*props).Wnode.BufferSize = total;
            (*props).Wnode.Flags = WNODE_FLAG_TRACED_GUID;
            (*props).Wnode.ClientContext = 1; // QPC timestamps
            if realtime {
                (*props).LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
                (*props).BufferSize = 64; // KB
                (*props).MinimumBuffers = 4;
                (*props).MaximumBuffers = 16;
                (*props).FlushTimer = 1; // seconds
            }
            (*props).LoggerNameOffset = size_of::<EVENT_TRACE_PROPERTIES>() as u32;
            (*props).LogFileNameOffset =
                (size_of::<EVENT_TRACE_PROPERTIES>() + NAME_CAPACITY * 2) as u32;
        }
    }

    /// The time the session was created (FILETIME ticks), when the system filled it in.
    fn start_time(&self) -> Option<u64> {
        let props = self.buffer.as_ptr().cast::<EVENT_TRACE_PROPERTIES>();
        // SAFETY: the buffer holds a whole EVENT_TRACE_PROPERTIES and is 8-byte aligned.
        let stamp = unsafe { (*props).Wnode.Anonymous2.TimeStamp };
        u64::try_from(stamp).ok().filter(|ticks| *ticks > 0)
    }

    /// Reads the logger name that the system wrote after the structure.
    fn logger_name(&self) -> String {
        let offset = size_of::<EVENT_TRACE_PROPERTIES>();
        let start = self.buffer.as_ptr().cast::<u8>();
        // SAFETY: `offset + NAME_CAPACITY * 2` is within the buffer by construction; the
        // buffer is u64-aligned and `offset` is a multiple of 8 (the struct size), so the
        // u16 read is aligned.
        let wide =
            unsafe { std::slice::from_raw_parts(start.add(offset).cast::<u16>(), NAME_CAPACITY) };
        let len = wide.iter().position(|&c| c == 0).unwrap_or(NAME_CAPACITY);
        String::from_utf16_lossy(&wide[..len])
    }
}

fn wide(name: &str) -> Vec<u16> {
    name.encode_utf16().chain(std::iter::once(0)).collect()
}

fn os_error(context: &'static str, code: u32) -> EtwError {
    if code == ERROR_ACCESS_DENIED {
        EtwError::RequiresAdmin
    } else {
        EtwError::Os { context, code }
    }
}

/// Stops the session called `name`. Returns the OS status (0 on success). Only for sessions
/// this process did not start itself (leftovers); an own session is stopped by its handle.
pub(crate) fn stop_session(name: &str) -> u32 {
    let name = wide(name);
    let mut props = Properties::new();
    props.init(true);
    // SAFETY: `name` is NUL-terminated; `props` is a valid properties buffer with
    // Wnode.BufferSize set; a zero handle plus a name selects the session by name.
    unsafe {
        ControlTraceW(
            CONTROLTRACE_HANDLE { Value: 0 },
            name.as_ptr(),
            props.as_ptr(),
            EVENT_TRACE_CONTROL_STOP,
        )
    }
}

/// What is known about the process a stale-looking session name points at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Owner {
    /// No process has this pid.
    Missing,
    /// A process exists but could not be inspected: it is left alone.
    Unknown,
    /// A process with this creation time (FILETIME ticks) and image kind.
    Known { created: u64, is_rtm: bool },
}

/// Whether a session named after a pid is a leftover. `started` is the session's start
/// time in FILETIME ticks when the system reports it. The session is kept only while its
/// owner could be the process that created it: an `rtm` image that started before the
/// session did. A process that merely reuses the pid (another program, or an `rtm` that
/// started after the session) does not keep it alive.
pub(crate) fn is_stale(owner: Owner, started: Option<u64>) -> bool {
    match owner {
        Owner::Missing => true,
        Owner::Unknown => false,
        Owner::Known { created, is_rtm } => {
            let before_session = started.is_none_or(|start| created <= start);
            !(is_rtm && before_session)
        }
    }
}

/// Stops sessions named `RustTaskManager-<pid>` whose owner is gone or is not the process
/// that started them (a reused pid), left behind by a crash. Sessions of live instances
/// are kept.
pub(crate) fn sweep_stale_sessions() {
    let sessions = query_sessions();
    for (name, started) in sessions {
        let Some(pid) = name
            .strip_prefix(SESSION_PREFIX)
            .and_then(|rest| rest.parse::<u32>().ok())
        else {
            continue;
        };
        if is_stale(owner_of(pid), started) {
            stop_session(&name);
        }
    }
}

/// Every running trace session: name and start time (FILETIME ticks, when reported).
pub(crate) fn query_sessions() -> Vec<(String, Option<u64>)> {
    let mut capacity = 64usize;
    // `ERROR_MORE_DATA` reports the required number: retry at that size (sessions can be
    // created between the calls, so allow a few rounds and some slack).
    for _ in 0..4 {
        let mut storage: Vec<Properties> = (0..capacity).map(|_| Properties::new()).collect();
        let mut pointers: Vec<*mut EVENT_TRACE_PROPERTIES> = storage
            .iter_mut()
            .map(|p| {
                p.init(true);
                p.as_ptr()
            })
            .collect();
        let mut count = 0u32;
        // SAFETY: `pointers` holds `capacity` pointers to buffers sized for properties plus
        // two names.
        let status = unsafe { QueryAllTracesW(pointers.as_mut_ptr(), capacity as u32, &mut count) };
        if status == ERROR_MORE_DATA {
            capacity = (count as usize).max(capacity) + 16;
            continue;
        }
        if status != 0 {
            return Vec::new();
        }
        return storage
            .iter()
            .take((count as usize).min(capacity))
            .map(|p| (p.logger_name(), p.start_time()))
            .collect();
    }
    Vec::new()
}

fn owner_of(pid: u32) -> Owner {
    // SAFETY: plain query call; the handle is closed below.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        // SAFETY: reads the thread's last error right after the failed call.
        return if unsafe { GetLastError() } == ERROR_INVALID_PARAMETER {
            Owner::Missing
        } else {
            Owner::Unknown
        };
    }
    let (mut created, mut exited, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    // SAFETY: the handle is live and the four outputs are writable.
    let timed =
        unsafe { GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) };
    let mut image = vec![0u16; 1024];
    let mut len = image.len() as u32;
    // SAFETY: `image` is writable for `len` units; the handle is live.
    let named = unsafe { QueryFullProcessImageNameW(handle, 0, image.as_mut_ptr(), &mut len) };
    // SAFETY: valid handle, closed once.
    unsafe { CloseHandle(handle) };
    if timed == 0 || named == 0 {
        // A process that has exited but whose object is still referenced.
        return Owner::Unknown;
    }
    let path = String::from_utf16_lossy(&image[..len as usize]);
    let file = path.rsplit('\\').next().unwrap_or_default();
    let own = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.file_name().map(|n| n.to_string_lossy().into_owned()));
    let is_rtm = file.eq_ignore_ascii_case("rtm.exe")
        || own.is_some_and(|own| file.eq_ignore_ascii_case(&own));
    Owner::Known {
        created: (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime),
        is_rtm,
    }
}

/// A started real-time session. Stopped by [`Session::stop`] (not on drop, the owner decides
/// when, because the consumer thread must be told first).
pub(crate) struct Session {
    pub(crate) name: String,
    handle: CONTROLTRACE_HANDLE,
}

impl Session {
    /// Starts the session, removing a leftover one with the same name first.
    pub(crate) fn start(name: &str) -> Result<Self, EtwError> {
        let wname = wide(name);
        let mut props = Properties::new();
        for attempt in 0..2 {
            props.init(true);
            let mut handle = CONTROLTRACE_HANDLE { Value: 0 };
            // SAFETY: `handle` is a valid out pointer, `wname` is NUL-terminated and `props`
            // is a correctly initialised properties buffer.
            let status = unsafe { StartTraceW(&mut handle, wname.as_ptr(), props.as_ptr()) };
            match status {
                0 => {
                    return Ok(Self {
                        name: name.to_owned(),
                        handle,
                    });
                }
                ERROR_ALREADY_EXISTS if attempt == 0 => {
                    stop_session(name);
                }
                other => return Err(os_error("StartTrace", other)),
            }
        }
        Err(os_error("StartTrace", ERROR_ALREADY_EXISTS))
    }

    pub(crate) fn enable(&self, provider: &GUID, keywords: u64) -> Result<(), EtwError> {
        // SAFETY: the session handle is live and `provider` points to a valid GUID; no
        // enable parameters are passed.
        let status = unsafe {
            EnableTraceEx2(
                self.handle,
                provider,
                EVENT_CONTROL_CODE_ENABLE_PROVIDER,
                TRACE_LEVEL_INFORMATION as u8,
                keywords,
                0,
                0,
                ptr::null(),
            )
        };
        if status == 0 {
            Ok(())
        } else {
            Err(os_error("EnableTraceEx2", status))
        }
    }

    /// Stops the session through its controller handle (never by name: a session of the
    /// same name started later by a new monitor must not be touched). A consumer blocked
    /// in ProcessTrace then returns. Returns the OS status (0 on success).
    pub(crate) fn stop(&self) -> u32 {
        let mut props = Properties::new();
        props.init(true);
        // SAFETY: the handle came from StartTrace and is stopped once; with a non-zero
        // handle the (null) name is ignored; `props` is a valid properties buffer.
        unsafe {
            ControlTraceW(
                self.handle,
                ptr::null(),
                props.as_ptr(),
                EVENT_TRACE_CONTROL_STOP,
            )
        }
    }
}

/// Callback type used by the consumer.
pub(crate) type RecordCallback = unsafe extern "system" fn(*mut EVENT_RECORD);

/// Opens the session for real-time consumption. `context` is delivered as
/// `EVENT_RECORD.UserContext`.
pub(crate) fn open_trace(
    name: &str,
    callback: RecordCallback,
    context: *mut c_void,
) -> Result<PROCESSTRACE_HANDLE, EtwError> {
    // The logger name must stay alive and writable for the duration of the call.
    let mut wname = wide(name);
    // SAFETY: EVENT_TRACE_LOGFILEW is a plain C structure for which all-zero is valid.
    let mut logfile: EVENT_TRACE_LOGFILEW = unsafe { std::mem::zeroed() };
    logfile.LoggerName = wname.as_mut_ptr();
    logfile.Anonymous1.ProcessTraceMode =
        PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
    logfile.Anonymous2.EventRecordCallback = Some(callback);
    logfile.Context = context;
    // SAFETY: `logfile` is fully initialised for real-time consumption and outlives the call.
    let handle = unsafe { OpenTraceW(&mut logfile) };
    if handle.Value == u64::MAX || handle.Value == u64::from(u32::MAX) {
        // SAFETY: reads the last error of the failed call.
        let code = unsafe { GetLastError() };
        return Err(os_error("OpenTrace", code));
    }
    Ok(handle)
}

/// Blocks until the session is stopped or the trace is closed. The handle is closed by
/// [`close_trace`] afterwards.
pub(crate) fn process(handle: PROCESSTRACE_HANDLE) -> u32 {
    // SAFETY: `handle` comes from a successful OpenTrace and is processed only by the single
    // consumer thread; the null time bounds mean "all events".
    unsafe { ProcessTrace(&handle, 1, ptr::null(), ptr::null()) }
}

/// Closes the consumer handle (`CloseTrace`). While `ProcessTrace` still runs on it this
/// asks it to return (the status is then `ERROR_CTX_CLOSE_PENDING`).
pub(crate) fn close_trace(handle: PROCESSTRACE_HANDLE) -> u32 {
    // SAFETY: the handle came from OpenTrace; the caller guarantees it is closed once.
    unsafe { CloseTrace(handle) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn known(created: u64, is_rtm: bool) -> Owner {
        Owner::Known { created, is_rtm }
    }

    #[test]
    fn a_session_is_stale_when_its_owner_is_gone_or_not_the_creator() {
        // No process with the pid.
        assert!(is_stale(Owner::Missing, Some(100)));
        // The owner could not be inspected: leave the session alone.
        assert!(!is_stale(Owner::Unknown, Some(100)));
        // An rtm that started before the session is its owner.
        assert!(!is_stale(known(50, true), Some(100)));
        assert!(!is_stale(known(100, true), Some(100)));
        // An rtm (or anything) that started after the session only reuses the pid.
        assert!(is_stale(known(150, true), Some(100)));
        assert!(is_stale(known(150, false), Some(100)));
        // Another program holding the pid.
        assert!(is_stale(known(50, false), Some(100)));
        // Without a start time only the image decides.
        assert!(!is_stale(known(150, true), None));
        assert!(is_stale(known(50, false), None));
    }
}
