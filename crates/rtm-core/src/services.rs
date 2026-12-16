//! Windows services: listing and control through the Service Control Manager.
//!
//! [`list_services`] reads the configuration of every service in the same call (about
//! 3 SCM queries per service, ~120 ms cold and ~60 ms warm in release); the
//! description is the slow part and is fetched lazily with [`service_description`]. Mutating
//! functions block while the service changes state, so the UI calls them from a
//! worker thread. Starting, stopping and changing the start type normally need
//! administrator rights: the failure is reported as [`ServiceErrorKind::AccessDenied`].

use std::{
    collections::{HashMap, HashSet},
    ffi::c_void,
    fmt,
    path::PathBuf,
    ptr::{null, null_mut},
    slice,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_ACCESS_DENIED, ERROR_INSUFFICIENT_BUFFER, ERROR_MORE_DATA,
        ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SERVICE_NOT_ACTIVE,
        GetLastError,
    },
    Storage::FileSystem::{
        FILE_VER_GET_NEUTRAL, GetFileVersionInfoExW, GetFileVersionInfoSizeExW, VerQueryValueW,
    },
    System::{
        Environment::ExpandEnvironmentStringsW,
        Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegGetValueW},
        Services::*,
    },
    UI::Shell::SHLoadIndirectString,
};

/// Service-type flags missing from the bindings.
const SERVICE_USER_SERVICE: u32 = 0x40;
const SERVICE_USERSERVICE_INSTANCE: u32 = 0x80;

/// Time allowed for a state transition by [`start`], [`stop`] and
/// [`stop_with_dependents`].
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// Run state of a service.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceState {
    Stopped,
    StartPending,
    StopPending,
    Running,
    ContinuePending,
    PausePending,
    Paused,
}

impl ServiceState {
    /// Maps a `SERVICE_*` current-state value.
    pub fn from_raw(raw: u32) -> Self {
        match raw {
            SERVICE_START_PENDING => Self::StartPending,
            SERVICE_STOP_PENDING => Self::StopPending,
            SERVICE_RUNNING => Self::Running,
            SERVICE_CONTINUE_PENDING => Self::ContinuePending,
            SERVICE_PAUSE_PENDING => Self::PausePending,
            SERVICE_PAUSED => Self::Paused,
            _ => Self::Stopped,
        }
    }

    /// A transition is in progress.
    pub fn is_pending(self) -> bool {
        matches!(
            self,
            Self::StartPending | Self::StopPending | Self::ContinuePending | Self::PausePending
        )
    }
}

/// When the service starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartType {
    /// Driver loaded by the boot loader.
    Boot,
    /// Driver loaded at kernel initialization.
    System,
    Auto,
    /// Automatic, started shortly after boot.
    AutoDelayed,
    Manual,
    Disabled,
}

impl StartType {
    /// Maps `SERVICE_*_START` plus the delayed flag (which only applies to `Auto`).
    pub fn from_raw(raw: u32, delayed: bool) -> Self {
        match raw {
            SERVICE_BOOT_START => Self::Boot,
            SERVICE_SYSTEM_START => Self::System,
            SERVICE_AUTO_START if delayed => Self::AutoDelayed,
            SERVICE_AUTO_START => Self::Auto,
            SERVICE_DEMAND_START => Self::Manual,
            _ => Self::Disabled,
        }
    }
}

/// Kind of service.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceType {
    /// Runs in its own process.
    Own,
    /// Shares a process (typically `svchost.exe`).
    Shared,
    /// Kernel or file-system driver.
    Driver,
    /// Per-user service template or instance.
    User,
}

impl ServiceType {
    /// Maps a `SERVICE_*` type mask.
    pub fn from_raw(raw: u32) -> Self {
        if raw & (SERVICE_KERNEL_DRIVER | SERVICE_FILE_SYSTEM_DRIVER) != 0 {
            Self::Driver
        } else if raw & (SERVICE_USER_SERVICE | SERVICE_USERSERVICE_INSTANCE) != 0 {
            Self::User
        } else if raw & SERVICE_WIN32_SHARE_PROCESS != 0 {
            Self::Shared
        } else {
            Self::Own
        }
    }
}

/// One service.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceInfo {
    pub name: Arc<str>,
    pub display_name: Arc<str>,
    /// Always `None` in [`list_services`]; see [`service_description`].
    pub description: Option<Arc<str>>,
    pub state: ServiceState,
    pub start_type: StartType,
    /// The service also starts on events (device arrival, network, ...).
    pub trigger_start: bool,
    pub pid: Option<u32>,
    pub image: Option<PathBuf>,
    pub service_type: ServiceType,
    /// Services this one needs (service groups are dropped).
    pub dependencies: Vec<Arc<str>>,
    /// Services that need this one.
    pub dependents: Vec<Arc<str>>,
    /// Account the service runs as, for example `LocalSystem`.
    pub account: Option<Arc<str>>,
    /// The image (or the DLL it hosts) has `CompanyName` "Microsoft Corporation".
    pub is_microsoft: bool,
}

/// Why a service call failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceErrorKind {
    /// Administrator rights are needed.
    AccessDenied,
    /// No such service.
    NotFound,
    /// Other services that are running depend on this one.
    DependentsRunning,
    /// The service did not reach the wanted state in time.
    Timeout,
    /// The request does not apply (stop a service that cannot stop, bad start type).
    NotSupported,
    /// The service left the wanted state or stopped unexpectedly.
    Failed,
    Other,
}

/// A failed service call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceError {
    pub kind: ServiceErrorKind,
    /// Win32 error code, zero when the failure is not an OS error.
    pub code: u32,
    /// Short reason, for example the OS message or the names of running dependents.
    pub reason: String,
}

impl ServiceError {
    fn new(kind: ServiceErrorKind, code: u32, reason: impl Into<String>) -> Self {
        Self {
            kind,
            code,
            reason: reason.into(),
        }
    }

    fn from_code(code: u32) -> Self {
        let kind = match code {
            ERROR_ACCESS_DENIED => ServiceErrorKind::AccessDenied,
            ERROR_SERVICE_DOES_NOT_EXIST => ServiceErrorKind::NotFound,
            _ => ServiceErrorKind::Other,
        };
        let reason = std::io::Error::from_raw_os_error(code as i32)
            .to_string()
            .trim()
            .to_string();
        Self::new(kind, code, reason)
    }

