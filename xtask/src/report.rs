pub struct LaunchStats {
    median: f64,
    min: f64,
    max: f64,
}

impl LaunchStats {
    pub fn from_milliseconds(samples: &mut [f64]) -> Option<Self> {
        samples.sort_unstable_by(f64::total_cmp);
        let (&min, &max) = (samples.first()?, samples.last()?);
        let middle = samples.len() / 2;
        let median = if samples.len().is_multiple_of(2) {
            f64::midpoint(samples[middle - 1], samples[middle])
        } else {
            samples[middle]
        };
        Some(Self { median, min, max })
    }
}

pub fn cpu_percent(cpu_ticks: u64, wall_seconds: f64, logical_processors: u32) -> f64 {
    const FILETIME_TICKS_PER_SECOND: f64 = 10_000_000.0;
    100.0 * (cpu_ticks as f64 / FILETIME_TICKS_PER_SECOND)
        / (wall_seconds * f64::from(logical_processors))
}

#[derive(Default)]
pub struct WarmupStats {
    samples: u32,
    private_peak: u64,
    working_set_peak: u64,
    cpu_total: f64,
    cpu_peak: f64,
}

impl WarmupStats {
    pub fn record(&mut self, private_bytes: u64, working_set: u64, cpu: f64) {
        self.samples += 1;
        self.private_peak = self.private_peak.max(private_bytes);
        self.working_set_peak = self.working_set_peak.max(working_set);
        self.cpu_total += cpu;
        self.cpu_peak = self.cpu_peak.max(cpu);
    }
}

#[derive(Default)]
pub struct ResourceStats {
    cpu_samples: Vec<f64>,
    warmup: Option<WarmupStats>,
    samples: u32,
    private_total: u128,
    private_peak: u64,
    working_set_total: u128,
    working_set_peak: u64,
    cpu_total: f64,
    cpu_peak: f64,
}

impl ResourceStats {
    pub fn set_warmup(&mut self, warmup: WarmupStats) {
        self.warmup = Some(warmup);
    }

    pub fn record(&mut self, private_bytes: u64, working_set: u64, cpu: f64) {
        self.samples += 1;
        self.private_total += u128::from(private_bytes);
        self.cpu_samples.push(cpu);
        self.private_peak = self.private_peak.max(private_bytes);
        self.working_set_total += u128::from(working_set);
        self.working_set_peak = self.working_set_peak.max(working_set);
        self.cpu_total += cpu;
        self.cpu_peak = self.cpu_peak.max(cpu);
    }
}

pub struct Machine {
    pub date: String,
    pub cpu_name: String,
    pub logical_processors: u32,
    pub windows_build: String,
}

pub fn render_markdown(
    machine: &Machine,
    target: &str,
    exe_bytes: u64,
    launches: &LaunchStats,
    resources: &ResourceStats,
    settings: &str,
) -> String {
    let samples = f64::from(resources.samples);
    let mut cpu = resources.cpu_samples.clone();
    cpu.sort_unstable_by(f64::total_cmp);
    let middle = cpu.len() / 2;
    let cpu_median = if cpu.is_empty() {
        0.0
    } else if cpu.len().is_multiple_of(2) {
        f64::midpoint(cpu[middle - 1], cpu[middle])
    } else {
        cpu[middle]
    };
    let warmup = resources
        .warmup
        .as_ref()
        .filter(|warmup| warmup.samples > 0)
        .map(|warmup| {
            format!(
                "| Warm-up private bytes ({count} s) | — | — | {private} |
| Warm-up working set | — | — | {working_set} |
| Warm-up CPU (machine-normalized) | {cpu_avg:.3}% | — | {cpu_peak:.3}% |
",
                count = warmup.samples,
                private = format_bytes(warmup.private_peak as f64),
                working_set = format_bytes(warmup.working_set_peak as f64),
                cpu_avg = warmup.cpu_total / f64::from(warmup.samples),
                cpu_peak = warmup.cpu_peak,
            )
        })
        .unwrap_or_default();
    format!(
        "\
## {date} — Benchmark

- CPU: {cpu_name}
- Logical processors: {logical_processors}
- Windows build: {windows_build}
- Target: {target}
- Settings: {settings}
- Executable size: {exe_size} ({exe_bytes} bytes)

| Metric | Median / avg | Min | Max / peak |
| --- | ---: | ---: | ---: |
| Time to visible window | {median:.2} ms | {min:.2} ms | {max:.2} ms |
| Private bytes | {private_avg} | — | {private_peak} |
| Working set | {working_set_avg} | — | {working_set_peak} |
| CPU (machine-normalized) | {cpu_avg:.3}% | — | {cpu_peak:.3}% |
| Median CPU (machine-normalized) | {cpu_median:.3}% | — | — |
{warmup}
Launches are warm starts. A true cold start requires a reboot.
",
        date = machine.date,
        cpu_name = machine.cpu_name,
        logical_processors = machine.logical_processors,
        windows_build = machine.windows_build,
        target = inline_code(target),
        settings = settings,
        exe_size = format_bytes(exe_bytes as f64),
        median = launches.median,
        min = launches.min,
        max = launches.max,
        private_avg = format_bytes(resources.private_total as f64 / samples),
        private_peak = format_bytes(resources.private_peak as f64),
        working_set_avg = format_bytes(resources.working_set_total as f64 / samples),
        working_set_peak = format_bytes(resources.working_set_peak as f64),
        cpu_avg = resources.cpu_total / samples,
        cpu_peak = resources.cpu_peak,
        warmup = warmup,
    )
}

