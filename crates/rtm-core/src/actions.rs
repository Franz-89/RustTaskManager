//! Identity-checked Win32 process actions.

use crate::{
    model::{ProcessDetails, ProcessKey, Snapshot},
    nt::{NtResumeProcess, NtSuspendProcess, PROCESS_POWER_THROTTLING_STATE_CLASS},
};
use std::{
    collections::{HashMap, HashSet},
    ffi::c_void,
    fs::{self, OpenOptions},
    io,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    sync::Mutex,
    time::Duration,
};
use windows_sys::{
    Wdk::System::Threading::{NtQueryInformationProcess, ProcessBreakOnTermination},
    Win32::{
        Foundation::*,
        Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation},
        System::{
            Diagnostics::Debug::{MINIDUMP_TYPE, MiniDumpWithFullMemory},
            LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
            SystemInformation::GetLocalTime,
            Threading::*,
        },
        UI::WindowsAndMessaging::*,
    },
    s, w,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Priority {
    Idle,
    BelowNormal,
    Normal,
    AboveNormal,
    High,
    Realtime,
}

impl Priority {
    pub const ALL: [Self; 6] = [
        Self::Idle,
        Self::BelowNormal,
        Self::Normal,
        Self::AboveNormal,
        Self::High,
        Self::Realtime,
    ];

    fn raw(self) -> u32 {
        match self {
            Self::Idle => IDLE_PRIORITY_CLASS,
            Self::BelowNormal => BELOW_NORMAL_PRIORITY_CLASS,
            Self::Normal => NORMAL_PRIORITY_CLASS,
            Self::AboveNormal => ABOVE_NORMAL_PRIORITY_CLASS,
            Self::High => HIGH_PRIORITY_CLASS,
            Self::Realtime => REALTIME_PRIORITY_CLASS,
        }
    }
}

fn open(key: ProcessKey, rights: u32) -> io::Result<OwnedHandle> {
    // SAFETY: OpenProcess accepts any PID. The returned handle is owned on success.
    let raw = unsafe { OpenProcess(rights | PROCESS_QUERY_LIMITED_INFORMATION, 0, key.pid) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: OpenProcess returned a valid handle and transferred ownership.
    let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
    if process_create_time(raw)? != key.create_time {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "process identity changed",
        ));
    }
    Ok(handle)
}

fn process_create_time(handle: HANDLE) -> io::Result<u64> {
    let (mut created, mut exited, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    // SAFETY: The handle is live and the four outputs are writable.
    checked(unsafe { GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) })?;
    Ok((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

/// The identity of the process with this PID right now.
pub fn key_of_pid(pid: u32) -> io::Result<ProcessKey> {
    // SAFETY: OpenProcess accepts any PID. The returned handle is owned on success.
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: OpenProcess returned a valid handle and transferred ownership.
    let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
    Ok(ProcessKey {
        pid,
        create_time: process_create_time(handle.as_raw_handle())?,
    })
}

/// The identity of this process.
pub fn current_key() -> io::Result<ProcessKey> {
    key_of_pid(std::process::id())
}

/// The full image path of the identified process.
pub fn image_path_of(key: ProcessKey) -> io::Result<PathBuf> {
    image_path(open(key, 0)?.as_raw_handle())
}

fn checked(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn nt_result(status: i32) -> io::Result<()> {
    if status >= 0 {
        return Ok(());
    }
    // SAFETY: The conversion accepts any NTSTATUS.
    Err(io::Error::from_raw_os_error(
        unsafe { RtlNtStatusToDosError(status) } as i32,
    ))
}

/// Post WM_CLOSE to the process's visible top-level windows. Returns false if
/// there are no such windows. The process may keep running after the request.
pub fn end_task(key: ProcessKey) -> io::Result<bool> {
    let _handle = guarded_handle(key, 0, false)?;
    let mut request = CloseRequest {
        pid: key.pid,
        found: false,
        error: None,
    };
    // SAFETY: EnumWindows runs the callback synchronously and the context remains live.
    // Reset last error in case there are no windows on the current desktop.
    let enumerated = unsafe {
        SetLastError(0);
        EnumWindows(
            Some(close_window),
            (&mut request as *mut CloseRequest) as LPARAM,
        )
    };
    if enumerated == 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(0) {
            return Err(error);
        }
    }
    request.error.map_or(Ok(request.found), Err)
}

struct CloseRequest {
    pid: u32,
    found: bool,
    error: Option<io::Error>,
}

unsafe extern "system" fn close_window(hwnd: HWND, context: LPARAM) -> i32 {
    // SAFETY: EnumWindows passes the writable context supplied by end_task.
    let request = unsafe { &mut *(context as *mut CloseRequest) };
    let mut pid = 0;
    // SAFETY: hwnd was supplied by EnumWindows. The PID output is writable.
    let visible =
        unsafe { IsWindowVisible(hwnd) != 0 && GetWindowThreadProcessId(hwnd, &mut pid) != 0 };
    if visible && pid == request.pid {
        request.found = true;
        // SAFETY: WM_CLOSE has no pointers or synchronous cross-process work.
        if let Err(error) = checked(unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) })
            && error.raw_os_error() != Some(ERROR_INVALID_WINDOW_HANDLE as i32)
        {
            request.error.get_or_insert(error);
        }
    }
    1
}

/// Whether Windows marks this process as critical.
pub fn is_critical(key: ProcessKey) -> io::Result<bool> {
    critical_handle(open(key, 0)?.as_raw_handle())
}

fn critical_handle(handle: HANDLE) -> io::Result<bool> {
    let mut critical = 0_u32;
    // SAFETY: The information class writes a ULONG into the supplied buffer.
    nt_result(unsafe {
        NtQueryInformationProcess(
            handle,
            ProcessBreakOnTermination,
            (&mut critical as *mut u32).cast(),
            size_of::<u32>() as u32,
            null_mut(),
        )
    })?;
    Ok(critical != 0)
}

fn critical_name(image: &str) -> bool {
    [
        "csrss.exe",
        "wininit.exe",
        "smss.exe",
        "services.exe",
        "lsass.exe",
        "winlogon.exe",
    ]
    .iter()
    .any(|name| image.eq_ignore_ascii_case(name))
}

/// Why a process must not be terminated, suspended or throttled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Protection {
    Critical,
    Own,
}

