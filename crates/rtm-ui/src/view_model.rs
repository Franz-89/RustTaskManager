use crate::{metrics, strings::Key};
use rtm_core::model::{ProcessKey, ProcessStats, SamplingMode, Signature, Snapshot};
use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
};

pub const DEFAULT_WINDOWS_DIRECTORY: &str = r"c:\windows";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    App,
    Tree,
    List,
}

impl Mode {
    pub const ALL: [Self; 3] = [Self::App, Self::Tree, Self::List];

    pub fn label(self) -> Key {
        match self {
            Self::App => Key::App,
            Self::Tree => Key::Tree,
            Self::List => Key::List,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::Tree => "tree",
            Self::List => "list",
        }
    }
}

macro_rules! columns {
    ($($column:ident => ($id:literal, $width:literal, $default:literal, $numeric:literal)),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Column { $($column),+ }

        impl Column {
            pub const ALL: &[Self] = &[$(Self::$column),+];
            pub fn id(self) -> &'static str { match self { $(Self::$column => $id),+ } }
            pub fn from_id(id: &str) -> Option<Self> { Self::ALL.iter().copied().find(|c| c.id() == id) }
            pub fn label(self) -> Key { match self { $(Self::$column => Key::$column),+ } }
            pub fn numeric(self) -> bool { match self { $(Self::$column => $numeric),+ } }
            pub fn defaults(self) -> ColumnSetting {
                match self { $(Self::$column => ColumnSetting { column: self, width: $width, visible: $default }),+ }
            }
        }
    };
}

columns! {
    Name => ("name", 256, true, false), Status => ("status", 108, true, false),
    Cpu => ("cpu", 76, true, true), Memory => ("memory", 116, true, true),
    Io => ("io", 104, true, true), Gpu => ("gpu", 74, true, true),
    Pid => ("pid", 76, false, true), ParentPid => ("parent_pid", 110, false, true),
    Session => ("session", 76, false, true), Description => ("description", 210, false, false),
    Publisher => ("publisher", 160, false, false), Version => ("version", 120, false, false),
    Signature => ("signature", 140, false, false), Path => ("path", 250, false, false),
    CommandLine => ("command_line", 280, false, false), Threads => ("threads", 76, false, true),
    Handles => ("handles", 76, false, true), WorkingSet => ("working_set", 120, false, true),
    PeakWorkingSet => ("peak_working_set", 132, false, true), IoRead => ("io_read", 112, false, true),
    IoWrite => ("io_write", 112, false, true), CpuTime => ("cpu_time", 100, false, true),
    WindowTitle => ("window_title", 220, false, false),
}

