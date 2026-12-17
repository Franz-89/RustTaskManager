//! Per-user-session single-instance coordination.
//!
//! Uses a named mutex (`Local\RustTaskManager.<user SID>`) so only one UI instance runs
//! per user session. While the mutex is held by another process a launch never starts a
//! second window: it waits for the owner's window, verifies that it belongs to an
//! rtm.exe of the same user and session (any copy of the exe qualifies), forwards
//! `--select <pid>:<create_time>` and any requested tab via `WM_COPYDATA` (naming a sender
//! window), calls `AllowSetForegroundWindow`, posts the registered activate message, and
//! exits before creating any window. A window that cannot be verified, or an owner that
//! never shows a window, makes the launch exit silently instead of starting a duplicate.
//! The only way to become the primary instance is to create the mutex. The mutex has an
//! explicit descriptor so an unelevated launch can reach an elevated instance, which lets
//! the forwarded messages through UIPI.

use super::{
    args::{LaunchArgs, RequestedTab},
    ifeo::normalize_exe_path,
};
use crate::strings::wide;
use rtm_core::model::ProcessKey;
use std::{
    mem::size_of,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    sync::OnceLock,
    thread,
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::{
            CloseHandle, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND,
            LPARAM, LRESULT, LocalFree, WPARAM,
        },
        Security::{
            Authorization::{
                ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
                SDDL_REVISION_1,
            },
            GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
        },
        System::{
            DataExchange::COPYDATASTRUCT,
            LibraryLoader::GetModuleHandleW,
            RemoteDesktop::ProcessIdToSessionId,
            Threading::{
                CreateMutexW, GetCurrentProcess, GetCurrentProcessId, OpenProcess,
                OpenProcessToken, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
                PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW, WaitForSingleObject,
            },
        },
        UI::WindowsAndMessaging::{
            AllowSetForegroundWindow, ChangeWindowMessageFilterEx, CreateWindowExW, DestroyWindow,
            EnumWindows, GetClassNameW, GetWindowThreadProcessId, HWND_MESSAGE, IsWindow,
            MSGFLT_ALLOW, PostMessageW, RegisterWindowMessageW, SMTO_ABORTIFHUNG, SMTO_NORMAL,
            SendMessageTimeoutW, WM_COPYDATA,
        },
    },
    core::PCWSTR,
    w,
};

const MUTEX_PREFIX: &str = "Local\\RustTaskManager";
const WINDOW_CLASS: &str = "RustTaskManagerWindow";
const SCOPE_VARIABLE: &str = "RTM_INSTANCE_SCOPE";
const ACTIVATE_MESSAGE_NAME: PCWSTR = w!("RustTaskManager.Activate");
const COPYDATA_SELECT_PROCESS: usize = 0x5254_4D03;
const COPYDATA_REQUESTED_TAB: usize = 0x5254_4D02;
/// Asks the running instance to exit for good, because an update replaces its exe.
const COPYDATA_QUIT_FOR_UPDATE: usize = 0x5254_4D04;
const SELECT_PAYLOAD_LEN: usize = 12;
const TAB_PAYLOAD_LEN: usize = 1;
const QUIT_PAYLOAD_LEN: usize = 0;
/// The reply to [`COPYDATA_QUIT_FOR_UPDATE`] of an instance hidden in the notification area.
const REPLY_WAS_IN_TRAY: LRESULT = 1;
/// The reply of an instance whose window was showing.
const REPLY_WAS_VISIBLE: LRESULT = 2;
/// How long a launch waits for an instance it asked to quit to exit.
const PEER_EXIT_TIMEOUT_MS: u32 = 5_000;
const FORWARD_TIMEOUT_MS: u32 = 2_000;
const POLL_DELAY: Duration = Duration::from_millis(40);
/// How long a launch waits for the mutex owner to show its window. A cold start under
/// load takes over a second; a launch must not give up and start a duplicate meanwhile.
const OWNER_TIMEOUT: Duration = Duration::from_secs(20);
/// How long an unverifiable window may be a process that is just starting or exiting.
const UNVERIFIED_GRACE: Duration = Duration::from_millis(1_500);
/// How long an elevated restart waits for the instance it replaces to release the mutex
/// before it falls back to activating that instance.
const HANDOFF_WAIT: Duration = Duration::from_secs(10);
/// Retries of a forwarded message that UIPI refused while the primary is still starting.
const FORWARD_ATTEMPTS: usize = 25;
const IMAGE_FILE_NAME: &str = "rtm.exe";

/// Holds the named single-instance mutex open for the lifetime of the primary instance.
pub struct InstanceGuard {
    mutex: HANDLE,
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        if !self.mutex.is_null() {
            // SAFETY: `self.mutex` is a valid kernel handle owned exclusively by this guard.
            unsafe { CloseHandle(self.mutex) };
        }
    }
}

/// Outcome of attempting to become the primary UI instance for the current user session.
pub enum AcquireResult {
    /// This process owns the single-instance mutex and should create its main window.
    Primary(InstanceGuard),
    /// Another instance is already running; activation/arguments were forwarded to it.
    Forwarded,
    /// Another instance owns the mutex but cannot be reached or verified; this launch must
    /// exit without a window rather than start a duplicate.
    Refused,
}

/// Message decoded from `WM_COPYDATA` sent by a second launch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyDataEvent {
    SelectProcess(ProcessKey),
    RequestedTab(RequestedTab),
    /// Exit for good (the path of "Exit" in the notification area menu): an update is about
    /// to start the new exe.
    QuitForUpdate,
}

/// Where the instance asked to quit for an update was, so that the new one starts the same way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerQuit {
    WasInTray,
    WasVisible,
}

/// What the instance answers to [`CopyDataEvent::QuitForUpdate`] before it exits.
pub fn quit_reply(hidden_in_tray: bool) -> LRESULT {
    if hidden_in_tray {
        REPLY_WAS_IN_TRAY
    } else {
        REPLY_WAS_VISIBLE
    }
}