/// The shared protected-process decision: PID 0 and 4, this application's own
/// process, processes Windows marks critical, and the well-known system images.
fn classify(
    pid: u32,
    own_pid: u32,
    break_on_termination: bool,
    image: Option<&str>,
) -> Option<Protection> {
    if pid == own_pid {
        Some(Protection::Own)
    } else if matches!(pid, 0 | 4) || break_on_termination || image.is_some_and(critical_name) {
        Some(Protection::Critical)
    } else {
        None
    }
}

/// Whether an error came from the protected-process safeguard.
pub fn is_protected_error(error: &io::Error) -> bool {
    let inner = match error.get_ref() {
        Some(inner) => match inner.downcast_ref::<ProcessActionError>() {
            Some(wrapped) => return is_protected_error(&wrapped.error),
            None => inner,
        },
        None => return false,
    };
    inner.is::<CriticalProcess>() || inner.is::<OwnProcess>()
}

/// Error returned when this application's own process is the target.
#[derive(Debug)]
pub struct OwnProcess;

impl std::fmt::Display for OwnProcess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RustTaskManager cannot act on its own process")
    }
}

impl std::error::Error for OwnProcess {}

/// Error returned when the critical-process safeguard refuses termination.
#[derive(Debug)]
pub struct CriticalProcess;

impl std::fmt::Display for CriticalProcess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Windows system-critical processes are protected")
    }
}

impl std::error::Error for CriticalProcess {}

/// Identifies the failed process when an action targets multiple processes.
#[derive(Debug)]
pub struct ProcessActionError {
    pub key: ProcessKey,
    pub error: io::Error,
}

impl ProcessActionError {
    pub fn at(key: ProcessKey, error: io::Error) -> io::Error {
        io::Error::new(error.kind(), Self { key, error })
    }
}

impl std::fmt::Display for ProcessActionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PID {}: {}", self.key.pid, self.error)
    }
}

impl std::error::Error for ProcessActionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

fn image_path(handle: HANDLE) -> io::Result<PathBuf> {
    let mut buffer = vec![0_u16; 32_768];
    let mut len = buffer.len() as u32;
    // SAFETY: The verified handle is queryable and the output has len writable units.
    checked(unsafe { QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut len) })?;
    use std::os::windows::ffi::OsStringExt;
    Ok(std::ffi::OsString::from_wide(&buffer[..len as usize]).into())
}

/// Open a verified handle, refusing protected processes (see [`classify`]).
/// `force_critical` only bypasses the critical checks, never the own-process one.
fn guarded_handle(key: ProcessKey, rights: u32, force_critical: bool) -> io::Result<OwnedHandle> {
    let own_pid = std::process::id();
    if let Some(protection) = classify(key.pid, own_pid, false, None)
        .filter(|protection| *protection == Protection::Own || !force_critical)
    {
        return Err(refusal(protection));
    }
    let handle = open(key, rights)?;
    if !force_critical {
        let raw = handle.as_raw_handle();
        let critical = critical_handle(raw)?;
        let path = image_path(raw)?;
        let name = path.file_name().map(|name| name.to_string_lossy());
        if let Some(protection) = classify(key.pid, own_pid, critical, name.as_deref()) {
            return Err(refusal(protection));
        }
    }
    Ok(handle)
}

fn refusal(protection: Protection) -> io::Error {
    match protection {
        Protection::Critical => io::Error::other(CriticalProcess),
        Protection::Own => io::Error::other(OwnProcess),
    }
}

fn termination_handle(
    key: ProcessKey,
    rights: u32,
    force_critical: bool,
) -> io::Result<OwnedHandle> {
    guarded_handle(key, PROCESS_TERMINATE | rights, force_critical)
}

fn kill_handle(handle: &OwnedHandle) -> io::Result<()> {
    // SAFETY: The verified handle has PROCESS_TERMINATE and passed the caller's critical policy.
    checked(unsafe { TerminateProcess(handle.as_raw_handle(), 1) })
}

