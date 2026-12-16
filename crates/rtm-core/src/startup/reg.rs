//! Minimal RAII registry helpers used by the startup sources.

use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS},
    System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_ENUMERATE_SUB_KEYS, KEY_QUERY_VALUE,
        KEY_SET_VALUE, KEY_WOW64_32KEY, REG_BINARY, REG_DWORD, REG_EXPAND_SZ,
        REG_OPTION_NON_VOLATILE, REG_QWORD, REG_SZ, RegCloseKey, RegCreateKeyExW, RegEnumKeyExW,
        RegEnumValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    },
};

/// Registry hive a startup entry lives in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Hive {
    /// `HKEY_CURRENT_USER`.
    CurrentUser,
    /// `HKEY_LOCAL_MACHINE` (changes need administrator rights).
    LocalMachine,
}

impl Hive {
    pub(super) fn root(self) -> HKEY {
        match self {
            Self::CurrentUser => HKEY_CURRENT_USER,
            Self::LocalMachine => HKEY_LOCAL_MACHINE,
        }
    }
}

/// Access mode requested when opening a key.
#[derive(Clone, Copy)]
pub(super) struct Access {
    pub(super) write: bool,
    pub(super) wow64_32: bool,
}

impl Access {
    pub(super) const READ: Self = Self {
        write: false,
        wow64_32: false,
    };
    pub(super) const READ_32: Self = Self {
        write: false,
        wow64_32: true,
    };
    pub(super) const WRITE: Self = Self {
        write: true,
        wow64_32: false,
    };

    fn sam(self) -> u32 {
        let mut sam = KEY_QUERY_VALUE | KEY_ENUMERATE_SUB_KEYS;
        if self.write {
            sam |= KEY_SET_VALUE;
        }
        if self.wow64_32 {
            sam |= KEY_WOW64_32KEY;
        }
        sam
    }
}

/// An open registry key, closed on drop.
pub(super) struct Key(HKEY);

/// A raw registry value.
#[derive(Debug, Clone)]
pub(super) struct RawValue {
    pub(super) kind: u32,
    pub(super) data: Vec<u8>,
}

impl RawValue {
    /// The value as text when it is `REG_SZ` or `REG_EXPAND_SZ`.
    pub(super) fn as_string(&self) -> Option<String> {
        if self.kind != REG_SZ && self.kind != REG_EXPAND_SZ {
            return None;
        }
        let units: Vec<u16> = self
            .data
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .take_while(|&u| u != 0)
            .collect();
        Some(String::from_utf16_lossy(&units))
    }

