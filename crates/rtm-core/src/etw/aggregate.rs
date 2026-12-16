//! Turns the event stream into "bytes per second over the last window".
//!
//! Events are added to the current bucket. A bucket is closed when `window` has elapsed
//! since it started, at the next `add` or `snapshot` call, and its byte counts become the
//! published rates (normalised by the real elapsed time). Rates stay stable between closes,
//! so a caller polling once per second sees one value per poll. A bucket older than two
//! windows is discarded (no events were processed for a long time) and the rates fall to zero.

use std::{
    collections::HashMap,
    net::SocketAddr,
    time::{Duration, Instant},
};

use super::{
    ConnTraffic, EtwRates,
    parse::{EtwEvent, NetProtocol},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct ConnKey {
    pid: u32,
    protocol: NetProtocol,
    local: SocketAddr,
    remote: SocketAddr,
}

#[derive(Default, Clone)]
struct Bucket {
    procs: HashMap<u32, EtwRates>,
    conns: HashMap<ConnKey, (u64, u64)>,
}

/// Windowed byte counters, independent of the OS so it can be unit tested.
pub(crate) struct Aggregator {
    window: Duration,
    start: Instant,
    current: Bucket,
    last: Bucket,
}

impl Aggregator {
    pub(crate) fn new(window: Duration, now: Instant) -> Self {
        Self {
            window,
            start: now,
            current: Bucket::default(),
            last: Bucket::default(),
        }
    }

    /// Records one event at time `now`.
    pub(crate) fn add(&mut self, now: Instant, event: &EtwEvent) {
        self.roll(now);
        match *event {
            EtwEvent::Net {
                pid,
                protocol,
                sent,
                local,
                remote,
                bytes,
            } => {
                let rates = self.current.procs.entry(pid).or_default();
                let conn = self
                    .current
                    .conns
                    .entry(ConnKey {
                        pid,
                        protocol,
                        local,
                        remote,
                    })
                    .or_default();
                if sent {
                    rates.net_sent += u64::from(bytes);
                    conn.0 += u64::from(bytes);
                } else {
                    rates.net_recv += u64::from(bytes);
                    conn.1 += u64::from(bytes);
                }
            }
            EtwEvent::Disk { pid, write, bytes } => {
                let rates = self.current.procs.entry(pid).or_default();
                if write {
                    rates.disk_written += u64::from(bytes);
                } else {
                    rates.disk_read += u64::from(bytes);
                }
            }
        }
    }

    /// Forgets a process that exited, so a reused pid does not inherit its counters.
    pub(crate) fn forget_pid(&mut self, pid: u32) {
        for bucket in [&mut self.current, &mut self.last] {
            bucket.procs.remove(&pid);
            bucket.conns.retain(|key, _| key.pid != pid);
        }
    }

    /// The rates of the last closed window.
    pub(crate) fn rates(&mut self, now: Instant) -> HashMap<u32, EtwRates> {
        self.roll(now);
        self.last.procs.clone()
    }

    /// Per-connection rates of the last closed window.
    pub(crate) fn connections(&mut self, now: Instant) -> Vec<ConnTraffic> {
        self.roll(now);
        self.last
            .conns
            .iter()
            .map(|(key, &(sent, recv))| ConnTraffic {
                pid: key.pid,
                protocol: key.protocol,
                local: key.local,
                remote: key.remote,
                sent_per_sec: sent,
                recv_per_sec: recv,
            })
            .collect()
    }

    fn roll(&mut self, now: Instant) {
        let elapsed = now.saturating_duration_since(self.start);
        if elapsed < self.window {
            return;
        }
        let finished = std::mem::take(&mut self.current);
        self.last = if elapsed < self.window * 2 {
            normalise(finished, elapsed)
        } else {
            Bucket::default()
        };
        self.start = now;
    }
}

fn scale(bytes: u64, millis: u128) -> u64 {
    (u128::from(bytes) * 1000 / millis) as u64
}

fn normalise(bucket: Bucket, elapsed: Duration) -> Bucket {
    let millis = elapsed.as_millis().max(1);
    Bucket {
        procs: bucket
            .procs
            .into_iter()
            .map(|(pid, r)| {
                (
                    pid,
                    EtwRates {
                        net_sent: scale(r.net_sent, millis),
                        net_recv: scale(r.net_recv, millis),
                        disk_read: scale(r.disk_read, millis),
                        disk_written: scale(r.disk_written, millis),
                    },
                )
            })
            .collect(),
        conns: bucket
            .conns
            .into_iter()
            .map(|(key, (s, r))| (key, (scale(s, millis), scale(r, millis))))
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn net(pid: u32, sent: bool, bytes: u32) -> EtwEvent {
        EtwEvent::Net {
            pid,
            protocol: NetProtocol::Tcp,
            sent,
            local: "10.0.0.1:1000".parse().unwrap(),
            remote: "10.0.0.2:443".parse().unwrap(),
            bytes,
        }
    }

    fn setup() -> (Aggregator, Instant) {
        let t0 = Instant::now();
        (Aggregator::new(Duration::from_secs(1), t0), t0)
    }

    #[test]
    fn rates_are_published_when_the_window_closes() {
        let (mut agg, t0) = setup();
        agg.add(t0 + Duration::from_millis(100), &net(10, true, 1000));
        agg.add(t0 + Duration::from_millis(200), &net(10, false, 500));
        agg.add(
            t0 + Duration::from_millis(300),
            &EtwEvent::Disk {
                pid: 10,
                write: true,
                bytes: 4096,
            },
        );
        assert!(agg.rates(t0 + Duration::from_millis(500)).is_empty());
        let rates = agg.rates(t0 + Duration::from_secs(1));
        assert_eq!(
            rates[&10],
            EtwRates {
                net_sent: 1000,
                net_recv: 500,
                disk_read: 0,
                disk_written: 4096
            }
        );
    }

    #[test]
    fn rates_are_normalised_by_the_real_elapsed_time() {
        let (mut agg, t0) = setup();
        agg.add(t0, &net(1, true, 3000));
        let rates = agg.rates(t0 + Duration::from_millis(1500));
        assert_eq!(rates[&1].net_sent, 2000);
    }

    #[test]
    fn window_rollover_replaces_old_values() {
        let (mut agg, t0) = setup();
        agg.add(t0, &net(1, true, 1000));
        let second = t0 + Duration::from_secs(1);
        agg.add(second, &net(1, true, 200));
        let rates = agg.rates(second);
        assert_eq!(rates[&1].net_sent, 1000);
        let rates = agg.rates(second + Duration::from_secs(1));
        assert_eq!(rates[&1].net_sent, 200);
    }

    #[test]
    fn idle_processes_disappear_and_stale_buckets_are_dropped() {
        let (mut agg, t0) = setup();
        agg.add(t0, &net(1, true, 1000));
        assert_eq!(agg.rates(t0 + Duration::from_secs(1)).len(), 1);
        // No event for pid 1 in the next window.
        assert!(agg.rates(t0 + Duration::from_secs(2)).is_empty());
        // A bucket not polled for more than two windows is discarded.
        agg.add(t0 + Duration::from_millis(2100), &net(2, true, 10));
        assert!(agg.rates(t0 + Duration::from_secs(10)).is_empty());
    }

    #[test]
    fn forget_pid_removes_an_exited_process() {
        let (mut agg, t0) = setup();
        agg.add(t0, &net(1, true, 1000));
        agg.add(t0, &net(2, true, 1000));
        agg.rates(t0 + Duration::from_secs(1));
        agg.add(t0 + Duration::from_millis(1100), &net(1, true, 5));
        agg.forget_pid(1);
        let rates = agg.rates(t0 + Duration::from_secs(2));
        assert!(!rates.contains_key(&1));
        assert!(
            agg.connections(t0 + Duration::from_secs(2))
                .iter()
                .all(|c| c.pid != 1)
        );
    }

    #[test]
    fn connections_are_aggregated_per_endpoint_pair() {
        let (mut agg, t0) = setup();
        agg.add(t0, &net(1, true, 100));
        agg.add(t0, &net(1, true, 150));
        agg.add(t0, &net(1, false, 40));
        let conns = agg.connections(t0 + Duration::from_secs(1));
        assert_eq!(conns.len(), 1);
        assert_eq!((conns[0].sent_per_sec, conns[0].recv_per_sec), (250, 40));
        assert_eq!(conns[0].protocol, NetProtocol::Tcp);
    }
}
