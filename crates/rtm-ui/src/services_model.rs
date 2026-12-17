//! The data behind the Services tab: rows, text, sort order, filter and the busy marks
//! of services that are being changed. Everything here is pure and tested.

use crate::strings::{Key, Language};
use rtm_core::{
    model::Snapshot,
    services::{ServiceInfo, ServiceState, StartType},
};
use std::{borrow::Cow, collections::HashMap, sync::Arc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ServiceColumn {
    Name,
    DisplayName,
    Pid,
    Status,
    Startup,
    Host,
    Publisher,
    Account,
}

impl ServiceColumn {
    pub const ALL: [Self; 8] = [
        Self::Name,
        Self::DisplayName,
        Self::Pid,
        Self::Status,
        Self::Startup,
        Self::Host,
        Self::Publisher,
        Self::Account,
    ];

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|c| *c == self).unwrap_or(0)
    }

    pub fn title(self) -> Key {
        match self {
            Self::Name => Key::Name,
            Self::DisplayName => Key::SvcDisplayName,
            Self::Pid => Key::Pid,
            Self::Status => Key::Status,
            Self::Startup => Key::SvcStartupType,
            Self::Host => Key::SvcHostProcess,
            Self::Publisher => Key::Publisher,
            Self::Account => Key::SvcAccount,
        }
    }

    pub fn help(self) -> Option<Key> {
        match self {
            Self::Pid => Some(Key::HelpPid),
            Self::Startup => Some(Key::HelpSvcStartupType),
            Self::Host => Some(Key::HelpSvcHostProcess),
            Self::Account => Some(Key::HelpSvcAccount),
            _ => None,
        }
    }

    pub fn numeric(self) -> bool {
        self == Self::Pid
    }

    fn width(self) -> u16 {
        match self {
            Self::Name => 150,
            Self::DisplayName => 240,
            Self::Pid => 64,
            Self::Status => 84,
            Self::Startup => 150,
            Self::Host => 150,
            Self::Publisher => 90,
            Self::Account => 130,
        }
    }

    pub fn default_widths() -> Vec<u16> {
        Self::ALL.into_iter().map(Self::width).collect()
    }
}

/// Something a worker is doing to a service right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Busy {
    Starting,
    Stopping,
    Restarting,
    Changing,
}

/// The start types the user can choose.
pub(crate) const START_CHOICES: [StartType; 4] = [
    StartType::Auto,
    StartType::AutoDelayed,
    StartType::Manual,
    StartType::Disabled,
];

pub(crate) fn start_type_key(start: StartType, trigger: bool) -> Key {
    match (start, trigger) {
        (StartType::Boot, _) => Key::SvcStartBoot,
        (StartType::System, _) => Key::SvcStartSystem,
        (StartType::AutoDelayed, _) => Key::SvcStartAutomaticDelayed,
        (StartType::Auto, true) => Key::SvcStartAutomaticTrigger,
        (StartType::Auto, false) => Key::SvcStartAutomatic,
        (StartType::Manual, true) => Key::SvcStartManualTrigger,
        (StartType::Manual, false) => Key::SvcStartManual,
        (StartType::Disabled, _) => Key::SvcStartDisabled,
    }
}

pub(crate) fn state_key(state: ServiceState, busy: Option<Busy>) -> Key {
    match busy {
        Some(Busy::Starting) => return Key::SvcStarting,
        Some(Busy::Stopping) => return Key::SvcStopping,
        Some(Busy::Restarting) => return Key::SvcRestarting,
        Some(Busy::Changing) => return Key::SvcChanging,
        None => {}
    }
    match state {
        ServiceState::Running => Key::SvcRunning,
        ServiceState::Stopped => Key::SvcStopped,
        ServiceState::StartPending | ServiceState::ContinuePending => Key::SvcStarting,
        ServiceState::StopPending | ServiceState::PausePending => Key::SvcStopping,
        ServiceState::Paused => Key::SvcPaused,
    }
}

/// The group of a shared service host: the argument of `-k` in its command line.
pub(crate) fn host_group(command_line: &str) -> Option<&str> {
    let mut words = command_line.split_whitespace();
    while let Some(word) = words.next() {
        if word.eq_ignore_ascii_case("-k") || word.eq_ignore_ascii_case("/k") {
            return words.next().map(|group| group.trim_matches('"'));
        }
    }
    None
}

