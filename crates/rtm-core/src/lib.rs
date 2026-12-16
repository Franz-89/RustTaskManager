//! Data collection for RustTaskManager, with no UI dependency.
//!
//! - [`model`]: the shared data types and the published [`model::Snapshot`].
//! - [`nt`]: declarations of the native (`Nt*`) APIs and structures, isolated here
//!   because they are undocumented and may change between Windows versions.
//! - [`process`]: the process list from one `NtQuerySystemInformation` call, and the
//!   differences between two lists.
//! - [`system`]: CPU, memory, disk, network and GPU counters.
//! - [`details`]: expensive per-process facts, computed once in the background.
//! - [`apps`]: windows of each process, "not responding" state, grouping into apps.
//! - [`diagnostics`]: detection of slow-PC causes from the snapshot stream.
//! - [`files`]: which processes use a file (Restart Manager).
//! - [`sampler`]: the sampling thread that publishes snapshots.

pub mod actions;
pub mod apps;
pub mod details;
pub mod diagnostics;
pub mod files;
pub mod model;
pub mod nt;
pub mod ports;
pub mod process;
pub mod rules;
pub mod sampler;
pub mod services;
pub mod sessions;
pub mod startup;
pub mod system;
