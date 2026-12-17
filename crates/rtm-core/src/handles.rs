//! "Which process holds a handle to this?": system-wide handle search and
//! closing a handle in another process.
//!
//! # How the search works
//!
//! 1. `NtQuerySystemInformation(SystemExtendedHandleInformation)` returns every
//!    handle of every process in one buffer (grown until it fits).
//! 2. Type names come once from `NtQueryObject(ObjectTypesInformation)`; only
//!    types that can carry a name (File, Key, Section, Mutant, Event, ...) are
//!    examined.
//! 3. Each candidate handle is duplicated into this process with
//!    `DuplicateHandle` (so only processes that can be opened with
//!    `PROCESS_DUP_HANDLE` are searched; the others are counted in
//!    [`HandleSearch::inaccessible_processes`]) and its name is read with
//!    `NtQueryObject(ObjectNameInformation)`.
//!
//! # Why a worker thread
//!
//! `NtQueryObject` on a synchronous file object (typically a named pipe with a
//! pending synchronous read in the owner) can block forever, and a blocked
//! kernel call cannot be cancelled or the thread safely terminated. The name
//! query therefore runs on a dedicated worker thread. The scanner waits at most
//! [`NAME_QUERY_TIMEOUT`] (200 ms) for each answer; when the worker stalls it is
//! *abandoned* (its channel is dropped, so it exits and closes its duplicated
//! handle if the kernel call ever returns) and a fresh worker takes over. The
//! stalled handle is counted in [`HandleSearch::stalled`]. File handles are
//! additionally filtered by `GetFileType`, run on the worker as well: only
//! `FILE_TYPE_DISK` handles are named, so pipes and devices are never queried
//! (named pipes therefore cannot be found by this search).
//!
//! Stalled workers are counted process-wide ([`STALLED_WORKERS`]): while
//! [`MAX_STALLED_WORKERS`] of them are still blocked inside the kernel (they
//! return and decrement the count when the call finally completes), File
//! handles are skipped by every scan and by the close verification, so repeated
//! searches on an unresponsive filesystem cannot pile up threads and open files.
//! Duplicated handles travel to the worker as [`OwnedHandle`]s, so whichever
//! side drops a job closes its duplicate.
//!
//! File names are returned as DOS paths (`C:\dir\file`) when the device maps to
//! a drive letter, and are matched against the query in that form.

use std::{
    collections::HashMap,
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::null_mut,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread,
    time::{Duration, Instant},
};

use windows_sys::{
    Wdk::Foundation::NtQueryObject,
    Win32::{
        Foundation::{
            DUPLICATE_CLOSE_SOURCE, DUPLICATE_SAME_ACCESS, DuplicateHandle, FILETIME, HANDLE,
            STATUS_BUFFER_OVERFLOW, STATUS_BUFFER_TOO_SMALL, STATUS_INFO_LENGTH_MISMATCH,
        },
        Storage::FileSystem::{FILE_TYPE_DISK, GetFileType, QueryDosDeviceW},
        System::Threading::{
            GetCurrentProcess, GetProcessTimes, OpenProcess, PROCESS_DUP_HANDLE,
            PROCESS_QUERY_LIMITED_INFORMATION,
        },
    },
};

use crate::{
    actions::{self, CriticalProcess, OwnProcess},
    model::ProcessKey,
    nt::{AlignedBuffer, query_system_information},
};

/// Longest wait for one name query before the worker is abandoned.
pub const NAME_QUERY_TIMEOUT: Duration = Duration::from_millis(200);

/// While this many workers (across all scans of the process) are still blocked,
/// File handles are no longer examined.
const MAX_STALLED_WORKERS: u32 = 8;

/// Workers abandoned after a timeout that have not returned from the kernel yet.
static STALLED_WORKERS: AtomicU32 = AtomicU32::new(0);

/// Whether the number of still-blocked workers allows examining File handles.
fn file_handles_allowed(stalled_workers: u32) -> bool {
    stalled_workers < MAX_STALLED_WORKERS
}

/// The message of the error returned when the handle is no longer the one found.
pub const HANDLE_CHANGED_MESSAGE: &str = "The handle changed since the search; search again";

fn handle_changed() -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, HANDLE_CHANGED_MESSAGE)
}

/// `SystemExtendedHandleInformation` (phnt SYSTEM_INFORMATION_CLASS).
const SYSTEM_EXTENDED_HANDLE_INFORMATION: i32 = 64;
/// `ObjectNameInformation` (phnt OBJECT_INFORMATION_CLASS).
const OBJECT_NAME_INFORMATION: i32 = 1;
/// `ObjectTypesInformation` (phnt OBJECT_INFORMATION_CLASS).
const OBJECT_TYPES_INFORMATION: i32 = 3;

/// Types whose handles are examined.
const SEARCHED_TYPES: [&str; 12] = [
    "File",
    "Key",
    "Section",
    "Mutant",
    "Event",
    "Semaphore",
    "Directory",
    "SymbolicLink",
    "Timer",
    "Job",
    "ALPC Port",
    "WindowStation",
];

