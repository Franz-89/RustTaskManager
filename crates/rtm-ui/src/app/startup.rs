//! App side of the Startup tab: the listing and toggle workers, the context menu, the
//! "Start with Windows" switch and the startup-impact measurement.
//!
//! Everything that touches the registry, the Task Scheduler, the shell or WTS runs on a
//! worker thread. Workers push a [`Msg`] into a shared queue and post [`STARTUP_RESULT`];
//! the UI thread applies the messages and returns the dialogs to show, which the window
//! procedure runs after it released its borrow of the app.

use super::App;
use crate::{
    actions_ui::{self, Ui},
    commands::{Command, Tab},
    integration::{self, ComGuard, autostart, ifeo::UnsafePathReason},
    menus::Menu,
    startup_impact::{self, Accumulator, Measurement, Plan, Sample},
    strings::{Key, Language},
    table::PaintContext,
    views::startup::{Busy, Listing, Primary, StartupItem, StartupView},
    window,
};
use rtm_core::{
    model::{Icon, ProcessKey, Snapshot},
    startup::{self, StartupError, StartupState},
};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant, SystemTime},
};
use windows_sys::{
    Win32::{
        Foundation::HWND,
        UI::{
            Shell::SEE_MASK_INVOKEIDLIST,
            WindowsAndMessaging::{PostMessageW, WM_APP},
        },
    },
    w,
};

/// Posted by the startup workers; the window procedure calls [`App::on_startup_result`].
pub(crate) const STARTUP_RESULT: u32 = WM_APP + 50;
/// How long a row stays marked "Enabling…" when the worker never answers.
const BUSY_TIMEOUT: Duration = Duration::from_secs(20);
/// Snapshot interval while the impact is measured (the program may be hidden).
const IMPACT_INTERVAL: Duration = Duration::from_secs(2);

type IconCache = Arc<Mutex<HashMap<PathBuf, Option<Arc<Icon>>>>>;

enum Msg {
    Listing(Listing),
    Toggled {
        entry_id: Arc<str>,
        result: Result<(), StartupError>,
        listing: Listing,
    },
    ImpactPlan(Option<Plan>),
    ImpactDone(HashMap<String, Measurement>),
}

/// A dialog the window procedure shows once the app is no longer borrowed.
pub(crate) enum StartupPrompt {
    Elevate {
        hwnd: isize,
        language: Language,
    },
    Error {
        hwnd: isize,
        title: String,
        instruction: String,
        content: String,
    },
    /// Another program's value already uses the Run value name: replace it?
    ConfirmReplaceAutostart {
        hwnd: isize,
        language: Language,
        existing: String,
        exe: std::path::PathBuf,
    },
}

impl StartupPrompt {
    pub(crate) fn show(self) {
        match self {
            Self::Elevate { hwnd, language } => {
                Ui {
                    hwnd: hwnd as HWND,
                    language,
                }
                .offer_elevation();
            }
            Self::Error {
                hwnd,
                title,
                instruction,
                content,
            } => integration::show_error_dialog(hwnd as HWND, &title, &instruction, &content),
            Self::ConfirmReplaceAutostart {
                hwnd,
                language,
                existing,
                exe,
            } => {
                let ui = Ui {
                    hwnd: hwnd as HWND,
                    language,
                };
                let body = language
                    .get(Key::StartWithWindowsReplaceBody)
                    .replace("{command}", &existing);
                let confirmed = ui
                    .dialog(
                        language.get(Key::StartWithWindowsReplace),
                        &body,
                        Some(Key::ConfirmAction),
                        None,
                        true,
                    )
                    .0;
                if confirmed && let Err(code) = autostart::enable(&exe) {
                    integration::show_error_dialog(
                        hwnd as HWND,
                        language.get(Key::Title),
                        language.get(Key::StartWithWindowsFailed),
                        &integration::format_win32_error(code),
                    );
                }
            }
        }
    }
}

pub(super) struct StartupHost {
    pub(super) view: StartupView,
    queue: Arc<Mutex<Vec<Msg>>>,
    icons: IconCache,
    loading: bool,
    busy_since: Option<Instant>,
    impact: Option<Accumulator>,
    prompts: Vec<StartupPrompt>,
}

