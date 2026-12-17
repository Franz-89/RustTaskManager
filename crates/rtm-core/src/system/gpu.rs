use std::{
    collections::{HashMap, HashSet},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr,
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use windows_sys::{
    Wdk::Graphics::Direct3D::*,
    Win32::{
        Foundation::{
            FILETIME, HANDLE, LUID, STATUS_BUFFER_OVERFLOW, STATUS_BUFFER_TOO_SMALL,
            STATUS_INFO_LENGTH_MISMATCH,
        },
        System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_INFORMATION},
    },
};

use crate::{
    model::{GpuEngineStats, GpuProcessStats, GpuStats, ProcessKey, ProcessStats},
    process::ProcessHandles,
};

use super::utf16z;

struct AdapterHandle(u32);

impl Drop for AdapterHandle {
    fn drop(&mut self) {
        // SAFETY: This guard owns the adapter handle returned by D3DKMTEnumAdapters2.
        unsafe { D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: self.0 }) };
    }
}

impl AdapterHandle {
    fn query_info<T>(&self, kind: KMTQUERYADAPTERINFOTYPE, data: &mut T) -> bool {
        let mut query = D3DKMT_QUERYADAPTERINFO {
            hAdapter: self.0,
            Type: kind,
            pPrivateDriverData: (data as *mut T).cast(),
            PrivateDriverDataSize: size_of::<T>() as u32,
        };
        // SAFETY: The caller supplies the SDK structure matching kind. Its storage
        // is live and writable for PrivateDriverDataSize bytes during the call.
        unsafe { D3DKMTQueryAdapterInfo(&mut query) >= 0 }
    }
}

struct Engine {
    name: Arc<str>,
    last_running: Option<i64>,
}

struct Adapter {
    handle: AdapterHandle,
    luid: LUID,
    name: Arc<str>,
    engines: Vec<Engine>,
    segments: Vec<Option<bool>>,
    segment_sizes: D3DKMT_SEGMENTSIZEINFO,
    temperature: Option<f32>,
    temperature_read_at: Option<Instant>,
}

/// The adapter performance-data query can block for tens of milliseconds while the
/// driver wakes the device, and temperature changes slowly: read it this often.
const TEMPERATURE_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Default)]
struct SegmentUsage {
    committed: u64,
    finite_limit: u64,
    unbounded: bool,
}

impl SegmentUsage {
    fn add(&mut self, segment: D3DKMT_QUERYSTATISTICS_SEGMENT_INFORMATION) {
        self.committed = self.committed.saturating_add(segment.BytesCommitted);
        if segment.CommitLimit == u64::MAX {
            self.unbounded = true;
        } else {
            self.finite_limit = self.finite_limit.saturating_add(segment.CommitLimit);
        }
    }

    fn total(&self, reported_size: u64) -> u64 {
        if self.unbounded && reported_size != 0 && reported_size != u64::MAX {
            reported_size
        } else {
            self.finite_limit
        }
    }
}

impl Adapter {
    fn new(index: usize, handle: AdapterHandle, luid: LUID) -> Option<Self> {
        let result = query_stats(
            luid,
            ptr::null_mut(),
            D3DKMT_QUERYSTATISTICS_ADAPTER,
            Default::default(),
        )?;
        // SAFETY: An adapter query fills the AdapterInformation result member.
        let info = unsafe { result.AdapterInformation };
        let name = adapter_name(&handle).unwrap_or_else(|| Arc::from(format!("GPU {index}")));
        let engines = (0..info.NodeCount)
            .map(|node| Engine {
                name: engine_name(&handle, node),
                last_running: None,
            })
            .collect();
        let segments = (0..info.NbSegments)
            .map(|id| query_segment(luid, id).map(|segment| segment.Aperture != 0))
            .collect();
        let mut segment_sizes = D3DKMT_SEGMENTSIZEINFO::default();
        if !handle.query_info(KMTQAITYPE_GETSEGMENTSIZE, &mut segment_sizes) {
            segment_sizes = D3DKMT_SEGMENTSIZEINFO::default();
        }
        Some(Self {
            handle,
            luid,
            name,
            engines,
            segments,
            segment_sizes,
            temperature: None,
            temperature_read_at: None,
        })
    }

