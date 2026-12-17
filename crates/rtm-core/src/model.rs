//! Data model shared by the collectors, the sampler and the UI.
//!
//! Everything here is plain data. A [`Snapshot`] is immutable once published and is
//! shared with the UI through an `Arc`, so the UI never waits for the sampler.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

/// One process instance. PIDs are reused by Windows, so the creation time is part of
/// the identity: two processes with the same PID and different creation times are
/// different processes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ProcessKey {
    pub pid: u32,
    /// Creation time as a FILETIME value (100 ns ticks since 1601-01-01 UTC).
    /// Zero for the System Idle Process and the System process.
    pub create_time: u64,
}

/// Cumulative I/O counters of a process, as reported by the kernel. They include
/// every kind of I/O (files, network, devices), not only disk.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IoCounters {
    pub read_bytes: u64,
    pub write_bytes: u64,
    pub other_bytes: u64,
    pub read_ops: u64,
    pub write_ops: u64,
    pub other_ops: u64,
}

/// I/O throughput computed from two consecutive [`IoCounters`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct IoRates {
    pub read_bytes_per_sec: f64,
    pub write_bytes_per_sec: f64,
    pub other_bytes_per_sec: f64,
}

/// GPU usage of one process, summed over its adapters.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GpuProcessStats {
    /// Busiest engine utilization, 0..=100 (same convention as Windows Task Manager).
    pub utilization_percent: f32,
    pub dedicated_bytes: u64,
    pub shared_bytes: u64,
}

/// The main top-level window of a process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowInfo {
    /// `HWND` value. Only meaningful while the window exists.
    pub hwnd: isize,
    pub title: Arc<str>,
    /// `IsHungAppWindow` reported the window as not responding.
    pub hung: bool,
}

/// Result of the Authenticode check of an executable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Signature {
    /// Not checked yet (the check runs last, at the lowest priority).
    Pending,
    Signed {
        signer: Arc<str>,
    },
    Unsigned,
    /// Signed, but the signature does not verify (tampered, revoked, untrusted root).
    Invalid,
    /// The check could not run (access denied, file gone).
    Unknown,
}

/// A small icon as premultiplied BGRA pixels, top-down rows. The UI turns it into a
/// bitmap once; the core has no UI dependency.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Icon {
    pub width: u32,
    pub height: u32,
    pub bgra: Box<[u8]>,
}

/// Facts about an executable file. Shared by every process running that file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileInfo {
    pub description: Option<Arc<str>>,
    pub company: Option<Arc<str>>,
    pub version: Option<Arc<str>>,
    pub icon: Option<Arc<Icon>>,
    pub signature: Signature,
}

/// Expensive per-process facts, computed once in the background and cached by
/// [`ProcessKey`]. Fields fill in stages: a newer `Arc<ProcessDetails>` replaces the
/// previous one when a stage completes. `None` means "not available" (access denied,
/// process gone) once `complete` is true, and "not computed yet" before.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProcessDetails {
    pub image_path: Option<Arc<str>>,
    pub command_line: Option<Arc<str>>,
    pub file_info: Option<Arc<FileInfo>>,
    /// Package full name for packaged (Store / MSIX) apps.
    pub package_full_name: Option<Arc<str>>,
    /// Every stage has run.
    pub complete: bool,
}

