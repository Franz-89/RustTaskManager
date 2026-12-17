//! Process snapshots and identity-checked handles.

use std::{
    collections::HashMap,
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    sync::Arc,
    time::{Duration, Instant},
};

use windows_sys::Win32::{
    Foundation::{FILETIME, HANDLE},
    System::Threading::{
        ALL_PROCESSOR_GROUPS, GetActiveProcessorCount, GetProcessTimes, OpenProcess,
        PROCESS_QUERY_LIMITED_INFORMATION,
    },
};

use crate::{
    model::{IoCounters, IoRates, ProcessKey, ProcessStats},
    nt::{
        AlignedBuffer, SYSTEM_PROCESS_INFORMATION, SystemProcessInformation,
        SystemThreadInformation, query_system_information,
    },
};

/// One process snapshot, relative to the preceding successful snapshot.
pub struct ProcessSample {
    /// Processes sorted by PID.
    pub processes: Vec<ProcessStats>,
    /// Process instances first seen in this sample.
    pub started: Vec<ProcessKey>,
    /// Process instances last seen in the preceding sample.
    pub exited: Vec<ProcessKey>,
    /// Time since the preceding successful sample, or zero on the first sample.
    pub elapsed: Duration,
    /// Number of processes present in this sample.
    pub process_count: u32,
    /// Total number of threads across the sampled processes.
    pub thread_count: u32,
    /// Total number of handles across the sampled processes.
    pub handle_count: u32,
}

#[derive(Clone, Copy)]
struct Counters {
    cpu_ticks: u64,
    io: IoCounters,
}

struct Previous {
    counters: Counters,
    name: Arc<str>,
}

/// Collects all processes from one native snapshot in steady state.
pub struct ProcessCollector {
    buffer: AlignedBuffer,
    previous: HashMap<ProcessKey, Previous>,
    next: HashMap<ProcessKey, Previous>,
    last_sample: Option<Instant>,
}

impl ProcessCollector {
    /// Creates a collector with no process history.
    pub fn new() -> Self {
        Self {
            buffer: AlignedBuffer::with_capacity(1024 * 1024),
            previous: HashMap::new(),
            next: HashMap::new(),
            last_sample: None,
        }
    }

    /// Collects processes, measuring usage and lifetime changes since the last success.
    pub fn sample(&mut self) -> io::Result<ProcessSample> {
        let now = Instant::now();
        query_system_information(SYSTEM_PROCESS_INFORMATION, &mut self.buffer)?;
        let elapsed = self.last_sample.map_or(Duration::ZERO, |last| now - last);
        // SAFETY: ALL_PROCESSOR_GROUPS is a valid selector and there are no pointers.
        let logical_processors = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) };

        self.next.clear();
        let mut sample = ProcessSample {
            processes: Vec::with_capacity(self.previous.len()),
            started: Vec::new(),
            exited: Vec::new(),
            elapsed,
            process_count: 0,
            thread_count: 0,
            handle_count: 0,
        };
        parse_processes(self.buffer.as_bytes(), |header, image_name, suspended| {
            let pid = header.unique_process_id as u32;
            let key = ProcessKey {
                pid,
                // These two kernel processes have fixed identities in the model.
                create_time: if matches!(pid, 0 | 4) {
                    0
                } else {
                    header.create_time as u64
                },
            };
            let parent_pid = header.inherited_from_unique_process_id as u32;
            let previous = self.previous.get(&key);
            let name = previous.map_or_else(
                || process_name(key.pid, image_name),
                |entry| Arc::clone(&entry.name),
            );
            let counters = Counters {
                cpu_ticks: (header.kernel_time.max(0) as u64) + (header.user_time.max(0) as u64),
                io: IoCounters {
                    read_bytes: header.read_transfer_count as u64,
                    write_bytes: header.write_transfer_count as u64,
                    other_bytes: header.other_transfer_count as u64,
                    read_ops: header.read_operation_count as u64,
                    write_ops: header.write_operation_count as u64,
                    other_ops: header.other_operation_count as u64,
                },
            };
            let (cpu_percent, io_rates) = compute_rates(
                previous.map(|entry| entry.counters),
                counters,
                elapsed,
                logical_processors,
            );
            self.next.insert(
                key,
                Previous {
                    counters,
                    name: Arc::clone(&name),
                },
            );
            sample.thread_count = sample.thread_count.saturating_add(header.number_of_threads);
            sample.handle_count = sample.handle_count.saturating_add(header.handle_count);
            sample.processes.push(ProcessStats {
                key,
                parent_pid,
                session_id: header.session_id,
                name,
                cpu_time: Duration::from_nanos(counters.cpu_ticks.saturating_mul(100)),
                cpu_percent,
                private_bytes: header.private_page_count as u64,
                working_set: header.working_set_size as u64,
                peak_working_set: header.peak_working_set_size as u64,
                handle_count: header.handle_count,
                thread_count: header.number_of_threads,
                suspended,
                io_total: counters.io,
                io_rates,
                gpu: None,
                window: None,
                details: None,
                app_root: key,
            });
        })?;
        (sample.started, sample.exited) = process_changes(&self.previous, &self.next);
        sample.processes.sort_unstable_by_key(|process| process.key);
        sample.process_count = sample.processes.len() as u32;
        std::mem::swap(&mut self.previous, &mut self.next);
        self.last_sample = Some(now);
        Ok(sample)
    }
}

