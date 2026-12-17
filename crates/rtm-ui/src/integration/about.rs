//! Native TaskDialog "About" window showing app metadata and live self resource usage
//! (private bytes and CPU percentage).

use super::show_info_dialog;
use crate::{
    format::NumberFormat,
    strings::{Key, Language},
};
use std::mem::size_of;
use windows_sys::Win32::{
    Foundation::HWND,
    System::{
        ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
        Threading::GetCurrentProcess,
    },
};

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const APP_LICENSE: &str = env!("CARGO_PKG_LICENSE");

/// Reads the current process's private memory usage (`PrivateUsage`, in bytes) right now.
pub fn current_process_private_bytes() -> Option<u64> {
    let mut counters = PROCESS_MEMORY_COUNTERS_EX {
        cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..Default::default()
    };
    // SAFETY: GetCurrentProcess returns a valid pseudo-handle; `PROCESS_MEMORY_COUNTERS_EX`
    // is layout-compatible with `PROCESS_MEMORY_COUNTERS` as documented by Win32 GetProcessMemoryInfo.
    let ok = unsafe {
        GetProcessMemoryInfo(
            GetCurrentProcess(),
            (&mut counters as *mut PROCESS_MEMORY_COUNTERS_EX).cast(),
            size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        )
    };
    (ok != 0).then_some(counters.PrivateUsage as u64)
}

/// Formats the About dialog body text with version, license, and measured self resource use.
pub fn format_about_content(
    version: &str,
    license: &str,
    private_bytes: Option<u64>,
    cpu_percent: Option<f32>,
    language: Language,
    numbers: &NumberFormat,
) -> String {
    let mem_str = private_bytes.map_or_else(
        || language.get(Key::Unavailable).to_owned(),
        |bytes| numbers.memory(bytes),
    );
    let cpu_str = cpu_percent.map_or_else(
        || language.get(Key::Unavailable).to_owned(),
        |pct| numbers.percent(f64::from(pct)),
    );
    format!(
        "{}: {version}\n{}: {license}\n\n{}:\n  {}: {mem_str}\n  {}: {cpu_str}",
        language.get(Key::Version),
        language.get(Key::AboutLicense),
        language.get(Key::AboutSelfUsage),
        language.get(Key::AboutPrivateMemory),
        language.get(Key::Cpu),
    )
}

/// Shows the native About TaskDialog with live resource measurements for this process.
pub fn show_about_dialog(
    owner: HWND,
    cpu_percent: Option<f32>,
    language: Language,
    numbers: &NumberFormat,
) {
    let private_bytes = current_process_private_bytes();
    let title = format!("{} {}", language.get(Key::About), language.get(Key::Title));
    let instruction = format!("{} {APP_VERSION}", language.get(Key::Title));
    let content = format_about_content(
        APP_VERSION,
        APP_LICENSE,
        private_bytes,
        cpu_percent,
        language,
        numbers,
    );
    show_info_dialog(owner, &title, &instruction, &content);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_current_process_private_memory() {
        let bytes = current_process_private_bytes().expect("GetProcessMemoryInfo should succeed");
        assert!(bytes > 0, "private bytes should be positive");
    }

    #[test]
    fn formats_about_body_with_version_license_and_usage() {
        let fmt = NumberFormat::current(Language::English);
        let text = format_about_content(
            "0.1.0",
            "MIT OR Apache-2.0",
            Some(15 * 1024 * 1024),
            Some(0.3),
            Language::English,
            &fmt,
        );
        assert!(text.contains("0.1.0"));
        assert!(text.contains("MIT OR Apache-2.0"));
        assert!(text.contains("15 MB"));
        assert!(text.contains("0.3%") || text.contains("0,3%"));
    }
}
