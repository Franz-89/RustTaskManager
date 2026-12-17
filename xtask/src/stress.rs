//! Pure parts of `cargo xtask stress`: argument parsing, phase bucketing, statistics and the
//! Markdown report.

use std::{ffi::OsString, fmt::Write as _, path::PathBuf};

use crate::{positive_u32, report::format_bytes, settings::SettingsMode};

pub const BASELINE_MS: u64 = 5_000;
pub const RECOVERY_MS: u64 = 5_000;
pub const SAMPLE_INTERVAL_MS: u64 = 100;
pub const TIMEOUT_MS: u32 = 2_000;

pub const STRESS_HELP: &str = "\
  cargo xtask stress [--secs S] [--cpu] [--memory] [--exe <path>] [--tab <tab>] [--real-settings] [--out <file>]

Measures the window message-loop latency of rtm.exe while the machine is under load:
5 s baseline, S seconds of load (default 20), 5 s recovery. Without --cpu and --memory
both loads run. The memory load never takes physical memory use above 90%.";

#[derive(Debug, PartialEq, Eq)]
pub struct StressOptions {
    pub secs: u32,
    pub cpu: bool,
    pub memory: bool,
    pub exe: Option<PathBuf>,
    pub settings: SettingsMode,
    pub out: Option<PathBuf>,
}

pub fn parse_stress_args(
    args: impl IntoIterator<Item = OsString>,
) -> Result<StressOptions, String> {
    let mut args = args.into_iter();
    let mut options = StressOptions {
        secs: 20,
        cpu: false,
        memory: false,
        exe: None,
        settings: SettingsMode::default(),
        out: None,
    };
    let (mut real_seen, mut tab_seen) = (false, false);
    while let Some(flag) = args.next() {
        let mut value = || {
            args.next()
                .filter(|value| {
                    !value.is_empty()
                        && !value.to_str().is_some_and(|value| value.starts_with("--"))
                })
                .ok_or_else(|| format!("{} requires a value", flag.to_string_lossy()))
        };
        match flag.to_str() {
            Some("--secs") => options.secs = positive_u32(value()?, "--secs")?,
            Some("--cpu") => options.cpu = true,
            Some("--memory") => options.memory = true,
            Some("--exe") => options.exe = Some(value()?.into()),
            Some("--out") => options.out = Some(value()?.into()),
            Some(name)
                if options.settings.apply_flag(
                    name,
                    &mut value,
                    &mut real_seen,
                    &mut tab_seen,
                )? => {}
            _ => {
                return Err(format!(
                    "unknown option {}; see cargo xtask stress --help",
                    flag.to_string_lossy()
                ));
            }
        }
    }
    if !options.cpu && !options.memory {
        options.cpu = true;
        options.memory = true;
    }
    Ok(options)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Baseline,
    Load,
    Recovery,
}

impl Phase {
    pub const ALL: [Phase; 3] = [Phase::Baseline, Phase::Load, Phase::Recovery];

    pub fn name(self) -> &'static str {
        match self {
            Phase::Baseline => "Baseline",
            Phase::Load => "Load",
            Phase::Recovery => "Recovery",
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

/// Phase of the run at `elapsed_ms` after the start, for a load lasting `load_ms`.
pub fn phase_at(elapsed_ms: u64, load_ms: u64) -> Phase {
    if elapsed_ms < BASELINE_MS {
        Phase::Baseline
    } else if elapsed_ms < BASELINE_MS + load_ms {
        Phase::Load
    } else {
        Phase::Recovery
    }
}

/// Nearest-rank percentile of an ascending-sorted slice; `p` is in `0.0..=100.0`.
pub fn percentile(sorted: &[f64], p: f64) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let rank = ((p / 100.0) * sorted.len() as f64).ceil() as usize;
    Some(sorted[rank.clamp(1, sorted.len()) - 1])
}

#[derive(Default)]
struct PhaseData {
    latencies: Vec<f64>,
    timeouts: u32,
    cpu: Vec<f64>,
    private_peak: u64,
}

#[derive(Default)]
pub struct Collector {
    phases: [PhaseData; 3],
}

impl Collector {
    pub fn record_latency(&mut self, phase: Phase, milliseconds: f64, timed_out: bool) {
        let data = &mut self.phases[phase.index()];
        data.latencies.push(milliseconds);
        data.timeouts += u32::from(timed_out);
    }

    pub fn record_resources(&mut self, phase: Phase, cpu_percent: f64, private_bytes: u64) {
        let data = &mut self.phases[phase.index()];
        data.cpu.push(cpu_percent);
        data.private_peak = data.private_peak.max(private_bytes);
    }

