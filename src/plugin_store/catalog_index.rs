use super::{package, validate_wasm, CatalogFile, SourcePackage, MAX_DEFINITION};
use crate::secrets::WithoutSecrets;
use anyhow::{bail, ensure, Context, Result};
use chrono::{DateTime, Utc};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;

pub(crate) const REPOSITORY: &str = "EckPhi/billcraft-plugins";
pub(crate) const URL: &str =
    "https://raw.githubusercontent.com/EckPhi/billcraft-plugins/catalog/catalog.json";
const ISSUER: &str = "https://token.actions.githubusercontent.com";
const SIGNER: &str =
    "https://github.com/EckPhi/billcraft-plugins/.github/workflows/wasm-catalog.yml@refs/heads/main";
const CACHE: &str = "verified-plugin-catalog.json";
const INDEX_LIMIT: usize = 2 * 1024 * 1024;
const BUNDLE_LIMIT: usize = 256 * 1024;
const PREVIEW_TTL: Duration = Duration::from_secs(300);
const REFRESH_INTERVAL: Duration = Duration::from_secs(60);

pub(super) struct Index {
    generation: u64,
    pub plugins: Vec<Plugin>,
}

pub(super) struct Plugin {
    id: String,
    name: String,
    kind: String,
    /// Releases in a format this version supports. Only these can be installed.
    releases: Vec<Release>,
    /// Every release that names its version and minimum, whatever its format.
    requirements: Vec<Requirement>,
    skipped: Vec<Skipped>,
}

/// A release that cannot be installed, kept to explain why.
struct Skipped {
    version: Option<String>,
    minimum: Option<Version>,
    reason: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Release {
    pub version: Version,
    #[serde(rename = "minBillCraftVersion")]
    min_billcraft_version: Version,
    package_schema_version: u32,
    contract_version: Option<u32>,
    wasm_abi_version: Option<u32>,
    download_url: String,
    pub sha256: String,
}

/// The release fields that keep their meaning for every kind and package format.
#[derive(Debug, Deserialize)]
struct Requirement {
    version: Version,
    #[serde(rename = "minBillCraftVersion")]
    minimum: Version,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Schema {
    schema_version: u32,
}

#[derive(Deserialize)]
struct Document {
    generation: u64,
    plugins: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    id: String,
    name: String,
    kind: String,
    releases: Vec<serde_json::Value>,
}

fn stable(version: &Version) -> bool {
    version.pre.is_empty() && version.build.is_empty()
}

impl Index {
    /// Rejects an index whose schema, generation, or plugin identities are invalid. Unknown
    /// kinds and releases stay contained in their plugin, so that a later addition cannot
    /// stop this version from receiving the rest of the catalog.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let schema: Schema =
            serde_json::from_slice(bytes).context("Invalid official plugin index")?;
        ensure!(
            schema.schema_version == 1,
            "Unsupported official plugin index schema"
        );
        let document: Document =
            serde_json::from_slice(bytes).context("Invalid official plugin index")?;
        ensure!(
            document.generation != 0,
            "Invalid official plugin index generation"
        );
        let mut ids = HashSet::new();
        for entry in &document.plugins {
            ensure!(
                package::valid_release_id(&entry.id)
                    && !entry.name.trim().is_empty()
                    && ids.insert(&entry.id),
                "Invalid or duplicate official plugin ID"
            );
        }
        Ok(Self {
            generation: document.generation,
            plugins: document.plugins.into_iter().map(Plugin::new).collect(),
        })
    }

    pub fn plugin(&self, file: &str) -> Option<&Plugin> {
        self.plugins.iter().find(|p| p.file() == file)
    }

    pub fn rows(&self) -> Vec<CatalogFile> {
        let host = host_version();
        self.plugins
            .iter()
            // An index can still list exporters that are now part of BillCraft.
            .filter(|plugin| !crate::plugin_store::included::reserved(&plugin.id.as_str().into()))
            .map(|plugin| {
                let release = plugin.compatible(&host);
                CatalogFile {
                    file: plugin.file(),
                    id: Some(plugin.id.clone()),
                    location: release.map_or_else(
                        || plugin.expected_location(),
                        |release| release.download_url.clone(),
                    ),
                    incompatibility: release.is_none().then(|| plugin.incompatibility(&host)),
                    kind: Some(plugin.kind.clone()),
                    host_capability: None,
                    name: Some(plugin.name.clone()),
                    version: release.map(|release| release.version.to_string()),
                    sha256: release.map(|release| release.sha256.clone()),
                }
            })
            .collect()
    }

