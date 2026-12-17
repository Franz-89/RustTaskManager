//! "Run new task…" native modal dialog with `SHAutoComplete`, admin checkbox, Browse…,
//! and `ShellExecuteExW` launching with TaskDialog error reporting.

use super::{
    ComGuard, ifeo::expand_environment, is_elevated, launch, post_error, wide_opt, wide_ptr,
};
use crate::{
    metrics::Dpi,
    strings::{Key, Language, wide},
    theme::Theme,
};
use std::{
    cell::RefCell,
    io,
    mem::size_of,
    path::Path,
    ptr::{null, null_mut},
    sync::Once,
    thread,
};
use windows_sys::{
    Win32::{
        Foundation::{ERROR_CANCELLED, GetLastError, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{
            CLEARTYPE_QUALITY, COLOR_BTNFACE, CreateFontW, DEFAULT_CHARSET, DeleteObject,
            FW_NORMAL, HFONT, UpdateWindow,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::{
                BST_CHECKED,
                Dialogs::{
                    GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST,
                    OPENFILENAMEW,
                },
                EM_SETLIMITTEXT,
            },
            HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow},
            Input::KeyboardAndMouse::{EnableWindow, SetFocus},
            Shell::{
                SEE_MASK_DOENVSUBST, SEE_MASK_FLAG_NO_UI, SHACF_FILESYSTEM, SHACF_URLALL,
                SHAutoComplete, SHELLEXECUTEINFOW, ShellExecuteExW,
            },
            WindowsAndMessaging::*,
        },
    },
    core::PCWSTR,
    w,
};

const DIALOG_CLASS: PCWSTR = w!("RustTaskManagerRunTaskDialog");
const ID_EDIT: usize = 101;
const ID_ADMIN_CHECK: usize = 102;
const ID_BROWSE: usize = 103;
const MAX_COMMAND_LEN: usize = 2048;

static REGISTER_CLASS: Once = Once::new();

struct DialogState {
    edit: HWND,
    admin_check: HWND,
    ok_button: HWND,
    font: HFONT,
    language: Language,
    done: bool,
    accepted: bool,
    command: String,
    as_admin: bool,
}

impl Drop for DialogState {
    fn drop(&mut self) {
        if !self.font.is_null() {
            // SAFETY: `self.font` was created by CreateFontW and is no longer referenced once
            // the dialog and its child controls have been destroyed.
            unsafe { DeleteObject(self.font) };
            self.font = null_mut();
        }
    }
}

/// Splits a user-entered command string into `(file, parameters)` suitable for `ShellExecuteExW`.
pub fn split_command_line(input: &str) -> Option<(String, String)> {
    split_command_line_with_exists(input, |path| Path::new(path).exists())
}

fn split_command_line_with_exists(
    input: &str,
    exists: impl Fn(&str) -> bool,
) -> Option<(String, String)> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Some(rest) = trimmed.strip_prefix('"') {
        if let Some(end_quote) = rest.find('"') {
            let file = rest[..end_quote].trim();
            let params = rest[end_quote + 1..].trim();
            if file.is_empty() {
                return None;
            }
            return Some((file.to_owned(), params.to_owned()));
        }
        let unquoted = rest.trim();
        return (!unquoted.is_empty()).then(|| (unquoted.to_owned(), String::new()));
    }

    // If the entire unquoted string points to an existing file or folder (e.g. a path with
    // spaces pasted without quotes), launch it directly with no parameters.
    if exists(trimmed) {
        return Some((trimmed.to_owned(), String::new()));
    }

    match trimmed.find(char::is_whitespace) {
        Some(split) => {
            let file = trimmed[..split].trim();
            let params = trimmed[split..].trim();
            Some((file.to_owned(), params.to_owned()))
        }
        None => Some((trimmed.to_owned(), String::new())),
    }
}

/// Shows the native modal "Run new task…" dialog and launches the requested command on OK.
pub fn show_run_task_dialog(owner: HWND, language: Language, theme: Theme) {
    let Some((command, as_admin)) = run_modal_dialog(owner, language, theme) else {
        return;
    };
    launch_task(owner, command, as_admin, language);
}

