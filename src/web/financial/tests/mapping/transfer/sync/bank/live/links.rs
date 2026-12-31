//! People in the ERP link invoices that both sides already have.
use super::*;

impl World {
    async fn allow_links(&self, on: bool) {
        let mut body = self.fixture.revision().await;
        body["links"] = json!(on);
        let path = "/api/erp-connection/requests";
        assert_eq!(self.fixture.call("PUT", path, body).await.0, StatusCode::OK);
    }

    /// An invoice that somebody entered in the ERP.
    async fn by_hand(&self, id: &str, vendor: &str, number: &str) {
        let scope = self.scope().await;
        let record = |kind, id: &str| RecordId {
            scope: scope.clone(),
            account: None,
            kind,
            id: id.into(),
        };
        let invoice = InvoiceSnapshot {
            version: RecordVersion {
                record: record(RecordKind::Invoice, id),
                revision: "1".into(),
            },
            state: InvoiceState::Posted,
            document: None,
            content: InvoiceContent {
                vendor: Some(record(RecordKind::Vendor, vendor)),
                invoice_number: Some(number.into()),
                total: Some(money("1200.00", "EUR")),
                ..Default::default()
            },
            attachments: vec![],
            settlement: None,
            url: None,
        };
        self.books().drafts.insert(id.into(), invoice);
    }

    async fn request(&self, id: &str, kind: &str, input: Value) -> RequestResult {
        let request = ErpRequest {
            id: id.into(),
            kind: kind.into(),
            input,
        };
        let change = batch(&[], &[], &[request]);
        self.books().feed.batches.push(change);
        self.result(id).await
    }

    async fn find(&self, id: &str, input: Value) -> Value {
        let result = self.request(id, "find_unlinked", input).await;
        assert_eq!(result.outcome, RequestOutcome::Done, "{result:?}");
        result.data.unwrap()
    }

    async fn unlinked(&self, id: &str, document: &str) -> Value {
        entry(&self.find(id, json!({})).await, document)
    }

    /// Links what the person saw, and returns the outcome with the reason.
    async fn links(&self, id: &str, seen: &Value, record: &str) -> (RequestOutcome, String) {
        let input = json!({"document": seen["id"], "version": seen["version"], "record": record,
            "revision": "1", "person": "Ada\nExample"});
        let result = self.request(id, "link_invoice", input).await;
        (result.outcome, result.reason.unwrap_or_default())
    }
}

fn entry(found: &Value, document: &str) -> Value {
    let mut entries = found["entries"].as_array().unwrap().iter();
    let entry = entries.find(|entry| entry["id"] == document);
    entry
        .unwrap_or_else(|| panic!("{document}: {found}"))
        .clone()
}

fn records(entry: &Value) -> Vec<(&str, bool)> {
    let matches = entry["matches"].as_array().unwrap().iter();
    let pair = |found: &'_ Value| found["linked"].as_bool().unwrap();
    matches
        .map(|found| (found["record"].as_str().unwrap(), pair(found)))
        .collect()
}

fn refused(reason: &str) -> (RequestOutcome, String) {
    (RequestOutcome::Refused, reason.into())
}

async fn world() -> World {
    let world = World::new().await;
    world.map_vendor().await;
    world
}

#[tokio::test]
async fn every_possible_match_is_listed_and_none_is_chosen() {
    let world = world().await;
    let _live = world.open().await;
    let early = world.request("early", "find_unlinked", json!({})).await;
    assert_eq!(early.outcome, RequestOutcome::NotAllowed);
    world.allow_links(true).await;
    wait_for(|| {
        let books = world.books();
        (books.feed.accepts == ["find_unlinked", "link_invoice"]).then_some(())
    })
    .await;

    for id in ["none", "one", "two"] {
        world.invoice(id, &[]);
    }
    world.by_hand("R1", "V1", "INV-one").await;
    world.by_hand("other-vendor", "V2", "INV-one").await;
    world.by_hand("R2", "V1", "INV-two").await;
    world.by_hand("R3", "V1", " inv-two").await;
    world.edit("one", |doc| doc.vendor = "Acme\n GmbH".into());
    let found = world.find("all", json!({"records": ["R1", "x"]})).await;
    assert_eq!((&found["version"], &found["count"]), (&json!(1), &json!(3)));
    assert_eq!(found["linked"], json!([]));
    // The ones with a match come first.
    assert_eq!(found["entries"][2]["id"], "none");
    assert_eq!(found["entries"][2]["matches"], json!([]));
    assert_eq!(found["entries"][2]["obstacle"], Value::Null);
    let one = entry(&found, "one");
    assert_eq!(records(&one), [("R1", false)]);
    assert_eq!(one["matches"][0]["basis"], "invoice_number");
    assert_eq!(one["vendor"], "Acme GmbH");
    assert_eq!(one["vendor_record"], "V1");
    assert_eq!(one["total"]["amount"], "1234.56");
    assert_eq!(one["url"], Value::Null);
    assert_eq!(world.count(Operation::UpsertInvoice), 0);

    // The mock finds only equal numbers, so this invoice has two of them now.
    world
        .books()
        .drafts
        .get_mut("R3")
        .unwrap()
        .content
        .invoice_number = Some("INV-two".into());
    let two = world.unlinked("again", "two").await;
    assert_eq!(records(&two), [("R2", false), ("R3", false)]);

    // An invoice without a mapped vendor says why nothing was searched. Others are left out.
    world.edit("none", |doc| doc.vendor_id = None);
    world.edit("two", |doc| doc.status = DocStatus::Pending);
    let found = world.find("blocked", json!({})).await;
    assert_eq!(found["count"], 2);
    assert_eq!(entry(&found, "none")["obstacle"], "vendor");
}

