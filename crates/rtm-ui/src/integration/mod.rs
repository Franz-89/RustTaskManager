//! Windows desktop integration: single instance, IFEO replacement, tray icon,
//! compact mode, Run New Task dialog, Restart Explorer, and About dialog.

pub mod about;
pub mod args;
pub mod autostart;
pub mod compact;
pub mod explorer;
pub mod ifeo;
pub mod install;
pub mod launch;
pub mod run_task;
pub mod self_update;
pub mod single_instance;
pub mod tray;

use crate::strings::wide;
use std::{
    ffi::OsString,
    mem::size_of,
    os::windows::ffi::OsStringExt,
    path::PathBuf,
    ptr::{null, null_mut},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use windows_sys::{
    Win32::{
        Foundation::{CloseHandle, HWND},
        Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation},
        System::{
            Com::{
                COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
            },
            SystemInformation::GetSystemDirectoryW,
            Threading::{GetCurrentProcess, OpenProcessToken},
        },
        UI::{
            Controls::{
                PFTASKDIALOGCALLBACK, TASKDIALOG_BUTTON, TASKDIALOG_COMMON_BUTTON_FLAGS,
                TASKDIALOGCONFIG, TASKDIALOGCONFIG_0, TD_ERROR_ICON, TD_INFORMATION_ICON,
                TD_WARNING_ICON, TDCBF_CANCEL_BUTTON, TDCBF_OK_BUTTON,
                TDF_ALLOW_DIALOG_CANCELLATION, TDN_CREATED, TaskDialogIndirect,
            },
            WindowsAndMessaging::{
                BringWindowToTop, HWND_NOTOPMOST, HWND_TOPMOST, IDCANCEL, PostMessageW, SWP_NOMOVE,
                SWP_NOSIZE, SetForegroundWindow, SetWindowPos, WM_APP,
            },
        },
    },
    core::PCWSTR,
};

/// Returns whether the current process is running with an elevated administrator token.
pub fn is_elevated() -> bool {
    let mut token = null_mut();
    // SAFETY: GetCurrentProcess returns a valid pseudo-handle and `token` is writable.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return false;
    }
    let mut elevation = TOKEN_ELEVATION::default();
    let mut returned = 0u32;
    // SAFETY: `token` is a live handle with TOKEN_QUERY access and `elevation` is writable.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            (&mut elevation as *mut TOKEN_ELEVATION).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        )
    };
    // SAFETY: `token` was opened by OpenProcessToken above and is owned exclusively here.
    unsafe { CloseHandle(token) };
    ok != 0 && elevation.TokenIsElevated != 0
}

/// TaskDialog callback that brings the dialog to the foreground once it exists.
unsafe extern "system" fn raise_dialog_callback(
    hwnd: HWND,
    msg: u32,
    _wparam: usize,
    _lparam: isize,
    _data: isize,
) -> i32 {
    if msg == TDN_CREATED as u32 {
        // SAFETY: `hwnd` is the live TaskDialog window passed by the notification.
        unsafe {
            SetForegroundWindow(hwnd);
            BringWindowToTop(hwnd);
            // The foreground lock may refuse the calls above: a momentary topmost state still
            // puts the dialog in front of the other windows.
            SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
            SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        }
    }
    0
}

/// The callback to put in `pfCallback`: an owner-less dialog (one opened by a launch with no
/// window, e.g. from Windows' "Installed apps") is raised to the foreground so it does not
/// appear behind other windows; owned dialogs keep the default behavior.
pub fn raise_if_ownerless(owner: HWND) -> PFTASKDIALOGCALLBACK {
    owner.is_null().then_some(raise_dialog_callback as _)
}

/// Displays a simple TaskDialog with an OK button and the chosen system icon.
pub fn show_task_dialog(owner: HWND, title: &str, instruction: &str, content: &str, icon: PCWSTR) {
    let title = wide(title);
    let instruction = wide(instruction);
    let content = wide(content);
    let config = TASKDIALOGCONFIG {
        cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
        hwndParent: owner,
        dwFlags: TDF_ALLOW_DIALOG_CANCELLATION,
        dwCommonButtons: TDCBF_OK_BUTTON as TASKDIALOG_COMMON_BUTTON_FLAGS,
        pszWindowTitle: title.as_ptr(),
        Anonymous1: TASKDIALOGCONFIG_0 { pszMainIcon: icon },
        pszMainInstruction: instruction.as_ptr(),
        pszContent: content.as_ptr(),
        pfCallback: raise_if_ownerless(owner),
        ..Default::default()
    };
    // SAFETY: `config` and all wide strings are NUL-terminated and live across the synchronous call.
    unsafe { TaskDialogIndirect(&config, null_mut(), null_mut(), null_mut()) };
}

pub fn show_info_dialog(owner: HWND, title: &str, instruction: &str, content: &str) {
    show_task_dialog(owner, title, instruction, content, TD_INFORMATION_ICON);
}

pub fn show_error_dialog(owner: HWND, title: &str, instruction: &str, content: &str) {
    show_task_dialog(owner, title, instruction, content, TD_ERROR_ICON);
}

