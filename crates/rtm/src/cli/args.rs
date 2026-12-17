//! Pure CLI argument parser for `rtm` console subcommands.

use std::{ffi::OsStr, path::PathBuf};

/// Sort column for `rtm list`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortBy {
    #[default]
    Cpu,
    Mem,
    Io,
    Name,
    Pid,
}

impl SortBy {
    /// Canonical lowercase name used in CLI flags and JSON output.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Mem => "mem",
            Self::Io => "io",
            Self::Name => "name",
            Self::Pid => "pid",
        }
    }

    /// Parses a `--sort` value case-insensitively.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "cpu" => Some(Self::Cpu),
            "mem" | "memory" => Some(Self::Mem),
            "io" => Some(Self::Io),
            "name" => Some(Self::Name),
            "pid" => Some(Self::Pid),
            _ => None,
        }
    }
}

/// Options for `rtm list`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ListArgs {
    pub sort: SortBy,
    pub top: Option<usize>,
    pub json: bool,
    /// Include the "System Idle Process" (pid 0), hidden by default.
    pub all: bool,
    /// CPU% where 100 is one fully used logical core, instead of the share of the machine.
    pub per_core: bool,
}

/// Target specification for `rtm kill`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KillTarget {
    Pid(u32),
    Name(String),
}

/// Options for `rtm kill`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KillArgs {
    pub target: KillTarget,
    pub tree: bool,
    pub force: bool,
    pub yes: bool,
}

/// Options for `rtm who-uses`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WhoUsesArgs {
    pub path: PathBuf,
    pub json: bool,
}

/// Options for `rtm port`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortArgs {
    pub port: u16,
    pub json: bool,
}

/// Options for `rtm export`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExportArgs {
    pub json: bool,
    pub out: Option<PathBuf>,
    /// Process CPU% where 100 is one fully used logical core.
    pub per_core: bool,
}

/// Parsed CLI subcommand.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    List(ListArgs),
    Kill(KillArgs),
    WhoUses(WhoUsesArgs),
    Port(PortArgs),
    Export(ExportArgs),
    Help,
}

/// Returns `true` when the first argument selects CLI mode rather than the GUI.
pub fn is_cli_verb(arg: &OsStr) -> bool {
    let Some(s) = arg.to_str() else {
        return false;
    };
    let lower = s.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "list" | "kill" | "who-uses" | "port" | "export" | "help" | "--help" | "-h"
    ) {
        return true;
    }
    // An unknown bare word is a mistyped command: route it to the CLI so it
    // reports a usage error instead of silently opening the window. Flags
    // (`-x`, `--x`), switches (`/7`), the empty string and a path ending in
    // `taskmgr.exe` (the Image File Execution Options hand-off) stay with the UI.
    !(lower.is_empty()
        || lower.starts_with('-')
        || lower.starts_with('/')
        || lower.ends_with("taskmgr.exe"))
}

/// Returns `true` when the first argument specifically asks for `help`.
pub fn is_help_verb(arg: &OsStr) -> bool {
    let Some(s) = arg.to_str() else {
        return false;
    };
    matches!(s.to_ascii_lowercase().as_str(), "help" | "--help" | "-h")
}

/// Parses CLI arguments (excluding `argv[0]`).
pub fn parse_command<I, S>(args: I) -> Result<Command, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut iter = args.into_iter().map(|arg| arg.as_ref().to_os_string());
    let Some(verb_os) = iter.next() else {
        return Err("missing command".to_owned());
    };
    let verb = verb_os.to_string_lossy().to_ascii_lowercase();
    let rest: Vec<_> = iter.collect();

    if rest.iter().any(|arg| {
        arg.to_str()
            .is_some_and(|s| s.eq_ignore_ascii_case("--help") || s.eq_ignore_ascii_case("-h"))
    }) {
        return Ok(Command::Help);
    }

    match verb.as_str() {
        "help" | "--help" | "-h" => Ok(Command::Help),
        "list" => parse_list(&rest).map(Command::List),
        "kill" => parse_kill(&rest).map(Command::Kill),
        "who-uses" => parse_who_uses(&rest).map(Command::WhoUses),
        "port" => parse_port(&rest).map(Command::Port),
        "export" => parse_export(&rest).map(Command::Export),
        other => Err(format!("unknown command '{other}'")),
    }
}

