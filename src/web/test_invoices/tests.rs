use super::*;
use crate::model::Integration;
use crate::pdf_text::{extract, Limits, Tools};
use crate::store::Store;
use tower::ServiceExt;

struct World {
    _directory: tempfile::TempDir,
    app: Arc<App>,
    router: Router,
    org: String,
    id: String,
}

impl World {
    async fn new(config: Value) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(directory.path()).unwrap());
        let (app, _) = App::new(store.clone(), true);
        let mut world = Self {
            _directory: directory,
            router: router_with_credentials(app.clone(), None, None),
            org: store.org("").id,
            app,
            id: String::new(),
        };
        let body = json!({"kind": "test", "config": config});
        let (status, made) = world.call("POST", "/api/integrations", body).await;
        assert_eq!(status, StatusCode::OK, "{made}");
        assert_eq!(made["name"], "Test invoices");
        // The schedule must not make invoices that nobody asked for.
        assert_eq!(made["in_run_all"], false);
        world.id = made["id"].as_str().unwrap().into();
        world
    }

    async fn call(&self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let request = axum::http::Request::builder()
            .method(method)
            .uri(path)
            .header("x-org", &self.org)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 22).await;
        let value = serde_json::from_slice(&bytes.unwrap()).unwrap_or(Value::Null);
        (status, value)
    }

    fn path(&self) -> String {
        format!("/api/integrations/{}/test-invoices", self.id)
    }

    fn run(&self) -> usize {
        let find = |i: &&Integration| i.id == self.id;
        let read = |s: &crate::model::State| s.integrations.iter().find(find).cloned();
        let integration = self.app.store.read(read).unwrap();
        let outcome = crate::test_invoices::run(&self.app, &integration, "run");
        assert_eq!(outcome.status, "success", "{}", outcome.message);
        outcome.new
    }

    fn docs(&self) -> Vec<Document> {
        self.app.store.read(|s| s.documents.clone())
    }

    async fn configure(&self, config: Value) {
        let path = format!("/api/integrations/{}", self.id);
        let (status, saved) = self.call("PATCH", &path, json!({"config": config})).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
    }
}

#[tokio::test]
async fn test_invoices_stay_until_a_person_allows_more() {
    let world = World::new(json!({"arrival": "accepted", "count": 4})).await;
    assert_eq!(world.run(), 4);
    let docs = world.docs();
    assert!(docs.iter().any(|doc| doc.doc_type == "refund"));
    let destination = json!({
        "id": "folder", "org_id": world.org, "type": "billcraft-folder", "enabled": true,
        "created_at": Utc::now(),
    });
    let destination: Destination = serde_json::from_value(destination).unwrap();
    world.app.store.update(|s| {
        s.destinations.push(destination.clone());
    });
    let sendable = || {
        let docs = world.docs();
        let applies = |doc: &&Document| crate::export::applies(doc, &destination, true);
        docs.iter().filter(applies).count()
    };
    assert_eq!(sendable(), 0);
    let ids: Vec<_> = docs.iter().map(|doc| doc.id.clone()).collect();
    let path = "/api/documents/export-validation";
    let (status, report) = world.call("POST", path, json!({"ids": ids})).await;
    assert_eq!(status, StatusCode::OK, "{report}");
    assert_eq!(report["blocked"].as_array().unwrap().len(), 4, "{report}");
    let (_, listed) = world.call("GET", "/api/v1/invoices", Value::Null).await;
    assert_eq!(listed["items"], json!([]), "{listed}");

    world.configure(json!({"allow_export": true})).await;
    assert_eq!(sendable(), 4);
    let (_, listed) = world.call("GET", "/api/v1/invoices", Value::Null).await;
    assert_eq!(listed["items"].as_array().unwrap().len(), 4, "{listed}");
    world.configure(json!({"allow_export": false})).await;
    assert_eq!(sendable(), 0);

    // Nobody can take the permission back once the integration is gone.
    world.configure(json!({"allow_export": true})).await;
    let path = format!("/api/integrations/{}", world.id);
    let (status, _) = world.call("DELETE", &path, Value::Null).await;
    assert_eq!((status, sendable()), (StatusCode::OK, 0));
    assert_eq!(world.docs().len(), 4);
}

