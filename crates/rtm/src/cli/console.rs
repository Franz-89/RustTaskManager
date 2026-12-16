//! Win32 console attachment and Unicode-safe console/redirected I/O.
//!
//! Because release builds of `rtm.exe` use `#![windows_subsystem = "windows"]`, CLI
//! invocations must explicitly attach to the parent's console (`AttachConsole`) or
//! detect already-redirected standard handles. When launched without a console or
//! redirected stdout (for example from Explorer), `AllocConsole` is used only for
//! `help`; every other CLI verb exits silently with usage exit code 2.

use std::{
    io,
    ptr::{null, null_mut},
};

use windows_sys::Win32::{
    Foundation::{
        ERROR_ACCESS_DENIED, ERROR_BROKEN_PIPE, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
    },
    Storage::FileSystem::{FILE_TYPE_UNKNOWN, GetFileType, ReadFile, WriteFile},
    System::Console::{
        ATTACH_PARENT_PROCESS, AllocConsole, AttachConsole, GetConsoleMode, GetStdHandle,
        ReadConsoleW, STD_ERROR_HANDLE, STD_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
        WriteConsoleW,
    },
};

/// Maximum UTF-16 code units written in a single `WriteConsoleW` call.
const CONSOLE_WRITE_CHUNK: usize = 16_384;

/// Abstract CLI I/O stream for production Win32 console I/O and unit-test mocks.
pub trait CliIo {
    fn write_stdout(&mut self, text: &str) -> io::Result<()>;
    fn write_stderr(&mut self, text: &str) -> io::Result<()>;
    fn read_line(&mut self) -> io::Result<String>;

    /// Whether a person can answer a prompt: standard input is a console. A redirected
    /// input must not be taken as confirmation.
    fn stdin_is_interactive(&self) -> bool {
        true
    }
}

/// Win32 console / redirected-handle I/O implementation.
pub struct WinConsole {
    _private: (),
}

impl WinConsole {
    /// Attaches to the parent console (or uses already-attached / redirected handles).
    ///
    /// Returns `None` if no console or redirected output is available and console
    /// allocation was not allowed (or failed), signalling the caller to exit silently
    /// with code 2.
    pub fn attach(allow_alloc: bool) -> Option<Self> {
        // SAFETY: `ATTACH_PARENT_PROCESS` is the documented sentinel for attaching to
        // the launching console process.
        let attached = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) } != 0;
        if attached {
            return Some(Self { _private: () });
        }

        // SAFETY: `GetLastError` reads the calling thread's last Win32 error code.
        let err = unsafe { GetLastError() };
        if err == ERROR_ACCESS_DENIED {
            // The process is already attached to a console (e.g. debug builds or an
            // inherited console).
            return Some(Self { _private: () });
        }

        // Even without a console, stdout may already be redirected to a pipe or file
        // (e.g. invoked from a non-console parent with redirected output).
        if has_redirected_handle(STD_OUTPUT_HANDLE) {
            return Some(Self { _private: () });
        }

        if allow_alloc {
            // SAFETY: `AllocConsole` creates a fresh console for this process when none
            // is attached.
            if unsafe { AllocConsole() } != 0 {
                return Some(Self { _private: () });
            }
        }

        None
    }
}

impl CliIo for WinConsole {
    fn write_stdout(&mut self, text: &str) -> io::Result<()> {
        write_std_handle(STD_OUTPUT_HANDLE, text)
    }

    fn write_stderr(&mut self, text: &str) -> io::Result<()> {
        write_std_handle(STD_ERROR_HANDLE, text)
    }

    fn read_line(&mut self) -> io::Result<String> {
        read_std_input_line()
    }

    fn stdin_is_interactive(&self) -> bool {
        std_handle(STD_INPUT_HANDLE).is_some_and(is_console_handle)
    }
}

fn std_handle(kind: STD_HANDLE) -> Option<HANDLE> {
    // SAFETY: `GetStdHandle` accepts a standard handle identifier and returns a
    // borrowed handle, null, or `INVALID_HANDLE_VALUE`.
    let handle = unsafe { GetStdHandle(kind) };
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        None
    } else {
        Some(handle)
    }
}

fn is_console_handle(handle: HANDLE) -> bool {
    let mut mode = 0_u32;
    // SAFETY: `handle` is a live non-null standard handle and `mode` is writable.
    unsafe { GetConsoleMode(handle, &mut mode) != 0 }
}

