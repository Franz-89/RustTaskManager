//! Opt-in update check and verified executable download from GitHub releases.
//!
//! The release check sends one `GET` to `api.github.com`, with a generic `User-Agent`
//! (`RustTaskManager/<version>`) and no other identifying data. Checks never download
//! binaries: only the executable is downloaded, and only on request of the update helper.
//! Releases are published in this (public) source repository. While it has no release,
//! GitHub answers 404, reported as [`UpdateError::NotAvailable`].

use std::{fmt, io};

use crate::{
    net::http_get,
    security::{json::Json, sha256_bytes},
};

/// The repository that hosts the releases. Change the name here only.
macro_rules! releases_repo {
    () => {
        "Franz-89/RustTaskManager"
    };
}

/// The API host.
pub const HOST: &str = "api.github.com";
/// The "latest release" endpoint of the releases repository.
pub const PATH: &str = concat!("/repos/", releases_repo!(), "/releases/latest");
/// The daily check is repeated at most this often (seconds).
pub const CHECK_INTERVAL_SECS: u64 = 24 * 60 * 60;
const MAX_BODY: usize = 1024 * 1024;
/// The only place a release link may point to.
const URL_PREFIX: &str = concat!("https://github.com/", releases_repo!(), "/");
/// The only prefix accepted for release asset downloads.
pub const DOWNLOAD_PREFIX: &str = concat!(
    "https://github.com/",
    releases_repo!(),
    "/releases/download/"
);
/// Maximum size of a downloaded executable (16 MiB).
pub const MAX_EXE_BYTES: usize = 16 * 1024 * 1024;

/// A downloadable file attached to a GitHub release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asset {
    pub name: String,
    pub url: String,
    pub size: u64,
    pub sha256: Option<[u8; 32]>,
}

/// The latest published release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    /// The tag without a leading `v` (for example `1.2.0`).
    pub version: String,
    /// The release page (`html_url`), always under the releases repository.
    pub url: String,
    /// Attached release assets.
    pub assets: Vec<Asset>,
}

/// The result of a successful check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    UpToDate,
    Newer(Release),
}

/// Why a check produced no answer.
#[derive(Debug)]
pub enum UpdateError {
    /// No release information is public (HTTP 404, for example no release published yet).
    NotAvailable,
    /// Another HTTP status.
    Status(u16),
    /// No connection, TLS or proxy failure.
    Network(io::Error),
    /// The answer was not a release document.
    BadResponse(String),
    /// No verified executable asset matches this build's architecture.
    NoAsset,
    /// The downloaded executable's SHA-256 does not match the release metadata.
    DigestMismatch,
    /// The downloaded asset is not a Windows executable (missing `MZ` header).
    NotExecutable,
    /// The latest published version no longer matches the version the user accepted.
    VersionChanged(String),
}

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAvailable => f.write_str("no release information available"),
            Self::Status(code) => write!(f, "HTTP status {code}"),
            Self::Network(error) => write!(f, "{error}"),
            Self::BadResponse(reason) => write!(f, "unexpected answer: {reason}"),
            Self::NoAsset => f.write_str("no verified executable asset for this architecture"),
            Self::DigestMismatch => {
                f.write_str("downloaded file digest does not match release metadata")
            }
            Self::NotExecutable => f.write_str("downloaded asset is not a Windows executable"),
            Self::VersionChanged(version) => write!(f, "latest release changed to {version}"),
        }
    }
}

/// Numeric parts of a version: a leading `v` and anything after `-` or `+` (pre-release and
/// build metadata) are dropped. `None` when there is no leading number.
pub fn parse_version(text: &str) -> Option<Vec<u64>> {
    let text = text.trim();
    let text = text.strip_prefix(['v', 'V']).unwrap_or(text);
    let core = text.split(['-', '+']).next().unwrap_or("");
    let parts: Option<Vec<u64>> = core.split('.').map(|part| part.parse().ok()).collect();
    parts.filter(|parts| !parts.is_empty())
}

/// Whether `candidate` is a strictly higher version than `current` (missing parts count as 0;
/// a pre-release of the same numbers is not newer). Unparsable input is never newer.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    let (Some(mut a), Some(mut b)) = (parse_version(candidate), parse_version(current)) else {
        return false;
    };
    let len = a.len().max(b.len());
    a.resize(len, 0);
    b.resize(len, 0);
    a > b
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn parse_sha256_digest(text: &str) -> Option<[u8; 32]> {
    let hex = text.strip_prefix("sha256:")?;
    let (pairs, remainder) = hex.as_bytes().as_chunks::<2>();
    if !remainder.is_empty() || pairs.len() != 32 {
        return None;
    }
    let mut out = [0_u8; 32];
    for (slot, &[hi, lo]) in out.iter_mut().zip(pairs) {
        *slot = (hex_nibble(hi)? << 4) | hex_nibble(lo)?;
    }
    Some(out)
}

