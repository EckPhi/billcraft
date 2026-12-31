//! The read API for other programs, with bookings from the mock ERP.
use super::*;
use crate::invoice_details::{Field, TaxField};
use axum::body::Body;
use axum::http::{header, Request};
use tower::ServiceExt;

const INVOICES: &str = "/api/v1/invoices";
const PAYMENTS: &str = "/api/v1/payments";

impl Office {
    fn token(&self, org: &str, scope: &str) -> String {
        let store = &self.world.fixture.store;
        let created = store.create_api_credential("sync", org, vec![scope.into()]);
        created.unwrap().1.expose().to_owned()
    }

    async fn request(&self, token: &str, org: Option<&str>, path: &str) -> (StatusCode, Value) {
        let mut request =
            Request::get(path).header(header::AUTHORIZATION, format!("Bearer {token}"));
        if let Some(org) = org {
            request = request.header("X-Org", org);
        }
        let router = self.world.fixture.router.clone();
        let reply = router.oneshot(request.body(Body::empty()).unwrap()).await;
        let reply = reply.unwrap();
        let status = reply.status();
        let bytes = axum::body::to_bytes(reply.into_body(), 1 << 20).await;
        (status, serde_json::from_slice(&bytes.unwrap()).unwrap())
    }

    async fn read(&self, path: &str) -> Value {
        let token = self.token(&self.world.fixture.org, "finance");
        let (code, reply) = self.request(&token, None, path).await;
        assert_eq!(code, StatusCode::OK, "{path}: {reply}");
        reply
    }

    /// The IDs of the invoices that a filter finds.
    async fn ids(&self, filter: &str) -> Vec<String> {
        let reply = self.read(&format!("{INVOICES}?{filter}")).await;
        let items = reply["items"].as_array().unwrap().iter();
        items
            .map(|row| row["id"].as_str().unwrap().into())
            .collect()
    }
}

fn find<'a>(reply: &'a Value, id: &str) -> &'a Value {
    let mut items = reply["items"].as_array().unwrap().iter();
    items.find(|row| row["id"] == id).unwrap()
}

