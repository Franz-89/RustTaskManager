//! The Settings page: shown as the hidden `Tab::Settings`, outside the tab capsule.
//!
//! A navigation column (a row of capsules when narrow) and a scrolling list of cards, one per
//! section, each holding setting rows with a toggle, a segmented choice or a button.

use super::View;
use crate::{
    commands::{Command, Navigation, Refresh},
    gfx::{Graphics, TextStyle, wrap_widths},
    integration::{
        ifeo::IfeoStatus,
        install::{self, InstallAction, InstallChoice, InstallStatus, settings_action},
    },
    metrics::{Dpi, Point, Rect},
    strings::{Key, Language},
    table::{Modifiers, MouseEvent, PaintContext, Response},
    theme::{Color, Theme, ThemePreference},
    uia::{UiaSegment, UiaSettingKind, UiaSettingNav, UiaSettingRow, UiaSettings, clip_rect},
};
use rtm_core::model::{ProcessKey, Snapshot};
use std::{sync::Arc, time::Instant};
use windows_core::Result;

const EDGE: f32 = 12.0;
const BACK_WIDTH: f32 = 112.0;
const BACK_HEIGHT: f32 = 32.0;
const TITLE_GAP: f32 = 16.0;

const NAV_WIDTH: f32 = 200.0;
const NAV_ITEM_HEIGHT: f32 = 36.0;
const NAV_ITEM_GAP: f32 = 4.0;
const NAV_GAP: f32 = 12.0;
/// Below this width the navigation becomes a row on top of the cards.
const COLLAPSE_BELOW: f32 = 640.0;
const CONTENT_MAX: f32 = 760.0;
const ROW_MIN_HEIGHT: f32 = 56.0;
const ROW_PAD: f32 = 12.0;
const TEXT_LINE: f32 = 18.0;
/// Average width of a body text character, to guess how many lines a description wraps to.
const CHAR_WIDTH: f32 = 7.0;
/// Space `Graphics::setting_row` keeps for the control, its gap and its padding.
const SETTING_ROW_RESERVED: f32 = 240.0;
/// Gap and padding kept between the text and a control, besides the control itself.
const CONTROL_MARGIN: f32 = 24.0;
/// Width `Graphics::setting_row` gives the control on the right of a row.
const CONTROL_AREA: f32 = 200.0;
const CARD_TITLE_HEIGHT: f32 = 36.0;
const CARD_PAD: f32 = 8.0;
const CARD_GAP: f32 = 16.0;
const SEGMENT_WIDTH: f32 = 64.0;
const SEGMENT_HEIGHT: f32 = 32.0;
/// A button whose label was not measured yet.
const BUTTON_WIDTH: f32 = 136.0;
const BUTTON_MIN_WIDTH: f32 = 96.0;
const BUTTON_PAD: f32 = 16.0;
const BUTTON_HEIGHT: f32 = 32.0;
const STATUS_HEIGHT: f32 = 24.0;
/// Below this width of the text column a row puts its control under the text.
const MIN_TEXT_COLUMN: f32 = 280.0;
const STACK_GAP: f32 = 8.0;
const WHEEL_DELTA: f32 = 120.0;
const SCROLL_STEP: f32 = 40.0;
const TOGGLE_MS: f32 = 120.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Section {
    #[default]
    General,
    Appearance,
    Windows,
    Monitoring,
    Privacy,
    About,
}

impl Section {
    pub const ALL: [Self; 6] = [
        Self::General,
        Self::Appearance,
        Self::Windows,
        Self::Monitoring,
        Self::Privacy,
        Self::About,
    ];