#[tokio::test]
async fn many_invoices_come_in_parts() {
    let world = world().await;
    let _live = world.open().await;
    world.allow_links(true).await;
    for at in 1..=5 {
        let id = format!("doc-{at}");
        world.invoice(&id, &[]);
        world.edit(&id, |doc| doc.date = format!("2026-12-0{at}"));
    }
    let ids = |found: &Value| -> Vec<String> {
        let entries = found["entries"].as_array().unwrap().iter();
        entries
            .map(|entry| entry["id"].as_str().unwrap().into())
            .collect()
    };
    let first = world.find("first", json!({})).await;
    assert_eq!(first["count"], 5);
    assert_eq!(ids(&first), ["doc-5", "doc-4", "doc-3"]);
    let second = world.find("second", json!({"skip": 3})).await;
    assert_eq!(ids(&second), ["doc-2", "doc-1"]);
    let beyond = world.find("beyond", json!({"skip": 50})).await;
    assert_eq!((beyond["skip"].as_u64(), ids(&beyond)), (Some(5), vec![]));
}

#[tokio::test]
async fn a_person_in_the_erp_links_an_invoice_once() {
    let world = world().await;
    let _live = world.open().await;
    world.allow_links(true).await;
    for id in ["first", "second"] {
        world.invoice(id, &[]);
    }
    world.edit("second", |doc| doc.invoice_id = "INV-first".into());
    world.by_hand("R1", "V1", "INV-first").await;
    let found = world.find("list", json!({})).await;
    let (first, second) = (entry(&found, "first"), entry(&found, "second"));

    // Both people saw the same free ERP record.
    let request = |id: &str, seen: &Value| ErpRequest {
        id: id.into(),
        kind: "link_invoice".into(),
        input: json!({"document": seen["id"], "version": seen["version"], "record": "R1",
            "revision": "1", "person": "Ada\nExample"}),
    };
    let both = [request("a", &first), request("b", &second)];
    world.books().feed.batches.push(batch(&[], &[], &both));
    let done = world.result("a").await;
    assert_eq!(done.outcome, RequestOutcome::Done);
    assert_eq!(done.document.as_deref(), Some("first"));
    let late = world.result("b").await;
    assert_eq!(late.reason.as_deref(), Some("record_linked"));

    let view = world.link("first", |_| true).await;
    assert_eq!(
        (&view["record"], &view["kept"]),
        (&json!("R1"), &json!(true))
    );
    assert_eq!(view["linked"]["person"], "Ada Example");
    assert!(view["linked"]["at"].as_i64().unwrap() > 0);
    assert_eq!(world.count(Operation::UpsertInvoice), 0);
    assert_eq!(world.count(Operation::AttachOriginal), 0);

    // The reply got lost, and the person tries again.
    let again = world.links("again", &first, "R1").await;
    assert_eq!(again, (RequestOutcome::Known, String::new()));
    assert_eq!(
        world.link("first", |_| true).await["linked"],
        view["linked"]
    );
    world.by_hand("R2", "V1", "INV-first").await;
    let other = world.links("other", &first, "R2").await;
    assert_eq!(other, refused("invoice_linked"));

    let found = world.find("after", json!({"records": ["R1", "R2"]})).await;
    assert_eq!(
        (&found["count"], &found["linked"]),
        (&json!(1), &json!(["R1"]))
    );
    let second = entry(&found, "second");
    assert_eq!(records(&second), [("R1", true), ("R2", false)]);
}