#[tokio::test]
async fn an_unusable_setting_is_refused() {
    let world = World::new(json!({})).await;
    let path = format!("/api/integrations/{}", world.id);
    let body = json!({"config": {"count": 500}});
    let (status, error) = world.call("PATCH", &path, body).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
    assert_eq!(world.run(), 5);
}

#[tokio::test]
async fn deleting_test_invoices_keeps_everything_else() {
    let world = World::new(json!({"arrival": "accepted", "count": 3})).await;
    world.run();
    let store = &world.app.store;
    let own = store.vendor_for(&world.org, "Real vendor", None).unwrap();
    let mut docs = world.docs();
    // A person gave this one to a real vendor.
    let first = docs.remove(0);
    store
        .update_documents(|s| s.documents[0].vendor_id = Some(own.id.clone()))
        .unwrap();
    let mut kept = first.clone();
    (kept.id, kept.provider) = ("kept".into(), "local".into());
    kept.vendor_id = docs[0].vendor_id.clone();
    (kept.integration_id, kept.pdf_file) = (None, String::new());
    assert!(store.store_document(kept, b"%PDF other").is_ok());

    let (status, reply) = world.call("DELETE", &world.path(), Value::Null).await;
    assert_eq!((status, &reply["deleted"]), (StatusCode::OK, &json!(3)));
    assert!(!store.pdf_path(&first.pdf_file).exists());
    let left = world.docs();
    assert_eq!(left.len(), 1);
    let vendors = store.read(|s| s.vendors.clone());
    assert!(vendors.iter().any(|vendor| vendor.id == own.id));
    assert!(vendors
        .iter()
        .any(|vendor| Some(&vendor.id) == left[0].vendor_id.as_ref()));
}

#[tokio::test]
async fn shows_which_values_were_read() {
    let world = World::new(json!({"count": 6, "language": "de"})).await;
    world.run();
    let docs = world.docs();
    assert!(docs
        .iter()
        .all(|doc| doc.status == DocStatus::Pending && doc.vendor.is_empty()));
    let (_, found) = world.call("GET", &world.path(), Value::Null).await;
    let states = |found: &Value| -> Vec<String> {
        let rows = found["invoices"].as_array().unwrap().iter();
        rows.map(|row| row["state"].as_str().unwrap().into())
            .collect()
    };
    assert_eq!(states(&found), ["waiting"; 6]);

    let tools = Tools::from_env();
    if tools.find("pdftotext").is_none() {
        return;
    }
    for doc in &docs {
        let pdf = world.app.store.read_pdf(doc).unwrap();
        let text = extract(&pdf, &tools, &Limits::from_env()).await;
        let store = &world.app.store;
        store
            .save_text(&doc.org_id, &doc.pdf_sha256, &text)
            .unwrap();
    }
    let (_, found) = world.call("GET", &world.path(), Value::Null).await;
    assert_eq!(states(&found), ["read"; 6]);
    for row in found["invoices"].as_array().unwrap() {
        let fields = row["fields"].as_array().unwrap();
        let field = |name: &str| fields.iter().find(|field| field["field"] == name).unwrap();
        for name in ["vendor", "invoice_id", "amount", "type"] {
            assert!(field(name)["expected"].is_string());
        }
        let iban = fields.iter().find(|field| field["field"] == "iban");
        assert!(iban.is_none_or(|iban| iban["correct"] == true), "{row}");
    }
}

#[tokio::test]
async fn others_hear_nothing_about_held_invoices() {
    let world = World::new(json!({"arrival": "accepted", "count": 2})).await;
    world.run();
    let group = json!({
        "id": "g", "org_id": world.org, "name": "Building", "requirement": "error",
        "created_at": Utc::now(),
    });
    let store = &world.app.store;
    store.update(|s| s.tag_groups.push(serde_json::from_value(group).unwrap()));
    let count = |found: anyhow::Result<crate::attention::Overview>| found.unwrap().issues.len();
    let inside = || count(crate::attention::overview(store, &world.org, Utc::now()));
    let outside = || count(crate::attention::outside(store, &world.org, Utc::now()));
    assert_eq!((inside(), outside()), (2, 0));
    world.configure(json!({"allow_export": true})).await;
    assert_eq!((inside(), outside()), (2, 2));
}

