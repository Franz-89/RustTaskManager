//! Persistent per-executable rules (priority, affinity, efficiency mode).
//!
//! [`RuleSet`] is the rule list and its INI file. [`RuleApplier`] decides, snapshot by
//! snapshot, which rule applies to which new process; it only does bookkeeping, and
//! [`apply`] performs one action through [`crate::actions`] (which refuses protected
//! processes).
//!
//! File format: one `[rule]` section per rule with the keys `image`, `path`,
//! `priority` (`idle`, `below_normal`, `normal`, `above_normal`, `high`, `realtime`),
//! `affinity` (hex `0x..` or decimal mask), `efficiency` (`true`/`false`) and
//! `enabled`. Lines starting with `;` or `#` are comments. Unknown keys and sections
//! are ignored on load and therefore dropped on the next save; invalid values leave
//! the field unset; a rule without `image` is dropped. Keys are case-insensitive and
//! values are trimmed.

use crate::{
    actions::{self, Priority},
    model::{ProcessKey, SamplingMode, Snapshot},
};
use std::{
    collections::{HashMap, HashSet},
    fmt::Write as _,
    fs, io,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use windows_sys::Win32::Storage::FileSystem::{
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
};

/// How long a process whose image path is unknown is held back when a path-specific
/// rule could apply to it.
pub const PATH_WAIT: Duration = Duration::from_secs(10);

/// One rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    /// File name, matched case-insensitively (for example `chrome.exe`).
    pub image_name: Arc<str>,
    /// When set, the rule only matches the executable at exactly this path
    /// (case-insensitive).
    pub path: Option<PathBuf>,
    pub priority: Option<Priority>,
    /// Processor mask (first 64 logical processors).
    pub affinity: Option<u64>,
    pub efficiency_mode: Option<bool>,
    pub enabled: bool,
}

impl Rule {
    /// A rule with no action yet, enabled.
    pub fn new(image_name: impl Into<Arc<str>>) -> Self {
        Self {
            image_name: image_name.into(),
            path: None,
            priority: None,
            affinity: None,
            efficiency_mode: None,
            enabled: true,
        }
    }

    /// The actions this rule performs.
    pub fn action(&self) -> RuleAction {
        RuleAction {
            priority: self.priority,
            affinity: self.affinity,
            efficiency_mode: self.efficiency_mode,
        }
    }

    fn same_target(&self, name: &str, path: Option<&Path>) -> bool {
        self.image_name.eq_ignore_ascii_case(name)
            && match (&self.path, path) {
                (None, None) => true,
                (Some(a), Some(b)) => same_path(a, b),
                _ => false,
            }
    }
}

/// What to do to a process.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RuleAction {
    pub priority: Option<Priority>,
    pub affinity: Option<u64>,
    pub efficiency_mode: Option<bool>,
}

fn path_key(path: &Path) -> String {
    path.to_string_lossy().replace('/', "\\").to_lowercase()
}

fn same_path(a: &Path, b: &Path) -> bool {
    path_key(a) == path_key(b)
}

/// The rule list.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RuleSet {
    rules: Vec<Rule>,
}

impl RuleSet {
    /// An empty set.
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads a rules file. A missing file is an empty set.
    pub fn load(path: &Path) -> io::Result<Self> {
        match fs::read_to_string(path) {
            Ok(text) => Ok(Self::parse(&text)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::new()),
            Err(error) => Err(error),
        }
    }

