//! Top-level window discovery, "not responding" detection, UWP app attribution,
//! and grouping of processes into application trees.

use std::{
    collections::{HashMap, HashSet},
    ffi::c_void,
    mem::size_of,
    sync::Arc,
};

use windows_sys::{
    Win32::{
        Foundation::{FALSE, HWND, LPARAM, RECT, TRUE},
        Globalization::{CSTR_EQUAL, CompareStringOrdinal},
        Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
        UI::WindowsAndMessaging::{
            EnumChildWindows, EnumWindows, GW_OWNER, GWL_EXSTYLE, GetClassNameW,
            GetForegroundWindow, GetWindow, GetWindowLongPtrW, GetWindowRect,
            GetWindowThreadProcessId, InternalGetWindowText, IsHungAppWindow, IsIconic,
            IsWindowVisible, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
        },
    },
    core::BOOL,
};

use crate::model::{ProcessStats, WindowInfo};

const APP_FRAME_CLASS: &str = "ApplicationFrameWindow";
const CORE_WINDOW_CLASS: &str = "Windows.UI.Core.CoreWindow";

#[derive(Debug, Clone)]
struct WindowCandidate {
    info: WindowInfo,
    is_foreground: bool,
    is_minimized: bool,
    has_title: bool,
    area: u64,
    /// Enumeration order from `EnumWindows` (0 is topmost / most recently active in Z-order).
    z_order: usize,
}

struct EnumState {
    foreground: HWND,
    next_z: usize,
    title_buf: Vec<u16>,
    class_buf: [u16; 64],
    best_by_pid: HashMap<u32, WindowCandidate>,
}

struct CoreWindowSearch {
    host_pid: u32,
    found_pid: Option<u32>,
    class_buf: [u16; 64],
}

/// Enumerates visible, unowned, non-cloaked top-level application windows and maps each
/// owning PID to its main [`WindowInfo`].
///
/// Filtering rules:
/// - Must be visible (`IsWindowVisible`) and unowned (`GetWindow(GW_OWNER)` is null).
/// - Excludes tool windows (`WS_EX_TOOLWINDOW`) unless `WS_EX_APPWINDOW` is also set.
/// - Excludes DWM-cloaked windows (`DWMWA_CLOAKED != 0`), such as windows on other virtual
///   desktops or suspended UWP frames.
/// - Must have a non-empty title or `WS_EX_APPWINDOW`.
/// - UWP `ApplicationFrameWindow` windows owned by `ApplicationFrameHost.exe` are
///   attributed to the PID of their `Windows.UI.Core.CoreWindow` child when present.
///
/// Multi-window tie-breaking rule (when one process owns multiple candidate windows):
/// 1. The current foreground window wins.
/// 2. Non-minimized (`!IsIconic`) windows win over minimized windows.
/// 3. Windows with a non-empty title win over untitled `WS_EX_APPWINDOW` windows.
/// 4. Larger bounding-rectangle area (`width * height`) wins.
/// 5. Earlier Z-order in `EnumWindows` (more recently active) breaks ties.
///
/// This function never calls `SendMessage`, so a hung window cannot block collection.
pub fn main_windows() -> HashMap<u32, WindowInfo> {
    // SAFETY: `GetForegroundWindow` has no preconditions.
    let foreground = unsafe { GetForegroundWindow() };

    let mut state = EnumState {
        foreground,
        next_z: 0,
        title_buf: vec![0u16; 512],
        class_buf: [0u16; 64],
        best_by_pid: HashMap::new(),
    };

    // SAFETY: `enum_windows_proc` only accesses `state` via `lparam` for the synchronous
    // duration of `EnumWindows`, and never unwinds across FFI.
    unsafe {
        EnumWindows(
            Some(enum_windows_proc),
            (&mut state as *mut EnumState) as LPARAM,
        );
    }

    state
        .best_by_pid
        .into_iter()
        .map(|(pid, cand)| (pid, cand.info))
        .collect()
}

unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if lparam == 0 {
        return FALSE;
    }
    // SAFETY: `lparam` is a valid mutable pointer to `EnumState` passed by `main_windows`.
    let state = unsafe { &mut *(lparam as *mut EnumState) };
    let z_order = state.next_z;
    state.next_z += 1;

    // SAFETY: `hwnd` is a top-level window handle supplied by `EnumWindows`.
    if unsafe { IsWindowVisible(hwnd) } == FALSE {
        return TRUE;
    }

    // Keep only unowned windows.
    // SAFETY: `hwnd` is a valid window handle.
    if !unsafe { GetWindow(hwnd, GW_OWNER) }.is_null() {
        return TRUE;
    }

    // SAFETY: `hwnd` is a valid window handle.
    let ex_style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
    let is_app_window = (ex_style & WS_EX_APPWINDOW) != 0;
    let is_tool_window = (ex_style & WS_EX_TOOLWINDOW) != 0;
    if is_tool_window && !is_app_window {
        return TRUE;
    }

    // Skip DWM-cloaked windows (suspended UWP apps, other virtual desktops).
    let mut cloaked: u32 = 0;
    // SAFETY: `cloaked` is a valid 4-byte output buffer for `DWMWA_CLOAKED`.
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED as u32,
            (&mut cloaked as *mut u32).cast::<c_void>(),
            size_of::<u32>() as u32,
        )
    };
    if hr == 0 && cloaked != 0 {
        return TRUE;
    }

    // `InternalGetWindowText` always reads the caption from kernel state. `GetWindowTextW`
    // would send `WM_GETTEXT` synchronously for windows of our own process, which can
    // deadlock once the UI thread waits on the sampler.
    // SAFETY: `state.title_buf` is writable for `state.title_buf.len()` `u16` elements.
    let title_len = unsafe {
        InternalGetWindowText(
            hwnd,
            state.title_buf.as_mut_ptr(),
            state.title_buf.len() as i32,
        )
    };
    let title_len = if title_len > 0 {
        (title_len as usize).min(state.title_buf.len())
    } else {
        0
    };
    if title_len == 0 && !is_app_window {
        return TRUE;
    }

    let mut pid: u32 = 0;
    // SAFETY: `hwnd` is valid and `pid` is writable.
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
    }
    if pid == 0 {
        return TRUE;
    }

    // Attribute UWP `ApplicationFrameWindow` frames to their inner `CoreWindow` process.
    if window_class_equals(hwnd, &mut state.class_buf, APP_FRAME_CLASS)
        && let Some(core_pid) = find_uwp_core_window_pid(hwnd, pid)
    {
        pid = core_pid;
    }

    let title: Arc<str> = if title_len > 0 {
        Arc::from(String::from_utf16_lossy(&state.title_buf[..title_len]))
    } else {
        Arc::from("")
    };

    // SAFETY: `hwnd` is a valid window handle.
    let hung = unsafe { IsHungAppWindow(hwnd) } != FALSE;
    // SAFETY: `hwnd` is a valid window handle.
    let is_minimized = unsafe { IsIconic(hwnd) } != FALSE;

    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: `hwnd` is valid and `rect` is writable.
    let area = if unsafe { GetWindowRect(hwnd, &mut rect) } != FALSE {
        rect_area(rect.left, rect.top, rect.right, rect.bottom)
    } else {
        0
    };

    let candidate = WindowCandidate {
        info: WindowInfo {
            hwnd: hwnd as isize,
            title,
            hung,
        },
        is_foreground: hwnd == state.foreground,
        is_minimized,
        has_title: title_len > 0,
        area,
        z_order,
    };

    match state.best_by_pid.get_mut(&pid) {
        Some(existing) => {
            if is_better_candidate(&candidate, existing) {
                *existing = candidate;
            }
        }
        None => {
            state.best_by_pid.insert(pid, candidate);
        }
    }

    TRUE
}

fn find_uwp_core_window_pid(frame_hwnd: HWND, host_pid: u32) -> Option<u32> {
    let mut search = CoreWindowSearch {
        host_pid,
        found_pid: None,
        class_buf: [0u16; 64],
    };
    // SAFETY: `enum_core_window_proc` only accesses `search` synchronously during
    // `EnumChildWindows` and does not unwind across FFI.
    unsafe {
        EnumChildWindows(
            frame_hwnd,
            Some(enum_core_window_proc),
            (&mut search as *mut CoreWindowSearch) as LPARAM,
        );
    }
    search.found_pid
}

