//! Elevated self-update helper (`--update-elevated <version>`).

use super::install;
use rtm_core::update::{self, Release, UpdateError};
use std::{
    env, fmt, fs, io,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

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
}

impl UpdateFailure {
    /// Numeric exit code for this failure.
    pub const fn code(self) -> i32 {
        self as i32
    }

    /// Maps a helper exit code back to an [`UpdateFailure`], if recognized.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "used by the UI caller in task 4")
    )]
    pub const fn from_code(code: u32) -> Option<Self> {
        match code {
            20 => Some(Self::NotInstalled),
            21 => Some(Self::Network),
            22 => Some(Self::NoAsset),
            23 => Some(Self::Digest),
            24 => Some(Self::VersionChanged),
            25 => Some(Self::Replace),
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

fn map_fetch_error(err: &UpdateError) -> UpdateFailure {
    match err {
        UpdateError::NoAsset => UpdateFailure::NoAsset,
        UpdateError::DigestMismatch => UpdateFailure::Digest,
        UpdateError::VersionChanged(_) => UpdateFailure::VersionChanged,
        UpdateError::NotAvailable
        | UpdateError::Status(_)
        | UpdateError::Network(_)
        | UpdateError::BadResponse(_) => UpdateFailure::Network,
    }
}

fn map_download_error(err: &UpdateError) -> UpdateFailure {
    match err {
        UpdateError::NoAsset => UpdateFailure::NoAsset,
        UpdateError::DigestMismatch => UpdateFailure::Digest,
        UpdateError::BadResponse(reason) if reason.contains("not a Windows executable") => {
            UpdateFailure::Digest
        }
        UpdateError::VersionChanged(_) => UpdateFailure::VersionChanged,
        UpdateError::NotAvailable
        | UpdateError::Status(_)
        | UpdateError::Network(_)
        | UpdateError::BadResponse(_) => UpdateFailure::Network,
    }
}

fn pick_old_path(dir: &Path) -> PathBuf {
    let default_old = dir.join("rtm.exe.old");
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
        let candidate = dir.join(format!("rtm.exe.old-{}", base_secs + offset));
        match fs::remove_file(&candidate) {
            Ok(()) => return candidate,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return candidate,
            Err(_) => continue,
        }
    }
    dir.join(format!("rtm.exe.old-{base_secs}-{}", std::process::id()))
}

fn swap_with(
    dir: &Path,
    new_exe: &[u8],
    rename: impl Fn(&Path, &Path) -> io::Result<()>,
) -> io::Result<Option<PathBuf>> {
    let staging_dir = dir.join("update");
    fs::create_dir_all(&staging_dir)?;

    let staged = staging_dir.join("rtm.exe.new");
    if let Err(err) = fs::write(&staged, new_exe) {
        let _ = fs::remove_file(&staged);
        let _ = fs::remove_dir(&staging_dir);
        return Err(err);
    }

    let current = dir.join(install::EXE_NAME);
    let mut old_moved = None;
    if current.exists() {
        let old_target = pick_old_path(dir);
        if let Err(err) = rename(&current, &old_target) {
            let _ = fs::remove_file(&staged);
            let _ = fs::remove_dir(&staging_dir);
            return Err(err);
        }
        old_moved = Some(old_target);
    }

    if let Err(err) = rename(&staged, &current) {
        // Restore the previous executable if putting the new one in place failed.
        if let Some(old_path) = &old_moved
            && let Err(restore_err) = rename(old_path, &current)
        {
            eprintln!(
                "self-update: failed to restore {} from {} after replace error ({err}): {restore_err}",
                current.display(),
                old_path.display()
            );
            return Err(io::Error::new(
                err.kind(),
                format!("replace failed ({err}); restore failed ({restore_err})"),
            ));
        }
        let _ = fs::remove_file(&staged);
        let _ = fs::remove_dir(&staging_dir);
        return Err(err);
    }

    let _ = fs::remove_dir_all(&staging_dir);
    Ok(old_moved)
}

/// Replaces `dir\rtm.exe` with `new_exe` via `dir\update\rtm.exe.new`, keeping the
/// previous executable as `dir\rtm.exe.old` (or `rtm.exe.old-<unix_secs>`).
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "public module API tested directly; run_update_elevated uses swap_with to get the .old path"
    )
)]
pub fn swap_exe(dir: &Path, new_exe: &[u8]) -> io::Result<()> {
    swap_with(dir, new_exe, |from, to| fs::rename(from, to)).map(|_| ())
}

