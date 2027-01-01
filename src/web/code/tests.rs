use super::*;
use axum::http::Request;
use tower::ServiceExt;

const IBAN: &str = "AT611904300234573201";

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
        let doc = json!({
            "id": "mine", "org_id": org, "type": "invoice", "date": "2026-12-01", "currency": "EUR",
            "provider": "scan", "pdf_file": "", "created_at": "2026-12-01T00:00:00Z",
            "payment_review": {"revision": 1, "fields": {
                "payee": "Example", "iban": "AT61 1904 3002 3457 3201", "amount": "15",
                "reference": "TEST-001",
            }},
        });
        let doc = serde_json::from_value(doc).unwrap();
        store.add_document(doc, b"%PDF-1.7 mine").unwrap();
        // Nothing reads the text here, so the checks at the intake would never end.
        store.update(|state| {
            let doc = &mut state.documents[0];
            (doc.type_check, doc.same_invoice) = (None, None);
        });
        let (app, _) = App::new(store.clone(), true);
        Self {
            _dir: dir,
            router: router_with_credentials(app, None, None),
            store,
            org,
        }
    }

    fn edit(&self, change: impl FnOnce(&mut Document)) {
        self.store.update(|state| change(&mut state.documents[0]));
    }

    async fn code(&self) -> Value {
        let (status, body) = self.code_for(&self.org).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    }

    async fn code_for(&self, org: &str) -> (StatusCode, Value) {
        let request = Request::get("/api/documents/mine/payment-code")
            .header("X-Org", org)
            .body(Body::empty())
            .unwrap();
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await;
        (status, serde_json::from_slice(&bytes.unwrap()).unwrap())
    }

    /// The reasons why there is no code.
    async fn refused(&self) -> String {
        let body = self.code().await;
        assert!(
            body["image"].is_null() && body["transfer"].is_null(),
            "{body}"
        );
        let problems = body["problems"].as_array().unwrap();
        assert!(!problems.is_empty(), "{body}");
        Value::from(problems.clone()).to_string()
    }
}

