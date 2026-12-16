use std::{
    ptr,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use windows_sys::Win32::System::{
    Performance::{
        PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE, PDH_FMT_DOUBLE,
        PDH_HCOUNTER, PDH_HQUERY, PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData,
        PdhGetFormattedCounterValue, PdhOpenQueryW,
    },
    Power::{CallNtPowerInformation, PROCESSOR_POWER_INFORMATION, ProcessorInformation},
    Threading::{ALL_PROCESSOR_GROUPS, GetActiveProcessorCount},
};

use crate::{
    model::CpuStats,
    nt::{
        AlignedBuffer, SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION,
        SystemProcessorPerformanceInformation, query_system_information,
    },
};

type CpuTimes = SystemProcessorPerformanceInformation;

const FREQUENCY_INTERVAL: Duration = Duration::from_secs(2);

/// Whether the current speed is measured. Opening the PDH counter loads the
/// English counter names (about 5.5 MB private, 0.3 s), so it is done only
/// while something displays the speed. Otherwise the speed reads as the maximum.
static MEASURE_FREQUENCY: AtomicBool = AtomicBool::new(false);

/// Enables or disables the measurement of the current CPU speed.
pub fn set_frequency_measurement(enabled: bool) {
    MEASURE_FREQUENCY.store(enabled, Ordering::Relaxed);
}

pub(super) struct CpuCollector {
    buffer: AlignedBuffer,
    previous: Vec<CpuTimes>,
    frequency_buffer: Vec<PROCESSOR_POWER_INFORMATION>,
    performance: Option<PerformanceCounter>,
    performance_failed: bool,
    frequency_read_at: Option<Instant>,
    current_mhz: Option<u32>,
    max_mhz: Option<u32>,
}

impl CpuCollector {
    pub(super) fn new() -> Self {
        // SAFETY: ALL_PROCESSOR_GROUPS is a valid selector and there are no pointers.
        let count = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) } as usize;
        Self {
            buffer: AlignedBuffer::with_capacity(count * size_of::<CpuTimes>()),
            previous: Vec::with_capacity(count),
            frequency_buffer: vec![PROCESSOR_POWER_INFORMATION::default(); count],
            performance: None,
            performance_failed: false,
            frequency_read_at: None,
            current_mhz: None,
            max_mhz: None,
        }
    }

    pub(super) fn sample(&mut self) -> CpuStats {
        self.refresh_frequency();
        let mut stats = CpuStats {
            current_mhz: self.current_mhz,
            max_mhz: self.max_mhz,
            ..CpuStats::default()
        };
        let Ok(len) =
            query_system_information(SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION, &mut self.buffer)
        else {
            self.previous.clear();
            return stats;
        };
        if !len.is_multiple_of(size_of::<CpuTimes>()) {
            self.previous.clear();
            return stats;
        }
        // This class can return only the calling thread's current processor group
        // on multi-group systems. Report all records the kernel actually returned.
        let count = len / size_of::<CpuTimes>();
        // SAFETY: The buffer is 8-byte aligned, initialized for len bytes, and all
        // fields of CpuTimes are integers. The slice covers exactly those bytes.
        let times = unsafe {
            std::slice::from_raw_parts(self.buffer.as_bytes().as_ptr().cast::<CpuTimes>(), count)
        };
        if self.previous.len() != count {
            self.previous.clear();
            self.previous.extend_from_slice(times);
            stats.per_core_percent = vec![0.0; count].into_boxed_slice();
            return stats;
        }
        let mut total = CpuDelta::default();
        stats.per_core_percent = times
            .iter()
            .zip(&mut self.previous)
            .map(|(&current, previous)| {
                let delta = CpuDelta::between(*previous, current);
                *previous = current;
                total.kernel += delta.kernel;
                total.idle += delta.idle;
                total.user += delta.user;
                delta.busy_percent()
            })
            .collect();
        stats.total_percent = total.busy_percent();
        stats.kernel_percent = total.percent(total.kernel - total.idle);
        stats
    }

    /// Percentage of the nominal speed, if it is being measured and available.
    fn measure_performance(&mut self) -> Option<f64> {
        if !MEASURE_FREQUENCY.load(Ordering::Relaxed) {
            self.performance = None;
            self.performance_failed = false;
            return None;
        }
        if self.performance.is_none() && !self.performance_failed {
            self.performance = PerformanceCounter::open();
            self.performance_failed = self.performance.is_none();
        }
        self.performance
            .as_mut()
            .and_then(PerformanceCounter::sample)
    }

    fn refresh_frequency(&mut self) {
        let now = Instant::now();
        if self
            .frequency_read_at
            .is_some_and(|last| now - last < FREQUENCY_INTERVAL)
        {
            return;
        }
        self.frequency_read_at = Some(now);
        self.max_mhz = None;
        let performance = self.measure_performance();
        // SAFETY: ALL_PROCESSOR_GROUPS is a valid selector and there are no pointers.
        let count = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) } as usize;
        self.frequency_buffer.clear();
        self.frequency_buffer
            .resize(count, PROCESSOR_POWER_INFORMATION::default());
        let Ok(bytes) = u32::try_from(size_of_val(self.frequency_buffer.as_slice())) else {
            self.current_mhz = None;
            return;
        };
        if bytes == 0 {
            self.current_mhz = None;
            return;
        }
        // SAFETY: This level has no input and the buffer is writable for bytes bytes.
        let status = unsafe {
            CallNtPowerInformation(
                ProcessorInformation,
                ptr::null(),
                0,
                self.frequency_buffer.as_mut_ptr().cast(),
                bytes,
            )
        };
        if status >= 0 {
            self.max_mhz = self
                .frequency_buffer
                .iter()
                .map(|entry| entry.MaxMhz)
                .filter(|&mhz| mhz != 0)
                .max();
        }
        self.current_mhz = self
            .max_mhz
            .map(|max| (f64::from(max) * performance.unwrap_or(100.0) / 100.0).round() as u32);
    }
}

