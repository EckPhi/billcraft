use anyhow::{anyhow, bail, ensure, Result};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

const MIN_VERSION: &str = "minBillCraftVersion";
/// The first release that asks for acceptance of supplier terms and supports version 2 of the
/// supplier contract. Older ones ignore the terms. Asking before installation came in 2.10.0, but
/// published packages with this minimum stay installable.
const SUPPLIER_V2_VERSION: semver::Version = semver::Version::new(2, 9, 0);
/// The first release with a company search.
const COMPANY_SEARCH_VERSION: semver::Version = semver::Version::new(2, 11, 0);

pub use crate::export::package::KIND as EXPORTER;

pub const COLLECTOR: &str = "invoice-collector";
pub(crate) const SUPPLIER_PROVIDER: &str = "supplier-data-provider";
pub(crate) const FINANCIAL_INTEGRATION: &str = "financial-integration";
/// Reads the text of invoices and payment slips. `crate::payment::plugin` runs these.
pub(crate) const OCR_PROVIDER: &str = "ocr-provider";
pub(super) const FINANCIAL_SCHEMA_VERSION: u32 = 1;
pub(super) const FINANCIAL_CONTRACT_VERSION: u32 = crate::financial::contract::VERSION;
pub(super) const FINANCIAL_WASM_ABI_VERSION: u32 = 1;

#[derive(Serialize)]
pub struct Metadata {
    pub id: String,
    pub name: String,
    pub version: String,
    pub kind: String,
    pub schema_version: u64,
}

pub fn version(def: &Value) -> String {
    declared_version(def)
        .map(str::to_owned)
        .unwrap_or_else(|| format!("sha256:{:x}", Sha256::digest(def.to_string())))
}

/// Does this definition replace the installed version? Wasm packages only move forward, so a
/// catalog that lags behind cannot offer an older one. Collectors may use any version text.
pub fn is_update(def: &Value, installed: &str) -> bool {
    let latest = version(def);
    if !is_wasm(def) {
        return latest != installed;
    }
    match (
        semver::Version::parse(&latest),
        semver::Version::parse(installed),
    ) {
        (Ok(latest), Ok(installed)) => latest.cmp_precedence(&installed).is_gt(),
        // A legacy supplier definition may carry free text before its first Wasm package.
        (Ok(_), Err(_)) => true,
        (Err(_), _) => false,
    }
}

fn declared_version(def: &Value) -> Option<&str> {
    def["version"].as_str().filter(|v| !v.trim().is_empty())
}

fn kind(def: &Value) -> Result<&str> {
    match def.get("kind") {
        None => Ok(COLLECTOR),
        Some(value) => value
            .as_str()
            .filter(|kind| !kind.trim().is_empty())
            .ok_or_else(|| anyhow!("Plugin kind must be a non-empty string")),
    }
}

fn schema_version(def: &Value, kind: &str) -> Result<u64> {
    match def.get("schemaVersion") {
        None if kind == COLLECTOR => Ok(1),
        Some(value) => value
            .as_u64()
            .ok_or_else(|| anyhow!("Plugin schemaVersion must be an integer")),
        None => bail!("Plugin schemaVersion is required for {kind}"),
    }
}

pub fn is_collector(def: &Value) -> bool {
    kind(def).is_ok_and(|kind| kind == COLLECTOR)
        && schema_version(def, COLLECTOR).is_ok_and(|version| version == 1)
}

pub fn is_wasm_supplier(def: &Value) -> bool {
    def["kind"] == SUPPLIER_PROVIDER && def["schemaVersion"].as_u64() == Some(2)
}

pub fn is_wasm(def: &Value) -> bool {
    is_wasm_supplier(def)
        || [EXPORTER, FINANCIAL_INTEGRATION, OCR_PROVIDER]
            .iter()
            .any(|kind| def["kind"] == *kind)
}

