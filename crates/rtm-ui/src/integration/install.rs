//! Install and uninstall of `rtm.exe` into `%ProgramFiles%\RustTaskManager`.
//!
//! Everything that decides something is a pure function (offer, registry values, step
//! order). The elevated helpers `--install-elevated` and `--uninstall-elevated` execute
//! the steps; with `--dry-run` they only print them. The user's own process starts them
//! (`install_from_ui`, `uninstall_from_ui`) and then does the HKCU part.

use super::{
    ComGuard, ElevatedWork,
    args::{LaunchArgs, format_key},
    autostart, confirm_task_dialog, format_win32_error, ifeo, is_elevated, launch, post_error,
    raise_if_ownerless, show_error_dialog,
    single_instance::{self, Peer, PeerQuit},
    system_dir,
};
use crate::strings::{Key, Language, wide};
use rtm_core::{model::ProcessKey, update::is_newer};
use std::{
    env, fs,
    mem::size_of,
    os::windows::{ffi::OsStrExt, process::CommandExt},
    path::{Path, PathBuf},
    process::Command,
    ptr::{null, null_mut},
    thread,
};
use windows::{
    Win32::{
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile},
        UI::Shell::{IShellLinkW, ShellLink},
    },
    core::{Interface, PCWSTR as ComPcwstr},
};
use windows_sys::{
    Win32::{
        Foundation::{
            ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_BAD_PATHNAME, ERROR_CANCELLED,
            ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, HWND,
        },
        Storage::FileSystem::{DELETE, MOVEFILE_DELAY_UNTIL_REBOOT, MoveFileExW},
        System::Registry::{
            HKEY_LOCAL_MACHINE, KEY_ENUMERATE_SUB_KEYS, KEY_QUERY_VALUE, KEY_SET_VALUE,
            KEY_WOW64_64KEY, REG_DWORD, REG_MULTI_SZ, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
            RegCreateKeyExW, RegDeleteKeyExW, RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW,
            RegQueryValueExW, RegSetValueExW,
        },
        UI::{
            Controls::{
                TASKDIALOG_BUTTON, TASKDIALOGCONFIG, TASKDIALOGCONFIG_0, TD_INFORMATION_ICON,
                TDF_ALLOW_DIALOG_CANCELLATION, TaskDialogIndirect,
            },
            Shell::{FOLDERID_ProgramData, FOLDERID_ProgramFiles},
        },
    },
    core::PCWSTR,
    w,
};

const FOLDER_NAME: &str = "RustTaskManager";
const EXE_NAME: &str = "rtm.exe";
const UNINSTALL_SUBKEY: PCWSTR =
    w!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\RustTaskManager");
const UNINSTALL_SUBKEY_DISPLAY: &str =
    r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\RustTaskManager";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// The version of this exe, compared with the installed copy's.
const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
/// Exit code bit of the install helper: everything was installed except the IFEO step, whose
/// Win32 error is in the low 16 bits. It is the "customer" bit, which no Win32 error or
/// HRESULT sets on its own.
const IFEO_FAILED_FLAG: u32 = 0x2000_0000;

/// What the user ticked on the install card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InstallChoice {
    pub replace_tm: bool,
    pub autostart: bool,
    pub start_menu: bool,
}

impl Default for InstallChoice {
    fn default() -> Self {
        Self {
            replace_tm: false,
            autostart: false,
            start_menu: true,
        }
    }
}

impl InstallChoice {
    /// An update replaces the exe and the uninstall entry only: IFEO, the Run value and the
    /// shortcut stay as they are, since they name the installed path, which does not change.
    pub const UPDATE: Self = Self {
        replace_tm: false,
        autostart: false,
        start_menu: false,
    };
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum InstallStatus {
    #[default]
    NotInstalled,
    Installed {
        version: Option<String>,
    },
}

/// What the install card should offer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Offer {
    None,
    Install,
    Update,
}

/// What a launch does when another instance already runs (decided before the single-instance
/// lock).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerDecision {
    /// Hand the launch over to the running instance, as always.
    Forward,
    /// The running instance is an older installed copy: offer to update it first.
    AskUpdate,
}

/// The button of the install row of the Settings page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallAction {
    Install,
    Update,
    Uninstall,
}

/// A value of the uninstall registry entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegValue {
    Sz(String),
    Dword(u32),
}

/// One unit of work of the install or uninstall. The elevated steps always come first;
/// the HKCU steps run later in the user's own process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    CopyExe,
    StartMenuShortcut,
    UninstallEntry,
    IfeoOn,
    IfeoOffIfOurs,
    RemoveShortcut,
    RemoveUninstallEntry,
    ScheduleRemoval,
    AutostartOn,
    AutostartOffIfOurs,
}

impl Step {
    /// Whether the step writes to HKCU (so it must not run in the elevated helper).
    pub const fn is_hkcu(self) -> bool {
        matches!(self, Self::AutostartOn | Self::AutostartOffIfOurs)
    }
}

/// `%ProgramFiles%\RustTaskManager`.
pub fn install_dir() -> Option<PathBuf> {
    Some(ifeo::known_folder(&FOLDERID_ProgramFiles)?.join(FOLDER_NAME))
}

/// The installed exe, only when the file exists.
pub fn installed_exe() -> Option<PathBuf> {
    let exe = install_dir()?.join(EXE_NAME);
    exe.is_file().then_some(exe)
}

pub fn status() -> InstallStatus {
    match installed_exe() {
        None => InstallStatus::NotInstalled,
        Some(exe) => InstallStatus::Installed {
            version: rtm_core::details::file_version(&exe),
        },
    }
}

/// Whether the running exe is the installed one.
pub fn is_running_installed(current: &Path, installed: Option<&Path>) -> bool {
    installed.is_some_and(|installed| {
        ifeo::normalize_exe_path(&current.display().to_string())
            == ifeo::normalize_exe_path(&installed.display().to_string())
    })
}

/// The exe the integration options (IFEO, autostart) must register: the installed one,
/// else this one when it passes the IFEO safety check.
pub fn integration_exe() -> Option<PathBuf> {
    installed_exe().or_else(|| ifeo::checked_exe_path().ok())
}

/// Whether to show the install card. `is_newer` pads missing parts with 0, so the
/// fourth `.0` of a file version never matters. An installed copy without a version (made by
/// hand before the exe had one) counts as older, as in [`settings_action`].
pub fn offer(
    current_version: &str,
    running_installed: bool,
    installed: &InstallStatus,
    dismissed_for: Option<&str>,
    via_ifeo: bool,
    tray: bool,
) -> Offer {
    if running_installed || via_ifeo || tray || dismissed_for == Some(current_version) {
        return Offer::None;
    }
    match installed {
        InstallStatus::NotInstalled => Offer::Install,
        InstallStatus::Installed {
            version: Some(installed),
        } if !is_newer(current_version, installed) => Offer::None,
        InstallStatus::Installed { .. } => Offer::Update,
    }
}

/// Whether a launch of `current_version` should offer to update the running instance: only
/// when that instance is the installed copy and it is older. A copy without a version (made
/// by hand before the exe had one) counts as older; the user is asked either way.
pub fn peer_decision(
    current_version: &str,
    peer_exe: Option<&Path>,
    peer_version: Option<&str>,
) -> PeerDecision {
    let dir = install_dir();
    let older = peer_version.is_none_or(|version| is_newer(current_version, version));
    match peer_exe {
        // The installed copy counts under the names an update gave it too (`rtm.old.exe`).
        Some(peer) if older && peer_is_installed_copy(peer, dir.as_deref()) => {
            PeerDecision::AskUpdate
        }
        _ => PeerDecision::Forward,
    }
}

/// The installed copy under its own name or `rtm.old*.exe`; an `rtm.uninstall.*` image means
/// nothing is installed any more, so there is nothing to update.
fn peer_is_installed_copy(peer: &Path, dir: Option<&Path>) -> bool {
    let uninstalling = peer.file_name().is_some_and(|name| {
        name.to_string_lossy()
            .to_ascii_lowercase()
            .starts_with("rtm.uninstall.")
    });
    !uninstalling
        && dir.is_some_and(|dir| {
            single_instance::is_install_dir_image(&peer.display().to_string(), dir)
        })
}

