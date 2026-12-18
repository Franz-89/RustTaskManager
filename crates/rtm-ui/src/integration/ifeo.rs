//! Image File Execution Options (IFEO) replacement for Windows Task Manager (`taskmgr.exe`).
//!
//! Writes or removes `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution
//! Options\taskmgr.exe` value `Debugger = "<full path of rtm.exe>"`.
//! Elevation is requested on demand via `ShellExecuteExW` (`runas`) invoking `--ifeo on|off`.
//!
//! Because the registered program is started by Windows with whatever rights the caller
//! asks for (including elevated ones), `rtm.exe` is only accepted when it lives in a
//! folder ordinary users cannot write to: the Program Files folders on a fixed drive,
//! checked on the final path (no UNC, no junction or short-name escape).

use super::{
    ComGuard, ElevatedWork, args::IfeoMode, confirm_task_dialog, format_win32_error, is_elevated,
    post_error, raise_if_ownerless, show_error_dialog, system_dir,
};
use crate::strings::{Key, Language, wide};
use std::{
    env,
    ffi::OsString,
    mem::size_of,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Component, Path, PathBuf},
    ptr::{null, null_mut},
    thread,
};
use windows_sys::{
    Win32::{
        Foundation::{
            CloseHandle, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_BAD_PATHNAME,
            ERROR_CANCELLED, ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS, ERROR_TIMEOUT,
            GetLastError, HWND, WAIT_OBJECT_0,
        },
        Storage::FileSystem::{
            CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES,
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDriveTypeW,
            GetFinalPathNameByHandleW, OPEN_EXISTING, VOLUME_NAME_DOS,
        },
        System::{
            Com::CoTaskMemFree,
            Environment::ExpandEnvironmentStringsW,
            Registry::{
                HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_READ, KEY_SET_VALUE, KEY_WOW64_64KEY,
                REG_EXPAND_SZ, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey, RegCreateKeyExW,
                RegDeleteKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryInfoKeyW,
                RegQueryValueExW, RegSetValueExW,
            },
            Threading::{GetExitCodeProcess, WaitForSingleObject},
        },
        UI::{
            Controls::{
                TASKDIALOG_BUTTON, TASKDIALOG_COMMON_BUTTON_FLAGS, TASKDIALOGCONFIG,
                TASKDIALOGCONFIG_0, TD_WARNING_ICON, TDCBF_CANCEL_BUTTON,
                TDF_ALLOW_DIALOG_CANCELLATION, TaskDialogIndirect,
            },
            Shell::{
                FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX64, FOLDERID_ProgramFilesX86,
                KF_FLAG_DEFAULT, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
                SHGetKnownFolderPath, ShellExecuteExW,
            },
            WindowsAndMessaging::{IDCANCEL, SW_HIDE},
        },
    },
    core::{GUID, PCWSTR},
    w,
};

pub const IFEO_SUBKEY_DISPLAY: &str =
    r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\taskmgr.exe";
const IFEO_SUBKEY: PCWSTR =
    w!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\taskmgr.exe");
const DEBUGGER_VALUE: PCWSTR = w!("Debugger");
const DRIVE_FIXED: u32 = 3;
/// How long the unelevated instance waits for the elevated helper after UAC consent.
const HELPER_TIMEOUT_MS: u32 = 60_000;

/// Current state of the Task Manager IFEO `Debugger` registry value relative to this executable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IfeoStatus {
    /// No `Debugger` value is set for `taskmgr.exe`.
    Disabled,
    /// `Debugger` points to this exact `rtm.exe` path (case-insensitive).
    EnabledByUs,
    /// `Debugger` points to a different executable path.
    EnabledByOther(String),
    /// `Debugger` names an `rtm.exe` that no longer exists (a deleted or moved install).
    Broken(String),
}

/// Reason why the current executable path is unsafe to register as the Task Manager replacement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnsafePathReason {
    TempDirectory,
    DebugBuild,
    /// A UNC path or a network share.
    NetworkPath,
    /// Removable, optical, RAM or otherwise not a fixed local drive.
    NotFixedDrive,
    /// Not inside a Program Files folder, so users may be able to replace the file.
    NotProtectedFolder,
    /// The final path could not be determined.
    Unresolvable,
}

/// A `Debugger` registry value as stored and with environment variables expanded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DebuggerValue {
    pub raw: String,
    pub expanded: String,
}

impl DebuggerValue {
    /// A plain `REG_SZ` value, which needs no expansion.
    pub fn plain(text: &str) -> Self {
        Self {
            raw: text.to_owned(),
            expanded: text.to_owned(),
        }
    }
}

