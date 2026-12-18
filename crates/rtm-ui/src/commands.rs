use crate::{
    integration::install::InstallChoice,
    theme::ThemePreference,
    view_model::{Column, Mode},
};
use rtm_core::model::ProcessKey;
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Processes,
    Performance,
    Diagnosis,
    Startup,
    Services,
    /// The Settings page. Hidden: not in `ALL`, not in the tab capsule, never persisted.
    Settings,
}

impl Tab {
    pub const ALL: [Self; 5] = [
        Self::Processes,
        Self::Performance,
        Self::Diagnosis,
        Self::Startup,
        Self::Services,
    ];
    pub const COUNT: usize = Self::ALL.len();

    /// The tab after this one, wrapping around.
    pub const fn next(self) -> Self {
        match self {
            Self::Processes => Self::Performance,
            Self::Performance => Self::Diagnosis,
            Self::Diagnosis => Self::Startup,
            Self::Startup => Self::Services,
            Self::Services | Self::Settings => Self::Processes,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Refresh {
    HalfSecond,
    #[default]
    OneSecond,
    TwoSeconds,
    FiveSeconds,
    Paused,
}

impl Refresh {
    pub const ALL: [Self; 5] = [
        Self::HalfSecond,
        Self::OneSecond,
        Self::TwoSeconds,
        Self::FiveSeconds,
        Self::Paused,
    ];

    pub const fn from_millis(ms: u64) -> Option<Self> {
        match ms {
            500 => Some(Self::HalfSecond),
            1000 => Some(Self::OneSecond),
            2000 => Some(Self::TwoSeconds),
            5000 => Some(Self::FiveSeconds),
            0 => Some(Self::Paused),
            _ => None,
        }
    }

    pub const fn millis(self) -> u64 {
        match self {
            Self::HalfSecond => 500,
            Self::OneSecond => 1000,
            Self::TwoSeconds => 2000,
            Self::FiveSeconds => 5000,
            Self::Paused => 0,
        }
    }

    pub const fn interval(self) -> Option<Duration> {
        match self.millis() {
            0 => None,
            ms => Some(Duration::from_millis(ms)),
        }
    }
}

pub use rtm_core::actions::Priority;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Navigation {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    Left,
    Right,
    Toggle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    SwitchTab(Tab),
    SetMode(Mode),
    SortBy(Column),
    ToggleColumn(Column),
    SetColumnWidth(Column, u16),
    MoveColumn(Column, usize),
    SetRefreshInterval(Refresh),
    Pause,
    SampleNow,
    FocusSearch,
    FocusTable,
    ClearSearch,
    OpenCommandPalette,
    OpenSettings,
    CloseSettings,
    Navigate(Navigation),
    NewTask,
    RestartExplorer,
    RestartAsAdministrator,
    ToggleAlwaysOnTop,
    /// Turn the "are you sure?" prompt before ending a task on or off.
    ToggleEndTaskConfirmation,
    SetTheme(ThemePreference),
    ToggleCompactMode,
    ToggleMinimizeToTray,
    ToggleReplaceTaskManager,
    About,
    CloseWindow,
    EndTask,
    ForceEndTask,
    EndTree,
    EndAllInstances,
    PickWindow,
    Suspend,
    Resume,
    RestartProcess,
    SetPriority(Priority),
    SetAffinity,
    ToggleEfficiencyMode,
    OpenFileLocation,
    FileProperties,
    CopyCommandLine,
    CreateMemoryDump,
    TogglePerCoreCpu,
    /// Show the CPU of processes as 100% = one logical core, or as the share of the machine.
    ToggleCpuPercentPerCore,
    /// Fill the search with `session:<n>`.
    FilterSession(u32),
    /// Fill the search with the user of this process.
    FilterUser(ProcessKey),
    FindPortOwner(u16),
    ToggleRecordInBackground,
    /// Select this exact process in the Processes tab.
    ShowProcess(ProcessKey),
    /// End this exact process through the usual confirmation.
    EndProcessTask(ProcessKey),
    /// Choose a file for the "who uses" query.
    BrowseFile,
    /// Run the "who uses" query for the port typed in the Diagnosis tab.
    QueryPort,
    /// Close the "who uses" results.
    CloseWhoResults,
    /// Search the handles of every process for the text typed in the Diagnosis tab (or run
    /// the "who uses" query when the text is a file).
    FindHandles,
    /// Close this handle of this process, after a confirmation.
    CloseHandle(ProcessKey, rtm_core::handles::HandleTarget),
    /// Enable or disable the selected startup entry.
    StartupToggle,
    /// Jump from a startup entry that is a service to the Services tab.
    StartupManageInServices,
    /// Copy the command of the selected startup entry.
    StartupCopyCommand,
    /// Turn "Start with Windows (in the notification area)" on or off.
    ToggleStartWithWindows,
    // Services tab, sessions and persistent rules.
    ServiceStart,
    ServiceStop,
    ServiceRestart,
    ServiceSetStart(rtm_core::services::StartType),
    ServiceStartTypeMenu,
    ServiceGoToProcess,
    ServiceOpenConsole,
    ToggleNonMicrosoftServices,
    SessionDisconnect(u32),
    SessionLogoff(u32),
    RememberRule,
    ShowRules,
    // Phase 5: details pane, VirusTotal and export.
    /// Open the details pane for the focused process.
    ShowDetails,
    CloseDetails,
    DetailsSubTab(crate::details_pane::SubTab),
    CheckVirusTotal,
    OpenVirusTotalReport,
    VirusTotalSettings,
    ExportSnapshot,
    // Opt-in update check.
    ToggleCheckUpdates,
    CheckUpdatesNow,
    OpenUpdatePage,
    /// Download and install the available update via the elevated helper.
    InstallUpdate,
    /// Open the project page in the browser.
    OpenRepository,
    /// Install (or update) the copy in Program Files with these integrations.
    Install(InstallChoice),
    /// Remove the copy in Program Files, after a confirmation.
    Uninstall,
    /// Write the installed copy again into a Task Manager replacement that points at a file
    /// which no longer exists.
    RepairIntegration,
    /// "Not now" on the install card: hide it for this version.
    DismissInstallOffer,
}

impl Command {
    pub(crate) fn is_process_action(self) -> bool {
        matches!(
            self,
            Self::RestartAsAdministrator
                | Self::EndTask
                | Self::ForceEndTask
                | Self::EndTree
                | Self::EndAllInstances
                | Self::PickWindow
                | Self::Suspend
                | Self::Resume
                | Self::RestartProcess
                | Self::SetPriority(_)
                | Self::SetAffinity
                | Self::ToggleEfficiencyMode
                | Self::OpenFileLocation
                | Self::FileProperties
                | Self::CopyCommandLine
                | Self::CreateMemoryDump
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_from_settings_goes_to_processes() {
        assert_eq!(Tab::Settings.next(), Tab::Processes);
        assert!(!Tab::ALL.contains(&Tab::Settings));
    }
}
