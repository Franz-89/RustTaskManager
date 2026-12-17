//! Phase 4 glue of the application: the Services tab, the owner of each process,
//! sessions and the persistent rules. This is a child module of `app` so that it can
//! reach the fields of `App`; the logic that does not need them lives in the modules it
//! calls (`services_model`, `users`, `rules_ui`, `background`).

use super::*;
use crate::{
    background::{self, Event, Mailbox, ServiceAction},
    requests::{Followup, Request},
    strings::Key,
    views::services::ServicesView,
};
use rtm_core::{
    rules::{RuleApplier, RuleSet},
    services::StartType,
    sessions::SessionInfo,
};
use std::{collections::VecDeque, time::Instant};
use windows_sys::Win32::UI::WindowsAndMessaging::{KillTimer, SW_SHOWNORMAL, SetTimer};

/// How long a rule failure stays in the status bar.
const NOTE_TTL: Duration = Duration::from_secs(20);

pub(super) struct State {
    pub services: ServicesView,
    mailbox: Mailbox,
    listing: bool,
    users_busy: bool,
    /// A process whose user filter was requested before its user was known.
    pending_user_filter: Option<rtm_core::model::ProcessKey>,
    sessions: Vec<SessionInfo>,
    rules: RuleSet,
    applier: RuleApplier,
    rules_active: bool,
    note: Option<(String, Instant)>,
    requests: VecDeque<Request>,
    timer_on: bool,
    /// A service to select once the first listing arrives.
    select_later: Option<String>,
}

impl State {
    pub fn new(hwnd: HWND, language: Language, non_microsoft: bool) -> Self {
        let mut services = ServicesView::new(language);
        services.set_non_microsoft(non_microsoft);
        let rules = background::load_rules();
        Self {
            services,
            mailbox: Mailbox::new(hwnd),
            listing: false,
            users_busy: false,
            pending_user_filter: None,
            sessions: Vec::new(),
            rules_active: background::any_enabled(&rules),
            rules,
            applier: RuleApplier::new(),
            note: None,
            requests: VecDeque::new(),
            timer_on: false,
            select_later: None,
        }
    }

    pub fn rules_active(&self) -> bool {
        self.rules_active
    }

    pub fn non_microsoft(&self) -> bool {
        self.services.model.non_microsoft()
    }

    pub fn note(&self) -> Option<&str> {
        self.note.as_ref().map(|(text, _)| text.as_str())
    }

    fn set_rules(&mut self, rules: RuleSet) {
        self.rules_active = background::any_enabled(&rules);
        self.rules = rules;
        // Changed rules also apply to the processes that are already running.
        self.applier.reset();
        background::save_rules(&self.mailbox, self.rules.clone());
    }
}

/// Whether the 5 s refresh has something to do.
pub(super) fn wants_tick(tab: Tab, active: bool, users_needed: bool) -> bool {
    active && (tab == Tab::Services || (tab == Tab::Processes && users_needed))
}

/// The commands handled here.
pub(super) fn handles(command: Command) -> bool {
    matches!(
        command,
        Command::ServiceStart
            | Command::ServiceStop
            | Command::ServiceRestart
            | Command::ServiceSetStart(_)
            | Command::ServiceStartTypeMenu
            | Command::ServiceGoToProcess
            | Command::ServiceOpenConsole
            | Command::ToggleNonMicrosoftServices
            | Command::SessionDisconnect(_)
            | Command::SessionLogoff(_)
            | Command::RememberRule
            | Command::ShowRules
    )
}

impl App {
    fn p4_active(&self) -> bool {
        !self.is_inactive() && !self.compact_mode
    }

    fn p4_users_needed(&self) -> bool {
        self.processes.column_visible(Column::User)
            || !self.processes.state.filter.trim().is_empty()
            || self.p4.pending_user_filter.is_some()
    }

    /// "Show only this user" on a process whose user has not been read yet: reads the users
    /// now and filters when they arrive.
    pub(super) fn p4_request_user_filter(&mut self, key: rtm_core::model::ProcessKey) {
        self.p4.pending_user_filter = Some(key);
        self.p4_update_timer();
        self.p4_refresh();
    }

