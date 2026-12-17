use std::{
    mem::offset_of,
    ptr,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use windows_sys::Win32::System::{
    Power::{CallNtPowerInformation, PROCESSOR_POWER_INFORMATION, ProcessorInformation},
    Threading::{ALL_PROCESSOR_GROUPS, GetActiveProcessorCount},
};
use windows_sys::{
    Win32::{
        Foundation::HANDLE,
        System::Performance::{
            PERF_COUNTER_IDENTIFIER, PERF_COUNTER_REG_INFO, PERF_COUNTERSET_REG_INFO,
            PERF_DATA_HEADER, PERF_REG_COUNTER_ENGLISH_NAMES, PERF_REG_COUNTERSET_STRUCT,
            PERF_WILDCARD_COUNTER, PerfAddCounters, PerfCloseQueryHandle, PerfOpenQueryHandle,
            PerfQueryCounterData, PerfQueryCounterSetRegistrationInfo, PerfRegInfoType,
        },
    },
    core::GUID,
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

/// Whether the current speed is measured. The Perflib V2 query is cheap (no counter name
/// tables are loaded), but it is still opened only while something displays the speed.
/// Otherwise the speed reads as the maximum.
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

/// `Processor Information(_Total)\% Processor Performance` through the Perflib V2 consumer
/// API, opened once and collected every [`FREQUENCY_INTERVAL`]. Unlike PDH it does not load
/// the counter name tables. The value is relative to the nominal frequency and exceeds 100
/// while the CPU boosts.
struct PerformanceCounter {
    query: HANDLE,
    previous: PerformanceSample,
}

impl PerformanceCounter {
    fn open() -> Option<Self> {
        let (counter, base) = find_counter_ids(COUNTER_NAME)?;
        let mut identifiers =
            counter_identifiers(&PROCESSOR_INFORMATION, &[counter, base], "_Total");
        let mut query: HANDLE = ptr::null_mut();
        // SAFETY: A null machine name selects the local system and query is writable.
        if unsafe { PerfOpenQueryHandle(ptr::null(), &mut query) } != 0 {
            return None;
        }
        let mut counter = Self {
            query,
            previous: PerformanceSample::default(),
        };
        let bytes = u32::try_from(size_of_val(identifiers.as_slice())).ok()?;
        // SAFETY: query is open; identifiers holds consecutive, 8-byte aligned
        // PERF_COUNTER_IDENTIFIER records, each followed by its NUL-terminated instance name.
        let added = unsafe { PerfAddCounters(query, identifiers.as_mut_ptr().cast(), bytes) };
        if added != 0 || !identifiers_added(&identifiers) {
            return None;
        }
        // The first query only establishes the baseline.
        counter.previous = counter.query_sample()?;
        Some(counter)
    }

    fn query_sample(&self) -> Option<PerformanceSample> {
        // 8-byte aligned, large enough for the header and two counters (112 bytes).
        let mut buffer = [0u64; 64];
        let mut actual = 0u32;
        // SAFETY: query is open and buffer is writable for the size passed.
        let status = unsafe {
            PerfQueryCounterData(
                self.query,
                buffer.as_mut_ptr().cast::<PERF_DATA_HEADER>(),
                size_of_val(&buffer) as u32,
                &mut actual,
            )
        };
        if status != 0 {
            return None;
        }
        // SAFETY: Any initialized bytes of the u64 array are valid u8 values.
        let bytes = unsafe {
            std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), size_of_val(&buffer))
        };
        PerformanceSample::parse(bytes.get(..actual as usize)?)
    }

    /// Percentage of the nominal frequency since the previous call.
    fn sample(&mut self) -> Option<f64> {
        let current = self.query_sample()?;
        let percent = current.percent_since(&self.previous);
        self.previous = current;
        percent
    }
}

impl Drop for PerformanceCounter {
    fn drop(&mut self) {
        // SAFETY: query is open and owned by self.
        unsafe { PerfCloseQueryHandle(self.query) };
    }
}

