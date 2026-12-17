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
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS},
        System::Registry::{
            HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_EXPAND_SZ,
            REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteValueW,
            RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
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

/// What the `RustTaskManager` Run value holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stored {
    Missing,
    /// A string value (`REG_SZ` / `REG_EXPAND_SZ`).
    Text(String),
    /// A value of another type.
    Other,
}

/// Whose the Run value is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ownership {
    /// There is no value.
    Absent,
    /// It starts this very program with `--tray`: this feature wrote it.
    Ours,
    /// Something else is stored under the name (the text is what to show the user).
    Foreign(String),
}

/// What the "Start with Windows" switch does, given whose the Run value is and the exe it
/// would register (`None` when nothing is installed).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TogglePlan {
    /// The value is ours: remove it. This never needs an installed copy.
    Disable,
    /// Switching on needs an installed copy.
    NeedsInstall,
    Enable(PathBuf),
    /// Another program's value uses the name: ask before replacing it.
    AskReplace {
        existing: String,
        exe: PathBuf,
    },
}

pub fn toggle_plan(ownership: Ownership, exe: Option<PathBuf>) -> TogglePlan {
    match (ownership, exe) {
        (Ownership::Ours, _) => TogglePlan::Disable,
        (_, None) => TogglePlan::NeedsInstall,
        (Ownership::Foreign(existing), Some(exe)) => TogglePlan::AskReplace { existing, exe },
        (Ownership::Absent, Some(exe)) => TogglePlan::Enable(exe),
    }
}

/// Splits a stored command line into the program path and the rest. A quoted path ends at
/// the closing quote; an unquoted one at the first blank.
fn split_command(command: &str) -> (String, String) {
    let command = command.trim();
    if let Some(rest) = command.strip_prefix('"') {
        match rest.split_once('"') {
            Some((path, args)) => (path.to_owned(), args.trim().to_owned()),
            None => (rest.to_owned(), String::new()),
        }
    } else {
        match command.split_once(char::is_whitespace) {
            Some((path, args)) => (path.to_owned(), args.trim().to_owned()),
            None => (command.to_owned(), String::new()),
        }
    }
}

/// Decides whether the stored value is ours: its program is one of `ours` (compared as paths:
/// case-insensitive, `/` as `\`, no verbatim prefix) and its only argument is `--tray`.
pub fn ownership_of(stored: &Stored, ours: &[&Path]) -> Ownership {
    match stored {
        Stored::Missing => Ownership::Absent,
        Stored::Other => Ownership::Foreign(String::new()),
        Stored::Text(text) => {
            let (path, args) = split_command(text);
            let path = normalize_exe_path(&path);
            let same_program = ours
                .iter()
                .any(|exe| normalize_exe_path(&exe.display().to_string()) == path);
            if same_program && args == TRAY_ARGUMENT {
                Ownership::Ours
            } else {
                Ownership::Foreign(text.clone())
            }
        }
    }
}

