use crate::{
    commands::{Refresh, Tab},
    metrics,
    theme::ThemePreference,
    view_model::{
        AUTO_NAME_WIDTH, Column, ColumnSetting, Mode, Sort, default_columns, normalize_width,
    },
};
use std::{env, fmt::Write as _, fs, io, path::PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub maximized: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub placement: Option<Placement>,
    pub tab: Tab,
    pub theme: ThemePreference,
    pub mode: Mode,
    pub sort: Sort,
    pub columns: Vec<ColumnSetting>,
    pub refresh: Refresh,
    pub skip_end_task_confirmation: bool,
    pub always_on_top: bool,
    pub compact_mode: bool,
    pub minimize_to_tray: bool,
    /// Keep sampling (every 5 s) while the window is hidden, so the history has no hole.
    pub record_in_background: bool,
    /// Services tab: hide the services of Windows.
    pub services_non_microsoft: bool,
    /// Process CPU as 100% = one logical core instead of the share of the whole machine.
    pub cpu_per_core: bool,
    /// Height of the process details pane in DIPs; 0 is the default height.
    pub details_height: u16,
    /// Opt-in: look for a newer release on GitHub at most once a day.
    pub check_updates: bool,
    /// Unix time of the last update check (0 = never).
    pub last_update_check: u64,
    /// Version already announced with a tray balloon notification (empty = none).
    pub update_notified: String,
    /// The version for which "Not now" hid the install card.
    pub install_prompt_dismissed: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            placement: None,
            tab: Tab::default(),
            theme: ThemePreference::default(),
            mode: Mode::default(),
            sort: Sort::default(),
            columns: default_columns(),
            refresh: Refresh::default(),
            skip_end_task_confirmation: false,
            always_on_top: false,
            compact_mode: false,
            minimize_to_tray: false,
            record_in_background: false,
            services_non_microsoft: false,
            cpu_per_core: false,
            details_height: 0,
            check_updates: true,
            last_update_check: 0,
            update_notified: String::new(),
            install_prompt_dismissed: None,
        }
    }
}

impl Settings {
    pub fn load() -> Self {
        settings_path()
            .and_then(|path| fs::read_to_string(path).ok())
            .map_or_else(Self::default, |text| Self::parse(&text))
    }

    pub fn save(&self) -> io::Result<()> {
        let Some(path) = settings_path() else {
            return Ok(());
        };
        if let Some(directory) = path.parent() {
            fs::create_dir_all(directory)?;
        }
        let temp = path.with_extension(format!("{}.tmp", std::process::id()));
        fs::write(&temp, self.serialize())?;
        if let Err(error) = fs::rename(&temp, &path) {
            let _ = fs::remove_file(temp);
            return Err(error);
        }
        Ok(())
    }