impl StartupHost {
    pub(super) fn new(language: Language) -> Self {
        Self {
            view: StartupView::new(language, integration::is_elevated()),
            queue: Arc::default(),
            icons: Arc::default(),
            loading: false,
            busy_since: None,
            impact: None,
            prompts: Vec::new(),
        }
    }

    /// The impact measurement is running, so the sampler must keep collecting processes
    /// even while the window is hidden.
    pub(super) fn measuring(&self) -> bool {
        self.impact.is_some()
    }

    pub(super) fn sampling_interval(&self) -> Duration {
        IMPACT_INTERVAL
    }
}

fn post(hwnd: isize) {
    // SAFETY: The message carries no pointers and posting to a closed window fails harmlessly.
    unsafe { PostMessageW(hwnd as HWND, STARTUP_RESULT, 0, 0) };
}

fn push(queue: &Mutex<Vec<Msg>>, hwnd: isize, message: Msg) {
    if let Ok(mut queue) = queue.lock() {
        queue.push(message);
    }
    post(hwnd);
}

/// Lists everything that starts with Windows, with icons and the stored impact.
fn load_listing(language: Language, icons: &IconCache) -> Listing {
    let report = startup::list_startup_report();
    let items = report
        .entries
        .into_iter()
        .map(|entry| {
            let icon = entry
                .image
                .clone()
                .or_else(|| match &entry.source {
                    startup::StartupSource::StartupFolder { file, .. } => Some(file.clone()),
                    _ => None,
                })
                .and_then(|path| cached_icon(icons, path));
            StartupItem::new(entry, icon, language)
        })
        .collect();
    Listing {
        items,
        failures: report.failures,
        impacts: startup_impact::load(),
    }
}

fn cached_icon(icons: &IconCache, path: PathBuf) -> Option<Arc<Icon>> {
    if let Some(found) = icons
        .lock()
        .ok()
        .and_then(|cache| cache.get(&path).cloned())
    {
        return found;
    }
    let icon = rtm_core::details::file_icon(&path.to_string_lossy());
    if let Ok(mut cache) = icons.lock() {
        cache.insert(path, icon.clone());
    }
    icon
}

impl App {
    /// Reads the startup entries again, off the UI thread.
    pub(super) fn refresh_startup(&mut self) {
        if self.startup.loading {
            return;
        }
        self.startup.loading = true;
        let (queue, icons) = (
            Arc::clone(&self.startup.queue),
            Arc::clone(&self.startup.icons),
        );
        let (hwnd, language) = (self.hwnd as isize, self.language);
        let spawned = thread::Builder::new()
            .name("rtm-startup".into())
            .spawn(move || {
                let listing = load_listing(language, &icons);
                push(&queue, hwnd, Msg::Listing(listing));
            });
        if spawned.is_err() {
            self.startup.loading = false;
        }
    }

    /// Enables or disables the selected entry on a worker; the row shows "Enabling…".
    pub(super) fn startup_toggle(&mut self) {
        if self.startup.view.busy().is_some() {
            return;
        }
        let Some(item) = self.startup.view.selected_item() else {
            return;
        };
        let (entry, enabling) = (
            item.entry.clone(),
            matches!(item.entry.state, StartupState::Disabled { .. }),
        );
        if !matches!(
            entry.state,
            StartupState::Enabled | StartupState::Disabled { .. }
        ) {
            return;
        }
        let entry_id = Arc::clone(&entry.id);
        self.startup.view.set_busy(Some(Busy {
            id: Arc::clone(&entry_id),
            enabling,
        }));
        self.startup.busy_since = Some(Instant::now());
        self.request_paint();
        let (queue, icons) = (
            Arc::clone(&self.startup.queue),
            Arc::clone(&self.startup.icons),
        );
        let (hwnd, language) = (self.hwnd as isize, self.language);
        let spawned = thread::Builder::new()
            .name("rtm-startup-toggle".into())
            .spawn(move || {
                let result = startup::set_enabled(&entry, enabling);
                let listing = load_listing(language, &icons);
                push(
                    &queue,
                    hwnd,
                    Msg::Toggled {
                        entry_id,
                        result,
                        listing,
                    },
                );
            });
        if spawned.is_err() {
            self.startup.view.set_busy(None);
            self.startup.busy_since = None;
        }
    }

