//! The one ETW monitor of the application, shared by everything that needs it.
//!
//! `EtwMonitor` names its trace session after the process id, so a process can run only one
//! monitor at a time. Several features want ETW (the Network and Disk columns of the process
//! table, the Network sub-tab of the details pane); each one states whether it is on screen
//! through [`EtwHost::set`] and the host runs one monitor for the union of the demands,
//! restarting it when the union changes and stopping it when nothing is demanded.

use rtm_core::etw::{ConnTraffic, EtwKinds, EtwMonitor, EtwRates, EtwReader};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, Sender},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

/// How long the application waits at exit for the session to be stopped.
const SHUTDOWN_WAIT: Duration = Duration::from_secs(5);

/// Who needs ETW.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Demand {
    /// The Network column of the process table.
    NetworkColumn,
    /// The Disk column of the process table.
    DiskColumn,
    /// The Network sub-tab of the details pane (traffic per connection).
    DetailsNetwork,
}

impl Demand {
    const COUNT: usize = 3;

    fn kinds(self) -> EtwKinds {
        match self {
            Self::NetworkColumn | Self::DetailsNetwork => EtwKinds {
                network: true,
                disk: false,
            },
            Self::DiskColumn => EtwKinds {
                network: false,
                disk: true,
            },
        }
    }
}

/// What the lifecycle worker publishes for the UI thread.
#[derive(Default)]
struct Published {
    /// Reads the counters of the running monitor (the monitor itself stays on the worker).
    reader: Option<EtwReader>,
    /// What the running monitor was started with.
    running: EtwKinds,
    /// The union that was tried and failed (an OS error although elevated).
    failed: Option<EtwKinds>,
}

/// What the worker is asked to do.
enum Request {
    /// Make the running monitor match this union of demands.
    Want(EtwKinds),
    /// Stop everything and end.
    Shutdown,
}

/// The one thread that starts, reconfigures and stops the monitor, so that none of it (the
/// stop alone can take a couple of seconds) ever runs on the UI thread, and so that a
/// delayed stop can never hit a session started after it.
struct Lifecycle {
    requests: Sender<Request>,
    published: Arc<Mutex<Published>>,
    thread: Option<JoinHandle<()>>,
}

pub(crate) struct EtwHost {
    elevated: bool,
    demands: [bool; Demand::COUNT],
    /// The last union sent to the worker.
    asked: EtwKinds,
    /// Started on the first demand: an idle application has no ETW thread.
    lifecycle: Option<Lifecycle>,
}

/// The worker's decision for a new union of demands.
#[derive(Debug, PartialEq, Eq)]
enum Step {
    /// Nothing is wanted: stop the monitor.
    Stop,
    /// Keep what runs (or what already failed for this union).
    Keep,
    /// Replace the running monitor (if any) by one for these sources.
    Restart,
}

fn decide(want: EtwKinds, running: Option<EtwKinds>, failed: Option<EtwKinds>) -> Step {
    if is_empty(want) {
        Step::Stop
    } else if failed == Some(want) || running == Some(want) {
        Step::Keep
    } else {
        Step::Restart
    }
}

/// The body of the lifecycle thread.
fn lifecycle_loop(requests: &Receiver<Request>, published: &Mutex<Published>) {
    let mut monitor: Option<EtwMonitor> = None;
    let mut running: Option<EtwKinds> = None;
    let mut failed: Option<EtwKinds> = None;
    let publish = |monitor: &Option<EtwMonitor>, running: Option<EtwKinds>, failed| {
        if let Ok(mut slot) = published.lock() {
            slot.reader = monitor.as_ref().map(EtwMonitor::reader);
            slot.running = running.unwrap_or_default();
            slot.failed = failed;
        }
    };
    while let Ok(first) = requests.recv() {
        // Only the newest request matters.
        let mut request = first;
        while let Ok(newer) = requests.try_recv() {
            request = newer;
        }
        let want = match request {
            Request::Want(want) => want,
            Request::Shutdown => break,
        };
        match decide(want, running, failed) {
            Step::Keep => {}
            Step::Stop => {
                failed = None;
                running = None;
                // Take the reader out of the slot first, then stop (this can take a moment).
                publish(&None, running, failed);
                monitor = None;
            }
            Step::Restart => {
                // The old session must be completely gone before the new one starts.
                publish(&None, None, failed);
                monitor = None;
                running = None;
                match EtwMonitor::start(want) {
                    Ok(started) => {
                        monitor = Some(started);
                        running = Some(want);
                        failed = None;
                    }
                    Err(_) => failed = Some(want),
                }
                publish(&monitor, running, failed);
            }
        }
    }
    publish(&None, None, None);
    drop(monitor);
}

