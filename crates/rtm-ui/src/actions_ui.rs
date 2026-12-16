use crate::{
    commands::{Command, Priority},
    integration::{
        ComGuard, args::format_key, launch, post_error, single_instance::same_image, wide_opt,
    },
    strings::{Key, Language, wide},
    view_model::RowKind,
    views::processes::ProcessView,
};
use rtm_core::{
    actions::{self, ProcessActionError},
    model::{ProcessDetails, ProcessKey, ProcessStats, Snapshot},
};
use std::{
    cell::RefCell,
    collections::HashSet,
    io,
    os::windows::ffi::OsStrExt,
    path::PathBuf,
    ptr::{null, null_mut},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::{DEFAULT_GUI_FONT, GetStockObject},
        System::{
            DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
            LibraryLoader::GetModuleHandleW,
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
            Ole::CF_UNICODETEXT,
        },
        UI::{
            Controls::*,
            Input::KeyboardAndMouse::{EnableWindow, GetCapture},
            Shell::{
                ILCreateFromPathW, ILFree, SEE_MASK_FLAG_NO_UI, SEE_MASK_INVOKEIDLIST,
                SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, SHOpenFolderAndSelectItems, ShellExecuteExW,
            },
            WindowsAndMessaging::*,
        },
    },
    w,
};

pub const REQUEST: u32 = WM_APP + 20;
pub const COMPLETED: u32 = WM_APP + 21;
const CLOSE_TIMEOUT: Duration = Duration::from_secs(3);
const HANDOFF_TIMEOUT: Duration = Duration::from_secs(5);

static ELEVATING: AtomicBool = AtomicBool::new(false);

struct Target {
    key: ProcessKey,
    label: String,
    group: bool,
}

pub struct Selection {
    snapshot: Arc<Snapshot>,
    targets: Vec<Target>,
}

impl Selection {
    pub fn from_view(view: &ProcessView) -> Option<Self> {
        let snapshot = Arc::clone(view.snapshot()?);
        let targets = view
            .action_rows()
            .filter_map(|row| {
                let key = row.key?;
                let process = snapshot
                    .process(key.pid)
                    .filter(|process| process.key == key)?;
                Some(Target {
                    key,
                    label: row.name(process).to_owned(),
                    group: matches!(row.kind, RowKind::Group { .. }) && process.window.is_some(),
                })
            })
            .collect::<Vec<_>>();
        (!targets.is_empty()).then_some(Self { snapshot, targets })
    }

    pub fn from_keys(snapshot: Arc<Snapshot>, keys: &[ProcessKey]) -> Option<Self> {
        let targets = keys
            .iter()
            .filter_map(|&key| {
                let process = snapshot
                    .process(key.pid)
                    .filter(|process| process.key == key)?;
                Some(Target {
                    key,
                    label: process.name.to_string(),
                    group: false,
                })
            })
            .collect::<Vec<_>>();
        (!targets.is_empty()).then_some(Self { snapshot, targets })
    }

    pub fn single(&self) -> Option<&ProcessStats> {
        let [target] = self.targets.as_slice() else {
            return None;
        };
        self.snapshot.process(target.key.pid)
    }

    pub fn all_suspended(&self) -> bool {
        self.targets.iter().all(|target| {
            self.snapshot
                .process(target.key.pid)
                .is_some_and(|process| process.suspended)
        })
    }

    fn first_key(&self) -> Option<ProcessKey> {
        self.targets.first().map(|target| target.key)
    }
}

pub struct Invocation {
    pub command: Command,
    pub selection: Option<Selection>,
}

#[derive(Default)]
pub struct State {
    pub skip_confirmation: bool,
    /// A process to select as soon as a snapshot contains exactly it.
    pub select: Option<ProcessKey>,
    pub picking: bool,
    pending: Option<Invocation>,
    worker: Option<mpsc::Receiver<Report>>,
}

impl State {
    pub fn new(skip_confirmation: bool, select: Option<ProcessKey>) -> Self {
        Self {
            skip_confirmation,
            select,
            ..Self::default()
        }
    }

    pub fn queue(&mut self, hwnd: HWND, invocation: Invocation) {
        if self.worker.is_none() && self.pending.is_none() {
            self.pending = Some(invocation);
            post(hwnd, REQUEST);
        }
    }

    pub fn take_request(&mut self) -> Option<Invocation> {
        self.pending.take()
    }

    pub fn take_report(&mut self) -> Option<Report> {
        let report = self.worker.as_ref()?.try_recv().ok()?;
        self.worker = None;
        Some(report)
    }

