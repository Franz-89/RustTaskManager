//! "Start with Windows (in the notification area)": one value in
//! `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, named `RustTaskManager`, holding
//! `"<this exe>" --tray`. Nothing else is ever written, and never outside HKCU.

use super::ifeo::{UnsafePathReason, normalize_exe_path, strip_verbatim_wide, validate_exe_path};
use std::{
    env,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
        System::Registry::{
            HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE,
            REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
            RegSetValueExW,
        },
    },
    core::PCWSTR,
    w,
};

const RUN_KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const VALUE_NAME: PCWSTR = w!("RustTaskManager");
/// The argument that starts the program hidden in the notification area.
pub const TRAY_ARGUMENT: &str = "--tray";

/// The command line stored in the Run value: the quoted path of `exe`, then `--tray`.
pub fn run_command_line(exe: &Path) -> String {
    let units = strip_verbatim_wide(&exe.as_os_str().encode_wide().collect::<Vec<_>>());
    format!("\"{}\" {TRAY_ARGUMENT}", String::from_utf16_lossy(&units))
}

/// Whether `exe` may be registered to start with Windows: not in a temporary folder, not a
/// cargo debug build, a plain drive-letter path. Unlike the Task Manager replacement it may
/// live in any ordinary folder (the Run key is the user's own).
pub fn check_exe(exe: &Path) -> Result<(), UnsafePathReason> {
    let normalized = normalize_exe_path(&exe.display().to_string());
    // The folder itself stands in for the "protected" list, which disables that check.
    let folder = Path::new(&normalized)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    validate_exe_path(exe, &temp_dirs(), &[folder])
}

fn temp_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![env::temp_dir()];
    for variable in ["TEMP", "TMP"] {
        if let Some(value) = env::var_os(variable).filter(|value| !value.is_empty()) {
            dirs.push(PathBuf::from(value));
        }
    }
    dirs
}

/// Whether the Run value exists (whatever its data: the user may have edited it).
pub fn is_enabled() -> bool {
    let Some(key) = Key::open(KEY_QUERY_VALUE) else {
        return false;
    };
    let mut size = 0u32;
    // SAFETY: The key is live; a null data pointer asks only for the size.
    let status =
        unsafe { RegQueryValueExW(key.0, VALUE_NAME, null(), null_mut(), null_mut(), &mut size) };
    status == ERROR_SUCCESS
}

/// Writes the Run value for `exe`. The error is the Win32 code.
pub fn enable(exe: &Path) -> Result<(), u32> {
    let mut command: Vec<u16> = run_command_line(exe).encode_utf16().collect();
    command.push(0);
    let mut hkey = null_mut();
    // SAFETY: Static terminated subkey; `hkey` receives the created or opened key.
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            0,
            null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            null(),
            &mut hkey,
            null_mut(),
        )
    };
    if status != ERROR_SUCCESS {
        return Err(status);
    }
    let key = Key(hkey);
    // SAFETY: The key is live and the data is a terminated UTF-16 buffer of exact byte length.
    let status = unsafe {
        RegSetValueExW(
            key.0,
            VALUE_NAME,
            0,
            REG_SZ,
            command.as_ptr().cast(),
            (command.len() * size_of::<u16>()) as u32,
        )
    };
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(status)
    }
}

/// Deletes the Run value; a value that is already gone is success.
pub fn disable() -> Result<(), u32> {
    let mut hkey = null_mut();
    // SAFETY: Static terminated subkey; `hkey` receives the opened key.
    let status = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY, 0, KEY_SET_VALUE, &mut hkey) };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    if status != ERROR_SUCCESS {
        return Err(status);
    }
    let key = Key(hkey);
    // SAFETY: The key is live and the value name is a static terminated string.
    let status = unsafe { RegDeleteValueW(key.0, VALUE_NAME) };
    if status == ERROR_SUCCESS || status == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        Err(status)
    }
}

struct Key(HKEY);

impl Key {
    fn open(access: u32) -> Option<Self> {
        let mut hkey = null_mut();
        // SAFETY: Static terminated subkey; `hkey` receives the opened key.
        let status = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY, 0, access, &mut hkey) };
        (status == ERROR_SUCCESS).then_some(Self(hkey))
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: The handle was opened by this guard and is closed once.
        unsafe { RegCloseKey(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_line_is_the_quoted_path_then_the_tray_switch() {
        assert_eq!(
            run_command_line(Path::new(r"C:\Program Files\Rtm\rtm.exe")),
            r#""C:\Program Files\Rtm\rtm.exe" --tray"#
        );
        assert_eq!(
            run_command_line(Path::new(r"\\?\C:\Tools\rtm.exe")),
            r#""C:\Tools\rtm.exe" --tray"#
        );
    }

    #[test]
    fn temp_and_debug_folders_are_refused() {
        assert_eq!(
            check_exe(Path::new(r"C:\Users\x\AppData\Local\Temp\a\rtm.exe")),
            Err(UnsafePathReason::TempDirectory)
        );
        assert_eq!(
            check_exe(Path::new(r"C:\code\RustTaskManager\target\debug\rtm.exe")),
            Err(UnsafePathReason::DebugBuild)
        );
        assert_eq!(check_exe(Path::new(r"C:\Tools\rtm.exe")), Ok(()));
        assert_eq!(
            check_exe(Path::new(r"C:\code\RustTaskManager\target\release\rtm.exe")),
            Ok(())
        );
        assert_eq!(
            check_exe(Path::new(r"\\server\share\rtm.exe")),
            Err(UnsafePathReason::NetworkPath)
        );
    }
}
