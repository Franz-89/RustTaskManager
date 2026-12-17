//! Checks the version resource embedded in the built `rtm.exe`.

#![cfg(all(windows, target_env = "msvc"))]

use std::path::Path;

#[test]
fn binary_carries_package_version() {
    let version = rtm_core::details::file_version(Path::new(env!("CARGO_BIN_EXE_rtm")));
    // Same rule as build.rs: numeric major.minor.patch prefix, then ".0".
    let numeric: Vec<&str> = env!("CARGO_PKG_VERSION")
        .split(['.', '-', '+'])
        .take(3)
        .collect();
    assert_eq!(version, Some(format!("{}.0", numeric.join("."))));
}
