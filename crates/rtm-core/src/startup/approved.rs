//! The `StartupApproved` mechanism used by Windows Task Manager and Settings to
//! enable or disable startup entries without deleting them.
//!
//! Location: `HKCU|HKLM\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\<kind>`
//! where `<kind>` is `Run` (Run key of the native registry view), `Run32` (HKLM
//! `WOW6432Node` Run key) or `StartupFolder` (files of the Startup folders). The value name
//! is the Run value name or the startup file name (with its extension, e.g. `AnyDesk.lnk`).
//! The hive is the one the entry lives in: HKCU for per-user entries, HKLM for machine-wide
//! ones (changing those needs administrator rights). Values observed on a Windows 10
//! machine: HKLM `Run` entries are tracked under HKLM, not HKCU.
//!
//! Data is a `REG_BINARY` of at least 12 bytes (Windows writes exactly 12):
//!
//! - bytes 0..4: a little-endian flag word whose low byte is the state. Bit 0 clear means
//!   enabled (`0x02`, also `0x06`), bit 0 set means disabled (`0x03`, also `0x07`). Other
//!   bits (e.g. `0x04`) are set by Windows for reasons that are not documented; they are
//!   preserved when toggling.
//! - bytes 4..12: the `FILETIME` at which the entry was disabled; all zero when enabled
//!   (a few disabled entries written by other tools also have zeros).
//!
//! Longer records keep every byte beyond the 12th; a value of another type or a shorter
//! one is refused instead of being rewritten. A missing value means enabled. Task Manager writes `02 00 00 00` + zeros when enabling and
//! `03 00 00 00` + the current `FILETIME` when disabling.

use super::{
    StartupError, StartupState,
    reg::{Access, Hive, Key},
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use windows_sys::Win32::System::Registry::REG_BINARY;

const APPROVED_ROOT: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";
/// Length of a `StartupApproved` value.
pub(super) const APPROVED_LEN: usize = 12;
/// 100 ns intervals between 1601-01-01 and 1970-01-01.
const FILETIME_UNIX_EPOCH: u64 = 116_444_736_000_000_000;

/// Which `StartupApproved` subkey tracks an entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ApprovedKind {
    Run,
    Run32,
    StartupFolder,
}

impl ApprovedKind {
    fn subkey(self) -> &'static str {
        match self {
            Self::Run => "Run",
            Self::Run32 => "Run32",
            Self::StartupFolder => "StartupFolder",
        }
    }
}

fn path(kind: ApprovedKind) -> String {
    format!(r"{APPROVED_ROOT}\{}", kind.subkey())
}

/// Interprets a raw `StartupApproved` value.
pub(super) fn parse(data: &[u8]) -> StartupState {
    let Some(&flags) = data.first() else {
        return StartupState::Enabled;
    };
    if flags & 1 == 0 {
        return StartupState::Enabled;
    }
    let since = data
        .get(4..12)
        .and_then(|b| <[u8; 8]>::try_from(b).ok())
        .map(u64::from_le_bytes)
        .and_then(filetime_to_system_time);
    StartupState::Disabled { since }
}

/// Builds the new value for `enabled`. Every byte of `old` is kept except the disabled flag
/// (bit 0 of byte 0) and the FILETIME (bytes 4..12): the time of `now` when disabling,
/// zeros when enabling. A shorter `old` is zero-extended to 12 bytes.
pub(super) fn format(old: Option<&[u8]>, enabled: bool, now: SystemTime) -> Vec<u8> {
    let mut out = match old {
        Some(old) => old.to_vec(),
        None => vec![0x02],
    };
    if out.len() < APPROVED_LEN {
        out.resize(APPROVED_LEN, 0);
    }
    if enabled {
        out[0] &= !1;
        out[4..APPROVED_LEN].fill(0);
    } else {
        out[0] |= 1;
        out[4..APPROVED_LEN].copy_from_slice(&system_time_to_filetime(now).to_le_bytes());
    }
    out
}

/// The value to write for `enabled`, given what is stored: nothing (the Task Manager
/// layout), or a `REG_BINARY` of at least 12 bytes. Anything else is not understood and
/// is refused rather than overwritten.
pub(super) fn plan(
    old: Option<(u32, &[u8])>,
    enabled: bool,
    now: SystemTime,
) -> Result<Vec<u8>, StartupError> {
    match old {
        None => Ok(format(None, enabled, now)),
        Some((REG_BINARY, data)) if data.len() >= APPROVED_LEN => {
            Ok(format(Some(data), enabled, now))
        }
        Some(_) => Err(StartupError::Unsupported(
            "the StartupApproved record has an unsupported format",
        )),
    }
}

fn filetime_to_system_time(ft: u64) -> Option<SystemTime> {
    let since_unix = ft.checked_sub(FILETIME_UNIX_EPOCH)?;
    if ft == 0 {
        return None;
    }
    Some(UNIX_EPOCH + Duration::from_nanos(since_unix.saturating_mul(100)))
}