// SAFETY: The query handle is a plain token; it is only used from the sampler thread.
unsafe impl Send for PerformanceCounter {}

const COUNTER_NAME: &str = "% Processor Performance";

/// `Processor Information` counterset {B4FC721A-0378-476F-89BA-A5A79F810B36}.
const PROCESSOR_INFORMATION: GUID = GUID {
    data1: 0xB4FC_721A,
    data2: 0x0378,
    data3: 0x476F,
    data4: [0x89, 0xBA, 0xA5, 0xA7, 0x9F, 0x81, 0x0B, 0x36],
};

/// `PERF_AVERAGE_BULK` numerator and its `PERF_AVERAGE_BASE` denominator. The ratio of their
/// deltas is already a percentage of the nominal frequency.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct PerformanceSample {
    numerator: u64,
    base: u64,
    base_is_32_bit: bool,
}

impl PerformanceSample {
    /// Parses the output of `PerfQueryCounterData` for the numerator then the base counter.
    fn parse(data: &[u8]) -> Option<Self> {
        if read_u32(data, 4)? != 2 {
            return None;
        }
        let mut offset = size_of::<PERF_DATA_HEADER>();
        let mut values = [(0u64, 0u32); 2];
        for value in &mut values {
            // PERF_COUNTER_HEADER { status, type, size, reserved }; type 1 is a single value.
            let (status, kind, size) = (
                read_u32(data, offset)?,
                read_u32(data, offset + 4)?,
                read_u32(data, offset + 8)? as usize,
            );
            // Followed by PERF_COUNTER_DATA { data size, size } and the value itself.
            let data_size = read_u32(data, offset + 16)?;
            if status != 0 || kind != 1 || size < 24 {
                return None;
            }
            let start = offset + 24;
            let raw = data.get(start..start + data_size as usize)?;
            let mut bytes = [0u8; 8];
            match raw.len() {
                4 | 8 => bytes[..raw.len()].copy_from_slice(raw),
                _ => return None,
            }
            *value = (u64::from_le_bytes(bytes), data_size);
            offset += size;
        }
        Some(Self {
            numerator: values[0].0,
            base: values[1].0,
            base_is_32_bit: values[1].1 == 4,
        })
    }

    fn percent_since(&self, previous: &Self) -> Option<f64> {
        let numerator = self.numerator.wrapping_sub(previous.numerator);
        let base = if self.base_is_32_bit {
            u64::from((self.base as u32).wrapping_sub(previous.base as u32))
        } else {
            self.base.wrapping_sub(previous.base)
        };
        if base == 0 {
            return None;
        }
        let percent = numerator as f64 / base as f64;
        (percent.is_finite() && percent > 0.0).then_some(percent)
    }
}

fn read_u32(data: &[u8], offset: usize) -> Option<u32> {
    let bytes = data.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes(bytes.try_into().ok()?))
}

/// Builds the `PERF_COUNTER_IDENTIFIER` records, each followed by the instance name and
/// padded to 8 bytes, as one 8-byte aligned buffer.
fn counter_identifiers(set: &GUID, counters: &[u32], instance: &str) -> Vec<u64> {
    let name: Vec<u16> = instance.encode_utf16().chain([0]).collect();
    let header = size_of::<PERF_COUNTER_IDENTIFIER>();
    let size = (header + name.len() * 2).next_multiple_of(8);
    let mut buffer = vec![0u64; size / 8 * counters.len()];
    for (index, &counter) in counters.iter().enumerate() {
        let identifier = PERF_COUNTER_IDENTIFIER {
            CounterSetGuid: *set,
            Status: 0,
            Size: size as u32,
            CounterId: counter,
            InstanceId: PERF_WILDCARD_COUNTER,
            Index: 0,
            Reserved: 0,
        };
        // SAFETY: The record starts at a multiple of 8 bytes inside buffer, which holds
        // size bytes per counter; the name is written right after the fixed part.
        unsafe {
            let record = buffer.as_mut_ptr().cast::<u8>().add(index * size);
            record.cast::<PERF_COUNTER_IDENTIFIER>().write(identifier);
            ptr::copy_nonoverlapping(
                name.as_ptr().cast::<u8>(),
                record.add(header),
                name.len() * 2,
            );
        }
    }
    buffer
}

