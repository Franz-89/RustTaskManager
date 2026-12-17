//! Startup tasks of packaged (Store) apps, read from the per-user registry.
//!
//! `Windows.ApplicationModel.StartupTask` needs WinRT; the same state lives in
//! `HKCU\Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\SystemAppData\<PackageFamilyName>\<TaskId>`:
//! `State` (DWORD) is 0 disabled, 1 disabled by user, 2 enabled, 3 disabled by policy,
//! 4 enabled by policy; `LastDisabledTime` (QWORD) is Unix seconds; `UserEnabledStartupOnce`
//! (DWORD) is set once the user enabled the task. Display data comes from the package's
//! `AppxManifest.xml` (task executable, publisher) and from the package registration under
//! `...\AppModel\Repository\Packages\<PackageFullName>` (`PackageRootFolder`, `DisplayName`,
//! an indirect `@{...?ms-resource://...}` string resolved with `SHLoadIndirectString`).
//! Verified read-only on a real machine; the write path in [`set_enabled`] mirrors what
//! Settings does and has not been exercised live.

use super::{
    Part, StartupEntry, StartupError, StartupSource, StartupState, make_id,
    meta::MetaCache,
    reg::{Access, Key},
};
use std::{
    path::PathBuf,
    ptr::null_mut,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use windows_sys::Win32::{
    System::Registry::{HKEY_CURRENT_USER, REG_DWORD, REG_QWORD},
    UI::Shell::SHLoadIndirectString,
};

const APPMODEL: &str =
    r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel";

fn system_app_data() -> String {
    format!(r"{APPMODEL}\SystemAppData")
}

/// Lists the packaged apps' startup tasks.
pub(super) fn list() -> Part {
    let mut part = Part::default();
    let Ok(root) = Key::open(HKEY_CURRENT_USER, &system_app_data(), Access::READ) else {
        return part;
    };
    let mut packages: Option<Vec<(String, String)>> = None;
    let mut cache = MetaCache::default();
    for pfn in root.subkeys() {
        let Ok(pkg_key) = Key::open(
            HKEY_CURRENT_USER,
            &format!(r"{}\{pfn}", system_app_data()),
            Access::READ,
        ) else {
            continue;
        };
        let tasks: Vec<(String, u64, Option<u64>)> = pkg_key
            .subkeys()
            .into_iter()
            .filter_map(|task| {
                let k = Key::open(
                    HKEY_CURRENT_USER,
                    &format!(r"{}\{pfn}\{task}", system_app_data()),
                    Access::READ,
                )
                .ok()?;
                let state = k.value("State")?.as_u64()?;
                let since = k.value("LastDisabledTime").and_then(|v| v.as_u64());
                Some((task, state, since))
            })
            .collect();
        if tasks.is_empty() {
            continue;
        }
        let packages = packages.get_or_insert_with(installed_packages);
        let info = package_info(&pfn, packages);
        for (task, state, since) in tasks {
            let manifest_task = info
                .as_ref()
                .and_then(|i| i.manifest.as_ref())
                .and_then(|m| manifest_task(m, &task));
            // A task the manifest does not declare is a leftover of an older version.
            if info.as_ref().is_some_and(|i| i.manifest.is_some()) && manifest_task.is_none() {
                continue;
            }
            let image = match (&info, &manifest_task) {
                (Some(i), Some(t)) => t
                    .executable
                    .as_ref()
                    .map(|e| i.root.join(e.replace('/', "\\"))),
                _ => None,
            };
            let meta = image.as_deref().map(|p| cache.get(p)).unwrap_or_default();
            let fallback_name = pfn.split('_').next().unwrap_or(&pfn).to_string();
            let name: Arc<str> = info
                .as_ref()
                .and_then(|i| i.display_name.clone())
                .unwrap_or_else(|| Arc::from(fallback_name.as_str()));
            let publisher = info
                .as_ref()
                .and_then(|i| i.publisher.clone())
                .or(meta.company);
            let source = StartupSource::PackagedApp {
                package_family_name: Arc::from(pfn.as_str()),
                task_id: Arc::from(task.as_str()),
            };
            let command = image
                .as_ref()
                .map_or_else(|| format!("{pfn}!{task}"), |p| p.display().to_string());
            part.entries.push(StartupEntry {
                id: make_id(&source),
                name,
                command: Arc::from(command.as_str()),
                image,
                publisher,
                source,
                state: map_state(state, since),
                needs_admin: false,
            });
        }
    }
    part
}

fn map_state(state: u64, last_disabled: Option<u64>) -> StartupState {
    match state {
        2 | 4 => StartupState::Enabled,
        3 => StartupState::DisabledByPolicy,
        _ => StartupState::Disabled {
            since: last_disabled
                .filter(|&s| s > 0)
                .map(|s| UNIX_EPOCH + Duration::from_secs(s)),
        },
    }
}

struct PackageInfo {
    root: PathBuf,
    display_name: Option<Arc<str>>,
    publisher: Option<Arc<str>>,
    manifest: Option<String>,
}

/// `(package family name, package full name)` of every registered package.
fn installed_packages() -> Vec<(String, String)> {
    let Ok(key) = Key::open(
        HKEY_CURRENT_USER,
        &format!(r"{APPMODEL}\Repository\Packages"),
        Access::READ,
    ) else {
        return Vec::new();
    };
    key.subkeys()
        .into_iter()
        .filter_map(|full| family_of(&full).map(|f| (f, full)))
        .collect()
}

/// `Name_1.2.3.4_x64__publisherid` -> `Name_publisherid`.
fn family_of(full_name: &str) -> Option<String> {
    let mut parts = full_name.split('_');
    let name = parts.next()?;
    let publisher = full_name.rsplit('_').next()?;
    (!name.is_empty() && !publisher.is_empty() && name != full_name)
        .then(|| format!("{name}_{publisher}"))
}

fn package_info(pfn: &str, packages: &[(String, String)]) -> Option<PackageInfo> {
    // Several versions may be registered; the lexicographically last is good enough since
    // only the newest is normally present for the current user.
    let full = packages
        .iter()
        .filter(|(f, _)| f.eq_ignore_ascii_case(pfn))
        .map(|(_, full)| full)
        .max()?;
    let key = Key::open(
        HKEY_CURRENT_USER,
        &format!(r"{APPMODEL}\Repository\Packages\{full}"),
        Access::READ,
    )
    .ok()?;
    let root = PathBuf::from(key.value("PackageRootFolder")?.as_string()?);
    let display_name = key
        .value("DisplayName")
        .and_then(|v| v.as_string())
        .and_then(|s| load_indirect(&s))
        .map(|s| Arc::from(s.as_str()));
    let manifest = std::fs::read_to_string(root.join("AppxManifest.xml")).ok();
    let publisher = manifest
        .as_deref()
        .and_then(|m| element_text(m, "PublisherDisplayName"))
        .filter(|p| !p.starts_with("ms-resource:"))
        .map(|p| Arc::from(p.as_str()));
    Some(PackageInfo {
        root,
        display_name,
        publisher,
        manifest,
    })
}

/// Resolves `@{pkg?ms-resource://...}` style strings; plain strings are returned as is.
fn load_indirect(s: &str) -> Option<String> {
    if !s.starts_with('@') {
        return Some(s.to_string());
    }
    let src: Vec<u16> = s.encode_utf16().chain(Some(0)).collect();
    let mut out = vec![0u16; 512];
    // SAFETY: `src` is NUL-terminated and `out` is writable for its length.
    let hr = unsafe {
        SHLoadIndirectString(src.as_ptr(), out.as_mut_ptr(), out.len() as u32, null_mut())
    };
    if hr < 0 {
        return None;
    }
    let n = out.iter().position(|&u| u == 0).unwrap_or(out.len());
    let text = String::from_utf16_lossy(&out[..n]);
    (!text.is_empty()).then_some(text)
}

#[derive(Debug, PartialEq, Eq)]
struct ManifestTask {
    executable: Option<String>,
}

fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let needle = format!("{name}=\"");
    let start = tag.find(&needle)? + needle.len();
    let end = tag[start..].find('"')?;
    Some(&tag[start..start + end])
}

