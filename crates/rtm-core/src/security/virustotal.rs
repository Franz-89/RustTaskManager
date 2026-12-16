//! VirusTotal hash lookup with the user's own API key (opt-in).
//!
//! Only the SHA-256 of a file is sent (`GET /api/v3/files/<sha256>`); the file
//! itself is never uploaded. The free API tier allows 4 requests per minute,
//! which [`RateLimiter`] enforces locally: a lookup that would exceed it fails
//! with [`VtError::RateLimited`] (carrying the wait) instead of blocking.
//! Answers are cached by hash for 24 hours, so a repeated lookup costs no
//! request. HTTP goes through WinHTTP ([`WinHttp`]); tests use a fake
//! [`Transport`].

use std::{
    collections::{HashMap, VecDeque},
    io,
    ptr::{null, null_mut},
    time::{Duration, Instant},
};

use windows_sys::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetTimeouts,
};

use super::{hash::sha256_hex, json::Json};

/// The API host.
pub const HOST: &str = "www.virustotal.com";
/// Requests allowed per [`RATE_WINDOW`] on the free tier.
pub const RATE_LIMIT: usize = 4;
pub const RATE_WINDOW: Duration = Duration::from_secs(60);
/// How long an answer stays valid.
pub const CACHE_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_BODY: usize = 8 * 1024 * 1024;

/// Detection counts of the last analysis.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VtStats {
    pub malicious: u32,
    pub suspicious: u32,
    pub harmless: u32,
    pub undetected: u32,
}

impl VtStats {
    /// Engines that gave a verdict of any kind.
    pub fn total(&self) -> u32 {
        self.malicious + self.suspicious + self.harmless + self.undetected
    }
}

/// What VirusTotal knows about a hash.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VtReport {
    /// VirusTotal has never seen this file (HTTP 404).
    Unknown,
    Known {
        stats: VtStats,
        /// Unix time of the last analysis, when reported.
        last_analysis_date: Option<u64>,
    },
}

/// Why a lookup failed.
#[derive(Debug)]
pub enum VtError {
    /// The local 4 requests/minute limit was reached; retry after this long.
    RateLimited { retry_after: Duration },
    /// HTTP 401/403: the key is wrong or revoked.
    Unauthorized,
    /// HTTP 429: the account quota is exhausted.
    QuotaExceeded,
    /// Any other unexpected HTTP status.
    Http(u16),
    /// The connection failed.
    Network(io::Error),
    /// The answer was not the expected JSON.
    BadResponse(String),
}

impl std::fmt::Display for VtError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RateLimited { retry_after } => {
                write!(
                    f,
                    "rate limit reached, retry in {} s",
                    retry_after.as_secs() + 1
                )
            }
            Self::Unauthorized => f.write_str("VirusTotal rejected the API key"),
            Self::QuotaExceeded => f.write_str("VirusTotal quota exceeded"),
            Self::Http(code) => write!(f, "VirusTotal returned HTTP {code}"),
            Self::Network(error) => write!(f, "network error: {error}"),
            Self::BadResponse(why) => write!(f, "unexpected VirusTotal answer: {why}"),
        }
    }
}

impl std::error::Error for VtError {}

/// The VirusTotal page of a hash, for "open in browser".
pub fn report_url(sha256_hex: &str) -> String {
    format!("https://www.virustotal.com/gui/file/{sha256_hex}")
}

/// Parses the body of a successful `GET /files/<hash>` answer.
pub fn parse_report(body: &str) -> Result<VtReport, VtError> {
    let json = Json::parse(body).map_err(VtError::BadResponse)?;
    let attributes = json
        .path(&["data", "attributes"])
        .ok_or_else(|| VtError::BadResponse("missing data.attributes".into()))?;
    let stats = attributes
        .get("last_analysis_stats")
        .ok_or_else(|| VtError::BadResponse("missing last_analysis_stats".into()))?;
    let count = |key: &str| {
        stats
            .get(key)
            .and_then(Json::as_u64)
            .map_or(0, |n| n.min(u64::from(u32::MAX)) as u32)
    };
    Ok(VtReport::Known {
        stats: VtStats {
            malicious: count("malicious"),
            suspicious: count("suspicious"),
            harmless: count("harmless"),
            undetected: count("undetected"),
        },
        last_analysis_date: attributes.get("last_analysis_date").and_then(Json::as_u64),
    })
}

