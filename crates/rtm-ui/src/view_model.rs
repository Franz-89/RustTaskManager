use crate::{
    metrics,
    strings::{Key, Language},
    users::UserMap,
};
use rtm_core::etw::EtwRates;
use rtm_core::model::{FileInfo, ProcessKey, ProcessStats, SamplingMode, Signature, Snapshot};
use std::sync::Arc;
use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
};

pub const DEFAULT_WINDOWS_DIRECTORY: &str = r"c:\windows";
pub const AUTO_NAME_WIDTH: u16 = 0;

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
    ($($column:ident => ($id:literal, $width:expr, $default:literal, $numeric:literal)),+ $(,)?) => {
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
    Name => ("name", AUTO_NAME_WIDTH, true, false), Status => ("status", 108, true, false),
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
    WindowTitle => ("window_title", 220, false, false), User => ("user", 150, false, false),
    Security => ("security", 200, false, false),
    Network => ("network", 96, false, true), Disk => ("disk", 96, false, true),
}

impl Column {
    /// The plain-language explanation of the column, for the header tooltip. Obvious
    /// columns (name, CPU, status...) have none.
    pub fn help(self) -> Option<Key> {
        Some(match self {
            Self::Pid => Key::HelpPid,
            Self::ParentPid => Key::HelpParentPid,
            Self::Session => Key::HelpSession,
            Self::Signature => Key::HelpSignature,
            Self::CommandLine => Key::HelpCommandLine,
            Self::Threads => Key::HelpThreads,
            Self::Handles => Key::HelpHandles,
            Self::WorkingSet => Key::HelpWorkingSet,
            Self::PeakWorkingSet => Key::HelpPeakWorkingSet,
            Self::IoRead => Key::HelpIoRead,
            Self::IoWrite => Key::HelpIoWrite,
            Self::Io => Key::HelpIo,
            Self::CpuTime => Key::HelpCpuTime,
            _ => return None,
        })
    }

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

impl ColumnSetting {
    pub fn is_visible(self, gpu_available: bool) -> bool {
        self.visible && (self.column != Column::Gpu || gpu_available)
    }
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
    pub language: Language,
    /// Case-folded, without a trailing separator.
    pub windows_directory: String,
    /// Owner of each process, when it is known (see `users`).
    pub users: Arc<UserMap>,
    /// Per-process network and disk traffic from ETW, when it is running.
    pub etw: Arc<EtwTable>,
    /// Processes that run from an unusual place (the Security column).
    pub security: Arc<SecurityMap>,
    /// CPU shown as 100% = one fully used logical core (up to N x 100%) instead of the
    /// share of the whole machine as Windows does.
    pub cpu_per_core: bool,
}

/// The processes that run from a location any user-level program can write to.
pub type SecurityMap = HashMap<ProcessKey, rtm_core::security::RiskReason>;

/// Per-process ETW counters, by pid, for the Network and Disk columns.
#[derive(Clone, Debug, Default)]
pub struct EtwTable {
    /// The network counters are being collected (the Network column has numbers).
    pub network: bool,
    /// The disk counters are being collected (otherwise Disk shows the I/O counters).
    pub disk: bool,
    pub rates: HashMap<u32, EtwRates>,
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
            language: Language::default(),
            windows_directory: DEFAULT_WINDOWS_DIRECTORY.into(),
            users: Arc::default(),
            etw: Arc::default(),
            security: Arc::default(),
            cpu_per_core: false,
        }
    }
}

impl ViewState {
    fn is_expanded(&self, key: ProcessKey, filtering: bool) -> bool {
        self.expanded.contains(&key) || (filtering && !self.filter_collapsed.contains(&key))
    }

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
    /// CPU as displayed and sorted: the share of the machine, times the logical processor
    /// count in per-core mode.
    pub cpu: f64,
    /// CPU as a share of the whole machine (0..=100, summed for groups), for the heat colour.
    pub cpu_share: f64,
    pub memory: u64,
    pub working_set: u64,
    pub peak_working_set: u64,
    pub io_read: f64,
    pub io_write: f64,
    pub io_other: f64,
    pub gpu: Option<f64>,
    /// Network bytes per second (sent plus received); `None` while ETW is not running.
    pub net: Option<f64>,
    /// File bytes per second from ETW, or the read and write rates of the I/O counters.
    pub disk: f64,
    pub threads: u64,
    pub handles: u64,
    pub cpu_time: std::time::Duration,
    pub hung: bool,
}

