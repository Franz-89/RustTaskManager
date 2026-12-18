//! Command-line argument parsing for normal launches, Task Manager IFEO replacement,
//! elevated IFEO helper mode, and forwarded flags such as `--select <pid>:<create_time>`.

use crate::commands::Tab;
use rtm_core::model::ProcessKey;
use std::ffi::OsStr;
#[cfg(test)]
use std::ffi::OsString;

/// Tab requested via command-line switches (such as Windows Task Manager's `/startup`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestedTab {
    Processes,
    Performance,
    /// The Startup tab.
    Startup,
}

impl RequestedTab {
    /// Maps the requested tab to an implemented UI [`Tab`].
    pub const fn into_tab(self) -> Tab {
        match self {
            Self::Processes => Tab::Processes,
            Self::Startup => Tab::Startup,
            Self::Performance => Tab::Performance,
        }
    }

    pub const fn to_wire(self) -> u8 {
        match self {
            Self::Processes => 0,
            Self::Performance => 1,
            Self::Startup => 2,
        }
    }

    pub const fn from_wire(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Processes),
            1 => Some(Self::Performance),
            2 => Some(Self::Startup),
            _ => None,
        }
    }
}

/// Action requested for the `--ifeo on|off` helper mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IfeoMode {
    Enable,
    Disable,
}

/// Parsed command-line arguments. Unknown flags are ignored gracefully so sibling
/// features can extend arguments independently.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LaunchArgs {
    pub requested_tab: Option<RequestedTab>,
    /// The process to select, identified by PID and creation time.
    pub select: Option<ProcessKey>,
    /// The previous instance an elevated restart waits for.
    pub restart_from: Option<ProcessKey>,
    pub ifeo: Option<IfeoMode>,
    /// Allow `--ifeo on`, or the IFEO step of `--install-elevated`, to replace a `Debugger`
    /// value written by another program.
    pub force: bool,
    pub dry_run: bool,
    /// Started by Windows in place of `taskmgr.exe` (the Image File Execution
    /// Options debugger), so the helper switches below were not typed by the user.
    pub via_ifeo: bool,
    /// `--tray`: start hidden in the notification area (what "Start with Windows" runs).
    pub tray: bool,
    /// `--install-elevated`: the elevated install helper.
    pub install_elevated: bool,
    /// `--replace-tm`: the install helper also enables the IFEO replacement.
    pub replace_tm: bool,
    /// `--start-menu`: the install helper also creates the Start menu shortcut.
    pub start_menu: bool,
    /// `--uninstall-elevated`: the elevated uninstall helper.
    pub uninstall_elevated: bool,
    /// `--uninstall`: the user-side uninstall flow.
    pub uninstall: bool,
    /// `--update-elevated <version>`: the elevated one-click update helper.
    pub update_elevated: Option<String>,
    /// `--updated`: relaunched after a successful one-click update.
    pub updated: bool,
}

/// Formats a process identity the way `--select` and `--restart-from` expect it.
pub fn format_key(key: ProcessKey) -> String {
    format!("{}:{}", key.pid, key.create_time)
}

/// Parses `<pid>:<create_time>`. A bare PID is rejected: PIDs are reused.
pub fn parse_key(text: &str) -> Option<ProcessKey> {
    let (pid, create_time) = text.trim().split_once(':')?;
    Some(ProcessKey {
        pid: pid.parse().ok()?,
        create_time: create_time.parse().ok()?,
    })
}

/// Parses the current process's arguments (skipping `argv[0]`).
pub fn parse_os_args() -> LaunchArgs {
    parse_args(std::env::args_os().skip(1))
}

