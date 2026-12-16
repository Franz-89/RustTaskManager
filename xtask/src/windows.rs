use std::{
    env, fs, io,
    mem::size_of,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{self, Path, PathBuf},
    process::Command,
    ptr::{null, null_mut},
    thread,
    time::{Duration, Instant},
};

pub mod single_instance;
pub mod stress;

use windows_sys::{
    Win32::{
        Foundation::{
            ERROR_NO_MORE_FILES, ERROR_SUCCESS, FILETIME, HANDLE, HWND, INVALID_HANDLE_VALUE,
            LPARAM, SYSTEMTIME, WAIT_OBJECT_0, WAIT_TIMEOUT,
        },
        Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation},
        System::{
            Com::{
                COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
            },
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
            Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
            ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
            Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW},
            SystemInformation::GetLocalTime,
            Threading::{
                ALL_PROCESSOR_GROUPS, GetActiveProcessorCount, GetCurrentProcess, GetProcessId,
                GetProcessTimes, OpenProcessToken, TerminateProcess, WaitForSingleObject,
            },
        },
        UI::{
            Shell::{
                SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
                ShellExecuteExW,
            },
            WindowsAndMessaging::{
                EnumWindows, FindWindowW, GetWindowThreadProcessId, IsWindow, IsWindowVisible,
                PostMessageW, SW_SHOWNORMAL, WM_CLOSE,
            },
        },
    },
    w,
};

use crate::{
    Options, Target,
    report::{LaunchStats, Machine, ResourceStats, WarmupStats, cpu_percent, render_markdown},
    settings::{IsolatedSettings, SettingsMode},
};

const WINDOW_TIMEOUT_SECONDS: f64 = 10.0;
const CLOSE_TIMEOUT_MS: u32 = 5_000;
const WINDOWS_VERSION_KEY: *const u16 = w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion");

pub fn benchmark(options: &Options) -> Result<String, Box<dyn std::error::Error>> {
    let exe = match &options.target {
        Target::Release => build_release()?,
        Target::Executable(path) => path::absolute(path)?,
        Target::TaskManager => {
            if !is_elevated()? {
                return Err("run cargo xtask bench --taskmgr from an elevated terminal".into());
            }
            if task_manager_running()? {
                return Err(
                    "close all running instances of Task Manager before benchmarking".into(),
                );
            }
            PathBuf::from(r"C:\Windows\System32\Taskmgr.exe")
        }
    };
    let metadata =
        fs::metadata(&exe).map_err(|error| format!("could not read {}: {error}", exe.display()))?;
    if !metadata.is_file()
        || !exe
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    {
        return Err(format!("expected an executable file: {}", exe.display()).into());
    }

    let settings_mode = match options.target {
        Target::TaskManager => None,
        _ => Some(options.settings),
    };
    let machine = read_machine()?;
    let _com = ComApartment::initialize()?;
    let clock = Clock::new()?;
    let mut launch_times = Vec::new();
    let mut resources = ResourceStats::default();

    for run in 1..=options.runs {
        let _isolated = settings_mode
            .map(IsolatedSettings::create)
            .transpose()?
            .flatten();
        let run_result = measure_launch(&exe, &clock, |process| {
            if run == options.runs {
                resources = sample_resources(
                    process,
                    options.warmup,
                    options.secs,
                    machine.logical_processors,
                )?;
            }
            Ok(())
        });
        launch_times.push(run_result.map_err(|error| format!("run {run}: {error}"))?);
        if run < options.runs {
            thread::sleep(Duration::from_secs(1));
        }
    }

    let launches = LaunchStats::from_milliseconds(&mut launch_times).expect("at least one run");
    Ok(render_markdown(
        &machine,
        &exe.display().to_string(),
        metadata.len(),
        &launches,
        &resources,
        &settings_mode.map_or_else(
            || "not applicable (Task Manager)".into(),
            SettingsMode::describe,
        ),
    ))
}

fn build_release() -> Result<PathBuf, Box<dyn std::error::Error>> {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = manifest_dir
        .parent()
        .expect("xtask is inside the workspace");
    let cargo = env::var_os("CARGO").unwrap_or_else(|| env!("CARGO").into());
    let status = Command::new(cargo)
        .args(["build", "--release", "-p", "rtm"])
        .current_dir(root)
        .status()?;
    if !status.success() {
        return Err(format!("cargo build --release -p rtm failed ({status})").into());
    }
    Ok(root.join("target").join("release").join("rtm.exe"))
}

struct ComApartment;

