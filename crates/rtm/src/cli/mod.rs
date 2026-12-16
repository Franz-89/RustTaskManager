//! Console subcommand entry point for `rtm`.

pub mod args;
pub mod commands;
pub mod console;

use std::{ffi::OsStr, process::ExitCode};

use self::{
    args::{Command, is_cli_verb, is_help_verb, parse_command},
    commands::{exec_export, exec_kill, exec_list, exec_port, exec_who_uses},
    console::{CliIo, WinConsole},
};

/// Exit code for successful CLI execution.
pub const EXIT_OK: u8 = 0;
/// Exit code for runtime / OS / action errors.
pub const EXIT_ERROR: u8 = 1;
/// Exit code for invalid arguments or missing console.
pub const EXIT_USAGE: u8 = 2;

/// English usage help text printed by `rtm help` / `rtm --help`.
pub const HELP_TEXT: &str = "\
RustTaskManager (rtm) — lightweight Windows task manager

USAGE:
    rtm                                          Launch the graphical interface
    rtm list [--sort cpu|mem|io|name|pid] [--top N] [--all] [--per-core] [--json]
    rtm kill <name|pid> [--tree] [--force] [--yes]
    rtm who-uses <file> [--json]
    rtm port <number> [--json]
    rtm export [--json] [--per-core] [--out <file>]
    rtm help | --help

COMMANDS:
    list        Sample processes over 500 ms and print CPU, memory, and I/O usage.
                --sort <col>  Sort by cpu (default), mem, io, name, or pid.
                --top <N>     Show only the first N processes.
                --all         Include the System Idle Process (pid 0), hidden by default.
                --per-core    CPU% where 100 is one fully used logical core (up to
                              N x 100 on N cores), instead of the share of the machine.
                --json        Emit JSON instead of a table.

    kill        Close or terminate processes matching a PID or image name
                (case-insensitive, with or without '.exe'). Protected system
                processes and rtm itself are always refused.
                --tree        Also terminate descendant processes (children first).
                --force       Terminate immediately without sending WM_CLOSE first.
                --yes, -y     Skip interactive confirmation.

    who-uses    List processes holding <file> open (via Windows Restart Manager).
                --json        Emit JSON instead of a table.

    port        List TCP/UDP sockets bound to local port <number>.
                --json        Emit JSON instead of a table.

    export      Capture a full system and process snapshot (text or JSON).
                --json        Emit JSON instead of plain text.
                --per-core    Process CPU% where 100 is one fully used logical core.
                --out <file>  Write output to <file> instead of stdout.

    help        Show this help message.

EXIT CODES:
    0   Success
    1   Error (runtime failure, no match, access denied, or aborted)
    2   Usage error (invalid arguments or no console available)
";

/// Returns `true` when the first command-line argument invokes the CLI rather than the UI.
pub fn is_cli_invocation(first_arg: Option<&OsStr>) -> bool {
    first_arg.is_some_and(is_cli_verb)
}

/// Runs the CLI using `std::env::args_os()`.
pub fn run_from_env() -> ExitCode {
    let raw_args: Vec<_> = std::env::args_os().skip(1).collect();
    let allow_alloc = raw_args.first().is_some_and(|arg| is_help_verb(arg))
        || raw_args.iter().any(|arg| {
            arg.to_str()
                .is_some_and(|s| s.eq_ignore_ascii_case("--help") || s.eq_ignore_ascii_case("-h"))
        });

    let Some(mut io) = WinConsole::attach(allow_alloc) else {
        return ExitCode::from(EXIT_USAGE);
    };

    ExitCode::from(dispatch(&raw_args, &mut io))
}

/// Parses and executes a CLI command against `io`, returning a process exit code.
pub fn dispatch(raw_args: &[std::ffi::OsString], io: &mut impl CliIo) -> u8 {
    let command = match parse_command(raw_args) {
        Ok(cmd) => cmd,
        Err(msg) => {
            let _ = io.write_stderr(&format!("Usage error: {msg}\nRun 'rtm help' for usage.\n"));
            return EXIT_USAGE;
        }
    };

    match command {
        Command::Help => {
            let _ = io.write_stdout(HELP_TEXT);
            EXIT_OK
        }
        Command::List(args) => exec_list(&args, io),
        Command::Kill(args) => exec_kill(&args, io),
        Command::WhoUses(args) => exec_who_uses(&args, io),
        Command::Port(args) => exec_port(&args, io),
        Command::Export(args) => exec_export(&args, io),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{ffi::OsString, io};

    #[derive(Default)]
    struct MockIo {
        stdout: String,
        stderr: String,
        stdin_line: String,
    }

    impl CliIo for MockIo {
        fn write_stdout(&mut self, text: &str) -> io::Result<()> {
            self.stdout.push_str(text);
            Ok(())
        }

        fn write_stderr(&mut self, text: &str) -> io::Result<()> {
            self.stderr.push_str(text);
            Ok(())
        }

        fn read_line(&mut self) -> io::Result<String> {
            Ok(self.stdin_line.clone())
        }
    }

    #[test]
    fn help_returns_zero_and_prints_usage() {
        let mut io = MockIo::default();
        let code = dispatch(&[OsString::from("help")], &mut io);
        assert_eq!(code, EXIT_OK);
        assert!(io.stdout.contains("rtm list"));
        assert!(io.stdout.contains("rtm kill"));
        assert!(io.stdout.contains("rtm who-uses"));
        assert!(io.stdout.contains("rtm port"));
        assert!(io.stdout.contains("rtm export"));
        assert!(io.stderr.is_empty());
    }

    #[test]
    fn invalid_args_return_usage_exit_code() {
        let mut io = MockIo::default();
        let code = dispatch(
            &[
                OsString::from("list"),
                OsString::from("--sort"),
                OsString::from("bad"),
            ],
            &mut io,
        );
        assert_eq!(code, EXIT_USAGE);
        assert!(io.stderr.contains("Usage error"));
    }

    #[test]
    fn unknown_bare_word_is_a_usage_error_not_a_gui_launch() {
        assert!(is_cli_invocation(Some(OsStr::new("lst"))));
        let mut io = MockIo::default();
        let code = dispatch(&[OsString::from("lst")], &mut io);
        assert_eq!(code, EXIT_USAGE);
        assert!(io.stderr.contains("unknown command"));
    }

    #[test]
    fn kill_own_process_with_no_confirmation_aborts_cleanly() {
        let mut io = MockIo {
            stdin_line: "n".to_owned(),
            ..Default::default()
        };
        let own_pid = std::process::id().to_string();
        let code = dispatch(&[OsString::from("kill"), OsString::from(own_pid)], &mut io);
        assert_eq!(code, EXIT_ERROR);
        assert!(io.stdout.contains("Target process"));
        assert!(io.stderr.contains("Aborted"));
    }

    #[test]
    fn kill_own_process_with_yes_is_refused_by_actions_safeguard() {
        let mut io = MockIo::default();
        let own_pid = std::process::id().to_string();
        let code = dispatch(
            &[
                OsString::from("kill"),
                OsString::from(own_pid),
                OsString::from("--yes"),
                OsString::from("--force"),
            ],
            &mut io,
        );
        assert_eq!(code, EXIT_ERROR);
        assert!(io.stderr.contains("own process"));
    }
}
