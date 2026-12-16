//! Windows desktop integration: single instance, IFEO replacement, tray icon,
//! compact mode, Run New Task dialog, Restart Explorer, and About dialog.

pub mod about;
pub mod args;
pub mod compact;
pub mod explorer;
pub mod ifeo;
pub mod run_task;
pub mod single_instance;
pub mod tray;

use crate::strings::wide;
use std::{
    mem::size_of,
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Foundation::{CloseHandle, HWND},
        Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation},
        System::Threading::{GetCurrentProcess, OpenProcessToken},
        UI::{
            Controls::{
                TASKDIALOG_BUTTON, TASKDIALOG_COMMON_BUTTON_FLAGS, TASKDIALOGCONFIG,
                TASKDIALOGCONFIG_0, TD_ERROR_ICON, TD_INFORMATION_ICON, TD_WARNING_ICON,
                TDCBF_CANCEL_BUTTON, TDCBF_OK_BUTTON, TDF_ALLOW_DIALOG_CANCELLATION, TaskDialog,
                TaskDialogIndirect,
            },
            WindowsAndMessaging::IDCANCEL,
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

/// Displays a simple TaskDialog with an OK button and the chosen system icon.
pub fn show_task_dialog(owner: HWND, title: &str, instruction: &str, content: &str, icon: PCWSTR) {
    let title = wide(title);
    let instruction = wide(instruction);
    let content = wide(content);
    // SAFETY: All wide strings are NUL-terminated and live across the synchronous TaskDialog call.
    unsafe {
        TaskDialog(
            owner,
            null_mut(),
            title.as_ptr(),
            instruction.as_ptr(),
            content.as_ptr(),
            TDCBF_OK_BUTTON,
            icon,
            null_mut(),
        );
    }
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