fn element_text(xml: &str, element: &str) -> Option<String> {
    let open = format!("<{element}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find('<')?;
    let text = xml[start..start + end].trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// Finds the `windows.startupTask` extension that declares `task_id` and returns its
/// executable. `None` when the manifest does not declare that task.
fn manifest_task(xml: &str, task_id: &str) -> Option<ManifestTask> {
    let needle = format!("TaskId=\"{task_id}\"");
    let at = xml.find(&needle)?;
    let before = &xml[..at];
    let ext = before.rfind("windows.startupTask")?;
    let tag_start = before[..ext].rfind('<')?;
    let tag_end = xml[tag_start..].find('>')? + tag_start;
    let tag = &xml[tag_start..tag_end];
    Some(ManifestTask {
        executable: attr(tag, "Executable").map(str::to_string),
    })
}

/// Sets the state of a packaged app's startup task.
pub(super) fn set_enabled(pfn: &str, task: &str, enabled: bool) -> Result<(), StartupError> {
    let path = format!(r"{}\{pfn}\{task}", system_app_data());
    let key =
        Key::open(HKEY_CURRENT_USER, &path, Access::WRITE).map_err(StartupError::from_win32)?;
    let stored = key
        .value_status("State")
        .map_err(StartupError::from_win32)?;
    mutable_state(stored.as_ref().map(|v| (v.kind, v.data.as_slice())))?;
    let (aux_name, aux_kind, aux_data): (&str, u32, Vec<u8>) = if enabled {
        (
            "UserEnabledStartupOnce",
            REG_DWORD,
            1_u32.to_le_bytes().to_vec(),
        )
    } else {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        ("LastDisabledTime", REG_QWORD, now.to_le_bytes().to_vec())
    };
    // The auxiliary value goes first and `State` last, so a failure leaves the visible
    // state untouched; the auxiliary write is undone when `State` cannot be written.
    let previous = key
        .value_status(aux_name)
        .map_err(StartupError::from_win32)?;
    key.set(aux_name, aux_kind, &aux_data)
        .map_err(StartupError::from_win32)?;
    let state = if enabled { 2_u32 } else { 1_u32 };
    if let Err(code) = key.set("State", REG_DWORD, &state.to_le_bytes()) {
        let undone = match previous {
            Some(old) => key.set(aux_name, old.kind, &old.data),
            None => key.delete_value(aux_name),
        };
        let mut error = StartupError::from_win32(code);
        if undone.is_err() && matches!(error, StartupError::Os { .. }) {
            error = StartupError::Os {
                code,
                context: "packaged startup task (partially applied)",
            };
        }
        return Err(error);
    }
    Ok(())
}

/// Checks that the stored `State` is a `REG_DWORD` holding a value this code understands
/// and may change: 0 (disabled), 1 (disabled by the user) or 2 (enabled). A missing,
/// malformed or other value (policy states 3 and 4, unknown future ones) is refused.
fn mutable_state(stored: Option<(u32, &[u8])>) -> Result<(), StartupError> {
    match stored {
        Some((REG_DWORD, data)) => match data.as_array::<4>().map(|b| u32::from_le_bytes(*b)) {
            Some(0..=2) => Ok(()),
            Some(3 | 4) => Err(StartupError::Unsupported(
                "this startup task is controlled by policy",
            )),
            _ => Err(StartupError::Unsupported(
                "this startup task has an unrecognized state",
            )),
        },
        _ => Err(StartupError::Unsupported(
            "this startup task has an unrecognized state",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &str = r#"<Package><Properties><PublisherDisplayName>Spotify AB</PublisherDisplayName></Properties>
<Applications><Application><Extensions>
<desktop:Extension Category="windows.startupTask" Executable="Sub\SpotifyStartupTask.exe" EntryPoint="Windows.FullTrustApplication">
<desktop:StartupTask TaskId="Spotify" Enabled="false" DisplayName="Spotify"/></desktop:Extension>
<desktop:Extension Category="windows.startupTask" Executable="Other.exe" EntryPoint="Windows.FullTrustApplication">
<desktop:StartupTask TaskId="SpotifyLauncher" Enabled="false" DisplayName="Launcher"/></desktop:Extension>
</Extensions></Application></Applications></Package>"#;

    #[test]
    fn maps_states() {
        assert_eq!(map_state(2, None), StartupState::Enabled);
        assert_eq!(map_state(4, None), StartupState::Enabled);
        assert_eq!(map_state(3, None), StartupState::DisabledByPolicy);
        assert_eq!(map_state(0, None), StartupState::Disabled { since: None });
        assert_eq!(
            map_state(1, Some(1_700_000_000)),
            StartupState::Disabled {
                since: Some(UNIX_EPOCH + Duration::from_secs(1_700_000_000))
            }
        );
    }

    #[test]
    fn only_recognized_dword_states_may_be_changed() {
        let dword = |v: u32| v.to_le_bytes();
        for ok in 0..=2 {
            assert!(mutable_state(Some((REG_DWORD, &dword(ok)))).is_ok(), "{ok}");
        }
        for policy in [3, 4] {
            assert_eq!(
                mutable_state(Some((REG_DWORD, &dword(policy)))),
                Err(StartupError::Unsupported(
                    "this startup task is controlled by policy"
                ))
            );
        }
        assert!(mutable_state(Some((REG_DWORD, &dword(7)))).is_err());
        assert!(mutable_state(None).is_err());
        assert!(mutable_state(Some((REG_DWORD, &[2, 0]))).is_err());
        assert!(mutable_state(Some((REG_QWORD, &2_u64.to_le_bytes()))).is_err());
        assert!(mutable_state(Some((3, &dword(2)))).is_err());
    }

    #[test]
    fn finds_the_right_extension() {
        assert_eq!(
            manifest_task(MANIFEST, "Spotify"),
            Some(ManifestTask {
                executable: Some(r"Sub\SpotifyStartupTask.exe".into())
            })
        );
        assert_eq!(
            manifest_task(MANIFEST, "SpotifyLauncher")
                .unwrap()
                .executable
                .as_deref(),
            Some("Other.exe")
        );
        assert_eq!(manifest_task(MANIFEST, "Missing"), None);
        assert_eq!(
            element_text(MANIFEST, "PublisherDisplayName").as_deref(),
            Some("Spotify AB")
        );
    }

    #[test]
    fn family_name_from_full_name() {
        assert_eq!(
            family_of("SpotifyAB.SpotifyMusic_1.313.2972.0_x64__zpdnekdrzrea0").as_deref(),
            Some("SpotifyAB.SpotifyMusic_zpdnekdrzrea0")
        );
        assert_eq!(family_of("nounderscore"), None);
    }
}
