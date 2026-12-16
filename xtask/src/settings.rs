//! Isolated settings for `cargo xtask bench` and `stress`: rtm.exe reads its saved settings
//! (for example the last open tab) from `%APPDATA%`, which changes memory by several MB. By
//! default the measured exe gets a fresh, temporary `%APPDATA%`.

use std::{
    env,
    ffi::OsString,
    fs, io,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Processes,
    Performance,
    Diagnosis,
}

impl Tab {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "processes" => Some(Self::Processes),
            "performance" => Some(Self::Performance),
            "diagnosis" => Some(Self::Diagnosis),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Processes => "processes",
            Self::Performance => "performance",
            Self::Diagnosis => "diagnosis",
        }
    }
}

/// Which settings the measured executable starts with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsMode {
    /// A fresh temporary `%APPDATA%`, optionally with the given tab.
    Isolated(Option<Tab>),
    /// The user's real `%APPDATA%`.
    Real,
}

impl Default for SettingsMode {
    fn default() -> Self {
        Self::Isolated(None)
    }
}

impl SettingsMode {
    /// Collects `--tab` / `--real-settings`; returns whether the flag was one of them.
    pub fn apply_flag(
        &mut self,
        flag: &str,
        value: impl FnOnce() -> Result<OsString, String>,
        real_seen: &mut bool,
        tab_seen: &mut bool,
    ) -> Result<bool, String> {
        match flag {
            "--real-settings" => {
                if *tab_seen {
                    return Err("--tab cannot be combined with --real-settings".into());
                }
                *real_seen = true;
                *self = Self::Real;
            }
            "--tab" => {
                if *real_seen {
                    return Err("--tab cannot be combined with --real-settings".into());
                }
                let value = value()?;
                let tab = value
                    .to_str()
                    .and_then(Tab::parse)
                    .ok_or("--tab requires processes, performance or diagnosis")?;
                *tab_seen = true;
                *self = Self::Isolated(Some(tab));
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// One-line description for the report header.
    pub fn describe(self) -> String {
        match self {
            Self::Real => "real user settings (%APPDATA%)".into(),
            Self::Isolated(None) => "fresh temporary settings (defaults)".into(),
            Self::Isolated(Some(tab)) => {
                format!("fresh temporary settings (tab={})", tab.name())
            }
        }
    }
}

pub fn settings_ini(tab: Option<Tab>) -> String {
    tab.map_or_else(String::new, |tab| format!("[view]\ntab={}\n", tab.name()))
}

/// Points `APPDATA` of this process (inherited by the launched exe) at a temporary directory,
/// and restores it and deletes the directory on drop.
pub struct IsolatedSettings {
    directory: PathBuf,
    previous: Option<OsString>,
    previous_scope: Option<OsString>,
}

impl IsolatedSettings {
    /// Returns `None` for [`SettingsMode::Real`].
    pub fn create(mode: SettingsMode) -> io::Result<Option<Self>> {
        let SettingsMode::Isolated(tab) = mode else {
            return Ok(None);
        };
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let directory = env::temp_dir().join(format!("rtm-bench-{}-{nanos}", std::process::id()));
        let app = directory.join("RustTaskManager");
        fs::create_dir_all(&app)?;
        if tab.is_some()
            && let Err(error) = fs::write(app.join("settings.ini"), settings_ini(tab))
        {
            let _ = fs::remove_dir_all(&directory);
            return Err(error);
        }
        let previous = env::var_os("APPDATA");
        let previous_scope = env::var_os("RTM_INSTANCE_SCOPE");
        // SAFETY: xtask is still single-threaded when the benchmark starts: no other thread
        // reads or writes the environment.
        unsafe {
            env::set_var("APPDATA", &directory);
            env::set_var("RTM_INSTANCE_SCOPE", format!("bench-{nanos}"));
        }
        Ok(Some(Self {
            directory,
            previous,
            previous_scope,
        }))
    }
}

impl Drop for IsolatedSettings {
    fn drop(&mut self) {
        // SAFETY: same single-threaded argument as in `create`; stress load threads are joined.
        unsafe {
            match &self.previous {
                Some(value) => env::set_var("APPDATA", value),
                None => env::remove_var("APPDATA"),
            }
            match &self.previous_scope {
                Some(value) => env::set_var("RTM_INSTANCE_SCOPE", value),
                None => env::remove_var("RTM_INSTANCE_SCOPE"),
            }
        }
        let _ = fs::remove_dir_all(&self.directory);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flag(mode: &mut SettingsMode, name: &str, value: Option<&str>) -> Result<bool, String> {
        let (mut real, mut tab) = (false, false);
        mode.apply_flag(
            name,
            || {
                value
                    .map(OsString::from)
                    .ok_or_else(|| "missing".to_string())
            },
            &mut real,
            &mut tab,
        )
    }

    #[test]
    fn parses_tabs() {
        assert_eq!(Tab::parse("performance"), Some(Tab::Performance));
        assert_eq!(Tab::parse("Performance"), None);
        assert_eq!(Tab::Diagnosis.name(), "diagnosis");
    }

    #[test]
    fn tab_flag_sets_isolated_tab() {
        let mut mode = SettingsMode::default();
        assert_eq!(flag(&mut mode, "--tab", Some("diagnosis")), Ok(true));
        assert_eq!(mode, SettingsMode::Isolated(Some(Tab::Diagnosis)));
        assert!(flag(&mut mode, "--tab", Some("bogus")).is_err());
        assert_eq!(flag(&mut mode, "--runs", None), Ok(false));
    }

    #[test]
    fn real_settings_conflicts_with_tab() {
        let mut mode = SettingsMode::default();
        let (mut real, mut tab) = (false, false);
        let ok = |_: ()| Ok(OsString::from("processes"));
        assert_eq!(
            mode.apply_flag("--real-settings", || ok(()), &mut real, &mut tab),
            Ok(true)
        );
        assert_eq!(mode, SettingsMode::Real);
        assert!(
            mode.apply_flag("--tab", || ok(()), &mut real, &mut tab)
                .is_err()
        );
    }

    #[test]
    fn writes_ini_and_describes() {
        assert_eq!(settings_ini(None), "");
        assert_eq!(
            settings_ini(Some(Tab::Performance)),
            "[view]\ntab=performance\n"
        );
        assert!(SettingsMode::Real.describe().contains("real"));
        assert!(
            SettingsMode::Isolated(Some(Tab::Processes))
                .describe()
                .contains("tab=processes")
        );
    }
}