fn run_modal_dialog(owner: HWND, language: Language, theme: Theme) -> Option<(String, bool)> {
    // SAFETY: GetModuleHandleW(null()) returns this executable's HINSTANCE.
    let instance = unsafe { GetModuleHandleW(null()) };
    if instance.is_null() {
        return None;
    }

    REGISTER_CLASS.call_once(|| {
        // SAFETY: Standard WNDCLASSEXW registration with static class name and system cursor.
        unsafe {
            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(dialog_proc),
                hInstance: instance,
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                hbrBackground: (COLOR_BTNFACE + 1) as _,
                lpszClassName: DIALOG_CLASS,
                ..Default::default()
            };
            RegisterClassExW(&class);
        }
    });

    // SAFETY: `owner` is a live top-level HWND on this UI thread.
    let dpi = Dpi::new(unsafe { GetDpiForWindow(owner) });
    let client_w = dpi.pixels(420.0);
    let client_h = dpi.pixels(156.0);
    let style = WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
    let ex_style = WS_EX_DLGMODALFRAME;

    let mut frame = RECT {
        left: 0,
        top: 0,
        right: client_w,
        bottom: client_h,
    };
    // SAFETY: `frame` is writable and dpi is valid.
    unsafe { AdjustWindowRectExForDpi(&mut frame, style, 0, ex_style, dpi.value()) };
    let win_w = frame.right - frame.left;
    let win_h = frame.bottom - frame.top;

    let mut owner_rect = RECT::default();
    // SAFETY: `owner` is live and `owner_rect` is writable.
    unsafe { GetWindowRect(owner, &mut owner_rect) };
    let x = owner_rect.left + ((owner_rect.right - owner_rect.left) - win_w) / 2;
    let y = owner_rect.top + ((owner_rect.bottom - owner_rect.top) - win_h) / 2;

    let title = wide(language.get(Key::RunTaskTitle));
    // SAFETY: DIALOG_CLASS was registered above and `title` is NUL-terminated.
    let dlg = unsafe {
        CreateWindowExW(
            ex_style,
            DIALOG_CLASS,
            title.as_ptr(),
            style,
            x,
            y,
            win_w,
            win_h,
            owner,
            null_mut(),
            instance,
            null(),
        )
    };
    if dlg.is_null() {
        return None;
    }

    theme.apply_title_bar(dlg);

    // SAFETY: Creates a standard UI font scaled to the owner's monitor DPI.
    let font = unsafe {
        CreateFontW(
            -dpi.pixels(12.0),
            0,
            0,
            0,
            FW_NORMAL as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            0,
            0,
            CLEARTYPE_QUALITY as u32,
            0,
            w!("Segoe UI"),
        )
    };

    let pad = dpi.pixels(14.0);
    let inner_w = client_w - 2 * pad;

    let prompt_text = wide(language.get(Key::RunTaskPrompt));
    let prompt = create_child(
        dlg,
        instance,
        w!("STATIC"),
        prompt_text.as_ptr(),
        WS_CHILD | WS_VISIBLE,
        0,
        pad,
        pad,
        inner_w,
        dpi.pixels(34.0),
        0,
        font,
    );
    let _ = prompt;

    let open_label_text = wide(language.get(Key::RunTaskOpen));
    let label_w = dpi.pixels(48.0);
    let edit_y = pad + dpi.pixels(42.0);
    let edit_h = dpi.pixels(24.0);
    let _ = create_child(
        dlg,
        instance,
        w!("STATIC"),
        open_label_text.as_ptr(),
        WS_CHILD | WS_VISIBLE,
        0,
        pad,
        edit_y + dpi.pixels(4.0),
        label_w,
        dpi.pixels(18.0),
        0,
        font,
    );

    let edit = create_child(
        dlg,
        instance,
        w!("EDIT"),
        w!(""),
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL as u32,
        WS_EX_CLIENTEDGE,
        pad + label_w,
        edit_y,
        inner_w - label_w,
        edit_h,
        ID_EDIT,
        font,
    );
    if !edit.is_null() {
        // SAFETY: `edit` is a live EDIT control and COM is initialized on the UI thread.
        unsafe {
            SendMessageW(edit, EM_SETLIMITTEXT, MAX_COMMAND_LEN, 0);
            SHAutoComplete(edit, SHACF_FILESYSTEM | SHACF_URLALL);
        }
    }

    let check_text = wide(language.get(Key::RunTaskAdmin));
    let check_y = edit_y + edit_h + dpi.pixels(12.0);
    let admin_check = create_child(
        dlg,
        instance,
        w!("BUTTON"),
        check_text.as_ptr(),
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_AUTOCHECKBOX as u32,
        0,
        pad + label_w,
        check_y,
        inner_w - label_w,
        dpi.pixels(20.0),
        ID_ADMIN_CHECK,
        font,
    );

    let btn_w = dpi.pixels(82.0);
    let btn_h = dpi.pixels(26.0);
    let btn_gap = dpi.pixels(8.0);
    let btn_y = client_h - pad - btn_h;
    let browse_x = client_w - pad - btn_w;
    let cancel_x = browse_x - btn_gap - btn_w;
    let ok_x = cancel_x - btn_gap - btn_w;

    let ok_text = wide(language.get(Key::Ok));
    let ok_button = create_child(
        dlg,
        instance,
        w!("BUTTON"),
        ok_text.as_ptr(),
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
        0,
        ok_x,
        btn_y,
        btn_w,
        btn_h,
        IDOK as usize,
        font,
    );
    let cancel_text = wide(language.get(Key::Cancel));
    let _ = create_child(
        dlg,
        instance,
        w!("BUTTON"),
        cancel_text.as_ptr(),
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_PUSHBUTTON as u32,
        0,
        cancel_x,
        btn_y,
        btn_w,
        btn_h,
        IDCANCEL as usize,
        font,
    );
    let browse_text = wide(language.get(Key::Browse));
    let _ = create_child(
        dlg,
        instance,
        w!("BUTTON"),
        browse_text.as_ptr(),
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_PUSHBUTTON as u32,
        0,
        browse_x,
        btn_y,
        btn_w,
        btn_h,
        ID_BROWSE,
        font,
    );

    if !ok_button.is_null() {
        // SAFETY: OK starts disabled until the user enters text in the edit control.
        unsafe { EnableWindow(ok_button, 0) };
    }

    let state = RefCell::new(DialogState {
        edit,
        admin_check,
        ok_button,
        font,
        language,
        done: false,
        accepted: false,
        command: String::new(),
        as_admin: false,
    });

    // SAFETY: `state` stays on this stack frame until userdata is cleared and `dlg` is destroyed.
    unsafe {
        SetWindowLongPtrW(
            dlg,
            GWLP_USERDATA,
            (&state as *const RefCell<DialogState>) as isize,
        );
        EnableWindow(owner, 0);
        ShowWindow(dlg, SW_SHOWNORMAL);
        UpdateWindow(dlg);
        if !edit.is_null() {
            SetFocus(edit);
        }
    }

    let mut msg = MSG::default();
    let mut quit_code: Option<i32> = None;
    while !state.borrow().done {
        // SAFETY: Standard nested modal message loop on the UI thread.
        let status = unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) };
        if status <= 0 {
            if status == 0 {
                quit_code = Some(msg.wParam as i32);
            }
            break;
        }
        // SAFETY: IsDialogMessageW handles Tab, Enter, and Esc navigation for the modal dialog.
        if unsafe { IsDialogMessageW(dlg, &msg) } == 0 {
            // SAFETY: Dispatches messages not consumed by IsDialogMessageW.
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    // SAFETY: Re-enable the owner BEFORE destroying the modal dialog so focus returns cleanly
    // to the main window rather than dropping behind other windows.
    unsafe {
        EnableWindow(owner, 1);
        SetForegroundWindow(owner);
        if IsWindow(dlg) != 0 {
            SetWindowLongPtrW(dlg, GWLP_USERDATA, 0);
            DestroyWindow(dlg);
        }
    }
    if let Some(code) = quit_code {
        // SAFETY: Re-post WM_QUIT so the main message loop terminates cleanly.
        unsafe { PostQuitMessage(code) };
    }

    let mut state = state.into_inner();
    state
        .accepted
        .then(|| (std::mem::take(&mut state.command), state.as_admin))
}