impl Default for ProcessCollector {
    fn default() -> Self {
        Self::new()
    }
}

fn parse_processes(
    bytes: &[u8],
    mut visit: impl FnMut(SystemProcessInformation, &[u8], bool),
) -> io::Result<()> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid native process snapshot",
        )
    };
    let base = bytes.as_ptr().addr();
    let header_size = size_of::<SystemProcessInformation>();
    let mut offset = 0;
    loop {
        let record = bytes.get(offset..).ok_or_else(invalid)?;
        if record.len() < header_size {
            return Err(invalid());
        }
        // SAFETY: The full fixed header is within record. All fields accept every bit
        // pattern, and read_unaligned supports a byte slice with arbitrary alignment.
        let header = unsafe {
            record
                .as_ptr()
                .cast::<SystemProcessInformation>()
                .read_unaligned()
        };
        let next = header.next_entry_offset as usize;
        let entry_len = if next == 0 { record.len() } else { next };
        if entry_len < header_size
            || (next != 0 && record.len().saturating_sub(next) < header_size)
            || u32::try_from(header.unique_process_id).is_err()
            || u32::try_from(header.inherited_from_unique_process_id).is_err()
        {
            return Err(invalid());
        }
        let thread_size = size_of::<SystemThreadInformation>();
        let thread_end = (header.number_of_threads as usize)
            .checked_mul(thread_size)
            .and_then(|len| header_size.checked_add(len))
            .filter(|&end| end <= entry_len)
            .ok_or_else(invalid)?;
        let threads = &record[header_size..thread_end];
        let suspended = !threads.is_empty()
            && threads.chunks_exact(thread_size).all(|bytes| {
                // SAFETY: Each chunk contains a full thread record and all fields accept
                // arbitrary bit patterns. The record may be unaligned.
                let thread = unsafe {
                    bytes
                        .as_ptr()
                        .cast::<SystemThreadInformation>()
                        .read_unaligned()
                };
                const WAITING: u32 = 5;
                const SUSPENDED: u32 = 5;
                thread.thread_state == WAITING && thread.wait_reason == SUSPENDED
            });
        let length = usize::from(header.image_name.length);
        let name = if length == 0 {
            &[]
        } else {
            let start = header
                .image_name
                .buffer
                .checked_sub(base)
                .and_then(|index| index.checked_sub(offset))
                .filter(|&index| index >= thread_end)
                .ok_or_else(invalid)?;
            let end = start.checked_add(length).ok_or_else(invalid)?;
            if !length.is_multiple_of(2)
                || header.image_name.length > header.image_name.maximum_length
                || end > entry_len
            {
                return Err(invalid());
            }
            record.get(start..end).ok_or_else(invalid)?
        };
        visit(header, name, suspended);
        if next == 0 {
            return Ok(());
        }
        offset += next;
    }
}

fn process_name(pid: u32, name: &[u8]) -> Arc<str> {
    match (pid, name.is_empty()) {
        (0, _) => Arc::from("System Idle Process"),
        (4, true) => Arc::from("System"),
        _ => {
            let units = name
                .as_chunks::<2>()
                .0
                .iter()
                .copied()
                .map(u16::from_le_bytes);
            let text: String = char::decode_utf16(units)
                .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
                .collect();
            Arc::from(text)
        }
    }
}