/// Pure argument parser over an iterator of arguments (excluding `argv[0]`).
pub fn parse_args<I, S>(args: I) -> LaunchArgs
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut parsed = LaunchArgs::default();
    let mut iter = args
        .into_iter()
        .map(|arg| arg.as_ref().to_os_string())
        .peekable();

    // When invoked through IFEO (`Debugger = "<path>\rtm.exe"`), Windows passes the
    // original `taskmgr.exe` path as the first argument before any Task Manager switches.
    if let Some(first) = iter.peek()
        && is_taskmgr_path(first)
    {
        iter.next();
        parsed.via_ifeo = true;
    }

    while let Some(arg) = iter.next() {
        let text = arg.to_string_lossy();
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        match lower.as_str() {
            "/0" => parsed.requested_tab = Some(RequestedTab::Processes),
            "/4" => parsed.requested_tab = Some(RequestedTab::Performance),
            "/7" | "/startup" | "-startup" => {
                parsed.requested_tab = Some(RequestedTab::Startup);
            }
            "--dry-run" => parsed.dry_run = true,
            "--force" => parsed.force = true,
            "--tray" => parsed.tray = true,
            "--install-elevated" => parsed.install_elevated = true,
            "--replace-tm" => parsed.replace_tm = true,
            "--start-menu" => parsed.start_menu = true,
            "--uninstall-elevated" => parsed.uninstall_elevated = true,
            "--uninstall" => parsed.uninstall = true,
            "--updated" => parsed.updated = true,
            "--update-elevated" => {
                if let Some(value) = iter.peek() {
                    let text = value.to_string_lossy();
                    let version = text.trim();
                    if !version.is_empty() && !version.starts_with('-') && !version.starts_with('/')
                    {
                        parsed.update_elevated = Some(version.to_owned());
                        iter.next();
                    }
                }
            }
            "--select" => {
                if let Some(value) = iter.peek()
                    && let Some(key) = parse_key(&value.to_string_lossy())
                {
                    parsed.select = Some(key);
                    iter.next();
                }
            }
            "--restart-from" => {
                if let Some(value) = iter.peek()
                    && let Some(key) = parse_key(&value.to_string_lossy())
                {
                    parsed.restart_from = Some(key);
                    iter.next();
                }
            }
            "--ifeo" => {
                if let Some(value) = iter.peek()
                    && let Some(mode) = parse_ifeo_mode(&value.to_string_lossy())
                {
                    parsed.ifeo = Some(mode);
                    iter.next();
                }
            }
            _ => {
                if let Some(key) = lower.strip_prefix("--select=") {
                    if let Some(key) = parse_key(key) {
                        parsed.select = Some(key);
                    }
                } else if let Some(key) = lower.strip_prefix("--restart-from=") {
                    if let Some(key) = parse_key(key) {
                        parsed.restart_from = Some(key);
                    }
                } else if let Some(mode_str) = lower.strip_prefix("--ifeo=")
                    && let Some(mode) = parse_ifeo_mode(mode_str)
                {
                    parsed.ifeo = Some(mode);
                } else if lower.starts_with("--update-elevated=") {
                    let version = trimmed["--update-elevated=".len()..].trim();
                    if !version.is_empty() {
                        parsed.update_elevated = Some(version.to_owned());
                    }
                }
                // Any other flags are ignored so sibling features (or future switches)
                // never break startup.
            }
        }
    }

    if parsed.via_ifeo {
        // Windows passes the user's own taskmgr.exe command line through the IFEO
        // debugger, so it must never trigger registry changes or restart handoffs.
        parsed.ifeo = None;
        parsed.force = false;
        parsed.dry_run = false;
        parsed.restart_from = None;
        parsed.install_elevated = false;
        parsed.replace_tm = false;
        parsed.start_menu = false;
        parsed.uninstall_elevated = false;
        parsed.uninstall = false;
        parsed.update_elevated = None;
        parsed.updated = false;
    }
    parsed
}

fn parse_ifeo_mode(value: &str) -> Option<IfeoMode> {
    match value.trim().to_ascii_lowercase().as_str() {
        "on" | "enable" | "1" => Some(IfeoMode::Enable),
        "off" | "disable" | "0" => Some(IfeoMode::Disable),
        _ => None,
    }
}

