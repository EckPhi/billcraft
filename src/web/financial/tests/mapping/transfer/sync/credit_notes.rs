//! Credit notes follow the rules for invoices, and never become one.
use super::*;

fn credit_note(world: &World, id: &str, total: f64, credited: Option<&str>) {
    world.invoice(id, &[]);
    save_pdf(&world.fixture, id, format!("%PDF-1.7 {id}").as_bytes());
    world.edit(id, |doc| {
        doc.doc_type = "refund".into();
        doc.amount = Some(total);
        let details = json!({"fields": {"credited_invoice": credited}});
        doc.invoice_details = serde_json::from_value(details).unwrap();
    });
}

/// The content of the only ERP record of a document.
fn stored(world: &World, id: &str) -> InvoiceContent {
    let books = world.books();
    let mut rows = books.drafts.values();
    let row = rows.find(|row| row.document.as_deref() == Some(id));
    row.unwrap().content.clone()
}

#[tokio::test]
async fn credit_notes_are_sent_updated_and_corrected_like_invoices() {
    let world = World::new().await;
    world.map_vendor().await;
    let _worker = worker(&world.fixture);
    let id = "credit";
    credit_note(&world, id, -119.0, Some("INV-1"));
    enqueue(&world.fixture, &token(&world, id).await).await;
    world.is(id, "in_sync").await;
    let sent = stored(&world, id);
    assert_eq!(sent.kind, InvoiceKind::CreditNote);
    assert_eq!(sent.total.unwrap().amount, "119");
    assert_eq!(sent.credited_invoice.as_deref(), Some("INV-1"));
    assert_eq!(world.count(Operation::UpsertInvoice), 0);
    assert_eq!(world.count(Operation::AttachOriginal), 1);

    // The sign on the paper says nothing new.
    world.edit(id, |doc| doc.amount = Some(119.0));
    assert_eq!(world.is(id, "in_sync").await["changes"], json!([]));
    world.edit(id, |doc| {
        doc.amount = Some(-50.0);
        doc.invoice_details.fields.clear();
    });
    let changed = world.is(id, "changes_not_sent").await;
    assert_eq!(
        field(&changed["changes"], "credited_invoice")["before"],
        "INV-1"
    );
    let (code, _) = world.act_on(id, "send", &changed["version"]).await;
    assert_eq!(code, StatusCode::OK);
    world.is(id, "in_sync").await;
    assert_eq!(world.erp_total(id), "50");
    assert_eq!(stored(&world, id).credited_invoice, None);

    // An accountant decides which invoice it credits.
    world.in_erp(id, |row| {
        row.content.credited_invoice = Some("INV-2".into())
    });
    world.recheck(id).await;
    let edited = world.is(id, "edited").await;
    let named = field(&edited["edits"], "credited_invoice");
    assert_eq!(named["after"], "INV-2");
    assert_eq!(
        world.act_on(id, "keep", &edited["version"]).await.0,
        StatusCode::OK
    );
    world.is(id, "kept").await;
    world.in_erp(id, |row| row.state = InvoiceState::Posted);
    world.recheck(id).await;
    world.is(id, "posted").await;
    let writes = world.count(Operation::UpsertCreditNote);
    world.edit(id, |doc| doc.amount = Some(-60.0));
    world.is(id, "correct_in_erp").await;
    settle().await;
    assert_eq!(world.count(Operation::UpsertCreditNote), writes);
    assert_eq!(world.books().drafts.len(), 1);
}

#[tokio::test]
async fn a_lost_reply_creates_one_credit_note() {
    let world = World::new().await;
    world.map_vendor().await;
    let _worker = worker(&world.fixture);
    let id = "lost";
    credit_note(&world, id, 10.0, None);
    let token = token(&world, id).await;
    world
        .books()
        .plans
        .push(plan(Operation::UpsertCreditNote, 503, true));
    enqueue(&world.fixture, &token).await;
    status(&world.fixture, id, |view| view["retry_at"].is_number()).await;
    make_due(&world.fixture, id);
    world.is(id, "in_sync").await;
    assert_eq!(world.count(Operation::UpsertCreditNote), 1);
    assert_eq!(world.books().drafts.len(), 1);
}

#[tokio::test]
async fn adapters_that_only_know_invoices_keep_the_block() {
    let older: Vec<_> = OPERATIONS
        .into_iter()
        .filter(|operation| *operation != "upsert_credit_note")
        .collect();
    let world = World::with(&older).await;
    world.map_vendor().await;
    let _worker = worker(&world.fixture);
    world.unattended(true).await;
    credit_note(&world, "credit", 10.0, None);
    let (status, codes, _) = world.preview("credit").await;
    assert_eq!(status, "blocked");
    assert_eq!(codes, ["blocked:credit_notes_unsupported"]);
    settle().await;
    assert_eq!(world.sync(|_| true).await["waiting"], json!([]));
    let backfill = start_backfill(&world, Value::Null).await;
    let row = row(&backfill, "credit");
    assert!(row["token"].is_null());
    assert_eq!(
        row["preview"]["findings"][0]["code"],
        "credit_notes_unsupported"
    );
    // Nothing stays queued, so an adapter update does not send old credit notes by itself.
    let queued = {
        let db = world.fixture.store.db.lock().unwrap();
        let count = "SELECT count(*) FROM erp_queue";
        db.query_row(count, [], |row| row.get::<_, i64>(0)).unwrap()
    };
    assert_eq!(queued, 0);
    // Invoices are not affected.
    world.invoice("invoice", &[]);
    save_pdf(&world.fixture, "invoice", b"%PDF-1.7 invoice");
    world.is("invoice", "in_sync").await;
    assert_eq!(world.count(Operation::UpsertCreditNote), 0);
}

