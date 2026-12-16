//! Worker threads of the phase 4 features (services, users and sessions, persistent
//! rules) and the mailbox that hands their results to the UI thread.
//!
//! A worker never touches the application: it pushes an [`Event`] into the shared
//! [`Mailbox`] and posts [`BACKGROUND`] to the main window, whose handler drains the box.

use crate::{
    services_model,
    users::{self, UserMap},
};
use rtm_core::{
    actions,
    model::{ProcessKey, Snapshot},
    rules::{self, Rule, RuleAction, RuleFailure, RuleSet},
    services::{self, ServiceError, ServiceInfo, StartType},
    sessions::{self, SessionError, SessionInfo},
};
use std::{
    collections::HashMap,
    io,
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock,
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{PostMessageW, WM_APP},
};

/// A worker has a result.
pub(crate) const BACKGROUND: u32 = WM_APP + 60;
/// The UI has a dialog to show (run outside of the application borrow).
pub(crate) const REQUEST: u32 = WM_APP + 61;
/// Timer id of the 5 s refresh while the Services tab or the user data is in use.
pub(crate) const TICK_TIMER: usize = 7;
pub(crate) const TICK_MS: u32 = 5000;
/// Longest wait for one service restart step.
const RESTART_STEP: Duration = Duration::from_secs(20);

/// What to do to a service.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ServiceAction {
    Start,
    Stop,
    StopWithDependents,
    Restart,
    SetStart(StartType),
}

impl ServiceAction {
    pub fn busy(self) -> services_model::Busy {
        match self {
            Self::Start => services_model::Busy::Starting,
            Self::Stop | Self::StopWithDependents => services_model::Busy::Stopping,
            Self::Restart => services_model::Busy::Restarting,
            Self::SetStart(_) => services_model::Busy::Changing,
        }
    }
}

pub(crate) struct Listing {
    pub services: Vec<ServiceInfo>,
    pub hosts: HashMap<u32, String>,
}

pub(crate) enum Event {
    Services(Result<Listing, ServiceError>),
    ServiceDone {
        name: Arc<str>,
        result: Result<(), ServiceError>,
        /// Dependents a restart stopped and could not start again.
        not_restarted: Vec<String>,
    },
    Description {
        name: Arc<str>,
        text: Option<Arc<str>>,
    },
    Users(UserMap),
    Sessions(Vec<SessionInfo>),
    SessionDone(Result<(), SessionError>),
    RulesSaved(io::Result<()>),
    RuleFailures(Vec<RuleFailure>),
}

/// Results waiting for the UI thread.
#[derive(Clone, Default)]
pub(crate) struct Mailbox {
    queue: Arc<Mutex<Vec<Event>>>,
    hwnd: isize,
}

impl Mailbox {
    pub fn new(hwnd: HWND) -> Self {
        Self {
            queue: Arc::default(),
            hwnd: hwnd as isize,
        }
    }

    fn post(&self, event: Event) {
        if let Ok(mut queue) = self.queue.lock() {
            queue.push(event);
        }
        // SAFETY: Only integers are posted; a destroyed window makes the call fail.
        unsafe { PostMessageW(self.hwnd as HWND, BACKGROUND, 0, 0) };
    }

    pub fn take(&self) -> Vec<Event> {
        self.queue
            .lock()
            .map(|mut queue| std::mem::take(&mut *queue))
            .unwrap_or_default()
    }
}

fn spawn(name: &str, work: impl FnOnce() + Send + 'static) {
    // A thread that cannot start simply leaves the tab with its last data.
    let _ = thread::Builder::new().name(name.into()).spawn(work);
}

/// Lists the services (and the host process of the running ones).
pub(crate) fn list_services(mailbox: &Mailbox, snapshot: Option<Arc<Snapshot>>) {
    let mailbox = mailbox.clone();
    spawn("rtm-services", move || {
        let result = services::list_services().map(|services| {
            let hosts = snapshot
                .as_deref()
                .map(|snapshot| services_model::hosts_of(snapshot, &services))
                .unwrap_or_default();
            Listing { services, hosts }
        });
        mailbox.post(Event::Services(result));
    });
}