/// Maps the reply to [`CopyDataEvent::QuitForUpdate`]; 0 (a rejected or undecodable
/// message, or an old version that does not know the tag) means the peer did not agree.
fn peer_quit_from_reply(reply: LRESULT) -> Option<PeerQuit> {
    match reply {
        REPLY_WAS_IN_TRAY => Some(PeerQuit::WasInTray),
        REPLY_WAS_VISIBLE => Some(PeerQuit::WasVisible),
        _ => None,
    }
}

/// What `WM_COPYDATA` answers: 0 for a message that was rejected or could not be decoded
/// (`event` is `None`), the quit reply for [`CopyDataEvent::QuitForUpdate`], 1 otherwise.
pub fn copy_data_reply(event: Option<CopyDataEvent>, hidden_in_tray: bool) -> LRESULT {
    match event {
        None => 0,
        Some(CopyDataEvent::QuitForUpdate) => quit_reply(hidden_in_tray),
        Some(_) => 1,
    }
}

/// Returns the system-wide registered message ID used to activate the existing instance.
pub fn activate_message() -> u32 {
    // SAFETY: ACTIVATE_MESSAGE_NAME is a static NUL-terminated UTF-16 string.
    unsafe { RegisterWindowMessageW(ACTIVATE_MESSAGE_NAME) }
}

/// Formats the per-user named mutex string (`Local\RustTaskManager.<user SID>`).
pub fn format_mutex_name(sid: Option<&str>) -> String {
    match sid.map(str::trim).filter(|s| !s.is_empty()) {
        Some(sid) => format!("{MUTEX_PREFIX}.{sid}"),
        None => MUTEX_PREFIX.to_owned(),
    }
}

/// The window class of the main window (NUL-terminated, valid for the whole process).
pub fn window_class() -> PCWSTR {
    static CLASS: OnceLock<Vec<u16>> = OnceLock::new();
    CLASS
        .get_or_init(|| {
            let scope = std::env::var(SCOPE_VARIABLE).ok();
            wide(&apply_scope(WINDOW_CLASS.to_owned(), scope.as_deref()))
        })
        .as_ptr()
}

/// Appends the optional `RTM_INSTANCE_SCOPE` value to the mutex name and the window class,
/// so automated tests can run their own instances without touching (or being forwarded
/// to) the instance the user is running. Only
/// ASCII letters, digits, `-` and `_` count; anything else leaves the name unchanged.
pub fn apply_scope(name: String, scope: Option<&str>) -> String {
    match scope.map(str::trim).filter(|scope| {
        !scope.is_empty()
            && scope
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    }) {
        Some(scope) => format!("{name}.{scope}"),
        None => name,
    }
}

/// Frees a `LocalAlloc`ed security descriptor on drop.
struct LocalDescriptor(*mut core::ffi::c_void);

impl Drop for LocalDescriptor {
    fn drop(&mut self) {
        // SAFETY: The descriptor was allocated by ConvertStringSecurityDescriptor...
        unsafe { LocalFree(self.0) };
    }
}

/// SDDL granting the user and SYSTEM full access to the mutex. Without it an
/// elevated instance's mutex would only be reachable by elevated processes, and an
/// unelevated launch could neither detect nor reach the running instance.
fn mutex_sddl(sid: &str) -> String {
    format!("D:(A;;GA;;;{sid})(A;;GA;;;SY)")
}

/// What the window search found while the mutex is held by another process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Probe {
    /// No window of our class exists (yet).
    Missing,
    /// A window of our class exists but none belongs to a verifiable peer.
    Unverified,
    /// A window of a genuine peer exists.
    Genuine,
}

/// What a launch does next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    /// The mutex is free: become the primary instance.
    Start,
    /// Hand the launch over to the verified instance and exit.
    Forward,
    /// Look again shortly.
    Wait,
    /// Exit without a window.
    Refuse,
}

/// The single-instance decision. Starting is only ever allowed when the mutex is not
/// held by another process; every other path forwards, waits or exits, so a failed
/// verification can never produce a second window. `replacing` is an elevated restart:
/// it waits for the instance it replaces to exit instead of activating it.
fn next_step(mutex_held: bool, probe: Probe, replacing: bool, elapsed: Duration) -> Step {
    if !mutex_held {
        return Step::Start;
    }
    let handing_over = replacing && elapsed < HANDOFF_WAIT;
    match probe {
        Probe::Genuine if !handing_over => Step::Forward,
        Probe::Unverified if elapsed >= UNVERIFIED_GRACE => Step::Refuse,
        _ if elapsed >= OWNER_TIMEOUT => Step::Refuse,
        _ => Step::Wait,
    }
}

/// Acquires the per-user-session single-instance mutex or forwards launch data to the
/// already-running instance. A launch only starts a window when it created the mutex.
pub fn acquire(class_name: PCWSTR, args: &LaunchArgs) -> AcquireResult {
    let sid = current_user_sid();
    let scope = std::env::var(SCOPE_VARIABLE).ok();
    let name = wide(&apply_scope(
        format_mutex_name(sid.as_deref()),
        scope.as_deref(),
    ));
    let sddl = sid.as_deref().map(|sid| wide(&mutex_sddl(sid)));
    let mut descriptor = null_mut();
    if let Some(sddl) = &sddl {
        // SAFETY: The SDDL string is terminated and the output receives a LocalAlloc block.
        let converted = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            )
        };
        if converted == 0 {
            descriptor = null_mut();
        }
    }
    let _descriptor = LocalDescriptor(descriptor);
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };

    let started = Instant::now();
    loop {
        // SAFETY: `name` is a NUL-terminated UTF-16 string and the attributes (when a
        // descriptor exists) outlive the call; CreateMutexW returns a handle or null.
        let handle = unsafe {
            CreateMutexW(
                if descriptor.is_null() {
                    null()
                } else {
                    &attributes
                },
                0,
                name.as_ptr(),
            )
        };
        if handle.is_null() {
            // If creating the mutex failed unexpectedly, allow the app to start rather than
            // blocking the user out of Task Manager.
            return AcquireResult::Primary(InstanceGuard { mutex: null_mut() });
        }
        // SAFETY: GetLastError reads this thread's last Win32 error set by CreateMutexW above.
        let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        let (probe, target) = if already_exists {
            find_peer_window(class_name)
        } else {
            (Probe::Missing, null_mut())
        };
        let step = next_step(
            already_exists,
            probe,
            args.restart_from.is_some(),
            started.elapsed(),
        );
        if step == Step::Start {
            return AcquireResult::Primary(InstanceGuard { mutex: handle });
        }
        // A waiting launch must not keep the mutex alive: the owner may be exiting, and
        // the next round has to see it released.
        // SAFETY: This launch does not keep the duplicate handle.
        unsafe { CloseHandle(handle) };
        match step {
            Step::Forward => {
                forward_to(target, args);
                return AcquireResult::Forwarded;
            }
            Step::Refuse => return AcquireResult::Refused,
            _ => thread::sleep(POLL_DELAY),
        }
    }
}