/// What the install row of the Settings page offers. An installed copy whose version cannot
/// be read is offered an update, which rewrites it with a readable one.
pub fn settings_action(status: &InstallStatus, current_version: &str) -> InstallAction {
    match status {
        InstallStatus::NotInstalled => InstallAction::Install,
        InstallStatus::Installed {
            version: Some(installed),
        } if !is_newer(current_version, installed) => InstallAction::Uninstall,
        InstallStatus::Installed { .. } => InstallAction::Update,
    }
}

/// The values of the uninstall entry (see the spec, section 1).
pub fn uninstall_values(exe: &Path, version: &str, size_kb: u32) -> Vec<(&'static str, RegValue)> {
    let quoted = format!("\"{}\"", exe.display());
    let location = exe.parent().map(|dir| dir.display().to_string());
    vec![
        ("DisplayName", RegValue::Sz("RustTaskManager".into())),
        ("DisplayVersion", RegValue::Sz(version.into())),
        ("Publisher", RegValue::Sz("Franz-89".into())),
        ("DisplayIcon", RegValue::Sz(format!("{quoted},0"))),
        (
            "InstallLocation",
            RegValue::Sz(location.unwrap_or_default()),
        ),
        (
            "UninstallString",
            RegValue::Sz(format!("{quoted} --uninstall")),
        ),
        ("EstimatedSize", RegValue::Dword(size_kb)),
        ("NoModify", RegValue::Dword(1)),
        ("NoRepair", RegValue::Dword(1)),
    ]
}

/// Arguments of the elevated install helper. Autostart is HKCU, so it never travels.
/// `force` (the user agreed to replace another program's Task Manager replacement) only
/// travels with the replacement.
pub fn install_helper_arguments(choice: InstallChoice, force: bool) -> String {
    let mut arguments = "--install-elevated".to_owned();
    if choice.replace_tm {
        arguments.push_str(" --replace-tm");
    }
    if choice.start_menu {
        arguments.push_str(" --start-menu");
    }
    if choice.replace_tm && force {
        arguments.push_str(" --force");
    }
    arguments
}

/// The choice to install and whether the IFEO step may overwrite, once the live IFEO
/// `status` is known. Another program's replacement is only overwritten when `ask` (the
/// question the switch asks too) says to replace; "skip" installs without the replacement
/// and "cancel" (Esc included) gives `None`: the whole install is called off. A value that
/// cannot be read is left to the helper, which reports it.
pub fn replacement_plan(
    choice: InstallChoice,
    status: Result<&ifeo::IfeoStatus, u32>,
    ask: impl FnOnce(&str) -> ifeo::ReplaceAnswer,
) -> Option<(InstallChoice, bool)> {
    match status {
        Ok(ifeo::IfeoStatus::EnabledByOther(other)) if choice.replace_tm => match ask(other) {
            ifeo::ReplaceAnswer::Replace => Some((choice, true)),
            ifeo::ReplaceAnswer::Skip => Some((
                InstallChoice {
                    replace_tm: false,
                    ..choice
                },
                false,
            )),
            ifeo::ReplaceAnswer::Cancel => None,
        },
        _ => Some((choice, false)),
    }
}

/// The text of a failed IFEO change: another program that set the value meanwhile
/// (`ERROR_ALREADY_EXISTS`) gets the plain "changed by someone else" message.
fn ifeo_error_text(code: u32, language: Language) -> String {
    if code == ERROR_ALREADY_EXISTS {
        language.get(Key::IfeoChangedBody).to_owned()
    } else {
        format_win32_error(code)
    }
}

/// The exit code of an install helper whose IFEO step failed with `code`.
fn ifeo_failed_exit_code(code: u32) -> i32 {
    (IFEO_FAILED_FLAG | (code & 0xFFFF)) as i32
}

/// The install helper's result: `Ok(Some(error))` when everything was installed but the IFEO
/// step failed with `error`.
fn helper_outcome(result: Result<(), u32>) -> Result<Option<u32>, u32> {
    match result {
        Ok(()) => Ok(None),
        Err(code) if code & 0xFFFF_0000 == IFEO_FAILED_FLAG => Ok(Some(code & 0xFFFF)),
        Err(code) => Err(code),
    }
}

pub fn install_steps(choice: InstallChoice) -> Vec<Step> {
    let mut steps = vec![Step::CopyExe];
    if choice.start_menu {
        steps.push(Step::StartMenuShortcut);
    }
    steps.push(Step::UninstallEntry);
    if choice.replace_tm {
        steps.push(Step::IfeoOn);
    }
    if choice.autostart {
        steps.push(Step::AutostartOn);
    }
    steps
}

pub fn uninstall_steps() -> Vec<Step> {
    vec![
        Step::IfeoOffIfOurs,
        Step::RemoveShortcut,
        Step::RemoveUninstallEntry,
        Step::ScheduleRemoval,
        Step::AutostartOffIfOurs,
    ]
}

/// The HKCU steps of `steps`, which the user's own process runs: none at all unless the
/// elevated helper ended with exit code 0, so a cancelled UAC prompt changes nothing.
pub fn user_steps(helper: Result<(), u32>, steps: &[Step]) -> Vec<Step> {
    if helper.is_err() {
        return Vec::new();
    }
    steps
        .iter()
        .copied()
        .filter(|step| step.is_hkcu())
        .collect()
}

/// Arguments of the installed copy started after an install: it waits for this process to
/// let go of the single-instance lock, and goes back to the notification area if the copy it
/// replaces was there.
pub fn relaunch_arguments(previous: ProcessKey, tray: bool) -> String {
    let mut arguments = format!("--restart-from {}", format_key(previous));
    if tray {
        arguments.push(' ');
        arguments.push_str(autostart::TRAY_ARGUMENT);
    }
    arguments
}

fn wide_path(path: &Path) -> Vec<u16> {
    let mut units: Vec<u16> = path.as_os_str().encode_wide().collect();
    units.push(0);
    units
}

fn shortcut_path() -> Option<PathBuf> {
    Some(
        ifeo::known_folder(&FOLDERID_ProgramData)?
            .join(r"Microsoft\Windows\Start Menu\Programs")
            .join("RustTaskManager.lnk"),
    )
}

fn io_code(error: &std::io::Error) -> u32 {
    error.raw_os_error().map_or(1, |code| code as u32)
}

fn schedule_delete_at_reboot(path: &Path) {
    let path = wide_path(path);
    // SAFETY: `path` is NUL-terminated; a null destination asks for deletion at reboot.
    unsafe { MoveFileExW(path.as_ptr(), null(), MOVEFILE_DELAY_UNTIL_REBOOT) };
}

const SESSION_MANAGER_SUBKEY: PCWSTR = w!(r"SYSTEM\CurrentControlSet\Control\Session Manager");
const PENDING_VALUE: PCWSTR = w!("PendingFileRenameOperations");

/// Splits a `REG_MULTI_SZ` buffer into its strings.
fn parse_multi_sz(units: &[u16]) -> Vec<String> {
    units
        .split(|&unit| unit == 0)
        .map(String::from_utf16_lossy)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .skip_while(String::is_empty)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect()
}

/// Joins strings into a `REG_MULTI_SZ` buffer (each NUL-terminated, plus the final NUL).
fn encode_multi_sz(entries: &[String]) -> Vec<u16> {
    let mut units: Vec<u16> = entries
        .iter()
        .flat_map(|entry| entry.encode_utf16().chain([0]))
        .collect();
    units.push(0);
    units
}

