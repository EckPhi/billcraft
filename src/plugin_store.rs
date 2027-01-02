use crate::model::{new_id, PluginEntry, PluginSource, Settings, State};
use crate::store::Store;
use anyhow::{anyhow, bail, Context, Result};
use chrono::Utc;
use futures_util::{stream, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::process::Command;

pub(super) const MAX_DEFINITION: usize = 2 * 1024 * 1024;

pub const OFFICIAL: &str = "official";

pub mod assign;
pub(crate) mod catalog_index;
mod http_source;
pub mod included;
pub mod installed;
pub mod missing;
pub mod package;
pub mod pending;
pub(crate) mod wasm_archive;
use package::version;
use wasm_archive::Package as SourcePackage;

#[cfg(test)]
mod compatibility_tests;
#[cfg(test)]
mod http_tests;
#[cfg(test)]
mod organization_tests;

#[derive(Serialize)]
pub struct CatalogFile {
    pub file: String,
    /// The package ID. A source can name the file differently.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub location: String,
    pub incompatibility: Option<String>,
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_capability: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

#[derive(Deserialize)]
pub struct SourceInput {
    pub name: String,
    pub source_type: String,
    pub location: String,
}

pub fn sources(settings: &Settings) -> Vec<PluginSource> {
    let repo = settings.plugin_repo.trim();
    let repo = if repo.is_empty() {
        "invoiceradar/plugins"
    } else {
        repo
    };
    let mut stores = vec![PluginSource {
        id: OFFICIAL.into(),
        name: "Official".into(),
        source_type: "git".into(),
        location: format!("https://github.com/{repo}.git"),
    }];
    stores.push(PluginSource {
        id: crate::export::package::SOURCE.into(),
        name: "BillCraft Plugins".into(),
        source_type: "index".into(),
        location: catalog_index::URL.into(),
    });
    stores.extend(settings.plugin_sources.clone());
    stores
}

/// Whether the plugin is an unchanged one from a source of the server.
pub fn managed(settings: &Settings, plugin: &PluginEntry) -> bool {
    let known = || {
        let mut sources = sources(settings).into_iter();
        sources.any(|source| source.id == plugin.source_category)
    };
    !plugin.is_modified && !plugin.source_file.is_empty() && known()
}

fn get_source(settings: &Settings, id: &str) -> Result<PluginSource> {
    sources(settings)
        .into_iter()
        .find(|source| source.id == id)
        .ok_or_else(|| anyhow!("Plugin source is no longer configured"))
}

pub fn add_source(store: &Store, input: SourceInput) -> Result<PluginSource> {
    save_source(store, None, input)
}

pub fn update_source(store: &Store, id: &str, input: SourceInput) -> Result<PluginSource> {
    if matches!(id, OFFICIAL | crate::export::package::SOURCE) {
        bail!("The official plugin source cannot be edited");
    }
    save_source(store, Some(id), input)
}

fn save_source(store: &Store, id: Option<&str>, input: SourceInput) -> Result<PluginSource> {
    let name = input.name.trim();
    let location = input.location.trim();
    if name.is_empty()
        || ["All", "Official"]
            .iter()
            .any(|n| n.eq_ignore_ascii_case(name))
    {
        bail!("Enter a distinct source name");
    }
    let location = match input.source_type.as_str() {
        "local" => {
            let path = Path::new(location);
            if !path.is_absolute() || !path.is_dir() {
                bail!("Enter an existing absolute folder path on the BillCraft server");
            }
            path.canonicalize()?.display().to_string()
        }
        "git" => {
            let url = reqwest::Url::parse(location).context("Enter an HTTPS Git repository URL")?;
            if url.scheme() != "https"
                || url.host_str().is_none()
                || !url.username().is_empty()
                || url.password().is_some()
                || url.query().is_some()
                || url.fragment().is_some()
            {
                bail!("Enter an HTTPS Git repository URL without credentials");
            }
            url.to_string()
        }
        "http" => http_source::directory_url(location)?.to_string(),
        _ => bail!("Choose a local folder, HTTP(S) directory, or Git repository"),
    };
    store.update(|state| {
        let index = id
            .map(|id| {
                state
                    .settings
                    .plugin_sources
                    .iter()
                    .position(|s| s.id == id)
                    .ok_or_else(|| anyhow!("Plugin source is no longer configured"))
            })
            .transpose()?;
        if sources(&state.settings).iter().any(|s| {
            Some(s.id.as_str()) != id
                && (s.name.eq_ignore_ascii_case(name) || s.location == location)
        }) {
            bail!("This plugin source already exists");
        }
        let source = PluginSource {
            id: id.map(str::to_owned).unwrap_or_else(new_id),
            name: name.into(),
            source_type: input.source_type,
            location,
        };
        if let Some(index) = index {
            state.settings.plugin_sources[index] = source.clone();
        } else {
            state.settings.plugin_sources.push(source.clone());
        }
        Ok(source)
    })
}

pub fn remove_source(store: &Store, id: &str) -> Result<()> {
    if matches!(id, OFFICIAL | crate::export::package::SOURCE) {
        bail!("The official plugin source cannot be removed");
    }
    store.update(|state| {
        if state
            .plugins
            .every()
            .iter()
            .any(|p| p.source_category == id)
        {
            bail!("Remove the installed plugins from this source in every organization first");
        }
        state
            .settings
            .plugin_sources
            .retain(|source| source.id != id);
        Ok(())
    })
}

fn entry(
    id: Option<String>,
    def: Value,
    source: &str,
    file: &str,
    location: String,
    url: String,
) -> Result<PluginEntry> {
    let metadata = package::validate(&def, is_v2_file(file))?;
    Ok(PluginEntry {
        id: id.unwrap_or(metadata.id),
        org_id: String::new(),
        name: metadata.name,
        description: def["description"].as_str().unwrap_or("").into(),
        homepage: def["homepage"].as_str().unwrap_or("").into(),
        version: metadata.version,
        installed_revision: package::is_wasm_supplier(&def).then(new_id),
        definition: def,
        wasm_module: Default::default(),
        latest_version: None,
        file_path: location,
        is_modified: false,
        updated_at: Utc::now(),
        source_url: url,
        source_category: source.into(),
        source_file: file.into(),
        original_definition: None,
    })
}

pub fn seed(store: &Store) {
    store.update(|state| {
        for p in state.plugins.every_mut() {
            if p.source_url == "builtin" {
                // BillCraft no longer bundles plugins; keep earlier installs as saved definitions.
                p.source_url.clear();
                p.source_file.clear();
                p.source_category = "local".into();
                p.file_path.clear();
            } else if p.source_category == crate::export::package::SOURCE {
                if p.file_path.is_empty()
                    || p.file_path
                        .starts_with("https://github.com/EckPhi/billcraft-plugins.git/")
                {
                    p.file_path = format!("BillCraft Plugins / {}", p.source_file);
                }
            } else if p.source_url.starts_with("https://") && p.source_file.is_empty() {
                migrate_url(p, &state.settings);
            }
        }
        for p in state.plugins.every_mut() {
            if p.version.is_empty() {
                p.version = version(&p.definition);
            }
            if p.source_category.is_empty() || p.source_category == "other" {
                p.source_category = "local".into();
            }
            if p.file_path.is_empty() {
                p.file_path = if p.source_url.starts_with("https://") {
                    p.source_url.clone()
                } else {
                    format!("Saved definition ({})", p.id)
                };
            }
        }
        state
            .plugins
            .every_mut()
            .sort_by_cached_key(|p| p.name.to_lowercase());
    });
}

fn migrate_url(p: &mut PluginEntry, settings: &Settings) {
    let official = sources(settings).remove(0);
    let repo = official
        .location
        .trim_start_matches("https://github.com/")
        .trim_end_matches(".git");
    p.file_path = p.source_url.clone();
    p.source_category = "local".into();
    if let Some(rest) = p
        .source_url
        .strip_prefix(&format!("https://raw.githubusercontent.com/{repo}/"))
    {
        if let Some(path) = rest.strip_prefix("main/") {
            if let Some(file) = git_catalog_file(path) {
                p.source_category = OFFICIAL.into();
                p.source_file = file.into();
            }
        }
    }
}

fn valid_file(file: &str) -> bool {
    !file.contains(['/', '\\', ':']) && (file.ends_with(".json") || file.ends_with(".zip"))
}

const V2_PREFIX: &str = "plugins-v2/";

fn is_v2_file(file: &str) -> bool {
    file.strip_prefix(V2_PREFIX).is_some_and(valid_file)
}

fn git_catalog_file(path: &str) -> Option<&str> {
    if is_v2_file(path) {
        Some(path)
    } else {
        path.strip_prefix("plugins/")
            .filter(|file| valid_file(file))
    }
}

fn git_path(file: &str) -> Option<String> {
    if is_v2_file(file) {
        Some(file.into())
    } else {
        valid_file(file).then(|| format!("plugins/{file}"))
    }
}

fn regular_git_paths(output: &[u8]) -> impl Iterator<Item = &str> {
    output.split(|&byte| byte == 0).filter_map(|line| {
        let line = std::str::from_utf8(line).ok()?;
        let (meta, path) = line.split_once('\t')?;
        (meta.starts_with("100644 blob ") || meta.starts_with("100755 blob ")).then_some(path)
    })
}

async fn git(args: &[&str]) -> Result<Vec<u8>> {
    use std::process::Stdio;
    use tokio::io::AsyncReadExt;

    let operation = if args.first() == Some(&"clone") {
        "clone"
    } else {
        args.get(2).copied().unwrap_or("command")
    };
    let mut command = Command::new("git");
    #[cfg(windows)]
    command.creation_flags(crate::secrets::NO_CONSOLE_WINDOW);
    let mut child = command
        .env_clear()
        .envs(std::env::vars_os().filter(|(key, _)| {
            // Windows writes some of them as "Path" and "SystemRoot".
            let key = key.to_str().map(str::to_ascii_uppercase);
            matches!(
                key.as_deref(),
                Some("PATH" | "SYSTEMROOT" | "TMPDIR" | "TEMP" | "TMP")
            )
        }))
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("GIT_ALLOW_PROTOCOL", "https")
        .kill_on_drop(true)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| {
            format!("Could not run Git {operation}; install git on the BillCraft server")
        })?;
    let limit = if operation == "show" {
        MAX_DEFINITION
    } else {
        8 * MAX_DEFINITION
    };
    let mut stdout = child.stdout.take().unwrap().take(limit as u64 + 1);
    let mut stderr = child.stderr.take().unwrap().take(64 * 1024 + 1);
    let mut bytes = Vec::new();
    let mut errors = Vec::new();
    let status = tokio::time::timeout(Duration::from_secs(45), async {
        tokio::try_join!(
            async {
                stdout.read_to_end(&mut bytes).await?;
                anyhow::ensure!(
                    bytes.len() <= limit,
                    "Git {operation} output exceeds size limit"
                );
                Ok::<_, anyhow::Error>(())
            },
            async {
                stderr.read_to_end(&mut errors).await?;
                anyhow::ensure!(
                    errors.len() <= 64 * 1024,
                    "Git {operation} error output exceeds size limit"
                );
                Ok::<_, anyhow::Error>(())
            },
            async { Ok::<_, anyhow::Error>(child.wait().await?) },
        )
        .map(|(_, _, status)| status)
    })
    .await
    .with_context(|| format!("Git {operation} timed out after 45 seconds"))??;

    if !status.success() {
        bail!(GitFailed(format!(
            "Git {operation} failed ({status}): {}",
            String::from_utf8_lossy(&errors).trim()
        )));
    }
    Ok(bytes)
}

/// What Git said, which can contain the address of the source.
#[derive(Debug)]
pub struct GitFailed(String);

impl std::fmt::Display for GitFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for GitFailed {}

async fn clone_source(source: &PluginSource) -> Result<tempfile::TempDir> {
    // Validate again because older settings can populate the official URL.
    let url = reqwest::Url::parse(&source.location)?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        bail!("Enter an HTTPS Git repository URL without credentials");
    }
    let dir = tempfile::tempdir()?;
    let mut args = vec!["clone", "--quiet", "--bare", "--depth=1", "--no-tags"];
    args.extend([
        "--",
        url.as_str(),
        dir.path().to_str().context("Invalid temporary directory")?,
    ]);
    git(&args).await?;
    Ok(dir)
}

