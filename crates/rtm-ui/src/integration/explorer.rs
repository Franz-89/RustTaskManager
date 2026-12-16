//! Restarts Windows Explorer (`explorer.exe`) in the current user session.
//!
//! Terminates only the shell process owning `Shell_TrayWnd` in the current session, waits up
//! to 3 seconds for Windows (`AutoRestartShell`) to relaunch it, and starts `explorer.exe`
//! directly if it does not reappear on its own.

use crate::strings::wide;
use std::{
    mem::size_of,
    ptr::{null, null_mut},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::CloseHandle,
        System::{
            RemoteDesktop::ProcessIdToSessionId,
            SystemInformation::GetWindowsDirectoryW,
            Threading::{
                CreateProcessW, GetCurrentProcessId, OpenProcess, PROCESS_INFORMATION,
                PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
                PROCESS_TERMINATE, QueryFullProcessImageNameW, STARTUPINFOW, TerminateProcess,
                WaitForSingleObject,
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

/// Returns whether a full image path refers to `explorer.exe` (case-insensitive).
pub fn is_explorer_image(path: &str) -> bool {
    let file_name = path
        .trim()
        .trim_matches('"')
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or("");
    file_name.eq_ignore_ascii_case("explorer.exe")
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

    let old_pid = find_shell_tray_pid_in_session(my_session);
    if let Some(pid) = old_pid {
        terminate_explorer_pid(pid);
    }

    // Wait up to 3 s for Windows (`AutoRestartShell`) to bring Shell_TrayWnd back.
    let deadline = Instant::now() + AUTO_RESTART_WAIT;
    while Instant::now() < deadline {
        thread::sleep(POLL_INTERVAL);
        if let Some(new_pid) = find_shell_tray_pid_in_session(my_session)
            && Some(new_pid) != old_pid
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

fn find_shell_tray_pid_in_session(expected_session: u32) -> Option<u32> {
    // SAFETY: Static NUL-terminated class name; FindWindowW searches the current desktop.
    let hwnd = unsafe { FindWindowW(w!("Shell_TrayWnd"), null()) };
    if hwnd.is_null() {
        return None;
    }
    let mut pid = 0u32;
    // SAFETY: `hwnd` was returned by FindWindowW and `pid` is writable.
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    if pid == 0 {
        return None;
    }
    (process_session_id(pid) == Some(expected_session)).then_some(pid)
}

fn terminate_explorer_pid(pid: u32) {
    // SAFETY: Opens the target process with minimal rights needed to verify its image name,
    // terminate it, and wait for exit.
    let handle = unsafe {
        OpenProcess(
            PROCESS_TERMINATE | PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            pid,
        )
    };
    if handle.is_null() {
        return;
    }

    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: `handle` has PROCESS_QUERY_LIMITED_INFORMATION and `buf` is writable.
    let ok = unsafe {
        QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len)
    };
    let is_explorer = ok != 0 && {
        let image = String::from_utf16_lossy(&buf[..(len as usize).min(buf.len())]);
        is_explorer_image(&image)
    };

    if is_explorer {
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
    let mut dir = [0u16; 512];
    // SAFETY: `dir` is writable for its character capacity.
    let len = unsafe { GetWindowsDirectoryW(dir.as_mut_ptr(), dir.len() as u32) } as usize;
    let exe_path = if len > 0 && len < dir.len() {
        let base = String::from_utf16_lossy(&dir[..len]);
        format!("{}\\explorer.exe", base.trim_end_matches(['\\', '/']))
    } else {
        r"C:\Windows\explorer.exe".to_owned()
    };

    let app = wide(&exe_path);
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
    fn recognizes_explorer_image_paths() {
        assert!(is_explorer_image(r"C:\Windows\explorer.exe"));
        assert!(is_explorer_image(r"C:\WINDOWS\Explorer.EXE"));
        assert!(is_explorer_image(r#""C:\Windows\explorer.exe""#));
        assert!(!is_explorer_image(r"C:\Windows\System32\notepad.exe"));
        assert!(!is_explorer_image(r"C:\Tools\myexplorer.exe"));
    }
}