    pub fn parse(text: &str) -> Self {
        let mut settings = Self::default();
        let mut section = "";
        let mut placement = [None; 4];
        let mut maximized = false;
        let mut columns = Vec::new();
        for line in text.trim_start_matches('\u{feff}').lines().map(str::trim) {
            if line.starts_with([';', '#']) {
                continue;
            }
            if let Some(header) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                section = header;
                continue;
            }
            let Some((key, value)) = line.split_once('=').map(|(k, v)| (k.trim(), v.trim())) else {
                continue;
            };
            match (section, key) {
                ("window", "x") => set_number(&mut placement[0], value),
                ("window", "y") => set_number(&mut placement[1], value),
                ("window", "width") => set_number(&mut placement[2], value),
                ("window", "height") => set_number(&mut placement[3], value),
                ("window", "maximized") => set_bool(&mut maximized, value),
                ("view", "tab") => match value {
                    "processes" => settings.tab = Tab::Processes,
                    "performance" => settings.tab = Tab::Performance,
                    "diagnosis" => settings.tab = Tab::Diagnosis,
                    "startup" => settings.tab = Tab::Startup,
                    "services" => settings.tab = Tab::Services,
                    _ => {}
                },
                ("view", "theme") => {
                    settings.theme = ThemePreference::from_id(value).unwrap_or_default();
                }
                ("view", "mode") => {
                    if let Some(mode) = Mode::ALL.into_iter().find(|mode| mode.id() == value) {
                        settings.mode = mode;
                    }
                }
                ("view", "sort") => {
                    if let Some(column) = Column::from_id(value) {
                        settings.sort.column = column;
                    }
                }
                ("view", "descending") => set_bool(&mut settings.sort.descending, value),
                ("view", "cpu_per_core") => set_bool(&mut settings.cpu_per_core, value),
                ("view", "details_height") => {
                    if let Ok(height) = value.parse::<u16>() {
                        settings.details_height = height.min(2000);
                    }
                }
                ("view", "refresh_ms") => {
                    if let Some(refresh) = value.parse().ok().and_then(Refresh::from_millis) {
                        settings.refresh = refresh;
                    }
                }
                ("actions", "skip_end_task_confirmation") => {
                    set_bool(&mut settings.skip_end_task_confirmation, value);
                }
                ("integration", "always_on_top") => set_bool(&mut settings.always_on_top, value),
                ("integration", "compact_mode") => set_bool(&mut settings.compact_mode, value),
                ("integration", "minimize_to_tray") => {
                    set_bool(&mut settings.minimize_to_tray, value);
                }
                ("integration", "install_dismissed") => {
                    settings.install_prompt_dismissed = parse_version(value);
                }
                ("history", "record_in_background") => {
                    set_bool(&mut settings.record_in_background, value);
                }
                ("updates", "check") => set_bool(&mut settings.check_updates, value),
                ("updates", "last_check") => {
                    if let Ok(time) = value.parse() {
                        settings.last_update_check = time;
                    }
                }
                ("updates", "notified") => {
                    settings.update_notified = parse_version(value).unwrap_or_default();
                }
                ("services", "non_microsoft") => {
                    set_bool(&mut settings.services_non_microsoft, value);
                }
                ("columns", id) => {
                    if let Some(column) = parse_column(id, value) {
                        columns.retain(|entry: &ColumnSetting| entry.column != column.column);
                        columns.push(column);
                    }
                }
                _ => {}
            }
        }
        if let [Some(x), Some(y), Some(width), Some(height)] = placement
            && (metrics::MIN_WIDTH..=32768).contains(&width)
            && (metrics::MIN_HEIGHT..=32768).contains(&height)
            && x.abs_diff(0) <= 1_000_000
            && y.abs_diff(0) <= 1_000_000
        {
            settings.placement = Some(Placement {
                x,
                y,
                width,
                height,
                maximized,
            });
        }
        for column in settings.columns {
            if !columns.iter().any(|entry| entry.column == column.column) {
                columns.push(column);
            }
        }
        settings.columns = columns;
        settings
    }

    pub fn serialize(&self) -> String {
        let mut text = String::new();
        if let Some(Placement {
            x,
            y,
            width,
            height,
            maximized,
        }) = self.placement
        {
            let _ = writeln!(
                text,
                "[window]\nx={x}\ny={y}\nwidth={width}\nheight={height}\nmaximized={}\n",
                u8::from(maximized)
            );
        }
        let tab = match self.tab {
            Tab::Performance => "performance",
            Tab::Diagnosis => "diagnosis",
            Tab::Startup => "startup",
            // The Settings page is never the saved tab: the app passes its return tab.
            Tab::Processes | Tab::Settings => "processes",
            Tab::Services => "services",
        };
        let _ = writeln!(
            text,
            "[view]\ntab={tab}\ntheme={}\nmode={}\nsort={}\ndescending={}\nrefresh_ms={}\ncpu_per_core={}\ndetails_height={}\n\n[actions]\nskip_end_task_confirmation={}\n\n[integration]\nalways_on_top={}\ncompact_mode={}\nminimize_to_tray={}\ninstall_dismissed={}\n\n[history]\nrecord_in_background={}\n\n[services]\nnon_microsoft={}\n\n[updates]\ncheck={}\nlast_check={}\nnotified={}\n\n[columns]",
            self.theme.id(),
            self.mode.id(),
            self.sort.column.id(),
            u8::from(self.sort.descending),
            self.refresh.millis(),
            u8::from(self.cpu_per_core),
            self.details_height,
            u8::from(self.skip_end_task_confirmation),
            u8::from(self.always_on_top),
            u8::from(self.compact_mode),
            u8::from(self.minimize_to_tray),
            self.install_prompt_dismissed.as_deref().unwrap_or_default(),
            u8::from(self.record_in_background),
            u8::from(self.services_non_microsoft),
            u8::from(self.check_updates),
            self.last_update_check,
            self.update_notified,
        );
        for ColumnSetting {
            column,
            width,
            visible,
        } in &self.columns
        {
            let id = column.id();
            let visible = u8::from(*visible);
            if *column == Column::Name && *width == AUTO_NAME_WIDTH {
                let _ = writeln!(text, "{id}=auto,{visible}");
            } else {
                let _ = writeln!(text, "{id}={width},{visible}");
            }
        }
        text
    }
}

fn settings_path() -> Option<PathBuf> {
    env::var_os("APPDATA")
        .filter(|dir| !dir.is_empty())
        .map(|dir| {
            PathBuf::from(dir)
                .join("RustTaskManager")
                .join("settings.ini")
        })
}

fn set_number(slot: &mut Option<i32>, value: &str) {
    if let Ok(value) = value.parse() {
        *slot = Some(value);
    }
}

fn set_bool(slot: &mut bool, value: &str) {
    match value {
        "0" => *slot = false,
        "1" => *slot = true,
        _ => {}
    }
}

