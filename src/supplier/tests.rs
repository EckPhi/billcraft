use super::*;
use chrono::TimeZone;
use serde_json::json;

/// The query for a version 1 provider.
fn select(
    seller: &query::SellerEvidence,
    adapter: synthetic::Adapter,
) -> Result<contract_v2::SupplierQuery, &'static str> {
    query::select(
        seller,
        &adapter.capabilities().into(),
        &Default::default(),
        "ATU00000099",
    )
}

/// A version 1 module must be able to read the query. It rejects unknown fields.
fn first_version(query: &contract_v2::SupplierQuery) -> contract::SupplierQuery {
    serde_json::from_value(serde_json::to_value(query).unwrap()).unwrap()
}

#[test]
fn supplier_identifier_precedes_name_and_projects_only_required_fields() {
    let seller = serde_json::from_value(json!({
        "jurisdiction": "AT",
        "identifier": {"namespace": "synthetic-trade", "value": " 0012 "},
        "legal_name": "Example Trade GmbH", "locality": "Linz", "trading_name": "Example"
    }))
    .unwrap();
    let adapter = synthetic::Adapter::Trade;
    let query = select(&seller, adapter).unwrap();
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
    let query = select(&seller, adapter).unwrap();
    let now = chrono::Utc
        .with_ymd_and_hms(2026, 12, 22, 10, 0, 0)
        .unwrap();
    let context = LookupContext {
        operation_key: "test",
        retrieved_at: now,
        credential: Some("synthetic-company"),
    };
    let response = adapter.response(&first_version(&query), &context, Settlement::Charged(2));
    assert_eq!(response.status, LookupStatus::Ambiguous);
    assert_eq!(response.candidates.len(), 2);
    assert_ne!(
        response.candidates[0].record.id,
        response.candidates[1].record.id
    );
    assert!(response.vat.is_none());
    let assessment = review::assess(
        &seller,
        Some(now.date_naive()),
        &query,
        false,
        response.into(),
    );
    assert_eq!(
        assessment.candidates[0].fields[0].assessment,
        review::Assessment::Matching
    );
    assert_eq!(
        assessment.candidates[1].fields[0].assessment,
        review::Assessment::Review
    );
    assert_eq!(
        assessment.candidates[0].fields[1].assessment,
        review::Assessment::Inconclusive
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
    let query = select(&seller, adapter).unwrap();
    let context = LookupContext {
        operation_key: "test",
        retrieved_at: chrono::Utc
            .with_ymd_and_hms(2026, 12, 22, 10, 0, 0)
            .unwrap(),
        credential: Some("synthetic-company"),
    };
    let result = adapter.response(&first_version(&query), &context, Settlement::Charged(2));
    assert_eq!(result.status, LookupStatus::Checked);
    let assessment = review::assess(
        &seller,
        Some(context.retrieved_at.date_naive()),
        &query,
        false,
        result.into(),
    );
    assert!(assessment.candidates.is_empty());
    let vat = assessment.vat.unwrap();
    assert_eq!(vat.validity, VatValidity::Valid);
    assert_eq!(
        vat.respondent_observations[0].assessment,
        review::Assessment::Inconclusive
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
    let policy = contract_v2::Policy::from(synthetic::Adapter::Company.capabilities().policy);
    let scope = Scope {
        org: "test-org",
        adapter: "synthetic-company",
    };
    let operation = {
        let store = crate::store::Store::open(directory.path())?;
        let mut db = store.db.lock().unwrap();
        let tx = db.transaction()?;
        let Reservation::Ready(operation) = storage::reserve(
            &tx,
            &scope,
            "first",
            policy.clone(),
            &storage::Target::default(),
            Some(2),
            now,
        )?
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
        storage::reserve(
            &tx,
            &scope,
            "second",
            policy.clone(),
            &storage::Target::default(),
            Some(2),
            next_month
        )?,
        Reservation::Blocked("charge_pending")
    ));
    tx.commit()?;
    assert!(!storage::settle(
        &db,
        &operation,
        contract::Settlement::Unknown,
        None,
    )?);
    assert!(!storage::settle(
        &db,
        &operation,
        contract::Settlement::Charged(3),
        None,
    )?);
    assert!(storage::settle(
        &db,
        &operation,
        contract::Settlement::Charged(2),
        None,
    )?);
    let tx = db.transaction()?;
    assert!(matches!(
        storage::reserve(
            &tx,
            &scope,
            "first",
            policy.clone(),
            &storage::Target::default(),
            Some(2),
            next_month
        )?,
        Reservation::Blocked("duplicate_request")
    ));
    assert!(matches!(
        storage::reserve(
            &tx,
            &scope,
            "second",
            policy.clone(),
            &storage::Target::default(),
            Some(2),
            next_month
        )?,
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
    let query = select(&seller, adapter).unwrap();
    let now = chrono::Utc
        .with_ymd_and_hms(2026, 12, 22, 10, 0, 0)
        .unwrap();
    let context = LookupContext {
        operation_key: "test",
        retrieved_at: now,
        credential: None,
    };
    let mut result = adapter.response(&first_version(&query), &context, Settlement::Uncharged);
    result.candidates[0].observations[0].effective_to = now.date_naive().pred_opt();
    let review = review::assess(
        &seller,
        Some(now.date_naive()),
        &query,
        false,
        result.into(),
    );
    assert_eq!(
        review.candidates[0].fields[0].assessment,
        review::Assessment::Inconclusive
    );
    assert_eq!(
        review.candidates[0].fields[1].assessment,
        review::Assessment::Matching
    );
}

fn vat_package() -> serde_json::Value {
    serde_json::from_str(include_str!(
        "../../tests/fixtures/plugins/synthetic-vat.json"
    ))
    .unwrap()
}

fn vat_query(
    jurisdiction: &str,
    number: &str,
    approval: &query::Approval,
    requester: &str,
) -> Result<contract_v2::SupplierQuery, &'static str> {
    let caps = wasm::Package::from_definition(&vat_package())
        .unwrap()
        .capabilities;
    let seller = serde_json::from_value(json!({
        "jurisdiction": jurisdiction,
        "identifier": {"namespace": "synthetic-vat", "value": number},
        "legal_name": "Example Comercio S.L.", "street": "Calle Ejemplo 1",
        "company_type": "es-3", "trading_name": "Not requested"
    }))
    .unwrap();
    query::select(&seller, &caps, approval, requester)
}

#[test]
fn supplier_vat_numbers_drop_separators_but_never_guess() {
    let number = |jurisdiction, printed| {
        vat_query(jurisdiction, printed, &Default::default(), "").map(|query| match query {
            contract_v2::SupplierQuery::Identifier { value, .. } => value,
            _ => panic!("expected an identifier query"),
        })
    };
    for printed in [
        "ESB-00 000000",
        "ES B00.000.000",
        "es\u{a0}b00\u{202f}000\u{2011}000",
    ] {
        assert_eq!(number("ES", printed).as_deref(), Ok("ESB00000000"));
    }
    assert_eq!(number("GR", "GR 000000017").as_deref(), Ok("EL000000017"));
    assert_eq!(number("GR", "EL000000017").as_deref(), Ok("EL000000017"));
    // An O stays an O, and a missing or different prefix is not filled in.
    assert_eq!(number("AT", "ATUO0000017").as_deref(), Ok("ATUO0000017"));
    assert_eq!(number("ES", "B00000000"), Err("vat_prefix_required"));
    assert_eq!(number("ES", "FR00000000017"), Err("vat_prefix_required"));
    for unreadable in ["ESB0000000?", "ESB0000000\u{41e}", "ES", "ESB00000000/2"] {
        assert_eq!(number("ES", unreadable), Err("vat_number_unreadable"));
    }
}

#[test]
fn supplier_optional_fields_need_a_declaration_an_approval_and_a_matching_country() {
    use contract_v2::MatchField::*;
    let sent = |jurisdiction, number, approval: &query::Approval| {
        serde_json::to_value(vat_query(jurisdiction, number, approval, "AT U00000099").unwrap())
            .unwrap()
    };
    let nothing = query::Approval::default();
    let plain = json!({"kind": "identifier", "jurisdiction": "ES",
        "namespace": "synthetic-vat", "value": "ESB00000000"});
    assert_eq!(sent("ES", "ESB00000000", &nothing), plain);

    let some = query::Approval {
        match_fields: vec![LegalName, CompanyType],
        requester_vat: true,
    };
    let mut approved = plain;
    approved["match_fields"] = json!([
        {"field": "legal_name", "value": "Example Comercio S.L."},
        {"field": "company_type", "value": "ES-3"}
    ]);
    approved["requester_vat"] = json!("ATU00000099");
    assert_eq!(sent("ES", "ESB00000000", &some), approved);
    // Only Spain compares details.
    assert_eq!(
        sent("AT", "ATU00000017", &some),
        json!({"kind": "identifier", "jurisdiction": "AT", "namespace": "synthetic-vat",
            "value": "ATU00000017", "requester_vat": "ATU00000099"})
    );
    assert_eq!(
        vat_query("ES", "ESB00000000", &some, "00000099").unwrap_err(),
        "requester_vat_required"
    );
}

#[test]
fn supplier_contract_versions_keep_their_own_limits_and_fields() {
    let error = |def: &serde_json::Value| {
        format!("{:#}", wasm::Package::from_definition(def).err().unwrap())
    };
    let first: serde_json::Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/plugins/synthetic-trade.json"
    ))
    .unwrap();
    let mut slow = first.clone();
    slow["capabilities"]["policy"]["timeout_ms"] = json!(2_001);
    assert!(error(&slow).contains("timeout"));
    let mut mixed = first;
    mixed["capabilities"]["requester_vat"] = json!(true);
    assert!(error(&mixed).contains("Invalid supplier capabilities"));

    let second = vat_package();
    assert!(wasm::Package::from_definition(&second).is_ok());
    for (pointer, value) in [
        ("/contractVersion", json!(3)),
        ("/capabilities/policy/timeout_ms", json!(15_001)),
        ("/capabilities/policy/reuse_seconds", json!(86_401)),
        ("/capabilities/policy/repeat_limit/lookups", json!(0)),
        ("/capabilities/policy/server_requests_per_minute", json!(0)),
        ("/capabilities/jurisdictions", json!([])),
        ("/capabilities/jurisdictions/1", json!("AT")),
        ("/capabilities/match_fields/0/jurisdictions", json!(["PL"])),
        ("/capabilities/match_fields/0/field", json!("city")),
        ("/capabilities/identifiers/0/format", json!("text")),
    ] {
        let mut invalid = second.clone();
        *invalid.pointer_mut(pointer).unwrap() = value;
        assert!(
            wasm::Package::from_definition(&invalid).is_err(),
            "{pointer}"
        );
    }
    let mut old_release = second;
    old_release["minBillCraftVersion"] = json!("2.8.0");
    let error = crate::plugin_store::package::validate(&old_release, true)
        .err()
        .unwrap();
    assert!(error.to_string().contains("2.9.0 or later"), "{error}");
}

