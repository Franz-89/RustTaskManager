//! Background sampling thread that collects process and system snapshots.
//!
//! [`Sampler`] runs a single above-normal priority thread (`rtm-sampler`) that drives
//! [`ProcessCollector`], [`SystemCollector`], [`ProcessHandles`], and [`DetailsWorker`]
//! on a fixed-rate schedule, publishing immutable [`Arc<Snapshot>`] values so callers
//! never wait on OS queries.

use std::{
    fmt,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use windows_sys::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
};

use crate::{
    apps::{assign_app_roots, main_windows},
    details::DetailsWorker,
    model::{ProcessKey, ProcessStats, SamplingMode, Snapshot},
    process::{ProcessCollector, ProcessHandles},
    system::{SystemCollector, compressed_bytes},
};

/// Delay before the quick second sample after startup or returning to [`SamplingMode::Full`],
/// so CPU percentages are available almost immediately.
const QUICK_SECOND_SAMPLE_DELAY: Duration = Duration::from_millis(250);

/// Notification callback invoked on the sampler thread after each snapshot is published.
type NotifyCallback = Arc<dyn Fn(u64) + Send + Sync>;

/// Configuration for [`Sampler::start`].
#[derive(Clone)]
pub struct SamplerConfig {
    /// Sampling interval, or `None` to start paused.
    pub interval: Option<Duration>,
    /// Initial collection mode.
    pub mode: SamplingMode,
    /// Collect per-process GPU statistics (expensive; only while the GPU column is visible).
    pub process_gpu: bool,
    /// Called on the sampler thread after each publish, with the new `seq`.
    /// The UI uses it to post a window message. Must not block.
    pub notify: Option<Arc<dyn Fn(u64) + Send + Sync>>,
}

impl Default for SamplerConfig {
    fn default() -> Self {
        Self {
            interval: Some(Duration::from_secs(1)),
            mode: SamplingMode::Full,
            process_gpu: false,
            notify: None,
        }
    }
}

impl fmt::Debug for SamplerConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SamplerConfig")
            .field("interval", &self.interval)
            .field("mode", &self.mode)
            .field("process_gpu", &self.process_gpu)
            .field("notify", &self.notify.as_ref().map(|_| "<fn>"))
            .finish()
    }
}

struct Control {
    interval: Option<Duration>,
    mode: SamplingMode,
    process_gpu: bool,
    interval_changed: bool,
    sample_now_requested: bool,
    stop: bool,
}

struct Shared {
    control: Mutex<Control>,
    cv: Condvar,
    latest: Mutex<Option<Arc<Snapshot>>>,
    last_tick_nanos: AtomicU64,
}

/// Manages the background `rtm-sampler` thread and publishes immutable [`Snapshot`] values.
///
/// All methods are thread-safe and never block on sampling work. Dropping the sampler
/// signals the thread to stop and joins it promptly.
pub struct Sampler {
    shared: Arc<Shared>,
    details: Arc<DetailsWorker>,
    thread: Option<JoinHandle<()>>,
}

/// Shortest accepted sampling interval. Shorter values (including zero) are raised to
/// this, so a bad setting cannot turn the sampler into a busy loop.
pub const MIN_INTERVAL: Duration = Duration::from_millis(50);

fn clamp_interval(interval: Option<Duration>) -> Option<Duration> {
    interval.map(|i| i.max(MIN_INTERVAL))
}

impl Sampler {
    /// Starts the `rtm-sampler` thread with the given configuration.
    pub fn start(config: SamplerConfig) -> Self {
        let config = SamplerConfig {
            interval: clamp_interval(config.interval),
            ..config
        };
        let shared = Arc::new(Shared {
            control: Mutex::new(Control {
                interval: config.interval,
                mode: config.mode,
                process_gpu: config.process_gpu,
                interval_changed: false,
                sample_now_requested: false,
                stop: false,
            }),
            cv: Condvar::new(),
            latest: Mutex::new(None),
            last_tick_nanos: AtomicU64::new(0),
        });

        let details = Arc::new(DetailsWorker::start());
        let thread_shared = Arc::clone(&shared);
        let thread_details = Arc::clone(&details);
        let initial_interval = config.interval;
        let notify = config.notify;

        let thread = thread::Builder::new()
            .name("rtm-sampler".to_owned())
            .spawn(move || sampler_main(&thread_shared, &thread_details, initial_interval, notify))
            .ok();

        Self {
            shared,
            details,
            thread,
        }
    }