    fn last() -> Self {
        // SAFETY: Reads the calling thread's last error.
        Self::from_code(unsafe { GetLastError() })
    }

    /// Administrator rights are needed.
    pub fn is_access_denied(&self) -> bool {
        self.kind == ServiceErrorKind::AccessDenied
    }
}

impl fmt::Display for ServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.reason)?;
        if self.code != 0 {
            write!(f, " (error {})", self.code)?;
        }
        Ok(())
    }
}

impl std::error::Error for ServiceError {}

/// Owned service or SCM handle.
struct ScHandle(SC_HANDLE);

impl ScHandle {
    fn manager(access: u32) -> Result<Self, ServiceError> {
        // SAFETY: Null machine and database names select the local active database.
        let raw = unsafe { OpenSCManagerW(null(), null(), access) };
        if raw.is_null() {
            Err(ServiceError::last())
        } else {
            Ok(Self(raw))
        }
    }

    fn service(&self, name: &str, access: u32) -> Result<Self, ServiceError> {
        let wide = to_wide(name);
        // SAFETY: The manager handle is open and the name is NUL-terminated.
        let raw = unsafe { OpenServiceW(self.0, wide.as_ptr(), access) };
        if raw.is_null() {
            Err(ServiceError::last())
        } else {
            Ok(Self(raw))
        }
    }
}

impl Drop for ScHandle {
    fn drop(&mut self) {
        // SAFETY: The handle is owned and closed once.
        unsafe { CloseServiceHandle(self.0) };
    }
}

fn to_wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn wide_ptr(ptr: *const u16) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    let mut len = 0;
    // SAFETY: The pointer is a NUL-terminated string inside an OS-filled buffer.
    while unsafe { *ptr.add(len) } != 0 {
        len += 1;
    }
    // SAFETY: `len` units were just read from the same string.
    Some(String::from_utf16_lossy(unsafe {
        slice::from_raw_parts(ptr, len)
    }))
}

/// A zeroed buffer aligned for the structures the SCM writes into it.
struct Buffer(Vec<u64>);

impl Buffer {
    fn new(bytes: usize) -> Self {
        Self(vec![0; bytes.div_ceil(8).max(1)])
    }

    fn bytes(&self) -> u32 {
        (self.0.len() * 8) as u32
    }

    fn ptr(&mut self) -> *mut u8 {
        self.0.as_mut_ptr().cast()
    }
}

// ---------------------------------------------------------------------------
// Pure parsing helpers.
// ---------------------------------------------------------------------------

/// Splits a double-NUL-terminated list of strings. Empty entries end the list.
pub fn parse_multi_sz(units: &[u16]) -> Vec<String> {
    units
        .split(|&unit| unit == 0)
        .take_while(|part| !part.is_empty())
        .map(String::from_utf16_lossy)
        .collect()
}

/// Parses a list of NUL-terminated strings inside a bounded slice. The list ends at the
/// first empty string (a single NUL for an empty list); an unterminated tail is ignored.
fn parse_multi_sz_bounded(units: &[u16]) -> Vec<String> {
    let mut strings = Vec::new();
    let mut rest = units;
    while let Some(end) = rest.iter().position(|&unit| unit == 0) {
        if end == 0 {
            break;
        }
        strings.push(String::from_utf16_lossy(&rest[..end]));
        rest = &rest[end + 1..];
    }
    strings
}

/// The list a pointer inside `buffer` starts, parsed within the buffer's bounds. A pointer
/// outside the buffer (or misaligned) yields no entries.
fn multi_sz_in(ptr: *const u16, buffer: &Buffer) -> Vec<String> {
    let start = buffer.0.as_ptr() as usize;
    let end = start + buffer.0.len() * size_of::<u64>();
    let at = ptr as usize;
    if ptr.is_null() || at < start || at >= end || !at.is_multiple_of(size_of::<u16>()) {
        return Vec::new();
    }
    // SAFETY: `ptr` lies inside the initialized buffer, so the `(end - at) / 2` units
    // that follow it are all part of the same allocation.
    let units = unsafe { slice::from_raw_parts(ptr, (end - at) / size_of::<u16>()) };
    parse_multi_sz_bounded(units)
}

/// Service names a service depends on; entries starting with `+` are load-order
/// groups and are dropped.
fn service_dependencies(entries: Vec<String>) -> Vec<Arc<str>> {
    entries
        .into_iter()
        .filter(|entry| !entry.starts_with('+'))
        .map(Arc::from)
        .collect()
}

/// The executable at the start of a service command line, before variable expansion.
/// Handles quoted paths, unquoted paths with spaces, and driver-style relative paths.
pub fn parse_image_path(command: &str) -> Option<String> {
    let command = command.trim();
    if command.is_empty() {
        return None;
    }
    let path = if let Some(rest) = command.strip_prefix('"') {
        rest.split('"').next()?.to_string()
    } else {
        let lower = command.to_ascii_lowercase();
        let end = [".exe", ".sys"]
            .iter()
            .filter_map(|ext| lower.find(ext).map(|at| at + ext.len()))
            .min()
            .unwrap_or_else(|| command.find(' ').unwrap_or(command.len()));
        command[..end].to_string()
    };
    let lower = path.to_ascii_lowercase();
    Some(if lower.starts_with("\\systemroot\\") {
        format!("%SystemRoot%{}", &path[11..])
    } else if lower.starts_with("\\??\\") {
        path[4..].to_string()
    } else if lower.starts_with("system32\\") {
        format!("%SystemRoot%\\{path}")
    } else {
        path
    })
}

fn expand_env(text: &str) -> String {
    let wide = to_wide(text);
    // SAFETY: A null destination reports the required size in units.
    let needed = unsafe { ExpandEnvironmentStringsW(wide.as_ptr(), null_mut(), 0) };
    if needed == 0 {
        return text.to_string();
    }
    let mut out = vec![0_u16; needed as usize];
    // SAFETY: The destination holds `needed` units.
    let written = unsafe { ExpandEnvironmentStringsW(wide.as_ptr(), out.as_mut_ptr(), needed) };
    if written == 0 || written > needed {
        return text.to_string();
    }
    String::from_utf16_lossy(&out[..(written as usize).saturating_sub(1)])
}