fn parse_assets(json: &Json) -> Vec<Asset> {
    let Some(Json::Array(items)) = json.get("assets") else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let name = item.get("name").and_then(Json::as_str)?;
            let url = item.get("browser_download_url").and_then(Json::as_str)?;
            let size = item.get("size").and_then(Json::as_u64)?;
            let sha256 = item
                .get("digest")
                .and_then(Json::as_str)
                .and_then(parse_sha256_digest);
            Some(Asset {
                name: name.to_owned(),
                url: url.to_owned(),
                size,
                sha256,
            })
        })
        .collect()
}

/// Architecture tag used in release asset names (`"arm64"` or `"x64"`).
pub fn current_arch() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x64"
    }
}

/// Expected executable asset name for a release version (without leading `v`) and architecture.
pub fn exe_asset_name(version: &str, arch: &str) -> String {
    let version = version.trim().trim_start_matches(['v', 'V']);
    format!("RustTaskManager-{version}-{arch}.exe")
}

fn is_valid_download_url(url: &str) -> bool {
    let Some(remainder) = url.strip_prefix(DOWNLOAD_PREFIX) else {
        return false;
    };
    !remainder.is_empty()
        && !remainder.chars().any(|c| c.is_control() || c == ' ')
        && !remainder.contains("..")
        && !remainder.contains(['?', '#', '\\', '%'])
}

/// Selects the verified executable asset for `arch` from `release`.
pub fn exe_asset<'a>(release: &'a Release, arch: &str) -> Result<&'a Asset, UpdateError> {
    let expected = exe_asset_name(&release.version, arch);
    release
        .assets
        .iter()
        .find(|asset| {
            asset.name == expected
                && is_valid_download_url(&asset.url)
                && asset.sha256.is_some()
                && asset.size <= MAX_EXE_BYTES as u64
        })
        .ok_or(UpdateError::NoAsset)
}

/// Verifies that downloaded executable bytes match `expected` SHA-256 and start with `MZ`.
pub fn verify_exe(bytes: &[u8], expected: &[u8; 32]) -> Result<(), UpdateError> {
    if sha256_bytes(bytes) != *expected {
        return Err(UpdateError::DigestMismatch);
    }
    if !bytes.starts_with(b"MZ") {
        return Err(UpdateError::NotExecutable);
    }
    Ok(())
}

fn split_https_url(url: &str) -> Option<(&str, &str)> {
    let rest = url.strip_prefix("https://")?;
    let slash = rest.find('/')?;
    let (host, path) = rest.split_at(slash);
    if host.is_empty() {
        return None;
    }
    Some((host, path))
}

/// Reads `tag_name`, `html_url`, and `assets` from the release document.
pub fn parse_release(body: &str) -> Result<Release, UpdateError> {
    let json = Json::parse(body).map_err(UpdateError::BadResponse)?;
    let tag = json
        .get("tag_name")
        .and_then(Json::as_str)
        .ok_or_else(|| UpdateError::BadResponse("missing tag_name".into()))?;
    let url = json
        .get("html_url")
        .and_then(Json::as_str)
        .ok_or_else(|| UpdateError::BadResponse("missing html_url".into()))?;
    if !url.starts_with(URL_PREFIX) || url.chars().any(|c| c.is_control() || c == ' ') {
        return Err(UpdateError::BadResponse("unexpected html_url".into()));
    }
    let version = tag.trim().trim_start_matches(['v', 'V']).to_owned();
    if parse_version(&version).is_none() {
        return Err(UpdateError::BadResponse("unexpected tag_name".into()));
    }
    let assets = parse_assets(&json);
    Ok(Release {
        version,
        url: url.to_owned(),
        assets,
    })
}

fn parse_response(status: u16, body: &[u8]) -> Result<Release, UpdateError> {
    match status {
        200 => {}
        404 => return Err(UpdateError::NotAvailable),
        other => return Err(UpdateError::Status(other)),
    }
    let text = std::str::from_utf8(body).map_err(|e| UpdateError::BadResponse(e.to_string()))?;
    parse_release(text)
}