    fn title(self) -> Key {
        match self {
            Self::General => Key::SettingsSectionGeneral,
            Self::Appearance => Key::SettingsSectionAppearance,
            Self::Windows => Key::SettingsSectionWindows,
            Self::Monitoring => Key::SettingsSectionMonitoring,
            Self::Privacy => Key::SettingsSectionPrivacy,
            Self::About => Key::SettingsSectionAbout,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SettingId {
    Refresh,
    ConfirmEndTask,
    AlwaysOnTop,
    CompactMode,
    MinimizeToTray,
    CpuPerCore,
    Theme,
    ThemeActive,
    /// The install status card: "Installed in …" or "Not installed", with Install, Update or
    /// Uninstall.
    Install,
    ReplaceTaskManager,
    StartWithWindows,
    RecordInBackground,
    ManageRules,
    CheckUpdates,
    CheckUpdatesNow,
    UpdateNotes,
    VirusTotalStatus,
    VirusTotal,
    AboutLicense,
    AboutRepo,
    AboutApp,
    // The controls of the install card shown above the other tabs (not rows of this page): they
    // share the UI Automation nodes of the rows.
    OfferReplaceTm,
    OfferAutostart,
    OfferStartMenu,
    OfferInstall,
    OfferDismiss,
}

impl SettingId {
    /// Whether this is a control of the install card rather than a row of the page.
    pub const fn is_offer(self) -> bool {
        matches!(
            self,
            Self::OfferReplaceTm
                | Self::OfferAutostart
                | Self::OfferStartMenu
                | Self::OfferInstall
                | Self::OfferDismiss
        )
    }
}

/// The rows, grouped by section, in the order they are shown: section, id, title, description.
const ROWS: &[(Section, SettingId, Key, Key)] = &[
    (
        Section::General,
        SettingId::Refresh,
        Key::SettingRefreshTitle,
        Key::SettingRefreshDesc,
    ),
    (
        Section::General,
        SettingId::ConfirmEndTask,
        Key::SettingConfirmEndTitle,
        Key::SettingConfirmEndDesc,
    ),
    (
        Section::General,
        SettingId::AlwaysOnTop,
        Key::AlwaysOnTop,
        Key::SettingAlwaysOnTopDesc,
    ),
    (
        Section::General,
        SettingId::CompactMode,
        Key::CompactMode,
        Key::SettingCompactDesc,
    ),
    (
        Section::General,
        SettingId::MinimizeToTray,
        Key::MinimizeToTray,
        Key::SettingMinimizeToTrayDesc,
    ),
    (
        Section::General,
        SettingId::CpuPerCore,
        Key::SettingCpuPerCoreTitle,
        Key::SettingCpuPerCoreDesc,
    ),
    (
        Section::Appearance,
        SettingId::Theme,
        Key::SettingThemeTitle,
        Key::SettingThemeDesc,
    ),
    (
        Section::Appearance,
        SettingId::ThemeActive,
        Key::SettingThemeActiveTitle,
        Key::SettingThemeActiveDesc,
    ),
    (
        Section::Windows,
        SettingId::Install,
        Key::SettingInstallNotInstalled,
        Key::SettingInstallDesc,
    ),
    (
        Section::Windows,
        SettingId::ReplaceTaskManager,
        Key::ReplaceTaskManager,
        Key::SettingReplaceDesc,
    ),
    (
        Section::Windows,
        SettingId::StartWithWindows,
        Key::StartWithWindows,
        Key::SettingStartWithWindowsDesc,
    ),
    (
        Section::Monitoring,
        SettingId::RecordInBackground,
        Key::RecordInBackground,
        Key::SettingRecordDesc,
    ),
    (
        Section::Monitoring,
        SettingId::ManageRules,
        Key::SettingRulesTitle,
        Key::SettingRulesDesc,
    ),
    (
        Section::Privacy,
        SettingId::CheckUpdates,
        Key::UpdateCheckMenu,
        Key::SettingUpdatesDesc,
    ),
    (
        Section::Privacy,
        SettingId::CheckUpdatesNow,
        Key::SettingUpdatesNowTitle,
        Key::SettingUpdatesNowDesc,
    ),
    (
        Section::Privacy,
        SettingId::UpdateNotes,
        Key::SettingUpdateNotesTitle,
        Key::SettingUpdateNotesDesc,
    ),
    (
        Section::Privacy,
        SettingId::VirusTotalStatus,
        Key::SettingVtStatusTitle,
        Key::SettingVtStatusDesc,
    ),
    (
        Section::Privacy,
        SettingId::VirusTotal,
        Key::SettingVtTitle,
        Key::SettingVtDesc,
    ),
    (
        Section::About,
        SettingId::AboutLicense,
        Key::SettingLicenseTitle,
        Key::SettingLicenseDesc,
    ),
    (
        Section::About,
        SettingId::AboutRepo,
        Key::SettingRepoTitle,
        Key::SettingRepoDesc,
    ),
    (
        Section::About,
        SettingId::AboutApp,
        Key::SettingAboutTitle,
        Key::SettingAboutDesc,
    ),
];

const REFRESH_SEGMENTS: &[Key] = &[
    Key::SettingRefreshHalf,
    Key::SettingRefreshOne,
    Key::SettingRefreshTwo,
    Key::SettingRefreshFive,
    Key::Pause,
];
const THEME_SEGMENTS: &[Key] = &[
    Key::SettingThemeSystem,
    Key::SettingThemeLight,
    Key::SettingThemeDark,
];
const THEMES: [ThemePreference; 3] = [
    ThemePreference::System,
    ThemePreference::Light,
    ThemePreference::Dark,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Toggle(bool),
    /// The labels and the index of the chosen one.
    Segments(&'static [Key], usize),
    Button(Key),
    Status,
}

/// How an integration with Windows stands. `Unavailable` means it is off and nothing is
/// installed to point it at: it only blocks switching on, never off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum IntegrationState {
    #[default]
    Unavailable,
    Off,
    On,
    /// Set up, but pointing at a file that is gone. `repairable` when there is a copy to point
    /// it at again; it can always be turned off.
    Broken {
        repairable: bool,
    },
}

impl IntegrationState {
    const fn is_broken(self) -> bool {
        matches!(self, Self::Broken { .. })
    }
}

/// The state of a switch that is `on` or not, when `available` says whether there is a copy
/// to register.
pub fn integration_state(available: bool, on: bool) -> IntegrationState {
    if on {
        IntegrationState::On
    } else if available {
        IntegrationState::Off
    } else {
        IntegrationState::Unavailable
    }
}

/// The state of "Replace Task Manager" for the live IFEO `status`. Another program's value, or
/// one that cannot be read, shows as off: switching it on goes through the confirmation that
/// replaces it.
pub fn replace_tm_state(available: bool, status: &IfeoStatus) -> IntegrationState {
    match status {
        IfeoStatus::Broken(_) => IntegrationState::Broken {
            repairable: available,
        },
        status => integration_state(available, *status == IfeoStatus::EnabledByUs),
    }
}

/// How a line of feedback on a row reads: it picks the colour of the text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Info,
    Success,
    Error,
}

/// The outcome of using a row's control, shown in place of the row's description.
#[derive(Clone, Debug, PartialEq)]
pub struct Feedback {
    pub text: String,
    pub tone: Tone,
}

impl Feedback {
    pub fn new(text: String, tone: Tone) -> Self {
        Self { text, tone }
    }

    /// The colour of the text in `theme`: the warning colour, the accent, or the normal text.
    fn color(&self, theme: &Theme) -> Color {
        match self.tone {
            Tone::Error => theme.warning,
            Tone::Success => theme.accent_text,
            Tone::Info => theme.text,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SettingsState {
    pub refresh: Refresh,
    pub confirm_end_task: bool,
    pub always_on_top: bool,
    pub compact_mode: bool,
    pub minimize_to_tray: bool,
    pub cpu_per_core: bool,
    pub theme: ThemePreference,
    /// The dark flag of the theme in use (`Theme::current()`), including overrides and high contrast.
    pub effective_dark: bool,
    pub replace_tm: IntegrationState,
    pub start_with_windows: IntegrationState,
    pub record_in_background: bool,
    pub check_updates: bool,
    pub vt_key_saved: bool,
    pub install: InstallStatus,
    /// An update check is running.
    pub update_busy: bool,
    /// An elevated one-click update install is running.
    pub update_installing: bool,
    /// A newer release is known: "Check now" becomes "Download…" or "Install version …".
    pub update_available: bool,
    /// Running from the installed copy in Program Files (offers one-click install).
    pub update_in_place: bool,
    /// A previous one-click update install failed: fall back to opening the release page.
    pub update_failed: bool,
    /// The version of a known newer release, if any.
    pub update_version: Option<String>,
    /// What the rows tell about their last use, in place of their description.
    pub feedback: Vec<(SettingId, Feedback)>,
}

impl SettingsState {
    fn feedback_for(&self, id: SettingId) -> Option<&Feedback> {
        self.feedback
            .iter()
            .find(|(other, _)| *other == id)
            .map(|(_, feedback)| feedback)
    }
}

/// The section whose card holds the row `id`.
pub fn section_of(id: SettingId) -> Option<Section> {
    ROWS.iter().find(|row| row.1 == id).map(|row| row.0)
}

/// The button of the install row, for `status`.
fn install_button(status: &InstallStatus) -> Key {
    match settings_action(status, crate::integration::about::APP_VERSION) {
        InstallAction::Install => Key::InstallButton,
        InstallAction::Update => Key::UpdateButton,
        InstallAction::Uninstall => Key::UninstallButton,
    }
}

/// The title of the install row: where the copy is installed, or that it is not.
pub fn install_title(status: &InstallStatus, language: Language) -> String {
    match status {
        InstallStatus::NotInstalled => language.get(Key::SettingInstallNotInstalled).to_owned(),
        InstallStatus::Installed { .. } => language.get(Key::SettingInstallInstalled).replace(
            "{path}",
            &install::install_dir()
                .map(|dir| dir.display().to_string())
                .unwrap_or_default(),
        ),
    }
}

/// The title of the row `id` (only the install row's depends on the state).
fn row_title(id: SettingId, state: &SettingsState, language: Language) -> String {
    if id == SettingId::Install {
        install_title(&state.install, language)
    } else if id == SettingId::ReplaceTaskManager && state.replace_tm.is_broken() {
        language.get(Key::SettingReplaceBroken).to_owned()
    } else {
        language.get(row_keys(id).0).to_owned()
    }
}

/// The accessible name of the row `id`: its title, plus the warning that is shown on the first
/// line of the description when the replacement is broken.
fn row_name(id: SettingId, state: &SettingsState, language: Language) -> String {
    let title = row_title(id, state, language);
    if shows_warning(id, state) {
        format!("{title} - {}", language.get(Key::SettingReplaceBroken))
    } else {
        title
    }
}

/// Whether the description of `id` starts with the broken-replacement warning (the install row,
/// whose title is already as long as the window allows).
fn shows_warning(id: SettingId, state: &SettingsState) -> bool {
    id == SettingId::Install && state.replace_tm.is_broken()
}

/// The description of the row `id`, for `state`.
fn row_description(id: SettingId, state: &SettingsState, language: Language) -> String {
    if let Some(feedback) = state.feedback_for(id) {
        return feedback.text.clone();
    }
    let (_, key) = row_keys(id);
    let text = language.get(key);
    if shows_warning(id, state) {
        format!("{} {text}", language.get(Key::SettingReplaceBroken))
    } else {
        text.to_owned()
    }
}

/// What the row `id` shows on its right, for `state`.
fn control_for(id: SettingId, state: &SettingsState) -> Control {
    match id {
        SettingId::Install => Control::Button(install_button(&state.install)),
        SettingId::Refresh => Control::Segments(
            REFRESH_SEGMENTS,
            Refresh::ALL
                .iter()
                .position(|&refresh| refresh == state.refresh)
                .unwrap_or(1),
        ),
        SettingId::ConfirmEndTask => Control::Toggle(state.confirm_end_task),
        SettingId::AlwaysOnTop => Control::Toggle(state.always_on_top),
        SettingId::CompactMode => Control::Toggle(state.compact_mode),
        SettingId::MinimizeToTray => Control::Toggle(state.minimize_to_tray),
        SettingId::CpuPerCore => Control::Toggle(state.cpu_per_core),
        SettingId::Theme => Control::Segments(
            THEME_SEGMENTS,
            THEMES
                .iter()
                .position(|&theme| theme == state.theme)
                .unwrap_or(0),
        ),
        SettingId::ReplaceTaskManager => match state.replace_tm {
            IntegrationState::Broken { repairable: true } => Control::Button(Key::RepairButton),
            // Nothing to repair it with: it can still be turned off.
            IntegrationState::Broken { repairable: false } => {
                Control::Button(Key::RestoreTaskManagerButton)
            }
            replace_tm => Control::Toggle(replace_tm == IntegrationState::On),
        },
        SettingId::StartWithWindows => {
            Control::Toggle(state.start_with_windows == IntegrationState::On)
        }
        SettingId::RecordInBackground => Control::Toggle(state.record_in_background),
        SettingId::ManageRules => Control::Button(Key::SettingRulesButton),
        SettingId::CheckUpdates => Control::Toggle(state.check_updates),
        SettingId::CheckUpdatesNow => Control::Button(if state.update_available {
            if state.update_in_place && !state.update_failed {
                Key::UpdateInstallButton
            } else {
                Key::UpdateDownload
            }
        } else {
            Key::UpdateCheckNow
        }),
        SettingId::UpdateNotes => Control::Button(Key::UpdateNotesButton),
        SettingId::VirusTotal => Control::Button(if state.vt_key_saved {
            Key::SettingVtEdit
        } else {
            Key::SettingVtAdd
        }),
        SettingId::AboutApp => Control::Button(Key::About),
        SettingId::AboutRepo => Control::Button(Key::SettingRepoButton),
        SettingId::ThemeActive
        | SettingId::VirusTotalStatus
        | SettingId::AboutLicense
        | SettingId::OfferReplaceTm
        | SettingId::OfferAutostart
        | SettingId::OfferStartMenu
        | SettingId::OfferInstall
        | SettingId::OfferDismiss => Control::Status,
    }
}

/// The label a `Control::Button` shows, filling any `{version}` placeholder from `state`.
fn button_label(key: Key, state: &SettingsState, language: Language) -> String {
    let text = language.get(key);
    if key == Key::UpdateInstallButton {
        let version = state.update_version.as_deref().unwrap_or_default();
        text.replace("{version}", version)
    } else {
        text.to_owned()
    }
}

/// The text a `Control::Status` row shows (empty for a row that only informs through its
/// description).
fn status_text(id: SettingId, state: &SettingsState, language: Language) -> String {
    match id {
        SettingId::ThemeActive => {
            let dark = state.effective_dark;
            language
                .get(if dark {
                    Key::SettingThemeDark
                } else {
                    Key::SettingThemeLight
                })
                .to_owned()
        }
        SettingId::VirusTotalStatus => language
            .get(if state.vt_key_saved {
                Key::SettingVtKeySaved
            } else {
                Key::SettingVtKeyNone
            })
            .to_owned(),
        SettingId::AboutLicense => crate::integration::about::APP_LICENSE.to_owned(),
        _ => String::new(),
    }
}

fn is_enabled(id: SettingId, state: &SettingsState) -> bool {
    match id {
        SettingId::ReplaceTaskManager => state.replace_tm != IntegrationState::Unavailable,
        SettingId::StartWithWindows => state.start_with_windows != IntegrationState::Unavailable,
        // A check in flight cannot be repeated; an install in flight disables the row.
        SettingId::CheckUpdatesNow => {
            !state.update_installing && (!state.update_busy || state.update_available)
        }
        SettingId::UpdateNotes => state.update_available,
        _ => true,
    }
}

/// The command for using the control of `id` in `state` (`segment` is the chosen segment, if
/// any).
fn activation(id: SettingId, segment: Option<usize>, state: &SettingsState) -> Option<Command> {
    Some(match id {
        SettingId::Install => {
            match settings_action(&state.install, crate::integration::about::APP_VERSION) {
                InstallAction::Install => Command::Install(InstallChoice::default()),
                InstallAction::Update => Command::Install(InstallChoice::UPDATE),
                InstallAction::Uninstall => Command::Uninstall,
            }
        }
        SettingId::Refresh => match Refresh::ALL.get(segment?)? {
            Refresh::Paused => Command::Pause,
            &refresh => Command::SetRefreshInterval(refresh),
        },
        SettingId::Theme => Command::SetTheme(*THEMES.get(segment?)?),
        SettingId::ConfirmEndTask => Command::ToggleEndTaskConfirmation,
        SettingId::AlwaysOnTop => Command::ToggleAlwaysOnTop,
        SettingId::CompactMode => Command::ToggleCompactMode,
        SettingId::MinimizeToTray => Command::ToggleMinimizeToTray,
        SettingId::CpuPerCore => Command::ToggleCpuPercentPerCore,
        SettingId::ReplaceTaskManager
            if state.replace_tm == (IntegrationState::Broken { repairable: true }) =>
        {
            Command::RepairIntegration
        }
        SettingId::ReplaceTaskManager => Command::ToggleReplaceTaskManager,
        SettingId::StartWithWindows => Command::ToggleStartWithWindows,
        SettingId::RecordInBackground => Command::ToggleRecordInBackground,
        SettingId::ManageRules => Command::ShowRules,
        SettingId::CheckUpdates => Command::ToggleCheckUpdates,
        SettingId::CheckUpdatesNow
            if state.update_available && state.update_in_place && !state.update_failed =>
        {
            Command::InstallUpdate
        }
        SettingId::CheckUpdatesNow if state.update_available => Command::OpenUpdatePage,
        SettingId::CheckUpdatesNow => Command::CheckUpdatesNow,
        SettingId::UpdateNotes => Command::OpenUpdatePage,
        SettingId::VirusTotal => Command::VirusTotalSettings,
        SettingId::AboutApp => Command::About,
        SettingId::AboutRepo => Command::OpenRepository,
        SettingId::ThemeActive
        | SettingId::VirusTotalStatus
        | SettingId::AboutLicense
        | SettingId::OfferReplaceTm
        | SettingId::OfferAutostart
        | SettingId::OfferStartMenu
        | SettingId::OfferInstall
        | SettingId::OfferDismiss => return None,
    })
}

fn row_keys(id: SettingId) -> (Key, Key) {
    ROWS.iter()
        .find(|row| row.1 == id)
        .map_or((Key::Title, Key::Title), |row| (row.2, row.3))
}

/// Size in DIPs of the control of `id`.
fn control_size(id: SettingId, text: &TextMetrics, state: &SettingsState) -> (f32, f32) {
    match control_for(id, state) {
        Control::Toggle(_) => (crate::gfx::TOGGLE_WIDTH, crate::gfx::TOGGLE_HEIGHT),
        Control::Segments(keys, _) => (SEGMENT_WIDTH * keys.len() as f32, SEGMENT_HEIGHT),
        Control::Button(key) => (
            text.button(id, key).map_or(BUTTON_WIDTH, |label| {
                (label + 2.0 * BUTTON_PAD).max(BUTTON_MIN_WIDTH)
            }),
            BUTTON_HEIGHT,
        ),
        Control::Status => (CONTROL_AREA, STATUS_HEIGHT),
    }
}

/// Measured widths of one row's texts.
#[derive(Clone, Debug, Default)]
pub struct RowText {
    pub title: f32,
    /// The width of every word of the description.
    pub words: Vec<f32>,
    /// The width of each label the row's button can show.
    pub buttons: Vec<(Key, f32)>,
    /// The width of every word of the description when it starts with the warning.
    pub warning_words: Vec<f32>,
}

/// What `SettingsView::measure` learnt about the texts, so that the layout wraps exactly like
/// the painting does. Empty until measured: the layout then estimates.
#[derive(Clone, Debug, Default)]
pub struct TextMetrics {
    pub space: f32,
    pub rows: Vec<(SettingId, RowText)>,
}

impl TextMetrics {
    fn button(&self, id: SettingId, key: Key) -> Option<f32> {
        self.row(id)?
            .buttons
            .iter()
            .find(|(other, _)| *other == key)
            .map(|&(_, width)| width)
    }

    fn row(&self, id: SettingId) -> Option<&RowText> {
        self.rows
            .iter()
            .find(|(other, _)| *other == id)
            .map(|(_, row)| row)
    }
}

fn segment_rects(track: Rect, count: usize) -> Vec<Rect> {
    let width = track.width() / count.max(1) as f32;
    (0..count)
        .map(|i| {
            Rect::new(
                track.left + width * i as f32,
                track.top,
                track.left + width * (i + 1) as f32,
                track.bottom,
            )
        })
        .collect()
}

#[derive(Clone, Debug)]
pub struct RowLayout {
    pub id: SettingId,
    pub rect: Rect,
    /// The rectangle the title and description are laid out in (narrower than `rect` when the
    /// control is wider than the area `setting_row` keeps for it).
    pub text: Rect,
    pub control: Rect,
    /// The control sits under the text, because the text column would be too narrow.
    pub stacked: bool,
}

#[derive(Clone, Debug)]
pub struct CardLayout {
    pub section: Section,
    pub rect: Rect,
    pub title: Rect,
    pub rows: Vec<RowLayout>,
}

#[derive(Clone, Debug, Default)]
pub struct PageLayout {
    pub nav_collapsed: bool,
    pub nav: Vec<(Section, Rect)>,
    pub viewport: Rect,
    pub cards: Vec<CardLayout>,
    pub content_height: f32,
    pub max_scroll: f32,
    /// The scroll actually used (clamped to `0..=max_scroll`).
    pub scroll: f32,
    /// Where each card starts inside the content, before scrolling.
    card_offsets: Vec<f32>,
}

/// How many lines the description of `id` wraps to in `width`: counted from the measured
/// words, or guessed from the length of the text before the first measure.
fn description_lines(
    id: SettingId,
    width: f32,
    text: &TextMetrics,
    state: &SettingsState,
) -> usize {
    // The feedback is not measured (it changes while the page is open): its lines are guessed,
    // and the row keeps the room of its description so that it does not jump.
    let guessed = state.feedback_for(id).map_or(0, |feedback| {
        let per_line = (width / CHAR_WIDTH).floor().max(8.0) as usize;
        feedback.text.chars().count().div_ceil(per_line)
    });
    description_lines_of_text(id, width, text, state).max(guessed)
}

/// The lines of the description itself (not of the feedback shown in its place).
fn description_lines_of_text(
    id: SettingId,
    width: f32,
    text: &TextMetrics,
    state: &SettingsState,
) -> usize {
    let warned = shows_warning(id, state);
    if let Some(row) = text.row(id) {
        let words = if warned && !row.warning_words.is_empty() {
            &row.warning_words
        } else {
            &row.words
        };
        return wrap_widths(words, text.space, width).len();
    }
    let chars = Language::ALL
        .iter()
        .map(|&language| {
            let base = language.get(row_keys(id).1).chars().count();
            if warned {
                base + language.get(Key::SettingReplaceBroken).chars().count() + 1
            } else {
                base
            }
        })
        .max()
        .unwrap_or(0);
    let per_line = (width / CHAR_WIDTH).floor().max(8.0) as usize;
    chars.div_ceil(per_line)
}

/// Where everything goes in `bounds`, scrolled by `scroll` DIPs (clamped to the content).
pub fn layout_page(
    bounds: Rect,
    _dpi: Dpi,
    scroll: f32,
    texts: &TextMetrics,
    state: &SettingsState,
) -> PageLayout {
    let header = bounds.top + EDGE + BACK_HEIGHT + EDGE;
    let body = Rect::new(
        bounds.left + EDGE,
        header,
        bounds.right - EDGE,
        bounds.bottom - EDGE,
    );
    let collapsed = bounds.width() < COLLAPSE_BELOW;
    let (nav, viewport) = if collapsed {
        let width = body.width() / Section::ALL.len() as f32;
        let nav = Section::ALL
            .iter()
            .enumerate()
            .map(|(i, &section)| {
                let left = body.left + width * i as f32;
                (
                    section,
                    Rect::new(left, body.top, left + width, body.top + NAV_ITEM_HEIGHT),
                )
            })
            .collect();
        let viewport = Rect::new(
            body.left,
            body.top + NAV_ITEM_HEIGHT + NAV_GAP,
            body.right,
            body.bottom,
        );
        (nav, viewport)
    } else {
        let nav = Section::ALL
            .iter()
            .enumerate()
            .map(|(i, &section)| {
                let top = body.top + (NAV_ITEM_HEIGHT + NAV_ITEM_GAP) * i as f32;
                (
                    section,
                    Rect::new(body.left, top, body.left + NAV_WIDTH, top + NAV_ITEM_HEIGHT),
                )
            })
            .collect();
        let viewport = Rect::new(
            body.left + NAV_WIDTH + NAV_GAP,
            body.top,
            body.right,
            body.bottom,
        );
        (nav, viewport)
    };
    let card_width = viewport.width().min(CONTENT_MAX);
    let mut offsets = Vec::new();
    let mut cards = Vec::new();
    let mut y = 0.0;
    for section in Section::ALL {
        let mut rows = Vec::new();
        let mut row_top = y + CARD_TITLE_HEIGHT;
        for &(_, id, _, _) in ROWS.iter().filter(|row| row.0 == section) {
            let (control_width, control_height) = control_size(id, texts, state);
            // The text column: what is left of the row after the padding and the control.
            let column = card_width - ROW_PAD - control_width - CONTROL_MARGIN;
            let title_width = texts.row(id).map_or(0.0, |row| row.title);
            let stacked = column < MIN_TEXT_COLUMN || title_width > column;
            let text_width = if stacked {
                card_width - 2.0 * ROW_PAD
            } else {
                column
            }
            .max(0.0);
            let lines = description_lines(id, text_width, texts, state);
            let text_height = 2.0 * ROW_PAD + TEXT_LINE * (1 + lines) as f32;
            let left = viewport.left;
            let height = if stacked {
                text_height + control_height + STACK_GAP
            } else {
                ROW_MIN_HEIGHT.max(text_height)
            };
            let rect = Rect::new(left, row_top, left + card_width, row_top + height);
            // `setting_row` keeps `SETTING_ROW_RESERVED` on the right of the rectangle it is given:
            // widen that rectangle so that the text gets exactly `text_width`.
            let text_right = rect.left + ROW_PAD + text_width + SETTING_ROW_RESERVED - ROW_PAD;
            let (text, control_left, control_top) = if stacked {
                (
                    Rect::new(rect.left, rect.top, text_right, rect.top + text_height),
                    rect.left + ROW_PAD,
                    rect.top + text_height,
                )
            } else {
                (
                    Rect::new(rect.left, rect.top, text_right, rect.bottom),
                    rect.right - ROW_PAD - control_width,
                    rect.top + (height - control_height) / 2.0,
                )
            };
            rows.push(RowLayout {
                id,
                rect,
                text,
                control: Rect::new(
                    control_left,
                    control_top,
                    control_left + control_width,
                    control_top + control_height,
                ),
                stacked,
            });
            row_top += height;
        }
        let bottom = row_top + CARD_PAD;
        offsets.push(y);
        cards.push(CardLayout {
            section,
            rect: Rect::new(viewport.left, y, viewport.left + card_width, bottom),
            title: Rect::new(
                viewport.left + ROW_PAD,
                y,
                viewport.left + card_width - ROW_PAD,
                y + CARD_TITLE_HEIGHT,
            ),
            rows,
        });
        y = bottom + CARD_GAP;
    }
    let content_height = (y - CARD_GAP).max(0.0);
    let max_scroll = (content_height - viewport.height()).max(0.0);
    let scroll = scroll.clamp(0.0, max_scroll);
    // Cards and rows were built at content coordinates: move them under the viewport.
    let shift = viewport.top - scroll;
    let down = |rect: Rect| Rect::new(rect.left, rect.top + shift, rect.right, rect.bottom + shift);
    for card in &mut cards {
        card.rect = down(card.rect);
        card.title = down(card.title);
        for row in &mut card.rows {
            row.rect = down(row.rect);
            row.text = down(row.text);
            row.control = down(row.control);
        }
    }
    PageLayout {
        nav_collapsed: collapsed,
        nav,
        viewport,
        cards,
        content_height,
        max_scroll,
        scroll,
        card_offsets: offsets,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stop {
    Nav(Section),
    Control(SettingId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hit {
    Back,
    Nav(Section),
    Control(SettingId),
    Segment(SettingId, usize),
}

#[derive(Default)]
pub struct SettingsView {
    bounds: Rect,
    dpi: u32,
    back: Rect,
    state: SettingsState,
    loaded: bool,
    page: PageLayout,
    texts: TextMetrics,
    scroll: f32,
    selected: Section,
    hover: Option<Hit>,
    focus: Option<SettingId>,
    nav_focus: Option<Section>,
    measured_version: Option<String>,
    /// Toggles that changed lately, with the moment they did.
    animations: Vec<(SettingId, Instant)>,
}

impl SettingsView {
    fn title_rect(&self) -> Rect {
        Rect::new(
            self.back.right + TITLE_GAP,
            self.back.top,
            self.bounds.right - EDGE,
            self.back.bottom,
        )
    }

    pub fn set_state(&mut self, state: SettingsState) {
        if self.loaded {
            for &(_, id, _, _) in ROWS {
                if let (Control::Toggle(old), Control::Toggle(new)) =
                    (control_for(id, &self.state), control_for(id, &state))
                    && old != new
                {
                    self.animations.retain(|(other, _)| *other != id);
                    self.animations.push((id, Instant::now()));
                }
            }
        }
        self.state = state;
        self.loaded = true;
        if self.focus.is_some_and(|id| !is_enabled(id, &self.state)) {
            self.focus = None;
        }
        // The layout depends on the state (button widths, the warning line).
        self.relayout();
    }

    /// Measures the texts of the rows (as `Chrome::measure` does for the tabs), so the layout
    /// wraps the descriptions exactly like the painting. Call it again when the language or the
    /// DPI changes.
    pub fn measure(&mut self, gfx: &mut Graphics, language: Language) -> Result<()> {
        let mut metrics = TextMetrics::default();
        // Every state a row can show, so that the widest title and button are measured.
        let installed = |version: &str| SettingsState {
            install: InstallStatus::Installed {
                version: Some(version.to_owned()),
            },
            ..SettingsState::default()
        };
        let states = [
            SettingsState::default(),
            SettingsState {
                vt_key_saved: true,
                ..SettingsState::default()
            },
            installed("0.0.0"),
            installed(crate::integration::about::APP_VERSION),
            // A broken replacement: the warning, and the repair / restore buttons.
            SettingsState {
                replace_tm: IntegrationState::Broken { repairable: true },
                ..installed(crate::integration::about::APP_VERSION)
            },
            SettingsState {
                replace_tm: IntegrationState::Broken { repairable: false },
                ..SettingsState::default()
            },
            // A known newer release: the "Download…" button (portable copy).
            SettingsState {
                update_available: true,
                ..SettingsState::default()
            },
            // A known newer release on an installed copy: the "Install version …" button.
            SettingsState {
                update_available: true,
                update_in_place: true,
                update_version: Some(
                    self.state
                        .update_version
                        .as_deref()
                        .unwrap_or("00.00.00")
                        .to_owned(),
                ),
                ..SettingsState::default()
            },
        ];
        for &(_, id, _, description) in ROWS {
            let (words, space) = gfx.word_widths(language.get(description))?;
            metrics.space = space;
            let mut buttons: Vec<(Key, f32)> = Vec::new();
            let mut title = 0.0_f32;
            let mut warning_words = Vec::new();
            for state in &states {
                if let Control::Button(key) = control_for(id, state)
                    && !buttons.iter().any(|(other, _)| *other == key)
                {
                    let label = button_label(key, state, language);
                    buttons.push((key, gfx.measure(&label, TextStyle::Body)?));
                }
                title = title.max(gfx.measure(&row_title(id, state, language), TextStyle::Body)?);
                if shows_warning(id, state) {
                    warning_words = gfx.word_widths(&row_description(id, state, language))?.0;
                }
            }
            metrics.rows.push((
                id,
                RowText {
                    title,
                    words,
                    buttons,
                    warning_words,
                },
            ));
        }
        self.texts = metrics;
        self.measured_version = self.state.update_version.clone();
        self.relayout();
        Ok(())
    }

    /// Whether `update_version` changed since the last [`Self::measure`], so the install button
    /// width and layout need re-measuring.
    pub fn needs_measure(&self) -> bool {
        !self.texts.rows.is_empty() && self.measured_version != self.state.update_version
    }

    /// Called when the page opens: the next `set_state` is a fresh start, not a change.
    pub fn reopen(&mut self) {
        self.loaded = false;
        self.animations.clear();
    }

    /// Whether a toggle is still sliding.
    pub fn animating(&self) -> bool {
        !self.animations.is_empty()
    }

    /// Ends finished toggle animations (all of them when `enabled` is false). Returns whether
    /// one is still running.
    pub fn animate(&mut self, enabled: bool) -> bool {
        if enabled {
            self.animations
                .retain(|(_, start)| start.elapsed().as_secs_f32() * 1000.0 < TOGGLE_MS);
        } else {
            self.animations.clear();
        }
        self.animating()
    }

    fn progress(&self, id: SettingId, on: bool, motion: bool) -> f32 {
        let target = if on { 1.0 } else { 0.0 };
        let running = self.animations.iter().find(|(other, _)| *other == id);
        let Some((_, start)) = running.filter(|_| motion) else {
            return target;
        };
        let t = (start.elapsed().as_secs_f32() * 1000.0 / TOGGLE_MS).min(1.0);
        let eased = 1.0 - (1.0 - t).powi(3);
        if on { eased } else { 1.0 - eased }
    }

    /// The page for UI Automation: the Back button, the sections and every row's control, the
    /// rows clipped to the part of the page that is visible.
    pub(crate) fn uia(&self, language: Language) -> UiaSettings {
        let viewport = self.page.viewport;
        let nav = self
            .page
            .nav
            .iter()
            .map(|&(section, rect)| UiaSettingNav {
                section,
                name: language.get(section.title()).to_owned(),
                rect,
                selected: self.selected == section,
                focused: self.nav_focus == Some(section),
            })
            .collect();
        let rows = self
            .page
            .cards
            .iter()
            .flat_map(|card| &card.rows)
            .map(|row| {
                let (_, description) = row_keys(row.id);
                let mut name = row_name(row.id, &self.state, language);
                let kind = match control_for(row.id, &self.state) {
                    Control::Toggle(on) => UiaSettingKind::Toggle(on),
                    Control::Button(_) => UiaSettingKind::Button,
                    Control::Segments(keys, chosen) => UiaSettingKind::Choice(
                        segment_rects(row.control, keys.len())
                            .into_iter()
                            .zip(keys)
                            .enumerate()
                            .map(|(index, (rect, &key))| UiaSegment {
                                name: language.get(key).to_owned(),
                                rect: clip_rect(rect, viewport),
                                selected: index == chosen,
                            })
                            .collect(),
                    ),
                    Control::Status => {
                        let text = status_text(row.id, &self.state, language);
                        if !text.is_empty() {
                            name = format!("{name}: {text}");
                        }
                        UiaSettingKind::Status
                    }
                };
                UiaSettingRow {
                    id: row.id,
                    name,
                    help: self.state.feedback_for(row.id).map_or_else(
                        || language.get(description).to_owned(),
                        |feedback| feedback.text.clone(),
                    ),
                    kind,
                    rect: clip_rect(row.control, viewport),
                    enabled: is_enabled(row.id, &self.state),
                    focused: self.focus == Some(row.id),
                }
            })
            .collect();
        UiaSettings {
            back: self.back,
            nav,
            rows,
        }
    }

    /// The command that using the control of `id` runs (`segment` is the chosen segment of a
    /// choice row). `None` for a row that only informs, or while its control is unavailable.
    pub(crate) fn command_for(&self, id: SettingId, segment: Option<usize>) -> Option<Command> {
        is_enabled(id, &self.state)
            .then(|| activation(id, segment, &self.state))
            .flatten()
    }

    /// Takes the keyboard focus off the page (it moved to the install card).
    pub(crate) fn clear_focus(&mut self) {
        self.focus = None;
        self.nav_focus = None;
    }

    /// Moves the keyboard focus to the control `id` (UI Automation `SetFocus`), as Tab would.
    /// `false` when the control is not a stop (it only informs, or it is unavailable).
    pub(crate) fn focus_control(&mut self, id: SettingId) -> bool {
        if !self.focusable().contains(&id) {
            return false;
        }
        self.set_stop(Stop::Control(id));
        true
    }

    /// Scrolls to the card of `section`, as clicking it in the navigation does.
    pub(crate) fn open_section(&mut self, section: Section) {
        self.nav_focus = Some(section);
        self.focus = None;
        self.go_to_section(section);
    }

    fn row(&self, id: SettingId) -> Option<&RowLayout> {
        self.page
            .cards
            .iter()
            .flat_map(|card| &card.rows)
            .find(|row| row.id == id)
    }

    /// The controls Tab visits after the navigation, in order.
    fn focusable(&self) -> Vec<SettingId> {
        ROWS.iter()
            .map(|row| row.1)
            .filter(|&id| {
                is_enabled(id, &self.state)
                    && !matches!(control_for(id, &self.state), Control::Status)
            })
            .collect()
    }

    /// Every Tab stop: the navigation items, then the controls.
    fn stops(&self) -> Vec<Stop> {
        Section::ALL
            .iter()
            .map(|&section| Stop::Nav(section))
            .chain(self.focusable().into_iter().map(Stop::Control))
            .collect()
    }

    fn current_stop(&self) -> Option<Stop> {
        self.nav_focus
            .map(Stop::Nav)
            .or(self.focus.map(Stop::Control))
    }

    fn set_stop(&mut self, stop: Stop) {
        match stop {
            Stop::Nav(section) => {
                self.nav_focus = Some(section);
                self.focus = None;
                self.go_to_section(section);
            }
            Stop::Control(id) => {
                self.focus = Some(id);
                self.nav_focus = None;
                self.ensure_visible(id);
            }
        }
    }

    fn go_to_section(&mut self, section: Section) {
        let index = Section::ALL.iter().position(|&s| s == section).unwrap_or(0);
        self.scroll = self.page.card_offsets.get(index).copied().unwrap_or(0.0);
        self.relayout();
        self.selected = section;
    }

    /// Moves the keyboard focus to the next (or previous) stop, wrapping around.
    pub fn focus_step(&mut self, backward: bool) -> Response {
        let order = self.stops();
        if order.is_empty() {
            return Response::default();
        }
        let position = self
            .current_stop()
            .and_then(|stop| order.iter().position(|&other| other == stop));
        let next = match (position, backward) {
            (None, false) => 0,
            (None, true) => order.len() - 1,
            (Some(p), false) => (p + 1) % order.len(),
            (Some(p), true) => (p + order.len() - 1) % order.len(),
        };
        self.set_stop(order[next]);
        Response::changed()
    }

    fn relayout(&mut self) {
        self.page = layout_page(
            self.bounds,
            Dpi::new(self.dpi),
            self.scroll,
            &self.texts,
            &self.state,
        );
        self.scroll = self.page.scroll;
    }

    /// Scrolls so that the row `id` is fully inside the viewport.
    fn ensure_visible(&mut self, id: SettingId) {
        let Some(row) = self.row(id) else {
            return;
        };
        let view = self.page.viewport;
        if row.rect.top < view.top {
            self.scroll -= view.top - row.rect.top;
        } else if row.rect.bottom > view.bottom {
            self.scroll += row.rect.bottom - view.bottom;
        } else {
            return;
        }
        self.relayout();
        self.sync_selected();
    }

    /// The section whose card is at the top of the viewport, or the last one once the page is
    /// scrolled to its end: a short last card can never reach the top.
    fn sync_selected(&mut self) {
        let page = &self.page;
        let scroll = page.scroll;
        let at_end = page.max_scroll > 0.0 && scroll >= page.max_scroll - 1.0;
        let index = if at_end {
            page.card_offsets.len().checked_sub(1)
        } else {
            page.card_offsets
                .iter()
                .rposition(|&offset| offset <= scroll + 1.0)
        };
        if let Some(index) = index {
            self.selected = Section::ALL[index];
        }
    }

    fn scroll_by(&mut self, delta: f32) -> Response {
        let before = self.scroll;
        self.scroll += delta;
        self.relayout();
        self.sync_selected();
        if self.scroll == before {
            Response::default()
        } else {
            Response::changed()
        }
    }

    fn hit(&self, point: Point) -> Option<Hit> {
        if self.back.contains(point) {
            return Some(Hit::Back);
        }
        if let Some((section, _)) = self.page.nav.iter().find(|(_, rect)| rect.contains(point)) {
            return Some(Hit::Nav(*section));
        }
        if !self.page.viewport.contains(point) {
            return None;
        }
        for row in self.page.cards.iter().flat_map(|card| &card.rows) {
            if !row.control.contains(point) || !is_enabled(row.id, &self.state) {
                continue;
            }
            return match control_for(row.id, &self.state) {
                Control::Segments(keys, _) => segment_rects(row.control, keys.len())
                    .iter()
                    .position(|rect| rect.contains(point))
                    .map(|index| Hit::Segment(row.id, index)),
                Control::Status => None,
                _ => Some(Hit::Control(row.id)),
            };
        }
        None
    }

    fn command(command: Option<Command>) -> Response {
        Response {
            command,
            ..Response::changed()
        }
    }

    fn set_hover(&mut self, hover: Option<Hit>) -> Response {
        if hover == self.hover {
            return Response::default();
        }
        self.hover = hover;
        Response::changed()
    }

    fn paint_row(
        &self,
        gfx: &mut Graphics,
        context: &PaintContext<'_>,
        row: &RowLayout,
    ) -> Result<()> {
        // Nothing of a row may reach its neighbours.
        gfx.clip(row.rect.expand(4.0), |gfx| {
            self.paint_row_inside(gfx, context, row)
        })
    }

    fn paint_row_inside(
        &self,
        gfx: &mut Graphics,
        context: &PaintContext<'_>,
        row: &RowLayout,
    ) -> Result<()> {
        let theme = context.theme;
        let enabled = is_enabled(row.id, &self.state);
        gfx.setting_row(
            row.text,
            &row_title(row.id, &self.state, context.language),
            Some(&row_description(row.id, &self.state, context.language)),
            self.state
                .feedback_for(row.id)
                .map(|feedback| feedback.color(theme)),
            false,
        )?;
        let ring = match control_for(row.id, &self.state) {
            Control::Toggle(on) => {
                let hover = self.hover == Some(Hit::Control(row.id));
                let progress = self.progress(row.id, on, theme.motion);
                gfx.toggle(row.control, on, progress, hover, enabled);
                row.control.height() / 2.0
            }
            Control::Segments(keys, active) => {
                gfx.segmented(row.control);
                for (index, (rect, key)) in segment_rects(row.control, keys.len())
                    .into_iter()
                    .zip(keys)
                    .enumerate()
                {
                    let hover = self.hover == Some(Hit::Segment(row.id, index));
                    gfx.segment(rect, index == active, hover);
                    gfx.text(
                        context.language.get(*key),
                        rect,
                        TextStyle::Center,
                        theme.text,
                    )?;
                }
                row.control.height() / 2.0
            }
            Control::Button(key) => {
                gfx.button(
                    row.control,
                    enabled && self.hover == Some(Hit::Control(row.id)),
                );
                let label = button_label(key, &self.state, context.language);
                gfx.text(
                    &label,
                    row.control,
                    TextStyle::Center,
                    if enabled { theme.text } else { theme.secondary },
                )?;
                8.0
            }
            Control::Status => {
                let text = status_text(row.id, &self.state, context.language);
                // Right-aligned, on the edge where the buttons and toggles end.
                return gfx.text(&text, row.control, TextStyle::Numeric, theme.text);
            }
        };
        if gfx.keyboard_focus && self.focus == Some(row.id) {
            gfx.focus_ring(row.control, ring);
        }
        Ok(())
    }
}

impl View for SettingsView {
    fn layout(&mut self, bounds: Rect, dpi: Dpi) {
        self.bounds = bounds;
        self.dpi = dpi.value();
        let top = bounds.top + EDGE;
        let left = bounds.left + EDGE;
        self.back = Rect::new(left, top, left + BACK_WIDTH, top + BACK_HEIGHT);
        self.relayout();
        self.sync_selected();
    }

    fn paint(&self, gfx: &mut Graphics, context: &PaintContext<'_>) -> Result<()> {
        let theme = context.theme;
        gfx.card(self.back);
        if self.hover == Some(Hit::Back) {
            gfx.highlight(self.back, false, false);
        }
        let label = format!("← {}", context.language.get(Key::Back));
        gfx.text(&label, self.back, TextStyle::Center, theme.text)?;
        gfx.text(
            context.language.get(Key::SettingsTitle),
            self.title_rect(),
            TextStyle::Large,
            theme.text,
        )?;
        for &(section, rect) in &self.page.nav {
            gfx.nav_item(
                rect,
                context.language.get(section.title()),
                self.selected == section,
                self.hover == Some(Hit::Nav(section)),
            )?;
            if gfx.keyboard_focus && self.nav_focus == Some(section) {
                gfx.focus_ring(rect, 8.0);
            }
        }
        let viewport = self.page.viewport;
        gfx.clip(viewport, |gfx| {
            for card in &self.page.cards {
                if card.rect.bottom < viewport.top || card.rect.top > viewport.bottom {
                    continue;
                }
                gfx.card(card.rect);
                gfx.text(
                    context.language.get(card.section.title()),
                    card.title,
                    TextStyle::Section,
                    theme.text,
                )?;
                for row in &card.rows {
                    self.paint_row(gfx, context, row)?;
                }
            }
            Ok(())
        })
    }

    fn mouse(&mut self, event: MouseEvent) -> Response {
        match event {
            MouseEvent::Down(point, _) => match self.hit(point) {
                Some(Hit::Back) => Self::command(Some(Command::CloseSettings)),
                Some(Hit::Nav(section)) => {
                    self.nav_focus = Some(section);
                    self.focus = None;
                    self.go_to_section(section);
                    Response::changed()
                }
                Some(Hit::Control(id)) => {
                    self.focus = Some(id);
                    self.nav_focus = None;
                    Self::command(activation(id, None, &self.state))
                }
                Some(Hit::Segment(id, index)) => {
                    self.focus = Some(id);
                    self.nav_focus = None;
                    Self::command(activation(id, Some(index), &self.state))
                }
                None => Response::default(),
            },
            MouseEvent::Move(point) => {
                let hit = self.hit(point);
                self.set_hover(hit)
            }
            MouseEvent::Leave => self.set_hover(None),
            MouseEvent::Wheel {
                delta,
                horizontal: false,
                ..
            } => self.scroll_by(-(f32::from(delta) / WHEEL_DELTA) * SCROLL_STEP),
            _ => Response::default(),
        }
    }

    fn key(&mut self, key: Navigation, _modifiers: Modifiers) -> Response {
        let page = self.page.viewport.height();
        match key {
            Navigation::Toggle => match self.focus {
                Some(id) if !matches!(control_for(id, &self.state), Control::Segments(..)) => {
                    Self::command(activation(id, None, &self.state))
                }
                _ => Response::default(),
            },
            Navigation::Up | Navigation::Down => {
                if let Some(section) = self.nav_focus {
                    let index = Section::ALL.iter().position(|&s| s == section).unwrap_or(0);
                    let next = if key == Navigation::Up {
                        index.saturating_sub(1)
                    } else {
                        (index + 1).min(Section::ALL.len() - 1)
                    };
                    if next == index {
                        return Response::default();
                    }
                    self.set_stop(Stop::Nav(Section::ALL[next]));
                    Response::changed()
                } else {
                    self.focus_step(key == Navigation::Up)
                }
            }
            Navigation::Left | Navigation::Right => {
                let Some(id) = self.focus else {
                    return Response::default();
                };
                let Control::Segments(keys, active) = control_for(id, &self.state) else {
                    return Response::default();
                };
                let next = if key == Navigation::Left {
                    active.saturating_sub(1)
                } else {
                    (active + 1).min(keys.len() - 1)
                };
                if next == active {
                    Response::default()
                } else {
                    Self::command(activation(id, Some(next), &self.state))
                }
            }
            Navigation::PageUp => self.scroll_by(-page),
            Navigation::PageDown => self.scroll_by(page),
            Navigation::Home => self.scroll_by(-self.scroll),
            Navigation::End => self.scroll_by(self.page.max_scroll),
        }
    }

    fn on_snapshot(&mut self, _snapshot: Arc<Snapshot>) {}

    fn visible_process_keys(&self) -> Vec<ProcessKey> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{commands::Refresh, strings::Language, theme::ThemePreference};

    fn view(width: f32, height: f32) -> SettingsView {
        let mut view = SettingsView::default();
        view.set_state(SettingsState {
            refresh: Refresh::OneSecond,
            ..SettingsState::default()
        });
        view.layout(Rect::new(0.0, 0.0, width, height), Dpi::new(96));
        view
    }

    fn click(view: &mut SettingsView, at: Rect) -> Response {
        let point = Point {
            x: (at.left + at.right) / 2.0,
            y: (at.top + at.bottom) / 2.0,
        };
        view.mouse(MouseEvent::Down(point, Modifiers::default()))
    }

    fn control_of(view: &SettingsView, id: SettingId) -> Rect {
        view.row(id).expect("row exists").control
    }

    fn segment_of(view: &SettingsView, id: SettingId, index: usize) -> Rect {
        let Control::Segments(keys, _) = control_for(id, &view.state) else {
            panic!("not a segmented row");
        };
        segment_rects(control_of(view, id), keys.len())[index]
    }

    #[test]
    fn every_row_has_title_and_description() {
        for (_, _, title, description) in ROWS {
            for language in Language::ALL {
                assert!(!language.get(*title).trim().is_empty());
                assert!(!language.get(*description).trim().is_empty());
            }
        }
    }

    #[test]
    fn nav_collapses_below_640_dip() {
        let wide = layout_page(
            Rect::new(0.0, 0.0, 640.0, 800.0),
            Dpi::new(96),
            0.0,
            &TextMetrics::default(),
            &SettingsState::default(),
        );
        assert!(!wide.nav_collapsed);
        assert_eq!(wide.nav[0].1.width(), 200.0);
        assert!(wide.nav[1].1.top > wide.nav[0].1.top);
        let narrow = layout_page(
            Rect::new(0.0, 0.0, 639.0, 800.0),
            Dpi::new(96),
            0.0,
            &TextMetrics::default(),
            &SettingsState::default(),
        );
        assert!(narrow.nav_collapsed);
        assert!(narrow.nav.iter().all(|(_, r)| r.top == narrow.nav[0].1.top));
        assert!(narrow.viewport.top >= narrow.nav[0].1.bottom);
        assert!(
            wide.cards
                .iter()
                .flat_map(|c| &c.rows)
                .all(|r| r.rect.height() >= 56.0)
        );
    }

    #[test]
    fn viewport_stays_inside_the_bounds_and_ignores_points_outside() {
        for (width, height) in [(900.0, 400.0), (500.0, 400.0)] {
            let mut view = view(width, height);
            view.scroll_by(60.0);
            let page = &view.page;
            assert!(page.viewport.bottom <= height - EDGE + 0.01);
            assert!(page.viewport.top >= page.nav[0].1.top);
            // A row's control that is scrolled below the viewport cannot be hit.
            let below = view
                .page
                .cards
                .iter()
                .flat_map(|card| &card.rows)
                .find(|row| row.control.top >= page.viewport.bottom);
            let row = below.expect("a row is scrolled below the viewport");
            let at = Point {
                x: (row.control.left + row.control.right) / 2.0,
                y: row.control.top + 1.0,
            };
            assert_eq!(view.hit(at), None);
        }
    }

    #[test]
    fn scroll_is_clamped_to_content() {
        let bounds = Rect::new(0.0, 0.0, 900.0, 400.0);
        let top = layout_page(
            bounds,
            Dpi::new(96),
            -50.0,
            &TextMetrics::default(),
            &SettingsState::default(),
        );
        assert_eq!(top.scroll, 0.0);
        assert!(top.max_scroll > 0.0);
        let end = layout_page(
            bounds,
            Dpi::new(96),
            1.0e9,
            &TextMetrics::default(),
            &SettingsState::default(),
        );
        assert_eq!(end.scroll, end.max_scroll);
        assert!((end.content_height - end.viewport.height() - end.max_scroll).abs() < 0.01);
        let tall = layout_page(
            Rect::new(0.0, 0.0, 900.0, 5000.0),
            Dpi::new(96),
            300.0,
            &TextMetrics::default(),
            &SettingsState::default(),
        );
        assert_eq!((tall.max_scroll, tall.scroll), (0.0, 0.0));
    }

    #[test]
    fn clicking_section_scrolls_to_its_card() {
        let mut view = view(900.0, 400.0);
        let nav = view
            .page
            .nav
            .iter()
            .find(|(section, _)| *section == Section::Privacy)
            .expect("nav item")
            .1;
        let response = click(&mut view, nav);
        assert!(response.changed);
        assert!(view.page.scroll > 0.0);
        let card = view
            .page
            .cards
            .iter()
            .find(|card| card.section == Section::Privacy)
            .expect("card");
        let at_top = (card.rect.top - view.page.viewport.top).abs() < 0.5;
        assert!(at_top || view.page.scroll == view.page.max_scroll);
        assert_eq!(view.selected, Section::Privacy);
    }

    #[test]
    fn scrolling_to_the_end_selects_the_last_section() {
        let mut view = view(900.0, 400.0);
        assert!(view.page.max_scroll > 0.0);
        view.scroll_by(view.page.max_scroll);
        assert_eq!(view.page.scroll, view.page.max_scroll);
        assert_eq!(view.selected, Section::About);
        view.scroll_by(-SCROLL_STEP);
        assert_ne!(view.selected, Section::About);
    }

    #[test]
    fn toggle_row_emits_its_command() {
        let mut view = view(900.0, 3000.0);
        let rect = control_of(&view, SettingId::AlwaysOnTop);
        assert_eq!(
            click(&mut view, rect).command,
            Some(Command::ToggleAlwaysOnTop)
        );
    }

    #[test]
    fn theme_segment_emits_set_theme() {
        let mut view = view(900.0, 3000.0);
        let dark = segment_of(&view, SettingId::Theme, 2);
        assert_eq!(
            click(&mut view, dark).command,
            Some(Command::SetTheme(ThemePreference::Dark))
        );
    }

    #[test]
    fn refresh_segment_emits_interval() {
        let mut view = view(900.0, 3000.0);
        let two = segment_of(&view, SettingId::Refresh, 2);
        assert_eq!(
            click(&mut view, two).command,
            Some(Command::SetRefreshInterval(
                Refresh::from_millis(2000).unwrap()
            ))
        );
        let paused = segment_of(&view, SettingId::Refresh, 4);
        assert_eq!(click(&mut view, paused).command, Some(Command::Pause));
    }

    #[test]
    fn unavailable_integration_toggle_is_disabled_and_inert() {
        let mut view = view(900.0, 3000.0);
        assert_eq!(view.state.replace_tm, IntegrationState::Unavailable);
        let rect = control_of(&view, SettingId::ReplaceTaskManager);
        assert_eq!(click(&mut view, rect).command, None);
        assert!(!view.focusable().contains(&SettingId::ReplaceTaskManager));
        let mut state = view.state.clone();
        state.replace_tm = IntegrationState::Off;
        view.set_state(state);
        assert_eq!(
            click(&mut view, rect).command,
            Some(Command::ToggleReplaceTaskManager)
        );
    }

    #[test]
    fn broken_replacement_shows_repair_button() {
        let mut view = view(900.0, 3000.0);
        let mut state = view.state.clone();
        state.replace_tm = IntegrationState::Broken { repairable: true };
        view.set_state(state);
        assert_eq!(
            control_for(SettingId::ReplaceTaskManager, &view.state),
            Control::Button(Key::RepairButton)
        );
        let rect = control_of(&view, SettingId::ReplaceTaskManager);
        assert_eq!(
            click(&mut view, rect).command,
            Some(Command::RepairIntegration)
        );
    }

    #[test]
    fn integration_state_only_blocks_switching_on() {
        use crate::integration::ifeo::IfeoStatus;
        // Unavailable only when it is off and nothing could be registered.
        assert_eq!(
            integration_state(false, false),
            IntegrationState::Unavailable
        );
        assert_eq!(integration_state(true, false), IntegrationState::Off);
        // On stays on (and can be switched off) with nothing installed.
        assert_eq!(integration_state(false, true), IntegrationState::On);
        assert_eq!(integration_state(true, true), IntegrationState::On);
        assert_eq!(
            replace_tm_state(false, &IfeoStatus::EnabledByUs),
            IntegrationState::On
        );
        assert_eq!(
            replace_tm_state(false, &IfeoStatus::Disabled),
            IntegrationState::Unavailable
        );
        assert_eq!(
            replace_tm_state(true, &IfeoStatus::EnabledByOther("x".into())),
            IntegrationState::Off
        );
        // A broken value shows whether or not anything is installed.
        assert_eq!(
            replace_tm_state(true, &IfeoStatus::Broken("x".into())),
            IntegrationState::Broken { repairable: true }
        );
        assert_eq!(
            replace_tm_state(false, &IfeoStatus::Broken("x".into())),
            IntegrationState::Broken { repairable: false }
        );
    }

    #[test]
    fn integrations_that_are_on_can_be_switched_off_without_install() {
        let mut view = view(900.0, 3000.0);
        let mut state = view.state.clone();
        state.install = InstallStatus::NotInstalled;
        state.replace_tm = IntegrationState::On;
        state.start_with_windows = IntegrationState::On;
        view.set_state(state);
        assert!(view.focusable().contains(&SettingId::ReplaceTaskManager));
        assert!(view.focusable().contains(&SettingId::StartWithWindows));
        let rect = control_of(&view, SettingId::StartWithWindows);
        assert_eq!(
            click(&mut view, rect).command,
            Some(Command::ToggleStartWithWindows)
        );
        let rect = control_of(&view, SettingId::ReplaceTaskManager);
        assert_eq!(
            click(&mut view, rect).command,
            Some(Command::ToggleReplaceTaskManager)
        );
        let uia = view.uia(Language::English);
        assert!(
            uia.rows
                .iter()
                .filter(|row| matches!(
                    row.id,
                    SettingId::ReplaceTaskManager | SettingId::StartWithWindows
                ))
                .all(|row| row.enabled)
        );
    }

    #[test]
    fn broken_replacement_without_install_offers_to_restore_task_manager() {
        let mut view = view(900.0, 3000.0);
        let mut state = view.state.clone();
        state.install = InstallStatus::NotInstalled;
        state.replace_tm = IntegrationState::Broken { repairable: false };
        view.set_state(state);
        assert_eq!(
            control_for(SettingId::ReplaceTaskManager, &view.state),
            Control::Button(Key::RestoreTaskManagerButton)
        );
        assert!(view.focusable().contains(&SettingId::ReplaceTaskManager));
        let rect = control_of(&view, SettingId::ReplaceTaskManager);
        assert_eq!(
            click(&mut view, rect).command,
            Some(Command::ToggleReplaceTaskManager)
        );
        let uia = view.uia(Language::English);
        let row = uia
            .rows
            .iter()
            .find(|row| row.id == SettingId::ReplaceTaskManager)
            .unwrap();
        assert!(row.enabled);
        assert!(row.name.contains("no longer exists"));
    }

    #[test]
    fn broken_replacement_is_exposed_to_uia_and_install_row_warns() {
        let mut view = view(900.0, 3000.0);
        let mut state = view.state.clone();
        state.replace_tm = IntegrationState::Broken { repairable: true };
        view.set_state(state);
        let uia = view.uia(Language::English);
        let row = uia
            .rows
            .iter()
            .find(|row| row.id == SettingId::ReplaceTaskManager)
            .unwrap();
        assert_eq!(row.kind, UiaSettingKind::Button);
        assert!(row.enabled);
        assert!(!row.help.is_empty());
        assert!(row.name.contains("no longer exists"));
        assert!(view.focusable().contains(&SettingId::ReplaceTaskManager));
        assert_eq!(
            view.command_for(SettingId::ReplaceTaskManager, None),
            Some(Command::RepairIntegration)
        );
        let install = uia
            .rows
            .iter()
            .find(|row| row.id == SettingId::Install)
            .unwrap();
        assert!(install.name.contains("no longer exists"));
    }

    #[test]
    fn focus_cycles_through_nav_then_controls_in_order() {
        let mut view = view(900.0, 3000.0);
        for section in Section::ALL {
            assert!(view.focus_step(false).changed);
            assert_eq!(view.nav_focus, Some(section));
        }
        let order = view.focusable();
        assert_eq!(order[0], SettingId::Refresh);
        for expected in &order {
            assert!(view.focus_step(false).changed);
            assert_eq!(view.focus, Some(*expected));
            assert_eq!(view.nav_focus, None);
        }
        view.focus_step(false);
        assert_eq!(view.nav_focus, Some(Section::General));
        view.focus_step(true);
        assert_eq!(view.focus, order.last().copied());
    }

    #[test]
    fn up_and_down_move_between_sections_in_the_navigation() {
        let mut view = view(900.0, 400.0);
        view.focus_step(false);
        assert_eq!(view.nav_focus, Some(Section::General));
        view.key(Navigation::Down, Modifiers::default());
        assert_eq!(view.nav_focus, Some(Section::Appearance));
        assert_eq!(view.selected, Section::Appearance);
        assert!(view.page.scroll > 0.0);
        view.key(Navigation::Up, Modifiers::default());
        assert_eq!(view.nav_focus, Some(Section::General));
        assert!(
            view.key(Navigation::Up, Modifiers::default())
                .command
                .is_none()
        );
    }

    #[test]
    fn rows_never_overlap_and_narrow_rows_stack() {
        for width in [640.0, 700.0, 900.0, 1400.0] {
            let page = layout_page(
                Rect::new(0.0, 0.0, width, 800.0),
                Dpi::new(96),
                0.0,
                &TextMetrics::default(),
                &SettingsState::default(),
            );
            let mut last_bottom = f32::MIN;
            for card in &page.cards {
                assert!(card.rect.top >= last_bottom, "cards overlap at {width}");
                let mut row_bottom = card.rect.top;
                for row in &card.rows {
                    assert!(row.rect.top >= row_bottom - 0.01, "rows overlap at {width}");
                    row_bottom = row.rect.bottom;
                    assert!(row.control.bottom <= row.rect.bottom + 0.01);
                    assert!(row.text.bottom <= row.rect.bottom + 0.01);
                    if row.stacked {
                        assert!(row.control.top >= row.text.bottom - 0.01);
                    } else {
                        assert!(row.text.width() - 240.0 >= 280.0, "{:?} at {width}", row.id);
                    }
                }
                assert!(row_bottom <= card.rect.bottom);
                last_bottom = card.rect.bottom;
            }
        }
        // About 770 DIP wide: toggles stay beside their text, the wide Refresh control stacks.
        let page = layout_page(
            Rect::new(0.0, 0.0, 770.0, 800.0),
            Dpi::new(96),
            0.0,
            &TextMetrics::default(),
            &SettingsState::default(),
        );
        let rows: Vec<_> = page.cards.iter().flat_map(|c| &c.rows).collect();
        let stacked = |id| rows.iter().find(|r| r.id == id).unwrap().stacked;
        assert!(!stacked(SettingId::AlwaysOnTop));
        assert!(!stacked(SettingId::ReplaceTaskManager));
        assert!(stacked(SettingId::Refresh));
    }

    #[test]
    fn row_height_follows_the_measured_words() {
        let bounds = Rect::new(0.0, 0.0, 900.0, 800.0);
        let mut texts = TextMetrics {
            space: 4.0,
            rows: Vec::new(),
        };
        texts.rows.push((
            SettingId::AlwaysOnTop,
            RowText {
                title: 80.0,
                words: vec![100.0; 10],
                buttons: Vec::new(),
                warning_words: Vec::new(),
            },
        ));
        let page = layout_page(bounds, Dpi::new(96), 0.0, &texts, &SettingsState::default());
        let row = page
            .cards
            .iter()
            .flat_map(|c| &c.rows)
            .find(|r| r.id == SettingId::AlwaysOnTop)
            .unwrap();
        // Text column: 664 - 12 - (40 + 24) = 588 DIP: five 100 DIP words fit (516), six do not.
        let lines = wrap_widths(&texts.rows[0].1.words, 4.0, 588.0).len();
        assert_eq!(lines, 2);
        assert_eq!(row.rect.height(), 56.0_f32.max(24.0 + 18.0 * 3.0));
    }

    fn measured(label: f32, warning: f32) -> TextMetrics {
        let row = |id, buttons: Vec<(Key, f32)>| {
            (
                id,
                RowText {
                    title: 100.0,
                    words: vec![40.0; 8],
                    buttons,
                    warning_words: vec![warning; 10],
                },
            )
        };
        TextMetrics {
            space: 4.0,
            rows: vec![
                row(
                    SettingId::ReplaceTaskManager,
                    vec![
                        (Key::RepairButton, 50.0),
                        (Key::RestoreTaskManagerButton, label),
                    ],
                ),
                row(SettingId::Install, vec![(Key::InstallButton, 60.0)]),
            ],
        }
    }

    #[test]
    fn broken_replace_button_is_sized_from_its_label() {
        let bounds = Rect::new(0.0, 0.0, 900.0, 800.0);
        let texts = measured(190.0, 60.0);
        let control = |state: &SettingsState| {
            let page = layout_page(bounds, Dpi::new(96), 0.0, &texts, state);
            page.cards
                .iter()
                .flat_map(|c| &c.rows)
                .find(|r| r.id == SettingId::ReplaceTaskManager)
                .unwrap()
                .clone()
        };
        let mut state = SettingsState {
            replace_tm: IntegrationState::Broken { repairable: true },
            ..SettingsState::default()
        };
        let repair = control(&state);
        assert_eq!(repair.control.width(), 96.0_f32.max(50.0 + 32.0));
        state.replace_tm = IntegrationState::Broken { repairable: false };
        let restore = control(&state);
        assert_eq!(restore.control.width(), 190.0 + 32.0);
        assert!(restore.control.right <= restore.rect.right);
        // The text column makes room for it: it stays beside the text only above 280 DIP.
        if !restore.stacked {
            assert!(restore.text.width() - 240.0 >= 280.0);
        }
        // Too narrow for the long label: the row stacks instead of squeezing the button.
        let narrow = layout_page(
            Rect::new(0.0, 0.0, 640.0, 800.0),
            Dpi::new(96),
            0.0,
            &texts,
            &state,
        );
        let row = narrow
            .cards
            .iter()
            .flat_map(|c| &c.rows)
            .find(|r| r.id == SettingId::ReplaceTaskManager)
            .unwrap();
        assert!(row.stacked);
        assert_eq!(row.control.width(), 190.0 + 32.0);
    }

    #[test]
    fn set_state_relays_out_the_page() {
        let mut view = view(900.0, 800.0);
        view.texts = measured(190.0, 200.0);
        view.relayout();
        let before = view.row(SettingId::ReplaceTaskManager).unwrap().control;
        let install_before = view.row(SettingId::Install).unwrap().rect.height();
        view.set_state(SettingsState {
            replace_tm: IntegrationState::Broken { repairable: false },
            ..SettingsState::default()
        });
        let after = view.row(SettingId::ReplaceTaskManager).unwrap().control;
        assert_ne!(before.width(), after.width());
        assert_eq!(after.width(), 190.0 + 32.0);
        assert!(view.row(SettingId::Install).unwrap().rect.height() > install_before);
    }

    #[test]
    fn broken_install_row_moves_the_warning_into_the_description() {
        let language = Language::Italian;
        let mut state = SettingsState::default();
        let plain = row_description(SettingId::Install, &state, language);
        state.replace_tm = IntegrationState::Broken { repairable: true };
        let warning = language.get(Key::SettingReplaceBroken);
        assert!(!row_title(SettingId::Install, &state, language).contains(warning));
        assert!(row_description(SettingId::Install, &state, language).starts_with(warning));
        assert!(row_description(SettingId::Install, &state, language).ends_with(&plain));
        // Assistive technology still hears the warning in the name.
        assert!(row_name(SettingId::Install, &state, language).contains(warning));
        // The extra words add lines to the row.
        let bounds = Rect::new(0.0, 0.0, 900.0, 800.0);
        let texts = measured(100.0, 200.0);
        let height = |state: &SettingsState| {
            layout_page(bounds, Dpi::new(96), 0.0, &texts, state)
                .cards
                .iter()
                .flat_map(|c| &c.rows)
                .find(|r| r.id == SettingId::Install)
                .unwrap()
                .rect
                .height()
        };
        assert!(height(&state) > height(&SettingsState::default()));
    }

    #[test]
    fn status_rows_show_their_texts() {
        let mut state = SettingsState::default();
        let text = |id, state: &SettingsState| status_text(id, state, Language::Italian);
        assert_eq!(text(SettingId::VirusTotalStatus, &state), "Nessuna chiave");
        state.vt_key_saved = true;
        assert_eq!(text(SettingId::VirusTotalStatus, &state), "Chiave salvata");
        state.effective_dark = true;
        assert_eq!(text(SettingId::ThemeActive, &state), "Scuro");
        state.theme = ThemePreference::Light;
        assert_eq!(text(SettingId::ThemeActive, &state), "Scuro");
        state.effective_dark = false;
        assert_eq!(text(SettingId::ThemeActive, &state), "Chiaro");
        assert_eq!(text(SettingId::AboutLicense, &state), "MIT OR Apache-2.0");
        let mut view = view(900.0, 3000.0);
        let rect = control_of(&view, SettingId::AboutRepo);
        assert_eq!(
            click(&mut view, rect).command,
            Some(Command::OpenRepository)
        );
        let rect = control_of(&view, SettingId::AboutLicense);
        assert_eq!(click(&mut view, rect).command, None);
    }

    fn updates_state(update_available: bool, update_busy: bool) -> SettingsState {
        SettingsState {
            update_available,
            update_busy,
            ..SettingsState::default()
        }
    }

    #[test]
    fn feedback_replaces_the_description() {
        let mut state = SettingsState::default();
        let plain = row_description(SettingId::CheckUpdatesNow, &state, Language::English);
        assert_eq!(plain, Language::English.get(Key::SettingUpdatesNowDesc));
        state.feedback = vec![(
            SettingId::CheckUpdatesNow,
            Feedback::new(
                "You have the latest version (1.0.0).".to_owned(),
                Tone::Success,
            ),
        )];
        let shown = row_description(SettingId::CheckUpdatesNow, &state, Language::English);
        assert_eq!(shown, "You have the latest version (1.0.0).");
        // Other rows keep their description.
        assert_eq!(
            row_description(SettingId::VirusTotal, &state, Language::English),
            Language::English.get(Key::SettingVtDesc)
        );
        let mut view = view(900.0, 3000.0);
        view.set_state(state);
        let help = view
            .uia(Language::English)
            .rows
            .into_iter()
            .find(|row| row.id == SettingId::CheckUpdatesNow)
            .map(|row| row.help);
        assert_eq!(
            help.as_deref(),
            Some("You have the latest version (1.0.0).")
        );
    }

    #[test]
    fn long_feedback_makes_the_row_taller() {
        let height = |state: &SettingsState| {
            layout_page(
                Rect::new(0.0, 0.0, 900.0, 3000.0),
                Dpi::new(96),
                0.0,
                &TextMetrics::default(),
                state,
            )
            .cards
            .iter()
            .flat_map(|card| &card.rows)
            .find(|row| row.id == SettingId::VirusTotal)
            .map(|row| row.rect.height())
            .unwrap_or_default()
        };
        let long = SettingsState {
            feedback: vec![(
                SettingId::VirusTotal,
                Feedback::new("Could not save the key: ".repeat(12), Tone::Error),
            )],
            ..SettingsState::default()
        };
        assert!(height(&long) > height(&SettingsState::default()));
    }

    #[test]
    fn newer_release_turns_the_button_into_a_download() {
        let state = updates_state(true, false);
        assert_eq!(
            control_for(SettingId::CheckUpdatesNow, &state),
            Control::Button(Key::UpdateDownload)
        );
        let mut view = view(900.0, 3000.0);
        view.set_state(state);
        let rect = control_of(&view, SettingId::CheckUpdatesNow);
        assert_eq!(
            click(&mut view, rect).command,
            Some(Command::OpenUpdatePage)
        );
        view.set_state(updates_state(false, false));
        let rect = control_of(&view, SettingId::CheckUpdatesNow);
        assert_eq!(
            click(&mut view, rect).command,
            Some(Command::CheckUpdatesNow)
        );
    }

    #[test]
    fn a_running_check_disables_its_button() {
        let mut view = view(900.0, 3000.0);
        view.set_state(updates_state(false, true));
        assert!(!is_enabled(
            SettingId::CheckUpdatesNow,
            &updates_state(false, true)
        ));
        let rect = control_of(&view, SettingId::CheckUpdatesNow);
        assert_eq!(click(&mut view, rect).command, None);
        assert_eq!(view.command_for(SettingId::CheckUpdatesNow, None), None);
        // A known release can still be downloaded while an automatic check runs.
        assert!(is_enabled(
            SettingId::CheckUpdatesNow,
            &updates_state(true, true)
        ));
    }

    #[test]
    fn installed_copy_offers_install_button() {
        let mut state = SettingsState {
            update_available: true,
            update_in_place: true,
            update_version: Some("1.2.3".to_owned()),
            ..SettingsState::default()
        };
        assert_eq!(
            control_for(SettingId::CheckUpdatesNow, &state),
            Control::Button(Key::UpdateInstallButton)
        );
        assert_eq!(
            button_label(Key::UpdateInstallButton, &state, Language::English),
            "Install version 1.2.3"
        );
        assert_eq!(
            button_label(Key::UpdateInstallButton, &state, Language::Italian),
            "Installa la versione 1.2.3"
        );
        let mut view = view(900.0, 3000.0);
        view.set_state(state.clone());
        let rect = control_of(&view, SettingId::CheckUpdatesNow);
        assert_eq!(click(&mut view, rect).command, Some(Command::InstallUpdate));
        // Disabled while an update install is in progress.
        state.update_installing = true;
        assert!(!is_enabled(SettingId::CheckUpdatesNow, &state));
        view.set_state(state);
        let rect = control_of(&view, SettingId::CheckUpdatesNow);
        assert_eq!(click(&mut view, rect).command, None);
        assert_eq!(view.command_for(SettingId::CheckUpdatesNow, None), None);
    }

    #[test]
    fn portable_copy_keeps_release_page() {
        let state = SettingsState {
            update_available: true,
            update_in_place: false,
            update_version: Some("1.2.3".to_owned()),
            ..SettingsState::default()
        };
        assert_eq!(
            control_for(SettingId::CheckUpdatesNow, &state),
            Control::Button(Key::UpdateDownload)
        );
        let mut view = view(900.0, 3000.0);
        view.set_state(state);
        let rect = control_of(&view, SettingId::CheckUpdatesNow);
        assert_eq!(
            click(&mut view, rect).command,
            Some(Command::OpenUpdatePage)
        );
    }

    #[test]
    fn failed_install_offers_release_page() {
        let state = SettingsState {
            update_available: true,
            update_in_place: true,
            update_failed: true,
            update_version: Some("1.2.3".to_owned()),
            ..SettingsState::default()
        };
        assert_eq!(
            control_for(SettingId::CheckUpdatesNow, &state),
            Control::Button(Key::UpdateDownload)
        );
        let mut view = view(900.0, 3000.0);
        view.set_state(state);
        let rect = control_of(&view, SettingId::CheckUpdatesNow);
        assert_eq!(
            click(&mut view, rect).command,
            Some(Command::OpenUpdatePage)
        );
        assert_eq!(
            view.command_for(SettingId::CheckUpdatesNow, None),
            Some(Command::OpenUpdatePage)
        );
    }

    #[test]
    fn install_button_measures_real_update_version_without_placeholder_bias() {
        let mut gfx = Graphics::new(
            windows::Win32::Foundation::HWND::default(),
            (900, 700),
            Dpi::new(96),
        )
        .expect("direct2d context");
        let mut view = view(900.0, 3000.0);
        let placeholder_state = SettingsState {
            update_available: true,
            update_in_place: true,
            update_version: None,
            ..SettingsState::default()
        };
        let short_state = SettingsState {
            update_available: true,
            update_in_place: true,
            update_version: Some("1.0.0".to_owned()),
            ..SettingsState::default()
        };
        let long_state = SettingsState {
            update_available: true,
            update_in_place: true,
            update_version: Some("10.20.300".to_owned()),
            ..SettingsState::default()
        };

        // Baseline measurement with no known version uses the fallback placeholder ("00.00.00").
        view.set_state(placeholder_state);
        view.measure(&mut gfx, Language::English).unwrap();
        assert!(!view.needs_measure());
        let placeholder_width = control_of(&view, SettingId::CheckUpdatesNow).width();

        // A shorter real version ("1.0.0") marks the view for re-measurement and measures narrower
        // than the placeholder ("00.00.00").
        view.set_state(short_state);
        assert!(view.needs_measure());
        view.measure(&mut gfx, Language::English).unwrap();
        assert!(!view.needs_measure());
        let short_width = control_of(&view, SettingId::CheckUpdatesNow).width();
        assert!(
            short_width < placeholder_width,
            "expected short version width ({short_width}) < placeholder width ({placeholder_width})"
        );

        // A longer real version ("10.20.300") marks the view for re-measurement and measures wider
        // than the placeholder.
        view.set_state(long_state);
        assert!(view.needs_measure());
        view.measure(&mut gfx, Language::English).unwrap();
        assert!(!view.needs_measure());
        let long_width = control_of(&view, SettingId::CheckUpdatesNow).width();
        assert!(
            long_width > placeholder_width,
            "expected long version width ({long_width}) > placeholder width ({placeholder_width})"
        );
    }

    #[test]
    fn release_notes_row_needs_an_update() {
        let privacy_rows: Vec<_> = ROWS
            .iter()
            .filter(|row| row.0 == Section::Privacy)
            .map(|row| row.1)
            .collect();
        let check_pos = privacy_rows
            .iter()
            .position(|&id| id == SettingId::CheckUpdatesNow)
            .expect("CheckUpdatesNow in Privacy");
        assert_eq!(
            privacy_rows.get(check_pos + 1),
            Some(&SettingId::UpdateNotes)
        );

        let mut state = SettingsState::default();
        assert_eq!(
            control_for(SettingId::UpdateNotes, &state),
            Control::Button(Key::UpdateNotesButton)
        );
        assert!(!is_enabled(SettingId::UpdateNotes, &state));
        let mut view = view(900.0, 3000.0);
        view.set_state(state.clone());
        let rect = control_of(&view, SettingId::UpdateNotes);
        assert_eq!(click(&mut view, rect).command, None);
        assert_eq!(view.command_for(SettingId::UpdateNotes, None), None);
        assert!(!view.focusable().contains(&SettingId::UpdateNotes));

        state.update_available = true;
        assert!(is_enabled(SettingId::UpdateNotes, &state));
        view.set_state(state);
        let rect = control_of(&view, SettingId::UpdateNotes);
        assert_eq!(
            click(&mut view, rect).command,
            Some(Command::OpenUpdatePage)
        );
    }

    #[test]
    fn reopening_does_not_animate_toggles() {
        let mut view = view(900.0, 3000.0);
        view.reopen();
        view.set_state(SettingsState {
            always_on_top: true,
            ..SettingsState::default()
        });
        assert!(!view.animating());
        view.set_state(SettingsState::default());
        assert!(view.animating());
    }

    #[test]
    fn install_row_shows_the_status_and_the_right_button() {
        use crate::integration::install::{InstallChoice, InstallStatus};
        let mut view = view(900.0, 3000.0);
        let first = view
            .page
            .cards
            .iter()
            .find(|card| card.section == Section::Windows)
            .and_then(|card| card.rows.first())
            .map(|row| row.id);
        assert_eq!(first, Some(SettingId::Install));
        let rect = control_of(&view, SettingId::Install);

        let mut state = view.state.clone();
        state.install = InstallStatus::NotInstalled;
        view.set_state(state.clone());
        assert_eq!(
            install_title(&view.state.install, Language::Italian),
            "Non installato"
        );
        assert_eq!(
            control_for(SettingId::Install, &view.state),
            Control::Button(Key::InstallButton)
        );
        assert_eq!(
            click(&mut view, rect).command,
            Some(Command::Install(InstallChoice::default()))
        );

        state.install = InstallStatus::Installed {
            version: Some("0.0.1.0".to_owned()),
        };
        view.set_state(state.clone());
        assert!(
            install_title(&view.state.install, Language::Italian).starts_with("Installato in ")
        );
        assert_eq!(
            click(&mut view, rect).command,
            Some(Command::Install(InstallChoice::UPDATE))
        );

        state.install = InstallStatus::Installed {
            version: Some(format!("{}.0", env!("CARGO_PKG_VERSION"))),
        };
        view.set_state(state);
        assert_eq!(
            control_for(SettingId::Install, &view.state),
            Control::Button(Key::UninstallButton)
        );
        assert_eq!(click(&mut view, rect).command, Some(Command::Uninstall));
    }

    #[test]
    fn set_focus_moves_the_ring_like_tab_and_ignores_non_stops() {
        let mut view = view(900.0, 5000.0);
        assert!(view.focus_control(SettingId::AlwaysOnTop));
        assert_eq!(view.focus, Some(SettingId::AlwaysOnTop));
        assert_eq!(view.nav_focus, None);
        let row = view
            .uia(Language::English)
            .rows
            .into_iter()
            .find(|row| row.focused)
            .map(|row| row.id);
        assert_eq!(row, Some(SettingId::AlwaysOnTop));
        // Tab continues from there.
        let order = view.focusable();
        let at = order
            .iter()
            .position(|&id| id == SettingId::AlwaysOnTop)
            .unwrap();
        view.focus_step(false);
        assert_eq!(view.focus, Some(order[(at + 1) % order.len()]));
        // An install-card id is not a row of the page.
        assert!(!view.focus_control(SettingId::OfferInstall));
        view.clear_focus();
        assert_eq!(view.focus, None);
        assert_eq!(view.nav_focus, None);
    }

    #[test]
    fn space_on_focused_toggle_emits_command() {
        let mut view = view(900.0, 3000.0);
        while view.focus != Some(SettingId::AlwaysOnTop) {
            view.focus_step(false);
        }
        let response = view.key(Navigation::Toggle, Modifiers::default());
        assert_eq!(response.command, Some(Command::ToggleAlwaysOnTop));
    }
}
