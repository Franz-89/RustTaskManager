//! Phase 5 glue (details pane, security column, VirusTotal, export). A child module of
//! `app`, so that it can reach the fields of `App`; the drawing lives in `details_pane`,
//! the pure logic in `details_model`.
//!
//! Everything that touches the OS or the network runs on a worker thread and posts its
//! answer to the mailbox; the window procedure drains it with `App::on_details_result`. Each
//! kind of job runs one at a time, so that moving quickly through the process list does not
//! start a crowd of threads. Per-process answers are cached while the pane is open and freed
//! when it closes.

use super::*;
use crate::{
    details_model::{
        self, GeneralInput, HashView, ModRow, VtView, WorkDirView, general_fields, net_rows,
        vt_summary,
    },
    details_pane::{ModState, NetState, SubTab},
    etw_host::Demand,
    export_ui::{self, ExportFormat},
    requests::Request,
    strings::Key,
    view_model::SecurityMap,
    views::settings::{Feedback, Tone, section_of},
    vt_ui::{self, VtAction},
};
use rtm_core::security::virustotal::report_url;
use rtm_core::{
    export,
    model::ProcessKey,
    modules,
    ports::Connection,
    security::{
        KnownFolders, PathRisk, RiskReason, VtReport, path_risk_in, sha256_file, sha256_hex,
    },
};
use rtm_core::{update, workdir};
use std::result::Result;
use std::{
    collections::HashMap,
    io,
    sync::{Mutex, OnceLock},
    thread,
    time::Instant,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

/// A worker of the details pane has a result.
pub(crate) const RESULT: u32 = WM_APP + 75;
/// The pane keeps this many processes in its cache.
const CACHE: usize = 8;
/// How long the connection list may be stale while the Network tab is open.
const CONNECTIONS_EVERY: Duration = Duration::from_millis(1500);
/// How long a status note stays.
const NOTE_TTL: Duration = Duration::from_secs(20);

/// Whether a VirusTotal key is stored, as last reported by the worker (the menu reads it
/// without touching the disk).
static VT_KEY_SAVED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the user saved a VirusTotal API key (the file exists; it is not decrypted).
pub(crate) fn vt_key_saved() -> bool {
    VT_KEY_SAVED.load(std::sync::atomic::Ordering::Relaxed)
}

fn set_vt_saved(host: &mut VtHost, saved: bool) {
    host.saved = Some(saved);
    VT_KEY_SAVED.store(saved, std::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn vt_key_path() -> Option<PathBuf> {
    std::env::var_os("APPDATA")
        .filter(|dir| !dir.is_empty())
        .map(|dir| PathBuf::from(dir).join("RustTaskManager").join("vt.key"))
}

#[derive(Clone, Debug, Default)]
enum Hash {
    #[default]
    Idle,
    Busy,
    Done([u8; 32], String),
    Failed(String),
}

#[derive(Clone, Debug, Default)]
enum Vt {
    #[default]
    None,
    Busy,
    Done(VtReport),
    Failed(String),
}

#[derive(Clone, Debug, Default)]
enum WorkDir {
    #[default]
    Idle,
    Busy,
    Done(String),
    Unavailable,
}

#[derive(Clone, Debug, Default)]
enum Mods {
    #[default]
    Idle,
    Busy,
    Done(Vec<ModRow>),
    Denied,
    Failed(String),
}

/// The VirusTotal worker (started on first use) and what the UI knows about the key.
#[derive(Default)]
struct VtHost {
    sender: Option<std::sync::mpsc::Sender<crate::vt_worker::Command>>,
    /// Raised whenever the key changes; answers of older revisions are dropped.
    revision: u64,
    /// Whether a key file exists; unknown until the first probe answers.
    saved: Option<bool>,
}

/// What the pane remembers about one process.
#[derive(Default)]
struct Entry {
    hash: Hash,
    vt: Vt,
    /// The lookup was handed to a worker.
    vt_started: bool,
    mods: Mods,
    work_dir: WorkDir,
}

enum Event {
    Risks(Vec<(ProcessKey, Option<RiskReason>)>),
    Hash {
        key: ProcessKey,
        result: Result<[u8; 32], String>,
    },
    Vt {
        key: ProcessKey,
        revision: u64,
        result: Result<VtReport, String>,
    },
    /// The key file was looked for at startup.
    VtPresent(bool),
    VtSaved {
        revision: u64,
        result: io::Result<()>,
    },
    VtRemoved {
        revision: u64,
        result: io::Result<()>,
    },
    Modules {
        key: ProcessKey,
        result: Result<Vec<ModRow>, ModulesError>,
    },
    WorkDir {
        key: ProcessKey,
        result: Option<String>,
    },
    Connections {
        pid: u32,
        result: Result<Vec<Connection>, String>,
    },
    Exported(Result<PathBuf, String>),
    Update {
        manual: bool,
        result: Result<update::Outcome, update::UpdateError>,
    },
}

/// The opt-in update check: the setting, the time of the last check and a known newer release.
#[derive(Default)]
struct UpdateState {
    enabled: bool,
    /// Unix time of the last check (0 = never).
    last_check: u64,
    /// Version already announced with a tray balloon notification (empty = none).
    notified: String,
    busy: bool,
    /// A newer release: the status text, the page that shows it and its version.
    available: Option<(String, String, String)>,
    /// "Check now" was used while an automatic check was running: that check's outcome is
    /// reported too.
    manual_waiting: bool,
    /// An elevated one-click self-update is currently running.
    installing: bool,
    /// A previous one-click self-update failed (not UAC cancelled): alerts open the release page.
    failed: bool,
}

fn should_start_install(state: &UpdateState) -> bool {
    state.available.is_some() && !state.installing
}

fn should_announce(installed: bool, manual: bool, version: &str, notified: &str) -> bool {
    installed && !manual && !version.is_empty() && version != notified
}

fn record_balloon_shown(state: &mut UpdateState, shown: bool, version: String) -> bool {
    if shown {
        state.notified = version;
        true
    } else {
        false
    }
}

fn apply_ui_outcome(state: &mut UpdateState, outcome: crate::integration::self_update::UiOutcome) {
    use crate::integration::self_update::UiOutcome;
    state.installing = false;
    match outcome {
        UiOutcome::Installed => {
            state.available = None;
            state.failed = false;
        }
        UiOutcome::Failed => {
            state.failed = true;
        }
        UiOutcome::NotFailed => {}
    }
}

pub(super) fn update_click_command(running_installed: bool, failed: bool) -> Command {
    if running_installed && !failed {
        Command::InstallUpdate
    } else {
        Command::OpenUpdatePage
    }
}

fn format_update_note(
    language: Language,
    version: &str,
    installed: bool,
    installing: bool,
    failed: bool,
) -> String {
    if installing {
        language.get(Key::UpdateInstalling).to_owned()
    } else if installed && !failed {
        language
            .get(Key::UpdateAvailableInstall)
            .replace("{version}", version)
    } else {
        language
            .get(Key::UpdateAvailable)
            .replace("{version}", version)
    }
}

enum ModulesError {
    Denied,
    Other(String),
}

#[derive(Clone)]
struct Mailbox {
    queue: Arc<Mutex<Vec<Event>>>,
    hwnd: isize,
}

impl Mailbox {
    fn post(&self, event: Event) {
        if let Ok(mut queue) = self.queue.lock() {
            queue.push(event);
        }
        // SAFETY: Only integers are posted; a destroyed window makes the call fail.
        unsafe { PostMessageW(self.hwnd as HWND, RESULT, 0, 0) };
    }

    fn take(&self) -> Vec<Event> {
        self.queue
            .lock()
            .map(|mut queue| std::mem::take(&mut *queue))
            .unwrap_or_default()
    }
}

/// The project page.
const REPOSITORY_URL: &str = "https://github.com/Franz-89/RustTaskManager";

/// Opens a web page in the default browser (on a worker: the shell may be slow to answer).
pub(crate) fn open_url(url: String) {
    let _ = spawn("rtm-open-url", move || {
        let _com = crate::integration::ComGuard::init();
        let target: Vec<u16> = crate::strings::wide(&url);
        // SAFETY: Both strings are terminated; no window owns the browser.
        unsafe {
            windows_sys::Win32::UI::Shell::ShellExecuteW(
                std::ptr::null_mut(),
                windows_sys::w!("open"),
                target.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
            );
        }
    });
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

fn spawn(name: &str, work: impl FnOnce() + Send + 'static) -> bool {
    thread::Builder::new().name(name.into()).spawn(work).is_ok()
}

/// The connections of the process the Network tab shows.
#[derive(Default)]
struct NetFeed {
    pid: u32,
    rows: Option<Result<Vec<Connection>, String>>,
    busy: bool,
    last: Option<Instant>,
}

pub(super) struct State {
    mailbox: Mailbox,
    pub(super) filter_edit: SearchEdit,
    filter_rect: Rect,
    /// Risky locations by process (only risky ones are kept in the map shown by the column).
    risks: HashMap<ProcessKey, Option<RiskReason>>,
    risks_pending: Vec<(ProcessKey, String)>,
    risks_busy: bool,
    entries: Vec<(ProcessKey, Entry)>,
    hash_busy: bool,
    modules_busy: bool,
    work_dir_busy: bool,
    net: NetFeed,
    vt: VtHost,
    note: Option<(String, Instant)>,
    /// What the Settings rows say about the last use of their control.
    feedback: Vec<(SettingId, Feedback)>,
    exporting: bool,
    update: UpdateState,
}

impl State {
    pub fn new(hwnd: HWND, filter_edit: SearchEdit) -> Self {
        let mailbox = Mailbox {
            queue: Arc::default(),
            hwnd: hwnd as isize,
        };
        // Looking for the key file touches the profile folder: not on the UI thread.
        let probe = mailbox.clone();
        spawn("rtm-vt-probe", move || {
            let saved = vt_key_path().is_some_and(|path| path.is_file());
            probe.post(Event::VtPresent(saved));
        });
        Self {
            mailbox,
            filter_edit,
            filter_rect: Rect::default(),
            risks: HashMap::new(),
            risks_pending: Vec::new(),
            risks_busy: false,
            entries: Vec::new(),
            hash_busy: false,
            modules_busy: false,
            work_dir_busy: false,
            net: NetFeed::default(),
            vt: VtHost::default(),
            note: None,
            feedback: Vec::new(),
            exporting: false,
            update: UpdateState::default(),
        }
    }

    pub fn note(&self) -> Option<&str> {
        self.note.as_ref().map(|(text, _)| text.as_str())
    }

    /// The status text for a known newer release (stays until the program ends).
    pub fn update_note(&self) -> Option<&str> {
        self.update
            .available
            .as_ref()
            .map(|(text, _, _)| text.as_str())
    }

    /// The version of a known newer release, for the menu.
    pub fn update_version(&self) -> Option<String> {
        self.update
            .available
            .as_ref()
            .map(|(_, _, version)| version.clone())
    }

    pub fn update_url(&self) -> Option<&str> {
        self.update
            .available
            .as_ref()
            .map(|(_, url, _)| url.as_str())
    }

    /// The feedback of the Settings rows, with the known newer release on "Check now" unless
    /// that row says something else.
    pub fn settings_feedback(&self, language: Language) -> Vec<(SettingId, Feedback)> {
        let mut feedback = self.feedback.clone();
        if self.update.installing {
            feedback.retain(|(id, _)| *id != SettingId::CheckUpdatesNow);
            feedback.push((
                SettingId::CheckUpdatesNow,
                Feedback::new(language.get(Key::UpdateInstalling).to_owned(), Tone::Info),
            ));
        } else if let Some((_, _, version)) = &self.update.available
            && !feedback
                .iter()
                .any(|(id, _)| *id == SettingId::CheckUpdatesNow)
        {
            feedback.push((
                SettingId::CheckUpdatesNow,
                Feedback::new(
                    language.get(Key::UpdateNewer).replace("{version}", version),
                    Tone::Info,
                ),
            ));
        }
        feedback
    }

    pub fn update_busy(&self) -> bool {
        self.update.busy
    }

    pub fn update_known(&self) -> bool {
        self.update.available.is_some()
    }

    pub fn update_installing(&self) -> bool {
        self.update.installing
    }

    pub fn update_failed(&self) -> bool {
        self.update.failed
    }

    /// The page opens again: what the rows said before is stale, except a running check.
    pub fn reset_settings_feedback(&mut self) {
        let busy = self.update.busy;
        self.feedback
            .retain(|(id, _)| busy && *id == SettingId::CheckUpdatesNow);
    }

    pub fn check_updates(&self) -> bool {
        self.update.enabled
    }

    pub fn last_update_check(&self) -> u64 {
        self.update.last_check
    }

    pub fn update_notified(&self) -> &str {
        &self.update.notified
    }

    fn entry(&mut self, key: ProcessKey) -> &mut Entry {
        if let Some(index) = self.entries.iter().position(|(k, _)| *k == key) {
            // Most recently used last.
            let item = self.entries.remove(index);
            self.entries.push(item);
        } else {
            self.entries.push((key, Entry::default()));
            if self.entries.len() > CACHE {
                self.entries.remove(0);
            }
        }
        &mut self.entries.last_mut().expect("an entry was just pushed").1
    }

    fn peek(&self, key: ProcessKey) -> Option<&Entry> {
        self.entries
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, entry)| entry)
    }
}

static FOLDERS: OnceLock<KnownFolders> = OnceLock::new();

/// Classifies locations on a worker (a drive type query can block on a network drive).
fn classify(items: Vec<(ProcessKey, String)>) -> Vec<(ProcessKey, Option<RiskReason>)> {
    let folders = FOLDERS.get_or_init(KnownFolders::current);
    items
        .into_iter()
        .map(|(key, path)| {
            let risk = match path_risk_in(std::path::Path::new(&path), folders) {
                PathRisk::UserWritable(reason) => Some(reason),
                PathRisk::Normal => None,
            };
            (key, risk)
        })
        .collect()
}

/// The commands handled here.
pub(super) fn handles(command: Command) -> bool {
    matches!(
        command,
        Command::ShowDetails
            | Command::CloseDetails
            | Command::DetailsSubTab(_)
            | Command::CheckVirusTotal
            | Command::OpenVirusTotalReport
            | Command::VirusTotalSettings
            | Command::ExportSnapshot
            | Command::ToggleCheckUpdates
            | Command::CheckUpdatesNow
            | Command::OpenUpdatePage
            | Command::InstallUpdate
            | Command::OpenRepository
    )
}

fn hex_of(digest: &[u8; 32]) -> String {
    sha256_hex(digest)
}

impl App {
    /// The pane is on screen.
    fn p5_visible(&self) -> bool {
        self.tab == Tab::Processes
            && !self.compact_mode
            && !self.is_inactive()
            && self.processes.pane.is_open()
    }

    /// The process the pane follows, to be prioritized for the details worker.
    pub(super) fn p5_pane_key(&self) -> Option<ProcessKey> {
        self.processes.pane.target()
    }

    /// Positions the filter edit of the Modules tab.
    pub(super) fn p5_place_filter(&mut self) {
        let visible = self.p5_visible() && self.processes.pane.filter_visible();
        let rect = self.processes.pane.filter_rect();
        self.p5.filter_edit.set_visible(visible);
        if visible && rect != self.p5.filter_rect {
            self.p5.filter_rect = rect;
            self.p5.filter_edit.place(
                Rect::new(rect.left + 1.0, rect.top, rect.right - 1.0, rect.bottom),
                self.geometry.dpi,
            );
        }
    }

    pub fn details_filter_has_focus(&self) -> bool {
        self.p5_visible() && self.p5.filter_edit.has_focus()
    }

    /// Enter on the table: open the details of the focused process.
    pub fn on_processes_tab(&self) -> bool {
        self.tab == Tab::Processes && !self.compact_mode
    }

    /// Esc: leaves the filter field, or closes the pane when the search is already empty.
    /// Returns whether the key was used.
    pub(super) fn p5_escape(&mut self) -> bool {
        if !self.p5_visible() || !self.search.text().is_empty() {
            return false;
        }
        self.p5_execute(Command::CloseDetails);
        true
    }

    /// ETW for the Network tab, and the filter edit: follows the visibility of the pane.
    pub(super) fn p5_update_services(&mut self) {
        let network = self.p5_visible() && self.processes.pane.tab() == SubTab::Network;
        self.etw.set(Demand::DetailsNetwork, network);
        self.p5_place_filter();
    }

    /// Restores the update setting read from the settings file.
    pub(super) fn p5_init_updates(&mut self, enabled: bool, last_check: u64, notified: String) {
        self.p5.update.enabled = enabled;
        self.p5.update.last_check = last_check;
        self.p5.update.notified = notified;
        self.p5_update_tick();
    }

    /// Starts the daily check when the setting is on and a day passed since the last one.
    pub(super) fn p5_update_tick(&mut self) {
        if self.p5.update.enabled
            && !self.p5.update.busy
            && update::is_due(self.p5.update.last_check, unix_now())
        {
            self.p5_start_update_check(false);
        }
    }

    /// Says something on the Settings row `id` (or, with `None`, clears it) and redraws.
    pub(super) fn p5_set_feedback(&mut self, id: SettingId, feedback: Option<Feedback>) {
        self.p5.feedback.retain(|(other, _)| *other != id);
        if let Some(feedback) = feedback {
            self.p5.feedback.push((id, feedback));
        }
        self.refresh_settings();
        self.request_paint();
    }

    /// One request on a worker. `manual` is "Check now": its outcome is always reported, on
    /// its row of the Settings page.
    fn p5_start_update_check(&mut self, manual: bool) {
        if manual {
            let text = self.language.get(Key::UpdateChecking).to_owned();
            self.p5_set_feedback(
                SettingId::CheckUpdatesNow,
                Some(Feedback::new(text, Tone::Info)),
            );
        }
        if self.p5.update.busy {
            self.p5.update.manual_waiting |= manual;
            return;
        }
        self.p5.update.busy = true;
        self.refresh_settings();
        self.p5.update.last_check = unix_now();
        self.schedule_save();
        let mailbox = self.p5.mailbox.clone();
        if !spawn("rtm-update-check", move || {
            let result = update::check(env!("CARGO_PKG_VERSION"));
            mailbox.post(Event::Update { manual, result });
        }) {
            self.p5.update.busy = false;
        }
    }

    fn p5_update_result(
        &mut self,
        manual: bool,
        result: Result<update::Outcome, update::UpdateError>,
    ) {
        self.p5.update.busy = false;
        let manual = manual || std::mem::take(&mut self.p5.update.manual_waiting);
        let feedback = match result {
            Ok(update::Outcome::Newer(release)) => {
                if self
                    .p5
                    .update
                    .available
                    .as_ref()
                    .map(|(_, _, version)| version.as_str())
                    != Some(release.version.as_str())
                {
                    self.p5.update.failed = false;
                }
                let note = format_update_note(
                    self.language,
                    &release.version,
                    self.running_installed,
                    self.p5.update.installing,
                    self.p5.update.failed,
                );
                let announce = should_announce(
                    self.running_installed,
                    manual,
                    &release.version,
                    &self.p5.update.notified,
                );
                let version = release.version.clone();
                self.p5.update.available = Some((note, release.url, release.version));
                if announce && let Some(tray) = &mut self.tray {
                    let title = self
                        .language
                        .get(Key::UpdateBalloonTitle)
                        .replace("{version}", &version);
                    let body = self.language.get(Key::UpdateBalloonBody);
                    if record_balloon_shown(
                        &mut self.p5.update,
                        tray.show_balloon(&title, body),
                        version,
                    ) {
                        self.schedule_save();
                    }
                }
                // The row shows the release by itself (see `settings_feedback`).
                None
            }
            Ok(update::Outcome::UpToDate) => {
                self.p5.update.available = None;
                self.p5.update.failed = false;
                let text = self
                    .language
                    .get(Key::UpdateLatest)
                    .replace("{version}", crate::integration::about::APP_VERSION);
                Some(Feedback::new(text, Tone::Success))
            }
            Err(update::UpdateError::NotAvailable) => Some(Feedback::new(
                self.language.get(Key::UpdateUnavailable).to_owned(),
                Tone::Error,
            )),
            Err(error) => Some(Feedback::new(
                self.language
                    .get(Key::UpdateFailed)
                    .replace("{error}", &error.to_string()),
                Tone::Error,
            )),
        };
        // An automatic check only has something to say about a newer release; a manual one
        // always answers on its row (the "Checking…" line is replaced).
        let feedback = feedback.filter(|_| manual);
        self.p5_set_feedback(SettingId::CheckUpdatesNow, feedback);
    }

    pub(super) fn p5_note_set(&mut self, text: String) {
        self.p5.note = Some((text, Instant::now()));
        self.request_paint();
    }

    fn p5_refresh_update_note(&mut self) {
        let installed = self.running_installed;
        let installing = self.p5.update.installing;
        let failed = self.p5.update.failed;
        if let Some((note, _, version)) = &mut self.p5.update.available {
            *note = format_update_note(self.language, version, installed, installing, failed);
        }
    }

    /// Updates `UpdateState` after the UI self-update worker finishes (installed, cancelled, or failed).
    pub(super) fn p5_finish_update_install(
        &mut self,
        outcome: crate::integration::self_update::UiOutcome,
    ) {
        apply_ui_outcome(&mut self.p5.update, outcome);
        self.p5_refresh_update_note();
        self.request_paint();
        self.sync_uia(false);
    }

    pub(super) fn p5_execute(&mut self, command: Command) {
        match command {
            Command::ShowDetails => {
                if !self.on_processes_tab() {
                    return;
                }
                self.p5_open();
            }
            Command::CloseDetails => self.p5_close(),
            Command::DetailsSubTab(tab) => {
                if self.processes.pane.set_tab(tab) {
                    if tab == SubTab::Network {
                        self.p5.net.last = None;
                    }
                    self.p5_after_change();
                }
            }
            Command::CheckVirusTotal => self.p5_check_virustotal(),
            Command::OpenVirusTotalReport => self.p5_open_report(),
            Command::VirusTotalSettings => self.queue_dialog(PendingDialog::VirusTotal),
            Command::ExportSnapshot => self.queue_dialog(PendingDialog::Export),
            Command::ToggleCheckUpdates => {
                self.p5.update.enabled = !self.p5.update.enabled;
                self.schedule_save();
                if self.p5.update.enabled {
                    self.p5_start_update_check(false);
                }
            }
            Command::CheckUpdatesNow => {
                // Its answer shows on its row: open the page there when asked from elsewhere
                // (the menu).
                if self.tab != Tab::Settings {
                    self.execute(Command::OpenSettings);
                    if self.tab == Tab::Settings
                        && let Some(section) = section_of(SettingId::CheckUpdatesNow)
                    {
                        self.settings_view.open_section(section);
                    }
                }
                self.p5_start_update_check(true);
            }
            Command::OpenUpdatePage => {
                if let Some(url) = self.p5.update_url() {
                    open_url(url.to_owned());
                }
            }
            Command::InstallUpdate => {
                if should_start_install(&self.p5.update)
                    && let Some(version) = self.p5.update_version()
                {
                    self.p5.update.installing = true;
                    self.p5_refresh_update_note();
                    self.request_paint();
                    self.sync_uia(false);
                    crate::integration::self_update::install_update_from_ui(
                        self.hwnd,
                        self.language,
                        version,
                    );
                }
            }
            Command::OpenRepository => open_url(REPOSITORY_URL.to_owned()),
            _ => {}
        }
    }

    fn p5_open(&mut self) {
        if self.processes.pane.is_open() {
            self.p5_follow();
            return;
        }
        self.processes.pane.open();
        if self.theme.motion {
            self.motion.pane = Some(std::time::Instant::now());
            self.animate();
        }
        self.processes.relayout();
        self.update_sampling();
        self.p5_follow();
        self.p5_after_change();
        self.schedule_save();
    }

    fn p5_close(&mut self) {
        if !self.processes.pane.is_open() {
            return;
        }
        self.processes.pane.close();
        self.processes.relayout();
        self.p5.entries.clear();
        self.p5.net = NetFeed::default();
        self.p5.filter_edit.clear();
        self.p5.filter_rect = Rect::default();
        self.update_sampling();
        self.p5_place_filter();
        self.prioritize_visible();
        self.request_paint();
        self.sync_uia(false);
        self.schedule_save();
    }

    /// After the pane, its tab or its target changed: load what is missing and repaint.
    fn p5_after_change(&mut self) {
        self.update_sampling();
        self.p5_refresh();
        self.p5_place_filter();
        self.prioritize_visible();
        self.request_paint();
        self.sync_uia(false);
    }

    /// Makes the pane follow the focused row of the table.
    fn p5_follow(&mut self) {
        if !self.processes.pane.is_open() {
            return;
        }
        let snapshot = self.process_snapshot().cloned();
        let key = self.processes.table.focus_key().filter(|key| {
            snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.process(key.pid))
                .is_some_and(|process| process.key == *key)
        });
        let title = key
            .zip(snapshot.as_ref())
            .and_then(|(key, snapshot)| snapshot.process(key.pid))
            .map(|process| {
                self.language
                    .get(Key::PaneTitle)
                    .replace("{name}", &process.name)
                    .replace("{pid}", &process.key.pid.to_string())
            })
            .unwrap_or_default();
        if self.processes.pane.set_target(key, title) {
            self.p5.net = NetFeed {
                pid: key.map_or(0, |key| key.pid),
                ..NetFeed::default()
            };
            self.p5_push_modules();
            self.prioritize_visible();
            self.p5_refresh();
        }
    }

    /// After every input response: the selection may have moved.
    pub(super) fn p5_after_response(&mut self) {
        if self.processes.pane.is_open() && self.tab == Tab::Processes {
            let before = self.processes.pane.target();
            self.p5_follow();
            if self.processes.pane.target() != before {
                self.request_paint();
            }
            self.p5_place_filter();
        }
    }

    /// Per snapshot: keep the fields, the connections and the security column fresh.
    pub(super) fn p5_on_snapshot(&mut self, snapshot: &Arc<Snapshot>) {
        if self
            .p5
            .note
            .as_ref()
            .is_some_and(|(_, at)| at.elapsed() > NOTE_TTL)
        {
            self.p5.note = None;
        }
        self.p5_update_tick();
        if snapshot.mode != SamplingMode::Full {
            return;
        }
        if self.tab == Tab::Processes && !self.compact_mode && !self.is_inactive() {
            self.p5_feed_security(snapshot);
        }
        if self.processes.pane.is_open() {
            self.p5.entries.retain(|(key, _)| {
                snapshot
                    .process(key.pid)
                    .is_some_and(|process| process.key == *key)
            });
            if self.p5_visible() {
                self.p5_follow();
                self.p5_refresh();
            }
        }
    }

    /// Classifies the locations of the processes that the Security column shows.
    fn p5_feed_security(&mut self, snapshot: &Arc<Snapshot>) {
        if !self.processes.column_visible(Column::Security) {
            return;
        }
        for process in &snapshot.processes {
            let Some(path) = process
                .details
                .as_deref()
                .and_then(|details| details.image_path.as_deref())
            else {
                continue;
            };
            if !self.p5.risks.contains_key(&process.key)
                && !self
                    .p5
                    .risks_pending
                    .iter()
                    .any(|(key, _)| *key == process.key)
            {
                self.p5.risks_pending.push((process.key, path.to_owned()));
            }
        }
        self.p5_pump_risks();
    }

    fn p5_pump_risks(&mut self) {
        if self.p5.risks_busy || self.p5.risks_pending.is_empty() {
            return;
        }
        let batch = std::mem::take(&mut self.p5.risks_pending);
        let mailbox = self.p5.mailbox.clone();
        self.p5.risks_busy = true;
        if !spawn("rtm-risk", move || {
            let result = classify(batch);
            mailbox.post(Event::Risks(result));
        }) {
            self.p5.risks_busy = false;
        }
    }

    /// Publishes the risky locations to the table (the Security column and its sort).
    fn p5_publish_risks(&mut self) {
        let map: SecurityMap = self
            .p5
            .risks
            .iter()
            .filter_map(|(key, risk)| risk.map(|reason| (*key, reason)))
            .collect();
        if *self.processes.state.security == map {
            return;
        }
        let map = Arc::new(map);
        self.processes.state.security = Arc::clone(&map);
        self.processes.table.set_security(map);
        self.processes.rebuild();
    }

    /// Drops the answers of processes that are gone.
    fn p5_prune_risks(&mut self, snapshot: &Snapshot) {
        self.p5.risks.retain(|key, _| {
            snapshot
                .process(key.pid)
                .is_some_and(|process| process.key == *key)
        });
    }

    /// Loads what the visible tab of the pane needs and refreshes its fields.
    fn p5_refresh(&mut self) {
        if !self.p5_visible() {
            return;
        }
        let Some(key) = self.processes.pane.target() else {
            return;
        };
        let Some(snapshot) = self.process_snapshot().cloned() else {
            return;
        };
        let Some(process) = snapshot.process(key.pid).filter(|p| p.key == key) else {
            return;
        };
        let path = process
            .details
            .as_deref()
            .and_then(|details| details.image_path.as_deref())
            .map(str::to_owned);
        if let Some(path) = &path
            && !self.p5.risks.contains_key(&key)
            && !self.p5.risks_pending.iter().any(|(k, _)| *k == key)
        {
            self.p5.risks_pending.push((key, path.clone()));
            self.p5_pump_risks();
        }
        self.p5_pump_hash(key, path.as_deref());
        match self.processes.pane.tab() {
            SubTab::General => self.p5_pump_work_dir(key),
            SubTab::Modules => self.p5_pump_modules(key),
            SubTab::Network => self.p5_refresh_network(key),
        }
        self.p5_publish_fields(&snapshot, key);
    }

    fn p5_pump_hash(&mut self, key: ProcessKey, path: Option<&str>) {
        let wanted = self.processes.pane.tab() == SubTab::General
            || self
                .p5
                .peek(key)
                .is_some_and(|entry| matches!(entry.vt, Vt::Busy));
        if !wanted || self.p5.hash_busy {
            return;
        }
        let entry = self.p5.entry(key);
        if matches!(entry.hash, Hash::Idle) {
            let Some(path) = path else {
                return;
            };
            entry.hash = Hash::Busy;
            let path = PathBuf::from(path);
            let mailbox = self.p5.mailbox.clone();
            self.p5.hash_busy = true;
            if !spawn("rtm-hash", move || {
                let result = sha256_file(&path).map_err(|error| error.to_string());
                mailbox.post(Event::Hash { key, result });
            }) {
                self.p5.hash_busy = false;
                self.p5.entry(key).hash = Hash::Failed("could not start a thread".into());
            }
        }
        self.p5_pump_vt(key);
    }

    fn p5_pump_vt(&mut self, key: ProcessKey) {
        let language = self.language;
        let entry = self.p5.entry(key);
        if !matches!(entry.vt, Vt::Busy) || entry.vt_started {
            return;
        }
        match entry.hash.clone() {
            Hash::Done(digest, _) => {
                entry.vt_started = true;
                let revision = self.p5.vt.revision;
                let sent = self.p5_vt_send(crate::vt_worker::Command::Lookup {
                    key,
                    digest,
                    language,
                    revision,
                });
                if !sent {
                    self.p5.entry(key).vt = Vt::Failed("could not start a thread".into());
                }
            }
            Hash::Failed(error) => {
                entry.vt = Vt::Failed(language.get(Key::VtHashFailed).replace("{error}", &error));
            }
            Hash::Idle | Hash::Busy => {}
        }
    }

    fn p5_pump_work_dir(&mut self, key: ProcessKey) {
        if self.p5.work_dir_busy {
            return;
        }
        let entry = self.p5.entry(key);
        if !matches!(entry.work_dir, WorkDir::Idle) {
            return;
        }
        entry.work_dir = WorkDir::Busy;
        let mailbox = self.p5.mailbox.clone();
        self.p5.work_dir_busy = true;
        if !spawn("rtm-workdir", move || {
            let result = workdir::current_directory(key).ok();
            mailbox.post(Event::WorkDir { key, result });
        }) {
            self.p5.work_dir_busy = false;
            self.p5.entry(key).work_dir = WorkDir::Unavailable;
        }
    }

    fn p5_pump_modules(&mut self, key: ProcessKey) {
        if self.p5.modules_busy {
            return;
        }
        let entry = self.p5.entry(key);
        if !matches!(entry.mods, Mods::Idle) {
            return;
        }
        entry.mods = Mods::Busy;
        let mailbox = self.p5.mailbox.clone();
        self.p5.modules_busy = true;
        if !spawn("rtm-modules", move || {
            let result = match modules::modules(key.pid) {
                Ok(list) => Ok(list.iter().map(ModRow::new).collect()),
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                    Err(ModulesError::Denied)
                }
                Err(error) => Err(ModulesError::Other(error.to_string())),
            };
            mailbox.post(Event::Modules { key, result });
        }) {
            self.p5.modules_busy = false;
            self.p5.entry(key).mods = Mods::Failed("could not start a thread".into());
        }
    }

    /// Gives the pane the modules state of its target.
    fn p5_push_modules(&mut self) {
        let Some(key) = self.processes.pane.target() else {
            return;
        };
        let (state, rows) = match self.p5.peek(key).map(|entry| &entry.mods) {
            None | Some(Mods::Idle | Mods::Busy) => (ModState::Loading, Vec::new()),
            Some(Mods::Done(rows)) => (ModState::Ready, rows.clone()),
            Some(Mods::Denied) => (ModState::Denied, Vec::new()),
            Some(Mods::Failed(error)) => (ModState::Failed(error.clone()), Vec::new()),
        };
        self.processes.pane.set_modules(state, rows);
    }

    fn p5_refresh_network(&mut self, key: ProcessKey) {
        if self.p5.net.pid != key.pid {
            self.p5.net = NetFeed {
                pid: key.pid,
                ..NetFeed::default()
            };
        }
        let due = self
            .p5
            .net
            .last
            .is_none_or(|at| at.elapsed() >= CONNECTIONS_EVERY);
        if due && !self.p5.net.busy {
            self.p5.net.busy = true;
            self.p5.net.last = Some(Instant::now());
            let mailbox = self.p5.mailbox.clone();
            let pid = key.pid;
            if !spawn("rtm-connections", move || {
                let result = rtm_core::etw::connections_by_process()
                    .map(|mut map| map.remove(&pid).unwrap_or_default())
                    .map_err(|error| error.to_string());
                mailbox.post(Event::Connections { pid, result });
            }) {
                self.p5.net.busy = false;
            }
        }
        self.p5_push_network();
    }

    fn p5_push_network(&mut self) {
        let state = match &self.p5.net.rows {
            None => NetState::Loading,
            Some(Err(error)) => NetState::Failed(error.clone()),
            Some(Ok(_)) => NetState::Rows,
        };
        let pid = self.p5.net.pid;
        let traffic = (self.etw.running() && self.etw.kinds().network).then(|| {
            let mut traffic = self.etw.connections_traffic();
            traffic.retain(|entry| entry.pid == pid);
            traffic
        });
        let rows = match &self.p5.net.rows {
            Some(Ok(connections)) => net_rows(connections, traffic.as_deref()),
            _ => Vec::new(),
        };
        self.processes
            .pane
            .set_network(state, rows, !self.etw.available());
    }

    fn p5_publish_fields(&mut self, snapshot: &Arc<Snapshot>, key: ProcessKey) {
        let Some(process) = snapshot.process(key.pid).filter(|p| p.key == key) else {
            return;
        };
        let language = self.language;
        let details = process.details.as_deref();
        let info = details.and_then(|details| details.file_info.as_deref());
        let signature = info.map(|info| &info.signature);
        let (signature_text, _) = crate::view_model::signature_text(process, language);
        let started = details_model::local_datetime(key.create_time);
        let parent = (process.parent_pid != 0).then(|| {
            snapshot
                .process(process.parent_pid)
                .filter(|parent| parent.key.create_time < key.create_time)
                .map_or_else(
                    || format!("PID {}", process.parent_pid),
                    |parent| format!("{} (PID {})", parent.name, parent.key.pid),
                )
        });
        let user = self.processes.state.users.get(&key).cloned();
        let image = details.and_then(|details| details.image_path.as_deref());
        let entry = self.p5.peek(key);
        let hash_text;
        let hash = match entry.map(|entry| &entry.hash) {
            Some(Hash::Done(_, hex)) => {
                hash_text = hex.clone();
                HashView::Done(&hash_text)
            }
            Some(Hash::Failed(error)) => {
                hash_text = error.clone();
                HashView::Failed(&hash_text)
            }
            _ if image.is_none() && details.is_some_and(|details| details.complete) => {
                HashView::Unavailable
            }
            _ => HashView::Computing,
        };
        let work_dir = match entry.map(|entry| &entry.work_dir) {
            Some(WorkDir::Done(path)) => WorkDirView::Done(path),
            Some(WorkDir::Unavailable) => WorkDirView::Unavailable,
            _ => WorkDirView::Reading,
        };
        let vt_text;
        let vt = match entry.map(|entry| &entry.vt) {
            None | Some(Vt::None) => VtView::Idle,
            Some(Vt::Busy) => VtView::Checking,
            Some(Vt::Done(report)) => {
                let (text, warning) = vt_summary(report, language);
                vt_text = text;
                VtView::Report(&vt_text, warning)
            }
            Some(Vt::Failed(text)) => {
                vt_text = text.clone();
                VtView::Failed(&vt_text)
            }
        };
        let input = GeneralInput {
            image,
            complete: details.is_some_and(|details| details.complete),
            command_line: details.and_then(|details| details.command_line.as_deref()),
            work_dir,
            company: info.and_then(|info| info.company.as_deref()),
            version: info.and_then(|info| info.version.as_deref()),
            signature,
            signature_text,
            hash,
            risk: self.p5.risks.get(&key).copied(),
            started,
            parent,
            user: user.as_deref(),
            vt,
        };
        let fields = general_fields(&input, language);
        self.processes.pane.set_fields(fields);
    }

    fn p5_check_virustotal(&mut self) {
        if self.p5.vt.saved == Some(false) {
            // No key yet: ask for it right away.
            self.queue_dialog(PendingDialog::VirusTotal);
            return;
        }
        if !self.on_processes_tab() {
            return;
        }
        let Some(key) = self.processes.table.focus_key() else {
            return;
        };
        self.processes.pane.set_tab(SubTab::General);
        if !self.processes.pane.is_open() {
            self.p5_open();
        } else {
            self.p5_follow();
        }
        let entry = self.p5.entry(key);
        if matches!(entry.vt, Vt::Busy) {
            return;
        }
        entry.vt = Vt::Busy;
        entry.vt_started = false;
        self.p5_after_change();
    }

    fn p5_open_report(&mut self) {
        let Some(key) = self.processes.pane.target() else {
            return;
        };
        let hex = match self.p5.peek(key).map(|entry| &entry.hash) {
            Some(Hash::Done(_, hex)) => hex.clone(),
            _ => return,
        };
        open_url(report_url(&hex));
    }

    /// The VirusTotal dialog (run with no borrow of the application held).
    pub fn vt_dialog_state(&self) -> (Language, Theme, bool) {
        (self.language, self.theme, self.p5.vt.saved.unwrap_or(false))
    }

    /// Sends a command to the VirusTotal worker, starting it on first use.
    fn p5_vt_send(&mut self, command: crate::vt_worker::Command) -> bool {
        use crate::vt_worker::{self, Reply};
        if self.p5.vt.sender.is_none() {
            let mailbox = self.p5.mailbox.clone();
            self.p5.vt.sender = vt_worker::spawn(vt_key_path(), move |reply| {
                mailbox.post(match reply {
                    Reply::Lookup {
                        key,
                        revision,
                        result,
                    } => Event::Vt {
                        key,
                        revision,
                        result,
                    },
                    Reply::Saved { revision, result } => Event::VtSaved { revision, result },
                    Reply::Removed { revision, result } => Event::VtRemoved { revision, result },
                });
            });
        }
        self.p5
            .vt
            .sender
            .as_ref()
            .is_some_and(|sender| sender.send(command).is_ok())
    }

    /// What the user chose in the VirusTotal dialog. The key is saved or removed by the
    /// worker; the answer arrives as an event.
    pub fn on_vt_action(&mut self, action: VtAction) {
        use crate::vt_worker::Command;
        let revision = match action {
            VtAction::None => return,
            VtAction::Save(_) | VtAction::Remove => self.p5_forget_vt(),
        };
        let command = match action {
            VtAction::Save(key) => Command::Save { key, revision },
            _ => Command::Remove { revision },
        };
        if !self.p5_vt_send(command) {
            let text = self
                .language
                .get(Key::VtSaveFailed)
                .replace("{error}", "no worker thread");
            self.p5_vt_failed(text);
        }
    }

    /// A key could not be saved or removed: said on the VirusTotal row of the Settings page
    /// when it is open, otherwise in a dialog so that it is not missed.
    fn p5_vt_failed(&mut self, text: String) {
        if self.tab == Tab::Settings {
            self.p5_set_feedback(
                SettingId::VirusTotal,
                Some(Feedback::new(text, Tone::Error)),
            );
        } else {
            self.p4_request(Request::Failed(Key::VtTitle, text));
        }
    }

    /// A new or removed key invalidates the lookups in flight and the answers that came
    /// with the old one. Returns the new key revision.
    fn p5_forget_vt(&mut self) -> u64 {
        self.p5.vt.revision += 1;
        for (_, entry) in &mut self.p5.entries {
            entry.vt = Vt::None;
            entry.vt_started = false;
        }
        self.request_paint();
        self.p5.vt.revision
    }

    /// Writes the snapshot to the file the user chose.
    pub fn start_export(&mut self, path: PathBuf, format: ExportFormat) {
        let Some(snapshot) = self.process_snapshot().cloned() else {
            let text = self.language.get(Key::ExportNoData).to_owned();
            self.p4_request(Request::Failed(Key::ExportTitle, text));
            return;
        };
        if self.p5.exporting {
            return;
        }
        self.p5.exporting = true;
        let mailbox = self.p5.mailbox.clone();
        if !spawn("rtm-export", move || {
            let text = match format {
                ExportFormat::Json => export::snapshot_to_json(&snapshot, |_| None),
                ExportFormat::Text => export::snapshot_to_text(&snapshot, |_| None),
            };
            let result = std::fs::write(&path, text)
                .map(|()| path)
                .map_err(|error| error.to_string());
            mailbox.post(Event::Exported(result));
        }) {
            self.p5.exporting = false;
        }
    }

    /// Results of the workers.
    pub fn on_details_result(&mut self) {
        // The Modules filter edit posts here too when its text changes.
        let filter = self.p5.filter_edit.text();
        let mut changed = self.processes.pane.set_module_filter(&filter);
        let events = self.p5.mailbox.take();
        changed |= !events.is_empty();
        for event in events {
            self.p5_event(event);
        }
        if changed {
            self.request_paint();
            self.sync_uia(false);
        }
    }

    fn p5_event(&mut self, event: Event) {
        match event {
            Event::Risks(list) => {
                self.p5.risks_busy = false;
                for (key, risk) in list {
                    self.p5.risks.insert(key, risk);
                }
                if let Some(snapshot) = self.process_snapshot().cloned() {
                    self.p5_prune_risks(&snapshot);
                }
                self.p5_publish_risks();
                self.p5_pump_risks();
                self.p5_refresh();
            }
            Event::Hash { key, result } => {
                self.p5.hash_busy = false;
                let entry = self.p5.entry(key);
                entry.hash = match result {
                    Ok(digest) => Hash::Done(digest, hex_of(&digest)),
                    Err(error) => Hash::Failed(error),
                };
                self.p5_pump_vt(key);
                self.p5_refresh();
            }
            Event::Vt {
                key,
                revision,
                result,
            } => {
                if !crate::vt_worker::is_current(revision, self.p5.vt.revision) {
                    return;
                }
                self.p5.entry(key).vt = match result {
                    Ok(report) => Vt::Done(report),
                    Err(error) => Vt::Failed(error),
                };
                self.p5_refresh();
            }
            Event::Modules { key, result } => {
                self.p5.modules_busy = false;
                self.p5.entry(key).mods = match result {
                    Ok(rows) => Mods::Done(rows),
                    Err(ModulesError::Denied) => Mods::Denied,
                    Err(ModulesError::Other(error)) => Mods::Failed(error),
                };
                if self.processes.pane.target() == Some(key) {
                    self.p5_push_modules();
                }
                self.p5_refresh();
            }
            Event::WorkDir { key, result } => {
                self.p5.work_dir_busy = false;
                self.p5.entry(key).work_dir = result.map_or(WorkDir::Unavailable, WorkDir::Done);
                self.p5_refresh();
            }
            Event::Connections { pid, result } => {
                if self.p5.net.pid == pid {
                    self.p5.net.busy = false;
                    self.p5.net.rows = Some(result);
                    self.p5_push_network();
                } else {
                    self.p5.net.busy = false;
                }
            }
            Event::VtPresent(saved) => {
                if self.p5.vt.saved.is_none() {
                    set_vt_saved(&mut self.p5.vt, saved);
                }
            }
            Event::VtSaved { revision, result } => {
                if !crate::vt_worker::is_current(revision, self.p5.vt.revision) {
                    return;
                }
                match result {
                    Ok(()) => {
                        set_vt_saved(&mut self.p5.vt, true);
                        self.p5_set_feedback(SettingId::VirusTotal, None);
                    }
                    Err(error) => {
                        let text = self
                            .language
                            .get(Key::VtSaveFailed)
                            .replace("{error}", &error.to_string());
                        self.p5_vt_failed(text);
                    }
                }
            }
            Event::VtRemoved { revision, result } => {
                if !crate::vt_worker::is_current(revision, self.p5.vt.revision) {
                    return;
                }
                match result {
                    Ok(()) => {
                        set_vt_saved(&mut self.p5.vt, false);
                        self.p5_set_feedback(SettingId::VirusTotal, None);
                    }
                    Err(error) => {
                        let text = self
                            .language
                            .get(Key::VtRemoveFailed)
                            .replace("{error}", &error.to_string());
                        self.p5_vt_failed(text);
                    }
                }
            }
            Event::Update { manual, result } => self.p5_update_result(manual, result),
            Event::Exported(result) => {
                self.p5.exporting = false;
                match result {
                    Ok(path) => {
                        let text = self
                            .language
                            .get(Key::ExportDone)
                            .replace("{path}", &path.display().to_string());
                        self.p5_note_set(text);
                    }
                    Err(error) => {
                        let text = self
                            .language
                            .get(Key::ExportFailed)
                            .replace("{error}", &error);
                        self.p4_request(Request::Failed(Key::ExportTitle, text));
                    }
                }
            }
        }
    }

    /// Runs the dialogs of this phase; called by the message loop with no borrow held.
    pub(crate) fn p5_run_export_dialog(
        hwnd: HWND,
        language: Language,
    ) -> Option<(PathBuf, ExportFormat)> {
        export_ui::pick_save(hwnd, language)
    }

    pub(crate) fn p5_run_vt_dialog(hwnd: HWND, state: (Language, Theme, bool)) -> VtAction {
        vt_ui::show(hwnd, state.0, state.1, state.2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::details_model::vt_error_text;
    use rtm_core::security::{VtClient, VtError, VtStats, virustotal::Transport};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Canned {
        status: u16,
        body: &'static str,
        calls: Arc<AtomicUsize>,
    }

    impl Transport for Canned {
        fn get(&self, host: &str, path: &str, api_key: &str) -> io::Result<(u16, Vec<u8>)> {
            assert_eq!(host, "www.virustotal.com");
            assert!(path.starts_with("/api/v3/files/"));
            assert_eq!(api_key, "test-key");
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok((self.status, self.body.as_bytes().to_vec()))
        }
    }

    fn client(status: u16, body: &'static str) -> (VtClient, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let client = VtClient::with_transport(
            "test-key",
            Box::new(Canned {
                status,
                body,
                calls: Arc::clone(&calls),
            }),
        );
        (client, calls)
    }

    const KNOWN: &str = r#"{"data":{"attributes":{"last_analysis_stats":
        {"malicious":10,"suspicious":2,"harmless":0,"undetected":60}}}}"#;

    #[test]
    fn a_known_hash_reads_as_a_sentence_and_is_cached() {
        let (mut client, calls) = client(200, KNOWN);
        let digest = [7_u8; 32];
        let report = client.lookup(&digest).expect("fake answer");
        assert_eq!(
            vt_summary(&report, Language::English),
            ("12/72 engines flag this file".to_owned(), true)
        );
        client.lookup(&digest).expect("cached");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(matches!(
            report,
            VtReport::Known {
                stats: VtStats { malicious: 10, .. },
                ..
            }
        ));
    }

    #[test]
    fn an_unknown_hash_and_the_failures_have_their_own_words() {
        let digest = [1_u8; 32];
        let (mut unknown, _) = client(404, "{}");
        let report = unknown.lookup(&digest).expect("404 is an answer");
        assert_eq!(
            vt_summary(&report, Language::English).0,
            "Unknown to VirusTotal"
        );
        let (mut denied, _) = client(401, "{}");
        let error = denied.lookup(&digest).expect_err("401");
        assert!(matches!(error, VtError::Unauthorized));
        assert!(vt_error_text(&error, Language::English).contains("rejected"));
        let (mut quota, _) = client(429, "{}");
        assert!(
            vt_error_text(&quota.lookup(&digest).expect_err("429"), Language::English)
                .contains("quota")
        );
    }

    #[test]
    fn the_rate_limit_message_names_the_wait() {
        let (mut limited, _) = client(404, "{}");
        for byte in 0..4 {
            limited.lookup(&[byte; 32]).expect("within the limit");
        }
        let error = limited
            .lookup(&[9; 32])
            .expect_err("fifth request in a minute");
        let text = vt_error_text(&error, Language::English);
        assert!(text.starts_with("VirusTotal allows few checks per minute: try again in "));
    }

    #[test]
    fn the_cache_keeps_the_most_recent_processes() {
        let mailbox = Mailbox {
            queue: Arc::default(),
            hwnd: 0,
        };
        let mut entries: Vec<(ProcessKey, Entry)> = Vec::new();
        let _ = &mailbox;
        for pid in 0..(CACHE as u32 + 3) {
            let key = ProcessKey {
                pid,
                create_time: 1,
            };
            if entries.len() >= CACHE {
                entries.remove(0);
            }
            entries.push((key, Entry::default()));
        }
        assert_eq!(entries.len(), CACHE);
        assert_eq!(entries[0].0.pid, 3);
    }

    #[test]
    fn handled_commands_are_only_the_phase_5_ones() {
        assert!(handles(Command::ShowDetails));
        assert!(handles(Command::ExportSnapshot));
        assert!(handles(Command::DetailsSubTab(SubTab::Modules)));
        assert!(!handles(Command::EndTask));
        assert!(!handles(Command::SwitchTab(Tab::Processes)));
    }

    #[test]
    fn hashes_are_shown_in_lower_case_hex() {
        assert_eq!(hex_of(&[0xab; 32]), "ab".repeat(32));
    }

    #[test]
    fn install_update_marks_installing_once() {
        let mut state = UpdateState::default();
        assert!(!should_start_install(&state));

        state.available = Some((
            "note".to_owned(),
            "https://github.com/Franz-89/RustTaskManager/releases/tag/v0.4.0".to_owned(),
            "0.4.0".to_owned(),
        ));
        assert!(should_start_install(&state));

        state.installing = true;
        assert!(!should_start_install(&state));

        state.installing = false;
        assert!(should_start_install(&state));
    }

    #[test]
    fn update_note_reflects_install_state() {
        assert_eq!(
            format_update_note(Language::English, "0.4.0", false, false, false),
            Language::English
                .get(Key::UpdateAvailable)
                .replace("{version}", "0.4.0")
        );
        assert_eq!(
            format_update_note(Language::English, "0.4.0", true, false, false),
            Language::English
                .get(Key::UpdateAvailableInstall)
                .replace("{version}", "0.4.0")
        );
        assert_eq!(
            format_update_note(Language::English, "0.4.0", true, true, false),
            Language::English.get(Key::UpdateInstalling)
        );
        assert_eq!(
            format_update_note(Language::English, "0.4.0", true, false, true),
            Language::English
                .get(Key::UpdateAvailable)
                .replace("{version}", "0.4.0")
        );
    }

    #[test]
    fn announces_each_version_once() {
        assert!(should_announce(true, false, "0.4.0", ""));
        assert!(!should_announce(true, false, "0.4.0", "0.4.0"));
        assert!(should_announce(true, false, "0.5.0", "0.4.0"));
        assert!(!should_announce(false, false, "0.4.0", ""));
        assert!(!should_announce(false, false, "0.5.0", "0.4.0"));
        assert!(!should_announce(true, false, "", ""));
        assert!(!should_announce(true, true, "0.4.0", ""));
    }

    #[test]
    fn update_click_command_falls_back_to_release_page_after_failure() {
        assert_eq!(update_click_command(true, false), Command::InstallUpdate);
        assert_eq!(update_click_command(true, true), Command::OpenUpdatePage);
        assert_eq!(update_click_command(false, false), Command::OpenUpdatePage);
        assert_eq!(update_click_command(false, true), Command::OpenUpdatePage);
    }

    #[test]
    fn failed_balloon_does_not_mark_version_notified() {
        let mut state = UpdateState::default();
        assert!(!record_balloon_shown(&mut state, false, "0.4.0".to_owned()));
        assert!(state.notified.is_empty());

        assert!(record_balloon_shown(&mut state, true, "0.4.0".to_owned()));
        assert_eq!(state.notified, "0.4.0");
    }

    #[test]
    fn apply_ui_outcome_clears_known_update_only_when_installed() {
        use crate::integration::self_update::UiOutcome;

        let mut state = UpdateState {
            installing: true,
            failed: true,
            available: Some((
                "note".to_owned(),
                "https://github.com/Franz-89/RustTaskManager/releases/tag/v0.4.0".to_owned(),
                "0.4.0".to_owned(),
            )),
            ..UpdateState::default()
        };

        apply_ui_outcome(&mut state, UiOutcome::NotFailed);
        assert!(!state.installing);
        assert!(state.failed);
        assert!(state.available.is_some());

        state.installing = true;
        state.failed = false;
        apply_ui_outcome(&mut state, UiOutcome::Failed);
        assert!(!state.installing);
        assert!(state.failed);
        assert!(state.available.is_some());

        state.installing = true;
        apply_ui_outcome(&mut state, UiOutcome::Installed);
        assert!(!state.installing);
        assert!(!state.failed);
        assert!(state.available.is_none());
    }
}
