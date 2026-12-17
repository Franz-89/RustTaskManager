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
//!
//! # Per-process top lists
//!
//! Every sample also keeps the [`TOP_N`] busiest processes for each of CPU, private memory,
//! disk I/O and GPU. A process is stored as a `u16` index into an interned table of
//! `(ProcessKey, name)` entries; values are quantized (CPU and GPU in 0.01% as `u16`, memory
//! in KiB and I/O in KiB/s as `u32`). Table entries are reference counted and freed when the
//! ring buffer overwrites the last sample that mentions them, so the history of an hour stays
//! below [`MAX_BYTES`] (about 2 MB when full) whatever the process churn.

use rtm_core::model::{ProcessKey, ProcessStats, Snapshot, SystemStats};
use std::{
    cell::RefCell,
    collections::HashMap,
    mem::size_of,
    ops::Range,
    rc::Rc,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// Default ring buffer capacity: 1 hour at 1 sample/second.
pub const CAPACITY: usize = 3_600;

/// Processes kept per metric and sample.
pub const TOP_N: usize = 20;

/// Size budget of a full history (system counters plus per-process top lists).
pub const MAX_BYTES: usize = 4 * 1024 * 1024;

/// Wall-clock resolution of a sample time: tenths of a second.
const TIME_UNIT_MS: u64 = 100;

/// Marks an unused slot in a top list.
const NO_PROCESS: u16 = u16::MAX;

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

/// The per-process metrics kept in the top lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ProcessMetric {
    /// Share of the whole machine; values are hundredths of a percent.
    Cpu,
    /// Private bytes; values are KiB.
    Memory,
    /// Disk read plus write rate; values are KiB/s.
    Io,
    /// Busiest GPU engine; values are hundredths of a percent.
    Gpu,
}

impl ProcessMetric {
    pub const ALL: [Self; 4] = [Self::Cpu, Self::Memory, Self::Io, Self::Gpu];
}

/// Quantizes a CPU or GPU percentage to hundredths of a percent.
pub fn quantize_percent(percent: f32) -> u16 {
    to_centi_percent(percent)
}

/// Quantizes bytes to whole KiB (rounded down, saturating).
pub fn quantize_kib(bytes: u64) -> u32 {
    u32::try_from(bytes / 1024).unwrap_or(u32::MAX)
}

/// Quantizes a rate in bytes per second to whole KiB/s.
pub fn quantize_rate(bytes_per_sec: f64) -> u32 {
    if bytes_per_sec.is_finite() && bytes_per_sec > 0.0 {
        (bytes_per_sec / 1024.0).min(f64::from(u32::MAX)) as u32
    } else {
        0
    }
}

/// One process of a top list, with its quantized value (see [`ProcessMetric`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TopEntry {
    pub key: ProcessKey,
    pub name: Arc<str>,
    pub value: u32,
}

#[derive(Clone, Debug)]
struct Interned {
    key: ProcessKey,
    name: Arc<str>,
    refs: u32,
}

/// Table of the processes the top lists refer to, indexed by `u16`.
#[derive(Clone, Debug, Default)]
struct Interner {
    entries: Vec<Option<Interned>>,
    by_key: HashMap<ProcessKey, u16>,
    free: Vec<u16>,
}

impl Interner {
    /// Adds a reference to `key`, creating the entry if needed. `None` when the table is full.
    fn acquire(&mut self, key: ProcessKey, name: &Arc<str>) -> Option<u16> {
        if let Some(&index) = self.by_key.get(&key) {
            if let Some(Some(entry)) = self.entries.get_mut(usize::from(index)) {
                entry.refs += 1;
            }
            return Some(index);
        }
        let entry = Interned {
            key,
            name: Arc::clone(name),
            refs: 1,
        };
        let index = if let Some(index) = self.free.pop() {
            self.entries[usize::from(index)] = Some(entry);
            index
        } else {
            let index = u16::try_from(self.entries.len())
                .ok()
                .filter(|&index| index != NO_PROCESS)?;
            self.entries.push(Some(entry));
            index
        };
        self.by_key.insert(key, index);
        Some(index)
    }

