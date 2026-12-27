//! Looks whether there is a newer version. It only asks for a small file of our website, and sends nothing about anybody.

use pingpong_core::{Certificates, Client, Outgoing};

const ADDRESS: &str = "https://www.playpingpong.app/desktop.json";
pub const DOWNLOADS: &str = "https://www.playpingpong.app/downloads";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

fn numbers(version: &str) -> Option<Vec<u32>> {
    let parts: Option<Vec<_>> = version.split('.').map(|part| part.parse().ok()).collect();
    parts.filter(|parts| parts.len() == 3)
}

/// The version in the file, when it is newer than this one
fn newer(file: &str, current: &str) -> Option<String> {
    let file: serde_json::Value = serde_json::from_str(file).ok()?;
    let version = file["version"].as_str()?;
    (numbers(version)? > numbers(current)?).then(|| version.into())
}

/// Nothing goes wrong when there is no answer. The next start asks again.
pub fn look() -> Option<String> {
    let agent = concat!("pingpong-desktop/", env!("CARGO_PKG_VERSION"));
    let client = Client::new(agent, None, None, false, &Certificates::default()).ok()?;
    let request = Outgoing {
        method: "GET".into(),
        url: ADDRESS.into(),
        headers: Default::default(),
        body: None,
        timeout: 10_000,
        follow_redirects: false,
        max_redirects: 0,
    };
    let answer = client.send(&request).ok()?;
    newer(&answer.text(), VERSION).filter(|_| answer.status == 200)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_what_is_newer() {
        let of = |version: &str| newer(&format!("{{\"version\": \"{version}\"}}"), "0.9.0");
        assert_eq!(of("0.10.0").as_deref(), Some("0.10.0"));
        for other in ["0.9.0", "0.8.12", "1.0", "1.0.0-beta", "<b>9.9.9</b>", ""] {
            assert_eq!(of(other), None, "{other}");
        }
        assert_eq!(newer("<html>", "0.9.0"), None);
    }
}
