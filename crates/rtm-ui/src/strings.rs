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
