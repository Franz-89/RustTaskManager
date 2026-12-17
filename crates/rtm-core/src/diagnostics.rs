//! Detection of the usual causes of a slow PC from the stream of snapshots.
//!
//! The engine is pure: it reads [`Snapshot`]s and makes no OS calls. Durations come
//! from the snapshot `elapsed` field, so tests can drive time without sleeping.
//! The wall clock is only used to stamp findings for display and can be replaced
//! with [`DiagnosticsEngine::with_clock`].
//!
//! A condition becomes a [`Finding`] once it has held for its sustain time, and the
//! finding is resolved once the condition has been false for [`CLEAR_AFTER`], so a
//! value hovering around a threshold does not make findings flap.

use std::{
    collections::HashMap,
    mem::size_of,
    sync::Arc,
    time::{Duration, SystemTime},
};

use crate::model::{ProcessKey, SamplingMode, Snapshot};

/// A CPU hog uses at least this share of one core...
pub const CPU_HOG_PERCENT_OF_CORE: f32 = 90.0;
/// ...for at least this long.
pub const CPU_HOG_SUSTAIN: Duration = Duration::from_secs(30);
/// A CPU hog that lasts this long is a high severity finding.
pub const CPU_HOG_HIGH_AFTER: Duration = Duration::from_secs(5 * 60);

/// Interval between samples of the per-process growth series.
pub const SAMPLE_INTERVAL: Duration = Duration::from_secs(10);
/// Samples in a growth series: 10 minutes at [`SAMPLE_INTERVAL`], both ends included.
pub const SERIES_LEN: usize = 61;
/// Minimum coefficient of determination of the linear fit for "steady" growth.
pub const GROWTH_MIN_R2: f64 = 0.9;
/// Private bytes must grow at least this fast (bytes per minute).
pub const MEMORY_GROWTH_MIN_BYTES_PER_MIN: f64 = 5.0 * 1024.0 * 1024.0;
/// Below this rate a memory growth finding is only informational.
pub const MEMORY_GROWTH_WARNING_BYTES_PER_MIN: f64 = 20.0 * 1024.0 * 1024.0;
/// Handles must grow at least this fast (handles per minute)...
pub const HANDLE_GROWTH_MIN_PER_MIN: f64 = 100.0;
/// ...and the process must hold at least this many.
pub const HANDLE_GROWTH_MIN_TOTAL: u32 = 10_000;
/// The handle series of a process is only kept once it holds this many handles.
pub const HANDLE_TRACK_MIN: u32 = 1_000;

/// A window that does not respond for this long is a finding...
pub const NOT_RESPONDING_SUSTAIN: Duration = Duration::from_secs(5);
/// ...and a high severity one after this long.
pub const NOT_RESPONDING_HIGH_AFTER: Duration = Duration::from_secs(30);

/// Committed memory at or above this share of the limit...
pub const COMMIT_HIGH_PERCENT: f32 = 90.0;
/// ...is a high severity finding from this share.
pub const COMMIT_CRITICAL_PERCENT: f32 = 95.0;
/// Available physical memory below this share...
pub const MEMORY_LOW_PERCENT: f32 = 10.0;
/// ...is a high severity finding below this share.
pub const MEMORY_CRITICAL_PERCENT: f32 = 5.0;
/// Hard faults (pages read from disk) per second at or above this rate.
pub const HEAVY_PAGING_PER_SEC: f64 = 500.0;
/// Paging file use at or above this share of its total size...
pub const PAGEFILE_HIGH_PERCENT: f32 = 80.0;
/// ...keeps an active finding alive down to this share (hysteresis).
pub const PAGEFILE_KEEP_PERCENT: f32 = 70.0;
/// ...and must hold this long, together with a high hard fault rate.
pub const PAGEFILE_SUSTAIN: Duration = Duration::from_secs(60);
/// Disk active time at or above this share.
pub const DISK_BUSY_PERCENT: f32 = 95.0;
/// GPU utilization at or above this share.
pub const GPU_BUSY_PERCENT: f32 = 95.0;
/// How long a system-wide condition must hold before it becomes a finding.
pub const SYSTEM_SUSTAIN: Duration = Duration::from_secs(30);

/// How long a condition must be false before its finding is resolved.
pub const CLEAR_AFTER: Duration = Duration::from_secs(15);
/// Resolved findings stay in the list this long.
pub const RESOLVED_KEPT: Duration = Duration::from_secs(60 * 60);
/// At most this many resolved findings are kept.
pub const MAX_RESOLVED: usize = 100;

/// What was detected, with the latest values.
#[derive(Clone, Debug, PartialEq)]
pub enum FindingKind {
    /// A process uses at least 90% of one core.
    CpuHog {
        key: ProcessKey,
        name: Arc<str>,
        percent_of_core: f32,
    },
    /// Private bytes of a process grow steadily.
    MemoryGrowth {
        key: ProcessKey,
        name: Arc<str>,
        bytes_per_min: f64,
    },
    /// The handle count of a process grows steadily.
    HandleGrowth {
        key: ProcessKey,
        name: Arc<str>,
        handles_per_min: f64,
    },
    /// A window of the process does not respond.
    NotResponding { key: ProcessKey, name: Arc<str> },
    /// Committed memory is close to the commit limit.
    CommitHigh { percent: f32 },
    /// Little physical memory is available.
    MemoryLow { available_percent: f32 },
    /// The system reads many pages from disk.
    HeavyPaging { faults_per_sec: f64 },
    /// The paging file is nearly full while the system reads many pages from disk.
    PagefilePressure {
        used_percent: f32,
        used: u64,
        total: u64,
        faults_per_sec: f64,
    },
    /// A disk is busy almost all the time.
    DiskBusy { disk: Arc<str>, active_percent: f32 },
    /// A GPU is busy almost all the time.
    GpuBusy { gpu: Arc<str>, percent: f32 },
}

/// How serious a finding is. Ordered: `Info < Warning < High`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    Info,
    Warning,
    High,
}

/// One detected problem, active or recently resolved.
#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
    /// Stable while the finding lasts; a recurrence gets a new id.
    pub id: u64,
    /// The latest values.
    pub kind: FindingKind,
    pub severity: Severity,
    pub started: SystemTime,
    /// `Some` once resolved.
    pub ended: Option<SystemTime>,
}

