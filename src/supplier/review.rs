use super::{
    contract::{Field, Observation, Origin, Record, RecordKind, Retention, VatValidity},
    contract_v2::*,
    query::SellerEvidence,
};
use chrono::{DateTime, NaiveDate, Utc};
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Assessment {
    Matching,
    /// The values differ, but correct sellers can also be registered under another name.
    Review,
    Conflicting,
    Inconclusive,
}

#[derive(Serialize)]
pub struct Review {
    pub status: LookupStatus,
    pub candidates: Vec<ReviewedCandidate>,
    pub vat: Option<ReviewedVat>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub submitted_vat_number: Option<SubmittedVatNumber>,
    /// The result comes from an earlier lookup. `vat.checked_at` has its time.
    pub reused: bool,
    pub retry_after_seconds: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name_fallback: Option<String>,
}

#[derive(Serialize)]
pub struct SubmittedVatNumber {
    pub printed: String,
    pub submitted: String,
}

#[derive(Serialize)]
pub struct ReviewedCandidate {
    pub record: Record,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registered_holder: Option<Record>,
    pub fields: Vec<ReviewedObservation>,
}

#[derive(Serialize)]
pub struct ReviewedVat {
    pub validity: VatValidity,
    pub registration: Record,
    pub checked_at: DateTime<Utc>,
    /// The comparisons describe the lookup date, whatever the invoice date is.
    pub as_of_lookup_date: bool,
    pub request_reference: Option<String>,
    pub matches: Vec<ReviewedMatch>,
    pub respondent_observations: Vec<ReviewedObservation>,
    pub retention: Retention,
}

#[derive(Serialize)]
pub struct ReviewedMatch {
    pub field: MatchField,
    /// The value BillCraft sent, not one the source returned.
    pub submitted: String,
    pub result: MatchResult,
    pub assessment: Assessment,
}

#[derive(Serialize)]
pub struct ReviewedObservation {
    #[serde(flatten)]
    pub observation: Observation,
    pub assessment: Assessment,
}

/// `vat_as_of_lookup` compares VAT evidence as of the lookup date. Without it, evidence that does
/// not cover the invoice date is inconclusive.
pub fn assess(
    seller: &SellerEvidence,
    invoice_date: Option<NaiveDate>,
    query: &SupplierQuery,
    vat_as_of_lookup: bool,
    result: ProviderResult,
) -> Review {
    let reviewed = |observation: Observation, any_date: bool| ReviewedObservation {
        assessment: compare(seller, invoice_date, any_date, &observation),
        observation,
    };
    Review {
        status: result.status,
        candidates: result
            .candidates
            .into_iter()
            .map(|candidate| ReviewedCandidate {
                record: candidate.record,
                registered_holder: candidate.registered_holder,
                fields: candidate
                    .observations
                    .into_iter()
                    .map(|observation| reviewed(observation, false))
                    .collect(),
            })
            .collect(),
        vat: result.vat.map(|vat| ReviewedVat {
            matches: query
                .match_fields()
                .iter()
                .map(|input| assess_match(input, &vat))
                .collect(),
            respondent_observations: vat
                .respondent_observations
                .into_iter()
                .map(|observation| {
                    let mut reviewed = reviewed(observation, vat_as_of_lookup);
                    // The source may repeat submitted details, so only its match result counts.
                    if was_submitted(reviewed.observation.field, query) {
                        reviewed.assessment = Assessment::Inconclusive;
                    }
                    reviewed
                })
                .collect(),
            validity: vat.validity,
            registration: vat.registration,
            checked_at: vat.checked_at,
            as_of_lookup_date: vat_as_of_lookup,
            request_reference: vat.request_reference,
            retention: vat.retention,
        }),
        submitted_vat_number: None,
        reused: false,
        retry_after_seconds: result.retry_after_seconds,
        name_fallback: None,
    }
}

fn assess_match(input: &MatchInput, vat: &VatCheck) -> ReviewedMatch {
    let result = vat
        .matches
        .iter()
        .find(|item| item.field == input.field)
        .map_or(MatchResult::NotProcessed, |item| item.result);
    ReviewedMatch {
        field: input.field,
        submitted: input.value.clone(),
        result,
        assessment: match (vat.validity, result) {
            (VatValidity::Valid, MatchResult::Valid) => Assessment::Matching,
            (VatValidity::Valid, MatchResult::Invalid) => Assessment::Conflicting,
            _ => Assessment::Inconclusive,
        },
    }
}

fn was_submitted(field: Field, query: &SupplierQuery) -> bool {
    query.match_fields().iter().any(|input| match input.field {
        MatchField::LegalName => matches!(field, Field::LegalName),
        MatchField::Street | MatchField::PostalCode | MatchField::City => {
            matches!(field, Field::RegisteredOffice)
        }
        MatchField::CompanyType => false,
    })
}

fn compare(
    seller: &SellerEvidence,
    invoice_date: Option<NaiveDate>,
    any_date: bool,
    obs: &Observation,
) -> Assessment {
    use Assessment::*;
    let undated = obs.effective_from.is_none() && obs.effective_to.is_none();
    if !matches!(obs.origin, Origin::Returned)
        || !seller
            .jurisdiction
            .trim()
            .eq_ignore_ascii_case(&obs.provenance.jurisdiction)
        || !((any_date && undated)
            || invoice_date.is_some_and(|date| {
                let retrieved = obs.retrieved_at.date_naive();
                date >= obs.effective_from.unwrap_or(retrieved)
                    && date <= obs.effective_to.unwrap_or(retrieved)
            }))
    {
        return Inconclusive;
    }
    let value = match obs.field {
        Field::Identifier => {
            return match &seller.identifier {
                Some(id)
                    if id.namespace == obs.provenance.namespace
                        && !id.value.trim().is_empty()
                        && !obs.value.trim().is_empty()
                        && obs.provenance.kind != RecordKind::VatRegistration =>
                {
                    if obs.value == id.value.trim() {
                        Matching
                    } else {
                        Conflicting
                    }
                }
                _ => Inconclusive,
            }
        }
        Field::LegalName => &seller.legal_name,
        Field::TradingName => &seller.trading_name,
        Field::RegisteredOffice => &seller.registered_office,
        Field::Branch => &seller.branch,
        Field::TradeLocation => &seller.trade_location,
    };
    // Sources return placeholders such as "---" for details they withhold.
    let blank = |value: &str| !value.chars().any(char::is_alphanumeric);
    if blank(value) || blank(&obs.value) {
        return Inconclusive;
    }
    if normalize(value) == normalize(&obs.value) {
        return Matching;
    }
    match obs.field {
        Field::LegalName | Field::TradingName => Review,
        _ => Inconclusive,
    }
}

fn normalize(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}
