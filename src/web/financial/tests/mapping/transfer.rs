use super::*;
use sha2::{Digest, Sha256};

const TRANSFERS: &str = "/api/erp-transfers";

fn worker(fixture: &Fixture) -> tokio::task::JoinHandle<()> {
    tokio::spawn(crate::financial::transfer::run(fixture.store.clone()))
}

fn plan(operation: Operation, status: u16, commit: bool) -> ResponsePlan {
    ResponsePlan {
        operation,
        status,
        commit,
        retry_after: None,
        gate: None,
    }
}

fn save_pdf(fixture: &Fixture, id: &str, bytes: &[u8]) {
    let file = format!("{id}.pdf");
    std::fs::write(fixture.store.pdf_path(&file), bytes).unwrap();
    let digest = crate::store::hex(&Sha256::digest(bytes));
    fixture
        .store
        .update_documents(|state| {
            let doc = state.documents.iter_mut().find(|doc| doc.id == id).unwrap();
            doc.pdf_file = file;
            doc.pdf_sha256 = digest;
        })
        .unwrap();
}

async fn token(world: &World, id: &str) -> String {
    let (status, reply) = world.try_preview(&[id]).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    reply["invoices"][0]["transfer_token"]
        .as_str()
        .unwrap_or_else(|| panic!("{reply}"))
        .into()
}

async fn enqueue(fixture: &Fixture, token: &str) -> Value {
    let (status, value) = fixture
        .call("POST", TRANSFERS, json!({"tokens": [token]}))
        .await;
    assert_eq!(status, StatusCode::OK, "{value}");
    value[0].clone()
}

