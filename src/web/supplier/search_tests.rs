//! Company searches for a new vendor, with a local package that stands in for a register.
use super::tests::{call, Fixture};
use super::*;
use crate::plugin_store::wasm_archive::test_digest;

/// Answers a name search with two companies and an identifier with one full record.
fn register(change: impl FnOnce(&mut Value)) -> (Value, Vec<u8>) {
    let mut definition: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/plugins/synthetic-vat.json"
    ))
    .unwrap();
    definition["id"] = json!("synthetic-register");
    definition["minBillCraftVersion"] = json!("2.11.0");
    definition["capabilities"] = json!({
        "jurisdictions": ["AT"],
        "identifiers": [{"namespace": "register", "requires_holder": false, "format": "text"}],
        "name_and_locality": false,
        "company_search": {"save": ["legal_name", "registered_office"]},
        "policy": {"timeout_ms": 2000, "requests_per_minute": 4, "retention": "transient",
            "charge": null, "requires_credential": false},
    });
    change(&mut definition["capabilities"]);
    let company = |id: &str, name: &str, office: &str| {
        let record = json!({"source": "Example register", "jurisdiction": "AT",
            "namespace": "register", "id": id, "kind": "legal_entity"});
        let field = |field: &str, value: &str| {
            json!({"field": field, "value": value, "origin": "returned", "provenance": record,
                "retrieved_at": "2026-01-01T00:00:00Z", "effective_from": null,
                "effective_to": null, "retention": "transient"})
        };
        json!({"record": record,
            "observations": [field("legal_name", name), field("registered_office", office)]})
    };
    let answer = |status: &str, more: bool, candidates: Value| {
        json!({"status": status, "candidates": candidates, "vat": null,
            "retry_after_seconds": null, "more": more})
        .to_string()
    };
    let found = answer(
        "ambiguous",
        true,
        json!([
            company("17a", "Example GmbH", "Linz"),
            company("18b", "Example Holding GmbH", "Wien")
        ]),
    );
    let full = company("17a", "Example GmbH", "Hauptplatz 1, 4020 Linz");
    let full = answer("candidates", false, json!([full]));
    let capabilities = definition["capabilities"].to_string();
    let escape = |text: &str| text.replace('"', "\\22");
    let result = |start: u64, text: &str| (start << 32) | text.len() as u64;
    let module = wat::parse_str(format!(
        r#"(module
            (memory (export "memory") 1)
            (data (i32.const 1024) "{}")
            (data (i32.const 8192) "{}")
            (data (i32.const 16384) "{}")
            (func (export "alloc") (param i32) (result i32) i32.const 32768)
            (func (export "invoke") (param $operation i32) (param $at i32) (param $size i32)
                (result i64)
                (local $end i32)
                local.get $operation i32.eqz if i64.const {} return end
                (local.set $end (i32.add (local.get $at) (local.get $size)))
                (loop $next
                    ;; Only an identifier query has a "namespace".
                    (if (i32.eq (i32.load (local.get $at)) (i32.const 0x656d616e))
                        (then (if (i32.eq (i32.load offset=4 (local.get $at)) (i32.const 0x63617073))
                            (then (return (i64.const {}))))))
                    (local.set $at (i32.add (local.get $at) (i32.const 1)))
                    (br_if $next (i32.lt_u (local.get $at) (local.get $end))))
                i64.const {}))"#,
        escape(&capabilities),
        escape(&found),
        escape(&full),
        result(1024, &capabilities),
        result(16384, &full),
        result(8192, &found),
    ))
    .unwrap();
    definition["wasm"] = test_digest(&module);
    (definition, module)
}

async fn search(f: &Fixture, org: &str, plugin: &str, seller: Value) -> (StatusCode, Value) {
    let mut body = json!({"provider_id": plugin, "seller": seller, "fallback_after": null,
        "request_id": uuid::Uuid::new_v4().to_string()});
    body["seller"]["jurisdiction"] = json!("AT");
    call(&f.router, org, "POST", "/api/company-search", body).await
}