/// A version such as `0.2.0` (or `1.0.0-rc.1`); anything else is `None`.
fn parse_version(value: &str) -> Option<String> {
    let value = value.trim();
    let valid = !value.is_empty()
        && value.len() <= 32
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'+'));
    valid.then(|| value.to_owned())
}

fn parse_column(id: &str, value: &str) -> Option<ColumnSetting> {
    let column = Column::from_id(id)?;
    let (width, visible) = value.split_once(',')?;
    let visible = match visible.trim() {
        "0" => false,
        "1" => true,
        _ => return None,
    };
    Some(ColumnSetting {
        column,
        width: if column == Column::Name && width.trim() == "auto" {
            AUTO_NAME_WIDTH
        } else {
            normalize_width(width.trim().parse().ok()?)
        },
        visible: visible || column == Column::Name,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_explicit_order_widths_and_placement() {
        let mut settings = Settings {
            placement: Some(Placement {
                x: -120,
                y: 120,
                width: 1200,
                height: 900,
                maximized: true,
            }),
            tab: Tab::Diagnosis,
            theme: ThemePreference::Dark,
            mode: Mode::List,
            sort: Sort {
                column: Column::Memory,
                descending: true,
            },
            refresh: Refresh::Paused,
            skip_end_task_confirmation: true,
            always_on_top: true,
            compact_mode: true,
            minimize_to_tray: true,
            record_in_background: true,
            services_non_microsoft: true,
            cpu_per_core: true,
            details_height: 312,
            check_updates: true,
            last_update_check: 1_800_000_000,
            update_notified: "0.4.0".to_owned(),
            install_prompt_dismissed: Some("0.2.0".to_owned()),
            ..Settings::default()
        };
        settings.columns.swap(0, 3);
        settings.columns[0].width = 131;
        settings.columns[1].visible = false;
        let serialized = settings.serialize();
        assert!(serialized.contains("[updates]\ncheck=1\nlast_check=1800000000\nnotified=0.4.0\n"));
        assert_eq!(Settings::parse(&serialized), settings);
        assert_eq!(
            Settings::parse(&Settings::default().serialize()),
            Settings::default()
        );
    }

    #[test]
    fn install_dismissed_is_read_from_the_integration_section() {
        let settings = Settings::parse("[integration]\ninstall_dismissed=0.3.1\n");
        assert_eq!(settings.install_prompt_dismissed.as_deref(), Some("0.3.1"));
        assert!(
            Settings::default()
                .serialize()
                .contains("[integration]\nalways_on_top=0\ncompact_mode=0\nminimize_to_tray=0\ninstall_dismissed=\n")
        );
        // Empty, or anything that is not a version, means not dismissed.
        for value in ["", "   ", "a b", "0.2.0;x"] {
            let text = format!("[integration]\ninstall_dismissed={value}\n");
            assert_eq!(
                Settings::parse(&text).install_prompt_dismissed,
                None,
                "{value:?}"
            );
        }
    }

    #[test]
    fn settings_tab_is_never_persisted() {
        let settings = Settings {
            tab: Tab::Settings,
            ..Settings::default()
        };
        assert!(settings.serialize().contains("tab=processes"));
        assert_eq!(Settings::parse("[view]\ntab=settings").tab, Tab::Processes);
    }

    #[test]
    fn theme_round_trips() {
        for theme in [
            ThemePreference::System,
            ThemePreference::Light,
            ThemePreference::Dark,
        ] {
            let settings = Settings {
                theme,
                ..Settings::default()
            };
            assert_eq!(Settings::parse(&settings.serialize()).theme, theme);
        }
    }

    #[test]
    fn unknown_theme_falls_back_to_system() {
        let settings = Settings::parse("[view]\ntheme=sepia\n");
        assert_eq!(settings.theme, ThemePreference::System);
    }

    #[test]
    fn malformed_fields_keep_defaults_and_unknown_columns_are_ignored() {
        let settings = Settings::parse(
            "\u{feff}[window]\nx=-2147483648\ny=?\nwidth=0\nheight=800\n[view]\nmode=tree\nmode=broken\nrefresh_ms=3\n[columns]\ncpu=50,1\ncpu=60,0\ncpu=x,1\nname=0,0\nfuture=4,1",
        );
        assert_eq!(settings.placement, None);
        assert_eq!(settings.mode, Mode::Tree);
        assert_eq!(settings.refresh, Refresh::OneSecond);
        assert_eq!(settings.columns.len(), Column::ALL.len());
        assert_eq!(
            settings.columns[0],
            ColumnSetting {
                column: Column::Cpu,
                width: 60,
                visible: false
            }
        );
        assert_eq!(
            settings.columns[1],
            ColumnSetting {
                column: Column::Name,
                width: metrics::MIN_COLUMN,
                visible: true
            }
        );
    }
}