async fn wait_for<T>(mut sample: impl FnMut() -> Option<T>) -> T {
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if let Some(result) = sample() {
                return result;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("wait for mock ERP")
}

async fn status(fixture: &Fixture, id: &str, filter: impl Fn(&Value) -> bool) -> Value {
    let path = format!("{TRANSFERS}/{id}");
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let (code, response) = fixture.call("GET", &path, Value::Null).await;
            assert_eq!(code, StatusCode::OK, "{response}");
            if filter(&response) {
                return response;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("wait for ERP transfer state")
}

fn make_due(fixture: &Fixture, id: &str) {
    fixture
        .store
        .db
        .lock()
        .unwrap()
        .execute(
            "UPDATE erp_transfers SET due=0 WHERE document=?1 AND due IS NOT NULL",
            [id],
        )
        .unwrap();
    fixture.store.erp_wanted.notify_one();
}

async fn a_ready_invoice(world: &World, id: &str) -> String {
    world.map_vendor().await;
    world.invoice(id, &[]);
    save_pdf(&world.fixture, id, b"%PDF-1.7 original invoice");
    token(world, id).await
}

#[tokio::test]
async fn simultaneous_confirmations_reuse_one_transfer_and_save_the_draft_and_original() {
    let world = World::new().await;
    let id = "accepted-invoice";
    let token = a_ready_invoice(&world, id).await;
    let another_preview = self::token(&world, id).await;
    assert_eq!(world.books().drafts.len(), 0);
    assert_eq!(
        world
            .fixture
            .call_as("other-org", "POST", TRANSFERS, json!({"tokens": [token]}))
            .await
            .0,
        StatusCode::CONFLICT
    );
    let (first, second) = tokio::join!(
        enqueue(&world.fixture, &token),
        enqueue(&world.fixture, &another_preview)
    );
    assert_eq!(first["id"], second["id"]);
    assert_eq!(
        world
            .fixture
            .call("POST", "/api/documents/purge", json!({"ids": [id]}))
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        world
            .fixture
            .call(
                "DELETE",
                &format!("/api/orgs/{}", world.fixture.org),
                Value::Null
            )
            .await
            .0,
        StatusCode::CONFLICT
    );
    let _worker = worker(&world.fixture);
    let sent = status(&world.fixture, id, |view| view["phase"] == "complete").await;
    assert_eq!(sent["record"], "sent-1");
    assert_eq!(sent["attachment"], "pdf-1");
    assert!(sent["url"].as_str().unwrap().ends_with("/invoices/sent-1"));
    assert_eq!(enqueue(&world.fixture, &token).await["id"], sent["id"]);
    {
        let books = world.books();
        assert_eq!(books.drafts.len(), 1);
        assert_eq!(books.uploads.len(), 1);
        let upload = books
            .wire
            .iter()
            .find(|wire| wire.operation == Operation::AttachOriginal)
            .unwrap();
        let draft = books
            .wire
            .iter()
            .find(|wire| wire.operation == Operation::UpsertInvoice)
            .unwrap();
        assert_eq!(upload.bytes, b"%PDF-1.7 original invoice");
        assert!(upload.digest.as_deref().unwrap().starts_with("sha-256=:"));
        assert_ne!(upload.key, draft.key);
        let call: Invocation = serde_json::from_slice(&draft.bytes).unwrap();
        let contract::Request::UpsertInvoice(draft) = call.request else {
            panic!("expected draft")
        };
        assert_eq!(draft.total.amount, "1234.56");
        assert!(draft.service_period.is_none());
    }
    let raw: String = world
        .fixture
        .store
        .db
        .lock()
        .unwrap()
        .query_row(
            "SELECT data FROM erp_transfers WHERE id=?1",
            [sent["id"].as_str().unwrap()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&raw).unwrap()["version"]["revision"],
        "saved-revision"
    );
    assert_eq!(
        world
            .fixture
            .call("POST", "/api/documents/purge", json!({"ids": [id]}))
            .await
            .0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn a_restart_recovers_a_committed_draft_then_reuses_the_committed_attachment() {
    let world = World::new().await;
    let id = "restart";
    let token = a_ready_invoice(&world, id).await;
    enqueue(&world.fixture, &token).await;
    let gate = Arc::new(tokio::sync::Notify::new());
    let mut draft = plan(Operation::UpsertInvoice, 200, true);
    draft.gate = Some(gate.clone());
    world
        .books()
        .plans
        .extend([draft, plan(Operation::AttachOriginal, 503, true)]);
    let stopped = worker(&world.fixture);
    wait_for(|| world.books().drafts.values().next().cloned()).await;
    stopped.abort();
    assert!(stopped.await.unwrap_err().is_cancelled());
    gate.notify_one();

    let World { fixture, books, .. } = world;
    let Fixture {
        directory,
        store,
        router,
        org,
        source,
    } = fixture;
    drop(router);
    wait_for(|| (Arc::strong_count(&store) == 1).then_some(())).await;
    let path = store.dir.clone();
    drop(store);
    let store = Arc::new(Store::open(&path).unwrap());
    let (app, _) = App::new(store.clone(), true);
    let fixture = Fixture {
        directory,
        store,
        router: router_with_credentials(app, None, None),
        org,
        source,
    };
    let _resumed = worker(&fixture);
    status(&fixture, id, |view| {
        view["phase"] == "original" && view["retry_at"].is_number()
    })
    .await;
    make_due(&fixture, id);
    status(&fixture, id, |view| view["phase"] == "complete").await;
    let books = books.lock().unwrap();
    assert_eq!(books.drafts.len(), 1);
    assert_eq!(books.uploads.len(), 1);
    let keyed: Vec<_> = books
        .wire
        .iter()
        .filter(|wire| wire.key.is_some())
        .collect();
    assert_eq!(
        keyed.iter().map(|wire| wire.operation).collect::<Vec<_>>(),
        [
            Operation::UpsertInvoice,
            Operation::LookupInvoiceWrite,
            Operation::AttachOriginal
        ]
    );
    assert_eq!(keyed[0].key, keyed[1].key);
}

#[tokio::test]
async fn an_unchanged_draft_and_unlisted_upload_replay_the_same_requests() {
    let world = World::new().await;
    let id = "replay";
    let token = a_ready_invoice(&world, id).await;
    enqueue(&world.fixture, &token).await;
    {
        let mut books = world.books();
        books.unsupported.push(Operation::ReadInvoice);
        books.plans.extend([
            plan(Operation::UpsertInvoice, 503, false),
            plan(Operation::AttachOriginal, 503, true),
        ]);
    }
    let _worker = worker(&world.fixture);
    status(&world.fixture, id, |view| {
        view["phase"] == "draft" && view["retry_at"].is_number()
    })
    .await;
    make_due(&world.fixture, id);
    status(&world.fixture, id, |view| {
        view["phase"] == "original" && view["retry_at"].is_number()
    })
    .await;
    make_due(&world.fixture, id);
    status(&world.fixture, id, |view| view["phase"] == "complete").await;
    let books = world.books();
    let keyed: Vec<_> = books
        .wire
        .iter()
        .filter(|wire| wire.key.is_some())
        .collect();
    assert_eq!(
        keyed.iter().map(|wire| wire.operation).collect::<Vec<_>>(),
        [
            Operation::UpsertInvoice,
            Operation::LookupInvoiceWrite,
            Operation::UpsertInvoice,
            Operation::AttachOriginal,
            Operation::AttachOriginal
        ]
    );
    assert_eq!(keyed[0].key, keyed[1].key);
    assert_eq!(keyed[0].key, keyed[2].key);
    assert_eq!(keyed[0].bytes, keyed[2].bytes);
    assert_eq!(keyed[3].key, keyed[4].key);
    assert_eq!(keyed[3].bytes, keyed[4].bytes);
    assert_eq!(books.drafts.len(), 1);
    assert_eq!(books.uploads.len(), 1);
}

#[tokio::test]
async fn retagging_an_uncertain_draft_requires_confirmation_and_a_fresh_preview() {
    let world = World::new().await;
    let id = "retagged";
    let token = a_ready_invoice(&world, id).await;
    let queued = enqueue(&world.fixture, &token).await;
    world
        .books()
        .plans
        .push(plan(Operation::UpsertInvoice, 503, false));
    let _worker = worker(&world.fixture);
    status(&world.fixture, id, |view| view["retry_at"].is_number()).await;
    let changed = world.tag("Reviewed again", None);
    world
        .fixture
        .store
        .update_documents(|state| {
            state
                .documents
                .iter_mut()
                .find(|doc| doc.id == id)
                .unwrap()
                .tags
                .manual
                .push(changed);
        })
        .unwrap();
    make_due(&world.fixture, id);
    status(&world.fixture, id, |view| {
        view["can_confirm_absent"] == true
    })
    .await;
    assert_eq!(
        world
            .books()
            .wire
            .iter()
            .filter(|wire| wire.operation == Operation::UpsertInvoice)
            .count(),
        1
    );
    assert_eq!(
        world
            .fixture
            .call("POST", "/api/documents/purge", json!({"ids": [id]}))
            .await
            .0,
        StatusCode::CONFLICT
    );
    let body = json!({"transfer": queued["id"], "action": "confirm_absent"});
    assert_eq!(
        world
            .fixture
            .call("POST", &format!("{TRANSFERS}/{id}"), body)
            .await
            .0,
        StatusCode::OK
    );
    status(&world.fixture, id, |view| view["phase"] == "stopped").await;
    let new_token = self::token(&world, id).await;
    assert_ne!(
        enqueue(&world.fixture, &new_token).await["id"],
        queued["id"]
    );
    status(&world.fixture, id, |view| view["phase"] == "complete").await;
    let books = world.books();
    let drafts: Vec<_> = books
        .wire
        .iter()
        .filter(|wire| wire.operation == Operation::UpsertInvoice)
        .collect();
    assert_eq!(drafts.len(), 2);
    assert_ne!(drafts[0].key, drafts[1].key);
}

#[tokio::test]
async fn a_rate_limit_defers_retries_and_401_pauses_the_connection() {
    let world = World::new().await;
    let id = "rate-limited";
    let token = a_ready_invoice(&world, id).await;
    let queued = enqueue(&world.fixture, &token).await;
    let mut limited = plan(Operation::UpsertInvoice, 429, false);
    limited.retry_after = Some("90");
    world
        .books()
        .plans
        .extend([limited, plan(Operation::UpsertInvoice, 401, false)]);
    let _worker = worker(&world.fixture);
    let limited = status(&world.fixture, id, |view| view["retry_at"].is_number()).await;
    assert!(limited["retry_at"].as_i64().unwrap() >= chrono::Utc::now().timestamp() + 85);
    assert_eq!(limited["can_retry"], false);
    let retry = json!({"transfer": queued["id"], "action": "retry"});
    let (_, after) = world
        .fixture
        .call("POST", &format!("{TRANSFERS}/{id}"), retry)
        .await;
    assert_eq!(after["retry_at"], limited["retry_at"]);
    make_due(&world.fixture, id);
    status(&world.fixture, id, |view| view["paused"] == true).await;
    assert_eq!(
        world.fixture.overview().await["connection"]["status"],
        "disabled"
    );
    let requests = world.books().wire.len();
    make_due(&world.fixture, id);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(world.books().wire.len(), requests);
    assert_eq!(
        world.fixture.save_credential(json!(SECRET)).await.0,
        StatusCode::OK
    );
    assert_eq!(world.fixture.enable().await.0, StatusCode::OK);
    status(&world.fixture, id, |view| view["phase"] == "complete").await;
    let books = world.books();
    assert!(!books
        .wire
        .iter()
        .any(|wire| wire.operation == Operation::LookupInvoiceWrite));
    let attempts: Vec<_> = books
        .wire
        .iter()
        .filter(|wire| wire.operation == Operation::UpsertInvoice)
        .collect();
    assert_eq!(attempts.len(), 3);
    assert!(attempts
        .iter()
        .all(|wire| wire.key == attempts[0].key && wire.bytes == attempts[0].bytes));
}

#[tokio::test]
async fn a_disabled_connection_leaves_queued_writes_untouched_and_stale_previews_cannot_send() {
    let world = World::new().await;
    let id = "disabled";
    let token = a_ready_invoice(&world, id).await;
    assert_eq!(world.fixture.disable().await.0, StatusCode::OK);
    assert_eq!(
        world
            .fixture
            .call("POST", TRANSFERS, json!({"tokens": [token]}))
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(world.fixture.enable().await.0, StatusCode::OK);
    let stale = self::token(&world, id).await;
    world.edit(id, |doc| doc.invoice_id = "edited".into());
    assert_eq!(
        world
            .fixture
            .call("POST", TRANSFERS, json!({"tokens": [stale]}))
            .await
            .0,
        StatusCode::CONFLICT
    );
    let fresh = self::token(&world, id).await;
    enqueue(&world.fixture, &fresh).await;
    assert_eq!(world.fixture.disable().await.0, StatusCode::OK);
    let before = world.books().wire.len();
    let _worker = worker(&world.fixture);
    status(&world.fixture, id, |view| view["paused"] == true).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(world.books().wire.len(), before);
    assert_eq!(world.fixture.enable().await.0, StatusCode::OK);
    status(&world.fixture, id, |view| view["phase"] == "complete").await;
}

#[tokio::test]
async fn a_slow_transfer_serializes_its_connection_and_leaves_another_connection_free() {
    let world = World::new().await;
    let first = a_ready_invoice(&world, "slow").await;
    world.invoice("same-connection", &[]);
    save_pdf(
        &world.fixture,
        "same-connection",
        b"%PDF-1.7 second invoice",
    );
    let second = token(&world, "same-connection").await;

    let fixture = &world.fixture;
    let other = "other-org";
    let origin = address(&world.service);
    let definition =
        json!({"revision": null, "origin": origin, "company": "Other", "package": "mock-erp"});
    let (status_code, overview) = fixture.call_as(other, "PUT", PATH, definition).await;
    assert_eq!(status_code, StatusCode::OK, "{overview}");
    let credential = json!({"revision": overview["connection"]["revision"], "credential": SECRET});
    let (status_code, overview) = fixture
        .call_as(other, "PUT", &format!("{PATH}/credential"), credential)
        .await;
    assert_eq!(status_code, StatusCode::OK, "{overview}");
    let approve = json!({
        "revision": overview["connection"]["revision"],
        "enabled": true, "package_revision": overview["adapters"][0]["package_revision"],
    });
    let (status_code, overview) = fixture
        .call_as(other, "PUT", &format!("{PATH}/enabled"), approve)
        .await;
    assert_eq!(status_code, StatusCode::OK, "{overview}");
    let revision = &overview["connection"]["revision"];
    let vendor = Vendor::new(other, "Acme");
    let vendor_id = vendor.id.clone();
    world.invoice("other-connection", &[]);
    fixture
        .store
        .update_documents(|state| {
            state.vendors.push(vendor);
            let doc = state
                .documents
                .iter_mut()
                .find(|doc| doc.id == "other-connection")
                .unwrap();
            doc.org_id = other.into();
            doc.vendor_id = Some(vendor_id.clone());
        })
        .unwrap();
    save_pdf(fixture, "other-connection", b"%PDF-1.7 other organization");
    let mapping =
        json!({"revision": revision, "subject": "vendor", "id": vendor_id, "target": "V1"});
    assert_eq!(
        fixture
            .call_as(other, "PUT", "/api/erp-mappings", mapping)
            .await
            .0,
        StatusCode::OK
    );
    let (status_code, preview) = fixture
        .call_as(
            other,
            "POST",
            "/api/erp-preview",
            json!({"revision": revision, "ids": ["other-connection"]}),
        )
        .await;
    assert_eq!(status_code, StatusCode::OK, "{preview}");
    let third = &preview["invoices"][0]["transfer_token"];
    assert!(third.is_string(), "{preview}");

    let gate = Arc::new(tokio::sync::Notify::new());
    let mut slow = plan(Operation::AttachOriginal, 200, true);
    slow.gate = Some(gate.clone());
    world.books().plans.push(slow);
    enqueue(fixture, &first).await;
    let _worker = worker(fixture);
    wait_for(|| (!world.books().uploads.is_empty()).then_some(())).await;
    enqueue(fixture, &second).await;
    assert_eq!(
        fixture
            .call_as(other, "POST", TRANSFERS, json!({"tokens": [third]}))
            .await
            .0,
        StatusCode::OK,
    );
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let (code, transfer) = fixture
                .call_as(
                    other,
                    "GET",
                    "/api/erp-transfers/other-connection",
                    Value::Null,
                )
                .await;
            assert_eq!(code, StatusCode::OK, "{transfer}");
            if transfer["phase"] == "complete" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        fixture
            .call("GET", "/api/erp-transfers/slow", Value::Null)
            .await
            .1["phase"],
        "original"
    );
    assert_eq!(
        fixture
            .call("GET", "/api/erp-transfers/same-connection", Value::Null)
            .await
            .1["phase"],
        "draft"
    );
    assert!(!world
        .books()
        .drafts
        .values()
        .any(|draft| draft.document.as_deref() == Some("same-connection")));
    gate.notify_one();
    status(fixture, "slow", |view| view["phase"] == "complete").await;
    status(fixture, "same-connection", |view| {
        view["phase"] == "complete"
    })
    .await;
}

#[tokio::test]
async fn an_http_404_cannot_resolve_an_uncertain_draft_key() {
    let world = World::new().await;
    let id = "changed-endpoint";
    let token = a_ready_invoice(&world, id).await;
    enqueue(&world.fixture, &token).await;
    world.books().plans.extend([
        plan(Operation::UpsertInvoice, 503, false),
        plan(Operation::LookupInvoiceWrite, 404, false),
    ]);
    let _worker = worker(&world.fixture);
    status(&world.fixture, id, |view| view["retry_at"].is_number()).await;
    make_due(&world.fixture, id);
    let review = status(&world.fixture, id, |view| {
        view["can_confirm_absent"] == true
    })
    .await;
    assert_eq!(world.books().drafts.len(), 0);
    assert_eq!(
        world
            .books()
            .wire
            .iter()
            .filter(|wire| wire.operation == Operation::UpsertInvoice)
            .count(),
        1
    );
    // A second false HTTP 404 cannot authorize a fresh key, even after the explicit review action.
    world
        .books()
        .plans
        .push(plan(Operation::LookupInvoiceWrite, 404, false));
    let body = json!({"transfer": review["id"], "action": "confirm_absent"});
    assert_eq!(
        world
            .fixture
            .call("POST", &format!("{TRANSFERS}/{id}"), body)
            .await
            .0,
        StatusCode::OK
    );
    let held = status(&world.fixture, id, |view| {
        view["can_confirm_absent"] == true
    })
    .await;
    assert_eq!(held["phase"], "review_draft");
    assert_eq!(
        world
            .fixture
            .call("POST", "/api/documents/purge", json!({"ids": [id]}))
            .await
            .0,
        StatusCode::CONFLICT
    );
}

#[tokio::test]
async fn an_upgraded_adapter_cannot_replay_a_key_with_a_different_endpoint() {
    let world = World::new().await;
    let id = "adapter-changed";
    let token = a_ready_invoice(&world, id).await;
    enqueue(&world.fixture, &token).await;
    world
        .books()
        .plans
        .push(plan(Operation::UpsertInvoice, 503, false));
    let _worker = worker(&world.fixture);
    status(&world.fixture, id, |view| view["retry_at"].is_number()).await;

    let (mut definition, module) = relay();
    definition["version"] = json!("1.1.0");
    for endpoint in definition["endpoints"].as_array_mut().unwrap() {
        if endpoint["operation"] == "upsert_invoice" {
            endpoint["path"] = json!("/api/new-draft");
        }
    }
    world.fixture.publish(&(definition, module));
    let (_, preview) = world
        .fixture
        .call(
            "GET",
            "/api/plugins/mock-erp/preview?operation=update",
            Value::Null,
        )
        .await;
    let update = json!({"version": "1.1.0", "token": preview["token"]});
    let (code, response) = world
        .fixture
        .call("POST", "/api/plugins/mock-erp/update", update)
        .await;
    assert_eq!(code, StatusCode::OK, "{response}");
    assert_eq!(world.fixture.enable().await.0, StatusCode::OK);
    make_due(&world.fixture, id);

    let held = status(&world.fixture, id, |view| view["phase"] == "review_draft").await;
    assert!(held["error"]
        .as_str()
        .unwrap()
        .contains("saved request changed"));
    let books = world.books();
    assert!(books.drafts.is_empty());
    assert_eq!(
        books
            .wire
            .iter()
            .filter(|wire| wire.operation == Operation::UpsertInvoice)
            .count(),
        1,
    );
    assert!(books
        .wire
        .iter()
        .any(|wire| wire.operation == Operation::LookupInvoiceWrite));
}