    pub(super) fn p4_keep_recording(&self) -> bool {
        self.p4.rules_active()
    }

    pub(super) fn p4_non_microsoft(&self) -> bool {
        self.p4.non_microsoft()
    }

    /// Starts or stops the 5 s refresh and, when it starts, refreshes at once.
    pub(super) fn p4_update_timer(&mut self) {
        let want = wants_tick(self.tab, self.p4_active(), self.p4_users_needed());
        if want == self.p4.timer_on {
            return;
        }
        self.p4.timer_on = want;
        // SAFETY: Setting or killing a timer with this id on our own window is valid.
        unsafe {
            if want {
                SetTimer(self.hwnd, background::TICK_TIMER, background::TICK_MS, None);
            } else {
                KillTimer(self.hwnd, background::TICK_TIMER);
            }
        }
        if want {
            self.p4_refresh();
        }
    }

    pub fn on_tick(&mut self) {
        if self.p4.timer_on {
            self.p4_refresh();
        }
    }

    /// Lists the services and reads the users, as far as they are on screen.
    pub(super) fn p4_refresh(&mut self) {
        if self.p4_active() && self.tab == Tab::Services && !self.p4.listing {
            self.p4.listing = true;
            let snapshot = self.process_snapshot().cloned();
            background::list_services(&self.p4.mailbox, snapshot);
        }
        if self.p4_active()
            && self.tab == Tab::Processes
            && self.p4_users_needed()
            && !self.p4.users_busy
            && let Some(snapshot) = self.processes.snapshot().cloned()
        {
            self.p4.users_busy = true;
            background::read_users(&self.p4.mailbox, snapshot);
        }
    }

    /// F5 on the Services tab.
    pub(super) fn p4_sample_now(&mut self) {
        self.p4_refresh();
    }

    pub(super) fn p4_tab_changed(&mut self) {
        if self.tab == Tab::Services {
            let text = self.search.text();
            self.p4.services.set_filter(&text);
        }
        self.p4_update_timer();
        self.p4_refresh();
    }

    pub(super) fn p4_search_changed(&mut self) {
        let text = self.search.text();
        if self.p4.services.set_filter(&text) {
            self.request_paint();
            self.sync_uia(false);
        }
        self.p4_update_timer();
        self.p4_refresh();
    }

    /// After every input response: fetch the description of a newly selected service.
    pub(super) fn p4_after_response(&mut self) {
        if self.tab == Tab::Services
            && let Some(name) = self.p4.services.description_request()
        {
            background::read_description(&self.p4.mailbox, name);
        }
    }

    /// Selects a service of the Services tab by its name (used by the Startup tab).
    /// Returns whether the service is already known; when the list is not loaded yet the
    /// selection happens as soon as it arrives.
    pub(crate) fn select_service(&mut self, name: &str) -> bool {
        if self.compact_mode {
            self.toggle_compact_mode();
        }
        self.execute(Command::SwitchTab(Tab::Services));
        let found = self.p4.services.select_name(name);
        if !found && !self.p4.services.model.loaded {
            self.p4.select_later = Some(name.to_owned());
        }
        self.p4_after_response();
        self.request_paint();
        self.sync_uia(false);
        found
    }

    /// Rules for the snapshot, and the expiry of the status note. Costs nothing but a
    /// flag test while there are no rules.
    pub(super) fn p4_on_snapshot(&mut self, snapshot: &Arc<Snapshot>) {
        if self.p4.rules_active && snapshot.mode == SamplingMode::Full {
            let plan = self.p4.applier.plan(&self.p4.rules, snapshot, |key| {
                background::image_path(snapshot, key)
            });
            if !plan.is_empty() {
                background::apply_rules(&self.p4.mailbox, background::with_names(snapshot, plan));
            }
        }
        if self
            .p4
            .note
            .as_ref()
            .is_some_and(|(_, at)| at.elapsed() > NOTE_TTL)
        {
            self.p4.note = None;
        }
    }