/// A hidden message-only window that names this process as the sender of the
/// forwarded `WM_COPYDATA` messages.
struct SenderWindow(HWND);

impl SenderWindow {
    fn create() -> Option<Self> {
        // SAFETY: The predefined STATIC class needs no registration and a message-only
        // window has no visible surface.
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                w!("STATIC"),
                null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            )
        };
        (!hwnd.is_null()).then_some(Self(hwnd))
    }
}

impl Drop for SenderWindow {
    fn drop(&mut self) {
        // SAFETY: This guard owns the window and the thread that created it destroys it.
        unsafe { DestroyWindow(self.0) };
    }
}

/// Forwards the launch arguments and the activation request to `target`, a verified peer
/// window.
fn forward_to(target: HWND, args: &LaunchArgs) {
    let sender = SenderWindow::create();
    let sender_hwnd = sender.as_ref().map_or(null_mut(), |sender| sender.0);

    let mut pid = 0u32;
    // SAFETY: `target` is a window handle returned by the search and `pid` is writable.
    unsafe { GetWindowThreadProcessId(target, &mut pid) };
    if pid != 0 {
        // SAFETY: Only the verified instance's process receives foreground rights.
        unsafe { AllowSetForegroundWindow(pid) };
    }

    if let Some(key) = args.select {
        let payload = encode_select_process(key);
        send_copy_data(target, sender_hwnd, COPYDATA_SELECT_PROCESS, &payload);
    }
    if let Some(tab) = args.requested_tab {
        let payload = encode_requested_tab(tab);
        send_copy_data(target, sender_hwnd, COPYDATA_REQUESTED_TAB, &payload);
    }

    // A start in the notification area ("Start with Windows") must not pop the window up.
    let activate = activate_message();
    if activate != 0 && !args.tray {
        for _ in 0..FORWARD_ATTEMPTS {
            // SAFETY: Posting a registered message with integer parameters is safe for any
            // HWND. UIPI refuses it until a still-starting elevated primary has opened its
            // message filter, hence the retries.
            if unsafe { PostMessageW(target, activate, 0, 0) } != 0 {
                break;
            }
            thread::sleep(POLL_DELAY);
        }
    }
}

struct WindowSearch {
    class: Vec<u16>,
    found: HWND,
    unverified: bool,
}

fn window_pid(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    // SAFETY: The window handle is validated by the call and `pid` is writable.
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    pid
}

unsafe extern "system" fn match_window(hwnd: HWND, context: LPARAM) -> i32 {
    // SAFETY: EnumWindows passes the writable context supplied by find_peer_window.
    let search = unsafe { &mut *(context as *mut WindowSearch) };
    let mut class = [0u16; 64];
    // SAFETY: The buffer is writable for its stated length.
    let len =
        unsafe { GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32) }.max(0) as usize;
    // SAFETY: GetCurrentProcessId has no preconditions.
    if class[..len] == search.class[..] && window_pid(hwnd) != unsafe { GetCurrentProcessId() } {
        if is_genuine_instance(hwnd) {
            search.found = hwnd;
            return 0;
        }
        search.unverified = true;
    }
    1
}

/// Looks for a top-level window (visible or hidden) of our class that belongs to a
/// genuine RustTaskManager process other than this one, and reports whether any other
/// window of the class exists.
fn find_peer_window(class_name: PCWSTR) -> (Probe, HWND) {
    // SAFETY: `class_name` is a static NUL-terminated class name.
    let class = unsafe {
        let mut len = 0;
        while *class_name.add(len) != 0 {
            len += 1;
        }
        std::slice::from_raw_parts(class_name, len).to_vec()
    };
    let mut search = WindowSearch {
        class,
        found: null_mut(),
        unverified: false,
    };
    // SAFETY: EnumWindows runs the callback synchronously and the context stays live.
    unsafe {
        EnumWindows(
            Some(match_window),
            (&mut search as *mut WindowSearch) as LPARAM,
        )
    };
    if !search.found.is_null() {
        (Probe::Genuine, search.found)
    } else if search.unverified {
        (Probe::Unverified, null_mut())
    } else {
        (Probe::Missing, null_mut())
    }
}

/// Whether the process owning `hwnd` is an rtm.exe of this user and session (any copy of
/// the executable, not only this very file). The user comparison is skipped when the
/// token of a higher-privileged process cannot be read: such a process cannot be an
/// impostor of a lower-privileged one. This is a sanity check, not authentication: a
/// hostile process of the same user could do far worse than imitate the window.
fn is_genuine_instance(hwnd: HWND) -> bool {
    let mut pid = 0u32;
    // SAFETY: The window handle is validated by the call and `pid` is writable.
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    if pid == 0 {
        return false;
    }
    // SAFETY: OpenProcess accepts any PID; the handle is closed below.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return false;
    }
    let install_dir = super::install::install_dir();
    // The cheap checks first: the version resource needs a file read.
    let genuine = same_user(process)
        && same_session(pid)
        && process_image(process)
            .zip(std::env::current_exe().ok())
            .is_some_and(|(image, ours)| {
                is_genuine_image(&image, &ours.to_string_lossy(), install_dir.as_deref())
                    || has_rtm_identity(&image)
            });
    // SAFETY: The handle was opened above and is owned here.
    unsafe { CloseHandle(process) };
    genuine
}