    /// Releases that this version should be able to install but cannot, which suggests a
    /// publishing mistake. Releases for a newer BillCraft are expected to be unreadable.
    pub fn unexpected_skips(&self, host: &Version) -> Vec<serde_json::Value> {
        self.plugins
            .iter()
            .flat_map(|plugin| plugin.skipped.iter().map(move |skip| (plugin, skip)))
            .filter(|(_, skip)| {
                skip.minimum
                    .as_ref()
                    .is_none_or(|minimum| package::meets_minimum(host, minimum))
            })
            .map(|(plugin, skip)| {
                serde_json::json!({
                    "plugin": plugin.id, "version": skip.version, "reason": skip.reason,
                })
            })
            .collect()
    }
}

impl Release {
    pub fn ensure_selected(&self, version: Option<&str>, sha256: Option<&str>) -> Result<()> {
        ensure!(
            version == Some(self.version.to_string().as_str())
                && sha256 == Some(self.sha256.as_str()),
            "The available official release changed. Refresh the catalog"
        );
        Ok(())
    }

    pub fn location(&self) -> &str {
        &self.download_url
    }
}

impl Requirement {
    fn as_blocked(&self) -> package::Blocked {
        package::Blocked {
            version: self.version.to_string(),
            minimum: self.minimum.clone(),
        }
    }
}

impl Plugin {
    fn new(entry: Entry) -> Self {
        let mut plugin = Self {
            id: entry.id,
            name: entry.name,
            kind: entry.kind,
            releases: Vec::new(),
            requirements: Vec::new(),
            skipped: Vec::new(),
        };
        // Copies of a version are ambiguous, even if only one of them can be interpreted.
        let mut copies = HashMap::<Version, usize>::new();
        for release in &entry.releases {
            if let Ok(version) = Version::deserialize(&release["version"]) {
                *copies.entry(version).or_default() += 1;
            }
        }
        for value in &entry.releases {
            let requirement = Requirement::deserialize(value)
                .ok()
                .filter(|release| stable(&release.version) && stable(&release.minimum));
            match plugin.read_release(value, &copies) {
                Ok(release) => plugin.releases.push(release),
                Err(error) => plugin.skipped.push(Skipped {
                    version: value["version"].as_str().map(str::to_owned),
                    minimum: requirement.as_ref().map(|release| release.minimum.clone()),
                    reason: format!("{error:#}"),
                }),
            }
            plugin.requirements.extend(requirement);
        }
        plugin
    }