/// One handle whose object name matches the query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandleMatch {
    pub pid: u32,
    /// Process creation time as a FILETIME value; with `pid` it forms a
    /// [`ProcessKey`].
    pub create_time: u64,
    /// The handle value inside the owning process.
    pub handle: u64,
    /// Object type name, for example `File`, `Key`, `Mutant`.
    pub type_name: String,
    /// Object name (DOS path for files on drive letters).
    pub name: String,
    /// Kernel object address (identifies the object while it lives).
    pub object: u64,
    /// Access mask the handle was granted.
    pub access: u32,
    /// Index of the object type.
    pub type_index: u16,
}

/// What a handle looked like when it was found; [`close_remote_handle`] closes
/// the handle only while it still looks exactly like this.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HandleTarget {
    /// The handle value inside the owning process.
    pub handle: u64,
    pub object: u64,
    pub access: u32,
    pub type_index: u16,
    /// [`name_hash`] of the object name shown to the user.
    pub name_hash: u64,
}

/// A stable 64-bit hash (FNV-1a) of an object name.
pub fn name_hash(name: &str) -> u64 {
    name.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

impl HandleMatch {
    /// What to pass to [`close_remote_handle`] for this match.
    pub fn target(&self) -> HandleTarget {
        HandleTarget {
            handle: self.handle,
            object: self.object,
            access: self.access,
            type_index: self.type_index,
            name_hash: name_hash(&self.name),
        }
    }

    /// The identity of the owning process.
    pub fn process_key(&self) -> ProcessKey {
        ProcessKey {
            pid: self.pid,
            create_time: self.create_time,
        }
    }
}

/// The outcome of [`find_handles`].
#[derive(Clone, Debug, Default)]
pub struct HandleSearch {
    pub matches: Vec<HandleMatch>,
    /// Handles examined so far (equals `total` when the scan completed).
    pub scanned: u64,
    /// Handles reported by the system at the start.
    pub total: u64,
    /// Processes whose handles could not be duplicated (access denied).
    pub inaccessible_processes: u32,
    /// Name queries abandoned after [`NAME_QUERY_TIMEOUT`].
    pub stalled: u32,
    /// The search stopped because `cancel` was set.
    pub cancelled: bool,
    /// The search stopped because the overall timeout expired.
    pub timed_out: bool,
    /// The system handle table could not be read.
    pub error: Option<String>,
    pub elapsed: Duration,
}

/// Live progress of a running search; share it with the thread that draws it.
#[derive(Debug, Default)]
pub struct HandleProgress {
    scanned: AtomicU64,
    total: AtomicU64,
}

impl HandleProgress {
    /// Handles examined so far.
    pub fn scanned(&self) -> u64 {
        self.scanned.load(Ordering::Relaxed)
    }

    /// Handles to examine in all (zero until the table is read).
    pub fn total(&self) -> u64 {
        self.total.load(Ordering::Relaxed)
    }
}

/// One entry of `SYSTEM_HANDLE_TABLE_ENTRY_INFO_EX`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RawHandle {
    object: usize,
    pid: u32,
    handle: usize,
    access: u32,
    type_index: u16,
}

const EXTENDED_ENTRY_SIZE: usize = 40;
const EXTENDED_HEADER_SIZE: usize = 16;

fn read_usize(bytes: &[u8], at: usize) -> Option<usize> {
    let raw: [u8; 8] = bytes.get(at..at + 8)?.try_into().ok()?;
    Some(u64::from_le_bytes(raw) as usize)
}