/// Whether the process `pid` runs in this process's session. Unknown counts as the same.
fn same_session(pid: u32) -> bool {
    let (mut theirs, mut ours) = (0u32, 0u32);
    // SAFETY: Both outputs are writable.
    let known = unsafe {
        ProcessIdToSessionId(pid, &mut theirs) != 0
            && ProcessIdToSessionId(GetCurrentProcessId(), &mut ours) != 0
    };
    !known || theirs == ours
}

fn process_image(process: HANDLE) -> Option<String> {
    let mut buffer = vec![0u16; 32_768];
    let mut len = buffer.len() as u32;
    // SAFETY: The handle has query access and the buffer has `len` writable units.
    let ok = unsafe {
        QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, buffer.as_mut_ptr(), &mut len)
    };
    (ok != 0).then(|| String::from_utf16_lossy(&buffer[..len as usize]))
}

fn same_user(process: HANDLE) -> bool {
    let mut token = null_mut();
    // SAFETY: The handle is live and the token output is writable.
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
        return true;
    }
    let sid = read_token_user_sid(token);
    // SAFETY: The token was opened above.
    unsafe { CloseHandle(token) };
    match (sid, current_user_sid()) {
        (Some(theirs), Some(ours)) => theirs == ours,
        _ => true,
    }
}

/// Whether two image paths name the same file, ignoring case and `\\?\` prefixes.
pub fn same_image(a: &str, b: &str) -> bool {
    let (a, b) = (normalize_exe_path(a), normalize_exe_path(b));
    !a.is_empty() && a == b
}

/// Whether the exe at `path` carries the version resource of RustTaskManager
/// (`OriginalFilename` `rtm.exe` and `ProductName` `RustTaskManager`), which identifies a
/// portable copy saved under another name, such as `rtm (1).exe`. Like the file name check
/// it is a sanity check, not authentication.
fn has_rtm_identity(path: &str) -> bool {
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
    };
    fn field(buf: &[u8], name: &str) -> Option<String> {
        let sub = wide(&format!(r"\StringFileInfo\040904B0\{name}"));
        let mut ptr: *mut std::ffi::c_void = null_mut();
        let mut len = 0u32;
        // SAFETY: `buf` holds a version resource and `sub` is NUL-terminated; on success
        // `ptr` points inside `buf` for `len` UTF-16 units.
        let ok = unsafe { VerQueryValueW(buf.as_ptr().cast(), sub.as_ptr(), &mut ptr, &mut len) };
        if ok == 0 || ptr.is_null() || len == 0 {
            return None;
        }
        let start = (ptr as usize).checked_sub(buf.as_ptr() as usize)?;
        let bytes = buf.get(start..start.checked_add(len as usize * 2)?)?;
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .take_while(|&unit| unit != 0)
            .collect();
        Some(String::from_utf16_lossy(&units))
    }
    let wpath = wide(path);
    let mut dummy = 0u32;
    // SAFETY: `wpath` is NUL-terminated and `dummy` is writable.
    let size = unsafe { GetFileVersionInfoSizeW(wpath.as_ptr(), &mut dummy) };
    if size == 0 || size > 1 << 20 {
        return false;
    }
    let mut buf = vec![0u8; size as usize];
    // SAFETY: `buf` is writable for `size` bytes.
    if unsafe { GetFileVersionInfoW(wpath.as_ptr(), 0, size, buf.as_mut_ptr().cast()) } == 0 {
        return false;
    }
    identity_matches(
        field(&buf, "OriginalFilename").as_deref(),
        field(&buf, "ProductName").as_deref(),
    )
}

/// The version resource strings of an RustTaskManager executable.
fn identity_matches(original_filename: Option<&str>, product_name: Option<&str>) -> bool {
    original_filename.is_some_and(|name| name.eq_ignore_ascii_case(IMAGE_FILE_NAME))
        && product_name == Some("RustTaskManager")
}

/// Whether `peer` is an image of this program: the very same file, any copy of the
/// executable (the file name is `rtm.exe`, whatever the folder), or the installed copy after
/// an update or an uninstall renamed it aside (see [`is_install_dir_image`]).
pub fn is_genuine_image(peer: &str, ours: &str, install_dir: Option<&Path>) -> bool {
    same_image(peer, ours)
        || file_name(peer).eq_ignore_ascii_case(IMAGE_FILE_NAME)
        || install_dir.is_some_and(|dir| is_install_dir_image(peer, dir))
}

fn file_name(path: &str) -> &str {
    path.trim()
        .trim_matches('"')
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or_default()
}

/// Whether `peer` is the installed exe, under its own name or under one of the names the
/// install and uninstall give it while it runs: `rtm.old.exe`, `rtm.old.<pid>.exe` and
/// `rtm.uninstall.<pid>.exe`. The renamed names count only inside `install_dir`.
pub fn is_install_dir_image(peer: &str, install_dir: &Path) -> bool {
    let peer = normalize_exe_path(peer);
    let dir = normalize_exe_path(&install_dir.display().to_string());
    let dir = dir.trim_end_matches('\\');
    let Some((parent, name)) = peer.rsplit_once('\\') else {
        return false;
    };
    let numbered = |prefix: &str| {
        name.strip_prefix(prefix)
            .and_then(|rest| rest.strip_suffix(".exe"))
            .is_some_and(|pid| !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()))
    };
    !dir.is_empty()
        && parent == dir
        && (name == IMAGE_FILE_NAME
            || name == "rtm.old.exe"
            || numbered("rtm.old.")
            || numbered("rtm.uninstall."))
}