    /// The value as a number when it is `REG_DWORD` or `REG_QWORD`.
    pub(super) fn as_u64(&self) -> Option<u64> {
        match self.kind {
            REG_DWORD => self
                .data
                .as_array::<4>()
                .map(|b| u64::from(u32::from_le_bytes(*b))),
            REG_QWORD => self.data.as_array::<8>().map(|b| u64::from_le_bytes(*b)),
            _ => None,
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

impl Key {
    /// Opens `subkey` under `root`. The error is the Win32 error code.
    pub(super) fn open(root: HKEY, subkey: &str, access: Access) -> Result<Self, u32> {
        let name = wide(subkey);
        let mut out: HKEY = null_mut();
        // SAFETY: `name` is NUL-terminated and `out` is a valid output location.
        let rc = unsafe { RegOpenKeyExW(root, name.as_ptr(), 0, access.sam(), &mut out) };
        if rc == ERROR_SUCCESS {
            Ok(Self(out))
        } else {
            Err(rc)
        }
    }

    /// Opens `subkey` for writing, creating it when it does not exist.
    pub(super) fn create(root: HKEY, subkey: &str) -> Result<Self, u32> {
        let name = wide(subkey);
        let mut out: HKEY = null_mut();
        // SAFETY: `name` is NUL-terminated and `out` is a valid output location; the class,
        // security attributes and disposition arguments are optional and passed as null.
        let rc = unsafe {
            RegCreateKeyExW(
                root,
                name.as_ptr(),
                0,
                null(),
                REG_OPTION_NON_VOLATILE,
                Access::WRITE.sam(),
                null(),
                &mut out,
                null_mut(),
            )
        };
        if rc == ERROR_SUCCESS {
            Ok(Self(out))
        } else {
            Err(rc)
        }
    }

    /// Reads a value, or `None` when it does not exist or cannot be read.
    pub(super) fn value(&self, name: &str) -> Option<RawValue> {
        self.value_status(name).ok().flatten()
    }

    /// Reads a value: `Ok(None)` when it does not exist, `Err` (the Win32 error) when it
    /// cannot be read.
    pub(super) fn value_status(&self, name: &str) -> Result<Option<RawValue>, u32> {
        let wname = wide(name);
        let mut size = 256u32;
        loop {
            let mut data = vec![0u8; size as usize];
            let mut kind = 0u32;
            let mut len = size;
            // SAFETY: `wname` is NUL-terminated; `data` has `len` writable bytes.
            let rc = unsafe {
                RegQueryValueExW(
                    self.0,
                    wname.as_ptr(),
                    null(),
                    &mut kind,
                    data.as_mut_ptr(),
                    &mut len,
                )
            };
            if rc == ERROR_MORE_DATA {
                size = len.max(size.saturating_mul(2));
                continue;
            }
            if rc == ERROR_FILE_NOT_FOUND {
                return Ok(None);
            }
            if rc != ERROR_SUCCESS {
                return Err(rc);
            }
            data.truncate(len as usize);
            return Ok(Some(RawValue { kind, data }));
        }
    }

    /// Enumerates every value of the key.
    pub(super) fn values(&self) -> Vec<(String, RawValue)> {
        let mut out = Vec::new();
        let mut index = 0u32;
        let mut name = vec![0u16; 16384];
        let mut data = vec![0u8; 4096];
        loop {
            let mut name_len = name.len() as u32;
            let mut data_len = data.len() as u32;
            let mut kind = 0u32;
            // SAFETY: both buffers are writable for the lengths passed.
            let rc = unsafe {
                RegEnumValueW(
                    self.0,
                    index,
                    name.as_mut_ptr(),
                    &mut name_len,
                    null(),
                    &mut kind,
                    data.as_mut_ptr(),
                    &mut data_len,
                )
            };
            if rc == ERROR_NO_MORE_ITEMS {
                break;
            }
            if rc == ERROR_MORE_DATA {
                data.resize((data_len as usize).max(data.len() * 2), 0);
                continue;
            }
            if rc != ERROR_SUCCESS {
                break;
            }
            index += 1;
            out.push((
                String::from_utf16_lossy(&name[..name_len as usize]),
                RawValue {
                    kind,
                    data: data[..data_len as usize].to_vec(),
                },
            ));
        }
        out
    }

    /// Enumerates the names of the subkeys.
    pub(super) fn subkeys(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut index = 0u32;
        let mut name = vec![0u16; 512];
        loop {
            let mut len = name.len() as u32;
            // SAFETY: `name` is writable for `len` UTF-16 units.
            let rc = unsafe {
                RegEnumKeyExW(
                    self.0,
                    index,
                    name.as_mut_ptr(),
                    &mut len,
                    null(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            };
            if rc != ERROR_SUCCESS {
                break;
            }
            index += 1;
            out.push(String::from_utf16_lossy(&name[..len as usize]));
        }
        out
    }

    /// Writes a raw value. The error is the Win32 error code.
    pub(super) fn set(&self, name: &str, kind: u32, data: &[u8]) -> Result<(), u32> {
        let wname = wide(name);
        // SAFETY: `wname` is NUL-terminated and `data` is valid for its length.
        let rc = unsafe {
            RegSetValueExW(
                self.0,
                wname.as_ptr(),
                0,
                kind,
                data.as_ptr(),
                data.len() as u32,
            )
        };
        if rc == ERROR_SUCCESS { Ok(()) } else { Err(rc) }
    }

    /// Writes a `REG_BINARY` value.
    pub(super) fn set_binary(&self, name: &str, data: &[u8]) -> Result<(), u32> {
        self.set(name, REG_BINARY, data)
    }

    /// Deletes a value. The error is the Win32 error code.
    pub(super) fn delete_value(&self, name: &str) -> Result<(), u32> {
        let wname = wide(name);
        // SAFETY: `wname` is NUL-terminated.
        let rc = unsafe {
            windows_sys::Win32::System::Registry::RegDeleteValueW(self.0, wname.as_ptr())
        };
        if rc == ERROR_SUCCESS { Ok(()) } else { Err(rc) }
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: the handle was returned by a successful open/create and is closed once.
        unsafe { RegCloseKey(self.0) };
    }
}