    pub fn total_timeouts(&self) -> u32 {
        self.phases.iter().map(|data| data.timeouts).sum()
    }

    pub fn render(&mut self, title: &str) -> String {
        let mut out = format!("### {title}\n\n");
        out.push_str(
            "| Phase | Samples | p50 (ms) | p95 (ms) | p99 (ms) | Max (ms) | Timeouts | rtm CPU avg / peak | rtm private bytes (peak) |\n\
             |---|---:|---:|---:|---:|---:|---:|---:|---:|\n",
        );
        for phase in Phase::ALL {
            let data = &mut self.phases[phase.index()];
            data.latencies.sort_unstable_by(f64::total_cmp);
            let latency = |p: f64| {
                percentile(&data.latencies, p).map_or_else(|| "-".into(), |v| format!("{v:.1}"))
            };
            let max = data
                .latencies
                .last()
                .map_or_else(|| "-".into(), |v| format!("{v:.1}"));
            let cpu = if data.cpu.is_empty() {
                "-".into()
            } else {
                let average = data.cpu.iter().sum::<f64>() / data.cpu.len() as f64;
                let peak = data.cpu.iter().copied().fold(0.0, f64::max);
                format!("{average:.1}% / {peak:.1}%")
            };
            let _ = writeln!(
                out,
                "| {} | {} | {} | {} | {} | {} | {} | {} | {} |",
                phase.name(),
                data.latencies.len(),
                latency(50.0),
                latency(95.0),
                latency(99.0),
                max,
                data.timeouts,
                cpu,
                format_bytes(data.private_peak as f64),
            );
        }
        let timeouts = self.total_timeouts();
        let _ = writeln!(
            out,
            "\nThe app {} (timeouts: {timeouts}, limit {TIMEOUT_MS} ms per probe).",
            if timeouts == 0 {
                "kept responding throughout"
            } else {
                "STOPPED RESPONDING at least once"
            }
        );
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    #[test]
    fn percentiles_use_nearest_rank() {
        let data: Vec<f64> = (1..=100).map(f64::from).collect();
        assert_eq!(percentile(&data, 50.0), Some(50.0));
        assert_eq!(percentile(&data, 95.0), Some(95.0));
        assert_eq!(percentile(&data, 99.0), Some(99.0));
        assert_eq!(percentile(&data, 100.0), Some(100.0));
        assert_eq!(percentile(&data, 0.0), Some(1.0));
        assert_eq!(percentile(&[], 50.0), None);
        assert_eq!(percentile(&[7.0], 99.0), Some(7.0));
    }

    #[test]
    fn buckets_time_into_phases() {
        let load = 20_000;
        assert_eq!(phase_at(0, load), Phase::Baseline);
        assert_eq!(phase_at(4_999, load), Phase::Baseline);
        assert_eq!(phase_at(5_000, load), Phase::Load);
        assert_eq!(phase_at(24_999, load), Phase::Load);
        assert_eq!(phase_at(25_000, load), Phase::Recovery);
    }

    #[test]
    fn parses_stress_options() {
        let defaults = parse_stress_args(args(&[])).unwrap();
        assert!(defaults.cpu && defaults.memory);
        assert_eq!(defaults.secs, 20);
        let cpu = parse_stress_args(args(&["--cpu", "--secs", "7", "--out", "a.md"])).unwrap();
        assert!(cpu.cpu && !cpu.memory);
        assert_eq!(cpu.secs, 7);
        assert_eq!(cpu.out, Some(PathBuf::from("a.md")));
        assert!(parse_stress_args(args(&["--bogus"])).is_err());
        assert!(parse_stress_args(args(&["--secs", "0"])).is_err());
    }

    #[test]
    fn renders_phases_and_flags_timeouts() {
        let mut collector = Collector::default();
        collector.record_latency(Phase::Baseline, 1.0, false);
        collector.record_latency(Phase::Load, 3.0, false);
        collector.record_latency(Phase::Load, 2000.0, true);
        collector.record_resources(Phase::Load, 1.5, 1024 * 1024);
        let text = collector.render("CPU");
        assert!(text.contains("| Baseline | 1 | 1.0 |"));
        assert!(text.contains("| Load | 2 | 3.0 | 2000.0 | 2000.0 | 2000.0 | 1 |"));
        assert!(text.contains("| Recovery | 0 | - |"));
        assert!(text.contains("STOPPED RESPONDING"));
    }
}