#[tokio::test]
async fn invoices_and_payments_are_read_without_bank_details() {
    let office = Office::new().await;
    let world = &office.world;
    let paid = office.invoice("a-paid").await;
    let part = office.unpaid("b-part").await;
    office.unpaid("c-late").await;
    world.invoice("d-local", &[]);
    world.settle_in_erp("b-part", "60.00", "0.00");
    // One booking pays two invoices.
    let mut shared = office.ledger.booking("shared", 0, "-140.00");
    shared.booking_date = day(1, 3);
    shared.counterparty = Some("Payee Name".into());
    shared.counterparty_iban = Some("AT611904300234573201".into());
    {
        let mut books = world.books();
        books.allocations = vec![
            office.ledger.allocation("p1", &shared, &paid, "-100.00"),
            office.ledger.allocation("p2", &shared, &part, "-40.00"),
        ];
        books.bookings = vec![shared];
    }
    office.due("c-late", ago(3));
    office.due("b-part", ago(0));
    world.edit("a-paid", |doc| {
        let details = &mut doc.invoice_details;
        for (field, value) in [
            (Field::Total, "120.00"),
            (Field::Subtotal, "100.00"),
            (Field::ServiceStart, "2026-01-01"),
            (Field::ServiceEnd, "2026-01-31"),
        ] {
            details.fields.insert(field, Some(value.into()));
        }
        let line = [(TaxField::Rate, "20"), (TaxField::TaxAmount, "20.00")];
        let line = line.map(|(key, value)| (key, Some(value.into())));
        details.tax_breakdown = Some(vec![line.into()]);
    });
    world.refresh().await;
    office.check().await;
    for (id, status) in [
        ("a-paid", "paid"),
        ("b-part", "partial"),
        ("c-late", "unpaid"),
    ] {
        world.paid(id, status).await;
    }

    let reply = office.read(INVOICES).await;
    assert_eq!(
        (&reply["version"], &reply["next_cursor"]),
        (&json!(1), &Value::Null)
    );
    assert_eq!(reply["bank_data"]["connected"], true);
    assert_eq!(reply["items"].as_array().unwrap().len(), 4);
    let row = find(&reply, "a-paid");
    let euros = |amount: &str| json!({"amount": amount, "currency": "EUR"});
    assert_eq!(row["total"], euros("120.00"));
    assert_eq!(row["net"], euros("100.00"));
    assert_eq!(row["tax"], euros("20.00"));
    assert_eq!(row["tax_lines"][0]["net"], Value::Null);
    assert_eq!(
        row["service_period"],
        json!({"from": "2026-01-01", "through": "2026-01-31"})
    );
    assert_eq!(row["tags"][0]["id"], json!(office.house));
    assert_eq!(row["tags"][0]["group"]["name"], "Cost center");
    assert_eq!(row["erp"]["record"], json!(paid));
    assert_eq!(row["payment"]["last_booking_date"], json!(day(1, 3)));
    assert_eq!(row["payment"]["overdue"], false);
    let row = find(&reply, "b-part");
    assert_eq!(row["payment"]["paid"], euros("40.00"));
    assert_eq!(row["payment"]["remaining"], euros("60.00"));
    // It is only due today.
    assert_eq!(row["payment"]["overdue"], false);
    assert_eq!(find(&reply, "c-late")["payment"]["overdue"], true);
    let row = find(&reply, "d-local");
    assert_eq!((&row["erp"], &row["tax"]), (&Value::Null, &Value::Null));
    assert_eq!(row["payment"]["status"], "unknown");
    assert_eq!(row["payment"]["reason"], "not_linked");

    // Both payments name the same booking, with its whole amount and their own part.
    let payments = office.read(PAYMENTS).await;
    let items = payments["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["booking"], items[1]["booking"]);
    assert_eq!(items[0]["booking"]["amount"], euros("-140.00"));
    let one = office.read(&format!("{PAYMENTS}?invoice=b-part")).await;
    let one = one["items"].as_array().unwrap();
    assert_eq!(one.len(), 1);
    assert_eq!(
        (&one[0]["amount"], &one[0]["paid"]),
        (&euros("-40.00"), &euros("40.00"))
    );
    let connection = office.ledger.scope.connection.clone();
    for secret in [
        "AT6119",
        "Payee",
        "Booking",
        ACCOUNT,
        "Giro",
        "shared",
        &connection,
    ] {
        for text in [reply.to_string(), payments.to_string()] {
            assert!(!text.contains(secret), "{secret}: {text}");
        }
    }

    // The filters.
    let (first, last) = (day(1, 1), day(1, 28));
    for (filter, expected) in [
        (
            "payment_status=unpaid,partial".to_owned(),
            &["b-part", "c-late"][..],
        ),
        ("overdue=true".into(), &["c-late"]),
        (
            format!("booked_from={first}&booked_through={last}"),
            &["a-paid", "b-part"],
        ),
        (format!("booked_through={}", day(2, 1)), &[]),
        (
            "service_from=2026-01-31&service_through=2026-02-28".into(),
            &["a-paid"],
        ),
        ("service_from=2026-02-01".into(), &[]),
        (
            format!("tags={}", office.house),
            &["a-paid", "b-part", "c-late"],
        ),
        (
            format!("tag_group={}&overdue=true", office.group),
            &["c-late"],
        ),
        ("type=refund".into(), &[]),
    ] {
        assert_eq!(office.ids(&filter).await, expected, "{filter}");
    }
    let token = office.token(&world.fixture.org, "finance");
    for wrong in [
        "limit=0",
        "tags=",
        "vendor=",
        "tag_group=",
        "type=invoice,",
        "payment_status=",
        "limit=501",
        "overdu=true",
        "tags=other",
        "tag_group=other",
        "type=bill",
        "payment_status=late",
        "invoice_from=2026-02-01&invoice_through=2026-01-01",
        "invoice_from=yesterday",
    ] {
        let path = format!("{INVOICES}?{wrong}");
        let (code, reply) = office.request(&token, None, &path).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{wrong}: {reply}");
        assert!(reply["error"].is_string());
    }

    for wrong in ["invoice=", "standing=", "standing=late", "invoic=b-part"] {
        let path = format!("{PAYMENTS}?{wrong}");
        let (code, _) = office.request(&token, None, &path).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{wrong}");
    }
    let none = office.read(&format!("{PAYMENTS}?invoice=d-local")).await;
    assert_eq!(none["items"], json!([]));

    // The pages contain everything once, and their revisions do not depend on the check.
    let mut cursor = String::new();
    let mut rows = Vec::new();
    loop {
        let page = office
            .read(&format!("{INVOICES}?limit=2&cursor={cursor}"))
            .await;
        rows.extend(page["items"].as_array().unwrap().clone());
        match page["next_cursor"].as_str() {
            Some(next) => cursor = next.into(),
            None => break,
        }
    }
    assert_eq!(json!(rows), reply["items"]);
    world.edit("d-local", |doc| doc.invoice_id = "corrected".into());
    let later = office.read(INVOICES).await;
    for (id, same) in [("a-paid", true), ("d-local", false)] {
        let revision = |reply: &Value| find(reply, id)["revision"].clone();
        assert_eq!(revision(&reply) == revision(&later), same, "{id}");
    }

    // An undone payment stays visible, and an invoice in the trash is not named any more.
    world.books().allocations[1].status = BankStatus::Retracted;
    world.books().allocations[1].provenance = provenance();
    world.edit("a-paid", |doc| doc.deleted_at = Some(Utc::now()));
    world.refresh().await;
    let undone = office.read(&format!("{PAYMENTS}?standing=retracted")).await;
    assert_eq!(undone["items"][0]["id"], one[0]["id"]);
    let kept = office.read(&format!("{PAYMENTS}?standing=confirmed")).await;
    let kept = kept["items"].as_array().unwrap();
    assert_eq!((kept.len(), &kept[0]["invoice"]), (1, &Value::Null));
}

#[tokio::test]
async fn credit_notes_have_one_sign_and_no_connection_means_unknown() {
    let world = World::new().await;
    for (id, amount) in [("out", -5.0), ("unclear", 50.0)] {
        world.invoice(id, &[]);
        world.edit(id, |doc| doc.amount = Some(amount));
    }
    world.edit("out", |doc| doc.doc_type = "outgoing_credit_note".into());
    world.edit("unclear", |doc| {
        doc.vendor.clear();
        doc.type_check = Some(crate::type_check::TypeCheck::Waiting {
            export: false,
            collected: Some(-50.0),
        });
        let line = [(TaxField::TaxAmount, Some("ten".into()))];
        doc.invoice_details.tax_breakdown = Some(vec![line.into()]);
    });
    world.invoice("note", &[]);
    world.edit("note", |doc| {
        doc.doc_type = "refund".into();
        // A person can leave a row empty.
        doc.invoice_details.tax_breakdown = Some(vec![Default::default()]);
        doc.amount = Some(-12.5);
        doc.currency = None;
    });
    let store = &world.fixture.store;
    let read = || {
        let query = serde_json::from_value(json!({})).unwrap();
        let page = crate::financial::bank::records::invoices(store, &world.fixture.org, query);
        json!(page.ok().unwrap())
    };
    // The bank account is missing first, and then the connection as well.
    for connected in [true, false] {
        if !connected {
            let db = store.db.lock().unwrap();
            db.execute("DELETE FROM erp_connections", []).unwrap();
        }
        let reply = read();
        assert_eq!(
            reply["bank_data"],
            json!({"connected": false, "observed_at": null})
        );
        let unclear = find(&reply, "unclear");
        assert_eq!(unclear["type_confirmed"], false);
        for unknown in [&unclear["tax_lines"], &unclear["vendor"]["name"]] {
            assert_eq!(unknown, &Value::Null);
        }
        let out = find(&reply, "out");
        assert_eq!(
            (&out["total"]["amount"], &out["tax_lines"]),
            (&json!("5"), &Value::Null)
        );
        let row = find(&reply, "note");
        assert_eq!(row["tax_lines"], json!([]));
        assert_eq!(row["type_confirmed"], true);
        assert_eq!(row["total"], json!({"amount": "12.5", "currency": null}));
        assert_eq!(row["payment"]["reason"], "no_bank_data");
        assert_eq!(row["payment"]["overdue"], false);
    }
}

#[tokio::test]
async fn only_the_finance_scope_of_the_organization_reads_them() {
    let office = Office::new().await;
    let own = office.world.fixture.org.clone();
    office.invoice("own").await;
    let other = {
        let store = &office.world.fixture.store;
        store.update(|state| {
            let mut org = state.organizations[0].clone();
            org.id = "other".into();
            state.organizations.push(org);
        });
        "other"
    };
    for path in [INVOICES, PAYMENTS] {
        for scope in ["read", "upload", "collect", "notify"] {
            let token = office.token(&own, scope);
            let (code, _) = office.request(&token, None, path).await;
            assert_eq!(code, StatusCode::FORBIDDEN, "{scope} {path}");
        }
        let token = office.token(other, "finance");
        let (code, _) = office.request(&token, Some(&own), path).await;
        assert_eq!(code, StatusCode::FORBIDDEN);
        let (code, reply) = office.request(&token, None, path).await;
        assert_eq!((code, &reply["items"]), (StatusCode::OK, &json!([])));
    }
    // The new scope gives nothing else, and the earlier one still reads its own list.
    let token = office.token(&own, "finance");
    for path in [
        "/api/invoices",
        "/api/documents/own/pdf",
        "/api/erp-bank",
        "/api/orgs",
    ] {
        let (code, _) = office.request(&token, None, path).await;
        assert_eq!(code, StatusCode::FORBIDDEN, "{path}");
    }
    let token = office.token(&own, "read");
    let (code, reply) = office.request(&token, None, "/api/invoices").await;
    assert_eq!(
        (code, &reply["docs"][0]["id"]),
        (StatusCode::OK, &json!("own"))
    );
    let text = reply.to_string();
    assert!(
        !text.contains("\"payment\"") && !text.contains("booking"),
        "{text}"
    );
}
