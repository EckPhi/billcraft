use crate::{api_auth::Secret, cli_profiles::Profile};
#[cfg(unix)]
use anyhow::ensure;
use anyhow::{Context, Result};
use std::path::Path;

pub fn read_secret_file(path: &Path) -> Result<Secret> {
    #[cfg(unix)]
    {
        use std::{
            io::Read,
            os::unix::fs::{MetadataExt, OpenOptionsExt},
        };
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .map_err(|_| anyhow::anyhow!("Could not open protected credential file"))?;
        let metadata = file.metadata()?;
        // SAFETY: geteuid has no arguments or preconditions.
        let uid = unsafe { libc::geteuid() };
        ensure!(
            metadata.is_file() && metadata.uid() == uid && metadata.mode() & 0o077 == 0,
            "Credential file must be owned by you and accessible only to you (chmod 600)"
        );
        let mut value = String::new();
        file.take(4097)
            .read_to_string(&mut value)
            .map_err(|_| anyhow::anyhow!("Could not read credential file"))?;
        Secret::new(value)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        anyhow::bail!("Protected credential files require Unix permission checks; use environment injection on this platform")
    }
}

/// Resolution order: an explicit `--credential-file`, then the selected profile's own source,
/// then the global `BC_API_TOKEN` / `BC_API_TOKEN_FILE` injection. A profile's own source wins so
/// a global token meant for one server is never sent to a profile configured for another.
pub fn resolve(
    profile: &Profile,
    explicit_file: Option<&Path>,
    env: impl Fn(&str) -> Option<String>,
) -> Result<Secret> {
    if let Some(path) = explicit_file {
        return read_secret_file(path);
    }
    let global = (env("BC_API_TOKEN"), env("BC_API_TOKEN_FILE"));
    if let (Some(_), Some(_)) = global {
        anyhow::bail!("Set only one of BC_API_TOKEN and BC_API_TOKEN_FILE");
    }
    if let Some(name) = &profile.credential_env {
        return Secret::new(
            env(name).context("Profile credential environment variable is not set")?,
        );
    }
    if let Some(path) = &profile.credential_file {
        return read_secret_file(path);
    }
    match global {
        (Some(value), None) => Secret::new(value),
        (None, Some(path)) => read_secret_file(Path::new(&path)),
        _ => anyhow::bail!(
            "Set BC_API_TOKEN or BC_API_TOKEN_FILE, or configure a profile credential source"
        ),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[test]
    fn secret_files_require_owner_only_access_and_reject_symlinks() -> anyhow::Result<()> {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("token");
        std::fs::write(&path, "sentinel-secret\n")?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))?;
        assert!(read_secret_file(&path).is_err());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        assert_eq!(read_secret_file(&path)?.expose(), "sentinel-secret");
        let link = dir.path().join("link");
        symlink(&path, &link)?;
        assert!(read_secret_file(&link).is_err());
        std::fs::write(&path, "one\ntwo")?;
        assert!(read_secret_file(&path).is_err());
        Ok(())
    }
}

#[cfg(test)]
mod resolution_tests {
    use super::*;
    fn profile() -> Profile {
        Profile {
            url: "https://server.example".into(),
            org: "org".into(),
            credential_env: Some("PROFILE_TOKEN".into()),
            credential_file: None,
        }
    }
    #[test]
    fn profile_sources_win_over_global_injection_and_never_fall_through() -> Result<()> {
        let env = |name: &str| match name {
            "BC_API_TOKEN" => Some("global".into()),
            "PROFILE_TOKEN" => Some("profile".into()),
            _ => None,
        };
        // The profile's own source wins over global injection.
        assert_eq!(resolve(&profile(), None, env)?.expose(), "profile");
        // A configured but missing profile source fails instead of using the global token.
        assert!(resolve(&profile(), None, |name| if name == "BC_API_TOKEN" {
            Some("global".into())
        } else {
            None
        })
        .is_err());
        // Profiles without their own source use global injection.
        let mut sourceless = profile();
        sourceless.credential_env = None;
        assert_eq!(resolve(&sourceless, None, env)?.expose(), "global");
        assert!(
            resolve(&sourceless, None, |name| if name == "BC_API_TOKEN" {
                Some("".into())
            } else {
                None
            })
            .is_err()
        );
        assert!(resolve(&profile(), None, |_| None).is_err());
        assert!(resolve(&profile(), None, |_| Some("conflict".into())).is_err());
        assert!(resolve(&profile(), Some(Path::new("/does-not-exist")), env).is_err());
        Ok(())
    }
}