    /// Writes the file atomically: a temporary file in the same folder replaces it.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(directory) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            fs::create_dir_all(directory)?;
        }
        let temp = path.with_extension(format!("{}.tmp", std::process::id()));
        fs::write(&temp, self.serialize())?;
        let wide = |p: &Path| {
            p.as_os_str()
                .encode_wide()
                .chain(Some(0))
                .collect::<Vec<u16>>()
        };
        let (from, to) = (wide(&temp), wide(path));
        // SAFETY: Both paths are NUL-terminated UTF-16 strings.
        let ok = unsafe {
            MoveFileExW(
                from.as_ptr(),
                to.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if ok == 0 {
            let error = io::Error::last_os_error();
            let _ = fs::remove_file(&temp);
            return Err(error);
        }
        Ok(())
    }

    /// Parses the INI text. See the module notes for the accepted syntax.
    pub fn parse(text: &str) -> Self {
        let mut set = Self::new();
        let mut current: Option<Rule> = None;
        let finish = |set: &mut Self, rule: Option<Rule>| {
            if let Some(rule) = rule.filter(|r| !r.image_name.is_empty()) {
                set.upsert(rule);
            }
        };
        for line in text.lines() {
            let line = line.trim().trim_start_matches('\u{feff}');
            if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
                continue;
            }
            if let Some(header) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                finish(&mut set, current.take());
                if header.trim().eq_ignore_ascii_case("rule") {
                    current = Some(Rule::new(""));
                }
                continue;
            }
            let (Some(rule), Some((key, value))) = (current.as_mut(), line.split_once('=')) else {
                continue;
            };
            let (key, value) = (key.trim().to_ascii_lowercase(), value.trim());
            match key.as_str() {
                "image" => rule.image_name = value.into(),
                "path" => rule.path = (!value.is_empty()).then(|| PathBuf::from(value)),
                "priority" => rule.priority = parse_priority(value),
                "affinity" => rule.affinity = parse_mask(value),
                "efficiency" => rule.efficiency_mode = parse_bool(value),
                "enabled" => rule.enabled = parse_bool(value).unwrap_or(true),
                _ => {}
            }
        }
        finish(&mut set, current.take());
        set
    }

    /// The INI text.
    pub fn serialize(&self) -> String {
        let mut out = String::from("; RustTaskManager process rules\n");
        for rule in &self.rules {
            out.push_str("\n[rule]\n");
            let single_line = |text: &str| text.replace(['\r', '\n'], " ");
            let _ = writeln!(out, "image={}", single_line(&rule.image_name));
            if let Some(path) = &rule.path {
                let _ = writeln!(out, "path={}", single_line(&path.to_string_lossy()));
            }
            if let Some(priority) = rule.priority {
                let _ = writeln!(out, "priority={}", priority_name(priority));
            }
            if let Some(mask) = rule.affinity {
                let _ = writeln!(out, "affinity=0x{mask:x}");
            }
            if let Some(on) = rule.efficiency_mode {
                let _ = writeln!(out, "efficiency={on}");
            }
            let _ = writeln!(out, "enabled={}", rule.enabled);
        }
        out
    }

    /// All rules, in insertion order.
    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    /// Adds the rule, or replaces the one with the same image name and path.
    pub fn upsert(&mut self, rule: Rule) {
        let existing = self
            .rules
            .iter_mut()
            .find(|r| r.same_target(&rule.image_name, rule.path.as_deref()));
        match existing {
            Some(slot) => *slot = rule,
            None => self.rules.push(rule),
        }
    }

    /// Removes the rule with this exact target. Returns whether one was removed.
    pub fn remove(&mut self, image_name: &str, path: Option<&Path>) -> bool {
        let before = self.rules.len();
        self.rules.retain(|r| !r.same_target(image_name, path));
        self.rules.len() != before
    }

    /// The enabled rule for a process: a rule for the exact path wins over a rule
    /// for the name alone. `path` is `None` while it is still unknown.
    pub fn matching(&self, name: &str, path: Option<&Path>) -> Option<&Rule> {
        let enabled = || self.rules.iter().filter(|r| r.enabled);
        path.and_then(|path| {
            enabled().find(|r| {
                r.image_name.eq_ignore_ascii_case(name)
                    && r.path.as_deref().is_some_and(|p| same_path(p, path))
            })
        })
        .or_else(|| enabled().find(|r| r.path.is_none() && r.image_name.eq_ignore_ascii_case(name)))
    }

    /// Whether an enabled rule is tied to a path for this image name, so the path is
    /// needed to choose the rule.
    pub fn has_path_rule_for(&self, name: &str) -> bool {
        self.rules
            .iter()
            .any(|r| r.enabled && r.path.is_some() && r.image_name.eq_ignore_ascii_case(name))
    }
}

fn priority_name(priority: Priority) -> &'static str {
    match priority {
        Priority::Idle => "idle",
        Priority::BelowNormal => "below_normal",
        Priority::Normal => "normal",
        Priority::AboveNormal => "above_normal",
        Priority::High => "high",
        Priority::Realtime => "realtime",
    }
}