/// Terminate a process. Only explicit callers may bypass the critical-process check.
pub fn terminate(key: ProcessKey, force_critical: bool) -> io::Result<()> {
    kill_handle(&termination_handle(key, 0, force_critical)?)
}

/// Collect descendants before their parent, rejecting PID relationships where
/// the alleged parent was created after its child.
///
/// Known limitation: the parent check compares creation times, which come from the wall
/// clock. If the clock was set backwards, a new process that reuses the PID of a departed
/// parent can look older than a surviving child of the old process, and that child would
/// be included. Windows keeps no start sequence number to rule this out, so callers that
/// ask for confirmation show the whole list first.
pub fn tree_order(snapshot: &Snapshot, root: ProcessKey) -> io::Result<Vec<ProcessKey>> {
    if !snapshot
        .process(root.pid)
        .is_some_and(|process| process.key == root)
    {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "process is missing from the snapshot",
        ));
    }
    let mut children = HashMap::<u32, Vec<ProcessKey>>::new();
    for process in &snapshot.processes {
        children
            .entry(process.parent_pid)
            .or_default()
            .push(process.key);
    }
    let mut stack = vec![root];
    let mut seen = HashSet::new();
    let mut order = Vec::new();
    while let Some(parent) = stack.pop() {
        if seen.insert(parent) {
            order.push(parent);
            if let Some(keys) = children.get(&parent.pid) {
                stack.extend(
                    keys.iter()
                        .copied()
                        .filter(|key| key.create_time > parent.create_time),
                );
            }
        }
    }
    order.reverse();
    Ok(order)
}

/// Terminate a snapshot's process tree, children first. Every target is checked
/// before any is terminated: a protected process anywhere in the tree, or an
/// unopenable root, aborts the whole operation. This application's own process
/// is never terminated; the rest of the tree is, and the error reports it.
pub fn terminate_tree(snapshot: &Snapshot, key: ProcessKey) -> io::Result<()> {
    let order = tree_order(snapshot, key)?;
    terminate_set(order, Some(key))
}

/// Terminate the instances with this image name in the supplied snapshot, with the
/// same up-front validation as [`terminate_tree`].
pub fn terminate_all_named(snapshot: &Snapshot, name: &str) -> io::Result<()> {
    terminate_set(
        snapshot
            .processes
            .iter()
            .filter(|process| process.name.eq_ignore_ascii_case(name))
            .map(|process| process.key)
            .collect(),
        None,
    )
}

/// Terminates exactly `keys`, in the given order, and reports what happened to each.
///
/// Every target is opened and checked before any is terminated: a protected process in
/// the list aborts the whole call (`Err`, nothing terminated). Processes that cannot be
/// opened for another reason, and this application's own process, are reported as failed
/// targets; the others are terminated.
pub fn terminate_keys(keys: Vec<ProcessKey>) -> io::Result<Vec<(ProcessKey, io::Result<()>)>> {
    let Plan {
        targets,
        failures,
        own,
    } = prepare(keys, std::process::id(), None, |key| {
        termination_handle(key, 0, false)
    })?;
    let mut outcomes = Vec::new();
    for failure in failures {
        let key = failure
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<ProcessActionError>())
            .map(|wrapped| wrapped.key);
        if let Some(key) = key {
            outcomes.push((key, Err(failure)));
        }
    }
    for (key, handle) in &targets {
        let result = kill_handle(handle).map_err(|error| ProcessActionError::at(*key, error));
        outcomes.push((*key, result));
    }
    if let Some(key) = own {
        outcomes.push((
            key,
            Err(ProcessActionError::at(key, refusal(Protection::Own))),
        ));
    }
    Ok(outcomes)
}

/// Whether two names are equal under Windows' ordinal case-insensitive comparison (the
/// rule the file system uses), including non-ASCII letters.
pub fn names_equal_ignore_case(a: &str, b: &str) -> bool {
    let wide = |text: &str| text.encode_utf16().collect::<Vec<u16>>();
    let (a, b) = (wide(a), wide(b));
    let (Ok(len_a), Ok(len_b)) = (i32::try_from(a.len()), i32::try_from(b.len())) else {
        return false;
    };
    // SAFETY: both pointers are valid for the stated number of UTF-16 units.
    let order = unsafe {
        windows_sys::Win32::Globalization::CompareStringOrdinal(
            a.as_ptr(),
            len_a,
            b.as_ptr(),
            len_b,
            1,
        )
    };
    order == windows_sys::Win32::Globalization::CSTR_EQUAL
}

fn terminate_set(keys: Vec<ProcessKey>, root: Option<ProcessKey>) -> io::Result<()> {
    let plan = prepare(keys, std::process::id(), root, |key| {
        termination_handle(key, 0, false)
    })?;
    execute(plan, kill_handle)
}

/// Targets whose handles were opened and verified, in termination order.
struct Plan<H> {
    targets: Vec<(ProcessKey, H)>,
    failures: Vec<io::Error>,
    own: Option<ProcessKey>,
}

