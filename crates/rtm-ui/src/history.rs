//! Fixed-capacity ring buffer of system performance samples.
//!
//! Fed from every [`Snapshot`] (regardless of which tab is active) so the Performance view
//! has continuous history and Phase 3 can build a 60-minute timeline on top of it.
//!
//! # Memory budget
//!
//! Percentages are stored as `u16` hundredths of a percent (`0..=10_000`, 0.01% resolution),
//! throughput rates as `f32` bytes/sec, and memory totals as `u64` bytes. For 3,600 samples
//! with 12 logical cores, 2 disks, 2 network interfaces, and 1 GPU, the full buffer occupies
//! roughly 340 KB (well under the 1.5 MB budget). Series grow lazily up to `capacity` so
//! startup memory stays negligible.

use rtm_core::model::{Snapshot, SystemStats};
use std::{collections::HashMap, mem::size_of, ops::Range, sync::Arc, time::Duration};

/// Default ring buffer capacity: 1 hour at 1 sample/second.
pub const CAPACITY: usize = 3_600;

/// Compact representation of a percentage in `[0.0, 100.0]` as hundredths (`0..=10_000`).
pub fn to_centi_percent(percent: f32) -> u16 {
    if !percent.is_finite() {
        return 0;
    }
    (percent.clamp(0.0, 100.0) * 100.0).round() as u16
}

/// Converts hundredths of a percent (`0..=10_000`) back to `0.0..=100.0`.
pub fn from_centi_percent(value: u16) -> f32 {
    f32::from(value) / 100.0
}

fn nonneg_f32(value: f64) -> f32 {
    if value.is_finite() && value > 0.0 {
        value as f32
    } else {
        0.0
    }
}

/// A single time series synchronized to the global sample sequence counter.
///
/// The ring buffer grows lazily up to `capacity`, then overwrites the oldest slot.
/// Samples covered by this series span global indices `[start_seq, end_seq)`, where
/// `start_seq = end_seq - buf.len()`. Gaps between pushes (for example a device that
/// disappears and later reconnects) are filled with `T::default()`.
#[derive(Clone, Debug)]
pub struct Series<T> {
    buf: Vec<T>,
    head: usize,
    end_seq: u64,
}