unsafe extern "system" fn enum_core_window_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if lparam == 0 {
        return FALSE;
    }
    // SAFETY: `lparam` is a valid mutable pointer to `CoreWindowSearch`.
    let search = unsafe { &mut *(lparam as *mut CoreWindowSearch) };

    if window_class_equals(hwnd, &mut search.class_buf, CORE_WINDOW_CLASS) {
        let mut child_pid: u32 = 0;
        // SAFETY: `hwnd` is valid and `child_pid` is writable.
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut child_pid);
        }
        if child_pid != 0 && child_pid != search.host_pid {
            search.found_pid = Some(child_pid);
            return FALSE;
        }
    }

    TRUE
}

fn window_class_equals(hwnd: HWND, buf: &mut [u16], expected: &str) -> bool {
    // SAFETY: `hwnd` is valid and `buf` has space for `buf.len()` `u16` characters.
    let len = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if len <= 0 {
        return false;
    }
    let slice = &buf[..(len as usize).min(buf.len())];
    slice.iter().copied().eq(expected.encode_utf16())
}

fn rect_area(left: i32, top: i32, right: i32, bottom: i32) -> u64 {
    let width = i64::from(right).saturating_sub(i64::from(left)).max(0) as u64;
    let height = i64::from(bottom).saturating_sub(i64::from(top)).max(0) as u64;
    width.saturating_mul(height)
}

fn is_better_candidate(new: &WindowCandidate, current: &WindowCandidate) -> bool {
    let key = |c: &WindowCandidate| {
        (
            c.is_foreground,
            !c.is_minimized,
            c.has_title,
            c.area,
            std::cmp::Reverse(c.z_order),
        )
    };
    key(new) > key(current)
}

/// Assigns `window` and `app_root` for every process in `processes`.
///
/// Grouping rule:
/// - A process that owns a main window in `windows` is its own `app_root`.
/// - A process without a main window walks its `parent_pid` chain (accepting a parent only
///   when `parent.key.create_time < child.key.create_time` to reject reused PIDs, and
///   stopping on cycles). It inherits the `app_root` of its nearest ancestor that belongs to
///   the same app: same image name (case-insensitive), or both have known image paths in the
///   same install directory (parent folder of the executable, case-insensitive), or both have
///   the same package full name (case-insensitive).
/// - Otherwise, the process is its own `app_root`.
pub fn assign_app_roots(processes: &mut [ProcessStats], windows: &HashMap<u32, WindowInfo>) {
    let mut pid_to_idx: HashMap<u32, usize> = HashMap::with_capacity(processes.len());
    for (idx, proc_stats) in processes.iter_mut().enumerate() {
        proc_stats.window = windows.get(&proc_stats.key.pid).cloned();
        proc_stats.app_root = proc_stats.key;
        pid_to_idx.entry(proc_stats.key.pid).or_insert(idx);
    }

    // Resolve processes in ascending `create_time` order. Because every valid parent edge
    // satisfies `parent.create_time < child.create_time`, every valid ancestor already has
    // its final `app_root` assigned before its descendants are visited.
    let mut order: Vec<usize> = (0..processes.len()).collect();
    order.sort_by_key(|&idx| processes[idx].key.create_time);

    let mut visited: HashSet<usize> = HashSet::new();

    for idx in order {
        if processes[idx].window.is_some() {
            processes[idx].app_root = processes[idx].key;
            continue;
        }

        visited.clear();
        visited.insert(idx);

        let mut cur = idx;
        let mut inherited_root = processes[idx].key;

        loop {
            let parent_pid = processes[cur].parent_pid;
            if parent_pid == 0 {
                break;
            }
            let Some(&parent_idx) = pid_to_idx.get(&parent_pid) else {
                break;
            };
            if !visited.insert(parent_idx) {
                break;
            }
            // Reject reused PIDs: a real parent must have been created strictly earlier.
            if processes[parent_idx].key.create_time >= processes[cur].key.create_time {
                break;
            }

            if belongs_to_same_app(&processes[idx], &processes[parent_idx]) {
                inherited_root = processes[parent_idx].app_root;
                break;
            }

            cur = parent_idx;
        }

        processes[idx].app_root = inherited_root;
    }
}