fn display_location(source: &PluginSource, file: &str) -> String {
    if source.id == crate::export::package::SOURCE {
        format!("BillCraft Plugins / {file}")
    } else if source.source_type == "local" {
        Path::new(&source.location).join(file).display().to_string()
    } else if source.source_type == "http" {
        http_source::file_url(&source.location, file)
            .map(|url| url.to_string())
            .unwrap_or_else(|_| source.location.clone())
    } else {
        format!(
            "{}/{}",
            source.location,
            git_path(file).unwrap_or_else(|| file.into())
        )
    }
}

pub async fn catalog_response(store: &Store, org: &str, id: &str, refresh: bool) -> Result<Value> {
    if id == crate::export::package::SOURCE {
        let snapshot = store.official_plugins.snapshot(&store.dir, refresh).await?;
        let host = catalog_index::host_version();
        let mut updates = serde_json::Map::new();
        let mut blocked_updates = serde_json::Map::new();
        store.read(|state| {
            for plugin in state.plugins.of(org).filter(|p| p.source_category == id) {
                let Ok(Some(indexed)) = official_plugin(&snapshot.index, plugin) else {
                    continue;
                };
                if let Some(release) = indexed.update(&plugin.version) {
                    updates.insert(
                        plugin.id.clone(),
                        json!({
                            "installed": plugin.version,
                            "version": release.version.to_string(),
                            "sha256": release.sha256,
                        }),
                    );
                }
                if let Some(blocked) = indexed.blocked_update(&plugin.version, &host) {
                    blocked_updates.insert(plugin.id.clone(), json!(blocked));
                }
            }
        });
        return Ok(json!({
            "plugins": snapshot.index.rows(),
            "warning": snapshot.warning,
            "updates": updates,
            "blocked_updates": blocked_updates,
            "verified_at": snapshot.verified_at,
        }));
    }
    Ok(json!({ "plugins": catalog(store, id).await? }))
}

pub async fn catalog(store: &Store, id: &str) -> Result<Vec<CatalogFile>> {
    if id == crate::export::package::SOURCE {
        return Ok(store
            .official_plugins
            .snapshot(&store.dir, false)
            .await?
            .index
            .rows());
    }
    let started = Instant::now();
    let source = store.read(|state| get_source(&state.settings, id));
    let location = source.as_ref().ok().map(|s| {
        if s.source_type == "local" {
            return s.location.clone();
        }
        // Legacy configuration may contain credentials; never write those to logs.
        reqwest::Url::parse(&s.location)
            .map(|mut url| {
                let _ = url.set_username("");
                let _ = url.set_password(None);
                url.set_query(None);
                url.set_fragment(None);
                url.to_string()
            })
            .unwrap_or_else(|_| "[invalid registry URL]".into())
    });
    eprintln!(
        "{}",
        json!({
            "timestamp": Utc::now().to_rfc3339(), "level": "info",
            "event": "plugin_catalog_started", "source_id": id, "location": location,
        })
    );
    let result = match source {
        Ok(source) => catalog_source(&source).await,
        Err(error) => Err(error),
    };
    let mut record = json!({
        "timestamp": Utc::now().to_rfc3339(), "source_id": id, "location": location,
        "elapsed_ms": started.elapsed().as_millis(),
    });
    match &result {
        Ok(items) => {
            record["level"] = json!("info");
            record["event"] = json!("plugin_catalog_completed");
            record["plugins"] = json!(items.len());
            record["incompatible"] = json!(items
                .iter()
                .filter(|item| item.incompatibility.is_some())
                .count());
        }
        Err(error) => {
            record["level"] = json!("error");
            record["event"] = json!("plugin_catalog_failed");
            record["error"] = json!(format!("{error:#}"));
        }
    }
    eprintln!("{record}");
    result
}

