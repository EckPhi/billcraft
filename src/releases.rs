//! Tells people that a newer stable BillCraft was published on GitHub. It never installs anything.
use crate::store::Store;
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Duration, Utc};
use regex::Regex;
use semver::Version;
use serde::{Deserialize, Serialize};
use std::sync::{LazyLock, Mutex};

const LATEST: &str = "https://api.github.com/repos/EckPhi/billcraft/releases/latest";
const PAGES: &str = "https://github.com/EckPhi/billcraft/releases";
const RESPONSE_LIMIT: usize = 1024 * 1024;
const NOTES_LIMIT: usize = 5_000;

/// The file of a release for this computer, if BillCraft is built for it.
const FILE: Option<&str> = if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
    Some("BillCraft-macOS-arm64.dmg")
} else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
    Some("BillCraft-Linux-x86_64.tar.gz")
} else if cfg!(all(windows, target_arch = "x86_64")) {
    Some("BillCraft-Windows-x86_64.exe")
} else {
    None
};

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Release {
    pub version: String,
    /// Plain text.
    pub notes: String,
    /// The page of the release on GitHub.
    pub page: String,
    /// Whether the desktop app looked for it. A server is usually updated with Docker.
    pub desktop: bool,
    /// The file for this computer. Only for the desktop app.
    pub download: Option<String>,
}

#[derive(Default)]
pub struct Newer(Mutex<Option<Release>>);

impl Newer {
    /// The newer release that the last check found, unless checking is turned off.
    pub fn get(&self, store: &Store) -> Option<Release> {
        let release = self.0.lock().unwrap_or_else(|e| e.into_inner()).clone();
        release.filter(|_| store.read(|s| s.settings.check_for_updates))
    }

    fn set(&self, release: Option<Release>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = release;
    }
}

#[derive(Deserialize)]
struct Published {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    body: Option<String>,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
}

/// Checks at start and then once a day. `changed` runs when there is something else to show.
pub async fn worker(store: std::sync::Arc<Store>, desktop: bool, changed: impl Fn() + Send) {
    // Start-up comes first.
    tokio::time::sleep(std::time::Duration::from_secs(10)).await;
    let mut next: Option<DateTime<Utc>> = None;
    let mut shown = None;
    loop {
        let wanted = store.read(|s| s.settings.check_for_updates);
        if wanted && next.is_none_or(|at| Utc::now() >= at) {
            let pause = match check(desktop).await {
                Ok(release) => {
                    store.newer_release.set(release);
                    Duration::days(1)
                }
                Err(error) => {
                    eprintln!("Could not check for a new BillCraft version: {error:#}");
                    Duration::hours(1)
                }
            };
            next = Some(Utc::now() + pause);
        }
        let current = store.newer_release.get(&store);
        if current != shown {
            shown = current;
            changed();
        }
        // The wall clock decides, because a computer can sleep in between. The pause is short, so
        // the window bar follows the setting.
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    }
}

async fn check(desktop: bool) -> Result<Option<Release>> {
    let mut response = reqwest::Client::builder()
        .user_agent("BillCraft")
        .timeout(std::time::Duration::from_secs(20))
        .build()?
        .get(LATEST)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await?
        .error_for_status()?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            bytes.len() + chunk.len() <= RESPONSE_LIMIT,
            "The answer from GitHub is too large"
        );
        bytes.extend_from_slice(&chunk);
    }
    let file = FILE.filter(|_| desktop);
    let release = newer(&bytes, env!("BILLCRAFT_VERSION"), file)?;
    Ok(release.map(|release| Release { desktop, ..release }))
}

/// The release in the answer from GitHub, if it is stable and newer than `current`.
fn newer(answer: &[u8], current: &str, file: Option<&str>) -> Result<Option<Release>> {
    let release: Published =
        serde_json::from_slice(answer).context("GitHub sent an unexpected answer")?;
    let tag = &release.tag_name;
    let version = Version::parse(tag.strip_prefix('v').unwrap_or(tag))
        .with_context(|| format!("{tag:?} is not a version"))?;
    if release.draft
        || release.prerelease
        || !version.pre.is_empty()
        || version.cmp_precedence(&Version::parse(current)?).is_le()
    {
        return Ok(None);
    }
    // The addresses are built here, so the answer cannot lead to another website.
    let download = file
        .filter(|file| release.assets.iter().any(|asset| asset.name == **file))
        .map(|file| format!("{PAGES}/download/{tag}/{file}"));
    Ok(Some(Release {
        version: version.to_string(),
        notes: plain(&release.body.unwrap_or_default()),
        page: format!("{PAGES}/tag/{tag}"),
        desktop: false,
        download,
    }))
}