/// Removes a `\\?\` prefix from a path in UTF-16, mapping `\\?\UNC\server\share` to
/// `\\server\share` and leaving other paths untouched.
pub fn strip_verbatim_wide(path: &[u16]) -> Vec<u16> {
    let units = |text: &str| text.encode_utf16().collect::<Vec<_>>();
    let (verbatim, unc, device) = (units(r"\\?\"), units(r"\\?\UNC\"), units(r"\??\"));
    if let Some(rest) = path.strip_prefix(unc.as_slice()) {
        let mut stripped = units(r"\\");
        stripped.extend_from_slice(rest);
        stripped
    } else if let Some(rest) = path
        .strip_prefix(verbatim.as_slice())
        .or_else(|| path.strip_prefix(device.as_slice()))
    {
        rest.to_vec()
    } else {
        path.to_vec()
    }
}

fn strip_verbatim(path: &str) -> String {
    let wide: Vec<u16> = path.encode_utf16().collect();
    String::from_utf16_lossy(&strip_verbatim_wide(&wide))
}

/// Normalizes an executable path for case-insensitive comparison.
pub fn normalize_exe_path(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"').trim();
    strip_verbatim(trimmed)
        .replace('/', "\\")
        .to_ascii_lowercase()
}

/// The executable path named by a `Debugger` command line: the quoted path, or else the text
/// up to the first `.exe` that ends the text or is followed by whitespace (so arguments after
/// an unquoted path are dropped, as CreateProcess would read it). Text without `.exe` is
/// returned whole.
pub fn debugger_exe_text(command: &str) -> &str {
    let text = command.trim();
    if let Some(rest) = text.strip_prefix('"') {
        return rest.split('"').next().unwrap_or("");
    }
    let lower = text.to_ascii_lowercase();
    let mut from = 0;
    while let Some(found) = lower[from..].find(".exe") {
        let end = from + found + 4;
        if lower[end..].chars().next().is_none_or(char::is_whitespace) {
            return &text[..end];
        }
        from = end;
    }
    text
}

/// The quoted `Debugger` value for `exe` as NUL-terminated UTF-16, built from the
/// wide path itself so no character is lost to a lossy conversion.
pub fn debugger_value_wide(exe: &Path) -> Vec<u16> {
    let path = strip_verbatim_wide(&exe.as_os_str().encode_wide().collect::<Vec<_>>());
    let quote = u16::from(b'"');
    let mut value = vec![quote];
    value.extend(path);
    value.push(quote);
    value.push(0);
    value
}

/// Formats the quoted `Debugger` registry value string for `exe`.
pub fn format_debugger_value(exe: &Path) -> String {
    let value = debugger_value_wide(exe);
    String::from_utf16_lossy(&value[..value.len() - 1])
}

/// Compares a `Debugger` value against `current_exe`, using the expanded text.
pub fn compare_debugger_value(value: Option<&DebuggerValue>, current_exe: &Path) -> IfeoStatus {
    let Some(value) = value.filter(|value| !value.raw.trim().is_empty()) else {
        return IfeoStatus::Disabled;
    };
    let current_norm = normalize_exe_path(&current_exe.display().to_string());
    if !current_norm.is_empty()
        && normalize_exe_path(debugger_exe_text(&value.expanded)) == current_norm
    {
        IfeoStatus::EnabledByUs
    } else {
        IfeoStatus::EnabledByOther(value.raw.trim().to_owned())
    }
}

/// The status of a `Debugger` value for the executables that count as ours (the installed
/// copy and the running one). A value naming an `rtm.exe` that does not exist is `Broken`
/// whoever wrote it: it is the leftover of an install, not another program.
pub fn status_for(
    value: Option<&DebuggerValue>,
    ours: &[&Path],
    exists: impl Fn(&Path) -> bool,
) -> IfeoStatus {
    let Some(value) = value.filter(|value| !value.raw.trim().is_empty()) else {
        return IfeoStatus::Disabled;
    };
    if debugger_points_to_missing_rtm(value, exists) {
        return IfeoStatus::Broken(value.raw.trim().to_owned());
    }
    let stored = normalize_exe_path(debugger_exe_text(&value.expanded));
    let is_ours = ours.iter().any(|exe| {
        let exe = normalize_exe_path(&exe.display().to_string());
        !exe.is_empty() && exe == stored
    });
    if is_ours {
        IfeoStatus::EnabledByUs
    } else {
        IfeoStatus::EnabledByOther(value.raw.trim().to_owned())
    }
}

/// The executable the integration writes: the installed copy, else the running one when it is
/// safe. `None` means nothing can be registered.
fn target_from(exe: Option<PathBuf>) -> Result<PathBuf, u32> {
    exe.ok_or(ERROR_BAD_PATHNAME)
}

/// Whether `exe` may be registered as the Task Manager replacement.
fn is_registrable(exe: &Path) -> bool {
    drive_is_fixed(exe) && validate_exe_path(exe, &known_temp_dirs(), &protected_dirs()).is_ok()
}

/// The checked path the IFEO value must name.
fn target_exe() -> Result<PathBuf, u32> {
    let exe = target_from(super::install::integration_exe())?;
    if is_registrable(&exe) {
        Ok(exe)
    } else {
        Err(ERROR_BAD_PATHNAME)
    }
}

/// The live status relative to the installed and the running copy.
fn live_status(value: Option<&DebuggerValue>) -> Result<IfeoStatus, u32> {
    let identity = identity_path().ok_or(ERROR_FILE_NOT_FOUND)?;
    let installed = super::install::integration_exe();
    let mut ours = vec![identity.as_path()];
    ours.extend(installed.as_deref());
    Ok(status_for(value, &ours, Path::exists))
}

/// What a registry change has to do once the current value is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Change {
    Write,
    Delete,
    Nothing,
}

/// Decide the registry operation. A foreign `Debugger` value is only replaced on
/// `force` (the UI sets it after the user confirmed) and is never deleted.
fn plan_change(mode: IfeoMode, status: &IfeoStatus, force: bool) -> Result<Change, u32> {
    match (mode, status) {
        (IfeoMode::Enable, IfeoStatus::Disabled | IfeoStatus::EnabledByUs) => Ok(Change::Write),
        (IfeoMode::Enable, IfeoStatus::EnabledByOther(_)) if force => Ok(Change::Write),
        // A file that no longer exists is replaced without a confirmation, and turning the
        // replacement off removes it: it only breaks Ctrl+Shift+Esc.
        (IfeoMode::Enable, IfeoStatus::Broken(_)) => Ok(Change::Write),
        (IfeoMode::Disable, IfeoStatus::Broken(_) | IfeoStatus::EnabledByUs) => Ok(Change::Delete),
        (IfeoMode::Disable, IfeoStatus::Disabled) => Ok(Change::Nothing),
        (_, IfeoStatus::EnabledByOther(_)) => Err(ERROR_ALREADY_EXISTS),
    }
}

/// Whether `norm` (normalized, lowercase) is `dir` or inside it.
fn is_inside(norm: &str, dir: &str) -> bool {
    let dir = dir.trim_end_matches('\\');
    !dir.is_empty()
        && (norm == dir
            || norm
                .strip_prefix(dir)
                .is_some_and(|rest| rest.starts_with('\\')))
}

/// Decides whether `exe` (already resolved to its final path) may be registered:
/// a drive-letter path, not in a temporary folder or a debug build, and inside one
/// of `protected_dirs`. Drive type is checked separately by the caller.
pub fn validate_exe_path(
    exe: &Path,
    temp_dirs: &[PathBuf],
    protected_dirs: &[PathBuf],
) -> Result<(), UnsafePathReason> {
    let norm = normalize_exe_path(&exe.display().to_string());
    if norm.is_empty() {
        return Err(UnsafePathReason::Unresolvable);
    }
    if norm.starts_with("\\\\") {
        return Err(UnsafePathReason::NetworkPath);
    }
    let bytes = norm.as_bytes();
    if !(bytes.len() >= 3 && bytes[0].is_ascii_lowercase() && &bytes[1..3] == b":\\") {
        return Err(UnsafePathReason::Unresolvable);
    }

    for temp in temp_dirs {
        if is_inside(&norm, &normalize_exe_path(&temp.display().to_string())) {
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
        if components[i] == "target"
            && (components.get(i + 1).is_some_and(|c| c == "debug")
                || components.get(i + 2).is_some_and(|c| c == "debug"))
        {
            return Err(UnsafePathReason::DebugBuild);
        }
    }

    let protected = protected_dirs
        .iter()
        .any(|dir| is_inside(&norm, &normalize_exe_path(&dir.display().to_string())));
    if protected {
        Ok(())
    } else {
        Err(UnsafePathReason::NotProtectedFolder)
    }
}

fn reason_text(reason: Result<(), UnsafePathReason>) -> &'static str {
    match reason {
        Ok(()) => "allowed",
        Err(UnsafePathReason::TempDirectory) => "refused (temporary folder)",
        Err(UnsafePathReason::DebugBuild) => "refused (target\\debug build)",
        Err(UnsafePathReason::NetworkPath) => "refused (network path)",
        Err(UnsafePathReason::NotFixedDrive) => "refused (not a fixed drive)",
        Err(UnsafePathReason::NotProtectedFolder) => "refused (not under Program Files)",
        Err(UnsafePathReason::Unresolvable) => "refused (path cannot be resolved)",
    }
}

/// Builds a human-readable dry-run report describing the exact registry operation that would run.
pub fn format_dry_run_report(
    mode: IfeoMode,
    exe: &Path,
    validation: Result<(), UnsafePathReason>,
    status: Option<&IfeoStatus>,
    force: bool,
) -> String {
    let current = match status {
        Some(IfeoStatus::Disabled) => "none".to_owned(),
        Some(IfeoStatus::EnabledByUs) => "this executable".to_owned(),
        Some(IfeoStatus::EnabledByOther(other)) => format!("another program: {other}"),
        Some(IfeoStatus::Broken(missing)) => format!("a file that does not exist: {missing}"),
        None => "unreadable".to_owned(),
    };
    match mode {
        IfeoMode::Enable => format!(
            "[dry-run] IFEO Enable\n  Key: {IFEO_SUBKEY_DISPLAY}\n  Action: SET REG_SZ value \"Debugger\"\n  Data: {}\n  Path check: {}\n  Current value: {current}\n  Overwrite foreign value: {}",
            format_debugger_value(exe),
            reason_text(validation),
            if force { "yes (--force)" } else { "no" },
        ),
        IfeoMode::Disable => format!(
            "[dry-run] IFEO Disable\n  Key: {IFEO_SUBKEY_DISPLAY}\n  Action: DELETE value \"Debugger\" (only when it is ours or names a missing rtm.exe)\n  Current value: {current}"
        ),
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

pub(super) fn known_folder(id: &GUID) -> Option<PathBuf> {
    let mut path = null_mut();
    // SAFETY: The folder ID is a static GUID and the output receives a CoTaskMem string.
    let result = unsafe { SHGetKnownFolderPath(id, KF_FLAG_DEFAULT as u32, null_mut(), &mut path) };
    if result < 0 || path.is_null() {
        return None;
    }
    // SAFETY: On success the string is NUL-terminated; it is freed right after the copy.
    let folder = unsafe {
        let mut len = 0;
        while *path.add(len) != 0 {
            len += 1;
        }
        let folder = PathBuf::from(OsString::from_wide(std::slice::from_raw_parts(path, len)));
        CoTaskMemFree(path.cast());
        folder
    };
    Some(folder)
}

/// The Program Files folders, from the known-folder service (the registry, not the
/// process environment, so a caller cannot redirect them).
fn protected_dirs() -> Vec<PathBuf> {
    [
        &FOLDERID_ProgramFiles,
        &FOLDERID_ProgramFilesX86,
        &FOLDERID_ProgramFilesX64,
    ]
    .into_iter()
    .filter_map(known_folder)
    .collect()
}

/// The final path of this executable with every link, junction and 8.3 short name
/// resolved, in `\\?\` form.
fn final_exe_path() -> Option<PathBuf> {
    let exe = wide(&env::current_exe().ok()?.display().to_string());
    // SAFETY: The path is terminated; the handle is only used to ask for its final path.
    let handle = unsafe {
        CreateFileW(
            exe.as_ptr(),
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            null_mut(),
        )
    };
    if handle as isize == -1 {
        return None;
    }
    let mut buffer = vec![0u16; 32_768];
    // SAFETY: The handle is live and the buffer is writable for its stated length.
    let len = unsafe {
        GetFinalPathNameByHandleW(
            handle,
            buffer.as_mut_ptr(),
            buffer.len() as u32,
            FILE_NAME_NORMALIZED | VOLUME_NAME_DOS,
        )
    } as usize;
    // SAFETY: The handle was opened above.
    unsafe { CloseHandle(handle) };
    (len > 0 && len < buffer.len()).then(|| PathBuf::from(OsString::from_wide(&buffer[..len])))
}

fn drive_is_fixed(path: &Path) -> bool {
    let normalized = strip_verbatim(&path.display().to_string());
    let Some(root) = normalized.get(..3) else {
        return false;
    };
    let root = wide(root);
    // SAFETY: The root is a terminated drive root such as `C:\`.
    unsafe { GetDriveTypeW(root.as_ptr()) == DRIVE_FIXED }
}

/// Resolves this executable and checks it may be registered. Returns the path to
/// register (the final path, without the `\\?\` prefix).
pub fn checked_exe_path() -> Result<PathBuf, UnsafePathReason> {
    let resolved = final_exe_path().ok_or(UnsafePathReason::Unresolvable)?;
    let plain = PathBuf::from(strip_verbatim(&resolved.display().to_string()));
    // Reject network paths before asking about the drive type of a share.
    if normalize_exe_path(&plain.display().to_string()).starts_with("\\\\") {
        return Err(UnsafePathReason::NetworkPath);
    }
    if !drive_is_fixed(&plain) {
        return Err(UnsafePathReason::NotFixedDrive);
    }
    validate_exe_path(&plain, &known_temp_dirs(), &protected_dirs())?;
    Ok(plain)
}

/// The path this executable is compared with: its final path when resolvable.
fn identity_path() -> Option<PathBuf> {
    final_exe_path().or_else(|| env::current_exe().ok())
}

/// Reads the live IFEO status for `taskmgr.exe` without requiring administrator rights.
/// A registry read error is reported as an error, never as "disabled".
pub fn query_status_checked() -> Result<IfeoStatus, u32> {
    live_status(read_debugger_value()?.as_ref())
}

/// Status for the menu, where an unreadable value is shown as a foreign one so the
/// menu never offers to overwrite something it could not read.
pub fn query_status() -> IfeoStatus {
    match query_status_checked() {
        Ok(status) => status,
        Err(code) => IfeoStatus::EnabledByOther(format_win32_error(code)),
    }
}

/// Decodes registry string data: everything up to the first NUL.
fn decode_registry_string(units: &[u16]) -> String {
    let end = units
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
}

pub(super) fn expand_environment(text: &str) -> Option<String> {
    let source = wide(text);
    let mut buffer = vec![0u16; 1024];
    for _ in 0..2 {
        // SAFETY: The source is terminated and the buffer has the stated capacity.
        let needed = unsafe {
            ExpandEnvironmentStringsW(source.as_ptr(), buffer.as_mut_ptr(), buffer.len() as u32)
        } as usize;
        if needed == 0 {
            return None;
        }
        if needed <= buffer.len() {
            return Some(decode_registry_string(&buffer[..needed]));
        }
        buffer.resize(needed, 0);
    }
    None
}

/// Reads the `Debugger` value. `Ok(None)` means the key or value does not exist;
/// every other failure is an `Err` carrying the Win32 error.
pub fn read_debugger_value() -> Result<Option<DebuggerValue>, u32> {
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
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if status != ERROR_SUCCESS {
        return Err(status);
    }
    let result = read_value(hkey);
    // SAFETY: `hkey` was opened by RegOpenKeyExW above.
    unsafe { RegCloseKey(hkey) };
    result
}

fn read_value(
    hkey: windows_sys::Win32::System::Registry::HKEY,
) -> Result<Option<DebuggerValue>, u32> {
    let mut reg_type = 0u32;
    let mut byte_len = 0u32;
    // SAFETY: Querying size with a null data buffer is allowed on the live handle.
    let size = unsafe {
        RegQueryValueExW(
            hkey,
            DEBUGGER_VALUE,
            null(),
            &mut reg_type,
            null_mut(),
            &mut byte_len,
        )
    };
    if size == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if size != ERROR_SUCCESS && size != ERROR_MORE_DATA {
        return Err(size);
    }
    // The value may grow between the size query and the read, so retry a few times.
    let mut capacity = byte_len as usize;
    for _ in 0..4 {
        let mut units = vec![0u16; capacity.div_ceil(2) + 1];
        let mut actual = (units.len() * 2) as u32;
        // SAFETY: `units` is writable for `actual` bytes.
        let read = unsafe {
            RegQueryValueExW(
                hkey,
                DEBUGGER_VALUE,
                null(),
                &mut reg_type,
                units.as_mut_ptr().cast(),
                &mut actual,
            )
        };
        match read {
            ERROR_SUCCESS => {
                let count = ((actual as usize) / 2).min(units.len());
                return Ok(Some(match reg_type {
                    REG_SZ => DebuggerValue::plain(&decode_registry_string(&units[..count])),
                    REG_EXPAND_SZ => {
                        let raw = decode_registry_string(&units[..count]);
                        let expanded = expand_environment(&raw).unwrap_or_else(|| raw.clone());
                        DebuggerValue { raw, expanded }
                    }
                    other => {
                        DebuggerValue::plain(&format!("(unsupported registry value type {other})"))
                    }
                }));
            }
            ERROR_MORE_DATA => capacity = (actual as usize).max(capacity * 2),
            ERROR_FILE_NOT_FOUND => return Ok(None),
            error => return Err(error),
        }
    }
    Err(ERROR_MORE_DATA)
}

/// Runs the non-UI `--ifeo on|off` helper mode. Returns the process exit code (0 on success).
/// When `dry_run` is `true`, nothing is written to the registry; the planned operation is printed.
pub fn run_cli_mode(mode: IfeoMode, dry_run: bool, force: bool) -> i32 {
    if dry_run {
        let (exe, validation) = match target_exe() {
            Ok(path) => (path, Ok(())),
            Err(_) => (
                env::current_exe().unwrap_or_default(),
                Err(checked_exe_path()
                    .err()
                    .unwrap_or(UnsafePathReason::NotProtectedFolder)),
            ),
        };
        let status = query_status_checked().ok();
        println!(
            "{}",
            format_dry_run_report(mode, &exe, validation, status.as_ref(), force)
        );
        return 0;
    }
    match apply_registry_change(mode, force) {
        Ok(()) => 0,
        Err(code) => {
            eprintln!("IFEO change failed: {}", format_win32_error(code));
            code as i32
        }
    }
}

fn apply_registry_change(mode: IfeoMode, force: bool) -> Result<(), u32> {
    let status = live_status(read_debugger_value()?.as_ref())?;
    match plan_change(mode, &status, force)? {
        Change::Nothing => Ok(()),
        Change::Write => write_debugger(&target_exe()?),
        Change::Delete => delete_debugger(),
    }
}

/// Whether an existing `Debugger` value names an `rtm.exe` that no longer exists (a
/// leftover of a deleted or moved install), which an install may safely replace.
fn debugger_points_to_missing_rtm(value: &DebuggerValue, exists: impl Fn(&Path) -> bool) -> bool {
    let path = Path::new(debugger_exe_text(&value.expanded));
    path.file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("rtm.exe"))
        && !exists(path)
}

/// Enables the IFEO replacement for `exe` (the installed copy), used by the elevated
/// install helper. The path must pass the same safety checks as `--ifeo on`.
pub(crate) fn enable_for(exe: &Path, force: bool) -> Result<(), u32> {
    if !is_registrable(exe) {
        return Err(ERROR_BAD_PATHNAME);
    }
    let current = read_debugger_value()?;
    let status = compare_debugger_value(current.as_ref(), exe);
    let stale = current
        .as_ref()
        .is_some_and(|value| debugger_points_to_missing_rtm(value, Path::exists));
    match plan_change(IfeoMode::Enable, &status, force || stale)? {
        Change::Write => write_debugger(exe),
        Change::Delete | Change::Nothing => Ok(()),
    }
}

/// Removes the IFEO replacement when it points at `exe`; any other value is left alone.
pub(crate) fn disable_if_ours(exe: &Path) -> Result<(), u32> {
    let status = compare_debugger_value(read_debugger_value()?.as_ref(), exe);
    match status {
        IfeoStatus::EnabledByUs => delete_debugger(),
        IfeoStatus::Disabled | IfeoStatus::EnabledByOther(_) | IfeoStatus::Broken(_) => Ok(()),
    }
}

fn write_debugger(exe: &Path) -> Result<(), u32> {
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
    let data = debugger_value_wide(exe);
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

fn delete_debugger() -> Result<(), u32> {
    let mut hkey = null_mut();
    // SAFETY: Static NUL-terminated subkey; `hkey` receives the opened handle.
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            IFEO_SUBKEY,
            0,
            KEY_SET_VALUE | KEY_QUERY_VALUE | KEY_WOW64_64KEY,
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
    let mut subkeys = 0u32;
    let mut values = 0u32;
    // SAFETY: `hkey` is live; only the two count out-parameters are requested.
    let info_status = unsafe {
        RegQueryInfoKeyW(
            hkey,
            null_mut(),
            null_mut(),
            null(),
            &mut subkeys,
            null_mut(),
            null_mut(),
            &mut values,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        )
    };
    // SAFETY: `hkey` was opened above.
    unsafe { RegCloseKey(hkey) };
    if del_status != ERROR_SUCCESS && del_status != ERROR_FILE_NOT_FOUND {
        return Err(del_status);
    }
    if info_status == ERROR_SUCCESS && should_delete_empty_key(values, subkeys) {
        // SAFETY: Static NUL-terminated taskmgr.exe subkey (never a parent). The call
        // would also remove any values, but they were just counted as none; it fails (leaving the
        // key) if a subkey appeared meanwhile.
        unsafe { RegDeleteKeyExW(HKEY_LOCAL_MACHINE, IFEO_SUBKEY, KEY_WOW64_64KEY, 0) };
    }
    Ok(())
}

/// Whether the `taskmgr.exe` IFEO key is left empty (no values, no subkeys) after removing
/// our `Debugger` value, so it can be removed too and the registry returns to how it was.
fn should_delete_empty_key(values: u32, subkeys: u32) -> bool {
    values == 0 && subkeys == 0
}

/// Handles `Command::ToggleReplaceTaskManager` from the UI. Dialogs and the cheap
/// checks run here on the UI thread; the registry write or the elevated helper (UAC
/// and the wait for it) run on a worker thread that reports errors back to the UI.
pub fn toggle_from_ui(owner: HWND, language: Language) {
    let title = language.get(Key::ReplaceTaskManager);
    let status = match query_status_checked() {
        Ok(status) => status,
        Err(code) => {
            show_error_dialog(
                owner,
                title,
                language.get(Key::IfeoErrorTitle),
                &format_win32_error(code),
            );
            return;
        }
    };

    let (mode, force) = match status {
        IfeoStatus::EnabledByUs => (IfeoMode::Disable, false),
        IfeoStatus::Disabled => {
            if !confirm_enable(owner, language, None) {
                return;
            }
            (IfeoMode::Enable, false)
        }
        IfeoStatus::EnabledByOther(other) => {
            if !confirm_enable(owner, language, Some(&other)) {
                return;
            }
            (IfeoMode::Enable, true)
        }
        // The file is gone: repair it (with an installed copy) or turn the replacement off.
        IfeoStatus::Broken(_) => match ask_broken(owner, language, target_exe().is_ok()) {
            Some(mode) => (mode, false),
            None => return,
        },
    };
    run_toggle(owner, language, mode, force);
}

/// Handles `Command::RepairIntegration`: points the replacement at the installed copy again.
pub fn repair_from_ui(owner: HWND, language: Language) {
    // The page may be stale: only a value that is still broken is repaired, and never forced.
    if !repair_allowed(&query_status()) {
        super::post_settings_refresh(owner as isize);
        return;
    }
    if ensure_target(owner, language) {
        run_toggle(owner, language, IfeoMode::Enable, false);
    }
}

/// Whether Repair may start the helper for `status`.
fn repair_allowed(status: &IfeoStatus) -> bool {
    matches!(status, IfeoStatus::Broken(_))
}

/// What a broken replacement can become: repaired, which needs a copy to point at, or
/// turned off, which never does.
fn broken_choices(can_repair: bool) -> Vec<IfeoMode> {
    if can_repair {
        vec![IfeoMode::Enable, IfeoMode::Disable]
    } else {
        vec![IfeoMode::Disable]
    }
}

/// Asks what to do with a replacement that points at a missing file: Repair (when there is
/// a copy to point at) or Restore Task Manager. `None` when the dialog was closed.
fn ask_broken(owner: HWND, language: Language, can_repair: bool) -> Option<IfeoMode> {
    let title = wide(language.get(Key::ReplaceTaskManager));
    let instruction = wide(language.get(Key::SettingReplaceBroken));
    let content = wide(language.get(Key::IfeoBrokenBody));
    let labels: Vec<(IfeoMode, Vec<u16>)> = broken_choices(can_repair)
        .into_iter()
        .map(|mode| {
            let key = match mode {
                IfeoMode::Enable => Key::RepairButton,
                IfeoMode::Disable => Key::RestoreTaskManagerButton,
            };
            (mode, wide(language.get(key)))
        })
        .collect();
    let buttons: Vec<TASKDIALOG_BUTTON> = labels
        .iter()
        .enumerate()
        .map(|(index, (_, label))| TASKDIALOG_BUTTON {
            nButtonID: 1001 + index as i32,
            pszButtonText: label.as_ptr(),
        })
        .collect();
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
        nDefaultButton: 1001,
        pfCallback: raise_if_ownerless(owner),
        ..Default::default()
    };
    let mut pressed = 0i32;
    // SAFETY: `config`, `buttons` and every wide string stay alive across the modal call.
    let hr = unsafe { TaskDialogIndirect(&config, &mut pressed, null_mut(), null_mut()) };
    if hr < 0 {
        return None;
    }
    usize::try_from(pressed - 1001)
        .ok()
        .and_then(|index| labels.get(index))
        .map(|(mode, _)| *mode)
}

/// Runs the change on a worker thread (the registry write or the elevated helper). Nothing
/// happens while another elevated change (an install, for one) is running.
fn run_toggle(owner: HWND, language: Language, mode: IfeoMode, force: bool) {
    let title = language.get(Key::ReplaceTaskManager);
    let Some(work) = ElevatedWork::try_begin() else {
        return;
    };
    let owner_id = owner as isize;
    let failed_title = language.get(Key::IfeoErrorTitle);
    let changed = language.get(Key::IfeoChangedBody);
    let spawned = thread::Builder::new()
        .name("rtm-ifeo".to_owned())
        .spawn(move || {
            let _com = ComGuard::init();
            let result = if is_elevated() {
                apply_registry_change(mode, force)
            } else {
                launch_elevated_helper(owner_id as HWND, mode, force)
            };
            drop(work);
            if let Err(code) = result
                && code != ERROR_CANCELLED
            {
                let message = if code == ERROR_ALREADY_EXISTS {
                    changed.to_owned()
                } else {
                    format_win32_error(code)
                };
                post_error(owner_id, title, failed_title, &message);
            }
            super::post_settings_refresh(owner_id);
        });
    // A failed spawn drops the closure, and the lock with it.
    let _ = spawned;
}

/// Checks that there is an installed (or otherwise safe) copy to register, and says why not.
fn ensure_target(owner: HWND, language: Language) -> bool {
    if target_exe().is_ok() {
        return true;
    }
    if super::install::integration_exe().is_none() {
        show_error_dialog(
            owner,
            language.get(Key::ReplaceTaskManager),
            language.get(Key::InstallRequiredTitle),
            language.get(Key::InstallRequiredBody),
        );
    } else {
        show_unsafe_path_dialog(owner, language, UnsafePathReason::NotProtectedFolder);
    }
    false
}

/// Validate the location and ask the user. `other` is a foreign `Debugger` value
/// that will be replaced.
fn confirm_enable(owner: HWND, language: Language, other: Option<&str>) -> bool {
    let title = language.get(Key::ReplaceTaskManager);
    if !ensure_target(owner, language) {
        return false;
    }
    match other {
        None => confirm_task_dialog(
            owner,
            title,
            language.get(Key::IfeoEnableTitle),
            language.get(Key::IfeoEnableBody),
            language.get(Key::IfeoEnableButton),
            false,
        ),
        Some(other) => confirm_replace_other(owner, language, other),
    }
}

/// The answer to the question about another program's Task Manager replacement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplaceAnswer {
    /// Replace it.
    Replace,
    /// Go on without replacing it (only offered when `allow_skip` is set).
    Skip,
    /// Esc, the close button or Cancel: stop altogether.
    Cancel,
}

/// Asks before replacing `other`, the Task Manager replacement another program set up. With
/// `allow_skip` a second button goes on without the replacement; closing the dialog or Esc
/// is always [`ReplaceAnswer::Cancel`].
pub(super) fn ask_replace_other(
    owner: HWND,
    language: Language,
    other: &str,
    allow_skip: bool,
) -> ReplaceAnswer {
    const REPLACE_ID: i32 = 1001;
    const SKIP_ID: i32 = 1002;
    let body = format!(
        "{}\n{}\n\n{}",
        language.get(Key::IfeoOtherCurrent),
        other,
        language.get(Key::IfeoEnableBody),
    );
    let title = wide(language.get(Key::ReplaceTaskManager));
    let instruction = wide(language.get(Key::IfeoOtherTitle));
    let content = wide(&body);
    let replace = wide(language.get(Key::IfeoOverwriteButton));
    let skip = wide(language.get(Key::InstallWithoutReplacingButton));
    let mut buttons = vec![TASKDIALOG_BUTTON {
        nButtonID: REPLACE_ID,
        pszButtonText: replace.as_ptr(),
    }];
    if allow_skip {
        buttons.push(TASKDIALOG_BUTTON {
            nButtonID: SKIP_ID,
            pszButtonText: skip.as_ptr(),
        });
    }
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
        nDefaultButton: IDCANCEL,
        pfCallback: raise_if_ownerless(owner),
        ..Default::default()
    };
    let mut pressed = 0i32;
    // SAFETY: `config`, `buttons` and every wide string stay alive across the modal call.
    let hr = unsafe { TaskDialogIndirect(&config, &mut pressed, null_mut(), null_mut()) };
    if hr < 0 {
        // The dialog could not be shown: the previous behaviour, no replacement.
        return if allow_skip {
            ReplaceAnswer::Skip
        } else {
            ReplaceAnswer::Cancel
        };
    }
    match pressed {
        REPLACE_ID if hr >= 0 => ReplaceAnswer::Replace,
        SKIP_ID if hr >= 0 && allow_skip => ReplaceAnswer::Skip,
        _ => ReplaceAnswer::Cancel,
    }
}