impl Values {
    fn add(&mut self, process: &ProcessStats, etw: &EtwTable, cpu_scale: f64) {
        self.cpu += f64::from(process.cpu_percent) * cpu_scale;
        self.cpu_share += f64::from(process.cpu_percent);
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
        let traffic = etw.rates.get(&process.key.pid).copied().unwrap_or_default();
        if etw.network {
            *self.net.get_or_insert(0.0) += (traffic.net_sent + traffic.net_recv) as f64;
        }
        self.disk += if etw.disk {
            (traffic.disk_read + traffic.disk_written) as f64
        } else {
            process.io_rates.read_bytes_per_sec + process.io_rates.write_bytes_per_sec
        };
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
    /// File facts borrowed from a related process when this one has no icon.
    pub file_fallback: Option<Arc<FileInfo>>,
}

impl Row {
    fn process(
        index: usize,
        snapshot: &Snapshot,
        parent: Option<ProcessKey>,
        state: &ViewState,
    ) -> Self {
        let process = &snapshot.processes[index];
        let mut values = Values::default();
        values.add(process, &state.etw, cpu_scale(snapshot, state));
        Self {
            kind: RowKind::Process,
            key: Some(process.key),
            parent,
            process_index: Some(index),
            depth: u16::from(parent.is_some()),
            expandable: false,
            open: false,
            values,
            file_fallback: None,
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
            file_fallback: None,
        }
    }