fn parse_priority(value: &str) -> Option<Priority> {
    Priority::ALL
        .into_iter()
        .find(|p| priority_name(*p).eq_ignore_ascii_case(value))
}

fn parse_mask(value: &str) -> Option<u64> {
    let mask = match value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    {
        Some(hex) => u64::from_str_radix(hex, 16).ok()?,
        None => value.parse().ok()?,
    };
    (mask != 0).then_some(mask)
}

fn parse_bool(value: &str) -> Option<bool> {
    match value.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Some(true),
        "false" | "0" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// A failed rule application, recorded once per process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleFailure {
    pub key: ProcessKey,
    pub image_name: Arc<str>,
    pub message: String,
}

/// Remembers which processes were already handled. Pure bookkeeping: it performs no
/// OS call.
#[derive(Debug, Default)]
pub struct RuleApplier {
    handled: HashSet<ProcessKey>,
    /// Processes waiting for their image path, with the time they were first seen.
    waiting: HashMap<ProcessKey, Instant>,
    failures: Vec<RuleFailure>,
}

/// Failures kept for the UI.
const MAX_FAILURES: usize = 100;

impl RuleApplier {
    pub fn new() -> Self {
        Self::default()
    }

    /// Forget which processes were handled, so changed rules apply to the processes
    /// that are already running (call it after editing the rules).
    pub fn reset(&mut self) {
        self.handled.clear();
        self.waiting.clear();
    }

    /// Actions to perform for processes not handled yet; processes that exited are
    /// forgotten (PID reuse is safe: the key includes the creation time). A process
    /// whose path is unknown and may match a path-specific rule is retried on later
    /// snapshots for [`PATH_WAIT`]; after that only name rules can apply to it.
    /// A snapshot without processes (system-only sampling) changes nothing.
    pub fn plan(
        &mut self,
        rules: &RuleSet,
        snapshot: &Snapshot,
        path_of: impl Fn(ProcessKey) -> Option<PathBuf>,
    ) -> Vec<(ProcessKey, RuleAction)> {
        if snapshot.processes.is_empty() && snapshot.mode == SamplingMode::SystemOnly {
            return Vec::new();
        }
        let alive: HashSet<ProcessKey> = snapshot.processes.iter().map(|p| p.key).collect();
        self.handled.retain(|key| alive.contains(key));
        self.waiting.retain(|key, _| alive.contains(key));

        let mut plan = Vec::new();
        for process in &snapshot.processes {
            let key = process.key;
            if matches!(key.pid, 0 | 4) || self.handled.contains(&key) {
                continue;
            }
            let path = path_of(key);
            let rule = match &path {
                Some(path) => rules.matching(&process.name, Some(path)),
                None if rules.has_path_rule_for(&process.name) => {
                    let first_seen = *self.waiting.entry(key).or_insert(snapshot.taken_at);
                    if snapshot.taken_at.saturating_duration_since(first_seen) < PATH_WAIT {
                        continue;
                    }
                    rules.matching(&process.name, None)
                }
                None => rules.matching(&process.name, None),
            };
            self.waiting.remove(&key);
            self.handled.insert(key);
            if let Some(rule) = rule {
                let action = rule.action();
                if action != RuleAction::default() {
                    plan.push((key, action));
                }
            }
        }
        plan
    }

    /// Records a failed application; the process is not retried.
    pub fn record_failure(&mut self, key: ProcessKey, image_name: Arc<str>, message: String) {
        if self.failures.len() == MAX_FAILURES {
            self.failures.remove(0);
        }
        self.failures.push(RuleFailure {
            key,
            image_name,
            message,
        });
    }

    /// Failures recorded so far (oldest first, at most 100).
    pub fn failures(&self) -> &[RuleFailure] {
        &self.failures
    }

    /// [`plan`](Self::plan), then [`apply`] every action, recording failures. Returns
    /// the failures of this call.
    pub fn run(
        &mut self,
        rules: &RuleSet,
        snapshot: &Snapshot,
        path_of: impl Fn(ProcessKey) -> Option<PathBuf>,
    ) -> Vec<RuleFailure> {
        let mut failed = Vec::new();
        for (key, action) in self.plan(rules, snapshot, path_of) {
            if let Err(error) = apply(key, &action) {
                let name = snapshot
                    .process(key.pid)
                    .map_or_else(|| Arc::from(""), |p| p.name.clone());
                let message = error.to_string();
                self.record_failure(key, name.clone(), message.clone());
                failed.push(RuleFailure {
                    key,
                    image_name: name,
                    message,
                });
            }
        }
        failed
    }
}

