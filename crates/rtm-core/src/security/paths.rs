//! Is a program running from a place where users (and malware running as the
//! user) can drop files?
//!
//! Flagged locations: the temp folders, `%APPDATA%` and `%LOCALAPPDATA%`,
//! Downloads, the Desktop, the recycle bin, removable drives and network
//! locations. Two subfolders of `%LOCALAPPDATA%` are deliberately **not**
//! flagged because legitimate software lives there: `Programs` (the standard
//! per-user install location used by VS Code, Discord, Teams...) and
//! `Microsoft\WindowsApps` (app execution aliases). A signature check is still
//! the better signal for those; this is only a hint.

use std::{
    os::windows::ffi::OsStringExt,
    path::{Component, Path, PathBuf},
    ptr::null_mut,
};

use windows_sys::Win32::{
    Foundation::S_OK,
    Storage::FileSystem::GetDriveTypeW,
    System::Com::CoTaskMemFree,
    UI::Shell::{
        FOLDERID_Desktop, FOLDERID_Downloads, FOLDERID_LocalAppData, FOLDERID_RoamingAppData,
        SHGetKnownFolderPath,
    },
};

/// Why a path is considered user-writable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RiskReason {
    Temp,
    AppData,
    Downloads,
    Desktop,
    RecycleBin,
    RemovableDrive,
    NetworkLocation,
}

impl RiskReason {
    /// A short English description for tooltips.
    pub fn describe(self) -> &'static str {
        match self {
            Self::Temp => "runs from a temporary folder",
            Self::AppData => "runs from the user's AppData folder",
            Self::Downloads => "runs from the Downloads folder",
            Self::Desktop => "runs from the Desktop",
            Self::RecycleBin => "runs from the Recycle Bin",
            Self::RemovableDrive => "runs from a removable drive",
            Self::NetworkLocation => "runs from a network location",
        }
    }
}

/// The result of [`path_risk`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathRisk {
    /// Not a location that is typically abused.
    Normal,
    /// Any user-level program can put files here.
    UserWritable(RiskReason),
}

/// What kind of drive hosts a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriveKind {
    Fixed,
    Removable,
    Network,
}

/// The folders compared against, normally from [`KnownFolders::current`].
#[derive(Clone, Debug, Default)]
pub struct KnownFolders {
    /// Every temp folder (`%TEMP%`, `%TMP%`, `C:\Windows\Temp`).
    pub temp: Vec<PathBuf>,
    pub roaming: Option<PathBuf>,
    pub local: Option<PathBuf>,
    pub downloads: Option<PathBuf>,
    pub desktop: Option<PathBuf>,
}

fn known_folder(id: &windows_sys::core::GUID) -> Option<PathBuf> {
    let mut raw: windows_sys::core::PWSTR = null_mut();
    // SAFETY: the id is a valid KNOWNFOLDERID and the output pointer is writable.
    let hr = unsafe { SHGetKnownFolderPath(id, 0, null_mut(), &mut raw) };
    if hr != S_OK || raw.is_null() {
        // SAFETY: CoTaskMemFree accepts null and memory allocated by the shell.
        unsafe { CoTaskMemFree(raw.cast()) };
        return None;
    }
    // SAFETY: on success the shell returns a NUL-terminated wide string.
    let len = (0..).take_while(|i| unsafe { *raw.add(*i) } != 0).count();
    // SAFETY: `len` units were just read from the same allocation.
    let path = PathBuf::from(std::ffi::OsString::from_wide(unsafe {
        std::slice::from_raw_parts(raw, len)
    }));
    // SAFETY: the string was allocated by the shell for the caller to free.
    unsafe { CoTaskMemFree(raw.cast()) };
    Some(path)
}

impl KnownFolders {
    /// Resolves the folders for the current user.
    pub fn current() -> Self {
        let mut temp = vec![std::env::temp_dir()];
        for variable in ["TEMP", "TMP"] {
            if let Some(value) = std::env::var_os(variable) {
                temp.push(PathBuf::from(value));
            }
        }
        if let Some(windows) = std::env::var_os("SystemRoot") {
            temp.push(PathBuf::from(windows).join("Temp"));
        }
        Self {
            temp,
            roaming: known_folder(&FOLDERID_RoamingAppData),
            local: known_folder(&FOLDERID_LocalAppData),
            downloads: known_folder(&FOLDERID_Downloads),
            desktop: known_folder(&FOLDERID_Desktop),
        }
    }
}