/// Open every target before anything is terminated. A protected process aborts
/// the whole plan, as does a failure to open `root`; other open failures are
/// remembered and the process is skipped. `own_pid` is skipped without opening.
fn prepare<H>(
    keys: Vec<ProcessKey>,
    own_pid: u32,
    root: Option<ProcessKey>,
    mut open: impl FnMut(ProcessKey) -> io::Result<H>,
) -> io::Result<Plan<H>> {
    let mut plan = Plan {
        targets: Vec::new(),
        failures: Vec::new(),
        own: None,
    };
    for key in keys {
        if key.pid == own_pid {
            plan.own = Some(key);
            continue;
        }
        match open(key) {
            Ok(handle) => plan.targets.push((key, handle)),
            Err(error) if is_protected_error(&error) || root == Some(key) => {
                return Err(ProcessActionError::at(key, error));
            }
            Err(error) => plan.failures.push(ProcessActionError::at(key, error)),
        }
    }
    Ok(plan)
}

/// Terminate a prepared plan. The first error wins, the own-process notice last.
fn execute<H>(plan: Plan<H>, mut kill: impl FnMut(&H) -> io::Result<()>) -> io::Result<()> {
    let Plan {
        targets,
        failures,
        own,
    } = plan;
    let mut result = failures.into_iter().next().map_or(Ok(()), Err);
    for (key, handle) in &targets {
        let current = kill(handle).map_err(|error| ProcessActionError::at(*key, error));
        result = result.and(current);
    }
    match own {
        Some(key) => result.and(Err(ProcessActionError::at(key, refusal(Protection::Own)))),
        None => result,
    }
}

pub fn suspend(key: ProcessKey) -> io::Result<()> {
    let process = guarded_handle(key, PROCESS_SUSPEND_RESUME, false)?;
    // SAFETY: This handle is live and has PROCESS_SUSPEND_RESUME.
    nt_result(unsafe { NtSuspendProcess(process.as_raw_handle()) })
}

pub fn resume(key: ProcessKey) -> io::Result<()> {
    let process = open(key, PROCESS_SUSPEND_RESUME)?;
    // SAFETY: This handle is live and has PROCESS_SUSPEND_RESUME.
    nt_result(unsafe { NtResumeProcess(process.as_raw_handle()) })
}

fn read_priority(handle: HANDLE) -> io::Result<Priority> {
    // SAFETY: The process handle has query access and is live.
    let raw = unsafe { GetPriorityClass(handle) };
    if raw == 0 {
        return Err(io::Error::last_os_error());
    }
    Priority::ALL
        .into_iter()
        .find(|class| class.raw() == raw)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "unknown priority class"))
}

fn write_priority(handle: HANDLE, priority: Priority) -> io::Result<()> {
    // SAFETY: The handle has PROCESS_SET_INFORMATION and priority maps to a Win32 class.
    checked(unsafe { SetPriorityClass(handle, priority.raw()) })
}

pub fn priority(key: ProcessKey) -> io::Result<Priority> {
    read_priority(open(key, 0)?.as_raw_handle())
}

pub fn set_priority(key: ProcessKey, priority: Priority) -> io::Result<()> {
    let process = guarded_handle(key, PROCESS_SET_INFORMATION, false)?;
    let handle = process.as_raw_handle();
    if priority != Priority::Realtime {
        return write_priority(handle, priority);
    }
    let previous = read_priority(handle)?;
    write_priority(handle, priority)?;
    if read_priority(handle)? != priority {
        let _ = write_priority(handle, previous);
        return Err(io::Error::from_raw_os_error(ERROR_ACCESS_DENIED as i32));
    }
    Ok(())
}

fn affinity_masks(handle: HANDLE) -> io::Result<(usize, usize)> {
    let unsupported = || {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "affinity requires one processor group",
        )
    };
    // SAFETY: This query takes no arguments.
    if unsafe { GetActiveProcessorGroupCount() } > 1 {
        let (mut count, mut group) = (1, 0);
        // SAFETY: The query sees one writable element and a writable count.
        if let Err(error) =
            checked(unsafe { GetProcessGroupAffinity(handle, &mut count, &mut group) })
        {
            return if error.raw_os_error() == Some(ERROR_INSUFFICIENT_BUFFER as i32) {
                Err(unsupported())
            } else {
                Err(error)
            };
        }
        if count != 1 {
            return Err(unsupported());
        }
    }
    let (mut process, mut system) = (0, 0);
    // SAFETY: The handle has PROCESS_QUERY_INFORMATION and the outputs are writable.
    checked(unsafe { GetProcessAffinityMask(handle, &mut process, &mut system) })?;
    if !valid_affinity(process, system) {
        return Err(unsupported());
    }
    Ok((process, system))
}

fn valid_affinity(mask: usize, system: usize) -> bool {
    mask != 0 && mask & !system == 0
}

/// Get the process and system masks within a single processor group (at most
/// 64 logical CPUs on 64-bit Windows). Spanning multiple groups is unsupported.
pub fn affinity(key: ProcessKey) -> io::Result<(usize, usize)> {
    affinity_masks(open(key, PROCESS_QUERY_INFORMATION)?.as_raw_handle())
}