fn outcome_for(release: Release, current: &str) -> Outcome {
    if is_newer(&release.version, current) {
        Outcome::Newer(release)
    } else {
        Outcome::UpToDate
    }
}

/// Turns an HTTP answer into the outcome for the running `current` version.
pub fn evaluate(status: u16, body: &[u8], current: &str) -> Result<Outcome, UpdateError> {
    Ok(outcome_for(parse_response(status, body)?, current))
}

/// Fetches the latest published release document (blocking; call it on a worker thread).
pub fn fetch_latest(current: &str) -> Result<Release, UpdateError> {
    let agent = format!("RustTaskManager/{current}");
    let (status, body) = http_get(
        HOST,
        PATH,
        &agent,
        &[("accept", "application/vnd.github+json")],
        MAX_BODY,
    )
    .map_err(UpdateError::Network)?;
    parse_response(status, &body)
}

/// Performs the request (blocking; call it on a worker thread).
pub fn check(current: &str) -> Result<Outcome, UpdateError> {
    Ok(outcome_for(fetch_latest(current)?, current))
}

fn check_download_status(status: u16) -> Result<(), UpdateError> {
    match status {
        200 => Ok(()),
        404 => Err(UpdateError::NoAsset),
        other => Err(UpdateError::Status(other)),
    }
}

/// Downloads and verifies an executable asset in memory (blocking; call it on a worker thread).
pub fn download_exe(asset: &Asset, current: &str) -> Result<Vec<u8>, UpdateError> {
    let expected = asset.sha256.ok_or(UpdateError::NoAsset)?;
    if !is_valid_download_url(&asset.url) || asset.size > MAX_EXE_BYTES as u64 {
        return Err(UpdateError::NoAsset);
    }
    let (host, path) = split_https_url(&asset.url)
        .ok_or_else(|| UpdateError::BadResponse("invalid download URL".into()))?;
    let agent = format!("RustTaskManager/{current}");
    let (status, body) =
        http_get(host, path, &agent, &[], MAX_EXE_BYTES).map_err(UpdateError::Network)?;
    check_download_status(status)?;
    verify_exe(&body, &expected)?;
    Ok(body)
}

