//! Live check of the single-instance rule (`cargo xtask single-instance`).
//!
//! Starts real rtm.exe processes (isolated `%APPDATA%`, never the user's settings) and
//! asserts that every scenario ends with exactly one rtm process owning one window, which
//! is visible and not minimized. Windows are driven only with `PostMessageW` to a window
//! whose owning PID is re-verified to be one of the children started here; no real input.
//! The children run with their own `RTM_INSTANCE_SCOPE`, so another rtm.exe of the user is untouched.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};

use windows_sys::Win32::{
    Foundation::{HWND, LPARAM},
    UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
        PostMessageW, SC_MINIMIZE, WM_CLOSE, WM_SYSCOMMAND,
    },
};

use crate::settings::{IsolatedSettings, SettingsMode};

const SCOPE_VARIABLE: &str = "RTM_INSTANCE_SCOPE";

/// The main window class of the scoped children (see `RTM_INSTANCE_SCOPE`).
fn class_name() -> String {
    match env::var(SCOPE_VARIABLE) {
        Ok(scope) => format!("RustTaskManagerWindow.{scope}"),
        Err(_) => "RustTaskManagerWindow".into(),
    }
}
const WINDOW_TIMEOUT: Duration = Duration::from_secs(15);
const SETTLE_TIMEOUT: Duration = Duration::from_secs(25);
const EXIT_TIMEOUT: Duration = Duration::from_secs(10);

pub const HELP: &str = "\
Usage:
  cargo xtask single-instance [--exe <path>]

Runs the single-instance scenarios against a release rtm.exe (default target/release/rtm.exe,
build it first) with an isolated %APPDATA%: two quick launches, two slow launches, two copies
of the exe in different folders (both orders), a --tray start followed by a normal launch, and
a launch against a minimized window. Every scenario must end with exactly one rtm process and
one visible, restored window.";

pub fn run(exe: Option<PathBuf>) -> Result<String, Box<dyn std::error::Error>> {
    let exe = match exe {
        Some(exe) => exe,
        None => PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").ok_or("run through cargo xtask")?)
            .join("..")
            .join("target")
            .join("release")
            .join("rtm.exe"),
    };
    if !exe.is_file() {
        return Err(format!(
            "{} not found: build it with cargo build --release -p rtm",
            exe.display()
        )
        .into());
    }
    // The children get their own mutex scope, so a running rtm.exe of the user (or of
    // another benchmark) is neither disturbed nor counted.
    let _scope = EnvGuard::set(
        "RTM_INSTANCE_SCOPE",
        &format!("xtask-{}", std::process::id()),
    );
    let _settings = IsolatedSettings::create(SettingsMode::default())?;
    let copy_dir = env::temp_dir().join(format!("rtm-si-copy-{}", std::process::id()));
    fs::create_dir_all(&copy_dir)?;
    let copy = copy_dir.join("rtm.exe");
    fs::copy(&exe, &copy)?;

    let mut report = String::from("| scenario | result |\n|---|---|\n");
    let mut failures = 0;
    type Scenario = fn(&Path, &Path) -> Result<(), String>;
    let scenarios: [(&str, Scenario); 9] = [
        ("same exe twice, quickly", same_exe_quick),
        ("same exe twice, slowly", same_exe_slow),
        ("two copies, original first", |a, b| two_copies(a, b, false)),
        ("two copies, copy first", |a, b| two_copies(a, b, true)),
        ("--tray, then a normal launch", |a, _| {
            tray_then_normal(a, a)
        }),
        ("--tray, then a normal launch of the copy", |a, b| {
            tray_then_normal(a, b)
        }),
        ("minimized window, then a launch", |a, _| {
            minimized_then_launch(a, a)
        }),
        (
            "minimized window, then a launch of the copy",
            minimized_then_launch,
        ),
        (
            "compact mode hidden in the tray, then a launch",
            compact_tray_then_launch,
        ),
    ];
    for (name, scenario) in scenarios {
        let result = scenario(&exe, &copy);
        match &result {
            Ok(()) => report.push_str(&format!("| {name} | PASS |\n")),
            Err(error) => {
                failures += 1;
                report.push_str(&format!("| {name} | FAIL: {error} |\n"));
            }
        }
        // Whatever a failed scenario left behind must not poison the next one.
        thread::sleep(Duration::from_millis(500));
    }
    let _ = fs::remove_dir_all(&copy_dir);
    print!("{report}");
    if failures > 0 {
        return Err(format!("{failures} scenario(s) failed").into());
    }
    Ok(report)
}

/// The processes started by one scenario; all are closed (and killed if needed) on drop.
#[derive(Default)]
struct Fleet {
    children: Vec<Child>,
}

