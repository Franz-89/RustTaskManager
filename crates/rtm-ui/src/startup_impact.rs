//! Startup impact: the CPU time and disk I/O that each startup entry's programs used in the
//! first minute after logon.
//!
//! When the program is started by the "Start with Windows" entry shortly after logon, an
//! [`Accumulator`] watches the processes that were created in that minute and keeps, per
//! process, the last CPU time and I/O counters it saw (those counters already include
//! everything since the process was created). At the end the totals are summed per image
//! path and mapped to the startup entries with the same image. The result replaces the
//! previous measurement in `startup-impact.ini`.

use crate::integration::ifeo::normalize_exe_path;
use rtm_core::model::ProcessKey;
use std::{
    collections::HashMap,
    env, fs, io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// How long after logon the measurement lasts.
pub const MEASURE_WINDOW: Duration = Duration::from_secs(60);
/// The program must start within this long after logon to measure at all.
pub const START_GRACE: Duration = Duration::from_secs(180);
/// The measurement length of the developer switch `RTM_IMPACT_TEST=1`.
pub const TEST_WINDOW: Duration = Duration::from_secs(20);
/// Environment variable of the developer switch: "now" counts as the logon time.
pub const TEST_VARIABLE: &str = "RTM_IMPACT_TEST";

/// More CPU time than this is a high impact...
pub const HIGH_CPU_MS: u64 = 1_000;
/// ...and so is more disk traffic than this.
pub const HIGH_IO_BYTES: u64 = 3 * 1024 * 1024;
/// Medium impact: more CPU time than this...
pub const MEDIUM_CPU_MS: u64 = 300;
/// ...or more disk traffic than this.
pub const MEDIUM_IO_BYTES: u64 = 300 * 1024;

const FILETIME_UNIX_EPOCH: u64 = 116_444_736_000_000_000;
const TICKS_PER_SECOND: u64 = 10_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Impact {
    High,
    Medium,
    Low,
    NotMeasured,
}

impl Impact {
    /// Higher is heavier; used for sorting.
    pub const fn rank(self) -> u8 {
        match self {
            Self::High => 3,
            Self::Medium => 2,
            Self::Low => 1,
            Self::NotMeasured => 0,
        }
    }
}

/// What one startup entry used in the first minute.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Measurement {
    pub cpu_ms: u64,
    pub io_bytes: u64,
    /// Seconds since 1970-01-01 UTC.
    pub measured_at: u64,
}

pub fn classify(measurement: Option<&Measurement>) -> Impact {
    let Some(m) = measurement else {
        return Impact::NotMeasured;
    };
    if m.cpu_ms > HIGH_CPU_MS || m.io_bytes > HIGH_IO_BYTES {
        Impact::High
    } else if m.cpu_ms > MEDIUM_CPU_MS || m.io_bytes > MEDIUM_IO_BYTES {
        Impact::Medium
    } else {
        Impact::Low
    }
}

/// A FILETIME value (100 ns ticks since 1601) for a point in time.
pub fn filetime_of(time: SystemTime) -> u64 {
    let since_unix = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    FILETIME_UNIX_EPOCH
        + since_unix.as_secs() * TICKS_PER_SECOND
        + u64::from(since_unix.subsec_nanos()) / 100
}

/// Seconds since 1970 for a point in time.
pub fn unix_seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Whether and how to measure on this start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    /// FILETIME of the logon (or of "now" in the test mode).
    pub logon: u64,
    pub window: Duration,
}

/// Decides whether this start measures. `logon` is the current session's logon time.
pub fn plan(now: SystemTime, logon: Option<SystemTime>, test: bool) -> Option<Plan> {
    if test {
        return Some(Plan {
            logon: filetime_of(now),
            window: TEST_WINDOW,
        });
    }
    let logon = logon?;
    let age = now.duration_since(logon).ok()?;
    (age <= START_GRACE).then(|| Plan {
        logon: filetime_of(logon),
        window: MEASURE_WINDOW,
    })
}

