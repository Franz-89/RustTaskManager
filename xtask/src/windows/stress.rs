//! Windows side of `cargo xtask stress`: launching rtm, probing its message loop and driving
//! the CPU and memory load generators (child processes inside a kill-on-close job object).

use std::{
    alloc::{Layout, alloc_zeroed, dealloc},
    env, io,
    mem::size_of,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    process::{Child, Command, Stdio},
    ptr::null,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

use windows_sys::Win32::{
    Foundation::{HANDLE, HWND},
    System::{
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        },
        ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
        SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
        Threading::{ALL_PROCESSOR_GROUPS, GetActiveProcessorCount, GetProcessId},
    },
    UI::WindowsAndMessaging::{SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_NULL},
};

use super::{
    Clock, build_release, check_bool, counter, find_window, last_error, measure_launch,
    process_cpu_time, process_exited, read_machine,
};
use crate::settings::IsolatedSettings;
use crate::stress::{
    BASELINE_MS, Collector, Phase, RECOVERY_MS, SAMPLE_INTERVAL_MS, StressOptions, TIMEOUT_MS,
    phase_at,
};

const PAGE_BYTES: usize = 4096;
const STEP_BYTES: u64 = 256 * 1024 * 1024;
const MEMORY_LIMIT_PERCENT: u64 = 90;
const MEMORY_RESERVE_BYTES: u64 = 2 * 1024 * 1024 * 1024;

pub fn run(options: &StressOptions) -> Result<String, Box<dyn std::error::Error>> {
    let exe = match &options.exe {
        Some(path) => std::path::absolute(path)?,
        None => build_release()?,
    };
    if !exe.is_file() {
        return Err(format!("expected an executable file: {}", exe.display()).into());
    }
    let _isolated = IsolatedSettings::create(options.settings)?;
    let machine = read_machine()?;
    let clock = Clock::new()?;
    let job = KillOnCloseJob::new()?;
    let load_ms = u64::from(options.secs) * 1_000;
    let mut collector = Collector::default();
    let mut load = Load::default();

    let result = measure_launch(&exe, &clock, |process| {
        // Best effort: if the controller dies, the job also takes rtm down with it.
        job.add(process).ok();
        // SAFETY: The process handle stays open for the duration of the closure.
        let pid = unsafe { GetProcessId(process) };
        let window = find_window(pid)?.ok_or_else(|| io::Error::other("rtm window disappeared"))?;
        timeline(
            process,
            window,
            &clock,
            options,
            load_ms,
            machine.logical_processors,
            &job,
            &mut load,
            &mut collector,
        )
    });
    load.stop();
    result?;

    let mut loads = Vec::new();
    if options.cpu {
        loads.push("CPU");
    }
    if options.memory {
        loads.push("memory");
    }
    let title = format!(
        "Stress: {} load, {} s ({} logical processors)",
        loads.join(" + "),
        options.secs,
        machine.logical_processors
    );
    let mut text = collector.render(&title);
    text.push_str(&format!(
        "\nExecutable: `{}`. Settings: {}. Latency is the round trip of `SendMessageTimeoutW(WM_NULL)` every {SAMPLE_INTERVAL_MS} ms.\n",
        exe.display(),
        options.settings.describe()
    ));
    Ok(text)
}