/// Set a nonempty subset of the system mask. The same group limit as
/// [`affinity`] applies.
pub fn set_affinity(key: ProcessKey, mask: usize) -> io::Result<()> {
    let process = guarded_handle(
        key,
        PROCESS_QUERY_INFORMATION | PROCESS_SET_INFORMATION,
        false,
    )?;
    let (_, system) = affinity_masks(process.as_raw_handle())?;
    if !valid_affinity(mask, system) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid processor mask",
        ));
    }
    // SAFETY: The verified process handle permits setting affinity and the mask was validated.
    checked(unsafe { SetProcessAffinityMask(process.as_raw_handle(), mask) })
}

pub fn efficiency_mode(key: ProcessKey) -> io::Result<bool> {
    let process = open(key, PROCESS_QUERY_INFORMATION)?;
    let mut state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ..Default::default()
    };
    // SAFETY: The versioned structure is writable and the handle has query access.
    nt_result(unsafe {
        NtQueryInformationProcess(
            process.as_raw_handle(),
            PROCESS_POWER_THROTTLING_STATE_CLASS,
            (&mut state as *mut PROCESS_POWER_THROTTLING_STATE).cast(),
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
            null_mut(),
        )
    })?;
    Ok(
        state.StateMask & PROCESS_POWER_THROTTLING_EXECUTION_SPEED != 0
            && read_priority(process.as_raw_handle())? == Priority::Idle,
    )
}

pub fn set_efficiency_mode(key: ProcessKey, on: bool) -> io::Result<()> {
    // Turning the mode off only undoes a throttle, so only turning it on is guarded.
    let process = if on {
        guarded_handle(key, PROCESS_SET_INFORMATION, false)?
    } else {
        open(key, PROCESS_SET_INFORMATION)?
    };
    let handle = process.as_raw_handle();
    let previous = read_priority(handle)?;
    write_priority(handle, if on { Priority::Idle } else { Priority::Normal })?;
    let flag = PROCESS_POWER_THROTTLING_EXECUTION_SPEED;
    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: flag,
        StateMask: if on { flag } else { 0 },
    };
    // SAFETY: The versioned structure is readable and the verified handle permits changes.
    let result = checked(unsafe {
        SetProcessInformation(
            handle,
            ProcessPowerThrottling,
            (&state as *const PROCESS_POWER_THROTTLING_STATE).cast(),
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
    });
    if result.is_err() {
        let _ = write_priority(handle, previous);
    }
    result
}

/// Wait for the identified process. Returns false on timeout. A process that
/// has already exited, including one whose PID was recycled, counts as exited.
pub fn wait_for_exit(key: ProcessKey, timeout: Duration) -> io::Result<bool> {
    let process = match open(key, PROCESS_SYNCHRONIZE) {
        Ok(handle) => handle,
        Err(error)
            if error.kind() == io::ErrorKind::NotFound
                || error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) =>
        {
            return Ok(true);
        }
        Err(error) => return Err(error),
    };
    wait_handle(&process, timeout)
}

fn wait_handle(process: &OwnedHandle, timeout: Duration) -> io::Result<bool> {
    let millis = timeout.as_millis().min(u128::from(u32::MAX - 1)) as u32;
    // SAFETY: The process handle has SYNCHRONIZE and the timeout is finite.
    match unsafe { WaitForSingleObject(process.as_raw_handle(), millis) } {
        WAIT_OBJECT_0 => Ok(true),
        WAIT_TIMEOUT => Ok(false),
        _ => Err(io::Error::last_os_error()),
    }
}

/// A process launch prepared by [`restart`]. All strings are NUL-terminated UTF-16.
pub struct Launch {
    pub image: Vec<u16>,
    pub command: Vec<u16>,
    pub directory: Vec<u16>,
    /// The launched process must not be elevated although this process is.
    pub unelevated: bool,
}

/// Whether the process behind this handle runs with an elevated token.
fn token_elevated(process: HANDLE) -> io::Result<bool> {
    let mut token = null_mut();
    // SAFETY: The process handle is live and the token output is writable.
    checked(unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) })?;
    // SAFETY: OpenProcessToken returned an owned token handle.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut elevation = TOKEN_ELEVATION::default();
    let mut returned = 0;
    // SAFETY: The token has TOKEN_QUERY and the output matches the information class.
    checked(unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenElevation,
            (&mut elevation as *mut TOKEN_ELEVATION).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        )
    })?;
    Ok(elevation.TokenIsElevated != 0)
}

/// Whether this process is elevated, and the relaunch of a process that is not
/// elevated therefore has to drop the elevation.
fn must_unelevate(target_elevated: Option<bool>, self_elevated: bool) -> bool {
    // An unreadable target token is treated as unelevated: never gain privileges.
    self_elevated && !target_elevated.unwrap_or(false)
}

/// Launch with this process's own token (and so its elevation).
pub fn launch_direct(launch: &Launch) -> io::Result<u32> {
    let mut command = launch.command.clone();
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut launched = PROCESS_INFORMATION::default();
    // SAFETY: Paths and command line are terminated. CreateProcessW may modify the
    // command buffer. The output structure is writable and no handles are inherited.
    checked(unsafe {
        CreateProcessW(
            launch.image.as_ptr(),
            command.as_mut_ptr(),
            null(),
            null(),
            0,
            0,
            null(),
            launch.directory.as_ptr(),
            &startup,
            &mut launched,
        )
    })?;
    // SAFETY: CreateProcessW transferred both handles on success.
    unsafe {
        CloseHandle(launched.hThread);
        CloseHandle(launched.hProcess);
    }
    Ok(launched.dwProcessId)
}