// ---------------------------------------------------------------------------
// Company name (is_microsoft).
// ---------------------------------------------------------------------------

fn company_cache() -> &'static Mutex<HashMap<String, bool>> {
    static CACHE: OnceLock<Mutex<HashMap<String, bool>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Whether `CompanyName` of the file is "Microsoft Corporation", cached by path.
fn is_microsoft_file(path: &str) -> bool {
    let key = path.to_ascii_lowercase();
    if let Some(&known) = company_cache()
        .lock()
        .ok()
        .and_then(|c| c.get(&key).copied())
        .as_ref()
    {
        return known;
    }
    let result = read_company(path).is_some_and(|company| company == "Microsoft Corporation");
    if let Ok(mut cache) = company_cache().lock() {
        cache.insert(key, result);
    }
    result
}

fn read_company(path: &str) -> Option<String> {
    let wide = to_wide(path);
    let mut dummy = 0;
    // SAFETY: The path is NUL-terminated and the output is writable.
    let size =
        unsafe { GetFileVersionInfoSizeExW(FILE_VER_GET_NEUTRAL, wide.as_ptr(), &mut dummy) };
    if size == 0 || size > 16 * 1024 * 1024 {
        return None;
    }
    let mut buffer = Buffer::new(size as usize);
    // SAFETY: The buffer holds at least `size` bytes.
    let ok = unsafe {
        GetFileVersionInfoExW(
            FILE_VER_GET_NEUTRAL,
            wide.as_ptr(),
            0,
            size,
            buffer.ptr().cast::<c_void>(),
        )
    };
    if ok == 0 {
        return None;
    }
    let mut translations = vec![(0x0409_u16, 0x04B0_u16)];
    let (mut value, mut length) = (null_mut::<c_void>(), 0_u32);
    let sub = to_wide("\\VarFileInfo\\Translation");
    // SAFETY: The buffer holds a version block; outputs point into it.
    if unsafe { VerQueryValueW(buffer.ptr().cast(), sub.as_ptr(), &mut value, &mut length) } != 0
        && !value.is_null()
        && length >= 4
    {
        // SAFETY: The translation table is `length / 4` pairs of u16 inside the buffer.
        let pairs = unsafe { slice::from_raw_parts(value.cast::<u16>(), (length / 2) as usize) };
        translations = pairs
            .as_chunks::<2>()
            .0
            .iter()
            .map(|p| (p[0], p[1]))
            .collect();
    }
    for (language, codepage) in translations {
        let sub = to_wide(&format!(
            "\\StringFileInfo\\{language:04x}{codepage:04x}\\CompanyName"
        ));
        let (mut value, mut length) = (null_mut::<c_void>(), 0_u32);
        // SAFETY: The buffer holds a version block; outputs point into it.
        if unsafe { VerQueryValueW(buffer.ptr().cast(), sub.as_ptr(), &mut value, &mut length) }
            != 0
            && !value.is_null()
            && let Some(text) = wide_ptr(value.cast())
        {
            return Some(text);
        }
    }
    None
}

/// The DLL a svchost-hosted service loads, expanded.
fn service_dll(name: &str) -> Option<String> {
    let key = to_wide(&format!(
        "SYSTEM\\CurrentControlSet\\Services\\{name}\\Parameters"
    ));
    let value = to_wide("ServiceDll");
    let mut size = 0_u32;
    let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ;
    // SAFETY: A null data pointer reports the size in bytes.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            value.as_ptr(),
            flags,
            null_mut(),
            null_mut(),
            &mut size,
        )
    };
    if status != 0 || size < 2 {
        return None;
    }
    let mut data = vec![0_u16; (size as usize).div_ceil(2)];
    // SAFETY: The data buffer holds `size` bytes.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            value.as_ptr(),
            flags,
            null_mut(),
            data.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if status != 0 {
        return None;
    }
    let end = data.iter().position(|&u| u == 0).unwrap_or(data.len());
    Some(String::from_utf16_lossy(&data[..end]))
}

// ---------------------------------------------------------------------------
// Listing.
// ---------------------------------------------------------------------------

struct Entry {
    name: String,
    display: String,
    status: SERVICE_STATUS_PROCESS,
}

fn enumerate(manager: &ScHandle, types: u32) -> Result<Vec<Entry>, ServiceError> {
    let mut entries = Vec::new();
    let mut resume = 0_u32;
    let mut buffer = Buffer::new(256 * 1024);
    loop {
        let (mut needed, mut count) = (0_u32, 0_u32);
        // SAFETY: The buffer is writable for `bytes()` and outputs are valid.
        let ok = unsafe {
            EnumServicesStatusExW(
                manager.0,
                SC_ENUM_PROCESS_INFO,
                types,
                SERVICE_STATE_ALL,
                buffer.ptr(),
                buffer.bytes(),
                &mut needed,
                &mut count,
                &mut resume,
                null(),
            )
        };
        // SAFETY: Reads the calling thread's last error.
        let error = if ok == 0 {
            unsafe { GetLastError() }
        } else {
            0
        };
        if ok != 0 || error == ERROR_MORE_DATA {
            // SAFETY: The call wrote `count` contiguous structures at the buffer start.
            let page = unsafe {
                slice::from_raw_parts(
                    buffer.0.as_ptr().cast::<ENUM_SERVICE_STATUS_PROCESSW>(),
                    count as usize,
                )
            };
            for item in page {
                entries.push(Entry {
                    name: wide_ptr(item.lpServiceName).unwrap_or_default(),
                    display: wide_ptr(item.lpDisplayName).unwrap_or_default(),
                    status: item.ServiceStatusProcess,
                });
            }
        }
        if ok != 0 {
            return Ok(entries);
        }
        if error == ERROR_MORE_DATA {
            // The page just read is already stored and `resume` continues after it. The
            // buffer stays at the 256 KiB the API allows, whatever `needed` says.
            if count == 0 {
                return Err(ServiceError::from_code(error));
            }
            continue;
        }
        return Err(ServiceError::from_code(error));
    }
}