impl<T> Default for Series<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Series<T> {
    pub fn new() -> Self {
        Self {
            buf: Vec::new(),
            head: 0,
            end_seq: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// Global index of the oldest stored sample (inclusive).
    pub fn start_seq(&self) -> u64 {
        self.end_seq.saturating_sub(self.buf.len() as u64)
    }

    /// One past the global index of the newest stored sample (exclusive).
    pub fn end_seq(&self) -> u64 {
        self.end_seq
    }

    fn push_raw(&mut self, value: T, capacity: usize) {
        if capacity == 0 {
            return;
        }
        if self.buf.len() < capacity {
            if self.buf.len() == self.buf.capacity() {
                let remaining = capacity - self.buf.len();
                let grow = self.buf.len().max(64).min(remaining);
                self.buf.reserve_exact(grow);
            }
            self.buf.push(value);
        } else {
            self.buf[self.head] = value;
            self.head = (self.head + 1) % capacity;
        }
    }

    /// Records `value` at global 0-based sample index `seq`.
    pub fn push_at(&mut self, seq: u64, value: T, capacity: usize)
    where
        T: Default,
    {
        if capacity == 0 {
            return;
        }
        if self.buf.is_empty() {
            self.buf.push(value);
            self.head = 0;
            self.end_seq = seq + 1;
            return;
        }
        if seq < self.end_seq {
            return;
        }
        let gap = seq - self.end_seq;
        if gap >= capacity as u64 {
            self.buf.clear();
            self.buf.push(value);
            self.head = 0;
            self.end_seq = seq + 1;
            return;
        }
        for _ in 0..gap {
            self.push_raw(T::default(), capacity);
        }
        self.push_raw(value, capacity);
        self.end_seq = seq + 1;
    }

    /// Returns the value stored at global sample index `seq`, or `None` if absent.
    pub fn get_at(&self, seq: u64) -> Option<T>
    where
        T: Copy,
    {
        let start = self.start_seq();
        if seq < start || seq >= self.end_seq {
            return None;
        }
        let offset = (seq - start) as usize;
        let idx = (self.head + offset) % self.buf.len();
        Some(self.buf[idx])
    }

    /// Returns the most recently pushed value, if any.
    pub fn latest(&self) -> Option<T>
    where
        T: Copy,
    {
        self.end_seq.checked_sub(1).and_then(|seq| self.get_at(seq))
    }

    /// Fills `out` with values mapped to `f32` for the trailing window of `out.len()`
    /// global sample slots ending at `global_total - 1` (right-aligned).
    ///
    /// Returns the subslice range within `out` that actually holds recorded samples.
    /// Entries outside that range are not modified.
    pub fn fill_window(
        &self,
        global_total: u64,
        out: &mut [f32],
        map: impl Fn(T) -> f32,
    ) -> Range<usize>
    where
        T: Copy,
    {
        let slots = out.len();
        if slots == 0 || global_total == 0 || self.buf.is_empty() {
            return 0..0;
        }
        let window_end = global_total;
        let window_start = window_end.saturating_sub(slots as u64);
        let valid_start = self.start_seq().max(window_start);
        let valid_end = self.end_seq.min(window_end);
        if valid_start >= valid_end {
            return 0..0;
        }
        // Global index `window_end - 1` maps to slot `slots - 1`.
        let slot_start = slots - (window_end - valid_start) as usize;
        let slot_end = slots - (window_end - valid_end) as usize;
        let series_start = self.start_seq();
        let len = self.buf.len();
        let mut idx = (self.head + (valid_start - series_start) as usize) % len;
        for slot in &mut out[slot_start..slot_end] {
            *slot = map(self.buf[idx]);
            idx += 1;
            if idx == len {
                idx = 0;
            }
        }
        slot_start..slot_end
    }

    fn heap_bytes(&self) -> usize {
        self.buf.capacity() * size_of::<T>()
    }
}

#[derive(Clone, Debug, Default)]
pub struct DiskHistory {
    pub read_bytes_per_sec: Series<f32>,
    pub write_bytes_per_sec: Series<f32>,
    pub active_percent: Series<u16>,
}

impl DiskHistory {
    fn last_seq(&self) -> u64 {
        self.active_percent.end_seq()
    }

    fn heap_bytes(&self) -> usize {
        self.read_bytes_per_sec.heap_bytes()
            + self.write_bytes_per_sec.heap_bytes()
            + self.active_percent.heap_bytes()
    }
}

#[derive(Clone, Debug, Default)]
pub struct NetworkHistory {
    pub sent_bytes_per_sec: Series<f32>,
    pub received_bytes_per_sec: Series<f32>,
}

impl NetworkHistory {
    fn last_seq(&self) -> u64 {
        self.received_bytes_per_sec.end_seq()
    }

    fn heap_bytes(&self) -> usize {
        self.sent_bytes_per_sec.heap_bytes() + self.received_bytes_per_sec.heap_bytes()
    }
}

#[derive(Clone, Debug, Default)]
pub struct GpuHistory {
    pub utilization_percent: Series<u16>,
    pub dedicated_used: Series<u64>,
}

impl GpuHistory {
    fn last_seq(&self) -> u64 {
        self.utilization_percent.end_seq()
    }

    fn heap_bytes(&self) -> usize {
        self.utilization_percent.heap_bytes() + self.dedicated_used.heap_bytes()
    }
}

/// Ring buffer storing up to [`CAPACITY`] system-wide performance samples.
#[derive(Clone, Debug)]
pub struct SystemHistory {
    capacity: usize,
    total: u64,
    elapsed_ms: Series<u32>,
    cpu_total: Series<u16>,
    cpu_kernel: Series<u16>,
    cpu_cores: Vec<Series<u16>>,
    memory_used: Series<u64>,
    memory_commit: Series<u64>,
    disks: HashMap<Arc<str>, DiskHistory>,
    network: HashMap<Arc<str>, NetworkHistory>,
    gpus: HashMap<Arc<str>, GpuHistory>,
}

impl Default for SystemHistory {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemHistory {
    pub fn new() -> Self {
        Self::with_capacity(CAPACITY)
    }

    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            capacity,
            total: 0,
            elapsed_ms: Series::new(),
            cpu_total: Series::new(),
            cpu_kernel: Series::new(),
            cpu_cores: Vec::new(),
            memory_used: Series::new(),
            memory_commit: Series::new(),
            disks: HashMap::new(),
            network: HashMap::new(),
            gpus: HashMap::new(),
        }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Total number of samples pushed since creation (monotonic, never wraps).
    pub fn total_samples(&self) -> u64 {
        self.total
    }

    /// Number of samples currently retained (`<= capacity`).
    pub fn len(&self) -> usize {
        self.cpu_total.len()
    }

    pub fn is_empty(&self) -> bool {
        self.total == 0
    }

    pub fn push(&mut self, snapshot: &Snapshot) {
        self.push_system(&snapshot.system, snapshot.elapsed);
    }

    pub fn push_system(&mut self, system: &SystemStats, elapsed: Duration) {
        if self.capacity == 0 {
            return;
        }
        let seq = self.total;
        let cap = self.capacity;

        let ms = u32::try_from(elapsed.as_millis()).unwrap_or(u32::MAX);
        self.elapsed_ms.push_at(seq, ms, cap);

        self.cpu_total
            .push_at(seq, to_centi_percent(system.cpu.total_percent), cap);
        self.cpu_kernel
            .push_at(seq, to_centi_percent(system.cpu.kernel_percent), cap);

        if system.cpu.per_core_percent.len() > self.cpu_cores.len() {
            self.cpu_cores
                .resize_with(system.cpu.per_core_percent.len(), Series::new);
        }
        for (index, &core_pct) in system.cpu.per_core_percent.iter().enumerate() {
            self.cpu_cores[index].push_at(seq, to_centi_percent(core_pct), cap);
        }

        let mem_used = system
            .memory
            .physical_total
            .saturating_sub(system.memory.physical_available);
        self.memory_used.push_at(seq, mem_used, cap);
        self.memory_commit
            .push_at(seq, system.memory.commit_total, cap);

        for disk in &system.disks {
            let entry = self.disks.entry(Arc::clone(&disk.name)).or_default();
            entry
                .read_bytes_per_sec
                .push_at(seq, nonneg_f32(disk.read_bytes_per_sec), cap);
            entry
                .write_bytes_per_sec
                .push_at(seq, nonneg_f32(disk.write_bytes_per_sec), cap);
            entry
                .active_percent
                .push_at(seq, to_centi_percent(disk.active_percent), cap);
        }

        for iface in &system.network {
            let entry = self.network.entry(Arc::clone(&iface.name)).or_default();
            entry
                .sent_bytes_per_sec
                .push_at(seq, nonneg_f32(iface.sent_bytes_per_sec), cap);
            entry.received_bytes_per_sec.push_at(
                seq,
                nonneg_f32(iface.received_bytes_per_sec),
                cap,
            );
        }

        for gpu in &system.gpus {
            let entry = self.gpus.entry(Arc::clone(&gpu.name)).or_default();
            entry
                .utilization_percent
                .push_at(seq, to_centi_percent(gpu.utilization_percent), cap);
            entry.dedicated_used.push_at(seq, gpu.dedicated_used, cap);
        }

        self.total += 1;

        // Drop devices whose samples have completely scrolled out of the ring buffer so
        // hot-plugged devices cannot accumulate unboundedly over long uptime.
        let cutoff = self.total.saturating_sub(cap as u64);
        if cutoff > 0 {
            self.disks.retain(|_, d| d.last_seq() > cutoff);
            self.network.retain(|_, n| n.last_seq() > cutoff);
            self.gpus.retain(|_, g| g.last_seq() > cutoff);
        }
    }

    pub fn elapsed_ms(&self) -> &Series<u32> {
        &self.elapsed_ms
    }

    pub fn cpu_total(&self) -> &Series<u16> {
        &self.cpu_total
    }

    pub fn cpu_kernel(&self) -> &Series<u16> {
        &self.cpu_kernel
    }

    pub fn cpu_cores(&self) -> &[Series<u16>] {
        &self.cpu_cores
    }

    pub fn memory_used(&self) -> &Series<u64> {
        &self.memory_used
    }

    pub fn memory_commit(&self) -> &Series<u64> {
        &self.memory_commit
    }

    pub fn disk(&self, name: &str) -> Option<&DiskHistory> {
        self.disks.get(name)
    }

    pub fn network(&self, name: &str) -> Option<&NetworkHistory> {
        self.network.get(name)
    }

    pub fn gpu(&self, name: &str) -> Option<&GpuHistory> {
        self.gpus.get(name)
    }

    /// Estimates total memory (stack + heap allocations) held by this buffer in bytes.
    pub fn estimated_bytes(&self) -> usize {
        let mut bytes = size_of::<Self>();
        bytes += self.elapsed_ms.heap_bytes();
        bytes += self.cpu_total.heap_bytes();
        bytes += self.cpu_kernel.heap_bytes();
        bytes += self.cpu_cores.capacity() * size_of::<Series<u16>>();
        for core in &self.cpu_cores {
            bytes += core.heap_bytes();
        }
        bytes += self.memory_used.heap_bytes();
        bytes += self.memory_commit.heap_bytes();

        bytes += self.disks.capacity() * (size_of::<Arc<str>>() + size_of::<DiskHistory>() + 8);
        for (name, disk) in &self.disks {
            bytes += name.len() + disk.heap_bytes();
        }
        bytes +=
            self.network.capacity() * (size_of::<Arc<str>>() + size_of::<NetworkHistory>() + 8);
        for (name, net) in &self.network {
            bytes += name.len() + net.heap_bytes();
        }
        bytes += self.gpus.capacity() * (size_of::<Arc<str>>() + size_of::<GpuHistory>() + 8);
        for (name, gpu) in &self.gpus {
            bytes += name.len() + gpu.heap_bytes();
        }
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtm_core::model::{CpuStats, DiskStats, GpuStats, MemoryStats, NetworkStats};

    fn make_system(
        cpu: f32,
        cores: usize,
        disks: &[(&str, f64, f64, f32)],
        nets: &[(&str, f64, f64)],
        gpus: &[(&str, f32, u64)],
    ) -> SystemStats {
        let per_core = (0..cores)
            .map(|i| (cpu + i as f32).min(100.0))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        SystemStats {
            cpu: CpuStats {
                total_percent: cpu,
                kernel_percent: cpu * 0.25,
                per_core_percent: per_core,
                current_mhz: Some(3600),
                max_mhz: Some(4200),
            },
            memory: MemoryStats {
                physical_total: 16 * 1024 * 1024 * 1024,
                physical_available: 6 * 1024 * 1024 * 1024,
                commit_total: 12 * 1024 * 1024 * 1024,
                commit_limit: 24 * 1024 * 1024 * 1024,
                ..MemoryStats::default()
            },
            disks: disks
                .iter()
                .map(|&(name, r, w, a)| DiskStats {
                    name: Arc::from(name),
                    read_bytes_per_sec: r,
                    write_bytes_per_sec: w,
                    active_percent: a,
                })
                .collect(),
            network: nets
                .iter()
                .map(|&(name, sent, recv)| NetworkStats {
                    name: Arc::from(name),
                    sent_bytes_per_sec: sent,
                    received_bytes_per_sec: recv,
                    link_speed_bits_per_sec: 1_000_000_000,
                })
                .collect(),
            gpus: gpus
                .iter()
                .map(|&(name, util, ded)| GpuStats {
                    name: Arc::from(name),
                    utilization_percent: util,
                    engines: Box::default(),
                    dedicated_used: ded,
                    dedicated_total: 8 * 1024 * 1024 * 1024,
                    shared_used: 0,
                    shared_total: 8 * 1024 * 1024 * 1024,
                    temperature_celsius: Some(50.0),
                })
                .collect(),
            process_count: 100,
            thread_count: 1000,
            handle_count: 10000,
            uptime: Duration::from_secs(3600),
        }
    }

    #[test]
    fn centi_percent_clamps_and_round_trips() {
        assert_eq!(to_centi_percent(-5.0), 0);
        assert_eq!(to_centi_percent(f32::NAN), 0);
        assert_eq!(to_centi_percent(150.0), 10_000);
        assert_eq!(to_centi_percent(12.34), 1_234);
        assert!((from_centi_percent(1_234) - 12.34).abs() < 1e-4);
    }

    #[test]
    fn ring_buffer_wraps_around_preserving_latest_samples() {
        let mut history = SystemHistory::with_capacity(5);
        for i in 0..12 {
            let sys = make_system(
                (i * 5) as f32,
                2,
                &[("0 C:", (i * 100) as f64, (i * 50) as f64, i as f32)],
                &[],
                &[],
            );
            history.push_system(&sys, Duration::from_secs(1));
        }

        assert_eq!(history.total_samples(), 12);
        assert_eq!(history.len(), 5);
        // Samples 0..7 were evicted; 7..12 remain.
        assert_eq!(history.cpu_total().get_at(6), None);
        assert_eq!(history.cpu_total().get_at(7), Some(to_centi_percent(35.0)));
        assert_eq!(history.cpu_total().get_at(11), Some(to_centi_percent(55.0)));

        let mut window = [0.0_f32; 5];
        let range = history.cpu_total().fill_window(
            history.total_samples(),
            &mut window,
            from_centi_percent,
        );
        assert_eq!(range, 0..5);
        assert_eq!(window, [35.0, 40.0, 45.0, 50.0, 55.0]);

        // Window larger than retained capacity right-aligns the retained values.
        let mut wide = [-1.0_f32; 8];
        let range =
            history
                .cpu_total()
                .fill_window(history.total_samples(), &mut wide, from_centi_percent);
        assert_eq!(range, 3..8);
        assert_eq!(&wide[3..8], &[35.0, 40.0, 45.0, 50.0, 55.0]);
    }

    #[test]
    fn device_appearing_midway_and_reconnecting_aligns_with_global_window() {
        let mut history = SystemHistory::with_capacity(20);
        // Samples 0..5: only disk 0 exists.
        for _ in 0..5 {
            let sys = make_system(10.0, 4, &[("0 C:", 100.0, 50.0, 5.0)], &[], &[]);
            history.push_system(&sys, Duration::from_secs(1));
        }
        // Samples 5..8: USB disk appears.
        for i in 0..3 {
            let sys = make_system(
                10.0,
                4,
                &[
                    ("0 C:", 100.0, 50.0, 5.0),
                    ("1 E:", 1000.0 * (i + 1) as f64, 0.0, 20.0),
                ],
                &[],
                &[],
            );
            history.push_system(&sys, Duration::from_secs(1));
        }
        // Samples 8..10: USB disk disappears briefly.
        for _ in 0..2 {
            let sys = make_system(10.0, 4, &[("0 C:", 100.0, 50.0, 5.0)], &[], &[]);
            history.push_system(&sys, Duration::from_secs(1));
        }
        // Sample 10: USB disk reconnects.
        let sys = make_system(
            10.0,
            4,
            &[("0 C:", 100.0, 50.0, 5.0), ("1 E:", 4000.0, 0.0, 40.0)],
            &[],
            &[],
        );
        history.push_system(&sys, Duration::from_secs(1));

        assert_eq!(history.total_samples(), 11);
        let usb = history.disk("1 E:").expect("USB disk should be tracked");
        assert_eq!(usb.read_bytes_per_sec.get_at(4), None);
        assert_eq!(usb.read_bytes_per_sec.get_at(5), Some(1000.0));
        assert_eq!(usb.read_bytes_per_sec.get_at(7), Some(3000.0));
        // Gap samples 8 and 9 were zero-filled on reconnect.
        assert_eq!(usb.read_bytes_per_sec.get_at(8), Some(0.0));
        assert_eq!(usb.read_bytes_per_sec.get_at(9), Some(0.0));
        assert_eq!(usb.read_bytes_per_sec.get_at(10), Some(4000.0));

        let mut window = [0.0_f32; 10];
        let range = usb
            .read_bytes_per_sec
            .fill_window(history.total_samples(), &mut window, |v| v);
        // Window covers global indices 1..11; USB data spans 5..11 -> slots 4..10.
        assert_eq!(range, 4..10);
        assert_eq!(&window[range], &[1000.0, 2000.0, 3000.0, 0.0, 0.0, 4000.0]);

        // After > capacity samples without the USB disk, it is pruned.
        for _ in 0..20 {
            let sys = make_system(10.0, 4, &[("0 C:", 100.0, 50.0, 5.0)], &[], &[]);
            history.push_system(&sys, Duration::from_secs(1));
        }
        assert!(history.disk("1 E:").is_none());
    }

    #[test]
    fn full_hour_memory_estimate_stays_under_budget() {
        let mut history = SystemHistory::new();
        let sys = make_system(
            35.0,
            12,
            &[
                ("0 C:", 5_000_000.0, 2_000_000.0, 12.0),
                ("1 D:", 1_000_000.0, 500_000.0, 3.0),
            ],
            &[
                ("Ethernet", 250_000.0, 1_500_000.0),
                ("Wi-Fi", 10_000.0, 40_000.0),
            ],
            &[("GPU 0 - Example Adapter", 18.0, 2 * 1024 * 1024 * 1024)],
        );
        for _ in 0..CAPACITY {
            history.push_system(&sys, Duration::from_secs(1));
        }
        assert_eq!(history.len(), CAPACITY);
        let bytes = history.estimated_bytes();
        // Budget in task brief: keep whole buffer under ~1.5 MB.
        assert!(
            bytes < 1_500_000,
            "history buffer too large: {bytes} bytes (limit 1_500_000)"
        );
        // Also verify it's around our expected ~340 KB–700 KB (accounting for Vec growth).
        assert!(bytes > 300_000, "estimate unexpectedly tiny: {bytes} bytes");
    }
}