#[tokio::test]
async fn a_company_is_found_by_name_and_then_read_from_the_register() -> anyhow::Result<()> {
    let (definition, module) = register(|_| {});
    let f = Fixture::with_company(&definition, &module).await?;
    let by_name = json!({"legal_name": " Example "});
    let (_, reply) = search(&f, &f.org, &f.company, by_name.clone()).await;
    assert_eq!(reply["reason"], "provider_inactive");
    assert_eq!(f.activate(&f.company, None).await, StatusCode::OK);

    // The locality is optional.
    let (status, reply) = search(&f, &f.org, &f.company, by_name.clone()).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(
        (&reply["status"], &reply["more"]),
        (&json!("ambiguous"), &json!(true))
    );
    assert_eq!(reply["candidates"][1]["record"]["id"], "18b");
    let record = json!({"identifier": {"namespace": "register", "value": "17a"}});
    let (_, reply) = search(&f, &f.org, &f.company, record).await;
    assert_eq!(reply["candidates"].as_array().unwrap().len(), 1);
    assert_eq!(
        reply["candidates"][0]["fields"][1]["value"],
        "Hauptplatz 1, 4020 Linz"
    );
    f.store
        .read(|state| assert_eq!(state.vendors.len(), 1, "a search saves nothing"));

    for (seller, reason) in [
        (json!({"legal_name": " "}), "company_name_required"),
        (
            json!({"identifier": {"namespace": "vat", "value": "17a"}}),
            "supported_identifier_or_targeted_name_required",
        ),
    ] {
        let (_, reply) = search(&f, &f.org, &f.company, seller).await;
        assert_eq!(reply["reason"], reason);
        assert_eq!(reply["submitted"], false);
    }
    // Searches count towards the quota of the source, for each organization.
    for _ in 0..2 {
        search(&f, &f.org, &f.company, by_name.clone()).await;
    }
    let (_, reply) = search(&f, &f.org, &f.company, by_name.clone()).await;
    assert_eq!(reply["reason"], "quota_reached");
    let (_, reply) = search(&f, "other", &f.company, by_name).await;
    assert_eq!(reply["reason"], "provider_inactive");
    Ok(())
}

