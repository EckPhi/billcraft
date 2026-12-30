//! Evidence-backed payment suggestions. Machine analysis never edits invoice or review values.
pub mod azure;
pub mod docling;
pub mod google;
pub mod invoice;
pub mod key;
pub mod layout;
pub(crate) mod mistral_template;
mod ocr;
pub mod plugin;
pub mod provider;
pub mod qr;
pub mod storage;
pub mod transport;
pub mod worker;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub const FIELDS: &[&str] = &[
    "payee",
    "iban",
    "bic",
    "amount",
    "currency",
    "reference",
    "remittance",
];
pub const MODEL: &str = "mistral-ocr-4-1";
pub const VERSION: &str = "payment-v2";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    #[default]
    Mistral,
    Azure,
    Google,
    Docling,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub enabled: bool,
    pub provider: Provider,
    pub region: String,
    /// Environment reference only; never serialized credential contents.
    pub key_env: String,
    pub azure_endpoint: String,
    /// Empty is F0, for backwards-safe conservative request limits.
    pub azure_tier: String,
    pub google_project: String,
    pub google_processor: String,
    pub google_version: String,
    pub docling_endpoint: String,
    pub docling_version: String,
    pub docling_preset: String,
    pub monthly_page_limit: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mistral_template: Option<Vec<String>>,
    /// The address that a person allowed. Another one needs a new approval, for example after an
    /// update. BillCraft sets this, never a client.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub approved_address: String,
    #[serde(skip)]
    pub saved_key: key::SavedKey,
}
impl Settings {
    pub fn model(&self) -> String {
        match self.provider {
            Provider::Mistral => MODEL.into(),
            Provider::Docling => {
                format!("docling:{}:{}", self.docling_version, self.docling_preset)
            }
            Provider::Azure => "azure:prebuilt-layout:2024-11-30".into(),
            Provider::Google => format!(
                "google:document-ocr:{}",
                if self.google_version.is_empty() {
                    "deployed-version"
                } else {
                    &self.google_version
                }
            ),
        }
    }
    /// Where the provider gets the PDF and the key.
    pub fn address(&self) -> Option<String> {
        let address = match self.provider {
            Provider::Mistral => plugin::mistral_address(&self.region)?.into(),
            Provider::Azure => self.azure_endpoint.trim_end_matches('/').to_lowercase(),
            Provider::Google if self.region.is_empty() => return None,
            Provider::Google => google::address(&self.region),
            Provider::Docling => self.docling_endpoint.trim_end_matches('/').into(),
        };
        (!address.is_empty()).then_some(address)
    }
    pub fn approval_required(&self) -> bool {
        self.enabled
            && !self.approved_address.is_empty()
            && self.address().as_ref() != Some(&self.approved_address)
    }
    /// Allows the address of settings from before addresses were approved.
    pub fn approve_existing(&mut self) -> bool {
        let missing = self.enabled && self.approved_address.is_empty();
        if missing {
            self.approved_address = self.address().unwrap_or_default();
        }
        missing && !self.approved_address.is_empty()
    }
    pub fn validate(&self) -> anyhow::Result<()> {
        use anyhow::ensure;
        ensure!(
            !self.approval_required(),
            "The address of the OCR provider changed. Approve it under Settings → Plugins"
        );
        let prefix = match self.provider {
            Provider::Mistral => "BC_MISTRAL_",
            Provider::Azure => "BC_AZURE_",
            Provider::Google => "BC_GOOGLE_",
            Provider::Docling => "BC_DOCLING_",
        };
        ensure!(
            ((!self.enabled || self.provider == Provider::Docling) && self.key_env.is_empty())
                || self.key_env.starts_with(prefix)
                    && self.key_env.len() <= 120
                    && self
                        .key_env
                        .bytes()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_'),
            "Credential reference must be an environment variable beginning {prefix}"
        );
        match self.provider {
            Provider::Docling => {
                if self.enabled || !self.docling_endpoint.is_empty() {
                    super::payment::docling::endpoint(&self.docling_endpoint)?;
                }
                ensure!(
                    !self.enabled && self.docling_version.is_empty()
                        || valid_version(&self.docling_version),
                    "Enter a Docling deployment version to distinguish comparison results"
                );
                ensure!(
                    self.docling_preset.is_empty() || valid_version(&self.docling_preset),
                    "Invalid Docling OCR preset"
                );
            }
            Provider::Mistral => ensure!(
                ["eu", "global"].contains(&self.region.as_str())
                    || !self.enabled && self.region.is_empty(),
                "Choose EU or global processing"
            ),
            Provider::Azure => {
                ensure!(
                    ["", "f0", "s0"].contains(&self.azure_tier.as_str()),
                    "Choose Azure F0 or S0"
                );
                if self.enabled || !self.azure_endpoint.is_empty() {
                    Self::azure_url(&self.azure_endpoint)?;
                }
            }
            Provider::Google => {
                ensure!(
                    ["eu", "us"].contains(&self.region.as_str())
                        || !self.enabled && self.region.is_empty(),
                    "Choose Google EU or US processing"
                );
                for (value, label) in [
                    (&self.google_project, "project"),
                    (&self.google_processor, "processor"),
                ] {
                    ensure!(
                        !self.enabled && value.is_empty() || valid_identifier(value),
                        "Invalid Google {label} ID"
                    );
                }
                ensure!(
                    self.google_version.is_empty() || valid_version(&self.google_version),
                    "Invalid Google processor version"
                );
            }
        }
        Ok(())
    }
    pub fn retain_active(&mut self) -> anyhow::Result<()> {
        if let Some(fields) = &self.mistral_template {
            mistral_template::validate(fields)?;
        }
        if self.provider != Provider::Docling {
            self.docling_endpoint.clear();
            self.docling_version.clear();
            self.docling_preset.clear();
        }
        if self.provider == Provider::Docling {
            self.region.clear();
            if !self.docling_endpoint.is_empty() {
                self.docling_endpoint = docling::endpoint(&self.docling_endpoint)?
                    .as_str()
                    .trim_end_matches('/')
                    .into();
            }
        }
        if self.provider != Provider::Azure {
            self.azure_endpoint.clear();
            self.azure_tier.clear();
        }
        if self.provider != Provider::Google {
            self.google_project.clear();
            self.google_processor.clear();
            self.google_version.clear();
        }
        if self.provider == Provider::Azure {
            self.region.clear();
            if self.azure_tier.is_empty() {
                self.azure_tier = "f0".into();
            }
            if !self.azure_endpoint.is_empty() {
                self.azure_endpoint = Self::azure_url(&self.azure_endpoint)?
                    .as_str()
                    .trim_end_matches('/')
                    .into();
            }
        }
        self.validate()
    }
    pub fn azure_url(raw: &str) -> anyhow::Result<reqwest::Url> {
        let url =
            reqwest::Url::parse(raw).map_err(|_| anyhow::anyhow!("Invalid Azure endpoint"))?;
        let host = url.host_str().unwrap_or("");
        let resource = host
            .strip_suffix(".cognitiveservices.azure.com")
            .unwrap_or("");
        anyhow::ensure!(
            url.scheme() == "https"
                && valid_identifier(resource)
                && !resource.contains('.')
                && url.username().is_empty()
                && url.password().is_none()
                && url.port().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
                && ["", "/"].contains(&url.path()),
            "Use the HTTPS Azure resource endpoint ending .cognitiveservices.azure.com"
        );
        Ok(url)
    }
    pub fn validate_document(&self, pages: u32, bytes: usize) -> anyhow::Result<()> {
        use anyhow::ensure;
        ensure!(
            (1..=20).contains(&pages) && bytes <= 20 << 20,
            "Payment OCR supports PDFs up to 20 pages and 20 MiB"
        );
        match self.provider {
            Provider::Azure if self.azure_tier != "s0" => ensure!(
                pages <= 2 && bytes <= 4_000_000,
                "Azure F0 supports up to 2 pages and 4 MB; choose S0 or split the PDF"
            ),
            Provider::Google => ensure!(
                pages <= 15,
                "Google synchronous OCR supports up to 15 pages; split this PDF"
            ),
            _ => {}
        }
        Ok(())
    }
    pub fn credentials_configured(&self) -> bool {
        if self.provider == Provider::Docling {
            return docling::credentials_configured(self);
        }
        self.key().is_some()
    }
    pub fn key(&self) -> Option<String> {
        self.validate().ok()?;
        match &self.saved_key {
            key::SavedKey::Usable(key) => return Some(key.clone()),
            key::SavedKey::Unusable => return None,
            key::SavedKey::None => {}
        }
        std::env::var(&self.key_env)
            .ok()
            .filter(|s| !s.trim().is_empty() && s.len() <= 1 << 20)
    }
    pub fn fingerprint(&self) -> String {
        let mistral_fields = self
            .mistral_template
            .as_deref()
            .filter(|_| self.provider == Provider::Mistral)
            .map(|fields| mistral_template::extraction_fields(Some(fields)));
        if self.provider == Provider::Mistral
            && mistral_fields
                .as_ref()
                .is_none_or(|fields| *fields == mistral_template::extraction_fields(None))
        {
            // Existing default analyses and saved payment sources remain accessible.
            return format!("{VERSION}:{MODEL}:{}:{}", self.region, self.key_env);
        }
        use sha2::{Digest, Sha256};
        let identity = match self.provider {
            Provider::Docling => serde_json::json!([
                self.docling_endpoint.trim_end_matches('/'),
                self.docling_version,
                self.docling_preset,
                self.key_env
            ]),
            Provider::Azure => serde_json::json!([
                self.azure_endpoint.trim_end_matches('/').to_lowercase(),
                self.key_env,
                if self.azure_tier.is_empty() {
                    "f0"
                } else {
                    &self.azure_tier
                }
            ]),
            Provider::Google => serde_json::json!([
                self.region,
                self.key_env,
                self.google_project,
                self.google_processor,
                self.google_version
            ]),
            Provider::Mistral => {
                serde_json::json!([self.region, self.key_env, "detailed-v1", mistral_fields])
            }
        };
        let data = serde_json::to_vec(&identity).expect("serializable settings");
        format!(
            "{VERSION}:{}:{}",
            self.model(),
            crate::store::hex(&Sha256::digest(data))
        )
    }
}
fn valid_version(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && ![".", ".."].contains(&s)
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
}
fn valid_identifier(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Evidence {
    pub page: u32,
    pub quote: String,
    /// Normalized top-left x/y and bottom-right x/y; absent means whole-page evidence.
    pub region: Option<[f64; 4]>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    pub state: String,
    pub raw: String,
    pub value: Option<String>,
    pub evidence: Evidence,
}
impl Candidate {
    pub fn printed(state: &str, raw: &str, quote: &str, page: u32) -> Self {
        Self {
            state: state.into(),
            raw: raw.into(),
            value: None,
            evidence: Evidence {
                page,
                quote: quote.into(),
                region: None,
            },
        }
    }
    pub fn decoded(field: &str, raw: &str, page: u32) -> Self {
        Self {
            state: "value".into(),
            raw: raw.into(),
            value: normalize(field, raw),
            evidence: Evidence {
                page,
                quote: "Decoded EPC QR".into(),
                region: None,
            },
        }
    }
    pub fn normalized(&self, field: &str) -> Option<String> {
        (self.state == "value")
            .then(|| normalize(field, &self.raw))
            .flatten()
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Instruction {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub printed_ocr: bool,
    pub id: String,
    pub evidence: Evidence,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub invoice_text: bool,
    pub printed: BTreeMap<String, Candidate>,
    pub qr: BTreeMap<String, Candidate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qr_code: Option<qr::Observation>,
    pub warnings: Vec<String>,
}
impl Instruction {
    pub fn new(page: u32, label: String) -> Self {
        Self {
            id: format!("page-{page}"),
            printed_ocr: false,
            evidence: Evidence {
                page,
                quote: label,
                region: None,
            },
            invoice_text: false,
            printed: BTreeMap::new(),
            qr: BTreeMap::new(),
            qr_code: None,
            warnings: vec![],
        }
    }
    pub fn bind_identity(&mut self) {
        use sha2::{Digest, Sha256};
        // Source annotation does not change the identity of the underlying evidence.
        let printed_ocr = std::mem::take(&mut self.printed_ocr);
        self.id.clear();
        self.id = crate::store::hex(&Sha256::digest(
            serde_json::to_vec(self).expect("serializable evidence"),
        ));
        self.printed_ocr = printed_ocr;
    }
    pub fn comparison(&self, field: &str) -> &'static str {
        let printed = self.printed.get(field).and_then(|c| c.normalized(field));
        let qr = self.qr.get(field).and_then(|c| c.normalized(field));
        match (printed, qr) {
            (Some(a), Some(b)) if a == b => "agreement",
            (Some(_), Some(_)) => "conflict",
            (Some(_), None) => "printed_only",
            (None, Some(_)) => "qr_only",
            _ => "unavailable",
        }
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Analysis {
    pub classification: String,
    pub pages: u32,
    pub partial: bool,
    pub model: String,
    pub instructions: Vec<Instruction>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub qr_locations: Vec<qr::Location>,
    #[serde(default)]
    pub invoice: invoice::Suggestions,
    #[serde(
        default,
        skip_serializing_if = "invoice::DetailedSuggestions::is_empty"
    )]
    pub detailed_invoice: invoice::DetailedSuggestions,
    pub warnings: Vec<String>,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Review {
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub manual_fields: BTreeSet<String>,
    pub revision: u64,
    /// Missing key: untouched. Null: explicitly cleared by the user.
    pub fields: BTreeMap<String, Option<String>>,
    pub source: Option<Instruction>,
    pub sources: BTreeMap<String, Instruction>,
    pub source_kinds: BTreeMap<String, String>,
    pub fingerprint: String,
}
impl Review {
    pub fn apply(&mut self, revision: u64, patch: &Value) -> anyhow::Result<()> {
        anyhow::ensure!(
            revision == self.revision,
            "Review changed; reload before saving"
        );
        let fields = patch
            .get("fields")
            .and_then(Value::as_object)
            .ok_or_else(|| anyhow::anyhow!("Send payment fields"))?;
        let mut next = self.clone();
        for (field, value) in fields {
            anyhow::ensure!(FIELDS.contains(&field.as_str()), "Unknown payment field");
            anyhow::ensure!(
                value.is_null() || value.is_string(),
                "Payment fields must be text or null"
            );
            let raw = value.as_str().unwrap_or("").trim();
            anyhow::ensure!(raw.len() <= 512, "Payment field too long");
            if !raw.is_empty() {
                anyhow::ensure!(normalize(field, raw).is_some(), "Invalid {field}");
            }
            next.manual_fields.insert(field.clone());
            next.sources.remove(field);
            next.source_kinds.remove(field);
            next.fields.insert(
                field.clone(),
                if raw.is_empty() {
                    None
                } else {
                    Some(raw.into())
                },
            );
        }
        next.revision += 1;
        *self = next;
        Ok(())
    }
}

pub fn normalize(field: &str, raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    match field {
        "amount" => {
            let compact: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
            let comma = compact.rfind(',');
            let mut s = compact.clone();
            if let Some(pos) = comma {
                if compact.len() - pos != 3 || compact[..pos].contains(',') {
                    return None;
                }
                let integer = &compact[..pos];
                if integer.contains('.') {
                    let mut groups = integer.split('.');
                    let leading = groups.next().unwrap_or_default();
                    if !(1..=3).contains(&leading.len())
                        || !leading.bytes().all(|b| b.is_ascii_digit())
                        || !groups.all(|group| {
                            group.len() == 3 && group.bytes().all(|b| b.is_ascii_digit())
                        })
                    {
                        return None;
                    }
                }
                s = format!("{}.{}", integer.replace('.', ""), &compact[pos + 1..]);
            }
            let parts: Vec<_> = s.split('.').collect();
            if parts.len() > 2
                || parts[0].is_empty()
                || !parts[0].bytes().all(|b| b.is_ascii_digit())
                || parts[0].len() > 12
            {
                return None;
            }
            let frac = parts.get(1).copied().unwrap_or("00");
            if frac.is_empty() || frac.len() > 2 || !frac.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let integer = parts[0].trim_start_matches('0');
            Some(format!(
                "{}.{:0<2}",
                if integer.is_empty() { "0" } else { integer },
                frac
            ))
        }
        "iban" => {
            let s: String = raw
                .chars()
                .filter(|c| !c.is_whitespace())
                .flat_map(char::to_uppercase)
                .collect();
            s.parse::<iban::Iban>().ok().map(|_| s)
        }
        "bic" => {
            let bic = raw.trim().to_ascii_uppercase();
            let bytes = bic.as_bytes();
            (matches!(bytes.len(), 8 | 11)
                && bytes[..6].iter().all(u8::is_ascii_uppercase)
                && bytes[6..].iter().all(u8::is_ascii_alphanumeric))
            .then_some(bic)
        }
        "currency" if raw == "€" => Some("EUR".into()),
        "currency" => {
            (raw.len() == 3 && raw.bytes().all(|b| b.is_ascii_uppercase())).then(|| raw.into())
        }
        "payee" | "reference" | "remittance" => {
            Some(raw.split_whitespace().collect::<Vec<_>>().join(" "))
        }
        _ => None,
    }
}
#[cfg(test)]
mod tests;

#[cfg(test)]
mod provider_tests;

#[cfg(test)]
mod benchmark;
