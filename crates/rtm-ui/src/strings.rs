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
    // security review
    IfeoUnsafeLocationBody => "To replace Windows Task Manager, rtm.exe must be in a protected folder on a local fixed drive, such as C:\\Program Files\\RustTaskManager\\. Copy rtm.exe there, start it from that folder and try again.",
    IfeoChangedBody => "The Task Manager replacement changed while this request was waiting. No change was made.",
    ConfirmSuspend => "Suspend the selected processes?",
    OwnProcess => "RustTaskManager cannot do this to itself.",
    // diagnosis view
    Diagnosis => "Diagnosis", Network => "Network", DiskIo => "Disk I/O",
    Minutes => "min", Hours => "h",
    DiagTimeline => "Timeline", DiagLastMinutes => "last {count} min",
    DiagLive => "Live", DiagWaiting => "Waiting for the first samples…",
    DiagFindings => "Problems found ({count})",
    DiagNoFindings => "No problems found. Your PC looks healthy.",
    DiagStarted => "Since {time}", DiagResolved => "Resolved at {time}",
    DiagShow => "Show", DiagEndTask => "End task",
    DiagAtTime => "At {time}",
    DiagNoProcessData => "No per-process data was recorded at this moment.",
    DiagGap => "No samples (paused or hidden)",
    DiagFindingsList => "Problems found", DiagTimelineCursor => "Timeline cursor",
    DiagDetails => "Details at the cursor", DiagWhoBar => "Who uses…",
    FindingCpuHogTitle => "{name} has been using {amount} for {duration}",
    FindingCpuHogHelp => "It may be stuck in a loop. If it does not respond, end it.",
    CpuAmountFull => "a full CPU core", CpuAmountCores => "{count} CPU cores",
    FindingMemoryGrowthTitle => "{name} keeps using more memory",
    FindingMemoryGrowthHelp => "Its memory grows by about {rate} each minute, which can mean a leak. Restart it if it keeps growing.",
    FindingHandleGrowthTitle => "{name} keeps opening more handles",
    FindingHandleGrowthHelp => "It gains about {count} handles each minute without releasing them. Restart it if the number keeps climbing.",
    FindingNotRespondingTitle => "{name} is not responding",
    FindingNotRespondingHelp => "Its window stopped answering. Wait a moment, and end it if it stays frozen.",
    FindingCommitTitle => "Memory commitment is at {percent} of the limit",
    FindingCommitHelp => "Programs may fail to get memory. Close programs you do not need, or restart the heaviest one.",
    FindingMemoryLowTitle => "Only {percent} of memory is free",
    FindingMemoryLowHelp => "Windows will slow down as it swaps to disk. Close programs you do not need.",
    FindingPagingTitle => "Windows is reading memory back from disk",
    FindingPagingHelp => "About {count} pages per second are loaded from disk. Close programs, or add more memory.",
    FindingDiskTitle => "Disk {name} is busy {percent} of the time",
    FindingDiskHelp => "Programs may wait for it. Look for the process that uses the disk most, and pause big transfers.",
    FindingGpuTitle => "{name} is working at {percent}",
    FindingGpuHelp => "A game, video or render may be using all of it. Close that program if the system feels slow.",
    WhoUses => "Who uses…", WhoDrop => "Drop a file here to see which programs use it",
    WhoPort => "Port", WhoFind => "Find", WhoSearching => "Searching…",
    WhoResultsFor => "Who uses {target}", WhoClose => "Close",
    WhoNoUsers => "No program is using this file.",
    WhoFolder => "Folders are not supported yet. Drop a file instead.",
    WhoError => "Could not find out who uses this.",
    WhoBrowseTitle => "Choose a file",
    WhoKindApplication => "Application", WhoKindService => "Service {name}",
    WhoKindExplorer => "Windows Explorer", WhoKindConsole => "Console program",
    WhoKindCritical => "System process", PortListening => "listening",
    PortConnected => "connected", PortProcessGone => "Process {pid} (not running)",
    RecordInBackground => "Record history in background",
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
