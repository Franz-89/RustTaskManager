//! Per-user-session single-instance coordination.
//!
//! Uses a named mutex (`Local\RustTaskManager.<user SID>`) so only one UI instance runs
//! per user session. A second launch forwards `--select <pid>` and any requested tab via
//! `WM_COPYDATA`, calls `AllowSetForegroundWindow` for the existing instance, posts the
//! registered activate message, and exits before creating any window.

use super::args::{LaunchArgs, RequestedTab};
use crate::strings::wide;
use std::{
    ptr::{null, null_mut},
    thread,
    time::Duration,
};
use windows_sys::{
    Win32::{
        Foundation::{
            CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM, LocalFree,
        },
        Security::{
            Authorization::ConvertSidToStringSidW, GetTokenInformation, TOKEN_QUERY, TOKEN_USER,
            TokenUser,
        },
        System::{
            DataExchange::COPYDATASTRUCT,
            Threading::{CreateMutexW, GetCurrentProcess, OpenProcessToken},
        },
        UI::WindowsAndMessaging::{
            AllowSetForegroundWindow, FindWindowW, GetWindowThreadProcessId, PostMessageW,
            RegisterWindowMessageW, SMTO_ABORTIFHUNG, SMTO_NORMAL, SendMessageTimeoutW,
            WM_COPYDATA,
        },
    },
    core::PCWSTR,
    w,
};

const MUTEX_PREFIX: &str = "Local\\RustTaskManager";
const ACTIVATE_MESSAGE_NAME: PCWSTR = w!("RustTaskManager.Activate");
const COPYDATA_SELECT_PID: usize = 0x5254_4D01;
const COPYDATA_REQUESTED_TAB: usize = 0x5254_4D02;
const FORWARD_TIMEOUT_MS: u32 = 2_000;
const FIND_WINDOW_ATTEMPTS: usize = 15;
const FIND_WINDOW_DELAY: Duration = Duration::from_millis(20);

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
    SelectPid(u32),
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

/// Acquires the per-user-session single-instance mutex or forwards launch data to the
/// already-running instance.
pub fn acquire(class_name: PCWSTR, args: &LaunchArgs) -> AcquireResult {
    let sid = current_user_sid();
    let name = wide(&format_mutex_name(sid.as_deref()));

    // SAFETY: `name` is a NUL-terminated UTF-16 string; CreateMutexW returns either a valid
    // handle or null on failure.
    let handle = unsafe { CreateMutexW(null(), 0, name.as_ptr()) };
    if handle.is_null() {
        // If creating the mutex failed unexpectedly, allow the app to start rather than
        // blocking the user out of Task Manager.
        return AcquireResult::Primary(InstanceGuard { mutex: null_mut() });
    }

    // SAFETY: GetLastError reads this thread's last Win32 error set by CreateMutexW above.
    let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    if already_exists {
        // SAFETY: We do not keep the duplicate handle open in the exiting secondary instance.
        unsafe { CloseHandle(handle) };
        forward_to_existing(class_name, args);
        return AcquireResult::Forwarded;
    }

    AcquireResult::Primary(InstanceGuard { mutex: handle })
}

fn forward_to_existing(class_name: PCWSTR, args: &LaunchArgs) {
    let Some(target) = find_existing_window(class_name) else {
        return;
    };

    let mut pid = 0u32;
    // SAFETY: `target` is an HWND returned by FindWindowW and `pid` is writable.
    unsafe { GetWindowThreadProcessId(target, &mut pid) };
    if pid != 0 {
        // SAFETY: Allowing the existing instance to take foreground focus is safe for any PID.
        unsafe { AllowSetForegroundWindow(pid) };
    }

    if let Some(select_pid) = args.select_pid {
        let payload = encode_select_pid(select_pid);
        send_copy_data(target, COPYDATA_SELECT_PID, &payload);
    }
    if let Some(tab) = args.requested_tab {
        let payload = encode_requested_tab(tab);
        send_copy_data(target, COPYDATA_REQUESTED_TAB, &payload);
    }

    let activate = activate_message();
    if activate != 0 {
        // SAFETY: Posting a registered message with integer parameters is safe for any HWND.
        unsafe { PostMessageW(target, activate, 0, 0) };
    }
}

fn find_existing_window(class_name: PCWSTR) -> Option<HWND> {
    for attempt in 0..FIND_WINDOW_ATTEMPTS {
        // SAFETY: `class_name` is a valid static NUL-terminated class name.
        let hwnd = unsafe { FindWindowW(class_name, null()) };
        if !hwnd.is_null() {
            return Some(hwnd);
        }
        if attempt + 1 < FIND_WINDOW_ATTEMPTS {
            thread::sleep(FIND_WINDOW_DELAY);
        }
    }
    None
}

fn send_copy_data(target: HWND, tag: usize, bytes: &[u8]) {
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
            0,
            (&cds as *const COPYDATASTRUCT) as LPARAM,
            SMTO_ABORTIFHUNG | SMTO_NORMAL,
            FORWARD_TIMEOUT_MS,
            &mut result,
        );
    }
}

/// Decodes a `WM_COPYDATA` `lparam` received by the primary instance's `window_proc`.
pub fn decode_copy_data(lparam: LPARAM) -> Option<CopyDataEvent> {
    if lparam == 0 {
        return None;
    }
    // SAFETY: During WM_COPYDATA handling, Windows guarantees `lparam` points to a valid
    // COPYDATASTRUCT whose `lpData` buffer is readable for `cbData` bytes.
    let (tag, payload) = unsafe {
        let cds = &*(lparam as *const COPYDATASTRUCT);
        if cds.lpData.is_null() || cds.cbData == 0 {
            return None;
        }
        let slice = std::slice::from_raw_parts(cds.lpData.cast::<u8>(), cds.cbData as usize);
        (cds.dwData, slice)
    };
    decode_payload(tag, payload)
}

fn encode_select_pid(pid: u32) -> [u8; 4] {
    pid.to_le_bytes()
}

fn encode_requested_tab(tab: RequestedTab) -> [u8; 1] {
    [tab.to_wire()]
}

fn decode_payload(tag: usize, payload: &[u8]) -> Option<CopyDataEvent> {
    match tag {
        COPYDATA_SELECT_PID => {
            let bytes: [u8; 4] = payload.try_into().ok()?;
            Some(CopyDataEvent::SelectPid(u32::from_le_bytes(bytes)))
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
        let pid_bytes = encode_select_pid(12345);
        assert_eq!(
            decode_payload(COPYDATA_SELECT_PID, &pid_bytes),
            Some(CopyDataEvent::SelectPid(12345))
        );
        assert_eq!(decode_payload(COPYDATA_SELECT_PID, &[1, 2]), None);

        let tab_bytes = encode_requested_tab(RequestedTab::Startup);
        assert_eq!(
            decode_payload(COPYDATA_REQUESTED_TAB, &tab_bytes),
            Some(CopyDataEvent::RequestedTab(RequestedTab::Startup))
        );
        assert_eq!(decode_payload(0xdeadbeef, &pid_bytes), None);
    }

    #[test]
    fn reads_current_user_sid_on_windows() {
        let sid = current_user_sid().expect("current process token should expose a user SID");
        assert!(sid.starts_with("S-1-"), "unexpected SID format: {sid}");
    }
}