/// `svchost.exe (NetworkService)` for a shared host, the image name otherwise.
pub(crate) fn host_text(name: &str, command_line: Option<&str>) -> String {
    match command_line.and_then(host_group) {
        Some(group) if name.eq_ignore_ascii_case("svchost.exe") => format!("{name} ({group})"),
        _ => name.to_owned(),
    }
}

/// Process names of the running services, looked up in a snapshot.
pub(crate) fn hosts_of(snapshot: &Snapshot, services: &[ServiceInfo]) -> HashMap<u32, String> {
    let mut hosts = HashMap::new();
    for pid in services.iter().filter_map(|service| service.pid) {
        if hosts.contains_key(&pid) {
            continue;
        }
        if let Some(process) = snapshot.process(pid) {
            let line = process
                .details
                .as_deref()
                .and_then(|details| details.command_line.as_deref());
            hosts.insert(pid, host_text(&process.name, line));
        }
    }
    hosts
}

#[derive(Clone, Debug)]
pub(crate) struct Sort {
    pub column: ServiceColumn,
    pub descending: bool,
}

impl Default for Sort {
    fn default() -> Self {
        Self {
            column: ServiceColumn::Name,
            descending: false,
        }
    }
}

#[derive(Default)]
pub(crate) struct ServicesModel {
    all: Vec<ServiceInfo>,
    /// Indices into `all`, filtered and sorted.
    order: Vec<usize>,
    pub sort: Sort,
    filter: String,
    non_microsoft: bool,
    selected: Option<Arc<str>>,
    busy: HashMap<String, Busy>,
    hosts: HashMap<u32, String>,
    language: Language,
    /// Whether the first listing arrived.
    pub loaded: bool,
}

fn lower(name: &str) -> String {
    name.to_lowercase()
}

impl ServicesModel {
    pub fn new(language: Language) -> Self {
        Self {
            language,
            ..Self::default()
        }
    }

    pub fn len(&self) -> usize {
        self.order.len()
    }

    /// How many of the listed services are running.
    pub fn running_count(&self) -> usize {
        self.order
            .iter()
            .filter(|&&index| self.all[index].state == ServiceState::Running)
            .count()
    }

    pub fn non_microsoft(&self) -> bool {
        self.non_microsoft
    }

    pub fn set_non_microsoft(&mut self, on: bool) -> bool {
        let changed = self.non_microsoft != on;
        self.non_microsoft = on;
        if changed {
            self.rebuild();
        }
        changed
    }

    pub fn set_filter(&mut self, filter: &str) -> bool {
        let filter = filter.trim().to_lowercase();
        if filter == self.filter {
            return false;
        }
        self.filter = filter;
        self.rebuild();
        true
    }

    pub fn set_sort(&mut self, column: ServiceColumn) {
        self.sort = if self.sort.column == column {
            Sort {
                column,
                descending: !self.sort.descending,
            }
        } else {
            Sort {
                column,
                descending: false,
            }
        };
        self.rebuild();
    }

    /// Replaces the listing; the selection stays on the same service by name.
    pub fn set_services(&mut self, services: Vec<ServiceInfo>, hosts: HashMap<u32, String>) {
        self.all = services;
        self.hosts = hosts;
        self.loaded = true;
        // A service that finished changing no longer needs its busy mark once its state
        // reached what the job wanted; jobs clear their own marks, pending states show
        // through `state_key`.
        self.rebuild();
    }

    pub fn set_language(&mut self, language: Language) {
        self.language = language;
    }

    pub fn mark_busy(&mut self, name: &str, busy: Option<Busy>) {
        match busy {
            Some(busy) => {
                self.busy.insert(lower(name), busy);
            }
            None => {
                self.busy.remove(&lower(name));
            }
        }
    }

    pub fn busy_of(&self, name: &str) -> Option<Busy> {
        self.busy.get(&lower(name)).copied()
    }

    pub fn rebuild(&mut self) {
        let mut order: Vec<usize> = (0..self.all.len())
            .filter(|&index| self.matches(&self.all[index]))
            .collect();
        let sort = self.sort.clone();
        let keyed: Vec<(SortKey, usize)> = order
            .drain(..)
            .map(|index| (self.sort_key(&self.all[index], sort.column), index))
            .collect();
        let mut keyed = keyed;
        keyed.sort_by(|(a, ai), (b, bi)| {
            let order = a.cmp(b);
            let order = if sort.descending {
                order.reverse()
            } else {
                order
            };
            order.then_with(|| {
                self.all[*ai]
                    .name
                    .to_lowercase()
                    .cmp(&self.all[*bi].name.to_lowercase())
            })
        });
        self.order = keyed.into_iter().map(|(_, index)| index).collect();
    }

