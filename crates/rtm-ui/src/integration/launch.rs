//! Launching programs without inheriting this process's elevation.
//!
//! When RustTaskManager runs elevated, whatever the user starts from it (Run new
//! task without the administrator box, Restart, Restart Windows Explorer) must not
//! silently become elevated too. [`launch_unelevated`] starts the program with the
//! filtered ("linked") token of this elevated token; if that is unavailable it asks
//! the desktop shell, which runs as the unelevated user, to start it through
//! `IShellDispatch2::ShellExecute`.

use super::ComGuard;
use std::{
    io,
    mem::size_of,
    os::windows::io::{FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
};
use windows::{
    Win32::{
        System::{
            Com::{CLSCTX_LOCAL_SERVER, CoCreateInstance, IDispatch, IServiceProvider},
            Variant::VARIANT,
        },
        UI::Shell::{
            IShellBrowser, IShellDispatch2, IShellFolderViewDual, IShellWindows,
            SID_STopLevelBrowser, SVGIO_BACKGROUND, SWC_DESKTOP, SWFO_NEEDDISPATCH, ShellWindows,
        },
    },
    core::BSTR,
};
use windows_sys::Win32::{
    Foundation::CloseHandle,
    Security::{
        DuplicateTokenEx, GetTokenInformation, SecurityImpersonation, TOKEN_ASSIGN_PRIMARY,
        TOKEN_DUPLICATE, TOKEN_LINKED_TOKEN, TOKEN_QUERY, TokenLinkedToken, TokenPrimary,
    },
    System::Threading::{
        CreateProcessWithTokenW, GetCurrentProcess, OpenProcessToken, PROCESS_INFORMATION,
        STARTUPINFOW,
    },
};

/// Quote `path` and append `args`, producing a NUL-terminated command line.
/// Neither input may include a terminator.
pub fn build_command_line(path: &[u16], args: Option<&[u16]>) -> Vec<u16> {
    let quote = u16::from(b'"');
    let mut line = vec![quote];
    line.extend_from_slice(path);
    line.push(quote);
    if let Some(args) = args.filter(|args| !args.is_empty()) {
        line.push(u16::from(b' '));
        line.extend_from_slice(args);
    }
    line.push(0);
    line
}

/// The arguments of a command line: everything after its first (program) token.
pub fn strip_program(command: &str) -> &str {
    let command = command.trim_start();
    let rest = if let Some(quoted) = command.strip_prefix('"') {
        quoted.find('"').map_or("", |end| &quoted[end + 1..])
    } else {
        command
            .find(char::is_whitespace)
            .map_or("", |end| &command[end..])
    };
    rest.trim_start()
}

fn without_nul(text: &[u16]) -> &[u16] {
    text.strip_suffix(&[0]).unwrap_or(text)
}

/// Start `path` with `args` in `dir` without elevation. `path` and the optional
/// strings are NUL-terminated UTF-16. Returns the new PID, or 0 when the shell
/// started the program and did not report it.
pub fn launch_unelevated(
    path: &[u16],
    args: Option<&[u16]>,
    dir: Option<&[u16]>,
) -> io::Result<u32> {
    match launch_with_linked_token(path, args, dir) {
        Ok(pid) => Ok(pid),
        Err(_) => launch_through_shell(path, args, dir).map(|()| 0),
    }
}

/// Start whatever the shell can open (documents, folders, URLs, programs) in the
/// unelevated desktop shell. Falls back to the linked-token route for programs.
pub fn open_unelevated(path: &[u16], args: Option<&[u16]>, dir: Option<&[u16]>) -> io::Result<u32> {
    match launch_through_shell(path, args, dir) {
        Ok(()) => Ok(0),
        Err(shell_error) => launch_with_linked_token(path, args, dir).map_err(|_| shell_error),
    }
}

fn launch_with_linked_token(
    path: &[u16],
    args: Option<&[u16]>,
    dir: Option<&[u16]>,
) -> io::Result<u32> {
    let mut token = null_mut();
    // SAFETY: GetCurrentProcess returns a pseudo-handle and the token output is writable.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: OpenProcessToken returned an owned handle.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut linked = TOKEN_LINKED_TOKEN::default();
    let mut returned = 0;
    // SAFETY: The token has TOKEN_QUERY and the output matches the information class.
    let queried = unsafe {
        GetTokenInformation(
            raw(&token),
            TokenLinkedToken,
            (&mut linked as *mut TOKEN_LINKED_TOKEN).cast(),
            size_of::<TOKEN_LINKED_TOKEN>() as u32,
            &mut returned,
        )
    };
    if queried == 0 || linked.LinkedToken.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: The query transferred ownership of the linked token handle.
    let linked = unsafe { OwnedHandle::from_raw_handle(linked.LinkedToken) };
    let mut primary = null_mut();
    // SAFETY: The linked token is live and the output is writable.
    let duplicated = unsafe {
        DuplicateTokenEx(
            raw(&linked),
            TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY,
            null(),
            SecurityImpersonation,
            TokenPrimary,
            &mut primary,
        )
    };
    if duplicated == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: DuplicateTokenEx returned an owned handle.
    let primary = unsafe { OwnedHandle::from_raw_handle(primary) };

    let mut application = without_nul(path).to_vec();
    application.push(0);
    let mut command = build_command_line(without_nul(path), args.map(without_nul));
    let desktop = "winsta0\\default\0".encode_utf16().collect::<Vec<_>>();
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        lpDesktop: desktop.as_ptr().cast_mut(),
        ..Default::default()
    };
    let mut launched = PROCESS_INFORMATION::default();
    // SAFETY: Every string is terminated and outlives the call, CreateProcessWithTokenW
    // may modify the command buffer, and the output structure is writable.
    let created = unsafe {
        CreateProcessWithTokenW(
            raw(&primary),
            0,
            application.as_ptr(),
            command.as_mut_ptr(),
            0,
            null(),
            dir.map_or(null(), <[u16]>::as_ptr),
            &startup,
            &mut launched,
        )
    };
    if created == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: CreateProcessWithTokenW transferred both handles on success.
    unsafe {
        CloseHandle(launched.hThread);
        CloseHandle(launched.hProcess);
    }
    Ok(launched.dwProcessId)
}

