//! Implementation of CLI subcommands (`list`, `kill`, `who-uses`, `port`, `export`).

use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
    fmt::Write as _,
    fs, io,
    path::Path,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use rtm_core::{
    actions,
    apps::{assign_app_roots, main_windows},
    details::DetailsWorker,
    export::{snapshot_to_json_with, snapshot_to_text_with, write_json_string},
    files::{FileUser, FileUserKind, file_users},
    model::{ProcessKey, ProcessStats, SamplingMode, Snapshot},
    ports::{PortOwner, Protocol, TcpState, port_owners},
    process::ProcessCollector,
    system::{SystemCollector, compressed_bytes},
};

use super::{
    EXIT_ERROR, EXIT_OK,
    args::{ExportArgs, KillArgs, KillTarget, ListArgs, PortArgs, SortBy, WhoUsesArgs},
    console::CliIo,
};

/// Sampling interval between baseline and measurement snapshots for CPU/IO rates.
const RATE_SAMPLE_DELAY: Duration = Duration::from_millis(500);

/// Sorts and optionally truncates a slice of processes according to `sort` and `top`.
pub fn select_and_sort_processes(
    processes: &[ProcessStats],
    sort: SortBy,
    top: Option<usize>,
    include_idle: bool,
) -> Vec<&ProcessStats> {
    let mut rows: Vec<&ProcessStats> = processes
        .iter()
        .filter(|p| include_idle || p.key.pid != 0)
        .collect();
    rows.sort_by(|a, b| compare_processes(a, b, sort));
    if let Some(limit) = top {
        rows.truncate(limit);
    }
    rows
}

fn compare_processes(a: &ProcessStats, b: &ProcessStats, sort: SortBy) -> Ordering {
    match sort {
        SortBy::Cpu => sanitize_f32(b.cpu_percent)
            .total_cmp(&sanitize_f32(a.cpu_percent))
            .then_with(|| b.private_bytes.cmp(&a.private_bytes))
            .then_with(|| a.key.pid.cmp(&b.key.pid)),
        SortBy::Mem => b
            .private_bytes
            .cmp(&a.private_bytes)
            .then_with(|| b.working_set.cmp(&a.working_set))
            .then_with(|| a.key.pid.cmp(&b.key.pid)),
        SortBy::Io => total_io_rate(b)
            .total_cmp(&total_io_rate(a))
            .then_with(|| a.key.pid.cmp(&b.key.pid)),
        SortBy::Name => compare_ascii_ci(&a.name, &b.name).then_with(|| a.key.pid.cmp(&b.key.pid)),
        SortBy::Pid => a.key.pid.cmp(&b.key.pid),
    }
}

fn compare_ascii_ci(a: &str, b: &str) -> Ordering {
    let mut ia = a.bytes().map(|c| c.to_ascii_lowercase());
    let mut ib = b.bytes().map(|c| c.to_ascii_lowercase());
    loop {
        match (ia.next(), ib.next()) {
            (Some(ca), Some(cb)) => {
                let ord = ca.cmp(&cb);
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (None, None) => return a.cmp(b),
        }
    }
}

/// Returns `true` when `process_name` matches `query` (Windows ordinal case-insensitive
/// comparison). A query that ends in `.exe` is a full image name and matches only that
/// name (`worker.exe` does not match `worker.exe.exe`); any other query may omit the
/// extension.
pub fn matches_process_name(process_name: &str, query: &str) -> bool {
    if actions::names_equal_ignore_case(process_name, query) {
        return true;
    }
    if strip_exe_suffix(query).is_some() {
        return false;
    }
    strip_exe_suffix(process_name).is_some_and(|stem| actions::names_equal_ignore_case(stem, query))
}

fn strip_exe_suffix(name: &str) -> Option<&str> {
    let len = name.len();
    if len >= 4 && name.is_char_boundary(len - 4) && name[len - 4..].eq_ignore_ascii_case(".exe") {
        Some(&name[..len - 4])
    } else {
        None
    }
}

/// Resolves target processes for `rtm kill` from a snapshot.
///
/// When `tree` is `true`, each matched root is expanded in children-before-parent order
/// using [`actions::tree_order`] and deduplicated while preserving termination order.
pub fn resolve_kill_targets<'a>(
    snapshot: &'a Snapshot,
    target: &KillTarget,
    tree: bool,
) -> Vec<&'a ProcessStats> {
    let roots: Vec<&ProcessStats> = match target {
        KillTarget::Pid(pid) => snapshot.process(*pid).into_iter().collect(),
        KillTarget::Name(query) => snapshot
            .processes
            .iter()
            .filter(|p| matches_process_name(&p.name, query))
            .collect(),
    };

    if !tree {
        return roots;
    }

    let mut seen: HashSet<ProcessKey> = HashSet::new();
    let mut ordered: Vec<&ProcessStats> = Vec::new();
    for root in roots {
        if let Ok(keys) = actions::tree_order(snapshot, root.key) {
            for key in keys {
                if seen.insert(key)
                    && let Some(proc_stats) = snapshot.process(key.pid)
                    && proc_stats.key == key
                {
                    ordered.push(proc_stats);
                }
            }
        }
    }
    ordered
}