    pub fn start(&mut self, hwnd: HWND, job: Job) {
        let (sender, receiver) = mpsc::channel();
        let destination = hwnd as isize;
        let key = job.key;
        let worker_sender = sender.clone();
        self.worker = Some(receiver);
        if let Err(error) = thread::Builder::new()
            .name("rtm-action".into())
            .spawn(move || {
                let report = Report {
                    key,
                    result: (job.work)(),
                };
                if worker_sender.send(report).is_ok() {
                    post(destination as HWND, COMPLETED);
                }
            })
        {
            let _ = sender.send(Report {
                key,
                result: Err(error),
            });
            post(hwnd, COMPLETED);
        }
    }
}

/// Wait for the instance that started this elevated one to exit, so it releases the
/// single-instance mutex. Only a live process with exactly the recorded identity and
/// this program's image is waited for, and never longer than [`HANDOFF_TIMEOUT`].
pub fn wait_for_elevation_handoff(previous: Option<ProcessKey>) {
    let Some(key) = previous else {
        return;
    };
    if key.pid == std::process::id() {
        return;
    }
    let ours = std::env::current_exe().ok();
    let is_previous_instance = actions::image_path_of(key)
        .ok()
        .zip(ours)
        .is_some_and(|(image, ours)| same_image(&image.to_string_lossy(), &ours.to_string_lossy()));
    if is_previous_instance {
        let _ = actions::wait_for_exit(key, HANDOFF_TIMEOUT);
    }
}

fn post(hwnd: HWND, message: u32) {
    // SAFETY: These application messages carry no pointers and posting to a closed HWND fails.
    unsafe { PostMessageW(hwnd, message, 0, 0) };
}

#[derive(Default)]
pub struct Effect {
    pub skip_confirmation: bool,
    pub job: Option<Job>,
}

pub struct Job {
    key: ProcessKey,
    work: Box<dyn FnOnce() -> io::Result<Outcome> + Send>,
}

pub struct Report {
    key: ProcessKey,
    result: io::Result<Outcome>,
}

enum Outcome {
    Done,
    Dump(PathBuf),
    StillRunning {
        snapshot: Arc<Snapshot>,
        groups: Vec<Target>,
        failure: Option<io::Error>,
    },
}

impl Job {
    fn new(key: ProcessKey, work: impl FnOnce() -> io::Result<Outcome> + Send + 'static) -> Self {
        Self {
            key,
            work: Box::new(work),
        }
    }

    fn simple(key: ProcessKey, work: impl FnOnce() -> io::Result<()> + Send + 'static) -> Self {
        Self::new(key, move || work().map(|()| Outcome::Done))
    }
}

pub struct Ui {
    pub hwnd: HWND,
    pub language: Language,
}

impl Ui {
    pub fn run(&self, invocation: Invocation, skip_confirmation: bool) -> Effect {
        let Invocation { command, selection } = invocation;
        if command == Command::RestartAsAdministrator {
            let key = selection.as_ref().and_then(Selection::first_key);
            if let Err(error) = self.elevate(key) {
                self.error(key, &error, false);
            }
            return Effect::default();
        }
        let Some(selection) = selection else {
            return Effect::default();
        };
        match command {
            Command::EndTask
            | Command::ForceEndTask
            | Command::EndTree
            | Command::EndAllInstances => self.confirm_end(command, selection, skip_confirmation),
            Command::Suspend | Command::Resume => {
                let resume = command == Command::Resume;
                // Freezing several processes at once is easy to do by accident.
                if !resume && selection.targets.len() > 1 {
                    let names = selection
                        .targets
                        .iter()
                        .map(|target| target.label.as_str())
                        .collect::<Vec<_>>();
                    if !self
                        .confirm(
                            Key::ConfirmSuspend,
                            &name_list(self.language, &names),
                            false,
                        )
                        .0
                    {
                        return Effect::default();
                    }
                }
                let job = selection.first_key().map(|key| {
                    Job::simple(key, move || {
                        let mut result = Ok(());
                        for target in &selection.targets {
                            if selection
                                .snapshot
                                .process(target.key.pid)
                                .is_some_and(|process| process.suspended == resume)
                            {
                                let update = if resume {
                                    actions::resume
                                } else {
                                    actions::suspend
                                };
                                let current = update(target.key)
                                    .map_err(|error| ProcessActionError::at(target.key, error));
                                result = result.and(current);
                            }
                        }
                        result
                    })
                });
                Effect {
                    job,
                    ..Effect::default()
                }
            }
            _ => {
                let Some(process) = selection.single() else {
                    return Effect::default();
                };
                let job = match self.single_action(command, process) {
                    Ok(job) => job,
                    Err(error) => {
                        self.error(Some(process.key), &error, true);
                        None
                    }
                };
                Effect {
                    job,
                    ..Effect::default()
                }
            }
        }
    }