fn parse_list(args: &[std::ffi::OsString]) -> Result<ListArgs, String> {
    let mut parsed = ListArgs::default();
    let mut idx = 0;
    while idx < args.len() {
        let text = args[idx].to_string_lossy();
        match text.as_ref() {
            "--json" => parsed.json = true,
            "--all" => parsed.all = true,
            "--per-core" => parsed.per_core = true,
            "--sort" => {
                idx += 1;
                let value = args.get(idx).ok_or_else(|| {
                    "missing value for --sort (expected cpu|mem|io|name|pid)".to_owned()
                })?;
                parsed.sort = SortBy::parse(&value.to_string_lossy()).ok_or_else(|| {
                    format!(
                        "invalid --sort value '{}' (expected cpu|mem|io|name|pid)",
                        value.to_string_lossy()
                    )
                })?;
            }
            "--top" => {
                idx += 1;
                let value = args.get(idx).ok_or_else(|| {
                    "missing value for --top (expected positive integer)".to_owned()
                })?;
                parsed.top = Some(parse_positive_usize(&value.to_string_lossy(), "--top")?);
            }
            _ => {
                if let Some(val) = text.strip_prefix("--sort=") {
                    parsed.sort = SortBy::parse(val).ok_or_else(|| {
                        format!("invalid --sort value '{val}' (expected cpu|mem|io|name|pid)")
                    })?;
                } else if let Some(val) = text.strip_prefix("--top=") {
                    parsed.top = Some(parse_positive_usize(val, "--top")?);
                } else {
                    return Err(format!("unexpected argument '{text}' for 'list'"));
                }
            }
        }
        idx += 1;
    }
    Ok(parsed)
}

fn parse_positive_usize(raw: &str, flag: &str) -> Result<usize, String> {
    let n: usize = raw
        .trim()
        .parse()
        .map_err(|_| format!("invalid {flag} value '{raw}' (expected positive integer)"))?;
    if n == 0 {
        return Err(format!("{flag} must be at least 1"));
    }
    Ok(n)
}

fn parse_kill(args: &[std::ffi::OsString]) -> Result<KillArgs, String> {
    let mut target: Option<KillTarget> = None;
    let mut tree = false;
    let mut force = false;
    let mut yes = false;

    for arg in args {
        let text = arg.to_string_lossy();
        match text.as_ref() {
            "--tree" => tree = true,
            "--force" => force = true,
            "--yes" | "-y" => yes = true,
            other if other.starts_with('-') => {
                return Err(format!("unknown flag '{other}' for 'kill'"));
            }
            other => {
                if target.is_some() {
                    return Err(format!("unexpected extra target '{other}' for 'kill'"));
                }
                let trimmed = other.trim();
                if trimmed.is_empty() {
                    return Err("target name or PID must not be empty".to_owned());
                }
                target = Some(if trimmed.bytes().all(|b| b.is_ascii_digit()) {
                    let pid: u32 = trimmed
                        .parse()
                        .map_err(|_| format!("PID '{trimmed}' is out of range"))?;
                    KillTarget::Pid(pid)
                } else {
                    KillTarget::Name(trimmed.to_owned())
                });
            }
        }
    }

    let target = target.ok_or_else(|| "missing <name|pid> for 'kill'".to_owned())?;
    Ok(KillArgs {
        target,
        tree,
        force,
        yes,
    })
}