/// `\Processor Information(_Total)\% Processor Performance`, opened once and
/// collected every [`FREQUENCY_INTERVAL`]. The value is relative to the nominal
/// frequency and exceeds 100 while the CPU boosts.
struct PerformanceCounter {
    query: PDH_HQUERY,
    counter: PDH_HCOUNTER,
}

impl PerformanceCounter {
    fn open() -> Option<Self> {
        let mut query = std::ptr::null_mut();
        // SAFETY: A null data source selects the live system and query is writable.
        if unsafe { PdhOpenQueryW(std::ptr::null(), 0, &mut query) } != 0 {
            return None;
        }
        let path: Vec<u16> = "\\Processor Information(_Total)\\% Processor Performance\0"
            .encode_utf16()
            .collect();
        let mut counter = std::ptr::null_mut();
        // SAFETY: query is open, path is NUL-terminated and counter is writable.
        let added = unsafe { PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut counter) };
        // SAFETY: query is open; the first collection only establishes the baseline.
        if added != 0 || unsafe { PdhCollectQueryData(query) } != 0 {
            // SAFETY: query is open and not used afterwards.
            unsafe { PdhCloseQuery(query) };
            return None;
        }
        Some(Self { query, counter })
    }

    /// Percentage of the nominal frequency since the previous call.
    fn sample(&mut self) -> Option<f64> {
        // SAFETY: query is open.
        if unsafe { PdhCollectQueryData(self.query) } != 0 {
            return None;
        }
        // SAFETY: PDH_FMT_COUNTERVALUE is plain data, so zeroed is valid.
        let mut value: PDH_FMT_COUNTERVALUE = unsafe { std::mem::zeroed() };
        // SAFETY: counter belongs to the open query and value is writable.
        let status = unsafe {
            PdhGetFormattedCounterValue(
                self.counter,
                PDH_FMT_DOUBLE,
                std::ptr::null_mut(),
                &mut value,
            )
        };
        if status != 0 || !matches!(value.CStatus, PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA) {
            return None;
        }
        // SAFETY: PDH_FMT_DOUBLE was requested and the status is valid.
        let percent = unsafe { value.Anonymous.doubleValue };
        (percent.is_finite() && percent > 0.0).then_some(percent)
    }
}

impl Drop for PerformanceCounter {
    fn drop(&mut self) {
        // SAFETY: query is open and owned by self.
        unsafe { PdhCloseQuery(self.query) };
    }
}

// SAFETY: PDH handles are plain tokens; the counter is only used from the sampler thread.
unsafe impl Send for PerformanceCounter {}

#[derive(Default)]
struct CpuDelta {
    kernel: f64,
    idle: f64,
    user: f64,
}

impl CpuDelta {
    fn between(previous: CpuTimes, current: CpuTimes) -> Self {
        let delta = |previous: i64, current: i64| current.saturating_sub(previous).max(0) as f64;
        let kernel = delta(previous.kernel_time, current.kernel_time);
        Self {
            kernel,
            idle: delta(previous.idle_time, current.idle_time).min(kernel),
            user: delta(previous.user_time, current.user_time),
        }
    }

    fn busy_percent(&self) -> f32 {
        self.percent(self.kernel - self.idle + self.user)
    }

    fn percent(&self, ticks: f64) -> f32 {
        let total = self.kernel + self.user;
        if total > 0.0 {
            (100.0 * ticks / total).clamp(0.0, 100.0) as f32
        } else {
            0.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_is_part_of_kernel_time() {
        let zero = CpuTimes {
            idle_time: 0,
            kernel_time: 0,
            user_time: 0,
            dpc_time: 0,
            interrupt_time: 0,
            interrupt_count: 0,
        };
        let current = CpuTimes {
            idle_time: 30,
            kernel_time: 80,
            user_time: 20,
            ..zero
        };
        let delta = CpuDelta::between(zero, current);
        assert_eq!(delta.busy_percent(), 70.0);
        assert_eq!(delta.percent(delta.kernel - delta.idle), 50.0);
        assert_eq!(CpuDelta::between(current, zero).busy_percent(), 0.0);
    }
}
