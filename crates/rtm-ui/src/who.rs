//! The "Who uses…" queries of the Diagnosis view: which processes hold a file or a port.
//!
//! The Restart Manager can take tens of milliseconds, so queries run on a short-lived
//! thread and hand their result to the UI thread through a shared slot plus a window
//! message. Turning raw results into display rows is pure and tested here.

use crate::{
    format::NumberFormat,
    strings::{Key, Language},
    window,
};
use rtm_core::{
    files::{FileUser, FileUserKind, file_users},
    handles::{self, HandleProgress, HandleSearch},
    model::{ProcessKey, Snapshot},
    ports::{Connection, Protocol, TcpState, port_owners},
};
use std::{
    io,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

/// The overall limit of one handle search; name queries that block are skipped sooner.
const HANDLE_SEARCH_TIMEOUT: Duration = Duration::from_secs(120);
/// How often a running handle search asks the window to redraw its progress.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(150);

/// Rows kept for one query.
pub(crate) const MAX_ROWS: usize = 200;

/// What to look up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum WhoQuery {
    Files(Vec<PathBuf>),
    Port(u16),
}

impl WhoQuery {
    /// Short description for the results header: a file name or `port 80`.
    pub(crate) fn target(&self) -> String {
        match self {
            Self::Files(paths) => {
                let name = |path: &PathBuf| {
                    path.file_name().map_or_else(
                        || path.display().to_string(),
                        |n| n.to_string_lossy().into(),
                    )
                };
                match paths.as_slice() {
                    [] => String::new(),
                    [only] => name(only),
                    [first, rest @ ..] => format!("{} (+{})", name(first), rest.len()),
                }
            }
            Self::Port(port) => format!(":{port}"),
        }
    }
}

/// The unprocessed answer of a query.
#[derive(Debug)]
pub(crate) enum WhoRaw {
    Files(io::Result<Vec<FileUser>>),
    Ports(io::Result<Vec<Connection>>),
    Handles(HandleSearch),
    /// The worker found out what the search field meant (a file or folder, or
    /// text); the answer belongs under this target.
    Retargeted(String, Box<WhoRaw>),
}

/// One process in the results.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WhoRow {
    /// Set while the process is running, so *Show* and *End task* can act on it.
    pub key: Option<ProcessKey>,
    pub pid: u32,
    pub name: String,
    /// What it holds: the kind of program, or the socket.
    pub detail: String,
    /// The handle value, for the rows of a handle search (they can be closed).
    pub handle: Option<rtm_core::handles::HandleTarget>,
}

/// What the view shows for a query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum WhoState {
    Searching {
        target: String,
    },
    /// A handle search is running.
    Scanning {
        target: String,
        scanned: u64,
        total: u64,
    },
    Rows {
        target: String,
        rows: Vec<WhoRow>,
        /// Shown instead of the rows when there are none.
        empty: Key,
        /// A line above the rows (what could not be inspected).
        note: Option<String>,
    },
    Message {
        target: String,
        message: Key,
    },
}

/// A finished query waiting for the UI thread.
pub(crate) type Slot = Arc<Mutex<Option<(u64, WhoRaw)>>>;

/// Shows the system file dialog and returns the chosen file.
pub(crate) fn pick_file(
    owner: windows_sys::Win32::Foundation::HWND,
    title: &str,
) -> Option<PathBuf> {
    use windows::{
        Win32::{
            Foundation::HWND,
            System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree},
            UI::Shell::{
                FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FileOpenDialog,
                IFileOpenDialog, SIGDN_FILESYSPATH,
            },
        },
        core::PCWSTR,
    };
    let title = crate::strings::wide(title);
    // SAFETY: COM is initialized on the UI thread. `title` is terminated and outlives the
    // calls; the dialog and the item are owned COM objects; the display name is allocated by
    // the shell and freed once with CoTaskMemFree after it is copied.
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        dialog
            .SetOptions(FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST | FOS_PATHMUSTEXIST)
            .ok()?;
        dialog.SetTitle(PCWSTR(title.as_ptr())).ok()?;
        dialog.Show(Some(HWND(owner))).ok()?;
        let item = dialog.GetResult().ok()?;
        let name = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = name.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(name.0.cast_const().cast()));
        path
    }
}