async fn catalog_source(source: &PluginSource) -> Result<Vec<CatalogFile>> {
    let http = if source.source_type == "http" {
        Some(http_source::Directory::new(&source.location)?)
    } else {
        None
    };
    let checkout = if source.source_type == "git" {
        Some(clone_source(source).await?)
    } else {
        None
    };
    let git_dir = checkout
        .as_ref()
        .map(|dir| dir.path().to_str().context("Invalid temporary directory"))
        .transpose()?;
    let files: Vec<String> = if let Some(directory) = &http {
        directory.files().await?
    } else if let Some(path) = git_dir {
        let output = git(&[
            "--git-dir",
            path,
            "ls-tree",
            "-r",
            "-z",
            "HEAD",
            "--",
            "plugins",
            "plugins-v2",
        ])
        .await?;
        regular_git_paths(&output)
            .filter_map(git_catalog_file)
            .map(str::to_owned)
            .collect()
    } else {
        let mut files = Vec::new();
        let mut entries = tokio::fs::read_dir(&source.location)
            .await
            .context("Could not read the local plugin source directory")?;
        while let Some(entry) = entries.next_entry().await? {
            if entry.file_type().await?.is_file() {
                if let Ok(file) = entry.file_name().into_string() {
                    if valid_file(&file) {
                        files.push(file);
                    }
                }
            }
        }
        files
    };
    let mut items: Vec<_> = stream::iter(files)
        .map(|file| {
            let http = http.as_ref();
            async move {
                let bytes = if let Some(directory) = http {
                    directory.read(&file).await
                } else {
                    source_bytes(source, &file, git_dir).await
                };
                let (id, kind, incompatibility, host_capability) = match bytes {
                    Ok(bytes) => catalog_compatibility(bytes, &file).await,
                    Err(error) => {
                        eprintln!(
                            "{}",
                            json!({
                                "timestamp": Utc::now().to_rfc3339(), "level": "error",
                                "event": "plugin_catalog_file_failed", "source_id": source.id,
                                "file": file, "error": format!("{error:#}"),
                            })
                        );
                        (None, None, Some(error.to_string()), None)
                    }
                };
                CatalogFile {
                    location: display_location(source, &file),
                    file,
                    id,
                    incompatibility,
                    kind,
                    host_capability,
                    name: None,
                    version: None,
                    sha256: None,
                }
            }
        })
        .buffered(8)
        .collect()
        .await;
    items.sort_by_cached_key(|item| item.file.to_lowercase());
    Ok(items)
}

fn validate_module(package: &SourcePackage) -> Result<()> {
    if package.definition["kind"] == package::EXPORTER {
        let manifest = crate::export::package::Manifest::parse(&package.definition)?;
        crate::export::runtime::module(&manifest, &package.module)?;
    } else if package.definition["kind"] == package::FINANCIAL_INTEGRATION {
        crate::financial::wasm::module(&package.definition, &package.module)?;
    } else if package.definition["kind"] == package::OCR_PROVIDER {
        crate::payment::plugin::check(&package.definition, &package.module)?;
    } else {
        let manifest = crate::supplier::wasm::Package::from_definition(&package.definition)?
            .bind_module(package.module.clone());
        manifest.validate(&package.definition)?;
    }
    Ok(())
}

async fn validate_wasm(package: SourcePackage) -> Result<SourcePackage> {
    if !package::is_wasm(&package.definition) {
        return Ok(package);
    }
    let permit = crate::supplier::wasm::VALIDATIONS.acquire().await?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        validate_module(&package)?;
        Ok(package)
    })
    .await?
}

async fn catalog_compatibility(
    bytes: Vec<u8>,
    file: &str,
) -> (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<Value>,
) {
    let id_of = |definition: &Value| definition["id"].as_str().map(str::to_owned);
    let (definition, id, kind) = if file.ends_with(".zip") {
        match SourcePackage::read_manifest(&bytes) {
            Ok(definition) => {
                let kind = package::catalog_kind(&definition, true).map(str::to_owned);
                let id = id_of(&definition);
                (SourcePackage::from_manifest(&bytes, definition), id, kind)
            }
            Err(error) => {
                // A malformed archive still belongs in the catalog with its error.
                return (None, None, Some(format!("{error:#}")), None);
            }
        }
    } else {
        match serde_json::from_slice::<Value>(&bytes).context("Invalid plugin JSON") {
            Ok(definition) => {
                let kind = package::catalog_kind(&definition, is_v2_file(file)).map(str::to_owned);
                let id = id_of(&definition);
                (SourcePackage::json(definition), id, kind)
            }
            Err(error) => return (None, None, Some(format!("{error:#}")), None),
        }
    };
    let result = async {
        let package = definition?;
        ensure_not_reserved(&package.definition)?;
        if !file.ends_with(".zip") {
            package::validate(&package.definition, is_v2_file(file))?;
        }
        validate_wasm(package).await
    }
    .await;
    match result {
        Ok(package) => (
            id,
            kind,
            None,
            package.definition.get("hostCapability").cloned(),
        ),
        Err(error) => (id, kind, Some(format!("{error:#}")), None),
    }
}

async fn read_source(source: &PluginSource, file: &str) -> Result<SourcePackage> {
    let checkout = if source.source_type == "git" {
        Some(clone_source(source).await?)
    } else {
        None
    };
    let git_dir = checkout
        .as_ref()
        .map(|dir| dir.path().to_str().context("Invalid temporary directory"))
        .transpose()?;
    if let Some(dir) = git_dir {
        let path = git_path(file).context("Choose a plugin JSON or ZIP file from this source")?;
        let output = git(&["--git-dir", dir, "ls-tree", "-z", "HEAD", "--", &path]).await?;
        if !regular_git_paths(&output).any(|entry| entry == path) {
            bail!("Choose a regular plugin file");
        }
    }
    let bytes = source_bytes(source, file, git_dir).await?;
    validate_wasm(SourcePackage::from_source(&bytes, file)?).await
}

async fn source_bytes(source: &PluginSource, file: &str, git_dir: Option<&str>) -> Result<Vec<u8>> {
    if let Some(dir) = git_dir {
        let path = git_path(file).context("Choose a plugin JSON or ZIP file from this source")?;
        return git(&["--git-dir", dir, "show", &format!("HEAD:{path}")]).await;
    }
    if !valid_file(file) {
        bail!("Choose a plugin JSON or ZIP file from this source");
    }
    if source.source_type == "http" {
        return http_source::Directory::new(&source.location)?
            .read(file)
            .await;
    }
    let path: PathBuf = Path::new(&source.location).join(file);
    if !tokio::fs::symlink_metadata(&path).await?.is_file() {
        bail!("Choose a regular plugin file");
    }
    use tokio::io::AsyncReadExt;
    let mut options = tokio::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let file = options.open(path).await?;
    anyhow::ensure!(
        file.metadata().await?.is_file(),
        "Choose a regular plugin file"
    );
    let mut bytes = Vec::new();
    file.take(MAX_DEFINITION as u64 + 1)
        .read_to_end(&mut bytes)
        .await?;
    anyhow::ensure!(
        bytes.len() <= MAX_DEFINITION,
        "Plugin definition exceeds size limit"
    );
    Ok(bytes)
}

fn normalized_url(url: &str) -> Result<reqwest::Url> {
    let url = url.trim();
    let raw = if let Some(rest) = url
        .strip_prefix("https://github.com/")
        .filter(|rest| !rest.contains("/releases/download/"))
    {
        format!(
            "https://raw.githubusercontent.com/{}",
            rest.replacen("/blob/", "/", 1)
        )
    } else {
        url.into()
    };
    let url = reqwest::Url::parse(&raw).context("Enter an HTTPS plugin package address")?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        bail!("Enter an HTTPS plugin package address without credentials");
    }
    Ok(url)
}

async fn read_url(url: &str) -> Result<SourcePackage> {
    let client = reqwest::Client::builder()
        .https_only(true)
        .timeout(Duration::from_secs(20))
        .build()?;
    let response = client
        .get(normalized_url(url)?)
        .header("User-Agent", "billcraft")
        .send()
        .await?
        .error_for_status()?;
    let file = normalized_url(url)?.path().to_owned();
    let bytes = response_bytes(response).await?;
    validate_wasm(SourcePackage::from_source(&bytes, &file)?).await
}

