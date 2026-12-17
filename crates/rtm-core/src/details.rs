//! Background per-process details worker with staged computation and caching.
//!
//! [`DetailsWorker`] runs a single background-priority thread (`rtm-details`) that
//! computes expensive [`ProcessDetails`] in three ordered stages:
//! 1. Cheap process facts (image path, command line, package full name).
//! 2. Shared per-executable [`FileInfo`] (version metadata and 32×32 icon).
//! 3. Offline Authenticode / catalog signature verification (on demand, see
//!    [`DetailsWorker::set_signatures_enabled`]).

mod icon;
mod process_info;
mod queue;
mod signature;
mod version;

use std::{
    collections::HashMap,
    sync::{
        Arc, Condvar, Mutex, RwLock,
        atomic::{AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use windows_sys::Win32::{
    Storage::FileSystem::GetDriveTypeW,
    System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN},
};

use crate::model::{FileInfo, ProcessDetails, ProcessKey, Signature};

/// The first 32x32 icon of an executable file as premultiplied BGRA pixels, for views that
/// list programs which are not running (for example startup entries). Synchronous file
/// I/O: call it from a worker thread.
pub fn file_icon(path: &str) -> Option<Arc<crate::model::Icon>> {
    icon::extract_icon(path)
}

use self::{
    icon::extract_icon,
    process_info::{Stage1Scratch, query_cheap_facts},
    queue::{WorkItem, WorkScheduler},
    signature::{CatalogContext, verify_signature},
    version::query_version_info,
};

pub use version::file_version;

/// `GetDriveTypeW` result for network drives.
const DRIVE_REMOTE: u32 = 4;

/// Longest `Drop` waits for the worker thread before detaching it.
const DROP_JOIN_TIMEOUT: Duration = Duration::from_millis(200);

struct WorkerState {
    scheduler: WorkScheduler,
    shutdown: bool,
}

struct Shared {
    state: Mutex<WorkerState>,
    cv: Condvar,
    results: RwLock<HashMap<ProcessKey, Arc<ProcessDetails>>>,
    generation: AtomicU64,
}

/// Background worker that computes [`ProcessDetails`] once per process and caches them.
///
/// All methods are thread-safe and non-blocking (holding only short in-memory locks).
/// Dropping the worker signals the background thread to stop and waits at most ~200 ms for
/// it; a thread stuck in a slow file operation is detached instead of blocking the caller.
pub struct DetailsWorker {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl DetailsWorker {
    /// Starts the background `rtm-details` worker thread at background CPU and I/O priority.
    pub fn start() -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(WorkerState {
                scheduler: WorkScheduler::new(),
                shutdown: false,
            }),
            cv: Condvar::new(),
            results: RwLock::new(HashMap::new()),
            generation: AtomicU64::new(0),
        });

        let thread_shared = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("rtm-details".to_owned())
            .spawn(move || worker_main(&thread_shared))
            .ok();

        Self { shared, thread }
    }

    /// Synchronizes the set of alive processes with the worker.
    ///
    /// Newly observed keys are queued for stage 1; keys no longer present in `alive`
    /// are evicted from the cache and any pending work for them is dropped.
    pub fn sync(&self, alive: &[ProcessKey]) {
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        let (evicted, added) = state.scheduler.sync(alive);

        if !evicted.is_empty() {
            let mut results = self
                .shared
                .results
                .write()
                .unwrap_or_else(|e| e.into_inner());
            let mut changed = false;
            for key in evicted {
                if results.remove(&key).is_some() {
                    changed = true;
                }
            }
            if changed {
                self.shared.generation.fetch_add(1, Ordering::Release);
            }
        }

        if added {
            self.shared.cv.notify_one();
        }
    }

    /// Moves `keys` to the front of every work stage (for example, the rows currently
    /// visible in the UI), preserving the order given in `keys`.
    pub fn prioritize(&self, keys: &[ProcessKey]) {
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        state.scheduler.prioritize(keys);
    }

    /// Enables or disables stage 3 (offline Authenticode / catalog signature checks).
    ///
    /// Signature verification is off by default because it loads the crypto and catalog
    /// databases and costs CPU and memory for every distinct executable. While disabled,
    /// [`Signature::Pending`] stays in place; enabling resumes the queued work (visible
    /// processes first) and disabling stops after the check in flight.
    pub fn set_signatures_enabled(&self, enabled: bool) {
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.scheduler.signatures_enabled() != enabled {
            state.scheduler.set_signatures_enabled(enabled);
            if enabled {
                self.shared.cv.notify_one();
            }
        }
    }

    /// Returns the latest cached [`ProcessDetails`] for `key`, or `None` if stage 1 has
    /// not yet completed or the key is not tracked.
    pub fn get(&self, key: &ProcessKey) -> Option<Arc<ProcessDetails>> {
        let results = self
            .shared
            .results
            .read()
            .unwrap_or_else(|e| e.into_inner());
        results.get(key).map(Arc::clone)
    }

    /// Returns a monotonic counter that increases every time any cached details change.
    pub fn generation(&self) -> u64 {
        self.shared.generation.load(Ordering::Acquire)
    }
}

