//! COM apartment guard for the worker threads of the startup scans.

use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

/// Keeps COM initialised on this thread; uninitialises on drop only when this guard did
/// the initialisation (a thread already in another apartment mode is used as is).
pub(super) struct ComGuard(bool);

impl ComGuard {
    pub(super) fn new() -> Self {
        // SAFETY: plain COM initialisation of the calling thread; balanced in `drop` when it
        // succeeded (S_OK or S_FALSE).
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self(hr.is_ok())
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: balances the successful CoInitializeEx in `new` on this same thread.
            unsafe { CoUninitialize() };
        }
    }
}