/// Tracks one condition over time: since when it holds, since when it stopped
/// holding, and the finding it produced.
#[derive(Clone, Copy, Debug, Default)]
struct Cond {
    /// Engine time at which the current streak of "true" started.
    since: Option<Duration>,
    /// Engine time at which an active finding's condition became false.
    clear_since: Option<Duration>,
    active: Option<u64>,
}

impl Cond {
    fn idle(&self) -> bool {
        self.since.is_none() && self.active.is_none()
    }

    /// How long the condition has held, counting the current update.
    fn held(&self, now: Duration) -> Duration {
        self.since.map_or(Duration::ZERO, |since| now - since)
    }
}

/// What one update says about one condition.
enum Obs {
    /// Not evaluated in this update; the state is left as it is.
    Skip,
    Clear,
    Holds(FindingKind, Severity),
}

/// Fixed-size ring of the latest `N` values.
#[derive(Clone, Copy)]
struct Ring<T: Copy + Default, const N: usize> {
    buf: [T; N],
    next: u8,
    len: u8,
}

impl<T: Copy + Default, const N: usize> Ring<T, N> {
    fn new() -> Self {
        Self {
            buf: [T::default(); N],
            next: 0,
            len: 0,
        }
    }

    fn push(&mut self, value: T) {
        self.buf[usize::from(self.next)] = value;
        self.next = ((usize::from(self.next) + 1) % N) as u8;
        self.len = (usize::from(self.len) + 1).min(N) as u8;
    }

    fn is_full(&self) -> bool {
        usize::from(self.len) == N
    }

    /// The `i`-th value counting from the oldest.
    fn get(&self, i: usize) -> T {
        let start = (usize::from(self.next) + N - usize::from(self.len)) % N;
        self.buf[(start + i) % N]
    }
}

type Series = Ring<u32, SERIES_LEN>;
type Minutes = Ring<f64, SERIES_LEN>;

/// Least squares fit of `values` against `times` (minutes). Returns the slope per
/// minute and R². Both rings must be full.
fn fit(times: &Minutes, values: &Series) -> Option<(f64, f64)> {
    let n = SERIES_LEN as f64;
    let t0 = times.get(0);
    let (mut sx, mut sy) = (0.0, 0.0);
    for i in 0..SERIES_LEN {
        sx += times.get(i) - t0;
        sy += f64::from(values.get(i));
    }
    let (mx, my) = (sx / n, sy / n);
    let (mut sxx, mut sxy, mut syy) = (0.0, 0.0, 0.0);
    for i in 0..SERIES_LEN {
        let dx = times.get(i) - t0 - mx;
        let dy = f64::from(values.get(i)) - my;
        sxx += dx * dx;
        sxy += dx * dy;
        syy += dy * dy;
    }
    if sxx <= 0.0 || syy <= 0.0 {
        return None;
    }
    Some((sxy / sxx, sxy * sxy / (sxx * syy)))
}

/// Conditions tracked per process, allocated only while one of them is in progress.
type ProcConds = [Cond; 4];
const CPU: usize = 0;
const HUNG: usize = 1;
const MEMORY: usize = 2;
const HANDLES: usize = 3;

struct ProcState {
    /// Update counter value of the last snapshot that listed the process.
    seen: u64,
    /// Private bytes in KiB at each growth sample.
    private: Box<Series>,
    /// Handle counts at each growth sample, kept for processes with many handles.
    handles: Option<Box<Series>>,
    conds: Option<Box<ProcConds>>,
}

/// The finding list and the clocks.
struct Book {
    findings: Vec<Finding>,
    /// Engine time at which each resolved finding ended.
    ended_at: HashMap<u64, Duration>,
    next_id: u64,
    generation: u64,
    /// Time accumulated from the snapshot `elapsed` values.
    now: Duration,
    clock: Box<dyn Fn() -> SystemTime + Send>,
}

impl Book {
    /// Wall clock time of an engine time in the past.
    fn wall(&self, at: Duration) -> SystemTime {
        let now = (self.clock)();
        now.checked_sub(self.now.saturating_sub(at)).unwrap_or(now)
    }

    fn position(&self, id: u64) -> Option<usize> {
        self.findings.iter().position(|finding| finding.id == id)
    }

    fn sort(&mut self) {
        use std::cmp::{Ordering, Reverse};
        self.findings.sort_by(|a, b| match (a.ended, b.ended) {
            (None, None) => Reverse(a.severity)
                .cmp(&Reverse(b.severity))
                .then(a.started.cmp(&b.started))
                .then(a.id.cmp(&b.id)),
            (Some(x), Some(y)) => y.cmp(&x).then(b.id.cmp(&a.id)),
            (None, Some(_)) => Ordering::Less,
            (Some(_), None) => Ordering::Greater,
        });
    }

    /// Applies one observation to a condition.
    fn drive(&mut self, cond: &mut Cond, obs: Obs, sustain: Duration) {
        let now = self.now;
        match obs {
            Obs::Skip => {}
            Obs::Holds(kind, severity) => {
                cond.clear_since = None;
                let since = *cond.since.get_or_insert(now);
                match cond.active {
                    Some(id) => self.update(id, kind, severity),
                    None if now - since >= sustain => {
                        cond.active = Some(self.add(kind, severity, since));
                    }
                    None => {}
                }
            }
            Obs::Clear => match cond.active {
                Some(id) => {
                    let cleared = *cond.clear_since.get_or_insert(now);
                    if now - cleared >= CLEAR_AFTER {
                        self.resolve(id, cleared);
                        *cond = Cond::default();
                    }
                }
                None => cond.since = None,
            },
        }
    }

    /// Resolves the finding of a condition at once (the process went away).
    fn drop_cond(&mut self, cond: &mut Cond) {
        if let Some(id) = cond.active {
            self.resolve(id, self.now);
        }
        *cond = Cond::default();
    }