    fn confirm_end(&self, command: Command, selection: Selection, skip: bool) -> Effect {
        let Some(first) = selection.first_key() else {
            return Effect::default();
        };
        let pid = first.pid;
        let Selection { snapshot, targets } = selection;
        let mut names = Vec::new();
        let mut tree_roots = Vec::new();
        let mut name = None;
        let title = match command {
            Command::EndTree => {
                let selected: HashSet<_> = targets.iter().map(|target| target.key).collect();
                let mut covered = HashSet::new();
                let mut seen = HashSet::new();
                for target in &targets {
                    if let Ok(order) = actions::tree_order(&snapshot, target.key) {
                        covered.extend(
                            order
                                .iter()
                                .copied()
                                .filter(|key| *key != target.key && selected.contains(key)),
                        );
                        for key in order.into_iter().rev() {
                            if seen.insert(key)
                                && let Some(process) = snapshot.process(key.pid)
                            {
                                names.push(process.name.as_ref());
                            }
                        }
                    }
                }
                tree_roots.extend(
                    targets
                        .iter()
                        .map(|target| target.key)
                        .filter(|key| !covered.contains(key)),
                );
                Key::ConfirmEndTree
            }
            Command::EndAllInstances => {
                if targets.len() != 1 {
                    return Effect::default();
                }
                let Some(process) = snapshot.process(pid) else {
                    return Effect::default();
                };
                for instance in &snapshot.processes {
                    if process.name.eq_ignore_ascii_case(&instance.name) {
                        names.push(&instance.name);
                    }
                }
                name = Some(Arc::clone(&process.name));
                Key::ConfirmEndAll
            }
            _ => {
                names.extend(targets.iter().map(|target| target.label.as_str()));
                Key::ConfirmEndTask
            }
        };
        let simple = command == Command::EndTask;
        let (confirmed, verified) = if simple && skip {
            (true, false)
        } else {
            self.confirm(title, &name_list(self.language, &names), simple)
        };
        if !confirmed {
            return Effect::default();
        }
        let work = Job::new(first, move || {
            match command {
                Command::EndTree => {
                    let mut result = Ok(());
                    for root in tree_roots {
                        result = result.and(actions::terminate_tree(&snapshot, root));
                    }
                    result?;
                }
                Command::EndAllInstances => {
                    if let Some(name) = name {
                        actions::terminate_all_named(&snapshot, &name)?;
                    }
                }
                Command::ForceEndTask => {
                    let mut result = Ok(());
                    for target in targets {
                        let current = actions::terminate(target.key, false)
                            .map_err(|error| ProcessActionError::at(target.key, error));
                        result = result.and(current);
                    }
                    result?;
                }
                _ => return close_tasks(snapshot, targets),
            }
            Ok(Outcome::Done)
        });
        Effect {
            skip_confirmation: verified,
            job: Some(work),
        }
    }

    fn single_action(&self, command: Command, process: &ProcessStats) -> io::Result<Option<Job>> {
        let key = process.key;
        let detail = process.details.as_deref();
        let path = detail.and_then(|detail| detail.image_path.as_deref());
        let job = match command {
            Command::RestartProcess => {
                let Some(detail) = process
                    .details
                    .as_ref()
                    .filter(|detail| can_restart(detail))
                else {
                    return Ok(None);
                };
                if !self.confirm(Key::ConfirmRestart, &process.name, false).0 {
                    return Ok(None);
                }
                let detail = Arc::clone(detail);
                Job::simple(key, move || {
                    actions::restart(key, &detail, relaunch).map(|_| ())
                })
            }
            Command::SetPriority(priority) => {
                if priority == Priority::Realtime {
                    let body = format!(
                        "{}\n\n{}",
                        process.name,
                        self.language.get(Key::RealtimeWarning)
                    );
                    if !self.confirm(Key::ConfirmRealtime, &body, false).0 {
                        return Ok(None);
                    }
                }
                Job::simple(key, move || actions::set_priority(key, priority))
            }
            Command::SetAffinity => {
                let (current, system) = actions::affinity(key)?;
                let Some(mask) = affinity_dialog(self, current, system)? else {
                    return Ok(None);
                };
                Job::simple(key, move || actions::set_affinity(key, mask))
            }
            Command::ToggleEfficiencyMode => Job::simple(key, move || {
                actions::set_efficiency_mode(key, !actions::efficiency_mode(key)?)
            }),
            // Shell calls can block on slow shares or a busy Explorer, so they run
            // on the action worker, which initializes COM for them.
            Command::OpenFileLocation => {
                let Some(path) = path.map(str::to_owned) else {
                    return Ok(None);
                };
                Job::simple(key, move || {
                    let _com = ComGuard::init();
                    open_location(&path)
                })
            }
            Command::FileProperties => {
                let Some(path) = path.map(wide) else {
                    return Ok(None);
                };
                let owner = self.hwnd as isize;
                Job::simple(key, move || {
                    let _com = ComGuard::init();
                    shell_execute(
                        owner as HWND,
                        w!("properties"),
                        &path,
                        None,
                        SEE_MASK_INVOKEIDLIST,
                    )
                })
            }
            Command::CopyCommandLine => {
                if let Some(line) = detail.and_then(|detail| detail.command_line.as_deref()) {
                    copy_text(self.hwnd, line)?;
                }
                return Ok(None);
            }
            Command::CreateMemoryDump => Job::new(key, move || {
                actions::create_dump(key, &actions::default_dump_directory()?).map(Outcome::Dump)
            }),
            _ => return Ok(None),
        };
        Ok(Some(job))
    }

