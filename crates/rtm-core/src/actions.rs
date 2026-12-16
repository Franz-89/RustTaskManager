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
    let (mut created, mut exited, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    // SAFETY: The handle is live and the four outputs are writable.
    checked(unsafe { GetProcessTimes(raw, &mut created, &mut exited, &mut kernel, &mut user) })?;
    let time = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
    if time != key.create_time {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "process identity changed",
        ));
    }
    Ok(handle)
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
    let _handle = open(key, 0)?;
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

fn termination_handle(
    key: ProcessKey,
    rights: u32,
    force_critical: bool,
) -> io::Result<OwnedHandle> {
    if !force_critical && matches!(key.pid, 0 | 4) {
        return Err(io::Error::other(CriticalProcess));
    }
    let handle = open(key, PROCESS_TERMINATE | rights)?;
    if !force_critical {
        let raw = handle.as_raw_handle();
        if critical_handle(raw)?
            || image_path(raw)?
                .file_name()
                .is_some_and(|name| critical_name(&name.to_string_lossy()))
        {
            return Err(io::Error::other(CriticalProcess));
        }
    }
    Ok(handle)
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

/// Terminate a snapshot's process tree, children first.
pub fn terminate_tree(snapshot: &Snapshot, key: ProcessKey) -> io::Result<()> {
    let mut order = tree_order(snapshot, key)?;
    order.pop();
    // Check the root before mutating any descendants.
    let root =
        termination_handle(key, 0, false).map_err(|error| ProcessActionError::at(key, error))?;
    let children = terminate_many(order);
    let parent = kill_handle(&root).map_err(|error| ProcessActionError::at(key, error));
    children.and(parent)
}

/// Terminate the instances with this image name in the supplied snapshot.
pub fn terminate_all_named(snapshot: &Snapshot, name: &str) -> io::Result<()> {
    terminate_many(
        snapshot
            .processes
            .iter()
            .filter(|process| process.name.eq_ignore_ascii_case(name))
            .map(|process| process.key),
    )
}

fn terminate_many(keys: impl IntoIterator<Item = ProcessKey>) -> io::Result<()> {
    let mut result = Ok(());
    for key in keys {
        let current = terminate(key, false).map_err(|error| ProcessActionError::at(key, error));
        result = result.and(current);
    }
    result
}

pub fn suspend(key: ProcessKey) -> io::Result<()> {
    let process = open(key, PROCESS_SUSPEND_RESUME)?;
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
    let process = open(key, PROCESS_SET_INFORMATION)?;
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
    let process = open(key, PROCESS_QUERY_INFORMATION | PROCESS_SET_INFORMATION)?;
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
    let process = open(key, PROCESS_SET_INFORMATION)?;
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

/// Restart with the saved command line and the image directory as the working directory.
pub fn restart(key: ProcessKey, details: &ProcessDetails) -> io::Result<u32> {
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
    let mut command = command.encode_utf16().chain([0]).collect::<Vec<_>>();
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
    kill_handle(&process)?;
    if !wait_handle(&process, Duration::from_secs(10))? {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "process is still exiting",
        ));
    }
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut launched = PROCESS_INFORMATION::default();
    // SAFETY: Paths and command line are terminated. CreateProcessW may modify the
    // command buffer. The output structure is writable and no handles are inherited.
    checked(unsafe {
        CreateProcessW(
            image.as_ptr(),
            command.as_mut_ptr(),
            null(),
            null(),
            0,
            0,
            null(),
            directory.as_ptr(),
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

    struct TestChild(Child);

    impl TestChild {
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
        let child = TestChild::start("ping.exe", &["-n", "30", "127.0.0.1"]);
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