/// `PendingFileRenameOperations` holds (source, destination) pairs; the source of a delete
/// has an empty destination. Drops every pair whose source is one of `paths` (an NT path
/// such as `\??\C:\...` or a plain one, case-insensitively) and returns the remaining
/// entries, or `None` when nothing matched.
fn without_pending_deletes(entries: &[String], paths: &[&Path]) -> Option<Vec<String>> {
    let wanted: Vec<String> = paths
        .iter()
        .map(|path| ifeo::normalize_exe_path(&path.display().to_string()))
        .collect();
    let mut kept = Vec::new();
    let mut changed = false;
    for pair in entries.chunks(2) {
        let source = pair[0].trim_start_matches('!');
        let source = source.strip_prefix(r"\??\").unwrap_or(source);
        if wanted.contains(
            &ifeo::normalize_exe_path(source)
                .trim_end_matches('\\')
                .to_owned(),
        ) {
            changed = true;
        } else {
            kept.extend(pair.iter().cloned());
        }
    }
    changed.then_some(kept)
}

/// Cancels the delete-at-reboot entries of `paths` (the installed exe and folder), which an
/// uninstall may have left: after a reinstall the reboot would delete the new files. Best
/// effort; a failure leaves the entries as they are.
fn clear_pending_deletes(paths: &[&Path]) {
    let mut hkey = null_mut();
    // SAFETY: Static NUL-terminated subkey; `hkey` receives the opened handle.
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            SESSION_MANAGER_SUBKEY,
            0,
            KEY_QUERY_VALUE | KEY_SET_VALUE | KEY_WOW64_64KEY,
            &mut hkey,
        )
    };
    if status != ERROR_SUCCESS {
        return;
    }
    let mut kind = 0u32;
    let mut size = 0u32;
    // SAFETY: `hkey` is live; a null buffer asks for the size.
    let status = unsafe {
        RegQueryValueExW(
            hkey,
            PENDING_VALUE,
            null(),
            &mut kind,
            null_mut(),
            &mut size,
        )
    };
    if status == ERROR_SUCCESS && kind == REG_MULTI_SZ && size >= 2 {
        let mut units = vec![0u16; (size as usize).div_ceil(2)];
        let mut bytes = (units.len() * 2) as u32;
        // SAFETY: `units` is writable for `bytes` bytes.
        let status = unsafe {
            RegQueryValueExW(
                hkey,
                PENDING_VALUE,
                null(),
                &mut kind,
                units.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        if status == ERROR_SUCCESS {
            units.truncate(bytes as usize / 2);
            if let Some(rest) = without_pending_deletes(&parse_multi_sz(&units), paths) {
                if rest.is_empty() {
                    // SAFETY: `hkey` is live.
                    unsafe { RegDeleteValueW(hkey, PENDING_VALUE) };
                } else {
                    let data = encode_multi_sz(&rest);
                    // SAFETY: `data` is a valid multi-string of the stated byte length.
                    unsafe {
                        RegSetValueExW(
                            hkey,
                            PENDING_VALUE,
                            0,
                            REG_MULTI_SZ,
                            data.as_ptr().cast(),
                            (data.len() * 2) as u32,
                        )
                    };
                }
            }
        }
    }
    // SAFETY: `hkey` was opened above.
    unsafe { RegCloseKey(hkey) };
}

/// Copies `src` over `dest` without ever leaving a half-written exe: the copy goes to
/// `rtm.exe.new`, the current `rtm.exe` (possibly running) is renamed to `rtm.old.exe`,
/// then the new file takes its place and the old one is scheduled for deletion.
fn copy_exe(src: &Path, dir: &Path) -> Result<(), u32> {
    fs::create_dir_all(dir).map_err(|e| io_code(&e))?;
    let dest = dir.join(EXE_NAME);
    // An uninstall that could not move the exe aside left it (and the folder) scheduled for
    // deletion at reboot, which would hit the new files.
    clear_pending_deletes(&[dest.as_path(), dir]);
    let new = dir.join("rtm.exe.new");
    let old = dir.join("rtm.old.exe");
    let _ = fs::remove_file(&new);
    fs::copy(src, &new).map_err(|e| io_code(&e))?;
    let mut aside = None;
    if dest.exists() {
        let target = if old.exists() && fs::remove_file(&old).is_err() {
            // The previous leftover is still locked: remove it at reboot instead.
            schedule_delete_at_reboot(&old);
            dir.join(format!("rtm.old.{}.exe", std::process::id()))
        } else {
            old
        };
        if let Err(error) = fs::rename(&dest, &target) {
            let _ = fs::remove_file(&new);
            return Err(io_code(&error));
        }
        aside = Some(target);
    }
    if let Err(error) = fs::rename(&new, &dest) {
        // Keep `.new` when the old exe could not be put back: it is the only good copy.
        let restored = aside
            .as_ref()
            .is_none_or(|target| fs::rename(target, &dest).is_ok());
        if restored {
            let _ = fs::remove_file(&new);
        }
        return Err(io_code(&error));
    }
    // The old exe goes now when nothing runs it, else at the next restart.
    if let Some(target) = aside
        && fs::remove_file(&target).is_err()
    {
        schedule_delete_at_reboot(&target);
    }
    Ok(())
}

fn create_shortcut(target: &Path, link: &Path) -> Result<(), u32> {
    let _com = ComGuard::init();
    let fail = |e: windows::core::Error| e.code().0 as u32;
    let target_w = wide_path(target);
    let dir_w = wide_path(target.parent().unwrap_or(target));
    let link_w = wide_path(link);
    let description = wide("RustTaskManager");
    // SAFETY: COM is initialized above; every string is NUL-terminated and outlives the calls.
    unsafe {
        let shell_link: IShellLinkW =
            CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).map_err(fail)?;
        shell_link
            .SetPath(ComPcwstr(target_w.as_ptr()))
            .map_err(fail)?;
        shell_link
            .SetWorkingDirectory(ComPcwstr(dir_w.as_ptr()))
            .map_err(fail)?;
        shell_link
            .SetDescription(ComPcwstr(description.as_ptr()))
            .map_err(fail)?;
        shell_link
            .SetIconLocation(ComPcwstr(target_w.as_ptr()), 0)
            .map_err(fail)?;
        let file: IPersistFile = shell_link.cast().map_err(fail)?;
        file.Save(ComPcwstr(link_w.as_ptr()), true).map_err(fail)
    }
}

fn write_uninstall_entry(values: &[(&'static str, RegValue)]) -> Result<(), u32> {
    let mut hkey = null_mut();
    // SAFETY: Static NUL-terminated subkey; `hkey` receives the created key handle.
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            UNINSTALL_SUBKEY,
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
    let mut result = Ok(());
    for (name, value) in values {
        let name = wide(name);
        let (kind, data): (u32, Vec<u8>) = match value {
            RegValue::Sz(text) => (
                REG_SZ,
                wide(text)
                    .iter()
                    .flat_map(|unit| unit.to_le_bytes())
                    .collect(),
            ),
            RegValue::Dword(number) => (REG_DWORD, number.to_le_bytes().to_vec()),
        };
        // SAFETY: `hkey` is live; `name` is NUL-terminated and `data` has the exact byte length.
        let status = unsafe {
            RegSetValueExW(
                hkey,
                name.as_ptr(),
                0,
                kind,
                data.as_ptr(),
                data.len() as u32,
            )
        };
        if status != ERROR_SUCCESS {
            result = Err(status);
            break;
        }
    }
    // SAFETY: `hkey` was created above.
    unsafe { RegCloseKey(hkey) };
    result
}

fn delete_uninstall_entry() -> Result<(), u32> {
    let mut hkey = null_mut();
    // SAFETY: Static NUL-terminated subkey; `hkey` receives the opened handle.
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            UNINSTALL_SUBKEY,
            0,
            DELETE | KEY_ENUMERATE_SUB_KEYS | KEY_QUERY_VALUE | KEY_SET_VALUE | KEY_WOW64_64KEY,
            &mut hkey,
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    if status != ERROR_SUCCESS {
        return Err(status);
    }
    // SAFETY: `hkey` is live; a null subkey deletes everything below it.
    let tree = unsafe { RegDeleteTreeW(hkey, null()) };
    // SAFETY: `hkey` was opened above.
    unsafe { RegCloseKey(hkey) };
    if tree != ERROR_SUCCESS {
        return Err(tree);
    }
    // SAFETY: Static NUL-terminated subkey.
    let status =
        unsafe { RegDeleteKeyExW(HKEY_LOCAL_MACHINE, UNINSTALL_SUBKEY, KEY_WOW64_64KEY, 0) };
    if status == ERROR_SUCCESS || status == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        Err(status)
    }
}

/// The detached, windowless command that removes the install folder once the running
/// exe has exited: it retries once a second for at most ten seconds.
fn removal_command(dir: &Path) -> String {
    let dir = dir.display();
    format!(
        "/c \"for /l %i in (1,1,10) do @(rmdir /s /q \"{dir}\" 2>nul & (if not exist \"{dir}\" exit /b 0) & ping -n 2 127.0.0.1 >nul)\""
    )
}

/// `<system folder>\cmd.exe`.
fn system_cmd() -> Option<PathBuf> {
    Some(system_dir()?.join("cmd.exe"))
}

/// Moves an elevated helper out of the folder it was started from, which may be the one it
/// is about to replace or delete.
fn leave_current_dir() {
    if let Some(system) = system_dir() {
        let _ = env::set_current_dir(system);
    }
}

/// Whether `dir` is something the removal may delete recursively.
fn is_removable_install_dir(dir: &Path) -> bool {
    dir.is_absolute()
        && dir
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case(FOLDER_NAME))
}

