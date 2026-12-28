//! Linked ERP records, unattended sync, backfill and restored backups, against the mock ERP.
use super::*;

const SYNC: &str = "/api/erp-sync";
const BACKFILL: &str = "/api/erp-backfill";

impl World {
    async fn link(&self, id: &str, filter: impl Fn(&Value) -> bool) -> Value {
        let path = format!("/api/erp-links/{id}");
        let mut last = Value::Null;
        for _ in 0..500 {
            let (code, view) = self.fixture.call("GET", &path, Value::Null).await;
            assert_eq!(code, StatusCode::OK, "{view}");
            if filter(&view) {
                return view;
            }
            last = view;
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        panic!("the ERP link never got there: {last}");
    }

    async fn is(&self, id: &str, status: &str) -> Value {
        self.link(id, |view| view["status"] == status).await
    }

    async fn act_on(&self, id: &str, action: &str, version: &Value) -> (StatusCode, Value) {
        let body = json!({"action": action, "version": version});
        let path = format!("/api/erp-links/{id}");
        self.fixture.call("POST", &path, body).await
    }

    /// Reads the record again and waits for the answer.
    async fn recheck(&self, id: &str) {
        let reads = self.count(Operation::ReadInvoice);
        let (code, reply) = self.act_on(id, "check", &json!("")).await;
        assert_eq!(code, StatusCode::OK, "{reply}");
        wait_for(|| (self.count(Operation::ReadInvoice) > reads).then_some(())).await;
    }

    async fn sync(&self, filter: impl Fn(&Value) -> bool) -> Value {
        let mut last = Value::Null;
        for _ in 0..500 {
            let (code, view) = self.fixture.call("GET", SYNC, Value::Null).await;
            assert_eq!(code, StatusCode::OK, "{view}");
            if filter(&view) {
                return view;
            }
            last = view;
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        panic!("the ERP sync never got there: {last}");
    }

    async fn unattended(&self, on: bool) {
        let revision = self.fixture.revision().await["revision"].clone();
        let body = json!({"revision": revision, "unattended": on});
        let path = "/api/erp-connection/unattended";
        let (code, reply) = self.fixture.call("PUT", path, body).await;
        assert_eq!(code, StatusCode::OK, "{reply}");
        assert_eq!(reply["connection"]["unattended"], on);
    }

    fn count(&self, operation: Operation) -> usize {
        let books = self.books();
        let wires = books.wire.iter();
        wires.filter(|wire| wire.operation == operation).count()
    }

    /// Changes the ERP's own copy of an invoice, as an accountant would.
    fn in_erp(&self, id: &str, change: impl FnOnce(&mut InvoiceSnapshot)) {
        edit_in_erp(&mut self.books(), id, change);
    }

    fn erp_total(&self, id: &str) -> String {
        let books = self.books();
        let mut rows = books.drafts.values();
        let row = rows
            .find(|row| row.document.as_deref() == Some(id))
            .unwrap();
        row.content.total.as_ref().unwrap().amount.clone()
    }

    /// An invoice whose draft and original are in the ERP. An unattended sync would race with it.
    async fn sent(&self, id: &str, tags: &[&String]) -> Value {
        let overview = self.fixture.overview().await;
        assert_eq!(overview["connection"]["unattended"], false);
        self.map_vendor().await;
        self.invoice(id, tags);
        save_pdf(&self.fixture, id, format!("%PDF-1.7 {id}").as_bytes());
        enqueue(&self.fixture, &token(self, id).await).await;
        self.is(id, "in_sync").await
    }

    async fn restart(self) -> Self {
        let World {
            fixture,
            books,
            vendor,
            service,
        } = self;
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
        World {
            fixture: open_fixture(directory, &path, org, source),
            books,
            vendor,
            service,
        }
    }
}

fn open_fixture(
    directory: tempfile::TempDir,
    path: &std::path::Path,
    org: String,
    source: String,
) -> Fixture {
    let store = Arc::new(Store::open(path).unwrap());
    let (app, _) = App::new(store.clone(), true);
    Fixture {
        directory,
        store,
        router: router_with_credentials(app, None, None),
        org,
        source,
    }
}

fn edit_in_erp(books: &mut Books, id: &str, change: impl FnOnce(&mut InvoiceSnapshot)) {
    let mut rows = books.drafts.values_mut();
    let row = rows
        .find(|row| row.document.as_deref() == Some(id))
        .unwrap();
    change(row);
    row.version.revision = format!("erp-{}", crate::model::new_id());
}

fn total(amount: &str) -> impl FnOnce(&mut InvoiceSnapshot) {
    let amount = amount.to_owned();
    move |row| {
        let total = row.content.total.as_mut().unwrap();
        (total.amount, total.scale) = (amount, 2);
    }
}

fn field<'a>(differences: &'a Value, name: &str) -> &'a Value {
    let mut rows = differences.as_array().unwrap().iter();
    rows.find(|row| row["field"] == name)
        .unwrap_or_else(|| panic!("no {name} in {differences}"))
}

