// Debug builds keep a console for startup errors. Release builds open only the app window.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
fn main() -> windows_core::Result<()> {
    rtm_ui::run()
}

#[cfg(not(windows))]
fn main() {
    eprintln!("RustTaskManager runs only on Windows.");
}