    pub fn stats<'a>(&self, snapshot: &'a Snapshot) -> Option<&'a ProcessStats> {
        self.process_index
            .and_then(|index| snapshot.processes.get(index))
    }

    pub fn name<'a>(&self, process: &'a ProcessStats) -> &'a str {
        if self.is_group() {
            if process
                .details
                .as_ref()
                .is_some_and(|details| details.package_full_name.is_some())
                && let Some(window) = &process.window
                && !window.title.trim().is_empty()
            {
                return &window.title;
            }
            let description = Column::Description.text_value(process);
            if !description.trim().is_empty() {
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

/// Factor from the sampled CPU share (of the whole machine) to the displayed value.
fn cpu_scale(snapshot: &Snapshot, state: &ViewState) -> f64 {
    f64::from(snapshot.cpu_scale(state.cpu_per_core))
}

pub fn build_rows(snapshot: &Snapshot, state: &ViewState) -> Rows {
    let filter = ParsedFilter::parse(&state.filter);
    let matches: Vec<_> = snapshot
        .processes
        .iter()
        .map(|process| matches_filter(process, &filter, &state.users))
        .collect();
    let matched_processes = matches.iter().filter(|&&matched| matched).count();
    let filtering = !filter.is_empty();
    let items = match state.mode {
        Mode::App => app_rows(snapshot, state, &matches, filtering),
        Mode::Tree => tree_rows(snapshot, state, matches, filtering),
        Mode::List => {
            let mut rows: Vec<_> = matches
                .iter()
                .enumerate()
                .filter(|&(_, matched)| *matched)
                .map(|(index, _)| Row::process(index, snapshot, None, state))
                .collect();
            sort_rows(&mut rows, snapshot, state, |row| row);
            rows
        }
    };
    let mut items = items;
    let fallbacks = icon_fallbacks(snapshot);
    if fallbacks.iter().any(Option::is_some) {
        for row in &mut items {
            row.file_fallback = row
                .process_index
                .and_then(|index| fallbacks.get(index)?.clone());
        }
    }
    Rows {
        items,
        matched_processes,
    }
}

const ICON_ANCESTOR_HOPS: usize = 8;

fn icon_of(process: &ProcessStats) -> Option<&Arc<FileInfo>> {
    let info = process.details.as_ref()?.file_info.as_ref()?;
    info.icon.is_some().then_some(info)
}

/// For every process without an icon, the file facts of another process in the
/// snapshot with the same image name that has one (for example Chrome's sandboxed
/// children, whose image cannot be queried). An ancestor with that name wins over
/// the first other process. One name map per snapshot, built only from processes
/// that have an icon, and only when some process lacks one.
fn icon_fallbacks(snapshot: &Snapshot) -> Vec<Option<Arc<FileInfo>>> {
    let processes = &snapshot.processes;
    let mut result = vec![None; processes.len()];
    if processes.iter().all(|process| icon_of(process).is_some()) {
        return result;
    }
    let mut by_name = HashMap::<&str, &Arc<FileInfo>>::new();
    for process in processes {
        if let Some(info) = icon_of(process) {
            by_name.entry(&process.name).or_insert(info);
        }
    }
    for (index, process) in processes.iter().enumerate() {
        if icon_of(process).is_some() || !by_name.contains_key(&*process.name) {
            continue;
        }
        let mut found = None;
        let mut current = process;
        for _ in 0..ICON_ANCESTOR_HOPS {
            let Ok(parent) = processes.binary_search_by_key(&current.parent_pid, |p| p.key.pid)
            else {
                break;
            };
            let parent = &processes[parent];
            // Strictly decreasing creation times rule out PID reuse and cycles.
            if parent.key.create_time >= current.key.create_time {
                break;
            }
            if parent.name.eq_ignore_ascii_case(&process.name)
                && let Some(info) = icon_of(parent)
            {
                found = Some(info);
                break;
            }
            current = parent;
        }
        result[index] = found
            .or_else(|| by_name.get(&*process.name).copied())
            .cloned();
    }
    result
}

fn tree_rows(
    snapshot: &Snapshot,
    state: &ViewState,
    mut included: Vec<bool>,
    filtering: bool,
) -> Vec<Row> {
    let processes = &snapshot.processes;
    let parents: Vec<_> = processes
        .iter()
        .map(|child| {
            if child.parent_pid == 0 {
                return None;
            }
            let parent = processes
                .binary_search_by_key(&child.parent_pid, |process| process.key.pid)
                .ok()?;
            // Strictly decreasing creation times rule out PID reuse, self-parents and cycles.
            (processes[parent].key.create_time < child.key.create_time).then_some(parent)
        })
        .collect();
    if filtering {
        for index in 0..processes.len() {
            if !included[index] {
                continue;
            }
            let mut ancestor = parents[index];
            while let Some(parent) = ancestor {
                if included[parent] {
                    break;
                }
                included[parent] = true;
                ancestor = parents[parent];
            }
        }
    }

    let mut roots = Vec::new();
    let mut children = vec![Vec::new(); processes.len()];
    for (index, parent) in parents
        .into_iter()
        .enumerate()
        .filter(|(i, _)| included[*i])
    {
        let row = Row::process(index, snapshot, parent.map(|i| processes[i].key), state);
        if let Some(parent) = parent {
            children[parent].push(row);
        } else {
            roots.push(row);
        }
    }

    sort_rows(&mut roots, snapshot, state, |row| row);
    roots.reverse();
    let mut rows = Vec::new();
    // Visit depth first without recursion, including for very deep process trees.
    while let Some(mut row) = roots.pop() {
        if let (Some(index), Some(key)) = (row.process_index, row.key) {
            let siblings = &mut children[index];
            row.expandable = !siblings.is_empty();
            row.open = row.expandable && state.is_expanded(key, filtering);
            if row.open {
                sort_rows(siblings, snapshot, state, |row| row);
                for mut child in siblings.drain(..).rev() {
                    child.depth = row.depth.saturating_add(1);
                    roots.push(child);
                }
            }
        }
        rows.push(row);
    }
    rows
}

/// The search text split into plain text and the `session:<n>` and `user:<name>` tokens.
///
/// `user:` takes the rest of the word, or a quoted text when the name has spaces
/// (`user:"NT AUTHORITY\SYSTEM"`). Several tokens of one kind are alternatives; the kinds and
/// the plain text must all match. A token without a value is ignored while it is typed and
/// `session:` followed by something that is not a number is plain text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedFilter {
    /// Case-folded plain text; empty when there is none.
    pub text: String,
    pub sessions: Vec<u32>,
    /// Case-folded user names (substrings of `DOMAIN\user`).
    pub users: Vec<String>,
}

impl ParsedFilter {
    pub fn parse(input: &str) -> Self {
        let mut parsed = Self::default();
        let mut words = Vec::new();
        let mut rest = input.trim();
        let mut tokens = false;
        while !rest.is_empty() {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            let word = &rest[..end];
            let mut consumed = end;
            if let Some(value) = strip_prefix_ignore_case(word, "session:") {
                if value.is_empty() {
                    tokens = true;
                } else if let Ok(id) = value.parse::<u32>() {
                    parsed.sessions.push(id);
                    tokens = true;
                } else {
                    words.push(word);
                }
            } else if let Some(value) = strip_prefix_ignore_case(word, "user:") {
                tokens = true;
                let value = if value.starts_with('"') {
                    // The quoted name may contain spaces: take everything up to the closing quote.
                    let tail = &rest["user:\"".len()..];
                    let close = tail.find('"').unwrap_or(tail.len());
                    consumed = ("user:\"".len() + close + 1).min(rest.len());
                    &tail[..close]
                } else {
                    value
                };
                let value = value.trim();
                if !value.is_empty() {
                    parsed.users.push(value.to_lowercase());
                }
            } else {
                words.push(word);
            }
            rest = rest[consumed..].trim_start();
        }
        parsed.text = if tokens {
            words.join(" ").to_lowercase()
        } else {
            input.trim().to_lowercase()
        };
        parsed
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty() && self.sessions.is_empty() && self.users.is_empty()
    }
}

fn strip_prefix_ignore_case<'a>(word: &'a str, prefix: &str) -> Option<&'a str> {
    let head = word.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &word[prefix.len()..])
}