/// Config fields read per service.
#[derive(Default)]
struct Config {
    start_raw: u32,
    binary: Option<String>,
    dependencies: Vec<String>,
    account: Option<String>,
}

fn query_config(service: &ScHandle) -> Option<Config> {
    let mut buffer = Buffer::new(1024);
    let mut needed = 0;
    for _ in 0..2 {
        // SAFETY: The buffer is writable for `bytes()`.
        let ok = unsafe {
            QueryServiceConfigW(service.0, buffer.ptr().cast(), buffer.bytes(), &mut needed)
        };
        if ok != 0 {
            // SAFETY: A successful call wrote a QUERY_SERVICE_CONFIGW at the buffer start.
            let config = unsafe { &*buffer.0.as_ptr().cast::<QUERY_SERVICE_CONFIGW>() };
            return Some(Config {
                start_raw: config.dwStartType,
                binary: wide_ptr(config.lpBinaryPathName),
                dependencies: multi_sz_in(config.lpDependencies, &buffer),
                account: wide_ptr(config.lpServiceStartName).filter(|a| !a.is_empty()),
            });
        }
        // SAFETY: Reads the calling thread's last error.
        if unsafe { GetLastError() } != ERROR_INSUFFICIENT_BUFFER {
            return None;
        }
        buffer = Buffer::new(needed as usize);
    }
    None
}

fn query_config2(service: &ScHandle, level: u32) -> Option<Buffer> {
    let mut buffer = Buffer::new(512);
    let mut needed = 0;
    for _ in 0..2 {
        // SAFETY: The buffer is writable for `bytes()`.
        let ok = unsafe {
            QueryServiceConfig2W(service.0, level, buffer.ptr(), buffer.bytes(), &mut needed)
        };
        if ok != 0 {
            return Some(buffer);
        }
        // SAFETY: Reads the calling thread's last error.
        if unsafe { GetLastError() } != ERROR_INSUFFICIENT_BUFFER {
            return None;
        }
        buffer = Buffer::new(needed as usize);
    }
    None
}

/// The description of one service (resolving `@dll,-id` indirect strings). It is not
/// part of [`list_services`] because resolving 300 of them costs about 55 ms.
pub fn service_description(name: &str) -> Option<Arc<str>> {
    let manager = ScHandle::manager(SC_MANAGER_CONNECT).ok()?;
    query_description(&manager.service(name, SERVICE_QUERY_CONFIG).ok()?)
}

fn query_description(service: &ScHandle) -> Option<Arc<str>> {
    let buffer = query_config2(service, SERVICE_CONFIG_DESCRIPTION)?;
    // SAFETY: A successful call wrote a SERVICE_DESCRIPTIONW at the buffer start.
    let description = unsafe { &*buffer.0.as_ptr().cast::<SERVICE_DESCRIPTIONW>() };
    let text = wide_ptr(description.lpDescription)?;
    let text = if text.starts_with('@') {
        resolve_indirect(&text).unwrap_or_default()
    } else {
        text
    };
    (!text.is_empty()).then(|| text.into())
}

fn resolve_indirect(source: &str) -> Option<String> {
    let wide = to_wide(source);
    let mut out = vec![0_u16; 1024];
    // SAFETY: The output buffer holds 1024 units.
    let result = unsafe { SHLoadIndirectString(wide.as_ptr(), out.as_mut_ptr(), 1024, null()) };
    (result >= 0).then(|| {
        let end = out.iter().position(|&u| u == 0).unwrap_or(out.len());
        String::from_utf16_lossy(&out[..end])
    })
}

fn query_delayed(service: &ScHandle) -> bool {
    query_config2(service, SERVICE_CONFIG_DELAYED_AUTO_START_INFO).is_some_and(|buffer| {
        // SAFETY: A successful call wrote a SERVICE_DELAYED_AUTO_START_INFO at the start.
        unsafe { &*buffer.0.as_ptr().cast::<SERVICE_DELAYED_AUTO_START_INFO>() }.fDelayedAutostart
            != 0
    })
}

fn query_has_trigger(service: &ScHandle) -> bool {
    query_config2(service, SERVICE_CONFIG_TRIGGER_INFO).is_some_and(|buffer| {
        // SAFETY: A successful call wrote a SERVICE_TRIGGER_INFO at the start.
        unsafe { &*buffer.0.as_ptr().cast::<SERVICE_TRIGGER_INFO>() }.cTriggers > 0
    })
}

fn describe(manager: &ScHandle, entry: Entry) -> ServiceInfo {
    let status = entry.status;
    let service_type = ServiceType::from_raw(status.dwServiceType);
    let mut info = ServiceInfo {
        display_name: if entry.display.is_empty() {
            entry.name.clone()
        } else {
            entry.display
        }
        .into(),
        state: ServiceState::from_raw(status.dwCurrentState),
        start_type: StartType::Disabled,
        trigger_start: false,
        pid: (status.dwProcessId != 0).then_some(status.dwProcessId),
        description: None,
        image: None,
        service_type,
        dependencies: Vec::new(),
        dependents: Vec::new(),
        account: None,
        is_microsoft: false,
        name: entry.name.as_str().into(),
    };
    let Ok(service) = manager.service(&entry.name, SERVICE_QUERY_CONFIG) else {
        return info;
    };
    if let Some(config) = query_config(&service) {
        let delayed = config.start_raw == SERVICE_AUTO_START && query_delayed(&service);
        info.start_type = StartType::from_raw(config.start_raw, delayed);
        info.dependencies = service_dependencies(config.dependencies);
        info.account = config.account.map(Into::into);
        if let Some(path) = config.binary.as_deref().and_then(parse_image_path) {
            let path = expand_env(&path);
            let hosted = std::path::Path::new(&path)
                .file_name()
                .is_some_and(|f| f.eq_ignore_ascii_case("svchost.exe"));
            let target = if hosted {
                service_dll(&entry.name).map(|dll| expand_env(&dll))
            } else {
                None
            };
            info.is_microsoft = is_microsoft_file(target.as_deref().unwrap_or(&path));
            info.image = Some(PathBuf::from(path));
        }
    }
    info.trigger_start = query_has_trigger(&service);
    info
}

