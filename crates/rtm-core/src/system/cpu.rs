use std::{
    ptr,
    time::{Duration, Instant},
};

use windows_sys::Win32::System::{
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

pub(super) struct CpuCollector {
    buffer: AlignedBuffer,
    previous: Vec<CpuTimes>,
    frequency_buffer: Vec<PROCESSOR_POWER_INFORMATION>,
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

    fn refresh_frequency(&mut self) {
        let now = Instant::now();
        if self
            .frequency_read_at
            .is_some_and(|last| now - last < Duration::from_secs(2))
        {
            return;
        }
        self.frequency_read_at = Some(now);
        self.current_mhz = None;
        self.max_mhz = None;
        // SAFETY: ALL_PROCESSOR_GROUPS is a valid selector and there are no pointers.
        let count = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) } as usize;
        self.frequency_buffer.clear();
        self.frequency_buffer
            .resize(count, PROCESSOR_POWER_INFORMATION::default());
        let Ok(bytes) = u32::try_from(size_of_val(self.frequency_buffer.as_slice())) else {
            return;
        };
        if bytes == 0 {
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
            let mut total_current = 0_u64;
            let mut valid = 0_u64;
            for entry in self
                .frequency_buffer
                .iter()
                .filter(|entry| entry.MaxMhz != 0)
            {
                total_current += u64::from(entry.CurrentMhz);
                valid += 1;
                self.max_mhz = Some(self.max_mhz.unwrap_or(0).max(entry.MaxMhz));
            }
            self.current_mhz = total_current
                .checked_div(valid)
                .map(|average| average as u32);
        }
    }
}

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