fn compute_rates(
    previous: Option<Counters>,
    current: Counters,
    elapsed: Duration,
    logical_processors: u32,
) -> (f32, IoRates) {
    let Some(previous) = previous.filter(|_| !elapsed.is_zero()) else {
        return (0.0, IoRates::default());
    };
    let seconds = elapsed.as_secs_f64();
    let cpu_seconds = current.cpu_ticks.saturating_sub(previous.cpu_ticks) as f64 * 1e-7;
    let cpu_percent =
        (100.0 * cpu_seconds / (seconds * f64::from(logical_processors.max(1)))).min(100.0) as f32;
    (
        cpu_percent,
        IoRates {
            read_bytes_per_sec: current.io.read_bytes.saturating_sub(previous.io.read_bytes) as f64
                / seconds,
            write_bytes_per_sec: current
                .io
                .write_bytes
                .saturating_sub(previous.io.write_bytes) as f64
                / seconds,
            other_bytes_per_sec: current
                .io
                .other_bytes
                .saturating_sub(previous.io.other_bytes) as f64
                / seconds,
        },
    )
}

fn process_changes(
    previous: &HashMap<ProcessKey, Previous>,
    current: &HashMap<ProcessKey, Previous>,
) -> (Vec<ProcessKey>, Vec<ProcessKey>) {
    let mut started: Vec<_> = current
        .keys()
        .filter(|key| !previous.contains_key(key))
        .copied()
        .collect();
    let mut exited: Vec<_> = previous
        .keys()
        .filter(|key| !current.contains_key(key))
        .copied()
        .collect();
    started.sort_unstable();
    exited.sort_unstable();
    (started, exited)
}

/// Owns lazily opened, identity-checked query handles.
#[derive(Default)]
pub struct ProcessHandles {
    handles: HashMap<ProcessKey, OwnedHandle>,
}