/// Runs `action` on `name`. `confirmed` holds the names of the dependent services the user
/// agreed to stop; a stop or restart whose live dependents differ is refused.
pub(crate) fn run_service_action(
    mailbox: &Mailbox,
    name: Arc<str>,
    action: ServiceAction,
    confirmed: Vec<String>,
) {
    let mailbox = mailbox.clone();
    spawn("rtm-service-action", move || {
        let mut not_restarted = Vec::new();
        let result = match action {
            ServiceAction::Start => services::start(&name),
            ServiceAction::Stop => services::stop(&name),
            ServiceAction::StopWithDependents => services::stop_with_dependents(&name, &confirmed),
            ServiceAction::Restart => {
                services::restart(&name, RESTART_STEP, &confirmed).map(|report| {
                    not_restarted = report.not_restarted;
                })
            }
            ServiceAction::SetStart(start) => services::set_start_type(&name, start),
        };
        mailbox.post(Event::ServiceDone {
            name,
            result,
            not_restarted,
        });
    });
}

pub(crate) fn read_description(mailbox: &Mailbox, name: Arc<str>) {
    let mailbox = mailbox.clone();
    spawn("rtm-service-description", move || {
        let text = services::service_description(&name);
        mailbox.post(Event::Description { name, text });
    });
}

/// Asks Windows who owns each process and joins the answer to `snapshot`.
pub(crate) fn read_users(mailbox: &Mailbox, snapshot: Arc<Snapshot>) {
    let mailbox = mailbox.clone();
    spawn("rtm-users", move || {
        let raw = sessions::process_users();
        mailbox.post(Event::Users(users::join(&snapshot, &raw)));
    });
}

pub(crate) fn read_sessions(mailbox: &Mailbox) {
    let mailbox = mailbox.clone();
    spawn("rtm-sessions", move || {
        mailbox.post(Event::Sessions(sessions::list_sessions()));
    });
}

pub(crate) fn run_session_action(mailbox: &Mailbox, id: u32, logoff: bool) {
    let mailbox = mailbox.clone();
    spawn("rtm-session-action", move || {
        let result = if logoff {
            sessions::logoff(id)
        } else {
            sessions::disconnect(id)
        };
        mailbox.post(Event::SessionDone(result));
    });
}

pub(crate) fn rules_path() -> Option<PathBuf> {
    std::env::var_os("APPDATA")
        .filter(|dir| !dir.is_empty())
        .map(|dir| PathBuf::from(dir).join("RustTaskManager").join("rules.ini"))
}

/// One request to write the rules file.
struct SaveJob {
    set: RuleSet,
    mailbox: Mailbox,
}

/// The newest of `first` and everything already queued behind it: older revisions are
/// superseded and never written.
fn latest_of<T>(first: T, queue: &Receiver<T>) -> T {
    let mut latest = first;
    while let Ok(newer) = queue.try_recv() {
        latest = newer;
    }
    latest
}

fn save_worker(queue: Receiver<SaveJob>) {
    while let Ok(first) = queue.recv() {
        let job = latest_of(first, &queue);
        let result = match rules_path() {
            Some(path) => job.set.save(&path),
            None => Err(io::Error::new(
                io::ErrorKind::NotFound,
                "the settings folder is unknown",
            )),
        };
        job.mailbox.post(Event::RulesSaved(result));
    }
}

