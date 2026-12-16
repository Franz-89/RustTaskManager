use std::{
    fmt::Write,
    io,
    mem::offset_of,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr,
    sync::Arc,
    time::{Duration, Instant},
};

use windows_sys::Win32::{
    Foundation::{ERROR_MORE_DATA, INVALID_HANDLE_VALUE},
    Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, GetLogicalDrives,
        IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, OPEN_EXISTING,
    },
    System::{
        IO::DeviceIoControl,
        Ioctl::{DISK_EXTENT, DISK_PERFORMANCE, IOCTL_DISK_PERFORMANCE, VOLUME_DISK_EXTENTS},
    },
};

use crate::model::DiskStats;

use super::bytes_per_second;

const DISK_COUNT: usize = 32;

struct Disk {
    handle: OwnedHandle,
    name: Arc<str>,
    previous: Option<DISK_PERFORMANCE>,
}

#[derive(Default)]
pub(super) struct DiskCollector {
    disks: Vec<Disk>,
    enumerated_at: Option<Instant>,
}

impl DiskCollector {
    pub(super) fn sample(&mut self, elapsed: Duration) -> Box<[DiskStats]> {
        let now = Instant::now();
        if self
            .enumerated_at
            .is_none_or(|last| now - last >= Duration::from_secs(30))
        {
            self.disks = enumerate();
            self.enumerated_at = Some(now);
        }
        let seconds = elapsed.as_secs_f64();
        self.disks
            .iter_mut()
            .filter_map(|disk| {
                let current = query_performance(&disk.handle);
                let previous = std::mem::replace(&mut disk.previous, current);
                let current = current?;
                let (read, write, active) = previous.map_or((0.0, 0.0, 0.0), |previous| {
                    (
                        bytes_per_second(
                            previous.BytesRead as u64,
                            current.BytesRead as u64,
                            seconds,
                        ),
                        bytes_per_second(
                            previous.BytesWritten as u64,
                            current.BytesWritten as u64,
                            seconds,
                        ),
                        active_percent(previous, current),
                    )
                });
                Some(DiskStats {
                    name: Arc::clone(&disk.name),
                    read_bytes_per_sec: read,
                    write_bytes_per_sec: write,
                    active_percent: active,
                })
            })
            .collect()
    }
}

fn open_device(path: &str) -> Option<OwnedHandle> {
    let path: Vec<u16> = path.encode_utf16().chain([0]).collect();
    // SAFETY: path is NUL-terminated, with default security and no template handle.
    let handle = unsafe {
        CreateFileW(
            path.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            ptr::null(),
            OPEN_EXISTING,
            0,
            ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return None;
    }
    // SAFETY: A successful CreateFileW transfers ownership of a closable handle.
    Some(unsafe { OwnedHandle::from_raw_handle(handle) })
}

fn enumerate() -> Vec<Disk> {
    let mut disks = Vec::new();
    let volumes = disk_volumes();
    for (number, &letters) in volumes.iter().enumerate() {
        let Some(handle) = open_device(&format!(r"\\.\PhysicalDrive{number}")) else {
            continue;
        };
        let mut name = number.to_string();
        if letters != 0 {
            name.push_str(" (");
            let mut separator = "";
            for index in 0..26 {
                if letters & (1 << index) != 0 {
                    let _ = write!(name, "{separator}{}:", char::from(b'A' + index));
                    separator = " ";
                }
            }
            name.push(')');
        }
        disks.push(Disk {
            handle,
            name: Arc::from(name),
            previous: None,
        });
    }
    disks
}

fn disk_volumes() -> [u32; DISK_COUNT] {
    let mut volumes = [0; DISK_COUNT];
    // SAFETY: GetLogicalDrives takes no arguments and returns a drive-letter mask.
    let letters = unsafe { GetLogicalDrives() };
    let mut buffer = vec![0_u64; 32];
    for index in 0..26 {
        let bit = 1 << index;
        if letters & bit == 0 {
            continue;
        }
        let letter = char::from(b'A' + index);
        if let Some(handle) = open_device(&format!(r"\\.\{letter}:")) {
            for extent in volume_extents(&handle, &mut buffer) {
                if let Some(letters) = volumes.get_mut(extent.DiskNumber as usize) {
                    *letters |= bit;
                }
            }
        }
    }
    volumes
}

fn volume_extents<'a>(handle: &OwnedHandle, buffer: &'a mut Vec<u64>) -> &'a [DISK_EXTENT] {
    const EXTENTS_OFFSET: usize = offset_of!(VOLUME_DISK_EXTENTS, Extents);
    loop {
        let mut returned = 0;
        let capacity = size_of_val(buffer.as_slice());
        // SAFETY: The handle is live and buffer is writable for capacity bytes.
        // No input or OVERLAPPED pointer is required for this synchronous query.
        let ok = unsafe {
            DeviceIoControl(
                handle.as_raw_handle(),
                IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
                ptr::null(),
                0,
                buffer.as_mut_ptr().cast(),
                capacity as u32,
                &mut returned,
                ptr::null_mut(),
            )
        };
        if ok != 0 {
            let len = returned as usize;
            if !(EXTENTS_OFFSET..=capacity).contains(&len) {
                return &[];
            }
            // SAFETY: The returned header includes an aligned u32 at offset zero.
            let count = unsafe { buffer.as_ptr().cast::<u32>().read() } as usize;
            if count > (len - EXTENTS_OFFSET) / size_of::<DISK_EXTENT>() {
                return &[];
            }
            // SAFETY: The aligned native array of integer fields lies wholly inside
            // the returned bytes, as checked against len above.
            return unsafe {
                let extents = buffer
                    .as_ptr()
                    .cast::<u8>()
                    .add(EXTENTS_OFFSET)
                    .cast::<DISK_EXTENT>();
                std::slice::from_raw_parts(extents, count)
            };
        }
        if io::Error::last_os_error().raw_os_error() != Some(ERROR_MORE_DATA as i32)
            || capacity >= 1024 * 1024
        {
            return &[];
        }
        buffer.resize(buffer.len() * 2, 0);
    }
}

