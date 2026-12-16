use windows_sys::Win32::Globalization::GetUserDefaultUILanguage;

macro_rules! strings {
    ($($key:ident => $text:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        #[repr(usize)]
        pub enum Key { $($key),+ }
        const ENGLISH: &[&str] = &[$($text),+];
    };
}

strings! {
    Title => "RustTaskManager", Processes => "Processes", Performance => "Performance",
    PerformancePlaceholder => "Prestazioni", Search => "Search (Ctrl+F)…", Overflow => "⋯",
    App => "App", Tree => "Tree", List => "List",
    BackgroundProcesses => "Background processes", WindowsProcesses => "Windows processes",
    Name => "Name", Status => "Status", Cpu => "CPU", Memory => "Memory", Io => "I/O", Gpu => "GPU",
    Pid => "PID", ParentPid => "Parent process", Session => "Session", Description => "Description",
    Publisher => "Publisher", Version => "Version", Signature => "Signature", Path => "Path",
    CommandLine => "Command line", Threads => "Threads", Handles => "Handles",
    WorkingSet => "Working set", PeakWorkingSet => "Peak working set",
    IoRead => "I/O reads", IoWrite => "I/O writes", CpuTime => "CPU time", WindowTitle => "Window title",
    NotResponding => "Not responding", Suspended => "Suspended", Pending => "Pending",
    Signed => "Signed", Unsigned => "Unsigned", InvalidSignature => "Invalid signature", Unknown => "Unknown",
    Disk => "Disk", ProcessSingular => "process", ProcessPlural => "processes", Of => "of",
    Pause => "Paused", Refresh => "Refresh speed", Seconds => "s",
    Percent => "%", Megabytes => "MB", Gigabytes => "GB", MegabytesPerSecond => "MB/s",
    NewTask => "Run new task…", RestartExplorer => "Restart Windows Explorer",
    RestartAsAdmin => "Restart as administrator", AlwaysOnTop => "Always on top",
    CompactMode => "Compact mode", ReplaceTaskManager => "Replace Windows Task Manager",
    About => "About", SortAscending => "▴", SortDescending => "▾",
    // performance view
    Utilization => "Utilization", KernelTime => "Kernel time", Speed => "Speed",
    MaxSpeed => "Base speed", Uptime => "Up time", Overall => "Overall",
    LogicalProcessors => "Logical processors", CpuUtilization => "% Utilization",
    MemoryUsage => "Memory usage", InUse => "In use", Available => "Available",
    Committed => "Committed", Standby => "Standby (cached)", Modified => "Modified",
    Free => "Free", PagedPool => "Paged pool", NonPagedPool => "Non-paged pool",
    Compressed => "Compressed", MemoryComposition => "Memory composition",
    ActiveTime => "Active time", TransferRate => "Transfer rate",
    ReadRate => "Read speed", WriteRate => "Write speed", Throughput => "Throughput",
    Sent => "Send", Received => "Receive", LinkSpeed => "Link speed",
    DedicatedMemory => "Dedicated GPU memory", SharedMemory => "Shared GPU memory",
    Temperature => "Temperature", Engines => "Engines",
    KilobytesPerSecond => "KB/s", GigabytesPerSecond => "GB/s",
    BitsPerSecond => "bps", KilobitsPerSecond => "Kbps",
    MegabitsPerSecond => "Mbps", GigabitsPerSecond => "Gbps",
    Megahertz => "MHz", Gigahertz => "GHz", Celsius => "°C", Unavailable => "—",
    // process actions
    EndTask => "End task\tDel", EndTree => "End process tree\tShift+Del",
    EndAllInstances => "End all instances of \"{name}\"",
    Suspend => "Suspend", Resume => "Resume", RestartProcess => "Restart",
    Priority => "Priority", PriorityIdle => "Idle", PriorityBelowNormal => "Below normal",
    PriorityNormal => "Normal", PriorityAboveNormal => "Above normal", PriorityHigh => "High",
    PriorityRealtime => "Realtime", Affinity => "Affinity…", EfficiencyMode => "Efficiency mode",
    OpenFileLocation => "Open file location", FileProperties => "Properties",
    CopyCommandLine => "Copy command line", CreateMemoryDump => "Create dump file",
    PickWindow => "Select window", ConfirmEndTask => "End the selected tasks?",
    ConfirmEndTree => "End the selected process trees?", ConfirmEndAll => "End all instances?",
    ConfirmRestart => "Restart this process?", ConfirmRealtime => "Set Realtime priority?",
    RealtimeWarning => "Realtime priority can make Windows unresponsive.",
    SkipEndConfirmation => "Don't ask again", ConfirmHung => "{name} is not responding. End it?",
    AndOthers => "and {count} more", CancelAction => "Cancel", ConfirmAction => "OK",
    ActionFailed => "The process action failed", AccessDenied => "Access denied",
    AccessDeniedDetail => "Windows denied access. An administrator may have permission to perform this action.",
    DumpCreated => "Dump file created", AffinityAll => "All", ProcessorNumber => "CPU {index}",
    ProtectedProcess => "Windows protects this system-critical process.",
    // windows integration
    MinimizeToTray => "Minimize to notification area",
    ReplaceTaskManagerOther => "Replace Windows Task Manager (other program)",
    TrayShow => "Show",
    TrayExit => "Exit",
    IfeoEnableTitle => "Replace Windows Task Manager?",
    IfeoEnableBody => "Ctrl+Shift+Esc and every \"Task Manager\" entry in Windows will open RustTaskManager instead of taskmgr.exe.\n\nMoving or deleting rtm.exe will break those shortcuts until you turn this option off.\n\nTo undo later, uncheck \"Replace Windows Task Manager\" in this menu or delete the Debugger value under HKLM\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Image File Execution Options\\taskmgr.exe.",
    IfeoEnableButton => "Replace Task Manager",
    IfeoOtherTitle => "Another program currently replaces Task Manager",
    IfeoOtherCurrent => "Current Task Manager replacement:",
    IfeoOverwriteButton => "Replace anyway",
    IfeoUnsafeTitle => "Cannot replace Task Manager from this location",
    IfeoUnsafeTempBody => "RustTaskManager is running from a temporary folder. Copy rtm.exe to a permanent folder (such as Program Files) before replacing Windows Task Manager.",
    IfeoUnsafeDebugBody => "RustTaskManager is running from a debug build folder (target\\debug). Use a release build in a permanent folder before replacing Windows Task Manager.",
    IfeoErrorTitle => "Could not update the Task Manager replacement",
    RunTaskTitle => "Run new task",
    RunTaskPrompt => "Type the name of a program, folder, document, or Internet resource, and Windows will open it for you.",
    RunTaskOpen => "Open:",
    RunTaskAdmin => "Create this task with administrative privileges",
    RunTaskErrorTitle => "Windows cannot find",
    RunTaskFilterPrograms => "Programs",
    RunTaskFilterAll => "All files",
    Browse => "Browse…",
    Ok => "OK",
    Cancel => "Cancel",
    AboutLicense => "License",
    AboutSelfUsage => "Current resource usage",
    AboutPrivateMemory => "Private memory",
    // ui automation
    UiaTabs => "Tabs",
    UiaMoreOptions => "More options",
    UiaViewMode => "View mode",
    UiaColumnHeaders => "Column headers",
    UiaResources => "Resources",
    UiaGraphView => "Graph view",
    UiaTopProcesses => "Top processes",
    // command palette
    CommandPalette => "Command palette\tCtrl+K",
    PaletteCue => "Search commands or processes, or type port or kill…",
    PaletteNoResults => "No matches",
    PaletteFindPort => "Find port owner",
    PalettePortPrompt => "Enter a port number from 1 to 65535",
    PalettePortError => "Could not read the Windows socket tables",
    PaletteNoPortOwners => "No processes own this local port",
    PaletteKillPrompt => "Enter a process name or PID",
    PaletteEndMatches => "End all matches ({count})",
    PaletteFocusSearch => "Focus search\tCtrl+F",
    PaletteFocusTable => "Focus process table\tTab",
    PaletteClearSearch => "Clear search\tEsc",
    PaletteSampleNow => "Refresh now\tF5",
    PaletteCloseWindow => "Close window\tAlt+F4",
    PaletteForceEndTask => "Force end task",
    PaletteEndAllInstances => "End all instances",
    PalettePerCore => "Toggle per-core CPU view\tC",
}

const ITALIAN: &[&str] = ENGLISH;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Language {
    #[default]
    English,
    Italian,
}

impl Language {
    pub fn current() -> Self {
        // SAFETY: This function takes no arguments and returns a language identifier.
        let id = unsafe { GetUserDefaultUILanguage() };
        if id & 0x03ff == 0x10 {
            Self::Italian
        } else {
            Self::English
        }
    }

    pub fn get(self, key: Key) -> &'static str {
        let table = match self {
            Self::English => ENGLISH,
            Self::Italian => ITALIAN,
        };
        table[key as usize]
    }
}

pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}