fn parse_who_uses(args: &[std::ffi::OsString]) -> Result<WhoUsesArgs, String> {
    let mut path: Option<PathBuf> = None;
    let mut json = false;

    for arg in args {
        let text = arg.to_string_lossy();
        match text.as_ref() {
            "--json" => json = true,
            other if other.starts_with('-') => {
                return Err(format!("unknown flag '{other}' for 'who-uses'"));
            }
            _ => {
                if path.is_some() {
                    return Err(format!(
                        "unexpected extra argument '{}' for 'who-uses'",
                        arg.to_string_lossy()
                    ));
                }
                if arg.is_empty() {
                    return Err("file path must not be empty".to_owned());
                }
                path = Some(PathBuf::from(arg));
            }
        }
    }

    let path = path.ok_or_else(|| "missing <file> for 'who-uses'".to_owned())?;
    Ok(WhoUsesArgs { path, json })
}

fn parse_port(args: &[std::ffi::OsString]) -> Result<PortArgs, String> {
    let mut port: Option<u16> = None;
    let mut json = false;

    for arg in args {
        let text = arg.to_string_lossy();
        match text.as_ref() {
            "--json" => json = true,
            other if other.starts_with('-') => {
                return Err(format!("unknown flag '{other}' for 'port'"));
            }
            other => {
                if port.is_some() {
                    return Err(format!("unexpected extra argument '{other}' for 'port'"));
                }
                let parsed: u16 = other
                    .trim()
                    .parse()
                    .map_err(|_| format!("invalid port number '{other}' (expected 0..=65535)"))?;
                port = Some(parsed);
            }
        }
    }

    let port = port.ok_or_else(|| "missing <number> for 'port'".to_owned())?;
    Ok(PortArgs { port, json })
}