/// Long enough for the worker to scan and act on a change.
async fn settle() {
    tokio::time::sleep(Duration::from_millis(700)).await;
}

#[tokio::test]
async fn manual_sync_shows_changes_and_updates_the_draft_only_on_request() {
    let world = World::new().await;
    let _worker = worker(&world.fixture);
    let id = "manual";
    let linked = world.sent(id, &[]).await;
    assert_eq!(linked["state"], "draft");
    assert_eq!(linked["attention"], false);
    world.edit(id, |doc| doc.amount = Some(99.5));
    let changed = world.is(id, "changes_not_sent").await;
    assert_eq!(field(&changed["changes"], "total")["before"], "1234.56 EUR");
    assert_eq!(field(&changed["changes"], "total")["after"], "99.5 EUR");
    settle().await;
    assert_eq!(world.count(Operation::UpsertInvoice), 1);
    let listed = world.sync(|view| view["links"][0]["document"] == id).await;
    assert_eq!(listed["linked"], 1);

    let (code, _) = world.act_on(id, "send", &json!("outdated")).await;
    assert_eq!(code, StatusCode::CONFLICT);
    let (code, busy) = world.act_on(id, "send", &changed["version"]).await;
    assert_eq!(
        (code, &busy["status"]),
        (StatusCode::OK, &json!("updating"))
    );
    let done = world.is(id, "in_sync").await;
    assert_eq!(done["record"], linked["record"]);
    assert!(done["url"].as_str().unwrap().ends_with("/invoices/sent-1"));
    assert_eq!(world.erp_total(id), "99.5");
    // The record stays the same, and so does its original.
    assert_eq!(world.count(Operation::AttachOriginal), 1);
    assert_eq!(world.books().drafts.len(), 1);
    // BillCraft's own write is not mistaken for an edit.
    world.recheck(id).await;
    settle().await;
    assert_eq!(world.is(id, "in_sync").await["edits"], json!([]));
}

#[tokio::test]
async fn unattended_sync_is_opt_in_and_sends_only_newly_accepted_invoices() {
    let world = World::new().await;
    world.map_vendor().await;
    let _worker = worker(&world.fixture);
    let accept = |id: &str, awaiting: bool| {
        world.invoice(id, &[]);
        save_pdf(&world.fixture, id, format!("%PDF-1.7 {id}").as_bytes());
        for status in [DocStatus::Pending, DocStatus::Accepted] {
            let change = |state: &mut crate::model::State| {
                let doc = state.documents.iter_mut().find(|doc| doc.id == id).unwrap();
                doc.status = status;
                doc.tags.awaiting_text = awaiting;
            };
            world.fixture.store.update_documents(change).unwrap();
        }
    };
    accept("before", false);
    settle().await;
    assert_eq!(world.count(Operation::UpsertInvoice), 0);
    world.unattended(true).await;
    accept("waiting", true);
    accept("fresh", false);
    world.is("fresh", "in_sync").await;
    let view = world
        .sync(|view| view["waiting"][0]["document"] == "waiting")
        .await;
    assert_eq!(view["waiting"][0]["held"], false);
    assert_eq!(view["waiting"][0]["findings"][0]["code"], "awaiting_text");
    settle().await;
    assert_eq!(world.count(Operation::UpsertInvoice), 1);
    // The rules have run, so nothing holds the invoice back.
    world.edit("waiting", |doc| doc.tags.awaiting_text = false);
    world.is("waiting", "in_sync").await;

    world.edit("fresh", |doc| doc.amount = Some(20.0));
    wait_for(|| (world.erp_total("fresh") == "20").then_some(())).await;
    world.unattended(false).await;
    world.edit("fresh", |doc| doc.amount = Some(30.0));
    accept("after", false);
    settle().await;
    assert_eq!(world.erp_total("fresh"), "20");
    assert_eq!(world.books().drafts.len(), 2);
    let missing = world
        .fixture
        .call("GET", "/api/erp-links/before", Value::Null);
    assert_eq!(missing.await, (StatusCode::OK, Value::Null));
}

