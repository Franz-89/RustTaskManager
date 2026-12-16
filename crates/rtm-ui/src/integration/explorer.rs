//! Restarts Windows Explorer (`explorer.exe`) in the current user session.
//!
//! Terminates only the shell process owning `Shell_TrayWnd` in the current session after
//! verifying its identity on the opened handle (creation time, session, and that its image
//! is `<WindowsDir>\explorer.exe`), waits up to 3 seconds for Windows (`AutoRestartShell`)
//! to relaunch it, and starts `explorer.exe` unelevated if it does not reappear on its own.

use super::{ifeo::normalize_exe_path, is_elevated, launch};
use crate::strings::wide;
use rtm_core::{actions, model::ProcessKey};
use std::{
    mem::size_of,
    ptr::{null, null_mut},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::{CloseHandle, FILETIME, HANDLE},
        System::{
            RemoteDesktop::ProcessIdToSessionId,
            SystemInformation::GetWindowsDirectoryW,
            Threading::{
                CreateProcessW, GetCurrentProcessId, GetProcessId, GetProcessTimes, OpenProcess,
                PROCESS_INFORMATION, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
                PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, QueryFullProcessImageNameW, STARTUPINFOW,
                TerminateProcess, WaitForSingleObject,
            },
        },
        UI::WindowsAndMessaging::{FindWindowW, GetWindowThreadProcessId},
    },
    w,
};

const AUTO_RESTART_WAIT: Duration = Duration::from_secs(3);
const POLL_INTERVAL: Duration = Duration::from_millis(100);
const TERMINATE_WAIT_MS: u32 = 2_000;

static RESTARTING: AtomicBool = AtomicBool::new(false);

struct RestartGuard;

impl Drop for RestartGuard {
    fn drop(&mut self) {
        RESTARTING.store(false, Ordering::Release);
    }
}

/// Returns whether `path` is exactly `<windows_dir>\explorer.exe` (case-insensitive).
/// A same-named program anywhere else is not the Windows shell.
pub fn is_system_explorer(path: &str, windows_dir: &str) -> bool {
    let expected = normalize_exe_path(&format!(
        "{}\\explorer.exe",
        windows_dir.trim_end_matches(['\\', '/'])
    ));
    !windows_dir.trim().is_empty() && normalize_exe_path(path) == expected
}

/// Triggers an asynchronous restart of Windows Explorer in the current session.
/// Overlapping calls while a restart is already in progress are ignored.
pub fn restart_explorer() {
    if RESTARTING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let spawned = thread::Builder::new()
        .name("rtm-restart-explorer".to_owned())
        .spawn(|| {
            let _guard = RestartGuard;
            restart_explorer_blocking();
        });
    if spawned.is_err() {
        RESTARTING.store(false, Ordering::Release);
    }
}

fn restart_explorer_blocking() {
    let Some(my_session) = process_session_id(current_pid()) else {
        return;
    };

    let old = find_shell_tray_owner(my_session);
    if let Some(key) = old {
        terminate_explorer(key, my_session);
    }

    // Wait up to 3 s for Windows (`AutoRestartShell`) to bring Shell_TrayWnd back. A new
    // shell may reuse the old PID, so the creation time takes part in the comparison.
    let deadline = Instant::now() + AUTO_RESTART_WAIT;
    while Instant::now() < deadline {
        thread::sleep(POLL_INTERVAL);
        if let Some(new) = find_shell_tray_owner(my_session)
            && Some(new) != old
        {
            return;
        }
    }

    // Windows did not auto-restart the shell in time: launch `<WindowsDir>\explorer.exe`.
    launch_explorer();
}

fn current_pid() -> u32 {
    // SAFETY: GetCurrentProcessId takes no arguments and always returns a valid PID.
    unsafe { GetCurrentProcessId() }
}

fn process_session_id(pid: u32) -> Option<u32> {
    let mut session = 0u32;
    // SAFETY: `session` is writable; ProcessIdToSessionId returns non-zero on success.
    let ok = unsafe { ProcessIdToSessionId(pid, &mut session) };
    (ok != 0).then_some(session)
}

/// The identity (PID and creation time) of the process owning `Shell_TrayWnd`, when
/// it runs in `expected_session`.
fn find_shell_tray_owner(expected_session: u32) -> Option<ProcessKey> {
    // SAFETY: Static NUL-terminated class name; FindWindowW searches the current desktop.
    let hwnd = unsafe { FindWindowW(w!("Shell_TrayWnd"), null()) };
    if hwnd.is_null() {
        return None;
    }
    let mut pid = 0u32;
    // SAFETY: `hwnd` was returned by FindWindowW and `pid` is writable.
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    if pid == 0 || process_session_id(pid) != Some(expected_session) {
        return None;
    }
    actions::key_of_pid(pid).ok()
}