/// Restart with the saved command line and the image directory as the working
/// directory. `launch` starts the new process; it is told when the relaunch must
/// not be elevated (this process is elevated but the old process was not).
pub fn restart(
    key: ProcessKey,
    details: &ProcessDetails,
    launch: impl FnOnce(&Launch) -> io::Result<u32>,
) -> io::Result<u32> {
    let missing = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "missing executable or command line",
        )
    };
    let path = Path::new(details.image_path.as_deref().ok_or_else(missing)?);
    let directory = path
        .parent()
        .filter(|_| path.is_absolute())
        .ok_or_else(missing)?;
    let command = details
        .command_line
        .as_deref()
        .filter(|line| !line.is_empty())
        .ok_or_else(missing)?;
    let command = command.encode_utf16().chain([0]).collect::<Vec<_>>();
    let image = path
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect::<Vec<_>>();
    let directory = directory
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect::<Vec<_>>();
    if [&command, &image, &directory]
        .iter()
        .any(|value| value[..value.len() - 1].contains(&0))
    {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "embedded NUL"));
    }
    let process = termination_handle(key, PROCESS_SYNCHRONIZE, false)?;
    // SAFETY: GetCurrentProcess returns a pseudo-handle that needs no cleanup.
    let self_elevated = token_elevated(unsafe { GetCurrentProcess() }).unwrap_or(false);
    // Decide before the old process is gone, while its token can still be read.
    let unelevated = must_unelevate(token_elevated(process.as_raw_handle()).ok(), self_elevated);
    kill_handle(&process)?;
    if !wait_handle(&process, Duration::from_secs(10))? {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "process is still exiting",
        ));
    }
    launch(&Launch {
        image,
        command,
        directory,
        unelevated,
    })
}

/// The application dump directory under LOCALAPPDATA.
pub fn default_dump_directory() -> io::Result<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .filter(|path| !path.is_empty())
        .map(|path| PathBuf::from(path).join("RustTaskManager").join("Dumps"))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "LOCALAPPDATA is missing"))
}

/// Write a full-memory dump. An existing dump with the same name is preserved.
pub fn create_dump(key: ProcessKey, dir: &Path) -> io::Result<PathBuf> {
    static DUMP_LOCK: Mutex<()> = Mutex::new(());
    let _guard = DUMP_LOCK
        .lock()
        .map_err(|_| io::Error::other("dump lock poisoned"))?;
    let process = open(key, PROCESS_QUERY_INFORMATION | PROCESS_VM_READ)?;
    let image = image_path(process.as_raw_handle())?;
    let name = image
        .file_stem()
        .unwrap_or(image.as_os_str())
        .to_string_lossy();
    let mut time = SYSTEMTIME::default();
    // SAFETY: time is writable and GetLocalTime always initializes it.
    unsafe { GetLocalTime(&mut time) };
    let path = dir.join(format!(
        "{name}_{}_{:04}{:02}{:02}-{:02}{:02}{:02}.dmp",
        key.pid, time.wYear, time.wMonth, time.wDay, time.wHour, time.wMinute, time.wSecond,
    ));
    let dbghelp = DbgHelp::load()?;
    fs::create_dir_all(dir)?;
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    let result = dbghelp.write(process.as_raw_handle(), key.pid, file.as_raw_handle());
    drop(file);
    if let Err(error) = result {
        let _ = fs::remove_file(&path);
        return Err(error);
    }
    Ok(path)
}

struct DbgHelp(HMODULE);

impl DbgHelp {
    fn load() -> io::Result<Self> {
        // SAFETY: The library name is terminated. Restrict its search to System32.
        let module =
            unsafe { LoadLibraryExW(w!("dbghelp.dll"), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
        if module.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(module))
        }
    }

    fn write(&self, process: HANDLE, pid: u32, file: HANDLE) -> io::Result<()> {
        type WriteDump = unsafe extern "system" fn(
            HANDLE,
            u32,
            HANDLE,
            MINIDUMP_TYPE,
            *const c_void,
            *const c_void,
            *const c_void,
        ) -> i32;
        // SAFETY: The module is live and the export name is terminated.
        let export = unsafe { GetProcAddress(self.0, s!("MiniDumpWriteDump")) }
            .ok_or_else(io::Error::last_os_error)?;
        // SAFETY: The export has the SDK's MiniDumpWriteDump signature. Both
        // handles are live and the three optional pointer arguments are null.
        let result = unsafe {
            let write: WriteDump = std::mem::transmute(export);
            checked(write(
                process,
                pid,
                file,
                MiniDumpWithFullMemory,
                null(),
                null(),
                null(),
            ))
        };
        // DbgHelp reports HRESULTs through GetLastError.
        result.map_err(|error| {
            if let Some(code) = error.raw_os_error()
                && (code as u32 >> 16) == 0x8007
            {
                return io::Error::from_raw_os_error(code & 0xffff);
            }
            error
        })
    }
}

