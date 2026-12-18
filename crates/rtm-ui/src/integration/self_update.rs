//! Elevated self-update helper (`--update-elevated <version>`).

use super::{
    ElevatedWork, format_win32_error, ifeo, install, post_error, post_settings_refresh,
    show_error_dialog,
};
use crate::strings::{Key, Language};
use rtm_core::update::{self, Release, UpdateError};
use std::{
    env, fmt, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU8, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_ACCESS_DENIED, ERROR_CANCELLED, ERROR_FILE_NOT_FOUND, ERROR_SHARING_VIOLATION, HWND,
    },
    System::Threading::INFINITE,
    UI::WindowsAndMessaging::IsWindowVisible,
};

/// Result published by the UI self-update worker to update `UpdateState`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UiOutcome {
    /// The executable was replaced (even if relaunching it subsequently failed).
    Installed,
    /// The update did not proceed (e.g. UAC cancelled or worker could not start).
    NotFailed,
    /// The update helper failed before replacing the executable.
    Failed,
}

const OUTCOME_NONE: u8 = 0;
const OUTCOME_INSTALLED: u8 = 1;
const OUTCOME_NOT_FAILED: u8 = 2;
const OUTCOME_FAILED: u8 = 3;

const FINAL_RENAME_RETRIES: usize = 5;
const FINAL_RENAME_RETRY_DELAY: Duration = Duration::from_millis(200);

struct OutcomeSlot(AtomicU8);

impl OutcomeSlot {
    const fn new() -> Self {
        Self(AtomicU8::new(OUTCOME_NONE))
    }

    fn set(&self, outcome: UiOutcome) {
        let value = match outcome {
            UiOutcome::Installed => OUTCOME_INSTALLED,
            UiOutcome::NotFailed => OUTCOME_NOT_FAILED,
            UiOutcome::Failed => OUTCOME_FAILED,
        };
        self.0.store(value, Ordering::Release);
    }

    fn take(&self) -> Option<UiOutcome> {
        match self.0.swap(OUTCOME_NONE, Ordering::AcqRel) {
            OUTCOME_INSTALLED => Some(UiOutcome::Installed),
            OUTCOME_NOT_FAILED => Some(UiOutcome::NotFailed),
            OUTCOME_FAILED => Some(UiOutcome::Failed),
            _ => None,
        }
    }
}

static UI_OUTCOME: OutcomeSlot = OutcomeSlot::new();

fn set_ui_outcome(outcome: UiOutcome) {
    UI_OUTCOME.set(outcome);
}

/// Consumes the outcome of the last UI self-update worker.
pub(crate) fn take_ui_outcome() -> Option<UiOutcome> {
    UI_OUTCOME.take()
}

/// Publishes the UI self-update outcome when the worker finishes or unwinds on panic.
struct OutcomeGuard<F: FnOnce(UiOutcome)> {
    outcome: UiOutcome,
    publish: Option<F>,
}

impl<F: FnOnce(UiOutcome)> OutcomeGuard<F> {
    fn new(publish: F) -> Self {
        Self {
            outcome: UiOutcome::Failed,
            publish: Some(publish),
        }
    }

    fn set(&mut self, outcome: UiOutcome) {
        self.outcome = outcome;
    }
}

impl<F: FnOnce(UiOutcome)> Drop for OutcomeGuard<F> {
    fn drop(&mut self) {
        if let Some(publish) = self.publish.take() {
            publish(self.outcome);
        }
    }
}

/// Exit codes returned by the elevated update helper (`--update-elevated`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum UpdateFailure {
    NotInstalled = 20,
    Network = 21,
    NoAsset = 22,
    Digest = 23,
    VersionChanged = 24,
    Replace = 25,
    Broken = 26,
}

impl UpdateFailure {
    /// Numeric exit code for this failure.
    pub const fn code(self) -> i32 {
        self as i32
    }

