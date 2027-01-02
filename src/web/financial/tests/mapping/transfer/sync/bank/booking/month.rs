//! A whole month, from the uploaded invoice to the package for the tax adviser. Every payment must
//! end up in the package or be named as open.
use super::*;
use std::collections::BTreeSet;

/// The lines of a manifest, by column name.
pub(super) fn manifest(file: &[u8]) -> Vec<BTreeMap<String, String>> {
    let text = std::str::from_utf8(file).unwrap();
    let mut lines = text.trim_start_matches('\u{feff}').lines();
    let columns: Vec<_> = lines.next().unwrap().split(',').collect();
    lines
        .map(|line| {
            // No value of this test has a quoted comma.
            let values = line.split(',').map(str::to_owned);
            columns
                .iter()
                .map(|name| (*name).to_owned())
                .zip(values)
                .collect()
        })
        .collect()
}

pub(super) fn cents(amount: &str) -> i64 {
    amount.replace('.', "").parse().unwrap()
}

impl Office {
    /// A scan with the details that its sender knows, through the upload that scanners use.
    async fn scan(&self, number: &str, date: NaiveDate) -> String {
        let details = json!({"vendor": "Acme", "invoice_id": number, "amount": 100.0,
            "currency": "EUR", "date": date});
        let mut body = Vec::new();
        for (name, kind, content) in [
            (
                "file\"; filename=\"scan.pdf",
                "application/pdf",
                format!("%PDF-1.7 {number}"),
            ),
            ("metadata", "application/json", details.to_string()),
        ] {
            let part = format!(
                "--part\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\
                 Content-Type: {kind}\r\n\r\n{content}\r\n"
            );
            body.extend(part.into_bytes());
        }
        body.extend(b"--part--\r\n");
        let request = Request::post("/api/documents/upload?mode=scan")
            .header("X-Org", &self.world.fixture.org)
            .header(header::CONTENT_TYPE, "multipart/form-data; boundary=part")
            .body(Body::from(body))
            .unwrap();
        let router = self.world.fixture.router.clone();
        let response = router.oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await;
        let reply: Value = serde_json::from_slice(&bytes.unwrap()).unwrap();
        assert_eq!(status, StatusCode::OK, "{reply}");
        reply["id"].as_str().unwrap().into()
    }

    /// A request that the web page sends.
    async fn ask(&self, method: &str, path: &str, body: Value) {
        let (code, reply) = self.world.fixture.call(method, path, body).await;
        assert_eq!(code, StatusCode::OK, "{path}: {reply}");
    }

    /// The state of the automatic export of last month.
    async fn state(&self, dest: &str) -> String {
        let row = self.month(dest, day(1, 1)).await;
        row["job"]["status"].as_str().unwrap().into()
    }
}