fn list(types: u32) -> Result<Vec<ServiceInfo>, ServiceError> {
    let manager = ScHandle::manager(SC_MANAGER_CONNECT | SC_MANAGER_ENUMERATE_SERVICE)?;
    let mut services: Vec<ServiceInfo> = enumerate(&manager, types)?
        .into_iter()
        .map(|entry| describe(&manager, entry))
        .collect();
    fill_dependents(&mut services);
    services.sort_by_cached_key(|service| service.name.to_lowercase());
    Ok(services)
}

/// Fills `dependents` as the inverse of `dependencies` (names compare case-insensitively).
fn fill_dependents(services: &mut [ServiceInfo]) {
    let mut inverse: HashMap<String, Vec<Arc<str>>> = HashMap::new();
    for service in services.iter() {
        for dependency in &service.dependencies {
            inverse
                .entry(dependency.to_lowercase())
                .or_default()
                .push(service.name.clone());
        }
    }
    for service in services.iter_mut() {
        if let Some(mut dependents) = inverse.remove(&service.name.to_lowercase()) {
            dependents.sort();
            service.dependents = dependents;
        }
    }
}

/// All Win32 services with their configuration, sorted by name. Per-service
/// configuration is read in the same call; see the module notes for the cost.
pub fn list_services() -> Result<Vec<ServiceInfo>, ServiceError> {
    list(SERVICE_WIN32 | SERVICE_USER_SERVICE)
}

/// Like [`list_services`] but also lists kernel and file-system drivers.
pub fn list_services_and_drivers() -> Result<Vec<ServiceInfo>, ServiceError> {
    list(SERVICE_WIN32 | SERVICE_USER_SERVICE | SERVICE_DRIVER)
}

// ---------------------------------------------------------------------------
// Waiting for state transitions.
// ---------------------------------------------------------------------------

/// What the wait loop needs from a service.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Status {
    state: ServiceState,
    wait_hint: Duration,
    exit_code: u32,
}

/// Source of status, time and sleeping, so the loop can run against a fake.
trait Waiter {
    fn status(&mut self) -> Result<Status, ServiceError>;
    fn sleep(&mut self, duration: Duration);
    fn elapsed(&self) -> Duration;
}

/// Polls until `target` is reached. Sleeps the wait hint clamped to 250 ms..2 s (never
/// past the deadline). A service that falls to `Stopped` while a different state is
/// wanted has failed.
fn wait_for(
    waiter: &mut impl Waiter,
    target: ServiceState,
    timeout: Duration,
) -> Result<(), ServiceError> {
    loop {
        let status = waiter.status()?;
        if status.state == target {
            return Ok(());
        }
        if status.state == ServiceState::Stopped && target != ServiceState::Stopped {
            let code = status.exit_code;
            return Err(ServiceError::new(
                ServiceErrorKind::Failed,
                code,
                "the service stopped unexpectedly",
            ));
        }
        let elapsed = waiter.elapsed();
        if elapsed >= timeout {
            return Err(ServiceError::new(
                ServiceErrorKind::Timeout,
                0,
                "the service did not change state in time",
            ));
        }
        let interval = status
            .wait_hint
            .clamp(Duration::from_millis(250), Duration::from_secs(2));
        waiter.sleep(interval.min(timeout - elapsed));
    }
}

struct RealWaiter<'a> {
    service: &'a ScHandle,
    started: Instant,
}

impl Waiter for RealWaiter<'_> {
    fn status(&mut self) -> Result<Status, ServiceError> {
        let mut status = SERVICE_STATUS_PROCESS::default();
        let mut needed = 0;
        // SAFETY: The buffer is a SERVICE_STATUS_PROCESS of the stated size.
        let ok = unsafe {
            QueryServiceStatusEx(
                self.service.0,
                SC_STATUS_PROCESS_INFO,
                (&mut status as *mut SERVICE_STATUS_PROCESS).cast(),
                size_of::<SERVICE_STATUS_PROCESS>() as u32,
                &mut needed,
            )
        };
        if ok == 0 {
            return Err(ServiceError::last());
        }
        Ok(Status {
            state: ServiceState::from_raw(status.dwCurrentState),
            wait_hint: Duration::from_millis(u64::from(status.dwWaitHint)),
            exit_code: status.dwWin32ExitCode,
        })
    }

    fn sleep(&mut self, duration: Duration) {
        std::thread::sleep(duration);
    }

    fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }
}

fn wait_on(
    service: &ScHandle,
    target: ServiceState,
    timeout: Duration,
) -> Result<(), ServiceError> {
    wait_for(
        &mut RealWaiter {
            service,
            started: Instant::now(),
        },
        target,
        timeout,
    )
}

// ---------------------------------------------------------------------------
// Control.
// ---------------------------------------------------------------------------

/// Starts the (already open) service and waits until it runs.
fn start_open(service: &ScHandle, timeout: Duration) -> Result<(), ServiceError> {
    // SAFETY: The handle permits starting; no arguments are passed.
    if unsafe { StartServiceW(service.0, 0, null()) } == 0 {
        let error = ServiceError::last();
        if error.code != ERROR_SERVICE_ALREADY_RUNNING {
            return Err(error);
        }
    }
    wait_on(service, ServiceState::Running, timeout)
}

/// Starts the service and waits (up to [`DEFAULT_TIMEOUT`]) until it runs. Starting a
/// running service succeeds.
pub fn start(name: &str) -> Result<(), ServiceError> {
    let manager = ScHandle::manager(SC_MANAGER_CONNECT)?;
    let service = manager.service(name, SERVICE_START | SERVICE_QUERY_STATUS)?;
    start_open(&service, DEFAULT_TIMEOUT)
}

/// Names of the active (running, starting, stopping or paused) services that depend on
/// this one, in the order they must be stopped.
fn active_dependents(service: &ScHandle) -> Result<Vec<String>, ServiceError> {
    let mut buffer = Buffer::new(4096);
    let (mut needed, mut count) = (0_u32, 0_u32);
    for _ in 0..2 {
        // SAFETY: The buffer is writable for `bytes()`.
        let ok = unsafe {
            EnumDependentServicesW(
                service.0,
                SERVICE_ACTIVE,
                buffer.ptr().cast(),
                buffer.bytes(),
                &mut needed,
                &mut count,
            )
        };
        if ok != 0 {
            // SAFETY: The call wrote `count` structures at the buffer start.
            let items = unsafe {
                slice::from_raw_parts(
                    buffer.0.as_ptr().cast::<ENUM_SERVICE_STATUSW>(),
                    count as usize,
                )
            };
            return Ok(items
                .iter()
                .filter_map(|item| wide_ptr(item.lpServiceName))
                .collect());
        }
        let error = ServiceError::last();
        if error.code != ERROR_MORE_DATA {
            return Err(error);
        }
        buffer = Buffer::new(needed as usize);
    }
    Err(ServiceError::new(
        ServiceErrorKind::Other,
        0,
        "dependents changed while listing",
    ))
}