#[tokio::test]
async fn unattended_sync_leaves_possible_duplicates_to_a_person() {
    let world = World::new().await;
    world.map_vendor().await;
    world.unattended(true).await;
    world.books().invoices.push(ErpInvoice {
        number: "INV-twin".into(),
        vendor: "V1".into(),
        document: None,
    });
    let _worker = worker(&world.fixture);
    world.invoice("twin", &[]);
    save_pdf(&world.fixture, "twin", b"%PDF-1.7 twin");
    let view = world.sync(|view| view["waiting"][0]["held"] == true).await;
    let findings = view["waiting"][0]["findings"].as_array().unwrap();
    assert!(findings.iter().any(|found| found["code"] == "same_number"));
    let searches = world.count(Operation::FindInvoices);
    settle().await;
    assert_eq!(world.count(Operation::FindInvoices), searches);
    assert_eq!(world.count(Operation::UpsertInvoice), 0);
    // A person can still decide to send it.
    enqueue(&world.fixture, &token(&world, "twin").await).await;
    world.is("twin", "in_sync").await;
    assert_eq!(world.sync(|_| true).await["waiting"], json!([]));
}

#[tokio::test]
async fn a_fixed_mapping_and_a_new_tag_update_drafts() {
    let world = World::new().await;
    let _worker = worker(&world.fixture);
    let house = world.tag("House", None);
    let other = world.tag("Other", None);
    let id = "reclassified";
    world.sent(id, &[&house]).await;
    assert_eq!(
        world.books().drafts.values().next().unwrap().content.tags,
        []
    );
    assert_eq!(
        world.map("tag", &house, json!("T1")).await.0,
        StatusCode::OK
    );
    let offered = world.is(id, "changes_not_sent").await;
    assert_eq!(field(&offered["changes"], "tags")["after"], "House A (T1)");
    world.unattended(true).await;
    let tags = |expected: &str| {
        let books = world.books();
        let tags = &books.drafts.values().next().unwrap().content.tags;
        (tags.len() == 1 && tags[0].id == expected).then_some(())
    };
    wait_for(|| tags("T1")).await;
    assert_eq!(
        world.map("tag", &other, json!("T2")).await.0,
        StatusCode::OK
    );
    world.edit(id, |doc| doc.tags.manual = vec![other.clone()]);
    wait_for(|| tags("T2")).await;
    world.is(id, "in_sync").await;
    // Renaming a tag changes nothing in the ERP.
    let writes = world.count(Operation::UpsertInvoice);
    world.fixture.store.update(|state| {
        let tag = state.tags.iter_mut().find(|tag| tag.id == other).unwrap();
        tag.name = "Renamed".into();
    });
    settle().await;
    assert_eq!(world.count(Operation::UpsertInvoice), writes);
}

#[tokio::test]
async fn an_erp_edit_stops_updates_until_a_person_decides() {
    let world = World::new().await;
    let _worker = worker(&world.fixture);
    let id = "both-sides";
    world.sent(id, &[]).await;
    world.unattended(true).await;
    world.in_erp(id, total("500.00"));
    world.recheck(id).await;
    let edited = world.is(id, "edited").await;
    assert_eq!(field(&edited["edits"], "total")["before"], "1234.56 EUR");
    assert_eq!(field(&edited["edits"], "total")["after"], "500 EUR");
    assert_eq!(edited["edits_from_sent"], false);
    let writes = world.count(Operation::UpsertInvoice);
    world.edit(id, |doc| doc.amount = Some(77.0));
    settle().await;
    assert_eq!(world.count(Operation::UpsertInvoice), writes);
    // The decision shown before the change in BillCraft does not count any more.
    let (code, _) = world.act_on(id, "overwrite", &edited["version"]).await;
    assert_eq!(code, StatusCode::CONFLICT);

    // Keeping the ERP's version lasts, also when BillCraft changes later.
    let edited = world.is(id, "edited").await;
    let (code, kept) = world.act_on(id, "keep", &edited["version"]).await;
    assert_eq!((code, &kept["status"]), (StatusCode::OK, &json!("kept")));
    world.edit(id, |doc| doc.amount = Some(78.0));
    settle().await;
    assert_eq!(world.erp_total(id), "500.00");
    let changed = world.is(id, "changes_not_sent").await;
    assert_eq!(changed["can_send"], false);
    assert_eq!(field(&changed["overwrite"], "total")["after"], "78 EUR");
    assert_eq!(
        world.fixture.store.read(|state| state.documents[0].amount),
        Some(78.0),
        "ERP values never reach BillCraft"
    );

    // Another ERP edit after the comparison is not overwritten either.
    world.in_erp(id, total("600.00"));
    let (code, _) = world.act_on(id, "overwrite", &changed["version"]).await;
    assert_eq!(code, StatusCode::OK);
    let refused = world.link(id, |view| view["message"].is_string()).await;
    assert_eq!(world.erp_total(id), "600.00");
    assert_ne!(refused["status"], "in_sync");
    let latest = world
        .link(id, |view| {
            let rows = view["overwrite"].as_array().unwrap();
            view["can_overwrite"] == true && rows.iter().any(|row| row["before"] == "600 EUR")
        })
        .await;
    let (code, reply) = world.act_on(id, "overwrite", &latest["version"]).await;
    assert_eq!(code, StatusCode::OK, "{reply}");
    world.is(id, "in_sync").await;
    assert_eq!(world.erp_total(id), "78");
    // After an overwrite, unattended updates continue.
    world.edit(id, |doc| doc.amount = Some(79.0));
    wait_for(|| (world.erp_total(id) == "79").then_some(())).await;
}