/// The error of one action.
pub type ActionError = io::Error;

/// Applies the action to the process. Every part is attempted; the first error is
/// returned. Efficiency mode is applied before priority because turning it on lowers
/// the priority to idle.
pub fn apply(key: ProcessKey, action: &RuleAction) -> Result<(), ActionError> {
    let mut first_error = None;
    let mut keep = |result: io::Result<()>| {
        if let Err(error) = result {
            first_error.get_or_insert(error);
        }
    };
    if let Some(on) = action.efficiency_mode {
        keep(actions::set_efficiency_mode(key, on));
    }
    if let Some(priority) = action.priority {
        keep(actions::set_priority(key, priority));
    }
    if let Some(mask) = action.affinity {
        keep(match usize::try_from(mask) {
            Ok(mask) => actions::set_affinity(key, mask),
            Err(_) => Err(io::Error::new(io::ErrorKind::InvalidInput, "mask too wide")),
        });
    }
    first_error.map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{IoCounters, IoRates, ProcessStats, SystemStats};

    fn rule(name: &str, path: Option<&str>, priority: Priority) -> Rule {
        Rule {
            path: path.map(PathBuf::from),
            priority: Some(priority),
            ..Rule::new(name)
        }
    }

    #[test]
    fn ini_round_trip_with_spaces_and_unicode() {
        let mut set = RuleSet::new();
        set.upsert(Rule {
            affinity: Some(0xF0),
            efficiency_mode: Some(true),
            enabled: false,
            ..rule(
                "My App è.exe",
                Some(r"C:\Program Files\Mio Programma\My App è.exe"),
                Priority::Idle,
            )
        });
        set.upsert(rule("chrome.exe", None, Priority::BelowNormal));
        let text = set.serialize();
        assert_eq!(RuleSet::parse(&text), set);
    }

    #[test]
    fn parse_handles_comments_unknown_keys_and_bad_values() {
        let set = RuleSet::parse(
            "\u{feff}; header\n# note\n[other]\nimage=ignored.exe\n\n[rule]\nImage = a.exe \nbogus=1\n\
             priority=turbo\naffinity=zz\nenabled=maybe\n[rule]\npriority=high\n[rule]\nimage=b.exe\n\
             affinity=3\nefficiency=off\n",
        );
        let rules = set.rules();
        assert_eq!(rules.len(), 2, "rule without image dropped: {rules:?}");
        assert_eq!(&*rules[0].image_name, "a.exe");
        assert_eq!(rules[0].priority, None);
        assert_eq!(rules[0].affinity, None);
        assert!(rules[0].enabled);
        assert_eq!(rules[1].affinity, Some(3));
        assert_eq!(rules[1].efficiency_mode, Some(false));
    }

    #[test]
    fn upsert_replaces_and_remove_is_exact() {
        let mut set = RuleSet::new();
        set.upsert(rule("Chrome.exe", None, Priority::Idle));
        set.upsert(rule("chrome.exe", None, Priority::High));
        set.upsert(rule(
            "chrome.exe",
            Some(r"C:\a\chrome.exe"),
            Priority::Normal,
        ));
        assert_eq!(set.rules().len(), 2);
        assert_eq!(set.rules()[0].priority, Some(Priority::High));
        assert!(!set.remove("chrome.exe", Some(Path::new(r"C:\b\chrome.exe"))));
        assert!(set.remove("CHROME.EXE", Some(Path::new("c:/A/Chrome.exe"))));
        assert!(set.remove("chrome.exe", None));
        assert!(set.rules().is_empty());
    }

    #[test]
    fn matching_prefers_the_exact_path_and_skips_disabled_rules() {
        let mut set = RuleSet::new();
        set.upsert(rule("chrome.exe", None, Priority::Idle));
        set.upsert(rule("chrome.exe", Some(r"C:\a\chrome.exe"), Priority::High));
        let by_path = set.matching("Chrome.exe", Some(Path::new(r"c:\A\chrome.exe")));
        assert_eq!(by_path.and_then(|r| r.priority), Some(Priority::High));
        let other = set.matching("chrome.exe", Some(Path::new(r"C:\b\chrome.exe")));
        assert_eq!(other.and_then(|r| r.priority), Some(Priority::Idle));
        let unknown_path = set.matching("chrome.exe", None);
        assert_eq!(unknown_path.and_then(|r| r.priority), Some(Priority::Idle));
        assert!(set.matching("edge.exe", None).is_none());
        set.upsert(Rule {
            enabled: false,
            ..rule("chrome.exe", Some(r"C:\a\chrome.exe"), Priority::High)
        });
        let by_path = set.matching("chrome.exe", Some(Path::new(r"C:\a\chrome.exe")));
        assert_eq!(by_path.and_then(|r| r.priority), Some(Priority::Idle));
    }

    #[test]
    fn save_and_load_use_a_real_file() {
        let directory = std::env::temp_dir().join(format!("rtm-rules-test-{}", std::process::id()));
        let file = directory.join("sub").join("rules.ini");
        let mut set = RuleSet::new();
        set.upsert(rule("a.exe", None, Priority::Idle));
        set.save(&file).expect("first save");
        set.upsert(rule("b.exe", None, Priority::High));
        set.save(&file).expect("replacing save");
        let loaded = RuleSet::load(&file).expect("load");
        let missing = RuleSet::load(&directory.join("none.ini")).expect("missing file");
        let leftovers = fs::read_dir(file.parent().unwrap()).unwrap().count();
        let _ = fs::remove_dir_all(&directory);
        assert_eq!(loaded, set);
        assert!(missing.rules().is_empty());
        assert_eq!(leftovers, 1, "no temp file remains");
    }

    fn process(pid: u32, created: u64, name: &str) -> ProcessStats {
        ProcessStats {
            key: ProcessKey {
                pid,
                create_time: created,
            },
            parent_pid: 0,
            session_id: 1,
            name: name.into(),
            cpu_time: Duration::ZERO,
            cpu_percent: 0.0,
            private_bytes: 0,
            working_set: 0,
            peak_working_set: 0,
            handle_count: 0,
            thread_count: 1,
            suspended: false,
            io_total: IoCounters::default(),
            io_rates: IoRates::default(),
            gpu: None,
            window: None,
            details: None,
            app_root: ProcessKey {
                pid,
                create_time: created,
            },
        }
    }

    fn snapshot(at: Instant, processes: Vec<ProcessStats>) -> Snapshot {
        Snapshot {
            seq: 1,
            taken_at: at,
            elapsed: Duration::from_secs(1),
            mode: SamplingMode::Full,
            system: SystemStats::default(),
            processes,
            started: Vec::new(),
            exited: Vec::new(),
        }
    }

    #[test]
    fn applier_handles_each_process_once_and_forgets_exited_ones() {
        let mut rules = RuleSet::new();
        rules.upsert(rule("chrome.exe", None, Priority::Idle));
        let mut applier = RuleApplier::new();
        let t0 = Instant::now();
        let none = |_| None;

        let a = process(100, 1, "chrome.exe");
        let plan = applier.plan(
            &rules,
            &snapshot(t0, vec![a.clone(), process(101, 1, "other.exe")]),
            none,
        );
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].0, a.key);
        assert_eq!(plan[0].1.priority, Some(Priority::Idle));

        // Same process again: nothing to do.
        assert!(
            applier
                .plan(&rules, &snapshot(t0, vec![a.clone()]), none)
                .is_empty()
        );

        // The process exits, then a new one reuses the PID: handled again.
        assert!(applier.plan(&rules, &snapshot(t0, vec![]), none).is_empty());
        let reused = process(100, 2, "chrome.exe");
        let plan = applier.plan(&rules, &snapshot(t0, vec![reused.clone()]), none);
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].0, reused.key);

        // After reset a changed rule reaches running processes.
        rules.upsert(rule("chrome.exe", None, Priority::High));
        assert!(
            applier
                .plan(&rules, &snapshot(t0, vec![reused.clone()]), none)
                .is_empty()
        );
        applier.reset();
        let plan = applier.plan(&rules, &snapshot(t0, vec![reused]), none);
        assert_eq!(plan[0].1.priority, Some(Priority::High));
    }

    #[test]
    fn applier_waits_for_the_path_when_a_path_rule_exists() {
        let mut rules = RuleSet::new();
        rules.upsert(rule("tool.exe", Some(r"C:\tools\tool.exe"), Priority::High));
        rules.upsert(rule("tool.exe", None, Priority::Idle));
        let mut applier = RuleApplier::new();
        let t0 = Instant::now();
        let p = process(7, 1, "tool.exe");
        let unknown = |_| None;

        assert!(
            applier
                .plan(&rules, &snapshot(t0, vec![p.clone()]), unknown)
                .is_empty()
        );
        let early = t0 + Duration::from_secs(5);
        assert!(
            applier
                .plan(&rules, &snapshot(early, vec![p.clone()]), unknown)
                .is_empty()
        );

        // The path arrives inside the window: the path rule wins.
        let known = |_| Some(PathBuf::from(r"C:\Tools\Tool.exe"));
        let plan = applier.plan(&rules, &snapshot(early, vec![p.clone()]), known);
        assert_eq!(plan[0].1.priority, Some(Priority::High));

        // A second process never gets a path: the name rule applies after the window.
        let q = process(8, 1, "tool.exe");
        assert!(
            applier
                .plan(&rules, &snapshot(t0, vec![q.clone()]), unknown)
                .is_empty()
        );
        let late = t0 + PATH_WAIT;
        let plan = applier.plan(&rules, &snapshot(late, vec![q.clone()]), unknown);
        assert_eq!(plan[0].1.priority, Some(Priority::Idle));

        // Without any path rule the name rule applies immediately.
        let mut name_only = RuleSet::new();
        name_only.upsert(rule("tool.exe", None, Priority::Idle));
        let mut fresh = RuleApplier::new();
        assert_eq!(
            fresh
                .plan(&name_only, &snapshot(t0, vec![q]), unknown)
                .len(),
            1
        );
    }

    #[test]
    fn applier_ignores_system_only_snapshots_and_empty_actions() {
        let mut rules = RuleSet::new();
        rules.upsert(rule("a.exe", None, Priority::Idle));
        rules.upsert(Rule::new("noop.exe"));
        let mut applier = RuleApplier::new();
        let t0 = Instant::now();
        let p = process(5, 1, "a.exe");
        assert_eq!(
            applier
                .plan(
                    &rules,
                    &snapshot(t0, vec![p.clone(), process(6, 1, "noop.exe")]),
                    |_| None
                )
                .len(),
            1
        );
        let mut system_only = snapshot(t0, vec![]);
        system_only.mode = SamplingMode::SystemOnly;
        assert!(applier.plan(&rules, &system_only, |_| None).is_empty());
        // The handled process was not forgotten by the system-only snapshot.
        assert!(
            applier
                .plan(&rules, &snapshot(t0, vec![p]), |_| None)
                .is_empty()
        );
    }

    #[test]
    fn failures_are_recorded_once_and_bounded() {
        let mut applier = RuleApplier::new();
        let key = ProcessKey {
            pid: 1,
            create_time: 1,
        };
        for i in 0..150 {
            applier.record_failure(key, "x.exe".into(), format!("error {i}"));
        }
        assert_eq!(applier.failures().len(), 100);
        assert_eq!(applier.failures()[0].message, "error 50");
    }

    #[test]
    #[ignore = "starts a child process and changes its priority"]
    fn live_rule_sets_the_priority_of_a_child() {
        use std::os::windows::process::CommandExt as _;
        let mut child = std::process::Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .spawn()
            .expect("start ping");
        let result = (|| {
            let key = actions::key_of_pid(child.id())?;
            let mut rules = RuleSet::new();
            rules.upsert(rule("ping.exe", None, Priority::BelowNormal));
            let process = process(key.pid, key.create_time, "ping.exe");
            let mut applier = RuleApplier::new();
            let failures = applier.run(&rules, &snapshot(Instant::now(), vec![process]), |_| None);
            assert!(failures.is_empty(), "{failures:?}");
            assert_eq!(actions::priority(key)?, Priority::BelowNormal);
            io::Result::Ok(())
        })();
        let _ = child.kill();
        let _ = child.wait();
        result.expect("rule applied");
    }
}
