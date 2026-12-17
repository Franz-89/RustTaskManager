//! Native system-information queries and the layouts used by the collectors.

use std::{io, slice};

use windows_sys::{
    Wdk::System::SystemInformation::{
        NtQuerySystemInformation, SystemProcessInformation as PROCESS_CLASS,
        SystemProcessorPerformanceInformation as PROCESSOR_PERFORMANCE_CLASS,
    },
    Win32::Foundation::{
        RtlNtStatusToDosError, STATUS_BUFFER_TOO_SMALL, STATUS_INFO_LENGTH_MISMATCH,
    },
};

#[link(name = "ntdll")]
unsafe extern "system" {
    pub(crate) fn NtSuspendProcess(process: windows_sys::Win32::Foundation::HANDLE) -> i32;
    pub(crate) fn NtResumeProcess(process: windows_sys::Win32::Foundation::HANDLE) -> i32;
}

/// Process and thread snapshot query class.
pub const SYSTEM_PROCESS_INFORMATION: i32 = PROCESS_CLASS;

/// Per-processor performance counters query class.
pub const SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION: i32 = PROCESSOR_PERFORMANCE_CLASS;

/// System-wide performance counters (phnt SYSTEM_INFORMATION_CLASS).
pub const SYSTEM_PERFORMANCE_INFORMATION: i32 = 2;

/// Paging file usage, one entry per paging file (phnt SYSTEM_INFORMATION_CLASS).
pub const SYSTEM_PAGE_FILE_INFORMATION: i32 = 18;

/// Memory page lists by state and priority (phnt SYSTEM_INFORMATION_CLASS).
pub const SYSTEM_MEMORY_LIST_INFORMATION: i32 = 80;

/// Read process power throttling state (phnt PROCESSINFOCLASS).
pub(crate) const PROCESS_POWER_THROTTLING_STATE_CLASS: i32 = 77;

// Layout source: Windows SDK ntdef.h. Buffer is an address into the caller's
// allocation, represented as an integer so reading a malformed header is safe.
#[derive(Clone, Copy)]
#[repr(C)]
pub(crate) struct UnicodeString {
    pub length: u16,
    pub maximum_length: u16,
    pub buffer: usize,
}

// Layout source: phnt ntexapi.h, SYSTEM_PROCESS_INFORMATION (fixed header).
#[derive(Clone, Copy)]
#[repr(C)]
pub(crate) struct SystemProcessInformation {
    pub next_entry_offset: u32,
    pub number_of_threads: u32,
    pub working_set_private_size: i64,
    pub hard_fault_count: u32,
    pub number_of_threads_high_watermark: u32,
    pub cycle_time: u64,
    pub create_time: i64,
    pub user_time: i64,
    pub kernel_time: i64,
    pub image_name: UnicodeString,
    pub base_priority: i32,
    pub unique_process_id: usize,
    pub inherited_from_unique_process_id: usize,
    pub handle_count: u32,
    pub session_id: u32,
    pub unique_process_key: usize,
    pub peak_virtual_size: usize,
    pub virtual_size: usize,
    pub page_fault_count: u32,
    pub peak_working_set_size: usize,
    pub working_set_size: usize,
    pub quota_peak_paged_pool_usage: usize,
    pub quota_paged_pool_usage: usize,
    pub quota_peak_non_paged_pool_usage: usize,
    pub quota_non_paged_pool_usage: usize,
    pub pagefile_usage: usize,
    pub peak_pagefile_usage: usize,
    pub private_page_count: usize,
    pub read_operation_count: i64,
    pub write_operation_count: i64,
    pub other_operation_count: i64,
    pub read_transfer_count: i64,
    pub write_transfer_count: i64,
    pub other_transfer_count: i64,
}

// Layout source: phnt ntexapi.h, SYSTEM_THREAD_INFORMATION.
#[derive(Clone, Copy)]
#[repr(C)]
pub(crate) struct SystemThreadInformation {
    pub kernel_time: i64,
    pub user_time: i64,
    pub create_time: i64,
    pub wait_time: u32,
    pub start_address: usize,
    pub unique_process: usize,
    pub unique_thread: usize,
    pub priority: i32,
    pub base_priority: i32,
    pub context_switches: u32,
    pub thread_state: u32,
    pub wait_reason: u32,
}