fn financial_metadata(
    def: &Value,
    fields: &serde_json::Map<String, Value>,
) -> Result<(String, String)> {
    for (field, value) in fields {
        match field.as_str() {
            "id" | "name" | "version" | "kind" | "description" | "homepage" | MIN_VERSION => {
                ensure!(value.is_string(), "Plugin {field} must be a string");
            }
            "schemaVersion" | "contractVersion" | "wasmAbiVersion" | "wasm" | "endpoints"
            | "authorization" | "translations" => {}
            _ => bail!("Unsupported field in {FINANCIAL_INTEGRATION} package: {field}"),
        }
    }
    ensure!(
        def["contractVersion"].as_u64() == Some(u64::from(FINANCIAL_CONTRACT_VERSION)),
        "Unsupported financial integration contract version"
    );
    ensure!(
        def["wasmAbiVersion"].as_u64() == Some(u64::from(FINANCIAL_WASM_ABI_VERSION)),
        "Unsupported financial integration Wasm ABI version"
    );
    super::wasm_archive::manifest_digest(def)?;
    crate::financial::transport::validate_grants(def)?;

    let id = required_text(def, "id")?;
    ensure!(
        valid_release_id(&id),
        "Invalid financial integration package ID"
    );
    Ok((id, required_text(def, "name")?))
}

pub(crate) fn valid_release_id(id: &str) -> bool {
    id.len() <= 80
        && id.starts_with(|c: char| c.is_ascii_lowercase())
        && id
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

fn required_text(def: &Value, field: &str) -> Result<String> {
    def[field]
        .as_str()
        .filter(|text| !text.trim().is_empty())
        .map(str::to_owned)
        .ok_or_else(|| anyhow!("The plugin needs a non-empty {field}"))
}

/// The oldest BillCraft version that can use this package, if it declares one.
fn minimum_version(def: &Value) -> Result<Option<semver::Version>> {
    let Some(fields) = def.as_object() else {
        return Ok(None);
    };
    // Unknown metadata is ignored, so a misspelled minimum would silently skip the check.
    if let Some(key) = fields.keys().find(|key| {
        *key != MIN_VERSION
            && key
                .replace(['_', '-'], "")
                .eq_ignore_ascii_case(MIN_VERSION)
    }) {
        bail!("Use {MIN_VERSION} instead of {key}");
    }
    fields
        .get(MIN_VERSION)
        .map(|value| {
            value
                .as_str()
                .and_then(|text| semver::Version::parse(text).ok())
                .filter(|version| version.pre.is_empty() && version.build.is_empty())
                .ok_or_else(|| anyhow!("{MIN_VERSION} must be a stable version such as 2.8.0"))
        })
        .transpose()
}

pub(super) fn meets_minimum(host: &semver::Version, minimum: &semver::Version) -> bool {
    // CI builds main as 2.13.0-dev.412. That build already has what plugins need from 2.13.0.
    if host.pre.starts_with("dev.") {
        let next = semver::Version::new(host.major, host.minor, host.patch);
        return next.cmp_precedence(minimum).is_ge();
    }
    host.cmp_precedence(minimum).is_ge()
}

/// A package that this BillCraft version is too old to install.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Blocked {
    pub version: String,
    pub minimum: semver::Version,
}

impl std::fmt::Display for Blocked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Requires BillCraft {} or later", self.minimum)
    }
}

impl std::error::Error for Blocked {}

impl Blocked {
    pub(super) fn updates(&self, installed: &str) -> bool {
        match (
            semver::Version::parse(&self.version),
            semver::Version::parse(installed),
        ) {
            (Ok(blocked), Ok(installed)) => blocked.cmp_precedence(&installed).is_gt(),
            _ => self.version != installed,
        }
    }
}

/// Run this before any check that a newer package format could fail. Installed packages are
/// not checked again, so only adding or updating a package depends on its minimum.
pub(super) fn ensure_host_supported(def: &Value, host: &semver::Version) -> Result<()> {
    match minimum_version(def)? {
        Some(minimum) if !meets_minimum(host, &minimum) => bail!(Blocked {
            version: version(def),
            minimum,
        }),
        _ => Ok(()),
    }
}

