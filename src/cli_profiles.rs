//! CLI configuration deliberately does not open the application's locked Store.
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub url: String,
    pub org: String,
    pub credential_env: Option<String>,
    pub credential_file: Option<PathBuf>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profiles {
    pub version: u32,
    pub default: Option<String>,
    pub profiles: BTreeMap<String, Profile>,
}
impl Default for Profiles {
    fn default() -> Self {
        Self {
            version: 1,
            default: None,
            profiles: BTreeMap::new(),
        }
    }
}
impl Profiles {
    pub fn load(path: &Path) -> Result<Self> {
        let Some(path) = trusted_config_path(path, false)? else {
            return Ok(Self::default());
        };
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let file = match options.open(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(_) => anyhow::bail!("Could not read trusted CLI configuration"),
        };
        ensure!(
            file.metadata()?.is_file(),
            "CLI configuration must be a regular file"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let metadata = file.metadata()?;
            // SAFETY: geteuid has no preconditions.
            ensure!(
                metadata.uid() == unsafe { libc::geteuid() } && metadata.mode() & 0o022 == 0,
                "CLI configuration must be owned by you and not writable by group or others"
            );
        }
        let mut bytes = Vec::new();
        file.take(2 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .context("Could not read CLI configuration")?;
        ensure!(
            bytes.len() <= 2 * 1024 * 1024,
            "CLI configuration is too large"
        );
        let config: Self = serde_json::from_slice(&bytes)
            .map_err(|_| anyhow::anyhow!("Invalid CLI configuration"))?;
        ensure!(config.version == 1, "Unsupported CLI configuration version");
        for (name, p) in &config.profiles {
            validate(
                name,
                &p.url,
                &p.org,
                p.credential_env.as_deref(),
                p.credential_file.as_deref(),
            )?;
        }
        Ok(config)
    }
    pub fn save(&self, path: &Path) -> Result<()> {
        let path = trusted_config_path(path, true)?
            .context("Could not create CLI configuration directory")?;
        let parent = path.parent().context("Invalid CLI configuration path")?;
        let mut file = tempfile::NamedTempFile::new_in(parent)
            .context("Could not create CLI configuration")?;
        serde_json::to_writer_pretty(&mut file, self)?;
        file.as_file().sync_all()?;
        file.persist(&path)
            .map_err(|_| anyhow::anyhow!("Could not save CLI configuration"))?;
        Ok(())
    }
    pub fn add(
        &mut self,
        name: &str,
        url: &str,
        org: &str,
        credential_env: Option<String>,
        credential_file: Option<PathBuf>,
        replace: bool,
    ) -> Result<()> {
        validate(
            name,
            url,
            org,
            credential_env.as_deref(),
            credential_file.as_deref(),
        )?;
        ensure!(
            replace || !self.profiles.contains_key(name),
            "Profile exists; use --replace"
        );
        self.profiles.insert(
            name.into(),
            Profile {
                url: crate::instances::instance_url(url)?,
                org: org.into(),
                credential_env,
                credential_file,
            },
        );
        Ok(())
    }
    pub fn remove(&mut self, name: &str) -> Result<()> {
        ensure!(self.profiles.remove(name).is_some(), "Unknown profile");
        if self.default.as_deref() == Some(name) {
            self.default = None;
        }
        Ok(())
    }
    pub fn select(&self, name: Option<&str>) -> Result<&Profile> {
        let name = name
            .or(self.default.as_deref())
            .context("Select --profile or configure a default profile")?;
        self.profiles.get(name).context("Unknown profile")
    }
}
/// Resolve to a trusted directory before opening the file, so an untrusted symlink
/// in the original path cannot redirect the subsequent read or atomic replacement.
fn trusted_config_path(path: &Path, create: bool) -> Result<Option<PathBuf>> {
    let name = path
        .file_name()
        .context("Specify a CLI configuration filename")?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    if create {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder
            .create(parent)
            .context("Could not create CLI configuration directory")?;
    }
    let metadata = match std::fs::symlink_metadata(parent) {
        Ok(metadata) => metadata,
        Err(e) if !create && e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => anyhow::bail!("Could not access CLI configuration directory"),
    };
    ensure!(
        metadata.is_dir() && !metadata.file_type().is_symlink(),
        "CLI configuration directory must not be a symlink"
    );
    let parent =
        std::fs::canonicalize(parent).context("Could not resolve CLI configuration directory")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid has no preconditions.
        let uid = unsafe { libc::geteuid() };
        let metadata = std::fs::metadata(&parent)?;
        ensure!(
            metadata.uid() == uid && metadata.mode() & 0o022 == 0,
            "CLI configuration directory must be owned by you and not writable by group or others"
        );
        for ancestor in parent.ancestors().skip(1) {
            let metadata = std::fs::metadata(ancestor)?;
            ensure!(
                (metadata.uid() == 0 || metadata.uid() == uid)
                    && (metadata.mode() & 0o022 == 0 || metadata.mode() & 0o1000 != 0),
                "CLI configuration has an untrusted ancestor directory"
            );
        }
    }
    let target = parent.join(name);
    if create {
        if let Ok(metadata) = std::fs::symlink_metadata(&target) {
            ensure!(
                metadata.is_file() && !metadata.file_type().is_symlink(),
                "CLI configuration must be a regular file, not a symlink"
            );
        }
    }
    Ok(Some(target))
}