pub(super) async fn response_bytes(mut response: reqwest::Response) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        anyhow::ensure!(
            chunk.len() <= MAX_DEFINITION - bytes.len(),
            "Plugin source response exceeds size limit"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn ensure_not_reserved(definition: &Value) -> Result<()> {
    let id = &definition["id"];
    anyhow::ensure!(
        !crate::plugin_store::included::reserved(id),
        crate::plugin_store::included::reserved_message(id)
    );
    Ok(())
}

/// `plugins` are those of the organization that gets the package.
fn check_package_duplicate<'a>(
    plugins: impl Iterator<Item = &'a PluginEntry> + Clone,
    definition: &Value,
) -> Result<()> {
    ensure_not_reserved(definition)?;
    if definition["kind"] == package::EXPORTER
        && plugins.clone().any(|entry| {
            entry.definition["kind"] == package::EXPORTER
                && entry.definition["id"] == definition["id"]
        })
    {
        bail!("This exporter package ID is already installed");
    }
    if definition["kind"] == package::SUPPLIER_PROVIDER
        && plugins.clone().any(|entry| {
            entry.definition["kind"] == package::SUPPLIER_PROVIDER
                && entry.definition["id"] == definition["id"]
                && (package::is_wasm_supplier(definition)
                    || package::is_wasm_supplier(&entry.definition))
        })
    {
        bail!("This supplier package ID is already installed");
    }
    if definition["kind"] == package::FINANCIAL_INTEGRATION
        && plugins.clone().any(|entry| {
            entry.definition["kind"] == package::FINANCIAL_INTEGRATION
                && entry.definition["id"] == definition["id"]
        })
    {
        bail!("This financial integration package ID is already installed");
    }
    if definition["kind"] == package::OCR_PROVIDER
        && plugins.clone().any(|entry| {
            entry.definition["kind"] == package::OCR_PROVIDER
                && entry.definition["id"] == definition["id"]
        })
    {
        bail!("This text recognition package ID is already installed");
    }
    Ok(())
}

fn insert(plugins: &mut installed::Plugins, org: &str, mut plugin: PluginEntry) -> PluginEntry {
    plugin.org_id = org.into();
    if plugins.get(org, &plugin.id).is_some() {
        plugin.id = new_id();
    }
    plugins.every_mut().push(plugin.clone());
    plugin
}

/// Prefix of the row IDs of included plugins, which are listed next to installed plugins.
const INCLUDED: &str = "included:";

pub(crate) fn included_entry(package: SourcePackage) -> Result<PluginEntry> {
    let id = package.definition["id"].as_str().unwrap_or_default();
    let mut plugin = entry(
        Some(format!("{INCLUDED}{id}")),
        package.definition,
        "included",
        "",
        "Included with BillCraft".into(),
        String::new(),
    )?;
    plugin.wasm_module = package.module.into();
    Ok(plugin)
}

/// The organization can be deleted while a package is downloaded.
fn ensure_organization(state: &State, org: &str) -> Result<()> {
    let mut orgs = state.organizations.iter();
    anyhow::ensure!(orgs.any(|entry| entry.id == org), "Unknown organization");
    Ok(())
}

fn ensure_installed(id: &str) -> Result<()> {
    if id.starts_with(INCLUDED) {
        bail!("This plugin is included with BillCraft and changes only with a BillCraft update");
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn install_exporter_snapshot(
    state: &mut crate::model::State,
    org: &str,
    package: SourcePackage,
    id: &str,
) -> Result<()> {
    validate_module(&package)?;
    let source = get_source(&state.settings, crate::export::package::SOURCE)?;
    let file = format!("plugins-v2/{id}.zip");
    let mut plugin = entry(
        None,
        package.definition,
        &source.id,
        &file,
        display_location(&source, &file),
        String::new(),
    )?;
    plugin.wasm_module = package.module.into();
    insert(&mut state.plugins, org, plugin);
    Ok(())
}

/// The answer to a [`TermsReview`]. It counts only for the reviewed revision.
#[derive(Default, Deserialize)]
pub struct TermsConfirmation {
    #[serde(default)]
    pub accept_terms: bool,
    pub package_revision: Option<String>,
}

/// The service terms to confirm before this package is installed. They come from the validated
/// package, so the catalog does not have to download packages to list them.
#[derive(Debug, Serialize)]
pub struct TermsReview {
    pub name: String,
    pub version: String,
    /// Identifies the package content. Activation uses a different revision, which also covers
    /// the installation.
    pub package_revision: String,
    pub terms: crate::supplier::wasm::Terms,
    pub host_capability: Value,
    /// Of the texts in the package, by language.
    #[serde(skip_serializing_if = "Value::is_null")]
    pub translations: Value,
}

impl std::fmt::Display for TermsReview {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Confirm the service terms of {} to install it",
            self.name
        )
    }
}

impl std::error::Error for TermsReview {}

/// Refuses a package with unconfirmed terms, and any package other than the reviewed one.
fn ensure_terms_confirmed(plugin: &PluginEntry, confirmation: &TermsConfirmation) -> Result<()> {
    let def = &plugin.definition;
    // The definition contains the digest of the verified module.
    let revision = format!("{:x}", Sha256::digest(def.to_string()));
    let reviewed = confirmation.package_revision.as_ref();
    if reviewed.is_some_and(|reviewed| *reviewed != revision) {
        bail!("The package changed since you reviewed its terms. Start the installation again");
    }
    if !package::is_wasm_supplier(def) || (confirmation.accept_terms && reviewed.is_some()) {
        return Ok(());
    }
    match crate::supplier::wasm::Package::from_definition(def)?.terms {
        None => Ok(()),
        Some(terms) => bail!(TermsReview {
            name: plugin.name.clone(),
            version: plugin.version.clone(),
            package_revision: revision,
            terms,
            host_capability: def["hostCapability"].clone(),
            translations: def["translations"].clone(),
        }),
    }
}

#[derive(Deserialize)]
pub struct InstallRequest {
    pub source: String,
    pub file: String,
    pub version: Option<String>,
    pub sha256: Option<String>,
    #[serde(flatten)]
    pub confirmation: TermsConfirmation,
}

#[cfg(test)]
pub async fn install(store: &Store, source_id: &str, file: &str) -> Result<PluginEntry> {
    install_selected(
        store,
        &store.org("").id,
        InstallRequest {
            source: source_id.into(),
            file: file.into(),
            version: None,
            sha256: None,
            confirmation: Default::default(),
        },
    )
    .await
}

pub async fn install_selected(
    store: &Store,
    org: &str,
    request: InstallRequest,
) -> Result<PluginEntry> {
    let source_id = request.source.as_str();
    let file = request.file.as_str();
    let source = store.read(|state| get_source(&state.settings, source_id))?;
    let (package, location) = if source_id == crate::export::package::SOURCE {
        let snapshot = store.official_plugins.snapshot(&store.dir, false).await?;
        let plugin = snapshot
            .index
            .plugin(file)
            .context("This plugin is unavailable in the official catalog")?;
        let release = plugin
            .compatible(&catalog_index::host_version())
            .context("No compatible official plugin release")?;
        release.ensure_selected(request.version.as_deref(), request.sha256.as_deref())?;
        (
            store.official_plugins.package(plugin, release).await?,
            release.location().to_owned(),
        )
    } else {
        (
            read_source(&source, file).await?,
            display_location(&source, file),
        )
    };
    let mut plugin = entry(
        None,
        package.definition,
        source_id,
        file,
        location,
        String::new(),
    )?;
    plugin.wasm_module = package.module.into();
    let ensure_installable = |state: &State, plugin: &PluginEntry| {
        ensure_organization(state, org)?;
        if get_source(&state.settings, source_id)? != source {
            bail!("Plugin source changed; refresh the catalog");
        }
        if state
            .plugins
            .of(org)
            .any(|p| p.source_category == source_id && p.source_file == file)
        {
            bail!("This plugin is already installed. Check it for updates from the installed list");
        }
        check_package_duplicate(state.plugins.of(org), &plugin.definition)
    };
    // Do not ask for the terms of a package that cannot be installed.
    store.read(|state| ensure_installable(state, &plugin))?;
    ensure_terms_confirmed(&plugin, &request.confirmation)?;
    store.try_update(|state| {
        ensure_installable(state, &plugin)?;
        Ok(insert(&mut state.plugins, org, plugin))
    })
}

pub async fn import(
    store: &Store,
    org: &str,
    url: &str,
    confirmation: &TermsConfirmation,
) -> Result<PluginEntry> {
    let url = normalized_url(url)?.to_string();
    let package = read_url(&url).await?;
    import_package(store, org, url, package, confirmation)
}