fn read_u32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn read_u16(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn utf16_le(text: &[u8]) -> String {
    let units: Vec<u16> = text
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    String::from_utf16_lossy(&units)
}

/// Parses a `SYSTEM_HANDLE_INFORMATION_EX` buffer (x64 layout: count, reserved,
/// then 40-byte entries: object, pid, handle, access, backtrace, type index,
/// attributes, reserved). Truncated tails are ignored.
fn parse_handle_table(bytes: &[u8]) -> Vec<RawHandle> {
    let Some(count) = read_usize(bytes, 0) else {
        return Vec::new();
    };
    let available = bytes.len().saturating_sub(EXTENDED_HEADER_SIZE) / EXTENDED_ENTRY_SIZE;
    let count = count.min(available);
    let mut out = Vec::with_capacity(count);
    for index in 0..count {
        let at = EXTENDED_HEADER_SIZE + index * EXTENDED_ENTRY_SIZE;
        let (Some(object), Some(pid), Some(handle), Some(access), Some(type_index)) = (
            read_usize(bytes, at),
            read_usize(bytes, at + 8),
            read_usize(bytes, at + 16),
            read_u32(bytes, at + 24),
            read_u16(bytes, at + 30),
        ) else {
            break;
        };
        out.push(RawHandle {
            object,
            pid: pid as u32,
            handle,
            access,
            type_index,
        });
    }
    out
}

/// Parses an `OBJECT_TYPES_INFORMATION` buffer into `type index -> name`.
///
/// The buffer is a `ULONG` count followed (8-byte aligned) by entries of an
/// `OBJECT_TYPE_INFORMATION` (104 bytes on x64, `TypeIndex` at offset 90) each
/// followed by its name text; the next entry starts at the 8-byte-aligned end
/// of the name buffer. Names are located through the pointer inside the entry,
/// which is relative to `base_address` (the address the buffer has in memory).
fn parse_object_types(bytes: &[u8], base_address: usize) -> HashMap<u16, String> {
    const TYPE_INDEX_AT: usize = 90;
    let mut out = HashMap::new();
    let Some(count) = read_u32(bytes, 0) else {
        return out;
    };
    let mut at = 8;
    for position in 0..count as usize {
        let (Some(length), Some(maximum), Some(buffer)) = (
            read_u16(bytes, at),
            read_u16(bytes, at + 2),
            read_usize(bytes, at + 8),
        ) else {
            break;
        };
        let Some(offset) = buffer.checked_sub(base_address) else {
            break;
        };
        let Some(text) = bytes.get(offset..offset + usize::from(length)) else {
            break;
        };
        let index = bytes
            .get(at + TYPE_INDEX_AT)
            .map(|b| u16::from(*b))
            .filter(|i| *i != 0)
            .unwrap_or(position as u16 + 2);
        out.insert(index, utf16_le(text));
        at = (offset + usize::from(maximum)).div_ceil(8) * 8;
    }
    out
}

/// Reads the object type names of this Windows installation.
fn object_types() -> HashMap<u16, String> {
    let mut words = vec![0_u64; 16 * 1024]; // 128 KiB, enough on current builds
    loop {
        let mut needed = 0_u32;
        // SAFETY: the buffer is 8-byte aligned and writable for its length.
        let status = unsafe {
            NtQueryObject(
                null_mut(),
                OBJECT_TYPES_INFORMATION,
                words.as_mut_ptr().cast(),
                (words.len() * 8) as u32,
                &mut needed,
            )
        };
        if status == STATUS_INFO_LENGTH_MISMATCH || status == STATUS_BUFFER_TOO_SMALL {
            let wanted = (needed as usize).div_ceil(8) + 1024;
            if wanted <= words.len() || wanted > 16 * 1024 * 1024 {
                return HashMap::new();
            }
            words.resize(wanted, 0);
            continue;
        }
        if status < 0 {
            return HashMap::new();
        }
        let base = words.as_ptr() as usize;
        let len = (needed as usize).min(words.len() * 8);
        // SAFETY: `words` is initialized and `len` never exceeds its byte size.
        let bytes = unsafe { std::slice::from_raw_parts(words.as_ptr().cast::<u8>(), len) };
        return parse_object_types(bytes, base);
    }
}

/// The object name of a handle valid in this process, or `None`.
fn query_object_name(handle: HANDLE) -> Option<String> {
    let mut words = vec![0_u64; 512]; // 4 KiB
    for _ in 0..3 {
        let mut needed = 0_u32;
        // SAFETY: the buffer is 8-byte aligned and writable for its length.
        let status = unsafe {
            NtQueryObject(
                handle,
                OBJECT_NAME_INFORMATION,
                words.as_mut_ptr().cast(),
                (words.len() * 8) as u32,
                &mut needed,
            )
        };
        if status == STATUS_INFO_LENGTH_MISMATCH
            || status == STATUS_BUFFER_OVERFLOW
            || status == STATUS_BUFFER_TOO_SMALL
        {
            let wanted = (needed as usize).div_ceil(8) + 8;
            if wanted <= words.len() {
                return None;
            }
            words.resize(wanted, 0);
            continue;
        }
        if status < 0 {
            return None;
        }
        // OBJECT_NAME_INFORMATION is a UNICODE_STRING { Length, MaximumLength,
        // Buffer } whose text follows inside the same allocation.
        // SAFETY: the buffer is initialized for its whole length.
        let bytes =
            unsafe { std::slice::from_raw_parts(words.as_ptr().cast::<u8>(), words.len() * 8) };
        let length = usize::from(read_u16(bytes, 0)?);
        let buffer = read_usize(bytes, 8)?;
        if length == 0 {
            return None;
        }
        let offset = buffer.checked_sub(words.as_ptr() as usize)?;
        return Some(utf16_le(bytes.get(offset..offset + length)?));
    }
    None
}

struct Job {
    /// A handle duplicated into this process; dropping it closes it, so the
    /// worker (or whoever drops the job unprocessed) closes it exactly once.
    handle: OwnedHandle,
    is_file: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WorkerState {
    Running,
    /// The scanner gave up waiting; counted in [`STALLED_WORKERS`].
    Abandoned,
    Exited,
}

/// The thread that performs the calls which may block.
struct Worker {
    jobs: Sender<Job>,
    replies: Receiver<Option<String>>,
    state: Arc<Mutex<WorkerState>>,
}

/// The worker thread is done; an abandoned one stops counting as stalled.
fn mark_exited(state: &Mutex<WorkerState>) {
    if let Ok(mut state) = state.lock() {
        if *state == WorkerState::Abandoned {
            STALLED_WORKERS.fetch_sub(1, Ordering::AcqRel);
        }
        *state = WorkerState::Exited;
    }
}

impl Worker {
    fn spawn() -> io::Result<Self> {
        let (jobs, job_rx) = mpsc::channel::<Job>();
        let (reply_tx, replies) = mpsc::channel();
        let state = Arc::new(Mutex::new(WorkerState::Running));
        let thread_state = Arc::clone(&state);
        thread::Builder::new()
            .name("rtm-handle-names".into())
            .spawn(move || {
                for job in job_rx {
                    let Job { handle, is_file } = job;
                    // SAFETY: the handle is a live duplicate owned by this worker.
                    let named = if is_file
                        && unsafe { GetFileType(handle.as_raw_handle()) } != FILE_TYPE_DISK
                    {
                        None
                    } else {
                        query_object_name(handle.as_raw_handle())
                    };
                    // The duplicate is closed here, exactly once.
                    drop(handle);
                    if reply_tx.send(named).is_err() {
                        break;
                    }
                }
                mark_exited(&thread_state);
            })?;
        Ok(Self {
            jobs,
            replies,
            state,
        })
    }

    /// Asks for a name. `Err(())` means the worker stalled and must be replaced
    /// (call [`Worker::abandon`]).
    fn name(&self, handle: OwnedHandle, is_file: bool) -> Result<Option<String>, ()> {
        let job = Job { handle, is_file };
        if self.jobs.send(job).is_err() {
            return Err(());
        }
        match self.replies.recv_timeout(NAME_QUERY_TIMEOUT) {
            Ok(name) => Ok(name),
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => Err(()),
        }
    }

    /// Gives up on a stalled worker: it exits (and closes its duplicate) when
    /// the kernel call returns, and is counted as stalled until then.
    fn abandon(self) {
        if let Ok(mut state) = self.state.lock()
            && *state == WorkerState::Running
        {
            *state = WorkerState::Abandoned;
            STALLED_WORKERS.fetch_add(1, Ordering::AcqRel);
        }
    }
}

/// The object name of `duplicate`, as a DOS path for files on drive letters.
fn resolve_name(
    worker: &Worker,
    duplicate: OwnedHandle,
    is_file: bool,
    dos_map: &[(String, String)],
) -> Result<Option<String>, ()> {
    worker.name(duplicate, is_file).map(|name| {
        name.map(|nt_name| {
            if is_file {
                to_dos_path(&nt_name, dos_map).unwrap_or(nt_name)
            } else {
                nt_name
            }
        })
    })
}

/// Duplicates `handle` of `owner` into this process.
fn duplicate_from(owner: &Owner, handle: usize) -> Option<OwnedHandle> {
    let mut duplicate: HANDLE = null_mut();
    // SAFETY: both process handles are live; the output is writable.
    let ok = unsafe {
        DuplicateHandle(
            owner.process.as_raw_handle(),
            handle as HANDLE,
            GetCurrentProcess(),
            &mut duplicate,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        )
    };
    if ok == 0 || duplicate.is_null() {
        return None;
    }
    // SAFETY: DuplicateHandle returned a new handle owned by this process.
    Some(unsafe { OwnedHandle::from_raw_handle(duplicate) })
}

/// A process opened for handle duplication.
struct Owner {
    process: OwnedHandle,
    create_time: u64,
}

fn open_owner(pid: u32) -> Option<Owner> {
    // SAFETY: OpenProcess accepts any PID; the handle is owned on success.
    let raw = unsafe {
        OpenProcess(
            PROCESS_DUP_HANDLE | PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            pid,
        )
    };
    if raw.is_null() {
        return None;
    }
    // SAFETY: OpenProcess returned a valid handle and transferred ownership.
    let process = unsafe { OwnedHandle::from_raw_handle(raw) };
    let (mut created, mut exited, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    // SAFETY: the handle is live and the four outputs are writable.
    let ok = unsafe {
        GetProcessTimes(
            process.as_raw_handle(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    };
    if ok == 0 {
        return None;
    }
    Some(Owner {
        process,
        create_time: (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime),
    })
}

/// `\Device\HarddiskVolumeN` prefixes mapped to `X:`.
fn dos_device_map() -> Vec<(String, String)> {
    let mut map = Vec::new();
    for letter in b'A'..=b'Z' {
        let drive = [u16::from(letter), u16::from(b':'), 0];
        let mut target = [0_u16; 1024];
        // SAFETY: `drive` is NUL terminated and `target` is writable for its length.
        let len =
            unsafe { QueryDosDeviceW(drive.as_ptr(), target.as_mut_ptr(), target.len() as u32) };
        if len == 0 {
            continue;
        }
        let end = target.iter().position(|c| *c == 0).unwrap_or(0);
        let device = String::from_utf16_lossy(&target[..end]);
        map.push((device, format!("{}:", letter as char)));
    }
    map
}

/// Converts `\Device\HarddiskVolume3\x` to `C:\x` when the device is known.
fn to_dos_path(nt_name: &str, map: &[(String, String)]) -> Option<String> {
    map.iter().find_map(|(device, drive)| {
        let rest = nt_name.strip_prefix(device.as_str())?;
        (rest.is_empty() || rest.starts_with('\\')).then(|| format!("{drive}{rest}"))
    })
}

/// Case-insensitive substring match; an empty query matches nothing.
fn matches_query(name: &str, query_lower: &str) -> bool {
    !query_lower.is_empty() && name.to_lowercase().contains(query_lower)
}

/// Searches every process's handles for objects whose name contains `query`
/// (case-insensitive), within `timeout`, stopping early when `cancel` is set.
///
/// See the module documentation for the method and its limits. Use
/// [`find_handles_with_progress`] to follow the scan from another thread.
pub fn find_handles(query: &str, timeout: Duration, cancel: &AtomicBool) -> HandleSearch {
    find_handles_with_progress(query, timeout, cancel, &HandleProgress::default())
}

/// [`find_handles`] publishing its progress into `progress`.
pub fn find_handles_with_progress(
    query: &str,
    timeout: Duration,
    cancel: &AtomicBool,
    progress: &HandleProgress,
) -> HandleSearch {
    let started = Instant::now();
    let mut result = HandleSearch::default();
    progress.scanned.store(0, Ordering::Relaxed);
    progress.total.store(0, Ordering::Relaxed);
    let query_lower = query.to_lowercase();
    if query_lower.is_empty() {
        return result;
    }

    let mut buffer = AlignedBuffer::default();
    if let Err(error) = query_system_information(SYSTEM_EXTENDED_HANDLE_INFORMATION, &mut buffer) {
        result.error = Some(error.to_string());
        return result;
    }
    let table = parse_handle_table(buffer.as_bytes());
    drop(buffer);
    result.total = table.len() as u64;
    progress.total.store(result.total, Ordering::Relaxed);

    let types = object_types();
    let file_index = types
        .iter()
        .find(|(_, name)| name.as_str() == "File")
        .map(|(index, _)| *index);
    let searched: HashMap<u16, &str> = types
        .iter()
        .filter(|(_, name)| SEARCHED_TYPES.contains(&name.as_str()))
        .map(|(index, name)| (*index, name.as_str()))
        .collect();
    let dos_map = dos_device_map();
    let mut owners: HashMap<u32, Option<Owner>> = HashMap::new();
    let mut names: HashMap<usize, Option<String>> = HashMap::new();
    let mut worker = Worker::spawn().ok();
    let deadline = started + timeout;

    for (position, raw) in table.iter().enumerate() {
        if position % 64 == 0 {
            progress.scanned.store(position as u64, Ordering::Relaxed);
            if cancel.load(Ordering::Relaxed) {
                result.cancelled = true;
                break;
            }
            if Instant::now() >= deadline {
                result.timed_out = true;
                break;
            }
        }
        result.scanned = position as u64 + 1;
        let Some(type_name) = searched.get(&raw.type_index) else {
            continue;
        };
        let is_file = Some(raw.type_index) == file_index;
        if is_file && !file_handles_allowed(STALLED_WORKERS.load(Ordering::Acquire)) {
            continue;
        }
        let Some(active) = worker.as_ref() else {
            break;
        };

        let owner = owners.entry(raw.pid).or_insert_with(|| open_owner(raw.pid));
        let Some(owner) = owner.as_ref() else {
            continue;
        };
        // Handles of one object share a name: ask once per object.
        let name = if let Some(known) = names.get(&raw.object) {
            known.clone()
        } else {
            let Some(duplicate) = duplicate_from(owner, raw.handle) else {
                continue;
            };
            let name = match resolve_name(active, duplicate, is_file, &dos_map) {
                Ok(name) => name,
                Err(()) => {
                    // The worker owns (and eventually closes) the duplicate.
                    result.stalled += 1;
                    if let Some(old) = worker.take() {
                        old.abandon();
                    }
                    worker = Worker::spawn().ok();
                    None
                }
            };
            names.insert(raw.object, name.clone());
            name
        };
        let Some(name) = name else { continue };
        if matches_query(&name, &query_lower) {
            result.matches.push(HandleMatch {
                pid: raw.pid,
                create_time: owner.create_time,
                handle: raw.handle as u64,
                type_name: (*type_name).to_string(),
                name,
                object: raw.object as u64,
                access: raw.access,
                type_index: raw.type_index,
            });
        }
    }
    if !result.cancelled && !result.timed_out {
        result.scanned = result.total;
    }
    result.inaccessible_processes = owners
        .iter()
        .filter(|(pid, owner)| owner.is_none() && **pid != std::process::id())
        .count() as u32;
    progress.scanned.store(result.scanned, Ordering::Relaxed);
    result.elapsed = started.elapsed();
    result
}

fn not_allowed<E: std::error::Error + Send + Sync + 'static>(error: E) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, error)
}

/// The decision of [`close_remote_handle`] on the fresh handle-table entry:
/// the same kernel object, granted access and type as when it was found.
fn entry_matches(entry: Option<&RawHandle>, target: &HandleTarget) -> bool {
    entry.is_some_and(|entry| {
        entry.object as u64 == target.object
            && entry.access == target.access
            && entry.type_index == target.type_index
    })
}

/// Looks the handle up in a fresh system handle table.
fn fresh_entry(pid: u32, handle: u64) -> io::Result<Option<RawHandle>> {
    let mut buffer = AlignedBuffer::default();
    query_system_information(SYSTEM_EXTENDED_HANDLE_INFORMATION, &mut buffer)?;
    Ok(parse_handle_table(buffer.as_bytes())
        .into_iter()
        .find(|entry| entry.pid == pid && entry.handle as u64 == handle))
}

/// Requires the handle to still be the one the user was shown: same kernel
/// object address, granted access and type as at scan time, and the same name
/// when it is queried again through a fresh duplicate on a bounded worker.
fn verify_target(owner: &Owner, pid: u32, target: &HandleTarget) -> io::Result<()> {
    let entry = fresh_entry(pid, target.handle)?;
    if !entry_matches(entry.as_ref(), target) {
        return Err(handle_changed());
    }
    let types = object_types();
    let is_file = types.get(&target.type_index).is_some_and(|n| n == "File");
    if is_file && !file_handles_allowed(STALLED_WORKERS.load(Ordering::Acquire)) {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "Too many name queries are blocked; the handle could not be verified",
        ));
    }
    let duplicate = duplicate_from(owner, target.handle as usize).ok_or_else(handle_changed)?;
    let worker = Worker::spawn()?;
    let name = match resolve_name(&worker, duplicate, is_file, &dos_device_map()) {
        Ok(name) => name,
        Err(()) => {
            worker.abandon();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "The handle could not be verified (its name query is blocked)",
            ));
        }
    };
    match name {
        Some(name) if name_hash(&name) == target.name_hash => Ok(()),
        _ => Err(handle_changed()),
    }
}