    /// Maps a helper exit code back to an [`UpdateFailure`], if recognized.
    pub const fn from_code(code: u32) -> Option<Self> {
        match code {
            20 => Some(Self::NotInstalled),
            21 => Some(Self::Network),
            22 => Some(Self::NoAsset),
            23 => Some(Self::Digest),
            24 => Some(Self::VersionChanged),
            25 => Some(Self::Replace),
            26 => Some(Self::Broken),
            _ => None,
        }
    }
}

fn log_step(step: &str) {
    eprintln!("self-update: {step}");
}

fn fail(failure: UpdateFailure, detail: impl fmt::Display) -> i32 {
    eprintln!(
        "self-update failed ({failure:?}/{}): {detail}",
        failure.code()
    );
    failure.code()
}

fn validate_release_version(
    release: &Release,
    expected_version: &str,
    current_version: &str,
) -> Result<(), UpdateFailure> {
    if release.version != expected_version || !update::is_newer(&release.version, current_version) {
        return Err(UpdateFailure::VersionChanged);
    }
    Ok(())
}

fn map_update_error(err: &UpdateError) -> UpdateFailure {
    match err {
        UpdateError::NoAsset => UpdateFailure::NoAsset,
        UpdateError::DigestMismatch | UpdateError::NotExecutable => UpdateFailure::Digest,
        UpdateError::VersionChanged(_) => UpdateFailure::VersionChanged,
        UpdateError::NotAvailable
        | UpdateError::Status(_)
        | UpdateError::Network(_)
        | UpdateError::BadResponse(_) => UpdateFailure::Network,
    }
}

#[derive(Debug)]
enum SwapError {
    Replace(io::Error),
    Broken(io::Error),
}

impl SwapError {
    fn is_broken(&self) -> bool {
        matches!(self, Self::Broken(_))
    }

    fn into_io(self) -> io::Error {
        match self {
            Self::Replace(err) | Self::Broken(err) => err,
        }
    }
}

impl fmt::Display for SwapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Replace(err) | Self::Broken(err) => err.fmt(f),
        }
    }
}

fn is_old_exe_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower == "rtm.old.exe" {
        return true;
    }
    lower
        .strip_prefix("rtm.old.")
        .and_then(|rest| rest.strip_suffix(".exe"))
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

