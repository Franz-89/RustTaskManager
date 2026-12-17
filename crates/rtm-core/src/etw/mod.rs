//! Per-process network and disk throughput from Event Tracing for Windows (ETW).
//!
//! [`EtwMonitor`] owns a private real-time session named `RustTaskManager-<pid>` and a
//! consumer thread. Starting a session needs administrator rights; without them
//! [`EtwMonitor::start`] fails fast with [`EtwError::RequiresAdmin`].
//!
//! Sources (payload layouts are documented in the private `parse` module):
//! - network: `Microsoft-Windows-Kernel-Network`, TCP and UDP send/receive over IPv4 and
//!   IPv6. The owner pid is a payload field, so attribution is accurate.
//! - disk: `Microsoft-Windows-Kernel-File` read/write (ids 15/16). `Microsoft-Windows-Kernel-Disk`
//!   was rejected: its events carry no pid and the header pid is usually System. Kernel-File
//!   events are raised in the context of the issuing thread, so the header pid is the
//!   process that issued the I/O. Note that this counts file-system I/O requests (cache hits
//!   and non-disk file objects such as named pipes included), like Task Manager's "Disk"
//!   column, not physical device transfers.
//!
//! Rates are keyed by plain pid, which is all ETW provides. To map to a
//! [`crate::model::ProcessKey`], look the pid up in the current snapshot (pid plus creation
//! time) and call [`EtwMonitor::forget_pid`] for processes that exited, so a reused pid does
//! not inherit old counters.

mod aggregate;
mod parse;
mod session;

use std::{
    collections::HashMap,
    ffi::c_void,
    fmt, io,
    net::SocketAddr,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use windows_sys::{
    Win32::{
        Foundation::ERROR_WMI_INSTANCE_NOT_FOUND,
        System::Diagnostics::Etw::{
            EVENT_HEADER_FLAG_64_BIT_HEADER, EVENT_RECORD, PROCESSTRACE_HANDLE,
        },
    },
    core::GUID,
};

use crate::ports::{self, Connection};
use aggregate::Aggregator;
pub use parse::NetProtocol;
use parse::{Provider, parse_event};
use session::{KERNEL_FILE, KERNEL_NETWORK, Session};

/// Which event sources to enable.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EtwKinds {
    /// Per-process network traffic (TCP and UDP).
    pub network: bool,
    /// Per-process file read/write traffic.
    pub disk: bool,
}

impl EtwKinds {
    /// Both network and disk.
    pub const ALL: Self = Self {
        network: true,
        disk: true,
    };
}

/// Why a monitor could not be started.
#[derive(Debug)]
pub enum EtwError {
    /// The process is not elevated (or the system refused the session for lack of rights).
    RequiresAdmin,
    /// `EtwKinds` enabled nothing.
    NothingRequested,
    /// Another operating system failure.
    Os {
        /// The API that failed.
        context: &'static str,
        /// The Win32 error code.
        code: u32,
    },
    /// The consumer thread could not be created.
    Thread(io::Error),
}

impl fmt::Display for EtwError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RequiresAdmin => f.write_str("ETW tracing requires administrator rights"),
            Self::NothingRequested => f.write_str("no ETW event source was requested"),
            Self::Os { context, code } => write!(f, "{context} failed with error {code}"),
            Self::Thread(error) => write!(f, "cannot start the ETW consumer thread: {error}"),
        }
    }
}

impl std::error::Error for EtwError {}

/// Bytes per second of one process over the last window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EtwRates {
    /// Network bytes sent.
    pub net_sent: u64,
    /// Network bytes received.
    pub net_recv: u64,
    /// File bytes read.
    pub disk_read: u64,
    /// File bytes written.
    pub disk_written: u64,
}

/// Bytes per second of one socket pair over the last window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConnTraffic {
    /// Owning process.
    pub pid: u32,
    /// TCP or UDP.
    pub protocol: NetProtocol,
    /// Local endpoint.
    pub local: SocketAddr,
    /// Remote endpoint.
    pub remote: SocketAddr,
    /// Bytes sent per second.
    pub sent_per_sec: u64,
    /// Bytes received per second.
    pub recv_per_sec: u64,
}

struct Shared {
    aggregator: Mutex<Aggregator>,
}

impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, Aggregator> {
        self.aggregator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// A running ETW session and its consumer thread. Dropping it stops both.
pub struct EtwMonitor {
    shared: Arc<Shared>,
    session: Session,
    consumer: Arc<Consumer>,
    worker: Option<JoinHandle<()>>,
}

/// The consumer side of a session: the trace handle opened by the consumer thread, closed
/// exactly once by whichever side gets there first (the thread after `ProcessTrace`
/// returns, or the monitor when the thread does not stop in time).
struct Consumer {
    /// The `OpenTrace` handle value (0 until the thread has opened the trace).
    handle: AtomicU64,
    closed: AtomicBool,
}

impl Consumer {
    fn close(&self) {
        let value = self.handle.load(Ordering::Acquire);
        if value != 0 && !self.closed.swap(true, Ordering::AcqRel) {
            session::close_trace(PROCESSTRACE_HANDLE { Value: value });
        }
    }
}

/// A read-only view of a monitor's counters. It keeps no session alive: use it to read the
/// rates from another thread while the monitor itself is owned (and stopped) elsewhere.
#[derive(Clone)]
pub struct EtwReader {
    shared: Arc<Shared>,
}

impl EtwReader {
    /// See [`EtwMonitor::rates`].
    pub fn rates(&self) -> HashMap<u32, EtwRates> {
        self.shared.lock().rates(Instant::now())
    }

    /// See [`EtwMonitor::connections_traffic`].
    pub fn connections_traffic(&self) -> Vec<ConnTraffic> {
        self.shared.lock().connections(Instant::now())
    }

    /// See [`EtwMonitor::forget_pid`].
    pub fn forget_pid(&self, pid: u32) {
        self.shared.lock().forget_pid(pid);
    }
}

/// Length of the rate window.
const WINDOW: Duration = Duration::from_secs(1);
/// How long `Drop` waits for the consumer thread, first after stopping the session and
/// then after closing the trace.
const JOIN_TIMEOUT: Duration = Duration::from_secs(2);

impl EtwMonitor {
    /// Starts a private real-time session for the requested sources.
    ///
    /// Fails with [`EtwError::RequiresAdmin`] when the token is not elevated, without touching
    /// the system. Stale `RustTaskManager-<pid>` sessions (their process is gone, or the pid
    /// now belongs to another program) and a leftover with this process's own name are
    /// stopped first.
    pub fn start(kinds: EtwKinds) -> Result<Self, EtwError> {
        if !kinds.network && !kinds.disk {
            return Err(EtwError::NothingRequested);
        }
        if !session::is_elevated() {
            return Err(EtwError::RequiresAdmin);
        }
        session::sweep_stale_sessions();
        let name = format!("{}{}", session::SESSION_PREFIX, std::process::id());
        let session = Session::start(&name)?;
        let enabled = (|| {
            if kinds.network {
                session.enable(&KERNEL_NETWORK, session::NETWORK_KEYWORDS)?;
            }
            if kinds.disk {
                session.enable(&KERNEL_FILE, session::FILE_KEYWORDS)?;
            }
            Ok(())
        })();
        if let Err(error) = enabled {
            session.stop();
            return Err(error);
        }

        let shared = Arc::new(Shared {
            aggregator: Mutex::new(Aggregator::new(WINDOW, Instant::now())),
        });
        let consumer = Arc::new(Consumer {
            handle: AtomicU64::new(0),
            closed: AtomicBool::new(false),
        });
        // The consumer thread opens the trace itself and owns the callback context, so
        // nothing needs undoing here when the thread cannot be created: the closure (and
        // the reference it carries) is simply dropped.
        let (opened_tx, opened_rx) = mpsc::channel::<Result<(), EtwError>>();
        let thread_shared = Arc::clone(&shared);
        let thread_consumer = Arc::clone(&consumer);
        let thread_name = name.clone();
        let spawned = thread::Builder::new()
            .name("rtm-etw".to_owned())
            .spawn(move || {
                let context = Arc::into_raw(thread_shared).cast_mut().cast::<c_void>();
                let handle = match session::open_trace(&thread_name, on_record, context) {
                    Ok(handle) => handle,
                    Err(error) => {
                        // SAFETY: `context` came from Arc::into_raw above and was never
                        // handed to the system.
                        drop(unsafe { Arc::from_raw(context.cast::<Shared>().cast_const()) });
                        let _ = opened_tx.send(Err(error));
                        return;
                    }
                };
                thread_consumer
                    .handle
                    .store(handle.Value, Ordering::Release);
                let _ = opened_tx.send(Ok(()));
                session::process(handle);
                thread_consumer.close();
                // SAFETY: reclaims the reference given to the callback; ProcessTrace has
                // returned and the handle is closed, so no callback can run any more.
                drop(unsafe { Arc::from_raw(context.cast::<Shared>().cast_const()) });
            });
        let worker = match spawned {
            Ok(worker) => worker,
            Err(error) => {
                session.stop();
                return Err(EtwError::Thread(error));
            }
        };
        let monitor = Self {
            shared,
            session,
            consumer,
            worker: Some(worker),
        };
        match opened_rx.recv() {
            Ok(Ok(())) => Ok(monitor),
            Ok(Err(error)) => Err(error), // dropping `monitor` stops the session
            Err(_) => Err(EtwError::Os {
                context: "OpenTrace",
                code: 0,
            }),
        }
    }

    /// A handle for reading the counters from another thread.
    pub fn reader(&self) -> EtwReader {
        EtwReader {
            shared: Arc::clone(&self.shared),
        }
    }

    /// Per-pid bytes per second over the last closed one-second window. Empty during the
    /// first second. Only pids that produced events in the window are listed.
    pub fn rates(&self) -> HashMap<u32, EtwRates> {
        self.reader().rates()
    }

    /// Per-connection bytes per second (TCP and UDP) over the last closed window.
    pub fn connections_traffic(&self) -> Vec<ConnTraffic> {
        self.reader().connections_traffic()
    }

    /// Drops the counters of a process that exited.
    pub fn forget_pid(&self, pid: u32) {
        self.reader().forget_pid(pid);
    }
}

impl Drop for EtwMonitor {
    fn drop(&mut self) {
        // Stop this very session through its controller handle; if the system refuses
        // for another reason than "already gone", try the name once as a last resort.
        let status = self.session.stop();
        if status != 0 && status != ERROR_WMI_INSTANCE_NOT_FOUND {
            session_stop_by_name(&self.session.name);
        }
        let Some(worker) = self.worker.take() else {
            return;
        };
        if !wait_finished(&worker, JOIN_TIMEOUT) {
            // ProcessTrace did not return: closing the consumer handle makes it.
            self.consumer.close();
            wait_finished(&worker, JOIN_TIMEOUT);
        }
        if worker.is_finished() {
            let _ = worker.join();
        }
        // Otherwise the thread is detached; it ends by itself when ProcessTrace returns and
        // then releases the callback context.
    }
}

fn session_stop_by_name(name: &str) {
    session::stop_session(name);
}

/// Waits until the thread ends or `limit` passes; whether it ended.
fn wait_finished(worker: &JoinHandle<()>, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    while !worker.is_finished() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    worker.is_finished()
}

fn guid_eq(a: &GUID, b: &GUID) -> bool {
    a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
}

/// ETW record callback. Runs on the consumer thread and must never unwind.
unsafe extern "system" fn on_record(record: *mut EVENT_RECORD) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: ETW passes a valid record for the duration of the callback.
        let Some(record) = (unsafe { record.as_ref() }) else {
            return;
        };
        if record.UserContext.is_null() {
            return;
        }
        // SAFETY: UserContext is the pointer from Arc::into_raw, kept alive by the worker
        // thread until after ProcessTrace returns.
        let shared = unsafe { &*record.UserContext.cast::<Shared>() };
        let header = &record.EventHeader;
        let provider = if guid_eq(&header.ProviderId, &KERNEL_NETWORK) {
            Provider::KernelNetwork
        } else if guid_eq(&header.ProviderId, &KERNEL_FILE) {
            Provider::KernelFile
        } else {
            return;
        };
        let data: &[u8] = if record.UserData.is_null() || record.UserDataLength == 0 {
            &[]
        } else {
            // SAFETY: ETW guarantees UserData points to UserDataLength readable bytes.
            unsafe {
                std::slice::from_raw_parts(
                    record.UserData.cast::<u8>(),
                    usize::from(record.UserDataLength),
                )
            }
        };
        let wide_ptr = u32::from(header.Flags) & EVENT_HEADER_FLAG_64_BIT_HEADER != 0;
        let descriptor = &header.EventDescriptor;
        if let Some(event) = parse_event(
            provider,
            descriptor.Id,
            descriptor.Version,
            header.ProcessId,
            wide_ptr,
            data,
        ) {
            shared.lock().add(Instant::now(), &event);
        }
    }));
}