#[allow(clippy::too_many_arguments)]
fn create_child(
    parent: HWND,
    instance: windows_sys::Win32::Foundation::HINSTANCE,
    class: PCWSTR,
    text: PCWSTR,
    style: u32,
    ex_style: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: usize,
    font: HFONT,
) -> HWND {
    // SAFETY: `parent` is live and `class`/`text` are NUL-terminated strings.
    let hwnd = unsafe {
        CreateWindowExW(
            ex_style,
            class,
            text,
            style,
            x,
            y,
            w,
            h,
            parent,
            id as HMENU,
            instance,
            null(),
        )
    };
    if !hwnd.is_null() && !font.is_null() {
        // SAFETY: Sets the shared dialog font on the newly created child control.
        unsafe { SendMessageW(hwnd, WM_SETFONT, font as WPARAM, 0) };
    }
    hwnd
}

fn with_dialog_state<T>(hwnd: HWND, f: impl FnOnce(&mut DialogState) -> T) -> Option<T> {
    // SAFETY: The only nonzero userdata installed on this dialog HWND is `&RefCell<DialogState>`.
    let cell = unsafe {
        (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<DialogState>).as_ref()?
    };
    let mut state = cell.try_borrow_mut().ok()?;
    Some(f(&mut state))
}

extern "system" fn dialog_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_COMMAND => {
            let id = wparam & 0xffff;
            let code = (wparam >> 16) as u32;
            match id {
                x if x == IDOK as usize => {
                    // Read the controls before borrowing the state mutably, so no
                    // window message is sent while the borrow is held.
                    if let Some((edit, admin_check)) =
                        with_dialog_state(hwnd, |state| (state.edit, state.admin_check))
                    {
                        let text = read_edit_text(edit);
                        // SAFETY: `admin_check` is a live checkbox button.
                        let as_admin = unsafe { SendMessageW(admin_check, BM_GETCHECK, 0, 0) }
                            == BST_CHECKED as isize;
                        if !text.trim().is_empty() {
                            with_dialog_state(hwnd, |state| {
                                state.command = text;
                                state.as_admin = as_admin;
                                state.accepted = true;
                                state.done = true;
                            });
                        }
                    }
                    return 0;
                }
                x if x == IDCANCEL as usize => {
                    with_dialog_state(hwnd, |state| state.done = true);
                    return 0;
                }
                ID_BROWSE => {
                    let language = with_dialog_state(hwnd, |state| state.language);
                    if let Some(language) = language
                        && let Some(path) = browse_for_program(hwnd, language)
                    {
                        let quoted = if path.contains(' ') {
                            format!("\"{path}\"")
                        } else {
                            path
                        };
                        let wide_path = wide(&quoted);
                        // Copy the handles out first: SetWindowTextW sends EN_CHANGE back
                        // to this procedure, which must find the state unborrowed.
                        if let Some((edit, ok_button)) =
                            with_dialog_state(hwnd, |state| (state.edit, state.ok_button))
                        {
                            // SAFETY: Sets the chosen file path into the live EDIT control.
                            unsafe {
                                SetWindowTextW(edit, wide_path.as_ptr());
                                EnableWindow(ok_button, 1);
                                SetFocus(edit);
                            }
                        }
                    }
                    return 0;
                }
                ID_EDIT if code == EN_CHANGE => {
                    if let Some((edit, ok_button)) =
                        with_dialog_state(hwnd, |state| (state.edit, state.ok_button))
                    {
                        let non_empty = !read_edit_text(edit).trim().is_empty();
                        // SAFETY: Updates OK button enabled state in sync with the edit box.
                        unsafe { EnableWindow(ok_button, i32::from(non_empty)) };
                    }
                    return 0;
                }
                _ => {}
            }
        }
        WM_CLOSE => {
            with_dialog_state(hwnd, |state| state.done = true);
            return 0;
        }
        _ => {}
    }
    // SAFETY: Delegates unhandled dialog messages to DefWindowProcW.
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