/// A sliding-window limiter: at most `max` events per `window`.
#[derive(Debug)]
pub struct RateLimiter {
    max: usize,
    window: Duration,
    sent: VecDeque<Instant>,
}

impl RateLimiter {
    pub fn new(max: usize, window: Duration) -> Self {
        Self {
            max,
            window,
            sent: VecDeque::new(),
        }
    }

    /// Records an event at `now` if allowed; otherwise returns the wait.
    pub fn acquire(&mut self, now: Instant) -> Result<(), Duration> {
        while self
            .sent
            .front()
            .is_some_and(|first| now.saturating_duration_since(*first) >= self.window)
        {
            self.sent.pop_front();
        }
        if self.sent.len() < self.max {
            self.sent.push_back(now);
            Ok(())
        } else {
            let oldest = self.sent[0];
            Err(self
                .window
                .saturating_sub(now.saturating_duration_since(oldest)))
        }
    }
}

/// Performs the HTTPS GET; abstracted so tests do not touch the network.
pub trait Transport: Send {
    /// Returns the HTTP status and the body of `GET https://host/path` with an
    /// `x-apikey` header.
    fn get(&self, host: &str, path: &str, api_key: &str) -> io::Result<(u16, Vec<u8>)>;
}

/// The WinHTTP transport (system proxy settings, TLS by the OS).
#[derive(Clone, Copy, Debug, Default)]
pub struct WinHttp;

struct Internet(*mut std::ffi::c_void);

impl Drop for Internet {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful WinHttp open call.
        unsafe { WinHttpCloseHandle(self.0) };
    }
}

fn open(handle: *mut std::ffi::c_void) -> io::Result<Internet> {
    if handle.is_null() {
        Err(io::Error::last_os_error())
    } else {
        Ok(Internet(handle))
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn ok(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

impl Transport for WinHttp {
    fn get(&self, host: &str, path: &str, api_key: &str) -> io::Result<(u16, Vec<u8>)> {
        if api_key.bytes().any(|b| !b.is_ascii_graphic()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid API key",
            ));
        }
        // SAFETY: all strings are NUL-terminated wide strings that live for the call.
        let session = open(unsafe {
            WinHttpOpen(
                wide("RustTaskManager").as_ptr(),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                null(),
                null(),
                0,
            )
        })?;
        // SAFETY: the session handle is live.
        ok(unsafe { WinHttpSetTimeouts(session.0, 10_000, 10_000, 15_000, 20_000) })?;
        let host_w = wide(host);
        // SAFETY: the session handle and host string are valid.
        let connection = open(unsafe { WinHttpConnect(session.0, host_w.as_ptr(), 443, 0) })?;
        let path_w = wide(path);
        // SAFETY: valid handles and NUL-terminated strings; the accept-type list is null.
        let request = open(unsafe {
            WinHttpOpenRequest(
                connection.0,
                wide("GET").as_ptr(),
                path_w.as_ptr(),
                null(),
                null(),
                null(),
                WINHTTP_FLAG_SECURE,
            )
        })?;
        let headers = wide(&format!(
            "x-apikey: {api_key}\r\naccept: application/json\r\n"
        ));
        // SAFETY: the headers are a wide string of the stated length (-1 = NUL-terminated).
        ok(unsafe { WinHttpSendRequest(request.0, headers.as_ptr(), u32::MAX, null(), 0, 0, 0) })?;
        // SAFETY: the request was sent.
        ok(unsafe { WinHttpReceiveResponse(request.0, null_mut()) })?;

        let mut status = 0_u32;
        let mut size = size_of::<u32>() as u32;
        // SAFETY: the output is a writable u32 and `size` states its length.
        ok(unsafe {
            WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                null(),
                (&mut status as *mut u32).cast(),
                &mut size,
                null_mut(),
            )
        })?;

        let mut body = Vec::new();
        loop {
            let mut available = 0_u32;
            // SAFETY: the output is a writable u32.
            ok(unsafe { WinHttpQueryDataAvailable(request.0, &mut available) })?;
            if available == 0 {
                break;
            }
            if body.len() + available as usize > MAX_BODY {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "answer too large",
                ));
            }
            let start = body.len();
            body.resize(start + available as usize, 0);
            let mut read = 0_u32;
            // SAFETY: the buffer holds `available` writable bytes past `start`.
            ok(unsafe {
                WinHttpReadData(
                    request.0,
                    body[start..].as_mut_ptr().cast(),
                    available,
                    &mut read,
                )
            })?;
            body.truncate(start + read as usize);
            if read == 0 {
                break;
            }
        }
        Ok((status as u16, body))
    }
}