fn windows_directory() -> Option<String> {
    let mut dir = [0u16; 512];
    // SAFETY: `dir` is writable for its character capacity.
    let len = unsafe { GetWindowsDirectoryW(dir.as_mut_ptr(), dir.len() as u32) } as usize;
    (len > 0 && len < dir.len()).then(|| String::from_utf16_lossy(&dir[..len]))
}

fn handle_create_time(handle: HANDLE) -> Option<u64> {
    let (mut created, mut exited, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    // SAFETY: The handle is live and the four outputs are writable.
    let ok = unsafe { GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) };
    (ok != 0).then(|| (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

/// Terminate the shell process `key`, after confirming on the opened handle that it
/// is still the same process, in our session, and the Windows `explorer.exe`.
fn terminate_explorer(key: ProcessKey, session: u32) {
    // SAFETY: Opens the target process with minimal rights needed to verify its identity,
    // terminate it, and wait for exit.
    let handle = unsafe {
        OpenProcess(
            PROCESS_TERMINATE | PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            key.pid,
        )
    };
    if handle.is_null() {
        return;
    }

    // SAFETY: `handle` is live; GetProcessId reads its PID.
    let live_pid = unsafe { GetProcessId(handle) };
    let mut buf = vec![0u16; 32_768];
    let mut len = buf.len() as u32;
    // SAFETY: `handle` has PROCESS_QUERY_LIMITED_INFORMATION and `buf` is writable.
    let queried = unsafe {
        QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len)
    } != 0;
    let is_our_shell = queried
        && handle_create_time(handle) == Some(key.create_time)
        && process_session_id(live_pid) == Some(session)
        && windows_directory().is_some_and(|dir| {
            is_system_explorer(&String::from_utf16_lossy(&buf[..len as usize]), &dir)
        });

    if is_our_shell {
        // SAFETY: Confirmed this is the current session's shell `explorer.exe`.
        unsafe {
            if TerminateProcess(handle, 1) != 0 {
                WaitForSingleObject(handle, TERMINATE_WAIT_MS);
            }
        }
    }

    // SAFETY: `handle` was opened by OpenProcess above.
    unsafe { CloseHandle(handle) };
}

fn launch_explorer() {
    let exe_path = match windows_directory() {
        Some(base) => format!("{}\\explorer.exe", base.trim_end_matches(['\\', '/'])),
        None => r"C:\Windows\explorer.exe".to_owned(),
    };
    let app = wide(&exe_path);

    // An elevated Task Manager must not start an elevated shell: every program the
    // user opens afterwards would inherit administrator rights. If dropping the
    // elevation is impossible, leave the shell to Windows' own restart.
    if is_elevated() {
        let _ = launch::launch_unelevated(&app, None, None);
        return;
    }

    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut proc_info = PROCESS_INFORMATION::default();
    // SAFETY: `app` is NUL-terminated, `startup` has valid `cb`, and `proc_info` is writable.
    let created = unsafe {
        CreateProcessW(
            app.as_ptr(),
            null_mut(),
            null(),
            null(),
            0,
            0,
            null(),
            null(),
            &startup,
            &mut proc_info,
        )
    };
    if created != 0 {
        // SAFETY: Close both process and primary thread handles returned by CreateProcessW.
        unsafe {
            if !proc_info.hThread.is_null() {
                CloseHandle(proc_info.hThread);
            }
            if !proc_info.hProcess.is_null() {
                CloseHandle(proc_info.hProcess);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_only_the_windows_explorer_path() {
        let dir = r"C:\Windows";
        assert!(is_system_explorer(r"C:\Windows\explorer.exe", dir));
        assert!(is_system_explorer(r"c:\WINDOWS\Explorer.EXE", dir));
        assert!(is_system_explorer(r"\\?\C:\Windows\explorer.exe", dir));
        assert!(is_system_explorer(
            r"C:\Windows\explorer.exe",
            r"C:\Windows\"
        ));
        assert!(!is_system_explorer(r"C:\Windows\System32\notepad.exe", dir));
        assert!(!is_system_explorer(r"C:\Tools\explorer.exe", dir));
        assert!(!is_system_explorer(r"C:\Windows\Tools\explorer.exe", dir));
        assert!(!is_system_explorer(r"C:\Tools\myexplorer.exe", dir));
        assert!(!is_system_explorer(r"explorer.exe", dir));
        assert!(!is_system_explorer(r"\explorer.exe", ""));
    }
}