    fn add(&mut self, kind: FindingKind, severity: Severity, since: Duration) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        let started = self.wall(since);
        self.findings.push(Finding {
            id,
            kind,
            severity,
            started,
            ended: None,
        });
        self.sort();
        self.generation += 1;
        id
    }

    fn update(&mut self, id: u64, kind: FindingKind, severity: Severity) {
        let Some(index) = self.position(id) else {
            return;
        };
        let finding = &mut self.findings[index];
        finding.kind = kind;
        if finding.severity != severity {
            finding.severity = severity;
            self.sort();
            self.generation += 1;
        }
    }

    fn resolve(&mut self, id: u64, at: Duration) {
        let ended = self.wall(at);
        let Some(index) = self.position(id) else {
            return;
        };
        self.findings[index].ended = Some(ended);
        self.ended_at.insert(id, at);
        self.sort();
        self.generation += 1;
    }

    /// Drops resolved findings that are too old or too many.
    fn expire(&mut self) {
        if self.ended_at.is_empty() {
            return;
        }
        let now = self.now;
        let mut doomed: Vec<u64> = self
            .ended_at
            .iter()
            .filter(|(_, at)| now.saturating_sub(**at) > RESOLVED_KEPT)
            .map(|(id, _)| *id)
            .collect();
        if self.ended_at.len() - doomed.len() > MAX_RESOLVED {
            let mut rest: Vec<(u64, Duration)> = self
                .ended_at
                .iter()
                .filter(|(id, _)| !doomed.contains(id))
                .map(|(id, at)| (*id, *at))
                .collect();
            rest.sort_by_key(|(_, at)| std::cmp::Reverse(*at));
            doomed.extend(rest.iter().skip(MAX_RESOLVED).map(|(id, _)| *id));
        }
        if doomed.is_empty() {
            return;
        }
        for id in &doomed {
            self.ended_at.remove(id);
        }
        self.findings
            .retain(|finding| !doomed.contains(&finding.id));
        self.generation += 1;
    }
}

/// Detects slow-PC causes. The UI owns one engine and feeds it every snapshot.
pub struct DiagnosticsEngine {
    book: Book,
    procs: HashMap<ProcessKey, ProcState>,
    commit: Cond,
    memory_low: Cond,
    paging: Cond,
    pagefile: Cond,
    disks: HashMap<Arc<str>, (Cond, u64)>,
    gpus: HashMap<Arc<str>, (Cond, u64)>,
    /// Engine time of the last growth sample.
    last_sample: Option<Duration>,
    /// Minutes of each growth sample, aligned with the per-process series.
    sample_minutes: Minutes,
    /// Number of updates so far; marks which entries the latest update saw.
    pass: u64,
}

impl Default for DiagnosticsEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl DiagnosticsEngine {
    /// Creates an engine with no history, stamping findings with the system clock.
    pub fn new() -> Self {
        Self::with_clock(SystemTime::now)
    }

    /// Like [`Self::new`], with the wall clock replaced (for tests).
    pub fn with_clock(clock: impl Fn() -> SystemTime + Send + 'static) -> Self {
        Self {
            book: Book {
                findings: Vec::new(),
                ended_at: HashMap::new(),
                next_id: 0,
                generation: 0,
                now: Duration::ZERO,
                clock: Box::new(clock),
            },
            procs: HashMap::new(),
            commit: Cond::default(),
            memory_low: Cond::default(),
            paging: Cond::default(),
            pagefile: Cond::default(),
            disks: HashMap::new(),
            gpus: HashMap::new(),
            last_sample: None,
            sample_minutes: Ring::new(),
            pass: 0,
        }
    }

    /// Active findings first (by severity, then start time), then findings
    /// resolved in the last hour (newest first).
    pub fn findings(&self) -> &[Finding] {
        &self.book.findings
    }

    /// Changes whenever a finding appears, is resolved, changes severity or
    /// expires. The values inside a finding are refreshed without changing it.
    pub fn generation(&self) -> u64 {
        self.book.generation
    }

    /// Feeds one snapshot. Cheap enough to call on every snapshot.
    pub fn update(&mut self, snapshot: &Snapshot) {
        self.pass += 1;
        self.book.now += snapshot.elapsed;
        self.update_system(snapshot);
        if snapshot.mode == SamplingMode::Full {
            self.update_processes(snapshot);
        }
        self.book.expire();
    }

    fn update_system(&mut self, snapshot: &Snapshot) {
        let system = &snapshot.system;
        let memory = &system.memory;
        let book = &mut self.book;

        let commit = (memory.commit_limit > 0)
            .then(|| (memory.commit_total as f64 / memory.commit_limit as f64 * 100.0) as f32);
        let obs = match commit {
            Some(percent) if percent >= COMMIT_HIGH_PERCENT => Obs::Holds(
                FindingKind::CommitHigh { percent },
                if percent >= COMMIT_CRITICAL_PERCENT {
                    Severity::High
                } else {
                    Severity::Warning
                },
            ),
            _ => Obs::Clear,
        };
        book.drive(&mut self.commit, obs, SYSTEM_SUSTAIN);

        let available = (memory.physical_total > 0).then(|| {
            (memory.physical_available as f64 / memory.physical_total as f64 * 100.0) as f32
        });
        let obs = match available {
            Some(available_percent) if available_percent < MEMORY_LOW_PERCENT => Obs::Holds(
                FindingKind::MemoryLow { available_percent },
                if available_percent < MEMORY_CRITICAL_PERCENT {
                    Severity::High
                } else {
                    Severity::Warning
                },
            ),
            _ => Obs::Clear,
        };
        book.drive(&mut self.memory_low, obs, SYSTEM_SUSTAIN);

        let obs = match memory.hard_faults_per_sec {
            Some(faults_per_sec) if faults_per_sec >= HEAVY_PAGING_PER_SEC => Obs::Holds(
                FindingKind::HeavyPaging { faults_per_sec },
                Severity::Warning,
            ),
            _ => Obs::Clear,
        };
        book.drive(&mut self.paging, obs, SYSTEM_SUSTAIN);

        // A nearly full paging file alone is harmless: it matters when the system
        // is also reading pages back from disk. Once active, the finding is kept
        // at lower levels so a value near a threshold does not make it flap.
        let active = self.pagefile.active.is_some();
        let (use_floor, fault_floor) = if active {
            (PAGEFILE_KEEP_PERCENT, HEAVY_PAGING_PER_SEC / 2.0)
        } else {
            (PAGEFILE_HIGH_PERCENT, HEAVY_PAGING_PER_SEC)
        };
        let obs = match (memory.hard_faults_per_sec, memory.pagefile_total) {
            (Some(faults_per_sec), total) if total > 0 => {
                let used_percent = (memory.pagefile_used as f64 / total as f64 * 100.0) as f32;
                if used_percent >= use_floor && faults_per_sec >= fault_floor {
                    Obs::Holds(
                        FindingKind::PagefilePressure {
                            used_percent,
                            used: memory.pagefile_used,
                            total,
                            faults_per_sec,
                        },
                        if used_percent >= COMMIT_CRITICAL_PERCENT {
                            Severity::High
                        } else {
                            Severity::Warning
                        },
                    )
                } else {
                    Obs::Clear
                }
            }
            _ => Obs::Clear,
        };
        book.drive(&mut self.pagefile, obs, PAGEFILE_SUSTAIN);

        let pass = self.pass;
        for disk in system.disks.iter() {
            let entry = self.disks.entry(disk.name.clone()).or_default();
            entry.1 = pass;
            let obs = if disk.active_percent >= DISK_BUSY_PERCENT {
                Obs::Holds(
                    FindingKind::DiskBusy {
                        disk: disk.name.clone(),
                        active_percent: disk.active_percent,
                    },
                    Severity::Warning,
                )
            } else {
                Obs::Clear
            };
            book.drive(&mut entry.0, obs, SYSTEM_SUSTAIN);
        }
        for gpu in system.gpus.iter() {
            let entry = self.gpus.entry(gpu.name.clone()).or_default();
            entry.1 = pass;
            let obs = if gpu.utilization_percent >= GPU_BUSY_PERCENT {
                Obs::Holds(
                    FindingKind::GpuBusy {
                        gpu: gpu.name.clone(),
                        percent: gpu.utilization_percent,
                    },
                    Severity::Warning,
                )
            } else {
                Obs::Clear
            };
            book.drive(&mut entry.0, obs, SYSTEM_SUSTAIN);
        }
        // A device that disappeared stops holding; its entry goes once settled.
        for map in [&mut self.disks, &mut self.gpus] {
            map.retain(|_, (cond, seen)| {
                if *seen == pass {
                    return true;
                }
                book.drive(cond, Obs::Clear, SYSTEM_SUSTAIN);
                !cond.idle()
            });
        }
    }