#[tokio::test]
async fn an_erp_edit_during_an_update_is_never_lost() {
    let world = World::new().await;
    let _worker = worker(&world.fixture);
    let id = "race";
    world.sent(id, &[]).await;
    world.edit(id, |doc| doc.amount = Some(10.0));
    let changed = world.is(id, "changes_not_sent").await;
    // The accountant saves between BillCraft's lookups and its write.
    let books = world.books.clone();
    world.books().meanwhile = Some(Box::new(move || {
        edit_in_erp(&mut books.lock().unwrap(), id, total("555.00"));
    }));
    let (code, _) = world.act_on(id, "send", &changed["version"]).await;
    assert_eq!(code, StatusCode::OK);
    let edited = world.is(id, "edited").await;
    assert_eq!(field(&edited["edits"], "total")["after"], "555 EUR");
    assert_eq!(world.erp_total(id), "555.00");

    // The write succeeds without an answer, and the ERP is edited before BillCraft looks again.
    let (code, _) = world.act_on(id, "overwrite", &edited["version"]).await;
    assert_eq!(code, StatusCode::OK);
    world.is(id, "in_sync").await;
    world.edit(id, |doc| doc.amount = Some(11.0));
    let changed = world.is(id, "changes_not_sent").await;
    world
        .books()
        .plans
        .push(plan(Operation::UpsertInvoice, 503, true));
    world.act_on(id, "send", &changed["version"]).await;
    wait_for(|| (world.erp_total(id) == "11").then_some(())).await;
    world.in_erp(id, total("666.00"));
    make_due(&world.fixture, id);
    let edited = world.is(id, "edited").await;
    assert_eq!(edited["edits_from_sent"], true);
    assert_eq!(field(&edited["edits"], "total")["before"], "11 EUR");
    assert_eq!(world.erp_total(id), "666.00");
}

#[tokio::test]
async fn an_unanswered_update_refused_on_repetition_needs_no_confirmation() {
    let world = World::new().await;
    let _worker = worker(&world.fixture);
    let id = "refused";
    world.sent(id, &[]).await;
    world.edit(id, |doc| doc.amount = Some(12.0));
    let changed = world.is(id, "changes_not_sent").await;
    world
        .books()
        .plans
        .push(plan(Operation::UpsertInvoice, 503, false));
    world.act_on(id, "send", &changed["version"]).await;
    status(&world.fixture, id, |view| view["retry_at"].is_number()).await;
    world.in_erp(id, total("400.00"));
    make_due(&world.fixture, id);
    world.is(id, "edited").await;
    assert_eq!(world.erp_total(id), "400.00");
    let stopped = status(&world.fixture, id, |view| view["phase"] == "stopped").await;
    assert_eq!(stopped["update"], true);
}