/// Stable sibling lock serializes setup jobs across the full read-modify-write cycle.
pub fn config_lock(path: &Path) -> Result<std::fs::File> {
    let path =
        trusted_config_path(path, true)?.context("Could not create CLI configuration directory")?;
    let mut name = path
        .file_name()
        .context("Invalid CLI configuration path")?
        .to_os_string();
    name.push(".lock");
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options
        .open(path.with_file_name(name))
        .context("Could not open CLI configuration lock")?;
    ensure!(
        file.metadata()?.is_file(),
        "CLI configuration lock must be a regular file"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = file.metadata()?;
        // SAFETY: geteuid has no preconditions.
        ensure!(
            metadata.uid() == unsafe { libc::geteuid() } && metadata.mode() & 0o077 == 0,
            "CLI configuration lock must be owned by you and accessible only to you"
        );
    }
    file.lock().context("Could not lock CLI configuration")?;
    Ok(file)
}

fn validate(
    name: &str,
    url: &str,
    org: &str,
    env: Option<&str>,
    file: Option<&Path>,
) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name.len() <= 100
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
        "Use letters, numbers, hyphens or underscores for the profile name"
    );
    crate::instances::instance_url(url)?;
    ensure!(
        !org.is_empty() && org.len() <= 200 && org.bytes().all(|b| b.is_ascii_graphic()),
        "Enter an organization ID"
    );
    ensure!(
        env.is_none() || file.is_none(),
        "Choose one profile credential source"
    );
    if let Some(env) = env {
        ensure!(
            !env.is_empty()
                && env.bytes().enumerate().all(|(i, b)| b == b'_'
                    || b.is_ascii_alphabetic()
                    || (i > 0 && b.is_ascii_digit())),
            "Invalid credential environment variable name"
        );
    }
    if let Some(file) = file {
        ensure!(!file.as_os_str().is_empty(), "Enter a credential file path");
    }
    Ok(())
}
pub fn config_path() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("BC_CLI_CONFIG") {
        return Ok(path.into());
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    let base = if cfg!(target_os = "macos") {
        home.context("HOME is not set")?
            .join("Library/Application Support/BillCraft")
    } else if cfg!(windows) {
        PathBuf::from(std::env::var_os("APPDATA").context("APPDATA is not set")?).join("BillCraft")
    } else {
        match std::env::var_os("XDG_CONFIG_HOME") {
            Some(path) => PathBuf::from(path),
            None => home.context("HOME is not set")?.join(".config"),
        }
        .join("billcraft")
    };
    Ok(base.join("cli-profiles.json"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn profiles_select_explicit_over_default_and_never_fallback() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("profiles.json");
        let mut config = Profiles::default();
        config.add("one", "https://one.example/", "org-one", None, None, false)?;
        config.add("two", "https://two.example", "org-two", None, None, false)?;
        config.default = Some("one".into());
        config.save(&path)?;
        let mut config = Profiles::load(&path)?;
        assert_eq!(config.select(None)?.org, "org-one");
        assert_eq!(config.select(Some("two"))?.url, "https://two.example");
        assert!(config.select(Some("typo")).is_err());
        assert!(config
            .add("one", "https://new.example", "org", None, None, false)
            .is_err());
        config.remove("one")?;
        assert!(config.select(None).is_err());
        assert!(Profiles::load(&dir.path().join("missing"))?
            .select(None)
            .is_err());
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod integrity_tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};
    #[test]
    fn refuses_configuration_that_another_user_can_replace() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("profiles.json");
        Profiles::default().save(&path)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666))?;
        assert!(Profiles::load(&path).is_err());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        let link = directory.path().join("link.json");
        symlink(&path, &link)?;
        assert!(Profiles::load(&link).is_err());
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o777))?;
        assert!(Profiles::load(&path).is_err());
        assert!(Profiles::default().save(&path).is_err());
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))?;
        Ok(())
    }
}
