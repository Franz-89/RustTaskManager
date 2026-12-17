#[cfg(any(windows, test))]
use settings::SettingsMode;
use std::{
    ffi::OsString,
    fs::OpenOptions,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

#[cfg(windows)]
mod icon;
mod package;
#[cfg(any(windows, test))]
mod report;
#[cfg(any(windows, test))]
mod settings;
#[cfg(any(windows, test))]
mod stress;
#[cfg(windows)]
mod windows;

const HELP: &str = "\
Usage:
  cargo xtask bench [--exe <path>] [--runs N] [--secs S] [--warmup W] [--tab <tab>] [--real-settings] [--out <file>]
  cargo xtask bench --taskmgr [--runs N] [--secs S] [--warmup W] [--out <file>]
  cargo xtask single-instance [--exe <path>]
  cargo xtask icon
  cargo xtask stress [--secs S] [--cpu] [--memory] [--exe <path>] [--tab <tab>] [--real-settings] [--out <file>]

Builds and measures release rtm.exe by default.
  --exe <path>  Measure an existing executable.
  --taskmgr     Measure Windows Task Manager. Use an elevated terminal and close it first.
  --runs N      Number of warm launches (default 5).
  --secs S      Seconds of resource sampling on the last launch (default 60).
  --warmup W    Seconds of warm-up sampled separately before the steady state (default 0).
  --tab <tab>   Start on processes, performance or diagnosis (writes tab=<name> into the
                temporary settings).
  --real-settings  Use the real %APPDATA% instead of a fresh temporary one (not reproducible).
  --out <file>  Append the Markdown report to a file.
  -h, --help    Show this help.

The package command is documented with: cargo xtask package --help

The stress command launches rtm.exe, applies CPU and/or memory load for S seconds (default 20)
and reports the window message-loop latency per phase (baseline, load, recovery).";

#[derive(Debug, PartialEq, Eq)]
enum Target {
    Release,
    Executable(PathBuf),
    TaskManager,
}

#[derive(Debug, PartialEq, Eq)]
struct Options {
    target: Target,
    runs: u32,
    secs: u32,
    warmup: u32,
    settings: SettingsMode,
    out: Option<PathBuf>,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("xtask: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut raw: Vec<OsString> = std::env::args_os().skip(1).collect();
    match raw.first().and_then(|value| value.to_str()) {
        Some("stress") => {
            raw.remove(0);
            return stress_command(raw);
        }
        #[cfg(windows)]
        Some("icon") => return icon::run(),
        Some("package") => {
            raw.remove(0);
            return package_command(raw);
        }
        Some("single-instance") => {
            raw.remove(0);
            return single_instance_command(raw);
        }
        // Hidden load generators, spawned by `stress` into a kill-on-close job object.
        Some("burn") => return child_load("burn", &raw[1..]),
        Some("hog") => return child_load("hog", &raw[1..]),
        _ => {}
    }
    let Some(options) = parse_args(std::env::args_os().skip(1))? else {
        println!("{HELP}");
        return Ok(());
    };
    let markdown = benchmark(&options)?;
    print!("{markdown}");
    if let Some(path) = options.out {
        append_report(&path, &markdown)
            .map_err(|error| format!("could not append to {}: {error}", path.display()))?;
    }
    Ok(())
}

fn package_command(args: Vec<OsString>) -> Result<(), Box<dyn std::error::Error>> {
    match package::parse_package_args(args)? {
        Some(options) => package::run(&options),
        None => {
            println!("Usage:\n{}", package::PACKAGE_HELP);
            Ok(())
        }
    }
}

#[cfg(windows)]
fn single_instance_command(args: Vec<OsString>) -> Result<(), Box<dyn std::error::Error>> {
    let mut exe = None;
    let mut args = args.into_iter();
    while let Some(flag) = args.next() {
        match flag.to_str() {
            Some("-h" | "--help") => {
                println!("{}", windows::single_instance::HELP);
                return Ok(());
            }
            Some("--exe") => exe = Some(args.next().ok_or("--exe requires a value")?.into()),
            _ => return Err(format!("unknown argument {}", flag.to_string_lossy()).into()),
        }
    }
    windows::single_instance::run(exe).map(|_| ())
}

#[cfg(not(windows))]
fn single_instance_command(_args: Vec<OsString>) -> Result<(), Box<dyn std::error::Error>> {
    Err("the single-instance check requires Windows".into())
}

fn stress_command(args: Vec<OsString>) -> Result<(), Box<dyn std::error::Error>> {
    if args
        .iter()
        .any(|arg| matches!(arg.to_str(), Some("-h" | "--help")))
    {
        println!("Usage:\n{}", stress::STRESS_HELP);
        return Ok(());
    }
    let options = stress::parse_stress_args(args)?;
    let markdown = run_stress(&options)?;
    print!("{markdown}");
    if let Some(path) = options.out {
        append_report(&path, &markdown)
            .map_err(|error| format!("could not append to {}: {error}", path.display()))?;
    }
    Ok(())
}

#[cfg(windows)]
fn run_stress(options: &stress::StressOptions) -> Result<String, Box<dyn std::error::Error>> {
    windows::stress::run(options)
}

#[cfg(not(windows))]
fn run_stress(_options: &stress::StressOptions) -> Result<String, Box<dyn std::error::Error>> {
    Err("the stress test requires Windows".into())
}

#[cfg(windows)]
fn child_load(kind: &str, args: &[OsString]) -> Result<(), Box<dyn std::error::Error>> {
    let secs = args
        .first()
        .and_then(|value| value.to_str())
        .and_then(|value| value.parse::<u32>().ok())
        .ok_or("expected a duration in seconds")?;
    if kind == "burn" {
        windows::stress::burn(secs);
    } else {
        windows::stress::hog(secs);
    }
    Ok(())
}

#[cfg(not(windows))]
fn child_load(_kind: &str, _args: &[OsString]) -> Result<(), Box<dyn std::error::Error>> {
    Err("the stress test requires Windows".into())
}

#[cfg(windows)]
fn benchmark(options: &Options) -> Result<String, Box<dyn std::error::Error>> {
    windows::benchmark(options)
}

#[cfg(not(windows))]
fn benchmark(_options: &Options) -> Result<String, Box<dyn std::error::Error>> {
    Err("the benchmark requires Windows".into())
}

fn parse_args(args: impl IntoIterator<Item = OsString>) -> Result<Option<Options>, String> {
    let mut args = args.into_iter();
    let command = args.next();
    match command.as_deref().and_then(|value| value.to_str()) {
        Some("bench") => {}
        Some("-h" | "--help") => return Ok(None),
        _ => return Err(format!("expected the bench command\n\n{HELP}")),
    }

    let mut options = Options {
        target: Target::Release,
        runs: 5,
        secs: 60,
        warmup: 0,
        settings: SettingsMode::default(),
        out: None,
    };
    let (mut real_seen, mut tab_seen) = (false, false);
    while let Some(flag) = args.next() {
        let mut value = || {
            args.next()
                .filter(|value| {
                    !value.is_empty()
                        && !value.to_str().is_some_and(|value| value.starts_with("--"))
                })
                .ok_or_else(|| format!("{} requires a value", flag.to_string_lossy()))
        };
        match flag.to_str() {
            Some("-h" | "--help") => return Ok(None),
            Some("--exe" | "--taskmgr") if options.target != Target::Release => {
                return Err("specify only one of --exe and --taskmgr, at most once".into());
            }
            Some("--exe") => options.target = Target::Executable(value()?.into()),
            Some("--taskmgr") => options.target = Target::TaskManager,
            Some("--runs") => options.runs = positive_u32(value()?, "--runs")?,
            Some("--secs") => options.secs = positive_u32(value()?, "--secs")?,
            Some("--warmup") => options.warmup = non_negative_u32(value()?, "--warmup")?,
            Some("--out") => options.out = Some(value()?.into()),
            Some(name)
                if options.settings.apply_flag(
                    name,
                    &mut value,
                    &mut real_seen,
                    &mut tab_seen,
                )? => {}
            _ => {
                return Err(format!(
                    "unknown option {}; see cargo xtask bench --help",
                    flag.to_string_lossy()
                ));
            }
        }
    }
    Ok(Some(options))
}

fn positive_u32(value: OsString, flag: &str) -> Result<u32, String> {
    value
        .to_str()
        .and_then(|value| value.parse::<u32>().ok())
        .filter(|&value| value > 0)
        .ok_or_else(|| format!("{flag} requires a positive integer"))
}

fn non_negative_u32(value: OsString, flag: &str) -> Result<u32, String> {
    value
        .to_str()
        .and_then(|value| value.parse::<u32>().ok())
        .ok_or_else(|| format!("{flag} requires a non-negative integer"))
}

fn append_report(path: &Path, markdown: &str) -> io::Result<()> {
    let (mut file, prefix) = match OpenOptions::new().append(true).create_new(true).open(path) {
        Ok(file) => (file, "# Misure\n\n"),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            (OpenOptions::new().append(true).open(path)?, "\n\n")
        }
        Err(error) => return Err(error),
    };
    file.write_all(format!("{prefix}{markdown}").as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use settings::Tab;

    fn parse(args: &[&str]) -> Result<Option<Options>, String> {
        parse_args(args.iter().map(OsString::from))
    }

    #[test]
    fn defaults_to_isolated_settings() {
        let options = parse(&["bench"]).unwrap().unwrap();
        assert_eq!(options.settings, SettingsMode::Isolated(None));
    }

    #[test]
    fn parses_tab_and_real_settings() {
        let options = parse(&["bench", "--tab", "performance", "--runs", "3"])
            .unwrap()
            .unwrap();
        assert_eq!(
            options.settings,
            SettingsMode::Isolated(Some(Tab::Performance))
        );
        assert_eq!(options.runs, 3);
        let options = parse(&["bench", "--real-settings"]).unwrap().unwrap();
        assert_eq!(options.settings, SettingsMode::Real);
    }

    #[test]
    fn rejects_bad_settings_arguments() {
        assert!(parse(&["bench", "--tab", "network"]).is_err());
        assert!(parse(&["bench", "--tab"]).is_err());
        assert!(parse(&["bench", "--tab", "processes", "--real-settings"]).is_err());
        assert!(parse(&["bench", "--real-settings", "--tab", "processes"]).is_err());
    }

    #[test]
    fn stress_accepts_settings_flags() {
        let options =
            stress::parse_stress_args(["--tab", "diagnosis", "--cpu"].iter().map(OsString::from))
                .unwrap();
        assert_eq!(
            options.settings,
            SettingsMode::Isolated(Some(Tab::Diagnosis))
        );
        assert!(options.cpu && !options.memory);
    }
}