impl ComApartment {
    fn initialize() -> io::Result<Self> {
        // SAFETY: Reserved pointer is null. The matching uninitialization runs on this thread.
        let result = unsafe {
            CoInitializeEx(
                null(),
                (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
            )
        };
        if result < 0 {
            return Err(io::Error::other(format!(
                "CoInitializeEx failed (HRESULT {result:#010x})"
            )));
        }
        Ok(Self)
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        // SAFETY: This guard balances a successful CoInitializeEx on the benchmark thread.
        unsafe { CoUninitialize() };
    }
}

struct Clock {
    ticks_per_second: f64,
}

impl Clock {
    fn new() -> io::Result<Self> {
        let mut frequency = 0;
        // SAFETY: The pointer refers to a writable 64-bit frequency.
        check_bool("QueryPerformanceFrequency", unsafe {
            QueryPerformanceFrequency(&mut frequency)
        })?;
        Ok(Self {
            ticks_per_second: frequency as f64,
        })
    }

    fn elapsed_seconds(&self, start: i64) -> io::Result<f64> {
        Ok((counter()? - start) as f64 / self.ticks_per_second)
    }
}

fn counter() -> io::Result<i64> {
    let mut ticks = 0;
    // SAFETY: The pointer refers to a writable 64-bit counter.
    check_bool("QueryPerformanceCounter", unsafe {
        QueryPerformanceCounter(&mut ticks)
    })?;
    Ok(ticks)
}

fn measure_launch(
    exe: &Path,
    clock: &Clock,
    sample: impl FnOnce(HANDLE) -> io::Result<()>,
) -> io::Result<f64> {
    let wide_exe: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpFile: wide_exe.as_ptr(),
        nShow: SW_SHOWNORMAL,
        ..Default::default()
    };
    let start = counter()?;
    // SAFETY: The structure has the correct size and the file string lives through the call.
    check_bool("ShellExecuteExW", unsafe { ShellExecuteExW(&mut info) })?;
    if info.hProcess.is_null() {
        return Err(io::Error::other(
            "the shell did not return a new process handle",
        ));
    }
    // SAFETY: SEE_MASK_NOCLOSEPROCESS transfers the returned handle to the caller.
    let process = unsafe { OwnedHandle::from_raw_handle(info.hProcess) };
    let handle = process.as_raw_handle();
    let mut window = None;
    let measurement = (|| {
        // SAFETY: The process handle stays open throughout the measurement.
        let pid = unsafe { GetProcessId(handle) };
        if pid == 0 {
            return Err(last_error("GetProcessId"));
        }
        let (found, milliseconds) = wait_for_window(handle, pid, clock, start)?;
        window = Some((found, pid));
        sample(handle)?;
        Ok(milliseconds)
    })();

    match (measurement, close_process(handle, window)) {
        (Ok(milliseconds), Ok(())) => Ok(milliseconds),
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(cleanup)) => Err(io::Error::other(format!(
            "{error}; process cleanup also failed: {cleanup}"
        ))),
    }
}

fn wait_for_window(handle: HANDLE, pid: u32, clock: &Clock, start: i64) -> io::Result<(HWND, f64)> {
    loop {
        if process_exited(handle, 0)? {
            return Err(io::Error::other("process exited before showing a window"));
        }
        let window = find_window(pid)?;
        let elapsed = clock.elapsed_seconds(start)?;
        if elapsed >= WINDOW_TIMEOUT_SECONDS {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "no visible top-level window within 10 seconds",
            ));
        }
        if let Some(window) = window {
            return Ok((window, elapsed * 1_000.0));
        }
        thread::sleep(Duration::from_millis(1));
    }
}

struct WindowSearch {
    pid: u32,
    window: HWND,
}

fn find_window(pid: u32) -> io::Result<Option<HWND>> {
    // IME overlays can be visible top-level windows of the measured process.
    // Only the scoped main class represents the first visible frame.
    if let Ok(scope) = env::var("RTM_INSTANCE_SCOPE")
        && scope.starts_with("bench-")
    {
        let class: Vec<_> = format!("RustTaskManagerWindow.{scope}\0")
            .encode_utf16()
            .collect();
        // SAFETY: class is terminated, and the handle is revalidated before use.
        let window = unsafe { FindWindowW(class.as_ptr(), null()) };
        // SAFETY: The visibility query accepts a potentially stale handle.
        return Ok((!window.is_null()
            && window_pid(window) == pid
            && unsafe { IsWindowVisible(window) } != 0)
            .then_some(window));
    }
    let mut search = WindowSearch {
        pid,
        window: null_mut(),
    };
    // SAFETY: EnumWindows calls back synchronously and the context remains valid for the call.
    let completed = unsafe {
        EnumWindows(
            Some(visit_window),
            (&mut search as *mut WindowSearch) as LPARAM,
        )
    };
    if !search.window.is_null() {
        Ok(Some(search.window))
    } else {
        check_bool("EnumWindows", completed)?;
        Ok(None)
    }
}