/// Returns `true` when `arg` is a path (or filename) pointing to `taskmgr.exe`.
pub fn is_taskmgr_path(arg: &OsStr) -> bool {
    let text = arg.to_string_lossy();
    let unquoted = text.trim().trim_matches('"');
    let file_name = unquoted
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(unquoted)
        .trim();
    file_name.eq_ignore_ascii_case("taskmgr.exe")
}

/// Helper to build `OsString` slices cleanly in tests or callers.
#[cfg(test)]
fn os(items: &[&str]) -> Vec<OsString> {
    items.iter().map(OsString::from).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: ProcessKey = ProcessKey {
        pid: 4242,
        create_time: 133_800_000_000_000_000,
    };

    #[test]
    fn ignores_leading_taskmgr_path_and_parses_startup_switches() {
        let args = parse_args(os(&[r"C:\Windows\system32\taskmgr.exe", "/7", "/startup"]));
        assert_eq!(args.requested_tab, Some(RequestedTab::Startup));
        assert_eq!(args.requested_tab.unwrap().into_tab(), Tab::Startup);
        assert_eq!(args.select, None);
        assert_eq!(args.ifeo, None);
        assert!(args.via_ifeo);
    }

    #[test]
    fn handles_quoted_and_mixed_case_taskmgr_path() {
        let args = parse_args(os(&[r#""C:\WINDOWS\System32\Taskmgr.EXE""#, "/0"]));
        assert_eq!(args.requested_tab, Some(RequestedTab::Processes));

        let args = parse_args(os(&["taskmgr.exe", "/STARTUP"]));
        assert_eq!(args.requested_tab, Some(RequestedTab::Startup));
    }

    #[test]
    fn parses_select_flag_in_both_forms_and_tolerates_unknown_flags() {
        let args = parse_args(os(&[
            "--unknown",
            "value",
            "--select",
            "4242:133800000000000000",
            "--other=1",
        ]));
        assert_eq!(args.select, Some(KEY));

        let args = parse_args(os(&["--select=9001:5"]));
        assert_eq!(
            args.select,
            Some(ProcessKey {
                pid: 9001,
                create_time: 5
            })
        );

        // A bare PID is ambiguous after PID reuse and an invalid value does not
        // consume unrelated switches.
        let args = parse_args(os(&["--select", "4242"]));
        assert_eq!(args.select, None);
        let args = parse_args(os(&["--select", "/startup"]));
        assert_eq!(args.select, None);
        assert_eq!(args.requested_tab, Some(RequestedTab::Startup));
    }

    #[test]
    fn process_keys_round_trip_and_reject_malformed_text() {
        assert_eq!(parse_key(&format_key(KEY)), Some(KEY));
        for bad in ["", "1", "1:", ":2", "a:2", "1:b", "1:2:3", "-1:2", "1:-2"] {
            assert_eq!(parse_key(bad), None, "{bad}");
        }
    }

    #[test]
    fn parses_restart_handoff_and_force() {
        let args = parse_args(os(&[
            "--restart-from",
            "4242:133800000000000000",
            "--ifeo",
            "on",
            "--force",
        ]));
        assert_eq!(args.restart_from, Some(KEY));
        assert_eq!(args.ifeo, Some(IfeoMode::Enable));
        assert!(args.force);
        assert!(!args.via_ifeo);
        assert_eq!(
            parse_args(os(&["--restart-from", "4242"])).restart_from,
            None
        );
    }

    #[test]
    fn helper_switches_are_ignored_when_started_through_ifeo() {
        let args = parse_args(os(&[
            r"C:\Windows\system32\taskmgr.exe",
            "--ifeo",
            "off",
            "--force",
            "--dry-run",
            "--restart-from",
            "4242:1",
            "--select",
            "4242:1",
            "/4",
        ]));
        assert!(args.via_ifeo);
        assert_eq!(args.ifeo, None);
        assert!(!args.force);
        assert!(!args.dry_run);
        assert_eq!(args.restart_from, None);
        assert_eq!(args.requested_tab, Some(RequestedTab::Performance));
        assert!(args.select.is_some());
    }

    #[test]
    fn parses_ifeo_and_dry_run_flags() {
        let args = parse_args(os(&["--ifeo", "on", "--dry-run"]));
        assert_eq!(args.ifeo, Some(IfeoMode::Enable));
        assert!(args.dry_run);

        let args = parse_args(os(&["--ifeo=off"]));
        assert_eq!(args.ifeo, Some(IfeoMode::Disable));
        assert!(!args.dry_run);
    }

    #[test]
    fn does_not_skip_unrelated_first_argument() {
        let args = parse_args(os(&[r"C:\Tools\other.exe", "--select", "7:8"]));
        assert_eq!(
            args.select,
            Some(ProcessKey {
                pid: 7,
                create_time: 8
            })
        );
        assert!(!args.via_ifeo);
    }

    #[test]
    fn parses_tray_switch() {
        assert!(parse_args(["--tray"]).tray);
        assert!(!parse_args(["--select", "4:5"]).tray);
    }

    #[test]
    fn requested_tab_wire_round_trips() {
        for tab in [
            RequestedTab::Processes,
            RequestedTab::Performance,
            RequestedTab::Startup,
        ] {
            assert_eq!(RequestedTab::from_wire(tab.to_wire()), Some(tab));
        }
        assert_eq!(RequestedTab::from_wire(99), None);
    }

    #[test]
    fn parses_install_helper_flags() {
        let args = parse_args(os(&[
            "--install-elevated",
            "--replace-tm",
            "--start-menu",
            "--dry-run",
        ]));
        assert!(args.install_elevated && args.replace_tm && args.start_menu && args.dry_run);
        assert!(!args.uninstall_elevated && !args.uninstall && !args.force);
        // `--force`: the user agreed to replace another program's Task Manager replacement.
        let args = parse_args(os(&["--install-elevated", "--replace-tm", "--force"]));
        assert!(args.install_elevated && args.replace_tm && args.force);
        let args = parse_args(os(&["--uninstall-elevated"]));
        assert!(args.uninstall_elevated && !args.install_elevated);
        assert!(parse_args(os(&["--uninstall"])).uninstall);
    }

    #[test]
    fn ifeo_launch_clears_install_flags() {
        let args = parse_args(os(&[
            r"C:\Windows\system32\taskmgr.exe",
            "--install-elevated",
            "--replace-tm",
            "--start-menu",
            "--force",
            "--uninstall-elevated",
            "--uninstall",
        ]));
        assert!(args.via_ifeo);
        assert!(
            !args.install_elevated
                && !args.replace_tm
                && !args.force
                && !args.start_menu
                && !args.uninstall_elevated
                && !args.uninstall
        );
    }

    #[test]
    fn parses_update_helper_flags() {
        let args = parse_args(os(&["--update-elevated", "0.4.0", "--updated"]));
        assert_eq!(args.update_elevated.as_deref(), Some("0.4.0"));
        assert!(args.updated);

        let args = parse_args(os(&["--update-elevated=0.4.0"]));
        assert_eq!(args.update_elevated.as_deref(), Some("0.4.0"));
        assert!(!args.updated);

        let args = parse_args(os(&["--update-elevated", "--updated"]));
        assert_eq!(args.update_elevated, None);
        assert!(args.updated);

        assert_eq!(parse_args(os(&["--update-elevated"])).update_elevated, None);
        assert_eq!(
            parse_args(os(&["--update-elevated="])).update_elevated,
            None
        );
    }

    #[test]
    fn ifeo_launch_ignores_update_flags() {
        let args = parse_args(os(&[
            r"C:\Windows\system32\taskmgr.exe",
            "--update-elevated",
            "0.4.0",
            "--updated",
        ]));
        assert!(args.via_ifeo);
        assert_eq!(args.update_elevated, None);
        assert!(!args.updated);

        let args = parse_args(os(&["taskmgr.exe", "--update-elevated=0.4.0", "--updated"]));
        assert!(args.via_ifeo);
        assert_eq!(args.update_elevated, None);
        assert!(!args.updated);
    }
}