/// Whether the user may be asked to confirm: the target list and the prompt must both have
/// been written, and a person must be able to answer. Otherwise `--yes` is required. The
/// error is the message to print.
fn may_ask(
    listed: &io::Result<()>,
    prompted: &io::Result<()>,
    interactive: bool,
) -> Result<(), &'static str> {
    if listed.is_err() || prompted.is_err() {
        return Err("Cannot show the list of processes; use --yes to confirm without a prompt.");
    }
    if !interactive {
        return Err("Input is not interactive; use --yes to confirm without a prompt.");
    }
    Ok(())
}

/// Returns `true` if a confirmation response means yes (`y` or `yes`, case-insensitive).
pub fn is_confirmation_yes(input: &str) -> bool {
    let trimmed = input.trim();
    trimmed.eq_ignore_ascii_case("y") || trimmed.eq_ignore_ascii_case("yes")
}

/// Formats `rtm list` output as a plain-text aligned table.
pub fn format_list_text(rows: &[&ProcessStats], cpu_scale: f32) -> String {
    let mut out = String::with_capacity(128 + rows.len() * 80);
    let _ = writeln!(
        out,
        "{:>7}  {:>6}  {:>10}  {:>11}  {:>7}  NAME",
        "PID", "CPU%", "MEM", "I/O/s", "THREADS"
    );
    for p in rows {
        let _ = writeln!(
            out,
            "{:>7}  {:>5.1}%  {:>10}  {:>11}  {:>7}  {}",
            p.key.pid,
            sanitize_f32(p.cpu_percent * cpu_scale),
            format_bytes(p.private_bytes),
            format_rate(total_io_rate(p)),
            p.thread_count,
            p.name,
        );
    }
    out
}

/// Formats `rtm list --json` output as a UTF-8 JSON object.
pub fn format_list_json(
    rows: &[&ProcessStats],
    total_processes: usize,
    sort: SortBy,
    elapsed: Duration,
    cpu_scale: f32,
) -> String {
    let mut out = String::with_capacity(256 + rows.len() * 200);
    out.push_str("{\n  \"sort\": ");
    write_json_string(&mut out, sort.as_str());
    let _ = writeln!(
        out,
        ",\n  \"elapsed_ms\": {},",
        u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
    );
    let _ = writeln!(out, "  \"total_processes\": {total_processes},");
    out.push_str("  \"processes\": [");
    if !rows.is_empty() {
        out.push('\n');
        for (idx, p) in rows.iter().enumerate() {
            out.push_str("    { \"pid\": ");
            let _ = write!(
                out,
                "{}, \"create_time\": {}, \"name\": ",
                p.key.pid, p.key.create_time
            );
            write_json_string(&mut out, &p.name);
            let _ = write!(
                out,
                ", \"cpu_percent\": {:.2}, \"private_bytes\": {}, \"working_set_bytes\": {}, \"io_bytes_per_sec\": {:.2}, \"io_read_bytes_per_sec\": {:.2}, \"io_write_bytes_per_sec\": {:.2}, \"thread_count\": {}, \"handle_count\": {}, \"suspended\": {} }}",
                sanitize_f32(p.cpu_percent * cpu_scale),
                p.private_bytes,
                p.working_set,
                total_io_rate(p),
                sanitize_f64(p.io_rates.read_bytes_per_sec),
                sanitize_f64(p.io_rates.write_bytes_per_sec),
                p.thread_count,
                p.handle_count,
                p.suspended,
            );
            if idx + 1 < rows.len() {
                out.push(',');
            }
            out.push('\n');
        }
        out.push_str("  ]\n}\n");
    } else {
        out.push_str("]\n}\n");
    }
    out
}

/// Formats `rtm who-uses` output as plain text.
pub fn format_who_uses_text(path: &Path, users: &[FileUser]) -> String {
    if users.is_empty() {
        return format!("No processes are using \"{}\".\n", path.display());
    }
    let mut out = String::with_capacity(128 + users.len() * 80);
    let _ = writeln!(
        out,
        "{:>7}  {:<11}  {:<24}  APPLICATION",
        "PID", "KIND", "SERVICE"
    );
    for user in users {
        let service = user.service_name.as_deref().unwrap_or("-");
        let _ = writeln!(
            out,
            "{:>7}  {:<11}  {:<24}  {}",
            user.pid,
            file_user_kind_str(user.kind),
            service,
            user.app_name,
        );
    }
    out
}

/// Formats `rtm who-uses --json` output as a UTF-8 JSON object.
pub fn format_who_uses_json(path: &Path, users: &[FileUser]) -> String {
    let mut out = String::with_capacity(160 + users.len() * 160);
    out.push_str("{\n  \"path\": ");
    write_json_string(&mut out, &path.to_string_lossy());
    out.push_str(",\n  \"users\": [");
    if !users.is_empty() {
        out.push('\n');
        for (idx, user) in users.iter().enumerate() {
            let _ = write!(
                out,
                "    {{ \"pid\": {}, \"create_time\": {}, \"kind\": ",
                user.pid, user.create_time
            );
            write_json_string(&mut out, file_user_kind_str(user.kind));
            out.push_str(", \"app_name\": ");
            write_json_string(&mut out, &user.app_name);
            out.push_str(", \"service_name\": ");
            match user.service_name.as_deref() {
                Some(name) => write_json_string(&mut out, name),
                None => out.push_str("null"),
            }
            out.push_str(" }");
            if idx + 1 < users.len() {
                out.push(',');
            }
            out.push('\n');
        }
        out.push_str("  ]\n}\n");
    } else {
        out.push_str("]\n}\n");
    }
    out
}