unsafe extern "system" fn visit_window(window: HWND, context: LPARAM) -> i32 {
    // SAFETY: find_window passes a unique pointer to a live WindowSearch for this callback.
    let search = unsafe { &mut *(context as *mut WindowSearch) };
    // SAFETY: EnumWindows supplied the window handle.
    let visible = unsafe { IsWindowVisible(window) } != 0;
    if visible && window_pid(window) == search.pid {
        search.window = window;
        return 0;
    }
    1
}

fn window_pid(window: HWND) -> u32 {
    let mut pid = 0;
    // SAFETY: The PID output is writable. An invalid or expired HWND is rejected by Win32.
    unsafe { GetWindowThreadProcessId(window, &mut pid) };
    pid
}

fn close_process(handle: HANDLE, window: Option<(HWND, u32)>) -> io::Result<()> {
    if process_exited(handle, 0)? {
        return Ok(());
    }
    if let Some((window, pid)) = window {
        // SAFETY: IsWindow accepts a possibly stale HWND. Recheck ownership before posting.
        if unsafe { IsWindow(window) } != 0 && window_pid(window) == pid {
            // SAFETY: The window still belongs to the measured process and WM_CLOSE takes no pointers.
            unsafe { PostMessageW(window, WM_CLOSE, 0, 0) };
        }
        if process_exited(handle, CLOSE_TIMEOUT_MS)? {
            return Ok(());
        }
    }

    // SAFETY: This is the owned handle returned for the launched process.
    let terminated = unsafe { TerminateProcess(handle, 1) };
    if terminated == 0 {
        let error = last_error("TerminateProcess");
        if !process_exited(handle, 0)? {
            return Err(error);
        }
    }
    if !process_exited(handle, CLOSE_TIMEOUT_MS)? {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "process did not exit after TerminateProcess",
        ));
    }
    Ok(())
}

fn process_exited(handle: HANDLE, timeout_ms: u32) -> io::Result<bool> {
    // SAFETY: The caller keeps the process handle open throughout the wait.
    match unsafe { WaitForSingleObject(handle, timeout_ms) } {
        WAIT_OBJECT_0 => Ok(true),
        WAIT_TIMEOUT => Ok(false),
        _ => Err(last_error("WaitForSingleObject")),
    }
}

fn sample_resources(
    handle: HANDLE,
    warmup_seconds: u32,
    seconds: u32,
    logical_processors: u32,
) -> io::Result<ResourceStats> {
    let mut stats = ResourceStats::default();
    let mut warmup = WarmupStats::default();
    let mut previous = process_cpu_time(handle)?;
    let mut previous_wall = Instant::now();

    for second in 0..warmup_seconds + seconds {
        let deadline = previous_wall + Duration::from_secs(1);
        thread::sleep(deadline.saturating_duration_since(Instant::now()));
        if process_exited(handle, 0)? {
            return Err(io::Error::other("process exited while sampling resources"));
        }

        let cpu_time = process_cpu_time(handle)?;
        let now = Instant::now();
        let normalized_cpu = cpu_percent(
            cpu_time - previous,
            now.duration_since(previous_wall).as_secs_f64(),
            logical_processors,
        );
        previous = cpu_time;
        previous_wall = now;

        let mut memory = PROCESS_MEMORY_COUNTERS_EX {
            cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            ..Default::default()
        };
        // SAFETY: The open handle refers to the measured process. The extended buffer has the
        // documented base layout and its full size is passed to the function.
        check_bool("GetProcessMemoryInfo", unsafe {
            GetProcessMemoryInfo(
                handle,
                (&mut memory as *mut PROCESS_MEMORY_COUNTERS_EX).cast(),
                memory.cb,
            )
        })?;
        let (private, working_set) = (memory.PrivateUsage as u64, memory.WorkingSetSize as u64);
        if second < warmup_seconds {
            warmup.record(private, working_set, normalized_cpu);
        } else {
            stats.record(private, working_set, normalized_cpu);
        }
    }
    if warmup_seconds > 0 {
        stats.set_warmup(warmup);
    }
    Ok(stats)
}