    fn update_processes(&mut self, snapshot: &Snapshot) {
        let book = &mut self.book;
        let now = book.now;
        let pass = self.pass;
        let cores = snapshot.system.cpu.per_core_percent.len().max(1) as f32;
        let sample = self
            .last_sample
            .is_none_or(|last| now.saturating_sub(last) >= SAMPLE_INTERVAL);
        if sample {
            self.last_sample = Some(now);
            self.sample_minutes.push(now.as_secs_f64() / 60.0);
        }
        let times = &self.sample_minutes;

        for process in &snapshot.processes {
            let key = process.key;
            // The idle process reports the unused CPU, not a load.
            if key.pid == 0 {
                continue;
            }
            let percent_of_core = process.cpu_percent * cores;
            let state = self.procs.entry(key).or_insert_with(|| ProcState {
                seen: pass,
                private: Box::new(Ring::new()),
                handles: None,
                conds: None,
            });
            state.seen = pass;
            let held = |state: &ProcState, slot: usize| {
                state
                    .conds
                    .as_ref()
                    .map_or(Duration::ZERO, |conds| conds[slot].held(now))
            };

            let cpu = if percent_of_core >= CPU_HOG_PERCENT_OF_CORE {
                Obs::Holds(
                    FindingKind::CpuHog {
                        key,
                        name: process.name.clone(),
                        percent_of_core,
                    },
                    if held(state, CPU) >= CPU_HOG_HIGH_AFTER {
                        Severity::High
                    } else {
                        Severity::Warning
                    },
                )
            } else {
                Obs::Clear
            };
            let hung = if process.window.as_ref().is_some_and(|w| w.hung) {
                Obs::Holds(
                    FindingKind::NotResponding {
                        key,
                        name: process.name.clone(),
                    },
                    if held(state, HUNG) >= NOT_RESPONDING_HIGH_AFTER {
                        Severity::High
                    } else {
                        Severity::Warning
                    },
                )
            } else {
                Obs::Clear
            };
            let (mut memory, mut handles) = (Obs::Skip, Obs::Skip);
            if sample {
                state
                    .private
                    .push((process.private_bytes / 1024).min(u64::from(u32::MAX)) as u32);
                if state.handles.is_none() && process.handle_count >= HANDLE_TRACK_MIN {
                    state.handles = Some(Box::new(Ring::new()));
                }
                if let Some(series) = state.handles.as_mut() {
                    series.push(process.handle_count);
                }
                memory = growth_obs(times, &state.private, 1024.0, |rate| {
                    let severity = if rate < MEMORY_GROWTH_WARNING_BYTES_PER_MIN {
                        Severity::Info
                    } else {
                        Severity::Warning
                    };
                    (rate >= MEMORY_GROWTH_MIN_BYTES_PER_MIN).then(|| {
                        (
                            FindingKind::MemoryGrowth {
                                key,
                                name: process.name.clone(),
                                bytes_per_min: rate,
                            },
                            severity,
                        )
                    })
                });
                handles = match state.handles.as_deref() {
                    Some(series) if process.handle_count >= HANDLE_GROWTH_MIN_TOTAL => {
                        growth_obs(times, series, 1.0, |rate| {
                            (rate >= HANDLE_GROWTH_MIN_PER_MIN).then(|| {
                                (
                                    FindingKind::HandleGrowth {
                                        key,
                                        name: process.name.clone(),
                                        handles_per_min: rate,
                                    },
                                    Severity::Warning,
                                )
                            })
                        })
                    }
                    _ => Obs::Clear,
                };
            }

            let observations = [cpu, hung, memory, handles];
            if state.conds.is_none()
                && observations
                    .iter()
                    .all(|obs| matches!(obs, Obs::Clear | Obs::Skip))
            {
                continue;
            }
            let conds = state.conds.get_or_insert_with(Default::default);
            for (slot, obs) in observations.into_iter().enumerate() {
                let sustain = match slot {
                    CPU => CPU_HOG_SUSTAIN,
                    HUNG => NOT_RESPONDING_SUSTAIN,
                    MEMORY | HANDLES => Duration::ZERO,
                    _ => unreachable!("four conditions per process"),
                };
                book.drive(&mut conds[slot], obs, sustain);
            }
            if conds.iter().all(Cond::idle) {
                state.conds = None;
            }
        }

        // Processes that exited resolve their findings immediately.
        self.procs.retain(|_, state| {
            if state.seen == pass {
                return true;
            }
            if let Some(conds) = state.conds.as_mut() {
                for cond in conds.iter_mut() {
                    book.drop_cond(cond);
                }
            }
            false
        });
    }