fn read_edit_text(edit: HWND) -> String {
    if edit.is_null() {
        return String::new();
    }
    let mut buf = [0u16; MAX_COMMAND_LEN + 1];
    // SAFETY: `edit` is live and `buf` is writable for its full length.
    let len = unsafe { GetWindowTextW(edit, buf.as_mut_ptr(), buf.len() as i32) }.max(0) as usize;
    String::from_utf16_lossy(&buf[..len])
}

fn browse_for_program(owner: HWND, language: Language) -> Option<String> {
    let mut file_buf = [0u16; 1024];
    let mut filter: Vec<u16> = Vec::new();
    filter.extend(language.get(Key::RunTaskFilterPrograms).encode_utf16());
    filter.push(0);
    filter.extend("*.exe;*.bat;*.cmd;*.msc;*.com".encode_utf16());
    filter.push(0);
    filter.extend(language.get(Key::RunTaskFilterAll).encode_utf16());
    filter.push(0);
    filter.extend("*.*".encode_utf16());
    filter.push(0);
    filter.push(0);

    let title = wide(language.get(Key::Browse));
    let mut ofn = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: filter.as_ptr(),
        nFilterIndex: 1,
        lpstrFile: file_buf.as_mut_ptr(),
        nMaxFile: file_buf.len() as u32,
        lpstrTitle: title.as_ptr(),
        Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };

    // SAFETY: `ofn` and its buffers stay live across the synchronous modal file dialog.
    if unsafe { GetOpenFileNameW(&mut ofn) } == 0 {
        return None;
    }
    let len = file_buf
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(file_buf.len());
    let path = String::from_utf16_lossy(&file_buf[..len]);
    (!path.is_empty()).then_some(path)
}