#[test]
fn supplier_vat_evidence_must_answer_the_submitted_query() {
    let approval = query::Approval {
        match_fields: vec![contract_v2::MatchField::LegalName],
        requester_vat: false,
    };
    let query = vat_query("ES", "ESB00000000", &approval, "").unwrap();
    let now = chrono::Utc::now();
    let evidence = json!({
        "status": "checked", "candidates": [], "retry_after_seconds": null,
        "vat": {"validity": "valid", "checked_at": now, "request_reference": "made-up",
            "matches": [{"field": "legal_name", "result": "invalid"}],
            "respondent_observations": [], "retention": "transient",
            "registration": {"source": "Test", "jurisdiction": "ES", "namespace": "synthetic-vat",
                "id": "ESB00000000", "kind": "vat_registration"}}
    });
    let read = |evidence: &serde_json::Value, version| {
        wasm::evidence(evidence.to_string().as_bytes(), version, &query, now)
    };
    let accepted = read(&evidence, 2).unwrap().vat.unwrap();
    assert_eq!(accepted.matches.len(), 1);
    // Nobody asked for a reference, so this one means nothing.
    assert_eq!(accepted.request_reference, None);
    assert!(read(&evidence, 1).is_err(), "version 1 has no matches");
    for (pointer, value) in [
        ("/vat/registration/id", json!("ESB00000001")),
        ("/vat/registration/jurisdiction", json!("AT")),
        ("/vat/matches/0/field", json!("street")),
        (
            "/vat/matches",
            json!([{"field": "legal_name", "result": "valid"},
                {"field": "legal_name", "result": "invalid"}]),
        ),
    ] {
        let mut invalid = evidence.clone();
        *invalid.pointer_mut(pointer).unwrap() = value;
        assert!(read(&invalid, 2).is_err(), "{pointer}");
    }
}