fn stop_one(service: &ScHandle, timeout: Duration) -> Result<(), ServiceError> {
    let mut status = SERVICE_STATUS::default();
    // SAFETY: The handle permits stopping and the output is writable.
    if unsafe { ControlService(service.0, SERVICE_CONTROL_STOP, &mut status) } == 0 {
        let error = ServiceError::last();
        return match error.code {
            ERROR_SERVICE_NOT_ACTIVE => Ok(()),
            windows_sys::Win32::Foundation::ERROR_INVALID_SERVICE_CONTROL => {
                Err(ServiceError::new(
                    ServiceErrorKind::NotSupported,
                    error.code,
                    "the service cannot be stopped",
                ))
            }
            _ => Err(error),
        };
    }
    wait_on(service, ServiceState::Stopped, timeout)
}

/// Everything one action on a service needs from its single handle.
const CONTROL_ACCESS: u32 =
    SERVICE_STOP | SERVICE_START | SERVICE_QUERY_STATUS | SERVICE_ENUMERATE_DEPENDENTS;

/// The error of a stop whose live dependents are not the ones the user confirmed.
pub const DEPENDENTS_CHANGED_MESSAGE: &str = "Dependent services changed; try again";

/// Whether two lists of service names hold the same services (names are case-insensitive,
/// order does not matter).
fn same_services(live: &[String], confirmed: &[String]) -> bool {
    let normalize = |names: &[String]| {
        let mut names: Vec<String> = names.iter().map(|name| name.to_lowercase()).collect();
        names.sort();
        names.dedup();
        names
    };
    normalize(live) == normalize(confirmed)
}

/// Checks the live dependents against the confirmed ones and stops them, then the service,
/// all through the handles already open. Returns the stopped dependents (stop order) with
/// their handles, ready to be started again.
fn stop_open(
    manager: &ScHandle,
    service: &ScHandle,
    confirmed: &[String],
    timeout: Duration,
) -> Result<Vec<(String, ScHandle)>, ServiceError> {
    let dependents = active_dependents(service)?;
    if !same_services(&dependents, confirmed) {
        return Err(if confirmed.is_empty() {
            ServiceError::new(
                ServiceErrorKind::DependentsRunning,
                0,
                format!("running dependents: {}", dependents.join(", ")),
            )
        } else {
            ServiceError::new(ServiceErrorKind::Other, 0, DEPENDENTS_CHANGED_MESSAGE)
        });
    }
    let mut stopped = Vec::with_capacity(dependents.len());
    for dependent in dependents {
        let handle = manager.service(&dependent, CONTROL_ACCESS)?;
        stop_one(&handle, timeout)?;
        stopped.push((dependent, handle));
    }
    stop_one(service, timeout)?;
    Ok(stopped)
}

/// Stops the service and waits (up to [`DEFAULT_TIMEOUT`]). Fails with
/// [`ServiceErrorKind::DependentsRunning`] (names in `reason`) when active services
/// depend on it; stopping a stopped service succeeds.
pub fn stop(name: &str) -> Result<(), ServiceError> {
    let manager = ScHandle::manager(SC_MANAGER_CONNECT)?;
    let service = manager.service(name, CONTROL_ACCESS)?;
    stop_open(&manager, &service, &[], DEFAULT_TIMEOUT).map(|_| ())
}

/// Stops the active dependents first, then the service itself. `confirmed` holds the names
/// of the dependents the user agreed to stop; when the live set differs, nothing is stopped
/// and the error says [`DEPENDENTS_CHANGED_MESSAGE`].
pub fn stop_with_dependents(name: &str, confirmed: &[String]) -> Result<(), ServiceError> {
    let manager = ScHandle::manager(SC_MANAGER_CONNECT)?;
    let service = manager.service(name, CONTROL_ACCESS)?;
    stop_open(&manager, &service, confirmed, DEFAULT_TIMEOUT).map(|_| ())
}

/// What a restart could not bring back.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RestartReport {
    /// Dependents that were stopped for the restart and could not be started again.
    pub not_restarted: Vec<String>,
}

/// Stops the service with its active dependents (which must be the `confirmed` ones),
/// starts it again, then starts the dependents that were stopped. The whole action uses
/// one handle per service, opened before anything is stopped. `timeout` bounds each state
/// transition; dependents that fail to start are listed in the report.
pub fn restart(
    name: &str,
    timeout: Duration,
    confirmed: &[String],
) -> Result<RestartReport, ServiceError> {
    let manager = ScHandle::manager(SC_MANAGER_CONNECT)?;
    let service = manager.service(name, CONTROL_ACCESS)?;
    let stopped = stop_open(&manager, &service, confirmed, timeout)?;
    start_open(&service, timeout)?;
    let mut report = RestartReport::default();
    // Dependents come back in reverse of the order they were stopped.
    for (dependent, handle) in stopped.iter().rev() {
        if start_open(handle, timeout).is_err() {
            report.not_restarted.push(dependent.clone());
        }
    }
    report.not_restarted.reverse();
    Ok(report)
}