#[tokio::test]
async fn a_month_goes_from_the_scan_to_the_adviser() {
    let office = Office::new().await;
    let world = &office.world;
    let hook = notifications::Hook::new().await;
    let private = world.tag("Private", None);
    assert_eq!(world.exclude(&private, true).await, StatusCode::OK);
    let dest = office.adviser().await;

    // A scan arrives without a tag. A person assigns it and sends it to the ERP.
    let scan = office.scan("S-1", day(2, 20)).await;
    world.map_vendor().await;
    let store = &world.fixture.store;
    store
        .update_documents(|state| {
            let mut docs = state.documents.iter_mut();
            let doc = docs.find(|doc| doc.id == scan).unwrap();
            assert!(
                crate::type_check::open(doc).is_some(),
                "Its text is not read yet"
            );
            doc.type_check = None;
        })
        .unwrap();
    let matched = world.fixture.store.read(|state| {
        let mut docs = state.documents.iter();
        docs.find(|doc| doc.id == scan).unwrap().vendor_id.clone()
    });
    let vendor = json!({"action": "select", "vendor_id": world.vendor,
        "previous_vendor_id": matched});
    let path = format!("/api/documents/{scan}/vendor");
    office.ask("PATCH", &path, vendor).await;
    let paid = json!({"invoice_details": {"fields": {"payment_method": "transfer"}}});
    office
        .ask("PATCH", &format!("/api/documents/{scan}"), paid)
        .await;
    let accept = json!({"ids": [scan], "status": "accepted"});
    office.ask("POST", "/api/documents/status", accept).await;
    enqueue(&world.fixture, &token(world, &scan).await).await;
    world.is(&scan, "in_sync").await;
    world.in_erp(&scan, |row| {
        row.state = InvoiceState::Posted;
        row.content.total = Some(money("100.00", "EUR"));
    });
    world.settle_in_erp(&scan, "0.00", "0.00");
    let record = |id: &str| {
        let books = world.books();
        let mut rows = books.drafts.values();
        let row = rows.find(|row| row.document.as_deref() == Some(id));
        row.unwrap().version.record.id.clone()
    };

    // The other invoices cover a month boundary, one booking for two invoices, a foreign currency,
    // a returned payment, a private invoice and one that nobody paid.
    let scanned = office.pay("scan", day(1, 2), &record(&scan), "-100.00");
    let split = office.invoice("split").await;
    office.pay("early", day(2, 27), &split, "-40.00");
    office.pay("rest", day(1, 1), &split, "-60.00");
    let (first, second) = (
        office.invoice("first").await,
        office.invoice("second").await,
    );
    let mut shared = office.ledger.booking("t-shared", 0, "-200.00");
    shared.booking_date = day(1, 5);
    let mut dollars = office.ledger.booking("t-dollars", 0, "-110.00");
    dollars.booking_date = day(1, 6);
    dollars.amount.currency = "USD".into();
    let foreign = office.invoice("foreign").await;
    let mut exchanged = office
        .ledger
        .allocation("dollars", &dollars, &foreign, "-110.00");
    exchanged.bank_amount.currency = "USD".into();
    exchanged.invoice_amount = Some(money("-100.00", "EUR"));
    // Nobody matched this payment in the ERP.
    let mut unmatched = office.ledger.booking("t-unmatched", 0, "-12.34");
    unmatched.booking_date = day(1, 7);
    {
        let mut books = world.books();
        books.allocations.extend([
            office
                .ledger
                .allocation("first", &shared, &first, "-100.00"),
            office
                .ledger
                .allocation("second", &shared, &second, "-100.00"),
            exchanged,
        ]);
        books.bookings.extend([shared, dollars, unmatched]);
    }
    let returned = office.invoice("returned").await;
    let payment = office.pay("returned", day(1, 8), &returned, "-100.00");
    office.undo(&payment, day(1, 9));
    world.settle_in_erp("returned", "100.00", "0.00");
    let secret = office.invoice("secret").await;
    office.pay("secret", day(1, 10), &secret, "-100.00");
    world.edit("secret", |doc| {
        doc.vendor = "Hidden Clinic".into();
        doc.tags.manual = vec![private.clone()];
    });
    office.unpaid("open").await;
    office.due("open", ago(1));
    // The ERP also has a paid invoice that BillCraft never got.
    let missing = office.pay("missing", day(1, 11), "nowhere", "-30.00");
    let complete = world.books().complete;
    world.books().complete = Some(DateRange {
        from: day(4, 1),
        through: day(1, 20),
    });
    world.refresh().await;
    office.check().await;
    for id in [
        scan.as_str(),
        "split",
        "first",
        "second",
        "foreign",
        "secret",
    ] {
        world.paid(id, "paid").await;
    }

    // The month is not complete, so nothing is written, and a message says so without names.
    office.schedule(&dest, day(1, 1), 0).await;
    office.tick(0).await;
    assert_eq!(office.state(&dest).await, "needs_review");
    assert!(files(&office.folder).is_empty());
    let problems = office.month(&dest, day(1, 1)).await["job"]["problems"].to_string();
    for part in ["does not confirm", "1 invoice is blocked", "1 paid invoice"] {
        assert!(problems.contains(part), "{problems}");
    }
    let wanted = json!({"overdue": true, "monthly_export": true, "other": true});
    office.notify(&hook, wanted).await;
    office.later(0, 0).await;
    let messages = hook.take();
    assert_eq!(messages.len(), 1);
    let kinds = messages[0].1["counts"].to_string();
    assert!(kinds.contains("monthly_export"), "{kinds}");
    assert!(!kinds.contains("overdue"), "the due date is not covered");
    for name in ["Acme", "Hidden", "S-1"] {
        assert!(!messages[0].1.to_string().contains(name));
    }

    // A person tags the scan, and the accountant corrects the wrong match in the ERP. The bank data
    // arrives as well, but the folder is not available.
    let path = format!("/api/documents/{scan}/tags");
    office
        .ask("POST", &path, json!({"tag_id": office.house}))
        .await;
    let view = office.preview(&dest, day(1, 1)).await;
    assert_eq!(view["blocked"], json!([]), "{view}");
    {
        let mut books = world.books();
        let all = books.allocations.iter_mut();
        let wrong = all
            .into_iter()
            .find(|row| row.version.record == missing.version.record)
            .unwrap();
        wrong.status = BankStatus::Retracted;
        wrong.version.revision = "2".into();
        wrong.provenance = provenance();
        books.complete = complete;
    }
    world.refresh().await;
    std::fs::write(&office.folder, "not a folder").unwrap();
    office.tick(2).await;
    assert_ne!(office.state(&dest).await, "complete");
    std::fs::remove_file(&office.folder).unwrap();
    office.tick(4).await;
    assert_eq!(office.state(&dest).await, "complete");
    let row = office.month(&dest, day(1, 1)).await;
    assert_eq!(row["revisions"].as_array().unwrap().len(), 1, "{row}");

    // Exactly these files, and the manifest accounts for every matched payment.
    let month = name(day(1, 1));
    let out = files(&office.folder);
    let path = |date: NaiveDate, rest: &str| format!("{month}/House 1/{date}_Acme_{rest}.pdf");
    let expected = BTreeSet::from([
        path(day(1, 1), "60.00"),
        path(day(1, 2), "100.00"),
        path(day(1, 5), "100.00"),
        path(day(1, 5), "100.00-second"),
        path(day(1, 6), "100.00"),
        format!("{month}/export_manifest.csv"),
        format!("{month}/reconciliation_report.pdf"),
    ]);
    assert!(out.keys().eq(&expected), "{:?}", out.keys());
    assert_eq!(out[&path(day(1, 2), "100.00")], b"%PDF-1.7 S-1");
    let lines = manifest(&out[&format!("{month}/export_manifest.csv")]);
    let mut paid: BTreeMap<&str, i64> = BTreeMap::new();
    for line in lines.iter().filter(|line| line["status"] == "exported") {
        *paid.entry(&line["invoice_number"]).or_default() += cents(&line["allocated_amount"]);
        assert!(out.contains_key(&line["path"]), "{line:?}");
    }
    assert_eq!(
        paid,
        [
            ("INV-first", 10_000),
            ("INV-foreign", 10_000),
            ("INV-second", 10_000),
            ("INV-split", 6_000),
            ("S-1", 10_000),
        ]
        .into()
    );
    // What is not in the package can still be found in the ERP's bookings.
    let open: Vec<_> = world.entries(day(1, 1)).await;
    let matching = |id: &str| {
        let row = open.iter().find(|row| row["transaction"] == id).unwrap();
        row["matching"].as_str().unwrap().to_owned()
    };
    assert_eq!(matching("t-unmatched"), "unmatched");
    assert_eq!(matching("t-missing"), "unmatched");
    assert_eq!(matching("t-secret"), "matched");
    // The preview names the returned payment, which has no file.
    let preview = office.preview(&dest, day(1, 1)).await;
    assert!(
        preview["skipped"].to_string().contains("INV-returned"),
        "{preview}"
    );
    let report = &out[&format!("{month}/reconciliation_report.pdf")];
    let tools = crate::pdf_text::Tools::from_env();
    let report = crate::pdf_text::extract(report, &tools, &Default::default()).await;
    let lines = &out[&format!("{month}/export_manifest.csv")];
    for text in [report.text.as_str(), std::str::from_utf8(lines).unwrap()] {
        assert!(text.contains("INV-first"), "{text}");
        assert!(
            !text.contains("Hidden") && !text.contains("secret"),
            "{text}"
        );
    }
    let overview = office.overview().await;
    let issues = overview["issues"].as_array().unwrap().iter();
    let ids: Vec<_> = issues.map(|issue| issue["id"].as_str().unwrap()).collect();
    assert!(ids.contains(&"overdue:open"), "{ids:?}");
    assert!(!ids.iter().any(|id| id.starts_with("monthly_export")));

    // The ERP cannot be reached. Nothing that was known disappears, and nothing is written.
    world.books().status = Some(503);
    office.sql("UPDATE erp_bank_windows SET refreshed=refreshed-2592000, due=0");
    let (code, _) = world.bank("POST", "/refresh", json!({})).await;
    assert_eq!(code, StatusCode::OK);
    wait_for(|| {
        let db = world.fixture.store.db.lock().unwrap();
        let failed = "SELECT count(*) > 0 FROM erp_bank_windows WHERE problem IS NOT NULL";
        let failed: bool = db.query_row(failed, [], |row| row.get(0)).unwrap();
        failed.then_some(())
    })
    .await;
    office.tick(6).await;
    assert_eq!(files(&office.folder), out);
    assert_eq!(office.overview().await["bank_data_old"], true);
    hook.take();
    office.later(1, 0).await;
    let messages = hook.take();
    let [(_, message)] = &messages[..] else {
        panic!("{messages:?}")
    };
    assert_eq!(message["payments_on_hold"], true);
    assert!(!message["counts"].to_string().contains("overdue"));
    assert_eq!(
        world.payment(&scan).await["payments"][0]["standing"],
        "confirmed"
    );
    world.books().status = None;
    clear_cooldown(world);
    world.refresh().await;

    // A payment of the month is taken back later. Only a person sends the correction.
    office.undo(&scanned, day(1, 25));
    world.refresh().await;
    office.tick(8).await;
    assert_eq!(files(&office.folder), out);
    assert_eq!(office.month(&dest, day(1, 1)).await["changed"], true);
    assert_eq!(office.saved(&dest, day(1, 1)).await["revision"], 2);
    let corrected = files(&office.folder);
    assert!(out.iter().all(|(path, file)| corrected[path] == *file));
    let lines = manifest(&corrected[&format!("{month}/export_manifest_r2.csv")]);
    let of = |status: &str| -> BTreeSet<&str> {
        let lines = lines.iter().filter(|line| line["status"] == status);
        lines.map(|line| line["invoice_number"].as_str()).collect()
    };
    let kept = ["INV-first", "INV-foreign", "INV-second", "INV-split"];
    assert_eq!(of("exported"), kept.into());
    assert_eq!(of("withdrawn"), ["S-1"].into());

    // Another organization sees none of it.
    for path in [
        format!("{EXPORT}?destination_id={dest}"),
        format!("/api/erp-payments/{scan}"),
    ] {
        let reply = world
            .fixture
            .call_as("other-org", "GET", &path, Value::Null);
        assert_eq!(reply.await.0, StatusCode::NOT_FOUND, "{path}");
    }
    let reply = world
        .fixture
        .call_as("other-org", "GET", "/api/attention", Value::Null);
    assert_eq!(reply.await.1["issues"], json!([]));

    // A restored copy knows the same revisions and waits for a person, although a month is due that
    // was never exported.
    office.edit(&dest, |schedule| schedule.since = name(day(2, 1)));
    let contents = crate::archive::Contents {
        documents: true,
        settings: true,
        credentials: true,
    };
    let base = world.fixture.directory.path();
    let backup = crate::archive::backup_file(&world.fixture.store, base, contents).unwrap();
    let target = base.join("restored");
    crate::archive::restore(backup.path(), &target).unwrap();
    let copy = Arc::new(Store::open(&target).unwrap());
    assert_eq!(rows(&copy), rows(&world.fixture.store));
    // The copy has no bookings, so it would write nothing in any case. The pause is what counts.
    let paused = |store: &Store| {
        store.read(|state| {
            let mut all = state.destinations.iter();
            let booking = all.find(|entry| entry.id == dest).unwrap().booking.as_ref();
            booking.unwrap().schedule.as_ref().unwrap().paused
        })
    };
    assert!(paused(&copy) && !paused(&world.fixture.store));
    let jobs = |store: &Store| -> u32 {
        let query = "SELECT count(*) FROM booking_jobs WHERE month=?1";
        let db = store.db.lock().unwrap();
        db.query_row(query, [name(day(2, 1))], |row| row.get(0))
            .unwrap()
    };
    crate::export::booking::schedule::tick(&copy, Utc::now());
    crate::notifications::tick(&copy, Utc::now()).await;
    assert_eq!(jobs(&copy), 0);
    assert_eq!(files(&office.folder), corrected);
    assert!(hook.take().is_empty());
    office.tick(10).await;
    let written = files(&office.folder);
    let early = format!("{}/export_manifest.csv", name(day(2, 1)));
    assert!(written.contains_key(&early), "the original exports it");
}