/// One process in a snapshot.
#[derive(Clone, Copy, Debug)]
pub struct Sample {
    pub key: ProcessKey,
    pub cpu: Duration,
    pub io_bytes: u64,
}

struct Tracked {
    path: Option<String>,
    cpu_ms: u64,
    io_bytes: u64,
}

/// Totals of the processes created during the window.
pub struct Accumulator {
    start: u64,
    end: u64,
    tracked: HashMap<ProcessKey, Tracked>,
    observed: bool,
}

impl Accumulator {
    pub fn new(plan: Plan) -> Self {
        Self {
            start: plan.logon,
            end: plan.logon + plan.window.as_secs() * TICKS_PER_SECOND,
            tracked: HashMap::new(),
            observed: false,
        }
    }

    /// Whether the snapshot taken at `now` (FILETIME) is still to be observed: it is
    /// inside the window, or it is the first one (the program may start late).
    pub fn wants(&self, now: u64) -> bool {
        now <= self.end || !self.observed
    }

    /// Whether the window is over and at least one snapshot was seen.
    pub fn is_done(&self, now: u64) -> bool {
        self.observed && now >= self.end
    }

    /// Records the processes of one snapshot. `path_of` is asked once for every process
    /// that is new to the accumulator.
    pub fn observe(
        &mut self,
        now: u64,
        samples: impl IntoIterator<Item = Sample>,
        mut path_of: impl FnMut(ProcessKey) -> Option<String>,
    ) {
        if !self.wants(now) {
            return;
        }
        self.observed = true;
        for sample in samples {
            let created = sample.key.create_time;
            if created < self.start || created > self.end {
                continue;
            }
            let cpu_ms = u64::try_from(sample.cpu.as_millis()).unwrap_or(u64::MAX);
            match self.tracked.get_mut(&sample.key) {
                Some(tracked) => {
                    tracked.cpu_ms = tracked.cpu_ms.max(cpu_ms);
                    tracked.io_bytes = tracked.io_bytes.max(sample.io_bytes);
                }
                None => {
                    let path = path_of(sample.key).map(|path| normalize_exe_path(&path));
                    self.tracked.insert(
                        sample.key,
                        Tracked {
                            path,
                            cpu_ms,
                            io_bytes: sample.io_bytes,
                        },
                    );
                }
            }
        }
    }

    /// Sum of CPU milliseconds and I/O bytes per normalized image path.
    pub fn totals_by_path(&self) -> HashMap<String, (u64, u64)> {
        let mut totals: HashMap<String, (u64, u64)> = HashMap::new();
        for tracked in self.tracked.values() {
            if let Some(path) = &tracked.path {
                let slot = totals.entry(path.clone()).or_default();
                slot.0 = slot.0.saturating_add(tracked.cpu_ms);
                slot.1 = slot.1.saturating_add(tracked.io_bytes);
            }
        }
        totals
    }

    #[cfg(test)]
    pub fn tracked_count(&self) -> usize {
        self.tracked.len()
    }
}

/// Maps the per-path totals to startup entries (`(id, image)`) by image path.
pub fn measurements_for<'a>(
    totals: &HashMap<String, (u64, u64)>,
    entries: impl IntoIterator<Item = (&'a str, Option<&'a Path>)>,
    measured_at: u64,
) -> HashMap<String, Measurement> {
    let mut result = HashMap::new();
    for (id, image) in entries {
        let Some(image) = image else {
            continue;
        };
        let key = normalize_exe_path(&image.display().to_string());
        if let Some(&(cpu_ms, io_bytes)) = totals.get(&key) {
            result.insert(
                id.to_owned(),
                Measurement {
                    cpu_ms,
                    io_bytes,
                    measured_at,
                },
            );
        }
    }
    result
}

/// `%APPDATA%\RustTaskManager\startup-impact.ini`.
pub fn file_path() -> Option<PathBuf> {
    env::var_os("APPDATA")
        .filter(|dir| !dir.is_empty())
        .map(|dir| {
            PathBuf::from(dir)
                .join("RustTaskManager")
                .join("startup-impact.ini")
        })
}