impl Drop for DetailsWorker {
    fn drop(&mut self) {
        {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            state.shutdown = true;
            self.shared.cv.notify_all();
        }
        if let Some(handle) = self.thread.take() {
            let deadline = Instant::now() + DROP_JOIN_TIMEOUT;
            while !handle.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            if handle.is_finished() {
                let _ = handle.join();
            }
            // Otherwise the handle is dropped and the thread detached; it exits on its own
            // once its current blocking call returns and it sees the shutdown flag.
        }
    }
}

fn worker_main(shared: &Shared) {
    // Lower CPU and I/O priority so detail collection never competes with the UI or apps.
    // SAFETY: `GetCurrentThread` returns a valid pseudo-handle for this worker thread and
    // `THREAD_MODE_BACKGROUND_BEGIN` is a valid priority mode for the current thread.
    unsafe {
        SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN);
    }

    let mut stage1_scratch = Stage1Scratch::new();
    let mut version_buf = Vec::new();
    let mut catalog_ctx: Option<Option<CatalogContext>> = None;
    let mut drive_remote: HashMap<u16, bool> = HashMap::new();

    loop {
        let work = {
            let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if state.shutdown {
                    return;
                }
                if let Some(item) = state.scheduler.pop_next() {
                    break item;
                }
                state = shared.cv.wait(state).unwrap_or_else(|e| e.into_inner());
            }
        };

        match work {
            WorkItem::Stage1(key) => {
                let facts = query_cheap_facts(key, &mut stage1_scratch);
                let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some((k, details)) = state.scheduler.finish_stage1(key, facts) {
                    let mut results = shared.results.write().unwrap_or_else(|e| e.into_inner());
                    results.insert(k, details);
                    shared.generation.fetch_add(1, Ordering::Release);
                }
            }
            WorkItem::Stage2 {
                path_key,
                image_path,
            } => {
                // Version, icon and signature lookups are synchronous file I/O that can block
                // for a long time on an unresponsive network share: skip them for remote images.
                let remote = is_remote_image(&image_path, &mut drive_remote);
                let info = if remote {
                    Arc::new(FileInfo {
                        description: None,
                        company: None,
                        version: None,
                        icon: None,
                        signature: Signature::Unknown,
                    })
                } else {
                    let ver = query_version_info(&image_path, &mut version_buf);
                    let icon = extract_icon(&image_path);
                    Arc::new(FileInfo {
                        description: ver.description,
                        company: ver.company,
                        version: ver.version,
                        icon,
                        signature: Signature::Pending,
                    })
                };

                let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
                let updates = if remote {
                    state.scheduler.finish_without_stage3(&path_key, info)
                } else {
                    state.scheduler.finish_stage2(&path_key, info)
                };
                if !updates.is_empty() {
                    let mut results = shared.results.write().unwrap_or_else(|e| e.into_inner());
                    for (k, details) in updates {
                        results.insert(k, details);
                    }
                    shared.generation.fetch_add(1, Ordering::Release);
                }
            }
            WorkItem::Stage3 {
                path_key,
                image_path,
            } => {
                let cat = catalog_ctx.get_or_insert_with(CatalogContext::acquire);
                let sig = verify_signature(&image_path, cat.as_ref());

                let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
                let updates = state.scheduler.finish_stage3(&path_key, sig);
                if !updates.is_empty() {
                    let mut results = shared.results.write().unwrap_or_else(|e| e.into_inner());
                    for (k, details) in updates {
                        results.insert(k, details);
                    }
                    shared.generation.fetch_add(1, Ordering::Release);
                }
            }
        }
    }
}