// Layout source: phnt ntexapi.h, SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION.
#[derive(Clone, Copy)]
#[repr(C)]
pub(crate) struct SystemProcessorPerformanceInformation {
    pub idle_time: i64,
    pub kernel_time: i64,
    pub user_time: i64,
    pub dpc_time: i64,
    pub interrupt_time: i64,
    pub interrupt_count: u32,
}

// Layout source: phnt ntexapi.h, SYSTEM_PERFORMANCE_INFORMATION, up to
// NonPagedPoolPages. Later fields vary by Windows version and are ignored.
#[derive(Clone, Copy)]
#[repr(C)]
pub(crate) struct SystemPerformanceInformation {
    pub idle_process_time: i64,
    pub io_read_transfer_count: i64,
    pub io_write_transfer_count: i64,
    pub io_other_transfer_count: i64,
    pub io_read_operation_count: u32,
    pub io_write_operation_count: u32,
    pub io_other_operation_count: u32,
    pub available_pages: u32,
    pub committed_pages: u32,
    pub commit_limit: u32,
    pub peak_commitment: u32,
    pub page_fault_count: u32,
    pub copy_on_write_count: u32,
    pub transition_count: u32,
    pub cache_transition_count: u32,
    pub demand_zero_count: u32,
    pub page_read_count: u32,
    pub page_read_io_count: u32,
    pub cache_read_count: u32,
    pub cache_io_count: u32,
    pub dirty_pages_write_count: u32,
    pub dirty_write_io_count: u32,
    pub mapped_pages_write_count: u32,
    pub mapped_write_io_count: u32,
    pub paged_pool_pages: u32,
    pub non_paged_pool_pages: u32,
}

// Layout source: phnt ntexapi.h, SYSTEM_PAGEFILE_INFORMATION. Sizes are in pages.
// The file name is a UNICODE_STRING pointing into the same buffer; it is not read.
#[derive(Clone, Copy)]
#[repr(C)]
pub(crate) struct SystemPagefileInformation {
    pub next_entry_offset: u32,
    pub total_size: u32,
    pub total_in_use: u32,
    pub peak_usage: u32,
    pub page_file_name: UnicodeString,
}

// Layout source: phnt ntexapi.h, SYSTEM_MEMORY_LIST_INFORMATION.
#[derive(Clone, Copy)]
#[repr(C)]
pub(crate) struct SystemMemoryListInformation {
    pub zero_page_count: usize,
    pub free_page_count: usize,
    pub modified_page_count: usize,
    pub modified_no_write_page_count: usize,
    pub bad_page_count: usize,
    pub page_count_by_priority: [usize; 8],
    pub repurposed_pages_by_priority: [usize; 8],
    pub modified_page_count_page_file: usize,
}

/// Reusable eight-byte aligned storage for native system-information queries.
#[derive(Default)]
pub struct AlignedBuffer {
    words: Vec<u64>,
    used: usize,
}

impl AlignedBuffer {
    pub(crate) fn with_capacity(bytes: usize) -> Self {
        Self {
            words: vec![0; bytes.div_ceil(size_of::<u64>())],
            used: 0,
        }
    }

    /// Bytes returned by the last successful query, valid until the next query.
    pub fn as_bytes(&self) -> &[u8] {
        // SAFETY: The storage is initialized and used never exceeds its byte length.
        unsafe { slice::from_raw_parts(self.words.as_ptr().cast(), self.used) }
    }
}