/// Displays a confirmation TaskDialog with a custom primary action button and Cancel.
/// Returns `true` only if the user chooses the primary action button.
pub fn confirm_task_dialog(
    owner: HWND,
    title: &str,
    instruction: &str,
    content: &str,
    confirm_label: &str,
    default_cancel: bool,
) -> bool {
    const CONFIRM_ID: i32 = 1001;
    let title = wide(title);
    let instruction = wide(instruction);
    let content = wide(content);
    let confirm_text = wide(confirm_label);
    let buttons = [TASKDIALOG_BUTTON {
        nButtonID: CONFIRM_ID,
        pszButtonText: confirm_text.as_ptr(),
    }];
    let config = TASKDIALOGCONFIG {
        cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
        hwndParent: owner,
        dwFlags: TDF_ALLOW_DIALOG_CANCELLATION,
        dwCommonButtons: TDCBF_CANCEL_BUTTON as TASKDIALOG_COMMON_BUTTON_FLAGS,
        pszWindowTitle: title.as_ptr(),
        Anonymous1: TASKDIALOGCONFIG_0 {
            pszMainIcon: TD_WARNING_ICON,
        },
        pszMainInstruction: instruction.as_ptr(),
        pszContent: content.as_ptr(),
        cButtons: buttons.len() as u32,
        pButtons: buttons.as_ptr(),
        nDefaultButton: if default_cancel { IDCANCEL } else { CONFIRM_ID },
        pfCallback: raise_if_ownerless(owner),
        ..Default::default()
    };
    let mut pressed = 0i32;
    // SAFETY: `config`, `buttons`, and all wide strings remain alive across TaskDialogIndirect.
    let hr = unsafe { TaskDialogIndirect(&config, &mut pressed, null_mut(), null_mut()) };
    hr >= 0 && pressed == CONFIRM_ID
}

/// Formats a Win32 error code into a readable system message.
pub fn format_win32_error(code: u32) -> String {
    std::io::Error::from_raw_os_error(code as i32).to_string()
}

/// Returns `None` if `text` is empty, otherwise its NUL-terminated UTF-16 vector.
pub fn wide_opt(text: &str) -> Option<Vec<u16>> {
    (!text.is_empty()).then(|| wide(text))
}

/// Helper returning a pointer or null for an optional wide string buffer.
pub fn wide_ptr(buf: &Option<Vec<u16>>) -> PCWSTR {
    buf.as_ref().map_or(null(), |v| v.as_ptr())
}

/// Posted to the main window when a worker thread queued an error to show.
pub const ASYNC_RESULT: u32 = WM_APP + 40;

struct AsyncError {
    title: String,
    instruction: String,
    content: String,
}

static ASYNC_ERRORS: Mutex<Vec<AsyncError>> = Mutex::new(Vec::new());

/// Queue an error dialog from a worker thread. `owner` is the main window handle
/// as an integer; the UI thread shows the dialog when it handles [`ASYNC_RESULT`].
pub fn post_error(owner: isize, title: &str, instruction: &str, content: &str) {
    if let Ok(mut errors) = ASYNC_ERRORS.lock() {
        errors.push(AsyncError {
            title: title.to_owned(),
            instruction: instruction.to_owned(),
            content: content.to_owned(),
        });
    }
    // SAFETY: The message carries no pointers and posting to a closed window fails.
    unsafe { PostMessageW(owner as HWND, ASYNC_RESULT, 0, 0) };
}

/// Posted to the main window when a worker finished (done, cancelled or failed): the
/// Settings page reads the registry again.
pub const SETTINGS_REFRESH: u32 = WM_APP + 41;

/// Tells the UI thread that a worker is over. `owner` is the main window handle as an integer.
pub fn post_settings_refresh(owner: isize) {
    // SAFETY: The message carries no pointers and posting to a closed window fails.
    unsafe { PostMessageW(owner as HWND, SETTINGS_REFRESH, 0, 0) };
}

/// Show the errors queued by worker threads. Called on the UI thread.
pub fn show_pending_errors(owner: HWND) {
    let errors = ASYNC_ERRORS
        .lock()
        .map(|mut errors| std::mem::take(&mut *errors))
        .unwrap_or_default();
    for error in errors {
        show_error_dialog(owner, &error.title, &error.instruction, &error.content);
    }
}

/// `%SystemRoot%\System32`, from the system rather than the environment. Elevated helpers
/// work from it, so that no folder they may delete is their current directory.
pub fn system_dir() -> Option<PathBuf> {
    let mut buffer = [0u16; 260];
    // SAFETY: The buffer is writable for its stated length.
    let len = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    (len > 0 && len < buffer.len()).then(|| PathBuf::from(OsString::from_wide(&buffer[..len])))
}

/// An elevated change (install, uninstall or the IFEO switch) is running.
static ELEVATED_WORK: AtomicBool = AtomicBool::new(false);

/// The one elevated change allowed at a time: two helpers at once could each undo what the
/// other wrote. Dropping it (a panic included) lets the next one start.
#[must_use]
pub struct ElevatedWork(());

impl ElevatedWork {
    /// `None` while another elevated change is running.
    pub fn try_begin() -> Option<Self> {
        ELEVATED_WORK
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
            .then_some(Self(()))
    }
}

impl Drop for ElevatedWork {
    fn drop(&mut self) {
        ELEVATED_WORK.store(false, Ordering::Release);
    }
}

/// Initializes COM as a single-threaded apartment for the current thread, as the
/// shell APIs require, and balances the call on drop.
pub struct ComGuard(bool);

impl ComGuard {
    pub fn init() -> Self {
        // SAFETY: The reserved argument is null; a failed call is not balanced on drop.
        let result = unsafe {
            CoInitializeEx(
                null(),
                (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
            )
        };
        Self(result >= 0)
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: Balances the successful CoInitializeEx call on this thread.
            unsafe { CoUninitialize() };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_elevated_change_at_a_time_and_a_panic_releases_it() {
        let first = ElevatedWork::try_begin().expect("free at first");
        // An install and an IFEO toggle share the lock.
        assert!(ElevatedWork::try_begin().is_none());
        let result = std::panic::catch_unwind(move || {
            let _held = first;
            panic!("flow failed");
        });
        assert!(result.is_err());
        assert!(ElevatedWork::try_begin().is_some());
    }
}