pub fn serialize(measurements: &HashMap<String, Measurement>) -> String {
    let mut ids: Vec<_> = measurements
        .keys()
        .filter(|id| !id.contains(['\r', '\n']))
        .collect();
    ids.sort();
    let mut text = String::from("[impact]\n");
    for id in ids {
        let m = &measurements[id];
        text.push_str(&format!(
            "{id}={},{},{}\n",
            m.cpu_ms, m.io_bytes, m.measured_at
        ));
    }
    text
}

pub fn parse(text: &str) -> HashMap<String, Measurement> {
    let mut result = HashMap::new();
    let mut in_section = false;
    for line in text.trim_start_matches('\u{feff}').lines().map(str::trim) {
        if let Some(header) = line
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            in_section = header == "impact";
            continue;
        }
        if !in_section || line.starts_with([';', '#']) {
            continue;
        }
        // Entry ids may contain '=', the numbers never do.
        let Some((id, numbers)) = line.rsplit_once('=') else {
            continue;
        };
        let mut parts = numbers.split(',').map(|part| part.trim().parse::<u64>());
        if let (Some(Ok(cpu_ms)), Some(Ok(io_bytes)), Some(Ok(measured_at))) =
            (parts.next(), parts.next(), parts.next())
            && !id.is_empty()
        {
            result.insert(
                id.to_owned(),
                Measurement {
                    cpu_ms,
                    io_bytes,
                    measured_at,
                },
            );
        }
    }
    result
}

pub fn load() -> HashMap<String, Measurement> {
    file_path()
        .and_then(|path| fs::read_to_string(path).ok())
        .map(|text| parse(&text))
        .unwrap_or_default()
}

/// Replaces the stored measurement.
pub fn save(measurements: &HashMap<String, Measurement>) -> io::Result<()> {
    let Some(path) = file_path() else {
        return Ok(());
    };
    if let Some(directory) = path.parent() {
        fs::create_dir_all(directory)?;
    }
    let temp = path.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&temp, serialize(measurements))?;
    if let Err(error) = fs::rename(&temp, &path) {
        let _ = fs::remove_file(temp);
        return Err(error);
    }
    Ok(())
}

