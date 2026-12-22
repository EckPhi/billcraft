use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

pub const CONTRACT_VERSION: u64 = 1;

#[derive(Clone, Copy, Serialize)]
pub struct IdentifierCapability {
    pub namespace: &'static str,
    pub requires_holder: bool,
}

#[derive(Clone, Copy, Serialize)]
pub struct Capabilities {
    pub jurisdiction: &'static str,
    pub identifiers: &'static [IdentifierCapability],
    pub name_and_locality: bool,
    pub policy: Policy,
}

#[derive(Clone, Copy, Serialize)]
pub struct Policy {
    pub timeout_ms: u64,
    pub requests_per_minute: i64,
    pub retention: Retention,
    pub charge: Option<Charge>,
    pub requires_credential: bool,
}

#[derive(Clone, Copy, Serialize)]
pub struct Charge {
    pub currency: &'static str,
    pub maximum_minor: i64,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SellerEvidence {
    pub jurisdiction: String,
    pub identifier: Option<Identifier>,
    pub legal_name: String,
    pub trading_name: String,
    pub locality: String,
    pub registered_office: String,
    pub branch: String,
    pub trade_location: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Identifier {
    pub namespace: String,
    pub value: String,
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SupplierQuery<'a> {
    Identifier {
        jurisdiction: &'a str,
        namespace: &'a str,
        value: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        holder: Option<&'a str>,
    },
    NameLocation {
        jurisdiction: &'a str,
        name: &'a str,
        locality: &'a str,
    },
}

pub fn select_query<'a>(
    seller: &'a SellerEvidence,
    capabilities: &Capabilities,
) -> Result<SupplierQuery<'a>, &'static str> {
    if !seller
        .jurisdiction
        .trim()
        .eq_ignore_ascii_case(capabilities.jurisdiction)
    {
        return Err("unsupported_jurisdiction");
    }
    if let Some(id) = &seller.identifier {
        if let Some(supported) = capabilities
            .identifiers
            .iter()
            .find(|i| i.namespace == id.namespace)
        {
            if !valid_query_text(&id.value)
                || (supported.requires_holder && !valid_query_text(&seller.legal_name))
            {
                return Err("identifier_or_holder_required");
            }
            return Ok(SupplierQuery::Identifier {
                jurisdiction: capabilities.jurisdiction,
                namespace: supported.namespace,
                value: id.value.trim(),
                holder: supported.requires_holder.then(|| seller.legal_name.trim()),
            });
        }
    }
    select_name_query(seller, capabilities)
}

fn valid_query_text(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 300 && !value.chars().any(char::is_control)
}

pub fn select_name_query<'a>(
    seller: &'a SellerEvidence,
    capabilities: &Capabilities,
) -> Result<SupplierQuery<'a>, &'static str> {
    if !seller
        .jurisdiction
        .trim()
        .eq_ignore_ascii_case(capabilities.jurisdiction)
    {
        return Err("unsupported_jurisdiction");
    }
    if capabilities.name_and_locality
        && valid_query_text(&seller.legal_name)
        && valid_query_text(&seller.locality)
    {
        return Ok(SupplierQuery::NameLocation {
            jurisdiction: capabilities.jurisdiction,
            name: seller.legal_name.trim(),
            locality: seller.locality.trim(),
        });
    }
    Err("supported_identifier_or_targeted_name_required")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LookupStatus {
    Candidates,
    Checked,
    Ambiguous,
    NoResult,
    Unavailable,
    ServiceError,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordKind {
    LegalEntity,
    TradeRegistration,
    VatRegistration,
}

#[derive(Clone, Debug, Serialize)]
pub struct Record {
    pub source: &'static str,
    pub jurisdiction: &'static str,
    pub namespace: &'static str,
    pub id: String,
    pub kind: RecordKind,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Field {
    Identifier,
    LegalName,
    TradingName,
    RegisteredOffice,
    Branch,
    TradeLocation,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Returned,
    Echoed,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Retention {
    Transient,
}

#[derive(Debug, Serialize)]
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

#[derive(Debug, Serialize)]
pub struct Candidate {
    pub record: Record,
    pub observations: Vec<Observation>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VatValidity {
    Valid,
    Invalid,
}

#[derive(Debug, Serialize)]
pub struct VatCheck<T = Observation> {
    pub validity: VatValidity,
    pub registration: Record,
    pub checked_at: DateTime<Utc>,
    pub request_reference: Option<String>,
    pub respondent_observations: Vec<T>,
    pub retention: Retention,
}

#[derive(Debug, Serialize)]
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Settlement {
    Uncharged,
    Charged(i64),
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
    async fn lookup(
        &self,
        query: &SupplierQuery<'_>,
        context: &LookupContext<'_>,
    ) -> ProviderResult;
    /// Return Unknown until the operation is definitively settled by the provider.
    async fn reconcile(&self, operation_key: &str, credential: Option<&str>) -> Settlement;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Assessment {
    Matching,
    Conflicting,
    Inconclusive,
}
