use super::*;
use crate::mail_check::remembered::{Decision, Traits};
use crate::model::{Condition, Tag, TaggingRule};
use axum::http::Request;
use tower::ServiceExt;

struct Merge {
    _directory: tempfile::TempDir,
    store: Arc<crate::store::Store>,
    router: Router,
    org: String,
}

const PATH: &str = "/api/vendors/a/merge/b";

fn source(id: &str, name: Option<&str>, address: Option<&str>, day: u8) -> RegisterSource {
    serde_json::from_value(json!({
        "source": "Firmenbuch", "jurisdiction": "AT", "namespace": "FN", "id": id,
        "retrieved_at": format!("2026-12-{day:02}T00:00:00Z"), "name": name, "postal_address": address,
    }))
    .unwrap()
}

impl Merge {
    /// Vendor "a" stays, and "b" is the duplicate.
    fn new(change: impl FnOnce(&mut Vendor, &mut Vendor)) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(crate::store::Store::open(directory.path()).unwrap());
        let org = store.org("").id;
        let (mut a, mut b) = (Vendor::new(&org, "Acme"), Vendor::new(&org, "ACME GmbH"));
        (a.id, b.id) = ("a".into(), "b".into());
        change(&mut a, &mut b);
        store.update(|state| state.vendors.extend([a, b]));
        let (app, _) = App::new(store.clone(), true);
        Self {
            _directory: directory,
            router: router_with_credentials(app, None, None),
            store,
            org,
        }
    }

    async fn ask(&self, method: &str, path: &str, org: &str, body: Value) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("x-org", org)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or_default())
    }

    async fn review(&self) -> Value {
        let (status, review) = self.ask("GET", PATH, &self.org, Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{review}");
        review
    }

    async fn merge(&self, choices: Value, erp: Value) -> (StatusCode, Value) {
        let version = self.review().await["version"].clone();
        let body = json!({"version": version, "choices": choices, "erp": erp});
        self.ask("POST", PATH, &self.org, body).await
    }

    fn add(&self, id: &str, vendor: &str, status: &str) {
        let doc = serde_json::from_value(json!({
            "id": id, "org_id": self.org, "type": "invoice", "date": "2026-12-01", "status": status,
            "vendor": vendor, "vendor_id": vendor, "provider": "email", "pdf_file": "",
            "email": {"from_name": "", "from_address": "", "to": "", "subject": "", "message_id": id,
                      "check": {"verdict": "waiting", "auto_accept": true}},
            "created_at": "2026-12-01T00:00:00Z"
        }))
        .unwrap();
        self.store
            .update_documents(|state| state.documents.push(doc))
            .unwrap();
    }

    fn map(&self, company: &str, vendor: &str, target: &str) {
        let db = self.store.db.lock().unwrap();
        db.execute(
            "INSERT OR IGNORE INTO erp_connections (org_id, id, package, origin, company, revision)
             VALUES (?1, 'c', 'p', 'https://erp.example', 'One', 'r')",
            [&self.org],
        )
        .unwrap();
        db.execute(
            "INSERT INTO erp_mappings (connection_id, company, kind, local_id, target_id, label)
             VALUES ('c', ?1, 'vendor', ?2, ?3, ?3)",
            [company, vendor, target],
        )
        .unwrap();
    }

    fn mapped(&self, vendor: &str) -> Vec<(String, String)> {
        let db = self.store.db.lock().unwrap();
        let targets = storage::vendor_targets(&db, &self.org, vendor).unwrap();
        targets.into_iter().map(|((_, c), t)| (c, t.id)).collect()
    }
}