impl Drop for DbgHelp {
    fn drop(&mut self) {
        // SAFETY: This object owns a reference to the loaded module.
        unsafe { FreeLibrary(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{model::ProcessStats, process::ProcessCollector};
    use std::{
        process::{Child, Command, Stdio},
        time::Instant,
    };

    fn key(pid: u32, create_time: u64) -> ProcessKey {
        ProcessKey { pid, create_time }
    }

    fn process(key: ProcessKey, parent_pid: u32) -> ProcessStats {
        ProcessStats {
            key,
            parent_pid,
            session_id: 0,
            name: "test.exe".into(),
            cpu_time: Duration::ZERO,
            cpu_percent: 0.0,
            private_bytes: 0,
            working_set: 0,
            peak_working_set: 0,
            handle_count: 0,
            thread_count: 0,
            suspended: false,
            io_total: Default::default(),
            io_rates: Default::default(),
            gpu: None,
            window: None,
            details: None,
            app_root: key,
        }
    }

    fn snapshot(processes: Vec<ProcessStats>) -> Snapshot {
        Snapshot {
            seq: 0,
            taken_at: Instant::now(),
            elapsed: Duration::ZERO,
            mode: Default::default(),
            system: Default::default(),
            processes,
            started: Vec::new(),
            exited: Vec::new(),
        }
    }

    #[test]
    fn tree_orders_descendants_and_ignores_recycled_parent_pid() {
        let root = key(20, 200);
        let child = key(21, 230);
        let grandchild = key(22, 240);
        let stale_child = key(23, 190);
        let sibling = key(24, 250);
        let same_tick = key(25, 200);
        let snapshot = snapshot(vec![
            process(root, 1),
            process(child, 20),
            process(grandchild, 21),
            process(stale_child, 20),
            process(sibling, 20),
            process(same_tick, 20),
        ]);
        assert_eq!(
            tree_order(&snapshot, root).unwrap(),
            [grandchild, child, sibling, root]
        );
        assert!(tree_order(&snapshot, key(root.pid, 1)).is_err());
    }

    #[test]
    fn validates_masks_and_critical_image_names() {
        assert!(valid_affinity(0b100, 0b110));
        assert!(valid_affinity(0b110, 0b110));
        assert!(!valid_affinity(0b100, 0b011));
        assert!(!valid_affinity(0, usize::MAX));
        assert!(critical_name("CSRSS.EXE"));
        assert!(critical_name("lsass.exe"));
        assert!(!critical_name("mycsrss.exe"));
    }

    #[test]
    fn protected_decision_covers_system_critical_and_own_processes() {
        assert_eq!(classify(0, 100, false, None), Some(Protection::Critical));
        assert_eq!(classify(4, 100, false, None), Some(Protection::Critical));
        assert_eq!(classify(100, 100, false, None), Some(Protection::Own));
        assert_eq!(classify(0, 0, false, None), Some(Protection::Own));
        assert_eq!(classify(50, 100, true, None), Some(Protection::Critical));
        assert_eq!(
            classify(50, 100, false, Some("LSASS.exe")),
            Some(Protection::Critical)
        );
        assert_eq!(classify(50, 100, false, Some("notepad.exe")), None);
        assert_eq!(classify(50, 100, false, None), None);
    }

    #[test]
    fn own_process_is_refused_before_any_handle_is_opened() {
        let own = current_key().unwrap();
        for force in [false, true] {
            let error = guarded_handle(own, PROCESS_TERMINATE, force).unwrap_err();
            assert!(is_protected_error(&error));
            assert!(
                error
                    .get_ref()
                    .is_some_and(|inner| inner.is::<OwnProcess>())
            );
        }
        let wrapped = ProcessActionError::at(own, refusal(Protection::Critical));
        assert!(is_protected_error(&wrapped));
        assert!(!is_protected_error(&io::Error::other("other")));
        assert!(!is_protected_error(&ProcessActionError::at(
            own,
            io::Error::from_raw_os_error(ERROR_ACCESS_DENIED as i32)
        )));
    }

    #[test]
    fn relaunch_drops_elevation_only_for_unelevated_targets() {
        assert!(must_unelevate(Some(false), true));
        assert!(must_unelevate(None, true));
        assert!(!must_unelevate(Some(true), true));
        assert!(!must_unelevate(Some(false), false));
        assert!(!must_unelevate(None, false));
    }

    fn denied() -> io::Error {
        io::Error::from_raw_os_error(ERROR_ACCESS_DENIED as i32)
    }

    #[test]
    fn tree_validation_aborts_before_anything_is_terminated() {
        let (a, b, c) = (key(10, 1), key(11, 2), key(12, 3));
        let mut killed = Vec::new();
        // A protected descendant in the middle aborts the whole operation.
        let result = prepare(vec![a, b, c], 999, Some(c), |key| {
            if key == b {
                Err(refusal(Protection::Critical))
            } else {
                Ok(key)
            }
        });
        assert!(result.as_ref().is_err_and(is_protected_error));
        assert!(killed.is_empty());
        // An unopenable root aborts as well.
        assert!(
            prepare(vec![a, b, c], 999, Some(c), |key| {
                if key == c { Err(denied()) } else { Ok(key) }
            })
            .is_err()
        );
        // An unopenable child is skipped and reported after the others are done.
        let plan = prepare(vec![a, b, c], 999, Some(c), |key| {
            if key == a { Err(denied()) } else { Ok(key) }
        })
        .unwrap();
        let result = execute(plan, |handle| {
            killed.push(*handle);
            Ok(())
        });
        assert_eq!(killed, [b, c]);
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn own_process_is_skipped_with_a_clear_error() {
        let (child, own, root) = (key(10, 1), key(11, 2), key(12, 3));
        let mut opened = Vec::new();
        let plan = prepare(vec![child, own, root], own.pid, Some(root), |key| {
            opened.push(key);
            Ok(key)
        })
        .unwrap();
        assert_eq!(opened, [child, root]);
        let mut killed = Vec::new();
        let error = execute(plan, |handle| {
            killed.push(*handle);
            Ok(())
        })
        .unwrap_err();
        assert_eq!(killed, [child, root]);
        assert!(is_protected_error(&error));
        let wrapped = error
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<ProcessActionError>())
            .unwrap();
        assert_eq!(wrapped.key, own);
    }

    struct TestChild(Child);

    impl TestChild {
        /// Starts a child and returns once it has printed its first output byte,
        /// which means its start-up is over and it only waits from here on. A
        /// process still starting can create threads after `NtSuspendProcess`
        /// has enumerated its own, and those would never be suspended.
        fn start_ready(exe: &str, args: &[&str]) -> Self {
            use std::io::Read;
            let mut child = Command::new(exe)
                .args(args)
                .creation_flags(CREATE_NO_WINDOW)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let mut byte = [0_u8; 1];
            let ready = child.stdout.as_mut().unwrap().read_exact(&mut byte);
            let child = Self(child);
            ready.unwrap();
            child
        }

        fn start(exe: &str, args: &[&str]) -> Self {
            Self(
                Command::new(exe)
                    .args(args)
                    .creation_flags(CREATE_NO_WINDOW)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .unwrap(),
            )
        }

        fn key(&self) -> ProcessKey {
            let mut collector = ProcessCollector::new();
            collector
                .sample()
                .unwrap()
                .processes
                .into_iter()
                .find(|process| process.key.pid == self.0.id())
                .unwrap()
                .key
        }
    }

    use std::os::windows::process::CommandExt;

    impl Drop for TestChild {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn live_changes_only_its_own_child() {
        let child = TestChild::start_ready("ping.exe", &["-n", "30", "127.0.0.1"]);
        let key = child.key();
        assert!(!is_critical(key).unwrap());
        assert!(!end_task(key).unwrap());
        assert!(
            terminate(
                ProcessKey {
                    create_time: key.create_time - 1,
                    ..key
                },
                false
            )
            .is_err()
        );
        suspend(key).unwrap();
        let mut collector = ProcessCollector::new();
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if collector
                .sample()
                .unwrap()
                .processes
                .iter()
                .any(|process| process.key == key && process.suspended)
            {
                break;
            }
            assert!(Instant::now() < deadline, "test child did not suspend");
            std::thread::sleep(Duration::from_millis(10));
        }
        resume(key).unwrap();
        set_priority(key, Priority::BelowNormal).unwrap();
        assert_eq!(priority(key).unwrap(), Priority::BelowNormal);
        let (current, _) = affinity(key).unwrap();
        set_affinity(key, current).unwrap();
        set_efficiency_mode(key, true).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !efficiency_mode(key).unwrap() {
            assert!(
                Instant::now() < deadline,
                "efficiency mode was not applied, priority is {:?}",
                priority(key)
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        set_efficiency_mode(key, false).unwrap();
        assert!(!efficiency_mode(key).unwrap());
        assert_eq!(priority(key).unwrap(), Priority::Normal);
        terminate(key, false).unwrap();
        assert!(wait_for_exit(key, Duration::from_secs(5)).unwrap());
    }

    #[test]
    fn live_terminates_only_its_own_tree() {
        let parent = TestChild::start("cmd.exe", &["/d", "/c", "ping -n 30 127.0.0.1"]);
        let key = parent.key();
        let mut collector = ProcessCollector::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        let (snapshot, child) = loop {
            let mut sample = snapshot(collector.sample().unwrap().processes);
            if let Some(child) = sample
                .processes
                .iter()
                .find(|process| {
                    process.parent_pid == key.pid
                        && process.key.create_time > key.create_time
                        && process.name.eq_ignore_ascii_case("ping.exe")
                })
                .map(|process| process.key)
            {
                sample
                    .processes
                    .retain(|process| process.key == key || process.key == child);
                break (sample, child);
            }
            assert!(
                Instant::now() < deadline,
                "test child did not create its ping process"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        let result = terminate_tree(&snapshot, key);
        if result.is_err() {
            let _ = terminate(child, false);
        }
        result.unwrap();
        assert!(wait_for_exit(child, Duration::from_secs(5)).unwrap());
        assert!(wait_for_exit(key, Duration::from_secs(5)).unwrap());
    }
}