    fn sample(&mut self, elapsed: Duration) -> Option<GpuStats> {
        let mut any_engine = false;
        let mut utilization = 0.0_f32;
        let engines = self
            .engines
            .iter_mut()
            .enumerate()
            .map(|(index, engine)| {
                let current = query_running(self.luid, ptr::null_mut(), index as u32);
                let previous = std::mem::replace(&mut engine.last_running, current);
                any_engine |= current.is_some();
                let percent = utilization_percent(previous, current, elapsed);
                utilization = utilization.max(percent);
                GpuEngineStats {
                    name: Arc::clone(&engine.name),
                    utilization_percent: percent,
                }
            })
            .collect();
        let mut dedicated = SegmentUsage::default();
        let mut shared = SegmentUsage::default();
        let mut any_segment = false;
        for (index, aperture) in self.segments.iter_mut().enumerate() {
            if let Some(segment) = query_segment(self.luid, index as u32) {
                any_segment = true;
                let is_shared = segment.Aperture != 0;
                *aperture = Some(is_shared);
                let usage = if is_shared {
                    &mut shared
                } else {
                    &mut dedicated
                };
                usage.add(segment);
            }
        }
        let now = Instant::now();
        if self
            .temperature_read_at
            .is_none_or(|last| now - last >= TEMPERATURE_INTERVAL)
        {
            self.temperature_read_at = Some(now);
            let mut perf = D3DKMT_ADAPTER_PERFDATA::default();
            self.temperature = (self
                .handle
                .query_info(KMTQAITYPE_ADAPTERPERFDATA, &mut perf)
                && perf.Temperature != 0
                && perf.Temperature != u32::MAX)
                .then_some(perf.Temperature as f32 / 10.0);
        }
        let temperature = self.temperature;
        (any_engine || any_segment || temperature.is_some()).then(|| GpuStats {
            name: Arc::clone(&self.name),
            utilization_percent: utilization,
            engines,
            dedicated_used: dedicated.committed,
            dedicated_total: dedicated.total(
                self.segment_sizes
                    .DedicatedVideoMemorySize
                    .saturating_add(self.segment_sizes.DedicatedSystemMemorySize),
            ),
            shared_used: shared.committed,
            shared_total: shared.total(self.segment_sizes.SharedSystemMemorySize),
            temperature_celsius: temperature,
        })
    }

    fn process_memory(&self, handle: HANDLE) -> Option<(u64, u64)> {
        let local = query_process_group(self.luid, handle, D3DKMT_MEMORY_SEGMENT_GROUP_LOCAL);
        let nonlocal =
            query_process_group(self.luid, handle, D3DKMT_MEMORY_SEGMENT_GROUP_NON_LOCAL);
        if let (Some(local), Some(nonlocal)) = (local, nonlocal) {
            // On an adapter with only aperture segments, local memory is shared too.
            if !self.segments.is_empty()
                && self.segments.iter().all(|aperture| *aperture == Some(true))
            {
                return Some((0, local.saturating_add(nonlocal)));
            }
            return Some((local, nonlocal));
        }

        // Older WDDM drivers can report per-segment commitments without group usage.
        self.process_segment_commitments(handle).or_else(|| {
            local
                .or(nonlocal)
                .map(|_| (local.unwrap_or(0), nonlocal.unwrap_or(0)))
        })
    }

