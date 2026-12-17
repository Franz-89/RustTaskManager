//! Checks the version resource embedded in the built `rtm.exe`.

#![cfg(windows)]

use std::path::Path;

#[test]
fn binary_carries_package_version() {
    let version = rtm_core::details::file_version(Path::new(env!("CARGO_BIN_EXE_rtm")));
    assert_eq!(version, Some(format!("{}.0", env!("CARGO_PKG_VERSION"))));
}