/// Whether the `WM_COPYDATA` sender window named in `wparam` belongs to a genuine
/// instance. This is a sanity check, not authentication: Windows does not tell a
/// receiver who really sent the message.
pub fn sender_is_genuine(wparam: WPARAM) -> bool {
    let hwnd = wparam as HWND;
    // SAFETY: IsWindow accepts any handle value.
    !hwnd.is_null() && unsafe { IsWindow(hwnd) } != 0 && is_genuine_instance(hwnd)
}

/// Let messages from an unelevated second launch through UIPI to an elevated primary.
pub fn allow_forwarded_messages(hwnd: HWND) {
    for message in [WM_COPYDATA, activate_message()] {
        if message != 0 {
            // SAFETY: The window belongs to this process; the optional output is null.
            unsafe { ChangeWindowMessageFilterEx(hwnd, message, MSGFLT_ALLOW, null_mut()) };
        }
    }
}

/// Sends one tagged payload; returns the receiver's reply, or `None` if it was not delivered.
fn send_copy_data(target: HWND, sender: HWND, tag: usize, bytes: &[u8]) -> Option<LRESULT> {
    let cds = COPYDATASTRUCT {
        dwData: tag,
        cbData: bytes.len() as u32,
        lpData: bytes.as_ptr() as *mut _,
    };
    for _ in 0..FORWARD_ATTEMPTS {
        let mut result = 0usize;
        // SAFETY: `cds` and `bytes` remain alive for the duration of the synchronous
        // SendMessageTimeoutW call; SMTO_ABORTIFHUNG prevents hanging if the target is unresponsive.
        let sent = unsafe {
            SendMessageTimeoutW(
                target,
                WM_COPYDATA,
                sender as WPARAM,
                (&cds as *const COPYDATASTRUCT) as LPARAM,
                SMTO_ABORTIFHUNG | SMTO_NORMAL,
                FORWARD_TIMEOUT_MS,
                &mut result,
            )
        };
        if sent != 0 {
            return Some(result as LRESULT);
        }
        // Only a UIPI refusal (an elevated primary that has not opened its message filter
        // yet) is worth another try.
        // SAFETY: GetLastError reads the error of the call above.
        if unsafe { GetLastError() } != ERROR_ACCESS_DENIED {
            break;
        }
        thread::sleep(POLL_DELAY);
    }
    None
}

/// A running instance (another process of this user and session), identified once so that
/// it can still be reached after its exe was renamed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Peer {
    hwnd: isize,
    pid: u32,
    pub exe: PathBuf,
}

#[cfg(test)]
impl Peer {
    /// A peer with no window, for decisions that only look at the exe.
    pub fn with_exe(exe: &str) -> Self {
        Self {
            hwnd: 0,
            pid: 0,
            exe: PathBuf::from(exe),
        }
    }
}

/// The running instance, if any.
pub fn find_peer() -> Option<Peer> {
    let (probe, target) = find_peer_window(window_class());
    if probe != Probe::Genuine {
        return None;
    }
    let pid = window_pid(target);
    // SAFETY: OpenProcess accepts any PID; the handle is closed below.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return None;
    }
    let image = process_image(process);
    // SAFETY: The handle was opened above and is owned here.
    unsafe { CloseHandle(process) };
    let exe = image.filter(|image| !image.is_empty()).map(PathBuf::from)?;
    Some(Peer {
        hwnd: target as isize,
        pid,
        exe,
    })
}

/// The exe of the running instance, if any.
pub fn peer_exe() -> Option<PathBuf> {
    find_peer().map(|peer| peer.exe)
}

/// Asks `peer` to exit for good, as "Exit" in its notification area menu does, and waits up
/// to 5 s for it to end. The window must still belong to the captured process: a closed
/// instance whose handle went to another window is never asked. `None` when it is gone or
/// did not agree.
pub fn request_quit(peer: &Peer) -> Option<PeerQuit> {
    let target = peer.hwnd as HWND;
    // The process handle is taken first, so that the PID cannot be reused under the check.
    // SAFETY: OpenProcess accepts any PID; a null handle only skips the wait below.
    let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, peer.pid) };
    // SAFETY: IsWindow accepts any handle value.
    let same_window = unsafe { IsWindow(target) } != 0 && window_pid(target) == peer.pid;
    let quit = if same_window {
        let sender = SenderWindow::create();
        let sender_hwnd = sender.as_ref().map_or(null_mut(), |sender| sender.0);
        send_copy_data(target, sender_hwnd, COPYDATA_QUIT_FOR_UPDATE, &[])
            .and_then(peer_quit_from_reply)
    } else {
        None
    };
    if !process.is_null() {
        // SAFETY: The handle was opened above with SYNCHRONIZE and is closed right after.
        unsafe {
            if quit.is_some() {
                WaitForSingleObject(process, PEER_EXIT_TIMEOUT_MS);
            }
            CloseHandle(process);
        }
    }
    quit
}

/// The payload size a tag carries, or `None` for an unknown tag.
fn payload_len(tag: usize) -> Option<usize> {
    match tag {
        COPYDATA_SELECT_PROCESS => Some(SELECT_PAYLOAD_LEN),
        COPYDATA_REQUESTED_TAB => Some(TAB_PAYLOAD_LEN),
        COPYDATA_QUIT_FOR_UPDATE => Some(QUIT_PAYLOAD_LEN),
        _ => None,
    }
}

/// Decodes a `WM_COPYDATA` `lparam` received by the primary instance's `window_proc`.
///
/// # Safety
///
/// `lparam` must be the `LPARAM` of a `WM_COPYDATA` message that is being handled,
/// or zero. Windows then guarantees it points to a `COPYDATASTRUCT` whose `lpData`
/// is readable for `cbData` bytes for the duration of the call. The tag and size are
/// validated before the payload is read, so a malformed structure from another
/// process is rejected rather than trusted. An empty payload is never read, so its
/// pointer may be null.
pub unsafe fn decode_copy_data(lparam: LPARAM) -> Option<CopyDataEvent> {
    if lparam == 0 {
        return None;
    }
    // SAFETY: Guaranteed by the caller's contract.
    let cds = unsafe { &*(lparam as *const COPYDATASTRUCT) };
    let expected = payload_len(cds.dwData)?;
    if cds.cbData as usize != expected {
        return None;
    }
    if expected == 0 {
        return decode_payload(cds.dwData, &[]);
    }
    if cds.lpData.is_null() {
        return None;
    }
    // SAFETY: The payload is non-null and `cbData` equals the small fixed size above.
    let payload = unsafe { std::slice::from_raw_parts(cds.lpData.cast::<u8>(), expected) };
    decode_payload(cds.dwData, payload)
}

