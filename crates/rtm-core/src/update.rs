//! Opt-in update check: one `GET` of the latest GitHub release of this project.
//!
//! The request goes to `api.github.com` only, with a generic `User-Agent`
//! (`RustTaskManager/<version>`) and no other identifying data. Nothing is downloaded or
//! installed: the answer is compared with the running version, and the caller shows a link to
//! the release page. The source repository is private: releases are published to a separate
//! public repository that holds release assets only. While that repository has no release,
//! GitHub answers 404, reported as [`UpdateError::NotAvailable`].

use std::{fmt, io};

use crate::{net::http_get, security::json::Json};

/// The public repository that hosts the releases. Change the name here only.
macro_rules! releases_repo {
    () => {
        "Franz-89/RustTaskManager-releases"
    };
}

/// The API host.
pub const HOST: &str = "api.github.com";
/// The "latest release" endpoint of the public releases repository.
pub const PATH: &str = concat!("/repos/", releases_repo!(), "/releases/latest");
/// The daily check is repeated at most this often (seconds).
pub const CHECK_INTERVAL_SECS: u64 = 24 * 60 * 60;
const MAX_BODY: usize = 1024 * 1024;
/// The only place a release link may point to.
const URL_PREFIX: &str = concat!("https://github.com/", releases_repo!(), "/");

/// The latest published release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    /// The tag without a leading `v` (for example `1.2.0`).
    pub version: String,
    /// The release page (`html_url`), always under the releases repository.
    pub url: String,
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
}

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAvailable => f.write_str("no release information available"),
            Self::Status(code) => write!(f, "HTTP status {code}"),
            Self::Network(error) => write!(f, "{error}"),
            Self::BadResponse(reason) => write!(f, "unexpected answer: {reason}"),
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

/// Reads `tag_name` and `html_url` from the release document.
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
    Ok(Release {
        version,
        url: url.to_owned(),
    })
}

/// Turns an HTTP answer into the outcome for the running `current` version.
pub fn evaluate(status: u16, body: &[u8], current: &str) -> Result<Outcome, UpdateError> {
    match status {
        200 => {}
        404 => return Err(UpdateError::NotAvailable),
        other => return Err(UpdateError::Status(other)),
    }
    let text = std::str::from_utf8(body).map_err(|e| UpdateError::BadResponse(e.to_string()))?;
    let release = parse_release(text)?;
    Ok(if is_newer(&release.version, current) {
        Outcome::Newer(release)
    } else {
        Outcome::UpToDate
    })
}

/// Performs the request (blocking; call it on a worker thread).
pub fn check(current: &str) -> Result<Outcome, UpdateError> {
    let agent = format!("RustTaskManager/{current}");
    let (status, body) = http_get(
        HOST,
        PATH,
        &agent,
        &[("accept", "application/vnd.github+json")],
        MAX_BODY,
    )
    .map_err(UpdateError::Network)?;
    evaluate(status, &body, current)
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

    const SAMPLE: &str = r#"{"url":"https://api.github.com/repos/Franz-89/RustTaskManager-releases/releases/1",
        "html_url":"https://github.com/Franz-89/RustTaskManager-releases/releases/tag/v1.2.0",
        "tag_name":"v1.2.0","name":"1.2.0","draft":false,"prerelease":false,
        "assets":[{"name":"RustTaskManager-1.2.0-x64.zip","size":123}]}"#;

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
            "https://github.com/Franz-89/RustTaskManager-releases/releases/tag/v1.2.0"
        );
    }

    #[test]
    fn rejects_bad_documents_and_foreign_links() {
        assert!(parse_release("[]").is_err());
        assert!(parse_release(r#"{"tag_name":"v1"}"#).is_err());
        assert!(
            parse_release(
                r#"{"html_url":"https://github.com/Franz-89/RustTaskManager-releases/x"}"#
            )
            .is_err()
        );
        assert!(
            parse_release(r#"{"tag_name":"v1.0","html_url":"https://evil.example/x"}"#).is_err()
        );
        assert!(
            parse_release(
                r#"{"tag_name":"latest","html_url":"https://github.com/Franz-89/RustTaskManager-releases/x"}"#
            )
            .is_err()
        );
        // The private source repository and look-alike prefixes are not accepted link targets.
        assert!(
            parse_release(
                r#"{"tag_name":"v1.0","html_url":"https://github.com/Franz-89/RustTaskManager/releases/tag/v1.0"}"#
            )
            .is_err()
        );
        assert!(
            parse_release(
                r#"{"tag_name":"v1.0","html_url":"https://github.com/Franz-89/RustTaskManager-releases-evil/x"}"#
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