fn process_cpu_time(handle: HANDLE) -> io::Result<u64> {
    let mut created = FILETIME::default();
    let mut exited = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: The open process handle and four separate writable FILETIME buffers are valid.
    check_bool("GetProcessTimes", unsafe {
        GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user)
    })?;
    let ticks =
        |value: FILETIME| (u64::from(value.dwHighDateTime) << 32) | u64::from(value.dwLowDateTime);
    Ok(ticks(kernel) + ticks(user))
}

fn is_elevated() -> io::Result<bool> {
    let mut token = null_mut();
    // SAFETY: GetCurrentProcess returns a process pseudo-handle and token is writable.
    check_bool("OpenProcessToken", unsafe {
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)
    })?;
    // SAFETY: OpenProcessToken returned an owned token handle on success.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut elevation = TOKEN_ELEVATION::default();
    let mut returned = 0;
    // SAFETY: The token is open and both output buffers have the documented sizes.
    check_bool("GetTokenInformation", unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenElevation,
            (&mut elevation as *mut TOKEN_ELEVATION).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        )
    })?;
    Ok(elevation.TokenIsElevated != 0)
}

fn task_manager_running() -> io::Result<bool> {
    // SAFETY: TH32CS_SNAPPROCESS requests a system-wide snapshot and ignores the PID argument.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(last_error("CreateToolhelp32Snapshot"));
    }
    // SAFETY: A successful snapshot returns a handle owned by the caller.
    let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: The snapshot is open and the writable entry declares its size.
    let mut present = unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) };
    while present != 0 {
        let end = entry
            .szExeFile
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(entry.szExeFile.len());
        if String::from_utf16_lossy(&entry.szExeFile[..end]).eq_ignore_ascii_case("taskmgr.exe") {
            return Ok(true);
        }
        // SAFETY: The snapshot is open and the entry remains writable.
        present = unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) };
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
        Ok(false)
    } else {
        Err(io::Error::other(format!(
            "process snapshot enumeration failed: {error}"
        )))
    }
}

fn read_machine() -> io::Result<Machine> {
    let mut local_time = SYSTEMTIME::default();
    // SAFETY: The date buffer is writable, and all processor groups is a valid selector.
    let logical_processors = unsafe {
        GetLocalTime(&mut local_time);
        GetActiveProcessorCount(ALL_PROCESSOR_GROUPS)
    };
    if logical_processors == 0 {
        return Err(last_error("GetActiveProcessorCount"));
    }
    let mut ubr = 0_u32;
    let mut length = size_of::<u32>() as u32;
    // SAFETY: The registry paths are terminated and the output is a writable DWORD.
    check_registry("UBR", unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            WINDOWS_VERSION_KEY,
            w!("UBR"),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&mut ubr as *mut u32).cast(),
            &mut length,
        )
    })?;
    let build = registry_string(WINDOWS_VERSION_KEY, w!("CurrentBuild"), "CurrentBuild")?;
    let cpu_name = registry_string(
        w!("HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0"),
        w!("ProcessorNameString"),
        "ProcessorNameString",
    )?;
    Ok(Machine {
        date: format!(
            "{:04}-{:02}-{:02}",
            local_time.wYear, local_time.wMonth, local_time.wDay
        ),
        cpu_name: cpu_name.trim().to_owned(),
        logical_processors,
        windows_build: format!("{build}.{ubr}"),
    })
}

fn registry_string(key: *const u16, value: *const u16, label: &str) -> io::Result<String> {
    let mut length = 0;
    // SAFETY: Both callers pass static, terminated names. A null data pointer queries the size.
    check_registry(label, unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key,
            value,
            RRF_RT_REG_SZ,
            null_mut(),
            null_mut(),
            &mut length,
        )
    })?;
    let mut buffer = vec![0_u16; (length as usize).div_ceil(size_of::<u16>())];
    // SAFETY: The same names remain valid and the buffer can hold at least length bytes.
    check_registry(label, unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key,
            value,
            RRF_RT_REG_SZ,
            null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut length,
        )
    })?;
    let end = buffer
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(buffer.len());
    Ok(String::from_utf16_lossy(&buffer[..end]))
}

fn check_registry(value: &str, status: u32) -> io::Result<()> {
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        let error = io::Error::from_raw_os_error(status as i32);
        Err(io::Error::other(format!(
            "could not read registry value {value}: {error}"
        )))
    }
}

fn check_bool(operation: &str, success: i32) -> io::Result<()> {
    if success == 0 {
        Err(last_error(operation))
    } else {
        Ok(())
    }
}

fn last_error(operation: &str) -> io::Error {
    io::Error::other(format!(
        "{operation} failed: {}",
        io::Error::last_os_error()
    ))
}
