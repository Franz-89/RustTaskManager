// Debug builds keep a console for startup errors. Release builds open only the app window.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
mod cli;

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    let first_arg = std::env::args_os().nth(1);
    if cli::is_cli_invocation(first_arg.as_deref()) {
        return cli::run_from_env();
    }

    match rtm_ui::run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("RustTaskManager runs only on Windows.");
}