/// Whether every identifier was accepted (`Status` is written back by `PerfAddCounters`).
fn identifiers_added(buffer: &[u64]) -> bool {
    let header = size_of::<PERF_COUNTER_IDENTIFIER>();
    let mut offset = 0;
    let bytes = buffer.len() * 8;
    while offset + header <= bytes {
        // SAFETY: offset is a multiple of 8 and inside buffer; the record was built by
        // counter_identifiers and consists of plain integers.
        let identifier = unsafe {
            buffer
                .as_ptr()
                .cast::<u8>()
                .add(offset)
                .cast::<PERF_COUNTER_IDENTIFIER>()
                .read()
        };
        if identifier.Status != 0 || identifier.Size == 0 {
            return false;
        }
        offset += identifier.Size as usize;
    }
    true
}

fn registration_info(kind: PerfRegInfoType) -> Option<Vec<u8>> {
    let mut size = 0u32;
    // SAFETY: A zero-length query only reports the required size.
    unsafe {
        PerfQueryCounterSetRegistrationInfo(
            ptr::null(),
            &PROCESSOR_INFORMATION,
            kind,
            0,
            ptr::null_mut(),
            0,
            &mut size,
        )
    };
    let mut buffer = vec![0u8; size as usize];
    // SAFETY: buffer is writable for size bytes.
    let status = unsafe {
        PerfQueryCounterSetRegistrationInfo(
            ptr::null(),
            &PROCESSOR_INFORMATION,
            kind,
            0,
            buffer.as_mut_ptr(),
            size,
            &mut size,
        )
    };
    (status == 0 && size != 0).then(|| {
        buffer.truncate(size as usize);
        buffer
    })
}

/// The ids of the counter with the given English name and of its base counter.
fn find_counter_ids(name: &str) -> Option<(u32, u32)> {
    let set = registration_info(PERF_REG_COUNTERSET_STRUCT)?;
    let names = registration_info(PERF_REG_COUNTER_ENGLISH_NAMES)?;
    resolve_counter_ids(&set, &names, name)
}

