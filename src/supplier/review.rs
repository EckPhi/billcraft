use super::contract::*;
use chrono::NaiveDate;
use serde::Serialize;

#[derive(Serialize)]
pub struct Review {
    pub status: LookupStatus,
    pub candidates: Vec<ReviewedCandidate>,
    pub vat: Option<VatCheck<ReviewedObservation>>,
    pub retry_after_seconds: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name_fallback: Option<String>,
}

#[derive(Serialize)]
pub struct ReviewedCandidate {
    pub record: Record,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registered_holder: Option<Record>,
    pub fields: Vec<ReviewedObservation>,
}

#[derive(Serialize)]
pub struct ReviewedObservation {
    #[serde(flatten)]
    pub observation: Observation,
    pub assessment: Assessment,
}

pub fn assess(
    seller: &SellerEvidence,
    invoice_date: Option<NaiveDate>,
    result: ProviderResult,
) -> Review {
    let assess_observation = |observation| ReviewedObservation {
        assessment: compare(seller, invoice_date, &observation),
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
                    .map(assess_observation)
                    .collect(),
            })
            .collect(),
        vat: result.vat.map(|vat| VatCheck {
            validity: vat.validity,
            registration: vat.registration,
            checked_at: vat.checked_at,
            request_reference: vat.request_reference,
            retention: vat.retention,
            respondent_observations: vat
                .respondent_observations
                .into_iter()
                .map(assess_observation)
                .collect(),
        }),
        retry_after_seconds: result.retry_after_seconds,
        name_fallback: None,
    }
}

fn compare(
    seller: &SellerEvidence,
    invoice_date: Option<NaiveDate>,
    obs: &Observation,
) -> Assessment {
    use Assessment::*;
    if !matches!(obs.origin, Origin::Returned)
        || !seller
            .jurisdiction
            .trim()
            .eq_ignore_ascii_case(&obs.provenance.jurisdiction)
        || !invoice_date.is_some_and(|date| {
            let retrieved = obs.retrieved_at.date_naive();
            date >= obs.effective_from.unwrap_or(retrieved)
                && date <= obs.effective_to.unwrap_or(retrieved)
        })
    {
        return Inconclusive;
    }
    let equal = |value: &str| normalize(value) == normalize(&obs.value);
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
    if value.trim().is_empty() || obs.value.trim().is_empty() {
        return Inconclusive;
    }
    if equal(value) {
        return Matching;
    }
    match obs.field {
        Field::LegalName | Field::TradingName => Conflicting,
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