    pub fn finish(&self, report: Report) -> Effect {
        match report.result {
            Err(error) => {
                self.error(Some(report.key), &error, true);
            }
            Ok(Outcome::Done) => {}
            Ok(Outcome::Dump(path)) => {
                self.dialog(
                    self.language.get(Key::DumpCreated),
                    &path.to_string_lossy(),
                    None,
                    None,
                    false,
                );
            }
            Ok(Outcome::StillRunning {
                snapshot,
                mut groups,
                failure,
            }) => {
                if let Some(error) = failure
                    && self.error(Some(report.key), &error, true)
                {
                    return Effect::default();
                }
                groups.retain(|group| {
                    let title = self
                        .language
                        .get(Key::ConfirmHung)
                        .replace("{name}", &group.label);
                    self.dialog(&title, "", Some(Key::ConfirmAction), None, true)
                        .0
                });
                if !groups.is_empty() {
                    return Effect {
                        job: Some(Job::simple(groups[0].key, move || {
                            terminate_groups(&snapshot, &groups)
                        })),
                        ..Effect::default()
                    };
                }
            }
        }
        Effect::default()
    }

    fn confirm(&self, title: Key, body: &str, verification: bool) -> (bool, bool) {
        self.dialog(
            self.language.get(title),
            body,
            Some(Key::ConfirmAction),
            verification.then_some(Key::SkipEndConfirmation),
            true,
        )
    }

    fn error(&self, key: Option<ProcessKey>, error: &io::Error, offer_elevation: bool) -> bool {
        let language = self.language;
        let target = error
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<ProcessActionError>());
        let key = target.map(|error| error.key).or(key);
        let cause = target.map_or(error, |error| &error.error);
        if offer_elevation && error.kind() == io::ErrorKind::PermissionDenied {
            if self
                .dialog(
                    language.get(Key::AccessDenied),
                    language.get(Key::AccessDeniedDetail),
                    Some(Key::RestartAsAdmin),
                    None,
                    true,
                )
                .0
            {
                match self.elevate(key) {
                    Ok(()) => return true,
                    Err(error) => {
                        self.error(key, &error, false);
                    }
                }
            }
        } else {
            let inner = cause.get_ref();
            let body = if inner.is_some_and(|inner| inner.is::<actions::OwnProcess>()) {
                language.get(Key::OwnProcess).to_owned()
            } else if inner.is_some_and(|inner| inner.is::<actions::CriticalProcess>()) {
                language.get(Key::ProtectedProcess).to_owned()
            } else {
                error.to_string()
            };
            self.dialog(language.get(Key::ActionFailed), &body, None, None, true);
        }
        false
    }

    /// Tells the user that administrator rights are needed and offers to restart
    /// elevated (the current tab is restored from the saved settings). Returns whether
    /// the elevated copy was started.
    pub(crate) fn offer_elevation(&self) -> bool {
        let language = self.language;
        if !self
            .dialog(
                language.get(Key::AccessDenied),
                language.get(Key::AccessDeniedDetail),
                Some(Key::RestartAsAdmin),
                None,
                true,
            )
            .0
        {
            return false;
        }
        match self.elevate(None) {
            Ok(()) => true,
            Err(error) => {
                self.error(None, &error, false);
                false
            }
        }
    }

    /// Start an elevated copy that waits for this one to exit. The UAC prompt can stay
    /// open for as long as the user likes, so it runs on its own thread; this window
    /// closes only once the elevated copy was started.
    fn elevate(&self, key: Option<ProcessKey>) -> io::Result<()> {
        let path: Vec<_> = std::env::current_exe()?
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect();
        let mut arguments = format!("--restart-from {}", format_key(actions::current_key()?));
        if let Some(key) = key {
            arguments.push_str(&format!(" --select {}", format_key(key)));
        }
        let arguments = wide(&arguments);
        if ELEVATING
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Ok(());
        }
        let owner = self.hwnd as isize;
        let (title, failed) = (
            self.language.get(Key::Title),
            self.language.get(Key::ActionFailed),
        );
        let spawned = thread::Builder::new()
            .name("rtm-elevate".into())
            .spawn(move || {
                let _com = ComGuard::init();
                let result = shell_execute(owner as HWND, w!("runas"), &path, Some(&arguments), 0);
                ELEVATING.store(false, Ordering::Release);
                match result {
                    // SAFETY: WM_CLOSE carries no pointers and only targets our application window.
                    Ok(()) => unsafe {
                        PostMessageW(owner as HWND, WM_CLOSE, 0, 0);
                    },
                    Err(error) if error.raw_os_error() == Some(ERROR_CANCELLED as i32) => {}
                    Err(error) => post_error(owner, title, failed, &error.to_string()),
                }
            });
        if spawned.is_err() {
            ELEVATING.store(false, Ordering::Release);
        }
        spawned.map(|_| ())
    }

    pub(crate) fn dialog(
        &self,
        heading: &str,
        body: &str,
        action: Option<Key>,
        verify: Option<Key>,
        warning: bool,
    ) -> (bool, bool) {
        const ACTION: i32 = 100;
        let title = wide(self.language.get(Key::Title));
        let heading = wide(heading);
        let body = wide(body);
        let button = action.map(|key| wide(self.language.get(key)));
        let verification = verify.map(|key| wide(self.language.get(key)));
        let task_button = TASKDIALOG_BUTTON {
            nButtonID: ACTION,
            pszButtonText: button.as_ref().map_or(null(), |value| value.as_ptr()),
        };
        let config = TASKDIALOGCONFIG {
            cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
            hwndParent: self.hwnd,
            dwFlags: TDF_ALLOW_DIALOG_CANCELLATION
                | TDF_POSITION_RELATIVE_TO_WINDOW
                | TDF_SIZE_TO_CONTENT,
            dwCommonButtons: if action.is_some() {
                TDCBF_CANCEL_BUTTON
            } else {
                TDCBF_OK_BUTTON
            },
            pszWindowTitle: title.as_ptr(),
            pszMainInstruction: heading.as_ptr(),
            pszContent: body.as_ptr(),
            pszVerificationText: verification.as_ref().map_or(null(), |value| value.as_ptr()),
            Anonymous1: TASKDIALOGCONFIG_0 {
                pszMainIcon: if warning {
                    TD_WARNING_ICON
                } else {
                    TD_INFORMATION_ICON
                },
            },
            cButtons: u32::from(action.is_some()),
            pButtons: &task_button,
            nDefaultButton: if action.is_some() { IDCANCEL } else { IDOK },
            ..Default::default()
        };
        let (mut selected, mut checked) = (0, 0);
        // SAFETY: Config and all referenced strings are valid through the modal call.
        let hr = unsafe { TaskDialogIndirect(&config, &mut selected, null_mut(), &mut checked) };
        if hr < 0 {
            // SAFETY: The same terminated strings remain valid for the fallback dialog.
            unsafe {
                MessageBoxW(
                    self.hwnd,
                    heading.as_ptr(),
                    title.as_ptr(),
                    MB_OK | MB_ICONWARNING,
                )
            };
        }
        (hr >= 0 && selected == ACTION, checked != 0)
    }
}