    fn read_release(
        &self,
        value: &serde_json::Value,
        copies: &HashMap<Version, usize>,
    ) -> Result<Release> {
        ensure!(self.is_known(), "Unknown plugin kind {}", self.kind);
        let release = Release::deserialize(value).context("Unreadable release")?;
        ensure!(
            stable(&release.version) && stable(&release.min_billcraft_version),
            "Versions must be stable"
        );
        ensure!(
            copies.get(&release.version) == Some(&1),
            "Duplicate version"
        );
        ensure!(self.supports_format(&release), "Unsupported package format");
        ensure!(
            release.download_url == self.asset_url(&release.version),
            "Unexpected download URL"
        );
        ensure!(
            release.sha256.len() == 64
                && release
                    .sha256
                    .bytes()
                    .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)),
            "Invalid SHA-256 digest"
        );
        Ok(release)
    }

    fn is_known(&self) -> bool {
        matches!(
            self.kind.as_str(),
            package::COLLECTOR
                | package::EXPORTER
                | package::SUPPLIER_PROVIDER
                | package::FINANCIAL_INTEGRATION
                | package::OCR_PROVIDER
        )
    }

    /// Where the store says an incompatible plugin comes from. The index's own URL may be
    /// unchecked, so this names the expected asset, or the repository for an unknown kind.
    fn expected_location(&self) -> String {
        self.requirements
            .iter()
            .max_by_key(|release| &release.version)
            .filter(|_| self.is_known())
            .map_or_else(
                || format!("https://github.com/{REPOSITORY}"),
                |release| self.asset_url(&release.version),
            )
    }

    pub fn matches_definition(&self, definition: &serde_json::Value) -> bool {
        definition["id"] == self.id
            && package::catalog_kind(definition, !self.is_collector()) == Some(self.kind.as_str())
    }

    fn is_collector(&self) -> bool {
        self.kind == package::COLLECTOR
    }

    fn asset_name(&self) -> String {
        let extension = if self.is_collector() { "json" } else { "zip" };
        format!("{}.{extension}", self.id)
    }

    fn asset_url(&self, version: &Version) -> String {
        format!(
            "https://github.com/{REPOSITORY}/releases/download/{}-v{version}/{}",
            self.id,
            self.asset_name()
        )
    }

    pub fn file(&self) -> String {
        if self.is_collector() {
            self.asset_name()
        } else {
            format!("plugins-v2/{}", self.asset_name())
        }
    }

    pub fn compatible(&self, host: &Version) -> Option<&Release> {
        self.releases
            .iter()
            .filter(|release| package::meets_minimum(host, &release.min_billcraft_version))
            .max_by_key(|release| &release.version)
    }

    fn supports_format(&self, release: &Release) -> bool {
        match self.kind.as_str() {
            package::COLLECTOR => {
                release.package_schema_version == 1
                    && release.contract_version.is_none()
                    && release.wasm_abi_version.is_none()
            }
            package::EXPORTER => {
                release.package_schema_version == 1
                    && release.contract_version == Some(1)
                    && release.wasm_abi_version == Some(1)
            }
            package::SUPPLIER_PROVIDER => {
                release.package_schema_version == 2
                    && release.contract_version.is_some_and(|version| {
                        crate::supplier::wasm::supported_contract(version.into())
                    })
                    && release.wasm_abi_version == Some(1)
            }
            package::FINANCIAL_INTEGRATION => {
                release.package_schema_version == package::FINANCIAL_SCHEMA_VERSION
                    && release.contract_version == Some(package::FINANCIAL_CONTRACT_VERSION)
                    && release.wasm_abi_version == Some(package::FINANCIAL_WASM_ABI_VERSION)
            }
            package::OCR_PROVIDER => {
                release.package_schema_version == 1
                    && release.contract_version == Some(1)
                    && release.wasm_abi_version == Some(1)
            }
            _ => false,
        }
    }

    /// Releases waiting for a newer BillCraft. An unknown format is expected here, because
    /// the minimum names the first version that supports it.
    fn blocked(&self, host: &Version) -> impl Iterator<Item = &Requirement> {
        let host = host.clone();
        self.requirements
            .iter()
            .filter(move |release| !package::meets_minimum(&host, &release.minimum))
    }

    /// Why no release is compatible, naming the first version that can install one.
    fn incompatibility(&self, host: &Version) -> String {
        self.blocked(host)
            .min_by_key(|release| &release.minimum)
            .map_or_else(
                || "No release is compatible with this BillCraft version".into(),
                |release| release.as_blocked().to_string(),
            )
    }

    /// The newest release that would replace the installed one on a newer BillCraft, unless
    /// this version can already install something newer.
    pub fn blocked_update(&self, installed: &str, host: &Version) -> Option<package::Blocked> {
        let release = self.blocked(host).max_by_key(|release| &release.version)?;
        let superseded = self
            .compatible(host)
            .is_some_and(|compatible| compatible.version > release.version);
        Some(release.as_blocked()).filter(|blocked| !superseded && blocked.updates(installed))
    }

    pub fn update(&self, installed: &str) -> Option<&Release> {
        let release = self.compatible(&host_version())?;
        Version::parse(installed)
            .map_or(true, |v| release.version.cmp_precedence(&v).is_gt())
            .then_some(release)
    }

    pub(super) fn read_package(&self, release: &Release, bytes: &[u8]) -> Result<SourcePackage> {
        ensure!(
            crate::store::hex(&Sha256::digest(bytes)) == release.sha256,
            "Official plugin download digest mismatch"
        );
        let file = self.file();
        let package = SourcePackage::from_source(bytes, &file)?;
        let def = &package.definition;
        let metadata = package::validate(def, !self.is_collector())?;
        ensure!(
            metadata.id == self.id
                && metadata.kind == self.kind
                && metadata.version == release.version.to_string()
                && metadata.schema_version == u64::from(release.package_schema_version)
                && def["contractVersion"].as_u64() == release.contract_version.map(u64::from)
                && def["wasmAbiVersion"].as_u64() == release.wasm_abi_version.map(u64::from)
                && def.get("minBillCraftVersion").is_none_or(|value| {
                    value
                        .as_str()
                        .and_then(|value| Version::parse(value).ok())
                        .as_ref()
                        == Some(&release.min_billcraft_version)
                }),
            "Official plugin package does not match the catalog"
        );
        Ok(package)
    }

    async fn download(&self, client: &Client, release: &Release) -> Result<SourcePackage> {
        let bytes = client.get(&release.download_url, MAX_DEFINITION).await?;
        let bundle = client
            .get(
                &format!("{}.sigstore.json", release.download_url),
                BUNDLE_LIMIT,
            )
            .await?;
        client
            .verify(&bytes, &bundle)
            .await
            .context("Official plugin package signature verification failed")?;
        validate_wasm(self.read_package(release, &bytes)?).await
    }
}