    /// Applies what the workers reported; returns the dialogs to show.
    pub(crate) fn on_startup_result(&mut self) -> Vec<StartupPrompt> {
        let messages = self
            .startup
            .queue
            .lock()
            .map(|mut queue| std::mem::take(&mut *queue))
            .unwrap_or_default();
        let mut changed = false;
        for message in messages {
            changed = true;
            match message {
                Msg::Listing(listing) => {
                    self.startup.loading = false;
                    self.startup.view.set_listing(listing);
                }
                Msg::Toggled {
                    entry_id,
                    result,
                    listing,
                } => {
                    self.startup.loading = false;
                    if self
                        .startup
                        .view
                        .busy()
                        .is_some_and(|busy| busy.id == entry_id)
                    {
                        self.startup.view.set_busy(None);
                        self.startup.busy_since = None;
                    }
                    self.startup.view.set_listing(listing);
                    match result {
                        Ok(()) => {}
                        Err(StartupError::AccessDenied) => {
                            self.startup.prompts.push(StartupPrompt::Elevate {
                                hwnd: self.hwnd as isize,
                                language: self.language,
                            });
                        }
                        Err(error) => self.startup.prompts.push(self.startup_error(&error)),
                    }
                }
                Msg::ImpactPlan(plan) => {
                    if let Some(plan) = plan {
                        self.startup.impact = Some(Accumulator::new(plan));
                        self.update_sampling();
                    }
                    changed = false;
                }
                Msg::ImpactDone(measurements) => {
                    self.startup.view.set_impacts(measurements);
                }
            }
        }
        if changed {
            self.request_paint();
            self.sync_uia(false);
        }
        std::mem::take(&mut self.startup.prompts)
    }

    fn startup_error(&self, error: &StartupError) -> StartupPrompt {
        StartupPrompt::Error {
            hwnd: self.hwnd as isize,
            title: self.language.get(Key::Title).to_owned(),
            instruction: self.language.get(Key::StartupActionFailed).to_owned(),
            content: error.to_string(),
        }
    }

    /// Clears a "…ing" mark whose worker never answered.
    pub(super) fn expire_startup_busy(&mut self) {
        if self
            .startup
            .busy_since
            .is_some_and(|since| since.elapsed() > BUSY_TIMEOUT)
        {
            self.startup.view.set_busy(None);
            self.startup.busy_since = None;
            self.request_paint();
        }
    }

    /// Shows the filter text of the search box in the Startup tab.
    pub(super) fn apply_startup_filter(&mut self) -> bool {
        let text = self.search.text();
        self.startup.view.set_filter(&text)
    }

    /// Open file location, Properties and Copy command of the selected entry.
    pub(super) fn startup_item_action(&mut self, command: Command) {
        let Some(item) = self.startup.view.selected_item() else {
            return;
        };
        match command {
            Command::StartupCopyCommand => {
                let text = item.entry.command.to_string();
                if let Err(error) = actions_ui::copy_text(self.hwnd, &text) {
                    self.startup.prompts.push(self.startup_io_error(&error));
                    post(self.hwnd as isize);
                }
            }
            Command::OpenFileLocation | Command::FileProperties => {
                let Some(path) = item.file() else {
                    return;
                };
                let path = path.to_string_lossy().into_owned();
                let (hwnd, properties) = (self.hwnd as isize, command == Command::FileProperties);
                let (title, instruction) = (
                    self.language.get(Key::Title).to_owned(),
                    self.language.get(Key::StartupActionFailed).to_owned(),
                );
                // Shell calls can block on a slow share, so they run on their own thread.
                let _ = thread::Builder::new()
                    .name("rtm-startup-shell".into())
                    .spawn(move || {
                        let _com = ComGuard::init();
                        let result = if properties {
                            actions_ui::shell_execute(
                                hwnd as HWND,
                                w!("properties"),
                                &crate::strings::wide(&path),
                                None,
                                SEE_MASK_INVOKEIDLIST,
                            )
                        } else {
                            actions_ui::open_location(&path)
                        };
                        if let Err(error) = result {
                            integration::post_error(hwnd, &title, &instruction, &error.to_string());
                        }
                    });
            }
            _ => {}
        }
    }