    pub(super) fn p4_request(&mut self, request: Request) {
        self.p4.requests.push_back(request);
        // SAFETY: Only integers are posted; a closed window makes the call fail.
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                self.hwnd,
                background::REQUEST,
                0,
                0,
            );
        }
    }

    pub fn take_request(&mut self) -> Option<(actions_ui::Ui, Request)> {
        let request = self.p4.requests.pop_front()?;
        Some((
            actions_ui::Ui {
                hwnd: self.hwnd,
                language: self.language,
            },
            request,
        ))
    }

    pub fn apply_followup(&mut self, followup: Followup) {
        match followup {
            Followup::None => {}
            Followup::Service(name, action, confirmed) => {
                self.p4_run_service(name, action, confirmed);
            }
            Followup::Session { id, logoff } => {
                background::run_session_action(&self.p4.mailbox, id, logoff);
            }
            Followup::AddRule(rule) => {
                let mut rules = self.p4.rules.clone();
                rules.upsert(rule);
                self.p4.set_rules(rules);
                self.update_sampling();
            }
            Followup::SetRules(rules) => {
                self.p4.set_rules(rules);
                self.update_sampling();
            }
        }
    }

    fn p4_run_service(&mut self, name: Arc<str>, action: ServiceAction, confirmed: Vec<String>) {
        self.p4.services.model.mark_busy(&name, Some(action.busy()));
        self.p4.services.refresh_rows();
        background::run_service_action(&self.p4.mailbox, name, action, confirmed);
        self.request_paint();
        self.sync_uia(false);
    }

    /// Results of the workers.
    pub fn on_background(&mut self) {
        let events = self.p4.mailbox.take();
        if events.is_empty() {
            return;
        }
        for event in events {
            self.p4_event(event);
        }
        self.p4_after_response();
        self.request_paint();
        self.sync_uia(false);
    }

    fn p4_event(&mut self, event: Event) {
        match event {
            Event::Services(result) => {
                self.p4.listing = false;
                match result {
                    Ok(listing) => {
                        self.p4.services.set_listing(listing);
                        if let Some(name) = self.p4.select_later.take() {
                            self.p4.services.select_name(&name);
                        }
                    }
                    Err(error) if !self.p4.services.model.loaded => {
                        self.p4.services.error = Some(error.to_string());
                    }
                    // A later failure keeps the data that is already shown.
                    Err(_) => {}
                }
            }
            Event::ServiceDone {
                name,
                result,
                not_restarted,
            } => {
                self.p4.services.model.mark_busy(&name, None);
                self.p4.listing = false;
                self.p4_refresh();
                if let Err(error) = result {
                    self.p4_request(Request::ServiceFailed(error));
                } else if !not_restarted.is_empty() {
                    let all = self.p4.services.model.all();
                    let shown = not_restarted
                        .iter()
                        .map(|dependent| {
                            all.iter()
                                .find(|service| service.name.eq_ignore_ascii_case(dependent))
                                .map_or_else(|| dependent.clone(), |s| s.display_name.to_string())
                        })
                        .collect();
                    self.p4_request(Request::ServicePartial(shown));
                }
            }
            Event::Description { name, text } => self.p4.services.set_description(&name, text),
            Event::Users(mut users) => {
                self.p4.users_busy = false;
                if let Some(snapshot) = self.processes.snapshot() {
                    crate::users::retain_live(&mut users, snapshot);
                }
                if *self.processes.state.users != users {
                    let users = Arc::new(users);
                    self.processes.state.users = Arc::clone(&users);
                    self.processes.table.set_users(users);
                    self.processes.rebuild();
                }
                if let Some(key) = self.p4.pending_user_filter.take() {
                    if let Some(token) = pending_user_token(&key, &self.processes.state.users) {
                        self.set_search_text(&token);
                    }
                    self.p4_update_timer();
                }
            }
            Event::Sessions(sessions) => self.p4.sessions = sessions,
            Event::SessionDone(result) => {
                background::read_sessions(&self.p4.mailbox);
                if let Err(error) = result {
                    self.p4_request(Request::SessionFailed(error));
                }
            }
            Event::RulesSaved(result) => {
                if let Err(error) = result {
                    self.p4_request(Request::RuleSaveFailed(error.to_string()));
                }
            }
            Event::RuleFailures(failures) => {
                for failure in failures {
                    let text = self
                        .language
                        .get(Key::RuleApplyFailed)
                        .replace("{name}", &failure.image_name)
                        .replace("{reason}", &failure.message);
                    self.p4.applier.record_failure(
                        failure.key,
                        failure.image_name,
                        failure.message,
                    );
                    self.p4.note = Some((text, Instant::now()));
                }
            }
        }
    }

    /// The sessions for the ⋯ menu (read in the background when the menu opens).
    pub(super) fn p4_sessions(&self) -> Vec<SessionInfo> {
        self.p4.sessions.clone()
    }

    pub(super) fn p4_read_sessions(&self) {
        background::read_sessions(&self.p4.mailbox);
    }

    pub(super) fn p4_context_menu(&mut self, screen: POINT) {
        let mouse = (screen.x != -1 || screen.y != -1)
            .then(|| window::screen_to_client(self.hwnd, screen, self.geometry.dpi));
        if mouse.is_some_and(|point| self.p4.services.header_contains(point)) {
            return;
        }
        if let Some(point) = self.p4.services.context_target(mouse) {
            window::focus(self.hwnd);
            self.request_paint();
            self.p4_after_response();
            let service = self.p4.services.model.selected();
            let busy = service
                .is_some_and(|service| self.p4.services.model.busy_of(&service.name).is_some());
            if let Some(menu) = Menu::service_actions(service, busy, &self.paint_context()) {
                self.queue_menu(
                    menu,
                    window::client_to_screen(self.hwnd, point, self.geometry.dpi),
                );
            }
        }
    }

    pub(super) fn p4_execute(&mut self, command: Command) {
        match command {
            Command::ToggleNonMicrosoftServices => {
                self.p4.services.toggle_non_microsoft();
                self.schedule_save();
            }
            Command::ServiceOpenConsole => open_services_console(),
            Command::ServiceStartTypeMenu => {
                let anchor = self.p4.services.start_type_anchor();
                let current = self
                    .p4
                    .services
                    .model
                    .selected()
                    .map(|service| (service.start_type, service.trigger_start));
                if let Some(menu) = Menu::start_types(current, &self.paint_context()) {
                    self.queue_menu(
                        menu,
                        window::client_to_screen(self.hwnd, anchor, self.geometry.dpi),
                    );
                }
            }
            Command::ServiceGoToProcess => {
                let key = self
                    .p4
                    .services
                    .model
                    .selected()
                    .and_then(|service| service.pid)
                    .and_then(|pid| self.process_snapshot()?.process(pid).map(|p| p.key));
                if let Some(key) = key {
                    self.on_forwarded_select(key);
                }
            }
            Command::ServiceStart
            | Command::ServiceStop
            | Command::ServiceRestart
            | Command::ServiceSetStart(_) => self.p4_service_command(command),
            Command::SessionDisconnect(id) | Command::SessionLogoff(id) => {
                let logoff = matches!(command, Command::SessionLogoff(_));
                if let Some(session) = self.p4.sessions.iter().find(|s| s.id == id) {
                    let request = Request::ConfirmSession {
                        id,
                        user: session.user.as_deref().unwrap_or("").to_owned(),
                        logoff,
                        current: session.is_current,
                    };
                    self.p4_request(request);
                }
            }
            Command::RememberRule => {
                let target = (self.tab == Tab::Processes && !self.compact_mode)
                    .then(|| self.processes.snapshot().cloned())
                    .flatten()
                    .and_then(|snapshot| {
                        let mut rows = self.processes.action_rows();
                        let key = rows.next()?.key?;
                        rows.next().is_none().then_some(())?;
                        let process = snapshot.process(key.pid).filter(|p| p.key == key)?;
                        Some((
                            key,
                            Arc::clone(&process.name),
                            background::image_path(&snapshot, key),
                        ))
                    });
                if let Some((key, name, path)) = target {
                    self.p4_request(Request::Remember { key, name, path });
                }
            }
            Command::ShowRules => {
                let rules = self.p4.rules.clone();
                self.p4_request(Request::EditRules(rules));
            }
            _ => {}
        }
    }

    fn p4_service_command(&mut self, command: Command) {
        let Some(service) = self.p4.services.model.selected().cloned() else {
            return;
        };
        if self.p4.services.model.busy_of(&service.name).is_some() {
            return;
        }
        let name = Arc::clone(&service.name);
        // Every dependent that is not stopped (paused ones too): the same set the SCM
        // reports as active, which the worker compares with before stopping anything.
        let live =
            rtm_core::services::running_dependents(self.p4.services.model.all(), &service.name);
        let dependents: Vec<Arc<str>> = live
            .iter()
            .map(|dependent| Arc::clone(&dependent.display_name))
            .collect();
        let confirmed: Vec<String> = live
            .iter()
            .map(|dependent| dependent.name.to_string())
            .collect();
        let (action, confirm) = match command {
            Command::ServiceStart => (ServiceAction::Start, false),
            Command::ServiceStop => (ServiceAction::Stop, !dependents.is_empty()),
            Command::ServiceRestart => (ServiceAction::Restart, !dependents.is_empty()),
            Command::ServiceSetStart(start) => (
                ServiceAction::SetStart(start),
                start == StartType::Disabled && service.is_microsoft,
            ),
            _ => return,
        };
        if confirm {
            self.p4_request(Request::ConfirmService {
                action,
                name,
                display: Arc::clone(&service.display_name),
                dependents,
                confirmed,
            });
        } else {
            self.p4_run_service(name, action, confirmed);
        }
    }
}