/// TCP connections, TCP listeners and UDP endpoints grouped by owning pid.
///
/// Built on [`ports::connections`]; works without administrator rights.
pub fn connections_by_process() -> io::Result<HashMap<u32, Vec<Connection>>> {
    Ok(group_by_pid(ports::connections()?))
}

fn group_by_pid(connections: Vec<Connection>) -> HashMap<u32, Vec<Connection>> {
    let mut map: HashMap<u32, Vec<Connection>> = HashMap::new();
    for connection in connections {
        map.entry(connection.pid).or_default().push(connection);
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::{Protocol, TcpState};

    fn conn(pid: u32, port: u16) -> Connection {
        Connection {
            protocol: Protocol::Tcp,
            local: SocketAddr::from(([127, 0, 0, 1], port)),
            remote: None,
            tcp_state: Some(TcpState::Listen),
            pid,
        }
    }

    #[test]
    fn grouping_by_pid() {
        let map = group_by_pid(vec![conn(1, 80), conn(2, 81), conn(1, 82)]);
        assert_eq!(map[&1].len(), 2);
        assert_eq!(map[&2].len(), 1);
    }

    #[test]
    fn connections_by_process_lists_our_own_listener() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let map = connections_by_process().unwrap();
        let ours = map.get(&std::process::id()).expect("own pid listed");
        assert!(ours.iter().any(|c| c.local.port() == port));
    }

    #[test]
    fn nothing_requested_is_rejected() {
        assert!(matches!(
            EtwMonitor::start(EtwKinds::default()),
            Err(EtwError::NothingRequested)
        ));
    }

    #[test]
    fn start_without_admin_fails_fast_with_requires_admin() {
        if session::is_elevated() {
            return; // the live test below covers the elevated case
        }
        let begin = Instant::now();
        assert!(matches!(
            EtwMonitor::start(EtwKinds::ALL),
            Err(EtwError::RequiresAdmin)
        ));
        assert!(begin.elapsed() < Duration::from_secs(1));
    }

    /// Requires an elevated process: run `cargo test -p rtm-core etw -- --ignored` from an
    /// administrator prompt. Generates loopback TCP and file traffic from this process and
    /// checks that both show up in the rates of our own pid.
    #[test]
    #[ignore = "requires administrator rights"]
    fn live_session_sees_own_traffic() {
        use std::io::{Read, Write};
        let monitor = EtwMonitor::start(EtwKinds::ALL).expect("start (run elevated)");
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let echo = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 65536];
            while let Ok(n) = socket.read(&mut buffer) {
                if n == 0 {
                    break;
                }
            }
        });
        let mut client = std::net::TcpStream::connect(addr).unwrap();
        let path = std::env::temp_dir().join(format!("rtm-etw-test-{}.bin", std::process::id()));
        let payload = vec![7u8; 1 << 20];
        let mut seen = EtwRates::default();
        let begin = Instant::now();
        while begin.elapsed() < Duration::from_secs(4) {
            client.write_all(&payload).unwrap();
            std::fs::write(&path, &payload).unwrap();
            let _ = std::fs::read(&path).unwrap();
            if let Some(rates) = monitor.rates().get(&std::process::id()) {
                seen.net_sent = seen.net_sent.max(rates.net_sent);
                seen.disk_written = seen.disk_written.max(rates.disk_written);
                seen.disk_read = seen.disk_read.max(rates.disk_read);
            }
            thread::sleep(Duration::from_millis(100));
        }
        drop(client);
        let _ = echo.join();
        let _ = std::fs::remove_file(&path);
        assert!(seen.net_sent > 0, "no network bytes seen: {seen:?}");
        assert!(
            seen.disk_written > 0 && seen.disk_read > 0,
            "no disk bytes: {seen:?}"
        );
        drop(monitor);
    }

    /// Needs administrator rights (`-- --ignored`). Starts and stops the monitor repeatedly,
    /// checks that no session of ours is left, that a reported start time is plausible, and that a monitor can be started right after another was dropped.
    #[test]
    #[ignore = "requires administrator rights"]
    fn live_start_stop_cycles_leave_no_session() {
        let ours = format!("{}{}", session::SESSION_PREFIX, std::process::id());
        let listed = || {
            session::query_sessions()
                .into_iter()
                .find(|(name, _)| *name == ours)
        };
        for round in 0..5 {
            let kinds = if round % 2 == 0 {
                EtwKinds::ALL
            } else {
                EtwKinds {
                    network: true,
                    disk: false,
                }
            };
            let monitor = EtwMonitor::start(kinds).expect("start (run elevated)");
            let (_, started) = listed().expect("the session is listed while running");
            let unix = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs();
            let now_ticks = (unix + 11_644_473_600) * 10_000_000;
            // QueryAllTraces does not report the start time on current Windows builds
            // (the stale-session check then relies on the image name); when it does, it
            // must be plausible.
            if let Some(started) = started {
                assert!(
                    started <= now_ticks + 50_000_000 && started + 600_000_000 >= now_ticks,
                    "start {started} vs now {now_ticks}"
                );
            }
            drop(monitor);
            assert!(listed().is_none(), "round {round}: session left behind");
        }
        // Stopping the old monitor must not touch a new one started right after it.
        let first = EtwMonitor::start(EtwKinds::ALL).expect("first");
        drop(first);
        let second = EtwMonitor::start(EtwKinds::ALL).expect("second");
        assert!(listed().is_some());
        drop(second);
        assert!(listed().is_none());
    }
}