pub fn can_restart(detail: &ProcessDetails) -> bool {
    detail.image_path.is_some()
        && detail
            .command_line
            .as_deref()
            .is_some_and(|line| !line.is_empty())
}

fn name_list(language: Language, names: &[&str]) -> String {
    let mut text = names.iter().take(5).copied().collect::<Vec<_>>().join("\n");
    if names.len() > 5 {
        text.push('\n');
        text.push_str(
            &language
                .get(Key::AndOthers)
                .replace("{count}", &(names.len() - 5).to_string()),
        );
    }
    text
}

fn close_tasks(snapshot: Arc<Snapshot>, targets: Vec<Target>) -> io::Result<Outcome> {
    let mut waiting = Vec::new();
    let mut failure = None;
    for target in targets {
        let result = close_target(&target);
        match result {
            Ok(()) if target.group => waiting.push(target),
            Ok(()) => {}
            Err(error) => {
                failure.get_or_insert_with(|| ProcessActionError::at(target.key, error));
            }
        }
    }
    let deadline = Instant::now() + CLOSE_TIMEOUT;
    let mut groups = Vec::new();
    for group in waiting {
        let mut still_running = false;
        for member in group_members(&snapshot, group.key) {
            match actions::wait_for_exit(member, deadline.saturating_duration_since(Instant::now()))
            {
                Ok(exited) => still_running |= !exited,
                Err(error) => {
                    failure.get_or_insert_with(|| ProcessActionError::at(member, error));
                }
            }
        }
        if still_running {
            groups.push(group);
        }
    }
    if groups.is_empty() {
        failure.map_or(Ok(Outcome::Done), Err)
    } else {
        Ok(Outcome::StillRunning {
            snapshot,
            groups,
            failure,
        })
    }
}

fn close_target(target: &Target) -> io::Result<()> {
    // end_task applies the shared protected-process check before posting anything.
    if !actions::end_task(target.key)? && !target.group {
        actions::terminate(target.key, false)?;
    }
    Ok(())
}

fn group_members(snapshot: &Snapshot, root: ProcessKey) -> impl Iterator<Item = ProcessKey> + '_ {
    snapshot
        .processes
        .iter()
        .filter(move |process| process.app_root == root)
        .map(|process| process.key)
}