#[test]
fn supplier_results_are_kept_briefly_and_only_when_conclusive() {
    use contract_v2::{LookupStatus, ProviderResult};
    let results = cache::Results::default();
    let query = vat_query("ES", "ESB00000000", &Default::default(), "").unwrap();
    let now = chrono::Utc::now();
    let scope = ["org", "plugin", "activation"];
    for status in [
        LookupStatus::Unavailable,
        LookupStatus::ServiceError,
        LookupStatus::NotChecked,
        LookupStatus::NoResult,
    ] {
        assert!(!results.keep(scope, &query, &ProviderResult::empty(status), 60, now));
    }
    let checked: ProviderResult = serde_json::from_value(json!({
        "status": "checked", "candidates": [], "retry_after_seconds": null,
        "vat": {"validity": "invalid", "checked_at": now, "request_reference": null,
            "respondent_observations": [], "retention": "transient",
            "registration": {"source": "Test", "jurisdiction": "ES", "namespace": "synthetic-vat",
                "id": "ESB00000000", "kind": "vat_registration"}}
    }))
    .unwrap();
    assert!(results.keep(scope, &query, &checked, 60, now));
    let later = |seconds| now + chrono::TimeDelta::seconds(seconds);
    assert!(results.find(scope, &query, later(59)).is_some());
    for other in [
        ["other", "plugin", "activation"],
        ["org", "other", "activation"],
        ["org", "plugin", "other"],
    ] {
        assert!(results.find(other, &query, now).is_none());
    }
    let changed = vat_query("ES", "ESB00000001", &Default::default(), "").unwrap();
    assert!(results.find(scope, &changed, now).is_none());
    assert!(results.find(scope, &query, later(60)).is_none());
    assert_eq!(results.len(), 0, "expired results leave memory");
}