fn query_performance(handle: &OwnedHandle) -> Option<DISK_PERFORMANCE> {
    let mut performance = DISK_PERFORMANCE::default();
    let mut bytes = 0;
    let capacity = size_of::<DISK_PERFORMANCE>() as u32;
    // SAFETY: The handle is live and performance is writable for capacity bytes.
    // No input or OVERLAPPED pointer is required for this synchronous query.
    let ok = unsafe {
        DeviceIoControl(
            handle.as_raw_handle(),
            IOCTL_DISK_PERFORMANCE,
            ptr::null(),
            0,
            (&raw mut performance).cast(),
            capacity,
            &mut bytes,
            ptr::null_mut(),
        )
    };
    (ok != 0 && bytes == capacity).then_some(performance)
}

fn active_percent(previous: DISK_PERFORMANCE, current: DISK_PERFORMANCE) -> f32 {
    let query = current.QueryTime.saturating_sub(previous.QueryTime);
    let idle = current.IdleTime.saturating_sub(previous.IdleTime);
    if query <= 0 || idle < 0 {
        return 0.0;
    }
    (100.0 * (1.0 - idle as f64 / query as f64)).clamp(0.0, 100.0) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_time_uses_idle_and_query_deltas() {
        let previous = DISK_PERFORMANCE {
            IdleTime: 3_000,
            QueryTime: 10_000,
            ..DISK_PERFORMANCE::default()
        };
        let current = DISK_PERFORMANCE {
            IdleTime: 3_250,
            QueryTime: 11_000,
            ..previous
        };
        assert_eq!(active_percent(previous, current), 75.0);
        assert_eq!(active_percent(previous, previous), 0.0);
        assert_eq!(
            active_percent(
                previous,
                DISK_PERFORMANCE {
                    IdleTime: 4_250,
                    ..current
                }
            ),
            0.0
        );
    }

    #[test]
    #[ignore = "live disk timing measurement"]
    fn live_disk_cost() {
        let mut collector = DiskCollector::default();
        let warmup = Instant::now();
        let mut count = collector.sample(Duration::ZERO).len();
        println!(
            "Disk discovery and first sample: {:.1} µs ({count} disks with counters)",
            warmup.elapsed().as_secs_f64() * 1e6
        );
        let mut times = Vec::with_capacity(200);
        let mut previous = warmup;
        for _ in 0..200 {
            let start = Instant::now();
            count = std::hint::black_box(collector.sample(start - previous)).len();
            times.push(start.elapsed());
            previous = start;
        }
        times.sort_unstable();
        let micros = |time: Duration| time.as_secs_f64() * 1e6;
        println!(
            "Disk sample min/median/max: {:.1}/{:.1}/{:.1} µs ({count} disks with counters)",
            micros(times[0]),
            (micros(times[99]) + micros(times[100])) / 2.0,
            micros(times[199])
        );
    }
}
