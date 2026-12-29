//! A fictional VAT service in several countries, using version 2 of the contract.
use super::contract::*;
use super::contract_v2::{
    Capabilities, FieldMatch, IdentifierCapability, IdentifierFormat, LookupStatus,
    MatchCapability, MatchField, MatchResult, Policy, ProviderResult, RepeatLimit, RetryScope,
    SupplierQuery, VatCheck,
};
use chrono::{DateTime, Utc};

const NAMESPACE: &str = "synthetic-vat";

pub fn capabilities() -> Capabilities {
    // Like VIES, only Spain compares submitted details.
    let matched = |field| MatchCapability {
        field,
        jurisdictions: vec!["ES".into()],
    };
    Capabilities {
        jurisdictions: ["AT", "DE", "DK", "ES", "FR", "GR"].map(Into::into).into(),
        identifiers: vec![IdentifierCapability {
            namespace: NAMESPACE.into(),
            requires_holder: false,
            format: IdentifierFormat::Vat,
        }],
        name_and_locality: false,
        company_search: None,
        match_fields: vec![
            matched(MatchField::LegalName),
            matched(MatchField::Street),
            matched(MatchField::PostalCode),
            matched(MatchField::City),
            matched(MatchField::CompanyType),
        ],
        requester_vat: true,
        policy: Policy {
            timeout_ms: 15_000,
            requests_per_minute: 10,
            server_requests_per_minute: Some(12),
            repeat_limit: Some(RepeatLimit {
                lookups: 3,
                seconds: 86_400,
            }),
            reuse_seconds: Some(86_400),
            retention: Retention::Transient,
            charge: None,
            requires_credential: false,
        },
    }
}

pub fn lookup(query: &SupplierQuery, retrieved_at: DateTime<Utc>) -> ProviderResult {
    let SupplierQuery::Identifier {
        jurisdiction,
        value,
        match_fields,
        requester_vat,
        ..
    } = query
    else {
        return ProviderResult::empty(LookupStatus::ServiceError);
    };
    let digits = value[2..].bytes().filter(u8::is_ascii_digit).count();
    match (jurisdiction.as_str(), value.as_str()) {
        ("DK", _) => return unavailable(30, RetryScope::Jurisdiction),
        ("DE", "DEOUTAGE") => return unavailable(60, RetryScope::Service),
        ("DE", "DEERROR") => return ProviderResult::empty(LookupStatus::ServiceError),
        _ if digits < 8 => return ProviderResult::empty(LookupStatus::NotChecked),
        _ => {}
    }
    let registration = Record {
        source: "Synthetic VAT service".into(),
        jurisdiction: jurisdiction.clone(),
        namespace: NAMESPACE.into(),
        id: value.clone(),
        kind: RecordKind::VatRegistration,
    };
    let observation = |field, value: &str, origin| Observation {
        field,
        value: value.into(),
        origin,
        provenance: registration.clone(),
        retrieved_at,
        effective_from: None,
        effective_to: None,
        retention: Retention::Transient,
    };
    let valid = matches!(
        value.as_str(),
        "ATU00000017" | "DE000000017" | "ESB00000000" | "FR00000000017" | "EL000000017"
    );
    let respondent = match value.as_str() {
        "ATU00000017" => Some("Example Register GmbH"),
        "FR00000000017" => Some("EXAMPLE REGISTRE SAS"),
        "EL000000017" => Some("---"),
        _ => None,
    };
    let mut respondent_observations: Vec<_> = respondent
        .map(|name| observation(Field::LegalName, name, Origin::Returned))
        .into_iter()
        .collect();
    let mut matches = Vec::new();
    for input in match_fields {
        let expected = match input.field {
            MatchField::LegalName => "Example Comercio S.L.",
            MatchField::Street => "Calle Ejemplo 1",
            MatchField::PostalCode => "28001",
            MatchField::City => "Madrid",
            MatchField::CompanyType => "ES-3",
        };
        matches.push(FieldMatch {
            field: input.field,
            result: if !valid {
                MatchResult::NotProcessed
            } else if input.value.eq_ignore_ascii_case(expected) {
                MatchResult::Valid
            } else {
                MatchResult::Invalid
            },
        });
        if input.field == MatchField::LegalName {
            respondent_observations.push(observation(
                Field::LegalName,
                &input.value,
                Origin::Echoed,
            ));
        }
    }
    let mut result = ProviderResult::empty(LookupStatus::Checked);
    result.vat = Some(VatCheck {
        validity: if valid {
            VatValidity::Valid
        } else {
            VatValidity::Invalid
        },
        registration,
        checked_at: retrieved_at,
        request_reference: requester_vat.as_ref().map(|own| format!("SYNTHETIC-{own}")),
        matches,
        respondent_observations,
        retention: Retention::Transient,
    });
    result
}

fn unavailable(seconds: u64, scope: RetryScope) -> ProviderResult {
    let mut result = ProviderResult::empty(LookupStatus::Unavailable);
    result.retry_after_seconds = Some(seconds);
    result.retry_scope = scope;
    result
}
