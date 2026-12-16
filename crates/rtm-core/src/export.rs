//! Snapshot serialization to JSON and human-readable plain text.
//!
//! # JSON Schema (`schema_version = 1`)
//!
//! Top-level object returned by [`snapshot_to_json`]:
//! - `schema_version`: `u32` (currently `1`)
//! - `seq`: `u64` — snapshot sequence number
//! - `elapsed_ms`: `u64` — interval since the previous snapshot in milliseconds
//! - `mode`: `"full"` | `"system_only"`
//! - `cpu_percent_mode`: `"total"` | `"per_core"` — how the process `cpu_percent` values are scaled
//! - `system`: object
//!   - `uptime_ms`: `u64`
//!   - `process_count`: `u32`
//!   - `thread_count`: `u32`
//!   - `handle_count`: `u32`
//!   - `cpu`: `{ total_percent, kernel_percent, per_core_percent: [f32], current_mhz: u32|null, max_mhz: u32|null }`
//!   - `memory`: `{ physical_total_bytes, physical_available_bytes, commit_total_bytes, commit_limit_bytes, paged_pool_bytes, nonpaged_pool_bytes, compressed_bytes: u64|null, standby_bytes: u64|null, modified_bytes: u64|null, hard_faults_per_sec: f64|null }`
//!   - `disks`: `[{ name, read_bytes_per_sec, write_bytes_per_sec, active_percent }]`
//!   - `network`: `[{ name, received_bytes_per_sec, sent_bytes_per_sec, link_speed_bits_per_sec }]`
//!   - `gpus`: `[{ name, utilization_percent, dedicated_used_bytes, dedicated_total_bytes, shared_used_bytes, shared_total_bytes, temperature_celsius: f32|null, engines: [{ name, utilization_percent }] }]`
//! - `processes`: array of objects (in snapshot order, sorted by PID):
//!   - `pid`: `u32`
//!   - `create_time`: `u64` (Windows FILETIME ticks, 0 for Idle/System)
//!   - `parent_pid`: `u32`
//!   - `session_id`: `u32`
//!   - `name`: `string`
//!   - `cpu_percent`: `f32` (share of the whole machine; times the logical processor count when the
//!     export was made with per-core CPU percentages, see top-level `cpu_percent_mode`)
//!   - `cpu_time_ms`: `u64`
//!   - `private_bytes`: `u64`
//!   - `working_set_bytes`: `u64`
//!   - `peak_working_set_bytes`: `u64`
//!   - `handle_count`: `u32`
//!   - `thread_count`: `u32`
//!   - `suspended`: `bool`
//!   - `io`: `{ read_bytes, write_bytes, other_bytes, read_ops, write_ops, other_ops, read_bytes_per_sec, write_bytes_per_sec, other_bytes_per_sec }`
//!   - `gpu`: `null` | `{ utilization_percent, dedicated_bytes, shared_bytes }`
//!   - `window`: `null` | `{ title, hung }`
//!   - `details`: `null` | `{ image_path: string|null, command_line: string|null, package_full_name: string|null, description: string|null, company: string|null, version: string|null, signature: { status, signer: string|null }|null, complete: bool }`

use std::{fmt::Write as _, sync::Arc};

use crate::model::{
    CpuStats, DiskStats, GpuStats, MemoryStats, NetworkStats, ProcessDetails, ProcessKey,
    ProcessStats, SamplingMode, Signature, Snapshot, SystemStats,
};

const SCHEMA_VERSION: u32 = 1;