#[tokio::test]
async fn documents_of_a_plugin_called_test_are_real() {
    let world = World::new(json!({"arrival": "accepted", "count": 1})).await;
    world.run();
    let store = &world.app.store;
    store
        .update_documents(|s| {
            s.integrations[0].kind = "plugin".into();
            s.integrations[0].plugin_id = "test".into();
            s.documents[0].metadata.clear();
        })
        .unwrap();
    assert!(!crate::test_invoices::held(&world.docs()[0]));
    for method in ["GET", "DELETE"] {
        let (status, _) = world.call(method, &world.path(), Value::Null).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    assert_eq!(world.docs().len(), 1);
}

#[tokio::test]
async fn the_routes_belong_to_one_organization_and_wait_for_the_run() {
    let mut world = World::new(json!({"count": 1})).await;
    world.run();
    let item = json!({
        "integration_id": world.id, "name": "", "status": "collecting", "found": 0, "new": 0,
    });
    let run = json!({
        "id": "r", "started_at": Utc::now(), "mode": "force", "trigger": "manual",
        "new_documents": 0, "items": [item],
    });
    *world.app.current.lock().unwrap() = Some(serde_json::from_value(run).unwrap());
    let (status, _) = world.call("DELETE", &world.path(), Value::Null).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    *world.app.current.lock().unwrap() = None;

    let (status, other) = world
        .call("POST", "/api/orgs", json!({"name": "Other"}))
        .await;
    assert_eq!(status, StatusCode::OK, "{other}");
    let own = std::mem::replace(&mut world.org, other["id"].as_str().unwrap().into());
    assert_ne!(own, world.org);
    for method in ["GET", "DELETE"] {
        let (status, _) = world.call(method, &world.path(), Value::Null).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    assert_eq!(world.docs().len(), 1);
}

#[tokio::test]
async fn the_expensive_invoice_of_a_series_is_noticed() {
    for expensive in [true, false] {
        let world = World::new(json!({
            "arrival": "accepted", "content": "series", "months": 8, "expensive": expensive,
        }))
        .await;
        world.run();
        let found = crate::attention::overview(&world.app.store, &world.org, Utc::now());
        let issues = found.unwrap().issues.into_iter();
        let higher = issues.filter(|issue| issue.kind == crate::attention::Kind::HigherPrice);
        assert_eq!(higher.count(), usize::from(expensive));
        let (_, docs) = world.call("GET", "/api/documents", Value::Null).await;
        let docs = docs.as_array().unwrap().iter();
        let noticed = docs.filter(|doc| doc["price_notice"].is_object());
        assert_eq!(noticed.count(), usize::from(expensive));
        let (_, page) = world.call("GET", "/api/invoices", Value::Null).await;
        let page = page["docs"].as_array().unwrap().iter();
        let noticed = page.filter(|doc| doc["price_notice"].is_object());
        assert_eq!(noticed.count(), usize::from(expensive));
    }
}

#[tokio::test]
async fn a_series_with_a_gap_is_noticed() {
    for (missing, months) in [(true, 12), (false, 12), (true, 4)] {
        let world = World::new(json!({
            "arrival": "accepted", "content": "series", "months": months, "missing": missing,
            "twice": true,
        }))
        .await;
        world.run();
        let store = &world.app.store;
        let found = |overview: anyhow::Result<crate::attention::Overview>| {
            let issues = overview.unwrap().issues.into_iter();
            let late = issues.filter(|issue| issue.kind == crate::attention::Kind::MissingInvoice);
            late.count()
        };
        let inside = crate::attention::overview(store, &world.org, Utc::now());
        assert_eq!(found(inside), usize::from(missing), "{months} months");
        let outside = crate::attention::outside(store, &world.org, Utc::now());
        assert_eq!(found(outside), 0);
    }
}