/// Formats `rtm port` output as plain text.
pub fn format_port_text(
    port: u16,
    sockets: &[PortOwner],
    names: &HashMap<u32, Arc<str>>,
) -> String {
    if sockets.is_empty() {
        return format!("No sockets bound to port {port}.\n");
    }
    let mut out = String::with_capacity(128 + sockets.len() * 96);
    let _ = writeln!(
        out,
        "{:<5}  {:<23}  {:<23}  {:<12}  {:>7}  PROCESS",
        "PROTO", "LOCAL", "REMOTE", "STATE", "PID"
    );
    for sock in sockets {
        let proto = protocol_str(sock.protocol);
        let local = sock.local.to_string();
        let remote = sock
            .remote
            .map_or_else(|| "-".to_owned(), |addr| addr.to_string());
        let state = sock.tcp_state.map_or_else(|| "-".to_owned(), tcp_state_str);
        let proc_name = names.get(&sock.pid).map_or("-", Arc::as_ref);
        let _ = writeln!(
            out,
            "{:<5}  {:<23}  {:<23}  {:<12}  {:>7}  {}",
            proto, local, remote, state, sock.pid, proc_name
        );
    }
    out
}

/// Formats `rtm port --json` output as a UTF-8 JSON object.
pub fn format_port_json(
    port: u16,
    sockets: &[PortOwner],
    names: &HashMap<u32, Arc<str>>,
) -> String {
    let mut out = String::with_capacity(160 + sockets.len() * 180);
    let _ = writeln!(out, "{{\n  \"port\": {port},");
    out.push_str("  \"sockets\": [");
    if !sockets.is_empty() {
        out.push('\n');
        for (idx, sock) in sockets.iter().enumerate() {
            out.push_str("    { \"protocol\": ");
            write_json_string(&mut out, protocol_str(sock.protocol));
            out.push_str(", \"local\": ");
            write_json_string(&mut out, &sock.local.to_string());
            out.push_str(", \"remote\": ");
            match sock.remote {
                Some(addr) => write_json_string(&mut out, &addr.to_string()),
                None => out.push_str("null"),
            }
            out.push_str(", \"state\": ");
            match sock.tcp_state {
                Some(state) => write_json_string(&mut out, &tcp_state_str(state)),
                None => out.push_str("null"),
            }
            let _ = write!(out, ", \"pid\": {}, \"process\": ", sock.pid);
            match names.get(&sock.pid) {
                Some(name) => write_json_string(&mut out, name),
                None => out.push_str("null"),
            }
            out.push_str(" }");
            if idx + 1 < sockets.len() {
                out.push(',');
            }
            out.push('\n');
        }
        out.push_str("  ]\n}\n");
    } else {
        out.push_str("]\n}\n");
    }
    out
}

/// Runs `rtm list`.
pub fn exec_list(args: &ListArgs, io: &mut impl CliIo) -> u8 {
    let (snapshot, _details) = match collect_two_sample_snapshot(RATE_SAMPLE_DELAY, false) {
        Ok(res) => res,
        Err(err) => {
            let _ = io.write_stderr(&format!("Error collecting process snapshot: {err}\n"));
            return EXIT_ERROR;
        }
    };
    let rows = select_and_sort_processes(&snapshot.processes, args.sort, args.top, args.all);
    let total = if args.all {
        snapshot.processes.len()
    } else {
        snapshot.processes.iter().filter(|p| p.key.pid != 0).count()
    };
    let cpu_scale = snapshot.cpu_scale(args.per_core);
    let output = if args.json {
        format_list_json(&rows, total, args.sort, snapshot.elapsed, cpu_scale)
    } else {
        format_list_text(&rows, cpu_scale)
    };
    if let Err(err) = io.write_stdout(&output) {
        let _ = io.write_stderr(&format!("Write error: {err}\n"));
        return EXIT_ERROR;
    }
    EXIT_OK
}