impl Column {
    pub fn text_value(self, process: &ProcessStats) -> &str {
        let details = process.details.as_deref();
        let file = details.and_then(|details| details.file_info.as_deref());
        match self {
            Self::Name => &process.name,
            Self::Description => file.and_then(|f| f.description.as_deref()).unwrap_or(""),
            Self::Publisher => file.and_then(|f| f.company.as_deref()).unwrap_or(""),
            Self::Version => file.and_then(|f| f.version.as_deref()).unwrap_or(""),
            Self::Path => details.and_then(|d| d.image_path.as_deref()).unwrap_or(""),
            Self::CommandLine => details
                .and_then(|d| d.command_line.as_deref())
                .unwrap_or(""),
            Self::WindowTitle => process.window.as_ref().map_or("", |w| &w.title),
            _ => "",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColumnSetting {
    pub column: Column,
    /// Width in DIPs at 96 DPI.
    pub width: u16,
    pub visible: bool,
}

pub fn default_columns() -> Vec<ColumnSetting> {
    Column::ALL.iter().map(|column| column.defaults()).collect()
}

pub fn normalize_width(width: u16) -> u16 {
    width.clamp(metrics::MIN_COLUMN, metrics::MAX_COLUMN)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sort {
    pub column: Column,
    pub descending: bool,
}

impl Default for Sort {
    fn default() -> Self {
        Self {
            column: Column::Name,
            descending: false,
        }
    }
}

impl Sort {
    pub fn by(self, column: Column) -> Self {
        Self {
            column,
            descending: if self.column == column {
                !self.descending
            } else {
                column.numeric()
            },
        }
    }
}

#[derive(Clone, Debug)]
pub struct ViewState {
    pub mode: Mode,
    pub sort: Sort,
    pub filter: String,
    pub expanded: HashSet<ProcessKey>,
    pub filter_collapsed: HashSet<ProcessKey>,
    pub columns: Vec<ColumnSetting>,
    /// Case-folded, without a trailing separator.
    pub windows_directory: String,
}

impl Default for ViewState {
    fn default() -> Self {
        Self {
            mode: Mode::App,
            sort: Sort::default(),
            filter: String::new(),
            expanded: HashSet::new(),
            filter_collapsed: HashSet::new(),
            columns: default_columns(),
            windows_directory: DEFAULT_WINDOWS_DIRECTORY.into(),
        }
    }
}

impl ViewState {
    pub fn set_expanded(&mut self, key: ProcessKey, open: bool) {
        if open {
            self.expanded.insert(key);
            self.filter_collapsed.remove(&key);
        } else {
            self.expanded.remove(&key);
            if !self.filter.trim().is_empty() {
                self.filter_collapsed.insert(key);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Background,
    Windows,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Values {
    pub cpu: f64,
    pub memory: u64,
    pub working_set: u64,
    pub peak_working_set: u64,
    pub io_read: f64,
    pub io_write: f64,
    pub io_other: f64,
    pub gpu: Option<f64>,
    pub threads: u64,
    pub handles: u64,
    pub cpu_time: std::time::Duration,
    pub hung: bool,
}

impl Values {
    fn add(&mut self, process: &ProcessStats) {
        self.cpu += f64::from(process.cpu_percent);
        self.memory = self.memory.saturating_add(process.private_bytes);
        self.working_set = self.working_set.saturating_add(process.working_set);
        self.peak_working_set = self
            .peak_working_set
            .saturating_add(process.peak_working_set);
        self.io_read += process.io_rates.read_bytes_per_sec;
        self.io_write += process.io_rates.write_bytes_per_sec;
        self.io_other += process.io_rates.other_bytes_per_sec;
        if let Some(gpu) = process.gpu {
            *self.gpu.get_or_insert(0.0) += f64::from(gpu.utilization_percent);
        }
        self.threads += u64::from(process.thread_count);
        self.handles += u64::from(process.handle_count);
        self.cpu_time = self.cpu_time.saturating_add(process.cpu_time);
        self.hung |= process.window.as_ref().is_some_and(|window| window.hung);
    }

    pub fn io(self) -> f64 {
        self.io_read + self.io_write + self.io_other
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowKind {
    Section(Section),
    Process,
    Group { members: usize },
}

#[derive(Clone, Debug)]
pub struct Row {
    pub kind: RowKind,
    pub key: Option<ProcessKey>,
    pub parent: Option<ProcessKey>,
    /// Index into the snapshot used to build this row.
    pub process_index: Option<usize>,
    pub depth: u16,
    pub expandable: bool,
    pub open: bool,
    pub values: Values,
}

impl Row {
    fn process(index: usize, snapshot: &Snapshot, parent: Option<ProcessKey>) -> Self {
        let process = &snapshot.processes[index];
        let mut values = Values::default();
        values.add(process);
        Self {
            kind: RowKind::Process,
            key: Some(process.key),
            parent,
            process_index: Some(index),
            depth: u16::from(parent.is_some()),
            expandable: false,
            open: false,
            values,
        }
    }

    fn section(section: Section) -> Self {
        Self {
            kind: RowKind::Section(section),
            key: None,
            parent: None,
            process_index: None,
            depth: 0,
            expandable: false,
            open: false,
            values: Values::default(),
        }
    }

    pub fn stats<'a>(&self, snapshot: &'a Snapshot) -> Option<&'a ProcessStats> {
        self.process_index
            .and_then(|index| snapshot.processes.get(index))
    }

    pub fn name<'a>(&self, process: &'a ProcessStats) -> &'a str {
        if self.is_group() {
            let description = Column::Description.text_value(process);
            if !description.is_empty() {
                return description;
            }
        }
        &process.name
    }

    fn is_group(&self) -> bool {
        matches!(self.kind, RowKind::Group { .. })
    }
}

#[derive(Debug, Default)]
pub struct Rows {
    pub items: Vec<Row>,
    pub matched_processes: usize,
}

pub fn build_rows(snapshot: &Snapshot, state: &ViewState) -> Rows {
    let query = state.filter.trim().to_lowercase();
    let matches: Vec<_> = snapshot
        .processes
        .iter()
        .map(|process| matches_filter(process, &query))
        .collect();
    let matched_processes = matches.iter().filter(|&&matched| matched).count();
    let items = match state.mode {
        Mode::App => app_rows(snapshot, state, &matches, !query.is_empty()),
        Mode::List | Mode::Tree => {
            let mut rows: Vec<_> = matches
                .iter()
                .enumerate()
                .filter(|&(_, matched)| *matched)
                .map(|(index, _)| Row::process(index, snapshot, None))
                .collect();
            sort_rows(&mut rows, snapshot, state.sort, |row| row);
            rows
        }
    };
    Rows {
        items,
        matched_processes,
    }
}

fn matches_filter(process: &ProcessStats, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    (query.bytes().all(|b| b.is_ascii_digit()) && process.key.pid.to_string().starts_with(query))
        || [
            Column::Name,
            Column::Description,
            Column::Path,
            Column::CommandLine,
            Column::WindowTitle,
        ]
        .into_iter()
        .any(|column| column.text_value(process).to_lowercase().contains(query))
}

struct AppGroup {
    root: Row,
    members: Vec<usize>,
}

fn app_rows(snapshot: &Snapshot, state: &ViewState, matches: &[bool], filtering: bool) -> Vec<Row> {
    let mut groups = HashMap::<_, AppGroup>::new();
    for (index, process) in snapshot.processes.iter().enumerate() {
        let key = snapshot
            .process(process.app_root.pid)
            .filter(|root| root.key == process.app_root)
            .map_or(process.key, |root| root.key);
        let group = groups.entry(key).or_insert_with(|| {
            let root_index = snapshot
                .processes
                .binary_search_by_key(&key.pid, |p| p.key.pid)
                .unwrap_or(index);
            let mut root = Row::process(root_index, snapshot, None);
            root.values = Values::default();
            AppGroup {
                root,
                members: Vec::new(),
            }
        });
        group.root.values.add(process);
        group.members.push(index);
    }

    let mut sections = [Vec::new(), Vec::new(), Vec::new()];
    for (key, mut group) in groups {
        if !group.members.iter().any(|&index| matches[index]) {
            continue;
        }
        let Some(root) = group.root.stats(snapshot) else {
            continue;
        };
        let section = if is_windows_process(root, &state.windows_directory) {
            2
        } else if root.window.is_none() {
            1
        } else {
            0
        };
        group.root.expandable = group.members.len() > 1;
        if group.root.expandable || section == 0 {
            group.root.kind = RowKind::Group {
                members: group.members.len(),
            };
        }
        group
            .members
            .retain(|&index| snapshot.processes[index].key != key && matches[index]);
        if filtering {
            group.root.expandable &= !group.members.is_empty();
        }
        group.root.open = group.root.expandable
            && (state.expanded.contains(&key)
                || (filtering && !state.filter_collapsed.contains(&key)));
        sections[section].push(group);
    }

    let mut rows = Vec::with_capacity(snapshot.processes.len() + 2);
    for (section, mut groups) in [None, Some(Section::Background), Some(Section::Windows)]
        .into_iter()
        .zip(sections)
    {
        if groups.is_empty() {
            continue;
        }
        if let Some(section) = section {
            rows.push(Row::section(section));
        }
        sort_rows(&mut groups, snapshot, state.sort, |group| &group.root);
        for group in groups {
            if group.root.open {
                let mut children: Vec<_> = group
                    .members
                    .into_iter()
                    .map(|index| Row::process(index, snapshot, group.root.key))
                    .collect();
                sort_rows(&mut children, snapshot, state.sort, |row| row);
                rows.push(group.root);
                rows.extend(children);
            } else {
                rows.push(group.root);
            }
        }
    }
    rows
}

fn is_windows_process(process: &ProcessStats, windows_dir: &str) -> bool {
    process.session_id == 0
        && Column::Path
            .text_value(process)
            .to_lowercase()
            .strip_prefix(windows_dir)
            .is_some_and(|suffix| suffix.starts_with(['\\', '/']))
}

fn sort_rows<T>(rows: &mut [T], snapshot: &Snapshot, sort: Sort, row: impl Fn(&T) -> &Row) {
    if rows.len() < 2 {
        return;
    }
    let column = sort.column;
    if !column.numeric() && !matches!(column, Column::Status | Column::Signature) {
        rows.sort_by_cached_key(|item| {
            let row = row(item);
            let text = row
                .stats(snapshot)
                .map_or("", |process| {
                    if column == Column::Name {
                        row.name(process)
                    } else {
                        column.text_value(process)
                    }
                })
                .to_lowercase();
            (SortText(text, sort.descending), row.key)
        });
        return;
    }
    rows.sort_unstable_by(|a, b| {
        let (a, b) = (row(a), row(b));
        let order = compare_values(a, b, snapshot, column);
        (if sort.descending {
            order.reverse()
        } else {
            order
        })
        .then_with(|| a.key.cmp(&b.key))
    });
}

#[derive(PartialEq, Eq)]
struct SortText(String, bool);

impl Ord for SortText {
    fn cmp(&self, other: &Self) -> Ordering {
        match self.1.cmp(&other.1) {
            Ordering::Equal if self.1 => other.0.cmp(&self.0),
            Ordering::Equal => self.0.cmp(&other.0),
            order => order,
        }
    }
}

impl PartialOrd for SortText {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn compare_values(a: &Row, b: &Row, snapshot: &Snapshot, column: Column) -> Ordering {
    let (x, y) = (a.values, b.values);
    let (Some(ap), Some(bp)) = (a.stats(snapshot), b.stats(snapshot)) else {
        return Ordering::Equal;
    };
    match column {
        Column::Status => x.hung.cmp(&y.hung),
        Column::Cpu => x.cpu.total_cmp(&y.cpu),
        Column::Memory => x.memory.cmp(&y.memory),
        Column::Io => x.io().total_cmp(&y.io()),
        Column::Gpu => x.gpu.unwrap_or(-1.0).total_cmp(&y.gpu.unwrap_or(-1.0)),
        Column::Pid => ap.key.pid.cmp(&bp.key.pid),
        Column::ParentPid => ap.parent_pid.cmp(&bp.parent_pid),
        Column::Session => ap.session_id.cmp(&bp.session_id),
        Column::Threads => x.threads.cmp(&y.threads),
        Column::Handles => x.handles.cmp(&y.handles),
        Column::WorkingSet => x.working_set.cmp(&y.working_set),
        Column::PeakWorkingSet => x.peak_working_set.cmp(&y.peak_working_set),
        Column::IoRead => x.io_read.total_cmp(&y.io_read),
        Column::IoWrite => x.io_write.total_cmp(&y.io_write),
        Column::CpuTime => x.cpu_time.cmp(&y.cpu_time),
        Column::Signature => signature_key(ap).cmp(&signature_key(bp)),
        _ => Ordering::Equal,
    }
}

pub fn signature(process: &ProcessStats) -> Option<&Signature> {
    Some(&process.details.as_ref()?.file_info.as_ref()?.signature)
}

fn signature_key(p: &ProcessStats) -> (u8, &str) {
    match signature(p) {
        None | Some(Signature::Pending) => (0, ""),
        Some(Signature::Invalid) => (1, ""),
        Some(Signature::Signed { signer }) => (2, signer),
        Some(Signature::Unknown) => (3, ""),
        Some(Signature::Unsigned) => (4, ""),
    }
}

pub fn retain_live_keys(keys: &mut HashSet<ProcessKey>, snapshot: &Snapshot) {
    if snapshot.mode == SamplingMode::Full {
        keys.retain(|&key| {
            snapshot
                .process(key.pid)
                .is_some_and(|process| process.key == key)
        });
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use rtm_core::model::{
        GpuProcessStats, IoCounters, IoRates, ProcessDetails, SystemStats, WindowInfo,
    };
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };

    pub(crate) fn process(pid: u32, name: &str) -> ProcessStats {
        let key = ProcessKey {
            pid,
            create_time: u64::from(pid) * 10,
        };
        ProcessStats {
            key,
            parent_pid: 0,
            session_id: 1,
            name: Arc::from(name),
            cpu_time: Duration::ZERO,
            cpu_percent: 0.0,
            private_bytes: 0,
            working_set: 0,
            peak_working_set: 0,
            handle_count: 0,
            thread_count: 0,
            io_total: IoCounters::default(),
            io_rates: IoRates::default(),
            gpu: None,
            window: None,
            details: None,
            app_root: key,
        }
    }

    pub(crate) fn snapshot(mut processes: Vec<ProcessStats>) -> Snapshot {
        processes.sort_unstable_by_key(|p| p.key.pid);
        Snapshot {
            seq: 1,
            taken_at: Instant::now(),
            elapsed: Duration::from_secs(1),
            mode: SamplingMode::Full,
            system: SystemStats::default(),
            processes,
            started: Vec::new(),
            exited: Vec::new(),
        }
    }

    fn pids(rows: &Rows) -> Vec<u32> {
        rows.items
            .iter()
            .filter_map(|row| row.key.map(|key| key.pid))
            .collect()
    }

    #[test]
    fn flat_sort_is_case_insensitive_and_ties_use_process_identity() {
        let mut slow = process(5, "Zebra");
        slow.cpu_percent = 2.0;
        let mut fast = process(8, "aardvark");
        fast.cpu_percent = 5.0;
        let snap = snapshot(vec![fast, process(2, "Aardvark"), slow]);
        let mut state = ViewState {
            mode: Mode::List,
            ..ViewState::default()
        };
        assert_eq!(pids(&build_rows(&snap, &state)), [2, 8, 5]);
        state.sort = state.sort.by(Column::Cpu);
        assert_eq!(pids(&build_rows(&snap, &state)), [8, 5, 2]);
        state.sort = state.sort.by(Column::Cpu);
        assert_eq!(pids(&build_rows(&snap, &state)), [2, 5, 8]);
    }

    #[test]
    fn filter_keeps_app_root_and_uses_pid_prefix_and_details() {
        let root = process(12, "Editor");
        let mut match_child = process(210, "host.exe");
        match_child.app_root = root.key;
        match_child.details = Some(Arc::new(ProcessDetails {
            command_line: Some(Arc::from("host.exe --INDEX files")),
            ..ProcessDetails::default()
        }));
        let mut other_child = process(300, "worker.exe");
        other_child.app_root = root.key;
        let snap = snapshot(vec![root, match_child, other_child, process(5, "other")]);
        let mut state = ViewState {
            filter: "  index  ".into(),
            ..ViewState::default()
        };
        let rows = build_rows(&snap, &state);
        assert_eq!(pids(&rows), [12, 210]);
        assert_eq!(rows.matched_processes, 1);
        assert_eq!(rows.items[2].depth, 1);
        assert_eq!(rows.items[2].parent, rows.items[1].key);
        state.filter = "21".into();
        assert_eq!(pids(&build_rows(&snap, &state)), [12, 210]);
    }

    #[test]
    fn app_totals_include_collapsed_members_and_sections_follow_windows_path() {
        let mut root = process(10, "Photo.exe");
        root.window = Some(WindowInfo {
            hwnd: 1,
            title: Arc::from("Photo"),
            hung: false,
        });
        root.cpu_percent = 2.5;
        root.private_bytes = 12;
        root.io_rates.read_bytes_per_sec = 10.0;
        let mut child = process(11, "helper.exe");
        child.app_root = root.key;
        child.cpu_percent = 3.0;
        child.private_bytes = 5;
        child.io_rates.write_bytes_per_sec = 20.0;
        child.gpu = Some(GpuProcessStats {
            utilization_percent: 4.0,
            ..Default::default()
        });
        let mut system = process(13, "service.exe");
        system.session_id = 0;
        system.details = Some(Arc::new(ProcessDetails {
            image_path: Some(Arc::from(r"C:\WINDOWS\System32\service.exe")),
            ..ProcessDetails::default()
        }));
        let snap = snapshot(vec![
            root.clone(),
            child,
            process(12, "background.exe"),
            system,
        ]);
        let mut state = ViewState::default();
        let rows = build_rows(&snap, &state).items;
        assert_eq!(rows[0].kind, RowKind::Group { members: 2 });
        assert!(rows[0].expandable && !rows[0].open);
        assert_eq!(rows[0].values.cpu, 5.5);
        assert_eq!(rows[0].values.memory, 17);
        assert_eq!(rows[0].values.io(), 30.0);
        assert_eq!(rows[0].values.gpu, Some(4.0));
        assert_eq!(rows[1].kind, RowKind::Section(Section::Background));
        assert_eq!(rows[3].kind, RowKind::Section(Section::Windows));
        state.expanded.insert(root.key);
        assert_eq!(pids(&build_rows(&snap, &state)), [10, 11, 12, 13]);
    }
}