/// The file left for the delete-at-reboot fallback: the renamed exe, or the exe itself when
/// it could not be moved aside (empty when there is nothing left to delete).
fn removal_leftover(renamed: bool, exe: &Path, aside: PathBuf) -> PathBuf {
    if renamed {
        aside
    } else if exe.exists() {
        exe.to_path_buf()
    } else {
        PathBuf::new()
    }
}

/// The running exe cannot be deleted, but it can be renamed: it moves to a unique name.
/// When even that fails, the exe itself is scheduled for deletion at reboot; a reinstall
/// before then cancels that entry again (see [`clear_pending_deletes`]).
fn schedule_removal(dir: &Path, exe: &Path) -> Result<(), u32> {
    if !is_removable_install_dir(dir) {
        return Err(ERROR_BAD_PATHNAME);
    }
    let aside = dir.join(format!("rtm.uninstall.{}.exe", std::process::id()));
    let leftover = removal_leftover(fs::rename(exe, &aside).is_ok(), exe, aside);
    // By absolute path, from the system folder: never a `cmd.exe` planted elsewhere, and
    // never the folder it deletes as its current directory.
    if let (Some(cmd), Some(system)) = (system_cmd(), system_dir()) {
        let _ = Command::new(cmd)
            .raw_arg(removal_command(dir))
            .current_dir(system)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
    // Fallback if the retries lose against a locked file: the renamed exe goes at the next
    // restart, and so does the folder, which Windows only removes when it is empty.
    if !leftover.as_os_str().is_empty() {
        schedule_delete_at_reboot(&leftover);
    }
    schedule_delete_at_reboot(dir);
    Ok(())
}

fn describe(step: Step, dest: &Path, version: &str, size_kb: u32) -> String {
    match step {
        Step::CopyExe => format!(
            "CopyExe: copy to {}.new, move any existing {} to rtm.old.exe, rename, delete the old one (at reboot if it still runs)",
            dest.display(),
            dest.display()
        ),
        Step::StartMenuShortcut => format!(
            "StartMenuShortcut: {}",
            shortcut_path().unwrap_or_default().display()
        ),
        Step::UninstallEntry => {
            let mut text = format!("UninstallEntry: {UNINSTALL_SUBKEY_DISPLAY}");
            for (name, value) in uninstall_values(dest, version, size_kb) {
                text.push_str(&format!("\n    {name} = {value:?}"));
            }
            text
        }
        Step::IfeoOn => format!(
            "IfeoOn: set the IFEO debugger to {}",
            ifeo::format_debugger_value(dest)
        ),
        Step::IfeoOffIfOurs => format!(
            "IfeoOffIfOurs: remove the IFEO debugger if it is {}",
            dest.display()
        ),
        Step::RemoveShortcut => format!(
            "RemoveShortcut: {}",
            shortcut_path().unwrap_or_default().display()
        ),
        Step::RemoveUninstallEntry => format!("RemoveUninstallEntry: {UNINSTALL_SUBKEY_DISPLAY}"),
        Step::ScheduleRemoval => format!(
            "ScheduleRemoval: {} {} from {} (plus delete at reboot)",
            system_cmd().unwrap_or_default().display(),
            removal_command(dest.parent().unwrap_or(dest)),
            system_dir().unwrap_or_default().display()
        ),
        Step::AutostartOn => "AutostartOn: HKCU Run entry (later, in the user's process)".into(),
        Step::AutostartOffIfOurs => {
            "AutostartOffIfOurs: HKCU Run entry (later, in the user's process)".into()
        }
    }
}

fn report_error(what: &str, code: u32) -> i32 {
    eprintln!("{what} failed: {}", super::format_win32_error(code));
    code as i32
}

/// Runs the elevated install steps, or only prints them with `dry_run`. `force` lets the IFEO
/// step replace another program's value (the user agreed). A failed IFEO step does not undo
/// or stop the rest: the exit code then carries [`IFEO_FAILED_FLAG`].
pub fn run_install_elevated(choice: InstallChoice, force: bool, dry_run: bool) -> i32 {
    leave_current_dir();
    let Some(dir) = install_dir() else {
        return report_error("Install", ERROR_FILE_NOT_FOUND);
    };
    let Ok(src) = env::current_exe() else {
        return report_error("Install", ERROR_FILE_NOT_FOUND);
    };
    let dest = dir.join(EXE_NAME);
    let version = env!("CARGO_PKG_VERSION");
    let size_kb = fs::metadata(&src).map_or(0, |m| (m.len() / 1024) as u32);
    let steps = install_steps(choice);
    if dry_run {
        println!(
            "[dry-run] Install\n  Source: {}\n  Destination: {}\n  Replace another program's Task Manager replacement: {}",
            src.display(),
            dest.display(),
            if choice.replace_tm && force {
                "yes"
            } else {
                "no"
            }
        );
        for step in steps {
            println!("  {}", describe(step, &dest, version, size_kb));
        }
        return 0;
    }
    if !is_elevated() {
        return report_error("Install", ERROR_ACCESS_DENIED);
    }
    let mut ifeo_failed = None;
    for step in steps.into_iter().filter(|step| !step.is_hkcu()) {
        let result = match step {
            Step::CopyExe => copy_exe(&src, &dir),
            Step::StartMenuShortcut => match shortcut_path() {
                Some(link) => create_shortcut(&dest, &link),
                None => Err(ERROR_FILE_NOT_FOUND),
            },
            Step::UninstallEntry => {
                write_uninstall_entry(&uninstall_values(&dest, version, size_kb))
            }
            Step::IfeoOn => match ifeo::enable_for(&dest, force) {
                // The copy is installed and registered: only the replacement is missing.
                Err(code) => {
                    report_error("IfeoOn", code);
                    ifeo_failed = Some(code);
                    Ok(())
                }
                ok => ok,
            },
            _ => Ok(()),
        };
        if let Err(code) = result {
            return report_error(&format!("{step:?}"), code);
        }
    }
    ifeo_failed.map_or(0, ifeo_failed_exit_code)
}

/// Runs the elevated uninstall steps, or only prints them with `dry_run`.
pub fn run_uninstall_elevated(dry_run: bool) -> i32 {
    leave_current_dir();
    let Some(dir) = install_dir() else {
        return report_error("Uninstall", ERROR_FILE_NOT_FOUND);
    };
    let dest = dir.join(EXE_NAME);
    let steps = uninstall_steps();
    if dry_run {
        println!("[dry-run] Uninstall\n  Installed exe: {}", dest.display());
        for step in steps {
            println!("  {}", describe(step, &dest, "", 0));
        }
        return 0;
    }
    if !is_elevated() {
        return report_error("Uninstall", ERROR_ACCESS_DENIED);
    }
    for step in steps.into_iter().filter(|step| !step.is_hkcu()) {
        let result = match step {
            Step::IfeoOffIfOurs => ifeo::disable_if_ours(&dest),
            Step::RemoveShortcut => match shortcut_path().map(fs::remove_file) {
                Some(Err(e)) if e.kind() != std::io::ErrorKind::NotFound => Err(io_code(&e)),
                _ => Ok(()),
            },
            Step::RemoveUninstallEntry => delete_uninstall_entry(),
            Step::ScheduleRemoval => schedule_removal(&dir, &dest),
            _ => Ok(()),
        };
        if let Err(code) = result {
            return report_error(&format!("{step:?}"), code);
        }
    }
    0
}

/// Shows an error of an install or uninstall: through the window when there is one, else
/// right away (a launch without a window, such as `--uninstall`).
fn report(owner_id: isize, language: Language, instruction: Key, content: &str) {
    let title = language.get(Key::Title);
    if owner_id == 0 {
        show_error_dialog(null_mut(), title, language.get(instruction), content);
    } else {
        post_error(owner_id, title, language.get(instruction), content);
    }
}

/// The text for a failed helper: a cancelled UAC prompt says that nothing changed.
fn failure_text(code: u32, language: Language, cancelled: Key) -> String {
    if code == ERROR_CANCELLED {
        language.get(cancelled).to_owned()
    } else {
        format_win32_error(code)
    }
}

/// Runs `flow` on a worker thread, so that the UAC prompt and the waits never block the
/// window; the Settings page reads everything again when it ends. Without an owner window
/// (a launch that never opens one) the caller waits for the worker, or the process would end
/// under it. `work` is held until the flow ends, however it ends (a panic included).
fn run_flow(
    owner: HWND,
    name: &str,
    work: ElevatedWork,
    flow: impl FnOnce(isize) + Send + 'static,
) {
    let owner_id = owner as isize;
    let spawned = thread::Builder::new().name(name.to_owned()).spawn(move || {
        let _com = ComGuard::init();
        {
            let _work = work;
            flow(owner_id);
        }
        if owner_id != 0 {
            super::post_settings_refresh(owner_id);
        }
    });
    // A failed spawn drops the closure, and the lock with it.
    if let Ok(worker) = spawned
        && owner.is_null()
    {
        let _ = worker.join();
    }
}

/// The running instance that must give way: the installed copy, under its own name or a
/// name an earlier update gave it. Any other copy keeps running.
fn quit_target(peer: Option<Peer>, install_dir: Option<&Path>) -> Option<Peer> {
    let dir = install_dir?;
    peer.filter(|peer| single_instance::is_install_dir_image(&peer.exe.display().to_string(), dir))
}

/// What became of the installed copy that was running during an install or uninstall.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Handover {
    /// None was running.
    NoPeer,
    Quit(PeerQuit),
    /// It was asked to quit but refused or did not answer.
    Refused,
}