/// Runs `rtm kill`.
pub fn exec_kill(args: &KillArgs, io: &mut impl CliIo) -> u8 {
    let snapshot = match collect_single_process_snapshot() {
        Ok(snap) => snap,
        Err(err) => {
            let _ = io.write_stderr(&format!("Error enumerating processes: {err}\n"));
            return EXIT_ERROR;
        }
    };

    let targets = resolve_kill_targets(&snapshot, &args.target, args.tree);
    if targets.is_empty() {
        let desc = match &args.target {
            KillTarget::Pid(pid) => format!("PID {pid}"),
            KillTarget::Name(name) => format!("'{name}'"),
        };
        let _ = io.write_stderr(&format!("No running process matching {desc}.\n"));
        return EXIT_ERROR;
    }

    let mut summary = String::new();
    let noun = if targets.len() == 1 {
        "process"
    } else {
        "processes"
    };
    let _ = writeln!(summary, "Target {} ({}):", noun, targets.len());
    for target in &targets {
        let _ = writeln!(summary, "  PID {:>7}  {}", target.key.pid, target.name);
    }
    let listed = io.write_stdout(&summary);

    if !args.yes {
        let action_word = if args.force || args.tree {
            "Terminate"
        } else {
            "Close/terminate"
        };
        let prompted = if listed.is_ok() {
            io.write_stdout(&format!("{action_word} {} {noun}? [y/N] ", targets.len()))
        } else {
            Ok(())
        };
        if let Err(message) = may_ask(&listed, &prompted, io.stdin_is_interactive()) {
            let _ = io.write_stderr(&format!("{message}\n"));
            return EXIT_ERROR;
        }
        match io.read_line() {
            Ok(answer) if is_confirmation_yes(&answer) => {}
            Ok(_) => {
                let _ = io.write_stderr("Aborted.\n");
                return EXIT_ERROR;
            }
            Err(err) => {
                let _ = io.write_stderr(&format!("Failed to read confirmation: {err}\n"));
                return EXIT_ERROR;
            }
        }
    }

    let mut any_error = false;
    if args.tree {
        // The one plan that was shown: every process once, children before parents.
        let keys: Vec<ProcessKey> = targets.iter().map(|target| target.key).collect();
        match actions::terminate_keys(keys) {
            Ok(outcomes) => {
                for (key, result) in outcomes {
                    let name = snapshot.process(key.pid).map_or("", |p| p.name.as_ref());
                    match result {
                        Ok(()) => {
                            let _ =
                                io.write_stdout(&format!("Terminated PID {} ({name})\n", key.pid));
                        }
                        Err(err) => {
                            any_error = true;
                            let _ = io.write_stderr(&format!(
                                "Failed on PID {} ({name}): {err}\n",
                                key.pid
                            ));
                        }
                    }
                }
            }
            Err(err) => {
                any_error = true;
                let _ = io.write_stderr(&format!("Nothing was terminated: {err}\n"));
            }
        }
    } else {
        for target in &targets {
            let outcome = if args.force {
                actions::terminate(target.key, false).map(|()| "Terminated")
            } else {
                match actions::end_task(target.key) {
                    Ok(true) => Ok("Sent close request to"),
                    Ok(false) => actions::terminate(target.key, false).map(|()| "Terminated"),
                    Err(err) => Err(err),
                }
            };
            match outcome {
                Ok(verb) => {
                    let _ = io.write_stdout(&format!(
                        "{verb} PID {} ({})\n",
                        target.key.pid, target.name
                    ));
                }
                Err(err) => {
                    any_error = true;
                    let _ = io.write_stderr(&format!(
                        "Failed on PID {} ({}): {err}\n",
                        target.key.pid, target.name
                    ));
                }
            }
        }
    }

    if any_error { EXIT_ERROR } else { EXIT_OK }
}

/// Runs `rtm who-uses`.
pub fn exec_who_uses(args: &WhoUsesArgs, io: &mut impl CliIo) -> u8 {
    let resolved = std::path::absolute(&args.path).unwrap_or_else(|_| args.path.clone());
    if let Err(err) = fs::metadata(&resolved) {
        let _ = io.write_stderr(&format!(
            "Cannot access \"{}\": {err}\n",
            args.path.display()
        ));
        return EXIT_ERROR;
    }
    let users = match file_users(&[resolved.as_path()]) {
        Ok(users) => users,
        Err(err) => {
            let _ = io.write_stderr(&format!(
                "Error querying file users for \"{}\": {err}\n",
                args.path.display()
            ));
            return EXIT_ERROR;
        }
    };
    let output = if args.json {
        format_who_uses_json(&resolved, &users)
    } else {
        format_who_uses_text(&resolved, &users)
    };
    if let Err(err) = io.write_stdout(&output) {
        let _ = io.write_stderr(&format!("Write error: {err}\n"));
        return EXIT_ERROR;
    }
    EXIT_OK
}

/// Runs `rtm port`.
pub fn exec_port(args: &PortArgs, io: &mut impl CliIo) -> u8 {
    let sockets = match port_owners(args.port) {
        Ok(sockets) => sockets,
        Err(err) => {
            let _ = io.write_stderr(&format!("Error querying port {}: {err}\n", args.port));
            return EXIT_ERROR;
        }
    };
    let names = process_name_map();
    let output = if args.json {
        format_port_json(args.port, &sockets, &names)
    } else {
        format_port_text(args.port, &sockets, &names)
    };
    if let Err(err) = io.write_stdout(&output) {
        let _ = io.write_stderr(&format!("Write error: {err}\n"));
        return EXIT_ERROR;
    }
    EXIT_OK
}

/// Runs `rtm export`.
pub fn exec_export(args: &ExportArgs, io: &mut impl CliIo) -> u8 {
    let (snapshot, details_worker) = match collect_two_sample_snapshot(RATE_SAMPLE_DELAY, true) {
        Ok(res) => res,
        Err(err) => {
            let _ = io.write_stderr(&format!("Error collecting snapshot: {err}\n"));
            return EXIT_ERROR;
        }
    };
    let lookup = |key: ProcessKey| details_worker.as_ref().and_then(|worker| worker.get(&key));
    let output = if args.json {
        snapshot_to_json_with(&snapshot, lookup, args.per_core)
    } else {
        snapshot_to_text_with(&snapshot, lookup, args.per_core)
    };

    if let Some(out_path) = &args.out {
        if let Err(err) = fs::write(out_path, output.as_bytes()) {
            let _ = io.write_stderr(&format!(
                "Failed to write \"{}\": {err}\n",
                out_path.display()
            ));
            return EXIT_ERROR;
        }
    } else if let Err(err) = io.write_stdout(&output) {
        let _ = io.write_stderr(&format!("Write error: {err}\n"));
        return EXIT_ERROR;
    }
    EXIT_OK
}

