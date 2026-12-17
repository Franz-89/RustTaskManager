//! Install and uninstall of `rtm.exe` into `%ProgramFiles%\RustTaskManager`.
//!
//! Everything that decides something is a pure function (offer, registry values, step
//! order). The elevated helpers `--install-elevated` and `--uninstall-elevated` execute
//! the steps; with `--dry-run` they only print them.

// The UI half (install card, Settings page) arrives in later tasks and uses the rest.
#![allow(dead_code)]

use super::{ComGuard, ifeo, is_elevated};
use crate::strings::wide;
use rtm_core::update::is_newer;
use std::{
    env, fs,
    os::windows::{ffi::OsStrExt, process::CommandExt},
    path::{Path, PathBuf},
    process::Command,
    ptr::{null, null_mut},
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
            ERROR_ACCESS_DENIED, ERROR_BAD_PATHNAME, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS,
        },
        Storage::FileSystem::{DELETE, MOVEFILE_DELAY_UNTIL_REBOOT, MoveFileExW},
        System::Registry::{
            HKEY_LOCAL_MACHINE, KEY_ENUMERATE_SUB_KEYS, KEY_QUERY_VALUE, KEY_SET_VALUE,
            KEY_WOW64_64KEY, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
            RegCreateKeyExW, RegDeleteKeyExW, RegDeleteTreeW, RegOpenKeyExW, RegSetValueExW,
        },
        UI::Shell::{FOLDERID_ProgramData, FOLDERID_ProgramFiles},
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallStatus {
    NotInstalled,
    Installed { version: Option<String> },
}

/// What the install card should offer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Offer {
    None,
    Install,
    Update,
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
/// fourth `.0` of a file version never matters.
pub fn offer(
    current_version: &str,
    running_installed: bool,
    installed_version: Option<&str>,
    dismissed_for: Option<&str>,
    via_ifeo: bool,
    tray: bool,
) -> Offer {
    if running_installed || via_ifeo || tray || dismissed_for == Some(current_version) {
        return Offer::None;
    }
    match installed_version {
        None => Offer::Install,
        Some(installed) if is_newer(current_version, installed) => Offer::Update,
        Some(_) => Offer::None,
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
pub fn install_helper_arguments(choice: InstallChoice) -> String {
    let mut arguments = "--install-elevated".to_owned();
    if choice.replace_tm {
        arguments.push_str(" --replace-tm");
    }
    if choice.start_menu {
        arguments.push_str(" --start-menu");
    }
    arguments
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

/// Copies `src` over `dest` without ever leaving a half-written exe: the copy goes to
/// `rtm.exe.new`, the current `rtm.exe` (possibly running) is renamed to `rtm.old.exe`,
/// then the new file takes its place and the old one is scheduled for deletion.
fn copy_exe(src: &Path, dir: &Path) -> Result<(), u32> {
    fs::create_dir_all(dir).map_err(|e| io_code(&e))?;
    let dest = dir.join(EXE_NAME);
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
    if let Some(target) = aside {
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

/// Whether `dir` is something the removal may delete recursively.
fn is_removable_install_dir(dir: &Path) -> bool {
    dir.is_absolute()
        && dir
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case(FOLDER_NAME))
}

/// The running exe cannot be deleted, but it can be renamed: it moves to a unique name
/// so a reinstall before the next restart is never hit by the reboot cleanup.
fn schedule_removal(dir: &Path, exe: &Path) -> Result<(), u32> {
    if !is_removable_install_dir(dir) {
        return Err(ERROR_BAD_PATHNAME);
    }
    let aside = dir.join(format!("rtm.uninstall.{}.exe", std::process::id()));
    let leftover = if fs::rename(exe, &aside).is_ok() {
        aside
    } else {
        // Nothing to move (already gone) or not movable: leave it to the retries.
        PathBuf::new()
    };
    let _ = Command::new("cmd.exe")
        .raw_arg(removal_command(dir))
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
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
            "CopyExe: copy to {}.new, move any existing {} to rtm.old.exe, rename, delete the old one at reboot",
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
            "ScheduleRemoval: cmd.exe {} (plus delete at reboot)",
            removal_command(dest.parent().unwrap_or(dest))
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

/// Runs the elevated install steps, or only prints them with `dry_run`.
pub fn run_install_elevated(choice: InstallChoice, dry_run: bool) -> i32 {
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
            "[dry-run] Install\n  Source: {}\n  Destination: {}",
            src.display(),
            dest.display()
        );
        for step in steps {
            println!("  {}", describe(step, &dest, version, size_kb));
        }
        return 0;
    }
    if !is_elevated() {
        return report_error("Install", ERROR_ACCESS_DENIED);
    }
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
            Step::IfeoOn => ifeo::enable_for(&dest, false),
            _ => Ok(()),
        };
        if let Err(code) = result {
            return report_error(&format!("{step:?}"), code);
        }
    }
    0
}

/// Runs the elevated uninstall steps, or only prints them with `dry_run`.
pub fn run_uninstall_elevated(dry_run: bool) -> i32 {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn offer_install_when_missing() {
        assert_eq!(
            offer("0.2.0", false, None, None, false, false),
            Offer::Install
        );
    }

    #[test]
    fn offer_update_when_installed_is_older() {
        assert_eq!(
            offer("0.2.0", false, Some("0.1.9.0"), None, false, false),
            Offer::Update
        );
    }

    #[test]
    fn no_offer_when_same_or_newer() {
        assert_eq!(
            offer("0.2.0", false, Some("0.2.0.0"), None, false, false),
            Offer::None
        );
        assert_eq!(
            offer("0.2.0", false, Some("0.3.0.0"), None, false, false),
            Offer::None
        );
    }

    #[test]
    fn no_offer_when_running_installed_or_via_ifeo_or_tray() {
        assert_eq!(offer("0.2.0", true, None, None, false, false), Offer::None);
        assert_eq!(offer("0.2.0", false, None, None, true, false), Offer::None);
        assert_eq!(offer("0.2.0", false, None, None, false, true), Offer::None);
    }

    #[test]
    fn dismissed_version_suppresses_only_that_version() {
        assert_eq!(
            offer("0.2.0", false, None, Some("0.2.0"), false, false),
            Offer::None
        );
        assert_eq!(
            offer("0.3.0", false, None, Some("0.2.0"), false, false),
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
            install_helper_arguments(all),
            "--install-elevated --replace-tm --start-menu"
        );
        let none = InstallChoice {
            replace_tm: false,
            autostart: true,
            start_menu: false,
        };
        assert_eq!(install_helper_arguments(none), "--install-elevated");
        assert!(InstallChoice::default().start_menu);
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