#[allow(clippy::too_many_arguments)]
fn timeline(
    process: HANDLE,
    window: HWND,
    clock: &Clock,
    options: &StressOptions,
    load_ms: u64,
    logical_processors: u32,
    job: &KillOnCloseJob,
    load: &mut Load,
    collector: &mut Collector,
) -> io::Result<()> {
    let total_ms = BASELINE_MS + load_ms + RECOVERY_MS;
    let start = Instant::now();
    let mut next_tick = 0u64;
    let mut next_resource_ms = 1_000u64;
    let mut previous_cpu = process_cpu_time(process)?;
    let mut previous_wall = start;
    loop {
        let target = start + Duration::from_millis(next_tick);
        thread::sleep(target.saturating_duration_since(Instant::now()));
        let elapsed_ms = start.elapsed().as_millis() as u64;
        if elapsed_ms >= total_ms {
            return Ok(());
        }
        if process_exited(process, 0)? {
            return Err(io::Error::other("rtm exited during the stress test"));
        }
        let phase = phase_at(elapsed_ms, load_ms);
        match phase {
            Phase::Load if !load.started => load.start(options, job)?,
            Phase::Recovery if load.started => load.stop(),
            _ => {}
        }

        let began = counter()?;
        let mut ignored = 0usize;
        // SAFETY: The window handle belongs to the live rtm process; WM_NULL carries no
        // pointers and the result pointer refers to a writable local.
        let answered = unsafe {
            SendMessageTimeoutW(
                window,
                WM_NULL,
                0,
                0,
                SMTO_ABORTIFHUNG,
                TIMEOUT_MS,
                &mut ignored,
            )
        };
        let milliseconds = clock.elapsed_seconds(began)? * 1_000.0;
        collector.record_latency(phase, milliseconds, answered == 0);

        if elapsed_ms >= next_resource_ms {
            next_resource_ms += 1_000;
            let cpu_time = process_cpu_time(process)?;
            let now = Instant::now();
            let cpu = crate::report::cpu_percent(
                cpu_time - previous_cpu,
                now.duration_since(previous_wall).as_secs_f64(),
                logical_processors,
            );
            previous_cpu = cpu_time;
            previous_wall = now;
            collector.record_resources(phase, cpu, private_bytes(process)?);
        }
        // Skip ticks that were missed while a probe blocked, instead of bursting.
        let after = start.elapsed().as_millis() as u64;
        next_tick = (next_tick + SAMPLE_INTERVAL_MS)
            .max(after / SAMPLE_INTERVAL_MS * SAMPLE_INTERVAL_MS + SAMPLE_INTERVAL_MS);
    }
}

fn private_bytes(process: HANDLE) -> io::Result<u64> {
    let mut memory = PROCESS_MEMORY_COUNTERS_EX {
        cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..Default::default()
    };
    // SAFETY: The open handle refers to the measured process. The extended buffer has the
    // documented base layout and its full size is passed to the function.
    check_bool("GetProcessMemoryInfo", unsafe {
        GetProcessMemoryInfo(
            process,
            (&mut memory as *mut PROCESS_MEMORY_COUNTERS_EX).cast(),
            memory.cb,
        )
    })?;
    Ok(memory.PrivateUsage as u64)
}

/// Job object that kills every assigned process when its last handle closes, including when
/// the controller is interrupted with Ctrl+C or panics.
struct KillOnCloseJob(OwnedHandle);

impl KillOnCloseJob {
    fn new() -> io::Result<Self> {
        // SAFETY: Null attributes and name request an unnamed job with default security.
        let handle = unsafe { CreateJobObjectW(null(), null()) };
        if handle.is_null() {
            return Err(last_error("CreateJobObjectW"));
        }
        // SAFETY: CreateJobObjectW returned a new handle that this value now owns.
        let owned = unsafe { OwnedHandle::from_raw_handle(handle) };
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: The job handle is open and the buffer matches the info class and size.
        check_bool("SetInformationJobObject", unsafe {
            SetInformationJobObject(
                owned.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        })?;
        Ok(Self(owned))
    }

    fn add(&self, process: HANDLE) -> io::Result<()> {
        // SAFETY: Both handles are open; the caller keeps the process handle alive.
        check_bool("AssignProcessToJobObject", unsafe {
            AssignProcessToJobObject(self.0.as_raw_handle(), process)
        })
    }
}

/// Load generator children; killed on `stop` and when dropped.
#[derive(Default)]
struct Load {
    children: Vec<Child>,
    started: bool,
}

impl Load {
    fn start(&mut self, options: &StressOptions, job: &KillOnCloseJob) -> io::Result<()> {
        self.started = true;
        let me = env::current_exe()?;
        // The children stop by themselves slightly after the load, as a second safety net.
        let secs = (options.secs + 2).to_string();
        for (enabled, kind) in [(options.cpu, "burn"), (options.memory, "hog")] {
            if !enabled {
                continue;
            }
            let child = Command::new(&me)
                .args([kind, &secs])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .spawn()?;
            // Registered before the error check so Drop kills it even if assignment fails.
            let handle = child.as_raw_handle();
            self.children.push(child);
            job.add(handle)?;
        }
        Ok(())
    }