#[tokio::test]
async fn nothing_is_linked_after_a_change() {
    let world = world().await;
    let _live = world.open().await;
    world.allow_links(true).await;
    world.invoice("doc", &[]);
    world.by_hand("R1", "V1", "INV-doc").await;
    let seen = world.unlinked("one", "doc").await;
    world.edit("doc", |doc| doc.amount = Some(1.0));
    assert_eq!(
        world.links("a", &seen, "R1").await,
        refused("invoice_changed")
    );
    let seen = world.unlinked("two", "doc").await;
    let change = |change: fn(&mut InvoiceSnapshot)| {
        change(world.books().drafts.get_mut("R1").unwrap());
    };
    change(|row| row.version.revision = "2".into());
    assert_eq!(
        world.links("b", &seen, "R1").await,
        refused("record_changed")
    );
    change(|row| {
        row.version.revision = "1".into();
        row.content.kind = InvoiceKind::CreditNote;
    });
    assert_eq!(world.links("c", &seen, "R1").await, refused("other_kind"));
    change(|row| {
        row.content.kind = InvoiceKind::Invoice;
        row.document = Some("another".into());
    });
    assert_eq!(
        world.links("d", &seen, "R1").await,
        refused("record_linked")
    );
    change(|row| {
        row.document = None;
        row.state = InvoiceState::Cancelled;
    });
    assert_eq!(world.links("e", &seen, "R1").await, refused("cancelled"));
    assert_eq!(
        world.links("f", &seen, "gone").await,
        refused("record_gone")
    );
    change(|row| row.state = InvoiceState::Posted);
    world.edit("doc", |doc| doc.status = DocStatus::Pending);
    assert_eq!(world.links("g", &seen, "R1").await, refused("not_accepted"));
    world.edit("doc", |doc| doc.status = DocStatus::Accepted);

    // An invoice of another organization is as unknown as one that does not exist.
    world.edit("doc", |doc| doc.org_id = "elsewhere".into());
    assert_eq!(world.find("none", json!({})).await["count"], 0);
    assert_eq!(world.links("h", &seen, "R1").await, refused("not_accepted"));
    let org = world.fixture.org.clone();
    world.edit("doc", |doc| doc.org_id = org);

    let broken = world
        .request("i", "link_invoice", json!({"document": 1}))
        .await;
    assert_eq!(broken.reason.as_deref(), Some("rejected"));
    world.allow_links(false).await;
    let off = world.links("j", &seen, "R1").await;
    assert_eq!(off, (RequestOutcome::NotAllowed, String::new()));
    world.allow_links(true).await;
    let done = world.links("k", &seen, "R1").await;
    assert_eq!(done, (RequestOutcome::Done, String::new()));
}

#[tokio::test]
async fn a_credit_note_is_linked_to_a_credit_note() {
    let world = world().await;
    let _live = world.open().await;
    world.allow_links(true).await;
    world.invoice("credit", &[]);
    world.edit("credit", |doc| {
        doc.doc_type = "refund".into();
        doc.amount = Some(-20.0);
    });
    world.by_hand("R1", "V1", "INV-credit").await;
    let kind = InvoiceKind::CreditNote;
    world.books().drafts.get_mut("R1").unwrap().content.kind = kind;
    let seen = world.unlinked("list", "credit").await;
    assert_eq!(
        (&seen["kind"], &seen["total"]["amount"]),
        (&json!("credit_note"), &json!("20"))
    );
    let done = world.links("link", &seen, "R1").await;
    assert_eq!(done.0, RequestOutcome::Done);
}

#[tokio::test]
async fn uploads_and_links_are_allowed_separately() {
    let world = world().await;
    let _live = world.open().await;
    world.allow_links(true).await;
    let live = world.live(|_| true).await;
    assert_eq!(
        (&live["links"], &live["uploads"]),
        (&json!(true), &json!(false))
    );
    assert_eq!(world.uploads(true).await, StatusCode::OK);
    let live = world.live(|_| true).await;
    assert_eq!(
        (&live["links"], &live["uploads"]),
        (&json!(true), &json!(true))
    );
    // The permission belongs to this ERP and company.
    let origin = world.books().origins[&world.fixture.org].clone();
    world.fixture.save(&origin, "Another GmbH").await;
    world.fixture.save(&origin, "Example GmbH").await;
    assert_eq!(world.live(|_| true).await["links"], false);
}