/// Seconds-since-1970 to a local-time-free `YYYY-MM-DD` date (UTC), for the status text.
pub fn date_text(unix_seconds: u64) -> String {
    let days = (unix_seconds / 86_400) as i64;
    // Civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    format!("{year:04}-{month:02}-{day:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: u64 = TICKS_PER_SECOND;

    fn key(pid: u32, created: u64) -> ProcessKey {
        ProcessKey {
            pid,
            create_time: created,
        }
    }

    fn sample(pid: u32, created: u64, cpu_ms: u64, io: u64) -> Sample {
        Sample {
            key: key(pid, created),
            cpu: Duration::from_millis(cpu_ms),
            io_bytes: io,
        }
    }

    fn plan_at(logon: u64) -> Plan {
        Plan {
            logon,
            window: MEASURE_WINDOW,
        }
    }

    fn path_table(key: ProcessKey) -> Option<String> {
        Some(format!(r"C:\Apps\P{}.exe", key.pid))
    }

    #[test]
    fn classification_uses_the_documented_thresholds() {
        let at = |cpu_ms, io_bytes| {
            classify(Some(&Measurement {
                cpu_ms,
                io_bytes,
                measured_at: 0,
            }))
        };
        assert_eq!(classify(None), Impact::NotMeasured);
        assert_eq!(at(0, 0), Impact::Low);
        assert_eq!(at(MEDIUM_CPU_MS, MEDIUM_IO_BYTES), Impact::Low);
        assert_eq!(at(MEDIUM_CPU_MS + 1, 0), Impact::Medium);
        assert_eq!(at(0, MEDIUM_IO_BYTES + 1), Impact::Medium);
        assert_eq!(at(HIGH_CPU_MS, HIGH_IO_BYTES), Impact::Medium);
        assert_eq!(at(HIGH_CPU_MS + 1, 0), Impact::High);
        assert_eq!(at(0, HIGH_IO_BYTES + 1), Impact::High);
        assert!(Impact::High.rank() > Impact::Medium.rank());
        assert!(Impact::Low.rank() > Impact::NotMeasured.rank());
    }

    #[test]
    fn only_processes_created_inside_the_window_count() {
        let logon = 1_000 * SECOND;
        let mut acc = Accumulator::new(plan_at(logon));
        acc.observe(
            logon + 10 * SECOND,
            [
                sample(1, logon - SECOND, 500, 5),       // before logon
                sample(2, logon, 100, 10),               // exactly at logon
                sample(3, logon + 60 * SECOND, 200, 20), // exactly at the end
                sample(4, logon + 61 * SECOND, 300, 30), // after the window
            ],
            path_table,
        );
        assert_eq!(acc.tracked_count(), 2);
        let totals = acc.totals_by_path();
        assert_eq!(totals[&r"c:\apps\p2.exe".to_owned()], (100, 10));
        assert_eq!(totals[&r"c:\apps\p3.exe".to_owned()], (200, 20));
    }

    #[test]
    fn values_grow_with_later_snapshots_and_survive_exit() {
        let logon = 5_000 * SECOND;
        let mut acc = Accumulator::new(plan_at(logon));
        let created = logon + 2 * SECOND;
        acc.observe(
            logon + 5 * SECOND,
            [sample(7, created, 100, 1_000)],
            path_table,
        );
        acc.observe(
            logon + 30 * SECOND,
            [sample(7, created, 900, 4_000)],
            path_table,
        );
        // The process exits; later snapshots no longer list it.
        acc.observe(logon + 50 * SECOND, [], path_table);
        let totals = acc.totals_by_path();
        assert_eq!(totals[&r"c:\apps\p7.exe".to_owned()], (900, 4_000));
    }

    #[test]
    fn snapshots_after_the_window_are_ignored_once_something_was_seen() {
        let logon = 9_000 * SECOND;
        let mut acc = Accumulator::new(plan_at(logon));
        let created = logon + SECOND;
        acc.observe(
            logon + 59 * SECOND,
            [sample(1, created, 100, 100)],
            path_table,
        );
        assert!(!acc.is_done(logon + 59 * SECOND));
        assert!(acc.is_done(logon + 61 * SECOND));
        acc.observe(
            logon + 70 * SECOND,
            [sample(1, created, 9_999, 9_999)],
            path_table,
        );
        assert_eq!(
            acc.totals_by_path()[&r"c:\apps\p1.exe".to_owned()],
            (100, 100)
        );
    }

    #[test]
    fn a_late_start_still_takes_one_snapshot() {
        let logon = 2_000 * SECOND;
        let mut acc = Accumulator::new(plan_at(logon));
        let now = logon + 100 * SECOND;
        assert!(acc.wants(now));
        assert!(!acc.is_done(now));
        acc.observe(now, [sample(1, logon + 5 * SECOND, 50, 60)], path_table);
        assert!(acc.is_done(now));
        assert!(!acc.wants(now + SECOND));
    }

    #[test]
    fn a_reused_pid_is_a_different_process() {
        let logon = 3_000 * SECOND;
        let mut acc = Accumulator::new(plan_at(logon));
        acc.observe(
            logon + 10 * SECOND,
            [sample(42, logon + SECOND, 100, 10)],
            |_| Some(r"C:\Apps\First.exe".to_owned()),
        );
        acc.observe(
            logon + 30 * SECOND,
            [sample(42, logon + 20 * SECOND, 400, 40)],
            |_| Some(r"C:\Apps\Second.exe".to_owned()),
        );
        assert_eq!(acc.tracked_count(), 2);
        let totals = acc.totals_by_path();
        assert_eq!(totals[&r"c:\apps\first.exe".to_owned()], (100, 10));
        assert_eq!(totals[&r"c:\apps\second.exe".to_owned()], (400, 40));
    }

    #[test]
    fn processes_of_one_image_are_summed_and_the_path_is_asked_once() {
        let logon = 4_000 * SECOND;
        let mut acc = Accumulator::new(plan_at(logon));
        let mut asked = 0;
        for tick in 1..=3 {
            acc.observe(
                logon + tick * 10 * SECOND,
                [
                    sample(1, logon + SECOND, 100 * tick, 10),
                    sample(2, logon + 2 * SECOND, 50, 5),
                ],
                |_| {
                    asked += 1;
                    Some(r"C:\Apps\Same.exe".to_owned())
                },
            );
        }
        assert_eq!(asked, 2);
        assert_eq!(
            acc.totals_by_path()[&r"c:\apps\same.exe".to_owned()],
            (350, 15)
        );
    }

    #[test]
    fn entries_are_mapped_by_image_path_ignoring_case_and_quotes() {
        let mut totals = HashMap::new();
        totals.insert(r"c:\apps\tool.exe".to_owned(), (700, 2_000));
        let tool = PathBuf::from(r"C:\Apps\Tool.EXE");
        let other = PathBuf::from(r"C:\Apps\Other.exe");
        let measured = measurements_for(
            &totals,
            [
                ("run|hkcu|64|run|tool", Some(tool.as_path())),
                ("run|hkcu|64|run|other", Some(other.as_path())),
                ("svc|none", None),
            ],
            77,
        );
        assert_eq!(measured.len(), 1);
        assert_eq!(
            measured["run|hkcu|64|run|tool"],
            Measurement {
                cpu_ms: 700,
                io_bytes: 2_000,
                measured_at: 77
            }
        );
    }

    #[test]
    fn plan_requires_a_recent_logon_unless_testing() {
        let now = UNIX_EPOCH + Duration::from_secs(1_000_000);
        let logon = |ago| Some(now - Duration::from_secs(ago));
        let planned = plan(now, logon(30), false).expect("recent logon");
        assert_eq!(planned.window, MEASURE_WINDOW);
        assert_eq!(planned.logon, filetime_of(now - Duration::from_secs(30)));
        assert!(plan(now, logon(START_GRACE.as_secs()), false).is_some());
        assert!(plan(now, logon(START_GRACE.as_secs() + 1), false).is_none());
        assert!(plan(now, None, false).is_none());
        // A logon time in the future is nonsense.
        assert!(plan(now, Some(now + Duration::from_secs(5)), false).is_none());
        let test = plan(now, None, true).expect("test mode");
        assert_eq!(test.window, TEST_WINDOW);
        assert_eq!(test.logon, filetime_of(now));
    }

    #[test]
    fn filetime_conversion_matches_the_windows_epoch() {
        assert_eq!(filetime_of(UNIX_EPOCH), FILETIME_UNIX_EPOCH);
        assert_eq!(
            filetime_of(UNIX_EPOCH + Duration::from_secs(1)),
            FILETIME_UNIX_EPOCH + TICKS_PER_SECOND
        );
    }

    #[test]
    fn the_ini_round_trips_including_ids_with_equals_signs() {
        let mut map = HashMap::new();
        map.insert(
            "run|hkcu|64|run|a=b".to_owned(),
            Measurement {
                cpu_ms: 1,
                io_bytes: 2,
                measured_at: 3,
            },
        );
        map.insert(
            r"task|\vendor\updater".to_owned(),
            Measurement {
                cpu_ms: 4_000,
                io_bytes: 5_000_000,
                measured_at: 1_765_000_000,
            },
        );
        let text = serialize(&map);
        assert!(text.starts_with("[impact]\n"));
        assert_eq!(parse(&text), map);
        assert_eq!(serialize(&parse(&text)), text);
    }

    #[test]
    fn malformed_lines_are_skipped() {
        let parsed = parse("[other]\nx=1,2,3\n[impact]\nbad\nfoo=1,2\nbar=a,b,c\nok=1,2,3\n; c\n");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed["ok"].io_bytes, 2);
        assert!(parse("").is_empty());
    }

    #[test]
    fn dates_are_formatted_from_unix_seconds() {
        assert_eq!(date_text(0), "1970-01-01");
        assert_eq!(date_text(1_765_843_200), "2025-12-16");
        assert_eq!(date_text(1_709_164_800), "2024-02-29");
    }
}