#[tokio::test]
async fn everything_moves_and_the_inbox_stays() {
    let world = Merge::new(|a, b| {
        a.domains = vec!["acme.example".into()];
        a.profile.tax_id = "12".into();
        b.domains = vec!["ACME.example".into(), "acme.test".into()];
        b.sender_addresses = vec!["bills@acme.test".into()];
        b.profile.vat_id = "ATU1".into();
        b.auto_accept_declined = true;
        (b.other_names, b.acceptance) = (vec!["Acme Old".into()], Acceptance::AutoAccepted);
        b.mail_decisions = vec![Decision {
            id: "d".into(),
            kind: Traits {
                file: "contract".into(),
                ..Default::default()
            },
            ..Default::default()
        }];
    });
    for (id, vendor, status) in [
        ("mine", "a", "pending"),
        ("pending", "b", "pending"),
        ("accepted", "b", "accepted"),
        ("unrelated", "c", "pending"),
    ] {
        world.add(id, vendor, status);
    }
    let tag = "t".to_owned();
    world.store.update(|state| {
        state.tags.push(Tag {
            id: tag.clone(),
            org_id: world.org.clone(),
            name: "T".into(),
            group_id: None,
            exclude_from_erp: false,
            created_at: chrono::Utc::now(),
        });
        for (name, vendors) in [("One", vec!["b"]), ("Never", vec!["a", "b"])] {
            let conditions = vendors.into_iter().map(|id| Condition::Vendor {
                vendor_id: id.into(),
            });
            state.tagging_rules.push(TaggingRule {
                id: name.into(),
                org_id: world.org.clone(),
                name: name.into(),
                enabled: true,
                conditions: conditions.collect(),
                tags: vec![tag.clone()],
                shares: None,
                created_at: chrono::Utc::now(),
            });
        }
    });
    let review = world.review().await;
    assert_eq!(
        (&review["invoices"], &review["pending"]),
        (&json!(2), &json!(1))
    );
    assert_eq!(review["rules"], json!(["One"]));
    let fields: Vec<_> = review["differences"].as_array().unwrap().iter().collect();
    let fuller =
        |field: &str| fields.iter().find(|row| row["field"] == field).unwrap()["fuller"].clone();
    assert_eq!(fuller("tax_id"), "keep");
    assert_eq!(fuller("vat_id"), "duplicate");
    assert_eq!(fuller("acceptance"), Value::Null);

    // Nothing changes until every difference is decided.
    let (status, _) = world.merge(json!({"name": "duplicate"}), json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(world.store.read(|state| state.vendors.len()), 2);

    let choices = json!({"name": "duplicate", "acceptance": "duplicate"});
    let (status, merged) = world.merge(choices, json!({})).await;
    assert_eq!(status, StatusCode::OK, "{merged}");
    assert_eq!(merged["disabled_rules"], json!(["Never"]));
    world.store.read(|state| {
        let [vendor] = &state.vendors[..] else {
            panic!("the duplicate is gone")
        };
        assert_eq!(
            (vendor.id.as_str(), vendor.name.as_str()),
            ("a", "ACME GmbH")
        );
        assert_eq!(vendor.other_names, ["Acme", "Acme Old"]);
        assert_eq!(vendor.domains, ["acme.example", "acme.test"]);
        assert_eq!(vendor.sender_addresses, ["bills@acme.test"]);
        assert_eq!(
            (
                vendor.profile.tax_id.as_str(),
                vendor.profile.vat_id.as_str()
            ),
            ("12", "ATU1")
        );
        assert!(vendor.auto_accept_declined);
        assert_eq!(vendor.mail_decisions.len(), 1);
        for rule in &state.tagging_rules {
            let vendor = Condition::Vendor {
                vendor_id: "a".into(),
            };
            assert_eq!(rule.conditions, [vendor]);
            assert_eq!(rule.enabled, rule.name == "One");
        }
        for doc in &state.documents[..3] {
            assert_eq!(
                (doc.vendor_id.as_deref(), doc.vendor.as_str()),
                (Some("a"), "ACME GmbH")
            );
            assert!(doc.tags.is_empty(), "Rules do not run again");
        }
        // Auto Accept, which now applies to the vendor, must not reach what was already there.
        for doc in &state.documents[..2] {
            assert_eq!(doc.status, DocStatus::Pending);
            assert!(
                !doc.email
                    .as_ref()
                    .unwrap()
                    .check
                    .as_ref()
                    .unwrap()
                    .auto_accept
            );
        }
        assert_eq!(state.documents[3].vendor_id.as_deref(), Some("c"));
    });
    // The old spelling does not create the duplicate again.
    for name in ["acme", "ACME OLD", "acme gmbh"] {
        assert_eq!(
            world.store.vendor_for(&world.org, name, None).unwrap().id,
            "a"
        );
    }
}

#[tokio::test]
async fn different_erp_records_need_a_decision() {
    for (choice, expected) in [("keep", "V1"), ("duplicate", "V2")] {
        let world = Merge::new(|_, _| {});
        world.map("One", "a", "V1");
        world.map("One", "b", "V2");
        world.map("Two", "b", "V3");
        world.map("Three", "a", "V4");
        let review = world.review().await;
        assert_eq!(review["erp"].as_array().unwrap().len(), 1);
        assert_eq!(review["completes_mapping"], true);
        let name = json!({"name": "keep"});
        let (status, _) = world.merge(name.clone(), json!({})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(world.mapped("b").len(), 2);
        let (status, _) = world.merge(name, json!({"c/One": choice})).await;
        assert_eq!(status, StatusCode::OK);
        let expected = [("One", expected), ("Three", "V4"), ("Two", "V3")];
        assert_eq!(
            world.mapped("a"),
            expected.map(|(c, t)| (c.into(), t.into()))
        );
        assert!(world.mapped("b").is_empty());
    }
}

#[tokio::test]
async fn the_records_of_every_erp_connection_move() {
    let world = Merge::new(|_, _| {});
    world.map("1", "a", "V1");
    world.map("1", "b", "V2");
    {
        let db = world.store.db.lock().unwrap();
        let parked =
            "INSERT INTO erp_parked_connections (org_id, id, package, origin, company, revision)
             VALUES (?1, 'd', 'q', 'https://other.example', '1', 'r')";
        db.execute(parked, [&world.org]).unwrap();
        db.execute_batch(
            "INSERT INTO erp_mappings (connection_id, company, kind, local_id, target_id, label)
             VALUES ('d', '1', 'vendor', 'a', 'W1', 'W1'), ('d', '1', 'vendor', 'b', 'W2', 'W2')",
        )
        .unwrap();
    }
    let review = world.review().await;
    let rows = review["erp"].as_array().unwrap();
    let keys: Vec<_> = rows.iter().map(|row| (&row["key"], &row["erp"])).collect();
    assert_eq!(
        keys,
        [(&json!("c/1"), &json!("p")), (&json!("d/1"), &json!("q"))]
    );
    let erp = json!({"c/1": "keep", "d/1": "duplicate"});
    let (status, _) = world.merge(json!({"name": "keep"}), erp).await;
    assert_eq!(status, StatusCode::OK);
    let records = world.mapped("a").into_iter().map(|(_, id)| id);
    assert_eq!(records.collect::<Vec<_>>(), ["V1", "W2"]);
    assert!(world.mapped("b").is_empty());
}

#[tokio::test]
async fn a_failure_or_a_change_since_the_review_merges_nothing() {
    let world = Merge::new(|_, _| {});
    world.add("doc", "b", "accepted");
    let version = world.review().await["version"].clone();
    let body = json!({"version": version, "choices": {"name": "keep"}});
    world.map("One", "b", "V1");
    let (status, _) = world.ask("POST", PATH, &world.org, body).await;
    assert_eq!(status, StatusCode::CONFLICT);

    let trigger =
        "CREATE TRIGGER broken BEFORE UPDATE ON documents BEGIN SELECT RAISE(ABORT, 'full'); END";
    world
        .store
        .db
        .lock()
        .unwrap()
        .execute_batch(trigger)
        .unwrap();
    let (status, _) = world.merge(json!({"name": "keep"}), json!({})).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(world.mapped("b").len(), 1);
    world.store.read(|state| {
        assert_eq!(state.vendors.len(), 2);
        assert_eq!(state.documents[0].vendor_id.as_deref(), Some("b"));
    });
}

#[tokio::test]
async fn both_vendors_belong_to_the_organization() {
    let world = Merge::new(|_, b| b.org_id = "other-org".into());
    let mut other = world.store.org("");
    other.id = "other-org".into();
    world.store.update(|state| state.organizations.push(other));
    for (org, path, expected) in [
        (world.org.as_str(), PATH, StatusCode::NOT_FOUND),
        ("other-org", PATH, StatusCode::NOT_FOUND),
        (
            &world.org,
            "/api/vendors/a/merge/a",
            StatusCode::BAD_REQUEST,
        ),
    ] {
        assert_eq!(world.ask("GET", path, org, Value::Null).await.0, expected);
        let body = json!({"version": ""});
        assert_eq!(world.ask("POST", path, org, body).await.0, expected);
    }
}

#[tokio::test]
async fn the_register_source_stays_with_its_values() {
    type Expected = Option<(&'static str, bool, bool)>;
    // The register entry of each vendor, the chosen sides, and the entry with what it is shown for.
    let cases: [(&str, &str, &str, &str, Expected); 6] = [
        ("1", "", "keep", "duplicate", Some(("1", true, false))),
        ("1", "", "duplicate", "keep", Some(("1", false, true))),
        ("1", "", "duplicate", "duplicate", None),
        ("1", "2", "duplicate", "duplicate", Some(("2", true, true))),
        ("1", "1", "keep", "duplicate", Some(("1", true, true))),
        ("1", "2", "keep", "duplicate", None),
    ];
    for (a_entry, b_entry, name, address, expected) in cases {
        let world = Merge::new(|a, b| {
            for (vendor, entry, street, day) in [(a, a_entry, "Linz", 2), (b, b_entry, "Wien", 1)] {
                vendor.profile.postal_address = street.into();
                vendor.register_source = (!entry.is_empty())
                    .then(|| source(entry, Some(&vendor.name), Some(street), day));
            }
        });
        let choices = json!({"name": name, "postal_address": address});
        let (status, merged) = world.merge(choices, json!({})).await;
        if (a_entry, b_entry, name) == ("1", "2", "keep") {
            assert_eq!(status, StatusCode::BAD_REQUEST);
            continue;
        }
        assert_eq!(status, StatusCode::OK, "{merged}");
        let vendor = world.store.read(|state| state.vendors[0].clone());
        let shown = vendor.register_source.as_ref();
        let shown = shown.map(|s| (s.id.as_str(), s.name.is_some(), s.postal_address.is_some()));
        assert_eq!(shown, expected);
        assert!(vendor.changed_register_fields().is_empty());
        if a_entry == b_entry {
            let earlier = source("", None, None, 1).retrieved_at;
            assert_eq!(vendor.register_source.unwrap().retrieved_at, earlier);
        }
    }
}

#[tokio::test]
async fn umlauts_ignore_case_and_an_invoice_on_its_way_finds_the_vendor() {
    let world = Merge::new(|a, b| {
        (a.name, b.name) = ("Müller GmbH".into(), "MÜLLER GmbH".into());
        (a.acceptance, b.acceptance) = (Acceptance::AutoAccepted, Acceptance::AutoAccepted);
        a.profile.iban = "AT611904300234573201".into();
        b.profile.iban = "DE89370400440532013000".into();
    });
    world.add("waiting", "a", "pending");
    for (name, id) in [("Müller GMBH", "a"), ("MÜLLER GMBH", "b")] {
        let found = world.store.vendor_for(&world.org, name, None);
        assert_eq!(found.unwrap().id, id, "They are still two vendors");
    }
    let choices = json!({"name": "keep", "bank": "duplicate"});
    let (status, merged) = world.merge(choices, json!({})).await;
    assert_eq!(status, StatusCode::OK, "{merged}");
    let found = world.store.vendor_for(&world.org, "MÜLLER GMBH", None);
    let found = found.unwrap();
    assert_eq!(found.id, "a");
    let ibans = ["DE89370400440532013000", "AT611904300234573201"];
    assert!(found.profile.ibans().eq(ibans), "both stay known");
    let mut late = world.store.read(|state| {
        let doc = state.documents[0].clone();
        // Another IBAN counts now, so Auto Accept must not go on by itself.
        let check = doc.email.as_ref().unwrap().check.as_ref();
        assert!(!check.unwrap().auto_accept);
        doc
    });
    (late.id, late.email) = ("late".into(), None);
    (late.vendor_id, late.vendor) = (Some("b".into()), "MÜLLER GmbH".into());
    let saved = world.store.store_document(late, b"pdf").ok().unwrap();
    assert_eq!(
        (saved.vendor_id.as_deref(), saved.vendor.as_str()),
        (Some("a"), "Müller GmbH")
    );
}

#[tokio::test]
async fn a_chosen_rhythm_survives_the_merge() {
    use crate::missing_invoices::Rhythm;
    let world = Merge::new(|_, _| {});
    let edit = |rhythm: &'static str, seen: &'static str| json!({"rhythm": rhythm, "expected": {"rhythm": seen}});
    let path = "/api/vendors/b";
    let change = |body| world.ask("PATCH", path, &world.org, body);
    let (status, _) = change(edit("quarterly", "automatic")).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = change(edit("off", "automatic")).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, merged) = world.merge(json!({"name": "keep"}), json!({})).await;
    assert_eq!(status, StatusCode::OK, "{merged}");
    let rhythm = world.store.read(|state| state.vendors[0].rhythm);
    assert_eq!(rhythm, Rhythm::Quarterly);
}

#[tokio::test]
async fn different_usual_ways_of_payment_need_a_decision() {
    use crate::invoice_details::PaymentMethod::{DirectDebit, Transfer};
    let world = Merge::new(|a, b| {
        a.usual_payment = Some(Transfer);
        b.usual_payment = Some(DirectDebit);
    });
    let review = world.review().await;
    let differences = review["differences"].as_array().unwrap();
    let usual = differences.iter().find(|d| d["field"] == "usual_payment");
    assert_eq!(usual.unwrap()["fuller"], Value::Null);
    let (status, _) = world.merge(json!({"name": "keep"}), json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let choices = json!({"name": "keep", "usual_payment": "duplicate"});
    let (status, merged) = world.merge(choices, json!({})).await;
    assert_eq!(status, StatusCode::OK, "{merged}");
    assert_eq!(merged["vendor"]["usual_payment"], "direct_debit");
}