fn system_time_to_filetime(t: SystemTime) -> u64 {
    let ticks = t
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| (d.as_nanos() / 100) as u64);
    ticks + FILETIME_UNIX_EPOCH
}

/// Reads every value of `hive`'s `StartupApproved\<kind>` at once (names lowercased).
pub(super) fn read_all(
    hive: Hive,
    kind: ApprovedKind,
) -> std::collections::HashMap<String, StartupState> {
    Key::open(hive.root(), &path(kind), Access::READ)
        .map(|k| {
            k.values()
                .into_iter()
                .map(|(n, v)| (n.to_lowercase(), parse(&v.data)))
                .collect()
        })
        .unwrap_or_default()
}

/// Writes the enabled/disabled state of `name`.
pub(super) fn write(
    hive: Hive,
    kind: ApprovedKind,
    name: &str,
    enabled: bool,
) -> Result<(), StartupError> {
    let key = match Key::open(hive.root(), &path(kind), Access::WRITE) {
        Ok(k) => k,
        Err(2) => Key::create(hive.root(), &path(kind)).map_err(StartupError::from_win32)?,
        Err(e) => return Err(StartupError::from_win32(e)),
    };
    let old = key.value_status(name).map_err(StartupError::from_win32)?;
    let new = plan(
        old.as_ref().map(|v| (v.kind, v.data.as_slice())),
        enabled,
        SystemTime::now(),
    )?;
    key.set_binary(name, &new).map_err(StartupError::from_win32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_enabled_variants() {
        assert_eq!(
            parse(&[0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
            StartupState::Enabled
        );
        assert_eq!(
            parse(&[0x06, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
            StartupState::Enabled
        );
        assert_eq!(parse(&[]), StartupState::Enabled);
    }

    #[test]
    fn parses_disabled_with_time() {
        // Value observed on a real machine.
        let data = [
            0x03, 0, 0, 0, 0x8f, 0x74, 0x52, 0x56, 0x89, 0x00, 0xdd, 0x01,
        ];
        let StartupState::Disabled { since } = parse(&data) else {
            panic!("expected disabled");
        };
        let secs = since.unwrap().duration_since(UNIX_EPOCH).unwrap().as_secs();
        // 0x01dd0089_5652748f is in 2024.
        assert!((1_700_000_000..1_800_000_000).contains(&secs), "{secs}");
        assert_eq!(
            parse(&[0x07, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
            StartupState::Disabled { since: None }
        );
    }

    #[test]
    fn toggling_keeps_unknown_bits() {
        let now = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let disabled = format(Some(&[0x06, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]), false, now);
        assert_eq!(disabled[0], 0x07);
        assert_ne!(&disabled[4..], &[0u8; 8]);
        assert_eq!(
            parse(&disabled),
            StartupState::Disabled { since: Some(now) }
        );
        let enabled = format(Some(&disabled), true, now);
        assert_eq!(enabled[0], 0x06);
        assert_eq!(&enabled[4..], &[0u8; 8]);
    }

    #[test]
    fn creates_task_manager_layout_when_missing() {
        let now = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        assert_eq!(
            format(None, true, now),
            [2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(format(None, false, now)[0], 3);
    }

    #[test]
    fn longer_records_keep_their_extra_bytes_and_unknown_bits() {
        let now = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let old: Vec<u8> = vec![
            0x06, 0xAA, 0xBB, 0xCC, 1, 2, 3, 4, 5, 6, 7, 8, 0xDE, 0xAD, 0xBE,
        ];
        let disabled = plan(Some((REG_BINARY, &old)), false, now).unwrap();
        assert_eq!(disabled.len(), old.len());
        assert_eq!(disabled[0], 0x07);
        assert_eq!(&disabled[1..4], &old[1..4]);
        assert_eq!(&disabled[12..], &old[12..]);
        assert_eq!(
            &disabled[4..12],
            &system_time_to_filetime(now).to_le_bytes()
        );
        let enabled = plan(Some((REG_BINARY, &disabled)), true, now).unwrap();
        assert_eq!(enabled[0], 0x06);
        assert_eq!(&enabled[4..12], &[0u8; 8]);
        assert_eq!(&enabled[1..4], &old[1..4]);
        assert_eq!(&enabled[12..], &old[12..]);
    }

    #[test]
    fn unsupported_records_are_refused() {
        let now = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        // Wrong type, or shorter than the 12-byte layout.
        assert!(plan(Some((4, &[2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])), true, now).is_err());
        assert!(plan(Some((REG_BINARY, &[2, 0, 0, 0])), false, now).is_err());
        assert!(plan(Some((REG_BINARY, &[])), false, now).is_err());
        assert!(plan(None, false, now).is_ok());
    }
}