/// Runs `query` on its own thread and posts to `hwnd` when the answer is in `slot`.
pub(crate) fn spawn(query: WhoQuery, id: u64, hwnd: isize, slot: Slot) {
    let spawned = thread::Builder::new()
        .name("rtm-who-uses".into())
        .spawn(move || {
            let raw = run(&query);
            if let Ok(mut guard) = slot.lock() {
                *guard = Some((id, raw));
            }
            window::post_who_result(hwnd);
        });
    if spawned.is_err() {
        // No thread, no answer: the view keeps saying "Searching…" until the next query.
        eprintln!("could not start the query thread");
    }
}

pub(crate) fn run(query: &WhoQuery) -> WhoRaw {
    match query {
        WhoQuery::Files(paths) => {
            let refs: Vec<&std::path::Path> = paths.iter().map(PathBuf::as_path).collect();
            WhoRaw::Files(file_users(&refs))
        }
        WhoQuery::Port(port) => WhoRaw::Ports(port_owners(*port)),
    }
}

/// Runs a handle search for `text` on the calling thread. While it runs, a second thread
/// asks the window (through the same message as a finished query, with an empty slot) to
/// redraw the progress read from `progress`; `cancel` stops the search at the next handle.
pub(crate) fn handle_search_blocking(
    text: &str,
    hwnd: isize,
    progress: &HandleProgress,
    cancel: &AtomicBool,
) -> WhoRaw {
    let done = Arc::new(AtomicBool::new(false));
    let ticker_done = Arc::clone(&done);
    let ticker = thread::Builder::new()
        .name("rtm-handles-progress".into())
        .spawn(move || {
            while !ticker_done.load(Ordering::Acquire) {
                thread::sleep(PROGRESS_INTERVAL);
                window::post_who_result(hwnd);
            }
        });
    let search = handles::find_handles_with_progress(text, HANDLE_SEARCH_TIMEOUT, cancel, progress);
    done.store(true, Ordering::Release);
    drop(ticker);
    WhoRaw::Handles(search)
}

/// Runs what the search field holds on its own thread. The worker decides whether the text
/// is an existing file or folder (probing the file system can block on an unavailable share,
/// so the UI thread never does it) and then runs the matching query.
pub(crate) fn spawn_field(
    raw_text: String,
    id: u64,
    hwnd: isize,
    slot: Slot,
    progress: Arc<HandleProgress>,
    cancel: Arc<AtomicBool>,
) {
    let spawned = thread::Builder::new()
        .name("rtm-handles".into())
        .spawn(move || {
            let answer = match crate::app::classify_field(&raw_text, |path| path.exists()) {
                crate::app::FieldInput::Path(path) => {
                    let query = WhoQuery::Files(vec![path]);
                    WhoRaw::Retargeted(query.target(), Box::new(run(&query)))
                }
                crate::app::FieldInput::Text(text) => {
                    handle_search_blocking(&text, hwnd, &progress, &cancel)
                }
                crate::app::FieldInput::Empty => return,
            };
            if let Ok(mut guard) = slot.lock() {
                *guard = Some((id, answer));
            }
            window::post_who_result(hwnd);
        });
    if spawned.is_err() {
        eprintln!("could not start the handle search thread");
    }
}

/// What the view shows for a finished handle search.
pub(crate) fn handles_state(
    target: String,
    search: &HandleSearch,
    snapshot: Option<&Snapshot>,
    language: Language,
    numbers: &NumberFormat,
    elevated: bool,
) -> WhoState {
    if search.error.is_some() {
        return WhoState::Message {
            target,
            message: Key::WhoError,
        };
    }
    let (rows, note) = rows_for_handles(search, snapshot, language, numbers, elevated);
    WhoState::Rows {
        target,
        rows,
        empty: Key::HandlesNone,
        note,
    }
}