fn inline_code(value: &str) -> String {
    let longest_run = value
        .split(|c| c != '`')
        .map(str::len)
        .max()
        .unwrap_or_default();
    let fence = "`".repeat(longest_run + 1);
    if longest_run == 0 {
        format!("{fence}{value}{fence}")
    } else {
        format!("{fence} {value} {fence}")
    }
}

pub fn format_bytes(mut value: f64) -> String {
    for unit in ["B", "KiB", "MiB", "GiB", "TiB", "PiB"] {
        if value < 1024.0 {
            return if unit == "B" {
                format!("{value:.0} {unit}")
            } else {
                format!("{value:.2} {unit}")
            };
        }
        value /= 1024.0;
    }
    format!("{value:.2} EiB")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_median_and_extremes() {
        let odd = LaunchStats::from_milliseconds(&mut [3.0, 1.0, 2.0]).unwrap();
        assert_eq!((odd.median, odd.min, odd.max), (2.0, 1.0, 3.0));

        let even = LaunchStats::from_milliseconds(&mut [7.0, 1.0, 4.0, 3.0]).unwrap();
        assert_eq!((even.median, even.min, even.max), (3.5, 1.0, 7.0));

        let single = LaunchStats::from_milliseconds(&mut [5.0]).unwrap();
        assert_eq!((single.median, single.min, single.max), (5.0, 5.0, 5.0));
        assert!(LaunchStats::from_milliseconds(&mut []).is_none());
    }

    #[test]
    fn normalizes_cpu_over_wall_time_and_all_processors() {
        assert_eq!(cpu_percent(20_000_000, 2.0, 8), 12.5);
        assert_eq!(cpu_percent(80_000_000, 1.0, 8), 100.0);
        assert_eq!(cpu_percent(0, 1.0, 8), 0.0);
    }

    #[test]
    fn formats_bytes_with_binary_units() {
        assert_eq!(format_bytes(0.0), "0 B");
        assert_eq!(format_bytes(1023.0), "1023 B");
        assert_eq!(format_bytes(1024.0), "1.00 KiB");
        assert_eq!(format_bytes(1.5 * 1024.0 * 1024.0), "1.50 MiB");
    }

    #[test]
    fn renders_complete_markdown_report() {
        let machine = Machine {
            date: "2026-12-16".into(),
            cpu_name: "Test CPU".into(),
            logical_processors: 8,
            windows_build: "26100.123".into(),
        };
        let launches = LaunchStats::from_milliseconds(&mut [2.0, 6.0, 4.0]).unwrap();
        let mut resources = ResourceStats::default();
        resources.record(1024, 4096, 0.0);
        resources.record(3072, 8192, 1.5);
        let markdown = render_markdown(
            &machine,
            "test`app.exe",
            1024,
            &launches,
            &resources,
            "fresh temporary settings (tab=processes)",
        );
        assert_eq!(
            markdown,
            "\
## 2026-12-16 — Benchmark

- CPU: Test CPU
- Logical processors: 8
- Windows build: 26100.123
- Target: `` test`app.exe ``
- Settings: fresh temporary settings (tab=processes)
- Executable size: 1.00 KiB (1024 bytes)

| Metric | Median / avg | Min | Max / peak |
| --- | ---: | ---: | ---: |
| Time to visible window | 4.00 ms | 2.00 ms | 6.00 ms |
| Private bytes | 2.00 KiB | — | 3.00 KiB |
| Working set | 6.00 KiB | — | 8.00 KiB |
| CPU (machine-normalized) | 0.750% | — | 1.500% |
| Median CPU (machine-normalized) | 0.750% | — | — |

Launches are warm starts. A true cold start requires a reboot.
"
        );
    }

    #[test]
    fn renders_warmup_rows_before_steady_state_notes() {
        let machine = Machine {
            date: "2026-12-16".into(),
            cpu_name: "Test CPU".into(),
            logical_processors: 8,
            windows_build: "26100.123".into(),
        };
        let launches = LaunchStats::from_milliseconds(&mut [2.0]).unwrap();
        let mut resources = ResourceStats::default();
        let mut warmup = WarmupStats::default();
        warmup.record(2048, 4096, 4.0);
        warmup.record(1024, 2048, 2.0);
        resources.set_warmup(warmup);
        resources.record(1024, 4096, 1.0);
        let markdown = render_markdown(
            &machine,
            "app.exe",
            1024,
            &launches,
            &resources,
            "fresh temporary settings (tab=processes)",
        );
        assert!(markdown.contains("| Warm-up private bytes (2 s) | — | — | 2.00 KiB |"));
        assert!(markdown.contains("| Warm-up working set | — | — | 4.00 KiB |"));
        assert!(markdown.contains("| Warm-up CPU (machine-normalized) | 3.000% | — | 4.000% |"));
        assert!(markdown.contains("| Private bytes | 1.00 KiB | — | 1.00 KiB |"));
    }
}
