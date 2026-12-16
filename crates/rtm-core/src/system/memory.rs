use windows_sys::Win32::System::{
    ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION},
    SystemInformation::{GetSystemInfo, GlobalMemoryStatusEx, MEMORYSTATUSEX, SYSTEM_INFO},
};

use crate::{
    model::{MemoryStats, ProcessStats},
    nt::{
        AlignedBuffer, SYSTEM_MEMORY_LIST_INFORMATION, SYSTEM_PERFORMANCE_INFORMATION,
        SystemMemoryListInformation, SystemPerformanceInformation, query_system_information,
    },
};

pub(super) struct MemoryCollector {
    buffer: AlignedBuffer,
    performance: AlignedBuffer,
    page_size: u64,
}

impl MemoryCollector {
    pub(super) fn new() -> Self {
        let mut info = SYSTEM_INFO::default();
        // SAFETY: info points to writable storage for a SYSTEM_INFO.
        unsafe { GetSystemInfo(&mut info) };
        Self {
            buffer: AlignedBuffer::with_capacity(size_of::<SystemMemoryListInformation>()),
            performance: AlignedBuffer::with_capacity(1024),
            page_size: info.dwPageSize.into(),
        }
    }

    /// Reads commit and pool sizes with one native call. GetPerformanceInfo
    /// reports the same values but also walks every process for its counts.
    fn sample_performance(&mut self, stats: &mut MemoryStats) -> bool {
        let Ok(len) =
            query_system_information(SYSTEM_PERFORMANCE_INFORMATION, &mut self.performance)
        else {
            return false;
        };
        if len < size_of::<SystemPerformanceInformation>() {
            return false;
        }
        // SAFETY: The buffer is initialized for len bytes, which covers the structure,
        // and every field is an integer. read_unaligned imposes no alignment demand.
        let info = unsafe {
            self.performance
                .as_bytes()
                .as_ptr()
                .cast::<SystemPerformanceInformation>()
                .read_unaligned()
        };
        let bytes = |pages: u32| u64::from(pages).saturating_mul(self.page_size);
        stats.commit_total = bytes(info.committed_pages);
        stats.commit_limit = bytes(info.commit_limit);
        stats.paged_pool = bytes(info.paged_pool_pages);
        stats.nonpaged_pool = bytes(info.non_paged_pool_pages);
        true
    }

    pub(super) fn sample(&mut self) -> MemoryStats {
        let mut stats = MemoryStats::default();
        let mut physical = MEMORYSTATUSEX {
            dwLength: size_of::<MEMORYSTATUSEX>() as u32,
            ..MEMORYSTATUSEX::default()
        };
        // SAFETY: The writable structure includes the required size field.
        if unsafe { GlobalMemoryStatusEx(&mut physical) } != 0 {
            stats.physical_total = physical.ullTotalPhys;
            stats.physical_available = physical.ullAvailPhys;
        }
        if !self.sample_performance(&mut stats) {
            sample_performance_fallback(&mut stats);
        }
        if query_system_information(SYSTEM_MEMORY_LIST_INFORMATION, &mut self.buffer)
            .is_ok_and(|len| len >= size_of::<SystemMemoryListInformation>())
        {
            // SAFETY: The returned region contains an aligned structure of integers.
            let lists = unsafe {
                self.buffer
                    .as_bytes()
                    .as_ptr()
                    .cast::<SystemMemoryListInformation>()
                    .read()
            };
            let standby = lists
                .page_count_by_priority
                .into_iter()
                .fold(0_u64, |sum, pages| sum.saturating_add(pages as u64));
            stats.standby = Some(standby.saturating_mul(self.page_size));
            stats.modified =
                Some((lists.modified_page_count as u64).saturating_mul(self.page_size));
        }
        stats
    }
}

fn sample_performance_fallback(stats: &mut MemoryStats) {
    let mut performance = PERFORMANCE_INFORMATION::default();
    // SAFETY: The output structure is writable for the supplied byte length.
    if unsafe {
        GetPerformanceInfo(
            &mut performance,
            size_of::<PERFORMANCE_INFORMATION>() as u32,
        )
    } != 0
    {
        let bytes = |pages: usize| (pages as u64).saturating_mul(performance.PageSize as u64);
        stats.commit_total = bytes(performance.CommitTotal);
        stats.commit_limit = bytes(performance.CommitLimit);
        stats.paged_pool = bytes(performance.KernelPaged);
        stats.nonpaged_pool = bytes(performance.KernelNonpaged);
    }
}

/// Returns the working set of the Memory Compression process, if present.
pub fn compressed_bytes(processes: &[ProcessStats]) -> Option<u64> {
    processes
        .iter()
        .find(|process| process.name.as_ref() == "Memory Compression")
        .map(|process| process.working_set)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_performance_matches_get_performance_info() {
        let mut collector = MemoryCollector::new();
        let mut native = MemoryStats::default();
        assert!(collector.sample_performance(&mut native));
        let mut api = MemoryStats::default();
        sample_performance_fallback(&mut api);
        assert!(native.commit_limit > 0 && native.paged_pool > 0);
        assert_eq!(native.commit_limit, api.commit_limit);
        let close = |a: u64, b: u64| a.abs_diff(b) <= 64 * 1024 * 1024;
        assert!(close(native.commit_total, api.commit_total));
        assert!(close(native.paged_pool, api.paged_pool));
        assert!(close(native.nonpaged_pool, api.nonpaged_pool));
    }
}