    fn release(&mut self, index: u16) {
        let Some(slot) = self.entries.get_mut(usize::from(index)) else {
            return;
        };
        let Some(entry) = slot else {
            return;
        };
        entry.refs = entry.refs.saturating_sub(1);
        if entry.refs == 0 {
            self.by_key.remove(&entry.key);
            *slot = None;
            self.free.push(index);
        }
    }

    fn get(&self, index: u16) -> Option<&Interned> {
        self.entries.get(usize::from(index))?.as_ref()
    }

    fn live(&self) -> usize {
        self.by_key.len()
    }

    fn heap_bytes(&self) -> usize {
        let mut bytes = self.entries.capacity() * size_of::<Option<Interned>>()
            + self.by_key.capacity() * (size_of::<ProcessKey>() + size_of::<u16>() + 8)
            + self.free.capacity() * size_of::<u16>();
        for entry in self.entries.iter().flatten() {
            // Names are shared with the snapshots that are alive; count them anyway.
            bytes += entry.name.len() + 2 * size_of::<usize>();
        }
        bytes
    }
}

/// Ring of top lists for one metric: `TOP_N` (index, value) slots per sample.
#[derive(Clone, Debug, Default)]
struct TopRing<V> {
    indices: Vec<u16>,
    values: Vec<V>,
}

/// Slots allocated at a time while the ring is filling.
const GROW_SLOTS: usize = 128;

impl<V: Copy + Default + TryFrom<u32> + Into<u32>> TopRing<V> {
    /// Stores the sample in ring slot `slot`, releasing what the slot held before.
    fn store(&mut self, slot: usize, entries: &[(u16, u32)], interner: &mut Interner) {
        let start = slot * TOP_N;
        if start == self.indices.len() {
            if self.indices.len() == self.indices.capacity() {
                self.indices.reserve_exact(GROW_SLOTS * TOP_N);
                self.values.reserve_exact(GROW_SLOTS * TOP_N);
            }
            self.indices.resize(start + TOP_N, NO_PROCESS);
            self.values.resize(start + TOP_N, V::default());
        } else {
            for &old in &self.indices[start..start + TOP_N] {
                if old != NO_PROCESS {
                    interner.release(old);
                }
            }
        }
        for offset in 0..TOP_N {
            match entries.get(offset) {
                Some(&(index, value)) => {
                    self.indices[start + offset] = index;
                    self.values[start + offset] = V::try_from(value).unwrap_or_default();
                }
                None => {
                    self.indices[start + offset] = NO_PROCESS;
                    self.values[start + offset] = V::default();
                }
            }
        }
    }

    fn read(&self, slot: usize, interner: &Interner, out: &mut Vec<TopEntry>) {
        let start = slot * TOP_N;
        let Some(indices) = self.indices.get(start..start + TOP_N) else {
            return;
        };
        for (offset, &index) in indices.iter().enumerate() {
            if index == NO_PROCESS {
                break;
            }
            if let Some(entry) = interner.get(index) {
                out.push(TopEntry {
                    key: entry.key,
                    name: Arc::clone(&entry.name),
                    value: self.values[start + offset].into(),
                });
            }
        }
    }

    fn heap_bytes(&self) -> usize {
        self.indices.capacity() * size_of::<u16>() + self.values.capacity() * size_of::<V>()
    }
}