/// Asks before replacing `other` (the switch's question: Replace or Cancel).
pub(super) fn confirm_replace_other(owner: HWND, language: Language, other: &str) -> bool {
    ask_replace_other(owner, language, other, false) == ReplaceAnswer::Replace
}

/// The install's question: replace, install without the replacement, or cancel the install.
pub(super) fn ask_replace_for_install(
    owner: HWND,
    language: Language,
    other: &str,
) -> ReplaceAnswer {
    ask_replace_other(owner, language, other, true)
}

fn show_unsafe_path_dialog(owner: HWND, language: Language, reason: UnsafePathReason) {
    let body = match reason {
        UnsafePathReason::TempDirectory => language.get(Key::IfeoUnsafeTempBody),
        UnsafePathReason::DebugBuild => language.get(Key::IfeoUnsafeDebugBody),
        UnsafePathReason::NetworkPath
        | UnsafePathReason::NotFixedDrive
        | UnsafePathReason::NotProtectedFolder
        | UnsafePathReason::Unresolvable => language.get(Key::IfeoUnsafeLocationBody),
    };
    show_error_dialog(
        owner,
        language.get(Key::ReplaceTaskManager),
        language.get(Key::IfeoUnsafeTitle),
        body,
    );
}

/// The command-line arguments of the elevated helper.
fn helper_arguments(mode: IfeoMode, force: bool) -> String {
    let mut arguments = match mode {
        IfeoMode::Enable => "--ifeo on".to_owned(),
        IfeoMode::Disable => "--ifeo off".to_owned(),
    };
    if force {
        arguments.push_str(" --force");
    }
    arguments
}