pub(super) fn host_version() -> Version {
    Version::parse(env!("BILLCRAFT_VERSION")).expect("build.rs sets a SemVer version")
}

pub(super) struct Client {
    http: reqwest::Client,
    #[cfg(test)]
    fixture: Option<std::sync::Arc<TestSource>>,
}

impl Client {
    pub fn new() -> Result<Self> {
        let http = reqwest::Client::builder()
            .https_only(true)
            .timeout(Duration::from_secs(20))
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                let allowed = matches!(
                    attempt.url().host_str(),
                    Some(
                        "raw.githubusercontent.com"
                            | "release-assets.githubusercontent.com"
                            | "objects.githubusercontent.com"
                            | "github.com"
                    )
                );
                if allowed
                    && attempt.url().scheme() == "https"
                    && attempt.url().port().is_none()
                    && attempt.url().username().is_empty()
                    && attempt.url().password().is_none()
                    && attempt.previous().len() < 5
                {
                    attempt.follow()
                } else {
                    attempt.error("Unexpected redirect for official plugin")
                }
            }))
            .build()?;
        Ok(Self {
            http,
            #[cfg(test)]
            fixture: None,
        })
    }

    async fn get(&self, url: &str, limit: usize) -> Result<Vec<u8>> {
        #[cfg(test)]
        if let Some(fixture) = &self.fixture {
            fixture.requests.lock().unwrap().push(url.to_owned());
            return fixture
                .files
                .lock()
                .unwrap()
                .get(url)
                .cloned()
                .context("Fixture unavailable");
        }
        let mut response = self.http.get(url).send().await?.error_for_status()?;
        ensure!(
            response
                .content_length()
                .is_none_or(|size| size <= limit as u64),
            "Official plugin download exceeds its size limit"
        );
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            ensure!(
                bytes.len() + chunk.len() <= limit,
                "Official plugin download exceeds its size limit"
            );
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }

    async fn verify(&self, bytes: &[u8], bundle: &[u8]) -> Result<()> {
        #[cfg(test)]
        if self.fixture.is_some() {
            ensure!(bundle == b"verified fixture", "Invalid fixture signature");
            return Ok(());
        }
        let dir = tempfile::tempdir()?;
        let artifact = dir.path().join("artifact");
        let signature = dir.path().join("bundle.sigstore.json");
        tokio::fs::write(&artifact, bytes).await?;
        tokio::fs::write(&signature, bundle).await?;
        let exe = std::env::current_exe()?
            .with_file_name(format!("billcraft-cosign{}", std::env::consts::EXE_SUFFIX));
        let executable = if exe.is_file() {
            exe.as_os_str()
        } else {
            std::ffi::OsStr::new("cosign")
        };
        let output = tokio::time::timeout(
            Duration::from_secs(30),
            tokio::process::Command::new(executable)
                .without_secrets()
                .kill_on_drop(true)
                .env_remove("SIGSTORE_ROOT_FILE")
                .env_remove("SIGSTORE_REKOR_PUBLIC_KEY")
                .env_remove("SIGSTORE_CT_LOG_PUBLIC_KEY_FILE")
                .arg("verify-blob")
                .args([
                    "--certificate-identity",
                    SIGNER,
                    "--certificate-oidc-issuer",
                    ISSUER,
                ])
                .args(["--certificate-github-workflow-repository", REPOSITORY])
                .arg("--bundle")
                .arg(&signature)
                .arg(&artifact)
                .output(),
        )
        .await
        .context("Sigstore verification timed out")?
        .context("Could not run Cosign")?;
        ensure!(
            output.status.success(),
            "Sigstore did not verify the official BillCraft publisher"
        );
        Ok(())
    }
}

