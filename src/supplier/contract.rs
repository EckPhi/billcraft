//! Version 1 of the supplier contract. Published packages depend on this format, so extend
//! `contract_v2` instead.
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

pub const CONTRACT_VERSION: u64 = 1;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct IdentifierCapability {
    pub namespace: String,
    pub requires_holder: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Capabilities {
    pub jurisdiction: String,
    pub identifiers: Vec<IdentifierCapability>,
    pub name_and_locality: bool,
    pub policy: Policy,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub timeout_ms: u64,
    pub requests_per_minute: i64,
    pub retention: Retention,
    pub charge: Option<Charge>,
    pub requires_credential: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Charge {
    pub currency: String,
    pub maximum_minor: i64,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SupplierQuery {
    Identifier {
        jurisdiction: String,
        namespace: String,
        value: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        holder: Option<String>,
    },
    NameLocation {
        jurisdiction: String,
        name: String,
        locality: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LookupStatus {
    Candidates,
    Checked,
    Ambiguous,
    NoResult,
    Inactive,
    Unavailable,
    ServiceError,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordKind {
    LegalEntity,
    TradeRegistration,
    VatRegistration,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub source: String,
    pub jurisdiction: String,
    pub namespace: String,
    pub id: String,
    pub kind: RecordKind,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Field {
    Identifier,
    LegalName,
    TradingName,
    RegisteredOffice,
    Branch,
    TradeLocation,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Returned,
    Echoed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Retention {
    Transient,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    pub field: Field,
    pub value: String,
    pub origin: Origin,
    pub provenance: Record,
    pub retrieved_at: DateTime<Utc>,
    pub effective_from: Option<NaiveDate>,
    pub effective_to: Option<NaiveDate>,
    pub retention: Retention,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Candidate {
    pub record: Record,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registered_holder: Option<Record>,
    pub observations: Vec<Observation>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VatValidity {
    Valid,
    Invalid,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VatCheck<T = Observation> {
    pub validity: VatValidity,
    pub registration: Record,
    pub checked_at: DateTime<Utc>,
    pub request_reference: Option<String>,
    pub respondent_observations: Vec<T>,
    pub retention: Retention,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderResult {
    pub status: LookupStatus,
    pub candidates: Vec<Candidate>,
    pub vat: Option<VatCheck>,
    pub retry_after_seconds: Option<u64>,
    #[serde(skip)]
    pub settlement: Settlement,
}

impl ProviderResult {
    pub fn empty(status: LookupStatus, settlement: Settlement) -> Self {
        Self {
            status,
            candidates: Vec::new(),
            vat: None,
            retry_after_seconds: None,
            settlement,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Settlement {
    Uncharged,
    Charged(i64),
    #[default]
    Unknown,
}

/// Host-issued credential, isolated from package JSON and public API responses.
pub struct LookupContext<'a> {
    pub operation_key: &'a str,
    pub retrieved_at: DateTime<Utc>,
    pub credential: Option<&'a str>,
}

pub trait SupplierProviderV1 {
    fn capabilities(&self) -> Capabilities;
    async fn lookup(&self, query: &SupplierQuery, context: &LookupContext<'_>) -> ProviderResult;
    /// Return Unknown until the operation is definitively settled by the provider.
    async fn reconcile(&self, operation_key: &str, credential: Option<&str>) -> Settlement;
}