    fn matches(&self, service: &ServiceInfo) -> bool {
        if self.non_microsoft && service.is_microsoft {
            return false;
        }
        if self.filter.is_empty() {
            return true;
        }
        let host = service
            .pid
            .and_then(|pid| self.hosts.get(&pid))
            .map_or("", String::as_str);
        let pid = service.pid.map(|pid| pid.to_string()).unwrap_or_default();
        [
            &*service.name,
            &*service.display_name,
            service.account.as_deref().unwrap_or(""),
            host,
            &pid,
        ]
        .into_iter()
        .any(|text| text.to_lowercase().contains(&self.filter))
    }

    fn sort_key(&self, service: &ServiceInfo, column: ServiceColumn) -> SortKey {
        match column {
            ServiceColumn::Pid => SortKey::Number(service.pid.map(u64::from)),
            _ => SortKey::Text(self.text(service, column).to_lowercase()),
        }
    }

    pub fn service(&self, row: usize) -> Option<&ServiceInfo> {
        self.order.get(row).map(|&index| &self.all[index])
    }

    pub fn find(&self, name: &str) -> Option<&ServiceInfo> {
        self.all
            .iter()
            .find(|service| service.name.eq_ignore_ascii_case(name))
    }

    pub fn row_of(&self, name: &str) -> Option<usize> {
        self.order
            .iter()
            .position(|&index| self.all[index].name.eq_ignore_ascii_case(name))
    }

    pub fn all(&self) -> &[ServiceInfo] {
        &self.all
    }

    /// The selected service, if it is listed and passes the filter.
    pub fn selected(&self) -> Option<&ServiceInfo> {
        let name = self.selected.as_ref()?;
        self.row_of(name).and_then(|row| self.service(row))
    }

    pub fn selected_row(&self) -> Option<usize> {
        self.row_of(self.selected.as_ref()?)
    }

    pub fn select_row(&mut self, row: usize) -> bool {
        let name = self.service(row).map(|service| Arc::clone(&service.name));
        if name.is_none() || name == self.selected {
            return false;
        }
        self.selected = name;
        true
    }

    /// Selects a service by name, clearing the filters that hide it. Returns whether
    /// the service exists.
    pub fn select_name(&mut self, name: &str) -> bool {
        let Some(service) = self.find(name) else {
            return false;
        };
        let (name, microsoft) = (Arc::clone(&service.name), service.is_microsoft);
        self.selected = Some(name);
        if self.non_microsoft && microsoft {
            self.non_microsoft = false;
        }
        if self
            .row_of(self.selected.as_deref().unwrap_or(""))
            .is_none()
        {
            self.filter.clear();
        }
        self.rebuild();
        true
    }

    pub fn text<'a>(&'a self, service: &'a ServiceInfo, column: ServiceColumn) -> Cow<'a, str> {
        let lang = self.language;
        match column {
            ServiceColumn::Name => Cow::Borrowed(&service.name),
            ServiceColumn::DisplayName => Cow::Borrowed(&service.display_name),
            ServiceColumn::Pid => service
                .pid
                .map_or(Cow::Borrowed(""), |pid| Cow::Owned(pid.to_string())),
            ServiceColumn::Status => Cow::Borrowed(lang.get(state_key(
                service.state,
                self.busy.get(&lower(&service.name)).copied(),
            ))),
            ServiceColumn::Startup => {
                Cow::Borrowed(lang.get(start_type_key(service.start_type, service.trigger_start)))
            }
            ServiceColumn::Host => self.host(service),
            ServiceColumn::Publisher => Cow::Borrowed(lang.get(if service.is_microsoft {
                Key::SvcPublisherMicrosoft
            } else {
                Key::SvcPublisherOther
            })),
            ServiceColumn::Account => service
                .account
                .as_deref()
                .map_or(Cow::Borrowed(""), Cow::Borrowed),
        }
    }