/// GitHub's generated notes without Markdown signs, authors and pull request addresses.
fn plain(notes: &str) -> String {
    static AUTHOR: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r" by @\S+ in https://\S+$").expect("valid pattern"));
    let lines: Vec<String> = notes
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.starts_with("**Full Changelog**"))
        .map(|line| {
            let line = AUTHOR.replace(line, "");
            match line.strip_prefix("* ").or_else(|| line.strip_prefix("- ")) {
                Some(item) => format!("• {item}"),
                None => line.trim_start_matches('#').trim_start().to_owned(),
            }
        })
        .collect();
    let text = lines.join("\n");
    let text = text.trim();
    match text.char_indices().nth(NOTES_LIMIT) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const DMG: Option<&str> = Some("BillCraft-macOS-arm64.dmg");

    fn answer(tag: &str) -> Vec<u8> {
        json!({"tag_name": tag, "draft": false, "prerelease": false, "body": "Notes",
            "html_url": "https://evil.example/", "assets": [{"name": "BillCraft-macOS-arm64.dmg",
            "browser_download_url": "https://evil.example/app.dmg"}]})
        .to_string()
        .into_bytes()
    }

    #[test]
    fn only_a_newer_stable_release_counts() -> Result<()> {
        let version = |tag, current| -> Result<Option<String>> {
            Ok(newer(&answer(tag), current, None)?.map(|release| release.version))
        };
        assert_eq!(version("v2.14.0", "2.13.0")?.as_deref(), Some("2.14.0"));
        assert_eq!(version("v2.10.0", "2.9.0")?.as_deref(), Some("2.10.0"));
        assert_eq!(
            version("v2.14.0", "2.14.0-rc.1")?.as_deref(),
            Some("2.14.0")
        );
        // A test build of main.
        assert_eq!(
            version("v2.14.0", "2.14.0-dev.412")?.as_deref(),
            Some("2.14.0")
        );
        for (tag, current) in [
            ("v2.13.0", "2.13.0"),
            ("v2.12.0", "2.13.0"),
            ("v2.14.0-rc.1", "2.13.0"),
            ("v2.14.0-dev.412", "2.13.0"),
            ("v2.13.0", "2.14.0-dev.412"),
            ("v2.13.0+build", "2.13.0"),
        ] {
            assert_eq!(version(tag, current)?, None, "{tag} for {current}");
        }
        for flag in ["draft", "prerelease"] {
            let mut hidden: serde_json::Value = serde_json::from_slice(&answer("v3.0.0"))?;
            hidden[flag] = json!(true);
            assert_eq!(newer(hidden.to_string().as_bytes(), "2.13.0", None)?, None);
        }
        assert!(version("latest", "2.13.0").is_err());
        assert!(newer(b"<html>", "2.13.0", None).is_err());
        Ok(())
    }

    #[test]
    fn links_lead_to_the_billcraft_repository() -> Result<()> {
        let release = newer(&answer("v2.14.0"), "2.13.0", DMG)?.unwrap();
        assert_eq!(
            release.page,
            "https://github.com/EckPhi/billcraft/releases/tag/v2.14.0"
        );
        assert_eq!(release.download.as_deref(), Some("https://github.com/EckPhi/billcraft/releases/download/v2.14.0/BillCraft-macOS-arm64.dmg"));
        // A server, and a computer without a file in this release.
        for file in [None, Some("BillCraft-Linux-x86_64.tar.gz")] {
            assert_eq!(
                newer(&answer("v2.14.0"), "2.13.0", file)?.unwrap().download,
                None
            );
        }
        Ok(())
    }

    #[test]
    fn notes_are_plain_and_short() {
        let notes = "## What's Changed\r\n* Encrypt saved credentials by @EckPhi in https://github.com/EckPhi/billcraft/pull/145\r\n\r\n\r\n**Full Changelog**: https://github.com/EckPhi/billcraft/compare/v2.11.0...v2.12.0";
        assert_eq!(plain(notes), "What's Changed\n• Encrypt saved credentials");
        assert_eq!(
            plain(&"ä".repeat(NOTES_LIMIT + 1)).chars().count(),
            NOTES_LIMIT + 1
        );
    }

    #[test]
    fn nothing_is_shown_while_checking_is_off() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let release = newer(&answer("v2.14.0"), "2.13.0", None)?;
        store.newer_release.set(release.clone());
        assert_eq!(store.newer_release.get(&store), release);
        store.update(|s| s.settings.check_for_updates = false);
        assert_eq!(store.newer_release.get(&store), None);
        Ok(())
    }
}