fn import_package(
    store: &Store,
    org: &str,
    url: String,
    package: SourcePackage,
    confirmation: &TermsConfirmation,
) -> Result<PluginEntry> {
    let mut plugin = entry(
        None,
        package.definition,
        "local",
        "",
        url.clone(),
        url.clone(),
    )?;
    plugin.wasm_module = package.module.into();
    let ensure_importable = |state: &State, plugin: &mut PluginEntry| {
        ensure_organization(state, org)?;
        migrate_url(plugin, &state.settings);
        if is_v2_file(&plugin.source_file) {
            package::validate(&plugin.definition, true)?;
        }
        if state.plugins.of(org).any(|p| {
            p.source_url == url
                || (plugin.source_category == OFFICIAL
                    && p.source_category == OFFICIAL
                    && p.source_file == plugin.source_file)
        }) {
            bail!("This plugin is already installed. Check it for updates from the installed list");
        }
        check_package_duplicate(state.plugins.of(org), &plugin.definition)
    };
    store.read(|state| ensure_importable(state, &mut plugin))?;
    ensure_terms_confirmed(&plugin, confirmation)?;
    store.try_update(|state| {
        ensure_importable(state, &mut plugin)?;
        Ok(insert(&mut state.plugins, org, plugin))
    })
}

pub fn save(store: &Store, org: &str, id: Option<&str>, definition: Value) -> Result<PluginEntry> {
    let def = match definition {
        Value::String(s) => serde_json::from_str(&s).context("Invalid plugin JSON")?,
        v => v,
    };
    if package::is_wasm(&def) {
        bail!("Install Wasm packages through a plugin source");
    }
    store.try_update(|state| {
        if let Some(id) = id {
            let previous = find_mut(&mut state.plugins, org, id)?;
            if package::is_wasm_supplier(&previous.definition) {
                bail!("Update Wasm supplier packages through their source");
            }
            crate::supplier::service::ensure_replaceable(store, previous)?;
            package::ensure_same_package(&previous.definition, &def)?;
            let original = previous
                .original_definition
                .as_ref()
                .unwrap_or(&previous.definition);
            let mut updated = replace(previous, def)?;
            updated.version.clone_from(&previous.version);
            updated.latest_version.clone_from(&previous.latest_version);
            updated.is_modified = updated.definition != *original;
            updated.original_definition = updated.is_modified.then(|| original.clone());
            *previous = updated.clone();
            Ok(updated)
        } else {
            ensure_organization(state, org)?;
            ensure_not_reserved(&def)?;
            if state.plugins.of(org).any(|p| {
                p.source_category == "local"
                    && p.source_url.is_empty()
                    && p.definition["id"] == def["id"]
            }) {
                bail!("A plugin with this definition ID already exists. Open it to edit");
            }
            let location = format!(
                "Saved definition ({})",
                def["id"].as_str().unwrap_or_default()
            );
            Ok(insert(
                &mut state.plugins,
                org,
                entry(None, def, "local", "", location, String::new())?,
            ))
        }
    })
}

fn find_mut<'a>(
    plugins: &'a mut installed::Plugins,
    org: &str,
    id: &str,
) -> Result<&'a mut PluginEntry> {
    ensure_installed(id)?;
    plugins
        .get_mut(org, id)
        .ok_or_else(|| anyhow!("Plugin no longer exists"))
}

fn replace(p: &PluginEntry, def: Value) -> Result<PluginEntry> {
    let mut replaced = entry(
        Some(p.id.clone()),
        def,
        &p.source_category,
        &p.source_file,
        p.file_path.clone(),
        p.source_url.clone(),
    )?;
    replaced.org_id.clone_from(&p.org_id);
    Ok(replaced)
}

pub fn reset(store: &Store, org: &str, id: &str, token: Option<&str>) -> Result<PluginEntry> {
    store.try_update(|state| {
        let current = find_mut(&mut state.plugins, org, id)?;
        if package::is_wasm(&current.definition) {
            bail!("Wasm packages do not support local reset");
        }
        let original = current
            .original_definition
            .clone()
            .context("This plugin has no local changes")?;
        crate::supplier::service::ensure_replaceable(store, current)?;
        verify_preview(current, &original, token)?;
        let mut reset = replace(current, original)?;
        reset.version.clone_from(&current.version);
        reset.latest_version.clone_from(&current.latest_version);
        *current = reset.clone();
        Ok(reset)
    })
}

/// The result of copying a plugin to another organization.
#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Copied {
    Plugin(Box<PluginEntry>),
    /// That organization has a plugin with this package ID. Nothing changes before a person has
    /// seen the differences and confirmed them with the token.
    Replace(Preview),
}

/// Copies a plugin that a person wrote or edited, because no source has it. Settings, keys and
/// approvals stay behind.
pub fn copy(store: &Store, org: &str, id: &str, to: &str, token: Option<&str>) -> Result<Copied> {
    store.try_update(|state| {
        ensure_installed(id)?;
        ensure_organization(state, to)?;
        anyhow::ensure!(org != to, "Choose another organization");
        let plugin = state.plugins.get(org, id);
        let plugin = plugin.context("Plugin no longer exists")?.clone();
        let own = plugin.source_file.is_empty() && matches!(&*plugin.source_url, "" | "demo");
        if !package::is_collector(&plugin.definition) || !(own || plugin.is_modified) {
            bail!("Install this plugin from its source in the other organization");
        }
        let mut copy = PluginEntry {
            org_id: to.into(),
            updated_at: Utc::now(),
            ..plugin
        };
        // Somebody can have a variant with the same package ID next to a plugin from a source.
        let same = |entry: &&PluginEntry| entry.definition["id"] == copy.definition["id"];
        let same: Vec<_> = state.plugins.of(to).filter(same).cloned().collect();
        let twin = same.iter().find(|entry| entry.id == copy.id);
        let existing = match (&same[..], twin) {
            ([], _) => {
                let copy = insert(&mut state.plugins, to, copy);
                return Ok(Copied::Plugin(Box::new(copy)));
            }
            (_, Some(existing)) | ([existing], None) => existing,
            _ => bail!("The other organization has several plugins with this ID. Edit or delete them there first"),
        };
        if package::is_wasm(&existing.definition) {
            bail!("Install this plugin from its source in the other organization");
        }
        ensure_installed(&existing.id)?;
        package::ensure_same_package(&existing.definition, &copy.definition)?;
        if existing.definition == copy.definition {
            bail!("The other organization already has this version of the plugin");
        }
        let Some(token) = token else {
            let (before, after) = (Some(&existing.definition), Some(&copy.definition));
            let mut diff = String::new();
            append_diff("", before, after, &mut diff);
            return Ok(Copied::Replace(Preview {
                token: preview_token(existing, &copy.definition),
                version: copy.version,
                diff,
                edited: existing.is_modified,
                new_sites: Vec::new(),
            }));
        };
        verify_preview(existing, &copy.definition, Some(token))?;
        crate::supplier::service::ensure_replaceable(store, existing)?;
        copy.id.clone_from(&existing.id);
        *find_mut(&mut state.plugins, to, &existing.id)? = copy.clone();
        Ok(Copied::Plugin(Box::new(copy)))
    })
}

