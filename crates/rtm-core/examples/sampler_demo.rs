//! Runs [`rtm_core::sampler::Sampler`] at 1 s intervals for 10 s and prints per-tick stats.

use std::{
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use rtm_core::{
    model::SamplingMode,
    sampler::{Sampler, SamplerConfig},
};

fn main() {
    let (tx, rx) = mpsc::channel();
    let sampler = Sampler::start(SamplerConfig {
        interval: Some(Duration::from_secs(1)),
        mode: SamplingMode::Full,
        process_gpu: false,
        notify: Some(Arc::new(move |seq| {
            let _ = tx.send(seq);
        })),
    });

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut last_seq = 0;

    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        match rx.recv_timeout(remaining) {
            Ok(_) => {
                let Some(snap) = sampler.latest() else {
                    continue;
                };
                if snap.seq <= last_seq {
                    continue;
                }
                last_seq = snap.seq;

                let tick_ms = sampler.last_tick_duration().as_secs_f64() * 1e3;
                let details_complete = snap
                    .processes
                    .iter()
                    .filter(|p| p.details.as_deref().is_some_and(|d| d.complete))
                    .count();
                let with_window = snap.processes.iter().filter(|p| p.window.is_some()).count();

                // Rank real processes by CPU % (excluding PID 0, System Idle Process).
                let mut by_cpu: Vec<_> = snap.processes.iter().filter(|p| p.key.pid != 0).collect();
                by_cpu.sort_unstable_by(|a, b| {
                    b.cpu_percent
                        .total_cmp(&a.cpu_percent)
                        .then_with(|| a.key.pid.cmp(&b.key.pid))
                });

                println!(
                    "seq={:<2} elapsed={:.2}s tick={:.2}ms procs={} cpu={:.1}% details_complete={} windows={}",
                    snap.seq,
                    snap.elapsed.as_secs_f64(),
                    tick_ms,
                    snap.processes.len(),
                    snap.system.cpu.total_percent,
                    details_complete,
                    with_window,
                );
                print!("  top 5 CPU:");
                for proc_stats in by_cpu.into_iter().take(5) {
                    print!(
                        " {} (pid {}, {:.1}%)",
                        proc_stats.name, proc_stats.key.pid, proc_stats.cpu_percent
                    );
                }
                println!();
            }
            Err(_) => break,
        }
    }
}