fn raw(handle: &OwnedHandle) -> windows_sys::Win32::Foundation::HANDLE {
    use std::os::windows::io::AsRawHandle;
    handle.as_raw_handle()
}

/// `IShellDispatch2::ShellExecute` on the desktop's folder view: the call is made
/// by Explorer, which runs with the unelevated user token.
fn launch_through_shell(path: &[u16], args: Option<&[u16]>, dir: Option<&[u16]>) -> io::Result<()> {
    let _com = ComGuard::init();
    let text = |value: &[u16]| String::from_utf16_lossy(without_nul(value));
    shell_execute_in_desktop(
        &text(path),
        args.map(text).as_deref().unwrap_or(""),
        dir.map(text).as_deref().unwrap_or(""),
        1,
    )
    .map_err(io::Error::other)
}

fn shell_execute_in_desktop(
    file: &str,
    args: &str,
    dir: &str,
    show: i32,
) -> windows::core::Result<()> {
    // SAFETY: COM is initialized on this thread by the caller. Each interface is used
    // only through its generated, signature-checked wrapper.
    unsafe {
        let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)?;
        let location = VARIANT::from(0_i32);
        let empty = VARIANT::default();
        let mut hwnd = 0;
        let dispatch: IDispatch =
            windows.FindWindowSW(&location, &empty, SWC_DESKTOP, &mut hwnd, SWFO_NEEDDISPATCH)?;
        let provider: IServiceProvider = windows_core::Interface::cast(&dispatch)?;
        let browser: IShellBrowser = provider.QueryService(&SID_STopLevelBrowser)?;
        let view = browser.QueryActiveShellView()?;
        let background: IDispatch = view.GetItemObject(SVGIO_BACKGROUND)?;
        let folder_view: IShellFolderViewDual = windows_core::Interface::cast(&background)?;
        let application = folder_view.Application()?;
        let shell: IShellDispatch2 = windows_core::Interface::cast(&application)?;
        shell.ShellExecute(
            &BSTR::from(file),
            &VARIANT::from(args),
            &VARIANT::from(dir),
            &VARIANT::from(""),
            &VARIANT::from(show),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(units: &[u16]) -> String {
        String::from_utf16_lossy(units)
    }

    #[test]
    fn builds_a_quoted_command_line() {
        let path = r"C:\Program Files\App\app.exe"
            .encode_utf16()
            .collect::<Vec<_>>();
        let args = "--flag 1".encode_utf16().collect::<Vec<_>>();
        let with = build_command_line(&path, Some(&args));
        assert_eq!(with.last(), Some(&0));
        assert_eq!(
            text(&with[..with.len() - 1]),
            r#""C:\Program Files\App\app.exe" --flag 1"#
        );
        let without = build_command_line(&path, Some(&[]));
        assert_eq!(
            text(&without[..without.len() - 1]),
            r#""C:\Program Files\App\app.exe""#
        );
    }

    #[test]
    fn strips_the_program_token() {
        assert_eq!(
            strip_program(r#""C:\a b\app.exe" --x "y z""#),
            r#"--x "y z""#
        );
        assert_eq!(strip_program(r"app.exe  --x"), "--x");
        assert_eq!(strip_program("app.exe"), "");
        assert_eq!(strip_program(r#""unterminated --x"#), "");
        assert_eq!(strip_program("  "), "");
    }

    /// Needs an interactive Explorer shell, so it only runs on request.
    #[test]
    #[ignore = "starts a hidden process through the desktop shell"]
    fn shell_route_starts_a_program() {
        let _com = ComGuard::init();
        shell_execute_in_desktop(r"C:\Windows\System32\cmd.exe", "/c exit", "", 0).unwrap();
    }
}