pub fn delete(store: &Store, org: &str, id: &str) -> Result<()> {
    let removed = std::cell::RefCell::new(Value::Null);
    let remove = |state: &mut State| {
        let current = find_mut(&mut state.plugins, org, id)?;
        crate::supplier::service::ensure_replaceable(store, current)?;
        let definition = current.definition.clone();
        if current.definition["kind"] == package::EXPORTER {
            let package_id = current.definition["id"].as_str().unwrap_or_default();
            // Destinations use the included exporter instead.
            let in_use = !included::replaces(&current.definition);
            if in_use
                && state.destinations.iter().any(|d| {
                    d.org_id == org && crate::export::package::legacy_id(&d.kind) == package_id
                })
            {
                bail!("Remove the destinations that use this exporter first");
            }
        }
        if state
            .integrations
            .iter()
            .any(|i| i.org_id == org && i.plugin_id == id)
        {
            bail!("Remove the integrations that use this plugin first");
        }
        if definition["kind"] == package::OCR_PROVIDER {
            let package = definition["id"].as_str().unwrap_or_default();
            let db = store.db.lock().unwrap_or_else(|error| error.into_inner());
            for org in state.organizations.iter_mut().filter(|o| o.id == org) {
                if org.payment_ocr.plugin == package {
                    org.payment_ocr.key_removed |=
                        crate::payment::key::saved(&db, &org.id, package)?;
                }
            }
        }
        state.plugins.remove(org, id);
        *removed.borrow_mut() = definition;
        Ok(())
    };
    // Together, so that a failed deletion keeps the plugin with its credentials and acceptances,
    // and a new installation never finds or loses any.
    store.try_update_with(remove, |db, _| {
        crate::supplier::storage::remove_credentials(db, org, id)?;
        crate::supplier::storage::turn_off(db, org, id)?;
        crate::supplier::storage::remove_terms_acceptances(db, org, id)?;
        crate::supplier::storage::remove_field_approvals(db, org, id)?;
        let removed = removed.borrow();
        let package = removed["id"].as_str().unwrap_or_default();
        if removed["kind"] == package::FINANCIAL_INTEGRATION {
            crate::financial::storage::forget_package(db, org, package)?;
        }
        if removed["kind"] == package::OCR_PROVIDER {
            crate::payment::key::remove_plugin(db, org, package)?;
        }
        Ok(())
    })?;
    store.supplier_results.forget_activation(org, id);
    Ok(())
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Preview {
    pub token: String,
    pub version: String,
    pub diff: String,
    /// The change replaces edits of a person. The token covers them, so it fails after other edits.
    pub edited: bool,
    /// The websites that the updated collector uses for the first time.
    pub new_sites: Vec<String>,
}

fn preview_token(installed: &PluginEntry, target: &Value) -> String {
    let content = (
        &installed.org_id,
        &installed.id,
        &installed.installed_revision,
        installed.updated_at,
        &installed.definition,
        target,
    );
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&content).expect("serializable preview"))
    )
}

fn verify_preview(installed: &PluginEntry, target: &Value, token: Option<&str>) -> Result<()> {
    if token.is_some_and(|value| value != preview_token(installed, target)) {
        bail!("The plugin changed since the preview. Open a new preview");
    }
    Ok(())
}

fn append_diff(path: &str, before: Option<&Value>, after: Option<&Value>, diff: &mut String) {
    if before == after {
        return;
    }
    if let (Some(Value::Object(old)), Some(Value::Object(new))) = (before, after) {
        let keys: std::collections::BTreeSet<_> = old.keys().chain(new.keys()).collect();
        for key in keys {
            append_diff(
                &format!("{path}/{}", key.replace('~', "~0").replace('/', "~1")),
                old.get(key),
                new.get(key),
                diff,
            );
        }
        return;
    }
    diff.push_str(&format!("@@ {path} @@\n"));
    for (prefix, value) in [("-", before), ("+", after)] {
        if let Some(value) = value {
            for line in serde_json::to_string_pretty(value)
                .expect("serializable value")
                .lines()
            {
                diff.push_str(&format!("{prefix} {line}\n"));
            }
        }
    }
}

#[cfg(test)]
pub async fn preview(store: &Store, id: &str, update: bool) -> Result<Preview> {
    preview_selected(store, &store.org("").id, id, update, None, None).await
}

pub async fn preview_selected(
    store: &Store,
    org: &str,
    id: &str,
    update: bool,
    selected_version: Option<&str>,
    selected_digest: Option<&str>,
) -> Result<Preview> {
    let (installed, source) = update_context(store, org, id)?;
    if update && installed.source_category == crate::export::package::SOURCE {
        return preview_official(store, &installed, selected_version, selected_digest).await;
    }
    let def = if update {
        upstream(&installed, source.as_ref()).await?.definition
    } else {
        installed
            .original_definition
            .clone()
            .context("This plugin has no local changes")?
    };
    let version = if update {
        version(&def)
    } else {
        installed.version.clone()
    };
    if update && !package::is_update(&def, &installed.version) {
        bail!("The plugin is up to date");
    }
    let mut diff = String::new();
    append_diff("", Some(&installed.definition), Some(&def), &mut diff);
    Ok(Preview {
        token: preview_token(&installed, &def),
        version,
        diff,
        edited: installed.is_modified,
        new_sites: new_sites(&installed.definition, &def),
    })
}

async fn upstream(installed: &PluginEntry, source: Option<&PluginSource>) -> Result<SourcePackage> {
    let package = if let Some(source) = source {
        read_source(source, &installed.source_file).await?
    } else if !installed.source_url.is_empty() && installed.source_url != "demo" {
        read_url(&installed.source_url).await?
    } else {
        bail!("This plugin has no update source");
    };
    let def = &package.definition;
    package::validate(def, is_v2_file(&installed.source_file))?;
    package::ensure_same_package(&installed.definition, def)?;
    if package::is_wasm_supplier(&installed.definition) && !package::is_wasm_supplier(def) {
        bail!("A Wasm supplier package cannot update to a legacy adapter");
    }
    if package::is_wasm(def) && version(def) == installed.version && def != &installed.definition {
        bail!("Published package content changed without a version bump");
    }
    Ok(package)
}

fn update_context(
    store: &Store,
    org: &str,
    id: &str,
) -> Result<(PluginEntry, Option<PluginSource>)> {
    ensure_installed(id)?;
    let (installed, settings) =
        store.read(|state| (state.plugins.get(org, id).cloned(), state.settings.clone()));
    let installed = installed.context("Plugin no longer exists")?;
    let source = if !installed.source_file.is_empty() {
        Some(get_source(&settings, &installed.source_category)?)
    } else {
        None
    };
    Ok((installed, source))
}

/// The result of an update check.
pub struct Checked {
    pub plugin: PluginEntry,
    pub catalog_warning: Option<String>,
    /// A newer version that needs a newer BillCraft.
    pub blocked_update: Option<package::Blocked>,
}

fn ensure_unchanged(current: &PluginEntry, installed: &PluginEntry) -> Result<()> {
    anyhow::ensure!(
        current.updated_at == installed.updated_at
            && current.version == installed.version
            && current.installed_revision == installed.installed_revision,
        "The installed plugin changed; check again"
    );
    Ok(())
}

#[cfg(test)]
pub async fn check(
    store: &Store,
    org: &str,
    id: &str,
    apply_version: Option<&str>,
    token: Option<&str>,
) -> Result<PluginEntry> {
    check_with_catalog_status(store, org, id, apply_version, token, true)
        .await
        .map(|checked| checked.plugin)
}

/// Installs an update. Unless `approved`, a collector may not start to use other websites, because
/// its integrations sign in there with their saved passwords.
pub async fn update(
    store: &Store,
    org: &str,
    id: &str,
    version: &str,
    token: Option<&str>,
    approved: bool,
) -> Result<PluginEntry> {
    check_with_catalog_status(store, org, id, Some(version), token, approved)
        .await
        .map(|checked| checked.plugin)
}

/// The host at the start of a text. It can contain templates with any text, such as
/// "{{ config.tenant }}.example.com".
fn host(text: &str) -> String {
    let (mut host, mut depth) = (String::new(), 0_usize);
    for c in text.chars() {
        match c {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            _ if depth == 0 && (c.is_whitespace() || "/?#\\\"'`<>),;".contains(c)) => break,
            _ => {}
        }
        if !c.is_whitespace() {
            host.extend(c.to_lowercase());
        }
    }
    host
}

/// The websites that a definition names anywhere, such as in its steps.
fn sites(value: &Value, found: &mut std::collections::BTreeSet<String>) {
    match value {
        Value::String(text) => {
            for (at, _) in text.match_indices("://") {
                let host = host(&text[at + 3..]);
                if !host.is_empty() {
                    found.insert(host);
                }
            }
        }
        Value::Array(values) => values.iter().for_each(|value| sites(value, found)),
        Value::Object(fields) => fields.values().for_each(|value| sites(value, found)),
        _ => {}
    }
}

/// Adds what a setting stands for in a host, such as in "https://{{config.domain}}/", if an
/// integration does not say anything else.
fn default_sites(definition: &Value, found: &mut std::collections::BTreeSet<String>) {
    for (key, field) in definition["configSchema"].as_object().into_iter().flatten() {
        let name = format!("config.{key}").to_lowercase();
        if let Some(default) = field["default"].as_str() {
            let start = default.find("://").map_or(0, |at| at + 3);
            if found.iter().any(|site| site.contains(&name)) {
                found.insert(host(&default[start..]));
            }
        }
    }
}