    /// Returns the latest published snapshot without blocking on sampling.
    pub fn latest(&self) -> Option<Arc<Snapshot>> {
        let latest = self.shared.latest.lock().unwrap_or_else(|e| e.into_inner());
        latest.as_ref().map(Arc::clone)
    }

    /// Sets the sampling interval, or `None` to pause automatic ticks.
    pub fn set_interval(&self, interval: Option<Duration>) {
        let interval = clamp_interval(interval);
        let mut ctrl = self
            .shared
            .control
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if ctrl.interval != interval {
            ctrl.interval = interval;
            ctrl.interval_changed = true;
            self.shared.cv.notify_one();
        }
    }

    /// Switches between [`SamplingMode::Full`] and [`SamplingMode::SystemOnly`].
    pub fn set_mode(&self, mode: SamplingMode) {
        let mut ctrl = self
            .shared
            .control
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if ctrl.mode != mode {
            ctrl.mode = mode;
            self.shared.cv.notify_one();
        }
    }

    /// Enables or disables per-process GPU statistics collection.
    pub fn set_process_gpu(&self, enabled: bool) {
        let mut ctrl = self
            .shared
            .control
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        ctrl.process_gpu = enabled;
    }

    /// Enables or disables measuring the current CPU speed. Enable it only
    /// while the speed is shown: the measurement costs about 5.5 MB of memory.
    /// This setting is process-wide.
    pub fn set_cpu_frequency(&self, enabled: bool) {
        crate::system::set_frequency_measurement(enabled);
    }

    /// Prioritizes background detail collection for the given processes (typically the rows
    /// currently visible in the UI).
    pub fn prioritize_details(&self, keys: &[ProcessKey]) {
        self.details.prioritize(keys);
    }

    /// Enables or disables on-demand signature verification (off by default). Enable it
    /// only while a signature is shown, because the checks cost CPU and memory.
    pub fn set_signatures_enabled(&self, enabled: bool) {
        self.details.set_signatures_enabled(enabled);
    }

    /// Triggers an immediate sample (even while paused), then continues on the current interval.
    pub fn sample_now(&self) {
        let mut ctrl = self
            .shared
            .control
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        ctrl.sample_now_requested = true;
        self.shared.cv.notify_one();
    }

    /// Returns the wall-clock duration of the most recent sampling tick, for diagnostics.
    pub fn last_tick_duration(&self) -> Duration {
        Duration::from_nanos(self.shared.last_tick_nanos.load(Ordering::Acquire))
    }
}

impl Drop for Sampler {
    fn drop(&mut self) {
        {
            let mut ctrl = self
                .shared
                .control
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            ctrl.stop = true;
            self.shared.cv.notify_all();
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        // `self.details` drops immediately after this method once the sampler thread has
        // released its `Arc<DetailsWorker>`, joining `rtm-details` cleanly as well.
    }
}

/// Pure fixed-rate deadline scheduler for the sampler thread.
#[derive(Debug, Clone)]
struct Schedule {
    interval: Option<Duration>,
    next_deadline: Option<Instant>,
    last_anchor: Option<Instant>,
    pending_quick_followup: bool,
}

impl Schedule {
    fn new(interval: Option<Duration>, now: Instant) -> Self {
        Self {
            interval,
            next_deadline: interval.map(|_| now),
            last_anchor: None,
            pending_quick_followup: false,
        }
    }

    fn on_interval_changed(&mut self, new_interval: Option<Duration>, now: Instant) {
        self.interval = new_interval;
        let Some(interval) = new_interval else {
            self.next_deadline = None;
            self.pending_quick_followup = false;
            return;
        };
        let Some(anchor) = self.last_anchor else {
            self.next_deadline = Some(now);
            self.pending_quick_followup = false;
            return;
        };
        let step = if self.pending_quick_followup {
            QUICK_SECOND_SAMPLE_DELAY.min(interval)
        } else {
            interval
        };
        let candidate = anchor + step;
        self.next_deadline = Some(if candidate <= now { now } else { candidate });
    }

