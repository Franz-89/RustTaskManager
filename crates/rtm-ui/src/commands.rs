use crate::view_model::{Column, Mode};
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Processes,
    Performance,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Priority {
    Idle,
    BelowNormal,
    Normal,
    AboveNormal,
    High,
    Realtime,
}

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
    Navigate(Navigation),
    NewTask,
    RestartExplorer,
    RestartAsAdministrator,
    ToggleAlwaysOnTop,
    ToggleCompactMode,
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
    FindPortOwner(u16),
}
