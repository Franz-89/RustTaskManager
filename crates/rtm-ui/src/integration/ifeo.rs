//! Image File Execution Options (IFEO) replacement for Windows Task Manager (`taskmgr.exe`).
//!
//! Writes or removes `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution
//! Options\taskmgr.exe` value `Debugger = "<full path of rtm.exe>"`.
//! Elevation is requested on demand via `ShellExecuteExW` (`runas`) invoking `--ifeo on|off`.

use super::{
    args::IfeoMode, confirm_task_dialog, format_win32_error, is_elevated, show_error_dialog,
};
use crate::strings::{Key, Language, wide};
use std::{
    env,
    mem::size_of,
    path::{Component, Path, PathBuf},
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Foundation::{
            CloseHandle, ERROR_ACCESS_DENIED, ERROR_CANCELLED, ERROR_FILE_NOT_FOUND,
            ERROR_INVALID_DATA, ERROR_SUCCESS, GetLastError, HWND,
        },
        System::{
            Registry::{
                HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE, KEY_WOW64_64KEY,
                REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteValueW,
                RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
            },
            Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject},
        },
        UI::{
            Shell::{
                SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
            },
            WindowsAndMessaging::SW_HIDE,
        },
    },
    core::PCWSTR,
    w,
};

pub const IFEO_SUBKEY_DISPLAY: &str =
    r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\taskmgr.exe";
const IFEO_SUBKEY: PCWSTR =
    w!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\taskmgr.exe");
const DEBUGGER_VALUE: PCWSTR = w!("Debugger");

/// Current state of the Task Manager IFEO `Debugger` registry value relative to this executable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IfeoStatus {
    /// No `Debugger` value is set for `taskmgr.exe`.
    Disabled,
    /// `Debugger` points to this exact `rtm.exe` path (case-insensitive).
    EnabledByUs,
    /// `Debugger` points to a different executable path.
    EnabledByOther(String),
}

/// Reason why the current executable path is unsafe to register as the Task Manager replacement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnsafePathReason {
    TempDirectory,
    DebugBuild,
}

