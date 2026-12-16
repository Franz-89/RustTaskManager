//! Measures steady-state process and system sampling costs, with a breakdown.

use std::{
    io,
    time::{Duration, Instant},
};

use rtm_core::{
    nt::{AlignedBuffer, SYSTEM_PROCESS_INFORMATION, query_system_information},
    process::ProcessCollector,
    system::SystemCollector,
};

const WARMUP: usize = 10;
const SAMPLES: usize = 200;
const PARTS: [&str; 5] = ["cpu", "memory", "disk", "network", "gpu"];

fn main() -> io::Result<()> {
    // Optional first argument: pause in milliseconds between iterations (default 0).
    let pause = Duration::from_millis(
        std::env::args()
            .nth(1)
            .and_then(|arg| arg.parse().ok())
            .unwrap_or(0),
    );
    let mut processes = ProcessCollector::new();
    let mut system = SystemCollector::new();
    let mut raw_buffer = AlignedBuffer::default();
    for _ in 0..WARMUP {
        let sample = processes.sample()?;
        std::hint::black_box(system.sample(sample.elapsed));
        query_system_information(SYSTEM_PROCESS_INFORMATION, &mut raw_buffer)?;
    }

    let mut process_times = Vec::with_capacity(SAMPLES);
    let mut raw_times = Vec::with_capacity(SAMPLES);
    let mut system_times = Vec::with_capacity(SAMPLES);
    let mut part_times = vec![Vec::with_capacity(SAMPLES); PARTS.len()];
    let mut count = 0;
    for _ in 0..SAMPLES {
        let start = Instant::now();
        let sample = std::hint::black_box(processes.sample()?);
        process_times.push(start.elapsed());
        count = sample.process_count;
        drop(sample);

        // The bare native call on a warm, reused buffer: the floor of a process sample.
        let start = Instant::now();
        query_system_information(SYSTEM_PROCESS_INFORMATION, &mut raw_buffer)?;
        raw_times.push(start.elapsed());

        let start = Instant::now();
        let (stats, parts) = system.sample_timed(Duration::from_secs(1));
        std::hint::black_box(stats);
        system_times.push(start.elapsed());
        for (list, time) in part_times.iter_mut().zip(parts) {
            list.push(time);
        }
        std::thread::sleep(pause);
    }
    println!("{SAMPLES} samples after {WARMUP} warm-up iterations, {count} processes");
    print_times("Process total        ", &mut process_times);
    print_times("  raw native call    ", &mut raw_times);
    print_times("System total         ", &mut system_times);
    for (name, times) in PARTS.iter().zip(&mut part_times) {
        print_times(&format!("  {name:<18}"), times);
    }
    Ok(())
}

fn print_times(label: &str, times: &mut [Duration]) {
    times.sort_unstable();
    let micros = |time: Duration| time.as_secs_f64() * 1e6;
    let middle = times.len() / 2;
    let median = (micros(times[middle - 1]) + micros(times[middle])) / 2.0;
    let p99 = micros(times[times.len() * 99 / 100]);
    println!(
        "{label} min/median/p99/max: {:.0}/{median:.0}/{p99:.0}/{:.0} us",
        micros(times[0]),
        micros(times[times.len() - 1]),
    );
}