/// Lowercase components of a path with the verbatim prefix (`\\?\`) removed.
/// A UNC path keeps `\\server\share` as its first component.
fn normalize(path: &Path) -> Vec<String> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => {
                use std::path::Prefix::*;
                let text = match prefix.kind() {
                    Disk(letter) | VerbatimDisk(letter) => {
                        format!("{}:", (letter as char).to_ascii_lowercase())
                    }
                    UNC(server, share) | VerbatimUNC(server, share) => format!(
                        r"\\{}\{}",
                        server.to_string_lossy().to_lowercase(),
                        share.to_string_lossy().to_lowercase()
                    ),
                    _ => prefix.as_os_str().to_string_lossy().to_lowercase(),
                };
                parts.push(text);
            }
            Component::RootDir | Component::CurDir => {}
            Component::ParentDir => {
                parts.pop();
            }
            Component::Normal(name) => parts.push(name.to_string_lossy().to_lowercase()),
        }
    }
    parts
}

fn is_under(path: &[String], folder: &Path) -> bool {
    let folder = normalize(folder);
    !folder.is_empty() && path.starts_with(&folder)
}

/// Whether the part of `path` after `base` begins with `rest` (both lowercase).
fn is_under_sub(path: &[String], base: &Path, rest: &[&str]) -> bool {
    let base = normalize(base);
    path.starts_with(&base)
        && path.len() >= base.len() + rest.len()
        && path[base.len()..]
            .iter()
            .zip(rest)
            .all(|(have, want)| have == want)
}

/// The decision, separated from the OS so that it can be tested.
pub fn classify_path(
    path: &Path,
    folders: &KnownFolders,
    drive_kind: impl Fn(&Path) -> DriveKind,
) -> PathRisk {
    let parts = normalize(path);
    if parts.iter().any(|part| part == "$recycle.bin") {
        return PathRisk::UserWritable(RiskReason::RecycleBin);
    }
    if folders.temp.iter().any(|temp| is_under(&parts, temp)) {
        return PathRisk::UserWritable(RiskReason::Temp);
    }
    if let Some(local) = &folders.local
        && (is_under_sub(&parts, local, &["programs"])
            || is_under_sub(&parts, local, &["microsoft", "windowsapps"]))
    {
        return PathRisk::Normal;
    }
    if [&folders.roaming, &folders.local]
        .into_iter()
        .flatten()
        .any(|appdata| is_under(&parts, appdata))
    {
        return PathRisk::UserWritable(RiskReason::AppData);
    }
    if folders
        .downloads
        .as_deref()
        .is_some_and(|d| is_under(&parts, d))
    {
        return PathRisk::UserWritable(RiskReason::Downloads);
    }
    if folders
        .desktop
        .as_deref()
        .is_some_and(|d| is_under(&parts, d))
    {
        return PathRisk::UserWritable(RiskReason::Desktop);
    }
    match drive_kind(path) {
        DriveKind::Removable => PathRisk::UserWritable(RiskReason::RemovableDrive),
        DriveKind::Network => PathRisk::UserWritable(RiskReason::NetworkLocation),
        DriveKind::Fixed => PathRisk::Normal,
    }
}

fn os_drive_kind(path: &Path) -> DriveKind {
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return DriveKind::Fixed;
    };
    use std::path::Prefix::*;
    match prefix.kind() {
        UNC(..) | VerbatimUNC(..) => DriveKind::Network,
        Disk(letter) | VerbatimDisk(letter) => {
            let root: Vec<u16> = [u16::from(letter), u16::from(b':'), u16::from(b'\\'), 0].to_vec();
            // SAFETY: `root` is a NUL-terminated wide string.
            match unsafe { GetDriveTypeW(root.as_ptr()) } {
                2 => DriveKind::Removable, // DRIVE_REMOVABLE
                4 => DriveKind::Network,   // DRIVE_REMOTE
                _ => DriveKind::Fixed,
            }
        }
        _ => DriveKind::Fixed,
    }
}