/// A valid Spanish number with one legal name in the response.
fn vat_result(
    name: &str,
    origin: &str,
    period: [Option<&str>; 2],
    now: chrono::DateTime<chrono::Utc>,
) -> contract_v2::ProviderResult {
    let registration = json!({"source": "Test", "jurisdiction": "ES", "namespace": "synthetic-vat",
        "id": "ESB00000000", "kind": "vat_registration"});
    serde_json::from_value(json!({
        "status": "checked", "candidates": [], "retry_after_seconds": null,
        "vat": {"validity": "valid", "checked_at": now, "request_reference": null,
            "matches": [], "retention": "transient", "registration": registration,
            "respondent_observations": [{"field": "legal_name", "value": name, "origin": origin,
                "provenance": registration, "retrieved_at": now, "effective_from": period[0],
                "effective_to": period[1], "retention": "transient"}]}
    }))
    .unwrap()
}

fn comercio() -> query::SellerEvidence {
    serde_json::from_value(json!({"jurisdiction": "ES", "legal_name": "Example Comercio S.L."}))
        .unwrap()
}

#[test]
fn supplier_vat_periods_are_compared_with_the_lookup_date() {
    let now = chrono::Utc
        .with_ymd_and_hms(2026, 12, 27, 10, 0, 0)
        .unwrap();
    let query = vat_query("ES", "ESB00000000", &Default::default(), "").unwrap();
    let assess = |period, as_of_lookup| {
        let result = vat_result("Example Comercio S.L.", "returned", period, now);
        let invoice = chrono::NaiveDate::from_ymd_opt(2024, 6, 1);
        let review = review::assess(&comercio(), invoice, &query, as_of_lookup, result);
        review.vat.unwrap().respondent_observations[0].assessment
    };
    let past = [Some("2024-01-01"), Some("2024-12-31")];
    let current = [Some("2025-01-01"), None];
    assert_eq!(assess(past, true), review::Assessment::Inconclusive);
    assert_eq!(assess(current, true), review::Assessment::Matching);
    // Version 1 still compares with the invoice date.
    assert_eq!(assess(past, false), review::Assessment::Matching);
    assert_eq!(assess(current, false), review::Assessment::Inconclusive);
}

#[test]
fn supplier_results_keep_the_newest_lookup() {
    let results = cache::Results::default();
    let query = vat_query("ES", "ESB00000000", &Default::default(), "").unwrap();
    let first = chrono::Utc::now();
    let second = first + chrono::TimeDelta::seconds(1);
    let finished = first + chrono::TimeDelta::seconds(5);
    let scope = ["org", "plugin", "activation"];
    let checked_at = || {
        let result = results.find(scope, &query, finished).unwrap();
        result.vat.unwrap().checked_at
    };
    // The second lookup answers before the first one.
    let result = |now| vat_result("Example", "returned", [None, None], now);
    assert!(results.keep(scope, &query, &result(second), 60, finished));
    assert!(!results.keep(scope, &query, &result(first), 60, finished));
    assert_eq!(checked_at(), second);
    let third = second + chrono::TimeDelta::seconds(1);
    assert!(results.keep(scope, &query, &result(third), 60, finished));
    assert_eq!(checked_at(), third);
}

#[test]
fn supplier_returned_name_differences_stay_visible_after_submitting_a_name() {
    let approval = query::Approval {
        match_fields: vec![contract_v2::MatchField::LegalName],
        requester_vat: false,
    };
    let query = vat_query("ES", "ESB00000000", &approval, "").unwrap();
    let assess = |name, origin| {
        let mut result = vat_result(name, origin, [None, None], chrono::Utc::now());
        result.vat.as_mut().unwrap().matches = vec![contract_v2::FieldMatch {
            field: contract_v2::MatchField::LegalName,
            result: contract_v2::MatchResult::NotProcessed,
        }];
        let vat = review::assess(&comercio(), None, &query, true, result)
            .vat
            .unwrap();
        assert_eq!(vat.matches[0].assessment, review::Assessment::Inconclusive);
        vat.respondent_observations[0].assessment
    };
    use review::Assessment::*;
    assert_eq!(assess("Registered Comercio S.A.", "returned"), Review);
    assert_eq!(assess("Registered Comercio S.A.", "echoed"), Inconclusive);
    // The same name could be an echo that the package did not mark.
    assert_eq!(assess("Example Comercio S.L.", "returned"), Inconclusive);
}
