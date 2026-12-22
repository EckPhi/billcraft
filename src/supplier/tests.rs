use super::*;
use chrono::TimeZone;
use serde_json::json;

#[test]
fn supplier_identifier_precedes_name_and_projects_only_required_fields() {
    let seller = serde_json::from_value(json!({
        "jurisdiction": "AT",
        "identifier": {"namespace": "synthetic-trade", "value": " 0012 "},
        "legal_name": "Example Trade GmbH", "locality": "Linz", "trading_name": "Example"
    }))
    .unwrap();
    let adapter = synthetic::Adapter::Trade;
    let query = contract::select_query(&seller, &adapter.capabilities()).unwrap();
    assert_eq!(
        serde_json::to_value(query).unwrap(),
        json!({
            "kind": "identifier", "jurisdiction": "AT", "namespace": "synthetic-trade",
            "value": "0012", "holder": "Example Trade GmbH"
        })
    );
}

#[tokio::test]
async fn supplier_synthetic_preserves_ambiguity_and_vat_independence() {
    use contract::*;
    let seller = serde_json::from_value(json!({
        "jurisdiction": "AT", "legal_name": "Example Register GmbH", "locality": "Linz",
        "registered_office": "Example Street 1"
    }))
    .unwrap();
    let adapter = synthetic::Adapter::Company;
    let query = select_query(&seller, &adapter.capabilities()).unwrap();
    let now = chrono::Utc
        .with_ymd_and_hms(2026, 12, 22, 10, 0, 0)
        .unwrap();
    let context = LookupContext {
        operation_key: "test",
        retrieved_at: now,
        credential: Some("synthetic-company"),
    };
    let response = adapter.response(&query, &context, Settlement::Charged(2));
    assert_eq!(response.status, LookupStatus::Ambiguous);
    assert_eq!(response.candidates.len(), 2);
    assert_ne!(
        response.candidates[0].record.id,
        response.candidates[1].record.id
    );
    assert!(response.vat.is_none());
    let assessment = review::assess(&seller, Some(now.date_naive()), response);
    assert_eq!(
        assessment.candidates[0].fields[0].assessment,
        Assessment::Matching
    );
    assert_eq!(
        assessment.candidates[1].fields[0].assessment,
        Assessment::Conflicting
    );
    assert_eq!(
        assessment.candidates[0].fields[1].assessment,
        Assessment::Inconclusive
    );
}

#[tokio::test]
async fn supplier_valid_vat_and_echoed_values_do_not_verify_identity() {
    use contract::*;
    let seller = serde_json::from_value(json!({
        "jurisdiction": "AT", "legal_name": "A different seller",
        "identifier": {"namespace": "synthetic-vat", "value": "ATU00000017"}
    }))
    .unwrap();
    let adapter = synthetic::Adapter::Company;
    let query = select_query(&seller, &adapter.capabilities()).unwrap();
    let context = LookupContext {
        operation_key: "test",
        retrieved_at: chrono::Utc
            .with_ymd_and_hms(2026, 12, 22, 10, 0, 0)
            .unwrap(),
        credential: Some("synthetic-company"),
    };
    let result = adapter.response(&query, &context, Settlement::Charged(2));
    assert_eq!(result.status, LookupStatus::Checked);
    let assessment = review::assess(&seller, Some(context.retrieved_at.date_naive()), result);
    assert!(assessment.candidates.is_empty());
    let vat = assessment.vat.unwrap();
    assert_eq!(vat.validity, VatValidity::Valid);
    assert_eq!(
        vat.respondent_observations[0].assessment,
        Assessment::Inconclusive
    );
}

#[test]
fn supplier_unsettled_charge_survives_restart_and_month_boundary() -> anyhow::Result<()> {
    use storage::{Reservation, Scope};
    let directory = tempfile::tempdir()?;
    let now = chrono::Utc
        .with_ymd_and_hms(2026, 12, 31, 23, 59, 59)
        .unwrap();
    let next_month = now + chrono::TimeDelta::minutes(2);
    let policy = synthetic::Adapter::Company.capabilities().policy;
    let scope = Scope {
        org: "test-org",
        adapter: "synthetic-company",
    };
    let operation = {
        let store = crate::store::Store::open(directory.path())?;
        let mut db = store.db.lock().unwrap();
        let tx = db.transaction()?;
        let Reservation::Ready(operation) =
            storage::reserve(&tx, &scope, "first", policy, Some(2), now)?
        else {
            panic!("expected a durable reservation");
        };
        tx.commit()?;
        assert!(storage::uncertain_operation(&db, &scope)?.is_none());
        operation
    };
    let store = crate::store::Store::open(directory.path())?;
    let mut db = store.db.lock().unwrap();
    assert_eq!(
        storage::uncertain_operation(&db, &scope)?.as_deref(),
        Some(operation.as_str())
    );
    let tx = db.transaction()?;
    assert!(matches!(
        storage::reserve(&tx, &scope, "second", policy, Some(2), next_month)?,
        Reservation::Blocked("charge_pending")
    ));
    tx.commit()?;
    assert!(!storage::settle(
        &db,
        &operation,
        contract::Settlement::Unknown,
        None,
        None,
    )?);
    assert!(!storage::settle(
        &db,
        &operation,
        contract::Settlement::Charged(3),
        None,
        None,
    )?);
    assert!(storage::settle(
        &db,
        &operation,
        contract::Settlement::Charged(2),
        None,
        None,
    )?);
    let tx = db.transaction()?;
    assert!(matches!(
        storage::reserve(&tx, &scope, "first", policy, Some(2), next_month)?,
        Reservation::Blocked("duplicate_request")
    ));
    assert!(matches!(
        storage::reserve(&tx, &scope, "second", policy, Some(2), next_month)?,
        Reservation::Ready(_)
    ));
    Ok(())
}

#[test]
fn supplier_compares_roles_and_respects_effective_end() {
    use contract::*;
    let seller = serde_json::from_value(json!({
        "jurisdiction": "AT", "legal_name": "Example Trade GmbH",
        "registered_office": "Different registered office",
        "trade_location": "Workshop Lane 3, Linz",
        "identifier": {"namespace": "synthetic-trade", "value": "0012"}
    }))
    .unwrap();
    let adapter = synthetic::Adapter::Trade;
    let query = select_query(&seller, &adapter.capabilities()).unwrap();
    let now = chrono::Utc
        .with_ymd_and_hms(2026, 12, 22, 10, 0, 0)
        .unwrap();
    let context = LookupContext {
        operation_key: "test",
        retrieved_at: now,
        credential: None,
    };
    let mut result = adapter.response(&query, &context, Settlement::Uncharged);
    result.candidates[0].observations[0].effective_to = now.date_naive().pred_opt();
    let review = review::assess(&seller, Some(now.date_naive()), result);
    assert_eq!(
        review.candidates[0].fields[0].assessment,
        Assessment::Inconclusive
    );
    assert_eq!(
        review.candidates[0].fields[1].assessment,
        Assessment::Matching
    );
}
