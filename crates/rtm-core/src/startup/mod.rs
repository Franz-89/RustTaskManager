//! Everything that starts automatically at logon, in one list, with an enable/disable
//! that deletes nothing and is compatible with Windows Task Manager.
//!
//! Sources (see [`StartupSource`]): `Run`/`RunOnce` registry keys, the Startup folders,
//! packaged (Store) apps' startup tasks, scheduled tasks with a logon or boot trigger, and
//! auto-start services that are not Microsoft's.
//!
//! [`list_startup`] never fails as a whole: a source that cannot be read is skipped and
//! reported by [`list_startup_report`].
//!
//! Enabling and disabling:
//!
//! - Run keys and Startup folders: the `StartupApproved` binary value (see `approved.rs`), the
//!   same one Task Manager writes. `RunOnce` entries cannot be toggled.
//! - Packaged apps: the `State` DWORD under
//!   `HKCU\Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\SystemAppData\<PFN>\<TaskId>`
//!   (0 disabled, 1 disabled by user, 2 enabled, 3 disabled by policy, 4 enabled by policy;
//!   `LastDisabledTime` is a `REG_QWORD` of Unix seconds). Reading was verified on a real
//!   machine; writing follows what Settings does and is **not** verified live.
//! - Scheduled tasks: `IRegisteredTask::put_Enabled`.
//! - Services: not toggled here; [`StartupError::Unsupported`] tells the UI to use the
//!   Services tab.

mod approved;
mod cmdline;
mod com;
mod meta;
mod packaged;
mod reg;
mod run;
mod services;
mod tasks;

pub use reg::Hive;

use std::{
    fmt,
    path::PathBuf,
    sync::Arc,
    time::{Instant, SystemTime},
};

/// Where a startup entry comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartupSource {
    /// A value of a `Run` or `RunOnce` registry key.
    RunKey {
        /// Hive of the key.
        hive: Hive,
        /// `true` for the 32-bit view (`WOW6432Node`) of HKLM.
        wow64: bool,
        /// `true` for `RunOnce`, which cannot be toggled.
        once: bool,
        /// Name of the value.
        value_name: Arc<str>,
    },
    /// A file in a Startup folder.
    StartupFolder {
        /// `true` for the all-users folder, `false` for the per-user one.
        common: bool,
        /// Full path of the file or shortcut.
        file: PathBuf,
    },
    /// A packaged (Store) app's startup task.
    PackagedApp {
        /// Package family name, e.g. `SpotifyAB.SpotifyMusic_zpdnekdrzrea0`.
        package_family_name: Arc<str>,
        /// `TaskId` of the `windows.startupTask` extension.
        task_id: Arc<str>,
    },
    /// A scheduled task with a logon (or boot) trigger.
    ScheduledTask {
        /// Full task path, e.g. `\Vendor\Updater`.
        path: Arc<str>,
        /// `true` when the trigger is "at system startup" rather than "at logon".
        boot: bool,
    },
    /// An auto-start Win32 service that is not Microsoft's (filtered by the `CompanyName`
    /// of its binary's version resource, not by signature, which would be too slow).
    Service {
        /// Service key name.
        name: Arc<str>,
    },
}

impl StartupSource {
    /// Short stable label of the source kind, for UI grouping and statistics.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::RunKey { once: true, .. } => "RunOnce",
            Self::RunKey { .. } => "Run",
            Self::StartupFolder { .. } => "Startup folder",
            Self::PackagedApp { .. } => "Packaged app",
            Self::ScheduledTask { .. } => "Scheduled task",
            Self::Service { .. } => "Service",
        }
    }

    /// Stable identifier derived from the source (case-insensitive parts are lowercased).
    pub fn id(&self) -> String {
        match self {
            Self::RunKey {
                hive,
                wow64,
                once,
                value_name,
            } => format!(
                "run|{}|{}|{}|{}",
                if *hive == Hive::CurrentUser {
                    "hkcu"
                } else {
                    "hklm"
                },
                if *wow64 { "32" } else { "64" },
                if *once { "once" } else { "run" },
                value_name.to_lowercase()
            ),
            Self::StartupFolder { common, file } => format!(
                "folder|{}|{}",
                if *common { "common" } else { "user" },
                file.file_name()
                    .map(|n| n.to_string_lossy().to_lowercase())
                    .unwrap_or_default()
            ),
            Self::PackagedApp {
                package_family_name,
                task_id,
            } => format!(
                "pkg|{}|{}",
                package_family_name.to_lowercase(),
                task_id.to_lowercase()
            ),
            Self::ScheduledTask { path, .. } => format!("task|{}", path.to_lowercase()),
            Self::Service { name } => format!("svc|{}", name.to_lowercase()),
        }
    }
}