/// Runs the helper elevated and waits for it, at most [`HELPER_TIMEOUT_MS`] after
/// the user consented. Runs on a worker thread.
fn launch_elevated_helper(owner: HWND, mode: IfeoMode, force: bool) -> Result<(), u32> {
    run_elevated_helper(owner, &helper_arguments(mode, force))
}

/// Runs this exe elevated (`runas`) with `arguments` and waits for it, at most
/// [`HELPER_TIMEOUT_MS`] after the user consented. `Ok` only for exit code 0; a cancelled UAC
/// prompt is `ERROR_CANCELLED`. Runs on a worker thread.
pub(super) fn run_elevated_helper(owner: HWND, arguments: &str) -> Result<(), u32> {
    run_elevated_helper_with_timeout(owner, arguments, HELPER_TIMEOUT_MS)
}

/// Runs this exe elevated (`runas`) with `arguments` and waits for it, at most `timeout_ms`
/// after the user consented. `Ok` only for exit code 0; a cancelled UAC prompt is
/// `ERROR_CANCELLED`, and waiting past `timeout_ms` is `ERROR_TIMEOUT`. Runs on a worker thread.
pub(super) fn run_elevated_helper_with_timeout(
    owner: HWND,
    arguments: &str,
    timeout_ms: u32,
) -> Result<(), u32> {
    let exe = env::current_exe().map_err(|_| ERROR_FILE_NOT_FOUND)?;
    let mut file = strip_verbatim_wide(&exe.as_os_str().encode_wide().collect::<Vec<_>>());
    file.push(0);
    let params = wide(arguments);
    // The helper starts in the system folder, never in one it may delete.
    let directory: Option<Vec<u16>> = system_dir().map(|dir| {
        let mut units: Vec<u16> = dir.as_os_str().encode_wide().collect();
        units.push(0);
        units
    });
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        hwnd: owner,
        lpVerb: w!("runas"),
        lpFile: file.as_ptr(),
        lpParameters: params.as_ptr(),
        lpDirectory: directory.as_ref().map_or(null(), |dir| dir.as_ptr()),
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
    // elevated helper for a bounded time, read its exit code, and close the handle.
    let outcome = unsafe {
        let outcome = if WaitForSingleObject(info.hProcess, timeout_ms) == WAIT_OBJECT_0 {
            let mut code = 1u32;
            GetExitCodeProcess(info.hProcess, &mut code);
            code
        } else {
            ERROR_TIMEOUT
        };
        CloseHandle(info.hProcess);
        outcome
    };
    if outcome == 0 { Ok(()) } else { Err(outcome) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROGRAM_FILES: &str = r"C:\Program Files";

    #[test]
    fn an_emptied_ifeo_key_is_deleted_only_when_nothing_else_is_in_it() {
        assert!(should_delete_empty_key(0, 0));
        assert!(
            !should_delete_empty_key(1, 0),
            "GlobalFlag or another value"
        );
        assert!(!should_delete_empty_key(0, 1), "a subkey");
        assert!(!should_delete_empty_key(2, 3));
    }

    fn protected() -> Vec<PathBuf> {
        vec![
            PathBuf::from(PROGRAM_FILES),
            PathBuf::from(r"C:\Program Files (x86)"),
        ]
    }

    fn temps() -> Vec<PathBuf> {
        vec![PathBuf::from(r"C:\Users\alice\AppData\Local\Temp")]
    }

    fn check(path: &str) -> Result<(), UnsafePathReason> {
        validate_exe_path(Path::new(path), &temps(), &protected())
    }

    #[test]
    fn compares_debugger_values_case_insensitively_with_quotes() {
        let exe = Path::new(r"C:\Program Files\RustTaskManager\rtm.exe");
        let value = |text: &str| DebuggerValue::plain(text);

        assert_eq!(compare_debugger_value(None, exe), IfeoStatus::Disabled);
        assert_eq!(
            compare_debugger_value(Some(&value("  ")), exe),
            IfeoStatus::Disabled
        );
        assert_eq!(
            compare_debugger_value(
                Some(&value(r#""c:\program files\rusttaskmanager\RTM.EXE""#)),
                exe
            ),
            IfeoStatus::EnabledByUs
        );
        assert_eq!(
            compare_debugger_value(
                Some(&value(r"\\?\C:\Program Files\RustTaskManager\rtm.exe")),
                exe
            ),
            IfeoStatus::EnabledByUs
        );
        assert_eq!(
            compare_debugger_value(Some(&value(r#""C:\Tools\procexp64.exe""#)), exe),
            IfeoStatus::EnabledByOther(r#""C:\Tools\procexp64.exe""#.to_owned())
        );
    }

    #[test]
    fn expanded_values_are_compared_but_the_raw_text_is_shown() {
        let exe = Path::new(r"C:\Program Files\RustTaskManager\rtm.exe");
        let ours = DebuggerValue {
            raw: r"%ProgramFiles%\RustTaskManager\rtm.exe".to_owned(),
            expanded: r"C:\Program Files\RustTaskManager\rtm.exe".to_owned(),
        };
        assert_eq!(
            compare_debugger_value(Some(&ours), exe),
            IfeoStatus::EnabledByUs
        );
        let other = DebuggerValue {
            raw: r"%ProgramFiles%\SystemInformer\SystemInformer.exe".to_owned(),
            expanded: r"C:\Program Files\SystemInformer\SystemInformer.exe".to_owned(),
        };
        assert_eq!(
            compare_debugger_value(Some(&other), exe),
            IfeoStatus::EnabledByOther(other.raw.clone())
        );
    }

    #[test]
    fn registry_strings_stop_at_the_first_nul() {
        let units: Vec<u16> = "ab\0cd".encode_utf16().collect();
        assert_eq!(decode_registry_string(&units), "ab");
        assert_eq!(decode_registry_string(&units[..2]), "ab");
        assert_eq!(decode_registry_string(&[]), "");
    }

    #[test]
    fn requires_a_protected_fixed_local_folder() {
        assert_eq!(check(r"C:\Program Files\RustTaskManager\rtm.exe"), Ok(()));
        assert_eq!(check(r"\\?\C:\Program Files (x86)\RTM\rtm.exe"), Ok(()));
        // Case differences must not matter.
        assert_eq!(check(r"c:\PROGRAM FILES\RTM\rtm.exe"), Ok(()));
        assert_eq!(
            check(r"C:\Users\alice\Downloads\rtm.exe"),
            Err(UnsafePathReason::NotProtectedFolder)
        );
        assert_eq!(
            check(r"C:\WebDev\RustTaskManager\target\release\rtm.exe"),
            Err(UnsafePathReason::NotProtectedFolder)
        );
        assert_eq!(
            check(r"C:\Program Files Evil\rtm.exe"),
            Err(UnsafePathReason::NotProtectedFolder)
        );
    }

    #[test]
    fn refuses_network_unresolved_temp_and_debug_paths() {
        assert_eq!(
            check(r"\\nas\tools\rtm.exe"),
            Err(UnsafePathReason::NetworkPath)
        );
        assert_eq!(
            check(r"\\?\UNC\nas\tools\rtm.exe"),
            Err(UnsafePathReason::NetworkPath)
        );
        assert_eq!(check(""), Err(UnsafePathReason::Unresolvable));
        assert_eq!(check(r"rtm.exe"), Err(UnsafePathReason::Unresolvable));
        assert_eq!(
            check(r"C:\Users\alice\AppData\Local\Temp\rtm.exe"),
            Err(UnsafePathReason::TempDirectory)
        );
        assert_eq!(
            check(r"C:\Windows\Temp\sub\rtm.exe"),
            Err(UnsafePathReason::TempDirectory)
        );
        assert_eq!(
            check(r"C:\WebDev\RustTaskManager\target\debug\rtm.exe"),
            Err(UnsafePathReason::DebugBuild)
        );
        assert_eq!(
            check(r"C:\WebDev\RustTaskManager\target\x86_64-pc-windows-msvc\debug\rtm.exe"),
            Err(UnsafePathReason::DebugBuild)
        );
        // Even inside a protected folder, a temp folder inside it stays refused.
        assert_eq!(
            validate_exe_path(
                Path::new(r"C:\Program Files\Sub\rtm.exe"),
                &[PathBuf::from(r"C:\Program Files\Sub")],
                &protected()
            ),
            Err(UnsafePathReason::TempDirectory)
        );
    }

    #[test]
    fn debugger_value_strips_the_verbatim_prefix_correctly() {
        let wide_text = |text: &str| text.encode_utf16().collect::<Vec<_>>();
        let strip = |text: &str| String::from_utf16_lossy(&strip_verbatim_wide(&wide_text(text)));
        assert_eq!(
            strip(r"\\?\C:\Program Files\rtm.exe"),
            r"C:\Program Files\rtm.exe"
        );
        assert_eq!(strip(r"\\?\UNC\nas\tools\rtm.exe"), r"\\nas\tools\rtm.exe");
        assert_eq!(strip(r"C:\plain\rtm.exe"), r"C:\plain\rtm.exe");
        assert_eq!(strip(r"\\nas\tools\rtm.exe"), r"\\nas\tools\rtm.exe");

        assert_eq!(
            format_debugger_value(Path::new(r"\\?\C:\Program Files\RTM\rtm.exe")),
            r#""C:\Program Files\RTM\rtm.exe""#
        );
        assert_eq!(
            format_debugger_value(Path::new(r"\\?\UNC\nas\tools\rtm.exe")),
            r#""\\nas\tools\rtm.exe""#
        );
        let value = debugger_value_wide(Path::new(r"C:\Pröjekt\rtm.exe"));
        assert_eq!(value.last(), Some(&0));
        assert_eq!(
            String::from_utf16_lossy(&value[..value.len() - 1]),
            "\"C:\\Pröjekt\\rtm.exe\""
        );
        assert_eq!(
            normalize_exe_path(r"\\?\UNC\NAS\Tools\rtm.exe"),
            r"\\nas\tools\rtm.exe"
        );
    }

    #[test]
    fn foreign_values_are_never_deleted_or_silently_overwritten() {
        let other = IfeoStatus::EnabledByOther("x".into());
        assert_eq!(
            plan_change(IfeoMode::Enable, &IfeoStatus::Disabled, false),
            Ok(Change::Write)
        );
        assert_eq!(
            plan_change(IfeoMode::Enable, &IfeoStatus::EnabledByUs, false),
            Ok(Change::Write)
        );
        assert_eq!(
            plan_change(IfeoMode::Enable, &other, false),
            Err(ERROR_ALREADY_EXISTS)
        );
        assert_eq!(
            plan_change(IfeoMode::Enable, &other, true),
            Ok(Change::Write)
        );
        assert_eq!(
            plan_change(IfeoMode::Disable, &IfeoStatus::EnabledByUs, false),
            Ok(Change::Delete)
        );
        assert_eq!(
            plan_change(IfeoMode::Disable, &IfeoStatus::Disabled, false),
            Ok(Change::Nothing)
        );
        // --force never makes Disable delete someone else's value.
        assert_eq!(
            plan_change(IfeoMode::Disable, &other, true),
            Err(ERROR_ALREADY_EXISTS)
        );
    }

    #[test]
    fn stale_rtm_debugger_may_be_replaced_but_foreign_ones_not() {
        let missing = |_: &Path| false;
        let present = |_: &Path| true;
        let ours = DebuggerValue::plain(r#""C:\Program Files\RustTaskManager\rtm.exe""#);
        assert!(debugger_points_to_missing_rtm(&ours, missing));
        assert!(!debugger_points_to_missing_rtm(&ours, present));
        let foreign = DebuggerValue::plain(r#""C:\Tools\procexp.exe""#);
        assert!(!debugger_points_to_missing_rtm(&foreign, missing));
        // An existing exe of ours is "ours" to the normal comparison: a plain no-op/ok.
        let exe = Path::new(r"C:\Program Files\RustTaskManager\rtm.exe");
        assert_eq!(
            compare_debugger_value(Some(&ours), exe),
            IfeoStatus::EnabledByUs
        );
        assert!(
            plan_change(
                IfeoMode::Enable,
                &IfeoStatus::EnabledByOther("x".into()),
                false
            )
            .is_err()
        );
    }

    #[test]
    fn helper_arguments_carry_force_only_when_requested() {
        assert_eq!(helper_arguments(IfeoMode::Enable, false), "--ifeo on");
        assert_eq!(
            helper_arguments(IfeoMode::Enable, true),
            "--ifeo on --force"
        );
        assert_eq!(helper_arguments(IfeoMode::Disable, false), "--ifeo off");
    }

    #[test]
    fn formats_dry_run_reports_cleanly() {
        let exe = Path::new(r"C:\Program Files\RustTaskManager\rtm.exe");
        let on = format_dry_run_report(
            IfeoMode::Enable,
            exe,
            Ok(()),
            Some(&IfeoStatus::Disabled),
            false,
        );
        assert!(on.contains("Image File Execution Options\\taskmgr.exe"));
        assert!(on.contains("\"C:\\Program Files\\RustTaskManager\\rtm.exe\""));
        assert!(on.contains("allowed"));

        let refused = format_dry_run_report(
            IfeoMode::Enable,
            exe,
            Err(UnsafePathReason::NotProtectedFolder),
            None,
            false,
        );
        assert!(refused.contains("not under Program Files"));
        assert!(refused.contains("unreadable"));

        let off = format_dry_run_report(
            IfeoMode::Disable,
            exe,
            Ok(()),
            Some(&IfeoStatus::EnabledByUs),
            false,
        );
        assert!(off.contains("DELETE"));
        assert!(off.contains("Debugger"));
    }

    #[test]
    fn debugger_exe_text_drops_arguments_of_quoted_and_unquoted_forms() {
        assert_eq!(debugger_exe_text(r#""C:\A B\rtm.exe""#), r"C:\A B\rtm.exe");
        assert_eq!(
            debugger_exe_text(r#""C:\A B\rtm.exe" --x"#),
            r"C:\A B\rtm.exe"
        );
        assert_eq!(debugger_exe_text(r"C:\A B\rtm.exe"), r"C:\A B\rtm.exe");
        assert_eq!(
            debugger_exe_text(r"C:\A B\rtm.exe --x y"),
            r"C:\A B\rtm.exe"
        );
        assert_eq!(debugger_exe_text(r"C:\A B\RTM.EXE  /y"), r"C:\A B\RTM.EXE");
        assert_eq!(
            debugger_exe_text(r"C:\a.exe.bak\b.exe -z"),
            r"C:\a.exe.bak\b.exe"
        );
        assert_eq!(debugger_exe_text("  notepad  "), "notepad");
    }

    #[test]
    fn unquoted_debugger_with_arguments_is_ours() {
        let exe = Path::new(r"C:\Program Files\RustTaskManager\rtm.exe");
        let value = DebuggerValue {
            raw: r"C:\Program Files\RustTaskManager\rtm.exe --ifeo".into(),
            expanded: r"C:\Program Files\RustTaskManager\rtm.exe --ifeo".into(),
        };
        assert_eq!(
            compare_debugger_value(Some(&value), exe),
            IfeoStatus::EnabledByUs
        );
        assert_eq!(
            status_for(Some(&value), &[exe], |_| true),
            IfeoStatus::EnabledByUs
        );
        // Stale: our exe name with arguments, but the file is gone.
        assert!(matches!(
            status_for(Some(&value), &[exe], |_| false),
            IfeoStatus::Broken(_)
        ));
    }

    #[test]
    fn stale_debugger_is_broken_not_foreign() {
        let value = DebuggerValue::plain(r#""C:\Program Files\RustTaskManager\rtm.exe""#);
        let other = Path::new(r"C:\Elsewhere\rtm.exe");
        assert_eq!(
            status_for(Some(&value), &[other], |_| false),
            IfeoStatus::Broken(value.raw.clone())
        );
        // A foreign program that still exists stays foreign.
        let tool = DebuggerValue::plain(r#""C:\Tools\procexp64.exe""#);
        assert_eq!(
            status_for(Some(&tool), &[other], |_| false),
            IfeoStatus::EnabledByOther(tool.raw.clone())
        );
        assert_eq!(status_for(None, &[other], |_| false), IfeoStatus::Disabled);
    }

    #[test]
    fn debugger_matching_installed_exe_is_ours_even_from_portable_copy() {
        let installed = Path::new(r"C:\Program Files\RustTaskManager\rtm.exe");
        let portable = Path::new(r"D:\Zip\rtm.exe");
        let value = DebuggerValue::plain(r#""c:\program files\rusttaskmanager\RTM.EXE""#);
        assert_eq!(
            status_for(Some(&value), &[installed, portable], |_| true),
            IfeoStatus::EnabledByUs
        );
        assert_eq!(
            status_for(Some(&value), &[portable], |_| true),
            IfeoStatus::EnabledByOther(value.raw.clone())
        );
    }

    #[test]
    fn enable_without_integration_exe_is_refused() {
        assert_eq!(target_from(None), Err(ERROR_BAD_PATHNAME));
        let exe = PathBuf::from(r"C:\Program Files\RustTaskManager\rtm.exe");
        assert_eq!(target_from(Some(exe.clone())), Ok(exe));
    }

    #[test]
    fn repair_only_runs_for_a_broken_value() {
        assert!(repair_allowed(&IfeoStatus::Broken("x".into())));
        assert!(!repair_allowed(&IfeoStatus::EnabledByOther("x".into())));
        assert!(!repair_allowed(&IfeoStatus::EnabledByUs));
        assert!(!repair_allowed(&IfeoStatus::Disabled));
    }

    #[test]
    fn a_broken_replacement_can_always_be_turned_off() {
        // Turning it off restores Windows Task Manager, with or without an installed copy.
        assert_eq!(
            plan_change(IfeoMode::Disable, &IfeoStatus::Broken("x".into()), false),
            Ok(Change::Delete)
        );
        // Repair needs a copy to point at; turning off never does.
        assert_eq!(
            broken_choices(true),
            vec![IfeoMode::Enable, IfeoMode::Disable]
        );
        assert_eq!(broken_choices(false), vec![IfeoMode::Disable]);
    }
}