/// The search token that shows only the processes of `session`.
pub fn session_token(session: u32) -> String {
    format!("session:{session}")
}

/// The search token that shows only the processes of `user`.
pub fn user_token(user: &str) -> String {
    if user.contains(char::is_whitespace) {
        format!("user:\"{user}\"")
    } else {
        format!("user:{user}")
    }
}

fn matches_filter(process: &ProcessStats, filter: &ParsedFilter, users: &UserMap) -> bool {
    if !filter.sessions.is_empty() && !filter.sessions.contains(&process.session_id) {
        return false;
    }
    if !filter.users.is_empty() {
        let Some(user) = users.get(&process.key).map(|user| user.to_lowercase()) else {
            return false;
        };
        if !filter.users.iter().any(|wanted| user.contains(wanted)) {
            return false;
        }
    }
    let query = filter.text.as_str();
    if query.is_empty() {
        return true;
    }
    if users
        .get(&process.key)
        .is_some_and(|user| user.to_lowercase().contains(query))
    {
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
    let cpu_scale = cpu_scale(snapshot, state);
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
            let mut root = Row::process(root_index, snapshot, None, state);
            root.values = Values::default();
            AppGroup {
                root,
                members: Vec::new(),
            }
        });
        group.root.values.add(process, &state.etw, cpu_scale);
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
        group.root.open = group.root.expandable && state.is_expanded(key, filtering);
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
        sort_rows(&mut groups, snapshot, state, |group| &group.root);
        for group in groups {
            if group.root.open {
                let mut children: Vec<_> = group
                    .members
                    .into_iter()
                    .map(|index| Row::process(index, snapshot, group.root.key, state))
                    .collect();
                sort_rows(&mut children, snapshot, state, |row| row);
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

fn sort_rows<T>(rows: &mut [T], snapshot: &Snapshot, state: &ViewState, row: impl Fn(&T) -> &Row) {
    if rows.len() < 2 {
        return;
    }
    let sort = state.sort;
    if sort.column == Column::Security {
        rows.sort_by_cached_key(|item| {
            let row = row(item);
            let text = row.stats(snapshot).map_or_else(String::new, |process| {
                crate::details_model::security_text(
                    signature_of(process),
                    state.security.get(&process.key).copied(),
                    state.language,
                )
                .to_lowercase()
            });
            (SortText(text, sort.descending), row.key)
        });
        return;
    }
    if !sort.column.numeric() {
        rows.sort_by_cached_key(|item| {
            let row = row(item);
            let text = row
                .stats(snapshot)
                .map_or("", |process| match sort.column {
                    Column::Name => row.name(process),
                    Column::Status if row.values.hung => state.language.get(Key::NotResponding),
                    Column::Status if process.suspended => state.language.get(Key::Suspended),
                    Column::Signature => signature_text(process, state.language).0,
                    Column::User => state.users.get(&process.key).map_or("", |user| user),
                    column => column.text_value(process),
                })
                .to_lowercase();
            (SortText(text, sort.descending), row.key)
        });
        return;
    }
    rows.sort_unstable_by(|a, b| {
        let (a, b) = (row(a), row(b));
        compare_values(a, b, snapshot, sort).then_with(|| a.key.cmp(&b.key))
    });
}

#[derive(PartialEq, Eq)]
struct SortText(String, bool);

impl Ord for SortText {
    fn cmp(&self, other: &Self) -> Ordering {
        match self.1.cmp(&other.1) {
            Ordering::Equal => missing_last(!self.0.is_empty(), !other.0.is_empty())
                .then_with(|| sorted(self.0.cmp(&other.0), self.1)),
            order => order,
        }
    }
}

impl PartialOrd for SortText {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn sorted(order: Ordering, descending: bool) -> Ordering {
    if descending { order.reverse() } else { order }
}

fn missing_last(a_present: bool, b_present: bool) -> Ordering {
    b_present.cmp(&a_present)
}

fn compare_values(a: &Row, b: &Row, snapshot: &Snapshot, sort: Sort) -> Ordering {
    let (x, y) = (a.values, b.values);
    let (Some(ap), Some(bp)) = (a.stats(snapshot), b.stats(snapshot)) else {
        return Ordering::Equal;
    };
    let order = match sort.column {
        Column::Cpu => x.cpu.total_cmp(&y.cpu),
        Column::Memory => x.memory.cmp(&y.memory),
        Column::Io => x.io().total_cmp(&y.io()),
        Column::Gpu => {
            return missing_last(x.gpu.is_some(), y.gpu.is_some()).then_with(|| {
                sorted(
                    x.gpu
                        .unwrap_or_default()
                        .total_cmp(&y.gpu.unwrap_or_default()),
                    sort.descending,
                )
            });
        }
        Column::Network => {
            return missing_last(x.net.is_some(), y.net.is_some()).then_with(|| {
                sorted(
                    x.net
                        .unwrap_or_default()
                        .total_cmp(&y.net.unwrap_or_default()),
                    sort.descending,
                )
            });
        }
        Column::Disk => x.disk.total_cmp(&y.disk),
        Column::Pid => ap.key.pid.cmp(&bp.key.pid),
        Column::ParentPid => {
            return missing_last(ap.parent_pid != 0, bp.parent_pid != 0)
                .then_with(|| sorted(ap.parent_pid.cmp(&bp.parent_pid), sort.descending));
        }
        Column::Session => ap.session_id.cmp(&bp.session_id),
        Column::Threads => x.threads.cmp(&y.threads),
        Column::Handles => x.handles.cmp(&y.handles),
        Column::WorkingSet => x.working_set.cmp(&y.working_set),
        Column::PeakWorkingSet => x.peak_working_set.cmp(&y.peak_working_set),
        Column::IoRead => x.io_read.total_cmp(&y.io_read),
        Column::IoWrite => x.io_write.total_cmp(&y.io_write),
        Column::CpuTime => x.cpu_time.cmp(&y.cpu_time),
        _ => Ordering::Equal,
    };
    sorted(order, sort.descending)
}

/// The signature check result of a process, once the details worker has produced one.
pub fn signature_of(process: &ProcessStats) -> Option<&Signature> {
    Some(&process.details.as_ref()?.file_info.as_ref()?.signature)
}

pub fn signature_text(p: &ProcessStats, language: Language) -> (&str, bool) {
    match signature_of(p) {
        None => ("", false),
        Some(Signature::Pending) => (language.get(Key::Pending), false),
        Some(Signature::Invalid) => (language.get(Key::InvalidSignature), true),
        Some(Signature::Signed { signer }) if !signer.trim().is_empty() => (signer, false),
        Some(Signature::Signed { .. }) => (language.get(Key::Signed), false),
        Some(Signature::Unknown) => (language.get(Key::Unknown), false),
        Some(Signature::Unsigned) => (language.get(Key::Unsigned), true),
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
        FileInfo, GpuProcessStats, IoCounters, IoRates, ProcessDetails, SystemStats, WindowInfo,
    };
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };

    #[test]
    fn obvious_columns_have_no_help() {
        assert_eq!(Column::Name.help(), None);
        assert_eq!(Column::Cpu.help(), None);
        assert_eq!(Column::Status.help(), None);
    }

    #[test]
    fn pid_column_has_help() {
        assert_eq!(Column::Pid.help(), Some(Key::HelpPid));
        assert_eq!(Column::ParentPid.help(), Some(Key::HelpParentPid));
        assert_eq!(Column::Signature.help(), Some(Key::HelpSignature));
    }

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
            suspended: false,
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

    fn child(pid: u32, name: &str, parent_pid: u32) -> ProcessStats {
        ProcessStats {
            parent_pid,
            ..process(pid, name)
        }
    }

    #[test]
    fn tree_sorts_siblings_and_preserves_expansion_across_modes_and_refreshes() {
        let snap = snapshot(vec![
            process(1, "Zulu root"),
            process(2, "Beta root"),
            child(3, "Yankee", 1),
            child(4, "alpha", 1),
            child(5, "aardvark", 3),
        ]);
        let mut state = ViewState {
            mode: Mode::Tree,
            ..ViewState::default()
        };
        assert_eq!(pids(&build_rows(&snap, &state)), [2, 1]);
        let root = snap.process(1).unwrap().key;
        let branch = snap.process(3).unwrap().key;
        state.set_expanded(root, true);
        state.set_expanded(branch, true);
        state.mode = Mode::List;
        assert!(
            build_rows(&snap, &state)
                .items
                .iter()
                .all(|row| row.depth == 0)
        );
        let mut next = snap.clone();
        next.seq += 1;
        retain_live_keys(&mut state.expanded, &next);
        state.mode = Mode::Tree;
        let rows = build_rows(&next, &state);
        assert_eq!(pids(&rows), [2, 1, 4, 3, 5]);
        assert_eq!(rows.items[4].parent, Some(branch));
        assert_eq!(rows.items[4].depth, 2);
        state.sort = state.sort.by(Column::Name);
        assert_eq!(pids(&build_rows(&next, &state)), [1, 3, 5, 4, 2]);
    }

    #[test]
    fn tree_rejects_reused_pids_equal_timestamps_and_cycles() {
        let mut equal = child(10, "equal", 4);
        equal.key.create_time = 40;
        let snap = snapshot(vec![
            process(0, "idle"),
            child(1, "reused parent", 4),
            child(2, "cycle root", 3),
            child(3, "cycle child", 2),
            process(4, "younger parent"),
            child(5, "self-parent", 5),
            child(6, "missing parent", 123),
            equal,
        ]);
        let state = ViewState {
            mode: Mode::Tree,
            expanded: snap.processes.iter().map(|p| p.key).collect(),
            ..ViewState::default()
        };
        let rows = build_rows(&snap, &state);
        assert_eq!(rows.items.len(), snap.processes.len());
        let non_roots: Vec<_> = rows
            .items
            .iter()
            .filter_map(|row| Some((row.key?.pid, row.parent?.pid, row.depth)))
            .collect();
        assert_eq!(non_roots, [(3, 2, 1)]);
    }

    #[test]
    fn tree_search_reveals_ancestors_without_changing_expansion() {
        // The parent can have a higher PID than its children.
        let mut root = process(8, "root");
        root.key.create_time = 1;
        let snap = snapshot(vec![
            root,
            child(2, "needle branch", 8),
            child(3, "needle leaf", 2),
            child(4, "unrelated", 2),
        ]);
        let mut state = ViewState {
            mode: Mode::Tree,
            filter: "NEEDLE".into(),
            ..ViewState::default()
        };
        let rows = build_rows(&snap, &state);
        assert_eq!(pids(&rows), [8, 2, 3]);
        assert_eq!(rows.matched_processes, 2);
        assert!(rows.items[0].open && rows.items[1].open);
        assert!(state.expanded.is_empty());
        state.filter.clear();
        assert_eq!(pids(&build_rows(&snap, &state)), [8]);
    }

    #[test]
    fn column_sort_uses_numeric_values_and_case_insensitive_text() {
        let make = |pid, count: u32, label, name| {
            let mut p = process(pid, name);
            p.parent_pid = count;
            p.session_id = count;
            p.handle_count = count;
            p.thread_count = count;
            p.working_set = u64::MAX - 10 + u64::from(count / 10);
            p.peak_working_set = p.working_set;
            p.private_bytes = p.working_set;
            p.cpu_percent = count as f32;
            p.cpu_time = Duration::from_secs(u64::from(count));
            p.io_rates.read_bytes_per_sec = f64::from(count);
            p.io_rates.write_bytes_per_sec = f64::from(count);
            p.gpu = Some(GpuProcessStats {
                utilization_percent: count as f32,
                ..GpuProcessStats::default()
            });
            p.window = Some(WindowInfo {
                hwnd: 1,
                title: Arc::from(label),
                hung: count == 2,
            });
            p.details = Some(Arc::new(ProcessDetails {
                image_path: Some(Arc::from(label)),
                command_line: Some(Arc::from(label)),
                file_info: Some(Arc::new(FileInfo {
                    description: Some(Arc::from(label)),
                    company: Some(Arc::from(label)),
                    version: Some(Arc::from(label)),
                    icon: None,
                    signature: Signature::Signed {
                        signer: Arc::from(label),
                    },
                })),
                ..ProcessDetails::default()
            }));
            p
        };
        let snap = snapshot(vec![
            make(10, 10, "Zebra", "Zebra"),
            make(2, 2, "apple", "apple"),
        ]);
        let mut state = ViewState {
            mode: Mode::List,
            ..ViewState::default()
        };
        for &column in Column::ALL {
            state.sort = Sort {
                column,
                descending: false,
            };
            assert_eq!(pids(&build_rows(&snap, &state)), [2, 10], "{column:?}");
            state.sort.descending = true;
            let expected = if matches!(
                column,
                Column::Status | Column::User | Column::Network | Column::Security
            ) {
                [2, 10]
            } else {
                [10, 2]
            };
            assert_eq!(pids(&build_rows(&snap, &state)), expected, "{column:?}");
        }
    }

    #[test]
    fn network_and_disk_values_come_from_etw_or_from_the_io_counters() {
        let mut busy = process(2, "busy");
        busy.io_rates.read_bytes_per_sec = 7.0;
        busy.io_rates.write_bytes_per_sec = 3.0;
        let snap = snapshot(vec![process(1, "idle"), busy]);
        let values = |state: &ViewState| {
            build_rows(&snap, state)
                .items
                .iter()
                .map(|row| (row.key.map(|key| key.pid), row.values.net, row.values.disk))
                .collect::<Vec<_>>()
        };
        let mut state = ViewState {
            mode: Mode::List,
            sort: Sort {
                column: Column::Network,
                descending: true,
            },
            ..ViewState::default()
        };
        // No ETW: no network numbers, disk falls back to the read and write counters.
        assert_eq!(
            values(&state),
            [(Some(1), None, 0.0), (Some(2), None, 10.0)]
        );
        let mut rates = HashMap::new();
        rates.insert(
            2,
            EtwRates {
                net_sent: 100,
                net_recv: 50,
                disk_read: 4,
                disk_written: 1,
            },
        );
        state.etw = Arc::new(EtwTable {
            network: true,
            disk: true,
            rates,
        });
        assert_eq!(
            values(&state),
            [(Some(2), Some(150.0), 5.0), (Some(1), Some(0.0), 0.0)]
        );
    }

    #[test]
    fn missing_text_parent_and_gpu_sort_last_in_both_directions() {
        let mut present = child(8, "present", 3);
        present.gpu = Some(GpuProcessStats::default());
        present.window = Some(WindowInfo {
            hwnd: 1,
            title: Arc::from("Title"),
            hung: false,
        });
        let snap = snapshot(vec![process(1, "missing"), present]);
        let mut state = ViewState {
            mode: Mode::List,
            ..ViewState::default()
        };
        for column in [Column::WindowTitle, Column::ParentPid, Column::Gpu] {
            for descending in [false, true] {
                state.sort = Sort { column, descending };
                assert_eq!(pids(&build_rows(&snap, &state)), [8, 1], "{column:?}");
            }
        }
    }

    #[test]
    fn processes_without_icon_borrow_the_file_facts_of_the_same_image() {
        let info = |label: &str| {
            Arc::new(ProcessDetails {
                file_info: Some(Arc::new(FileInfo {
                    description: Some(Arc::from(label)),
                    company: None,
                    version: None,
                    icon: Some(Arc::new(rtm_core::model::Icon {
                        width: 1,
                        height: 1,
                        bgra: Box::from([0_u8; 4]),
                    })),
                    signature: Signature::Pending,
                })),
                ..ProcessDetails::default()
            })
        };
        let mut parent = process(10, "chrome.exe");
        parent.details = Some(info("parent"));
        let mut other = process(5, "chrome.exe");
        other.details = Some(info("other"));
        let mut child = process(20, "chrome.exe");
        child.parent_pid = 10;
        let mut orphan = process(30, "chrome.exe");
        orphan.parent_pid = 99;
        let mut unrelated = process(40, "other.exe");
        unrelated.parent_pid = 10;
        let snap = snapshot(vec![parent, other, child, orphan, unrelated]);
        let fallbacks = icon_fallbacks(&snap);
        let describe = |pid: u32| {
            let index = snap.processes.iter().position(|p| p.key.pid == pid)?;
            fallbacks[index].as_ref()?.description.clone()
        };
        assert_eq!(describe(10), None);
        assert_eq!(describe(20).as_deref(), Some("parent"));
        assert_eq!(describe(30).as_deref(), Some("other"));
        assert_eq!(describe(40), None);
        let state = ViewState {
            mode: Mode::List,
            ..ViewState::default()
        };
        let rows = build_rows(&snap, &state);
        let row = rows
            .items
            .iter()
            .find(|row| row.key.is_some_and(|key| key.pid == 20))
            .map(|row| row.file_fallback.is_some());
        assert_eq!(row, Some(true));
    }

    #[test]
    fn packaged_app_group_uses_window_title_then_description_then_image_name() {
        let mut root = process(1, "app.exe");
        root.window = Some(WindowInfo {
            hwnd: 1,
            title: Arc::from("Friendly app"),
            hung: true,
        });
        let file_info = FileInfo {
            description: Some(Arc::from("App.Root")),
            company: None,
            version: None,
            icon: None,
            signature: Signature::Pending,
        };
        root.details = Some(Arc::new(ProcessDetails {
            file_info: Some(Arc::new(file_info)),
            package_full_name: Some(Arc::from("App_1.0")),
            ..ProcessDetails::default()
        }));
        let snap = snapshot(vec![root.clone()]);
        let rows = build_rows(&snap, &ViewState::default());
        let group = &rows.items[0];
        assert!(group.values.hung);
        assert_eq!(group.name(&root), "Friendly app");
        root.window.as_mut().unwrap().title = Arc::from("");
        assert_eq!(group.name(&root), "App.Root");
        root.details = None;
        assert_eq!(group.name(&root), "app.exe");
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
    fn the_filter_parser_splits_tokens_from_plain_text() {
        let parse = ParsedFilter::parse;
        assert_eq!(parse("  Chrome  ").text, "chrome");
        assert!(parse("   ").is_empty());
        let both = parse("session:1 Foo user:bob bar");
        assert_eq!(both.sessions, [1]);
        assert_eq!(both.users, ["bob"]);
        assert_eq!(both.text, "foo bar");
        let quoted = parse(r#"USER:"NT Authority\System" svc"#);
        assert_eq!(quoted.users, [r"nt authority\system"]);
        assert_eq!(quoted.text, "svc");
        assert_eq!(parse("user:\"a b").users, ["a b"]);
        // Several tokens of one kind are alternatives.
        assert_eq!(parse("session:0 session:2").sessions, [0, 2]);
        // An unfinished token constrains nothing; a bad session number is plain text.
        assert!(parse("session: user:").is_empty());
        let bad = parse("session:x");
        assert!(bad.sessions.is_empty());
        assert_eq!(bad.text, "session:x");
        // Without a token the text is kept as typed, spaces inside included.
        assert_eq!(parse("a  b").text, "a  b");
        assert_eq!(user_token(r"PC\bob"), r"user:PC\bob");
        assert_eq!(
            user_token(r"NT AUTHORITY\SYSTEM"),
            r#"user:"NT AUTHORITY\SYSTEM""#
        );
        assert_eq!(parse(&user_token(r"NT AUTHORITY\SYSTEM")).users.len(), 1);
        assert_eq!(parse(&session_token(3)).sessions, [3]);
    }

    #[test]
    fn session_and_user_filters_combine_with_plain_text() {
        let mut a = process(10, "alpha.exe");
        a.session_id = 0;
        let mut b = process(20, "beta.exe");
        b.session_id = 1;
        let mut c = process(30, "alpha2.exe");
        c.session_id = 1;
        let mut users = UserMap::new();
        users.insert(a.key, Arc::from(r"NT AUTHORITY\SYSTEM"));
        users.insert(b.key, Arc::from(r"PC\bob"));
        users.insert(c.key, Arc::from(r"PC\alice"));
        let snap = snapshot(vec![a, b, c]);
        let mut state = ViewState {
            mode: Mode::List,
            users: Arc::new(users),
            ..ViewState::default()
        };
        let pids_for = |state: &ViewState| {
            let mut found = pids(&build_rows(&snap, state));
            found.sort_unstable();
            found
        };
        state.filter = "session:1".into();
        assert_eq!(pids_for(&state), [20, 30]);
        state.filter = "session:0 session:1".into();
        assert_eq!(pids_for(&state), [10, 20, 30]);
        state.filter = "session:1 alpha".into();
        assert_eq!(pids_for(&state), [30]);
        state.filter = "user:bob".into();
        assert_eq!(pids_for(&state), [20]);
        state.filter = r#"user:"nt authority""#.into();
        assert_eq!(pids_for(&state), [10]);
        state.filter = "user:bob session:1 user:ali".into();
        assert_eq!(pids_for(&state), [20, 30]);
        state.filter = "user:ali session:0".into();
        assert!(pids_for(&state).is_empty());
        state.filter = "session:7".into();
        assert!(pids_for(&state).is_empty());
        // Plain search still matches the user name and the process name.
        state.filter = "bob".into();
        assert_eq!(pids_for(&state), [20]);
        state.filter = "alpha".into();
        assert_eq!(pids_for(&state), [10, 30]);
        assert_eq!(build_rows(&snap, &state).matched_processes, 2);
    }

    #[test]
    fn per_core_cpu_scales_the_displayed_value_but_not_the_heat_share() {
        let mut busy = process(10, "busy.exe");
        busy.cpu_percent = 12.5;
        let mut idle = process(20, "idle.exe");
        idle.cpu_percent = 1.0;
        let mut snap = snapshot(vec![busy, idle]);
        snap.system.cpu.per_core_percent = vec![0.0; 8].into_boxed_slice();
        let mut state = ViewState {
            mode: Mode::List,
            sort: Sort {
                column: Column::Cpu,
                descending: true,
            },
            ..ViewState::default()
        };
        let total = build_rows(&snap, &state);
        assert_eq!(pids(&total), [10, 20]);
        assert_eq!(total.items[0].values.cpu, 12.5);
        state.cpu_per_core = true;
        let per_core = build_rows(&snap, &state);
        assert_eq!(pids(&per_core), [10, 20]);
        assert_eq!(per_core.items[0].values.cpu, 100.0);
        assert_eq!(per_core.items[1].values.cpu, 8.0);
        assert_eq!(per_core.items[0].values.cpu_share, 12.5);
        // Groups sum the scaled values.
        state.mode = Mode::App;
        let apps = build_rows(&snap, &state);
        let sum: f64 = apps.items.iter().map(|row| row.values.cpu).sum();
        assert_eq!(sum, 108.0);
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