#[tokio::test]
async fn unattended_sync_and_backfill_include_credit_notes() {
    let world = World::new().await;
    world.map_vendor().await;
    let _worker = worker(&world.fixture);
    credit_note(&world, "old", 10.0, None);
    let backfill = start_backfill(&world, Value::Null).await;
    let token = row(&backfill, "old")["token"].clone();
    let body = json!({"backfill": backfill["id"], "tokens": [token]});
    let path = format!("{BACKFILL}/send");
    let (code, reply) = world.fixture.call("POST", &path, body).await;
    assert_eq!(code, StatusCode::OK, "{reply}");
    world.is("old", "in_sync").await;

    world.unattended(true).await;
    credit_note(&world, "new", -20.0, None);
    // It can reach the ERP as an invoice only if the type was changed after the acceptance.
    world.link("new", |view| !view.is_null()).await;
    world.edit("old", |doc| doc.amount = Some(12.0));
    wait_for(|| (world.erp_total("old") == "12").then_some(())).await;
    assert_eq!(stored(&world, "old").kind, InvoiceKind::CreditNote);
}

#[tokio::test]
async fn a_changed_type_never_turns_a_record_into_the_other_kind() {
    let world = World::new().await;
    let _worker = worker(&world.fixture);
    let id = "mistyped";
    world.sent(id, &[]).await;
    world.unattended(true).await;
    world.edit(id, |doc| doc.doc_type = "refund".into());
    let view = world.is(id, "other_kind").await;
    assert_eq!(view["attention"], true);
    assert_eq!(field(&view["changes"], "kind")["before"], "invoice");
    settle().await;
    for action in ["send", "overwrite", "keep"] {
        let (code, _) = world.act_on(id, action, &view["version"]).await;
        assert_eq!(code, StatusCode::CONFLICT, "{action}");
    }
    assert_eq!(world.count(Operation::UpsertCreditNote), 0);
    assert_eq!(world.count(Operation::UpsertInvoice), 1);
    // Once the wrong draft is gone, the credit note can be sent.
    world.unattended(false).await;
    world.books().drafts.clear();
    world.recheck(id).await;
    world.is(id, "deleted").await;
    enqueue(&world.fixture, &token(&world, id).await).await;
    world.is(id, "in_sync").await;
    assert_eq!(stored(&world, id).kind, InvoiceKind::CreditNote);
}

#[tokio::test]
async fn a_credit_note_is_not_linked_to_an_erp_invoice() {
    let world = World::new().await;
    let _worker = worker(&world.fixture);
    world.sent("invoice", &[]).await;
    for row in world.books().drafts.values_mut() {
        row.document = None;
        row.content.invoice_number = Some("INV-credit".into());
    }
    credit_note(&world, "credit", 10.0, None);
    let (_, _, findings) = world.preview("credit").await;
    let record = findings[0]["records"][0].clone();
    assert!(record.get("kind").is_none(), "{record}");
    let body = json!({"document": "credit", "record": record["id"]});
    {
        let db = world.fixture.store.db.lock().unwrap();
        db.execute_batch("DELETE FROM erp_links").unwrap();
    }
    let (code, reply) = world.post("/api/erp-links", body.clone()).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{reply}");
    for row in world.books().drafts.values_mut() {
        row.content.kind = InvoiceKind::CreditNote;
    }
    let (_, _, findings) = world.preview("credit").await;
    assert_eq!(findings[0]["records"][0]["kind"], "credit_note");
    let (code, reply) = world.post("/api/erp-links", body).await;
    assert_eq!(code, StatusCode::OK, "{reply}");
}

#[tokio::test]
async fn credit_notes_queued_by_an_earlier_version_need_the_backfill() {
    let world = World::new().await;
    world.map_vendor().await;
    world.unattended(true).await;
    credit_note(&world, "old", 10.0, None);
    world.invoice("invoice", &[]);
    save_pdf(&world.fixture, "invoice", b"%PDF-1.7 invoice");
    let save = |state: &mut crate::model::State| {
        let mut docs = state.documents.iter_mut();
        docs.find(|doc| doc.id == "old").unwrap().note = "saved".into();
    };
    world.fixture.store.update_documents(save).unwrap();
    {
        // It queued every accepted document, even if no adapter could send it.
        let db = world.fixture.store.db.lock().unwrap();
        db.execute_batch("PRAGMA user_version = 9;").unwrap();
    }
    let world = world.restart().await;
    let _worker = worker(&world.fixture);
    credit_note(&world, "new", 10.0, None);
    world.link("new", |view| !view.is_null()).await;
    world.is("invoice", "in_sync").await;
    settle().await;
    let old = world.link("old", |_| true).await;
    assert!(old.is_null(), "{old}");
    let backfill = start_backfill(&world, Value::Null).await;
    assert!(row(&backfill, "old")["token"].is_string());
}

#[tokio::test]
async fn a_changed_type_is_noticed_even_if_the_document_cannot_be_sent() {
    let world = World::new().await;
    let _worker = worker(&world.fixture);
    let id = "mistyped";
    world.sent(id, &[]).await;
    world.edit(id, |doc| {
        doc.doc_type = "refund".into();
        doc.vendor_id = None;
    });
    let view = world.is(id, "other_kind").await;
    assert_eq!(field(&view["changes"], "kind")["after"], "credit_note");
    assert_eq!(view["can_send"], false);
    world.in_erp(id, |row| row.state = InvoiceState::Posted);
    world.recheck(id).await;
    let view = world.is(id, "correct_in_erp").await;
    assert_eq!(view["attention"], true);
    assert_eq!(field(&view["changes"], "kind")["before"], "invoice");
}