#[tokio::test]
async fn posted_cancelled_and_deleted_records_are_never_changed_or_recreated() {
    let world = World::new().await;
    let _worker = worker(&world.fixture);
    for id in ["posted", "cancelled", "deleted"] {
        world.sent(id, &[]).await;
    }
    world.unattended(true).await;
    world.in_erp("posted", |row| row.state = InvoiceState::Posted);
    world.in_erp("cancelled", |row| row.state = InvoiceState::Cancelled);
    world
        .books()
        .drafts
        .retain(|_, row| row.document.as_deref() != Some("deleted"));
    let revision = world.fixture.revision().await["revision"].clone();
    let body = json!({"revision": revision});
    let checked = world
        .fixture
        .call("POST", "/api/erp-sync/check", body)
        .await;
    assert_eq!(checked.0, StatusCode::OK, "{}", checked.1);
    assert_eq!(world.is("posted", "posted").await["attention"], false);
    world.is("cancelled", "cancelled").await;
    world.is("deleted", "deleted").await;
    let writes = world.count(Operation::UpsertInvoice);
    for id in ["posted", "cancelled", "deleted"] {
        world.edit(id, |doc| doc.amount = Some(1.0));
    }
    let correct = world.is("posted", "correct_in_erp").await;
    assert_eq!(field(&correct["changes"], "total")["after"], "1 EUR");
    assert_eq!(correct["attention"], true);
    // Accepting an invoice again does not recreate its record.
    for status in [DocStatus::Pending, DocStatus::Accepted] {
        let change = |state: &mut crate::model::State| {
            for doc in &mut state.documents {
                doc.status = status.clone();
            }
        };
        world.fixture.store.update_documents(change).unwrap();
    }
    settle().await;
    assert_eq!(world.count(Operation::UpsertInvoice), writes);
    for id in ["posted", "cancelled", "deleted"] {
        let view = world.link(id, |_| true).await;
        for action in ["send", "overwrite", "keep"] {
            let (code, _) = world.act_on(id, action, &view["version"]).await;
            assert_eq!(code, StatusCode::CONFLICT, "{action} {id}");
        }
    }
    // An accountant who reopens the invoice may have changed anything.
    world.in_erp("posted", |row| row.state = InvoiceState::Draft);
    world.recheck("posted").await;
    world.is("posted", "edited").await;
    assert_eq!(world.count(Operation::UpsertInvoice), writes);
}

#[tokio::test]
async fn a_failed_check_never_counts_as_a_deleted_record() {
    let world = World::new().await;
    let _worker = worker(&world.fixture);
    let id = "missing-endpoint";
    world.sent(id, &[]).await;
    world
        .books()
        .plans
        .push(plan(Operation::ReadInvoice, 404, false));
    world.recheck(id).await;
    let view = world.link(id, |view| view["problem"].is_string()).await;
    assert_eq!(view["state"], "draft");
    assert_eq!(view["attention"], true);
    world.recheck(id).await;
    world.link(id, |view| view["problem"].is_null()).await;
    // A rejected credential pauses the connection, as it does during a transfer.
    world
        .books()
        .plans
        .push(plan(Operation::ReadInvoice, 401, false));
    world.recheck(id).await;
    world.sync(|view| view["enabled"] == false).await;
    assert_eq!(world.link(id, |_| true).await["can_check"], false);
}

#[tokio::test]
async fn an_invoice_that_leaves_billcraft_keeps_and_flags_its_record() {
    let world = World::new().await;
    let _worker = worker(&world.fixture);
    let private = world.tag("Private", None);
    let id = "orphan";
    let linked = world.sent(id, &[]).await;
    world.unattended(true).await;
    let writes = world.count(Operation::UpsertInvoice);
    type Change = fn(&mut Document, &String);
    let cases: [(&str, Change, Change); 3] = [
        (
            "deleted",
            |doc, _| doc.deleted_at = Some(chrono::Utc::now()),
            |doc, _| doc.deleted_at = None,
        ),
        (
            "ignored",
            |doc, _| doc.status = DocStatus::Ignored,
            |doc, _| doc.status = DocStatus::Accepted,
        ),
        (
            "excluded",
            |doc, tag| doc.tags.manual = vec![tag.clone()],
            |doc, _| doc.tags.manual.clear(),
        ),
    ];
    assert_eq!(world.exclude(&private, true).await, StatusCode::OK);
    for (reason, leave, back) in cases {
        world.edit(id, |doc| leave(doc, &private));
        let view = world.link(id, |view| view["orphan"] == reason).await;
        assert_eq!(view["attention"], true);
        assert_eq!(view["can_send"], false);
        world.edit(id, |doc| back(doc, &private));
        world.link(id, |view| view["orphan"].is_null()).await;
    }
    let ids = json!({"ids": [id]});
    let purged = world
        .fixture
        .call("POST", "/api/documents/purge", ids)
        .await;
    assert_eq!(purged.0, StatusCode::OK, "{}", purged.1);
    let view = world
        .sync(|view| view["links"][0]["orphan"] == "gone")
        .await;
    let row = &view["links"][0];
    assert_eq!(row["record"], linked["record"]);
    assert_eq!(row["invoice_number"], "INV-orphan");
    let saved: String = {
        let db = world.fixture.store.db.lock().unwrap();
        db.query_row("SELECT data FROM erp_links", [], |row| row.get(0))
            .unwrap()
    };
    assert!(!saved.contains("1234.56"), "{saved}");
    let (code, _) = world.act_on(id, "dismiss", &row["version"]).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(world.sync(|_| true).await["links"], json!([]));
    // Something new happened, so the record is shown again.
    world.in_erp(id, |row| row.state = InvoiceState::Posted);
    world.recheck(id).await;
    world
        .sync(|view| view["links"][0]["state"] == "posted")
        .await;
    assert_eq!(world.count(Operation::UpsertInvoice), writes);
    assert_eq!(world.books().drafts.len(), 1);
}