fn cleanup_stale_old_exes(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if let Some(name) = entry.file_name().to_str()
            && is_old_exe_name(name)
        {
            // Locked leftovers are already scheduled for deletion at reboot.
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn pick_old_path(dir: &Path) -> PathBuf {
    let default_old = dir.join("rtm.old.exe");
    match fs::remove_file(&default_old) {
        Ok(()) => return default_old,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return default_old,
        Err(_) => {}
    }
    let base_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    for offset in 0_u64..1000 {
        let candidate = dir.join(format!("rtm.old.{}.exe", base_secs + offset));
        match fs::remove_file(&candidate) {
            Ok(()) => return candidate,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return candidate,
            Err(_) => continue,
        }
    }
    dir.join(format!("rtm.old.{}{}.exe", base_secs, std::process::id()))
}

fn write_staged_exe(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = fs::File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn is_transient_rename_error(err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::PermissionDenied
        || matches!(
            err.raw_os_error().map(|code| code as u32),
            Some(ERROR_SHARING_VIOLATION | ERROR_ACCESS_DENIED)
        )
}

fn rename_final_with_retry(
    staged: &Path,
    current: &Path,
    mut rename: impl FnMut(&Path, &Path) -> io::Result<()>,
    mut sleep: impl FnMut(Duration),
) -> io::Result<()> {
    for retry in 0..=FINAL_RENAME_RETRIES {
        match rename(staged, current) {
            Ok(()) => return Ok(()),
            Err(err) if retry < FINAL_RENAME_RETRIES && is_transient_rename_error(&err) => {
                sleep(FINAL_RENAME_RETRY_DELAY);
            }
            Err(err) => return Err(err),
        }
    }
    unreachable!("loop always returns on the final retry")
}

#[cfg(test)]
fn swap_with(
    dir: &Path,
    new_exe: &[u8],
    rename: impl FnMut(&Path, &Path) -> io::Result<()>,
) -> Result<Option<PathBuf>, SwapError> {
    swap_with_retry(dir, new_exe, rename, |_| {})
}

fn swap_with_retry(
    dir: &Path,
    new_exe: &[u8],
    mut rename: impl FnMut(&Path, &Path) -> io::Result<()>,
    sleep: impl FnMut(Duration),
) -> Result<Option<PathBuf>, SwapError> {
    cleanup_stale_old_exes(dir);

    let staging_dir = dir.join("update");
    fs::create_dir_all(&staging_dir).map_err(SwapError::Replace)?;

    let staged = staging_dir.join("rtm.exe.new");
    if let Err(err) = write_staged_exe(&staged, new_exe) {
        let _ = fs::remove_file(&staged);
        let _ = fs::remove_dir(&staging_dir);
        return Err(SwapError::Replace(err));
    }

    let current = dir.join(install::EXE_NAME);
    let mut old_moved = None;
    if current.exists() {
        let old_target = pick_old_path(dir);
        if let Err(err) = rename(&current, &old_target) {
            let _ = fs::remove_file(&staged);
            let _ = fs::remove_dir(&staging_dir);
            return Err(SwapError::Replace(err));
        }
        old_moved = Some(old_target);
    }

    if let Err(err) = rename_final_with_retry(&staged, &current, &mut rename, sleep) {
        // Restore the previous executable if putting the new one in place failed.
        if let Some(old_path) = &old_moved
            && let Err(restore_err) = rename(old_path, &current)
        {
            eprintln!(
                "self-update: failed to restore {} from {} after replace error ({err}): {restore_err}",
                current.display(),
                old_path.display()
            );
            return Err(SwapError::Broken(io::Error::new(
                err.kind(),
                format!("replace failed ({err}); restore failed ({restore_err})"),
            )));
        }
        let _ = fs::remove_file(&staged);
        let _ = fs::remove_dir(&staging_dir);
        return Err(SwapError::Replace(err));
    }

    let _ = fs::remove_dir_all(&staging_dir);
    Ok(old_moved)
}

/// Replaces `dir\rtm.exe` with `new_exe` via `dir\update\rtm.exe.new`, keeping the
/// previous executable as `dir\rtm.old.exe` (or `rtm.old.<n>.exe`).
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "public module API tested directly; run_update_elevated uses swap_with_retry to get the .old path"
    )
)]
pub fn swap_exe(dir: &Path, new_exe: &[u8]) -> io::Result<()> {
    swap_with_retry(
        dir,
        new_exe,
        |from, to| fs::rename(from, to),
        std::thread::sleep,
    )
    .map(|_| ())
    .map_err(SwapError::into_io)
}

fn preflight_check(
    install_dir: Option<PathBuf>,
    current_exe: Option<&Path>,
    installed_exe: Option<&Path>,
    elevated: bool,
) -> Result<PathBuf, (UpdateFailure, String)> {
    let Some(dir) = install_dir else {
        return Err((
            UpdateFailure::NotInstalled,
            "install directory not found".to_owned(),
        ));
    };
    let Some(current) = current_exe else {
        return Err((
            UpdateFailure::NotInstalled,
            "cannot resolve current exe".to_owned(),
        ));
    };
    if !install::is_running_installed(current, installed_exe) {
        return Err((
            UpdateFailure::NotInstalled,
            format!("{} is not the installed executable", current.display()),
        ));
    }
    if !elevated {
        return Err((
            UpdateFailure::Replace,
            "self-update helper requires elevation".to_owned(),
        ));
    }
    Ok(dir)
}