/// Runs the elevated `helper` around the running instance: `capture` identifies it first,
/// because the helper renames its exe and a renamed instance no longer looks like the
/// installed copy; only when the helper succeeded is it asked to quit. A cancelled or failed
/// helper leaves it running.
fn with_peer_handover<P, T>(
    capture: impl FnOnce() -> Option<P>,
    helper: impl FnOnce() -> Result<T, u32>,
    quit: impl FnOnce(&P) -> Option<PeerQuit>,
) -> Result<(T, Handover), u32> {
    let peer = capture();
    let value = helper()?;
    let handover = match peer {
        None => Handover::NoPeer,
        Some(peer) => quit(&peer).map_or(Handover::Refused, Handover::Quit),
    };
    Ok((value, handover))
}

/// Whether the installed copy may be started after an update, and with `--tray` or not.
/// `None` when the old copy refused to quit and still runs: the new one would only hand over
/// to it, so the user has to close it.
fn relaunch_tray(handover: Handover, peer_still_running: bool) -> Option<bool> {
    match handover {
        Handover::Quit(quit) => Some(quit == PeerQuit::WasInTray),
        Handover::Refused if peer_still_running => None,
        Handover::NoPeer | Handover::Refused => Some(false),
    }
}

/// The installed instance running now, captured before the helper renames its exe.
fn capture_installed_peer() -> Option<Peer> {
    quit_target(single_instance::find_peer(), install_dir().as_deref())
}

/// Starts the installed exe without elevation (an elevated window would hand its rights to
/// everything the user opens from it).
fn launch_installed(exe: &Path, arguments: &str) -> std::io::Result<()> {
    let dir = exe.parent().unwrap_or(exe);
    if is_elevated() {
        let path = wide_path(exe);
        let arguments = wide(arguments);
        let dir = wide_path(dir);
        launch::launch_unelevated(&path, Some(&arguments), Some(&dir)).map(|_| ())
    } else {
        Command::new(exe)
            .raw_arg(arguments)
            .current_dir(dir)
            .spawn()
            .map(|_| ())
    }
}

/// Installs (or updates) the copy in Program Files from the UI. The elevated helper does the
/// machine-wide part; only after it succeeded does this process write the Run value, ask an
/// installed copy still running to quit, start the installed exe and close this window.
/// A cancelled UAC prompt or a failed helper shows an error and changes nothing.
/// When "Replace Task Manager" is ticked and another program already replaces it, the same
/// question as the switch's comes first: Replace anyway overwrites it, "Install without
/// replacing" installs without the replacement, and Cancel (or Esc) calls the install off.
pub fn install_from_ui(owner: HWND, language: Language, choice: InstallChoice) {
    let Some(work) = ElevatedWork::try_begin() else {
        return;
    };
    let status = if choice.replace_tm {
        ifeo::query_status_checked()
    } else {
        Ok(ifeo::IfeoStatus::Disabled)
    };
    let Some((choice, force)) =
        replacement_plan(choice, status.as_ref().map_err(|&code| code), |other| {
            ifeo::ask_replace_for_install(owner, language, other)
        })
    else {
        return;
    };
    run_flow(owner, "rtm-install", work, move |owner_id| {
        install_flow(owner_id, language, choice, force);
    });
}

fn install_flow(owner_id: isize, language: Language, choice: InstallChoice, force: bool) {
    let failed = Key::InstallFailedTitle;
    // An installed copy still running (often in the notification area) gives way to the new
    // one, which then starts the same way.
    let handover = with_peer_handover(
        capture_installed_peer,
        || {
            helper_outcome(ifeo::run_elevated_helper(
                owner_id as HWND,
                &install_helper_arguments(choice, force),
            ))
        },
        single_instance::request_quit,
    );
    let (ifeo_failed, handover) = match handover {
        Ok(done) => done,
        Err(code) => {
            report(
                owner_id,
                language,
                failed,
                &failure_text(code, language, Key::InstallCancelledBody),
            );
            return;
        }
    };
    if let Some(code) = ifeo_failed {
        let text = language
            .get(Key::InstallIfeoFailed)
            .replace("{error}", &ifeo_error_text(code, language));
        report(owner_id, language, failed, &text);
    }
    let Some(installed) = installed_exe() else {
        report(
            owner_id,
            language,
            failed,
            &format_win32_error(ERROR_FILE_NOT_FOUND),
        );
        return;
    };
    // The helper succeeded (a failure returned above).
    for step in user_steps(Ok(()), &install_steps(choice)) {
        if step == Step::AutostartOn
            && let Err(code) = autostart::enable(&installed)
        {
            let text = language
                .get(Key::InstallAutostartFailed)
                .replace("{error}", &format_win32_error(code));
            report(owner_id, language, failed, &text);
        }
    }
    // The files are updated either way; an old copy that would not quit must be closed by
    // the user, or the new one would only hand over to it.
    let still_running = handover == Handover::Refused && capture_installed_peer().is_some();
    let Some(tray) = relaunch_tray(handover, still_running) else {
        report(
            owner_id,
            language,
            failed,
            language.get(Key::InstallPeerStillRunning),
        );
        return;
    };
    let launched = rtm_core::actions::current_key()
        .and_then(|key| launch_installed(&installed, &relaunch_arguments(key, tray)));
    match launched {
        // The new copy waits for this one to let go of the single-instance lock.
        Ok(()) if owner_id != 0 => crate::window::post_close(owner_id as HWND),
        Ok(()) => {}
        Err(error) => {
            let text = language
                .get(Key::InstallLaunchFailed)
                .replace("{error}", &error.to_string());
            report(owner_id, language, failed, &text);
        }
    }
}