/// Normalizes an executable path for case-insensitive comparison.
pub fn normalize_exe_path(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"').trim();
    let without_verbatim = trimmed
        .strip_prefix(r"\\?\")
        .or_else(|| trimmed.strip_prefix(r"\??\"))
        .unwrap_or(trimmed);
    without_verbatim.replace('/', "\\").to_ascii_lowercase()
}

/// Formats the quoted `Debugger` registry value string for `exe`.
pub fn format_debugger_value(exe: &Path) -> String {
    let display = exe.display().to_string();
    let clean = display.strip_prefix(r"\\?\").unwrap_or(&display);
    format!("\"{clean}\"")
}

/// Compares a raw IFEO `Debugger` value against `current_exe`.
pub fn compare_debugger_value(raw_value: Option<&str>, current_exe: &Path) -> IfeoStatus {
    let Some(raw) = raw_value.map(str::trim).filter(|s| !s.is_empty()) else {
        return IfeoStatus::Disabled;
    };
    let current_norm = normalize_exe_path(&current_exe.display().to_string());
    let value_norm = normalize_exe_path(raw);
    if !current_norm.is_empty() && value_norm == current_norm {
        IfeoStatus::EnabledByUs
    } else {
        IfeoStatus::EnabledByOther(raw.to_owned())
    }
}

/// Refuses enabling IFEO when running from a temporary folder or from `target\debug`.
pub fn validate_exe_path(exe: &Path, temp_dirs: &[PathBuf]) -> Result<(), UnsafePathReason> {
    let norm = normalize_exe_path(&exe.display().to_string());
    if norm.is_empty() {
        return Err(UnsafePathReason::TempDirectory);
    }

    for temp in temp_dirs {
        let temp_norm = normalize_exe_path(&temp.display().to_string());
        let temp_clean = temp_norm.trim_end_matches('\\');
        if !temp_clean.is_empty()
            && (norm == temp_clean
                || norm
                    .strip_prefix(temp_clean)
                    .is_some_and(|rest| rest.starts_with('\\')))
        {
            return Err(UnsafePathReason::TempDirectory);
        }
    }

    let components: Vec<String> = Path::new(&norm)
        .components()
        .filter_map(|c| match c {
            Component::Normal(part) => Some(part.to_string_lossy().to_ascii_lowercase()),
            _ => None,
        })
        .collect();

    // Catch standard Windows temp folders even if TEMP/TMP was overridden.
    for window in components.windows(3) {
        if window[0] == "appdata" && window[1] == "local" && window[2] == "temp" {
            return Err(UnsafePathReason::TempDirectory);
        }
    }
    for window in components.windows(2) {
        if window[0] == "windows" && window[1] == "temp" {
            return Err(UnsafePathReason::TempDirectory);
        }
    }

    // Refuse cargo debug build outputs: `target\debug` or `target\<triple>\debug`.
    for i in 0..components.len() {
        if components[i] == "target" {
            if components.get(i + 1).is_some_and(|c| c == "debug") {
                return Err(UnsafePathReason::DebugBuild);
            }
            if components.get(i + 2).is_some_and(|c| c == "debug") {
                return Err(UnsafePathReason::DebugBuild);
            }
        }
    }

    Ok(())
}

/// Builds a human-readable dry-run report describing the exact registry operation that would run.
pub fn format_dry_run_report(mode: IfeoMode, exe: &Path, temp_dirs: &[PathBuf]) -> String {
    match mode {
        IfeoMode::Enable => {
            let validation = match validate_exe_path(exe, temp_dirs) {
                Ok(()) => "allowed",
                Err(UnsafePathReason::TempDirectory) => "refused (temporary folder)",
                Err(UnsafePathReason::DebugBuild) => "refused (target\\debug build)",
            };
            format!(
                "[dry-run] IFEO Enable\n  Key: {IFEO_SUBKEY_DISPLAY}\n  Action: SET REG_SZ value \"Debugger\"\n  Data: {}\n  Path check: {validation}",
                format_debugger_value(exe)
            )
        }
        IfeoMode::Disable => {
            format!(
                "[dry-run] IFEO Disable\n  Key: {IFEO_SUBKEY_DISPLAY}\n  Action: DELETE value \"Debugger\""
            )
        }
    }
}

fn known_temp_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![env::temp_dir()];
    for var in ["TEMP", "TMP"] {
        if let Some(val) = env::var_os(var)
            && !val.is_empty()
        {
            dirs.push(PathBuf::from(val));
        }
    }
    dirs
}

/// Reads the live IFEO status for `taskmgr.exe` without requiring administrator rights.
pub fn query_status() -> IfeoStatus {
    let Ok(exe) = env::current_exe() else {
        return IfeoStatus::Disabled;
    };
    let raw = read_debugger_value();
    compare_debugger_value(raw.as_deref(), &exe)
}

fn read_debugger_value() -> Option<String> {
    let mut hkey = null_mut();
    // SAFETY: IFEO_SUBKEY is static NUL-terminated; `hkey` receives the opened handle.
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            IFEO_SUBKEY,
            0,
            KEY_READ | KEY_WOW64_64KEY,
            &mut hkey,
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }

    let mut reg_type = 0u32;
    let mut byte_len = 0u32;
    // SAFETY: Querying size with null data buffer is safe on the live registry handle.
    let query = unsafe {
        RegQueryValueExW(
            hkey,
            DEBUGGER_VALUE,
            null(),
            &mut reg_type,
            null_mut(),
            &mut byte_len,
        )
    };
    let value = if query == ERROR_SUCCESS && reg_type == REG_SZ && byte_len >= 2 {
        let mut units = vec![0u16; (byte_len as usize).div_ceil(2)];
        let mut actual_bytes = (units.len() * 2) as u32;
        // SAFETY: `units` is writable for `actual_bytes` bytes.
        let read = unsafe {
            RegQueryValueExW(
                hkey,
                DEBUGGER_VALUE,
                null(),
                &mut reg_type,
                units.as_mut_ptr().cast(),
                &mut actual_bytes,
            )
        };
        if read == ERROR_SUCCESS && reg_type == REG_SZ {
            let count = (actual_bytes as usize) / 2;
            let trimmed = units[..count.min(units.len())]
                .iter()
                .copied()
                .take_while(|&c| c != 0)
                .collect::<Vec<_>>();
            Some(String::from_utf16_lossy(&trimmed))
        } else {
            None
        }
    } else {
        None
    };

    // SAFETY: `hkey` was opened by RegOpenKeyExW above.
    unsafe { RegCloseKey(hkey) };
    value
}

/// Runs the non-UI `--ifeo on|off` helper mode. Returns the process exit code (0 on success).
/// When `dry_run` is `true`, nothing is written to the registry; the planned operation is printed.
pub fn run_cli_mode(mode: IfeoMode, dry_run: bool) -> i32 {
    let Ok(exe) = env::current_exe() else {
        eprintln!("Could not determine current executable path.");
        return 1;
    };
    let temp_dirs = known_temp_dirs();
    if dry_run {
        println!("{}", format_dry_run_report(mode, &exe, &temp_dirs));
        return 0;
    }
    match apply_registry_change(mode, &exe, &temp_dirs) {
        Ok(()) => 0,
        Err(code) => {
            eprintln!("IFEO change failed: {}", format_win32_error(code));
            code as i32
        }
    }
}

fn apply_registry_change(mode: IfeoMode, exe: &Path, temp_dirs: &[PathBuf]) -> Result<(), u32> {
    match mode {
        IfeoMode::Enable => {
            if validate_exe_path(exe, temp_dirs).is_err() {
                return Err(ERROR_INVALID_DATA);
            }
            let mut hkey = null_mut();
            // SAFETY: Static NUL-terminated subkey; `hkey` receives the opened/created key handle.
            let status = unsafe {
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE,
                    IFEO_SUBKEY,
                    0,
                    null(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_SET_VALUE | KEY_WOW64_64KEY,
                    null(),
                    &mut hkey,
                    null_mut(),
                )
            };
            if status != ERROR_SUCCESS {
                return Err(status);
            }
            let data = wide(&format_debugger_value(exe));
            // SAFETY: `hkey` is live and `data` is a NUL-terminated UTF-16 buffer of exact byte length.
            let set_status = unsafe {
                RegSetValueExW(
                    hkey,
                    DEBUGGER_VALUE,
                    0,
                    REG_SZ,
                    data.as_ptr().cast(),
                    (data.len() * size_of::<u16>()) as u32,
                )
            };
            // SAFETY: `hkey` was created/opened above.
            unsafe { RegCloseKey(hkey) };
            if set_status == ERROR_SUCCESS {
                Ok(())
            } else {
                Err(set_status)
            }
        }
        IfeoMode::Disable => {
            let mut hkey = null_mut();
            // SAFETY: Static NUL-terminated subkey; `hkey` receives the opened handle.
            let status = unsafe {
                RegOpenKeyExW(
                    HKEY_LOCAL_MACHINE,
                    IFEO_SUBKEY,
                    0,
                    KEY_SET_VALUE | KEY_WOW64_64KEY,
                    &mut hkey,
                )
            };
            if status == ERROR_FILE_NOT_FOUND {
                return Ok(());
            }
            if status != ERROR_SUCCESS {
                return Err(status);
            }
            // SAFETY: `hkey` is live and DEBUGGER_VALUE is a static NUL-terminated string.
            let del_status = unsafe { RegDeleteValueW(hkey, DEBUGGER_VALUE) };
            // SAFETY: `hkey` was opened above.
            unsafe { RegCloseKey(hkey) };
            if del_status == ERROR_SUCCESS || del_status == ERROR_FILE_NOT_FOUND {
                Ok(())
            } else {
                Err(del_status)
            }
        }
    }
}

/// Handles `Command::ToggleReplaceTaskManager` from the UI, showing validation/confirmation
/// dialogs and elevating via `--ifeo on|off` when needed.
pub fn toggle_from_ui(owner: HWND, language: Language) {
    let status = query_status();
    let title = language.get(Key::ReplaceTaskManager);

    let mode = match status {
        IfeoStatus::EnabledByUs => IfeoMode::Disable,
        IfeoStatus::Disabled => {
            let Ok(exe) = env::current_exe() else {
                return;
            };
            if let Err(reason) = validate_exe_path(&exe, &known_temp_dirs()) {
                show_unsafe_path_dialog(owner, language, reason);
                return;
            }
            let confirmed = confirm_task_dialog(
                owner,
                title,
                language.get(Key::IfeoEnableTitle),
                language.get(Key::IfeoEnableBody),
                language.get(Key::IfeoEnableButton),
                false,
            );
            if !confirmed {
                return;
            }
            IfeoMode::Enable
        }
        IfeoStatus::EnabledByOther(other) => {
            let Ok(exe) = env::current_exe() else {
                return;
            };
            if let Err(reason) = validate_exe_path(&exe, &known_temp_dirs()) {
                show_unsafe_path_dialog(owner, language, reason);
                return;
            }
            let body = format!(
                "{}\n{}\n\n{}",
                language.get(Key::IfeoOtherCurrent),
                other,
                language.get(Key::IfeoEnableBody),
            );
            let confirmed = confirm_task_dialog(
                owner,
                title,
                language.get(Key::IfeoOtherTitle),
                &body,
                language.get(Key::IfeoOverwriteButton),
                true,
            );
            if !confirmed {
                return;
            }
            IfeoMode::Enable
        }
    };

    let result = if is_elevated() {
        let Ok(exe) = env::current_exe() else {
            return;
        };
        apply_registry_change(mode, &exe, &known_temp_dirs())
    } else {
        launch_elevated_helper(owner, mode)
    };

    if let Err(code) = result
        && code != ERROR_CANCELLED
    {
        show_error_dialog(
            owner,
            title,
            language.get(Key::IfeoErrorTitle),
            &format_win32_error(code),
        );
    }
}

fn show_unsafe_path_dialog(owner: HWND, language: Language, reason: UnsafePathReason) {
    let body = match reason {
        UnsafePathReason::TempDirectory => language.get(Key::IfeoUnsafeTempBody),
        UnsafePathReason::DebugBuild => language.get(Key::IfeoUnsafeDebugBody),
    };
    show_error_dialog(
        owner,
        language.get(Key::ReplaceTaskManager),
        language.get(Key::IfeoUnsafeTitle),
        body,
    );
}

fn launch_elevated_helper(owner: HWND, mode: IfeoMode) -> Result<(), u32> {
    let exe = env::current_exe().map_err(|_| ERROR_FILE_NOT_FOUND)?;
    let file = wide(&exe.display().to_string());
    let params = wide(match mode {
        IfeoMode::Enable => "--ifeo on",
        IfeoMode::Disable => "--ifeo off",
    });
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        hwnd: owner,
        lpVerb: w!("runas"),
        lpFile: file.as_ptr(),
        lpParameters: params.as_ptr(),
        nShow: SW_HIDE,
        ..Default::default()
    };

    // SAFETY: `info` has valid cbSize and all wide string pointers remain alive during the call.
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        // SAFETY: Reads the Win32 error set by the failed ShellExecuteExW call.
        return Err(unsafe { GetLastError() });
    }
    if info.hProcess.is_null() {
        return Err(ERROR_ACCESS_DENIED);
    }

    // SAFETY: SEE_MASK_NOCLOSEPROCESS grants ownership of `info.hProcess`; we wait for the
    // elevated helper to finish, read its exit code, and close the handle.
    let exit_code = unsafe {
        WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 1u32;
        GetExitCodeProcess(info.hProcess, &mut code);
        CloseHandle(info.hProcess);
        code
    };
    if exit_code == 0 {
        Ok(())
    } else {
        Err(exit_code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_debugger_values_case_insensitively_with_quotes() {
        let exe = Path::new(r"C:\Program Files\RustTaskManager\rtm.exe");

        assert_eq!(compare_debugger_value(None, exe), IfeoStatus::Disabled);
        assert_eq!(
            compare_debugger_value(Some("  "), exe),
            IfeoStatus::Disabled
        );
        assert_eq!(
            compare_debugger_value(Some(r#""c:\program files\rusttaskmanager\RTM.EXE""#), exe),
            IfeoStatus::EnabledByUs
        );
        assert_eq!(
            compare_debugger_value(Some(r"\\?\C:\Program Files\RustTaskManager\rtm.exe"), exe),
            IfeoStatus::EnabledByUs
        );
        assert_eq!(
            compare_debugger_value(Some(r#""C:\Tools\procexp64.exe""#), exe),
            IfeoStatus::EnabledByOther(r#""C:\Tools\procexp64.exe""#.to_owned())
        );
    }

    #[test]
    fn refuses_temp_and_target_debug_paths_but_allows_stable_paths() {
        let temps = vec![PathBuf::from(r"C:\Users\alice\AppData\Local\Temp")];

        assert_eq!(
            validate_exe_path(
                Path::new(r"C:\Users\alice\AppData\Local\Temp\rtm.exe"),
                &temps
            ),
            Err(UnsafePathReason::TempDirectory)
        );
        assert_eq!(
            validate_exe_path(Path::new(r"C:\Windows\Temp\sub\rtm.exe"), &[]),
            Err(UnsafePathReason::TempDirectory)
        );
        assert_eq!(
            validate_exe_path(
                Path::new(r"C:\WebDev\RustTaskManager\target\debug\rtm.exe"),
                &temps
            ),
            Err(UnsafePathReason::DebugBuild)
        );
        assert_eq!(
            validate_exe_path(
                Path::new(r"C:\WebDev\RustTaskManager\target\x86_64-pc-windows-msvc\debug\rtm.exe"),
                &temps
            ),
            Err(UnsafePathReason::DebugBuild)
        );
        assert_eq!(
            validate_exe_path(
                Path::new(r"C:\Program Files\RustTaskManager\rtm.exe"),
                &temps
            ),
            Ok(())
        );
        assert_eq!(
            validate_exe_path(
                Path::new(r"C:\WebDev\RustTaskManager\target\release\rtm.exe"),
                &temps
            ),
            Ok(())
        );
    }

    #[test]
    fn formats_dry_run_reports_cleanly() {
        let exe = Path::new(r"C:\Program Files\RustTaskManager\rtm.exe");
        let on = format_dry_run_report(IfeoMode::Enable, exe, &[]);
        assert!(on.contains("Image File Execution Options\\taskmgr.exe"));
        assert!(on.contains("\"C:\\Program Files\\RustTaskManager\\rtm.exe\""));
        assert!(on.contains("allowed"));

        let off = format_dry_run_report(IfeoMode::Disable, exe, &[]);
        assert!(off.contains("DELETE"));
        assert!(off.contains("Debugger"));
    }
}
