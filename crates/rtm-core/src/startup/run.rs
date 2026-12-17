//! `Run`/`RunOnce` registry keys and the Startup folders.

use super::{
    Part, SourceFailure, StartupEntry, StartupError, StartupSource, StartupState,
    approved::{self, ApprovedKind},
    cmdline,
    com::ComGuard,
    make_id,
    meta::MetaCache,
    reg::{Access, Hive, Key},
};
use std::{
    path::{Path, PathBuf},
    ptr::null_mut,
    sync::Arc,
};
use windows::{
    Win32::{
        Storage::FileSystem::WIN32_FIND_DATAW,
        System::Com::{
            CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree, IPersistFile, STGM_READ,
        },
        UI::Shell::{IShellLinkW, ShellLink},
    },
    core::{Interface, PCWSTR},
};
use windows_sys::Win32::UI::Shell::{
    FOLDERID_CommonStartup, FOLDERID_Startup, SHGetKnownFolderPath,
};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_ONCE: &str = r"Software\Microsoft\Windows\CurrentVersion\RunOnce";

/// Lists the Run/RunOnce values and Startup folder files.
pub(super) fn list() -> Part {
    let mut part = Part::default();
    let mut cache = MetaCache::default();
    run_keys(&mut part, &mut cache);
    let _com = ComGuard::new();
    for common in [false, true] {
        startup_folder(common, &mut part, &mut cache);
    }
    part
}

fn run_keys(part: &mut Part, cache: &mut MetaCache) {
    let hkcu_approved = approved::read_all(Hive::CurrentUser, ApprovedKind::Run);
    let hklm_approved = approved::read_all(Hive::LocalMachine, ApprovedKind::Run);
    let hklm32_approved = approved::read_all(Hive::LocalMachine, ApprovedKind::Run32);
    // (hive, wow64, once, subkey, approved map)
    let sets = [
        (Hive::CurrentUser, false, false, RUN, &hkcu_approved),
        (Hive::CurrentUser, false, true, RUN_ONCE, &hkcu_approved),
        (Hive::LocalMachine, false, false, RUN, &hklm_approved),
        (Hive::LocalMachine, false, true, RUN_ONCE, &hklm_approved),
        (Hive::LocalMachine, true, false, RUN, &hklm32_approved),
        (Hive::LocalMachine, true, true, RUN_ONCE, &hklm32_approved),
    ];
    for (hive, wow64, once, subkey, approved_map) in sets {
        let access = if wow64 { Access::READ_32 } else { Access::READ };
        let key = match Key::open(hive.root(), subkey, access) {
            Ok(k) => k,
            Err(2) => continue,
            Err(code) => {
                part.failures.push(SourceFailure {
                    source: "Run",
                    message: format!("{subkey}: error {code}"),
                });
                continue;
            }
        };
        for (name, value) in key.values() {
            let Some(command) = value.as_string() else {
                continue;
            };
            if name.is_empty() || command.trim().is_empty() {
                continue;
            }
            let state = if once {
                StartupState::Enabled
            } else {
                approved_map
                    .get(&name.to_lowercase())
                    .copied()
                    .unwrap_or(StartupState::Enabled)
            };
            let image = cmdline::resolve_image(&command);
            let meta = image.as_deref().map(|p| cache.get(p)).unwrap_or_default();
            let source = StartupSource::RunKey {
                hive,
                wow64,
                once,
                value_name: Arc::from(name.as_str()),
            };
            part.entries.push(StartupEntry {
                id: make_id(&source),
                name: meta.description.unwrap_or_else(|| Arc::from(name.as_str())),
                command: Arc::from(command.as_str()),
                image,
                publisher: meta.company,
                source,
                state,
                needs_admin: hive == Hive::LocalMachine,
            });
        }
    }
}

/// Frees a `CoTaskMem` string on drop, whatever the shell call reported.
struct TaskMemString(*mut u16);

impl Drop for TaskMemString {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the pointer was returned by the shell in a CoTaskMem allocation and is
            // freed once, here.
            unsafe { CoTaskMemFree(Some(self.0.cast_const().cast())) };
        }
    }
}

fn known_folder(id: &windows_sys::core::GUID) -> Option<PathBuf> {
    let mut out = TaskMemString(null_mut());
    // SAFETY: `id` is a valid KNOWNFOLDERID; `out.0` receives a CoTaskMem string (the shell
    // documents that it must be freed even when the call fails).
    let hr = unsafe { SHGetKnownFolderPath(id, 0, null_mut(), &mut out.0) };
    if hr < 0 || out.0.is_null() {
        return None;
    }
    // SAFETY: on success `out.0` is a valid NUL-terminated UTF-16 string, freed on drop.
    let path = unsafe {
        let mut len = 0;
        while *out.0.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(out.0, len))
    };
    Some(PathBuf::from(path))
}