pub fn validate(def: &Value, explicit: bool) -> Result<Metadata> {
    let fields = def
        .as_object()
        .ok_or_else(|| anyhow!("Plugin definition must be a JSON object"))?;
    if explicit && (!fields.contains_key("kind") || !fields.contains_key("schemaVersion")) {
        bail!("Packages in plugins-v2/ require kind and schemaVersion");
    }
    let kind = kind(def)?;
    let minimum = minimum_version(def)?;
    if !matches!(
        kind,
        COLLECTOR | SUPPLIER_PROVIDER | EXPORTER | FINANCIAL_INTEGRATION | OCR_PROVIDER
    ) {
        bail!("Unsupported plugin kind: {kind}");
    }
    let schema_version = schema_version(def, kind)?;
    let supported = match kind {
        FINANCIAL_INTEGRATION => schema_version == u64::from(FINANCIAL_SCHEMA_VERSION),
        OCR_PROVIDER => schema_version == 1,
        _ => schema_version == 1 || is_wasm_supplier(def),
    };
    if !supported {
        bail!("Unsupported schema version {schema_version} for {kind}");
    }
    if (explicit || kind != COLLECTOR) && declared_version(def).is_none() {
        bail!("Plugin version must be a non-empty string");
    }
    if is_wasm(def) && semver::Version::parse(&version(def)).is_err() {
        bail!("Wasm package versions must look like 1.2.3");
    }
    let (id, name) = if kind == COLLECTOR {
        crate::plugin::validate(def)?
    } else if kind == EXPORTER {
        let manifest = crate::export::package::Manifest::parse(def)?;
        (manifest.id, manifest.name)
    } else if kind == FINANCIAL_INTEGRATION {
        financial_metadata(def, fields)?
    } else if kind == OCR_PROVIDER {
        super::wasm_archive::manifest_digest(def)?;
        let definition = crate::payment::plugin::Definition::parse(def)?;
        (definition.id, definition.name)
    } else {
        let wasm = is_wasm_supplier(def);
        for field in fields.keys() {
            let known = matches!(
                field.as_str(),
                "id" | "name"
                    | "version"
                    | "kind"
                    | "schemaVersion"
                    | "description"
                    | "homepage"
                    | "adapter"
                    | "contractVersion"
            );
            // Wasm packages may carry metadata added by later BillCraft versions. Anything
            // that grants access belongs in the strictly parsed hostCapability instead.
            if wasm && !known {
                continue;
            }
            if !known || (wasm && field == "adapter") {
                bail!("Unsupported field in {kind} package: {field}");
            }
            if !matches!(field.as_str(), "schemaVersion" | "contractVersion")
                && !fields[field].is_string()
            {
                bail!("Plugin {field} must be a string");
            }
        }
        if wasm {
            let package = crate::supplier::wasm::Package::from_definition(def)?;
            let required = if package.capabilities.company_search.is_some() {
                Some(("company_search", COMPANY_SEARCH_VERSION))
            } else if package.terms.is_some() {
                Some(("terms", SUPPLIER_V2_VERSION))
            } else if package.contract_version > crate::supplier::contract::CONTRACT_VERSION {
                Some(("contractVersion 2", SUPPLIER_V2_VERSION))
            } else {
                None
            };
            if let Some((feature, first)) = required {
                if minimum.is_none_or(|minimum| minimum < first) {
                    bail!("Packages with {feature} must set {MIN_VERSION} to {first} or later");
                }
            }
        } else {
            match (def.get("adapter"), def.get("contractVersion")) {
                (None, None) => {}
                (Some(adapter), Some(contract)) => {
                    if contract.as_u64() != Some(crate::supplier::contract::CONTRACT_VERSION) {
                        bail!("Unsupported supplier lookup contract version");
                    }
                    if adapter
                        .as_str()
                        .and_then(crate::supplier::synthetic::Adapter::from_key)
                        .is_none()
                    {
                        bail!("Unsupported supplier adapter");
                    }
                }
                _ => bail!("A runnable supplier package requires adapter and contractVersion"),
            }
        }
        (required_text(def, "id")?, required_text(def, "name")?)
    };
    Ok(Metadata {
        id,
        name,
        version: version(def),
        kind: kind.into(),
        schema_version,
    })
}

pub fn catalog_kind(def: &Value, explicit: bool) -> Option<&str> {
    if explicit && def.get("kind").is_none() {
        return None;
    }
    kind(def).ok()
}

pub fn ensure_same_package(before: &Value, after: &Value) -> Result<()> {
    if before["id"] != after["id"] {
        bail!("The replacement defines a different plugin ID");
    }
    if kind(before)? != kind(after)? {
        bail!("The replacement defines a different plugin kind");
    }
    Ok(())
}
