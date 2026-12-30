//! Manual update check against the latest GitHub release.
//!
//! Only one fixed HTTPS URL is requested, redirects are refused, the body is
//! capped and the whole call has a short timeout. The fetch runs on a worker
//! thread triggered by the user, never at startup.

use std::io::Read;
use std::time::Duration;

/// Latest release endpoint (the only URL the app requests).
pub const LATEST_RELEASE_URL: &str =
    "https://api.github.com/repos/ribaudequin/vigil/releases/latest";
/// Maximum response body accepted.
pub const MAX_BODY_BYTES: u64 = 64 * 1024;
/// Timeout for the whole request.
pub const TIMEOUT_SECS: u64 = 10;

/// Parse a version with an optional leading `v` and optional `-prerelease`/`+build` suffix.
pub fn parse_version(text: &str) -> Option<(u64, u64, u64)> {
    let trimmed = text.trim().trim_start_matches(['v', 'V']);
    let core = trimmed.split(['-', '+']).next().unwrap_or(trimmed);
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// True when `latest` is a higher release than `current`.
pub fn is_newer(current: &str, latest: &str) -> bool {
    match (parse_version(current), parse_version(latest)) {
        (Some(current), Some(latest)) => latest > current,
        _ => false,
    }
}

/// Extract `tag_name` from the GitHub release JSON.
pub fn parse_tag(body: &str) -> Result<String, String> {
    let value: serde_json::Value =
        serde_json::from_str(body).map_err(|err| format!("invalid release response: {err}"))?;
    value
        .get("tag_name")
        .and_then(|tag| tag.as_str())
        .filter(|tag| !tag.trim().is_empty())
        .map(|tag| tag.trim().to_owned())
        .ok_or_else(|| "release response has no tag_name".to_owned())
}

/// Compare the running version with a release tag: `Some(tag)` means an update exists.
pub fn check_version(current: &str, tag: &str) -> Result<Option<String>, String> {
    if parse_version(current).is_none() || parse_version(tag).is_none() {
        return Err(format!("cannot compare versions {current} and {tag}"));
    }
    Ok(is_newer(current, tag).then(|| tag.to_owned()))
}

/// Fetch the latest release tag from `url`. Tests point this at a local fixture server.
pub fn fetch_latest_from(url: &str) -> Result<String, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(TIMEOUT_SECS))
        .redirects(0)
        .user_agent(concat!("Vigil/", env!("CARGO_PKG_VERSION")))
        .build();
    let response = match agent
        .get(url)
        .set("Accept", "application/vnd.github+json")
        .call()
    {
        Ok(response) => response,
        Err(ureq::Error::Status(404, _)) => return Err("no published release found".to_owned()),
        Err(ureq::Error::Status(code, _)) => {
            return Err(format!("release check returned HTTP {code}"));
        }
        Err(err) => return Err(err.to_string()),
    };
    if response.status() != 200 {
        return Err(format!("release check returned HTTP {}", response.status()));
    }
    let mut body = String::new();
    response
        .into_reader()
        .take(MAX_BODY_BYTES + 1)
        .read_to_string(&mut body)
        .map_err(|err| err.to_string())?;
    if body.len() as u64 > MAX_BODY_BYTES {
        return Err("release response is too large".to_owned());
    }
    parse_tag(&body)
}

/// Check the fixed release URL.
pub fn fetch_latest() -> Result<String, String> {
    fetch_latest_from(LATEST_RELEASE_URL)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn parses_and_compares_versions() {
        assert_eq!(parse_version("v0.1.0"), Some((0, 1, 0)));
        assert_eq!(parse_version("0.10.2-beta.1"), Some((0, 10, 2)));
        assert_eq!(parse_version("1"), None);
        assert_eq!(parse_version("1.2.3.4"), None);
        assert!(is_newer("0.1.0", "v0.2.0"));
        assert!(is_newer("0.1.0", "0.1.1"));
        assert!(is_newer("0.9.9", "1.0.0"));
        assert!(!is_newer("0.2.0", "0.2.0"));
        assert!(!is_newer("0.2.0", "0.1.9"));
        assert_eq!(
            check_version("0.1.0", "v0.2.0"),
            Ok(Some("v0.2.0".to_owned()))
        );
        assert_eq!(check_version("0.1.0", "0.1.0"), Ok(None));
        assert!(check_version("nope", "v0.2.0").is_err());
    }

    #[test]
    fn parses_tag_and_rejects_bad_payloads() {
        assert_eq!(
            parse_tag(r#"{"tag_name":"v0.2.0","name":"x"}"#),
            Ok("v0.2.0".to_owned())
        );
        assert!(parse_tag("{}").is_err());
        assert!(parse_tag("not json").is_err());
    }

    #[test]
    fn fetches_release_from_local_fixture_and_refuses_non_200_and_large_body() {
        let serve = |status: &str, body: String| -> String {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
            let addr = listener.local_addr().expect("addr");
            let status = status.to_owned();
            thread::spawn(move || {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut buf = [0u8; 1024];
                    let _ = std::io::Read::read(&mut stream, &mut buf);
                    let _ = write!(
                        stream,
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                }
            });
            format!("http://{addr}/latest")
        };

        let url = serve("200 OK", r#"{"tag_name":"v0.2.0"}"#.to_owned());
        assert_eq!(fetch_latest_from(&url), Ok("v0.2.0".to_owned()));

        let url = serve("404 Not Found", "{}".to_owned());
        assert_eq!(
            fetch_latest_from(&url),
            Err("no published release found".to_owned())
        );

        let url = serve("500 Internal Server Error", "{}".to_owned());
        assert_eq!(
            fetch_latest_from(&url),
            Err("release check returned HTTP 500".to_owned())
        );

        let big = "x".repeat((MAX_BODY_BYTES + 10) as usize);
        let url = serve(
            "200 OK",
            format!(r#"{{"tag_name":"v0.2.0","pad":"{big}"}}"#),
        );
        assert!(fetch_latest_from(&url).is_err());
    }
}