    fn host<'a>(&'a self, service: &'a ServiceInfo) -> Cow<'a, str> {
        if let Some(host) = service.pid.and_then(|pid| self.hosts.get(&pid)) {
            return Cow::Borrowed(host);
        }
        service
            .image
            .as_ref()
            .and_then(|image| image.file_name())
            .map_or(Cow::Borrowed(""), |name| name.to_string_lossy())
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum SortKey {
    /// Missing values sort last when ascending, like in the process table.
    Number(Option<u64>),
    Text(String),
}

impl ServicesModel {
    /// Whether the row is drawn in secondary text (a stopped service that nobody is
    /// changing).
    pub fn is_dim(&self, row: usize) -> bool {
        self.service(row).is_some_and(|service| {
            service.state == ServiceState::Stopped && !self.busy.contains_key(&lower(&service.name))
        })
    }
}

/// The two lines under the table for the selected service.
pub(crate) fn dependency_text(service: &ServiceInfo, language: Language) -> String {
    let list = |names: &[Arc<str>]| {
        if names.is_empty() {
            language.get(Key::SvcNone).to_owned()
        } else {
            names
                .iter()
                .map(|name| &**name)
                .collect::<Vec<_>>()
                .join(", ")
        }
    };
    format!(
        "{}: {}   ·   {}: {}",
        language.get(Key::SvcDependsOn),
        list(&service.dependencies),
        language.get(Key::SvcRequiredBy),
        list(&service.dependents),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtm_core::services::ServiceType;

    #[test]
    fn only_technical_service_columns_have_help() {
        assert_eq!(ServiceColumn::Name.help(), None);
        assert_eq!(ServiceColumn::Startup.help(), Some(Key::HelpSvcStartupType));
        assert_eq!(ServiceColumn::Host.help(), Some(Key::HelpSvcHostProcess));
        assert_eq!(ServiceColumn::Account.help(), Some(Key::HelpSvcAccount));
        assert_eq!(ServiceColumn::Pid.help(), Some(Key::HelpPid));
    }

    pub(crate) fn service(name: &str, state: ServiceState, ms: bool) -> ServiceInfo {
        ServiceInfo {
            name: name.into(),
            display_name: format!("{name} display").into(),
            description: None,
            state,
            start_type: StartType::Manual,
            trigger_start: false,
            pid: (state == ServiceState::Running).then_some(100),
            image: Some(r"C:\Windows\System32\svchost.exe".into()),
            service_type: ServiceType::from_raw(0x20),
            dependencies: Vec::new(),
            dependents: Vec::new(),
            account: Some("LocalSystem".into()),
            is_microsoft: ms,
        }
    }

    fn model() -> ServicesModel {
        let mut model = ServicesModel::new(Language::English);
        model.set_services(
            vec![
                service("Spooler", ServiceState::Running, true),
                service("Audiosrv", ServiceState::Stopped, true),
                service("Zeta", ServiceState::Running, false),
                service("alpha", ServiceState::Stopped, false),
            ],
            HashMap::from([(100, "svchost.exe (netsvcs)".to_owned())]),
        );
        model
    }

    fn names(model: &ServicesModel) -> Vec<String> {
        (0..model.len())
            .filter_map(|row| model.service(row).map(|s| s.name.to_string()))
            .collect()
    }

    #[test]
    fn sorts_by_name_ignoring_case_and_toggles_direction() {
        let mut model = model();
        assert_eq!(names(&model), ["alpha", "Audiosrv", "Spooler", "Zeta"]);
        model.set_sort(ServiceColumn::Name);
        assert_eq!(names(&model), ["Zeta", "Spooler", "Audiosrv", "alpha"]);
        model.set_sort(ServiceColumn::Status);
        assert_eq!(names(&model), ["Spooler", "Zeta", "alpha", "Audiosrv"]);
    }

    #[test]
    fn pid_sort_puts_services_without_a_process_first_ascending() {
        let mut model = model();
        model.set_sort(ServiceColumn::Pid);
        assert_eq!(names(&model)[2..], ["Spooler", "Zeta"]);
    }

    #[test]
    fn filters_by_text_host_and_publisher() {
        let mut model = model();
        assert!(model.set_filter("  SPOOL "));
        assert_eq!(names(&model), ["Spooler"]);
        assert!(!model.set_filter("spool"));
        model.set_filter("netsvcs");
        assert_eq!(names(&model), ["Spooler", "Zeta"]);
        model.set_filter("");
        assert!(model.set_non_microsoft(true));
        assert_eq!(names(&model), ["alpha", "Zeta"]);
        assert_eq!(model.all().len(), 4);
    }

    #[test]
    fn selection_follows_the_name_across_refreshes_and_filters() {
        let mut model = model();
        assert!(model.select_row(2));
        assert_eq!(
            model.selected().map(|s| s.name.to_string()),
            Some("Spooler".into())
        );
        model.set_services(
            vec![
                service("Aaa", ServiceState::Stopped, true),
                service("spooler", ServiceState::Running, true),
            ],
            HashMap::new(),
        );
        assert_eq!(model.selected_row(), Some(1));
        model.set_non_microsoft(true);
        assert!(model.selected().is_none());
        assert!(model.select_name("SPOOLER"));
        assert!(!model.non_microsoft());
        assert_eq!(model.selected_row(), Some(1));
        assert!(!model.select_name("missing"));
    }

    #[test]
    fn select_name_clears_a_filter_that_hides_the_service() {
        let mut model = model();
        model.set_filter("zeta");
        assert!(model.select_name("Audiosrv"));
        assert_eq!(model.selected_row(), Some(1));
        assert_eq!(model.len(), 4);
    }

    #[test]
    fn status_shows_busy_marks_and_pending_states() {
        let mut model = model();
        let stopped = model.find("alpha").cloned();
        let stopped = stopped
            .as_ref()
            .map(|s| model.text(s, ServiceColumn::Status).into_owned());
        assert_eq!(stopped.as_deref(), Some("Stopped"));
        model.mark_busy("ALPHA", Some(Busy::Starting));
        assert_eq!(model.busy_of("alpha"), Some(Busy::Starting));
        let alpha = model
            .find("alpha")
            .cloned()
            .unwrap_or_else(|| unreachable!());
        assert_eq!(model.text(&alpha, ServiceColumn::Status), "Starting…");
        model.mark_busy("alpha", None);
        assert_eq!(state_key(ServiceState::StopPending, None), Key::SvcStopping);
        assert_eq!(state_key(ServiceState::Paused, None), Key::SvcPaused);
        assert_eq!(
            state_key(ServiceState::Running, Some(Busy::Restarting)),
            Key::SvcRestarting
        );
    }

    #[test]
    fn startup_type_labels_cover_triggers_and_delay() {
        assert_eq!(
            start_type_key(StartType::Auto, true),
            Key::SvcStartAutomaticTrigger
        );
        assert_eq!(
            start_type_key(StartType::AutoDelayed, true),
            Key::SvcStartAutomaticDelayed
        );
        assert_eq!(
            start_type_key(StartType::Manual, true),
            Key::SvcStartManualTrigger
        );
        assert_eq!(
            start_type_key(StartType::Disabled, true),
            Key::SvcStartDisabled
        );
    }

    #[test]
    fn shared_hosts_show_their_group() {
        assert_eq!(
            host_group(r"C:\Windows\system32\svchost.exe -k netsvcs -p"),
            Some("netsvcs")
        );
        assert_eq!(
            host_group("svchost.exe -K \"LocalService\""),
            Some("LocalService")
        );
        assert_eq!(host_group("svchost.exe"), None);
        assert_eq!(
            host_text("svchost.exe", Some("svchost.exe -k Foo")),
            "svchost.exe (Foo)"
        );
        assert_eq!(
            host_text("spoolsv.exe", Some("spoolsv.exe -k Foo")),
            "spoolsv.exe"
        );
        assert_eq!(host_text("a.exe", None), "a.exe");
    }

    #[test]
    fn host_falls_back_to_the_image_name() {
        let model = model();
        let alpha = model
            .find("alpha")
            .cloned()
            .unwrap_or_else(|| unreachable!());
        assert_eq!(model.text(&alpha, ServiceColumn::Host), "svchost.exe");
        let zeta = model
            .find("Zeta")
            .cloned()
            .unwrap_or_else(|| unreachable!());
        assert_eq!(
            model.text(&zeta, ServiceColumn::Host),
            "svchost.exe (netsvcs)"
        );
    }

    #[test]
    fn dependencies_are_listed_or_marked_empty() {
        let mut one = service("a", ServiceState::Running, true);
        one.dependencies = vec!["RPCSS".into(), "Tcpip".into()];
        let text = dependency_text(&one, Language::English);
        assert_eq!(text, "Depends on: RPCSS, Tcpip   ·   Required by: none");
    }
}