fn has_redirected_handle(kind: STD_HANDLE) -> bool {
    let Some(handle) = std_handle(kind) else {
        return false;
    };
    // SAFETY: `handle` is a non-null, non-INVALID_HANDLE_VALUE standard handle.
    let file_type = unsafe { GetFileType(handle) };
    file_type != FILE_TYPE_UNKNOWN
}

fn write_std_handle(kind: STD_HANDLE, text: &str) -> io::Result<()> {
    if text.is_empty() {
        return Ok(());
    }
    let Some(handle) = std_handle(kind) else {
        return Ok(());
    };
    if is_console_handle(handle) {
        write_console_utf16(handle, text)
    } else {
        write_file_utf8(handle, text.as_bytes())
    }
}

fn write_console_utf16(handle: HANDLE, text: &str) -> io::Result<()> {
    let wide: Vec<u16> = text.encode_utf16().collect();
    for chunk in wide.chunks(CONSOLE_WRITE_CHUNK) {
        let mut remaining = chunk;
        while !remaining.is_empty() {
            let mut written = 0_u32;
            // SAFETY: `handle` is a verified console handle, `remaining` is a valid
            // UTF-16 slice of length <= CONSOLE_WRITE_CHUNK, and `written` is writable.
            let ok = unsafe {
                WriteConsoleW(
                    handle,
                    remaining.as_ptr(),
                    remaining.len() as u32,
                    &mut written,
                    null(),
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            if written == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "WriteConsoleW wrote 0 characters",
                ));
            }
            remaining = &remaining[(written as usize).min(remaining.len())..];
        }
    }
    Ok(())
}

fn write_file_utf8(handle: HANDLE, mut bytes: &[u8]) -> io::Result<()> {
    while !bytes.is_empty() {
        let to_write = bytes.len().min(u32::MAX as usize) as u32;
        let mut written = 0_u32;
        // SAFETY: `handle` is a valid redirected handle, `bytes` has at least `to_write`
        // readable bytes, and `written` is writable.
        let ok = unsafe { WriteFile(handle, bytes.as_ptr(), to_write, &mut written, null_mut()) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        if written == 0 {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "WriteFile wrote 0 bytes",
            ));
        }
        bytes = &bytes[(written as usize).min(bytes.len())..];
    }
    Ok(())
}

fn read_std_input_line() -> io::Result<String> {
    let Some(handle) = std_handle(STD_INPUT_HANDLE) else {
        return Ok(String::new());
    };
    if is_console_handle(handle) {
        let mut units = Vec::new();
        let mut buf = [0_u16; 256];
        loop {
            let mut read = 0_u32;
            // SAFETY: `handle` is a verified console input handle, `buf` is writable for
            // `buf.len()` UTF-16 code units, and `read` is writable.
            let ok = unsafe {
                ReadConsoleW(
                    handle,
                    buf.as_mut_ptr().cast(),
                    buf.len() as u32,
                    &mut read,
                    null_mut(),
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            if read == 0 {
                break;
            }
            let slice = &buf[..(read as usize).min(buf.len())];
            units.extend_from_slice(slice);
            if slice.contains(&(u16::from(b'\n'))) {
                break;
            }
            if units.len() >= 4096 {
                break;
            }
        }
        let text = String::from_utf16_lossy(&units);
        Ok(text.trim_end_matches(['\r', '\n']).to_owned())
    } else {
        let mut bytes = Vec::new();
        let mut byte = [0_u8; 1];
        loop {
            let mut read = 0_u32;
            // SAFETY: `handle` is a valid redirected input handle, `byte` is 1 writable
            // byte, and `read` is writable.
            let ok = unsafe { ReadFile(handle, byte.as_mut_ptr(), 1, &mut read, null_mut()) };
            if ok == 0 {
                let err = io::Error::last_os_error();
                if err.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) {
                    break;
                }
                return Err(err);
            }
            if read == 0 {
                break;
            }
            if byte[0] == b'\n' {
                break;
            }
            bytes.push(byte[0]);
            if bytes.len() >= 4096 {
                break;
            }
        }
        let text = String::from_utf8_lossy(&bytes);
        Ok(text.trim_end_matches('\r').to_owned())
    }
}
