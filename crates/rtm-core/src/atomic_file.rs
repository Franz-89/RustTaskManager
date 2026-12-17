//! Durable, atomic replacement of a small settings file.
//!
//! The data goes to a temporary file in the same folder, created exclusively under a name
//! no other writer (thread or instance) uses; the file is flushed to disk
//! (`FlushFileBuffers`) and only then moved over the target with
//! `MoveFileExW(REPLACE_EXISTING | WRITE_THROUGH)`. A crash leaves either the old or the
//! new content, never a mix, and a power loss right after a successful return cannot lose
//! the data.

use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};
use windows_sys::Win32::Storage::FileSystem::{
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
};

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// How many fresh names are tried when a temporary file already exists.
const ATTEMPTS: u32 = 8;

/// A temporary name next to `path` that differs per process, call and moment.
fn temp_path(path: &Path, sequence: u64, nanos: u128) -> PathBuf {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    path.with_file_name(format!(
        "{name}.{}.{sequence}.{nanos:x}.tmp",
        std::process::id()
    ))
}

/// Writes `data` to `path` atomically and durably (see the module documentation). Parent
/// folders are created.
pub fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    if let Some(directory) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(directory)?;
    }
    let mut attempts = 0;
    let (temp, mut file) = loop {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let temp = temp_path(path, SEQUENCE.fetch_add(1, Ordering::Relaxed), nanos);
        match OpenOptions::new().write(true).create_new(true).open(&temp) {
            Ok(file) => break (temp, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists && attempts < ATTEMPTS => {
                attempts += 1;
            }
            Err(error) => return Err(error),
        }
    };
    let written = file.write_all(data).and_then(|()| file.sync_all());
    drop(file);
    if let Err(error) = written {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    let wide = |p: &Path| {
        p.as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<u16>>()
    };
    let (from, to) = (wide(&temp), wide(path));
    // SAFETY: Both paths are NUL-terminated UTF-16 strings.
    let ok = unsafe {
        MoveFileExW(
            from.as_ptr(),
            to.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if ok == 0 {
        let error = io::Error::last_os_error();
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rtm-atomic-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn temporary_names_differ_per_call_and_stay_in_the_folder() {
        let target = Path::new(r"C:\data\rules.ini");
        let a = temp_path(target, 1, 5);
        let b = temp_path(target, 2, 5);
        let c = temp_path(target, 1, 6);
        assert!(a != b && a != c && b != c);
        assert_eq!(a.parent(), target.parent());
        assert!(a.to_string_lossy().ends_with(".tmp"));
    }

    #[test]
    fn replaces_the_file_and_leaves_no_temporary_behind() {
        let dir = folder("replace");
        let path = dir.join("sub").join("value.ini");
        write_atomic(&path, b"first").unwrap();
        write_atomic(&path, b"second, longer").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"second, longer");
        let leftovers = fs::read_dir(path.parent().unwrap()).unwrap().count();
        assert_eq!(leftovers, 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_writers_never_share_a_temporary_file() {
        let dir = folder("threads");
        let path = dir.join("value.ini");
        let writers: Vec<_> = (0..4)
            .map(|n| {
                let path = path.clone();
                std::thread::spawn(move || {
                    (0..10).all(|round| {
                        // A sharing violation on the final move is allowed under heavy
                        // contention; the point is that the temporary files never clash.
                        match write_atomic(&path, format!("{n}-{round}").as_bytes()) {
                            Ok(()) => true,
                            Err(error) => error.kind() != io::ErrorKind::AlreadyExists,
                        }
                    })
                })
            })
            .collect();
        for writer in writers {
            assert!(writer.join().unwrap());
        }
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains('-'), "{text}");
        let leftovers = fs::read_dir(&dir)
            .unwrap()
            .filter(|entry| {
                entry
                    .as_ref()
                    .is_ok_and(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            })
            .count();
        assert_eq!(leftovers, 0);
        let _ = fs::remove_dir_all(&dir);
    }
}
