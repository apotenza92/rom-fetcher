//! The shared HTTP client.

use std::time::Duration;

pub const USER_AGENT: &str = concat!(
    "Mozilla/5.0 (compatible; ROMFetcher/",
    env!("CARGO_PKG_VERSION"),
    ")"
);

/// Some sites only answer browser-like clients; this is a common desktop
/// browser string.
pub const BROWSER_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36";

pub fn client() -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .user_agent(BROWSER_USER_AGENT)
        .cookie_store(true)
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(60))
        .build()
        .expect("the HTTP client settings are valid")
}

/// A client without a total timeout, for large downloads. It sends the
/// archive.org sign-in, when there is one, to archive.org only.
pub fn download_client() -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .user_agent(BROWSER_USER_AGENT)
        .cookie_provider(crate::sources::archive_login::cookie_jar())
        .connect_timeout(Duration::from_secs(20))
        .build()
        .expect("the HTTP client settings are valid")
}

/// A site answered with an HTTP error status.
#[derive(Debug)]
pub struct StatusError {
    pub status: u16,
    /// The time that the site asks a client to wait (the Retry-After header).
    pub retry_after: Option<Duration>,
}

impl std::fmt::Display for StatusError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.status {
            429 => write!(f, "the site answered 429 Too Many Requests"),
            503 => write!(f, "the site answered 503 Service Unavailable"),
            s => match reqwest::StatusCode::from_u16(s)
                .ok()
                .and_then(|c| c.canonical_reason())
            {
                Some(reason) => write!(f, "the site answered {s} {reason}"),
                None => write!(f, "the site answered HTTP {s}"),
            },
        }
    }
}

impl std::error::Error for StatusError {}

/// The response when its status is a success, else a [`StatusError`].
pub fn check(response: reqwest::blocking::Response) -> anyhow::Result<reqwest::blocking::Response> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let retry_after = response
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(Duration::from_secs);
    Err(StatusError {
        status: status.as_u16(),
        retry_after,
    }
    .into())
}

/// RFC 3986 unreserved characters stay as they are; all others are encoded.
const COMPONENT: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

pub fn encode(text: &str) -> String {
    percent_encoding::utf8_percent_encode(text, COMPONENT).to_string()
}

/// Encode one path segment of a URL (a file name inside an archive.org item).
pub fn encode_path(path: &str) -> String {
    path.split('/').map(encode).collect::<Vec<_>>().join("/")
}
