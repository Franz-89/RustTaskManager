//! CPU, memory, disk, network and GPU sampling.

mod cpu;
mod disk;
mod gpu;
mod memory;
mod network;

use std::time::{Duration, Instant};

use windows_sys::Win32::System::SystemInformation::GetTickCount64;

use crate::{
    model::{ProcessStats, SystemStats},
    process::ProcessHandles,
};

pub use cpu::set_frequency_measurement;
pub use memory::compressed_bytes;

/// Collects system counters and retains the baselines needed for rates.
pub struct SystemCollector {
    cpu: cpu::CpuCollector,
    memory: memory::MemoryCollector,
    disk: disk::DiskCollector,
    network: network::NetworkCollector,
    gpu: gpu::GpuCollector,
}

impl SystemCollector {
    /// Creates a collector with no sampling history.
    pub fn new() -> Self {
        Self {
            cpu: cpu::CpuCollector::new(),
            memory: memory::MemoryCollector::new(),
            disk: disk::DiskCollector::default(),
            network: network::NetworkCollector::default(),
            gpu: gpu::GpuCollector::default(),
        }
    }

    /// Samples system counters, using elapsed wall time to compute rates.
    ///
    /// A failed counter query leaves its values empty or at their defaults.
    /// The sampler supplies the process, thread and handle counts separately.
    /// On multi-group machines, Windows may return CPU times for the calling
    /// thread's processor group only. CPU totals then describe that group.
    pub fn sample(&mut self, elapsed: Duration) -> SystemStats {
        self.sample_timed(elapsed).0
    }

    /// Like [`Self::sample`], also returning the time spent in each part as
    /// `[cpu, memory, disk, network, gpu]`. Used by the cost benchmark.
    #[doc(hidden)]
    pub fn sample_timed(&mut self, elapsed: Duration) -> (SystemStats, [Duration; 5]) {
        // SAFETY: GetTickCount64 takes no arguments and returns system uptime in milliseconds.
        let uptime = Duration::from_millis(unsafe { GetTickCount64() });
        let mut times = [Duration::ZERO; 5];
        let mut start = Instant::now();
        let mut lap = |slot: usize| {
            let now = Instant::now();
            times[slot] = now - start;
            start = now;
        };
        let cpu = self.cpu.sample();
        lap(0);
        let memory = self.memory.sample(elapsed);
        lap(1);
        let disks = self.disk.sample(elapsed);
        lap(2);
        let network = self.network.sample(elapsed);
        lap(3);
        let gpus = self.gpu.sample(elapsed);
        lap(4);
        let stats = SystemStats {
            cpu,
            memory,
            disks,
            network,
            gpus,
            uptime,
            ..SystemStats::default()
        };
        (stats, times)
    }

    /// Samples per-process GPU usage when the GPU column is visible.
    ///
    /// Call once per visible sampling tick with the same elapsed time as the
    /// system sample. Usage starts at zero when collection first resumes.
    pub fn sample_processes(
        &mut self,
        processes: &mut [ProcessStats],
        handles: &mut ProcessHandles,
        elapsed: Duration,
    ) {
        self.gpu.sample_processes(processes, handles, elapsed);
    }
}

impl Default for SystemCollector {
    fn default() -> Self {
        Self::new()
    }
}

fn bytes_per_second(previous: u64, current: u64, seconds: f64) -> f64 {
    if seconds > 0.0 {
        current.saturating_sub(previous) as f64 / seconds
    } else {
        0.0
    }
}

fn utf16z(units: &[u16]) -> &[u16] {
    let len = units
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(units.len());
    &units[..len]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::ProcessCollector;
    use std::time::Instant;
    use windows_sys::Win32::System::Threading::{
        ALL_PROCESSOR_GROUPS, GetActiveProcessorCount, GetActiveProcessorGroupCount,
    };

    #[test]
    fn throughput_handles_resets_and_zero_elapsed() {
        assert_eq!(bytes_per_second(100, 300, 2.0), 100.0);
        assert_eq!(bytes_per_second(300, 100, 2.0), 0.0);
        assert_eq!(bytes_per_second(100, 300, 0.0), 0.0);
    }

    #[test]
    fn live_system_counters() {
        let mut collector = SystemCollector::new();
        let before = Instant::now();
        collector.sample(Duration::ZERO);
        std::thread::sleep(Duration::from_millis(20));
        let stats = collector.sample(before.elapsed());
        // SAFETY: The APIs take a valid processor group selector or no arguments.
        let (logical, groups) = unsafe {
            (
                GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) as usize,
                GetActiveProcessorGroupCount(),
            )
        };
        let count = stats.cpu.per_core_percent.len();
        if groups == 1 {
            assert_eq!(count, logical);
        } else {
            assert!((1..=logical).contains(&count));
        }
        let percent = |value| (0.0..=100.0).contains(&value);
        assert!(percent(stats.cpu.total_percent));
        assert!(percent(stats.cpu.kernel_percent));
        assert!(stats.cpu.kernel_percent <= stats.cpu.total_percent);
        assert!(stats.cpu.per_core_percent.iter().copied().all(percent));
        assert!(stats.memory.physical_total > 0);
        assert!(stats.memory.commit_total > 0);
        assert!(stats.memory.commit_limit >= stats.memory.commit_total);
        assert_eq!(
            (stats.process_count, stats.thread_count, stats.handle_count),
            (0, 0, 0)
        );
        assert!(stats.uptime > Duration::ZERO);
        assert!(stats.gpus.iter().all(|gpu| {
            percent(gpu.utilization_percent)
                && gpu
                    .engines
                    .iter()
                    .all(|engine| percent(engine.utilization_percent))
        }));

        let mut processes = ProcessCollector::new().sample().unwrap().processes;
        processes.retain(|process| process.key.pid == std::process::id());
        let mut handles = ProcessHandles::new();
        collector.sample_processes(&mut processes, &mut handles, Duration::ZERO);
        assert!(processes.iter().all(|process| {
            process
                .gpu
                .is_none_or(|gpu| percent(gpu.utilization_percent))
        }));
    }
}
