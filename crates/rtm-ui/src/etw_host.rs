//! The one ETW monitor of the application, shared by everything that needs it.
//!
//! `EtwMonitor` names its trace session after the process id, so a process can run only one
//! monitor at a time. Several features want ETW (the Network and Disk columns of the process
//! table, the Network sub-tab of the details pane); each one states whether it is on screen
//! through [`EtwHost::set`] and the host runs one monitor for the union of the demands,
//! restarting it when the union changes and stopping it when nothing is demanded.

use rtm_core::etw::{ConnTraffic, EtwKinds, EtwMonitor, EtwRates};
use std::collections::HashMap;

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

pub(crate) struct EtwHost {
    elevated: bool,
    monitor: Option<EtwMonitor>,
    /// What the running monitor was started with.
    running: EtwKinds,
    demands: [bool; Demand::COUNT],
    /// The union that was tried and failed (an OS error although elevated).
    failed: Option<EtwKinds>,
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
            monitor: None,
            running: EtwKinds::default(),
            demands: [false; Demand::COUNT],
            failed: None,
        }
    }

    /// States whether `demand` is on screen; starts, restarts or stops the monitor as the
    /// union of all demands requires.
    pub fn set(&mut self, demand: Demand, on: bool) {
        let slot = &mut self.demands[demand as usize];
        if *slot == on {
            return;
        }
        *slot = on;
        self.sync();
    }

    fn sync(&mut self) {
        let want = union(&self.demands);
        if is_empty(want) {
            self.failed = None;
            self.running = EtwKinds::default();
            if let Some(monitor) = self.monitor.take() {
                // Stopping can take a moment; nothing needs the session name now.
                let _ = std::thread::Builder::new()
                    .name("rtm-etw-stop".into())
                    .spawn(move || drop(monitor));
            }
            return;
        }
        if !self.elevated || self.failed == Some(want) {
            return;
        }
        if self.monitor.is_some() && self.running == want {
            return;
        }
        // The old session has the name the new one needs: it must be gone first.
        self.monitor = None;
        self.running = EtwKinds::default();
        match EtwMonitor::start(want) {
            Ok(monitor) => {
                self.monitor = Some(monitor);
                self.running = want;
                self.failed = None;
            }
            Err(_) => self.failed = Some(want),
        }
    }

    /// Whether a monitor is collecting.
    pub fn running(&self) -> bool {
        self.monitor.is_some()
    }

    /// What the running monitor collects (nothing while none runs).
    pub fn kinds(&self) -> EtwKinds {
        self.running
    }

    /// Whether ETW can work at all: elevated, and the last start did not fail.
    pub fn available(&self) -> bool {
        self.elevated && self.failed.is_none()
    }

    /// Bytes per second of every process over the last closed window.
    pub fn rates(&self) -> HashMap<u32, EtwRates> {
        self.monitor
            .as_ref()
            .map(EtwMonitor::rates)
            .unwrap_or_default()
    }

    /// Bytes per second of every connection over the last closed window.
    pub fn connections_traffic(&self) -> Vec<ConnTraffic> {
        self.monitor
            .as_ref()
            .map(EtwMonitor::connections_traffic)
            .unwrap_or_default()
    }

    /// Drops the counters of a process that exited.
    pub fn forget_pid(&self, pid: u32) {
        if let Some(monitor) = &self.monitor {
            monitor.forget_pid(pid);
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
}