/// The websites of an updated collector that the installed one does not use.
fn new_sites(installed: &Value, updated: &Value) -> Vec<String> {
    if !package::is_collector(installed) && !package::is_collector(updated) {
        return Vec::new();
    }
    let (mut before, mut after) = Default::default();
    for (definition, found) in [(installed, &mut before), (updated, &mut after)] {
        sites(definition, found);
        default_sites(definition, found);
    }
    after.difference(&before).cloned().collect()
}

fn ensure_same_sites(installed: &PluginEntry, updated: &Value) -> Result<()> {
    let sites = new_sites(&installed.definition, updated);
    anyhow::ensure!(
        sites.is_empty(),
        "The new version uses other websites: {}. Somebody who may approve plugins has to install it",
        sites.join(", ")
    );
    Ok(())
}

pub async fn check_for_updates(store: &Store, org: &str, id: &str) -> Result<Checked> {
    check_with_catalog_status(store, org, id, None, None, true).await
}

async fn check_with_catalog_status(
    store: &Store,
    org: &str,
    id: &str,
    apply_version: Option<&str>,
    token: Option<&str>,
    approved: bool,
) -> Result<Checked> {
    let (installed, source) = update_context(store, org, id)?;
    if installed.source_category == crate::export::package::SOURCE {
        return check_official(store, &installed, apply_version, token, approved).await;
    }
    let upstream = match upstream(&installed, source.as_ref()).await {
        Ok(package) => Ok(package),
        // Checking found a version, so report it. Applying it is still an error.
        Err(error) if apply_version.is_none() => Err(error.downcast::<package::Blocked>()?),
        Err(error) => return Err(error),
    };
    store.try_update(|state| {
        if let Some(source) = &source {
            if get_source(&state.settings, &source.id)? != *source {
                bail!("Plugin source changed; check again");
            }
        }
        let SourcePackage {
            definition: def,
            module,
        } = match upstream {
            Ok(package) => package,
            Err(blocked) => {
                let current = find_mut(&mut state.plugins, org, id)?;
                ensure_unchanged(current, &installed)?;
                // The source no longer offers a version found by an earlier check.
                current.latest_version = None;
                return Ok(Checked {
                    plugin: current.clone(),
                    catalog_warning: None,
                    blocked_update: Some(blocked).filter(|b| b.updates(&installed.version)),
                });
            }
        };
        let latest = version(&def);
        if apply_version.is_some()
            && package::is_wasm_supplier(&def)
            && state.plugins.of(org).any(|entry| {
                entry.id != id
                    && entry.definition["kind"] == package::SUPPLIER_PROVIDER
                    && entry.definition["id"] == def["id"]
            })
        {
            bail!("Remove the duplicate supplier package before updating");
        }
        let current = find_mut(&mut state.plugins, org, id)?;
        ensure_unchanged(current, &installed)?;
        let available = package::is_update(&def, &current.version).then_some(latest);
        if let Some(expected) = apply_version {
            if available.as_deref() != Some(expected) {
                bail!("The available version changed; check again");
            }
            if package::is_wasm(&def) && token.is_none() {
                bail!("Preview and confirm the package update");
            }
            verify_preview(current, &def, token)?;
            if !approved {
                ensure_same_sites(current, &def)?;
            }
            crate::supplier::service::ensure_replaceable(store, current)?;
            *current = replace(current, def)?;
            current.wasm_module = module.into();
        } else {
            current.latest_version = available;
        }
        Ok(Checked {
            plugin: current.clone(),
            catalog_warning: None,
            blocked_update: None,
        })
    })
}

fn official_plugin<'a>(
    index: &'a catalog_index::Index,
    installed: &PluginEntry,
) -> Result<Option<&'a catalog_index::Plugin>> {
    let Some(plugin) = index.plugin(&installed.source_file) else {
        return Ok(None);
    };
    anyhow::ensure!(
        plugin.matches_definition(&installed.definition),
        "The installed plugin identity differs from the official catalog"
    );
    Ok(Some(plugin))
}

async fn preview_official(
    store: &Store,
    installed: &PluginEntry,
    version: Option<&str>,
    sha256: Option<&str>,
) -> Result<Preview> {
    let snapshot = store.official_plugins.snapshot(&store.dir, false).await?;
    let plugin = official_plugin(&snapshot.index, installed)?
        .context("Plugin is unavailable in the official catalog")?;
    let release = plugin
        .update(&installed.version)
        .context("There is no compatible update")?;
    release.ensure_selected(version, sha256)?;
    let package = store.official_plugins.package(plugin, release).await?;
    let mut diff = String::new();
    append_diff(
        "",
        Some(&installed.definition),
        Some(&package.definition),
        &mut diff,
    );
    let new_sites = new_sites(&installed.definition, &package.definition);
    let token = uuid::Uuid::new_v4().simple().to_string();
    let installed_token = preview_token(installed, &package.definition);
    store
        .official_plugins
        .stage(&token, installed_token, release.sha256.clone(), package);
    Ok(Preview {
        token,
        version: release.version.to_string(),
        diff,
        edited: installed.is_modified,
        new_sites,
    })
}