fn collect_single_process_snapshot() -> io::Result<Snapshot> {
    let mut collector = ProcessCollector::new();
    let sample = collector.sample()?;
    Ok(Snapshot {
        seq: 1,
        taken_at: Instant::now(),
        elapsed: Duration::ZERO,
        mode: SamplingMode::Full,
        system: Default::default(),
        processes: sample.processes,
        started: sample.started,
        exited: sample.exited,
    })
}

fn collect_two_sample_snapshot(
    delay: Duration,
    with_details: bool,
) -> io::Result<(Snapshot, Option<DetailsWorker>)> {
    let mut process_collector = ProcessCollector::new();
    let mut system_collector = SystemCollector::new();

    let t0 = Instant::now();
    let first = process_collector.sample()?;
    let _ = system_collector.sample(Duration::ZERO);

    let details_worker = if with_details {
        let worker = DetailsWorker::start();
        let alive: Vec<ProcessKey> = first.processes.iter().map(|p| p.key).collect();
        worker.sync(&alive);
        Some(worker)
    } else {
        None
    };

    thread::sleep(delay);

    let elapsed = t0.elapsed();
    let second = process_collector.sample()?;
    let mut system = system_collector.sample(elapsed);
    system.process_count = second.process_count;
    system.thread_count = second.thread_count;
    system.handle_count = second.handle_count;
    system.memory.compressed = compressed_bytes(&second.processes);

    let mut processes = second.processes;
    if let Some(worker) = &details_worker {
        for proc_stats in &mut processes {
            proc_stats.details = worker.get(&proc_stats.key);
        }
    }

    let windows = main_windows();
    assign_app_roots(&mut processes, &windows);

    let snapshot = Snapshot {
        seq: 2,
        taken_at: Instant::now(),
        elapsed,
        mode: SamplingMode::Full,
        system,
        processes,
        started: second.started,
        exited: second.exited,
    };

    Ok((snapshot, details_worker))
}

fn process_name_map() -> HashMap<u32, Arc<str>> {
    let mut collector = ProcessCollector::new();
    match collector.sample() {
        Ok(sample) => sample
            .processes
            .into_iter()
            .map(|p| (p.key.pid, p.name))
            .collect(),
        Err(_) => HashMap::new(),
    }
}

fn total_io_rate(p: &ProcessStats) -> f64 {
    sanitize_f64(p.io_rates.read_bytes_per_sec)
        + sanitize_f64(p.io_rates.write_bytes_per_sec)
        + sanitize_f64(p.io_rates.other_bytes_per_sec)
}

fn sanitize_f32(v: f32) -> f32 {
    if !v.is_finite() || v == 0.0 { 0.0 } else { v }
}

fn sanitize_f64(v: f64) -> f64 {
    if !v.is_finite() || v == 0.0 { 0.0 } else { v }
}

fn file_user_kind_str(kind: FileUserKind) -> &'static str {
    match kind {
        FileUserKind::Application => "application",
        FileUserKind::Service => "service",
        FileUserKind::Explorer => "explorer",
        FileUserKind::Console => "console",
        FileUserKind::Critical => "critical",
        FileUserKind::Unknown => "unknown",
    }
}

fn protocol_str(proto: Protocol) -> &'static str {
    match proto {
        Protocol::Tcp => "tcp",
        Protocol::Udp => "udp",
    }
}