/// The rows of a handle search (sorted by process) and the line that says what is missing.
pub(crate) fn rows_for_handles(
    search: &HandleSearch,
    snapshot: Option<&Snapshot>,
    language: Language,
    numbers: &NumberFormat,
    elevated: bool,
) -> (Vec<WhoRow>, Option<String>) {
    let mut rows: Vec<WhoRow> = search
        .matches
        .iter()
        .filter(|found| found.pid != 0)
        .take(MAX_ROWS)
        .map(|found| {
            let key = running_key(snapshot, found.pid, Some(found.create_time));
            let name = key.and_then(|key| snapshot?.process(key.pid)).map_or_else(
                || {
                    crate::diagnosis_text::fill(
                        language.get(Key::PortProcessGone),
                        &[("pid", &numbers.integer(u64::from(found.pid)))],
                    )
                },
                |process| process.name.to_string(),
            );
            WhoRow {
                key,
                pid: found.pid,
                name,
                detail: format!("{} · {}", found.type_name, found.name),
                handle: Some(found.target()),
            }
        })
        .collect();
    rows.sort_by(|a, b| {
        a.pid
            .cmp(&b.pid)
            .then_with(|| a.detail.cmp(&b.detail))
            .then_with(|| a.handle.map(|t| t.handle).cmp(&b.handle.map(|t| t.handle)))
    });
    let mut notes = Vec::new();
    if search.inaccessible_processes > 0 {
        let count = numbers.integer(u64::from(search.inaccessible_processes));
        let key = if elevated {
            Key::HandlesInaccessibleElevated
        } else {
            Key::HandlesInaccessible
        };
        notes.push(language.get(key).replace("{count}", &count));
    }
    if search.timed_out {
        notes.push(language.get(Key::HandlesTimedOut).to_owned());
    }
    if search.matches.len() > MAX_ROWS {
        notes.push(
            language
                .get(Key::HandlesTruncated)
                .replace("{count}", &numbers.integer(MAX_ROWS as u64))
                .replace("{total}", &numbers.integer(search.matches.len() as u64)),
        );
    }
    (rows, (!notes.is_empty()).then(|| notes.join(" · ")))
}

/// Turns a raw answer into what the view shows.
pub(crate) fn state_for(
    target: String,
    raw: WhoRaw,
    snapshot: Option<&Snapshot>,
    language: Language,
    numbers: &NumberFormat,
) -> WhoState {
    match raw {
        WhoRaw::Retargeted(own_target, inner) => {
            state_for(own_target, *inner, snapshot, language, numbers)
        }
        WhoRaw::Handles(search) => handles_state(
            target,
            &search,
            snapshot,
            language,
            numbers,
            crate::integration::is_elevated(),
        ),
        WhoRaw::Files(Ok(users)) => WhoState::Rows {
            target,
            rows: rows_for_files(&users, snapshot, language),
            empty: Key::WhoNoUsers,
            note: None,
        },
        WhoRaw::Files(Err(error)) if error.kind() == io::ErrorKind::Unsupported => {
            WhoState::Message {
                target,
                message: Key::WhoFolder,
            }
        }
        WhoRaw::Ports(Ok(connections)) => WhoState::Rows {
            target,
            rows: rows_for_ports(&connections, snapshot, language, numbers),
            empty: Key::PaletteNoPortOwners,
            note: None,
        },
        WhoRaw::Files(Err(_)) | WhoRaw::Ports(Err(_)) => WhoState::Message {
            target,
            message: Key::WhoError,
        },
    }
}

fn running_key(
    snapshot: Option<&Snapshot>,
    pid: u32,
    create_time: Option<u64>,
) -> Option<ProcessKey> {
    let process = snapshot?.process(pid)?;
    create_time
        .is_none_or(|time| process.key.create_time == time)
        .then_some(process.key)
}

pub(crate) fn rows_for_files(
    users: &[FileUser],
    snapshot: Option<&Snapshot>,
    language: Language,
) -> Vec<WhoRow> {
    let mut rows: Vec<WhoRow> = Vec::new();
    for user in users {
        if user.pid == 0 || rows.iter().any(|row| row.pid == user.pid) {
            continue;
        }
        let key = running_key(snapshot, user.pid, Some(user.create_time));
        let name = key
            .and_then(|key| snapshot?.process(key.pid))
            .map_or_else(|| user.app_name.to_string(), |p| p.name.to_string());
        let service = user
            .service_name
            .as_deref()
            .unwrap_or(user.app_name.as_ref());
        let detail = match user.kind {
            FileUserKind::Application => user.app_name.to_string(),
            FileUserKind::Service => {
                crate::diagnosis_text::fill(language.get(Key::WhoKindService), &[("name", service)])
            }
            FileUserKind::Explorer => language.get(Key::WhoKindExplorer).to_owned(),
            FileUserKind::Console => language.get(Key::WhoKindConsole).to_owned(),
            FileUserKind::Critical => language.get(Key::WhoKindCritical).to_owned(),
            FileUserKind::Unknown => user.app_name.to_string(),
        };
        rows.push(WhoRow {
            key,
            pid: user.pid,
            name,
            detail,
            handle: None,
        });
        if rows.len() == MAX_ROWS {
            break;
        }
    }
    rows
}