fn belongs_to_same_app(child: &ProcessStats, ancestor: &ProcessStats) -> bool {
    if !child.name.is_empty() && eq_ignore_case(&child.name, &ancestor.name) {
        return true;
    }

    if let (Some(child_details), Some(anc_details)) =
        (child.details.as_deref(), ancestor.details.as_deref())
    {
        if let (Some(c_pkg), Some(a_pkg)) = (
            child_details.package_full_name.as_deref(),
            anc_details.package_full_name.as_deref(),
        ) && !c_pkg.is_empty()
            && eq_ignore_case(c_pkg, a_pkg)
        {
            return true;
        }

        if let (Some(c_path), Some(a_path)) = (
            child_details.image_path.as_deref(),
            anc_details.image_path.as_deref(),
        ) && same_install_dir(c_path, a_path)
        {
            return true;
        }
    }

    false
}

fn same_install_dir(path_a: &str, path_b: &str) -> bool {
    let Some(dir_a) = install_dir(path_a) else {
        return false;
    };
    let Some(dir_b) = install_dir(path_b) else {
        return false;
    };
    let to_wide = |dir: &str| -> Vec<u16> {
        dir.encode_utf16()
            .map(|c| {
                if c == u16::from(b'/') {
                    u16::from(b'\\')
                } else {
                    c
                }
            })
            .collect()
    };
    wide_eq_ignore_case(&to_wide(dir_a), &to_wide(dir_b))
}

/// Case-insensitive equality using the OS ordinal case table (full Unicode, not ASCII only).
fn eq_ignore_case(a: &str, b: &str) -> bool {
    if a.is_ascii() && b.is_ascii() {
        return a.eq_ignore_ascii_case(b);
    }
    let a: Vec<u16> = a.encode_utf16().collect();
    let b: Vec<u16> = b.encode_utf16().collect();
    wide_eq_ignore_case(&a, &b)
}

fn wide_eq_ignore_case(a: &[u16], b: &[u16]) -> bool {
    let (Ok(len_a), Ok(len_b)) = (i32::try_from(a.len()), i32::try_from(b.len())) else {
        return false;
    };
    // SAFETY: both pointers are valid for the given element counts; with explicit lengths
    // the strings need no NUL terminator.
    unsafe { CompareStringOrdinal(a.as_ptr(), len_a, b.as_ptr(), len_b, TRUE) == CSTR_EQUAL }
}