/// Picks the [`TOP_N`] largest non-zero values, largest first (ties by process key).
fn select_top(
    processes: &[ProcessStats],
    value: impl Fn(&ProcessStats) -> u32,
    scratch: &mut Vec<(u32, u32)>,
) {
    scratch.clear();
    for (index, process) in processes.iter().enumerate() {
        // The System Idle Process (PID 0) reports the idle share, not a consumer.
        if process.key.pid == 0 {
            continue;
        }
        let value = value(process);
        if value > 0 {
            scratch.push((value, index as u32));
        }
    }
    let order = |a: &(u32, u32), b: &(u32, u32)| {
        b.0.cmp(&a.0).then_with(|| {
            processes[a.1 as usize]
                .key
                .cmp(&processes[b.1 as usize].key)
        })
    };
    if scratch.len() > TOP_N {
        scratch.select_nth_unstable_by(TOP_N - 1, order);
        scratch.truncate(TOP_N);
    }
    scratch.sort_unstable_by(order);
}

/// Per-sample top lists of the busiest processes plus the table they refer to.
#[derive(Clone, Debug, Default)]
struct ProcessTop {
    interner: Interner,
    cpu: TopRing<u16>,
    memory: TopRing<u32>,
    io: TopRing<u32>,
    gpu: TopRing<u16>,
    scratch: Vec<(u32, u32)>,
    entries: Vec<(u16, u32)>,
}

impl ProcessTop {
    fn push(&mut self, slot: usize, processes: &[ProcessStats]) {
        for metric in ProcessMetric::ALL {
            let mut scratch = std::mem::take(&mut self.scratch);
            match metric {
                ProcessMetric::Cpu => select_top(
                    processes,
                    |p| u32::from(quantize_percent(p.cpu_percent)),
                    &mut scratch,
                ),
                ProcessMetric::Memory => {
                    select_top(processes, |p| quantize_kib(p.private_bytes), &mut scratch);
                }
                ProcessMetric::Io => select_top(
                    processes,
                    |p| {
                        quantize_rate(
                            p.io_rates.read_bytes_per_sec + p.io_rates.write_bytes_per_sec,
                        )
                    },
                    &mut scratch,
                ),
                ProcessMetric::Gpu => select_top(
                    processes,
                    |p| {
                        p.gpu.map_or(0, |gpu| {
                            u32::from(quantize_percent(gpu.utilization_percent))
                        })
                    },
                    &mut scratch,
                ),
            }
            self.entries.clear();
            for &(value, index) in &scratch {
                let process = &processes[index as usize];
                if let Some(interned) = self.interner.acquire(process.key, &process.name) {
                    self.entries.push((interned, value));
                }
            }
            self.scratch = scratch;
            let entries = std::mem::take(&mut self.entries);
            let interner = &mut self.interner;
            match metric {
                ProcessMetric::Cpu => self.cpu.store(slot, &entries, interner),
                ProcessMetric::Memory => self.memory.store(slot, &entries, interner),
                ProcessMetric::Io => self.io.store(slot, &entries, interner),
                ProcessMetric::Gpu => self.gpu.store(slot, &entries, interner),
            }
            self.entries = entries;
        }
    }

    fn read(&self, slot: usize, metric: ProcessMetric, out: &mut Vec<TopEntry>) {
        match metric {
            ProcessMetric::Cpu => self.cpu.read(slot, &self.interner, out),
            ProcessMetric::Memory => self.memory.read(slot, &self.interner, out),
            ProcessMetric::Io => self.io.read(slot, &self.interner, out),
            ProcessMetric::Gpu => self.gpu.read(slot, &self.interner, out),
        }
    }

    fn heap_bytes(&self) -> usize {
        self.interner.heap_bytes()
            + self.cpu.heap_bytes()
            + self.memory.heap_bytes()
            + self.io.heap_bytes()
            + self.gpu.heap_bytes()
            + self.scratch.capacity() * size_of::<(u32, u32)>()
            + self.entries.capacity() * size_of::<(u16, u32)>()
    }
}

fn unix_ms(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(0))
}

/// The history as shared by the views of the UI thread.
pub type SharedHistory = Rc<RefCell<SystemHistory>>;