async fn start_backfill(world: &World, start: Value) -> Value {
    let revision = world.fixture.revision().await["revision"].clone();
    let body = json!({"revision": revision, "start": start});
    let (code, view) = world.fixture.call("POST", BACKFILL, body).await;
    assert_eq!(code, StatusCode::OK, "{view}");
    world.sync(|view| view["backfill"]["pending"] == 0).await["backfill"].clone()
}

fn row<'a>(backfill: &'a Value, id: &str) -> &'a Value {
    let mut rows = backfill["rows"].as_array().unwrap().iter();
    rows.find(|row| row["document"] == id)
        .unwrap_or_else(|| panic!("no {id} in {backfill}"))
}

#[tokio::test]
async fn a_backfill_previews_everything_and_survives_an_interruption() {
    let world = World::new().await;
    world.map_vendor().await;
    let private = world.tag("Private", None);
    assert_eq!(world.exclude(&private, true).await, StatusCode::OK);
    let normal: Vec<String> = (0..6).map(|index| format!("old-{index}")).collect();
    for id in &normal {
        world.invoice(id, &[]);
        save_pdf(&world.fixture, id, format!("%PDF-1.7 {id}").as_bytes());
    }
    world.invoice("private", &[&private]);
    world.invoice("twin", &[]);
    world.invoice("ancient", &[]);
    world.edit("ancient", |doc| doc.date = "2020-01-01".into());
    world.books().invoices.push(ErpInvoice {
        number: "INV-twin".into(),
        vendor: "V1".into(),
        document: None,
    });
    let stopped = worker(&world.fixture);
    let backfill = start_backfill(&world, json!("2026-01-01")).await;
    assert_eq!(backfill["rows"].as_array().unwrap().len(), 8);
    assert_eq!(row(&backfill, "private")["preview"]["status"], "excluded");
    assert!(row(&backfill, "private")["token"].is_null());
    let twin = row(&backfill, "twin");
    assert_eq!(twin["preview"]["status"], "warning");
    assert!(twin["token"].is_string());
    settle().await;
    assert_eq!(world.count(Operation::UpsertInvoice), 0);

    // One invoice changes after the person saw it, so it needs another look.
    world.edit("old-5", |doc| doc.amount = Some(5.0));
    let tokens: Vec<_> = normal
        .iter()
        .map(|id| row(&backfill, id)["token"].clone())
        .collect();
    let body = json!({"backfill": backfill["id"], "tokens": tokens});
    let gate = Arc::new(tokio::sync::Notify::new());
    let mut slow = plan(Operation::UpsertInvoice, 200, true);
    slow.gate = Some(gate.clone());
    world.books().plans.push(slow);
    let path = "/api/erp-backfill/send";
    let (code, sent) = world.fixture.call("POST", path, body.clone()).await;
    assert_eq!(code, StatusCode::OK, "{sent}");
    assert_eq!(
        (&sent["queued"], &sent["changed"]),
        (&json!(5), &json!(1)),
        "{sent}"
    );
    // BillCraft stops while the first draft is on its way.
    wait_for(|| (world.books().drafts.len() == 1).then_some(())).await;
    stopped.abort();
    assert!(stopped.await.unwrap_err().is_cancelled());
    gate.notify_one();
    let world = world.restart().await;
    let _resumed = worker(&world.fixture);
    for id in &normal[..5] {
        world.is(id, "in_sync").await;
    }
    assert_eq!(world.books().drafts.len(), 5);
    // Sending the same selection again finds nothing to repeat.
    let again = world.fixture.call("POST", path, body).await;
    assert_eq!(again.1["queued"], 0, "{}", again.1);
    let left = world.sync(|view| view["backfill"]["pending"] == 0).await["backfill"].clone();
    assert_eq!(left["sent"], 5);
    assert_eq!(left["rows"].as_array().unwrap().len(), 3);
    assert!(row(&left, "old-5")["token"].is_string());
    let body = json!({"backfill": left["id"]});
    let (code, closed) = world.fixture.call("DELETE", BACKFILL, body).await;
    assert_eq!(code, StatusCode::OK, "{closed}");
    assert!(closed["backfill"].is_null());
    let rest = start_backfill(&world, Value::Null).await;
    assert_eq!(rest["rows"].as_array().unwrap().len(), 4);
}