    fn startup_io_error(&self, error: &std::io::Error) -> StartupPrompt {
        StartupPrompt::Error {
            hwnd: self.hwnd as isize,
            title: self.language.get(Key::Title).to_owned(),
            instruction: self.language.get(Key::StartupActionFailed).to_owned(),
            content: error.to_string(),
        }
    }

    /// The context menu of the Startup tab (a row, or the keyboard).
    pub(super) fn startup_context_menu(&mut self, screen: windows_sys::Win32::Foundation::POINT) {
        let mouse = (screen.x != -1 || screen.y != -1)
            .then(|| window::screen_to_client(self.hwnd, screen, self.geometry.dpi));
        if mouse.is_some_and(|point| self.startup.view.header_contains(point)) {
            return;
        }
        let Some(point) = self.startup.view.context_target(mouse) else {
            return;
        };
        window::focus(self.hwnd);
        self.request_paint();
        let view = &self.startup.view;
        let state = view.toolbar();
        let enabled = view.toolbar_enabled();
        let menu = Menu::startup_actions(
            view.toolbar_labels(self.language),
            [enabled[0], enabled[1], enabled[2], enabled[3]],
            view.toolbar_commands(),
            state.shield,
            state.primary == Primary::ManageInServices,
        );
        if let Some(menu) = menu {
            self.pending_menu = Some(super::PendingMenu {
                menu,
                point: window::client_to_screen(self.hwnd, point, self.geometry.dpi),
                selection: None,
            });
            window::post_menu(self.hwnd);
        }
    }

    /// The text of the status bar while the Startup tab is shown.
    pub(super) fn startup_status_text(&self, context: &PaintContext<'_>) -> String {
        self.startup
            .view
            .status_text(context.numbers, context.language)
    }

    pub(super) fn startup_selected_service(&self) -> Option<String> {
        self.startup
            .view
            .selected_item()
            .and_then(|item| item.service_name().map(str::to_owned))
    }

    /// Saves the sort and widths after the header was used.
    pub(super) fn flush_startup_settings(&mut self) {
        if let Some(settings) = self.startup.view.take_settings_dirty()
            && let Err(error) = settings.save()
        {
            eprintln!("{error}");
        }
    }

    /// The overflow menu's "Start with Windows" switch.
    pub(super) fn toggle_start_with_windows(&mut self) {
        let hwnd = self.hwnd as isize;
        let language = self.language;
        let fail = |content: String, title: Key| StartupPrompt::Error {
            hwnd,
            title: language.get(Key::Title).to_owned(),
            instruction: language.get(title).to_owned(),
            content,
        };
        let win32 = |code: u32| {
            fail(
                integration::format_win32_error(code),
                Key::StartWithWindowsFailed,
            )
        };
        let checked = |exe: &std::path::Path| {
            autostart::check_exe(exe).map_err(|reason| {
                fail(
                    language.get(unsafe_body(reason)).to_owned(),
                    Key::StartWithWindowsUnsafeTitle,
                )
            })
        };
        let ours = autostart::our_exes();
        let ours: Vec<&std::path::Path> = ours.iter().map(|path| path.as_path()).collect();
        // Ownership first: a value of ours (the running or the installed exe) can always be
        // removed, even with nothing installed; only switching on needs an installed copy.
        let outcome = match autostart::ownership(&ours) {
            Err(code) => Err(win32(code)),
            Ok(state) => {
                match autostart::toggle_plan(state, integration::install::integration_exe()) {
                    autostart::TogglePlan::Disable => autostart::disable(&ours).map_err(win32),
                    autostart::TogglePlan::NeedsInstall => Err(fail(
                        language.get(Key::InstallRequiredBody).to_owned(),
                        Key::StartWithWindowsFailed,
                    )),
                    autostart::TogglePlan::Enable(exe) => {
                        checked(&exe).and_then(|()| autostart::enable(&exe).map_err(win32))
                    }
                    // Another program's value uses the name: ask before replacing it.
                    autostart::TogglePlan::AskReplace { existing, exe } => {
                        checked(&exe).and(Err(StartupPrompt::ConfirmReplaceAutostart {
                            hwnd,
                            language,
                            existing,
                            exe,
                        }))
                    }
                }
            }
        };
        if let Err(prompt) = outcome {
            self.startup.prompts.push(prompt);
            post(hwnd);
        }
    }