fn tcp_state_str(state: TcpState) -> String {
    match state {
        TcpState::Closed => "closed".to_owned(),
        TcpState::Listen => "listen".to_owned(),
        TcpState::SynSent => "syn_sent".to_owned(),
        TcpState::SynReceived => "syn_received".to_owned(),
        TcpState::Established => "established".to_owned(),
        TcpState::FinWait1 => "fin_wait_1".to_owned(),
        TcpState::FinWait2 => "fin_wait_2".to_owned(),
        TcpState::CloseWait => "close_wait".to_owned(),
        TcpState::Closing => "closing".to_owned(),
        TcpState::LastAck => "last_ack".to_owned(),
        TcpState::TimeWait => "time_wait".to_owned(),
        TcpState::DeleteTcb => "delete_tcb".to_owned(),
        TcpState::Unknown(code) => format!("unknown({code})"),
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
    use rtm_core::model::{IoCounters, IoRates};
    use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};

    fn make_proc(
        pid: u32,
        parent_pid: u32,
        create_time: u64,
        name: &str,
        cpu: f32,
        private_bytes: u64,
        io_read: f64,
    ) -> ProcessStats {
        let key = ProcessKey { pid, create_time };
        ProcessStats {
            key,
            parent_pid,
            session_id: 1,
            name: Arc::from(name),
            cpu_time: Duration::ZERO,
            cpu_percent: cpu,
            private_bytes,
            working_set: private_bytes,
            peak_working_set: private_bytes,
            handle_count: 10,
            thread_count: 2,
            suspended: false,
            io_total: IoCounters::default(),
            io_rates: IoRates {
                read_bytes_per_sec: io_read,
                write_bytes_per_sec: 0.0,
                other_bytes_per_sec: 0.0,
            },
            gpu: None,
            window: None,
            details: None,
            app_root: key,
        }
    }

    fn make_snapshot(mut processes: Vec<ProcessStats>) -> Snapshot {
        processes.sort_by_key(|p| p.key.pid);
        Snapshot {
            seq: 2,
            taken_at: Instant::now(),
            elapsed: Duration::from_millis(500),
            mode: SamplingMode::Full,
            system: Default::default(),
            processes,
            started: Vec::new(),
            exited: Vec::new(),
        }
    }

    #[test]
    fn sorts_and_limits_processes_for_every_sort_mode() {
        let procs = vec![
            make_proc(10, 4, 100, "Zeta.exe", 5.0, 300, 1000.0),
            make_proc(20, 4, 100, "alpha.exe", 25.0, 100, 50.0),
            make_proc(30, 4, 100, "Beta.exe", 15.0, 500, 200.0),
        ];

        let by_cpu: Vec<u32> = select_and_sort_processes(&procs, SortBy::Cpu, Some(2), true)
            .iter()
            .map(|p| p.key.pid)
            .collect();
        assert_eq!(by_cpu, vec![20, 30]);

        let by_mem: Vec<u32> = select_and_sort_processes(&procs, SortBy::Mem, None, true)
            .iter()
            .map(|p| p.key.pid)
            .collect();
        assert_eq!(by_mem, vec![30, 10, 20]);

        let by_io: Vec<u32> = select_and_sort_processes(&procs, SortBy::Io, None, true)
            .iter()
            .map(|p| p.key.pid)
            .collect();
        assert_eq!(by_io, vec![10, 30, 20]);

        let by_name: Vec<u32> = select_and_sort_processes(&procs, SortBy::Name, None, true)
            .iter()
            .map(|p| p.key.pid)
            .collect();
        assert_eq!(by_name, vec![20, 30, 10]);

        let by_pid: Vec<u32> = select_and_sort_processes(&procs, SortBy::Pid, Some(2), true)
            .iter()
            .map(|p| p.key.pid)
            .collect();
        assert_eq!(by_pid, vec![10, 20]);
    }

    #[test]
    fn idle_process_is_hidden_unless_all_is_requested() {
        let procs = vec![
            make_proc(0, 0, 100, "System Idle Process", 90.0, 0, 0.0),
            make_proc(20, 4, 100, "alpha.exe", 25.0, 100, 50.0),
        ];
        let default: Vec<u32> = select_and_sort_processes(&procs, SortBy::Cpu, None, false)
            .iter()
            .map(|p| p.key.pid)
            .collect();
        assert_eq!(default, vec![20]);
        let all: Vec<u32> = select_and_sort_processes(&procs, SortBy::Cpu, None, true)
            .iter()
            .map(|p| p.key.pid)
            .collect();
        assert_eq!(all, vec![0, 20]);
    }

    #[test]
    fn resolves_kill_targets_by_pid_name_and_tree() {
        let snap = make_snapshot(vec![
            make_proc(100, 4, 10, "Notepad.EXE", 0.0, 100, 0.0),
            make_proc(101, 100, 20, "child.exe", 0.0, 100, 0.0),
            make_proc(102, 101, 30, "grandchild.exe", 0.0, 100, 0.0),
            make_proc(103, 100, 5, "stale_child.exe", 0.0, 100, 0.0),
            make_proc(200, 4, 15, "notepad.exe", 0.0, 100, 0.0),
            make_proc(201, 4, 15, "mynotepad.exe", 0.0, 100, 0.0),
            make_proc(4, 0, 0, "System", 0.0, 0, 0.0),
        ]);

        // Name without .exe matches case-insensitively and excludes substrings.
        let by_name: Vec<u32> =
            resolve_kill_targets(&snap, &KillTarget::Name("notepad".to_owned()), false)
                .iter()
                .map(|p| p.key.pid)
                .collect();
        assert_eq!(by_name, vec![100, 200]);

        // Name with .exe also matches.
        let with_exe: Vec<u32> =
            resolve_kill_targets(&snap, &KillTarget::Name("NOTEPAD.exe".to_owned()), false)
                .iter()
                .map(|p| p.key.pid)
                .collect();
        assert_eq!(with_exe, vec![100, 200]);

        // Name without extension in snapshot ("System").
        let sys: Vec<u32> =
            resolve_kill_targets(&snap, &KillTarget::Name("system".to_owned()), false)
                .iter()
                .map(|p| p.key.pid)
                .collect();
        assert_eq!(sys, vec![4]);

        // PID lookup.
        let by_pid: Vec<u32> = resolve_kill_targets(&snap, &KillTarget::Pid(100), false)
            .iter()
            .map(|p| p.key.pid)
            .collect();
        assert_eq!(by_pid, vec![100]);

        // Tree resolution orders descendants before parent and skips recycled stale child.
        let tree_pids: Vec<u32> = resolve_kill_targets(&snap, &KillTarget::Pid(100), true)
            .iter()
            .map(|p| p.key.pid)
            .collect();
        assert_eq!(tree_pids, vec![102, 101, 100]);

        // Missing target returns empty.
        assert!(resolve_kill_targets(&snap, &KillTarget::Pid(9999), false).is_empty());
    }

    #[test]
    fn confirmation_parser_accepts_only_yes() {
        for yes in ["y", "Y", "yes", "YES", "  Yes \r\n"] {
            assert!(is_confirmation_yes(yes), "{yes}");
        }
        for no in ["", "n", "no", "nope", "yeah", "yess"] {
            assert!(!is_confirmation_yes(no), "{no}");
        }
    }

    fn assert_valid_json(input: &str) {
        let bytes = input.as_bytes();
        let mut pos = 0;

        fn skip_ws(bytes: &[u8], pos: &mut usize) {
            while let Some(&b) = bytes.get(*pos) {
                if matches!(b, b' ' | b'\n' | b'\r' | b'\t') {
                    *pos += 1;
                } else {
                    break;
                }
            }
        }

        fn parse_str(bytes: &[u8], pos: &mut usize) -> Result<(), String> {
            if bytes.get(*pos) != Some(&b'"') {
                return Err(format!("expected '\"' at {}", *pos));
            }
            *pos += 1;
            while let Some(&b) = bytes.get(*pos) {
                if b < 0x20 {
                    return Err(format!("unescaped control 0x{b:02x} at {}", *pos));
                }
                if b == b'"' {
                    *pos += 1;
                    return Ok(());
                }
                if b == b'\\' {
                    *pos += 1;
                    let esc = *bytes.get(*pos).ok_or("eof in escape")?;
                    *pos += 1;
                    match esc {
                        b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => {}
                        b'u' => {
                            let hex = bytes.get(*pos..*pos + 4).ok_or("short \\u")?;
                            if !hex.iter().all(|c| c.is_ascii_hexdigit()) {
                                return Err("bad \\u hex".to_owned());
                            }
                            *pos += 4;
                        }
                        _ => return Err(format!("bad escape at {}", *pos)),
                    }
                } else {
                    *pos += 1;
                }
            }
            Err("unterminated string".to_owned())
        }

        fn parse_val(bytes: &[u8], pos: &mut usize) -> Result<(), String> {
            skip_ws(bytes, pos);
            let &b = bytes.get(*pos).ok_or("unexpected eof")?;
            match b {
                b'{' => {
                    *pos += 1;
                    skip_ws(bytes, pos);
                    if bytes.get(*pos) == Some(&b'}') {
                        *pos += 1;
                        return Ok(());
                    }
                    loop {
                        skip_ws(bytes, pos);
                        parse_str(bytes, pos)?;
                        skip_ws(bytes, pos);
                        if bytes.get(*pos) != Some(&b':') {
                            return Err(format!("expected ':' at {}", *pos));
                        }
                        *pos += 1;
                        parse_val(bytes, pos)?;
                        skip_ws(bytes, pos);
                        match bytes.get(*pos) {
                            Some(&b',') => *pos += 1,
                            Some(&b'}') => {
                                *pos += 1;
                                return Ok(());
                            }
                            _ => return Err(format!("expected ',' or '}}' at {}", *pos)),
                        }
                    }
                }
                b'[' => {
                    *pos += 1;
                    skip_ws(bytes, pos);
                    if bytes.get(*pos) == Some(&b']') {
                        *pos += 1;
                        return Ok(());
                    }
                    loop {
                        parse_val(bytes, pos)?;
                        skip_ws(bytes, pos);
                        match bytes.get(*pos) {
                            Some(&b',') => *pos += 1,
                            Some(&b']') => {
                                *pos += 1;
                                return Ok(());
                            }
                            _ => return Err(format!("expected ',' or ']' at {}", *pos)),
                        }
                    }
                }
                b'"' => parse_str(bytes, pos),
                b't' if bytes.get(*pos..*pos + 4) == Some(b"true") => {
                    *pos += 4;
                    Ok(())
                }
                b'f' if bytes.get(*pos..*pos + 5) == Some(b"false") => {
                    *pos += 5;
                    Ok(())
                }
                b'n' if bytes.get(*pos..*pos + 4) == Some(b"null") => {
                    *pos += 4;
                    Ok(())
                }
                b'-' | b'0'..=b'9' => {
                    let start = *pos;
                    if bytes.get(*pos) == Some(&b'-') {
                        *pos += 1;
                    }
                    while matches!(bytes.get(*pos), Some(b'0'..=b'9')) {
                        *pos += 1;
                    }
                    if bytes.get(*pos) == Some(&b'.') {
                        *pos += 1;
                        while matches!(bytes.get(*pos), Some(b'0'..=b'9')) {
                            *pos += 1;
                        }
                    }
                    let slice =
                        std::str::from_utf8(&bytes[start..*pos]).map_err(|e| e.to_string())?;
                    let _: f64 = slice
                        .parse()
                        .map_err(|e: std::num::ParseFloatError| e.to_string())?;
                    Ok(())
                }
                _ => Err(format!("unexpected byte 0x{b:02x} at {}", *pos)),
            }
        }

        parse_val(bytes, &mut pos).unwrap_or_else(|err| panic!("invalid JSON: {err}\n{input}"));
        skip_ws(bytes, &mut pos);
        assert_eq!(pos, bytes.len(), "trailing JSON bytes in:\n{input}");
    }

    #[test]
    fn json_formatters_emit_expected_shape_and_escape_strings() {
        let p = make_proc(42, 4, 999, "weird\"app\\1.exe", 12.5, 4096, 128.0);
        let list_json = format_list_json(&[&p], 10, SortBy::Cpu, Duration::from_millis(500), 1.0);
        assert_valid_json(&list_json);
        assert!(list_json.contains("\"sort\": \"cpu\""));
        assert!(list_json.contains("\"total_processes\": 10"));
        assert!(list_json.contains("\"name\": \"weird\\\"app\\\\1.exe\""));
        assert!(list_json.contains("\"cpu_percent\": 12.50"));
        let per_core = format_list_json(&[&p], 10, SortBy::Cpu, Duration::ZERO, 4.0);
        assert!(per_core.contains("\"cpu_percent\": 50.00"));
        assert!(format_list_text(&[&p], 4.0).contains(" 50.0%"));
        assert!(format_list_text(&[&p], 1.0).contains(" 12.5%"));

        let empty_list = format_list_json(&[], 0, SortBy::Pid, Duration::ZERO, 1.0);
        assert_valid_json(&empty_list);

        let user = FileUser {
            pid: 42,
            create_time: 999,
            app_name: Arc::from("Editor \"Pro\""),
            service_name: Some(Arc::from("svc\\one")),
            kind: FileUserKind::Application,
        };
        let who_json = format_who_uses_json(Path::new(r"C:\tmp\a.txt"), &[user]);
        assert_valid_json(&who_json);
        assert!(who_json.contains("\"path\": \"C:\\\\tmp\\\\a.txt\""));
        assert!(who_json.contains("\"app_name\": \"Editor \\\"Pro\\\"\""));
        assert!(who_json.contains("\"service_name\": \"svc\\\\one\""));
        assert!(who_json.contains("\"kind\": \"application\""));

        let empty_who = format_who_uses_json(Path::new(r"C:\tmp\idle.txt"), &[]);
        assert_valid_json(&empty_who);

        let sock = PortOwner {
            protocol: Protocol::Tcp,
            local: SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 135)),
            remote: None,
            tcp_state: Some(TcpState::Listen),
            pid: 42,
        };
        let names = HashMap::from([(42, Arc::from("svchost.exe"))]);
        let port_json = format_port_json(135, &[sock], &names);
        assert_valid_json(&port_json);
        assert!(port_json.contains("\"port\": 135"));
        assert!(port_json.contains("\"protocol\": \"tcp\""));
        assert!(port_json.contains("\"local\": \"127.0.0.1:135\""));
        assert!(port_json.contains("\"remote\": null"));
        assert!(port_json.contains("\"state\": \"listen\""));
        assert!(port_json.contains("\"process\": \"svchost.exe\""));

        let empty_port = format_port_json(65530, &[], &HashMap::new());
        assert_valid_json(&empty_port);
    }

    #[test]
    fn a_full_exe_name_matches_only_that_name() {
        assert!(matches_process_name("worker.exe", "worker.exe"));
        assert!(matches_process_name("Worker.EXE", "worker.exe"));
        assert!(!matches_process_name("worker.exe.exe", "worker.exe"));
        assert!(matches_process_name("worker.exe.exe", "worker.exe.exe"));
        // Without the extension the usual short form still works.
        assert!(matches_process_name("worker.exe", "worker"));
        assert!(matches_process_name("WORKER.EXE", "Worker"));
        assert!(!matches_process_name("worker2.exe", "worker"));
        // Case folding is not limited to ASCII.
        assert!(matches_process_name("\u{c9}diteur.exe", "\u{e9}diteur.exe"));
        assert!(matches_process_name("\u{c9}diteur.exe", "\u{e9}diteur"));
        assert!(!matches_process_name("System", "worker.exe"));
    }

    #[test]
    fn confirmation_needs_a_shown_list_and_a_person() {
        let broken = || Err(io::Error::from(io::ErrorKind::BrokenPipe));
        assert_eq!(may_ask(&Ok(()), &Ok(()), true), Ok(()));
        assert!(may_ask(&broken(), &Ok(()), true).is_err());
        assert!(may_ask(&Ok(()), &broken(), true).is_err());
        assert!(may_ask(&Ok(()), &Ok(()), false).is_err());
        assert!(
            may_ask(&Ok(()), &Ok(()), false)
                .unwrap_err()
                .contains("--yes")
        );
    }

    #[test]
    fn the_tree_plan_lists_each_process_once_children_first() {
        let snap = make_snapshot(vec![
            make_proc(10, 4, 10, "app.exe", 0.0, 1, 0.0),
            make_proc(11, 10, 20, "app.exe", 0.0, 1, 0.0),
            make_proc(12, 11, 30, "app.exe", 0.0, 1, 0.0),
            make_proc(4, 0, 0, "System", 0.0, 0, 0.0),
        ]);
        // The name matches a parent, its child and its grandchild.
        let plan: Vec<u32> =
            resolve_kill_targets(&snap, &KillTarget::Name("app.exe".to_owned()), true)
                .iter()
                .map(|p| p.key.pid)
                .collect();
        assert_eq!(plan, vec![12, 11, 10]);
        let unique: HashSet<u32> = plan.iter().copied().collect();
        assert_eq!(unique.len(), plan.len());
    }
}