/// A rate-limited, caching VirusTotal client.
pub struct VtClient {
    api_key: String,
    transport: Box<dyn Transport>,
    limiter: RateLimiter,
    cache: HashMap<[u8; 32], (Instant, VtReport)>,
}

impl VtClient {
    /// A client using WinHTTP with the free-tier limits.
    pub fn new(api_key: &str) -> Self {
        Self::with_transport(api_key, Box::new(WinHttp))
    }

    /// A client over a custom transport (tests, proxies).
    pub fn with_transport(api_key: &str, transport: Box<dyn Transport>) -> Self {
        Self {
            api_key: api_key.trim().to_string(),
            transport,
            limiter: RateLimiter::new(RATE_LIMIT, RATE_WINDOW),
            cache: HashMap::new(),
        }
    }

    /// Looks a SHA-256 up. Cached answers (24 h) cost no request and no quota.
    pub fn lookup(&mut self, sha256: &[u8; 32]) -> Result<VtReport, VtError> {
        self.lookup_at(sha256, Instant::now())
    }

    fn lookup_at(&mut self, sha256: &[u8; 32], now: Instant) -> Result<VtReport, VtError> {
        if let Some((at, report)) = self.cache.get(sha256)
            && now.saturating_duration_since(*at) < CACHE_TTL
        {
            return Ok(*report);
        }
        self.limiter
            .acquire(now)
            .map_err(|retry_after| VtError::RateLimited { retry_after })?;
        let path = format!("/api/v3/files/{}", sha256_hex(sha256));
        let (status, body) = self
            .transport
            .get(HOST, &path, &self.api_key)
            .map_err(VtError::Network)?;
        let report = match status {
            200 => parse_report(&String::from_utf8_lossy(&body))?,
            404 => VtReport::Unknown,
            401 | 403 => return Err(VtError::Unauthorized),
            429 => return Err(VtError::QuotaExceeded),
            other => return Err(VtError::Http(other)),
        };
        self.cache.insert(*sha256, (now, report));
        Ok(report)
    }

    /// Number of cached answers (expired ones included until replaced).
    pub fn cached(&self) -> usize {
        self.cache.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// A realistic, abridged `GET /files/<sha256>` answer.
    const SAMPLE_KNOWN: &str = r#"{
      "data": {
        "id": "275a021bbfb6489e54d471899f7db9d1663fc695ec2fe2a2c4538aabf651fd0f",
        "type": "file",
        "links": {"self": "https://www.virustotal.com/api/v3/files/275a021b"},
        "attributes": {
          "meaningful_name": "eicar.com",
          "reputation": -12,
          "last_analysis_date": 1734270251,
          "last_analysis_stats": {"malicious": 64, "suspicious": 0, "undetected": 5,
                                  "harmless": 0, "timeout": 0, "confirmed-timeout": 0,
                                  "failure": 0, "type-unsupported": 8},
          "last_analysis_results": {
            "Bkav": {"category": "malicious", "engine_name": "Bkav",
                     "result": "W32.EicarTest.\"quoted\"\\x", "method": "blacklist"},
            "Acronis": {"category": "undetected", "engine_name": "Acronis", "result": null}
          },
          "names": ["eicar.com", "cafè.txt"]
        }
      }
    }"#;