    /// Asks a worker whether this start counts as "just after logon" and, if so, for the
    /// plan of the measurement.
    pub(super) fn begin_impact_check(&mut self, tray_start: bool) {
        let test =
            std::env::var_os(startup_impact::TEST_VARIABLE).is_some_and(|value| value == "1");
        if !tray_start && !test {
            return;
        }
        let (queue, hwnd) = (Arc::clone(&self.startup.queue), self.hwnd as isize);
        let _ = thread::Builder::new()
            .name("rtm-impact-plan".into())
            .spawn(move || {
                let logon = rtm_core::sessions::list_sessions()
                    .into_iter()
                    .find(|session| session.is_current)
                    .and_then(|session| session.logon_time);
                let plan = startup_impact::plan(SystemTime::now(), logon, test);
                push(&queue, hwnd, Msg::ImpactPlan(plan));
            });
    }

    /// Feeds one full snapshot to the running measurement and finishes it when the window
    /// is over.
    pub(super) fn observe_impact(&mut self, snapshot: &Snapshot) {
        let Some(accumulator) = &mut self.startup.impact else {
            return;
        };
        if snapshot.processes.is_empty() {
            return;
        }
        let now = startup_impact::filetime_of(SystemTime::now());
        accumulator.observe(
            now,
            snapshot.processes.iter().map(|process| Sample {
                key: process.key,
                cpu: process.cpu_time,
                io_bytes: process
                    .io_total
                    .read_bytes
                    .saturating_add(process.io_total.write_bytes),
            }),
            image_path_text,
        );
        if !accumulator.is_done(now) {
            return;
        }
        let totals = accumulator.totals_by_path();
        self.startup.impact = None;
        self.update_sampling();
        let (queue, hwnd) = (Arc::clone(&self.startup.queue), self.hwnd as isize);
        let _ = thread::Builder::new()
            .name("rtm-impact-save".into())
            .spawn(move || {
                let entries = startup::list_startup_report().entries;
                let measurements = startup_impact::measurements_for(
                    &totals,
                    entries
                        .iter()
                        .map(|entry| (&*entry.id, entry.image.as_deref())),
                    startup_impact::unix_seconds(SystemTime::now()),
                );
                if let Err(error) = startup_impact::save(&measurements) {
                    eprintln!("{error}");
                }
                push(&queue, hwnd, Msg::ImpactDone(measurements));
            });
    }

    /// The status text a tab supplies in place of the process summary (Startup, Services).
    pub(super) fn tab_status_text(&self, context: &PaintContext<'_>) -> Option<String> {
        if self.compact_mode {
            return None;
        }
        match self.tab {
            Tab::Startup => Some(self.startup_status_text(context)),
            Tab::Services => Some(
                self.p4
                    .services
                    .status_text(context.numbers, context.language),
            ),
            _ => None,
        }
    }

    pub(super) fn startup_tab_visible(&self) -> bool {
        !self.compact_mode && self.tab == Tab::Startup
    }
}

fn image_path_text(key: ProcessKey) -> Option<String> {
    rtm_core::actions::image_path_of(key)
        .ok()
        .map(|path| path.to_string_lossy().into_owned())
}

const fn unsafe_body(reason: UnsafePathReason) -> Key {
    match reason {
        UnsafePathReason::TempDirectory => Key::StartWithWindowsUnsafeTempBody,
        UnsafePathReason::DebugBuild => Key::StartWithWindowsUnsafeDebugBody,
        _ => Key::StartWithWindowsUnsafeOtherBody,
    }
}