/// Queues a write of the rules. One worker writes them in the order they were queued and
/// skips revisions that a newer one already replaced, so the file always ends with the
/// latest edit and two writes never run at once.
pub(crate) fn save_rules(mailbox: &Mailbox, set: RuleSet) {
    static SAVER: OnceLock<Option<Sender<SaveJob>>> = OnceLock::new();
    let saver = SAVER.get_or_init(|| {
        let (sender, queue) = mpsc::channel();
        thread::Builder::new()
            .name("rtm-rules-save".into())
            .spawn(move || save_worker(queue))
            .ok()
            .map(|_| sender)
    });
    let job = SaveJob {
        set,
        mailbox: mailbox.clone(),
    };
    let sent = saver
        .as_ref()
        .is_some_and(|sender| sender.send(job).is_ok());
    if !sent {
        mailbox.post(Event::RulesSaved(Err(io::Error::other(
            "the rules could not be saved",
        ))));
    }
}

/// Applies the planned rule actions; only the failures come back.
pub(crate) fn apply_rules(mailbox: &Mailbox, plan: Vec<(ProcessKey, RuleAction, Arc<str>)>) {
    let mailbox = mailbox.clone();
    spawn("rtm-rules-apply", move || {
        let failures: Vec<RuleFailure> = plan
            .into_iter()
            .filter_map(|(key, action, image_name)| {
                rules::apply(key, &action).err().map(|error| RuleFailure {
                    key,
                    image_name,
                    message: failure_reason(&error),
                })
            })
            .collect();
        if !failures.is_empty() {
            mailbox.post(Event::RuleFailures(failures));
        }
    });
}

/// A short reason for the status bar.
pub(crate) fn failure_reason(error: &io::Error) -> String {
    if error.kind() == io::ErrorKind::PermissionDenied {
        "access denied".to_owned()
    } else {
        error.to_string()
    }
}

/// The rule actions of the processes that [`rules::RuleApplier::plan`] picked, with the
/// image name of each for the failure message.
pub(crate) fn with_names(
    snapshot: &Snapshot,
    plan: Vec<(ProcessKey, RuleAction)>,
) -> Vec<(ProcessKey, RuleAction, Arc<str>)> {
    plan.into_iter()
        .map(|(key, action)| {
            let name = snapshot
                .process(key.pid)
                .map_or_else(|| Arc::from(""), |process| Arc::clone(&process.name));
            (key, action, name)
        })
        .collect()
}

/// Reads the rules at startup. A damaged file is treated as empty.
pub(crate) fn load_rules() -> RuleSet {
    rules_path()
        .and_then(|path| RuleSet::load(&path).ok())
        .unwrap_or_default()
}

/// Whether any rule would act (the applier has nothing to do otherwise).
pub(crate) fn any_enabled(set: &RuleSet) -> bool {
    set.rules().iter().any(|rule: &Rule| rule.enabled)
}

/// The image path of a process, when its details are known.
pub(crate) fn image_path(snapshot: &Snapshot, key: ProcessKey) -> Option<PathBuf> {
    snapshot
        .process(key.pid)
        .filter(|process| process.key == key)
        .and_then(|process| process.details.as_ref()?.image_path.as_deref())
        .map(PathBuf::from)
}

/// The current priority, affinity and efficiency mode of a process, as a rule for its
/// image name.
pub(crate) fn rule_from_process(
    key: ProcessKey,
    name: &str,
    path: Option<PathBuf>,
) -> io::Result<Rule> {
    let mut rule = Rule::new(name);
    rule.path = path;
    rule.priority = Some(actions::priority(key)?);
    let (current, system) = actions::affinity(key)?;
    // All processors is the default: only a restriction is worth remembering.
    rule.affinity = (current != system && current != 0).then_some(current as u64);
    rule.efficiency_mode = Some(actions::efficiency_mode(key)?);
    Ok(rule)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_newest_queued_save_is_written() {
        let (sender, queue) = mpsc::channel();
        for revision in 1..=4 {
            sender.send(revision).unwrap();
        }
        let first = queue.recv().unwrap();
        assert_eq!(latest_of(first, &queue), 4);
        assert!(queue.try_recv().is_err());
        // A lone job is returned as it is.
        sender.send(9).unwrap();
        let first = queue.recv().unwrap();
        assert_eq!(latest_of(first, &queue), 9);
    }
}