impl ProcessHandles {
    /// Creates an empty process handle cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Borrows a query handle for this process instance until removal or cache drop.
    pub fn get(&mut self, key: ProcessKey) -> Option<HANDLE> {
        use std::collections::hash_map::Entry;
        match self.handles.entry(key) {
            Entry::Occupied(entry) => Some(entry.get().as_raw_handle()),
            Entry::Vacant(entry) => {
                // SAFETY: OpenProcess accepts a PID and the requested access is query-only.
                let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, key.pid) };
                if raw.is_null() {
                    return None;
                }
                // SAFETY: A successful OpenProcess transfers ownership of a valid handle.
                let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
                let (mut created, mut exited, mut kernel, mut user) = (
                    FILETIME::default(),
                    FILETIME::default(),
                    FILETIME::default(),
                    FILETIME::default(),
                );
                // SAFETY: The handle is live and each output points to a separate FILETIME.
                let ok = unsafe {
                    GetProcessTimes(raw, &mut created, &mut exited, &mut kernel, &mut user)
                };
                let created =
                    (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
                if ok == 0 || created != key.create_time {
                    return None;
                }
                Some(entry.insert(handle).as_raw_handle())
            }
        }
    }

    /// Keeps only the handles whose keys satisfy the predicate, closing the rest.
    pub fn retain(&mut self, alive: impl Fn(&ProcessKey) -> bool) {
        self.handles.retain(|key, _| alive(key));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nt::UnicodeString;
    use std::mem::offset_of;

    #[test]
    fn walks_two_records_and_decodes_the_inline_name() {
        let header = size_of::<SystemProcessInformation>();
        let mut bytes = vec![0_u8; 2 * header + 4];
        bytes[..4].copy_from_slice(&(header as u32).to_le_bytes());
        let pid = header + offset_of!(SystemProcessInformation, unique_process_id);
        bytes[pid..pid + size_of::<usize>()].copy_from_slice(&12_usize.to_le_bytes());
        let name = header + offset_of!(SystemProcessInformation, image_name);
        bytes[name..name + 4].copy_from_slice(&[4, 0, 4, 0]);
        let pointer = name + offset_of!(UnicodeString, buffer);
        let address = bytes.as_ptr().addr() + 2 * header;
        bytes[pointer..pointer + size_of::<usize>()].copy_from_slice(&address.to_le_bytes());
        bytes[2 * header..].copy_from_slice(&[b'a', 0, b'b', 0]);

        let mut entries = Vec::new();
        parse_processes(&bytes, |entry, name, _| {
            entries.push(process_name(entry.unique_process_id as u32, name));
        })
        .unwrap();
        assert_eq!(entries, [Arc::from("System Idle Process"), Arc::from("ab")]);

        bytes[pointer..pointer + size_of::<usize>()].copy_from_slice(&usize::MAX.to_le_bytes());
        assert!(parse_processes(&bytes, |_, _, _| {}).is_err());
    }

    #[test]
    fn rejects_short_headers_and_invalid_next_offsets() {
        let header = size_of::<SystemProcessInformation>();
        let mut bytes = vec![0; header];
        assert!(parse_processes(&bytes[..header - 1], |_, _, _| {}).is_err());
        for offset in [1, header as u32, u32::MAX] {
            bytes[..4].copy_from_slice(&offset.to_le_bytes());
            assert!(parse_processes(&bytes, |_, _, _| {}).is_err());
        }
    }

    #[test]
    fn suspended_requires_every_thread_to_wait_for_resume() {
        let header = size_of::<SystemProcessInformation>();
        let thread = size_of::<SystemThreadInformation>();
        let mut bytes = vec![0; header + 2 * thread];
        let count = offset_of!(SystemProcessInformation, number_of_threads);
        parse_processes(&bytes, |_, _, suspended| assert!(!suspended)).unwrap();
        bytes[count..count + 4].copy_from_slice(&2_u32.to_le_bytes());
        for start in [header, header + thread] {
            for field in [
                offset_of!(SystemThreadInformation, thread_state),
                offset_of!(SystemThreadInformation, wait_reason),
            ] {
                bytes[start + field..start + field + 4].copy_from_slice(&5_u32.to_le_bytes());
            }
        }
        parse_processes(&bytes, |_, _, suspended| assert!(suspended)).unwrap();
        bytes[header + thread + offset_of!(SystemThreadInformation, wait_reason)] = 6;
        parse_processes(&bytes, |_, _, suspended| assert!(!suspended)).unwrap();
        assert!(parse_processes(&bytes[..bytes.len() - 1], |_, _, _| {}).is_err());
    }

    #[test]
    fn computes_rates_and_treats_reused_pid_as_a_new_instance() {
        let old_key = ProcessKey {
            pid: 7,
            create_time: 1,
        };
        let new_key = ProcessKey {
            pid: 7,
            create_time: 2,
        };
        let prior = Counters {
            cpu_ticks: 2_000_000,
            io: IoCounters {
                read_bytes: 100,
                write_bytes: 400,
                ..IoCounters::default()
            },
        };
        let current = Counters {
            cpu_ticks: 12_000_000,
            io: IoCounters {
                read_bytes: 500,
                write_bytes: 200,
                ..IoCounters::default()
            },
        };
        let elapsed = Duration::from_secs(2);
        let (cpu, io) = compute_rates(Some(prior), current, elapsed, 2);
        assert_eq!(cpu, 25.0);
        assert_eq!(io.read_bytes_per_sec, 200.0);
        assert_eq!(io.write_bytes_per_sec, 0.0);
        assert_eq!(
            compute_rates(Some(prior), current, Duration::from_millis(1), 2).0,
            100.0
        );
        assert_eq!(
            compute_rates(Some(prior), current, Duration::ZERO, 2),
            (0.0, IoRates::default())
        );

        let previous = HashMap::from([(
            old_key,
            Previous {
                counters: prior,
                name: Arc::from("old"),
            },
        )]);
        let next = HashMap::from([(
            new_key,
            Previous {
                counters: current,
                name: Arc::from("new"),
            },
        )]);
        assert_eq!(
            process_changes(&previous, &next),
            (vec![new_key], vec![old_key])
        );
        assert_eq!(
            compute_rates(
                previous.get(&new_key).map(|entry| entry.counters),
                current,
                elapsed,
                2
            ),
            (0.0, IoRates::default())
        );
    }

    #[test]
    fn samples_processes_and_checks_handle_creation_time() {
        let mut collector = ProcessCollector::new();
        let first = collector.sample().unwrap();
        let second = collector.sample().unwrap();
        for process in second
            .processes
            .iter()
            .filter(|process| matches!(process.key.pid, 0 | 4))
        {
            assert_eq!(process.key.create_time, 0);
        }
        let pid = std::process::id();
        let before = first
            .processes
            .iter()
            .find(|process| process.key.pid == pid)
            .unwrap();
        let after = second
            .processes
            .iter()
            .find(|process| process.key == before.key)
            .unwrap();
        assert!(Arc::ptr_eq(&before.name, &after.name));
        assert!(
            second
                .processes
                .windows(2)
                .all(|pair| pair[0].key.pid < pair[1].key.pid)
        );

        let mut handles = ProcessHandles::new();
        assert!(handles.get(after.key).is_some());
        assert!(
            handles
                .get(ProcessKey {
                    create_time: after.key.create_time + 1,
                    ..after.key
                })
                .is_none()
        );
        handles.retain(|_| false);
        assert!(handles.handles.is_empty());
    }
}