fn union(demands: &[bool; Demand::COUNT]) -> EtwKinds {
    const ALL: [Demand; Demand::COUNT] = [
        Demand::NetworkColumn,
        Demand::DiskColumn,
        Demand::DetailsNetwork,
    ];
    let mut kinds = EtwKinds::default();
    for (demand, on) in ALL.into_iter().zip(demands) {
        if *on {
            let wanted = demand.kinds();
            kinds.network |= wanted.network;
            kinds.disk |= wanted.disk;
        }
    }
    kinds
}

fn is_empty(kinds: EtwKinds) -> bool {
    !kinds.network && !kinds.disk
}

impl EtwHost {
    /// `elevated` is whether this process has administrator rights: without them no
    /// monitor is ever started (and nothing is touched on the system).
    pub fn new(elevated: bool) -> Self {
        Self {
            elevated,
            demands: [false; Demand::COUNT],
            asked: EtwKinds::default(),
            lifecycle: None,
        }
    }

    /// States whether `demand` is on screen. The worker starts, restarts or stops the
    /// monitor to match the union of all demands; this call never waits for it.
    pub fn set(&mut self, demand: Demand, on: bool) {
        let slot = &mut self.demands[demand as usize];
        if *slot == on {
            return;
        }
        *slot = on;
        self.sync();
    }

    /// Whether `demand` is currently on screen.
    pub fn demanded(&self, demand: Demand) -> bool {
        self.demands[demand as usize]
    }

    fn sync(&mut self) {
        let want = union(&self.demands);
        if !self.elevated || want == self.asked {
            return;
        }
        if self.lifecycle.is_none() {
            if is_empty(want) {
                return;
            }
            self.lifecycle = Lifecycle::start();
        }
        if let Some(lifecycle) = &self.lifecycle
            && lifecycle.requests.send(Request::Want(want)).is_ok()
        {
            self.asked = want;
        }
    }

    fn published(&self) -> Option<std::sync::MutexGuard<'_, Published>> {
        self.lifecycle.as_ref()?.published.lock().ok()
    }

    /// Whether a monitor is collecting.
    pub fn running(&self) -> bool {
        self.published().is_some_and(|p| p.reader.is_some())
    }

    /// What the running monitor collects (nothing while none runs).
    pub fn kinds(&self) -> EtwKinds {
        self.published().map(|p| p.running).unwrap_or_default()
    }

    /// Whether ETW can work at all: elevated, and the last start did not fail.
    pub fn available(&self) -> bool {
        self.elevated && self.published().is_none_or(|p| p.failed.is_none())
    }

    fn reader(&self) -> Option<EtwReader> {
        self.published()?.reader.clone()
    }

    /// Bytes per second of every process over the last closed window.
    pub fn rates(&self) -> HashMap<u32, EtwRates> {
        self.reader().map(|r| r.rates()).unwrap_or_default()
    }

    /// Bytes per second of every connection over the last closed window.
    pub fn connections_traffic(&self) -> Vec<ConnTraffic> {
        self.reader()
            .map(|r| r.connections_traffic())
            .unwrap_or_default()
    }

    /// Drops the counters of a process that exited.
    pub fn forget_pid(&self, pid: u32) {
        if let Some(reader) = self.reader() {
            reader.forget_pid(pid);
        }
    }
}