/// Reads the Run value as it is stored.
fn read_stored() -> Result<Stored, u32> {
    let Some(key) = Key::open(KEY_QUERY_VALUE) else {
        // The Run key itself is missing (or unreadable): there is no value.
        return Ok(Stored::Missing);
    };
    let mut buffer = vec![0u8; 1024];
    loop {
        let (mut kind, mut size) = (0u32, buffer.len() as u32);
        // SAFETY: The key is live and the buffer is writable for `size` bytes.
        let status = unsafe {
            RegQueryValueExW(
                key.0,
                VALUE_NAME,
                null(),
                &mut kind,
                buffer.as_mut_ptr(),
                &mut size,
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(Stored::Missing);
        }
        if status == ERROR_MORE_DATA {
            buffer.resize((size as usize).max(buffer.len() * 2), 0);
            continue;
        }
        if status != ERROR_SUCCESS {
            return Err(status);
        }
        if kind != REG_SZ && kind != REG_EXPAND_SZ {
            return Ok(Stored::Other);
        }
        let units: Vec<u16> = buffer[..size as usize]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .take_while(|unit| *unit != 0)
            .collect();
        return Ok(Stored::Text(String::from_utf16_lossy(&units)));
    }
}

/// Whose the Run value is, for the programs in `ours`.
pub fn ownership(ours: &[&Path]) -> Result<Ownership, u32> {
    read_stored().map(|stored| ownership_of(&stored, ours))
}

/// The programs whose Run value counts as ours: the installed copy and the running one.
pub fn our_exes() -> Vec<PathBuf> {
    let mut exes: Vec<PathBuf> = super::install::installed_exe().into_iter().collect();
    exes.extend(env::current_exe().ok());
    exes
}

/// Whether the Run value starts the installed or this program with `--tray` (a value
/// someone else wrote under the same name does not count).
pub fn is_enabled() -> bool {
    let exes = our_exes();
    let ours: Vec<&Path> = exes.iter().map(PathBuf::as_path).collect();
    ownership(&ours) == Ok(Ownership::Ours)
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

/// Deletes the Run value, but only while it is ours; a value that is gone, or that someone
/// else wrote, is left alone and counts as success.
pub fn disable(ours: &[&Path]) -> Result<(), u32> {
    if ownership(ours)? != Ownership::Ours {
        return Ok(());
    }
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
    fn only_a_value_that_starts_this_exe_with_tray_is_ours() {
        let exe = Path::new(r"C:\Program Files\Rtm\rtm.exe");
        let text = |value: &str| Stored::Text(value.to_owned());
        assert_eq!(ownership_of(&Stored::Missing, &[exe]), Ownership::Absent);
        assert_eq!(
            ownership_of(&text(&run_command_line(exe)), &[exe]),
            Ownership::Ours
        );
        // Case, slashes and a verbatim prefix do not matter; extra blanks neither.
        assert_eq!(
            ownership_of(
                &text(r#"  "c:/program files/RTM/Rtm.EXE"   --tray "#),
                &[exe]
            ),
            Ownership::Ours
        );
        assert_eq!(
            ownership_of(
                &text(r#""\\?\C:\Program Files\Rtm\rtm.exe" --tray"#),
                &[exe]
            ),
            Ownership::Ours
        );
        for foreign in [
            r#""C:\Program Files\Rtm\rtm.exe""#,
            r#""C:\Program Files\Rtm\rtm.exe" --tray --other"#,
            r#""C:\Program Files\Rtm\rtm.exe" --TRAY"#,
            r#""C:\Other\launcher.exe" --tray"#,
            r#"C:\Program Files\Rtm\rtm.exe --tray"#,
            "cmd /c start rtm",
            "",
        ] {
            assert_eq!(
                ownership_of(&text(foreign), &[exe]),
                Ownership::Foreign(foreign.to_owned()),
                "{foreign}"
            );
        }
        assert!(matches!(
            ownership_of(&Stored::Other, &[exe]),
            Ownership::Foreign(_)
        ));
    }

    #[test]
    fn commands_split_at_the_closing_quote_or_the_first_blank() {
        assert_eq!(
            split_command(r#""C:\a b\x.exe" --tray"#),
            (r"C:\a b\x.exe".to_owned(), "--tray".to_owned())
        );
        assert_eq!(
            split_command(r"C:\x.exe --tray"),
            (r"C:\x.exe".to_owned(), "--tray".to_owned())
        );
        assert_eq!(split_command("x"), ("x".to_owned(), String::new()));
        assert_eq!(split_command(r#""unterminated"#).1, "");
    }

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

    /// Writes the Run value as a plain string (a stand-in for another program's value).
    fn write_foreign(text: &str) {
        let mut data: Vec<u16> = text.encode_utf16().collect();
        data.push(0);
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
        assert_eq!(status, ERROR_SUCCESS);
        let key = Key(hkey);
        // SAFETY: The key is live; the data is a terminated UTF-16 buffer of exact length.
        let status = unsafe {
            RegSetValueExW(
                key.0,
                VALUE_NAME,
                0,
                REG_SZ,
                data.as_ptr().cast(),
                (data.len() * 2) as u32,
            )
        };
        assert_eq!(status, ERROR_SUCCESS);
    }

    fn delete_value() {
        if let Some(key) = Key::open(KEY_SET_VALUE) {
            // SAFETY: The key is live and the value name is a static terminated string.
            unsafe { RegDeleteValueW(key.0, VALUE_NAME) };
        }
    }

    /// Touches the real `RustTaskManager` Run value of the current user, so it is skipped
    /// when that value already exists; run it by hand with `--ignored`.
    #[test]
    #[ignore = "writes the HKCU Run value named RustTaskManager (only when it does not exist)"]
    fn a_foreign_value_is_never_deleted_by_disable() {
        let exe = Path::new(r"C:\Tools\rtm.exe");
        if ownership(&[exe]) != Ok(Ownership::Absent) {
            return;
        }
        enable(exe).unwrap();
        assert_eq!(ownership(&[exe]), Ok(Ownership::Ours));
        disable(&[exe]).unwrap();
        assert_eq!(ownership(&[exe]), Ok(Ownership::Absent));

        write_foreign(r#""C:\Other\launcher.exe" --tray"#);
        let seen = ownership(&[exe]);
        let result = disable(&[exe]);
        let after = ownership(&[exe]);
        delete_value();
        assert!(matches!(seen, Ok(Ownership::Foreign(_))), "{seen:?}");
        assert_eq!(result, Ok(()));
        assert!(
            matches!(after, Ok(Ownership::Foreign(_))),
            "disable must leave a foreign value alone: {after:?}"
        );
        assert_eq!(ownership(&[exe]), Ok(Ownership::Absent));
    }

    #[test]
    fn autostart_owned_by_installed_path_is_ours() {
        let installed = Path::new(r"C:\Program Files\RustTaskManager\rtm.exe");
        let portable = Path::new(r"D:\Zip\rtm.exe");
        let stored = Stored::Text(run_command_line(installed));
        assert_eq!(
            ownership_of(&stored, &[portable, installed]),
            Ownership::Ours
        );
        assert!(matches!(
            ownership_of(&stored, &[portable]),
            Ownership::Foreign(_)
        ));
    }

    #[test]
    fn our_value_is_removed_even_with_nothing_installed() {
        let exe = PathBuf::from(r"C:\Program Files\RustTaskManager\rtm.exe");
        // Switching off never needs an installed copy.
        assert_eq!(toggle_plan(Ownership::Ours, None), TogglePlan::Disable);
        assert_eq!(
            toggle_plan(Ownership::Ours, Some(exe.clone())),
            TogglePlan::Disable
        );
        // Switching on does.
        assert_eq!(
            toggle_plan(Ownership::Absent, None),
            TogglePlan::NeedsInstall
        );
        assert_eq!(
            toggle_plan(Ownership::Foreign("x".into()), None),
            TogglePlan::NeedsInstall
        );
        assert_eq!(
            toggle_plan(Ownership::Absent, Some(exe.clone())),
            TogglePlan::Enable(exe.clone())
        );
        assert_eq!(
            toggle_plan(Ownership::Foreign("x".into()), Some(exe.clone())),
            TogglePlan::AskReplace {
                existing: "x".into(),
                exe
            }
        );
    }
}