/// Runs the elevated self-update helper for `version`. Returns `0` on success or an
/// [`UpdateFailure`] exit code.
pub fn run_update_elevated(version: &str) -> i32 {
    install::leave_current_dir();

    log_step("checking installed executable and elevation");
    let dir = match preflight_check(
        install::install_dir(),
        env::current_exe().ok().as_deref(),
        install::installed_exe().as_deref(),
        super::is_elevated(),
    ) {
        Ok(dir) => dir,
        Err((failure, detail)) => return fail(failure, detail),
    };

    log_step("fetching latest release");
    let release = match update::fetch_latest(install::CURRENT_VERSION) {
        Ok(release) => release,
        Err(err) => return fail(map_update_error(&err), err),
    };
    if let Err(failure) = validate_release_version(&release, version, install::CURRENT_VERSION) {
        return fail(
            failure,
            format!(
                "expected version {version}, got {} (current {})",
                release.version,
                install::CURRENT_VERSION
            ),
        );
    }

    log_step("selecting asset and downloading executable");
    let asset = match update::exe_asset(&release, update::current_arch()) {
        Ok(asset) => asset,
        Err(err) => return fail(map_update_error(&err), err),
    };
    let bytes = match update::download_exe(asset, install::CURRENT_VERSION) {
        Ok(bytes) => bytes,
        Err(err) => return fail(map_update_error(&err), err),
    };

    log_step("swapping executable");
    let old_path = match swap_with_retry(
        &dir,
        &bytes,
        |from, to| fs::rename(from, to),
        std::thread::sleep,
    ) {
        Ok(old_path) => old_path,
        Err(err) if err.is_broken() => return fail(UpdateFailure::Broken, err),
        Err(err) => return fail(UpdateFailure::Replace, err),
    };

    log_step("scheduling old executable deletion at reboot");
    if let Some(old_path) = old_path {
        install::schedule_delete_at_reboot(&old_path);
    }
    log_step("update complete");
    0
}

fn failure_message_key(code: u32) -> Key {
    match UpdateFailure::from_code(code) {
        Some(UpdateFailure::Network) => Key::UpdateErrorNetwork,
        Some(UpdateFailure::NoAsset | UpdateFailure::Digest) => Key::UpdateErrorVerify,
        Some(UpdateFailure::VersionChanged) => Key::UpdateErrorVersion,
        Some(UpdateFailure::Replace) => Key::UpdateErrorReplace,
        Some(UpdateFailure::Broken) => Key::UpdateErrorBroken,
        Some(UpdateFailure::NotInstalled) | None => Key::UpdateErrorOther,
    }
}

fn failure_message(language: Language, code: u32) -> String {
    language
        .get(failure_message_key(code))
        .replace("{error}", &code.to_string())
}

fn launch_failure_message(language: Language, error: &io::Error) -> String {
    language
        .get(Key::InstallLaunchFailed)
        .replace("{error}", &error.to_string())
}

fn relaunch_in_tray(owner_id: isize) -> bool {
    // SAFETY: `IsWindowVisible` accepts any HWND; a null handle has no window hidden to tray.
    owner_id != 0 && unsafe { IsWindowVisible(owner_id as HWND) } == 0
}

/// Installs the advertised `version` from the UI: runs the elevated helper on a worker
/// thread, relaunches the installed copy unelevated with `--updated`, and closes this
/// window. A cancelled UAC prompt changes nothing; any other failure shows an error and
/// leaves the UI in the failed state so alerts open the release page.
pub fn install_update_from_ui(owner: HWND, language: Language, version: String) {
    let Some(work) = ElevatedWork::try_begin() else {
        if !owner.is_null() {
            set_ui_outcome(UiOutcome::NotFailed);
            post_settings_refresh(owner as isize);
        }
        return;
    };
    let started = install::run_flow(owner, "rtm-self-update", work, move |owner_id| {
        install_update_flow(owner_id, language, &version);
    });
    if !started && !owner.is_null() {
        set_ui_outcome(UiOutcome::NotFailed);
        post_settings_refresh(owner as isize);
    }
}