/// The value data of a Run value now: `None` when the value (or its key) is gone.
pub(super) fn current_run_command(
    hive: Hive,
    wow64: bool,
    value_name: &str,
) -> Result<Option<String>, StartupError> {
    let access = if wow64 { Access::READ_32 } else { Access::READ };
    let key = match Key::open(hive.root(), RUN, access) {
        Ok(key) => key,
        Err(2) => return Ok(None),
        Err(code) => return Err(StartupError::from_win32(code)),
    };
    let value = key
        .value_status(value_name)
        .map_err(StartupError::from_win32)?;
    Ok(value.and_then(|v| v.as_string()))
}

/// The command of a Startup folder file now, as the list builds it; `None` when the file is
/// gone. COM must be initialised on the calling thread.
pub(super) fn current_folder_command(file: &Path) -> Option<String> {
    file.is_file().then(|| startup_file_command(file).0)
}

/// The command line and image of a Startup folder file (a shortcut is followed).
fn startup_file_command(file: &Path) -> (String, Option<PathBuf>) {
    let is_lnk = file
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("lnk"));
    if is_lnk {
        match resolve_shortcut(file) {
            Some((target, args)) => {
                let command = if args.is_empty() {
                    format!("\"{target}\"")
                } else {
                    format!("\"{target}\" {args}")
                };
                let image = cmdline::resolve_image(&format!("\"{target}\""));
                (command, image)
            }
            None => (file.display().to_string(), Some(file.to_path_buf())),
        }
    } else {
        (file.display().to_string(), Some(file.to_path_buf()))
    }
}

fn startup_folder(common: bool, part: &mut Part, cache: &mut MetaCache) {
    let id = if common {
        &FOLDERID_CommonStartup
    } else {
        &FOLDERID_Startup
    };
    let Some(dir) = known_folder(id) else {
        part.failures.push(SourceFailure {
            source: "Startup folder",
            message: "folder path unavailable".into(),
        });
        return;
    };
    let Ok(read) = std::fs::read_dir(&dir) else {
        return;
    };
    let hive = if common {
        Hive::LocalMachine
    } else {
        Hive::CurrentUser
    };
    let states = approved::read_all(hive, ApprovedKind::StartupFolder);
    for item in read.flatten() {
        let file = item.path();
        let Some(file_name) = file.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        if !file.is_file() || file_name.eq_ignore_ascii_case("desktop.ini") {
            continue;
        }
        let (command, image) = startup_file_command(&file);
        let meta = image.as_deref().map(|p| cache.get(p)).unwrap_or_default();
        let stem = file
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| file_name.clone());
        let state = states
            .get(&file_name.to_lowercase())
            .copied()
            .unwrap_or(StartupState::Enabled);
        let source = StartupSource::StartupFolder { common, file };
        part.entries.push(StartupEntry {
            id: make_id(&source),
            name: meta.description.unwrap_or_else(|| Arc::from(stem.as_str())),
            command: Arc::from(command.as_str()),
            image,
            publisher: meta.company,
            source,
            state,
            needs_admin: common,
        });
    }
}

/// Target and arguments of a `.lnk` file, `None` when it cannot be read or has no
/// file-system target (e.g. packaged-app shortcuts).
fn resolve_shortcut(lnk: &Path) -> Option<(String, String)> {
    let wide: Vec<u16> = lnk
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(Some(0))
        .collect();
    // SAFETY: COM is initialised on this thread by the caller (`ComGuard`).
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let file: IPersistFile = link.cast().ok()?;
        file.Load(PCWSTR(wide.as_ptr()), STGM_READ).ok()?;
        let mut path = [0u16; 1024];
        let mut data = WIN32_FIND_DATAW::default();
        // SLGP_RAWPATH (4): do not expand environment variables; `resolve_image` does.
        link.GetPath(&mut path, &mut data, 4).ok()?;
        let mut args = [0u16; 2048];
        let _ = link.GetArguments(&mut args);
        let to_string = |buf: &[u16]| {
            let n = buf.iter().position(|&u| u == 0).unwrap_or(buf.len());
            String::from_utf16_lossy(&buf[..n])
        };
        let target = to_string(&path);
        if target.is_empty() {
            return None;
        }
        Some((target, to_string(&args)))
    }
}