#[tokio::test]
async fn a_vendor_keeps_its_register_source_until_it_is_replaced_or_removed() -> anyhow::Result<()>
{
    let f = Fixture::new().await?;
    let source = json!({
        "source": "Example register. Changed: address joined into one line", "jurisdiction": "AT",
        "namespace": "register", "id": "17a", "retrieved_at": "2026-12-30T10:00:00Z",
        "name": "Example GmbH", "postal_address": "Hauptplatz 1, 4020 Linz",
    });
    let create = |name: &str, source: Value| {
        let body = json!({"name": name, "postal_address": "Hauptplatz 1, 4020 Linz",
            "register_source": source});
        async { call(&f.router, &f.org, "POST", "/api/vendors", body).await }
    };
    let edit = |id: String, body: Value| {
        let f = &f;
        async move {
            let path = format!("/api/vendors/{id}");
            let (status, _) = call(&f.router, &f.org, "PATCH", &path, body).await;
            assert_eq!(status, StatusCode::OK);
            let (_, vendors) = call(&f.router, &f.org, "GET", "/api/vendors", Value::Null).await;
            let vendors = vendors.as_array().unwrap();
            let vendor = vendors.iter().find(|vendor| vendor["id"] == json!(id));
            vendor.unwrap()["register_source"].clone()
        }
    };

    let (status, vendor) = create("Example GmbH", source.clone()).await;
    assert_eq!(status, StatusCode::OK, "{vendor}");
    let mut unchanged = source.clone();
    unchanged["changed"] = json!([]);
    assert_eq!(vendor["register_source"], unchanged);
    let id = vendor["id"].as_str().unwrap().to_string();

    // Other edits keep the note. An edit of the name shows, and undoing it clears the mark.
    let note = edit(id.clone(), json!({"acceptance": "ignored", "iban": ""})).await;
    assert_eq!(note, unchanged);
    let note = edit(id.clone(), json!({"name": "Example Austria GmbH"})).await;
    assert_eq!(note["changed"], json!(["name"]));
    assert_eq!(note["name"], "Example GmbH");
    let note = edit(id.clone(), json!({"name": "Example GmbH"})).await;
    assert_eq!(note, unchanged);

    // The note covers what is left, then goes away and stays away.
    let note = edit(id.clone(), json!({"postal_address": "Ring 5, Wien"})).await;
    assert_eq!(note["postal_address"], Value::Null);
    assert_eq!(note["changed"], json!([]));
    let note = edit(id.clone(), json!({"name": "Other"})).await;
    assert_eq!(note, Value::Null);
    let note = edit(id, json!({"name": "Example GmbH"})).await;
    assert_eq!(note, Value::Null);

    // A change before the first save shows as well, and the user can remove the note.
    let (_, vendor) = create("Example Holding", source.clone()).await;
    assert_eq!(vendor["register_source"]["changed"], json!(["name"]));
    let id = vendor["id"].as_str().unwrap().to_string();
    let note = edit(id, json!({"remove_register_source": true})).await;
    assert_eq!(note, Value::Null);

    // A corrected spelling is a change, not a replacement, even in a name of one word.
    for (original, corrected) in [("Müller", "Mueller"), ("Linz", "Lins"), ("ÖB", "OB")] {
        let mut only_name = source.clone();
        only_name["name"] = json!(original);
        only_name.as_object_mut().unwrap().remove("postal_address");
        let (_, vendor) = create(original, only_name).await;
        let id = vendor["id"].as_str().unwrap().to_string();
        let note = edit(id, json!({"name": corrected})).await;
        assert_eq!(note["changed"], json!(["name"]), "{corrected}");
        assert_eq!(note["name"], original);
    }

    let (status, vendor) = create("By hand", Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert!(vendor.get("register_source").is_none());
    for (field, value) in [
        ("source", " ".into()),
        ("id", "x".repeat(301)),
        ("name", "x".repeat(1025)),
    ] {
        let mut invalid = source.clone();
        invalid[field] = json!(value);
        assert_eq!(
            create("Example GmbH", invalid).await.0,
            StatusCode::BAD_REQUEST
        );
    }
    Ok(())
}

#[tokio::test]
async fn other_providers_cannot_search_companies() -> anyhow::Result<()> {
    let f = Fixture::new().await?;
    assert_eq!(f.activate(&f.company, Some(100)).await, StatusCode::OK);
    let seller = json!({"legal_name": "Example Register GmbH", "locality": "Linz"});
    let (_, reply) = search(&f, &f.org, &f.company, seller).await;
    assert_eq!(reply["reason"], "company_search_unsupported");
    Ok(())
}

#[test]
fn a_search_declares_what_can_be_saved() {
    let check = |save: Value| {
        let (definition, _) = register(|caps| caps["company_search"]["save"] = save);
        crate::supplier::wasm::Package::from_definition(&definition).is_ok()
    };
    assert!(check(json!(["legal_name"])));
    for save in [
        json!([]),
        json!(["identifier"]),
        json!(["legal_name", "legal_name"]),
    ] {
        assert!(!check(save));
    }
    let (mut definition, _) = register(|_| {});
    let valid = |definition: &Value| crate::plugin_store::package::validate(definition, true);
    assert!(valid(&definition).is_ok());
    definition["minBillCraftVersion"] = json!("2.10.0");
    let error = valid(&definition).err().unwrap().to_string();
    assert!(error.contains("2.11.0 or later"), "{error}");
}