    /// Estimated memory held by the engine, in bytes.
    #[doc(hidden)]
    pub fn approx_memory_bytes(&self) -> usize {
        let entry = size_of::<(ProcessKey, ProcState)>() + 1;
        let mut total = self.procs.capacity() * entry;
        for state in self.procs.values() {
            total += size_of::<Series>();
            total += state.handles.as_ref().map_or(0, |_| size_of::<Series>());
            total += state.conds.as_ref().map_or(0, |_| size_of::<ProcConds>());
        }
        total += (self.disks.capacity() + self.gpus.capacity()) * 64;
        total += self.book.findings.capacity() * size_of::<Finding>();
        total += self.book.ended_at.capacity() * 32;
        total
    }
}

/// Evaluates a growth series. `unit` converts a stored value to the reported unit
/// (KiB to bytes). `make` turns a rate into a finding when it is fast enough.
fn growth_obs(
    times: &Minutes,
    values: &Series,
    unit: f64,
    make: impl FnOnce(f64) -> Option<(FindingKind, Severity)>,
) -> Obs {
    if !values.is_full() || !times.is_full() {
        return Obs::Clear;
    }
    // Cheap rejection before the fit: growth needs the end to be above the start.
    if values.get(SERIES_LEN - 1) <= values.get(0) {
        return Obs::Clear;
    }
    let Some((slope, r2)) = fit(times, values) else {
        return Obs::Clear;
    };
    if r2 < GROWTH_MIN_R2 || slope <= 0.0 {
        return Obs::Clear;
    }
    match make(slope * unit) {
        Some((kind, severity)) => Obs::Holds(kind, severity),
        None => Obs::Clear,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        CpuStats, DiskStats, GpuStats, IoCounters, IoRates, MemoryStats, ProcessStats, SystemStats,
        WindowInfo,
    };
    use std::{
        sync::atomic::{AtomicU64, Ordering},
        time::{Instant, UNIX_EPOCH},
    };

    const MB: u64 = 1024 * 1024;
    const WALL_START: u64 = 1_000_000;

    /// Drives an engine with a controllable wall clock, one second per update.
    struct Harness {
        engine: DiagnosticsEngine,
        wall: Arc<AtomicU64>,
        started: Instant,
        seq: u64,
    }

    impl Harness {
        fn new() -> Self {
            let wall = Arc::new(AtomicU64::new(WALL_START));
            let clock = wall.clone();
            Self {
                engine: DiagnosticsEngine::with_clock(move || {
                    UNIX_EPOCH + Duration::from_secs(clock.load(Ordering::Relaxed))
                }),
                wall,
                started: Instant::now(),
                seq: 0,
            }
        }

        fn snapshot(&mut self, system: SystemStats, processes: Vec<ProcessStats>) -> Snapshot {
            self.seq += 1;
            let elapsed = if self.seq == 1 {
                Duration::ZERO
            } else {
                Duration::from_secs(1)
            };
            self.wall.fetch_add(elapsed.as_secs(), Ordering::Relaxed);
            Snapshot {
                seq: self.seq,
                taken_at: self.started,
                elapsed,
                mode: SamplingMode::Full,
                system,
                processes,
                started: Vec::new(),
                exited: Vec::new(),
            }
        }

        /// A machine with 4 cores and nothing wrong.
        fn system() -> SystemStats {
            SystemStats {
                cpu: CpuStats {
                    per_core_percent: vec![0.0; 4].into_boxed_slice(),
                    ..CpuStats::default()
                },
                memory: healthy_memory(),
                ..SystemStats::default()
            }
        }

        /// Runs `seconds` updates, each built from its index.
        fn run(
            &mut self,
            seconds: u32,
            mut build: impl FnMut(&mut SystemStats, u32) -> Vec<ProcessStats>,
        ) {
            for i in 0..seconds {
                let mut system = Self::system();
                let processes = build(&mut system, i);
                let snapshot = self.snapshot(system, processes);
                self.engine.update(&snapshot);
            }
        }

        fn active(&self) -> Vec<&Finding> {
            self.engine
                .findings()
                .iter()
                .filter(|f| f.ended.is_none())
                .collect()
        }
    }

    fn healthy_memory() -> MemoryStats {
        MemoryStats {
            physical_total: 16 * 1024 * MB,
            physical_available: 8 * 1024 * MB,
            commit_total: 8 * 1024 * MB,
            commit_limit: 32 * 1024 * MB,
            hard_faults_per_sec: Some(0.0),
            ..MemoryStats::default()
        }
    }

    fn process(pid: u32, create_time: u64, name: &str) -> ProcessStats {
        let key = ProcessKey { pid, create_time };
        ProcessStats {
            key,
            parent_pid: 0,
            session_id: 1,
            name: Arc::from(name),
            cpu_time: Duration::ZERO,
            cpu_percent: 0.0,
            private_bytes: 50 * MB,
            working_set: 50 * MB,
            peak_working_set: 50 * MB,
            handle_count: 100,
            thread_count: 4,
            suspended: false,
            io_total: IoCounters::default(),
            io_rates: IoRates::default(),
            gpu: None,
            window: None,
            details: None,
            app_root: key,
        }
    }

    /// A process using 100% of one core of the 4-core test machine.
    fn spinner(pid: u32, create_time: u64) -> ProcessStats {
        let mut p = process(pid, create_time, "spin.exe");
        p.cpu_percent = 25.0;
        p
    }

    fn hung_process() -> ProcessStats {
        let mut p = process(20, 1, "stuck.exe");
        p.window = Some(WindowInfo {
            hwnd: 1,
            title: Arc::from("w"),
            hung: true,
        });
        p
    }

    fn at(offset: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(WALL_START + offset)
    }

    #[test]
    fn cpu_hog_after_thirty_seconds_and_high_after_five_minutes() {
        let mut h = Harness::new();
        // 4 cores: 25% of the machine is 100% of one core.
        h.run(30, |_, _| vec![spinner(10, 1)]);
        assert!(h.engine.findings().is_empty(), "29 s are not enough");
        h.run(2, |_, _| vec![spinner(10, 1)]);
        let f = &h.engine.findings()[0];
        assert!(matches!(
            &f.kind,
            FindingKind::CpuHog { percent_of_core, .. } if (*percent_of_core - 100.0).abs() < 0.1
        ));
        assert_eq!(f.severity, Severity::Warning);
        // Stamped with when the condition began, not when it was reported.
        assert_eq!(f.started, at(0));
        h.run(300, |_, _| vec![spinner(10, 1)]);
        assert_eq!(h.engine.findings().len(), 1);
        assert_eq!(h.engine.findings()[0].severity, Severity::High);
    }

    #[test]
    fn cpu_below_threshold_is_not_a_hog() {
        let mut h = Harness::new();
        h.run(120, |_, _| {
            let mut p = process(10, 1, "calm.exe");
            p.cpu_percent = 20.0; // 80% of a core
            vec![p]
        });
        assert!(h.engine.findings().is_empty());
    }

    #[test]
    fn idle_process_is_ignored() {
        let mut h = Harness::new();
        h.run(120, |_, _| {
            let mut p = process(0, 0, "System Idle Process");
            p.cpu_percent = 99.0;
            vec![p]
        });
        assert!(h.engine.findings().is_empty());
    }

    #[test]
    fn hysteresis_prevents_flapping() {
        let mut h = Harness::new();
        h.run(40, |_, _| vec![spinner(10, 1)]);
        let id = h.engine.findings()[0].id;
        let generation = h.engine.generation();
        // 10 s of calm, then busy again: still the same finding.
        h.run(10, |_, _| vec![process(10, 1, "spin.exe")]);
        assert_eq!(h.active().len(), 1, "10 s of calm must not resolve");
        h.run(5, |_, _| vec![spinner(10, 1)]);
        assert_eq!(h.engine.findings().len(), 1);
        assert_eq!(h.engine.findings()[0].id, id, "same finding, not a new one");
        assert_eq!(h.engine.generation(), generation);
        // 15 s of calm resolve it.
        h.run(16, |_, _| vec![process(10, 1, "spin.exe")]);
        assert!(h.active().is_empty());
        assert!(h.engine.findings()[0].ended.is_some());
        assert!(h.engine.generation() > generation);
    }

    #[test]
    fn short_spikes_never_report() {
        let mut h = Harness::new();
        h.run(300, |_, i| {
            if i % 20 < 10 {
                vec![spinner(10, 1)]
            } else {
                vec![process(10, 1, "spin.exe")]
            }
        });
        assert!(h.engine.findings().is_empty());
    }

    #[test]
    fn process_exit_resolves_at_once() {
        let mut h = Harness::new();
        h.run(40, |_, _| vec![spinner(10, 1)]);
        assert_eq!(h.active().len(), 1);
        h.run(1, |_, _| vec![process(11, 1, "other.exe")]);
        assert!(h.active().is_empty());
        assert!(h.engine.findings()[0].ended.is_some());
    }

    #[test]
    fn pid_reuse_is_a_new_process() {
        let mut h = Harness::new();
        h.run(40, |_, _| vec![spinner(10, 1)]);
        let old = h.engine.findings()[0].id;
        // Same PID, new creation time, busy from its first sample.
        h.run(20, |_, _| vec![spinner(10, 2)]);
        assert!(
            h.active().is_empty(),
            "the new process has not run 30 s yet"
        );
        h.run(15, |_, _| vec![spinner(10, 2)]);
        let active = h.active();
        assert_eq!(active.len(), 1);
        assert_ne!(active[0].id, old);
        assert!(matches!(
            &active[0].kind,
            FindingKind::CpuHog { key, .. } if key.create_time == 2
        ));
    }

    #[test]
    fn not_responding_after_five_seconds_high_after_thirty() {
        let mut h = Harness::new();
        h.run(5, |_, _| vec![hung_process()]);
        assert!(h.engine.findings().is_empty());
        h.run(2, |_, _| vec![hung_process()]);
        assert!(matches!(
            h.engine.findings()[0].kind,
            FindingKind::NotResponding { .. }
        ));
        assert_eq!(h.engine.findings()[0].severity, Severity::Warning);
        h.run(30, |_, _| vec![hung_process()]);
        assert_eq!(h.engine.findings()[0].severity, Severity::High);
    }

    fn leaking(mb_per_min: u64) -> impl Fn(&mut SystemStats, u32) -> Vec<ProcessStats> {
        move |_, i| {
            let mut p = process(30, 1, "leak.exe");
            p.private_bytes = 100 * MB + u64::from(i) * mb_per_min * MB / 60;
            vec![p]
        }
    }

    #[test]
    fn memory_growth_needs_ten_minutes_of_steady_growth() {
        let mut h = Harness::new();
        let growing = leaking(8);
        h.run(590, &growing);
        assert!(h.engine.findings().is_empty());
        h.run(20, |s, i| growing(s, i + 590));
        let f = &h.engine.findings()[0];
        let FindingKind::MemoryGrowth { bytes_per_min, .. } = &f.kind else {
            panic!("{f:?}");
        };
        assert!(
            (*bytes_per_min / MB as f64 - 8.0).abs() < 0.5,
            "{bytes_per_min}"
        );
        assert_eq!(f.severity, Severity::Info);
    }

    #[test]
    fn fast_memory_growth_is_a_warning() {
        let mut h = Harness::new();
        h.run(650, leaking(30));
        assert_eq!(h.engine.findings()[0].severity, Severity::Warning);
    }

    #[test]
    fn slow_or_noisy_memory_is_not_growth() {
        let mut h = Harness::new();
        h.run(900, |_, i| {
            // 2 MB/min is below the minimum slope.
            let mut slow = process(30, 1, "slow.exe");
            slow.private_bytes = 100 * MB + u64::from(i) * 2 * MB / 60;
            // A sawtooth: large swings, no steady trend.
            let mut saw = process(31, 1, "saw.exe");
            saw.private_bytes = 100 * MB + u64::from(i % 120) * 3 * MB;
            vec![slow, saw]
        });
        assert!(h.engine.findings().is_empty());
    }

    #[test]
    fn memory_growth_resolves_when_the_process_levels_off() {
        let mut h = Harness::new();
        h.run(650, leaking(20));
        assert_eq!(h.active().len(), 1);
        h.run(700, |_, _| {
            let mut p = process(30, 1, "leak.exe");
            p.private_bytes = 400 * MB;
            vec![p]
        });
        assert!(h.active().is_empty());
    }

    #[test]
    fn handle_growth_needs_rate_and_total() {
        let mut h = Harness::new();
        // +150 per minute from 9 500: below 10 000 for the first 3 minutes.
        let leaking = |_: &mut SystemStats, i: u32| {
            let mut p = process(40, 1, "handles.exe");
            p.handle_count = 9_500 + i * 150 / 60;
            vec![p]
        };
        h.run(170, leaking);
        assert!(h.engine.findings().is_empty());
        h.run(1_000, |s, i| leaking(s, i + 170));
        assert!(h.engine.findings().iter().any(|f| matches!(
            &f.kind,
            FindingKind::HandleGrowth { handles_per_min, .. }
                if (*handles_per_min - 150.0).abs() < 10.0
        )));
    }

    #[test]
    fn slow_handle_growth_is_ignored() {
        let mut h = Harness::new();
        h.run(900, |_, i| {
            let mut p = process(40, 1, "handles.exe");
            p.handle_count = 12_000 + i * 50 / 60;
            vec![p]
        });
        assert!(h.engine.findings().is_empty());
    }

    #[test]
    fn commit_high_with_severity_levels() {
        let mut h = Harness::new();
        let commit = |percent: u64| {
            move |s: &mut SystemStats, _: u32| {
                s.memory.commit_total = s.memory.commit_limit / 100 * percent;
                Vec::new()
            }
        };
        h.run(30, commit(92));
        assert!(h.engine.findings().is_empty(), "29 s are not enough");
        h.run(3, commit(92));
        let f = &h.engine.findings()[0];
        assert!(matches!(f.kind, FindingKind::CommitHigh { percent } if percent > 91.0));
        assert_eq!(f.severity, Severity::Warning);
        h.run(1, commit(96));
        assert_eq!(h.engine.findings().len(), 1);
        assert_eq!(h.engine.findings()[0].severity, Severity::High);
    }

    #[test]
    fn memory_low_with_severity_levels() {
        let mut h = Harness::new();
        let low = |percent: u64| {
            move |s: &mut SystemStats, _: u32| {
                s.memory.physical_available = s.memory.physical_total / 100 * percent;
                Vec::new()
            }
        };
        h.run(40, low(8));
        assert_eq!(h.engine.findings()[0].severity, Severity::Warning);
        h.run(1, low(3));
        assert_eq!(h.engine.findings()[0].severity, Severity::High);
        assert!(matches!(
            h.engine.findings()[0].kind,
            FindingKind::MemoryLow { available_percent } if available_percent < 5.0
        ));
    }

    #[test]
    fn heavy_paging_needs_a_rate_and_duration() {
        let mut h = Harness::new();
        let paging = |rate: Option<f64>| {
            move |s: &mut SystemStats, _: u32| {
                s.memory.hard_faults_per_sec = rate;
                Vec::new()
            }
        };
        h.run(60, paging(Some(499.0)));
        h.run(60, paging(None));
        assert!(h.engine.findings().is_empty());
        h.run(31, paging(Some(800.0)));
        assert!(matches!(
            h.engine.findings()[0].kind,
            FindingKind::HeavyPaging { faults_per_sec } if faults_per_sec == 800.0
        ));
    }

    fn pagefile(
        used_percent: u64,
        rate: Option<f64>,
    ) -> impl FnMut(&mut SystemStats, u32) -> Vec<ProcessStats> {
        move |s, _| {
            s.memory.pagefile_total = 100 * 1024 * MB;
            s.memory.pagefile_used = used_percent * 1024 * MB;
            s.memory.hard_faults_per_sec = rate;
            Vec::new()
        }
    }

    /// The pagefile findings only: a high hard fault rate also raises HeavyPaging.
    fn pressure(h: &Harness) -> Vec<&Finding> {
        h.engine
            .findings()
            .iter()
            .filter(|f| matches!(f.kind, FindingKind::PagefilePressure { .. }))
            .collect()
    }

    #[test]
    fn pagefile_pressure_needs_both_signals_for_a_minute() {
        let mut h = Harness::new();
        // Full paging file but no reads, then reads but a roomy paging file.
        h.run(90, pagefile(95, Some(10.0)));
        h.run(90, pagefile(50, Some(900.0)));
        h.run(90, pagefile(95, None));
        assert!(pressure(&h).is_empty());
        h.run(60, pagefile(85, Some(800.0)));
        assert!(pressure(&h).is_empty(), "59 s are not enough");
        h.run(2, pagefile(85, Some(800.0)));
        let found = pressure(&h);
        assert_eq!(found.len(), 1);
        assert!(matches!(
            found[0].kind,
            FindingKind::PagefilePressure { used_percent, faults_per_sec, total, .. }
                if (used_percent - 85.0).abs() < 0.01 && faults_per_sec == 800.0
                    && total == 100 * 1024 * MB
        ));
        assert_eq!(found[0].severity, Severity::Warning);
        h.run(1, pagefile(96, Some(800.0)));
        assert_eq!(pressure(&h)[0].severity, Severity::High);
    }

    #[test]
    fn pagefile_pressure_has_hysteresis_and_resolves() {
        let mut h = Harness::new();
        h.run(62, pagefile(85, Some(800.0)));
        assert_eq!(pressure(&h).len(), 1);
        // Between the keep and enter levels the finding stays active.
        h.run(60, pagefile(75, Some(300.0)));
        assert!(pressure(&h)[0].ended.is_none());
        // Below the keep level it resolves after the clear delay.
        h.run(16, pagefile(60, Some(300.0)));
        assert!(pressure(&h)[0].ended.is_some());
        // The same middle values do not start a new finding.
        h.run(120, pagefile(75, Some(300.0)));
        assert_eq!(pressure(&h).len(), 1);
    }

    #[test]
    fn no_pagefile_is_never_pressure() {
        let mut h = Harness::new();
        h.run(120, |s, _| {
            s.memory.pagefile_total = 0;
            s.memory.pagefile_used = 0;
            s.memory.hard_faults_per_sec = Some(900.0);
            Vec::new()
        });
        assert!(pressure(&h).is_empty());
    }

    fn busy_devices(s: &mut SystemStats, _: u32) -> Vec<ProcessStats> {
        let disk = |name: &str, active_percent: f32| DiskStats {
            name: Arc::from(name),
            read_bytes_per_sec: 0.0,
            write_bytes_per_sec: 0.0,
            active_percent,
        };
        s.disks = vec![disk("0 C:", 97.0), disk("1 D:", 40.0)].into_boxed_slice();
        s.gpus = vec![GpuStats {
            name: Arc::from("GPU 0"),
            utilization_percent: 99.0,
            engines: Box::new([]),
            dedicated_used: 0,
            dedicated_total: 0,
            shared_used: 0,
            shared_total: 0,
            temperature_celsius: None,
        }]
        .into_boxed_slice();
        Vec::new()
    }

    #[test]
    fn disk_and_gpu_busy() {
        let mut h = Harness::new();
        h.run(31, busy_devices);
        let kinds: Vec<_> = h.engine.findings().iter().map(|f| f.kind.clone()).collect();
        assert_eq!(kinds.len(), 2, "{kinds:?}");
        assert!(kinds.iter().any(|k| matches!(
            k, FindingKind::DiskBusy { disk, .. } if &**disk == "0 C:"
        )));
        assert!(
            kinds
                .iter()
                .any(|k| matches!(k, FindingKind::GpuBusy { gpu, .. } if &**gpu == "GPU 0"))
        );
        // The devices vanish: findings resolve after the clear time.
        h.run(20, |_, _| Vec::new());
        assert!(h.active().is_empty());
        assert!(h.engine.disks.is_empty() && h.engine.gpus.is_empty());
    }

    #[test]
    fn ordering_by_severity_then_start_then_resolved_newest_first() {
        let mut h = Harness::new();
        let low = |s: &mut SystemStats| {
            s.memory.physical_available = s.memory.physical_total / 100 * 8;
        };
        h.run(31, |s, _| {
            low(s);
            Vec::new()
        });
        h.run(31, |s, _| {
            low(s);
            s.memory.commit_total = s.memory.commit_limit / 100 * 97;
            Vec::new()
        });
        let f = h.engine.findings();
        assert_eq!(f.len(), 2);
        assert!(matches!(f[0].kind, FindingKind::CommitHigh { .. }));
        assert_eq!(f[0].severity, Severity::High);
        assert!(matches!(f[1].kind, FindingKind::MemoryLow { .. }));
        // The commit finding resolves first, memory low later: newest first.
        h.run(20, |s, _| {
            low(s);
            Vec::new()
        });
        h.run(20, |_, _| Vec::new());
        let f = h.engine.findings();
        assert!(f.iter().all(|f| f.ended.is_some()));
        assert!(matches!(f[0].kind, FindingKind::MemoryLow { .. }));
        assert!(matches!(f[1].kind, FindingKind::CommitHigh { .. }));
    }

    #[test]
    fn resolved_findings_expire_after_an_hour() {
        let mut h = Harness::new();
        h.run(31, |s, _| {
            s.memory.commit_total = s.memory.commit_limit / 100 * 92;
            Vec::new()
        });
        h.run(20, |_, _| Vec::new());
        assert_eq!(h.engine.findings().len(), 1);
        let generation = h.engine.generation();
        h.run(3_500, |_, _| Vec::new());
        assert_eq!(h.engine.findings().len(), 1);
        h.run(200, |_, _| Vec::new());
        assert!(h.engine.findings().is_empty());
        assert!(h.engine.generation() > generation);
    }

    #[test]
    fn system_only_snapshots_do_not_resolve_process_findings() {
        let mut h = Harness::new();
        h.run(40, |_, _| vec![spinner(10, 1)]);
        for _ in 0..30 {
            let mut snapshot = h.snapshot(Harness::system(), Vec::new());
            snapshot.mode = SamplingMode::SystemOnly;
            h.engine.update(&snapshot);
        }
        assert_eq!(h.active().len(), 1);
    }

    #[test]
    fn generation_is_stable_without_changes() {
        let mut h = Harness::new();
        h.run(10, |_, _| vec![process(1, 1, "a.exe")]);
        let generation = h.engine.generation();
        h.run(100, |_, _| vec![process(1, 1, "a.exe")]);
        assert_eq!(h.engine.generation(), generation);
    }

    #[test]
    fn cost_and_memory_with_450_processes() {
        let mut h = Harness::new();
        let mut snapshots = Vec::with_capacity(600);
        for i in 0..600_u32 {
            let processes: Vec<ProcessStats> = (0..450_u32)
                .map(|n| {
                    let mut p = process(100 + n * 4, 1_000 + u64::from(n), "worker.exe");
                    p.private_bytes = (50 + u64::from(n % 40)) * MB + u64::from(i) * 1024;
                    // A tenth of the processes hold more than 1 000 handles.
                    p.handle_count = if n % 10 == 0 { 1_500 } else { 200 };
                    if n == 7 {
                        p.cpu_percent = 30.0;
                    }
                    p
                })
                .collect();
            snapshots.push(h.snapshot(Harness::system(), processes));
        }
        let begin = Instant::now();
        for snapshot in &snapshots {
            h.engine.update(snapshot);
        }
        let per_update = begin.elapsed() / 600;
        let memory = h.engine.approx_memory_bytes();
        eprintln!(
            "diagnostics: {per_update:?} per update with 450 processes, about {} KB",
            memory / 1024
        );
        let limit = if cfg!(debug_assertions) {
            Duration::from_millis(5)
        } else {
            Duration::from_micros(500)
        };
        assert!(per_update < limit, "{per_update:?} per update");
        assert!(memory < 300 * 1024, "{memory} bytes");
        assert!(
            h.engine
                .findings()
                .iter()
                .any(|f| matches!(f.kind, FindingKind::CpuHog { .. }))
        );
    }
}