/// Ring buffer storing up to [`CAPACITY`] system-wide performance samples.
#[derive(Clone, Debug)]
pub struct SystemHistory {
    capacity: usize,
    total: u64,
    elapsed_ms: Series<u32>,
    /// Wall-clock time of each sample, in [`TIME_UNIT_MS`] units since `base_unix_ms`.
    wall: Series<u32>,
    base_unix_ms: Option<u64>,
    cpu_total: Series<u16>,
    cpu_kernel: Series<u16>,
    cpu_cores: Vec<Series<u16>>,
    memory_used: Series<u64>,
    memory_commit: Series<u64>,
    disks: HashMap<Arc<str>, DiskHistory>,
    network: HashMap<Arc<str>, NetworkHistory>,
    gpus: HashMap<Arc<str>, GpuHistory>,
    top: ProcessTop,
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
            wall: Series::new(),
            base_unix_ms: None,
            cpu_total: Series::new(),
            cpu_kernel: Series::new(),
            cpu_cores: Vec::new(),
            memory_used: Series::new(),
            memory_commit: Series::new(),
            disks: HashMap::new(),
            network: HashMap::new(),
            gpus: HashMap::new(),
            top: ProcessTop::default(),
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

    /// Records a snapshot, stamped with the current wall-clock time.
    pub fn push(&mut self, snapshot: &Snapshot) {
        self.push_at(snapshot, unix_ms(SystemTime::now()));
    }

    /// Records a snapshot taken at `unix_ms` milliseconds since the Unix epoch.
    pub fn push_at(&mut self, snapshot: &Snapshot, unix_ms: u64) {
        self.push_full(
            &snapshot.system,
            snapshot.elapsed,
            &snapshot.processes,
            unix_ms,
        );
    }

    /// Records system counters only (no per-process data).
    pub fn push_system(&mut self, system: &SystemStats, elapsed: Duration) {
        self.push_full(system, elapsed, &[], unix_ms(SystemTime::now()));
    }