    fn process_segment_commitments(&self, handle: HANDLE) -> Option<(u64, u64)> {
        let result = query_stats(
            self.luid,
            handle,
            D3DKMT_QUERYSTATISTICS_PROCESS_ADAPTER,
            Default::default(),
        )?;
        // SAFETY: A process adapter query fills the ProcessAdapterInformation member.
        let count = unsafe { result.ProcessAdapterInformation.NbSegments } as usize;
        let mut dedicated = 0_u64;
        let mut shared = 0_u64;
        let mut any = false;
        for (id, aperture) in self.segments.iter().take(count).enumerate() {
            let Some(aperture) = aperture else { continue };
            let selection = D3DKMT_QUERYSTATISTICS_0 {
                QueryProcessSegment: D3DKMT_QUERYSTATISTICS_QUERY_SEGMENT {
                    SegmentId: id as u32,
                },
            };
            if let Some(result) = query_stats(
                self.luid,
                handle,
                D3DKMT_QUERYSTATISTICS_PROCESS_SEGMENT,
                selection,
            ) {
                // SAFETY: The process segment query fills this result member.
                let committed = unsafe { result.ProcessSegmentInformation.BytesCommitted };
                let total = if *aperture {
                    &mut shared
                } else {
                    &mut dedicated
                };
                *total = total.saturating_add(committed);
                any = true;
            }
        }
        any.then_some((dedicated, shared))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct ProcessNode {
    process: ProcessKey,
    adapter: (i32, u32),
    index: u32,
}

struct WorkerState {
    latest: Box<[GpuStats]>,
    requested: bool,
    stop: bool,
}

struct Shared {
    state: Mutex<WorkerState>,
    wake: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, WorkerState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Runs the per-tick adapter queries off the sampling thread. The driver can
/// stall a node or segment query for over ten milliseconds when the GPU is busy
/// or waking, so the sampling thread only hands over a request and takes the
/// result of the previous one. Rates use the worker's own time between reads.
struct Worker {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    fn spawn() -> Option<Self> {
        let shared = Arc::new(Shared {
            state: Mutex::new(WorkerState {
                latest: Box::default(),
                requested: false,
                stop: false,
            }),
            wake: Condvar::new(),
        });
        let thread = thread::Builder::new()
            .name("rtm-gpu".into())
            .spawn({
                let shared = Arc::clone(&shared);
                move || Self::run(&shared)
            })
            .ok()?;
        Some(Self {
            shared,
            thread: Some(thread),
        })
    }

    fn run(shared: &Shared) {
        let mut adapters = Vec::new();
        let mut enumerated_at: Option<Instant> = None;
        let mut last_read: Option<Instant> = None;
        loop {
            {
                let mut state = shared.lock();
                while !state.requested && !state.stop {
                    state = shared
                        .wake
                        .wait(state)
                        .unwrap_or_else(PoisonError::into_inner);
                }
                if state.stop {
                    return;
                }
                state.requested = false;
            }
            let now = Instant::now();
            if enumerated_at.is_none_or(|last| now - last >= ENUMERATE_INTERVAL) {
                adapters = enumerate();
                enumerated_at = Some(now);
                last_read = None;
            }
            let elapsed = last_read.map_or(Duration::ZERO, |last| now - last);
            last_read = Some(now);
            let stats: Box<[GpuStats]> = adapters
                .iter_mut()
                .filter_map(|adapter| adapter.sample(elapsed))
                .collect();
            shared.lock().latest = stats;
        }
    }

    /// Returns the result of the previous request and asks for a new one.
    fn exchange(&self) -> Box<[GpuStats]> {
        let mut state = self.shared.lock();
        state.requested = true;
        let latest = state.latest.clone();
        drop(state);
        self.shared.wake.notify_one();
        latest
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.shared.lock().stop = true;
        self.shared.wake.notify_one();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// How often the adapter list is re-read to notice added or removed adapters.
const ENUMERATE_INTERVAL: Duration = Duration::from_secs(30);

#[derive(Default)]
pub(super) struct GpuCollector {
    worker: Option<Worker>,
    adapters: Vec<Adapter>,
    enumerated_at: Option<Instant>,
    process_previous: HashMap<ProcessNode, i64>,
    process_current: HashMap<ProcessNode, i64>,
    process_sample_pending: bool,
    /// Handles opened with `PROCESS_QUERY_INFORMATION`: `D3DKMTQueryStatistics`
    /// rejects the limited-information handles of `ProcessHandles` with
    /// STATUS_INVALID_PARAMETER.
    query_handles: HashMap<ProcessKey, OwnedHandle>,
    /// Processes that could not be opened, so the open is not retried every tick.
    unopenable: HashSet<ProcessKey>,
    /// Processes that returned GPU data at the last full scan.
    gpu_users: HashSet<ProcessKey>,
    full_scan_at: Option<Instant>,
}

/// Querying every process costs about 3 ms for ~440 processes, almost all of it
/// failed queries for processes that never touch the GPU. Rule: every
/// `FULL_SCAN_INTERVAL` all processes are queried and those that return data
/// become the GPU set; the ticks in between query only that set. A process that
/// starts using the GPU shows up within one interval.
const FULL_SCAN_INTERVAL: Duration = Duration::from_secs(5);

/// Opens a handle that `D3DKMTQueryStatistics` accepts, checking the process identity.
fn open_query_handle(key: ProcessKey) -> Option<OwnedHandle> {
    // SAFETY: OpenProcess accepts any PID; the access is query-only.
    let raw = unsafe { OpenProcess(PROCESS_QUERY_INFORMATION, 0, key.pid) };
    if raw.is_null() {
        return None;
    }
    // SAFETY: A successful OpenProcess transfers ownership of a valid handle.
    let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut times = [FILETIME::default(); 4];
    // SAFETY: The handle is live and each output points to a separate FILETIME.
    let ok = unsafe {
        let [created, exited, kernel, user] = &mut times;
        GetProcessTimes(raw, created, exited, kernel, user)
    };
    let created = (u64::from(times[0].dwHighDateTime) << 32) | u64::from(times[0].dwLowDateTime);
    (ok != 0 && created == key.create_time).then_some(handle)
}

impl GpuCollector {
    fn refresh_adapters(&mut self) {
        let now = Instant::now();
        if self
            .enumerated_at
            .is_none_or(|last| now - last >= ENUMERATE_INTERVAL)
        {
            self.adapters = enumerate();
            self.enumerated_at = Some(now);
            self.process_previous.clear();
        }
    }

    /// Returns the adapter statistics measured since the previous call. The first
    /// call returns nothing, since the worker has not run yet.
    pub(super) fn sample(&mut self, _elapsed: Duration) -> Box<[GpuStats]> {
        if self.process_sample_pending {
            self.process_previous.clear();
        }
        self.process_sample_pending = true;
        if self.worker.is_none() {
            self.worker = Worker::spawn();
        }
        self.worker
            .as_ref()
            .map(Worker::exchange)
            .unwrap_or_default()
    }

    fn query_handle(&mut self, key: ProcessKey) -> Option<HANDLE> {
        use std::collections::hash_map::Entry;
        if self.unopenable.contains(&key) {
            return None;
        }
        match self.query_handles.entry(key) {
            Entry::Occupied(entry) => Some(entry.get().as_raw_handle()),
            Entry::Vacant(entry) => match open_query_handle(key) {
                Some(handle) => Some(entry.insert(handle).as_raw_handle()),
                None => {
                    self.unopenable.insert(key);
                    None
                }
            },
        }
    }

    pub(super) fn sample_processes(
        &mut self,
        processes: &mut [ProcessStats],
        _handles: &mut ProcessHandles,
        elapsed: Duration,
    ) {
        self.refresh_adapters();
        let alive: HashSet<ProcessKey> = processes.iter().map(|p| p.key).collect();
        self.query_handles.retain(|key, _| alive.contains(key));
        self.unopenable.retain(|key| alive.contains(key));
        let now = Instant::now();
        let full_scan = self
            .full_scan_at
            .is_none_or(|last| now - last >= FULL_SCAN_INTERVAL);
        if full_scan {
            self.full_scan_at = Some(now);
            self.gpu_users.clear();
        }
        self.process_sample_pending = false;
        self.process_current.clear();
        for process in processes {
            process.gpu = None;
            if self.adapters.is_empty() || (!full_scan && !self.gpu_users.contains(&process.key)) {
                continue;
            }
            let Some(handle) = self.query_handle(process.key) else {
                continue;
            };
            let mut stats = GpuProcessStats::default();
            let mut available = false;
            for adapter in &self.adapters {
                let luid = adapter.luid;
                for index in 0..adapter.engines.len() as u32 {
                    if let Some(current) = query_running(luid, handle, index) {
                        let node = ProcessNode {
                            process: process.key,
                            adapter: (luid.HighPart, luid.LowPart),
                            index,
                        };
                        let previous = self.process_previous.get(&node).copied();
                        self.process_current.insert(node, current);
                        stats.utilization_percent = stats
                            .utilization_percent
                            .max(utilization_percent(previous, Some(current), elapsed));
                        available = true;
                    }
                }
                if let Some((dedicated, shared)) = adapter.process_memory(handle) {
                    stats.dedicated_bytes = stats.dedicated_bytes.saturating_add(dedicated);
                    stats.shared_bytes = stats.shared_bytes.saturating_add(shared);
                    available = true;
                }
            }
            process.gpu = available.then_some(stats);
            if available {
                self.gpu_users.insert(process.key);
            }
        }
        std::mem::swap(&mut self.process_previous, &mut self.process_current);
    }
}

fn enumerate() -> Vec<Adapter> {
    let mut enumeration = D3DKMT_ENUMADAPTERS2::default();
    // SAFETY: A null pAdapters asks the API for the number of adapters.
    let status = unsafe { D3DKMTEnumAdapters2(&mut enumeration) };
    if (status < 0 && !needs_more_space(status)) || enumeration.NumAdapters == 0 {
        return Vec::new();
    }
    let mut count = enumeration.NumAdapters;
    for _ in 0..3 {
        let mut info = vec![D3DKMT_ADAPTERINFO::default(); count as usize];
        enumeration.NumAdapters = count;
        enumeration.pAdapters = info.as_mut_ptr();
        // SAFETY: pAdapters points to NumAdapters writable SDK structures.
        let status = unsafe { D3DKMTEnumAdapters2(&mut enumeration) };
        let opened = info
            .into_iter()
            .filter(|info| info.hAdapter != 0)
            .map(|info| (AdapterHandle(info.hAdapter), info.AdapterLuid));
        if status >= 0 && enumeration.NumAdapters <= count {
            return opened
                .enumerate()
                .filter_map(|(index, (handle, luid))| {
                    let mut kind = D3DKMT_ADAPTERTYPE::default();
                    if handle.query_info(KMTQAITYPE_ADAPTERTYPE, &mut kind) {
                        // SAFETY: Value is the integer view of the initialized type flags.
                        let flags = unsafe { kind.Anonymous.Value };
                        // Windows SDK d3dkmthk.h: SoftwareDevice is bit 2.
                        if flags & (1 << 2) != 0 {
                            return None;
                        }
                    }
                    Adapter::new(index, handle, luid)
                })
                .collect();
        }
        for (handle, _) in opened {
            drop(handle);
        }
        if !needs_more_space(status) && enumeration.NumAdapters <= count {
            break;
        }
        count = enumeration.NumAdapters.max(count.saturating_mul(2));
    }
    Vec::new()
}

fn needs_more_space(status: i32) -> bool {
    matches!(
        status,
        STATUS_BUFFER_TOO_SMALL | STATUS_BUFFER_OVERFLOW | STATUS_INFO_LENGTH_MISMATCH
    )
}

fn adapter_name(handle: &AdapterHandle) -> Option<Arc<str>> {
    let mut driver = D3DKMT_DRIVER_DESCRIPTION::default();
    if handle.query_info(KMTQAITYPE_DRIVER_DESCRIPTION, &mut driver) {
        let name = utf16z(&driver.DriverDescription);
        if !name.is_empty() {
            return Some(Arc::from(String::from_utf16_lossy(name)));
        }
    }
    let mut registry = D3DKMT_ADAPTERREGISTRYINFO::default();
    if handle.query_info(KMTQAITYPE_ADAPTERREGISTRYINFO, &mut registry) {
        let name = utf16z(&registry.AdapterString);
        if !name.is_empty() {
            return Some(Arc::from(String::from_utf16_lossy(name)));
        }
    }
    None
}

fn engine_name(handle: &AdapterHandle, index: u32) -> Arc<str> {
    let mut metadata = D3DKMT_NODEMETADATA {
        NodeOrdinalAndAdapterIndex: index,
        ..Default::default()
    };
    if handle.query_info(KMTQAITYPE_NODEMETADATA, &mut metadata) {
        let name = match metadata.NodeData.EngineType {
            DXGK_ENGINE_TYPE_3D => Some("3D"),
            DXGK_ENGINE_TYPE_VIDEO_DECODE => Some("Video Decode"),
            DXGK_ENGINE_TYPE_VIDEO_ENCODE => Some("Video Encode"),
            DXGK_ENGINE_TYPE_VIDEO_PROCESSING => Some("Video Processing"),
            DXGK_ENGINE_TYPE_SCENE_ASSEMBLY => Some("Scene Assembly"),
            DXGK_ENGINE_TYPE_COPY => Some("Copy"),
            DXGK_ENGINE_TYPE_OVERLAY => Some("Overlay"),
            DXGK_ENGINE_TYPE_CRYPTO => Some("Crypto"),
            _ => None,
        };
        if let Some(name) = name {
            return Arc::from(name);
        }
        // Copy the field out of the packed SDK structure before borrowing it.
        let friendly = metadata.NodeData.FriendlyName;
        let name = utf16z(&friendly);
        if !name.is_empty() {
            return Arc::from(String::from_utf16_lossy(name));
        }
    }
    Arc::from(format!("Engine {index}"))
}

fn query_stats(
    luid: LUID,
    process: HANDLE,
    kind: D3DKMT_QUERYSTATISTICS_TYPE,
    selection: D3DKMT_QUERYSTATISTICS_0,
) -> Option<D3DKMT_QUERYSTATISTICS_RESULT> {
    let mut query = D3DKMT_QUERYSTATISTICS {
        Type: kind,
        AdapterLuid: luid,
        hProcess: process,
        Anonymous: selection,
        ..D3DKMT_QUERYSTATISTICS::default()
    };
    // SAFETY: The owned query is initialized and writable. Although the SDK
    // pointer is const, the API writes QueryResult. Use a raw mutable address
    // so the call does not mutate data behind a shared Rust reference.
    let status = unsafe { D3DKMTQueryStatistics(&raw mut query) };
    (status >= 0).then_some(query.QueryResult)
}

fn query_segment(luid: LUID, id: u32) -> Option<D3DKMT_QUERYSTATISTICS_SEGMENT_INFORMATION> {
    let selection = D3DKMT_QUERYSTATISTICS_0 {
        QuerySegment: D3DKMT_QUERYSTATISTICS_QUERY_SEGMENT { SegmentId: id },
    };
    let result = query_stats(
        luid,
        ptr::null_mut(),
        D3DKMT_QUERYSTATISTICS_SEGMENT,
        selection,
    )?;
    // SAFETY: The segment query fills the SegmentInformation member.
    Some(unsafe { result.SegmentInformation })
}

fn query_process_group(
    luid: LUID,
    process: HANDLE,
    group: D3DKMT_MEMORY_SEGMENT_GROUP,
) -> Option<u64> {
    let selection = D3DKMT_QUERYSTATISTICS_0 {
        QueryProcessSegmentGroup: group,
    };
    let result = query_stats(
        luid,
        process,
        D3DKMT_QUERYSTATISTICS_PROCESS_SEGMENT_GROUP,
        selection,
    )?;
    // SAFETY: The process segment group query fills this result member.
    Some(unsafe { result.ProcessSegmentGroupInformation.Usage })
}

fn query_running(luid: LUID, process: HANDLE, index: u32) -> Option<i64> {
    let node = D3DKMT_QUERYSTATISTICS_QUERY_NODE { NodeId: index };
    if process.is_null() {
        let selection = D3DKMT_QUERYSTATISTICS_0 { QueryNode: node };
        let result = query_stats(luid, process, D3DKMT_QUERYSTATISTICS_NODE, selection)?;
        // SAFETY: The node query fills the NodeInformation member.
        Some(unsafe { result.NodeInformation.GlobalInformation.RunningTime })
    } else {
        let selection = D3DKMT_QUERYSTATISTICS_0 {
            QueryProcessNode: node,
        };
        let result = query_stats(
            luid,
            process,
            D3DKMT_QUERYSTATISTICS_PROCESS_NODE,
            selection,
        )?;
        // SAFETY: The process node query fills the ProcessNodeInformation member.
        Some(unsafe { result.ProcessNodeInformation.RunningTime })
    }
}

fn utilization_percent(previous: Option<i64>, current: Option<i64>, elapsed: Duration) -> f32 {
    match (previous, current) {
        (Some(previous), Some(current)) if !elapsed.is_zero() => {
            let ticks = current.saturating_sub(previous).max(0);
            (100.0 * ticks as f64 * 1e-7 / elapsed.as_secs_f64()).min(100.0) as f32
        }
        _ => 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_engine_time_in_100ns_units() {
        let elapsed = Duration::from_secs(2);
        assert_eq!(
            utilization_percent(Some(100), Some(5_000_100), elapsed),
            25.0
        );
        assert_eq!(utilization_percent(Some(10), Some(9), elapsed), 0.0);
        assert_eq!(utilization_percent(None, Some(2), elapsed), 0.0);
    }

    #[test]
    fn unbounded_segment_uses_reported_memory_size() {
        let mut usage = SegmentUsage::default();
        usage.add(D3DKMT_QUERYSTATISTICS_SEGMENT_INFORMATION {
            CommitLimit: 100,
            BytesCommitted: 50,
            ..Default::default()
        });
        assert_eq!(usage.total(300), 100);
        usage.add(D3DKMT_QUERYSTATISTICS_SEGMENT_INFORMATION {
            CommitLimit: u64::MAX,
            BytesCommitted: 70,
            ..Default::default()
        });
        assert_eq!(usage.committed, 120);
        assert_eq!(usage.total(300), 300);
    }

    #[test]
    fn handles_zero_adapters() {
        let mut collector = GpuCollector {
            enumerated_at: Some(Instant::now()),
            ..Default::default()
        };
        assert!(collector.sample(Duration::ZERO).is_empty());
        collector.sample_processes(&mut [], &mut ProcessHandles::new(), Duration::ZERO);
    }

    /// Manual probe: `cargo test -p rtm-core probe_process_gpu -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn probe_process_gpu() {
        use crate::process::ProcessCollector;
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        let adapters = enumerate();
        println!("adapters: {}", adapters.len());
        let mut collector = ProcessCollector::new();
        let sample = collector.sample().expect("process sample");
        let mut handles = ProcessHandles::new();
        for process in sample
            .processes
            .iter()
            .filter(|p| matches!(&*p.name, "dwm.exe" | "chrome.exe" | "explorer.exe"))
            .take(6)
        {
            for (label, access) in [
                ("LIMITED", PROCESS_QUERY_LIMITED_INFORMATION),
                ("QUERY", PROCESS_QUERY_INFORMATION),
            ] {
                // SAFETY: Probe-only OpenProcess with a query access mask.
                let raw = unsafe { OpenProcess(access, 0, process.key.pid) };
                println!(
                    "{} pid {} {label}: open={}",
                    process.name,
                    process.key.pid,
                    !raw.is_null()
                );
                if raw.is_null() {
                    continue;
                }
                for adapter in &adapters {
                    for index in 0..adapter.engines.len() as u32 {
                        let node = D3DKMT_QUERYSTATISTICS_0 {
                            QueryProcessNode: D3DKMT_QUERYSTATISTICS_QUERY_NODE { NodeId: index },
                        };
                        let mut query = D3DKMT_QUERYSTATISTICS {
                            Type: D3DKMT_QUERYSTATISTICS_PROCESS_NODE,
                            AdapterLuid: adapter.luid,
                            hProcess: raw,
                            Anonymous: node,
                            ..D3DKMT_QUERYSTATISTICS::default()
                        };
                        // SAFETY: Probe-only call with an initialized query.
                        let status = unsafe { D3DKMTQueryStatistics(&raw mut query) };
                        // SAFETY: Read of the member filled on success.
                        let running =
                            unsafe { query.QueryResult.ProcessNodeInformation.RunningTime };
                        println!("  node {index} status {status:#x} running {running}");
                    }
                    let group =
                        query_process_group(adapter.luid, raw, D3DKMT_MEMORY_SEGMENT_GROUP_LOCAL);
                    println!("  local group {group:?}");
                }
                // SAFETY: Closes the handle opened above.
                unsafe { windows_sys::Win32::Foundation::CloseHandle(raw) };
            }
            println!("  handles.get -> {}", handles.get(process.key).is_some());
        }
    }

    /// Manual cost probe: `cargo test --release -p rtm-core probe_gpu_cost -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn probe_gpu_cost() {
        use crate::process::ProcessCollector;
        let mut collector = ProcessCollector::new();
        let mut gpu = GpuCollector::default();
        let mut handles = ProcessHandles::new();
        for round in 0..6 {
            let mut processes = collector.sample().expect("process sample").processes;
            let start = Instant::now();
            gpu.sample_processes(&mut processes, &mut handles, Duration::from_secs(1));
            let took = start.elapsed();
            let with_gpu = processes.iter().filter(|p| p.gpu.is_some()).count();
            let busy = processes
                .iter()
                .filter(|p| p.gpu.is_some_and(|g| g.utilization_percent > 0.0))
                .count();
            println!(
                "round {round}: {} processes, {with_gpu} with gpu data, {busy} busy, {took:?}",
                processes.len()
            );
            thread::sleep(Duration::from_secs(1));
        }
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn statistics_matches_sdk_size() {
        assert_eq!(size_of::<D3DKMT_QUERYSTATISTICS>(), 0x328);
    }
}
