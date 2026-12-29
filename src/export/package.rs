use crate::model::{Destination, PluginEntry, State};
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub const KIND: &str = "exporter";
pub const SOURCE: &str = "billcraft-exporters";
const BUNDLED: &[(&str, &[u8])] = &[
    (
        "billcraft-email",
        include_bytes!("bundled/billcraft-email.zip"),
    ),
    (
        "billcraft-folder",
        include_bytes!("bundled/billcraft-folder.zip"),
    ),
    (
        "billcraft-webhook",
        include_bytes!("bundled/billcraft-webhook.zip"),
    ),
];

// The scopes of the former built-in destinations, used only to carry forward
// existing grants.
static LEGACY: std::sync::LazyLock<BTreeMap<String, LegacyScope>> =
    std::sync::LazyLock::new(|| {
        serde_json::from_str(include_str!("legacy_scopes.json"))
            .expect("Valid legacy exporter scopes")
    });

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyScope {
    id: String,
    host_capability: Access,
    secret_fields: BTreeSet<String>,
}

// Unknown top-level metadata is ignored so later manifests stay readable. Every nested type
// rejects unknown fields, so a package cannot request access BillCraft does not understand.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub kind: String,
    pub schema_version: u32,
    pub contract_version: u32,
    pub wasm_abi_version: u32,
    pub description: Option<String>,
    pub homepage: Option<String>,
    pub fields: Vec<Field>,
    pub host_capability: Access,
    pub batch_field: Option<String>,
    /// Endpoints whose requests never leave a record, such as an upload that a later request uses.
    /// Earlier versions of BillCraft ignore this field, so it is not part of the endpoint.
    #[serde(default)]
    pub temporary_endpoints: BTreeSet<String>,
    pub wasm: Artifact,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    pub sha256: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Field {
    pub key: String,
    pub label: String,
    #[serde(rename = "type")]
    pub kind: FieldType,
    #[serde(default)]
    pub hint: String,
    #[serde(default)]
    pub required: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FieldType {
    Text,
    Url,
    Email,
    Password,
    Headers,
    Number,
    Bool,
    FolderPattern,
}

impl FieldType {
    pub fn secret(self) -> bool {
        matches!(self, Self::Password | Self::Headers)
    }
}

#[derive(Clone, Debug, Deserialize, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Access {
    // Serde ignores deny_unknown_fields for unit variants of tagged enums.
    Local {},
    Folder {
        directory: String,
    },
    Mail {
        recipient: String,
    },
    Http {
        endpoints: BTreeMap<String, Endpoint>,
    },
}

#[derive(Clone, Debug, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Endpoint {
    pub url: Option<String>,
    pub url_field: Option<String>,
    #[serde(default)]
    pub suffix: String,
    pub response_id_from: Option<String>,
    pub method: Method,
    pub body: Body,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    pub headers_field: Option<String>,
    pub credential_field: Option<String>,
    #[serde(default)]
    pub credential_prefix: String,
}

#[derive(Clone, Copy, Debug, Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "UPPERCASE")]
pub enum Method {
    Get,
    Post,
}

#[derive(Clone, Copy, Debug, Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Body {
    None,
    Json,
    JsonPdf,
    JsonPdfBatch,
    Multipart,
}

fn label(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn http_url(value: &str) -> Result<reqwest::Url> {
    let url = reqwest::Url::parse(value).context("Enter a valid HTTP or HTTPS address")?;
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.host_str().is_some()
            && url.fragment().is_none(),
        "Enter an HTTP or HTTPS address without a fragment"
    );
    Ok(url)
}