fn encode_select_process(key: ProcessKey) -> [u8; SELECT_PAYLOAD_LEN] {
    let mut bytes = [0; SELECT_PAYLOAD_LEN];
    bytes[..4].copy_from_slice(&key.pid.to_le_bytes());
    bytes[4..].copy_from_slice(&key.create_time.to_le_bytes());
    bytes
}

fn encode_requested_tab(tab: RequestedTab) -> [u8; 1] {
    [tab.to_wire()]
}

fn decode_payload(tag: usize, payload: &[u8]) -> Option<CopyDataEvent> {
    match tag {
        COPYDATA_SELECT_PROCESS => {
            let bytes: [u8; SELECT_PAYLOAD_LEN] = payload.try_into().ok()?;
            Some(CopyDataEvent::SelectProcess(ProcessKey {
                pid: u32::from_le_bytes(bytes[..4].try_into().ok()?),
                create_time: u64::from_le_bytes(bytes[4..].try_into().ok()?),
            }))
        }
        COPYDATA_REQUESTED_TAB => {
            let &[code] = payload else {
                return None;
            };
            RequestedTab::from_wire(code).map(CopyDataEvent::RequestedTab)
        }
        COPYDATA_QUIT_FOR_UPDATE => payload.is_empty().then_some(CopyDataEvent::QuitForUpdate),
        _ => None,
    }
}

/// Reads the string SID of the current process's user token (e.g. `S-1-5-21-...`).
pub fn current_user_sid() -> Option<String> {
    let mut token = null_mut();
    // SAFETY: GetCurrentProcess returns a valid pseudo-handle and `token` is writable.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return None;
    }
    let result = read_token_user_sid(token);
    // SAFETY: `token` was opened by OpenProcessToken above.
    unsafe { CloseHandle(token) };
    result
}

