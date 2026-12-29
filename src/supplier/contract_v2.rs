//! Version 2 of the supplier contract: several jurisdictions, VAT numbers, matching of submitted
//! details and limits for shared services. BillCraft converts version 1 packages to these types.
use super::contract::{
    self as v1, Candidate, Charge, Field, Observation, Record, Retention, VatValidity,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

pub const CONTRACT_VERSION: u64 = 2;

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IdentifierFormat {
    #[default]
    Text,
    /// A VAT number with its country prefix. BillCraft removes spaces, dots and hyphens.
    Vat,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct IdentifierCapability {
    pub namespace: String,
    pub requires_holder: bool,
    #[serde(default)]
    pub format: IdentifierFormat,
}

/// A seller detail that the source compares with its own record.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchField {
    LegalName,
    Street,
    PostalCode,
    City,
    /// An official code such as `ES-3`.
    CompanyType,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MatchCapability {
    pub field: MatchField,
    /// Where the source compares this field. BillCraft sends it nowhere else.
    pub jurisdictions: Vec<String>,
}

/// The provider finds companies by name, without an invoice. The locality can be empty.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CompanySearch {
    /// The returned fields that the terms of the source allow a user to save in a vendor.
    pub save: Vec<Field>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Capabilities {
    pub jurisdictions: Vec<String>,
    pub identifiers: Vec<IdentifierCapability>,
    pub name_and_locality: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub company_search: Option<CompanySearch>,
    #[serde(default)]
    pub match_fields: Vec<MatchCapability>,
    /// The provider can send the organization's own VAT number to get a request reference.
    #[serde(default)]
    pub requester_vat: bool,
    pub policy: Policy,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub timeout_ms: u64,
    /// For each organization.
    pub requests_per_minute: i64,
    /// For all organizations on this server together.
    #[serde(default)]
    pub server_requests_per_minute: Option<i64>,
    #[serde(default)]
    pub repeat_limit: Option<RepeatLimit>,
    /// How long BillCraft may keep a conclusive VAT result in memory for the same organization.
    #[serde(default)]
    pub reuse_seconds: Option<u64>,
    pub retention: Retention,
    pub charge: Option<Charge>,
    pub requires_credential: bool,
}

/// Conclusive lookups of one identifier that an organization can make in a period.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RepeatLimit {
    pub lookups: i64,
    pub seconds: i64,
}

impl From<v1::Policy> for Policy {
    fn from(policy: v1::Policy) -> Self {
        Self {
            timeout_ms: policy.timeout_ms,
            requests_per_minute: policy.requests_per_minute,
            server_requests_per_minute: None,
            repeat_limit: None,
            reuse_seconds: None,
            retention: policy.retention,
            charge: policy.charge,
            requires_credential: policy.requires_credential,
        }
    }
}

impl From<v1::Capabilities> for Capabilities {
    fn from(caps: v1::Capabilities) -> Self {
        Self {
            jurisdictions: vec![caps.jurisdiction],
            identifiers: caps
                .identifiers
                .into_iter()
                .map(|item| IdentifierCapability {
                    namespace: item.namespace,
                    requires_holder: item.requires_holder,
                    format: IdentifierFormat::Text,
                })
                .collect(),
            name_and_locality: caps.name_and_locality,
            company_search: None,
            match_fields: Vec::new(),
            requester_vat: false,
            policy: caps.policy.into(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MatchInput {
    pub field: MatchField,
    pub value: String,
}

/// Without the optional fields, this serializes exactly like a version 1 query.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SupplierQuery {
    Identifier {
        jurisdiction: String,
        namespace: String,
        value: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        holder: Option<String>,
        /// Details for the source to compare. Report each outcome in `VatCheck::matches`.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        match_fields: Vec<MatchInput>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        requester_vat: Option<String>,
    },
    NameLocation {
        jurisdiction: String,
        name: String,
        locality: String,
    },
}

impl SupplierQuery {
    pub fn jurisdiction(&self) -> &str {
        match self {
            Self::Identifier { jurisdiction, .. } | Self::NameLocation { jurisdiction, .. } => {
                jurisdiction
            }
        }
    }

    pub fn match_fields(&self) -> &[MatchInput] {
        match self {
            Self::Identifier { match_fields, .. } => match_fields,
            Self::NameLocation { .. } => &[],
        }
    }

    pub fn requester_vat(&self) -> Option<&str> {
        match self {
            Self::Identifier { requester_vat, .. } => requester_vat.as_deref(),
            Self::NameLocation { .. } => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LookupStatus {
    Candidates,
    Checked,
    Ambiguous,
    NoResult,
    Inactive,
    /// The source did not accept the input, so it says nothing about the seller.
    NotChecked,
    Unavailable,
    ServiceError,
}

impl LookupStatus {
    /// Whether the source answered the question.
    pub fn is_conclusive(self) -> bool {
        !matches!(
            self,
            Self::NotChecked | Self::Unavailable | Self::ServiceError
        )
    }
}

impl From<v1::LookupStatus> for LookupStatus {
    fn from(status: v1::LookupStatus) -> Self {
        match status {
            v1::LookupStatus::Candidates => Self::Candidates,
            v1::LookupStatus::Checked => Self::Checked,
            v1::LookupStatus::Ambiguous => Self::Ambiguous,
            v1::LookupStatus::NoResult => Self::NoResult,
            v1::LookupStatus::Inactive => Self::Inactive,
            v1::LookupStatus::Unavailable => Self::Unavailable,
            v1::LookupStatus::ServiceError => Self::ServiceError,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchResult {
    Valid,
    Invalid,
    NotProcessed,
}

/// What the source said about one submitted detail.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FieldMatch {
    pub field: MatchField,
    pub result: MatchResult,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VatCheck {
    pub validity: VatValidity,
    pub registration: Record,
    pub checked_at: DateTime<Utc>,
    pub request_reference: Option<String>,
    #[serde(default)]
    pub matches: Vec<FieldMatch>,
    pub respondent_observations: Vec<Observation>,
    pub retention: Retention,
}

/// What `retry_after_seconds` applies to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RetryScope {
    #[default]
    Jurisdiction,
    Service,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderResult {
    pub status: LookupStatus,
    pub candidates: Vec<Candidate>,
    pub vat: Option<VatCheck>,
    pub retry_after_seconds: Option<u64>,
    #[serde(default)]
    pub retry_scope: RetryScope,
    /// The source found more companies than it returned.
    #[serde(default)]
    pub more: bool,
}

impl ProviderResult {
    pub fn empty(status: LookupStatus) -> Self {
        Self {
            status,
            candidates: Vec::new(),
            vat: None,
            retry_after_seconds: None,
            retry_scope: RetryScope::default(),
            more: false,
        }
    }
}

impl From<v1::ProviderResult> for ProviderResult {
    fn from(result: v1::ProviderResult) -> Self {
        Self {
            status: result.status.into(),
            candidates: result.candidates,
            vat: result.vat.map(|vat| VatCheck {
                validity: vat.validity,
                registration: vat.registration,
                checked_at: vat.checked_at,
                request_reference: vat.request_reference,
                matches: Vec::new(),
                respondent_observations: vat.respondent_observations,
                retention: vat.retention,
            }),
            retry_after_seconds: result.retry_after_seconds,
            retry_scope: RetryScope::default(),
            more: false,
        }
    }
}