fn terminate_groups(snapshot: &Snapshot, groups: &[Target]) -> io::Result<()> {
    let mut result = Ok(());
    for group in groups {
        let mut members = group_members(snapshot, group.key).collect::<Vec<_>>();
        members.sort_unstable_by_key(|key| (key == &group.key, std::cmp::Reverse(key.create_time)));
        for member in members {
            let current = actions::wait_for_exit(member, Duration::ZERO).and_then(|exited| {
                if exited {
                    Ok(())
                } else {
                    actions::terminate(member, false)
                }
            });
            result = result.and(current.map_err(|error| ProcessActionError::at(member, error)));
        }
    }
    result
}

/// Start the restarted process: with this process's rights, or without its elevation
/// when the old process was not elevated.
fn relaunch(launch: &actions::Launch) -> io::Result<u32> {
    if !launch.unelevated {
        return actions::launch_direct(launch);
    }
    let command = &launch.command[..launch.command.len().saturating_sub(1)];
    let command = String::from_utf16_lossy(command);
    let arguments = wide_opt(launch::strip_program(&command));
    launch::launch_unelevated(&launch.image, arguments.as_deref(), Some(&launch.directory))
}

fn check(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn hresult(result: i32) -> io::Result<()> {
    if result >= 0 {
        Ok(())
    } else if (result as u32 >> 16) & 0x1fff == 7 {
        Err(io::Error::from_raw_os_error(result & 0xffff))
    } else {
        Err(io::Error::other(windows_core::Error::from_hresult(
            windows_core::HRESULT(result),
        )))
    }
}

pub(crate) fn shell_execute(
    hwnd: HWND,
    verb: *const u16,
    path: &[u16],
    parameters: Option<&[u16]>,
    flags: u32,
) -> io::Result<()> {
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: flags | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        hwnd,
        lpVerb: verb,
        lpFile: path.as_ptr(),
        lpParameters: parameters.map_or(null(), <[u16]>::as_ptr),
        nShow: SW_SHOWNORMAL,
        ..Default::default()
    };
    // SAFETY: The structure and all its terminated strings live through the shell call.
    check(unsafe { ShellExecuteExW(&mut info) })
}

pub(crate) fn open_location(path: &str) -> io::Result<()> {
    let path = wide(path);
    // SAFETY: The path is terminated and the caller initialized COM on this thread.
    unsafe {
        let item = ILCreateFromPathW(path.as_ptr());
        if item.is_null() {
            Err(io::Error::new(
                io::ErrorKind::NotFound,
                "file location is unavailable",
            ))
        } else {
            let result = hresult(SHOpenFolderAndSelectItems(item, 0, null(), 0));
            ILFree(item);
            result
        }
    }
}

pub(crate) fn copy_text(hwnd: HWND, text: &str) -> io::Result<()> {
    let text = wide(text);
    // SAFETY: The app's HWND is the clipboard owner, and all memory handles belong
    // to this call until SetClipboardData successfully transfers ownership.
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, text.len() * size_of::<u16>());
        if memory.is_null() {
            return Err(io::Error::last_os_error());
        }
        let ptr = GlobalLock(memory).cast::<u16>();
        if ptr.is_null() {
            let error = io::Error::last_os_error();
            GlobalFree(memory);
            return Err(error);
        }
        ptr.copy_from_nonoverlapping(text.as_ptr(), text.len());
        GlobalUnlock(memory);
        let result = check(OpenClipboard(hwnd)).and_then(|()| {
            let result = check(EmptyClipboard()).and_then(|()| {
                if SetClipboardData(u32::from(CF_UNICODETEXT), memory).is_null() {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(())
                }
            });
            CloseClipboard();
            result
        });
        if result.is_err() {
            GlobalFree(memory);
        }
        result
    }
}

pub fn crosshair() {
    set_cursor(IDC_CROSS);
}

pub fn reset_cursor() {
    set_cursor(IDC_ARROW);
}

fn set_cursor(resource: *const u16) {
    // SAFETY: resource is a predefined system cursor and no instance is needed.
    unsafe { SetCursor(LoadCursorW(null_mut(), resource)) };
}

pub fn has_capture(hwnd: HWND) -> bool {
    // SAFETY: GetCapture returns the current thread's capture window or null.
    unsafe { GetCapture() == hwnd }
}

/// The identity of the process owning the window under the cursor, read at the moment
/// of picking so a later PID reuse cannot redirect the selection.
pub fn picked_key() -> Option<ProcessKey> {
    picked_pid().and_then(|pid| actions::key_of_pid(pid).ok())
}