fn install_dir(path: &str) -> Option<&str> {
    let trimmed = path.strip_prefix(r"\\?\").unwrap_or(path);
    let sep = trimmed.rfind(['\\', '/'])?;
    let dir = trimmed[..sep].trim_end_matches(['\\', '/']);
    if dir.is_empty() { None } else { Some(dir) }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use crate::model::{IoCounters, IoRates, ProcessDetails, ProcessKey};

    use super::*;

    fn make_process(
        pid: u32,
        parent_pid: u32,
        create_time: u64,
        name: &str,
        image_path: Option<&str>,
        package: Option<&str>,
    ) -> ProcessStats {
        let details = if image_path.is_some() || package.is_some() {
            Some(Arc::new(ProcessDetails {
                image_path: image_path.map(Arc::from),
                command_line: None,
                file_info: None,
                package_full_name: package.map(Arc::from),
                complete: true,
            }))
        } else {
            None
        };
        let key = ProcessKey { pid, create_time };
        ProcessStats {
            key,
            parent_pid,
            session_id: 1,
            name: Arc::from(name),
            cpu_time: Duration::ZERO,
            cpu_percent: 0.0,
            private_bytes: 0,
            working_set: 0,
            peak_working_set: 0,
            handle_count: 0,
            thread_count: 1,
            suspended: false,
            io_total: IoCounters::default(),
            io_rates: IoRates::default(),
            gpu: None,
            window: None,
            details,
            app_root: ProcessKey {
                pid: 0,
                create_time: 0,
            },
        }
    }

    fn make_window(hwnd: isize, title: &str) -> WindowInfo {
        WindowInfo {
            hwnd,
            title: Arc::from(title),
            hung: false,
        }
    }

    #[test]
    fn chrome_like_tree_groups_under_browser_window() {
        let mut procs = vec![
            make_process(
                100,
                1,
                10,
                "explorer.exe",
                Some(r"C:\Windows\explorer.exe"),
                None,
            ),
            make_process(
                200,
                100,
                20,
                "chrome.exe",
                Some(r"C:\Program Files\Google\Chrome\Application\chrome.exe"),
                None,
            ),
            make_process(
                201,
                200,
                25,
                "chrome.exe",
                Some(r"C:\Program Files\Google\Chrome\Application\chrome.exe"),
                None,
            ),
            // Grandchild helper with a different exe name but same install directory.
            make_process(
                202,
                201,
                30,
                "chrome_crashpad.exe",
                Some(r"C:\Program Files\Google\Chrome\Application\chrome_crashpad.exe"),
                None,
            ),
        ];

        let mut windows = HashMap::new();
        windows.insert(100, make_window(1, "Desktop"));
        windows.insert(200, make_window(2, "New Tab - Chrome"));

        assign_app_roots(&mut procs, &windows);

        assert_eq!(procs[0].app_root, procs[0].key);
        assert_eq!(procs[1].app_root, procs[1].key);
        assert_eq!(
            procs[1].window.as_ref().unwrap().title.as_ref(),
            "New Tab - Chrome"
        );
        assert_eq!(procs[2].app_root, procs[1].key);
        assert_eq!(procs[3].app_root, procs[1].key);
    }

    #[test]
    fn explorer_launched_programs_do_not_group_under_explorer() {
        let mut procs = vec![
            make_process(
                100,
                1,
                10,
                "explorer.exe",
                Some(r"C:\Windows\explorer.exe"),
                None,
            ),
            // Windowless background app launched by explorer from another directory.
            make_process(
                300,
                100,
                50,
                "updater.exe",
                Some(r"C:\Program Files\Vendor\updater.exe"),
                None,
            ),
            // Windowless System32 tool launched by explorer: different directory from C:\Windows.
            make_process(
                301,
                100,
                60,
                "cmd.exe",
                Some(r"C:\Windows\System32\cmd.exe"),
                None,
            ),
        ];

        let mut windows = HashMap::new();
        windows.insert(100, make_window(1, "File Explorer"));

        assign_app_roots(&mut procs, &windows);

        assert_eq!(procs[0].app_root, procs[0].key);
        assert_eq!(procs[1].app_root, procs[1].key);
        assert_eq!(procs[2].app_root, procs[2].key);
    }

    #[test]
    fn child_with_own_window_starts_new_root() {
        let mut procs = vec![
            make_process(700, 1, 10, "app.exe", Some(r"C:\Apps\MyApp\app.exe"), None),
            make_process(
                701,
                700,
                20,
                "app.exe",
                Some(r"C:\Apps\MyApp\app.exe"),
                None,
            ),
            make_process(
                702,
                701,
                30,
                "app.exe",
                Some(r"C:\Apps\MyApp\app.exe"),
                None,
            ),
        ];
        let mut windows = HashMap::new();
        windows.insert(700, make_window(30, "Main Window"));
        windows.insert(701, make_window(31, "Second Window"));

        assign_app_roots(&mut procs, &windows);

        assert_eq!(procs[0].app_root, procs[0].key);
        assert_eq!(procs[1].app_root, procs[1].key);
        assert_eq!(procs[2].app_root, procs[1].key);
    }

    #[test]
    fn packaged_app_groups_by_package_full_name() {
        let pkg = "Microsoft.WindowsTerminal_1.20.0_x64__8wekyb3d8bbwe";
        let mut procs = vec![
            make_process(
                400,
                100,
                100,
                "WindowsTerminal.exe",
                Some(r"C:\Program Files\WindowsApps\WT\WindowsTerminal.exe"),
                Some(pkg),
            ),
            // Helper in a subdirectory with a different exe name, matched via package name.
            make_process(
                401,
                400,
                110,
                "OpenConsole.exe",
                Some(r"C:\Program Files\WindowsApps\WT\bin\OpenConsole.exe"),
                Some(pkg),
            ),
            // Unpackaged shell child launched inside the terminal stays its own root.
            make_process(
                402,
                401,
                120,
                "powershell.exe",
                Some(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"),
                None,
            ),
        ];

        let mut windows = HashMap::new();
        windows.insert(400, make_window(10, "Windows Terminal"));

        assign_app_roots(&mut procs, &windows);

        assert_eq!(procs[0].app_root, procs[0].key);
        assert_eq!(procs[1].app_root, procs[0].key);
        assert_eq!(procs[2].app_root, procs[2].key);
    }

    #[test]
    fn pid_reuse_rejects_younger_parent() {
        // Child (pid 501, t=50) thinks its parent is pid 500, but pid 500 was reused later (t=100).
        let mut procs = vec![
            make_process(500, 1, 100, "chrome.exe", None, None),
            make_process(501, 500, 50, "chrome.exe", None, None),
        ];

        let mut windows = HashMap::new();
        windows.insert(500, make_window(20, "New Chrome"));

        assign_app_roots(&mut procs, &windows);

        assert_eq!(procs[0].app_root, procs[0].key);
        // Must NOT inherit from reused PID 500.
        assert_eq!(procs[1].app_root, procs[1].key);
    }

    #[test]
    fn parent_cycles_and_self_parents_terminate_cleanly() {
        let mut procs = vec![
            // Self-parented process.
            make_process(600, 600, 10, "self.exe", None, None),
            // Two-node cycle with equal create_time.
            make_process(601, 602, 20, "loop.exe", None, None),
            make_process(602, 601, 20, "loop.exe", None, None),
            // Two-node cycle with differing create_time (603 -> 604 rejected, 604 -> 603 valid).
            make_process(603, 604, 30, "pair.exe", None, None),
            make_process(604, 603, 40, "pair.exe", None, None),
        ];

        assign_app_roots(&mut procs, &HashMap::new());

        assert_eq!(procs[0].app_root, procs[0].key);
        assert_eq!(procs[1].app_root, procs[1].key);
        assert_eq!(procs[2].app_root, procs[2].key);
        assert_eq!(procs[3].app_root, procs[3].key);
        assert_eq!(procs[4].app_root, procs[3].key);
    }

    #[test]
    fn window_candidate_tie_breaking_prefers_foreground_then_non_minimized_then_largest_then_z() {
        let base = |fg, min, titled, area, z| WindowCandidate {
            info: make_window(z as isize, if titled { "App" } else { "" }),
            is_foreground: fg,
            is_minimized: min,
            has_title: titled,
            area,
            z_order: z,
        };

        let big_bg = base(false, false, true, 1920 * 1080, 1);
        let small_fg = base(true, false, true, 800 * 600, 0);
        let small_bg = base(false, false, true, 400 * 300, 0);
        let minimized = base(false, true, true, 1920 * 1080, 0);
        let same_size_older = base(false, false, true, 1920 * 1080, 5);

        assert!(is_better_candidate(&small_fg, &big_bg));
        assert!(is_better_candidate(&big_bg, &small_bg));
        assert!(is_better_candidate(&small_bg, &minimized));
        assert!(is_better_candidate(&big_bg, &same_size_older));
    }

    #[test]
    fn non_ascii_case_variants_match() {
        assert!(same_install_dir(
            r"C:\Apps\CafÉ\a.exe",
            r"c:/apps/café\b.exe"
        ));
        assert!(!same_install_dir(
            r"C:\Apps\CafÉ\a.exe",
            r"C:\Apps\Cafe\a.exe"
        ));
        assert!(eq_ignore_case("ÉCOLE.exe", "école.EXE"));
        assert!(!eq_ignore_case("a.exe", "b.exe"));
    }

    #[test]
    fn live_main_windows_runs_without_panicking() {
        let windows = main_windows();
        for (&pid, info) in &windows {
            assert_ne!(pid, 0);
            assert_ne!(info.hwnd, 0);
        }
    }
}