    fn on_tick_finished(
        &mut self,
        current_interval: Option<Duration>,
        triggered_by_sample_now: bool,
        scheduled_deadline: Option<Instant>,
        tick_start: Instant,
        now: Instant,
        request_quick_followup: bool,
    ) {
        self.interval = current_interval;
        let Some(interval) = current_interval else {
            self.next_deadline = None;
            self.last_anchor = Some(tick_start);
            self.pending_quick_followup = false;
            return;
        };

        let step = if request_quick_followup {
            QUICK_SECOND_SAMPLE_DELAY.min(interval)
        } else {
            interval
        };
        self.pending_quick_followup = request_quick_followup && step < interval;

        let base_anchor = if triggered_by_sample_now {
            tick_start
        } else {
            scheduled_deadline.unwrap_or(tick_start)
        };
        let (next_deadline, effective_anchor) =
            next_fixed_deadline(base_anchor, step, tick_start, now);
        self.next_deadline = Some(next_deadline);
        self.last_anchor = Some(effective_anchor);
    }
}

/// Computes the next fixed-rate deadline and effective anchor, re-anchoring if behind `now`.
fn next_fixed_deadline(
    anchor: Instant,
    step: Duration,
    tick_start: Instant,
    now: Instant,
) -> (Instant, Instant) {
    let candidate = anchor + step;
    if candidate > now {
        return (candidate, anchor);
    }
    let from_start = tick_start + step;
    if from_start > now {
        (from_start, tick_start)
    } else {
        (now + step, now)
    }
}

/// Returns whether a tick in `mode` needs a quick follow-up sample so CPU percentages appear
/// promptly (startup, or the first [`SamplingMode::Full`] tick after [`SamplingMode::SystemOnly`]).
fn is_warmup_tick(mode: SamplingMode, last_tick_mode: Option<SamplingMode>) -> bool {
    match mode {
        SamplingMode::Full => last_tick_mode != Some(SamplingMode::Full),
        SamplingMode::SystemOnly => last_tick_mode.is_none(),
    }
}

/// Checks whether `key` is present in a PID-sorted process slice without allocating.
fn is_key_alive(sorted_processes: &[ProcessStats], key: &ProcessKey) -> bool {
    sorted_processes
        .binary_search_by_key(&key.pid, |p| p.key.pid)
        .is_ok_and(|idx| sorted_processes[idx].key == *key)
}

enum WakeAction {
    Stop,
    Tick {
        mode: SamplingMode,
        process_gpu: bool,
        triggered_by_sample_now: bool,
        scheduled_deadline: Option<Instant>,
    },
}

fn sampler_main(
    shared: &Shared,
    details: &DetailsWorker,
    initial_interval: Option<Duration>,
    notify: Option<NotifyCallback>,
) {
    // Keep sampling responsive even when another process saturates the CPU.
    // SAFETY: `GetCurrentThread` returns a valid pseudo-handle for this thread and
    // `THREAD_PRIORITY_ABOVE_NORMAL` is a valid thread priority constant.
    unsafe {
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    }

    let mut process_collector: Option<ProcessCollector> = None;
    let mut system_collector = SystemCollector::new();
    let mut handles = ProcessHandles::new();
    let mut alive_keys_buf: Vec<ProcessKey> = Vec::new();
    let mut last_good_full: Option<Arc<Snapshot>> = None;
    let mut last_taken_at: Option<Instant> = None;
    let mut last_tick_mode: Option<SamplingMode> = None;
    let mut seq: u64 = 0;

    let mut schedule = Schedule::new(initial_interval, Instant::now());

    loop {
        let action = {
            let mut ctrl = shared.control.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if ctrl.stop {
                    break WakeAction::Stop;
                }
                if ctrl.interval_changed {
                    ctrl.interval_changed = false;
                    schedule.on_interval_changed(ctrl.interval, Instant::now());
                }
                if ctrl.sample_now_requested {
                    ctrl.sample_now_requested = false;
                    break WakeAction::Tick {
                        mode: ctrl.mode,
                        process_gpu: ctrl.process_gpu,
                        triggered_by_sample_now: true,
                        scheduled_deadline: None,
                    };
                }
                match schedule.next_deadline {
                    Some(deadline) => {
                        let now = Instant::now();
                        if now >= deadline {
                            break WakeAction::Tick {
                                mode: ctrl.mode,
                                process_gpu: ctrl.process_gpu,
                                triggered_by_sample_now: false,
                                scheduled_deadline: Some(deadline),
                            };
                        }
                        let wait = deadline - now;
                        let (guard, _) = shared
                            .cv
                            .wait_timeout(ctrl, wait)
                            .unwrap_or_else(|e| e.into_inner());
                        ctrl = guard;
                    }
                    None => {
                        ctrl = shared.cv.wait(ctrl).unwrap_or_else(|e| e.into_inner());
                    }
                }
            }
        };

        let WakeAction::Tick {
            mode,
            process_gpu,
            triggered_by_sample_now,
            scheduled_deadline,
        } = action
        else {
            break;
        };

        let tick_start = Instant::now();
        let taken_at = tick_start;
        let elapsed = last_taken_at.map_or(Duration::ZERO, |prev| {
            taken_at.saturating_duration_since(prev)
        });
        last_taken_at = Some(taken_at);

        let warmup = is_warmup_tick(mode, last_tick_mode);
        let (snapshot, request_quick_followup) = match mode {
            SamplingMode::Full => {
                // Lazily create (or recreate after SystemOnly) the ProcessCollector so the
                // first process sample after SystemOnly starts with a clean baseline (0% CPU).
                let collector = process_collector.get_or_insert_with(ProcessCollector::new);

                let (
                    mut processes,
                    started,
                    exited,
                    process_count,
                    thread_count,
                    handle_count,
                    process_ok,
                ) = match collector.sample() {
                    Ok(sample) => (
                        sample.processes,
                        sample.started,
                        sample.exited,
                        sample.process_count,
                        sample.thread_count,
                        sample.handle_count,
                        true,
                    ),
                    Err(_) => {
                        if let Some(prev) = &last_good_full {
                            let mut reused = prev.processes.clone();
                            if !process_gpu {
                                for p in &mut reused {
                                    p.gpu = None;
                                }
                            }
                            (
                                reused,
                                Vec::new(),
                                Vec::new(),
                                prev.system.process_count,
                                prev.system.thread_count,
                                prev.system.handle_count,
                                false,
                            )
                        } else {
                            (Vec::new(), Vec::new(), Vec::new(), 0, 0, 0, false)
                        }
                    }
                };

                let mut system = system_collector.sample(elapsed);
                system.process_count = process_count;
                system.thread_count = thread_count;
                system.handle_count = handle_count;
                system.memory.compressed = compressed_bytes(&processes);

                if process_gpu && !processes.is_empty() {
                    system_collector.sample_processes(&mut processes, &mut handles, elapsed);
                }

                // Sync DetailsWorker only when the alive process set changed, and attach
                // details BEFORE `assign_app_roots` (which reads image paths and packages).
                if !started.is_empty() || !exited.is_empty() {
                    alive_keys_buf.clear();
                    alive_keys_buf.extend(processes.iter().map(|p| p.key));
                    details.sync(&alive_keys_buf);
                }
                for proc_stats in &mut processes {
                    proc_stats.details = details.get(&proc_stats.key);
                }

                let windows = main_windows();
                assign_app_roots(&mut processes, &windows);

                if process_ok {
                    handles.retain(|key| is_key_alive(&processes, key));
                }

                seq += 1;
                let snapshot = Arc::new(Snapshot {
                    seq,
                    taken_at,
                    elapsed,
                    mode: SamplingMode::Full,
                    system,
                    processes,
                    started,
                    exited,
                });

                if process_ok {
                    last_good_full = Some(Arc::clone(&snapshot));
                    last_tick_mode = Some(SamplingMode::Full);
                }

                (snapshot, warmup && process_ok)
            }
            SamplingMode::SystemOnly => {
                // Release process snapshot memory and cached handles while minimized/hidden,
                // and reset ProcessCollector so returning to Full starts with a clean baseline.
                process_collector = None;
                last_good_full = None;
                handles.retain(|_| false);

                let system = system_collector.sample(elapsed);
                seq += 1;
                let snapshot = Arc::new(Snapshot {
                    seq,
                    taken_at,
                    elapsed,
                    mode: SamplingMode::SystemOnly,
                    system,
                    processes: Vec::new(),
                    started: Vec::new(),
                    exited: Vec::new(),
                });
                last_tick_mode = Some(SamplingMode::SystemOnly);
                (snapshot, warmup)
            }
        };

        {
            let mut latest = shared.latest.lock().unwrap_or_else(|e| e.into_inner());
            *latest = Some(snapshot);
        }

        let tick_duration = tick_start.elapsed();
        let nanos = u64::try_from(tick_duration.as_nanos()).unwrap_or(u64::MAX);
        shared.last_tick_nanos.store(nanos, Ordering::Release);

        if let Some(ref callback) = notify {
            callback(seq);
        }

        {
            let mut ctrl = shared.control.lock().unwrap_or_else(|e| e.into_inner());
            if ctrl.stop {
                break;
            }
            ctrl.interval_changed = false;
            schedule.on_tick_finished(
                ctrl.interval,
                triggered_by_sample_now,
                scheduled_deadline,
                tick_start,
                Instant::now(),
                request_quick_followup,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use crate::model::{IoCounters, IoRates};

    use super::*;

    #[test]
    fn interval_is_clamped_to_minimum() {
        assert_eq!(clamp_interval(Some(Duration::ZERO)), Some(MIN_INTERVAL));
        assert_eq!(
            clamp_interval(Some(Duration::from_secs(1))),
            Some(Duration::from_secs(1))
        );
        assert_eq!(clamp_interval(None), None);
    }

    fn synthetic_process(pid: u32, create_time: u64) -> ProcessStats {
        let key = ProcessKey { pid, create_time };
        ProcessStats {
            key,
            parent_pid: 0,
            session_id: 0,
            name: Arc::from("test.exe"),
            cpu_time: Duration::ZERO,
            cpu_percent: 0.0,
            private_bytes: 0,
            working_set: 0,
            peak_working_set: 0,
            handle_count: 0,
            thread_count: 1,
            suspended: false,
            io_total: IoCounters::default(),
            io_rates: IoRates::default(),
            gpu: None,
            window: None,
            details: None,
            app_root: key,
        }
    }

    #[test]
    fn sampler_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Sampler>();
    }

    #[test]
    fn sampler_config_defaults_match_contract() {
        let cfg = SamplerConfig::default();
        assert_eq!(cfg.interval, Some(Duration::from_secs(1)));
        assert_eq!(cfg.mode, SamplingMode::Full);
        assert!(!cfg.process_gpu);
        assert!(cfg.notify.is_none());
    }

    #[test]
    fn schedule_startup_quick_second_then_fixed_rate() {
        let t0 = Instant::now();
        let interval = Duration::from_secs(1);
        let mut sched = Schedule::new(Some(interval), t0);

        // First sample is scheduled immediately.
        assert_eq!(sched.next_deadline, Some(t0));

        // Tick 1 finishes 3 ms later with quick follow-up requested -> t0 + 250 ms.
        sched.on_tick_finished(
            Some(interval),
            false,
            Some(t0),
            t0,
            t0 + Duration::from_millis(3),
            true,
        );
        let t1 = t0 + Duration::from_millis(250);
        assert_eq!(sched.next_deadline, Some(t1));

        // Tick 2 runs at t1 + 2 ms, finishes at t1 + 5 ms -> fixed-rate t1 + 1000 ms (no drift).
        sched.on_tick_finished(
            Some(interval),
            false,
            Some(t1),
            t1 + Duration::from_millis(2),
            t1 + Duration::from_millis(5),
            false,
        );
        let t2 = t1 + interval;
        assert_eq!(sched.next_deadline, Some(t2));

        // Tick 3 wakes 40 ms late and takes 10 ms -> still anchored at t2 + 1000 ms.
        sched.on_tick_finished(
            Some(interval),
            false,
            Some(t2),
            t2 + Duration::from_millis(40),
            t2 + Duration::from_millis(50),
            false,
        );
        assert_eq!(sched.next_deadline, Some(t2 + interval));
    }

    #[test]
    fn schedule_quick_followup_caps_at_short_interval() {
        let t0 = Instant::now();
        let interval = Duration::from_millis(100);
        let mut sched = Schedule::new(Some(interval), t0);

        sched.on_tick_finished(
            Some(interval),
            false,
            Some(t0),
            t0,
            t0 + Duration::from_millis(2),
            true,
        );
        assert_eq!(sched.next_deadline, Some(t0 + Duration::from_millis(100)));
        assert!(!sched.pending_quick_followup);
    }

    #[test]
    fn schedule_reanchors_when_falling_behind() {
        let t0 = Instant::now();
        let interval = Duration::from_secs(1);
        let mut sched = Schedule::new(Some(interval), t0);

        // Suppose the system slept for 5 s past the deadline t0.
        let tick_start = t0 + Duration::from_secs(5);
        let tick_end = tick_start + Duration::from_millis(4);
        sched.on_tick_finished(Some(interval), false, Some(t0), tick_start, tick_end, false);
        assert_eq!(sched.next_deadline, Some(tick_start + interval));

        // If a tick itself takes longer than `interval`, re-anchor to `now + interval`.
        let slow_start = tick_start + interval;
        let slow_end = slow_start + Duration::from_millis(1500);
        sched.on_tick_finished(
            Some(interval),
            false,
            Some(slow_start),
            slow_start,
            slow_end,
            false,
        );
        assert_eq!(sched.next_deadline, Some(slow_end + interval));
    }

    #[test]
    fn schedule_pause_sample_now_and_interval_changes() {
        let t0 = Instant::now();

        // Started paused: no deadline.
        let mut sched = Schedule::new(None, t0);
        assert_eq!(sched.next_deadline, None);

        // Manual sample_now while paused keeps deadline None.
        sched.on_tick_finished(
            None,
            true,
            None,
            t0 + Duration::from_millis(50),
            t0 + Duration::from_millis(52),
            true,
        );
        assert_eq!(sched.next_deadline, None);

        // Unpause after 2 s with a 1 s interval -> fires immediately.
        let t_unpause = t0 + Duration::from_secs(2);
        sched.on_interval_changed(Some(Duration::from_secs(1)), t_unpause);
        assert_eq!(sched.next_deadline, Some(t_unpause));

        // Finish that tick, then lengthen interval from 1 s to 5 s after 200 ms.
        sched.on_tick_finished(
            Some(Duration::from_secs(1)),
            false,
            Some(t_unpause),
            t_unpause,
            t_unpause + Duration::from_millis(2),
            false,
        );
        assert_eq!(
            sched.next_deadline,
            Some(t_unpause + Duration::from_secs(1))
        );

        sched.on_interval_changed(
            Some(Duration::from_secs(5)),
            t_unpause + Duration::from_millis(200),
        );
        assert_eq!(
            sched.next_deadline,
            Some(t_unpause + Duration::from_secs(5))
        );

        // Shortening back to 100 ms when 250 ms have already passed -> fires immediately.
        let t_shorten = t_unpause + Duration::from_millis(250);
        sched.on_interval_changed(Some(Duration::from_millis(100)), t_shorten);
        assert_eq!(sched.next_deadline, Some(t_shorten));

        // Manual sample_now mid-interval re-anchors next deadline to tick_start + interval.
        let t_manual = t_shorten + Duration::from_millis(30);
        sched.on_tick_finished(
            Some(Duration::from_millis(100)),
            true,
            None,
            t_manual,
            t_manual + Duration::from_millis(2),
            false,
        );
        assert_eq!(
            sched.next_deadline,
            Some(t_manual + Duration::from_millis(100))
        );
    }

    #[test]
    fn warmup_tick_triggers_at_startup_and_returning_to_full() {
        assert!(is_warmup_tick(SamplingMode::Full, None));
        assert!(is_warmup_tick(SamplingMode::SystemOnly, None));
        assert!(!is_warmup_tick(
            SamplingMode::Full,
            Some(SamplingMode::Full)
        ));
        assert!(!is_warmup_tick(
            SamplingMode::SystemOnly,
            Some(SamplingMode::Full)
        ));
        assert!(!is_warmup_tick(
            SamplingMode::SystemOnly,
            Some(SamplingMode::SystemOnly)
        ));
        assert!(is_warmup_tick(
            SamplingMode::Full,
            Some(SamplingMode::SystemOnly)
        ));
    }

    #[test]
    fn is_key_alive_checks_pid_and_create_time() {
        let procs = vec![
            synthetic_process(4, 0),
            synthetic_process(100, 500),
            synthetic_process(250, 900),
        ];
        assert!(is_key_alive(
            &procs,
            &ProcessKey {
                pid: 4,
                create_time: 0
            }
        ));
        assert!(is_key_alive(
            &procs,
            &ProcessKey {
                pid: 100,
                create_time: 500
            }
        ));
        assert!(!is_key_alive(
            &procs,
            &ProcessKey {
                pid: 100,
                create_time: 501
            }
        ));
        assert!(!is_key_alive(
            &procs,
            &ProcessKey {
                pid: 150,
                create_time: 500
            }
        ));
    }

    #[test]
    fn live_seq_increases_and_elapsed_matches_interval() {
        let (tx, rx) = mpsc::channel();
        let sampler = Sampler::start(SamplerConfig {
            interval: Some(Duration::from_millis(100)),
            mode: SamplingMode::Full,
            process_gpu: false,
            notify: Some(Arc::new(move |seq| {
                let _ = tx.send(seq);
            })),
        });

        let mut snapshots = Vec::new();
        for expected_seq in 1..=4 {
            let seq = rx
                .recv_timeout(Duration::from_secs(3))
                .expect("timed out waiting for snapshot");
            assert_eq!(seq, expected_seq);
            let snap = sampler.latest().expect("latest snapshot should be present");
            assert!(snap.seq >= expected_seq);
            snapshots.push(snap);
        }

        assert_eq!(snapshots[0].elapsed, Duration::ZERO);
        for snap in &snapshots[1..] {
            assert!(
                snap.elapsed >= Duration::from_millis(50)
                    && snap.elapsed <= Duration::from_millis(500),
                "unexpected elapsed duration: {:?}",
                snap.elapsed
            );
        }
        assert!(sampler.last_tick_duration() < Duration::from_secs(5));
    }

    #[test]
    fn live_current_process_present_with_details_image_path() {
        let (tx, rx) = mpsc::channel();
        let sampler = Sampler::start(SamplerConfig {
            interval: Some(Duration::from_millis(100)),
            mode: SamplingMode::Full,
            process_gpu: false,
            notify: Some(Arc::new(move |seq| {
                let _ = tx.send(seq);
            })),
        });

        let my_pid = std::process::id();
        let _ = rx
            .recv_timeout(Duration::from_secs(3))
            .expect("timed out waiting for initial snapshot");
        let first = sampler.latest().expect("initial snapshot missing");
        let my_proc = first
            .process(my_pid)
            .expect("current process should be present in snapshot");
        sampler.prioritize_details(&[my_proc.key]);

        let deadline = Instant::now() + Duration::from_secs(5);
        let image_path = loop {
            if let Some(snap) = sampler.latest()
                && let Some(proc_stats) = snap.process(my_pid)
                && let Some(details) = proc_stats.details.as_deref()
                && let Some(path) = details.image_path.as_deref()
            {
                break path.to_owned();
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "timed out waiting for current process image_path"
            );
            let _ = rx.recv_timeout(remaining.min(Duration::from_millis(200)));
        };

        assert!(
            image_path.to_ascii_lowercase().ends_with(".exe"),
            "unexpected current process image_path: {image_path}"
        );
    }

    #[test]
    fn live_pause_stops_ticks_and_sample_now_produces_one() {
        let (tx, rx) = mpsc::channel();
        let sampler = Sampler::start(SamplerConfig {
            interval: Some(Duration::from_millis(80)),
            mode: SamplingMode::Full,
            process_gpu: false,
            notify: Some(Arc::new(move |seq| {
                let _ = tx.send(seq);
            })),
        });

        let _ = rx
            .recv_timeout(Duration::from_secs(3))
            .expect("timed out waiting for first snapshot");
        sampler.set_interval(None);

        // Drain at most one tick that may already have been in flight when pausing.
        while rx.recv_timeout(Duration::from_millis(120)).is_ok() {}
        let paused_seq = sampler.latest().expect("snapshot missing").seq;

        // Confirm no automatic ticks fire while paused.
        assert!(
            rx.recv_timeout(Duration::from_millis(280)).is_err(),
            "received unexpected tick while paused"
        );
        assert_eq!(sampler.latest().expect("snapshot missing").seq, paused_seq);

        // sample_now must produce exactly one tick.
        sampler.sample_now();
        let manual_seq = rx
            .recv_timeout(Duration::from_secs(3))
            .expect("timed out waiting for sample_now tick");
        assert_eq!(manual_seq, paused_seq + 1);
        assert_eq!(
            sampler.latest().expect("snapshot missing").seq,
            paused_seq + 1
        );

        assert!(
            rx.recv_timeout(Duration::from_millis(250)).is_err(),
            "received unexpected tick after manual sample while paused"
        );
    }

    #[test]
    fn live_system_only_publishes_empty_processes_and_recovers_on_full() {
        let (tx, rx) = mpsc::channel();
        let sampler = Sampler::start(SamplerConfig {
            interval: Some(Duration::from_millis(80)),
            mode: SamplingMode::Full,
            process_gpu: false,
            notify: Some(Arc::new(move |seq| {
                let _ = tx.send(seq);
            })),
        });

        let _ = rx
            .recv_timeout(Duration::from_secs(3))
            .expect("timed out waiting for Full snapshot");
        let full_snap = sampler.latest().expect("snapshot missing");
        assert_eq!(full_snap.mode, SamplingMode::Full);
        assert!(!full_snap.processes.is_empty());

        sampler.set_mode(SamplingMode::SystemOnly);
        sampler.sample_now();

        let deadline = Instant::now() + Duration::from_secs(3);
        let sys_snap = loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "timed out waiting for SystemOnly snapshot"
            );
            let _ = rx.recv_timeout(remaining);
            if let Some(snap) = sampler.latest()
                && snap.mode == SamplingMode::SystemOnly
            {
                break snap;
            }
        };
        assert!(sys_snap.processes.is_empty());
        assert!(sys_snap.started.is_empty());
        assert!(sys_snap.exited.is_empty());
        assert!(sys_snap.system.memory.physical_total > 0);

        sampler.set_mode(SamplingMode::Full);
        sampler.sample_now();

        let deadline = Instant::now() + Duration::from_secs(3);
        let restored_snap = loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "timed out waiting for restored Full snapshot"
            );
            let _ = rx.recv_timeout(remaining);
            if let Some(snap) = sampler.latest()
                && snap.mode == SamplingMode::Full
                && snap.seq > sys_snap.seq
            {
                break snap;
            }
        };
        assert!(!restored_snap.processes.is_empty());
    }

    #[test]
    fn live_drop_returns_quickly() {
        let (tx, rx) = mpsc::channel();
        let sampler = Sampler::start(SamplerConfig {
            interval: Some(Duration::from_secs(5)),
            mode: SamplingMode::Full,
            process_gpu: false,
            notify: Some(Arc::new(move |seq| {
                let _ = tx.send(seq);
            })),
        });

        let _ = rx
            .recv_timeout(Duration::from_secs(3))
            .expect("timed out waiting for first snapshot");

        let start = Instant::now();
        drop(sampler);
        let elapsed = start.elapsed();
        assert!(
            elapsed < Duration::from_millis(500),
            "Sampler::drop took too long: {elapsed:?}"
        );
    }
}