fn read_token_user_sid(token: HANDLE) -> Option<String> {
    let mut needed = 0u32;
    // SAFETY: First call with null buffer queries the required byte length into `needed`.
    unsafe { GetTokenInformation(token, TokenUser, null_mut(), 0, &mut needed) };
    if needed < std::mem::size_of::<TOKEN_USER>() as u32 {
        return None;
    }

    // Align the buffer to `TOKEN_USER` using a vector of usize words.
    let word_count = (needed as usize).div_ceil(std::mem::size_of::<usize>());
    let mut buffer = vec![0usize; word_count];
    let mut returned = 0u32;
    // SAFETY: `buffer` is properly aligned and at least `needed` bytes long.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            buffer.as_mut_ptr().cast(),
            needed,
            &mut returned,
        )
    };
    if ok == 0 {
        return None;
    }

    // SAFETY: GetTokenInformation populated a valid TOKEN_USER structure in `buffer`.
    let sid = unsafe { (*(buffer.as_ptr().cast::<TOKEN_USER>())).User.Sid };
    if sid.is_null() {
        return None;
    }

    let mut string_sid = null_mut();
    // SAFETY: `sid` points into `buffer` which lives through the call; `string_sid` receives a
    // LocalAlloc-allocated NUL-terminated UTF-16 string.
    let converted = unsafe { ConvertSidToStringSidW(sid, &mut string_sid) };
    if converted == 0 || string_sid.is_null() {
        return None;
    }

    // SAFETY: `string_sid` is a valid NUL-terminated wide string allocated by ConvertSidToStringSidW.
    let text = unsafe {
        let mut len = 0usize;
        while *string_sid.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(string_sid, len);
        let s = String::from_utf16_lossy(slice);
        LocalFree(string_sid.cast());
        s
    };
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_mutex_name_with_and_without_sid() {
        assert_eq!(
            format_mutex_name(Some("S-1-5-21-1000-2000-3000-1001")),
            "Local\\RustTaskManager.S-1-5-21-1000-2000-3000-1001"
        );
        assert_eq!(format_mutex_name(None), "Local\\RustTaskManager");
        assert_eq!(format_mutex_name(Some("   ")), "Local\\RustTaskManager");
    }

    #[test]
    fn scope_only_extends_the_mutex_name_with_safe_text() {
        let base = || "Local\\RustTaskManager.S-1-5-21".to_owned();
        assert_eq!(apply_scope(base(), None), base());
        assert_eq!(apply_scope(base(), Some("  ")), base());
        assert_eq!(apply_scope(base(), Some("a\\b")), base());
        assert_eq!(
            apply_scope(base(), Some("xtask-42_a")),
            "Local\\RustTaskManager.S-1-5-21.xtask-42_a"
        );
    }

    #[test]
    fn copy_data_payload_round_trips() {
        let key = ProcessKey {
            pid: 12345,
            create_time: 133_800_000_000_000_000,
        };
        let bytes = encode_select_process(key);
        assert_eq!(
            decode_payload(COPYDATA_SELECT_PROCESS, &bytes),
            Some(CopyDataEvent::SelectProcess(key))
        );
        assert_eq!(decode_payload(COPYDATA_SELECT_PROCESS, &[1, 2]), None);
        assert_eq!(decode_payload(COPYDATA_SELECT_PROCESS, &bytes[..4]), None);

        let tab_bytes = encode_requested_tab(RequestedTab::Startup);
        assert_eq!(
            decode_payload(COPYDATA_REQUESTED_TAB, &tab_bytes),
            Some(CopyDataEvent::RequestedTab(RequestedTab::Startup))
        );
        assert_eq!(decode_payload(0xdeadbeef, &bytes), None);
    }

    #[test]
    fn quit_for_update_payload_round_trips() {
        assert_eq!(payload_len(COPYDATA_QUIT_FOR_UPDATE), Some(0));
        assert_eq!(
            decode_payload(COPYDATA_QUIT_FOR_UPDATE, &[]),
            Some(CopyDataEvent::QuitForUpdate)
        );
        assert_eq!(decode_payload(COPYDATA_QUIT_FOR_UPDATE, &[0]), None);
        // An empty payload may arrive with a null pointer: that is the whole message.
        let cds = COPYDATASTRUCT {
            dwData: COPYDATA_QUIT_FOR_UPDATE,
            cbData: 0,
            lpData: null_mut(),
        };
        // SAFETY: The structure is live for the call.
        let decoded = unsafe { decode_copy_data(&cds as *const COPYDATASTRUCT as LPARAM) };
        assert_eq!(decoded, Some(CopyDataEvent::QuitForUpdate));
        let wrong_size = COPYDATASTRUCT { cbData: 1, ..cds };
        // SAFETY: The structure is live; a wrong size is rejected before any read.
        let decoded = unsafe { decode_copy_data(&wrong_size as *const COPYDATASTRUCT as LPARAM) };
        assert_eq!(decoded, None);
        // The reply says where the peer was.
        assert_eq!(quit_reply(true), 1);
        assert_eq!(quit_reply(false), 2);
        assert_eq!(peer_quit_from_reply(1), Some(PeerQuit::WasInTray));
        assert_eq!(peer_quit_from_reply(2), Some(PeerQuit::WasVisible));
        assert_eq!(peer_quit_from_reply(0), None);
        assert_eq!(peer_quit_from_reply(3), None);
    }

    #[test]
    fn copy_data_reply_is_zero_for_rejected_messages() {
        // A rejected sender or an undecodable message: 0, which the sender reads as no reply.
        assert_eq!(copy_data_reply(None, true), 0);
        assert_eq!(copy_data_reply(None, false), 0);
        assert_eq!(peer_quit_from_reply(copy_data_reply(None, true)), None);
        let quit = Some(CopyDataEvent::QuitForUpdate);
        assert_eq!(
            peer_quit_from_reply(copy_data_reply(quit, true)),
            Some(PeerQuit::WasInTray)
        );
        assert_eq!(
            peer_quit_from_reply(copy_data_reply(quit, false)),
            Some(PeerQuit::WasVisible)
        );
        let tab = Some(CopyDataEvent::RequestedTab(RequestedTab::Processes));
        assert_eq!(copy_data_reply(tab, true), 1);
    }

    #[test]
    fn decode_validates_tag_and_size_before_reading() {
        let key = ProcessKey {
            pid: 7,
            create_time: 9,
        };
        let mut bytes = encode_select_process(key);
        let cds = |tag: usize, len: u32, data: *mut core::ffi::c_void| COPYDATASTRUCT {
            dwData: tag,
            cbData: len,
            lpData: data,
        };
        let decode = |cds: &COPYDATASTRUCT| {
            // SAFETY: The structure and payload are live for the call.
            unsafe { decode_copy_data(cds as *const COPYDATASTRUCT as LPARAM) }
        };
        let data = bytes.as_mut_ptr().cast();
        assert_eq!(
            decode(&cds(COPYDATA_SELECT_PROCESS, 12, data)),
            Some(CopyDataEvent::SelectProcess(key))
        );
        // Wrong size, unknown tag and a null payload never reach the slice.
        assert_eq!(decode(&cds(COPYDATA_SELECT_PROCESS, 11, data)), None);
        assert_eq!(decode(&cds(COPYDATA_SELECT_PROCESS, u32::MAX, data)), None);
        assert_eq!(decode(&cds(0x1234, 12, data)), None);
        assert_eq!(decode(&cds(COPYDATA_SELECT_PROCESS, 12, null_mut())), None);
        // SAFETY: A zero LPARAM is explicitly allowed.
        assert_eq!(unsafe { decode_copy_data(0) }, None);
    }

    #[test]
    fn compares_image_paths_case_and_prefix_insensitively() {
        assert!(same_image(r"C:\Tools\RTM.exe", r"\\?\c:\tools\rtm.exe"));
        assert!(!same_image(r"C:\Tools\rtm.exe", r"C:\Other\rtm.exe"));
        assert!(!same_image("", ""));
    }

    #[test]
    fn mutex_descriptor_allows_the_user_and_system_only() {
        assert_eq!(
            mutex_sddl("S-1-5-21-1-2-3-1001"),
            "D:(A;;GA;;;S-1-5-21-1-2-3-1001)(A;;GA;;;SY)"
        );
    }

    /// An unelevated launch must be able to open the mutex of an elevated instance;
    /// at least verify our own descriptor is accepted by the OS and the mutex opens.
    #[test]
    fn mutex_created_with_the_user_descriptor_can_be_reopened() {
        let sid = current_user_sid().unwrap();
        let sddl = wide(&mutex_sddl(&sid));
        let mut descriptor = null_mut();
        // SAFETY: The SDDL string is terminated and the output receives a LocalAlloc block.
        let converted = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            )
        };
        assert_ne!(converted, 0);
        let _descriptor = LocalDescriptor(descriptor);
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let name = wide(&format!(
            "Local\\RustTaskManager.Test.{}",
            std::process::id()
        ));
        // SAFETY: Terminated name and live attributes.
        let first = unsafe { CreateMutexW(&attributes, 0, name.as_ptr()) };
        assert!(!first.is_null());
        // SAFETY: Same arguments; the second call opens the existing mutex.
        let second = unsafe { CreateMutexW(&attributes, 0, name.as_ptr()) };
        assert!(!second.is_null());
        // SAFETY: GetLastError reads the result of the call above.
        assert_eq!(unsafe { GetLastError() }, ERROR_ALREADY_EXISTS);
        // SAFETY: Both handles are owned here.
        unsafe {
            CloseHandle(second);
            CloseHandle(first);
        }
    }

    const NOW: Duration = Duration::ZERO;
    const LATE: Duration = Duration::from_secs(30);

    #[test]
    fn a_free_mutex_always_starts() {
        for probe in [Probe::Missing, Probe::Unverified, Probe::Genuine] {
            assert_eq!(next_step(false, probe, false, NOW), Step::Start);
            assert_eq!(next_step(false, probe, true, LATE), Step::Start);
        }
    }

    #[test]
    fn a_held_mutex_never_starts() {
        for probe in [Probe::Missing, Probe::Unverified, Probe::Genuine] {
            for replacing in [false, true] {
                for secs in [0, 1, 2, 5, 11, 19, 20, 100] {
                    let step = next_step(true, probe, replacing, Duration::from_secs(secs));
                    assert_ne!(step, Step::Start, "{probe:?} {replacing} {secs}s");
                }
            }
        }
    }

    #[test]
    fn a_genuine_peer_receives_the_launch() {
        assert_eq!(next_step(true, Probe::Genuine, false, NOW), Step::Forward);
        assert_eq!(next_step(true, Probe::Genuine, false, LATE), Step::Forward);
    }

    #[test]
    fn a_slow_owner_is_waited_for_then_refused() {
        // The first instance can take well over a second to show its window.
        assert_eq!(next_step(true, Probe::Missing, false, NOW), Step::Wait);
        assert_eq!(
            next_step(true, Probe::Missing, false, Duration::from_secs(5)),
            Step::Wait
        );
        assert_eq!(next_step(true, Probe::Missing, false, LATE), Step::Refuse);
    }

    #[test]
    fn an_unverifiable_window_is_refused_after_a_short_grace() {
        assert_eq!(next_step(true, Probe::Unverified, false, NOW), Step::Wait);
        assert_eq!(
            next_step(true, Probe::Unverified, false, UNVERIFIED_GRACE),
            Step::Refuse
        );
    }

    #[test]
    fn an_elevated_restart_waits_for_the_old_instance_to_exit() {
        assert_eq!(next_step(true, Probe::Genuine, true, NOW), Step::Wait);
        assert_eq!(next_step(true, Probe::Missing, true, NOW), Step::Wait);
        // A previous instance that never exits is activated instead of being replaced.
        assert_eq!(
            next_step(true, Probe::Genuine, true, HANDOFF_WAIT),
            Step::Forward
        );
    }

    #[test]
    fn any_copy_of_the_executable_is_a_genuine_peer() {
        let ours = r"C:\Tools\rtm.exe";
        assert!(is_genuine_image(ours, ours, None));
        assert!(is_genuine_image(r"D:\Other folder\RTM.EXE", ours, None));
        assert!(is_genuine_image(r"\\?\D:\x\rtm.exe", ours, None));
        // A renamed copy is still the same file when it is ours.
        assert!(is_genuine_image(
            r"C:\Tools\taskman.exe",
            r"C:\Tools\taskman.exe",
            None
        ));
        assert!(!is_genuine_image(r"C:\Windows\notepad.exe", ours, None));
        assert!(!is_genuine_image(r"C:\Tools\rtm.exe.bak", ours, None));
        assert!(!is_genuine_image(r"C:\Tools\myrtm.exe", ours, None));
        assert!(!is_genuine_image("", "", None));
    }

    #[test]
    fn version_resource_identifies_a_renamed_copy() {
        assert!(identity_matches(Some("rtm.exe"), Some("RustTaskManager")));
        assert!(identity_matches(Some("RTM.EXE"), Some("RustTaskManager")));
        assert!(!identity_matches(Some("rtm.exe"), Some("Other")));
        assert!(!identity_matches(
            Some("notepad.exe"),
            Some("RustTaskManager")
        ));
        assert!(!identity_matches(None, Some("RustTaskManager")));
        assert!(!identity_matches(Some("rtm.exe"), None));
        assert!(!has_rtm_identity(r"C:\Windows\notepad.exe"));
        assert!(!has_rtm_identity(r"C:\does\not\exist.exe"));
    }

    #[test]
    fn renamed_installed_copies_are_genuine_only_in_the_install_dir() {
        let dir = Path::new(r"C:\Program Files\RustTaskManager");
        let ours = r"C:\Users\me\Downloads\rtm.exe";
        for name in [
            "rtm.exe",
            "RTM.OLD.EXE",
            "rtm.old.exe",
            "rtm.old.4242.exe",
            "rtm.uninstall.17.exe",
        ] {
            let peer = format!(r"C:\Program Files\RustTaskManager\{name}");
            assert!(is_install_dir_image(&peer, dir), "{name}");
            assert!(is_genuine_image(&peer, ours, Some(dir)), "{name}");
            let verbatim = format!(r"\\?\C:\Program Files\RustTaskManager\{name}");
            assert!(is_genuine_image(&verbatim, ours, Some(dir)), "{name}");
        }
        // The same names elsewhere, or other names in the folder, are not ours.
        for peer in [
            r"C:\Tools\rtm.old.exe",
            r"C:\Tools\rtm.uninstall.17.exe",
            r"C:\Program Files\RustTaskManager\Sub\rtm.old.exe",
            r"C:\Program Files\RustTaskManager\rtm.old..exe",
            r"C:\Program Files\RustTaskManager\rtm.old.x.exe",
            r"C:\Program Files\RustTaskManager\rtm.uninstall.exe",
            r"C:\Program Files\RustTaskManager\other.exe",
        ] {
            assert!(!is_genuine_image(peer, ours, Some(dir)), "{peer}");
        }
        assert!(!is_genuine_image(
            r"C:\Program Files\RustTaskManager\rtm.old.exe",
            ours,
            None
        ));
    }

    #[test]
    fn our_own_process_is_in_our_session() {
        assert!(same_session(std::process::id()));
    }

    #[test]
    fn reads_current_user_sid_on_windows() {
        let sid = current_user_sid().expect("current process token should expose a user SID");
        assert!(sid.starts_with("S-1-"), "unexpected SID format: {sid}");
    }
}