/// Whether an entry runs at the next logon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartupState {
    /// Will start.
    Enabled,
    /// Turned off by the user or an installer; nothing was deleted.
    Disabled {
        /// When it was disabled, when known.
        since: Option<SystemTime>,
    },
    /// Disabled (or forced) by policy, or in a place this module cannot change.
    DisabledByPolicy,
}

/// One automatically started program.
#[derive(Clone, Debug)]
pub struct StartupEntry {
    /// Stable across refreshes (derived from [`StartupSource::id`]).
    pub id: Arc<str>,
    /// Display name: file description, package display name, task name or service display
    /// name; falls back to the value name.
    pub name: Arc<str>,
    /// Raw command line as stored.
    pub command: Arc<str>,
    /// Resolved executable (environment variables expanded, quotes parsed, shortcuts
    /// followed, `rundll32` resolved to the DLL).
    pub image: Option<PathBuf>,
    /// `CompanyName` of the image, or the package's publisher display name.
    pub publisher: Option<Arc<str>>,
    /// Where it comes from.
    pub source: StartupSource,
    /// Current state.
    pub state: StartupState,
    /// Whether changing the state needs elevation (a hint; the OS has the last word).
    pub needs_admin: bool,
}

/// Why a state change failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartupError {
    /// Administrator rights are needed ("restart as administrator").
    AccessDenied,
    /// The entry or its key no longer exists.
    NotFound,
    /// This kind of entry cannot be toggled here; the text says where to do it.
    Unsupported(&'static str),
    /// The entry was replaced or edited after the list was read; refresh and choose again.
    Changed,
    /// Another failure.
    Os {
        /// Win32 error or `HRESULT` code.
        code: u32,
        /// What was being done.
        context: &'static str,
    },
}

impl StartupError {
    pub(crate) fn from_win32(code: u32) -> Self {
        match code {
            5 => Self::AccessDenied,
            2 | 3 => Self::NotFound,
            code => Self::Os {
                code,
                context: "registry",
            },
        }
    }
}

impl fmt::Display for StartupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AccessDenied => f.write_str("access denied (administrator rights needed)"),
            Self::NotFound => f.write_str("entry not found"),
            Self::Unsupported(why) => f.write_str(why),
            Self::Changed => f.write_str(
                "the entry changed since the list was read; refresh the list and try again",
            ),
            Self::Os { code, context } => write!(f, "{context} failed (0x{code:08x})"),
        }
    }
}

impl std::error::Error for StartupError {}

/// A source that could not be read completely.
#[derive(Clone, Debug)]
pub struct SourceFailure {
    /// Which source, e.g. `"Scheduled task"`.
    pub source: &'static str,
    /// What went wrong.
    pub message: String,
}

/// Result of [`list_startup_report`].
#[derive(Clone, Debug, Default)]
pub struct StartupListing {
    /// All entries, sorted by name.
    pub entries: Vec<StartupEntry>,
    /// Sources that failed (entries already read from them are still in `entries`).
    pub failures: Vec<SourceFailure>,
    /// Time taken.
    pub elapsed: std::time::Duration,
}

/// Lists every startup entry. Sources that fail are skipped; use [`list_startup_report`] to
/// see which.
pub fn list_startup() -> Vec<StartupEntry> {
    list_startup_report().entries
}

/// Like [`list_startup`], also reporting the sources that failed and the time taken.
///
/// The scheduled-task and service scans run in parallel with the registry and folder scans.
pub fn list_startup_report() -> StartupListing {
    let start = Instant::now();
    let mut entries = Vec::new();
    let mut failures = Vec::new();
    std::thread::scope(|scope| {
        let tasks = scope.spawn(tasks::list);
        let services = scope.spawn(services::list);
        let packaged = scope.spawn(packaged::list);
        let mut local = run::list();
        for joined in [tasks.join(), services.join(), packaged.join()] {
            match joined {
                Ok(part) => local.merge(part),
                Err(_) => local.failures.push(SourceFailure {
                    source: "startup",
                    message: "a scan thread panicked".into(),
                }),
            }
        }
        entries = local.entries;
        failures = local.failures;
    });
    entries.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
    StartupListing {
        entries,
        failures,
        elapsed: start.elapsed(),
    }
}

/// Partial result of one source.
#[derive(Default)]
pub(crate) struct Part {
    pub(crate) entries: Vec<StartupEntry>,
    pub(crate) failures: Vec<SourceFailure>,
}

impl Part {
    fn merge(&mut self, other: Self) {
        self.entries.extend(other.entries);
        self.failures.extend(other.failures);
    }
}