/// Whether the daily check is due, given the Unix time of the last one (0 = never).
pub fn is_due(last_check_secs: u64, now_secs: u64) -> bool {
    last_check_secs == 0
        || now_secs < last_check_secs
        || now_secs - last_check_secs >= CHECK_INTERVAL_SECS
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{"url":"https://api.github.com/repos/Franz-89/RustTaskManager/releases/1",
        "html_url":"https://github.com/Franz-89/RustTaskManager/releases/tag/v1.2.0",
        "tag_name":"v1.2.0","name":"1.2.0","draft":false,"prerelease":false,
        "assets":[
            {"name":"RustTaskManager-1.2.0-x64.zip","size":123},
            {"name":"RustTaskManager-1.2.0-x64.exe",
             "browser_download_url":"https://github.com/Franz-89/RustTaskManager/releases/download/v1.2.0/RustTaskManager-1.2.0-x64.exe",
             "size":2048000,
             "digest":"sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"},
            {"name":"RustTaskManager-1.2.0-arm64.exe",
             "browser_download_url":"https://github.com/Franz-89/RustTaskManager/releases/download/v1.2.0/RustTaskManager-1.2.0-arm64.exe",
             "size":2048000}
        ]}"#;

    #[test]
    fn parses_versions() {
        assert_eq!(parse_version("v1.2.3"), Some(vec![1, 2, 3]));
        assert_eq!(parse_version("0.10"), Some(vec![0, 10]));
        assert_eq!(parse_version("1.2.3-rc.1+abc"), Some(vec![1, 2, 3]));
        assert_eq!(parse_version("nightly"), None);
        assert_eq!(parse_version(""), None);
        assert_eq!(parse_version("1..2"), None);
    }

    #[test]
    fn compares_numeric_parts_not_text() {
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(is_newer("v1.0.1", "1.0.0"));
        assert!(is_newer("1.0.0.1", "1.0.0"));
        assert!(!is_newer("1.0", "1.0.0"));
        assert!(!is_newer("1.0.0", "1.0.0"));
        assert!(!is_newer("0.0.9", "0.1.0"));
        assert!(!is_newer("garbage", "1.0.0"));
        assert!(!is_newer("2.0.0", "garbage"));
        assert!(!is_newer("1.0.0-rc.1", "1.0.0"));
    }

    #[test]
    fn parses_the_sample_release() {
        let release = parse_release(SAMPLE).unwrap();
        assert_eq!(release.version, "1.2.0");
        assert_eq!(
            release.url,
            "https://github.com/Franz-89/RustTaskManager/releases/tag/v1.2.0"
        );
    }

    #[test]
    fn rejects_bad_documents_and_foreign_links() {
        assert!(parse_release("[]").is_err());
        assert!(parse_release(r#"{"tag_name":"v1"}"#).is_err());
        assert!(
            parse_release(r#"{"html_url":"https://github.com/Franz-89/RustTaskManager/x"}"#)
                .is_err()
        );
        assert!(
            parse_release(r#"{"tag_name":"v1.0","html_url":"https://evil.example/x"}"#).is_err()
        );
        assert!(
            parse_release(
                r#"{"tag_name":"latest","html_url":"https://github.com/Franz-89/RustTaskManager/x"}"#
            )
            .is_err()
        );
        // The old releases repository and look-alike prefixes are not accepted link targets.
        assert!(
            parse_release(
                r#"{"tag_name":"v1.0","html_url":"https://github.com/Franz-89/RustTaskManager-releases/releases/tag/v1.0"}"#
            )
            .is_err()
        );
        assert!(
            parse_release(
                r#"{"tag_name":"v1.0","html_url":"https://github.com/Franz-89/RustTaskManager-evil/x"}"#
            )
            .is_err()
        );
        assert!(parse_release("not json").is_err());
    }

    #[test]
    fn evaluates_statuses_and_versions() {
        let newer = evaluate(200, SAMPLE.as_bytes(), "1.1.0").unwrap();
        assert!(matches!(newer, Outcome::Newer(ref r) if r.version == "1.2.0"));
        assert_eq!(
            evaluate(200, SAMPLE.as_bytes(), "1.2.0").unwrap(),
            Outcome::UpToDate
        );
        assert_eq!(
            evaluate(200, SAMPLE.as_bytes(), "2.0.0").unwrap(),
            Outcome::UpToDate
        );
        assert!(matches!(
            evaluate(404, b"{\"message\":\"Not Found\"}", "1.0.0"),
            Err(UpdateError::NotAvailable)
        ));
        assert!(matches!(
            evaluate(403, b"", "1.0.0"),
            Err(UpdateError::Status(403))
        ));
        assert!(evaluate(200, &[0xff, 0xfe], "1.0.0").is_err());
    }

    #[test]
    fn parses_assets_with_digest() {
        let release = parse_release(SAMPLE).unwrap();
        let expected: [u8; 32] = [
            0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0x01, 0x23, 0x45, 0x67, 0x89, 0xab,
            0xcd, 0xef, 0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0x01, 0x23, 0x45, 0x67,
            0x89, 0xab, 0xcd, 0xef,
        ];
        let x64 = release
            .assets
            .iter()
            .find(|a| a.name == "RustTaskManager-1.2.0-x64.exe")
            .expect("x64 asset present");
        assert_eq!(x64.sha256, Some(expected));
        assert_eq!(x64.size, 2_048_000);
        assert!(x64.url.starts_with(DOWNLOAD_PREFIX));

        let arm64 = release
            .assets
            .iter()
            .find(|a| a.name == "RustTaskManager-1.2.0-arm64.exe")
            .expect("arm64 asset present");
        assert_eq!(arm64.sha256, None);
    }

    #[test]
    fn exe_asset_name_matches_packaging() {
        assert_eq!(
            exe_asset_name("0.4.0", "arm64"),
            "RustTaskManager-0.4.0-arm64.exe"
        );
        assert_eq!(
            exe_asset_name("1.2.0", "x64"),
            "RustTaskManager-1.2.0-x64.exe"
        );
    }

    #[test]
    fn picks_the_exe_for_the_arch() {
        let release = parse_release(SAMPLE).unwrap();
        let x64 = exe_asset(&release, "x64").unwrap();
        assert_eq!(x64.name, "RustTaskManager-1.2.0-x64.exe");
        assert!(matches!(
            exe_asset(&release, "arm64"),
            Err(UpdateError::NoAsset)
        ));
    }

    #[test]
    fn rejects_foreign_or_oversized_assets() {
        let valid_digest =
            "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let valid_url = "https://github.com/Franz-89/RustTaskManager/releases/download/v1.2.0/RustTaskManager-1.2.0-x64.exe";
        let cases = [
            // Foreign repository URL.
            (
                "https://github.com/Evil/RustTaskManager/releases/download/v1.2.0/RustTaskManager-1.2.0-x64.exe",
                1024_u64,
                valid_digest,
            ),
            // Malformed digest (wrong length / non-hex).
            (valid_url, 1024_u64, "sha256:xyz"),
            // Wrong algorithm prefix.
            (
                valid_url,
                1024_u64,
                "md5:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            ),
            // Oversized asset.
            (valid_url, MAX_EXE_BYTES as u64 + 1, valid_digest),
        ];
        for (url, size, digest) in cases {
            let doc = format!(
                r#"{{"tag_name":"v1.2.0","html_url":"https://github.com/Franz-89/RustTaskManager/releases/tag/v1.2.0","assets":[{{"name":"RustTaskManager-1.2.0-x64.exe","browser_download_url":"{url}","size":{size},"digest":"{digest}"}}]}}"#
            );
            let release = parse_release(&doc).unwrap();
            assert!(
                matches!(exe_asset(&release, "x64"), Err(UpdateError::NoAsset)),
                "expected NoAsset for url={url}, size={size}, digest={digest}"
            );
        }
    }

    #[test]
    fn rejects_tricky_download_urls() {
        let valid_digest =
            "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let tricky_urls = [
            "https://github.com/Franz-89/RustTaskManager/releases/download/v1.2.0/../RustTaskManager-1.2.0-x64.exe",
            "https://github.com/Franz-89/RustTaskManager/releases/download/v1.2.0/RustTaskManager-1.2.0-x64.exe?raw=1",
            "https://github.com/Franz-89/RustTaskManager/releases/download/v1.2.0/RustTaskManager-1.2.0-x64.exe#frag",
            r"https://github.com/Franz-89/RustTaskManager/releases/download/v1.2.0\RustTaskManager-1.2.0-x64.exe",
            "https://github.com/Franz-89/RustTaskManager/releases/download/v1.2.0/RustTaskManager%2D1.2.0-x64.exe",
        ];
        for url in tricky_urls {
            assert!(!is_valid_download_url(url), "expected rejection for {url}");
            let escaped = url.replace('\\', "\\\\");
            let doc = format!(
                r#"{{"tag_name":"v1.2.0","html_url":"https://github.com/Franz-89/RustTaskManager/releases/tag/v1.2.0","assets":[{{"name":"RustTaskManager-1.2.0-x64.exe","browser_download_url":"{escaped}","size":1024,"digest":"{valid_digest}"}}]}}"#
            );
            let release = parse_release(&doc).unwrap();
            assert!(
                matches!(exe_asset(&release, "x64"), Err(UpdateError::NoAsset)),
                "expected NoAsset for tricky url={url}"
            );
        }
    }

    #[test]
    fn verifies_downloaded_bytes() {
        let valid = b"MZ..";
        let digest = sha256_bytes(valid);
        assert!(verify_exe(valid, &digest).is_ok());

        let mut wrong = digest;
        wrong[0] ^= 0xff;
        assert!(matches!(
            verify_exe(valid, &wrong),
            Err(UpdateError::DigestMismatch)
        ));

        let not_mz = b"PK..";
        let not_mz_digest = sha256_bytes(not_mz);
        assert!(matches!(
            verify_exe(not_mz, &not_mz_digest),
            Err(UpdateError::NotExecutable)
        ));
    }

    #[test]
    fn maps_download_http_status() {
        assert!(check_download_status(200).is_ok());
        assert!(matches!(
            check_download_status(404),
            Err(UpdateError::NoAsset)
        ));
        assert!(matches!(
            check_download_status(403),
            Err(UpdateError::Status(403))
        ));
        assert!(matches!(
            check_download_status(500),
            Err(UpdateError::Status(500))
        ));
    }

    #[test]
    fn daily_check_is_due_once_a_day() {
        let day = CHECK_INTERVAL_SECS;
        assert!(is_due(0, 5));
        assert!(!is_due(1000, 1000 + day - 1));
        assert!(is_due(1000, 1000 + day));
        // A clock set back counts as due rather than blocking checks forever.
        assert!(is_due(5000, 100));
    }

    /// One real request to api.github.com (run with `--ignored`). Until the first release is
    /// published the endpoint answers 404.
    #[test]
    #[ignore = "contacts api.github.com"]
    fn live_check_reaches_github() {
        let outcome = check(env!("CARGO_PKG_VERSION"));
        println!("live update check: {outcome:?}");
        assert!(matches!(
            outcome,
            Err(UpdateError::NotAvailable) | Ok(Outcome::UpToDate | Outcome::Newer(_))
        ));
    }
}