#[tokio::test]
async fn a_confirmed_account_gets_a_code_with_the_saved_values() {
    let fixture = Fixture::new();
    let body = fixture.code().await;
    assert_eq!(body["problems"], json!([]));
    let image = body["image"].as_str().unwrap();
    assert!(image.starts_with("data:image/svg+xml;base64,"));
    let expected = json!({
        "payee": "Example", "iban": IBAN, "bic": null, "amount": "15.00",
        "reference": "TEST-001", "remittance": null,
    });
    assert_eq!(body["transfer"], expected);
    // Without an ERP, nobody knows whether it is paid.
    assert_eq!(
        (&body["status"], &body["doubt"]),
        (&json!("unknown"), &Value::Null)
    );

    let mut other = fixture.store.org("");
    other.id = "other".into();
    fixture
        .store
        .update(|state| state.organizations.push(other));
    assert_eq!(fixture.code_for("other").await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn notes_say_what_the_code_leaves_out() {
    let fixture = Fixture::new();
    let set = |name: &'static str, value: Option<&str>| {
        let value = value.map(str::to_owned);
        fixture.edit(|doc| {
            let review = doc.payment_review.as_mut().unwrap();
            review.fields.insert(name.into(), value);
        });
    };
    let notes = fixture.code().await["notes"].to_string();
    assert!(notes.contains("could not compare") && !notes.contains("only one"));
    set("remittance", Some("Invoice 7"));
    assert!(fixture.code().await["notes"]
        .to_string()
        .contains("only one"));
    set("remittance", None);
    set("reference", None);
    assert!(fixture.code().await["notes"]
        .to_string()
        .contains("No reference"));
}

#[tokio::test]
async fn an_account_that_is_not_the_vendors_gets_no_code() {
    let fixture = Fixture::new();
    let mut vendor = crate::model::Vendor::new(&fixture.org, "Example");
    vendor.id = "v".into();
    vendor.profile.iban = "DE89370400440532013000".into();
    fixture.store.update(|state| {
        state.vendors.push(vendor);
        state.documents[0].vendor_id = Some("v".into());
    });
    assert!(fixture.refused().await.contains("saved for Example"));
    let save = |iban: &str| {
        let iban = iban.to_owned();
        fixture
            .store
            .update(|state| state.vendors[0].profile.iban = iban);
    };
    save(IBAN);
    let body = fixture.code().await;
    assert_eq!(
        (&body["problems"], &body["notes"]),
        (&json!([]), &json!([]))
    );
    // Each saved account of the vendor will do.
    save("DE89370400440532013000");
    fixture.store.update(|state| {
        let account = crate::model::BankAccount {
            iban: IBAN.into(),
            bic: String::new(),
        };
        state.vendors[0].profile.add_account(account);
    });
    assert_eq!(fixture.code().await["problems"], json!([]));
    fixture
        .store
        .update(|state| state.vendors[0].profile.other_accounts.clear());
    save("");
    assert_eq!(fixture.code().await["problems"], json!([]));
}

#[tokio::test]
async fn a_direct_debit_that_only_text_recognition_read_is_noted() {
    let fixture = Fixture::new();
    let notes = || async { fixture.code().await["notes"].to_string() };
    assert!(!notes().await.contains("direct debit"));
    let mut analysis = crate::payment::Analysis {
        classification: "ordinary_invoice".into(),
        pages: 1,
        partial: false,
        model: "test".into(),
        instructions: vec![],
        qr_locations: vec![],
        invoice: Default::default(),
        detailed_invoice: Default::default(),
        warnings: vec![],
    };
    let notice = json!({"page": 1, "quote": "Der Betrag wird eingezogen", "region": null});
    let notice = serde_json::from_value(notice).unwrap();
    analysis.detailed_invoice.collection_notices.push(notice);
    let doc = fixture.store.read(|state| state.documents[0].clone());
    let setup = fixture.store.ocr_setup(&fixture.org).unwrap().unwrap();
    let fingerprint = setup.settings.fingerprint();
    let store = &fixture.store;
    store
        .save_payment_analysis(&fixture.org, &doc.pdf_sha256, &fingerprint, &analysis)
        .unwrap();
    assert!(notes().await.contains("direct debit"));
}

#[tokio::test]
async fn only_an_invoice_that_nobody_questions_gets_a_code() {
    use crate::type_check::TypeCheck;
    let fixture = Fixture::new();
    fixture.edit(|doc| doc.doc_type = "refund".into());
    assert!(fixture.refused().await.contains("credit note"));
    fixture.edit(|doc| doc.doc_type = "other".into());
    assert!(fixture.refused().await.contains("not an invoice"));
    let asked = json!({"state": "asked", "signs": []});
    let asked: TypeCheck = serde_json::from_value(asked).unwrap();
    fixture.edit(|doc| (doc.doc_type, doc.type_check) = ("invoice".into(), Some(asked)));
    assert!(fixture.refused().await.contains("credit note?"));
    // Both copies could be paid.
    let same = serde_json::from_value(json!({"with": ["other"]})).unwrap();
    fixture.edit(|doc| (doc.type_check, doc.same_invoice) = (None, Some(same)));
    assert!(fixture.refused().await.contains("same invoice"));
    // The question is only saved in the later document.
    let mut later = fixture.store.read(|state| state.documents[0].clone());
    later.id = "other".into();
    later.same_invoice = serde_json::from_value(json!({"with": ["mine"]})).unwrap();
    fixture.edit(|doc| doc.same_invoice = None);
    fixture.store.update(|state| state.documents.push(later));
    assert!(fixture.refused().await.contains("same invoice"));
    fixture
        .store
        .update(|state| state.documents[1].deleted_at = Some(Utc::now()));
    assert_eq!(fixture.code().await["problems"], json!([]));
    fixture.edit(|doc| (doc.status, doc.same_invoice) = (DocStatus::Ignored, None));
    assert!(fixture.refused().await.contains("ignored"));
    fixture.edit(|doc| (doc.status, doc.payment_review) = (DocStatus::Pending, None));
    assert!(fixture.refused().await.contains("not confirmed"));
}

#[tokio::test]
async fn an_invoice_that_nobody_transfers_gets_no_code() {
    use crate::invoice_details::Field;
    let fixture = Fixture::new();
    let save = |method: &str| {
        let method = Some(method.to_owned());
        fixture.edit(|doc| {
            let fields = &mut doc.invoice_details.fields;
            fields.insert(Field::PaymentMethod, method);
        });
    };
    save("direct_debit");
    assert!(fixture.refused().await.contains("direct debit"));
    save("paid");
    assert!(fixture.refused().await.contains("already paid"));
    save("transfer");
    assert_eq!(fixture.code().await["problems"], json!([]));
}

#[tokio::test]
async fn without_a_saved_payee_the_code_has_the_vendor() {
    let fixture = Fixture::new();
    fixture.edit(|doc| {
        let review = doc.payment_review.as_mut().unwrap();
        review.fields.remove("payee");
    });
    assert!(fixture.refused().await.contains("payee is missing"));
    let org = fixture.org.clone();
    let vendor = fixture.store.vendor_for(&org, "Seller GmbH", None).unwrap();
    fixture.edit(|doc| (doc.vendor_id, doc.vendor) = (Some(vendor.id), vendor.name));
    let body = fixture.code().await;
    assert_eq!(body["transfer"]["payee"], "Seller GmbH");
    assert!(body["notes"].to_string().contains("name of the vendor"));
    let same = json!({"accounts": [{"iban": IBAN, "payee": "SELLER Ges.m.b.H."}]});
    fixture.edit(|doc| doc.invoice_details = serde_json::from_value(same).unwrap());
    assert_eq!(fixture.code().await["transfer"]["payee"], "Seller GmbH");
    // Somebody else gets the money, or a person left the payee empty.
    let named = json!({"accounts": [{"iban": IBAN, "payee": "Nordfactor Bank AG"}]});
    fixture.edit(|doc| doc.invoice_details = serde_json::from_value(named).unwrap());
    assert!(fixture.refused().await.contains("payee is missing"));
    fixture.edit(|doc| {
        doc.invoice_details = Default::default();
        let review = doc.payment_review.as_mut().unwrap();
        review.fields.insert("payee".into(), None);
    });
    assert!(fixture.refused().await.contains("payee is missing"));
}