/// Uninstalls from the UI or from `--uninstall` (with a null `owner`): asks first, runs the
/// elevated helper and, only if it succeeded, lets the installed copy running in another
/// instance quit and removes the Run value when it is ours. A window of the installed copy then closes, so that its
/// folder can go.
pub fn uninstall_from_ui(owner: HWND, language: Language) {
    let confirmed = confirm_task_dialog(
        owner,
        language.get(Key::Title),
        language.get(Key::UninstallConfirmTitle),
        language.get(Key::UninstallConfirmBody),
        language.get(Key::UninstallButton),
        true,
    );
    if !confirmed {
        return;
    }
    if let Some(work) = ElevatedWork::try_begin() {
        run_flow(owner, "rtm-uninstall", work, move |owner_id| {
            uninstall_flow(owner_id, language);
        });
    }
}

fn uninstall_flow(owner_id: isize, language: Language) {
    let failed = Key::UninstallFailedTitle;
    let Some(installed) = install_dir().map(|dir| dir.join(EXE_NAME)) else {
        report(
            owner_id,
            language,
            failed,
            &format_win32_error(ERROR_FILE_NOT_FOUND),
        );
        return;
    };
    let running_installed =
        env::current_exe().is_ok_and(|exe| is_running_installed(&exe, Some(&installed)));
    // The installed copy running in another instance (in the notification area, for one)
    // quits once the helper has moved its exe aside; a cancelled prompt leaves it running.
    let handover = with_peer_handover(
        capture_installed_peer,
        || ifeo::run_elevated_helper(owner_id as HWND, "--uninstall-elevated"),
        single_instance::request_quit,
    );
    if let Err(code) = handover {
        report(
            owner_id,
            language,
            failed,
            &failure_text(code, language, Key::UninstallCancelledBody),
        );
        return;
    }
    for step in user_steps(handover.map(|_| ()), &uninstall_steps()) {
        if step == Step::AutostartOffIfOurs
            && let Err(code) = autostart::disable(&[installed.as_path()])
        {
            let text = language
                .get(Key::UninstallAutostartFailed)
                .replace("{error}", &format_win32_error(code));
            report(owner_id, language, failed, &text);
        }
    }
    if owner_id != 0 && running_installed {
        crate::window::post_close(owner_id as HWND);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UpdateAnswer {
    Update,
    OpenInstalled,
    Cancel,
}

/// "Update installation" or "Open the installed version", for a launch that found an older
/// installed copy running.
fn ask_update(language: Language, installed_version: &str) -> UpdateAnswer {
    const UPDATE_ID: i32 = 1001;
    const OPEN_ID: i32 = 1002;
    let title = wide(language.get(Key::Title));
    let instruction = wide(language.get(Key::PeerUpdateInstruction));
    let content = wide(
        &language
            .get(Key::PeerUpdateBody)
            .replace("{installed}", installed_version)
            .replace("{current}", CURRENT_VERSION),
    );
    let update = wide(language.get(Key::UpdateOfferTitle));
    let open = wide(language.get(Key::PeerOpenInstalled));
    let buttons = [
        TASKDIALOG_BUTTON {
            nButtonID: UPDATE_ID,
            pszButtonText: update.as_ptr(),
        },
        TASKDIALOG_BUTTON {
            nButtonID: OPEN_ID,
            pszButtonText: open.as_ptr(),
        },
    ];
    let config = TASKDIALOGCONFIG {
        cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
        hwndParent: null_mut(),
        dwFlags: TDF_ALLOW_DIALOG_CANCELLATION,
        pszWindowTitle: title.as_ptr(),
        Anonymous1: TASKDIALOGCONFIG_0 {
            pszMainIcon: TD_INFORMATION_ICON,
        },
        pszMainInstruction: instruction.as_ptr(),
        pszContent: content.as_ptr(),
        cButtons: buttons.len() as u32,
        pButtons: buttons.as_ptr(),
        nDefaultButton: UPDATE_ID,
        pfCallback: raise_if_ownerless(null_mut()),
        ..Default::default()
    };
    let mut pressed = 0i32;
    // SAFETY: `config`, `buttons` and every wide string stay alive across the modal call.
    let hr = unsafe { TaskDialogIndirect(&config, &mut pressed, null_mut(), null_mut()) };
    match pressed {
        UPDATE_ID if hr >= 0 => UpdateAnswer::Update,
        OPEN_ID if hr >= 0 => UpdateAnswer::OpenInstalled,
        _ => UpdateAnswer::Cancel,
    }
}

/// Called before the single-instance lock. When the running instance is an older installed
/// copy, asks whether to update it: "Update" runs the update (keeping the integrations as they
/// are) and ends this launch, "Open" goes on and forwards as usual, closing the dialog ends
/// this launch. Returns whether this launch is over.
pub fn offer_update_of_peer(args: &LaunchArgs, language: Language) -> bool {
    if args.via_ifeo || args.tray || args.restart_from.is_some() {
        return false;
    }
    let Some(peer) = single_instance::peer_exe() else {
        return false;
    };
    let version = rtm_core::details::file_version(&peer);
    if peer_decision(CURRENT_VERSION, Some(&peer), version.as_deref()) != PeerDecision::AskUpdate {
        return false;
    }
    match ask_update(language, version.as_deref().unwrap_or("?")) {
        UpdateAnswer::Update => {
            install_from_ui(null_mut(), language, InstallChoice::UPDATE);
            true
        }
        UpdateAnswer::OpenInstalled => false,
        UpdateAnswer::Cancel => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn installed(version: Option<&str>) -> InstallStatus {
        InstallStatus::Installed {
            version: version.map(str::to_owned),
        }
    }

    const NONE: InstallStatus = InstallStatus::NotInstalled;

    #[test]
    fn offer_install_when_missing() {
        assert_eq!(
            offer("0.2.0", false, &NONE, None, false, false),
            Offer::Install
        );
    }

    #[test]
    fn offer_update_when_installed_is_older() {
        assert_eq!(
            offer(
                "0.2.0",
                false,
                &installed(Some("0.1.9.0")),
                None,
                false,
                false
            ),
            Offer::Update
        );
    }

    #[test]
    fn offer_update_when_installed_copy_has_no_version() {
        // A copy made by hand before the version resource existed counts as older.
        assert_eq!(
            offer("0.2.0", false, &installed(None), None, false, false),
            Offer::Update
        );
    }

    #[test]
    fn no_offer_when_same_or_newer() {
        assert_eq!(
            offer(
                "0.2.0",
                false,
                &installed(Some("0.2.0.0")),
                None,
                false,
                false
            ),
            Offer::None
        );
        assert_eq!(
            offer(
                "0.2.0",
                false,
                &installed(Some("0.3.0.0")),
                None,
                false,
                false
            ),
            Offer::None
        );
    }

    #[test]
    fn no_offer_when_running_installed_or_via_ifeo_or_tray() {
        assert_eq!(offer("0.2.0", true, &NONE, None, false, false), Offer::None);
        assert_eq!(offer("0.2.0", false, &NONE, None, true, false), Offer::None);
        assert_eq!(offer("0.2.0", false, &NONE, None, false, true), Offer::None);
    }

    #[test]
    fn dismissed_version_suppresses_only_that_version() {
        assert_eq!(
            offer("0.2.0", false, &NONE, Some("0.2.0"), false, false),
            Offer::None
        );
        assert_eq!(
            offer("0.3.0", false, &NONE, Some("0.2.0"), false, false),
            Offer::Install
        );
    }

    #[test]
    fn uninstall_values_quote_paths() {
        let exe = Path::new(r"C:\Program Files\RustTaskManager\rtm.exe");
        let values = uninstall_values(exe, "0.2.0", 2200);
        let get = |name: &str| {
            values
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, v)| v.clone())
        };
        assert_eq!(
            get("UninstallString"),
            Some(RegValue::Sz(
                r#""C:\Program Files\RustTaskManager\rtm.exe" --uninstall"#.into()
            ))
        );
        assert_eq!(
            get("DisplayIcon"),
            Some(RegValue::Sz(
                r#""C:\Program Files\RustTaskManager\rtm.exe",0"#.into()
            ))
        );
        assert_eq!(
            get("InstallLocation"),
            Some(RegValue::Sz(r"C:\Program Files\RustTaskManager".into()))
        );
        assert_eq!(get("Publisher"), Some(RegValue::Sz("Franz-89".into())));
        assert_eq!(get("EstimatedSize"), Some(RegValue::Dword(2200)));
        assert_eq!(get("NoModify"), Some(RegValue::Dword(1)));
        assert_eq!(get("NoRepair"), Some(RegValue::Dword(1)));
    }

    #[test]
    fn helper_arguments_never_carry_autostart() {
        let all = InstallChoice {
            replace_tm: true,
            autostart: true,
            start_menu: true,
        };
        assert_eq!(
            install_helper_arguments(all, false),
            "--install-elevated --replace-tm --start-menu"
        );
        assert_eq!(
            install_helper_arguments(all, true),
            "--install-elevated --replace-tm --start-menu --force"
        );
        let none = InstallChoice {
            replace_tm: false,
            autostart: true,
            start_menu: false,
        };
        assert_eq!(install_helper_arguments(none, false), "--install-elevated");
        // Without the replacement there is nothing to force.
        assert_eq!(install_helper_arguments(none, true), "--install-elevated");
        assert!(InstallChoice::default().start_menu);
    }

    #[test]
    fn another_programs_replacement_is_only_overwritten_after_asking() {
        let wanted = InstallChoice {
            replace_tm: true,
            autostart: false,
            start_menu: true,
        };
        let other = ifeo::IfeoStatus::EnabledByOther(r"C:\Tools\procexp.exe".into());
        let mut asked = Vec::new();
        // Yes: the helper may overwrite it.
        let plan = replacement_plan(wanted, Ok(&other), |text| {
            asked.push(text.to_owned());
            ifeo::ReplaceAnswer::Replace
        });
        assert_eq!(plan, Some((wanted, true)));
        assert_eq!(asked, [r"C:\Tools\procexp.exe"]);
        // No: install without the replacement.
        let plan = replacement_plan(wanted, Ok(&other), |_| ifeo::ReplaceAnswer::Skip);
        assert_eq!(
            plan,
            Some((
                InstallChoice {
                    replace_tm: false,
                    ..wanted
                },
                false
            ))
        );
        // Esc or close: nothing is installed.
        assert_eq!(
            replacement_plan(wanted, Ok(&other), |_| ifeo::ReplaceAnswer::Cancel),
            None
        );
        // Nothing foreign, or nothing to replace: no question at all.
        for status in [
            ifeo::IfeoStatus::Disabled,
            ifeo::IfeoStatus::EnabledByUs,
            ifeo::IfeoStatus::Broken(r"C:\Old\rtm.exe".into()),
        ] {
            let plan = replacement_plan(wanted, Ok(&status), |_| panic!("asked"));
            assert_eq!(plan, Some((wanted, false)));
        }
        let plan = replacement_plan(wanted, Err(5), |_| panic!("asked"));
        assert_eq!(plan, Some((wanted, false)));
        let plain = InstallChoice::UPDATE;
        assert_eq!(
            replacement_plan(plain, Ok(&other), |_| panic!("asked")),
            Some((plain, false))
        );
    }

    #[test]
    fn a_failed_replacement_does_not_fail_the_install() {
        assert_eq!(helper_outcome(Ok(())), Ok(None));
        assert_eq!(helper_outcome(Err(ERROR_CANCELLED)), Err(ERROR_CANCELLED));
        let code = ifeo_failed_exit_code(ERROR_ACCESS_DENIED);
        assert_ne!(code, 0);
        assert_eq!(
            helper_outcome(Err(code as u32)),
            Ok(Some(ERROR_ACCESS_DENIED))
        );
        // An HRESULT is never taken for the flag.
        assert_eq!(helper_outcome(Err(0x8007_0005)), Err(0x8007_0005));
    }

    #[test]
    fn an_update_replaces_and_removes_the_previous_exe() {
        let dir = env::temp_dir().join(format!("rtm-copy-exe-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("source.exe");
        fs::write(&src, b"new").unwrap();
        let install = dir.join(FOLDER_NAME);
        fs::create_dir_all(&install).unwrap();
        fs::write(install.join(EXE_NAME), b"old").unwrap();
        assert_eq!(copy_exe(&src, &install), Ok(()));
        assert_eq!(fs::read(install.join(EXE_NAME)).unwrap(), b"new");
        // Nothing runs the old exe: it is removed right away, not at the next restart.
        assert!(!install.join("rtm.old.exe").exists());
        assert!(!install.join("rtm.exe.new").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn removal_runs_cmd_from_the_system_folder() {
        let system = system_dir().expect("system folder");
        assert!(system.is_absolute());
        let cmd = system_cmd().expect("cmd.exe");
        assert!(cmd.is_absolute());
        assert_eq!(cmd.parent(), Some(system.as_path()));
        assert!(
            cmd.file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("cmd.exe"))
        );
    }

    #[test]
    fn install_steps_order() {
        let all = InstallChoice {
            replace_tm: true,
            autostart: true,
            start_menu: true,
        };
        assert_eq!(
            install_steps(all),
            vec![
                Step::CopyExe,
                Step::StartMenuShortcut,
                Step::UninstallEntry,
                Step::IfeoOn,
                Step::AutostartOn
            ]
        );
        let plain = InstallChoice {
            replace_tm: false,
            autostart: false,
            start_menu: false,
        };
        assert_eq!(
            install_steps(plain),
            vec![Step::CopyExe, Step::UninstallEntry]
        );
    }

    #[test]
    fn uninstall_touches_hkcu_only_after_elevated_success() {
        let steps = uninstall_steps();
        assert_eq!(steps.last(), Some(&Step::AutostartOffIfOurs));
        assert_eq!(
            steps.iter().filter(|s| s.is_hkcu()).count(),
            1,
            "only the last step touches HKCU"
        );
    }

    #[test]
    fn removal_only_targets_the_install_folder() {
        assert!(is_removable_install_dir(Path::new(
            r"C:\Program Files\RustTaskManager"
        )));
        assert!(!is_removable_install_dir(Path::new(r"C:\Program Files")));
        assert!(!is_removable_install_dir(Path::new("RustTaskManager")));
        assert!(!is_removable_install_dir(Path::new(r"C:\")));
    }

    #[test]
    fn removal_command_waits_between_attempts() {
        let command = removal_command(Path::new(r"C:\x\RustTaskManager"));
        assert!(command.contains("& (if not exist"));
        assert!(command.contains(") & ping -n 2"));
    }

    fn installed_path() -> PathBuf {
        install_dir().expect("Program Files").join("rtm.exe")
    }

    #[test]
    fn peer_decision_forwards_same_version() {
        let peer = installed_path();
        assert_eq!(
            peer_decision("0.2.0", Some(&peer), Some("0.2.0.0")),
            PeerDecision::Forward
        );
        assert_eq!(
            peer_decision("0.2.0", Some(&peer), Some("0.3.0.0")),
            PeerDecision::Forward
        );
    }

    #[test]
    fn peer_decision_asks_when_peer_is_older_installed_copy() {
        let peer = installed_path();
        assert_eq!(
            peer_decision("0.2.0", Some(&peer), Some("0.1.9.0")),
            PeerDecision::AskUpdate
        );
        // The same file, spelled differently, is still the installed copy.
        let shouted = PathBuf::from(peer.display().to_string().to_uppercase());
        assert_eq!(
            peer_decision("0.2.0", Some(&shouted), Some("0.1.0.0")),
            PeerDecision::AskUpdate
        );
    }

    #[test]
    fn removal_leftover_falls_back_to_the_exe_itself() {
        let aside = PathBuf::from(r"C:\x\rtm.uninstall.1.exe");
        assert_eq!(
            removal_leftover(true, Path::new(r"C:\x\rtm.exe"), aside.clone()),
            aside
        );
        let here = std::env::current_exe().unwrap();
        assert_eq!(removal_leftover(false, &here, aside.clone()), here);
        assert!(
            removal_leftover(false, Path::new(r"C:\does\not\exist.exe"), aside)
                .as_os_str()
                .is_empty()
        );
    }

    #[test]
    fn peer_decision_does_not_offer_an_update_to_an_uninstalling_copy() {
        let gone = install_dir()
            .expect("Program Files")
            .join("rtm.uninstall.7.exe");
        assert_eq!(
            peer_decision("0.2.0", Some(&gone), Some("0.1.0.0")),
            PeerDecision::Forward
        );
    }

    #[test]
    fn pending_deletes_of_our_paths_are_dropped() {
        let dir = Path::new(r"C:\Program Files\RustTaskManager");
        let exe = dir.join("rtm.exe");
        let entries: Vec<String> = [
            r"\??\C:\Program Files\RUSTTASKMANAGER\rtm.exe",
            "",
            r"\??\C:\Other\x.tmp",
            "",
            "\\??\\C:\\Program Files\\RustTaskManager\\",
            "",
            r"\??\C:\Old\a",
            r"\??\C:\New\a",
        ]
        .map(String::from)
        .to_vec();
        let kept = without_pending_deletes(&entries, &[exe.as_path(), dir]).unwrap();
        assert_eq!(
            kept,
            [r"\??\C:\Other\x.tmp", "", r"\??\C:\Old\a", r"\??\C:\New\a"]
        );
        assert_eq!(without_pending_deletes(&kept, &[exe.as_path(), dir]), None);
        let units = encode_multi_sz(&kept);
        assert_eq!(parse_multi_sz(&units), kept);
        assert_eq!(parse_multi_sz(&[0]), Vec::<String>::new());
    }

    #[test]
    fn peer_decision_asks_for_a_renamed_installed_copy() {
        let renamed = install_dir().expect("Program Files").join("rtm.old.exe");
        assert_eq!(
            peer_decision("0.2.0", Some(&renamed), Some("0.1.0.0")),
            PeerDecision::AskUpdate
        );
    }

    #[test]
    fn peer_decision_forwards_when_peer_is_not_installed_copy() {
        let portable = Path::new(r"D:\Tools\rtm.exe");
        assert_eq!(
            peer_decision("0.2.0", Some(portable), Some("0.1.0.0")),
            PeerDecision::Forward
        );
        assert_eq!(peer_decision("0.2.0", None, None), PeerDecision::Forward);
    }

    #[test]
    fn peer_decision_asks_when_installed_peer_has_no_version() {
        // A copy made by hand before the version resource existed counts as older.
        assert_eq!(
            peer_decision("0.2.0", Some(&installed_path()), None),
            PeerDecision::AskUpdate
        );
    }

    #[test]
    fn hkcu_steps_run_only_after_the_helper_succeeded() {
        let all = InstallChoice {
            replace_tm: true,
            autostart: true,
            start_menu: true,
        };
        assert_eq!(
            user_steps(Ok(()), &install_steps(all)),
            vec![Step::AutostartOn]
        );
        assert!(user_steps(Err(1223), &install_steps(all)).is_empty());
        assert_eq!(
            user_steps(Ok(()), &uninstall_steps()),
            vec![Step::AutostartOffIfOurs]
        );
        assert!(user_steps(Err(5), &uninstall_steps()).is_empty());
    }

    #[test]
    fn update_keeps_every_integration_as_it_is() {
        assert_eq!(
            install_steps(InstallChoice::UPDATE),
            vec![Step::CopyExe, Step::UninstallEntry]
        );
    }

    #[test]
    fn settings_button_follows_the_installed_version() {
        assert_eq!(
            settings_action(&InstallStatus::NotInstalled, "0.2.0"),
            InstallAction::Install
        );
        let installed = |version: Option<&str>| InstallStatus::Installed {
            version: version.map(str::to_owned),
        };
        assert_eq!(
            settings_action(&installed(Some("0.1.0.0")), "0.2.0"),
            InstallAction::Update
        );
        assert_eq!(
            settings_action(&installed(Some("0.2.0.0")), "0.2.0"),
            InstallAction::Uninstall
        );
        assert_eq!(
            settings_action(&installed(Some("0.3.0.0")), "0.2.0"),
            InstallAction::Uninstall
        );
        assert_eq!(
            settings_action(&installed(None), "0.2.0"),
            InstallAction::Update
        );
    }

    #[test]
    fn only_the_installed_copy_is_asked_to_quit() {
        let dir = Path::new(r"C:\Program Files\RustTaskManager");
        let target = |exe: &str| quit_target(Some(Peer::with_exe(exe)), Some(dir));
        let installed = r"C:\Program Files\RustTaskManager\rtm.exe";
        assert_eq!(target(installed), Some(Peer::with_exe(installed)));
        // A copy an earlier update moved aside and that still runs.
        assert!(target(r"C:\Program Files\RustTaskManager\rtm.old.exe").is_some());
        assert!(target(r"C:\Users\me\Downloads\rtm.exe").is_none());
        assert!(target(r"C:\Tools\rtm.old.exe").is_none());
        assert!(quit_target(None, Some(dir)).is_none());
        assert!(quit_target(Some(Peer::with_exe(installed)), None).is_none());
    }

    #[test]
    fn the_running_copy_is_captured_before_the_helper_renames_it() {
        use std::cell::RefCell;
        let log = RefCell::new(Vec::new());
        // The helper renames the installed exe: a peer looked up afterwards is not found.
        let renamed = RefCell::new(false);
        let capture = || {
            log.borrow_mut().push("capture");
            (!*renamed.borrow()).then_some(7)
        };
        let helper = |result: Result<(), u32>| {
            log.borrow_mut().push("helper");
            *renamed.borrow_mut() = true;
            result
        };
        let quit = |peer: &i32| {
            log.borrow_mut().push("quit");
            assert_eq!(*peer, 7);
            Some(PeerQuit::WasInTray)
        };
        let done = with_peer_handover(capture, || helper(Ok(())), quit);
        assert_eq!(done, Ok(((), Handover::Quit(PeerQuit::WasInTray))));
        assert_eq!(*log.borrow(), ["capture", "helper", "quit"]);

        // A cancelled UAC prompt leaves the running copy alone.
        log.borrow_mut().clear();
        *renamed.borrow_mut() = false;
        let done = with_peer_handover(capture, || helper(Err(ERROR_CANCELLED)), quit);
        assert_eq!(done, Err(ERROR_CANCELLED));
        assert_eq!(*log.borrow(), ["capture", "helper"]);

        // Nothing running: nothing to ask.
        log.borrow_mut().clear();
        let done = with_peer_handover(|| None::<i32>, || helper(Ok(())), quit);
        assert_eq!(done, Ok(((), Handover::NoPeer)));
        assert_eq!(*log.borrow(), ["helper"]);

        // A copy that does not answer is reported, not ignored.
        *renamed.borrow_mut() = false;
        let done = with_peer_handover(capture, || helper(Ok(())), |_: &i32| None);
        assert_eq!(done, Ok(((), Handover::Refused)));
    }

    #[test]
    fn a_copy_that_would_not_quit_blocks_the_relaunch() {
        assert_eq!(relaunch_tray(Handover::NoPeer, false), Some(false));
        assert_eq!(
            relaunch_tray(Handover::Quit(PeerQuit::WasInTray), true),
            Some(true)
        );
        assert_eq!(
            relaunch_tray(Handover::Quit(PeerQuit::WasVisible), true),
            Some(false)
        );
        // It refused and still runs: the new copy would only hand over to it.
        assert_eq!(relaunch_tray(Handover::Refused, true), None);
        // It went away on its own in the meantime.
        assert_eq!(relaunch_tray(Handover::Refused, false), Some(false));
    }

    #[test]
    fn relaunch_arguments_hand_over_and_keep_the_tray() {
        let key = rtm_core::model::ProcessKey {
            pid: 42,
            create_time: 7,
        };
        assert_eq!(relaunch_arguments(key, false), "--restart-from 42:7");
        assert_eq!(relaunch_arguments(key, true), "--restart-from 42:7 --tray");
    }

    #[test]
    fn running_installed_compares_normalized_paths() {
        let installed = Path::new(r"C:\Program Files\RustTaskManager\rtm.exe");
        assert!(is_running_installed(
            Path::new(r"c:\program files\rustTaskmanager\RTM.EXE"),
            Some(installed)
        ));
        assert!(!is_running_installed(
            Path::new(r"D:\x\rtm.exe"),
            Some(installed)
        ));
        assert!(!is_running_installed(installed, None));
    }
}