/// One process in a [`Snapshot`].
#[derive(Clone, Debug)]
pub struct ProcessStats {
    pub key: ProcessKey,
    pub parent_pid: u32,
    pub session_id: u32,
    /// Image name (for example `explorer.exe`), shared between snapshots.
    pub name: Arc<str>,
    /// Kernel + user time since the process started.
    pub cpu_time: Duration,
    /// Share of the whole machine, 0..=100. Zero in the first snapshot of a process.
    pub cpu_percent: f32,
    pub private_bytes: u64,
    pub working_set: u64,
    pub peak_working_set: u64,
    pub handle_count: u32,
    pub thread_count: u32,
    /// At least one thread exists and every thread is waiting to be resumed.
    pub suspended: bool,
    pub io_total: IoCounters,
    pub io_rates: IoRates,
    /// `None` when GPU statistics are unavailable for this process.
    pub gpu: Option<GpuProcessStats>,
    pub window: Option<WindowInfo>,
    /// `None` until the details worker has produced the first stage.
    pub details: Option<Arc<ProcessDetails>>,
    /// Root process of the app this process belongs to (itself when it is a root).
    /// Used by the "grouped by app" view.
    pub app_root: ProcessKey,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CpuStats {
    /// Whole machine, 0..=100.
    pub total_percent: f32,
    /// Kernel share of the whole machine, 0..=100.
    pub kernel_percent: f32,
    /// One value per logical processor, 0..=100.
    pub per_core_percent: Box<[f32]>,
    pub current_mhz: Option<u32>,
    pub max_mhz: Option<u32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MemoryStats {
    pub physical_total: u64,
    pub physical_available: u64,
    pub commit_total: u64,
    pub commit_limit: u64,
    pub paged_pool: u64,
    pub nonpaged_pool: u64,
    /// Memory held by the Memory Compression process, when it can be read.
    pub compressed: Option<u64>,
    /// Standby list (cache). Needs a privilege that may be missing.
    pub standby: Option<u64>,
    /// Modified list. Needs a privilege that may be missing.
    pub modified: Option<u64>,
    /// Pages read from disk per second to resolve page faults ("hard faults").
    /// `None` until a rate can be computed (first sample, or the counter is missing).
    pub hard_faults_per_sec: Option<f64>,
    /// Paging file space in use, summed over all paging files. Zero with
    /// `pagefile_total` when the system has no paging file or it cannot be read.
    pub pagefile_used: u64,
    /// Highest paging file use since boot, summed over all paging files.
    pub pagefile_peak: u64,
    /// Total size of all paging files.
    pub pagefile_total: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DiskStats {
    /// Physical disk name, for example `0 C: D:`.
    pub name: Arc<str>,
    pub read_bytes_per_sec: f64,
    pub write_bytes_per_sec: f64,
    /// Share of time the disk was busy, 0..=100.
    pub active_percent: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NetworkStats {
    /// Interface alias, for example `Ethernet` or `Wi-Fi`.
    pub name: Arc<str>,
    pub received_bytes_per_sec: f64,
    pub sent_bytes_per_sec: f64,
    pub link_speed_bits_per_sec: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GpuEngineStats {
    /// Engine type as Windows names it: `3D`, `Copy`, `Video Decode`, `Compute_0`…
    pub name: Arc<str>,
    pub utilization_percent: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GpuStats {
    pub name: Arc<str>,
    /// Busiest engine, 0..=100.
    pub utilization_percent: f32,
    pub engines: Box<[GpuEngineStats]>,
    pub dedicated_used: u64,
    pub dedicated_total: u64,
    pub shared_used: u64,
    pub shared_total: u64,
    pub temperature_celsius: Option<f32>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SystemStats {
    pub cpu: CpuStats,
    pub memory: MemoryStats,
    pub disks: Box<[DiskStats]>,
    pub network: Box<[NetworkStats]>,
    pub gpus: Box<[GpuStats]>,
    pub process_count: u32,
    pub thread_count: u32,
    pub handle_count: u32,
    pub uptime: Duration,
}

/// What the sampler collects on each tick.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SamplingMode {
    /// Processes, system counters, windows and details.
    #[default]
    Full,
    /// System counters only, for a hidden or minimized window (tray graph).
    SystemOnly,
}

/// One published sample. Immutable.
#[derive(Clone, Debug)]
pub struct Snapshot {
    /// Increases by one for every published snapshot.
    pub seq: u64,
    pub taken_at: Instant,
    /// Time since the previous snapshot; zero for the first one. Rates use it.
    pub elapsed: Duration,
    pub mode: SamplingMode,
    pub system: SystemStats,
    /// Sorted by PID. Empty in [`SamplingMode::SystemOnly`].
    pub processes: Vec<ProcessStats>,
    /// Processes that appeared since the previous snapshot.
    pub started: Vec<ProcessKey>,
    /// Processes that exited since the previous snapshot.
    pub exited: Vec<ProcessKey>,
}

impl Snapshot {
    /// Number of logical processors (at least 1), as seen by the per-core CPU graphs.
    pub fn logical_processors(&self) -> u32 {
        u32::try_from(self.system.cpu.per_core_percent.len())
            .unwrap_or(u32::MAX)
            .max(1)
    }

    /// Factor that turns `ProcessStats::cpu_percent` (share of the whole machine) into the
    /// displayed value: 1 as Windows does, or the logical processor count when 100% means
    /// one fully used logical core.
    pub fn cpu_scale(&self, per_core: bool) -> f32 {
        if per_core {
            self.logical_processors() as f32
        } else {
            1.0
        }
    }

    /// Looks a process up by PID (binary search: `processes` is sorted by PID).
    pub fn process(&self, pid: u32) -> Option<&ProcessStats> {
        self.processes
            .binary_search_by_key(&pid, |p| p.key.pid)
            .ok()
            .map(|i| &self.processes[i])
    }
}