#[derive(Deserialize, Serialize)]
struct Cached {
    signer: String,
    issuer: String,
    verified_at: DateTime<Utc>,
    json: String,
}

pub(super) struct Snapshot {
    pub index: Index,
    pub verified_at: DateTime<Utc>,
    pub warning: Option<String>,
}

#[derive(Default)]
pub(crate) struct Official {
    refresh: tokio::sync::Mutex<Refresh>,
    previews: std::sync::Mutex<HashMap<String, Staged>>,
    /// The last verified package, because several organizations often need the same update.
    downloaded: std::sync::Mutex<Option<Downloaded>>,
    #[cfg(test)]
    fixture: Option<std::sync::Arc<TestSource>>,
}

#[derive(Default)]
struct Refresh {
    attempted: Option<Instant>,
    warning: Option<String>,
}

struct Downloaded {
    url: String,
    sha256: String,
    package: SourcePackage,
    created: Instant,
}

pub(super) struct Staged {
    pub installed_token: String,
    pub sha256: String,
    pub package: SourcePackage,
    created: Instant,
}

impl Official {
    pub(super) fn client(&self) -> Result<Client> {
        let client = Client::new()?;
        #[cfg(test)]
        let client = Client {
            fixture: self.fixture.clone(),
            ..client
        };
        Ok(client)
    }

    /// The package of a release. The digest from the verified catalog identifies its content.
    pub(super) async fn package(
        &self,
        plugin: &Plugin,
        release: &Release,
    ) -> Result<SourcePackage> {
        let known = || self.downloaded.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(last) = known().as_ref().filter(|last| {
            last.url == release.download_url
                && last.sha256 == release.sha256
                && last.created.elapsed() < PREVIEW_TTL
        }) {
            return Ok(last.package.clone());
        }
        let package = plugin.download(&self.client()?, release).await?;
        *known() = Some(Downloaded {
            url: release.download_url.clone(),
            sha256: release.sha256.clone(),
            package: package.clone(),
            created: Instant::now(),
        });
        Ok(package)
    }

    /// The last verified catalog, without asking for a newer one. A running refresh replaces the
    /// file in one step, so this does not wait for it.
    pub(super) async fn saved(&self, dir: &Path) -> Option<Snapshot> {
        let (cached, index) = load_cache(&dir.join(CACHE)).await?;
        Some(Snapshot {
            index,
            verified_at: cached.verified_at,
            warning: None,
        })
    }