/// Enables or disables `entry` without deleting anything.
///
/// Needs elevation for machine-wide entries and most scheduled tasks
/// ([`StartupError::AccessDenied`]); services are not handled here
/// ([`StartupError::Unsupported`]).
pub fn set_enabled(entry: &StartupEntry, enabled: bool) -> Result<(), StartupError> {
    // The toggle writes by name, so first make sure the name still stands for what the
    // user saw: an installer may have replaced the value, shortcut or task meanwhile. A
    // small window remains between this check and the write.
    match &entry.source {
        StartupSource::RunKey {
            once: false,
            hive,
            wow64,
            value_name,
        } => revalidate(
            &entry.command,
            run::current_run_command(*hive, *wow64, value_name)?.as_deref(),
        )?,
        StartupSource::StartupFolder { file, .. } => {
            let _com = com::ComGuard::new();
            revalidate(&entry.command, run::current_folder_command(file).as_deref())?;
        }
        _ => {}
    }
    match &entry.source {
        StartupSource::RunKey { once: true, .. } => Err(StartupError::Unsupported(
            "RunOnce entries cannot be disabled; they run once and are removed by Windows",
        )),
        StartupSource::RunKey {
            hive,
            wow64,
            value_name,
            ..
        } => approved::write(
            *hive,
            if *wow64 {
                approved::ApprovedKind::Run32
            } else {
                approved::ApprovedKind::Run
            },
            value_name,
            enabled,
        ),
        StartupSource::StartupFolder { common, file } => {
            let name = file
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .ok_or(StartupError::NotFound)?;
            approved::write(
                if *common {
                    Hive::LocalMachine
                } else {
                    Hive::CurrentUser
                },
                approved::ApprovedKind::StartupFolder,
                &name,
                enabled,
            )
        }
        StartupSource::PackagedApp {
            package_family_name,
            task_id,
        } => packaged::set_enabled(package_family_name, task_id, enabled),
        StartupSource::ScheduledTask { path, .. } => {
            tasks::set_enabled(path, enabled, &entry.command)
        }
        StartupSource::Service { .. } => Err(StartupError::Unsupported(
            "services are managed in the Services tab",
        )),
    }
}

/// Compares the command the user saw with the one stored now; a missing or different one
/// means the entry was replaced.
fn revalidate(expected: &str, current: Option<&str>) -> Result<(), StartupError> {
    if current == Some(expected) {
        Ok(())
    } else {
        Err(StartupError::Changed)
    }
}

