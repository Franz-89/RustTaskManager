//! Per-user-session single-instance coordination.
//!
//! Uses a named mutex (`Local\RustTaskManager.<user SID>`) so only one UI instance runs
//! per user session. A second launch verifies that the running instance's window belongs
//! to this same executable and user, forwards `--select <pid>:<create_time>` and any
//! requested tab via `WM_COPYDATA` (naming a sender window), calls
//! `AllowSetForegroundWindow`, posts the registered activate message, and exits before
//! creating any window. The mutex has an explicit descriptor so an unelevated launch
//! can reach an elevated instance, which lets the forwarded messages through UIPI.

use super::{
    args::{LaunchArgs, RequestedTab},
    ifeo::normalize_exe_path,
};
use crate::strings::wide;
use rtm_core::model::ProcessKey;
use std::{
    mem::size_of,
    ptr::{null, null_mut},
    thread,
    time::Duration,
};
use windows_sys::{
    Win32::{
        Foundation::{
            CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM, LocalFree,
            WPARAM,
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
            Threading::{
                CreateMutexW, GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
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
const ACTIVATE_MESSAGE_NAME: PCWSTR = w!("RustTaskManager.Activate");
const COPYDATA_SELECT_PROCESS: usize = 0x5254_4D03;
const COPYDATA_REQUESTED_TAB: usize = 0x5254_4D02;
const SELECT_PAYLOAD_LEN: usize = 12;
const TAB_PAYLOAD_LEN: usize = 1;
const FORWARD_TIMEOUT_MS: u32 = 2_000;
const FIND_WINDOW_ATTEMPTS: usize = 25;
const FIND_WINDOW_DELAY: Duration = Duration::from_millis(40);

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
}

/// Message decoded from `WM_COPYDATA` sent by a second launch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyDataEvent {
    SelectProcess(ProcessKey),
    RequestedTab(RequestedTab),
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

/// Acquires the per-user-session single-instance mutex or forwards launch data to the
/// already-running instance. When the mutex exists but no genuine instance window
/// can be found (a squatted mutex, or an instance that is gone), this process
/// starts normally instead of exiting.
pub fn acquire(class_name: PCWSTR, args: &LaunchArgs) -> AcquireResult {
    let sid = current_user_sid();
    let name = wide(&format_mutex_name(sid.as_deref()));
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
    // Without a verified instance to hand over to (a squatted mutex, or an instance
    // that is gone), this process runs normally and only keeps the handle to release it.
    if already_exists && forward_to_existing(class_name, args) {
        // SAFETY: The secondary instance does not keep the duplicate handle.
        unsafe { CloseHandle(handle) };
        return AcquireResult::Forwarded;
    }

    AcquireResult::Primary(InstanceGuard { mutex: handle })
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

fn forward_to_existing(class_name: PCWSTR, args: &LaunchArgs) -> bool {
    let Some(target) = find_existing_window(class_name) else {
        return false;
    };
    let Some(sender) = SenderWindow::create() else {
        return false;
    };

    let mut pid = 0u32;
    // SAFETY: `target` is a live HWND returned by the window search and `pid` is writable.
    unsafe { GetWindowThreadProcessId(target, &mut pid) };
    if pid != 0 {
        // SAFETY: Only the verified instance's process receives foreground rights.
        unsafe { AllowSetForegroundWindow(pid) };
    }

    if let Some(key) = args.select {
        let payload = encode_select_process(key);
        send_copy_data(target, sender.0, COPYDATA_SELECT_PROCESS, &payload);
    }
    if let Some(tab) = args.requested_tab {
        let payload = encode_requested_tab(tab);
        send_copy_data(target, sender.0, COPYDATA_REQUESTED_TAB, &payload);
    }

    // A start in the notification area ("Start with Windows") must not pop the window up.
    let activate = activate_message();
    if activate != 0 && !args.tray {
        // SAFETY: Posting a registered message with integer parameters is safe for any HWND.
        unsafe { PostMessageW(target, activate, 0, 0) };
    }
    true
}

/// Retries briefly because the primary instance may still be creating its window.
fn find_existing_window(class_name: PCWSTR) -> Option<HWND> {
    for attempt in 0..FIND_WINDOW_ATTEMPTS {
        if let Some(hwnd) = find_genuine_window(class_name) {
            return Some(hwnd);
        }
        if attempt + 1 < FIND_WINDOW_ATTEMPTS {
            thread::sleep(FIND_WINDOW_DELAY);
        }
    }
    None
}

struct WindowSearch {
    class: Vec<u16>,
    found: HWND,
}

unsafe extern "system" fn match_window(hwnd: HWND, context: LPARAM) -> i32 {
    // SAFETY: EnumWindows passes the writable context supplied by find_genuine_window.
    let search = unsafe { &mut *(context as *mut WindowSearch) };
    let mut class = [0u16; 64];
    // SAFETY: The buffer is writable for its stated length.
    let len =
        unsafe { GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32) }.max(0) as usize;
    if class[..len] == search.class[..] && is_genuine_instance(hwnd) {
        search.found = hwnd;
        return 0;
    }
    1
}

/// A top-level window of our class that belongs to a genuine RustTaskManager
/// process, whatever other windows with that class exist.
fn find_genuine_window(class_name: PCWSTR) -> Option<HWND> {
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
    };
    // SAFETY: EnumWindows runs the callback synchronously and the context stays live.
    unsafe {
        EnumWindows(
            Some(match_window),
            (&mut search as *mut WindowSearch) as LPARAM,
        )
    };
    (!search.found.is_null()).then_some(search.found)
}

/// Whether the process owning `hwnd` runs this very executable as the same user.
/// The user comparison is skipped when the token of a higher-privileged process
/// cannot be read: such a process cannot be an impostor of a lower-privileged one.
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
    let genuine = process_image(process)
        .zip(std::env::current_exe().ok())
        .is_some_and(|(image, ours)| same_image(&image, &ours.to_string_lossy()))
        && same_user(process);
    // SAFETY: The handle was opened above and is owned here.
    unsafe { CloseHandle(process) };
    genuine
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

fn send_copy_data(target: HWND, sender: HWND, tag: usize, bytes: &[u8]) {
    let cds = COPYDATASTRUCT {
        dwData: tag,
        cbData: bytes.len() as u32,
        lpData: bytes.as_ptr() as *mut _,
    };
    let mut result = 0usize;
    // SAFETY: `cds` and `bytes` remain alive for the duration of the synchronous
    // SendMessageTimeoutW call; SMTO_ABORTIFHUNG prevents hanging if the target is unresponsive.
    unsafe {
        SendMessageTimeoutW(
            target,
            WM_COPYDATA,
            sender as WPARAM,
            (&cds as *const COPYDATASTRUCT) as LPARAM,
            SMTO_ABORTIFHUNG | SMTO_NORMAL,
            FORWARD_TIMEOUT_MS,
            &mut result,
        );
    }
}

/// The payload size a tag carries, or `None` for an unknown tag.
fn payload_len(tag: usize) -> Option<usize> {
    match tag {
        COPYDATA_SELECT_PROCESS => Some(SELECT_PAYLOAD_LEN),
        COPYDATA_REQUESTED_TAB => Some(TAB_PAYLOAD_LEN),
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
/// process is rejected rather than trusted.
pub unsafe fn decode_copy_data(lparam: LPARAM) -> Option<CopyDataEvent> {
    if lparam == 0 {
        return None;
    }
    // SAFETY: Guaranteed by the caller's contract.
    let cds = unsafe { &*(lparam as *const COPYDATASTRUCT) };
    let expected = payload_len(cds.dwData)?;
    if cds.cbData as usize != expected || cds.lpData.is_null() {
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

    #[test]
    fn reads_current_user_sid_on_windows() {
        let sid = current_user_sid().expect("current process token should expose a user SID");
        assert!(sid.starts_with("S-1-"), "unexpected SID format: {sid}");
    }
}