/// Query a system information class, growing the buffer when Windows needs more space.
pub fn query_system_information(class: i32, buf: &mut AlignedBuffer) -> io::Result<usize> {
    const MAX_WORDS: usize = u32::MAX as usize / size_of::<u64>();
    buf.used = 0;
    let output_only = matches!(
        class,
        SYSTEM_PROCESS_INFORMATION
            | SYSTEM_PERFORMANCE_INFORMATION
            | SYSTEM_PAGE_FILE_INFORMATION
            | SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION
            | SYSTEM_MEMORY_LIST_INFORMATION
    );
    loop {
        // Other classes may read the buffer as input. Keep any data from an
        // earlier query, including embedded pointers, out of such requests.
        if !output_only {
            buf.words.fill(0);
        }
        let capacity = buf.words.len() * size_of::<u64>();
        let mut returned = 0;
        let output = if capacity == 0 {
            std::ptr::null_mut()
        } else {
            buf.words.as_mut_ptr().cast()
        };
        // SAFETY: The output pointer is null for a sizing query or aligned and
        // writable for capacity bytes. Potential input fields are zeroed above.
        let status =
            unsafe { NtQuerySystemInformation(class, output, capacity as u32, &mut returned) };
        let returned = returned as usize;
        if status >= 0 {
            if returned > capacity {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid query length",
                ));
            }
            buf.used = returned;
            return Ok(returned);
        }
        if !matches!(
            status,
            STATUS_INFO_LENGTH_MISMATCH | STATUS_BUFFER_TOO_SMALL
        ) {
            // SAFETY: The conversion accepts any NTSTATUS value.
            let code = unsafe { RtlNtStatusToDosError(status) };
            return Err(io::Error::from_raw_os_error(code as i32));
        }
        let target = capacity
            .saturating_add((capacity / 2).max(4096))
            .max(returned.saturating_add((returned / 4).max(4096)))
            .div_ceil(size_of::<u64>())
            .min(MAX_WORDS);
        if target <= buf.words.len() || returned > MAX_WORDS * size_of::<u64>() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "query too large",
            ));
        }
        buf.words
            .try_reserve_exact(target - buf.words.len())
            .map_err(io::Error::other)?;
        buf.words.resize(target, 0);
    }
}

#[cfg(all(test, target_pointer_width = "64"))]
mod tests {
    use super::*;
    use std::mem::offset_of;

    #[test]
    fn x64_native_layouts() {
        assert_eq!(size_of::<SystemThreadInformation>(), 0x50);
        assert_eq!(offset_of!(SystemThreadInformation, start_address), 0x20);
        assert_eq!(offset_of!(SystemThreadInformation, unique_thread), 0x30);
        assert_eq!(offset_of!(SystemThreadInformation, thread_state), 0x44);
        assert_eq!(offset_of!(SystemThreadInformation, wait_reason), 0x48);
        assert_eq!(size_of::<SystemProcessInformation>(), 0x100);
        assert_eq!(offset_of!(SystemProcessInformation, cycle_time), 0x18);
        assert_eq!(offset_of!(SystemProcessInformation, image_name), 0x38);
        assert_eq!(
            offset_of!(SystemProcessInformation, unique_process_id),
            0x50
        );
        assert_eq!(offset_of!(SystemProcessInformation, working_set_size), 0x90);
        assert_eq!(
            offset_of!(SystemProcessInformation, private_page_count),
            0xc8
        );
        assert_eq!(
            offset_of!(SystemProcessInformation, other_transfer_count),
            0xf8
        );
        assert_eq!(size_of::<SystemProcessorPerformanceInformation>(), 48);
        assert_eq!(size_of::<SystemMemoryListInformation>(), 176);
        assert_eq!(size_of::<SystemPagefileInformation>(), 32);
        assert_eq!(offset_of!(SystemPagefileInformation, total_in_use), 8);
        assert_eq!(offset_of!(SystemPagefileInformation, peak_usage), 12);
        assert_eq!(
            offset_of!(SystemPerformanceInformation, committed_pages),
            0x30
        );
        assert_eq!(
            offset_of!(SystemPerformanceInformation, paged_pool_pages),
            0x70
        );
        assert_eq!(
            offset_of!(SystemPerformanceInformation, page_read_count),
            0x50
        );
        assert_eq!(
            offset_of!(SystemPerformanceInformation, page_read_io_count),
            0x54
        );
        assert_eq!(size_of::<SystemPerformanceInformation>(), 0x78);
    }

    #[test]
    fn query_grows_initially_empty_aligned_storage() {
        let mut buffer = AlignedBuffer::default();
        let len = query_system_information(SYSTEM_PROCESS_INFORMATION, &mut buffer).unwrap();
        let bytes = buffer.as_bytes();
        assert_eq!(len, bytes.len());
        assert!(len >= size_of::<SystemProcessInformation>());
        assert!(bytes.as_ptr().addr().is_multiple_of(8));
    }
}