    fn push_full(
        &mut self,
        system: &SystemStats,
        elapsed: Duration,
        processes: &[ProcessStats],
        unix_ms: u64,
    ) {
        if self.capacity == 0 {
            return;
        }
        let seq = self.total;
        let cap = self.capacity;

        let ms = u32::try_from(elapsed.as_millis()).unwrap_or(u32::MAX);
        self.elapsed_ms.push_at(seq, ms, cap);

        let base = *self.base_unix_ms.get_or_insert(unix_ms);
        let units = u32::try_from(unix_ms.saturating_sub(base) / TIME_UNIT_MS).unwrap_or(u32::MAX);
        // Keep the clock monotonic: a clock set backwards must not break the time search.
        let units = self.wall.latest().map_or(units, |last| units.max(last));
        self.wall.push_at(seq, units, cap);
        self.top.push((seq % cap as u64) as usize, processes);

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

    /// Sequence number of the oldest retained sample.
    pub fn first_seq(&self) -> u64 {
        self.total.saturating_sub(self.len() as u64)
    }

    /// Sequence number of the newest sample, or `None` while empty.
    pub fn last_seq(&self) -> Option<u64> {
        self.total.checked_sub(1)
    }

    /// Wall-clock time of sample `seq` in milliseconds since the Unix epoch.
    pub fn time_ms(&self, seq: u64) -> Option<u64> {
        let units = self.wall.get_at(seq)?;
        Some(self.base_unix_ms? + u64::from(units) * TIME_UNIT_MS)
    }

    /// The retained sample closest to `unix_ms`, or `None` while empty.
    pub fn seq_at_time(&self, unix_ms: u64) -> Option<u64> {
        let (first, last) = (self.first_seq(), self.last_seq()?);
        let (mut low, mut high) = (first, last);
        while low < high {
            let mid = low + (high - low) / 2;
            if self.time_ms(mid)? < unix_ms {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        // `low` is the first sample at or after the time; the one before may be closer.
        let after = self.time_ms(low)?;
        if low > first
            && let Some(before) = self.time_ms(low - 1)
            && unix_ms.saturating_sub(before) < after.saturating_sub(unix_ms)
        {
            return Some(low - 1);
        }
        Some(low)
    }

    /// The top processes of sample `seq` for `metric`, largest first. Empty when the sample
    /// is gone or was taken without process data (hidden window).
    pub fn top_at(&self, seq: u64, metric: ProcessMetric) -> Vec<TopEntry> {
        let mut out = Vec::new();
        if seq >= self.first_seq() && seq < self.total && self.capacity > 0 {
            self.top
                .read((seq % self.capacity as u64) as usize, metric, &mut out);
        }
        out
    }

    /// Number of distinct processes the top lists currently refer to.
    pub fn tracked_processes(&self) -> usize {
        self.top.interner.live()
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
        bytes += self.wall.heap_bytes();
        bytes += self.top.heap_bytes();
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
        // System counters only: the per-process lists are allocated but empty.
        assert!(
            bytes < MAX_BYTES,
            "history buffer too large: {bytes} bytes (limit {MAX_BYTES})"
        );
        assert!(bytes > 300_000, "estimate unexpectedly tiny: {bytes} bytes");
    }

    fn process(
        pid: u32,
        name: &str,
        cpu: f32,
        private_kib: u64,
        io_kib: f64,
        gpu: f32,
    ) -> ProcessStats {
        let key = ProcessKey {
            pid,
            create_time: 1_000 + u64::from(pid),
        };
        ProcessStats {
            key,
            parent_pid: 0,
            session_id: 1,
            name: Arc::from(name),
            cpu_time: Duration::ZERO,
            cpu_percent: cpu,
            private_bytes: private_kib * 1024,
            working_set: 0,
            peak_working_set: 0,
            handle_count: 0,
            thread_count: 0,
            suspended: false,
            io_total: Default::default(),
            io_rates: rtm_core::model::IoRates {
                read_bytes_per_sec: io_kib * 1024.0,
                write_bytes_per_sec: 0.0,
                other_bytes_per_sec: 0.0,
            },
            gpu: (gpu > 0.0).then_some(rtm_core::model::GpuProcessStats {
                utilization_percent: gpu,
                dedicated_bytes: 0,
                shared_bytes: 0,
            }),
            window: None,
            details: None,
            app_root: key,
        }
    }

    fn snapshot(system: SystemStats, processes: Vec<ProcessStats>) -> Snapshot {
        Snapshot {
            seq: 0,
            taken_at: std::time::Instant::now(),
            elapsed: Duration::from_secs(1),
            mode: rtm_core::model::SamplingMode::Full,
            system,
            processes,
            started: Vec::new(),
            exited: Vec::new(),
        }
    }

    #[test]
    fn quantization_round_trips_within_resolution() {
        assert_eq!(quantize_percent(31.256), 3_126);
        assert_eq!(quantize_kib(5 * 1024 * 1024 + 1023), 5 * 1024);
        assert_eq!(quantize_kib(u64::MAX), u32::MAX);
        assert_eq!(quantize_rate(2048.9), 2);
        assert_eq!(quantize_rate(-1.0), 0);
        assert_eq!(quantize_rate(f64::NAN), 0);
        assert_eq!(quantize_rate(1e30), u32::MAX);
    }

    #[test]
    fn top_lists_keep_the_largest_values_in_order_and_skip_idle() {
        let mut history = SystemHistory::with_capacity(10);
        let mut processes = vec![process(0, "System Idle Process", 90.0, 0, 0.0, 0.0)];
        for pid in 1..=30_u32 {
            processes.push(process(
                pid,
                &format!("p{pid}.exe"),
                pid as f32,
                100 * u64::from(pid),
                0.0,
                0.0,
            ));
        }
        processes.push(process(31, "zero.exe", 0.0, 0, 0.0, 0.0));
        let system = make_system(10.0, 2, &[], &[], &[]);
        history.push_at(&snapshot(system, processes), 1_000_000);

        let cpu = history.top_at(0, ProcessMetric::Cpu);
        assert_eq!(cpu.len(), TOP_N);
        assert_eq!(cpu[0].name.as_ref(), "p30.exe");
        assert_eq!(cpu[0].value, 3_000);
        assert_eq!(cpu[TOP_N - 1].name.as_ref(), "p11.exe");
        assert!(cpu.windows(2).all(|pair| pair[0].value >= pair[1].value));
        assert!(cpu.iter().all(|entry| entry.key.pid != 0));
        let memory = history.top_at(0, ProcessMetric::Memory);
        assert_eq!(memory[0].value, 3_000);
        assert!(memory.iter().all(|entry| entry.name.as_ref() != "zero.exe"));
        // Nothing reported GPU or I/O, so those lists are empty.
        assert!(history.top_at(0, ProcessMetric::Gpu).is_empty());
        assert!(history.top_at(0, ProcessMetric::Io).is_empty());
        // Unknown samples give nothing.
        assert!(history.top_at(5, ProcessMetric::Cpu).is_empty());
    }

    #[test]
    fn top_lists_cover_io_and_gpu() {
        let mut history = SystemHistory::with_capacity(4);
        let processes = vec![
            process(1, "a.exe", 1.0, 10, 500.0, 5.5),
            process(2, "b.exe", 1.0, 10, 2_500.0, 40.0),
        ];
        history.push_at(&snapshot(make_system(1.0, 1, &[], &[], &[]), processes), 5);
        let io = history.top_at(0, ProcessMetric::Io);
        assert_eq!(io[0].name.as_ref(), "b.exe");
        assert_eq!(io[0].value, 2_500);
        let gpu = history.top_at(0, ProcessMetric::Gpu);
        assert_eq!((gpu[0].name.as_ref(), gpu[0].value), ("b.exe", 4_000));
        assert_eq!((gpu[1].name.as_ref(), gpu[1].value), ("a.exe", 550));
    }

    #[test]
    fn interned_processes_are_evicted_when_the_ring_wraps() {
        let mut history = SystemHistory::with_capacity(5);
        // Each sample mentions one process that exists only in that sample.
        for i in 0..40_u32 {
            let processes = vec![process(i + 1, &format!("job{i}.exe"), 5.0, 64, 0.0, 0.0)];
            history.push_at(
                &snapshot(make_system(1.0, 1, &[], &[], &[]), processes),
                u64::from(i) * 1_000,
            );
        }
        // Five samples remain, each referencing its own process in two lists.
        assert_eq!(history.tracked_processes(), 5);
        assert!(history.top_at(34, ProcessMetric::Cpu).is_empty());
        let newest = history.top_at(39, ProcessMetric::Cpu);
        assert_eq!(newest[0].name.as_ref(), "job39.exe");
        // A process that stays is shared, not duplicated.
        let mut history = SystemHistory::with_capacity(5);
        for i in 0..20_u32 {
            let processes = vec![process(7, "steady.exe", 5.0, 64, 0.0, 0.0)];
            history.push_at(
                &snapshot(make_system(1.0, 1, &[], &[], &[]), processes),
                u64::from(i) * 1_000,
            );
        }
        assert_eq!(history.tracked_processes(), 1);
    }

    #[test]
    fn a_process_reusing_a_pid_is_a_different_entry() {
        let mut history = SystemHistory::with_capacity(5);
        let mut first = process(9, "old.exe", 5.0, 64, 0.0, 0.0);
        let mut second = process(9, "new.exe", 6.0, 64, 0.0, 0.0);
        second.key.create_time = first.key.create_time + 1;
        first.app_root = first.key;
        second.app_root = second.key;
        history.push_at(
            &snapshot(make_system(1.0, 1, &[], &[], &[]), vec![first]),
            0,
        );
        history.push_at(
            &snapshot(make_system(1.0, 1, &[], &[], &[]), vec![second]),
            1_000,
        );
        assert_eq!(history.tracked_processes(), 2);
        assert_eq!(
            history.top_at(0, ProcessMetric::Cpu)[0].name.as_ref(),
            "old.exe"
        );
        assert_eq!(
            history.top_at(1, ProcessMetric::Cpu)[0].name.as_ref(),
            "new.exe"
        );
    }

    #[test]
    fn sample_times_are_monotonic_and_searchable() {
        let mut history = SystemHistory::with_capacity(8);
        assert_eq!(history.seq_at_time(5), None);
        for i in 0..12_u64 {
            // A clock that steps backwards at sample 6 must not break the order.
            let time = if i == 6 { 3_000 } else { 10_000 + i * 1_000 };
            history.push_at(
                &snapshot(make_system(1.0, 1, &[], &[], &[]), Vec::new()),
                time,
            );
        }
        assert_eq!(history.first_seq(), 4);
        assert_eq!(history.last_seq(), Some(11));
        let times: Vec<_> = (4..12).map(|seq| history.time_ms(seq).unwrap()).collect();
        assert!(times.windows(2).all(|pair| pair[0] <= pair[1]));
        assert_eq!(history.time_ms(3), None);
        assert_eq!(history.seq_at_time(0), Some(4));
        assert_eq!(history.seq_at_time(10_000_000), Some(11));
        assert_eq!(history.seq_at_time(history.time_ms(9).unwrap()), Some(9));
        // Between two samples the closer one wins.
        let nine = history.time_ms(9).unwrap();
        let ten = history.time_ms(10).unwrap();
        assert_eq!(history.seq_at_time(nine + (ten - nine) / 4), Some(9));
        assert_eq!(history.seq_at_time(ten - (ten - nine) / 4), Some(10));
    }

    #[test]
    fn full_hour_with_top_lists_stays_under_four_megabytes() {
        let mut history = SystemHistory::new();
        let system = make_system(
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
        // 400 processes with long names; the busy ones change every sample, so every list
        // is full and the interned table churns as the ring wraps.
        let names: Vec<Arc<str>> = (0..400)
            .map(|i| Arc::from(format!("some-long-application-name-{i:03}.exe")))
            .collect();
        let mut elapsed_samples = 0_u64;
        for sample in 0..(CAPACITY as u64 + 600) {
            let processes: Vec<_> = (0..400_u32)
                .map(|i| {
                    let shifted = (u64::from(i) * 7 + sample * 13) % 400;
                    let mut p = process(
                        i + 1,
                        "x",
                        0.1 + shifted as f32 * 0.2,
                        1_000 + shifted * 50,
                        shifted as f64 * 3.0,
                        (shifted % 50) as f32 + 1.0,
                    );
                    p.name = Arc::clone(&names[i as usize]);
                    p
                })
                .collect();
            history.push_at(
                &snapshot(system.clone(), processes),
                1_700_000_000_000 + sample * 1_000,
            );
            elapsed_samples += 1;
        }
        assert_eq!(history.len(), CAPACITY);
        assert_eq!(elapsed_samples, CAPACITY as u64 + 600);
        let bytes = history.estimated_bytes();
        assert!(
            bytes < MAX_BYTES,
            "history too large: {bytes} bytes (limit {MAX_BYTES})"
        );
        // Every list of every retained sample is full.
        let newest = history.last_seq().unwrap();
        for metric in ProcessMetric::ALL {
            assert_eq!(history.top_at(newest, metric).len(), TOP_N);
            assert_eq!(history.top_at(history.first_seq(), metric).len(), TOP_N);
        }
        assert!(history.tracked_processes() <= 400);
    }
}