/// Classifies the location of an executable with the real known folders.
///
/// The folders are resolved on every call (a handful of shell calls); call
/// [`classify_path`] with a cached [`KnownFolders`] when classifying many paths.
pub fn path_risk(path: &Path) -> PathRisk {
    classify_path(path, &KnownFolders::current(), os_drive_kind)
}

/// Like [`path_risk`] with folders resolved once by the caller (for many paths).
pub fn path_risk_in(path: &Path, folders: &KnownFolders) -> PathRisk {
    classify_path(path, folders, os_drive_kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folders() -> KnownFolders {
        KnownFolders {
            temp: vec![
                PathBuf::from(r"C:\Users\Ann\AppData\Local\Temp"),
                PathBuf::from(r"C:\Windows\Temp"),
            ],
            roaming: Some(PathBuf::from(r"C:\Users\Ann\AppData\Roaming")),
            local: Some(PathBuf::from(r"C:\Users\Ann\AppData\Local")),
            downloads: Some(PathBuf::from(r"C:\Users\Ann\Downloads")),
            desktop: Some(PathBuf::from(r"C:\Users\Ann\Desktop")),
        }
    }

    fn risk(path: &str) -> PathRisk {
        classify_path(Path::new(path), &folders(), |p| {
            let text = p.to_string_lossy();
            if text.starts_with(r"E:\") {
                DriveKind::Removable
            } else if text.starts_with(r"\\") {
                DriveKind::Network
            } else {
                DriveKind::Fixed
            }
        })
    }

    #[test]
    fn flags_the_user_writable_folders() {
        use RiskReason::*;
        let cases = [
            (r"C:\Users\Ann\AppData\Local\Temp\x\setup.exe", Temp),
            (r"c:\windows\temp\a.exe", Temp),
            (r"C:\Users\Ann\AppData\Roaming\Evil\e.exe", AppData),
            (r"C:\Users\Ann\AppData\Local\Foo\f.exe", AppData),
            (r"C:\Users\Ann\Downloads\tool.exe", Downloads),
            (r"C:\USERS\ANN\DESKTOP\a.exe", Desktop),
            (r"C:\$Recycle.Bin\S-1-5-21\$R123.exe", RecycleBin),
            (r"D:\$RECYCLE.BIN\x\a.exe", RecycleBin),
            (r"E:\autorun\a.exe", RemovableDrive),
            (r"\\server\share\a.exe", NetworkLocation),
        ];
        for (path, reason) in cases {
            assert_eq!(risk(path), PathRisk::UserWritable(reason), "{path}");
        }
    }

    #[test]
    fn normal_locations_are_not_flagged() {
        for path in [
            r"C:\Windows\System32\notepad.exe",
            r"C:\Program Files\App\app.exe",
            r"C:\Users\Ann\AppData\Local\Programs\Microsoft VS Code\Code.exe",
            r"C:\Users\Ann\AppData\Local\Microsoft\WindowsApps\python.exe",
            r"C:\Users\Ann\Source\repo\target\debug\x.exe",
            r"C:\Users\AnnOther\Downloads\x.exe",
        ] {
            assert_eq!(risk(path), PathRisk::Normal, "{path}");
        }
    }

    #[test]
    fn prefix_matching_is_by_component_and_ignores_case_and_dots() {
        assert_eq!(risk(r"C:\Users\Ann\DownloadsExtra\x.exe"), PathRisk::Normal);
        assert_eq!(
            risk(r"C:\Users\Ann\Downloads\..\Downloads\x.exe"),
            PathRisk::UserWritable(RiskReason::Downloads)
        );
        assert_eq!(
            risk(r"\\?\C:\Users\Ann\Downloads\x.exe"),
            PathRisk::UserWritable(RiskReason::Downloads)
        );
    }

    #[test]
    fn real_known_folders_resolve_and_flag_the_temp_directory() {
        let known = KnownFolders::current();
        assert!(known.local.is_some() && known.downloads.is_some());
        let exe = std::env::temp_dir().join("whatever.exe");
        assert_eq!(path_risk(&exe), PathRisk::UserWritable(RiskReason::Temp));
        assert_eq!(
            path_risk(Path::new(r"C:\Windows\System32\kernel32.dll")),
            PathRisk::Normal
        );
    }
}
