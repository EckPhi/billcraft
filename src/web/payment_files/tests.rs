use super::*;
use axum::http::Request;
use tower::ServiceExt;

const ACCOUNT: &str = "AT611904300234573201";
const IBAN: &str = "DE89370400440532013000";

struct Fixture {
    _dir: tempfile::TempDir,
    store: Arc<crate::store::Store>,
    router: Router,
    org: String,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(crate::store::Store::open(dir.path()).unwrap());
        let org = store.org("").id;
        let (app, _) = App::new(store.clone(), true);
        let fixture = Self {
            _dir: dir,
            router: router_with_credentials(app, None, None),
            store,
            org,
        };
        let mut vendor = Vendor::new(&fixture.org, "Example");
        vendor.id = "v".into();
        vendor.profile.iban = IBAN.into();
        fixture.store.update(|state| {
            state.vendors.push(vendor);
            state.organizations[0].payment_accounts = vec![Account {
                iban: ACCOUNT.into(),
                holder: "Kraftwerk".into(),
                version: Default::default(),
            }];
        });
        fixture.invoice("a", "1", json!({}));
        fixture
    }

    /// An accepted invoice of 100 EUR to transfer.
    fn invoice(&self, id: &str, number: &str, details: Value) {
        let mut fields = json!({"payment_method": "transfer"});
        let more = details.as_object().unwrap().clone();
        fields.as_object_mut().unwrap().extend(more);
        let doc = json!({
            "id": id, "org_id": self.org, "type": "invoice", "date": "2026-12-01", "currency": "EUR",
            "vendor": "Example", "vendor_id": "v", "invoice_id": number, "amount": 100.0,
            "status": "accepted", "provider": "scan", "pdf_file": "", "created_at": "2026-12-01T00:00:00Z",
            "invoice_details": {"fields": fields},
            "payment_review": {"revision": 1, "fields": {"payee": "Example", "iban": IBAN, "amount": "100"}},
        });
        let doc = serde_json::from_value(doc).unwrap();
        self.store.add_document(doc, id.as_bytes()).unwrap();
        // Nothing reads the text here, so the checks at the intake would never end.
        self.edit(id, |doc| (doc.type_check, doc.same_invoice) = (None, None));
    }

    fn edit(&self, id: &str, change: impl FnOnce(&mut Document)) {
        self.store.update(|state| {
            let mut docs = state.documents.iter_mut();
            change(docs.find(|doc| doc.id == id).unwrap());
        });
    }

    async fn send(&self, method: &str, path: &str, body: Value) -> (StatusCode, String) {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("X-Org", &self.org)
            .header("Content-Type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await;
        (status, String::from_utf8(bytes.unwrap().into()).unwrap())
    }

    async fn list(&self) -> Value {
        let (status, body) = self.send("GET", "/api/payment-files", Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        serde_json::from_str(&body).unwrap()
    }

    async fn row(&self, id: &str) -> Value {
        let list = self.list().await;
        let rows = list["rows"].as_array().unwrap();
        let row = rows.iter().find(|row| row["id"] == id);
        row.cloned().unwrap_or_default()
    }

    async fn create(&self, items: Value) -> (StatusCode, Value) {
        let day = self.list().await["earliest"].clone();
        let body = json!({"account": ACCOUNT, "execute_on": day, "items": items});
        let (status, body) = self.send("POST", "/api/payment-files", body).await;
        (status, serde_json::from_str(&body).unwrap())
    }

    async fn refused(&self, items: Value) -> String {
        let (status, body) = self.create(items).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        let files = self.store.read(|state| state.payment_files.len());
        assert_eq!(files, 0);
        body["error"].as_str().unwrap().to_owned()
    }
}

fn item(id: &str) -> Value {
    json!({"document": id, "iban": IBAN, "payee": "Example", "amount": "100.00"})
}

fn with(mut item: Value, name: &str, value: impl Into<Value>) -> Value {
    item[name] = value.into();
    item
}

#[tokio::test]
async fn a_file_pays_the_chosen_invoices_once() {
    let fixture = Fixture::new();
    fixture.invoice("b", "2", json!({}));
    let (status, made) = fixture.create(json!([item("a"), item("b")])).await;
    assert_eq!(status, StatusCode::OK, "{made}");
    assert_eq!(made["total"], "200.00");
    let path = format!("/api/payment-files/{}", made["id"].as_str().unwrap());
    let (_, xml) = fixture
        .send("GET", &format!("{path}/xml"), Value::Null)
        .await;
    assert!(xml.contains("<CtrlSum>200.00</CtrlSum>") && xml.contains("<Ustrd>2</Ustrd>"));
    // The same file again, also after a change of the invoice.
    fixture.edit("a", |doc| doc.amount = Some(50.0));
    let (_, again) = fixture
        .send("GET", &format!("{path}/xml"), Value::Null)
        .await;
    assert_eq!(xml, again);

    assert_eq!(fixture.row("a").await["files"][0]["id"], made["id"]);
    let code = fixture.send("GET", "/api/documents/a/payment-code", Value::Null);
    assert!(code.await.1.contains("is in a payment file from"));
    // It does not count as a payment.
    assert_eq!(fixture.row("a").await["status"], "unknown");
    let (status, error) = fixture.create(json!([item("a")])).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(error["error"].as_str().unwrap().contains("already in"));
    // The same invoice in another document.
    fixture.invoice("copy", "0-2", json!({}));
    fixture.edit("copy", |doc| doc.invoice_id = " 2".into());
    assert_eq!(fixture.row("copy").await["files"][0]["id"], made["id"]);
    let known = with(item("a"), "files", json!([made["id"]]));
    assert_eq!(
        fixture.create(json!([known.clone()])).await.0,
        StatusCode::OK
    );
    // A newer file that the person has not seen.
    assert_eq!(fixture.create(json!([known])).await.0, StatusCode::CONFLICT);

    let back = format!("{path}/take-back");
    let (status, _) = fixture.send("POST", &back, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fixture.row("b").await["files"], json!([]));
    let (status, _) = fixture
        .send("GET", &format!("{path}/xml"), Value::Null)
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(fixture.create(json!([item("b")])).await.0, StatusCode::OK);
}

#[tokio::test]
async fn only_what_the_person_saw_gets_into_a_file() {
    let fixture = Fixture::new();
    for (name, value) in [("iban", ACCOUNT), ("payee", "Other"), ("amount", "99.00")] {
        let error = fixture.refused(json!([with(item("a"), name, value)])).await;
        assert!(error.contains("changed"), "{error}");
    }
    assert!(fixture
        .refused(json!([item("x")]))
        .await
        .contains("changed"));
    let twice = fixture.refused(json!([item("a"), item("a")])).await;
    assert!(twice.contains("Another invoice"), "{twice}");
}

#[tokio::test]
async fn an_unclear_account_never_gets_into_a_file() {
    let fixture = Fixture::new();
    let save = |iban: &str| {
        let iban = iban.to_owned();
        fixture
            .store
            .update(|state| state.vendors[0].profile.iban = iban);
    };
    // The vendor has another one.
    save("AT483200000012345864");
    let row = fixture.row("a").await;
    assert!(row["problems"].to_string().contains("saved for Example"));
    assert!(row["transfer"].is_null());
    assert!(fixture
        .refused(json!([item("a")]))
        .await
        .contains("saved for"));
    // Nothing to compare with: a person has to look at it.
    save("");
    let warning = fixture.row("a").await["notes"][0].clone();
    assert_eq!(warning["check"], true);
    assert!(fixture
        .refused(json!([item("a")]))
        .await
        .contains("changed"));
    save(IBAN);
    assert_eq!(fixture.row("a").await["notes"], json!([]));
    fixture.edit("a", |doc| doc.payment_review = None);
    let row = fixture.row("a").await;
    assert!(row["problems"].to_string().contains("not confirmed"));
    assert!(fixture
        .refused(json!([item("a")]))
        .await
        .contains("not confirmed"));
}

#[tokio::test]
async fn only_invoices_to_transfer_are_listed() {
    let fixture = Fixture::new();
    fixture.invoice("debit", "2", json!({"payment_method": "direct_debit"}));
    fixture.invoice("paid", "3", json!({"payment_method": "paid"}));
    fixture.invoice("credit", "4", json!({}));
    fixture.edit("credit", |doc| doc.doc_type = "refund".into());
    fixture.invoice("inbox", "5", json!({}));
    fixture.edit("inbox", |doc| doc.status = DocStatus::Pending);
    fixture.invoice("open", "6", json!({"payment_method": null}));
    fixture.invoice("old", "7", json!({"payment_method": null}));
    fixture.edit("old", |doc| doc.payment_review = None);
    fixture.invoice("late", "8", json!({"due_date": "2026-12-20"}));
    fixture.invoice("later", "9", json!({"due_date": "2026-12-24"}));
    let list = fixture.list().await;
    let rows = list["rows"].as_array().unwrap();
    let ids: Vec<_> = rows.iter().map(|row| row["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["late", "later", "a", "open"]);
    assert_eq!(list["undecided"], 1);
    assert!(rows[3]["problems"]
        .to_string()
        .contains("how this invoice is paid"));
    assert!(fixture
        .refused(json!([item("debit")]))
        .await
        .contains("direct debit"));
}

#[tokio::test]
async fn a_cash_discount_counts_until_its_last_day() {
    let fixture = Fixture::new();
    let first = fixture.list().await["earliest"]
        .as_str()
        .unwrap()
        .to_owned();
    fixture.invoice(
        "b",
        "2",
        json!({"due_date": "2099-01-01", "discount": "3%", "discount_date": first}),
    );
    let row = fixture.row("b").await;
    assert_eq!(
        row["discount"],
        json!({"amount": "97.00", "until": first, "text": "3%"})
    );
    assert_eq!(row["deadline"], first);
    let reduced = with(with(item("b"), "discount", true), "amount", "97.00");
    let (status, made) = fixture.create(json!([reduced])).await;
    assert_eq!((status, &made["total"]), (StatusCode::OK, &json!("97.00")));

    let late = json!({"discount": "3%", "discount_date": "2026-12-02"});
    fixture.invoice("late", "3", late);
    let reduced = with(with(item("late"), "discount", true), "amount", "97.00");
    let (status, error) = fixture.create(json!([reduced])).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(error["error"].as_str().unwrap().contains("execution date"));
    // A part was paid before, or something was added.
    fixture.edit("late", |doc| doc.amount = Some(150.0));
    let row = fixture.row("late").await;
    assert!(
        row["discount"].is_null() && row["notes"].to_string().contains("not the invoice total")
    );
}

#[tokio::test]
async fn the_account_and_the_day_have_to_be_right() {
    let fixture = Fixture::new();
    let send = |account: &str, day: &str| {
        let body = json!({"account": account, "execute_on": day, "items": [item("a")]});
        fixture.send("POST", "/api/payment-files", body)
    };
    assert_eq!(send(ACCOUNT, "2026-01-05").await.0, StatusCode::BAD_REQUEST);
    let day = fixture.list().await["earliest"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(send(IBAN, &day).await.0, StatusCode::BAD_REQUEST);
    let accounts = json!({"accounts": [{"iban": "at48 3200 0000 1234 5864", "holder": "Kraftwerk", "version": "pain.001.001.03"}]});
    let path = "/api/payment-files/accounts";
    let (status, body) = fixture.send("PUT", path, accounts).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(send("AT483200000012345864", &day).await.0, StatusCode::OK);
    let wrong = json!({"accounts": [{"iban": "AT00", "holder": "Kraftwerk"}]});
    assert_eq!(
        fixture.send("PUT", path, wrong).await.0,
        StatusCode::BAD_REQUEST
    );
}
