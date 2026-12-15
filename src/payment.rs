//! Evidence-backed payment suggestions. Machine analysis never edits invoice or review values.
pub mod provider;
pub mod qr;
pub mod storage;
pub mod worker;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub const FIELDS: &[&str] = &[
    "payee",
    "iban",
    "amount",
    "currency",
    "reference",
    "remittance",
];
pub const MODEL: &str = "mistral-ocr-4-1";
pub const VERSION: &str = "payment-v1";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub enabled: bool,
    /// Only official endpoints; never a user-controlled request URL.
    pub region: String,
    /// Reference only. Key values never enter app state or backups.
    pub key_env: String,
}
impl Settings {
    pub fn endpoint(&self) -> &'static str {
        if self.region == "eu" {
            "https://api.eu.mistral.ai/v1/ocr"
        } else {
            "https://api.mistral.ai/v1/ocr"
        }
    }
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            (["eu", "global"].contains(&self.region.as_str())
                || !self.enabled && self.region.is_empty()),
            "Choose EU or global processing"
        );
        anyhow::ensure!(
            (!self.enabled && self.key_env.is_empty())
                || self.key_env.starts_with("BC_MISTRAL_")
                    && self.key_env.len() <= 120
                    && self
                        .key_env
                        .bytes()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_'),
            "Key reference must be an environment variable beginning BC_MISTRAL_"
        );
        Ok(())
    }
    pub fn key(&self) -> Option<String> {
        self.validate().ok()?;
        std::env::var(&self.key_env)
            .ok()
            .filter(|s| !s.trim().is_empty())
    }
    pub fn fingerprint(&self) -> String {
        format!("{VERSION}:{MODEL}:{}:{}", self.region, self.key_env)
    }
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
    pub id: String,
    pub evidence: Evidence,
    pub printed: BTreeMap<String, Candidate>,
    pub qr: BTreeMap<String, Candidate>,
    pub warnings: Vec<String>,
}
impl Instruction {
    pub fn new(page: u32, label: String) -> Self {
        Self {
            id: format!("page-{page}"),
            evidence: Evidence {
                page,
                quote: label,
                region: None,
            },
            printed: BTreeMap::new(),
            qr: BTreeMap::new(),
            warnings: vec![],
        }
    }
    pub fn bind_identity(&mut self) {
        use sha2::{Digest, Sha256};
        self.id.clear();
        self.id = crate::store::hex(&Sha256::digest(
            serde_json::to_vec(self).expect("serializable evidence"),
        ));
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
    pub warnings: Vec<String>,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Review {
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
                if integer.contains('.')
                    && !integer
                        .split('.')
                        .skip(1)
                        .all(|p| p.len() == 3 && p.bytes().all(|b| b.is_ascii_digit()))
                {
                    return None;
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
            if !(15..=34).contains(&s.len())
                || !s.is_ascii()
                || !s.bytes().all(|b| b.is_ascii_alphanumeric())
                || !s.as_bytes()[..2].iter().all(u8::is_ascii_uppercase)
                || !s.as_bytes()[2..4].iter().all(u8::is_ascii_digit)
            {
                return None;
            }
            let mut remainder = 0u32;
            for b in s.bytes().skip(4).chain(s.bytes().take(4)) {
                if b.is_ascii_digit() {
                    remainder = (remainder * 10 + u32::from(b - b'0')) % 97;
                } else {
                    remainder = (remainder * 100 + u32::from(b - b'A' + 10)) % 97;
                }
            }
            (remainder == 1).then_some(s)
        }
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
