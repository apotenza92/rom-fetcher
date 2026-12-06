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

/// A client without a total timeout, for large downloads.
pub fn download_client() -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .user_agent(BROWSER_USER_AGENT)
        .cookie_store(true)
        .connect_timeout(Duration::from_secs(20))
        .build()
        .expect("the HTTP client settings are valid")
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
