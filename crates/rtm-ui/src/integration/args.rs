//! Command-line argument parsing for normal launches, Task Manager IFEO replacement,
//! elevated IFEO helper mode, and forwarded flags such as `--select <pid>`.

use crate::commands::Tab;
use std::ffi::OsStr;
#[cfg(test)]
use std::ffi::OsString;

/// Tab requested via command-line switches (such as Windows Task Manager's `/startup`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestedTab {
    Processes,
    Performance,
    /// Reserved for the Startup (Avvio) tab in a later phase; falls back to Processes for now.
    Startup,
}

impl RequestedTab {
    /// Maps the requested tab to an implemented UI [`Tab`].
    pub const fn into_tab(self) -> Tab {
        match self {
            Self::Processes | Self::Startup => Tab::Processes,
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
    pub select_pid: Option<u32>,
    pub ifeo: Option<IfeoMode>,
    pub dry_run: bool,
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
            "--select" => {
                if let Some(value) = iter.peek()
                    && let Ok(pid) = value.to_string_lossy().trim().parse::<u32>()
                {
                    parsed.select_pid = Some(pid);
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
                if let Some(pid_str) = lower.strip_prefix("--select=") {
                    if let Ok(pid) = pid_str.trim().parse::<u32>() {
                        parsed.select_pid = Some(pid);
                    }
                } else if let Some(mode_str) = lower.strip_prefix("--ifeo=")
                    && let Some(mode) = parse_ifeo_mode(mode_str)
                {
                    parsed.ifeo = Some(mode);
                }
                // Any other flags are ignored so sibling features (or future switches)
                // never break startup.
            }
        }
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

    #[test]
    fn ignores_leading_taskmgr_path_and_parses_startup_switches() {
        let args = parse_args(os(&[r"C:\Windows\system32\taskmgr.exe", "/7", "/startup"]));
        assert_eq!(args.requested_tab, Some(RequestedTab::Startup));
        assert_eq!(args.requested_tab.unwrap().into_tab(), Tab::Processes);
        assert_eq!(args.select_pid, None);
        assert_eq!(args.ifeo, None);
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
        let args = parse_args(os(&["--unknown", "value", "--select", "4242", "--other=1"]));
        assert_eq!(args.select_pid, Some(4242));

        let args = parse_args(os(&["--select=9001"]));
        assert_eq!(args.select_pid, Some(9001));

        // Invalid PID does not panic or consume unrelated switches.
        let args = parse_args(os(&["--select", "/startup"]));
        assert_eq!(args.select_pid, None);
        assert_eq!(args.requested_tab, Some(RequestedTab::Startup));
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
        let args = parse_args(os(&[r"C:\Tools\other.exe", "--select", "7"]));
        assert_eq!(args.select_pid, Some(7));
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
}