pub(crate) fn make_id(source: &StartupSource) -> Arc<str> {
    Arc::from(source.id())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_key(name: &str) -> StartupSource {
        StartupSource::RunKey {
            hive: Hive::CurrentUser,
            wow64: false,
            once: false,
            value_name: Arc::from(name),
        }
    }

    #[test]
    fn a_replaced_or_missing_command_fails_revalidation() {
        assert_eq!(revalidate(r"C:.exe -x", Some(r"C:.exe -x")), Ok(()));
        assert_eq!(
            revalidate(r"C:.exe -x", Some(r"C:.exe")),
            Err(StartupError::Changed)
        );
        assert_eq!(
            revalidate(r"C:.exe", Some(r"c:.exe")),
            Err(StartupError::Changed)
        );
        assert_eq!(revalidate(r"C:.exe", None), Err(StartupError::Changed));
    }

    #[test]
    fn ids_are_stable_and_case_insensitive() {
        assert_eq!(
            run_key("Docker Desktop").id(),
            run_key("docker desktop").id()
        );
        assert_ne!(run_key("a").id(), run_key("b").id());
        let machine = StartupSource::RunKey {
            hive: Hive::LocalMachine,
            wow64: true,
            once: false,
            value_name: Arc::from("a"),
        };
        assert_ne!(machine.id(), run_key("a").id());
        assert_eq!(run_key("a").id(), run_key("a").id());
    }

    #[test]
    fn ids_differ_between_source_kinds() {
        let folder = StartupSource::StartupFolder {
            common: false,
            file: PathBuf::from(r"C:\x\App.lnk"),
        };
        let svc = StartupSource::Service {
            name: Arc::from("App.lnk"),
        };
        let task = StartupSource::ScheduledTask {
            path: Arc::from(r"\App.lnk"),
            boot: false,
        };
        let ids = [folder.id(), svc.id(), task.id(), run_key("App.lnk").id()];
        for (i, a) in ids.iter().enumerate() {
            for b in &ids[i + 1..] {
                assert_ne!(a, b);
            }
        }
    }

    #[test]
    fn run_once_and_services_are_not_toggleable() {
        let entry = |source: StartupSource| StartupEntry {
            id: make_id(&source),
            name: Arc::from("x"),
            command: Arc::from("x"),
            image: None,
            publisher: None,
            source,
            state: StartupState::Enabled,
            needs_admin: false,
        };
        let once = entry(StartupSource::RunKey {
            hive: Hive::CurrentUser,
            wow64: false,
            once: true,
            value_name: Arc::from("x"),
        });
        assert!(matches!(
            set_enabled(&once, false),
            Err(StartupError::Unsupported(_))
        ));
        let svc = entry(StartupSource::Service {
            name: Arc::from("x"),
        });
        assert!(matches!(
            set_enabled(&svc, false),
            Err(StartupError::Unsupported(_))
        ));
    }

    /// Creates `HKCU\...\Run\RtmTestEntry`, toggles it through StartupApproved, verifies the
    /// bytes and removes everything it created.
    #[test]
    #[ignore = "writes HKCU (self-created test values only)"]
    fn live_run_key_toggle() {
        use reg::{Access, Key};
        use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ};
        const NAME: &str = "RtmTestEntry";
        const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
        const APPROVED: &str =
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
        let cleanup = || {
            if let Ok(k) = Key::open(HKEY_CURRENT_USER, RUN, Access::WRITE) {
                let _ = k.delete_value(NAME);
            }
            if let Ok(k) = Key::open(HKEY_CURRENT_USER, APPROVED, Access::WRITE) {
                let _ = k.delete_value(NAME);
            }
        };
        cleanup();
        struct Guard<F: Fn()>(F);
        impl<F: Fn()> Drop for Guard<F> {
            fn drop(&mut self) {
                (self.0)();
            }
        }
        let _guard = Guard(cleanup);

        let cmd = r#""C:\Nonexistent\RtmTestEntry.exe" --test"#;
        let wide: Vec<u8> = cmd
            .encode_utf16()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect();
        let run = Key::create(HKEY_CURRENT_USER, RUN).expect("open Run");
        run.set(NAME, REG_SZ, &wide).expect("write test value");
        drop(run);

        let find = || {
            list_startup()
                .into_iter()
                .find(|e| matches!(&e.source, StartupSource::RunKey { value_name, once: false, hive: Hive::CurrentUser, .. } if &**value_name == NAME))
        };
        let entry = find().expect("test entry listed");
        assert_eq!(entry.state, StartupState::Enabled);
        assert_eq!(entry.command.as_ref(), cmd);
        assert_eq!(
            entry.image.as_deref(),
            Some(std::path::Path::new(r"C:\Nonexistent\RtmTestEntry.exe"))
        );
        assert!(!entry.needs_admin);

        set_enabled(&entry, false).expect("disable");
        let bytes = Key::open(HKEY_CURRENT_USER, APPROVED, Access::READ)
            .unwrap()
            .value(NAME)
            .unwrap()
            .data;
        assert_eq!(bytes.len(), 12);
        assert_eq!(bytes[0] & 1, 1);
        assert_ne!(&bytes[4..], &[0u8; 8]);
        assert!(matches!(
            find().unwrap().state,
            StartupState::Disabled { since: Some(_) }
        ));

        set_enabled(&entry, true).expect("enable");
        let bytes = Key::open(HKEY_CURRENT_USER, APPROVED, Access::READ)
            .unwrap()
            .value(NAME)
            .unwrap()
            .data;
        assert_eq!(bytes, vec![2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(find().unwrap().state, StartupState::Enabled);
    }

    /// Read-only: lists the real entries and prints counts per source and the timing.
    #[test]
    #[ignore = "reads the real machine; run with --nocapture"]
    fn live_list_report() {
        let listing = list_startup_report();
        let mut counts = std::collections::BTreeMap::new();
        for e in &listing.entries {
            *counts.entry(e.source.kind()).or_insert(0usize) += 1;
        }
        println!("elapsed: {:?}", listing.elapsed);
        println!("counts: {counts:?}");
        println!("failures: {:?}", listing.failures);
        for e in &listing.entries {
            println!(
                "{:<14} {:<34} {:<26} {:?} | {} | {:?}",
                e.source.kind(),
                e.name,
                e.publisher.as_deref().unwrap_or("-"),
                e.state,
                e.command,
                e.image
            );
        }
        let second = list_startup_report();
        println!("second run: {:?}", second.elapsed);
        let ids = |l: &StartupListing| {
            let mut v: Vec<_> = l.entries.iter().map(|e| e.id.clone()).collect();
            v.sort();
            v
        };
        assert_eq!(ids(&listing), ids(&second), "ids must be stable");
        let unique: std::collections::HashSet<_> = ids(&listing).into_iter().collect();
        assert_eq!(unique.len(), listing.entries.len(), "ids must be unique");
    }
}