impl Fleet {
    fn start(&mut self, exe: &Path, args: &[&str]) -> Result<(), String> {
        let child = Command::new(exe)
            .args(args)
            .spawn()
            .map_err(|error| format!("could not start {}: {error}", exe.display()))?;
        self.children.push(child);
        Ok(())
    }

    fn alive(&mut self) -> Vec<u32> {
        let mut alive = Vec::new();
        for child in &mut self.children {
            if matches!(child.try_wait(), Ok(None)) {
                alive.push(child.id());
            }
        }
        alive
    }

    /// The top-level windows of our class that belong to the children started here.
    fn windows(&mut self) -> Vec<(HWND, u32)> {
        let pids = self.alive();
        class_windows()
            .into_iter()
            .filter(|(_, pid)| pids.contains(pid))
            .collect()
    }

    /// Waits until at most `limit` children are alive, then re-checks after a pause so a
    /// late duplicate would still be counted.
    fn settle(&mut self, limit: usize) -> Result<(), String> {
        let start = Instant::now();
        while self.alive().len() > limit {
            if start.elapsed() > SETTLE_TIMEOUT {
                return Err(format!("{} processes still alive", self.alive().len()));
            }
            thread::sleep(Duration::from_millis(100));
        }
        thread::sleep(Duration::from_millis(1_500));
        Ok(())
    }

    fn wait_window(&mut self, visible: Option<bool>) -> Result<(HWND, u32), String> {
        let start = Instant::now();
        loop {
            for (window, pid) in self.windows() {
                // SAFETY: Plain query of a window handle that enumeration just returned.
                let shown = unsafe { IsWindowVisible(window) } != 0;
                if visible.is_none_or(|want| want == shown) {
                    return Ok((window, pid));
                }
            }
            if start.elapsed() > WINDOW_TIMEOUT {
                return Err("no matching window appeared".into());
            }
            thread::sleep(Duration::from_millis(50));
        }
    }

    fn post(&mut self, window: HWND, pid: u32, message: u32, wparam: usize) -> Result<(), String> {
        if !self.children.iter().any(|child| child.id() == pid) || window_pid(window) != pid {
            return Err("refusing to message a window that is not ours".into());
        }
        // SAFETY: The window was just verified to belong to a child started here; the
        // messages carry no pointers.
        unsafe { PostMessageW(window, message, wparam, 0) };
        Ok(())
    }

