//! The archive.org sign-in.
//!
//! Some archive.org sets let only signed-in users download. ROMFetcher signs
//! in once with the archive.org login service, the same service that the
//! official `ia` tool uses. It keeps only the two sign-in cookies, in the
//! data folder. It does not keep the password.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::{Context as _, bail};
use serde::{Deserialize, Serialize};

use crate::http;
use crate::settings::AppPaths;

const LOGIN_URL: &str = "https://archive.org/services/xauthn/?op=login";
/// The page where a person makes a free archive.org account.
pub const SIGN_UP_URL: &str = "https://archive.org/account/signup";

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Login {
    /// The archive.org screen name, for display.
    pub user: String,
    logged_in_user: String,
    logged_in_sig: String,
}

// The cookies give access to the account: keep them out of logs.
impl std::fmt::Debug for Login {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Login")
            .field("user", &self.user)
            .finish_non_exhaustive()
    }
}

/// The saved login, read once from the file. `None` means not read yet.
static CACHE: Mutex<Option<Option<Login>>> = Mutex::new(None);

fn login_file() -> PathBuf {
    AppPaths::standard().data_dir.join("archive-login.json")
}

/// The saved login, if any.
pub fn current() -> Option<Login> {
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache
        .get_or_insert_with(|| {
            std::fs::read_to_string(login_file())
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
        })
        .clone()
}

pub fn signed_in() -> bool {
    current().is_some()
}

/// Sign in with an archive.org email and password, and save the login.
/// Returns the screen name.
pub fn sign_in(email: &str, password: &str) -> anyhow::Result<String> {
    let email = email.trim();
    if email.is_empty() || password.is_empty() {
        bail!("Type the email and the password of your archive.org account.");
    }
    let response = http::client()
        .post(LOGIN_URL)
        .form(&[("email", email), ("password", password)])
        .send()
        .context("could not connect to archive.org")?;
    let body: serde_json::Value = response
        .json()
        .context("archive.org sent an answer that ROMFetcher cannot read")?;
    let login = parse_login(&body)?;
    save(Some(&login))?;
    Ok(login.user)
}

/// Delete the saved login.
pub fn sign_out() -> anyhow::Result<()> {
    save(None)
}

fn save(login: Option<&Login>) -> anyhow::Result<()> {
    let file = login_file();
    match login {
        Some(login) => {
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir)?;
            }
            write_private(&file, &serde_json::to_string(login)?)
                .with_context(|| format!("could not save {}", file.display()))?;
        }
        None => {
            if file.exists() {
                std::fs::remove_file(&file)
                    .with_context(|| format!("could not delete {}", file.display()))?;
            }
        }
    }
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some(login.cloned());
    Ok(())
}

/// Write a file that only the user can read.
fn write_private(file: &std::path::Path, text: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options.open(file)?.write_all(text.as_bytes())
}

/// Read the answer of the login service.
fn parse_login(body: &serde_json::Value) -> anyhow::Result<Login> {
    let values = &body["values"];
    if body["success"].as_bool() != Some(true) {
        let reason = values["reason"]
            .as_str()
            .or_else(|| body["error"].as_str())
            .unwrap_or("unknown");
        bail!(match reason {
            "account_not_found" => "archive.org has no account with this email.".to_string(),
            "account_bad_password" => "The password is not correct.".to_string(),
            "account_not_verified" => {
                "Verify your archive.org account first: open the link in the email from archive.org."
                    .to_string()
            }
            "account_locked" => "archive.org locked this account.".to_string(),
            other => format!("archive.org did not accept the sign-in ({other})."),
        });
    }
    let cookie = |name: &str| -> anyhow::Result<String> {
        let raw = values["cookies"][name]
            .as_str()
            .with_context(|| format!("the archive.org answer has no {name} cookie"))?;
        // The value can come with cookie attributes: keep the value only.
        Ok(raw.split(';').next().unwrap_or_default().trim().to_string())
    };
    Ok(Login {
        user: values["screenname"]
            .as_str()
            .unwrap_or("archive.org user")
            .to_string(),
        logged_in_user: cookie("logged-in-user")?,
        logged_in_sig: cookie("logged-in-sig")?,
    })
}

/// A cookie jar with the archive.org sign-in, for the download client. The
/// jar sends the cookies to archive.org and to its download servers
/// (for example `dn720901.ca.archive.org`) only.
pub fn cookie_jar() -> Arc<reqwest::cookie::Jar> {
    let jar = Arc::new(reqwest::cookie::Jar::default());
    if let Some(login) = current() {
        let url: reqwest::Url = "https://archive.org/".parse().expect("valid URL");
        for (name, value) in [
            ("logged-in-user", &login.logged_in_user),
            ("logged-in-sig", &login.logged_in_sig),
        ] {
            jar.add_cookie_str(
                &format!("{name}={value}; Domain=.archive.org; Path=/; Secure"),
                &url,
            );
        }
    }
    jar
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::cookie::CookieStore as _;

    #[test]
    fn reads_a_successful_login() {
        let body = serde_json::json!({
            "success": true,
            "values": {
                "screenname": "Player One",
                "cookies": {
                    "logged-in-user": "player%40example.com; expires=Fri, 01 Jan 2027 00:00:00 GMT; Max-Age=31536000; path=/; domain=.archive.org",
                    "logged-in-sig": "1700000000%201700000000%20abc"
                },
                "s3": {"access": "a", "secret": "s"}
            },
            "version": 1
        });
        let login = parse_login(&body).unwrap();
        assert_eq!(login.user, "Player One");
        assert_eq!(login.logged_in_user, "player%40example.com");
        assert_eq!(login.logged_in_sig, "1700000000%201700000000%20abc");
        assert!(!format!("{login:?}").contains("abc"));
    }

    #[test]
    fn explains_a_failed_login() {
        let body = serde_json::json!({
            "success": false,
            "values": {"reason": "account_not_found"},
            "version": 1
        });
        let error = parse_login(&body).unwrap_err().to_string();
        assert!(error.contains("no account"), "{error}");
        let body =
            serde_json::json!({"success": false, "values": {"reason": "account_bad_password"}});
        assert!(
            parse_login(&body)
                .unwrap_err()
                .to_string()
                .contains("password")
        );
    }

    #[test]
    fn cookies_go_to_archive_org_only() {
        let jar = reqwest::cookie::Jar::default();
        let url: reqwest::Url = "https://archive.org/".parse().unwrap();
        jar.add_cookie_str("logged-in-sig=x; Domain=.archive.org; Path=/; Secure", &url);
        let node: reqwest::Url = "https://dn720901.ca.archive.org/0/items/a/b.zip"
            .parse()
            .unwrap();
        assert!(jar.cookies(&node).is_some());
        let other: reqwest::Url = "https://vimm.net/".parse().unwrap();
        assert!(jar.cookies(&other).is_none());
    }
}