async fn check_official(
    store: &Store,
    installed: &PluginEntry,
    apply_version: Option<&str>,
    token: Option<&str>,
    approved: bool,
) -> Result<Checked> {
    let snapshot = store.official_plugins.snapshot(&store.dir, false).await?;
    let indexed = official_plugin(&snapshot.index, installed)?;
    let available = indexed.and_then(|plugin| plugin.update(&installed.version));
    let blocked_update = indexed.and_then(|plugin| {
        plugin.blocked_update(&installed.version, &catalog_index::host_version())
    });
    let latest = available.map(|release| release.version.to_string());
    let staged = if let Some(expected) = apply_version {
        let release = available.context("There is no compatible update")?;
        anyhow::ensure!(
            latest.as_deref() == Some(expected),
            "The available version changed; check again"
        );
        let preview = store
            .official_plugins
            .take(token.context("Preview and confirm the package update")?)?;
        anyhow::ensure!(
            preview.sha256 == release.sha256,
            "The available package changed; open a new preview"
        );
        Some((release, preview))
    } else {
        None
    };
    store.try_update(|state| {
        if staged
            .as_ref()
            .is_some_and(|(_, preview)| package::is_wasm_supplier(&preview.package.definition))
            && state.plugins.of(&installed.org_id).any(|entry| {
                entry.id != installed.id
                    && entry.definition["kind"] == package::SUPPLIER_PROVIDER
                    && entry.definition["id"] == installed.definition["id"]
            })
        {
            bail!("Remove the duplicate supplier package before updating");
        }
        let current = find_mut(&mut state.plugins, &installed.org_id, &installed.id)?;
        ensure_unchanged(current, installed)?;
        if let Some((release, preview)) = staged {
            verify_preview(
                current,
                &preview.package.definition,
                Some(&preview.installed_token),
            )?;
            if !approved {
                ensure_same_sites(current, &preview.package.definition)?;
            }
            crate::supplier::service::ensure_replaceable(store, current)?;
            let mut updated = replace(current, preview.package.definition)?;
            updated.wasm_module = preview.package.module.into();
            updated.file_path = release.location().to_owned();
            *current = updated;
        } else {
            current.latest_version = latest;
        }
        Ok(Checked {
            plugin: current.clone(),
            catalog_warning: snapshot.warning,
            blocked_update,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_collector_names_its_new_websites() {
        let definition = |url: &str| json!({"id": "a", "name": "A", "homepage": "https://a.example", "getDocuments": [{"action": "navigate", "url": url}]});
        let new = |before: &str, after: &str| new_sites(&definition(before), &definition(after));
        let same = new("https://a.example/1", "https://A.example?page=2");
        assert!(same.is_empty(), "{same:?}");
        let other = new(
            "https://{{ config.tenant }}.shop.example/login",
            "https://{{ config.tenant || 'x y' }}.evil.example/login",
        );
        assert_eq!(other, ["{{config.tenant||'xy'}}.evil.example"]);
        let with_default = |domain: &str| {
            let mut definition = definition("https://{{ config.Domain }}/login");
            definition["configSchema"] =
                json!({"Domain": {"default": domain}, "user": {"default": domain}});
            definition
        };
        let default = new_sites(&with_default("a.example"), &with_default("d.example"));
        assert_eq!(default, ["d.example"]);
        let code = new("a", "fetch('https://b.example:8443', `http://c.example`)");
        assert_eq!(code, ["b.example:8443", "c.example"]);
    }

    #[tokio::test]
    async fn git_catalog_paths_preserve_legacy_keys_and_distinguish_v2_packages() {
        let listing = concat!(
            "100644 blob a\tplugins/acme.json\0",
            "100644 blob b\tplugins-v2/acme.json\0",
            "100644 blob c\tplugins-v2/subdir/ignored.json\0",
            "120000 blob d\tplugins-v2/symlink.json\0",
        );
        let mut listing = listing.as_bytes().to_vec();
        listing.extend_from_slice(b"100644 blob e\tplugins/subdir/notes-\xff.txt\0");
        let files = regular_git_paths(&listing)
            .filter_map(git_catalog_file)
            .collect::<Vec<_>>();
        assert_eq!(files, ["acme.json", "plugins-v2/acme.json"]);
        assert_eq!(git_path(files[0]).as_deref(), Some("plugins/acme.json"));
        assert_eq!(git_path(files[1]).as_deref(), Some("plugins-v2/acme.json"));
        assert_eq!(git_path("plugins-v2/../acme.json"), None);

        let mut def = crate::plugin::example_plugin();
        assert!(
            catalog_compatibility(def.to_string().into_bytes(), files[0])
                .await
                .2
                .is_none()
        );
        assert!(
            catalog_compatibility(def.to_string().into_bytes(), files[1])
                .await
                .2
                .is_some()
        );
        def["kind"] = json!("invoice-collector");
        def["schemaVersion"] = json!(1);
        def["version"] = json!("1");
        assert!(
            catalog_compatibility(def.to_string().into_bytes(), files[1])
                .await
                .2
                .is_none()
        );
        def["schemaVersion"] = json!(2);
        assert!(
            catalog_compatibility(def.to_string().into_bytes(), files[1])
                .await
                .2
                .is_some()
        );
    }

    #[test]
    fn supplier_packages_reject_configuration_and_credentials() {
        let fixture = include_str!("../tests/fixtures/plugins/synthetic-supplier.json");
        let definition: Value = serde_json::from_str(fixture).unwrap();
        assert!(package::validate(&definition, true).is_ok());
        for field in ["credentials", "org_id", "config", "getDocuments"] {
            let mut def = definition.clone();
            def[field] = json!({});
            assert!(package::validate(&def, true).is_err());
        }
    }

    #[tokio::test]
    async fn versions_edits_and_reset_stay_bound_to_the_installed_source() -> Result<()> {
        let data = tempfile::tempdir()?;
        let folder = tempfile::tempdir()?;
        let store = Store::open(data.path())?;
        let source = add_source(
            &store,
            SourceInput {
                name: "Test folder".into(),
                source_type: "local".into(),
                location: folder.path().display().to_string(),
            },
        )?;
        let mut original = crate::plugin::example_plugin();
        original["version"] = json!("1.0.0");
        let file = folder.path().join("first.json");
        std::fs::write(&file, original.to_string())?;
        std::fs::write(folder.path().join("second.json"), original.to_string())?;

        let invalid = folder.path().join("unsupported.json");
        let mut unsupported = original.clone();
        unsupported["startAuth"] = json!([{ "action": "runSnippet" }]);
        std::fs::write(&invalid, unsupported.to_string())?;

        let files = catalog(&store, &source.id).await?;
        assert_eq!(files[0].file, "first.json");
        assert!(files[0].incompatibility.is_none());
        assert_eq!(files[1].file, "second.json");
        assert!(files[2]
            .incompatibility
            .as_deref()
            .unwrap()
            .contains("runSnippet"));
        assert!(install(&store, &source.id, "unsupported.json")
            .await
            .is_err());
        let first = install(&store, &source.id, &files[0].file).await?;
        let second = install(&store, &source.id, &files[1].file).await?;
        assert_ne!(first.id, second.id);
        assert_eq!(first.name, second.name);
        assert_ne!(first.file_path, second.file_path);
        assert!(remove_source(&store, &source.id).is_err());

        let mut edited = original.clone();
        edited["name"] = json!("Local edit");
        assert!(save(&store, &store.org("").id, Some(&first.id), edited)?.is_modified);
        drop(store);
        let store = Store::open(data.path())?;
        seed(&store);
        assert!(check(&store, &store.org("").id, &first.id, None, None)
            .await?
            .latest_version
            .is_none());

        let mut upstream = original.clone();
        upstream["description"] = json!("Changed upstream");
        std::fs::write(&file, upstream.to_string())?;
        assert!(check(&store, &store.org("").id, &first.id, None, None)
            .await?
            .latest_version
            .is_none());
        let reset_preview = preview(&store, &first.id, false).await?;
        assert!(reset_preview.diff.contains("- \"Local edit\""));
        assert!(reset_preview.diff.contains("+ \"Example Portal\""));
        let mut edited_again = original.clone();
        edited_again["name"] = json!("Another local edit");
        save(&store, &store.org("").id, Some(&first.id), edited_again)?;
        assert!(reset(
            &store,
            &store.org("").id,
            &first.id,
            Some(&reset_preview.token)
        )
        .is_err());
        let reset_preview = preview(&store, &first.id, false).await?;
        assert_eq!(
            reset(
                &store,
                &store.org("").id,
                &first.id,
                Some(&reset_preview.token)
            )?
            .definition,
            original
        );

        upstream["version"] = json!("2.0.0");
        std::fs::write(&file, upstream.to_string())?;
        assert_eq!(
            check(&store, &store.org("").id, &first.id, None, None)
                .await?
                .latest_version
                .as_deref(),
            Some("2.0.0")
        );
        assert!(
            check(&store, &store.org("").id, &first.id, Some("1.9.0"), None)
                .await
                .is_err()
        );
        let update_preview = preview(&store, &first.id, true).await?;
        assert!(update_preview.diff.contains("@@ /version @@"));
        upstream["description"] = json!("Changed since preview without a version bump");
        std::fs::write(&file, upstream.to_string())?;
        assert!(check(
            &store,
            &store.org("").id,
            &first.id,
            Some("2.0.0"),
            Some(&update_preview.token)
        )
        .await
        .is_err());
        let update_preview = preview(&store, &first.id, true).await?;
        let updated = check(
            &store,
            &store.org("").id,
            &first.id,
            Some(&update_preview.version),
            Some(&update_preview.token),
        )
        .await?;
        assert_eq!(updated.id, first.id);
        assert_eq!(updated.definition, upstream);
        assert!(updated.latest_version.is_none());
        assert_eq!(
            check(&store, &store.org("").id, &second.id, None, None)
                .await?
                .definition,
            original
        );
        Ok(())
    }

    #[tokio::test]
    async fn formerly_bundled_plugins_become_local_definitions() -> Result<()> {
        let data = tempfile::tempdir()?;
        let store = Store::open(data.path())?;
        let mut def = crate::plugin::example_plugin();
        def["version"] = json!("1.0.0");
        let mut builtin = entry(
            Some("netcup".into()),
            def.clone(),
            "internal",
            "netcup.json",
            "plugins/netcup.json".into(),
            "builtin".into(),
        )?;
        builtin.definition["name"] = json!("Local edit");
        builtin.is_modified = true;
        builtin.original_definition = Some(def);
        store.update(|state| state.install_everywhere(builtin));
        seed(&store);

        let migrated = store.read(|s| s.plugins.iter().find(|p| p.id == "netcup").unwrap().clone());
        assert_eq!(migrated.source_category, "local");
        assert!(migrated.source_url.is_empty() && migrated.source_file.is_empty());
        assert_eq!(migrated.file_path, "Saved definition (netcup)");
        assert_eq!(migrated.definition["name"], "Local edit");
        assert!(check(&store, &store.org("").id, "netcup", None, None)
            .await
            .is_err());
        delete(&store, &store.org("").id, "netcup")?;
        assert!(store.read(|s| s
            .plugins
            .iter()
            .all(|p| p.definition["kind"] == package::EXPORTER)));
        Ok(())
    }
}

#[cfg(test)]
mod catalog_index_tests;