fn parse_export(args: &[std::ffi::OsString]) -> Result<ExportArgs, String> {
    let mut parsed = ExportArgs::default();
    let mut idx = 0;
    while idx < args.len() {
        let text = args[idx].to_string_lossy();
        match text.as_ref() {
            "--json" => parsed.json = true,
            "--per-core" => parsed.per_core = true,
            "--out" => {
                idx += 1;
                let value = args
                    .get(idx)
                    .ok_or_else(|| "missing file path for --out".to_owned())?;
                if value.is_empty() {
                    return Err("output file path must not be empty".to_owned());
                }
                parsed.out = Some(PathBuf::from(value));
            }
            _ => {
                if let Some(val) = text.strip_prefix("--out=") {
                    if val.is_empty() {
                        return Err("output file path must not be empty".to_owned());
                    }
                    parsed.out = Some(PathBuf::from(val));
                } else {
                    return Err(format!("unexpected argument '{text}' for 'export'"));
                }
            }
        }
        idx += 1;
    }
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_cli_verbs_and_leaves_ui_flags_untouched() {
        for verb in [
            "list", "LIST", "kill", "who-uses", "port", "export", "help", "--help", "-h",
        ] {
            assert!(is_cli_verb(OsStr::new(verb)), "{verb}");
        }
        for ui_arg in [
            "--tray",
            "--select",
            "--select=123:456",
            "--ifeo",
            "--restart-from",
            "--force",
            "/7",
            "/0",
            "/4",
            "/startup",
            r"C:\Windows\System32\taskmgr.exe",
            "taskmgr.exe",
            "",
        ] {
            assert!(!is_cli_verb(OsStr::new(ui_arg)), "{ui_arg}");
        }
        for typo in ["lst", "kil", "processes", "Foo"] {
            assert!(is_cli_verb(OsStr::new(typo)), "{typo}");
        }
        assert!(is_help_verb(OsStr::new("help")));
        assert!(is_help_verb(OsStr::new("--help")));
        assert!(!is_help_verb(OsStr::new("list")));
    }

    #[test]
    fn parses_list_variants_and_rejects_bad_values() {
        assert_eq!(
            parse_command(["list"]).unwrap(),
            Command::List(ListArgs {
                sort: SortBy::Cpu,
                top: None,
                json: false,
                all: false,
                per_core: false,
            })
        );
        assert_eq!(
            parse_command(["list", "--sort", "mem", "--top", "10", "--json"]).unwrap(),
            Command::List(ListArgs {
                sort: SortBy::Mem,
                top: Some(10),
                json: true,
                all: false,
                per_core: false,
            })
        );
        assert_eq!(
            parse_command(["list", "--sort=io", "--top=3"]).unwrap(),
            Command::List(ListArgs {
                sort: SortBy::Io,
                top: Some(3),
                json: false,
                all: false,
                per_core: false,
            })
        );
        assert_eq!(
            parse_command(["list", "--sort", "name"]).unwrap(),
            Command::List(ListArgs {
                sort: SortBy::Name,
                top: None,
                json: false,
                all: false,
                per_core: false,
            })
        );
        assert_eq!(
            parse_command(["list", "--sort", "pid"]).unwrap(),
            Command::List(ListArgs {
                sort: SortBy::Pid,
                top: None,
                json: false,
                all: false,
                per_core: false,
            })
        );
        assert_eq!(
            parse_command(["list", "--all"]).unwrap(),
            Command::List(ListArgs {
                all: true,
                ..ListArgs::default()
            })
        );
        assert!(parse_command(["list", "--sort", "bogus"]).is_err());
        assert!(parse_command(["list", "--top", "0"]).is_err());
        assert!(parse_command(["list", "--top", "abc"]).is_err());
        assert!(parse_command(["list", "--unknown"]).is_err());
    }

    #[test]
    fn parses_kill_pid_and_name_and_flags() {
        assert_eq!(
            parse_command(["kill", "1234", "--tree", "--force", "--yes"]).unwrap(),
            Command::Kill(KillArgs {
                target: KillTarget::Pid(1234),
                tree: true,
                force: true,
                yes: true,
            })
        );
        assert_eq!(
            parse_command(["kill", "notepad", "-y"]).unwrap(),
            Command::Kill(KillArgs {
                target: KillTarget::Name("notepad".to_owned()),
                tree: false,
                force: false,
                yes: true,
            })
        );
        assert!(parse_command(["kill"]).is_err());
        assert!(parse_command(["kill", "a", "b"]).is_err());
        assert!(parse_command(["kill", "999999999999999999"]).is_err());
        assert!(parse_command(["kill", "--bogus", "123"]).is_err());
    }

    #[test]
    fn parses_who_uses_port_export_and_help() {
        assert_eq!(
            parse_command(["who-uses", r"C:\temp\a.txt", "--json"]).unwrap(),
            Command::WhoUses(WhoUsesArgs {
                path: PathBuf::from(r"C:\temp\a.txt"),
                json: true,
            })
        );
        assert!(parse_command(["who-uses"]).is_err());

        assert_eq!(
            parse_command(["port", "135", "--json"]).unwrap(),
            Command::Port(PortArgs {
                port: 135,
                json: true,
            })
        );
        assert!(parse_command(["port", "70000"]).is_err());
        assert!(parse_command(["port", "http"]).is_err());
        assert!(parse_command(["port"]).is_err());

        assert_eq!(
            parse_command(["export", "--json", "--out", "snap.json"]).unwrap(),
            Command::Export(ExportArgs {
                json: true,
                out: Some(PathBuf::from("snap.json")),
                per_core: false,
            })
        );
        assert_eq!(
            parse_command(["export", "--out=snap.txt"]).unwrap(),
            Command::Export(ExportArgs {
                json: false,
                out: Some(PathBuf::from("snap.txt")),
                per_core: false,
            })
        );
        assert_eq!(
            parse_command(["list", "--per-core"]).unwrap(),
            Command::List(ListArgs {
                per_core: true,
                ..ListArgs::default()
            })
        );
        assert_eq!(
            parse_command(["export", "--per-core"]).unwrap(),
            Command::Export(ExportArgs {
                per_core: true,
                ..ExportArgs::default()
            })
        );
        assert!(parse_command(["export", "--out"]).is_err());
        assert!(parse_command(["export", "--out="]).is_err());

        assert_eq!(parse_command(["help"]).unwrap(), Command::Help);
        assert_eq!(parse_command(["--help"]).unwrap(), Command::Help);
        assert_eq!(parse_command(["list", "--help"]).unwrap(), Command::Help);
    }
}
