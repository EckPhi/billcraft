//! Evidence-backed payment suggestions. Machine analysis never edits invoice or review values.
pub mod boxes;
pub mod code;
pub mod google;
pub mod invoice;
pub mod key;
pub mod layout;
pub mod local;
pub(crate) mod mistral_template;
mod ocr;
pub mod plugin;
pub mod provider;
pub mod qr;
mod settings;
pub mod storage;
pub mod transport;
pub mod worker;

pub use settings::{default_variable, key_place, plugin_of_place, Settings, Setup};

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
mod docling_tests;

#[cfg(test)]
mod ocr_tests;

#[cfg(test)]
mod benchmark;