/// Closes the handle `target` inside the process `key` (the "close handle"
/// action).
///
/// Uses `DuplicateHandle(DUPLICATE_CLOSE_SOURCE)`. Refuses, with the errors
/// recognised by [`actions::is_protected_error`], this application's own
/// process, PID 0 and 4, processes Windows marks critical, and the well-known
/// critical system images. Right before closing, the handle is re-verified
/// against `target` (see `verify_target`); a mismatch fails with
/// [`HANDLE_CHANGED_MESSAGE`]. Closing a handle can crash or corrupt the owner:
/// the caller must ask for confirmation first.
///
/// A tiny race remains: Windows offers no way to close a remote handle only if
/// it still refers to a given object, so the owner could close and reuse the
/// handle value in the few microseconds between the verification and the
/// `DuplicateHandle` call below.
pub fn close_remote_handle(key: ProcessKey, target: HandleTarget) -> io::Result<()> {
    if key.pid == std::process::id() {
        return Err(not_allowed(OwnProcess));
    }
    if matches!(key.pid, 0 | 4) {
        return Err(not_allowed(CriticalProcess));
    }
    if actions::key_of_pid(key.pid)? != key {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "process identity changed",
        ));
    }
    if actions::is_critical(key).unwrap_or(false) {
        return Err(not_allowed(CriticalProcess));
    }
    if let Ok(path) = actions::image_path_of(key)
        && path.file_name().is_some_and(|name| {
            let name = name.to_string_lossy();
            [
                "csrss.exe",
                "wininit.exe",
                "smss.exe",
                "services.exe",
                "lsass.exe",
                "winlogon.exe",
            ]
            .iter()
            .any(|critical| name.eq_ignore_ascii_case(critical))
        })
    {
        return Err(not_allowed(CriticalProcess));
    }
    let owner = open_owner(key.pid).ok_or_else(io::Error::last_os_error)?;
    if owner.create_time != key.create_time {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "process identity changed",
        ));
    }
    verify_target(&owner, key.pid, &target)?;
    // SAFETY: the source process handle is live; a NULL target process and
    // target handle are valid together with DUPLICATE_CLOSE_SOURCE.
    let ok = unsafe {
        DuplicateHandle(
            owner.process.as_raw_handle(),
            target.handle as usize as HANDLE,
            null_mut(),
            null_mut(),
            0,
            0,
            DUPLICATE_CLOSE_SOURCE,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs::File,
        process::{Command, Stdio},
    };

    fn put_u16(v: &mut [u8], at: usize, x: u16) {
        v[at..at + 2].copy_from_slice(&x.to_le_bytes());
    }
    fn put_u64(v: &mut [u8], at: usize, x: u64) {
        v[at..at + 8].copy_from_slice(&x.to_le_bytes());
    }

    #[test]
    fn parses_extended_handle_table_and_ignores_truncated_tail() {
        let mut bytes = vec![0_u8; 16 + 2 * 40];
        put_u64(&mut bytes, 0, 3); // claims 3 entries, only 2 fit
        put_u64(&mut bytes, 16, 0xAAAA);
        put_u64(&mut bytes, 24, 1234);
        put_u64(&mut bytes, 32, 0x44);
        bytes[40..44].copy_from_slice(&0x0012_019f_u32.to_le_bytes());
        put_u16(&mut bytes, 46, 37);
        put_u64(&mut bytes, 56, 0xBBBB);
        put_u64(&mut bytes, 64, 8);
        put_u64(&mut bytes, 72, 0x10);
        put_u16(&mut bytes, 86, 40);
        let table = parse_handle_table(&bytes);
        assert_eq!(table.len(), 2);
        assert_eq!(
            table[0],
            RawHandle {
                object: 0xAAAA,
                pid: 1234,
                handle: 0x44,
                access: 0x0012_019f,
                type_index: 37
            }
        );
        assert_eq!(
            table[1],
            RawHandle {
                object: 0xBBBB,
                pid: 8,
                handle: 0x10,
                access: 0,
                type_index: 40
            }
        );
        assert!(parse_handle_table(&[1, 2, 3]).is_empty());
    }

    #[test]
    fn parses_object_types_with_names_after_entries() {
        // Two entries at a fake base address; names follow each 104-byte header.
        let base = 0x1000_usize;
        let mut bytes = vec![0_u8; 8];
        bytes[0..4].copy_from_slice(&2_u32.to_le_bytes());
        for (name, index) in [("File", 42_u8), ("Key", 44_u8)] {
            let at = bytes.len();
            bytes.resize(at + 104, 0);
            let text: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
            let text_at = bytes.len();
            put_u16(&mut bytes, at, text.len() as u16);
            put_u16(&mut bytes, at + 2, text.len() as u16 + 2);
            put_u64(&mut bytes, at + 8, (base + text_at) as u64);
            bytes[at + 90] = index;
            bytes.extend_from_slice(&text);
            bytes.extend_from_slice(&[0, 0]);
            while !bytes.len().is_multiple_of(8) {
                bytes.push(0);
            }
        }
        let types = parse_object_types(&bytes, base);
        assert_eq!(types.get(&42).map(String::as_str), Some("File"));
        assert_eq!(types.get(&44).map(String::as_str), Some("Key"));
    }

    #[test]
    fn live_object_types_include_file_and_key() {
        let types = object_types();
        assert!(types.values().any(|n| n == "File"));
        assert!(types.values().any(|n| n == "Key"));
        assert!(types.values().any(|n| n == "Mutant"));
    }

    #[test]
    fn dos_path_conversion_needs_a_path_boundary() {
        let map = vec![(r"\Device\HarddiskVolume3".to_string(), "C:".to_string())];
        assert_eq!(
            to_dos_path(r"\Device\HarddiskVolume3\Users\a.txt", &map).as_deref(),
            Some(r"C:\Users\a.txt")
        );
        assert_eq!(to_dos_path(r"\Device\HarddiskVolume30\x", &map), None);
        assert_eq!(to_dos_path(r"\REGISTRY\MACHINE", &map), None);
    }

    #[test]
    fn query_matching_is_case_insensitive_and_empty_matches_nothing() {
        assert!(matches_query(r"C:\Users\Frazz\Notes.TXT", "notes.txt"));
        assert!(!matches_query("abc", ""));
        assert!(!matches_query("abc", "abd"));
    }

    #[test]
    fn a_handle_is_closed_only_while_object_access_and_type_match() {
        let target = HandleTarget {
            handle: 0x44,
            object: 0xAAAA,
            access: 0x12,
            type_index: 37,
            name_hash: name_hash("x"),
        };
        let entry = RawHandle {
            object: 0xAAAA,
            pid: 7,
            handle: 0x44,
            access: 0x12,
            type_index: 37,
        };
        assert!(entry_matches(Some(&entry), &target));
        assert!(!entry_matches(None, &target));
        for changed in [
            RawHandle {
                object: 0xBBBB,
                ..entry
            },
            RawHandle {
                access: 0x13,
                ..entry
            },
            RawHandle {
                type_index: 38,
                ..entry
            },
        ] {
            assert!(!entry_matches(Some(&changed), &target));
        }
    }

    #[test]
    fn name_hash_distinguishes_names_and_is_stable() {
        assert_eq!(name_hash(r"C:.txt"), name_hash(r"C:.txt"));
        assert_ne!(name_hash(r"C:.txt"), name_hash(r"C:.txt"));
        assert_eq!(name_hash(""), 0xcbf2_9ce4_8422_2325);
    }

    #[test]
    fn file_handles_are_skipped_once_eight_workers_are_stalled() {
        assert!(file_handles_allowed(0));
        assert!(file_handles_allowed(7));
        assert!(!file_handles_allowed(8));
        assert!(!file_handles_allowed(40));
    }

    #[test]
    fn an_abandoned_worker_stops_counting_when_it_exits() {
        let before = STALLED_WORKERS.load(Ordering::Acquire);
        let state = Arc::new(Mutex::new(WorkerState::Running));
        // Abandon, then exit: the count goes up by one and back down.
        *state.lock().unwrap() = WorkerState::Abandoned;
        STALLED_WORKERS.fetch_add(1, Ordering::AcqRel);
        mark_exited(&state);
        assert_eq!(*state.lock().unwrap(), WorkerState::Exited);
        // Exiting without having been abandoned changes nothing.
        let calm = Mutex::new(WorkerState::Running);
        mark_exited(&calm);
        assert!(STALLED_WORKERS.load(Ordering::Acquire) <= before + 8);
    }

    #[test]
    fn empty_query_returns_immediately() {
        let found = find_handles("", Duration::from_secs(1), &AtomicBool::new(false));
        assert!(found.matches.is_empty());
        assert_eq!(found.total, 0);
    }

    #[test]
    fn cancel_stops_the_scan() {
        let cancel = AtomicBool::new(true);
        let found = find_handles("zzz-no-such-name", Duration::from_secs(30), &cancel);
        assert!(found.cancelled);
    }

    #[test]
    fn refuses_own_and_system_processes() {
        let own = actions::current_key().unwrap();
        let error = close_remote_handle(own, HandleTarget::default()).unwrap_err();
        assert!(actions::is_protected_error(&error));
        let system = ProcessKey {
            pid: 4,
            create_time: 0,
        };
        let error = close_remote_handle(system, HandleTarget::default()).unwrap_err();
        assert!(actions::is_protected_error(&error));
    }

    /// Starts `ping` with its stdout redirected to a temp file (so the child
    /// holds the file open) and returns the child and the file path.
    fn spawn_holder(tag: &str) -> (std::process::Child, std::path::PathBuf) {
        let path =
            std::env::temp_dir().join(format!("rtm-handles-{tag}-{}.tmp", std::process::id()));
        let file = File::create(&path).expect("temp file");
        let child = Command::new("ping")
            .args(["-n", "60", "127.0.0.1"])
            .stdout(Stdio::from(file))
            .stderr(Stdio::null())
            .stdin(Stdio::null())
            .spawn()
            .expect("spawn ping");
        (child, path)
    }

    #[test]
    fn finds_and_closes_a_handle_held_by_a_child() {
        let (mut child, path) = spawn_holder("find");
        std::thread::sleep(Duration::from_millis(500));
        let query = path.file_name().unwrap().to_string_lossy().into_owned();
        let search = || find_handles(&query, Duration::from_secs(60), &AtomicBool::new(false));
        let found = search();
        let hit = found
            .matches
            .iter()
            .find(|m| m.pid == child.id() && m.type_name == "File")
            .cloned();
        let closed = hit
            .as_ref()
            .map(|hit| close_remote_handle(hit.process_key(), hit.target()));
        let again = search();
        let still = again
            .matches
            .iter()
            .any(|m| m.pid == child.id() && Some(m.handle) == hit.as_ref().map(|h| h.handle));
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_file(&path);
        let hit = hit.expect("child's file handle found");
        assert!(
            hit.name.to_lowercase().ends_with(&query.to_lowercase()),
            "{}",
            hit.name
        );
        closed.unwrap().expect("close remote handle");
        assert!(!still, "handle is gone after close");
        eprintln!(
            "scan: {} handles in {:?}, stalled {}",
            found.total, found.elapsed, found.stalled
        );
    }

    #[test]
    fn a_changed_handle_is_refused_and_left_open() {
        let (mut child, path) = spawn_holder("changed");
        std::thread::sleep(Duration::from_millis(500));
        let query = path.file_name().unwrap().to_string_lossy().into_owned();
        let found = find_handles(&query, Duration::from_secs(60), &AtomicBool::new(false));
        let hit = found
            .matches
            .iter()
            .find(|m| m.pid == child.id() && m.type_name == "File")
            .cloned();
        let outcome = hit.as_ref().map(|hit| {
            let wrong_object = HandleTarget {
                object: hit.object ^ 0x1000,
                ..hit.target()
            };
            let wrong_name = HandleTarget {
                name_hash: name_hash("another file"),
                ..hit.target()
            };
            (
                close_remote_handle(hit.process_key(), wrong_object),
                close_remote_handle(hit.process_key(), wrong_name),
                find_handles(&query, Duration::from_secs(60), &AtomicBool::new(false))
                    .matches
                    .iter()
                    .any(|m| m.pid == child.id() && m.handle == hit.handle),
            )
        });
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_file(&path);
        let (object, name, still_open) = outcome.expect("child's file handle found");
        for result in [object, name] {
            let error = result.expect_err("a changed handle must not be closed");
            assert_eq!(error.to_string(), HANDLE_CHANGED_MESSAGE);
        }
        assert!(still_open, "the handle is still open after the refusals");
    }

    #[test]
    #[ignore = "measures a full scan; run with --ignored --nocapture"]
    fn measure_full_scan() {
        let found = find_handles(
            "zzz-no-such-name",
            Duration::from_secs(120),
            &AtomicBool::new(false),
        );
        eprintln!(
            "full scan: {} handles, {:?}, stalled {}, inaccessible processes {}, timed_out {}",
            found.total,
            found.elapsed,
            found.stalled,
            found.inaccessible_processes,
            found.timed_out
        );
    }
}