/// Where an image path lives, as far as can be told without touching the file system.
#[derive(Debug, PartialEq, Eq)]
enum PathLocation {
    /// A UNC path (`\\server\share\...` or `\\?\UNC\...`).
    Unc,
    /// A path on the drive with this upper-cased letter.
    Drive(u16),
    /// Anything else (treated as local).
    Other,
}

fn classify_path(path: &str) -> PathLocation {
    if let Some(rest) = path.strip_prefix(r"\\?\") {
        if rest.len() >= 4 && rest.is_char_boundary(4) && rest[..4].eq_ignore_ascii_case("UNC\\") {
            return PathLocation::Unc;
        }
        return classify_drive(rest);
    }
    if path.starts_with(r"\\") {
        return PathLocation::Unc;
    }
    classify_drive(path)
}

fn classify_drive(path: &str) -> PathLocation {
    let b = path.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        PathLocation::Drive(u16::from(b[0].to_ascii_uppercase()))
    } else {
        PathLocation::Other
    }
}

/// Returns `true` when `path` is a UNC path or lives on a remote drive (cached per drive).
fn is_remote_image(path: &str, cache: &mut HashMap<u16, bool>) -> bool {
    match classify_path(path) {
        PathLocation::Unc => true,
        PathLocation::Other => false,
        PathLocation::Drive(letter) => *cache.entry(letter).or_insert_with(|| {
            let root = [letter, u16::from(b':'), u16::from(b'\\'), 0];
            // SAFETY: `root` is a NUL-terminated UTF-16 drive root string.
            unsafe { GetDriveTypeW(root.as_ptr()) == DRIVE_REMOTE }
        }),
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{process_info::current_process_key, *};

    #[test]
    fn classifies_unc_and_drive_paths() {
        assert_eq!(classify_path(r"\\srv\share\a.exe"), PathLocation::Unc);
        assert_eq!(classify_path(r"\\?\UNC\srv\share\a.exe"), PathLocation::Unc);
        assert_eq!(
            classify_path(r"\\?\c:\a.exe"),
            PathLocation::Drive(u16::from(b'C'))
        );
        assert_eq!(
            classify_path(r"d:\a.exe"),
            PathLocation::Drive(u16::from(b'D'))
        );
        assert_eq!(classify_path("a.exe"), PathLocation::Other);
    }

    #[test]
    fn drop_returns_quickly() {
        let started = Instant::now();
        drop(DetailsWorker::start());
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn details_worker_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<DetailsWorker>();
    }

    #[test]
    fn live_current_process_reaches_complete_and_eviction_removes_it() {
        let worker = DetailsWorker::start();
        let me = current_process_key();
        let initial_gen = worker.generation();
        worker.set_signatures_enabled(true);

        worker.sync(&[me]);
        worker.prioritize(&[me]);

        let deadline = Instant::now() + Duration::from_secs(5);
        let details = loop {
            if let Some(d) = worker.get(&me)
                && d.complete
            {
                break d;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for current process details to reach complete"
            );
            thread::sleep(Duration::from_millis(15));
        };

        assert!(worker.generation() > initial_gen);
        let image_path = details
            .image_path
            .as_deref()
            .expect("current process should have an image path");
        assert!(
            image_path.to_ascii_lowercase().ends_with(".exe"),
            "unexpected image path: {image_path}"
        );
        let cmdline = details
            .command_line
            .as_deref()
            .expect("current process should have a command line");
        assert!(!cmdline.is_empty(), "expected non-empty command line");
        let file_info = details
            .file_info
            .as_ref()
            .expect("current process should have FileInfo");
        assert_ne!(file_info.signature, Signature::Pending);

        // Evict the process and confirm it is immediately gone.
        worker.sync(&[]);
        assert!(worker.get(&me).is_none());
    }
}