#[tokio::test]
async fn an_existing_erp_invoice_is_linked_instead_of_duplicated() {
    let world = World::new().await;
    let _worker = worker(&world.fixture);
    // An accountant entered these by hand. They do not name a BillCraft invoice.
    for id in ["by-hand", "other"] {
        world.sent(id, &[]).await;
    }
    for row in world.books().drafts.values_mut() {
        row.document = None;
        row.content.total.as_mut().unwrap().amount = "1200.00".into();
    }
    {
        let db = world.fixture.store.db.lock().unwrap();
        db.execute_batch(
            "DELETE FROM erp_links; DELETE FROM erp_transfer_requests; DELETE FROM erp_transfers;",
        )
        .unwrap();
    }
    let writes = world.count(Operation::UpsertInvoice);
    let uploads = world.count(Operation::AttachOriginal);
    let row = world.try_preview(&["by-hand"]).await.1["invoices"][0].clone();
    let finding = row["findings"].as_array().unwrap().iter();
    let same = finding.clone().find(|found| found["code"] == "same_number");
    let record = same.unwrap()["records"][0]["id"].clone();
    let attach = |document: &'static str, record: Value| {
        let world = &world;
        async move {
            let body = json!({"document": document, "record": record});
            world.post("/api/erp-links", body).await
        }
    };
    let (code, linked) = attach("by-hand", record.clone()).await;
    assert_eq!(code, StatusCode::OK, "{linked}");
    assert_eq!(linked["status"], "kept");
    assert_eq!(field(&linked["overwrite"], "total")["before"], "1200 EUR");
    for (document, record) in [
        ("by-hand", json!("sent-2")),
        ("other", record.clone()),
        ("other", json!("unknown")),
    ] {
        let (code, reply) = attach(document, record).await;
        assert_eq!(code, StatusCode::CONFLICT, "{reply}");
    }
    world.unattended(true).await;
    // The link counts even though the ERP does not know about it.
    let preview = world.try_preview(&["by-hand"]).await.1["invoices"][0].clone();
    assert_eq!(preview["status"], "in_erp");
    assert!(preview["transfer_token"].is_null());
    world.edit("by-hand", |doc| doc.amount = Some(1.0));
    settle().await;
    let changed = world.is("by-hand", "changes_not_sent").await;
    assert_eq!(world.count(Operation::UpsertInvoice), writes);
    assert_eq!(world.count(Operation::AttachOriginal), uploads);
    let (code, _) = world
        .act_on("by-hand", "overwrite", &changed["version"])
        .await;
    assert_eq!(code, StatusCode::OK);
    world.is("by-hand", "in_sync").await;
    assert_eq!(world.erp_total("by-hand"), "1");
}

fn backup(world: &World, documents: bool, settings: bool) -> tempfile::NamedTempFile {
    let contents = crate::archive::Contents {
        documents,
        settings,
        credentials: settings,
    };
    let folder = world.fixture.directory.path();
    crate::archive::backup_file(&world.fixture.store, folder, contents).unwrap()
}

/// Continues with the restored data. The original installation is gone.
fn restore(world: World, backup: &tempfile::NamedTempFile) -> World {
    let World {
        fixture,
        books,
        vendor,
        service,
    } = world;
    let path = fixture.directory.path().join("restored");
    crate::archive::restore(backup.path(), &path).unwrap();
    World {
        fixture: open_fixture(fixture.directory, &path, fixture.org, fixture.source),
        books,
        vendor,
        service,
    }
}