fn picked_pid() -> Option<u32> {
    let mut point = POINT::default();
    // SAFETY: The point is writable. USER32 validates handles if windows disappear.
    unsafe {
        if GetCursorPos(&mut point) == 0 {
            return None;
        }
        let window = WindowFromPoint(point);
        if window.is_null() {
            return None;
        }
        let root = GetAncestor(window, GA_ROOTOWNER);
        let mut pid = 0;
        GetWindowThreadProcessId(if root.is_null() { window } else { root }, &mut pid);
        (pid != 0).then_some(pid)
    }
}

const CPU_FIRST: i32 = 100;
const ALL_CPUS: i32 = 200;
const GRID_COLUMNS: usize = 8;
/// UTF-16 units of the dialog template, whose last unit is always the title's NUL.
const TEMPLATE_UNITS: usize = 160;
const TITLE_START: usize = 11;

struct AffinityDialog {
    language: Language,
    cpus: Vec<usize>,
    mask: usize,
    error: Option<io::Error>,
}

/// Copies `title` into the dialog template's title field, truncating it so that at
/// least one NUL remains after it.
fn write_template_title(template: &mut [u16], title: &str) {
    let (_, field) = template.split_at_mut(TITLE_START);
    let capacity = field.len().saturating_sub(1);
    for (unit, character) in field[..capacity].iter_mut().zip(title.encode_utf16()) {
        *unit = character;
    }
}

fn affinity_dialog(ui: &Ui, current: usize, system: usize) -> io::Result<Option<usize>> {
    #[repr(align(4))]
    struct AlignedTemplate([u16; TEMPLATE_UNITS]);

    let state = RefCell::new(AffinityDialog {
        language: ui.language,
        cpus: (0..usize::BITS as usize)
            .filter(|index| system & (1 << index) != 0)
            .collect(),
        mask: current,
        error: None,
    });
    let rows = state.borrow().cpus.len().div_ceil(GRID_COLUMNS) as u16;
    let style = WS_POPUP | WS_CAPTION | WS_SYSMENU | DS_CENTER as u32 | DS_MODALFRAME as u32;
    let mut template = AlignedTemplate([0; TEMPLATE_UNITS]);
    // DLGTEMPLATE header followed by empty menu and class fields, then the title.
    template.0[..TITLE_START].copy_from_slice(&[
        style as u16,
        (style >> 16) as u16,
        0,
        0,
        0,
        0,
        0,
        296,
        32 + 14 * rows,
        0,
        0,
    ]);
    write_template_title(
        &mut template.0,
        ui.language.get(Key::Affinity).trim_end_matches('…'),
    );
    // SAFETY: The template is DWORD-aligned and contains a terminated standard
    // dialog template. State stays live through the synchronous modal call and is
    // only ever accessed through its RefCell.
    let result = unsafe {
        DialogBoxIndirectParamW(
            GetModuleHandleW(null()),
            template.0.as_ptr().cast(),
            ui.hwnd,
            Some(affinity_proc),
            (&state as *const RefCell<AffinityDialog>) as LPARAM,
        )
    };
    let state = state.into_inner();
    if let Some(error) = state.error {
        return Err(error);
    }
    match result {
        -1 => Err(io::Error::last_os_error()),
        value if value == IDOK as isize => Ok(Some(state.mask)),
        _ => Ok(None),
    }
}

/// Run `f` on the dialog state without keeping the borrow across any window call:
/// callers copy what they need out and release the state before calling Win32.
fn with_affinity_state<T>(hwnd: HWND, f: impl FnOnce(&mut AffinityDialog) -> T) -> Option<T> {
    // SAFETY: The only nonzero user data installed on this dialog is a pointer to the
    // `RefCell<AffinityDialog>` that outlives the modal call. A shared reference to a
    // RefCell is sound even if the dialog procedure is re-entered.
    let cell = unsafe {
        (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<AffinityDialog>).as_ref()?
    };
    let mut state = cell.try_borrow_mut().ok()?;
    Some(f(&mut state))
}

unsafe extern "system" fn affinity_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> isize {
    // SAFETY: Every Win32 call below is made with no RefCell borrow alive, because
    // each can synchronously send messages back into this procedure.
    unsafe {
        if message == WM_INITDIALOG {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, lparam);
            if let Some((language, cpus, mask)) = with_affinity_state(hwnd, |state| {
                (state.language, state.cpus.clone(), state.mask)
            }) && let Err(error) = populate_affinity(hwnd, language, &cpus, mask)
            {
                with_affinity_state(hwnd, |state| state.error = Some(error));
                EndDialog(hwnd, -2);
            }
            return 1;
        }
        if message == WM_CLOSE || message == WM_COMMAND && wparam as u16 == IDCANCEL as u16 {
            EndDialog(hwnd, IDCANCEL as isize);
            return 1;
        }
        if message == WM_COMMAND {
            let Some(cpus) = with_affinity_state(hwnd, |state| state.cpus.clone()) else {
                return 0;
            };
            let id = i32::from(wparam as u16);
            if id == ALL_CPUS {
                for index in 0..cpus.len() {
                    CheckDlgButton(hwnd, CPU_FIRST + index as i32, BST_CHECKED);
                }
            }
            let mask = cpus
                .iter()
                .enumerate()
                .filter(|(index, _)| {
                    IsDlgButtonChecked(hwnd, CPU_FIRST + *index as i32) == BST_CHECKED
                })
                .fold(0, |mask, (_, cpu)| mask | (1 << cpu));
            with_affinity_state(hwnd, |state| state.mask = mask);
            if id == IDOK && mask != 0 {
                EndDialog(hwnd, IDOK as isize);
            } else {
                EnableWindow(GetDlgItem(hwnd, IDOK), i32::from(mask != 0));
            }
            return 1;
        }
        0
    }
}