    fn stop(&mut self) {
        for child in &mut self.children {
            child.kill().ok();
            child.wait().ok();
        }
        self.children.clear();
    }
}

impl Drop for Load {
    fn drop(&mut self) {
        self.stop();
    }
}

/// CPU load: one busy-loop thread per logical processor at normal priority. It lives in a child
/// process rather than in xtask so that it can be killed cleanly and cannot slow the probe thread.
pub fn burn(secs: u32) {
    // The flag is never set: the controller kills this process when the load ends.
    static STOP: AtomicBool = AtomicBool::new(false);
    // SAFETY: All processor groups is a valid selector and the call takes no pointers.
    let count = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) }.max(1);
    for _ in 0..count {
        thread::spawn(|| {
            let mut value = 1u64;
            while !STOP.load(Ordering::Relaxed) {
                value = std::hint::black_box(
                    value
                        .wrapping_mul(6_364_136_223_846_793_005)
                        .wrapping_add(1),
                );
            }
        });
    }
    thread::sleep(Duration::from_secs(u64::from(secs)));
}

/// Memory load: allocates and touches 256 MB steps while physical memory in use stays under 90%
/// and the total held stays at least 2 GB below total physical memory. Stops at the first failure.
pub fn hog(secs: u32) {
    let deadline = Instant::now() + Duration::from_secs(u64::from(secs));
    let mut held: Vec<(*mut u8, Layout)> = Vec::new();
    let mut reason = "reached the 90% limit";
    loop {
        let Some((total, available)) = memory_status() else {
            reason = "GlobalMemoryStatusEx failed";
            break;
        };
        let used = total - available;
        let cap = total.saturating_sub(MEMORY_RESERVE_BYTES);
        let held_bytes = held.len() as u64 * STEP_BYTES;
        if (used + STEP_BYTES) * 100 > total * MEMORY_LIMIT_PERCENT {
            break;
        }
        if held_bytes + STEP_BYTES > cap {
            reason = "reached the total-minus-2-GB cap";
            break;
        }
        if Instant::now() >= deadline {
            reason = "time ran out";
            break;
        }
        let Ok(layout) = Layout::from_size_align(STEP_BYTES as usize, PAGE_BYTES) else {
            reason = "invalid layout";
            break;
        };
        // SAFETY: The layout has a non-zero size.
        let block = unsafe { alloc_zeroed(layout) };
        if block.is_null() {
            reason = "allocation failed";
            break;
        }
        for offset in (0..STEP_BYTES as usize).step_by(PAGE_BYTES) {
            // SAFETY: The offset is inside the block that was just allocated.
            unsafe { block.add(offset).write_volatile(0xA5) }; // commits the page
        }
        held.push((block, layout));
    }
    let in_use = memory_status().map_or(0, |(total, available)| (total - available) * 100 / total);
    eprintln!(
        "hog: holding {} MB, physical memory in use {in_use}% ({reason})",
        held.len() as u64 * STEP_BYTES / (1024 * 1024)
    );
    thread::sleep(deadline.saturating_duration_since(Instant::now()));
    for (block, layout) in held {
        // SAFETY: Each block was allocated above with exactly this layout and is freed once.
        unsafe { dealloc(block, layout) };
    }
}

fn memory_status() -> Option<(u64, u64)> {
    let mut status = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: The structure has its length set and is writable for the call.
    (unsafe { GlobalMemoryStatusEx(&mut status) } != 0 && status.ullTotalPhys > 0)
        .then_some((status.ullTotalPhys, status.ullAvailPhys))
}