#[tokio::test]
async fn an_older_backup_restores_links_without_creating_duplicates() {
    let world = World::new().await;
    let old = worker(&world.fixture);
    world.sent("linked", &[]).await;
    world.unattended(true).await;
    world.invoice("later", &[]);
    save_pdf(&world.fixture, "later", b"%PDF-1.7 later");
    world.is("later", "in_sync").await;
    // As if the second invoice was sent only after the backup.
    {
        let db = world.fixture.store.db.lock().unwrap();
        for table in ["erp_links", "erp_transfers"] {
            db.execute(&format!("DELETE FROM {table} WHERE document='later'"), [])
                .unwrap();
        }
    }
    let file = backup(&world, true, true);
    world.edit("linked", |doc| doc.amount = Some(50.0));
    wait_for(|| (world.erp_total("linked") == "50").then_some(())).await;
    old.abort();
    let world = restore(world, &file);
    let overview = world.fixture.overview().await;
    let connection = &overview["connection"];
    assert_eq!(connection["status"], "disabled");
    assert_eq!(connection["credential_saved"], false);
    assert_eq!(connection["unattended"], false);
    let (code, _) = world.fixture.enable().await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "the credential is missing");
    let _worker = worker(&world.fixture);
    settle().await;
    let calls = world.books().seen.len();
    settle().await;
    assert_eq!(world.books().seen.len(), calls);
    assert_eq!(
        world.fixture.save_credential(json!(SECRET)).await.0,
        StatusCode::OK
    );
    assert_eq!(world.fixture.enable().await.0, StatusCode::OK);
    // The ERP has a newer version than the backup, which counts like an edit.
    let newer = world.is("linked", "edited").await;
    assert_eq!(field(&newer["edits"], "total")["after"], "50 EUR");
    let backfill = start_backfill(&world, Value::Null).await;
    let rows = backfill["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["document"], "later");
    assert_eq!(rows[0]["preview"]["status"], "in_erp");
    let record = rows[0]["preview"]["findings"][0]["records"][0]["id"].clone();
    let body = json!({"document": "later", "record": record});
    let (code, linked) = world.post("/api/erp-links", body).await;
    assert_eq!(code, StatusCode::OK, "{linked}");
    assert_eq!(world.books().drafts.len(), 2);
}

#[tokio::test]
async fn a_backup_during_a_transfer_reconciles_it_after_the_restore() {
    let world = World::new().await;
    let id = "in-between";
    let token = a_ready_invoice(&world, id).await;
    enqueue(&world.fixture, &token).await;
    // The backup knows the transfer, but not that it was sent right afterwards.
    let file = backup(&world, true, true);
    let old = worker(&world.fixture);
    world.is(id, "in_sync").await;
    old.abort();
    let world = restore(world, &file);
    world.fixture.save_credential(json!(SECRET)).await;
    assert_eq!(world.fixture.enable().await.0, StatusCode::OK);
    let _worker = worker(&world.fixture);
    world.is(id, "in_sync").await;
    status(&world.fixture, id, |view| view["phase"] == "complete").await;
    let books = world.books();
    assert_eq!((books.drafts.len(), books.uploads.len()), (1, 1));
}

#[tokio::test]
async fn backups_contain_links_only_together_with_their_invoices() {
    let world = World::new().await;
    let sender = worker(&world.fixture);
    world.sent("kept", &[]).await;
    sender.abort();
    let manifest = |file: &tempfile::NamedTempFile| {
        let mut zip = zip::ZipArchive::new(file.reopen().unwrap()).unwrap();
        let entry = zip.by_name("billcraft-backup.json").unwrap();
        serde_json::from_reader::<_, Value>(entry).unwrap()
    };
    let invoices = manifest(&backup(&world, true, false));
    assert_eq!(invoices["erp"][0]["links"][0]["record"], "sent-1");
    let full = manifest(&backup(&world, true, true)).to_string();
    assert!(full.contains("sent-1") && !full.contains("marker-"));
    assert_eq!(invoices["erp"][0]["mappings"][0]["id"], "V1");
    assert!(manifest(&backup(&world, false, true)).get("erp").is_none());
    // A manipulated backup cannot make BillCraft show a link to another site.
    let mut entry = invoices["erp"].clone();
    entry[0]["links"][0]["url"] = json!("javascript:alert(1)");
    let store = &world.fixture.store;
    store.read(|state| {
        let mut db = store.db.lock().unwrap();
        let entries = serde_json::from_value(entry).unwrap();
        crate::financial::backup::restore(&mut db, state, entries).unwrap();
    });
    assert!(world.link("kept", |_| true).await["url"].is_null());
}

#[tokio::test]
async fn invoices_sent_by_an_earlier_version_get_links() {
    let world = World::new().await;
    let sender = worker(&world.fixture);
    world.sent("earlier", &[]).await;
    sender.abort();
    let _ = sender.await;
    {
        let db = world.fixture.store.db.lock().unwrap();
        db.execute_batch(
            "DROP TABLE erp_links; ALTER TABLE erp_connections DROP COLUMN unattended;
             ALTER TABLE erp_transfers DROP COLUMN priority; PRAGMA user_version = 8;",
        )
        .unwrap();
    }
    world.in_erp("earlier", total("3.00"));
    let world = world.restart().await;
    let _worker = worker(&world.fixture);
    let edited = world.is("earlier", "edited").await;
    // There is no earlier reading to compare with.
    assert_eq!(edited["edits_from_sent"], true);
    assert_eq!(field(&edited["edits"], "total")["after"], "3 EUR");
}