/// Opens the Services console; the shell call runs off the UI thread.
fn open_services_console() {
    use windows_sys::{Win32::UI::Shell::ShellExecuteW, w};
    let _ = std::thread::Builder::new()
        .name("rtm-services-console".into())
        .spawn(|| {
            let _com = crate::integration::ComGuard::init();
            // SAFETY: Both strings are terminated literals; no window owns the new console.
            unsafe {
                ShellExecuteW(
                    std::ptr::null_mut(),
                    w!("open"),
                    w!("services.msc"),
                    std::ptr::null(),
                    std::ptr::null(),
                    SW_SHOWNORMAL,
                );
            }
        });
}

/// The filter text for a pending "Show only this user", if the user is known by now.
fn pending_user_token(
    key: &rtm_core::model::ProcessKey,
    users: &crate::users::UserMap,
) -> Option<String> {
    users
        .get(key)
        .map(|user| crate::view_model::user_token(user))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services_model::Busy;

    #[test]
    fn a_pending_user_filter_resolves_only_for_a_known_user() {
        let key = rtm_core::model::ProcessKey {
            pid: 7,
            create_time: 1,
        };
        let mut users = crate::users::UserMap::new();
        assert_eq!(pending_user_token(&key, &users), None);
        users.insert(key, Arc::from(r"PC\bob"));
        assert_eq!(
            pending_user_token(&key, &users).as_deref(),
            Some(r"user:PC\bob")
        );
    }

    #[test]
    fn the_refresh_runs_for_the_services_tab_and_for_the_users_of_the_processes_tab() {
        assert!(wants_tick(Tab::Services, true, false));
        assert!(!wants_tick(Tab::Services, false, true));
        assert!(wants_tick(Tab::Processes, true, true));
        assert!(!wants_tick(Tab::Processes, true, false));
        assert!(!wants_tick(Tab::Diagnosis, true, true));
    }

    #[test]
    fn only_phase_4_commands_are_claimed() {
        assert!(handles(Command::ServiceStop));
        assert!(handles(Command::SessionLogoff(3)));
        assert!(handles(Command::RememberRule));
        assert!(!handles(Command::EndTask));
        assert!(!handles(Command::SwitchTab(Tab::Services)));
    }

    #[test]
    fn busy_marks_follow_the_action() {
        assert_eq!(ServiceAction::Start.busy(), Busy::Starting);
        assert_eq!(ServiceAction::StopWithDependents.busy(), Busy::Stopping);
        assert_eq!(ServiceAction::Restart.busy(), Busy::Restarting);
        assert_eq!(
            ServiceAction::SetStart(StartType::Manual).busy(),
            Busy::Changing
        );
    }
}