/// Changes how the service starts. Boot and System apply to drivers only and are
/// refused for Win32 services.
pub fn set_start_type(name: &str, start: StartType) -> Result<(), ServiceError> {
    let (raw, delayed) = match start {
        StartType::Auto => (SERVICE_AUTO_START, false),
        StartType::AutoDelayed => (SERVICE_AUTO_START, true),
        StartType::Manual => (SERVICE_DEMAND_START, false),
        StartType::Disabled => (SERVICE_DISABLED, false),
        StartType::Boot | StartType::System => {
            return Err(ServiceError::new(
                ServiceErrorKind::NotSupported,
                0,
                "boot and system start apply to drivers only",
            ));
        }
    };
    let manager = ScHandle::manager(SC_MANAGER_CONNECT)?;
    let service = manager.service(name, SERVICE_CHANGE_CONFIG | SERVICE_QUERY_CONFIG)?;
    let set_delayed = |on: bool| {
        let info = SERVICE_DELAYED_AUTO_START_INFO {
            fDelayedAutostart: i32::from(on),
        };
        // SAFETY: The handle permits changes and the structure matches the level.
        unsafe {
            ChangeServiceConfig2W(
                service.0,
                SERVICE_CONFIG_DELAYED_AUTO_START_INFO,
                (&info as *const SERVICE_DELAYED_AUTO_START_INFO).cast(),
            )
        }
    };
    // The delayed flag is only valid while the service is automatic: clear it before
    // leaving automatic start, set it after entering.
    if !delayed && raw != SERVICE_AUTO_START {
        set_delayed(false);
    }
    // SAFETY: SERVICE_NO_CHANGE and null leave every other field untouched.
    let ok = unsafe {
        ChangeServiceConfigW(
            service.0,
            SERVICE_NO_CHANGE,
            raw,
            SERVICE_NO_CHANGE,
            null(),
            null(),
            null_mut(),
            null(),
            null(),
            null(),
            null(),
        )
    };
    if ok == 0 {
        return Err(ServiceError::last());
    }
    if raw == SERVICE_AUTO_START && set_delayed(delayed) == 0 && delayed {
        return Err(ServiceError::last());
    }
    Ok(())
}