fn populate_affinity(
    hwnd: HWND,
    language: Language,
    cpus: &[usize],
    selected: usize,
) -> io::Result<()> {
    for (index, &cpu) in cpus.iter().enumerate() {
        let label = language
            .get(Key::ProcessorNumber)
            .replace("{index}", &cpu.to_string());
        let x = 8 + (index % GRID_COLUMNS) as i32 * 35;
        let y = 8 + (index / GRID_COLUMNS) as i32 * 14;
        let id = CPU_FIRST + index as i32;
        affinity_button(
            hwnd,
            &label,
            id,
            BS_AUTOCHECKBOX,
            RECT {
                left: x,
                top: y,
                right: 35,
                bottom: 12,
            },
        )?;
        // SAFETY: The dialog contains the newly created checkbox with this ID.
        unsafe {
            CheckDlgButton(
                hwnd,
                id,
                if selected & (1 << cpu) != 0 {
                    BST_CHECKED
                } else {
                    BST_UNCHECKED
                },
            )
        };
    }
    let top = 12 + cpus.len().div_ceil(GRID_COLUMNS) as i32 * 14;
    for (key, id, left, style) in [
        (Key::AffinityAll, ALL_CPUS, 8, BS_PUSHBUTTON),
        (Key::ConfirmAction, IDOK, 178, BS_DEFPUSHBUTTON),
        (Key::CancelAction, IDCANCEL, 236, BS_PUSHBUTTON),
    ] {
        affinity_button(
            hwnd,
            language.get(key),
            id,
            style,
            RECT {
                left,
                top,
                right: 52,
                bottom: 14,
            },
        )?;
    }
    // SAFETY: IDOK is the default push button created above.
    unsafe { SendMessageW(hwnd, DM_SETDEFID, IDOK as WPARAM, 0) };
    Ok(())
}

fn affinity_button(
    hwnd: HWND,
    label: &str,
    id: i32,
    style: i32,
    mut units: RECT,
) -> io::Result<()> {
    let label = wide(label);
    // SAFETY: The parent is a live modal dialog, the rectangle is writable and
    // the new button uses the standard class and an owned dialog child ID.
    unsafe {
        check(MapDialogRect(hwnd, &mut units))?;
        let child = CreateWindowExW(
            0,
            w!("BUTTON"),
            label.as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | style as u32,
            units.left,
            units.top,
            units.right,
            units.bottom,
            hwnd,
            id as usize as HMENU,
            GetModuleHandleW(null()),
            null(),
        );
        if child.is_null() {
            return Err(io::Error::last_os_error());
        }
        SendMessageW(
            child,
            WM_SETFONT,
            GetStockObject(DEFAULT_GUI_FONT) as WPARAM,
            0,
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_title_always_keeps_a_terminating_nul() {
        let mut template = [0xffff_u16; TEMPLATE_UNITS];
        template[TITLE_START..].fill(0);
        write_template_title(&mut template, &"x".repeat(500));
        assert_eq!(template[TEMPLATE_UNITS - 1], 0);
        assert_eq!(template[TEMPLATE_UNITS - 2], u16::from(b'x'));
        assert_eq!(template[TITLE_START], u16::from(b'x'));

        let mut template = [0_u16; TEMPLATE_UNITS];
        write_template_title(&mut template, "Affinity");
        assert_eq!(template[TITLE_START + 8], 0);
        assert!(template[..TITLE_START].iter().all(|&unit| unit == 0));
    }

    #[test]
    fn handoff_ignores_missing_and_own_identities() {
        wait_for_elevation_handoff(None);
        let own = actions::current_key().unwrap();
        wait_for_elevation_handoff(Some(own));
        // A recycled PID (wrong creation time) is not waited for.
        let started = Instant::now();
        wait_for_elevation_handoff(Some(ProcessKey {
            pid: 4,
            create_time: 1,
        }));
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn confirmation_lists_at_most_five_names() {
        assert_eq!(
            name_list(Language::English, &["a", "b", "c", "d", "e", "f", "g"]),
            "a\nb\nc\nd\ne\nand 2 more"
        );
    }
}