/// Appends `s` as a quoted, RFC 8259–escaped JSON string literal to `out`.
pub fn write_json_string(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Serializes a [`Snapshot`] and optional per-process [`ProcessDetails`] to UTF-8 JSON.
///
/// For each process, `details(process.key)` is consulted first; if it returns `None`,
/// `process.details` on the snapshot itself is used as a fallback.
pub fn snapshot_to_json(
    snapshot: &Snapshot,
    details: impl Fn(ProcessKey) -> Option<Arc<ProcessDetails>>,
) -> String {
    snapshot_to_json_with(snapshot, details, false)
}

/// Like [`snapshot_to_json`]; with `cpu_per_core` the process `cpu_percent` values are
/// multiplied by the logical processor count (100% = one fully used logical core).
pub fn snapshot_to_json_with(
    snapshot: &Snapshot,
    details: impl Fn(ProcessKey) -> Option<Arc<ProcessDetails>>,
    cpu_per_core: bool,
) -> String {
    let cpu_scale = snapshot.cpu_scale(cpu_per_core);
    let estimated = 1024 + snapshot.processes.len() * 320;
    let mut out = String::with_capacity(estimated);

    out.push_str("{\n");
    let _ = writeln!(out, "  \"schema_version\": {SCHEMA_VERSION},");
    let _ = writeln!(out, "  \"seq\": {},", snapshot.seq);
    let _ = writeln!(out, "  \"elapsed_ms\": {},", duration_ms(snapshot.elapsed));
    out.push_str("  \"mode\": ");
    write_json_string(
        &mut out,
        match snapshot.mode {
            SamplingMode::Full => "full",
            SamplingMode::SystemOnly => "system_only",
        },
    );
    out.push_str(",\n");
    let _ = writeln!(
        out,
        "  \"cpu_percent_mode\": \"{}\",",
        if cpu_per_core { "per_core" } else { "total" }
    );

    out.push_str("  \"system\": ");
    write_system_json(&mut out, &snapshot.system);
    out.push_str(",\n");

    out.push_str("  \"processes\": [");
    if !snapshot.processes.is_empty() {
        out.push('\n');
        for (idx, proc_stats) in snapshot.processes.iter().enumerate() {
            let resolved = details(proc_stats.key).or_else(|| proc_stats.details.clone());
            write_process_json(&mut out, proc_stats, resolved.as_deref(), cpu_scale);
            if idx + 1 < snapshot.processes.len() {
                out.push(',');
            }
            out.push('\n');
        }
        out.push_str("  ]");
    } else {
        out.push(']');
    }
    out.push_str("\n}\n");
    out
}

/// Formats a [`Snapshot`] and optional per-process [`ProcessDetails`] as plain text
/// suitable for console output or support reports.
///
/// For each process, `details(process.key)` is consulted first; if it returns `None`,
/// `process.details` on the snapshot itself is used as a fallback.
pub fn snapshot_to_text(
    snapshot: &Snapshot,
    details: impl Fn(ProcessKey) -> Option<Arc<ProcessDetails>>,
) -> String {
    snapshot_to_text_with(snapshot, details, false)
}

/// Like [`snapshot_to_text`]; with `cpu_per_core` the process CPU% column is multiplied by
/// the logical processor count (100% = one fully used logical core).
pub fn snapshot_to_text_with(
    snapshot: &Snapshot,
    details: impl Fn(ProcessKey) -> Option<Arc<ProcessDetails>>,
    cpu_per_core: bool,
) -> String {
    let cpu_scale = snapshot.cpu_scale(cpu_per_core);
    let mut out = String::with_capacity(1024 + snapshot.processes.len() * 120);
    let mode_label = match snapshot.mode {
        SamplingMode::Full => "full",
        SamplingMode::SystemOnly => "system_only",
    };

    let _ = writeln!(
        out,
        "RustTaskManager Snapshot (seq={}, elapsed={} ms, mode={mode_label})",
        snapshot.seq,
        duration_ms(snapshot.elapsed),
    );
    let _ = writeln!(
        out,
        "Uptime: {} | Processes: {} | Threads: {} | Handles: {}",
        format_uptime(snapshot.system.uptime),
        snapshot.system.process_count,
        snapshot.system.thread_count,
        snapshot.system.handle_count,
    );
    out.push('\n');

    write_cpu_text(&mut out, &snapshot.system.cpu);
    write_memory_text(&mut out, &snapshot.system.memory);
    write_disks_text(&mut out, &snapshot.system.disks);
    write_network_text(&mut out, &snapshot.system.network);
    write_gpus_text(&mut out, &snapshot.system.gpus);

    if snapshot.processes.is_empty() {
        out.push_str("Processes: (none)\n");
        return out;
    }

    let _ = writeln!(out, "Processes ({}):", snapshot.processes.len());
    let _ = writeln!(
        out,
        "{:>7}  {:>6}  {:>10}  {:>10}  {:>11}  {:>7}  {:>7}  NAME",
        "PID", "CPU%", "PRIVATE", "WORKING", "I/O/s", "THREADS", "HANDLES"
    );

    for proc_stats in &snapshot.processes {
        let resolved = details(proc_stats.key).or_else(|| proc_stats.details.clone());
        let io_total_rate = sanitize_f64(proc_stats.io_rates.read_bytes_per_sec)
            + sanitize_f64(proc_stats.io_rates.write_bytes_per_sec)
            + sanitize_f64(proc_stats.io_rates.other_bytes_per_sec);
        let cpu = sanitize_f32(proc_stats.cpu_percent * cpu_scale);
        let suspended = if proc_stats.suspended {
            " [suspended]"
        } else {
            ""
        };
        let path_suffix = resolved
            .as_deref()
            .and_then(|d| d.image_path.as_deref())
            .map(|p| format!("  ({p})"))
            .unwrap_or_default();

        let _ = writeln!(
            out,
            "{:>7}  {:>5.1}%  {:>10}  {:>10}  {:>11}  {:>7}  {:>7}  {}{}{}",
            proc_stats.key.pid,
            cpu,
            format_bytes(proc_stats.private_bytes),
            format_bytes(proc_stats.working_set),
            format_rate(io_total_rate),
            proc_stats.thread_count,
            proc_stats.handle_count,
            proc_stats.name,
            suspended,
            path_suffix,
        );
    }

    out
}

fn write_system_json(out: &mut String, system: &SystemStats) {
    out.push_str("{\n");
    let _ = writeln!(out, "    \"uptime_ms\": {},", duration_ms(system.uptime));
    let _ = writeln!(out, "    \"process_count\": {},", system.process_count);
    let _ = writeln!(out, "    \"thread_count\": {},", system.thread_count);
    let _ = writeln!(out, "    \"handle_count\": {},", system.handle_count);

    // CPU
    out.push_str("    \"cpu\": {\n");
    out.push_str("      \"total_percent\": ");
    write_json_f32(out, system.cpu.total_percent);
    out.push_str(",\n      \"kernel_percent\": ");
    write_json_f32(out, system.cpu.kernel_percent);
    out.push_str(",\n      \"per_core_percent\": [");
    for (idx, &core) in system.cpu.per_core_percent.iter().enumerate() {
        if idx > 0 {
            out.push_str(", ");
        }
        write_json_f32(out, core);
    }
    out.push_str("],\n      \"current_mhz\": ");
    write_json_opt_u32(out, system.cpu.current_mhz);
    out.push_str(",\n      \"max_mhz\": ");
    write_json_opt_u32(out, system.cpu.max_mhz);
    out.push_str("\n    },\n");

    // Memory
    let mem = &system.memory;
    out.push_str("    \"memory\": {\n");
    let _ = writeln!(
        out,
        "      \"physical_total_bytes\": {},",
        mem.physical_total
    );
    let _ = writeln!(
        out,
        "      \"physical_available_bytes\": {},",
        mem.physical_available
    );
    let _ = writeln!(out, "      \"commit_total_bytes\": {},", mem.commit_total);
    let _ = writeln!(out, "      \"commit_limit_bytes\": {},", mem.commit_limit);
    let _ = writeln!(out, "      \"paged_pool_bytes\": {},", mem.paged_pool);
    let _ = writeln!(out, "      \"nonpaged_pool_bytes\": {},", mem.nonpaged_pool);
    out.push_str("      \"compressed_bytes\": ");
    write_json_opt_u64(out, mem.compressed);
    out.push_str(",\n      \"standby_bytes\": ");
    write_json_opt_u64(out, mem.standby);
    out.push_str(",\n      \"modified_bytes\": ");
    write_json_opt_u64(out, mem.modified);
    out.push_str(",\n      \"hard_faults_per_sec\": ");
    write_json_opt_f64(out, mem.hard_faults_per_sec);
    out.push_str("\n    },\n");

    // Disks
    out.push_str("    \"disks\": [");
    if !system.disks.is_empty() {
        out.push('\n');
        for (idx, disk) in system.disks.iter().enumerate() {
            out.push_str("      { \"name\": ");
            write_json_string(out, &disk.name);
            out.push_str(", \"read_bytes_per_sec\": ");
            write_json_f64(out, disk.read_bytes_per_sec);
            out.push_str(", \"write_bytes_per_sec\": ");
            write_json_f64(out, disk.write_bytes_per_sec);
            out.push_str(", \"active_percent\": ");
            write_json_f32(out, disk.active_percent);
            out.push_str(" }");
            if idx + 1 < system.disks.len() {
                out.push(',');
            }
            out.push('\n');
        }
        out.push_str("    ],\n");
    } else {
        out.push_str("],\n");
    }

    // Network
    out.push_str("    \"network\": [");
    if !system.network.is_empty() {
        out.push('\n');
        for (idx, net) in system.network.iter().enumerate() {
            out.push_str("      { \"name\": ");
            write_json_string(out, &net.name);
            out.push_str(", \"received_bytes_per_sec\": ");
            write_json_f64(out, net.received_bytes_per_sec);
            out.push_str(", \"sent_bytes_per_sec\": ");
            write_json_f64(out, net.sent_bytes_per_sec);
            let _ = write!(
                out,
                ", \"link_speed_bits_per_sec\": {} }}",
                net.link_speed_bits_per_sec
            );
            if idx + 1 < system.network.len() {
                out.push(',');
            }
            out.push('\n');
        }
        out.push_str("    ],\n");
    } else {
        out.push_str("],\n");
    }

    // GPUs
    out.push_str("    \"gpus\": [");
    if !system.gpus.is_empty() {
        out.push('\n');
        for (idx, gpu) in system.gpus.iter().enumerate() {
            out.push_str("      {\n        \"name\": ");
            write_json_string(out, &gpu.name);
            out.push_str(",\n        \"utilization_percent\": ");
            write_json_f32(out, gpu.utilization_percent);
            let _ = writeln!(
                out,
                ",\n        \"dedicated_used_bytes\": {},",
                gpu.dedicated_used
            );
            let _ = writeln!(
                out,
                "        \"dedicated_total_bytes\": {},",
                gpu.dedicated_total
            );
            let _ = writeln!(out, "        \"shared_used_bytes\": {},", gpu.shared_used);
            let _ = writeln!(out, "        \"shared_total_bytes\": {},", gpu.shared_total);
            out.push_str("        \"temperature_celsius\": ");
            write_json_opt_f32(out, gpu.temperature_celsius);
            out.push_str(",\n        \"engines\": [");
            for (eidx, eng) in gpu.engines.iter().enumerate() {
                if eidx > 0 {
                    out.push_str(", ");
                }
                out.push_str("{ \"name\": ");
                write_json_string(out, &eng.name);
                out.push_str(", \"utilization_percent\": ");
                write_json_f32(out, eng.utilization_percent);
                out.push_str(" }");
            }
            out.push_str("]\n      }");
            if idx + 1 < system.gpus.len() {
                out.push(',');
            }
            out.push('\n');
        }
        out.push_str("    ]\n");
    } else {
        out.push_str("]\n");
    }

    out.push_str("  }");
}

fn write_process_json(
    out: &mut String,
    proc_stats: &ProcessStats,
    details: Option<&ProcessDetails>,
    cpu_scale: f32,
) {
    out.push_str("    {\n");
    let _ = writeln!(out, "      \"pid\": {},", proc_stats.key.pid);
    let _ = writeln!(
        out,
        "      \"create_time\": {},",
        proc_stats.key.create_time
    );
    let _ = writeln!(out, "      \"parent_pid\": {},", proc_stats.parent_pid);
    let _ = writeln!(out, "      \"session_id\": {},", proc_stats.session_id);
    out.push_str("      \"name\": ");
    write_json_string(out, &proc_stats.name);
    out.push_str(",\n      \"cpu_percent\": ");
    write_json_f32(out, proc_stats.cpu_percent * cpu_scale);
    let _ = writeln!(
        out,
        ",\n      \"cpu_time_ms\": {},",
        duration_ms(proc_stats.cpu_time)
    );
    let _ = writeln!(
        out,
        "      \"private_bytes\": {},",
        proc_stats.private_bytes
    );
    let _ = writeln!(
        out,
        "      \"working_set_bytes\": {},",
        proc_stats.working_set
    );
    let _ = writeln!(
        out,
        "      \"peak_working_set_bytes\": {},",
        proc_stats.peak_working_set
    );
    let _ = writeln!(out, "      \"handle_count\": {},", proc_stats.handle_count);
    let _ = writeln!(out, "      \"thread_count\": {},", proc_stats.thread_count);
    let _ = writeln!(out, "      \"suspended\": {},", proc_stats.suspended);

    // I/O
    out.push_str("      \"io\": {\n");
    let _ = writeln!(
        out,
        "        \"read_bytes\": {},",
        proc_stats.io_total.read_bytes
    );
    let _ = writeln!(
        out,
        "        \"write_bytes\": {},",
        proc_stats.io_total.write_bytes
    );
    let _ = writeln!(
        out,
        "        \"other_bytes\": {},",
        proc_stats.io_total.other_bytes
    );
    let _ = writeln!(
        out,
        "        \"read_ops\": {},",
        proc_stats.io_total.read_ops
    );
    let _ = writeln!(
        out,
        "        \"write_ops\": {},",
        proc_stats.io_total.write_ops
    );
    let _ = writeln!(
        out,
        "        \"other_ops\": {},",
        proc_stats.io_total.other_ops
    );
    out.push_str("        \"read_bytes_per_sec\": ");
    write_json_f64(out, proc_stats.io_rates.read_bytes_per_sec);
    out.push_str(",\n        \"write_bytes_per_sec\": ");
    write_json_f64(out, proc_stats.io_rates.write_bytes_per_sec);
    out.push_str(",\n        \"other_bytes_per_sec\": ");
    write_json_f64(out, proc_stats.io_rates.other_bytes_per_sec);
    out.push_str("\n      },\n");

    // GPU
    out.push_str("      \"gpu\": ");
    if let Some(gpu) = &proc_stats.gpu {
        out.push_str("{ \"utilization_percent\": ");
        write_json_f32(out, gpu.utilization_percent);
        let _ = write!(
            out,
            ", \"dedicated_bytes\": {}, \"shared_bytes\": {} }}",
            gpu.dedicated_bytes, gpu.shared_bytes
        );
    } else {
        out.push_str("null");
    }
    out.push_str(",\n");

    // Window
    out.push_str("      \"window\": ");
    if let Some(win) = &proc_stats.window {
        out.push_str("{ \"title\": ");
        write_json_string(out, &win.title);
        let _ = write!(out, ", \"hung\": {} }}", win.hung);
    } else {
        out.push_str("null");
    }
    out.push_str(",\n");

    // Details
    out.push_str("      \"details\": ");
    if let Some(d) = details {
        out.push_str("{\n        \"image_path\": ");
        write_json_opt_str(out, d.image_path.as_deref());
        out.push_str(",\n        \"command_line\": ");
        write_json_opt_str(out, d.command_line.as_deref());
        out.push_str(",\n        \"package_full_name\": ");
        write_json_opt_str(out, d.package_full_name.as_deref());
        let file = d.file_info.as_deref();
        out.push_str(",\n        \"description\": ");
        write_json_opt_str(out, file.and_then(|f| f.description.as_deref()));
        out.push_str(",\n        \"company\": ");
        write_json_opt_str(out, file.and_then(|f| f.company.as_deref()));
        out.push_str(",\n        \"version\": ");
        write_json_opt_str(out, file.and_then(|f| f.version.as_deref()));
        out.push_str(",\n        \"signature\": ");
        match file.map(|f| &f.signature) {
            Some(sig) => write_signature_json(out, sig),
            None => out.push_str("null"),
        }
        let _ = writeln!(out, ",\n        \"complete\": {}", d.complete);
        out.push_str("      }\n");
    } else {
        out.push_str("null\n");
    }

    out.push_str("    }");
}

fn write_signature_json(out: &mut String, sig: &Signature) {
    out.push_str("{ \"status\": ");
    match sig {
        Signature::Pending => out.push_str("\"pending\", \"signer\": null }"),
        Signature::Unsigned => out.push_str("\"unsigned\", \"signer\": null }"),
        Signature::Invalid => out.push_str("\"invalid\", \"signer\": null }"),
        Signature::Unknown => out.push_str("\"unknown\", \"signer\": null }"),
        Signature::Signed { signer } => {
            out.push_str("\"signed\", \"signer\": ");
            write_json_string(out, signer);
            out.push_str(" }");
        }
    }
}

fn write_json_opt_str(out: &mut String, value: Option<&str>) {
    match value {
        Some(s) => write_json_string(out, s),
        None => out.push_str("null"),
    }
}

fn write_json_opt_u32(out: &mut String, value: Option<u32>) {
    match value {
        Some(v) => {
            let _ = write!(out, "{v}");
        }
        None => out.push_str("null"),
    }
}

fn write_json_opt_u64(out: &mut String, value: Option<u64>) {
    match value {
        Some(v) => {
            let _ = write!(out, "{v}");
        }
        None => out.push_str("null"),
    }
}

fn write_json_opt_f32(out: &mut String, value: Option<f32>) {
    match value.filter(|v| v.is_finite()) {
        Some(v) => write_json_f32(out, v),
        None => out.push_str("null"),
    }
}

fn write_json_opt_f64(out: &mut String, value: Option<f64>) {
    match value.filter(|v| v.is_finite()) {
        Some(v) => write_json_f64(out, v),
        None => out.push_str("null"),
    }
}

fn sanitize_f32(v: f32) -> f32 {
    if !v.is_finite() || v == 0.0 { 0.0 } else { v }
}

fn sanitize_f64(v: f64) -> f64 {
    if !v.is_finite() || v == 0.0 { 0.0 } else { v }
}

fn write_json_f32(out: &mut String, v: f32) {
    let clean = sanitize_f32(v);
    let _ = write!(out, "{clean:.2}");
}

fn write_json_f64(out: &mut String, v: f64) {
    let clean = sanitize_f64(v);
    let _ = write!(out, "{clean:.2}");
}

fn duration_ms(d: std::time::Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

fn write_cpu_text(out: &mut String, cpu: &CpuStats) {
    let _ = write!(
        out,
        "CPU: {:.1}% total ({:.1}% kernel), {} logical cores",
        sanitize_f32(cpu.total_percent),
        sanitize_f32(cpu.kernel_percent),
        cpu.per_core_percent.len(),
    );
    match (cpu.current_mhz, cpu.max_mhz) {
        (Some(cur), Some(max)) => {
            let _ = writeln!(out, ", {cur} / {max} MHz");
        }
        (Some(cur), None) => {
            let _ = writeln!(out, ", {cur} MHz");
        }
        (None, Some(max)) => {
            let _ = writeln!(out, ", max {max} MHz");
        }
        (None, None) => out.push('\n'),
    }
}

fn write_memory_text(out: &mut String, mem: &MemoryStats) {
    let used = mem.physical_total.saturating_sub(mem.physical_available);
    let _ = writeln!(
        out,
        "Memory: {} / {} used ({} available) | Commit: {} / {}",
        format_bytes(used),
        format_bytes(mem.physical_total),
        format_bytes(mem.physical_available),
        format_bytes(mem.commit_total),
        format_bytes(mem.commit_limit),
    );
    let _ = write!(
        out,
        "  Pools: paged {}, nonpaged {}",
        format_bytes(mem.paged_pool),
        format_bytes(mem.nonpaged_pool),
    );
    if let Some(compressed) = mem.compressed {
        let _ = write!(out, " | Compressed: {}", format_bytes(compressed));
    }
    if let Some(faults) = mem.hard_faults_per_sec.filter(|v| v.is_finite()) {
        let _ = write!(out, " | Hard faults: {:.1}/s", sanitize_f64(faults));
    }
    out.push('\n');
}

fn write_disks_text(out: &mut String, disks: &[DiskStats]) {
    if disks.is_empty() {
        return;
    }
    out.push_str("Disks:\n");
    for d in disks {
        let _ = writeln!(
            out,
            "  {}: active {:.1}%, read {}, write {}",
            d.name,
            sanitize_f32(d.active_percent),
            format_rate(sanitize_f64(d.read_bytes_per_sec)),
            format_rate(sanitize_f64(d.write_bytes_per_sec)),
        );
    }
}

fn write_network_text(out: &mut String, network: &[NetworkStats]) {
    if network.is_empty() {
        return;
    }
    out.push_str("Network:\n");
    for n in network {
        let _ = writeln!(
            out,
            "  {}: recv {}, sent {} (link {} Mbps)",
            n.name,
            format_rate(sanitize_f64(n.received_bytes_per_sec)),
            format_rate(sanitize_f64(n.sent_bytes_per_sec)),
            n.link_speed_bits_per_sec / 1_000_000,
        );
    }
}

fn write_gpus_text(out: &mut String, gpus: &[GpuStats]) {
    if gpus.is_empty() {
        return;
    }
    out.push_str("GPUs:\n");
    for g in gpus {
        let _ = write!(
            out,
            "  {}: {:.1}%, dedicated {} / {}, shared {} / {}",
            g.name,
            sanitize_f32(g.utilization_percent),
            format_bytes(g.dedicated_used),
            format_bytes(g.dedicated_total),
            format_bytes(g.shared_used),
            format_bytes(g.shared_total),
        );
        if let Some(temp) = g.temperature_celsius.filter(|v| v.is_finite()) {
            let _ = write!(out, ", {:.1} C", sanitize_f32(temp));
        }
        out.push('\n');
    }
}

fn format_uptime(uptime: std::time::Duration) -> String {
    let total_secs = uptime.as_secs();
    let days = total_secs / 86_400;
    let hours = (total_secs % 86_400) / 3_600;
    let mins = (total_secs % 3_600) / 60;
    let secs = total_secs % 60;
    if days > 0 {
        format!("{days}d {hours:02}:{mins:02}:{secs:02}")
    } else {
        format!("{hours:02}:{mins:02}:{secs:02}")
    }
}

fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.1} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

fn format_rate(bytes_per_sec: f64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    let rate = bytes_per_sec.max(0.0);
    if rate >= GIB {
        format!("{:.1} GiB/s", rate / GIB)
    } else if rate >= MIB {
        format!("{:.1} MiB/s", rate / MIB)
    } else if rate >= KIB {
        format!("{:.1} KiB/s", rate / KIB)
    } else {
        format!("{rate:.0} B/s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        FileInfo, GpuEngineStats, GpuProcessStats, IoCounters, IoRates, WindowInfo,
    };
    use std::time::{Duration, Instant};

    /// Minimal strict RFC 8259 JSON parser used by tests to validate emitted JSON.
    #[derive(Debug, PartialEq)]
    enum JsonValue {
        Null,
        Bool(bool),
        Number(f64),
        Str(String),
        Array(Vec<JsonValue>),
        Object(Vec<(String, JsonValue)>),
    }

    impl JsonValue {
        fn get(&self, key: &str) -> Option<&JsonValue> {
            match self {
                JsonValue::Object(entries) => {
                    entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
                }
                _ => None,
            }
        }

        fn as_str(&self) -> Option<&str> {
            match self {
                JsonValue::Str(s) => Some(s),
                _ => None,
            }
        }

        fn as_array(&self) -> Option<&[JsonValue]> {
            match self {
                JsonValue::Array(items) => Some(items),
                _ => None,
            }
        }
    }

    struct Parser<'a> {
        bytes: &'a [u8],
        pos: usize,
    }

    impl<'a> Parser<'a> {
        fn parse(input: &'a str) -> Result<JsonValue, String> {
            let mut p = Self {
                bytes: input.as_bytes(),
                pos: 0,
            };
            p.skip_ws();
            let val = p.parse_value()?;
            p.skip_ws();
            if p.pos != p.bytes.len() {
                return Err(format!("trailing bytes at {}", p.pos));
            }
            Ok(val)
        }

        fn skip_ws(&mut self) {
            while let Some(&b) = self.bytes.get(self.pos) {
                if matches!(b, b' ' | b'\n' | b'\r' | b'\t') {
                    self.pos += 1;
                } else {
                    break;
                }
            }
        }

        fn parse_value(&mut self) -> Result<JsonValue, String> {
            self.skip_ws();
            let &b = self
                .bytes
                .get(self.pos)
                .ok_or_else(|| "unexpected EOF".to_string())?;
            match b {
                b'{' => self.parse_object(),
                b'[' => self.parse_array(),
                b'"' => self.parse_string().map(JsonValue::Str),
                b't' => self.expect_literal(b"true", JsonValue::Bool(true)),
                b'f' => self.expect_literal(b"false", JsonValue::Bool(false)),
                b'n' => self.expect_literal(b"null", JsonValue::Null),
                b'-' | b'0'..=b'9' => self.parse_number(),
                _ => Err(format!("unexpected byte 0x{b:02x} at {}", self.pos)),
            }
        }

        fn expect_literal(&mut self, lit: &[u8], val: JsonValue) -> Result<JsonValue, String> {
            if self.bytes.get(self.pos..self.pos + lit.len()) == Some(lit) {
                self.pos += lit.len();
                Ok(val)
            } else {
                Err(format!("expected literal at {}", self.pos))
            }
        }

        fn parse_object(&mut self) -> Result<JsonValue, String> {
            self.pos += 1; // '{'
            let mut entries = Vec::new();
            self.skip_ws();
            if self.bytes.get(self.pos) == Some(&b'}') {
                self.pos += 1;
                return Ok(JsonValue::Object(entries));
            }
            loop {
                self.skip_ws();
                let key = self.parse_string()?;
                self.skip_ws();
                if self.bytes.get(self.pos) != Some(&b':') {
                    return Err(format!("expected ':' at {}", self.pos));
                }
                self.pos += 1;
                let value = self.parse_value()?;
                entries.push((key, value));
                self.skip_ws();
                match self.bytes.get(self.pos) {
                    Some(&b',') => self.pos += 1,
                    Some(&b'}') => {
                        self.pos += 1;
                        return Ok(JsonValue::Object(entries));
                    }
                    _ => return Err(format!("expected ',' or '}}' at {}", self.pos)),
                }
            }
        }

        fn parse_array(&mut self) -> Result<JsonValue, String> {
            self.pos += 1; // '['
            let mut items = Vec::new();
            self.skip_ws();
            if self.bytes.get(self.pos) == Some(&b']') {
                self.pos += 1;
                return Ok(JsonValue::Array(items));
            }
            loop {
                items.push(self.parse_value()?);
                self.skip_ws();
                match self.bytes.get(self.pos) {
                    Some(&b',') => self.pos += 1,
                    Some(&b']') => {
                        self.pos += 1;
                        return Ok(JsonValue::Array(items));
                    }
                    _ => return Err(format!("expected ',' or ']' at {}", self.pos)),
                }
            }
        }

        fn parse_string(&mut self) -> Result<String, String> {
            if self.bytes.get(self.pos) != Some(&b'"') {
                return Err(format!("expected '\"' at {}", self.pos));
            }
            self.pos += 1;
            let mut out = String::new();
            while self.pos < self.bytes.len() {
                let b = self.bytes[self.pos];
                if b < 0x20 {
                    return Err(format!("unescaped control byte 0x{b:02x} at {}", self.pos));
                }
                if b == b'"' {
                    self.pos += 1;
                    return Ok(out);
                }
                if b == b'\\' {
                    self.pos += 1;
                    let esc = *self
                        .bytes
                        .get(self.pos)
                        .ok_or_else(|| "unterminated escape".to_string())?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\x08'),
                        b'f' => out.push('\x0c'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let hex = self
                                .bytes
                                .get(self.pos..self.pos + 4)
                                .ok_or_else(|| "short unicode escape".to_string())?;
                            let s = std::str::from_utf8(hex).map_err(|e| e.to_string())?;
                            let code = u32::from_str_radix(s, 16).map_err(|e| e.to_string())?;
                            let ch = char::from_u32(code)
                                .ok_or_else(|| format!("invalid codepoint {code}"))?;
                            out.push(ch);
                            self.pos += 4;
                        }
                        _ => return Err(format!("invalid escape \\{}", esc as char)),
                    }
                } else {
                    let rest =
                        std::str::from_utf8(&self.bytes[self.pos..]).map_err(|e| e.to_string())?;
                    let ch = rest.chars().next().ok_or_else(|| "empty".to_string())?;
                    out.push(ch);
                    self.pos += ch.len_utf8();
                }
            }
            Err("unterminated string".to_string())
        }

        fn parse_number(&mut self) -> Result<JsonValue, String> {
            let start = self.pos;
            if self.bytes.get(self.pos) == Some(&b'-') {
                self.pos += 1;
            }
            while matches!(self.bytes.get(self.pos), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
            if self.bytes.get(self.pos) == Some(&b'.') {
                self.pos += 1;
                while matches!(self.bytes.get(self.pos), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            if matches!(self.bytes.get(self.pos), Some(b'e' | b'E')) {
                self.pos += 1;
                if matches!(self.bytes.get(self.pos), Some(b'+' | b'-')) {
                    self.pos += 1;
                }
                while matches!(self.bytes.get(self.pos), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            let slice =
                std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|e| e.to_string())?;
            let num: f64 = slice
                .parse()
                .map_err(|e: std::num::ParseFloatError| e.to_string())?;
            Ok(JsonValue::Number(num))
        }
    }

    #[test]
    fn write_json_string_escapes_special_control_and_preserves_unicode() {
        let tricky = "quote\" slash\\ bs\x08 ff\x0c nl\n cr\r tab\t nul\0 ctrl\x1f café 日本語 🚀";
        let mut out = String::new();
        write_json_string(&mut out, tricky);
        assert_eq!(
            out,
            "\"quote\\\" slash\\\\ bs\\b ff\\f nl\\n cr\\r tab\\t nul\\u0000 ctrl\\u001f café 日本語 🚀\""
        );
        let parsed = Parser::parse(&out).expect("valid JSON string");
        assert_eq!(parsed.as_str(), Some(tricky));
    }

    fn sample_snapshot() -> Snapshot {
        let key1 = ProcessKey {
            pid: 100,
            create_time: 133_800_000_000_000_000,
        };
        let key2 = ProcessKey {
            pid: 200,
            create_time: 133_800_000_000_000_500,
        };
        let embedded_details = Arc::new(ProcessDetails {
            image_path: Some(Arc::from(r#"C:\Apps\tricky "dir"\app.exe"#)),
            command_line: Some(Arc::from("\"app.exe\" --flag\tval\n")),
            file_info: Some(Arc::new(FileInfo {
                description: Some(Arc::from("Test App — café")),
                company: Some(Arc::from("Acme\\Corp")),
                version: Some(Arc::from("1.2.3.4")),
                icon: None,
                signature: Signature::Signed {
                    signer: Arc::from("Acme \"Root\" CA"),
                },
            })),
            package_full_name: None,
            complete: true,
        });

        Snapshot {
            seq: 7,
            taken_at: Instant::now(),
            elapsed: Duration::from_millis(500),
            mode: SamplingMode::Full,
            system: SystemStats {
                cpu: CpuStats {
                    total_percent: 23.45,
                    kernel_percent: 5.5,
                    per_core_percent: Box::from([10.0, 36.9]),
                    current_mhz: Some(3600),
                    max_mhz: Some(4200),
                },
                memory: MemoryStats {
                    physical_total: 16 * 1024 * 1024 * 1024,
                    physical_available: 8 * 1024 * 1024 * 1024,
                    commit_total: 10 * 1024 * 1024 * 1024,
                    commit_limit: 20 * 1024 * 1024 * 1024,
                    paged_pool: 512 * 1024 * 1024,
                    nonpaged_pool: 256 * 1024 * 1024,
                    compressed: Some(128 * 1024 * 1024),
                    standby: None,
                    modified: Some(64 * 1024 * 1024),
                    hard_faults_per_sec: Some(f64::NAN),
                    pagefile_used: 0,
                    pagefile_peak: 0,
                    pagefile_total: 0,
                },
                disks: Box::from([DiskStats {
                    name: Arc::from("0 C:"),
                    read_bytes_per_sec: 2_097_152.0,
                    write_bytes_per_sec: 1_048_576.0,
                    active_percent: 4.2,
                }]),
                network: Box::from([NetworkStats {
                    name: Arc::from("Wi-Fi \"5G\""),
                    received_bytes_per_sec: 4096.0,
                    sent_bytes_per_sec: 512.0,
                    link_speed_bits_per_sec: 1_000_000_000,
                }]),
                gpus: Box::from([GpuStats {
                    name: Arc::from("Test GPU"),
                    utilization_percent: 12.5,
                    engines: Box::from([GpuEngineStats {
                        name: Arc::from("3D"),
                        utilization_percent: 12.5,
                    }]),
                    dedicated_used: 512 * 1024 * 1024,
                    dedicated_total: 4 * 1024 * 1024 * 1024,
                    shared_used: 128 * 1024 * 1024,
                    shared_total: 8 * 1024 * 1024 * 1024,
                    temperature_celsius: Some(55.5),
                }]),
                process_count: 2,
                thread_count: 10,
                handle_count: 250,
                uptime: Duration::from_secs(90_061),
            },
            processes: vec![
                ProcessStats {
                    key: key1,
                    parent_pid: 4,
                    session_id: 1,
                    name: Arc::from("weird\"name\\x\x01café.exe"),
                    cpu_time: Duration::from_millis(1234),
                    cpu_percent: 15.25,
                    private_bytes: 50 * 1024 * 1024,
                    working_set: 80 * 1024 * 1024,
                    peak_working_set: 90 * 1024 * 1024,
                    handle_count: 200,
                    thread_count: 8,
                    suspended: false,
                    io_total: IoCounters {
                        read_bytes: 1000,
                        write_bytes: 2000,
                        other_bytes: 300,
                        read_ops: 10,
                        write_ops: 20,
                        other_ops: 3,
                    },
                    io_rates: IoRates {
                        read_bytes_per_sec: 500.0,
                        write_bytes_per_sec: f64::INFINITY,
                        other_bytes_per_sec: -0.0,
                    },
                    gpu: Some(GpuProcessStats {
                        utilization_percent: 3.5,
                        dedicated_bytes: 1024,
                        shared_bytes: 2048,
                    }),
                    window: Some(WindowInfo {
                        hwnd: 42,
                        title: Arc::from("Doc \"A\" — 日本語"),
                        hung: true,
                    }),
                    details: Some(embedded_details),
                    app_root: key1,
                },
                ProcessStats {
                    key: key2,
                    parent_pid: 100,
                    session_id: 1,
                    name: Arc::from("worker.exe"),
                    cpu_time: Duration::from_millis(10),
                    cpu_percent: f32::NAN,
                    private_bytes: 2048,
                    working_set: 4096,
                    peak_working_set: 4096,
                    handle_count: 50,
                    thread_count: 2,
                    suspended: true,
                    io_total: IoCounters::default(),
                    io_rates: IoRates::default(),
                    gpu: None,
                    window: None,
                    details: None,
                    app_root: key1,
                },
            ],
            started: Vec::new(),
            exited: Vec::new(),
        }
    }

    #[test]
    fn snapshot_to_json_is_valid_and_honors_details_callback_and_fallback() {
        let snap = sample_snapshot();
        let key2 = snap.processes[1].key;
        let override_details = Arc::new(ProcessDetails {
            image_path: Some(Arc::from(r"C:\override\worker.exe")),
            command_line: None,
            file_info: Some(Arc::new(FileInfo {
                description: None,
                company: None,
                version: None,
                icon: None,
                signature: Signature::Unsigned,
            })),
            package_full_name: Some(Arc::from("Pkg.Worker_1.0")),
            complete: false,
        });

        let json = snapshot_to_json(&snap, |k| {
            if k == key2 {
                Some(Arc::clone(&override_details))
            } else {
                None
            }
        });

        let root = Parser::parse(&json).unwrap_or_else(|err| panic!("invalid JSON: {err}\n{json}"));
        assert_eq!(root.get("schema_version"), Some(&JsonValue::Number(1.0)));
        assert_eq!(root.get("seq"), Some(&JsonValue::Number(7.0)));
        assert_eq!(root.get("elapsed_ms"), Some(&JsonValue::Number(500.0)));
        assert_eq!(root.get("mode").and_then(JsonValue::as_str), Some("full"));

        let system = root.get("system").unwrap();
        assert_eq!(
            system.get("memory").unwrap().get("hard_faults_per_sec"),
            Some(&JsonValue::Null)
        );
        assert_eq!(
            system.get("network").unwrap().as_array().unwrap()[0]
                .get("name")
                .and_then(JsonValue::as_str),
            Some("Wi-Fi \"5G\"")
        );

        let procs = root.get("processes").unwrap().as_array().unwrap();
        assert_eq!(procs.len(), 2);

        // Process 0 fell back to snapshot.processes[0].details and sanitized infinity/-0.0.
        assert_eq!(
            procs[0].get("name").and_then(JsonValue::as_str),
            Some("weird\"name\\x\x01café.exe")
        );
        assert_eq!(
            procs[0]
                .get("window")
                .unwrap()
                .get("title")
                .and_then(JsonValue::as_str),
            Some("Doc \"A\" — 日本語")
        );
        assert_eq!(
            procs[0]
                .get("details")
                .unwrap()
                .get("image_path")
                .and_then(JsonValue::as_str),
            Some(r#"C:\Apps\tricky "dir"\app.exe"#)
        );
        assert_eq!(
            procs[0]
                .get("details")
                .unwrap()
                .get("signature")
                .unwrap()
                .get("signer")
                .and_then(JsonValue::as_str),
            Some("Acme \"Root\" CA")
        );
        assert_eq!(
            procs[0].get("io").unwrap().get("write_bytes_per_sec"),
            Some(&JsonValue::Number(0.0))
        );

        // Process 1 used the callback override and sanitized NaN cpu_percent.
        assert_eq!(procs[1].get("cpu_percent"), Some(&JsonValue::Number(0.0)));
        assert_eq!(
            procs[1]
                .get("details")
                .unwrap()
                .get("image_path")
                .and_then(JsonValue::as_str),
            Some(r"C:\override\worker.exe")
        );
        assert_eq!(
            procs[1]
                .get("details")
                .unwrap()
                .get("signature")
                .unwrap()
                .get("status")
                .and_then(JsonValue::as_str),
            Some("unsigned")
        );
    }

    #[test]
    fn snapshot_to_text_contains_system_and_process_sections() {
        let snap = sample_snapshot();
        let text = snapshot_to_text(&snap, |_| None);
        assert!(text.contains("RustTaskManager Snapshot (seq=7, elapsed=500 ms, mode=full)"));
        assert!(text.contains("Uptime: 1d 01:01:01"));
        assert!(text.contains("CPU: 23.5% total (5.5% kernel), 2 logical cores, 3600 / 4200 MHz"));
        assert!(text.contains("Memory: 8.0 GiB / 16.0 GiB used"));
        assert!(text.contains("Disks:\n  0 C:"));
        assert!(text.contains("Network:\n  Wi-Fi \"5G\":"));
        assert!(text.contains("GPUs:\n  Test GPU: 12.5%"));
        assert!(text.contains("Processes (2):"));
        assert!(text.contains("worker.exe [suspended]"));
        assert!(text.contains(r#"C:\Apps\tricky "dir"\app.exe"#));
    }

    #[test]
    fn system_only_empty_snapshot_exports_cleanly() {
        let snap = Snapshot {
            seq: 1,
            taken_at: Instant::now(),
            elapsed: Duration::ZERO,
            mode: SamplingMode::SystemOnly,
            system: SystemStats::default(),
            processes: Vec::new(),
            started: Vec::new(),
            exited: Vec::new(),
        };
        let json = snapshot_to_json(&snap, |_| None);
        let root = Parser::parse(&json).expect("valid JSON");
        assert_eq!(
            root.get("mode").and_then(JsonValue::as_str),
            Some("system_only")
        );
        assert!(
            root.get("processes")
                .unwrap()
                .as_array()
                .unwrap()
                .is_empty()
        );

        let text = snapshot_to_text(&snap, |_| None);
        assert!(text.contains("mode=system_only"));
        assert!(text.contains("Processes: (none)"));
    }
}