/// How a task is started given the "administrative privileges" box and our own elevation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Route {
    /// Ask for elevation (UAC) through the `runas` verb.
    Elevate,
    /// This process is elevated but the task must not be: start it through the shell.
    DropElevation,
    /// Start it with this process's own rights.
    Plain,
}

fn route(as_admin: bool, self_elevated: bool) -> Route {
    match (as_admin, self_elevated) {
        (true, _) => Route::Elevate,
        (false, true) => Route::DropElevation,
        (false, false) => Route::Plain,
    }
}

/// Launches the task on a worker thread: resolving the command touches the file
/// system (possibly a dead network share) and starting it can wait for UAC or shell
/// extensions. Failures come back to the UI thread as a queued error dialog.
fn launch_task(owner: HWND, input: String, as_admin: bool, language: Language) {
    let owner_id = owner as isize;
    let title = language.get(Key::RunTaskTitle);
    let failure = language.get(Key::RunTaskErrorTitle);
    let _ = thread::Builder::new()
        .name("rtm-run-task".to_owned())
        .spawn(move || {
            let _com = ComGuard::init();
            let Some((file, params)) = split_command_line(&input) else {
                return;
            };
            if let Err(error) = start_task(owner_id as HWND, &file, &params, as_admin)
                && error.raw_os_error() != Some(ERROR_CANCELLED as i32)
            {
                post_error(
                    owner_id,
                    title,
                    &format!("{failure} {file}"),
                    &error.to_string(),
                );
            }
        });
}

fn start_task(owner: HWND, file: &str, params: &str, as_admin: bool) -> io::Result<()> {
    match route(as_admin, is_elevated()) {
        Route::DropElevation => {
            // The shell does not expand environment variables for us here.
            let file = wide(&expand_environment(file).unwrap_or_else(|| file.to_owned()));
            let params = wide_opt(&expand_environment(params).unwrap_or_else(|| params.to_owned()));
            launch::open_unelevated(&file, params.as_deref(), None).map(|_| ())
        }
        route => {
            let file_w = wide(file);
            let params_w = wide_opt(params);
            let verb = if route == Route::Elevate {
                w!("runas")
            } else {
                null()
            };
            let mut info = SHELLEXECUTEINFOW {
                cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
                fMask: SEE_MASK_FLAG_NO_UI | SEE_MASK_DOENVSUBST,
                hwnd: owner,
                lpVerb: verb,
                lpFile: file_w.as_ptr(),
                lpParameters: wide_ptr(&params_w),
                nShow: SW_SHOWNORMAL,
                ..Default::default()
            };
            // SAFETY: `info` is initialized and all string buffers live across ShellExecuteExW.
            if unsafe { ShellExecuteExW(&mut info) } == 0 {
                // SAFETY: Reads the Win32 error set by ShellExecuteExW.
                Err(io::Error::from_raw_os_error(
                    unsafe { GetLastError() } as i32
                ))
            } else {
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unchecked_tasks_never_inherit_our_elevation() {
        assert_eq!(route(true, false), Route::Elevate);
        assert_eq!(route(true, true), Route::Elevate);
        assert_eq!(route(false, true), Route::DropElevation);
        assert_eq!(route(false, false), Route::Plain);
    }

    #[test]
    fn splits_quoted_unquoted_and_existing_paths() {
        assert_eq!(split_command_line_with_exists("   ", |_| false), None);

        assert_eq!(
            split_command_line_with_exists("notepad", |_| false),
            Some(("notepad".into(), String::new()))
        );

        assert_eq!(
            split_command_line_with_exists("cmd /k dir C:\\", |_| false),
            Some(("cmd".into(), "/k dir C:\\".into()))
        );

        assert_eq!(
            split_command_line_with_exists(r#""C:\Program Files\App\tool.exe" --flag 1"#, |_| {
                false
            }),
            Some((r"C:\Program Files\App\tool.exe".into(), "--flag 1".into()))
        );

        assert_eq!(
            split_command_line_with_exists(r"C:\Program Files\My App\tool.exe", |p| {
                p == r"C:\Program Files\My App\tool.exe"
            }),
            Some((r"C:\Program Files\My App\tool.exe".into(), String::new()))
        );
    }
}