pub(crate) fn rows_for_ports(
    connections: &[Connection],
    snapshot: Option<&Snapshot>,
    language: Language,
    numbers: &NumberFormat,
) -> Vec<WhoRow> {
    let mut rows: Vec<WhoRow> = Vec::new();
    for connection in connections {
        if connection.pid == 0 {
            continue;
        }
        let key = running_key(snapshot, connection.pid, None);
        let name = key.and_then(|key| snapshot?.process(key.pid)).map_or_else(
            || {
                crate::diagnosis_text::fill(
                    language.get(Key::PortProcessGone),
                    &[("pid", &numbers.integer(u64::from(connection.pid)))],
                )
            },
            |process| process.name.to_string(),
        );
        let row = WhoRow {
            key,
            pid: connection.pid,
            name,
            detail: socket_text(connection, language),
            handle: None,
        };
        if !rows.contains(&row) {
            rows.push(row);
        }
        if rows.len() == MAX_ROWS {
            break;
        }
    }
    rows.sort_by(|a, b| a.pid.cmp(&b.pid).then_with(|| a.detail.cmp(&b.detail)));
    rows
}

/// `TCP 0.0.0.0:80 listening`, `UDP [::]:53`.
fn socket_text(connection: &Connection, language: Language) -> String {
    let protocol = match connection.protocol {
        Protocol::Tcp => "TCP",
        Protocol::Udp => "UDP",
    };
    let mut text = format!("{protocol} {}", connection.local);
    match connection.tcp_state {
        Some(TcpState::Listen) => {
            text.push(' ');
            text.push_str(language.get(Key::PortListening));
        }
        Some(TcpState::Established) => {
            if let Some(remote) = connection.remote {
                text.push_str(&format!(" → {remote} {}", language.get(Key::PortConnected)));
            }
        }
        Some(other) => text.push_str(&format!(" {other:?}")),
        None => {}
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    fn user(pid: u32, kind: FileUserKind, app: &str, service: Option<&str>) -> FileUser {
        FileUser {
            pid,
            create_time: 500 + u64::from(pid),
            app_name: Arc::from(app),
            service_name: service.map(Arc::from),
            kind,
        }
    }

    fn connection(pid: u32, port: u16, state: Option<TcpState>) -> Connection {
        let local = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port);
        Connection {
            protocol: if state.is_some() {
                Protocol::Tcp
            } else {
                Protocol::Udp
            },
            local,
            remote: (state == Some(TcpState::Established))
                .then(|| SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 5000)),
            tcp_state: state,
            pid,
        }
    }

    #[test]
    fn file_users_become_rows_without_duplicates_or_idle() {
        let users = [
            user(0, FileUserKind::Critical, "Idle", None),
            user(10, FileUserKind::Application, "Notepad", None),
            user(10, FileUserKind::Application, "Notepad again", None),
            user(11, FileUserKind::Service, "Print Spooler", Some("Spooler")),
            user(12, FileUserKind::Explorer, "Windows Explorer", None),
        ];
        let rows = rows_for_files(&users, None, Language::English);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].name, "Notepad");
        assert_eq!(rows[0].detail, "Notepad");
        assert_eq!(rows[0].key, None);
        assert_eq!(rows[1].detail, "Service Spooler");
        assert_eq!(rows[2].detail, "Windows Explorer");
    }

    #[test]
    fn port_rows_describe_the_socket_and_sort_by_process() {
        let numbers = NumberFormat::current(Language::English);
        let connections = [
            connection(40, 80, Some(TcpState::Established)),
            connection(30, 80, Some(TcpState::Listen)),
            connection(30, 80, Some(TcpState::Listen)),
            connection(0, 80, Some(TcpState::TimeWait)),
            connection(50, 80, None),
        ];
        let rows = rows_for_ports(&connections, None, Language::English, &numbers);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].pid, 30);
        assert_eq!(rows[0].detail, "TCP 0.0.0.0:80 listening");
        assert_eq!(rows[0].name, "Process 30 (not running)");
        assert_eq!(rows[1].detail, "TCP 0.0.0.0:80 → 127.0.0.1:5000 connected");
        assert_eq!(rows[2].detail, "UDP 0.0.0.0:80");
    }

    #[test]
    fn directories_report_unsupported_and_other_errors_a_generic_message() {
        let numbers = NumberFormat::current(Language::English);
        let state = |raw| state_for("x".into(), raw, None, Language::English, &numbers);
        assert_eq!(
            state(WhoRaw::Files(Err(io::Error::from(
                io::ErrorKind::Unsupported
            )))),
            WhoState::Message {
                target: "x".into(),
                message: Key::WhoFolder
            }
        );
        assert_eq!(
            state(WhoRaw::Ports(Err(io::Error::from(
                io::ErrorKind::PermissionDenied
            )))),
            WhoState::Message {
                target: "x".into(),
                message: Key::WhoError
            }
        );
        assert!(matches!(
            state(WhoRaw::Files(Ok(Vec::new()))),
            WhoState::Rows { rows, empty: Key::WhoNoUsers, .. } if rows.is_empty()
        ));
    }

    fn found(pid: u32, handle: u64, name: &str) -> rtm_core::handles::HandleMatch {
        rtm_core::handles::HandleMatch {
            pid,
            create_time: 500 + u64::from(pid),
            handle,
            type_name: "File".into(),
            name: name.into(),
            object: 0x1000 + handle,
            access: 0x12,
            type_index: 37,
        }
    }

    #[test]
    fn handle_rows_carry_the_handle_and_the_notes_say_what_is_missing() {
        let numbers = NumberFormat::current(Language::English);
        let search = HandleSearch {
            matches: vec![
                found(40, 0x20, r"C:\data\b.txt"),
                found(30, 0x10, r"C:\data\a.txt"),
                found(0, 0x08, r"C:\data\idle.txt"),
            ],
            inaccessible_processes: 54,
            timed_out: true,
            ..HandleSearch::default()
        };
        let (rows, note) = rows_for_handles(&search, None, Language::English, &numbers, false);
        assert_eq!(rows.len(), 2);
        assert_eq!(
            (rows[0].pid, rows[0].handle.map(|t| t.handle)),
            (30, Some(0x10))
        );
        assert_eq!(rows[0].detail, r"File · C:\data\a.txt");
        assert_eq!(rows[0].name, "Process 30 (not running)");
        assert_eq!(rows[0].key, None);
        let note = note.unwrap();
        assert!(
            note.contains("54 processes could not be inspected (run as administrator"),
            "{note}"
        );
        assert!(note.contains("timed out"), "{note}");
        let (_, elevated_note) = rows_for_handles(&search, None, Language::English, &numbers, true);
        assert!(!elevated_note.unwrap().contains("run as administrator"));
        let clean = HandleSearch::default();
        assert_eq!(
            rows_for_handles(&clean, None, Language::English, &numbers, false),
            (Vec::new(), None)
        );
    }

    #[test]
    fn a_failed_handle_search_is_a_message_and_a_long_one_is_truncated() {
        let numbers = NumberFormat::current(Language::English);
        let failed = HandleSearch {
            error: Some("denied".into()),
            ..HandleSearch::default()
        };
        assert!(matches!(
            handles_state(
                "x".into(),
                &failed,
                None,
                Language::English,
                &numbers,
                false
            ),
            WhoState::Message {
                message: Key::WhoError,
                ..
            }
        ));
        let many = HandleSearch {
            matches: (0..250).map(|n| found(10 + n, 4, "x")).collect(),
            ..HandleSearch::default()
        };
        let (rows, note) = rows_for_handles(&many, None, Language::English, &numbers, true);
        assert_eq!(rows.len(), MAX_ROWS);
        assert_eq!(note.as_deref(), Some("Showing 200 of 250 handles."));
    }

    #[test]
    fn targets_name_the_file_or_port() {
        assert_eq!(WhoQuery::Port(8080).target(), ":8080");
        assert_eq!(
            WhoQuery::Files(vec![PathBuf::from(r"C:\data\report.xlsx")]).target(),
            "report.xlsx"
        );
        assert_eq!(
            WhoQuery::Files(vec![PathBuf::from(r"C:\a.txt"), PathBuf::from(r"C:\b.txt")]).target(),
            "a.txt (+1)"
        );
    }
}