    /// Exactly one process alive, owning exactly one visible, restored window.
    fn assert_single_restored(&mut self) -> Result<(), String> {
        let alive = self.alive();
        if alive.len() != 1 {
            return Err(format!("expected 1 process, found {}", alive.len()));
        }
        let windows = self.windows();
        if windows.len() != 1 {
            return Err(format!("expected 1 window, found {}", windows.len()));
        }
        let (window, _) = windows[0];
        let start = Instant::now();
        loop {
            // SAFETY: Plain queries of a window handle that belongs to a live child.
            let (visible, iconic) =
                unsafe { (IsWindowVisible(window) != 0, IsIconic(window) != 0) };
            if visible && !iconic {
                return Ok(());
            }
            if start.elapsed() > Duration::from_secs(5) {
                return Err(format!(
                    "window not restored (visible={visible}, minimized={iconic})"
                ));
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Fleet {
    fn drop(&mut self) {
        for (window, pid) in self.windows() {
            let _ = self.post(window, pid, WM_CLOSE, 0);
        }
        let start = Instant::now();
        while !self.alive().is_empty() && start.elapsed() < EXIT_TIMEOUT {
            thread::sleep(Duration::from_millis(100));
        }
        for child in &mut self.children {
            if matches!(child.try_wait(), Ok(None)) {
                let _ = child.kill();
            }
            let _ = child.wait();
        }
    }
}

fn same_exe_quick(exe: &Path, _copy: &Path) -> Result<(), String> {
    let mut fleet = Fleet::default();
    fleet.start(exe, &[])?;
    fleet.start(exe, &[])?;
    fleet.start(exe, &[])?;
    fleet.settle(1)?;
    fleet.wait_window(Some(true))?;
    fleet.assert_single_restored()
}

fn same_exe_slow(exe: &Path, _copy: &Path) -> Result<(), String> {
    let mut fleet = Fleet::default();
    fleet.start(exe, &[])?;
    fleet.wait_window(Some(true))?;
    thread::sleep(Duration::from_secs(2));
    fleet.start(exe, &[])?;
    fleet.settle(1)?;
    fleet.assert_single_restored()
}

fn two_copies(exe: &Path, copy: &Path, copy_first: bool) -> Result<(), String> {
    let (first, second) = if copy_first { (copy, exe) } else { (exe, copy) };
    let mut fleet = Fleet::default();
    fleet.start(first, &[])?;
    fleet.wait_window(Some(true))?;
    fleet.start(second, &[])?;
    fleet.settle(1)?;
    fleet.assert_single_restored()
}

fn tray_then_normal(first: &Path, second: &Path) -> Result<(), String> {
    let mut fleet = Fleet::default();
    fleet.start(first, &["--tray"])?;
    fleet.wait_window(None)?;
    thread::sleep(Duration::from_secs(1));
    if fleet.windows().iter().any(|(window, _)| {
        // SAFETY: Plain query of a window handle that belongs to a live child.
        unsafe { IsWindowVisible(*window) != 0 }
    }) {
        return Err("a --tray start showed its window".into());
    }
    fleet.start(second, &[])?;
    fleet.settle(1)?;
    fleet.wait_window(Some(true))?;
    fleet.assert_single_restored()
}

fn minimized_then_launch(exe: &Path, second: &Path) -> Result<(), String> {
    let mut fleet = Fleet::default();
    fleet.start(exe, &[])?;
    let (window, pid) = fleet.wait_window(Some(true))?;
    fleet.post(window, pid, WM_SYSCOMMAND, SC_MINIMIZE as usize)?;
    let start = Instant::now();
    // SAFETY: Plain query of a window handle that belongs to a live child.
    while unsafe { IsIconic(window) } == 0 {
        if start.elapsed() > Duration::from_secs(5) {
            return Err("window did not minimize".into());
        }
        thread::sleep(Duration::from_millis(50));
    }
    fleet.start(second, &[])?;
    fleet.settle(1)?;
    fleet.assert_single_restored()
}

/// Compact mode with "minimize to tray": minimizing hides the window, and a second launch
/// must show it again.
fn compact_tray_then_launch(exe: &Path, copy: &Path) -> Result<(), String> {
    let app = env::var_os("APPDATA").ok_or("APPDATA is not set")?;
    let directory = Path::new(&app).join("RustTaskManager");
    let settings = directory.join("settings.ini");
    fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    fs::write(
        &settings,
        "[integration]\ncompact_mode=1\nminimize_to_tray=1\n",
    )
    .map_err(|error| error.to_string())?;
    let result = (|| {
        let mut fleet = Fleet::default();
        fleet.start(exe, &[])?;
        let (window, pid) = fleet.wait_window(Some(true))?;
        fleet.post(window, pid, WM_SYSCOMMAND, SC_MINIMIZE as usize)?;
        let start = Instant::now();
        // SAFETY: Plain query of a window handle that belongs to a live child.
        while unsafe { IsWindowVisible(window) } != 0 {
            if start.elapsed() > Duration::from_secs(5) {
                return Err("window did not hide in the tray".to_string());
            }
            thread::sleep(Duration::from_millis(50));
        }
        fleet.start(copy, &[])?;
        fleet.settle(1)?;
        fleet.assert_single_restored()
    })();
    let _ = fs::remove_file(&settings);
    result
}

fn window_pid(window: HWND) -> u32 {
    let mut pid = 0;
    // SAFETY: The PID output is writable; a stale handle yields 0.
    unsafe { GetWindowThreadProcessId(window, &mut pid) };
    pid
}

fn class_windows() -> Vec<(HWND, u32)> {
    unsafe extern "system" fn visit(window: HWND, context: LPARAM) -> i32 {
        let mut class = [0u16; 64];
        // SAFETY: The buffer is writable for its stated length.
        let len = unsafe { GetClassNameW(window, class.as_mut_ptr(), 64) }.max(0) as usize;
        if String::from_utf16_lossy(&class[..len]) == class_name() {
            // SAFETY: The context is the Vec passed below, alive for the synchronous call.
            let found = unsafe { &mut *(context as *mut Vec<(HWND, u32)>) };
            found.push((window, window_pid(window)));
        }
        1
    }
    let mut found: Vec<(HWND, u32)> = Vec::new();
    // SAFETY: EnumWindows calls back synchronously while `found` is alive.
    unsafe { EnumWindows(Some(visit), (&mut found as *mut Vec<(HWND, u32)>) as LPARAM) };
    found
}

/// Sets an environment variable for the children and restores it on drop.
struct EnvGuard(&'static str, Option<std::ffi::OsString>);

impl EnvGuard {
    fn set(name: &'static str, value: &str) -> Self {
        let previous = env::var_os(name);
        // SAFETY: xtask is single-threaded when the scenarios start.
        unsafe { env::set_var(name, value) };
        Self(name, previous)
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        // SAFETY: Same single-threaded argument as in `set`.
        unsafe {
            match &self.1 {
                Some(value) => env::set_var(self.0, value),
                None => env::remove_var(self.0),
            }
        }
    }
}