    pub(super) async fn snapshot(&self, dir: &Path, force: bool) -> Result<Snapshot> {
        let mut state = self.refresh.lock().await;
        let path = dir.join(CACHE);
        let cached = load_cache(&path).await;
        if !force
            && state
                .attempted
                .is_some_and(|at| at.elapsed() < REFRESH_INTERVAL)
        {
            if let Some((cached, index)) = cached {
                return Ok(Snapshot {
                    index,
                    verified_at: cached.verified_at,
                    warning: state.warning.clone(),
                });
            }
            if let Some(warning) = &state.warning {
                bail!("{warning}");
            }
        }
        let refreshed = async {
            let client = self.client()?;
            let bytes = client.get(URL, INDEX_LIMIT).await?;
            let bundle = client
                .get(&format!("{URL}.sigstore.json"), BUNDLE_LIMIT)
                .await?;
            client.verify(&bytes, &bundle).await?;
            let index = Index::parse(&bytes)?;
            let json = String::from_utf8(bytes)?;
            if let Some((previous, previous_index)) = &cached {
                ensure!(
                    index.generation > previous_index.generation
                        || (index.generation == previous_index.generation && previous.json == json),
                    "Official catalog generation went backwards or changed in place"
                );
            }
            let skipped = index.unexpected_skips(&host_version());
            if !skipped.is_empty() {
                eprintln!(
                    "{}",
                    serde_json::json!({
                        "timestamp": Utc::now().to_rfc3339(), "level": "warning",
                        "event": "plugin_catalog_releases_skipped",
                        "source_id": crate::export::package::SOURCE, "releases": skipped,
                    })
                );
            }
            let verified_at = Utc::now();
            let entry = Cached {
                signer: SIGNER.into(),
                issuer: ISSUER.into(),
                verified_at,
                json,
            };
            let temp = tempfile::NamedTempFile::new_in(dir)?;
            let mut file = tokio::fs::File::from_std(temp.reopen()?);
            file.write_all(&serde_json::to_vec(&entry)?).await?;
            file.sync_all().await?;
            drop(file);
            temp.persist(&path)?;
            Ok::<_, anyhow::Error>(Snapshot {
                index,
                verified_at,
                warning: None,
            })
        }
        .await;
        state.attempted = Some(Instant::now());
        match refreshed {
            Ok(snapshot) => {
                state.warning = None;
                Ok(snapshot)
            }
            Err(error) => {
                let warning = format!("Could not refresh the official plugin catalog: {error:#}");
                state.warning = Some(warning.clone());
                let (cached, index) = cached.context(warning.clone())?;
                Ok(Snapshot {
                    index,
                    verified_at: cached.verified_at,
                    warning: Some(warning),
                })
            }
        }
    }

    pub(super) fn stage(
        &self,
        token: &str,
        installed_token: String,
        sha256: String,
        package: SourcePackage,
    ) {
        let mut previews = self.previews.lock().unwrap();
        previews.retain(|_, preview| preview.created.elapsed() < PREVIEW_TTL);
        if previews.len() >= 16 {
            if let Some(oldest) = previews
                .iter()
                .min_by_key(|(_, preview)| preview.created)
                .map(|(key, _)| key.clone())
            {
                previews.remove(&oldest);
            }
        }
        previews.insert(
            token.into(),
            Staged {
                installed_token,
                sha256,
                package,
                created: Instant::now(),
            },
        );
    }

    pub(super) fn take(&self, token: &str) -> Result<Staged> {
        self.previews
            .lock()
            .unwrap()
            .remove(token)
            .filter(|preview| preview.created.elapsed() < PREVIEW_TTL)
            .context("This package preview has expired. Open a new preview")
    }
}

async fn load_cache(path: &Path) -> Option<(Cached, Index)> {
    if tokio::fs::metadata(path).await.ok()?.len() > (INDEX_LIMIT as u64) * 2 + 4096 {
        return None;
    }
    let cached: Cached = serde_json::from_slice(&tokio::fs::read(path).await.ok()?).ok()?;
    if cached.signer != SIGNER || cached.issuer != ISSUER {
        return None;
    }
    let index = Index::parse(cached.json.as_bytes()).ok()?;
    Some((cached, index))
}

#[cfg(test)]
#[derive(Default)]
pub(crate) struct TestSource {
    pub files: std::sync::Mutex<HashMap<String, Vec<u8>>>,
    pub requests: std::sync::Mutex<Vec<String>>,
}

#[cfg(test)]
impl Official {
    pub(crate) fn with_fixture(fixture: std::sync::Arc<TestSource>) -> Self {
        Self {
            fixture: Some(fixture),
            ..Self::default()
        }
    }
}