fn install_update_flow(owner_id: isize, language: Language, version: &str) {
    let mut outcome = OutcomeGuard::new(set_ui_outcome);
    let args = format!("--update-elevated {version}");
    // Every network step in the helper is bounded by WinHTTP timeouts; waiting without a UI
    // timeout prevents reporting an error while the helper still finishes swapping the exe.
    match ifeo::run_elevated_helper_with_timeout(owner_id as HWND, &args, INFINITE) {
        Ok(()) => {}
        Err(code) if code == ERROR_CANCELLED => {
            outcome.set(UiOutcome::NotFailed);
            return;
        }
        Err(code) => {
            outcome.set(UiOutcome::Failed);
            install::report(
                owner_id,
                language,
                Key::UpdateInstallFailedTitle,
                &failure_message(language, code),
            );
            return;
        }
    }

    let Some(installed) = install::installed_exe() else {
        outcome.set(UiOutcome::Failed);
        install::report(
            owner_id,
            language,
            Key::UpdateInstallFailedTitle,
            &format_win32_error(ERROR_FILE_NOT_FOUND),
        );
        return;
    };
    let in_tray = relaunch_in_tray(owner_id);
    let launched = rtm_core::actions::current_key().and_then(|key| {
        let relaunch = format!("{} --updated", install::relaunch_arguments(key, in_tray));
        install::launch_installed(&installed, &relaunch)
    });
    match launched {
        // The new copy waits for this one to release the single-instance lock.
        Ok(()) if owner_id != 0 => {
            outcome.set(UiOutcome::Installed);
            crate::window::post_close(owner_id as HWND);
        }
        Ok(()) => {
            outcome.set(UiOutcome::Installed);
        }
        Err(error) => {
            // The new executable is already installed; only the relaunch failed.
            outcome.set(UiOutcome::Installed);
            let heading = language.get(Key::UpdateDone).replace("{version}", version);
            let content = launch_failure_message(language, &error);
            if owner_id == 0 {
                show_error_dialog(
                    std::ptr::null_mut(),
                    language.get(Key::Title),
                    &heading,
                    &content,
                );
            } else {
                post_error(owner_id, language.get(Key::Title), &heading, &content);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs::{self, OpenOptions},
        os::windows::fs::OpenOptionsExt,
        path::PathBuf,
        sync::atomic::{AtomicU64, Ordering},
    };

    const FILE_SHARE_READ: u32 = 1;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(prefix: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "rtm_self_update_{prefix}_{}_{id}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create temp test dir");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn swap_replaces_the_exe() {
        let temp = TempDir::new("replace");
        let dir = temp.path();
        fs::write(dir.join("rtm.exe"), b"MZold").unwrap();

        swap_exe(dir, b"MZnew").unwrap();

        assert_eq!(fs::read(dir.join("rtm.exe")).unwrap(), b"MZnew");
        assert_eq!(fs::read(dir.join("rtm.old.exe")).unwrap(), b"MZold");
        assert!(!dir.join("update").exists());
    }

    #[test]
    fn swap_survives_a_stale_old_exe() {
        let temp = TempDir::new("stale_old");
        let dir = temp.path();
        fs::write(dir.join("rtm.exe"), b"MZcurrent").unwrap();
        let stale_old = dir.join("rtm.old.exe");
        fs::write(&stale_old, b"MZstale").unwrap();
        let _lock = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&stale_old)
            .unwrap();

        swap_exe(dir, b"MZnew").unwrap();

        assert_eq!(fs::read(dir.join("rtm.exe")).unwrap(), b"MZnew");
        assert_eq!(fs::read(&stale_old).unwrap(), b"MZstale");
        let numbered_old = fs::read_dir(dir)
            .unwrap()
            .filter_map(Result::ok)
            .find(|entry| {
                entry
                    .file_name()
                    .to_str()
                    .and_then(|name| name.strip_prefix("rtm.old."))
                    .and_then(|rest| rest.strip_suffix(".exe"))
                    .is_some_and(|suffix| !suffix.is_empty() && suffix.parse::<u64>().is_ok())
            })
            .expect("expected rtm.old.<n>.exe");
        assert!(
            crate::integration::single_instance::is_install_dir_image(
                &numbered_old.path().display().to_string(),
                dir
            ),
            "expected numbered old exe to be recognised as install-dir image"
        );
        assert_eq!(fs::read(numbered_old.path()).unwrap(), b"MZcurrent");
        assert!(!dir.join("update").exists());
    }

    #[test]
    fn swap_cleans_unlocked_old_leftovers_and_keeps_locked_ones() {
        let temp = TempDir::new("cleanup_old_leftovers");
        let dir = temp.path();
        fs::write(dir.join("rtm.exe"), b"MZcurrent").unwrap();
        let unlocked_default = dir.join("rtm.old.exe");
        let unlocked_numbered = dir.join("rtm.old.100.exe");
        let locked_numbered = dir.join("rtm.old.200.exe");
        let unrelated = dir.join("rtm.old.notes.exe");
        fs::write(&unlocked_default, b"MZold0").unwrap();
        fs::write(&unlocked_numbered, b"MZold1").unwrap();
        fs::write(&locked_numbered, b"MZold2").unwrap();
        fs::write(&unrelated, b"keep").unwrap();
        let _lock = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&locked_numbered)
            .unwrap();

        swap_exe(dir, b"MZnew").unwrap();

        assert_eq!(fs::read(dir.join("rtm.exe")).unwrap(), b"MZnew");
        // The unlocked rtm.old.exe was removed before the swap, freeing that slot for rtm.exe.
        assert_eq!(fs::read(&unlocked_default).unwrap(), b"MZcurrent");
        assert!(!unlocked_numbered.exists());
        assert_eq!(fs::read(&locked_numbered).unwrap(), b"MZold2");
        assert_eq!(fs::read(&unrelated).unwrap(), b"keep");
    }

    #[test]
    fn swap_rolls_back_when_staging_fails() {
        let temp = TempDir::new("staging_fail");
        let dir = temp.path();
        fs::write(dir.join("rtm.exe"), b"MZoriginal").unwrap();
        fs::write(dir.join("update"), b"blocking file").unwrap();

        assert!(swap_exe(dir, b"MZnew").is_err());
        assert_eq!(fs::read(dir.join("rtm.exe")).unwrap(), b"MZoriginal");
    }

    #[test]
    fn swap_rolls_back_when_final_rename_fails() {
        let temp = TempDir::new("final_rename_fail");
        let dir = temp.path();
        let current = dir.join("rtm.exe");
        let staged = dir.join("update").join("rtm.exe.new");
        fs::write(&current, b"MZoriginal").unwrap();

        let err = swap_with(dir, b"MZnew", |from, to| {
            if from == staged && to == current {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "simulated final rename failure",
                ));
            }
            fs::rename(from, to)
        })
        .unwrap_err();

        assert!(!err.is_broken());
        assert_eq!(err.into_io().kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read(&current).unwrap(), b"MZoriginal");
        assert!(!dir.join("rtm.old.exe").exists());
        assert!(!dir.join("update").exists());
    }

    #[test]
    fn swap_reports_failed_restore() {
        let temp = TempDir::new("restore_fail");
        let dir = temp.path();
        let current = dir.join("rtm.exe");
        let staged = dir.join("update").join("rtm.exe.new");
        fs::write(&current, b"MZoriginal").unwrap();

        let err = swap_with(dir, b"MZnew", |from, to| {
            if from == staged && to == current {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "simulated replace failure",
                ));
            }
            if to == current {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "simulated restore failure",
                ));
            }
            fs::rename(from, to)
        })
        .unwrap_err();

        assert!(err.is_broken());
        let msg = err.into_io().to_string();
        assert!(msg.contains("restore"), "unexpected error: {msg}");
        assert!(
            msg.contains("simulated replace failure"),
            "unexpected error: {msg}"
        );
        assert!(
            msg.contains("simulated restore failure"),
            "unexpected error: {msg}"
        );
        assert!(!current.exists());
        assert!(staged.exists());
        assert!(dir.join("rtm.old.exe").exists());
    }

    #[test]
    fn swap_retries_transient_final_rename_errors() {
        use std::sync::atomic::AtomicUsize;

        let temp = TempDir::new("retry_transient");
        let dir = temp.path();
        let current = dir.join("rtm.exe");
        let staged = dir.join("update").join("rtm.exe.new");
        fs::write(&current, b"MZoriginal").unwrap();

        let attempts = AtomicUsize::new(0);
        let mut sleeps = Vec::new();
        swap_with_retry(
            dir,
            b"MZnew",
            |from, to| {
                if from == staged && to == current {
                    let n = attempts.fetch_add(1, Ordering::SeqCst);
                    if n < 5 {
                        return Err(io::Error::from_raw_os_error(ERROR_SHARING_VIOLATION as i32));
                    }
                }
                fs::rename(from, to)
            },
            |delay| sleeps.push(delay),
        )
        .unwrap();

        assert_eq!(attempts.load(Ordering::SeqCst), 6);
        assert_eq!(sleeps, vec![FINAL_RENAME_RETRY_DELAY; 5]);
        assert_eq!(fs::read(&current).unwrap(), b"MZnew");
        assert_eq!(fs::read(dir.join("rtm.old.exe")).unwrap(), b"MZoriginal");

        // Exhausting all 5 retries rolls back and reports Replace (not Broken).
        fs::write(&current, b"MZoriginal2").unwrap();
        let exhausted_attempts = AtomicUsize::new(0);
        let mut exhausted_sleeps = Vec::new();
        let err = swap_with_retry(
            dir,
            b"MZnew2",
            |from, to| {
                if from == staged && to == current {
                    exhausted_attempts.fetch_add(1, Ordering::SeqCst);
                    return Err(io::Error::from_raw_os_error(ERROR_SHARING_VIOLATION as i32));
                }
                fs::rename(from, to)
            },
            |delay| exhausted_sleeps.push(delay),
        )
        .unwrap_err();
        assert!(!err.is_broken());
        assert_eq!(exhausted_attempts.load(Ordering::SeqCst), 6);
        assert_eq!(exhausted_sleeps, vec![FINAL_RENAME_RETRY_DELAY; 5]);
        assert_eq!(fs::read(&current).unwrap(), b"MZoriginal2");
    }

    #[test]
    fn failure_codes_round_trip() {
        let all = [
            UpdateFailure::NotInstalled,
            UpdateFailure::Network,
            UpdateFailure::NoAsset,
            UpdateFailure::Digest,
            UpdateFailure::VersionChanged,
            UpdateFailure::Replace,
            UpdateFailure::Broken,
        ];
        for failure in all {
            assert_eq!(
                UpdateFailure::from_code(failure.code() as u32),
                Some(failure)
            );
        }
        assert_eq!(UpdateFailure::Broken.code(), 26);
        assert_eq!(UpdateFailure::from_code(0), None);
        assert_eq!(UpdateFailure::from_code(99), None);
    }

    #[test]
    fn validates_release_version_and_maps_errors() {
        let release = Release {
            version: "0.4.0".into(),
            url: "https://github.com/Franz-89/RustTaskManager/releases/tag/v0.4.0".into(),
            assets: Vec::new(),
        };
        assert_eq!(validate_release_version(&release, "0.4.0", "0.3.0"), Ok(()));
        assert_eq!(
            validate_release_version(&release, "0.4.1", "0.3.0"),
            Err(UpdateFailure::VersionChanged)
        );
        assert_eq!(
            validate_release_version(&release, "0.4.0", "0.4.0"),
            Err(UpdateFailure::VersionChanged)
        );
        assert_eq!(
            validate_release_version(&release, "0.4.0", "0.5.0"),
            Err(UpdateFailure::VersionChanged)
        );

        assert_eq!(
            map_update_error(&UpdateError::NotAvailable),
            UpdateFailure::Network
        );
        assert_eq!(
            map_update_error(&UpdateError::Status(500)),
            UpdateFailure::Network
        );
        assert_eq!(
            map_update_error(&UpdateError::BadResponse("bad json".into())),
            UpdateFailure::Network
        );
        assert_eq!(
            map_update_error(&UpdateError::NoAsset),
            UpdateFailure::NoAsset
        );
        assert_eq!(
            map_update_error(&UpdateError::DigestMismatch),
            UpdateFailure::Digest
        );
        assert_eq!(
            map_update_error(&UpdateError::NotExecutable),
            UpdateFailure::Digest
        );
        assert_eq!(
            map_update_error(&UpdateError::Status(404)),
            UpdateFailure::Network
        );
    }

    #[test]
    fn preflight_requires_installed_copy_and_elevation() {
        let dir = PathBuf::from(r"C:\Program Files\RustTaskManager");
        let installed = dir.join("rtm.exe");
        let other = PathBuf::from(r"C:\Users\me\Downloads\rtm.exe");

        assert_eq!(
            preflight_check(None, Some(&installed), Some(&installed), true)
                .unwrap_err()
                .0,
            UpdateFailure::NotInstalled
        );
        assert_eq!(
            preflight_check(Some(dir.clone()), None, Some(&installed), true)
                .unwrap_err()
                .0,
            UpdateFailure::NotInstalled
        );
        assert_eq!(
            preflight_check(Some(dir.clone()), Some(&other), Some(&installed), true)
                .unwrap_err()
                .0,
            UpdateFailure::NotInstalled
        );
        assert_eq!(
            preflight_check(Some(dir.clone()), Some(&installed), Some(&installed), false)
                .unwrap_err()
                .0,
            UpdateFailure::Replace
        );
        assert_eq!(
            preflight_check(Some(dir.clone()), Some(&installed), Some(&installed), true),
            Ok(dir)
        );
    }

    #[test]
    fn failure_messages_cover_every_code() {
        assert_eq!(
            failure_message_key(UpdateFailure::Network.code() as u32),
            Key::UpdateErrorNetwork
        );
        assert_eq!(
            failure_message_key(UpdateFailure::NoAsset.code() as u32),
            Key::UpdateErrorVerify
        );
        assert_eq!(
            failure_message_key(UpdateFailure::Digest.code() as u32),
            Key::UpdateErrorVerify
        );
        assert_eq!(
            failure_message_key(UpdateFailure::VersionChanged.code() as u32),
            Key::UpdateErrorVersion
        );
        assert_eq!(
            failure_message_key(UpdateFailure::Replace.code() as u32),
            Key::UpdateErrorReplace
        );
        assert_eq!(
            failure_message_key(UpdateFailure::Broken.code() as u32),
            Key::UpdateErrorBroken
        );
        assert_eq!(
            failure_message_key(UpdateFailure::NotInstalled.code() as u32),
            Key::UpdateErrorOther
        );
        assert_eq!(failure_message_key(99), Key::UpdateErrorOther);
    }

    #[test]
    fn outcome_guard_publishes_only_on_drop_and_on_panic() {
        let slot = OutcomeSlot::new();
        {
            let mut guard = OutcomeGuard::new(|outcome| slot.set(outcome));
            // Nothing published while the work is still running.
            assert_eq!(slot.take(), None);
            guard.set(UiOutcome::NotFailed);
            assert_eq!(slot.take(), None);
        }
        assert_eq!(slot.take(), Some(UiOutcome::NotFailed));
        assert_eq!(slot.take(), None);

        {
            let mut guard = OutcomeGuard::new(|outcome| slot.set(outcome));
            guard.set(UiOutcome::Installed);
            assert_eq!(slot.take(), None);
        }
        assert_eq!(slot.take(), Some(UiOutcome::Installed));

        {
            let mut guard = OutcomeGuard::new(|outcome| slot.set(outcome));
            guard.set(UiOutcome::Failed);
            assert_eq!(slot.take(), None);
        }
        assert_eq!(slot.take(), Some(UiOutcome::Failed));

        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = OutcomeGuard::new(|outcome| slot.set(outcome));
            panic!("simulated worker panic");
        }));
        assert!(panicked.is_err());
        assert_eq!(slot.take(), Some(UiOutcome::Failed));
    }

    #[test]
    fn launch_failure_uses_install_launch_failed_message() {
        let err = io::Error::from_raw_os_error(ERROR_ACCESS_DENIED as i32);
        let msg = launch_failure_message(Language::English, &err);
        assert!(
            msg.contains("couldn't be launched"),
            "unexpected launch failure message: {msg}"
        );
        assert!(!relaunch_in_tray(0));
    }
}