impl Lifecycle {
    fn start() -> Option<Self> {
        let (requests, queue) = mpsc::channel();
        let published = Arc::new(Mutex::new(Published::default()));
        let shared = Arc::clone(&published);
        let thread = std::thread::Builder::new()
            .name("rtm-etw-lifecycle".into())
            .spawn(move || lifecycle_loop(&queue, &shared))
            .ok()?;
        Some(Self {
            requests,
            published,
            thread: Some(thread),
        })
    }
}

impl Drop for EtwHost {
    /// Stops the session before the process exits, waiting a bounded time for it.
    fn drop(&mut self) {
        let Some(mut lifecycle) = self.lifecycle.take() else {
            return;
        };
        let _ = lifecycle.requests.send(Request::Shutdown);
        if let Some(thread) = lifecycle.thread.take() {
            let deadline = Instant::now() + SHUTDOWN_WAIT;
            while !thread.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            if thread.is_finished() {
                let _ = thread.join();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_union_covers_every_demand() {
        assert_eq!(
            union(&[true, true, false]),
            EtwKinds {
                network: true,
                disk: true
            }
        );
        assert_eq!(
            union(&[false, false, true]),
            EtwKinds {
                network: true,
                disk: false
            }
        );
        assert!(is_empty(union(&[false; Demand::COUNT])));
    }

    #[test]
    fn the_worker_restarts_only_when_the_union_changes() {
        let net = EtwKinds {
            network: true,
            disk: false,
        };
        let both = EtwKinds::ALL;
        let none = EtwKinds::default();
        assert_eq!(decide(none, Some(net), None), Step::Stop);
        assert_eq!(decide(none, None, None), Step::Stop);
        assert_eq!(decide(net, None, None), Step::Restart);
        assert_eq!(decide(net, Some(net), None), Step::Keep);
        assert_eq!(decide(both, Some(net), None), Step::Restart);
        // A union that already failed is not retried until the demands change.
        assert_eq!(decide(net, None, Some(net)), Step::Keep);
        assert_eq!(decide(both, None, Some(net)), Step::Restart);
    }

    #[test]
    fn nothing_starts_without_administrator_rights() {
        let mut host = EtwHost::new(false);
        host.set(Demand::DetailsNetwork, true);
        host.set(Demand::DiskColumn, true);
        assert!(!host.running());
        assert!(!host.available());
        host.set(Demand::DetailsNetwork, false);
        host.set(Demand::DiskColumn, false);
        assert!(!host.running());
    }

    #[test]
    fn wishing_for_nothing_never_starts_a_monitor() {
        let mut host = EtwHost::new(true);
        host.set(Demand::NetworkColumn, false);
        assert!(!host.running());
        assert!(host.available());
    }

    /// Needs administrator rights (`-- --ignored`): toggling demands quickly never blocks,
    /// ends with the monitor the last demand asks for, and leaves no session behind.
    #[test]
    #[ignore = "requires administrator rights"]
    fn live_rapid_demand_changes_end_with_the_wanted_monitor_and_no_session() {
        let listed = || {
            let out = std::process::Command::new("logman")
                .args(["query", "-ets"])
                .output()
                .expect("logman");
            String::from_utf8_lossy(&out.stdout)
                .contains(&format!("RustTaskManager-{}", std::process::id()))
        };
        let mut host = EtwHost::new(true);
        let begun = Instant::now();
        for round in 0..30 {
            host.set(Demand::NetworkColumn, round % 2 == 0);
            host.set(Demand::DiskColumn, round % 3 == 0);
        }
        host.set(Demand::NetworkColumn, true);
        host.set(Demand::DiskColumn, false);
        assert!(
            begun.elapsed() < Duration::from_millis(500),
            "set() must not wait for the monitor"
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        while host.kinds()
            != (EtwKinds {
                network: true,
                disk: false,
            })
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(host.running() && host.kinds().network && !host.kinds().disk);
        assert!(listed());
        host.set(Demand::NetworkColumn, false);
        let deadline = Instant::now() + Duration::from_secs(10);
        while host.running() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!host.running());
        host.set(Demand::DiskColumn, true);
        drop(host);
        assert!(
            !listed(),
            "the session must be gone after the host is dropped"
        );
    }
}