impl Manifest {
    pub fn parse(value: &Value) -> Result<Self> {
        let m: Self = serde_json::from_value(value.clone()).context("Invalid exporter manifest")?;
        ensure!(
            m.kind == KIND
                && m.schema_version == 1
                && m.contract_version == 1
                && m.wasm_abi_version == 1,
            "Unsupported exporter schema, contract or Wasm ABI version"
        );
        ensure!(
            label(&m.id)
                && legacy_id(&m.id) == m.id
                && !m.name.trim().is_empty()
                && !m.version.trim().is_empty(),
            "Invalid exporter identity"
        );
        ensure!(m.fields.len() <= 32, "Exporter manifest exceeds its limits");
        crate::plugin_store::wasm_archive::manifest_digest(value)?;
        ensure!(
            m.description
                .as_ref()
                .is_none_or(|value| value.len() <= 4096)
                && m.homepage.as_ref().is_none_or(|value| value.len() <= 2048),
            "Exporter description or homepage exceeds limit"
        );
        let mut keys = BTreeSet::new();
        for field in &m.fields {
            ensure!(
                label(&field.key)
                    && keys.insert(field.key.as_str())
                    && !field.label.trim().is_empty()
                    && field.label.len() <= 128
                    && field.hint.len() <= 1024,
                "Invalid or duplicate exporter field"
            );
            if field.kind == FieldType::FolderPattern {
                ensure!(
                    field.key == "folderPattern"
                        && matches!(m.host_capability, Access::Folder { .. }),
                    "Folder pattern requires folder access"
                );
            }
        }
        let typed = |key: &str, kind| {
            m.fields
                .iter()
                .any(|field| field.key == key && field.kind == kind)
        };
        if let Some(key) = &m.batch_field {
            ensure!(
                typed(key, FieldType::Bool),
                "Exporter batch setting must be a boolean field"
            );
        }
        match &m.host_capability {
            Access::Local {} => {}
            Access::Folder { directory } => ensure!(
                typed(directory, FieldType::Text),
                "Folder access requires a folder field"
            ),
            Access::Mail { recipient } => ensure!(
                typed(recipient, FieldType::Email),
                "Mail access requires a recipient field"
            ),
            Access::Http { endpoints } => {
                ensure!(
                    !endpoints.is_empty() && endpoints.len() <= 8,
                    "Invalid exporter endpoints"
                );
                for (name, endpoint) in endpoints {
                    ensure!(
                        label(name) && endpoint.url.is_some() != endpoint.url_field.is_some(),
                        "Invalid exporter endpoint"
                    );
                    if let Some(url) = &endpoint.url {
                        let parsed = http_url(url)?;
                        ensure!(
                            parsed.username().is_empty() && parsed.password().is_none(),
                            "Package endpoints cannot contain embedded credentials"
                        );
                    }
                    if let Some(key) = &endpoint.url_field {
                        ensure!(typed(key, FieldType::Url), "Endpoint requires a URL field");
                    }
                    ensure!(
                        endpoint.suffix.is_empty()
                            || (endpoint.suffix.starts_with('/')
                                && endpoint.suffix.split('/').all(|segment| segment
                                    .bytes()
                                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))),
                        "Invalid endpoint suffix"
                    );
                    ensure!(
                        (endpoint.method == Method::Get) == (endpoint.body == Body::None),
                        "Invalid endpoint method or body"
                    );
                    if let Some(previous) = &endpoint.response_id_from {
                        ensure!(
                            previous != name
                                && endpoint.body == Body::Multipart
                                && endpoints
                                    .get(previous)
                                    .is_some_and(|e| e.method == Method::Post
                                        && e.response_id_from.is_none()),
                            "Invalid exporter response ID source"
                        );
                    }
                    if let Some(key) = &endpoint.headers_field {
                        ensure!(
                            typed(key, FieldType::Headers),
                            "Endpoint requires a headers field"
                        );
                    }
                    if let Some(key) = &endpoint.credential_field {
                        ensure!(
                            typed(key, FieldType::Password),
                            "Endpoint requires a credential field"
                        );
                    }
                    for (key, value) in &endpoint.headers {
                        super::host::header(key, value)?;
                    }
                    reqwest::header::HeaderValue::from_str(&endpoint.credential_prefix)?;
                }
            }
        }
        ensure!(
            m.temporary_endpoints.iter().all(
                |name| matches!(&m.host_capability, Access::Http { endpoints }
                    if endpoints.get(name).is_some_and(|e| e.method == Method::Post))
            ),
            "Temporary exporter endpoints must be POST endpoints of the package"
        );
        Ok(m)
    }

    pub fn config(&self, dest: &Destination, strict: bool) -> Result<()> {
        for field in &self.fields {
            let Some(value) = dest.fields.get(&field.key).filter(|v| !v.is_null()) else {
                ensure!(!strict || !field.required, "Enter {}", field.label);
                continue;
            };
            match field.kind {
                FieldType::FolderPattern => continue,
                FieldType::Bool => {
                    ensure!(value.is_boolean(), "{} must be a checkbox", field.label)
                }
                FieldType::Number => ensure!(value.is_number(), "{} must be a number", field.label),
                FieldType::Headers => {
                    let headers = value
                        .as_object()
                        .context("Enter headers as name-value pairs")?;
                    for (key, value) in headers {
                        super::host::configured_header(
                            key,
                            &crate::template::value_to_text(value),
                        )?;
                    }
                }
                kind => {
                    let value = value
                        .as_str()
                        .with_context(|| format!("{} must be text", field.label))?
                        .trim();
                    ensure!(
                        !strict || !field.required || !value.is_empty(),
                        "Enter {}",
                        field.label
                    );
                    if !value.is_empty() {
                        match kind {
                            FieldType::Url => {
                                http_url(value)?;
                            }
                            FieldType::Email => {
                                ensure!(
                                    value.parse::<lettre::message::Mailbox>().is_ok(),
                                    "Enter a valid recipient address"
                                );
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        Ok(())
    }

    pub fn public_settings(&self, dest: &Destination) -> BTreeMap<String, Value> {
        self.fields
            .iter()
            .filter(|f| {
                !f.kind.secret() && f.kind != FieldType::Url && !dest.secret_fields.contains(&f.key)
            })
            .filter_map(|f| {
                dest.fields
                    .get(&f.key)
                    .map(|value| (f.key.clone(), value.clone()))
            })
            .collect()
    }

    pub fn grant(&self, dest: &Destination) -> String {
        grant(&self.id, &self.host_capability, dest)
    }

    pub fn batches(&self, dest: &Destination) -> bool {
        self.batch_field
            .as_ref()
            .and_then(|key| dest.fields.get(key))
            .and_then(Value::as_bool)
            == Some(true)
    }
}

fn grant(id: &str, host_capability: &Access, dest: &Destination) -> String {
    let targets = match host_capability {
        Access::Local {} => Value::Null,
        Access::Folder { directory } => json!(dest.fields.get(directory)),
        Access::Mail { recipient } => json!(dest.fields.get(recipient)),
        Access::Http { endpoints } => json!(endpoints
            .iter()
            .filter_map(|(name, endpoint)| endpoint
                .url_field
                .as_ref()
                .map(|field| (name, dest.fields.get(field))))
            .collect::<BTreeMap<_, _>>()),
    };
    let scope = json!([dest.org_id, dest.id, id, host_capability, targets]);
    crate::store::hex(&Sha256::digest(scope.to_string()))
}

pub fn legacy_id(kind: &str) -> &str {
    LEGACY.get(kind).map_or(kind, |scope| scope.id.as_str())
}

pub fn public_type(id: &str) -> &str {
    LEGACY
        .iter()
        .find(|(_, scope)| scope.id == id)
        .map_or(id, |(kind, _)| kind)
}

/// Every exporter that can run: the included ones, then installed ones with other IDs.
pub fn exporters(state: &State) -> impl Iterator<Item = &PluginEntry> {
    state.included_exporters.iter().chain(
        state
            .plugins
            .iter()
            .filter(|p| p.definition["kind"] == KIND && !reserved(&p.definition["id"])),
    )
}

pub fn find<'a>(state: &'a State, id: &str) -> Result<&'a PluginEntry> {
    exporters(state)
        .find(|p| p.definition["id"] == id)
        .context("Exporter is missing. Install it from the plugin store")
}

pub fn resolve(state: &State, dest: &Destination) -> Result<(PluginEntry, Manifest)> {
    let id = legacy_id(&dest.kind);
    let entry = find(state, id)?;
    let manifest = Manifest::parse(&entry.definition)?;
    Ok((entry.clone(), manifest))
}

pub fn approved(manifest: &Manifest, dest: &Destination) -> Result<()> {
    ensure!(
        dest.exporter_grant.as_deref() == Some(manifest.grant(dest).as_str()),
        "Exporter access changed. Review and save the destination settings"
    );
    Ok(())
}

pub fn migrate_legacy_destinations(state: &mut State) -> bool {
    let mut changed = false;
    for dest in &mut state.destinations {
        // Only the old type strings represent former built-in destinations.
        // A newly configured package must be granted access at setup time.
        if let Some(scope) = LEGACY.get(&dest.kind) {
            let previous = dest.secret_fields.len();
            dest.secret_fields
                .extend(scope.secret_fields.iter().cloned());
            changed |= previous != dest.secret_fields.len();
            if dest.exporter_grant.is_none() {
                dest.exporter_grant = Some(grant(&scope.id, &scope.host_capability, dest));
                changed = true;
            }
        }
    }
    changed
}

/// The exporters in this binary, ready to run without a network request. Their modules are
/// compiled and checked when they first run, like those of installed exporters.
pub fn included() -> Result<Vec<PluginEntry>> {
    BUNDLED
        .iter()
        .map(|(id, archive)| {
            let package = crate::plugin_store::wasm_archive::Package::from_archive(archive)
                .with_context(|| format!("Invalid included exporter {id}"))?;
            ensure!(
                package.definition["id"] == *id,
                "Included exporter ID mismatch"
            );
            crate::plugin_store::included_entry(package)
        })
        .collect()
}

/// Whether a plugin ID belongs to an included exporter. No other package may use it.
pub fn reserved(id: &Value) -> bool {
    BUNDLED.iter().any(|(name, _)| id == name)
}

pub fn reserved_message(id: &Value) -> String {
    format!(
        "The plugin ID {} is reserved for an exporter included with BillCraft",
        id.as_str().unwrap_or_default()
    )
}

/// Why an installed plugin conflicts with an included exporter, if it does.
pub fn conflict(entry: &PluginEntry) -> Option<String> {
    let id = &entry.definition["id"];
    reserved(id).then(|| {
        let advice = if entry.definition["kind"] == KIND {
            "BillCraft uses the included exporter instead of this package. You can delete it."
        } else {
            "This plugin keeps working. To resolve the conflict, replace it with a copy that has a different ID."
        };
        format!("{}. {advice}", reserved_message(id))
    })
}

/// Development builds installed the included exporters as plugins and could update them from
/// the official catalog. Drop those copies. Any other plugin with a reserved ID stays installed.
pub fn remove_saved_copies(state: &mut State) -> bool {
    let before = state.plugins.len();
    state.plugins.retain(|p| {
        let id = &p.definition["id"];
        !(reserved(id)
            && p.definition["kind"] == KIND
            && p.source_category == SOURCE
            && id
                .as_str()
                .is_some_and(|id| p.source_file == format!("plugins-v2/{id}.zip")))
    });
    for plugin in &state.plugins {
        if let Some(message) = conflict(plugin) {
            eprintln!(
                "Plugin conflict in {} ({}): {message}",
                plugin.name, plugin.id
            );
        }
    }
    state.plugins.len() != before
}

#[cfg(test)]
pub fn fixture(id: &str) -> &'static [u8] {
    if let Some((_, archive)) = BUNDLED.iter().find(|(name, _)| *name == id) {
        return archive;
    }
    match id {
        "billcraft-paperless" => {
            include_bytes!("../../tests/fixtures/plugins/exporters/billcraft-paperless.zip")
        }
        "billcraft-sevdesk" => {
            include_bytes!("../../tests/fixtures/plugins/exporters/billcraft-sevdesk.zip")
        }
        "billcraft-lexware" => {
            include_bytes!("../../tests/fixtures/plugins/exporters/billcraft-lexware.zip")
        }
        _ => panic!("No test archive for {id}"),
    }
}

#[cfg(test)]
pub fn install_test_fixture(state: &mut State, id: &str) {
    if find(state, id).is_err() {
        let package =
            crate::plugin_store::wasm_archive::Package::from_archive(fixture(id)).unwrap();
        crate::plugin_store::install_exporter_snapshot(state, package, id).unwrap();
    }
}

#[cfg(test)]
pub fn add_test_destination(state: &mut State, value: Value) {
    let mut dest: Destination = serde_json::from_value(value).unwrap();
    install_test_fixture(state, legacy_id(&dest.kind));
    let (_, manifest) = resolve(state, &dest).unwrap();
    dest.exporter_grant = Some(manifest.grant(&dest));
    state.destinations.push(dest);
}