/// Pure part of [`find_counter_ids`]: `set` is a `PERF_COUNTERSET_REG_INFO` followed by its
/// `PERF_COUNTER_REG_INFO` array; `names` is a `PERF_STRING_BUFFER_HEADER`
/// { size, count } followed by { counter id, string offset } pairs and the UTF-16 strings.
fn resolve_counter_ids(set: &[u8], names: &[u8], wanted: &str) -> Option<(u32, u32)> {
    let wanted: Vec<u16> = wanted.encode_utf16().collect();
    let count = read_u32(names, 4)? as usize;
    let id = (0..count).find_map(|index| {
        let id = read_u32(names, 8 + index * 8)?;
        let offset = read_u32(names, 12 + index * 8)? as usize;
        let text = names.get(offset..)?;
        let matches = text
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&pair| u16::from_le_bytes(pair))
            .take_while(|&unit| unit != 0)
            .eq(wanted.iter().copied());
        matches.then_some(id)
    })?;
    let counters = read_u32(set, offset_of!(PERF_COUNTERSET_REG_INFO, NumCounters))? as usize;
    (0..counters).find_map(|index| {
        let start =
            size_of::<PERF_COUNTERSET_REG_INFO>() + index * size_of::<PERF_COUNTER_REG_INFO>();
        if read_u32(set, start + offset_of!(PERF_COUNTER_REG_INFO, CounterId))? != id {
            return None;
        }
        let base = read_u32(
            set,
            start + offset_of!(PERF_COUNTER_REG_INFO, BaseCounterId),
        )?;
        (base != u32::MAX).then_some((id, base))
    })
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

    fn sample(numerator: u64, base: u64) -> PerformanceSample {
        PerformanceSample {
            numerator,
            base,
            base_is_32_bit: true,
        }
    }

    #[test]
    fn performance_is_the_ratio_of_the_deltas() {
        let percent = sample(131_000, 2_000).percent_since(&sample(1_000, 1_000));
        assert_eq!(percent, Some(130.0));
        assert_eq!(sample(5, 7).percent_since(&sample(5, 7)), None);
    }

    #[test]
    fn performance_base_wraps_at_32_bits() {
        let previous = sample(0, u64::from(u32::MAX) - 49);
        let current = sample(110, 50);
        assert_eq!(current.percent_since(&previous), Some(1.1));
    }

    fn counter_record(header: [u32; 4], data: &[u8]) -> Vec<u8> {
        let mut record: Vec<u8> = header
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect();
        record.extend_from_slice(&(data.len() as u32).to_le_bytes());
        record.extend_from_slice(&16u32.to_le_bytes());
        record.extend_from_slice(data);
        record.resize(header[2] as usize, 0);
        record
    }

    #[test]
    fn parses_query_output() {
        let mut data = vec![0u8; size_of::<PERF_DATA_HEADER>()];
        data[4..8].copy_from_slice(&2u32.to_le_bytes());
        data.extend(counter_record(
            [0, 1, 32, 0],
            &1_234_567_890_123u64.to_le_bytes(),
        ));
        data.extend(counter_record([0, 1, 32, 0], &4_000u32.to_le_bytes()));
        assert_eq!(
            PerformanceSample::parse(&data),
            Some(sample(1_234_567_890_123, 4_000))
        );
        assert_eq!(PerformanceSample::parse(&data[..data.len() - 6]), None);
        data[size_of::<PERF_DATA_HEADER>()] = 1; // counter status
        assert_eq!(PerformanceSample::parse(&data), None);
    }

    #[test]
    fn resolves_counter_ids_by_english_name() {
        let counters = [(21u32, u32::MAX), (24, 25), (25, u32::MAX)];
        let mut set = vec![0u8; size_of::<PERF_COUNTERSET_REG_INFO>()];
        let number = offset_of!(PERF_COUNTERSET_REG_INFO, NumCounters);
        set[number..number + 4].copy_from_slice(&(counters.len() as u32).to_le_bytes());
        for (id, base) in counters {
            let mut info = vec![0u8; size_of::<PERF_COUNTER_REG_INFO>()];
            let id_at = offset_of!(PERF_COUNTER_REG_INFO, CounterId);
            let base_at = offset_of!(PERF_COUNTER_REG_INFO, BaseCounterId);
            info[id_at..id_at + 4].copy_from_slice(&id.to_le_bytes());
            info[base_at..base_at + 4].copy_from_slice(&base.to_le_bytes());
            set.extend(info);
        }
        let entries = [(21u32, "Average Idle Time"), (24, COUNTER_NAME)];
        let mut names = vec![0u8; 8 + entries.len() * 8];
        names[4..8].copy_from_slice(&(entries.len() as u32).to_le_bytes());
        for (index, (id, text)) in entries.iter().enumerate() {
            let offset = names.len() as u32;
            names[8 + index * 8..12 + index * 8].copy_from_slice(&id.to_le_bytes());
            names[12 + index * 8..16 + index * 8].copy_from_slice(&offset.to_le_bytes());
            names.extend(text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
        }
        assert_eq!(
            resolve_counter_ids(&set, &names, COUNTER_NAME),
            Some((24, 25))
        );
        // Has no base counter.
        assert_eq!(resolve_counter_ids(&set, &names, "Average Idle Time"), None);
        assert_eq!(resolve_counter_ids(&set, &names, "Missing"), None);
    }

    #[test]
    fn identifiers_are_padded_and_named() {
        let buffer = counter_identifiers(&PROCESSOR_INFORMATION, &[24, 25], "_Total");
        let size = (size_of::<PERF_COUNTER_IDENTIFIER>() + 14).next_multiple_of(8);
        assert_eq!(buffer.len() * 8, size * 2);
        assert!(identifiers_added(&buffer));
    }
}
