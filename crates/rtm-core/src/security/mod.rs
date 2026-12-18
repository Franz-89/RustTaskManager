//! Executable trust signals beyond the Authenticode signature.
//!
//! - [`paths`]: whether an image lives in a folder any user-level program can
//!   write to (a common malware location).
//! - [`hash`]: SHA-256 of a file with CNG.
//! - [`secret`]: storing an API key encrypted with DPAPI.
//! - [`json`]: a tiny JSON reader for the VirusTotal answer.
//! - [`virustotal`]: opt-in hash lookup with the user's own API key.

pub mod hash;
pub mod json;
pub mod paths;
pub mod secret;
pub mod virustotal;

pub use hash::{sha256_bytes, sha256_file, sha256_hex};
pub use paths::{KnownFolders, PathRisk, RiskReason, path_risk, path_risk_in};
pub use secret::{load_api_key, save_api_key};
pub use virustotal::{VtClient, VtError, VtReport, VtStats};