/// Runs the elevated self-update helper for `version`. Returns `0` on success or an
/// [`UpdateFailure`] exit code.
pub fn run_update_elevated(version: &str) -> i32 {
    install::leave_current_dir();

    log_step("checking installed executable");
    let Some(dir) = install::install_dir() else {
        return fail(UpdateFailure::NotInstalled, "install directory not found");
    };
    let installed = install::installed_exe();
    let Ok(current) = env::current_exe() else {
        return fail(UpdateFailure::NotInstalled, "cannot resolve current exe");
    };
    if !install::is_running_installed(&current, installed.as_deref()) {
        return fail(
            UpdateFailure::NotInstalled,
            format!("{} is not the installed executable", current.display()),
        );
    }

    log_step("fetching latest release");
    let release = match update::fetch_latest(install::CURRENT_VERSION) {
        Ok(release) => release,
        Err(err) => return fail(map_fetch_error(&err), err),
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
        Err(err) => return fail(map_download_error(&err), err),
    };
    let bytes = match update::download_exe(asset, install::CURRENT_VERSION) {
        Ok(bytes) => bytes,
        Err(err) => return fail(map_download_error(&err), err),
    };

    log_step("swapping executable");
    let old_path = match swap_with(&dir, &bytes, |from, to| fs::rename(from, to)) {
        Ok(old_path) => old_path,
        Err(err) => return fail(UpdateFailure::Replace, err),
    };

    log_step("scheduling old executable deletion at reboot");
    if let Some(old_path) = old_path {
        install::schedule_delete_at_reboot(&old_path);
    }
    log_step("update complete");
    0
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
        assert_eq!(fs::read(dir.join("rtm.exe.old")).unwrap(), b"MZold");
        assert!(!dir.join("update").exists());
    }

    #[test]
    fn swap_survives_a_stale_old_exe() {
        let temp = TempDir::new("stale_old");
        let dir = temp.path();
        fs::write(dir.join("rtm.exe"), b"MZcurrent").unwrap();
        let stale_old = dir.join("rtm.exe.old");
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
                    .and_then(|name| name.strip_prefix("rtm.exe.old-"))
                    .is_some_and(|suffix| !suffix.is_empty() && suffix.parse::<u64>().is_ok())
            })
            .expect("expected rtm.exe.old-<unix_secs>");
        assert_eq!(fs::read(numbered_old.path()).unwrap(), b"MZcurrent");
        assert!(!dir.join("update").exists());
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

        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read(&current).unwrap(), b"MZoriginal");
        assert!(!dir.join("rtm.exe.old").exists());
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

        let msg = err.to_string();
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
        assert!(dir.join("rtm.exe.old").exists());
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
        ];
        for failure in all {
            assert_eq!(
                UpdateFailure::from_code(failure.code() as u32),
                Some(failure)
            );
        }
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
            map_fetch_error(&UpdateError::NotAvailable),
            UpdateFailure::Network
        );
        assert_eq!(
            map_fetch_error(&UpdateError::Status(500)),
            UpdateFailure::Network
        );
        assert_eq!(
            map_fetch_error(&UpdateError::BadResponse("bad json".into())),
            UpdateFailure::Network
        );
        assert_eq!(
            map_download_error(&UpdateError::NoAsset),
            UpdateFailure::NoAsset
        );
        assert_eq!(
            map_download_error(&UpdateError::DigestMismatch),
            UpdateFailure::Digest
        );
        assert_eq!(
            map_download_error(&UpdateError::BadResponse(
                "downloaded asset is not a Windows executable".into()
            )),
            UpdateFailure::Digest
        );
        assert_eq!(
            map_download_error(&UpdateError::Status(404)),
            UpdateFailure::Network
        );
    }
}