/// Services that are already stopped are not reported by name here; helper for the UI
/// to find running dependents of a service in an existing list.
pub fn running_dependents<'a>(services: &'a [ServiceInfo], name: &str) -> Vec<&'a ServiceInfo> {
    let by_name: HashMap<String, &ServiceInfo> = services
        .iter()
        .map(|service| (service.name.to_lowercase(), service))
        .collect();
    let mut seen = HashSet::new();
    let mut queue = vec![name.to_lowercase()];
    let mut result = Vec::new();
    while let Some(current) = queue.pop() {
        let Some(service) = by_name.get(&current) else {
            continue;
        };
        for dependent in &service.dependents {
            let key = dependent.to_lowercase();
            if seen.insert(key.clone())
                && let Some(found) = by_name.get(&key)
                && found.state != ServiceState::Stopped
            {
                result.push(*found);
                queue.push(key);
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide(entries: &[&str]) -> Vec<u16> {
        let mut units = Vec::new();
        for entry in entries {
            units.extend(entry.encode_utf16());
            units.push(0);
        }
        units.push(0);
        units
    }

    #[test]
    fn multi_sz_splits_and_stops_at_the_terminator() {
        assert_eq!(
            parse_multi_sz(&wide(&["RPCSS", "+Group", "Tcpip"])),
            ["RPCSS", "+Group", "Tcpip"]
        );
        assert!(parse_multi_sz(&[0, 0]).is_empty());
        assert!(parse_multi_sz(&[]).is_empty());
    }

    #[test]
    fn bounded_multi_sz_stops_at_the_first_empty_string_or_the_end() {
        // An empty field is a single NUL; the unit after it is not read.
        assert!(parse_multi_sz_bounded(&[0]).is_empty());
        assert!(parse_multi_sz_bounded(&[0, 0x41, 0]).is_empty());
        assert!(parse_multi_sz_bounded(&[]).is_empty());
        assert_eq!(parse_multi_sz_bounded(&wide(&["A", "Bc"])), ["A", "Bc"]);
        // No terminator inside the buffer: the unterminated tail is dropped.
        assert_eq!(parse_multi_sz_bounded(&[0x41, 0, 0x42, 0x43]), ["A"]);
    }

    #[test]
    fn a_dependency_pointer_outside_the_buffer_yields_nothing() {
        let buffer = Buffer::new(64);
        let other = [0x41_u16, 0];
        assert!(multi_sz_in(other.as_ptr(), &buffer).is_empty());
        assert!(multi_sz_in(std::ptr::null(), &buffer).is_empty());
    }

    #[test]
    fn dependent_sets_compare_by_name_without_order_or_case() {
        let set = |names: &[&str]| names.iter().map(ToString::to_string).collect::<Vec<_>>();
        assert!(same_services(&set(&["A", "b"]), &set(&["B", "a"])));
        assert!(same_services(&[], &[]));
        assert!(!same_services(&set(&["A"]), &[]));
        assert!(!same_services(&set(&["A"]), &set(&["A", "B"])));
        assert!(!same_services(&set(&["A", "C"]), &set(&["A", "B"])));
    }

    #[test]
    fn dependencies_drop_groups() {
        let deps = service_dependencies(vec!["RPCSS".into(), "+NetworkProvider".into()]);
        assert_eq!(deps.len(), 1);
        assert_eq!(&*deps[0], "RPCSS");
    }

    #[test]
    fn start_type_mapping() {
        assert_eq!(StartType::from_raw(0, false), StartType::Boot);
        assert_eq!(StartType::from_raw(1, false), StartType::System);
        assert_eq!(StartType::from_raw(2, false), StartType::Auto);
        assert_eq!(StartType::from_raw(2, true), StartType::AutoDelayed);
        assert_eq!(StartType::from_raw(3, true), StartType::Manual);
        assert_eq!(StartType::from_raw(4, false), StartType::Disabled);
    }

    #[test]
    fn type_and_state_mapping() {
        assert_eq!(ServiceType::from_raw(0x10), ServiceType::Own);
        assert_eq!(ServiceType::from_raw(0x120), ServiceType::Shared);
        assert_eq!(ServiceType::from_raw(0x50), ServiceType::User);
        assert_eq!(ServiceType::from_raw(0x60), ServiceType::User);
        assert_eq!(ServiceType::from_raw(0x01), ServiceType::Driver);
        assert_eq!(ServiceState::from_raw(4), ServiceState::Running);
        assert!(ServiceState::from_raw(3).is_pending());
    }

    #[test]
    fn image_paths() {
        assert_eq!(
            parse_image_path(r#""C:\Program Files\X\x.exe" -flag"#).as_deref(),
            Some(r"C:\Program Files\X\x.exe")
        );
        assert_eq!(
            parse_image_path(r"C:\Program Files\X\x.exe -flag").as_deref(),
            Some(r"C:\Program Files\X\x.exe")
        );
        assert_eq!(
            parse_image_path(r"%SystemRoot%\system32\svchost.exe -k netsvcs -p").as_deref(),
            Some(r"%SystemRoot%\system32\svchost.exe")
        );
        assert_eq!(
            parse_image_path(r"\SystemRoot\System32\drivers\a.sys").as_deref(),
            Some(r"%SystemRoot%\System32\drivers\a.sys")
        );
        assert_eq!(
            parse_image_path(r"System32\drivers\a.sys").as_deref(),
            Some(r"%SystemRoot%\System32\drivers\a.sys")
        );
        assert_eq!(parse_image_path("  "), None);
    }

    fn service(name: &str, deps: &[&str], state: ServiceState) -> ServiceInfo {
        ServiceInfo {
            name: name.into(),
            display_name: name.into(),
            description: None,
            state,
            start_type: StartType::Manual,
            trigger_start: false,
            pid: None,
            image: None,
            service_type: ServiceType::Own,
            dependencies: deps.iter().map(|d| Arc::from(*d)).collect(),
            dependents: Vec::new(),
            account: None,
            is_microsoft: false,
        }
    }

    #[test]
    fn dependents_are_the_inverse_of_dependencies() {
        let mut list = vec![
            service("A", &[], ServiceState::Running),
            service("B", &["a"], ServiceState::Running),
            service("C", &["B"], ServiceState::Stopped),
            service("D", &["A"], ServiceState::Stopped),
        ];
        fill_dependents(&mut list);
        assert_eq!(
            list[0].dependents.iter().map(|d| &**d).collect::<Vec<_>>(),
            ["B", "D"]
        );
        let running = running_dependents(&list, "A");
        assert_eq!(running.iter().map(|s| &*s.name).collect::<Vec<_>>(), ["B"]);
    }

    /// A scripted service: each poll pops the next state; sleeping advances the clock.
    struct Fake {
        script: Vec<(ServiceState, u64)>,
        polls: usize,
        clock: Duration,
        sleeps: Vec<Duration>,
    }

    impl Fake {
        fn new(script: &[(ServiceState, u64)]) -> Self {
            Self {
                script: script.to_vec(),
                polls: 0,
                clock: Duration::ZERO,
                sleeps: Vec::new(),
            }
        }
    }

    impl Waiter for Fake {
        fn status(&mut self) -> Result<Status, ServiceError> {
            let (state, hint_ms) = self.script[self.polls.min(self.script.len() - 1)];
            self.polls += 1;
            Ok(Status {
                state,
                wait_hint: Duration::from_millis(hint_ms),
                exit_code: 1066,
            })
        }

        fn sleep(&mut self, duration: Duration) {
            self.clock += duration;
            self.sleeps.push(duration);
        }

        fn elapsed(&self) -> Duration {
            self.clock
        }
    }

    #[test]
    fn wait_succeeds_when_the_target_is_reached() {
        use ServiceState::*;
        let mut fake = Fake::new(&[(StopPending, 10), (StopPending, 5000), (Stopped, 0)]);
        assert_eq!(
            wait_for(&mut fake, Stopped, Duration::from_secs(30)),
            Ok(())
        );
        // Hints are clamped to 250 ms..2 s.
        assert_eq!(
            fake.sleeps,
            [Duration::from_millis(250), Duration::from_secs(2)]
        );
    }

    #[test]
    fn wait_times_out_without_oversleeping() {
        use ServiceState::*;
        let mut fake = Fake::new(&[(StartPending, 1000)]);
        let error = wait_for(&mut fake, Running, Duration::from_millis(2500)).unwrap_err();
        assert_eq!(error.kind, ServiceErrorKind::Timeout);
        assert_eq!(fake.clock, Duration::from_millis(2500));
        assert_eq!(fake.sleeps.last(), Some(&Duration::from_millis(500)));
    }

    #[test]
    fn wait_reports_a_service_that_stops_while_starting() {
        use ServiceState::*;
        let mut fake = Fake::new(&[(StartPending, 100), (Stopped, 0)]);
        let error = wait_for(&mut fake, Running, Duration::from_secs(30)).unwrap_err();
        assert_eq!(error.kind, ServiceErrorKind::Failed);
        assert_eq!(error.code, 1066);
    }

    #[test]
    fn already_in_the_target_state_does_not_sleep() {
        let mut fake = Fake::new(&[(ServiceState::Running, 0)]);
        assert_eq!(
            wait_for(&mut fake, ServiceState::Running, Duration::ZERO),
            Ok(())
        );
        assert!(fake.sleeps.is_empty());
    }

    #[test]
    fn boot_start_is_refused_without_touching_the_system() {
        let error = set_start_type("anything", StartType::Boot).unwrap_err();
        assert_eq!(error.kind, ServiceErrorKind::NotSupported);
    }

    #[test]
    fn live_list_finds_event_log_running() {
        let started = Instant::now();
        let services = list_services().expect("list services");
        eprintln!(
            "list_services: {} services in {:?}",
            services.len(),
            started.elapsed()
        );
        let event_log = services
            .iter()
            .find(|s| &*s.name == "EventLog")
            .expect("EventLog exists");
        assert_eq!(event_log.state, ServiceState::Running);
        assert!(event_log.pid.is_some());
        assert!(event_log.image.is_some());
        assert!(event_log.is_microsoft);
        assert!(!event_log.display_name.is_empty());
        assert!(service_description("EventLog").is_some());
        let rpcss = services
            .iter()
            .find(|s| &*s.name == "RpcSs")
            .expect("RpcSs");
        assert!(
            rpcss.dependents.iter().any(|d| &**d == "EventLog") || !rpcss.dependents.is_empty()
        );
        let started = Instant::now();
        let with_drivers = list_services_and_drivers().expect("list drivers");
        eprintln!(
            "list_services_and_drivers: {} in {:?}",
            with_drivers.len(),
            started.elapsed()
        );
        assert!(
            with_drivers
                .iter()
                .any(|s| s.service_type == ServiceType::Driver)
        );
    }
}