    const SAMPLE_NOT_FOUND: &str = r#"{"error": {"code": "NotFoundError",
        "message": "File \"abc\" not found"}}"#;

    #[test]
    fn parses_known_report() {
        let report = parse_report(SAMPLE_KNOWN).unwrap();
        assert_eq!(
            report,
            VtReport::Known {
                stats: VtStats {
                    malicious: 64,
                    suspicious: 0,
                    harmless: 0,
                    undetected: 5
                },
                last_analysis_date: Some(1_734_270_251),
            }
        );
        let VtReport::Known { stats, .. } = report else {
            unreachable!()
        };
        assert_eq!(stats.total(), 69);
    }

    #[test]
    fn missing_fields_are_bad_responses() {
        assert!(matches!(
            parse_report(SAMPLE_NOT_FOUND),
            Err(VtError::BadResponse(_))
        ));
        assert!(matches!(
            parse_report("not json"),
            Err(VtError::BadResponse(_))
        ));
        assert!(matches!(
            parse_report(r#"{"data":{"attributes":{}}}"#),
            Err(VtError::BadResponse(_))
        ));
        // Absent counters count as zero; absent date is None.
        let report =
            parse_report(r#"{"data":{"attributes":{"last_analysis_stats":{"malicious":2}}}}"#)
                .unwrap();
        assert_eq!(
            report,
            VtReport::Known {
                stats: VtStats {
                    malicious: 2,
                    ..VtStats::default()
                },
                last_analysis_date: None
            }
        );
    }

    #[test]
    fn limiter_allows_four_per_minute_and_reports_the_wait() {
        let start = Instant::now();
        let mut limiter = RateLimiter::new(4, Duration::from_secs(60));
        for second in 0..4 {
            assert!(limiter.acquire(start + Duration::from_secs(second)).is_ok());
        }
        let wait = limiter
            .acquire(start + Duration::from_secs(10))
            .unwrap_err();
        assert_eq!(wait, Duration::from_secs(50));
        assert!(limiter.acquire(start + Duration::from_secs(59)).is_err());
        assert!(limiter.acquire(start + Duration::from_secs(60)).is_ok());
        // The second request leaves the window at 61 s, so only 2 + the new one are in.
        assert!(limiter.acquire(start + Duration::from_secs(61)).is_ok());
        assert!(limiter.acquire(start + Duration::from_secs(62)).is_ok());
        assert!(limiter.acquire(start + Duration::from_secs(62)).is_err());
    }

    type Calls = Arc<Mutex<Vec<(String, String, String)>>>;
    type Answer = io::Result<(u16, Vec<u8>)>;

    struct Fake {
        calls: Calls,
        answers: Mutex<VecDeque<Answer>>,
    }

    impl Transport for Fake {
        fn get(&self, host: &str, path: &str, key: &str) -> io::Result<(u16, Vec<u8>)> {
            self.calls
                .lock()
                .unwrap()
                .push((host.into(), path.into(), key.into()));
            self.answers
                .lock()
                .unwrap()
                .pop_front()
                .expect("no answer queued")
        }
    }

    fn client(answers: Vec<Answer>) -> (VtClient, Calls) {
        let calls: Calls = Arc::default();
        let fake = Fake {
            calls: calls.clone(),
            answers: Mutex::new(answers.into()),
        };
        (
            VtClient::with_transport("  dummy-key-for-test ", Box::new(fake)),
            calls,
        )
    }

    #[test]
    fn lookup_sends_the_hash_and_key_then_serves_from_cache() {
        let (mut vt, calls) = client(vec![Ok((200, SAMPLE_KNOWN.as_bytes().to_vec()))]);
        let hash = [0xAB; 32];
        let now = Instant::now();
        let first = vt.lookup_at(&hash, now).unwrap();
        assert!(matches!(first, VtReport::Known { .. }));
        let second = vt
            .lookup_at(&hash, now + Duration::from_secs(3600))
            .unwrap();
        assert_eq!(first, second);
        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), 1, "second lookup is cached");
        assert_eq!(calls[0].0, "www.virustotal.com");
        assert_eq!(calls[0].1, format!("/api/v3/files/{}", "ab".repeat(32)));
        assert_eq!(calls[0].2, "dummy-key-for-test");
    }

    #[test]
    fn cache_expires_after_a_day() {
        let (mut vt, calls) = client(vec![
            Ok((404, SAMPLE_NOT_FOUND.as_bytes().to_vec())),
            Ok((404, SAMPLE_NOT_FOUND.as_bytes().to_vec())),
        ]);
        let hash = [1; 32];
        let now = Instant::now();
        assert_eq!(vt.lookup_at(&hash, now).unwrap(), VtReport::Unknown);
        vt.lookup_at(&hash, now + CACHE_TTL - Duration::from_secs(1))
            .unwrap();
        assert_eq!(calls.lock().unwrap().len(), 1);
        vt.lookup_at(&hash, now + CACHE_TTL + Duration::from_secs(1))
            .unwrap();
        assert_eq!(calls.lock().unwrap().len(), 2);
    }

    #[test]
    fn rate_limit_blocks_the_fifth_distinct_lookup_without_a_request() {
        let answers = (0..4)
            .map(|_| Ok((404, b"{}".to_vec())))
            .collect::<Vec<_>>();
        let (mut vt, calls) = client(answers);
        let now = Instant::now();
        for i in 0..4_u8 {
            vt.lookup_at(&[i; 32], now).unwrap();
        }
        let error = vt.lookup_at(&[9; 32], now).unwrap_err();
        assert!(matches!(error, VtError::RateLimited { .. }), "{error}");
        assert_eq!(calls.lock().unwrap().len(), 4);
        // Cached hashes still answer while limited.
        assert!(vt.lookup_at(&[0; 32], now).is_ok());
    }

    #[test]
    fn http_errors_map_to_distinct_errors_and_are_not_cached() {
        let (mut vt, _) = client(vec![
            Ok((401, b"{}".to_vec())),
            Ok((429, b"{}".to_vec())),
            Ok((500, b"{}".to_vec())),
            Err(io::Error::other("offline")),
            Ok((200, b"garbage".to_vec())),
        ]);
        let mut start = Instant::now();
        let step = |at: &mut Instant| {
            *at += Duration::from_secs(61); // stay under the rate limit
            *at
        };
        let hash = [7; 32];
        assert!(matches!(
            vt.lookup_at(&hash, step(&mut start)),
            Err(VtError::Unauthorized)
        ));
        assert!(matches!(
            vt.lookup_at(&hash, step(&mut start)),
            Err(VtError::QuotaExceeded)
        ));
        assert!(matches!(
            vt.lookup_at(&hash, step(&mut start)),
            Err(VtError::Http(500))
        ));
        assert!(matches!(
            vt.lookup_at(&hash, step(&mut start)),
            Err(VtError::Network(_))
        ));
        assert!(matches!(
            vt.lookup_at(&hash, step(&mut start)),
            Err(VtError::BadResponse(_))
        ));
        assert_eq!(vt.cached(), 0);
    }

    #[test]
    fn report_url_points_at_the_gui_page() {
        assert_eq!(report_url("abc"), "https://www.virustotal.com/gui/file/abc");
    }

    /// Needs network access and a real key: set `RTM_VT_API_KEY`. Looks up the
    /// EICAR test file hash, which VirusTotal knows.
    #[test]
    #[ignore = "calls VirusTotal live; requires RTM_VT_API_KEY"]
    fn live_lookup_of_the_eicar_hash() {
        let key = std::env::var("RTM_VT_API_KEY").expect("RTM_VT_API_KEY");
        let mut vt = VtClient::new(&key);
        let hash: Vec<u8> = (0..32)
            .map(|i| {
                u8::from_str_radix(
                    &"275a021bbfb6489e54d471899f7db9d1663fc695ec2fe2a2c4538aabf651fd0f"
                        [i * 2..i * 2 + 2],
                    16,
                )
                .unwrap()
            })
            .collect();
        let report = vt.lookup(&hash.try_into().unwrap()).unwrap();
        assert!(matches!(report, VtReport::Known { .. }));
    }
}
