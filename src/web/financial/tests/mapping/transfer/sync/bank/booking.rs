//! Monthly packages by booking date, made from what the mock ERP reported.
use super::*;
use chrono::Months;
use std::collections::BTreeMap;
use std::io::Read;

mod attention;
mod month;
mod notifications;
mod overview;
mod records;
mod shares;

const PREVIEW: &str = "/api/booking-exports/preview";
const EXPORT: &str = "/api/booking-exports";

/// A day of an earlier month, so all months in these tests are over.
fn day(months: u32, day: u32) -> NaiveDate {
    let today = chrono::Local::now().date_naive();
    let first = today.with_day(1).unwrap();
    let month = first.checked_sub_months(Months::new(months)).unwrap();
    month.with_day(day).unwrap()
}

fn name(date: NaiveDate) -> String {
    date.format("%Y-%m").to_string()
}

struct Office {
    world: World,
    _worker: tokio::task::JoinHandle<()>,
    ledger: Ledger,
    group: String,
    house: String,
    folder: std::path::PathBuf,
}

impl Office {
    async fn new() -> Self {
        let world = World::new().await;
        world.books().bank_accounts = named(&[(ACCOUNT, "Giro")]);
        world.books().complete = Some(DateRange {
            from: day(4, 1),
            through: ago(0),
        });
        let worker = worker(&world.fixture);
        let ledger = Ledger {
            scope: world.scope().await,
        };
        world.select(ACCOUNT, json!(day(3, 1))).await;
        let group = world.group("Cost center", crate::model::Requirement::Optional);
        let house = world.tag("House 1", Some(&group));
        let folder = world.fixture.directory.path().join("out");
        Self {
            world,
            _worker: worker,
            ledger,
            group,
            house,
            folder,
        }
    }

    /// An invoice of 100 EUR from two months ago, in the ERP and tagged.
    async fn invoice(&self, id: &str) -> String {
        let record = self.world.posted(id, "0.00", "0.00").await;
        self.world.edit(id, |doc| {
            doc.date = day(2, 20).to_string();
            doc.tags.manual = vec![self.house.clone()];
        });
        record
    }

    fn pay(&self, id: &str, date: NaiveDate, record: &str, amount: &str) -> Allocation {
        let mut booking = self.ledger.booking(&format!("t-{id}"), 0, amount);
        booking.booking_date = date;
        let allocation = self.ledger.allocation(id, &booking, record, amount);
        let mut books = self.world.books();
        books.bookings.push(booking);
        books.allocations.push(allocation.clone());
        allocation
    }

    /// The bank returns the money of a payment.
    fn undo(&self, payment: &Allocation, date: NaiveDate) {
        let amount = payment.bank_amount.amount.trim_start_matches('-');
        let id = &payment.version.record.id;
        let mut booking = self.ledger.booking(&format!("back-{id}"), 0, amount);
        booking.booking_date = date;
        let invoice = &payment.invoice.id;
        let undo = format!("undo-{id}");
        let mut reversal = self.ledger.allocation(&undo, &booking, invoice, amount);
        reversal.status = BankStatus::Reversed;
        reversal.reverses = Some(payment.version.record.clone());
        let mut books = self.world.books();
        books.bookings.push(booking);
        books.allocations.push(reversal);
    }

    async fn destination(&self, folder: &std::path::Path, excluded: Value) -> (StatusCode, Value) {
        let mut booking = json!({"group": self.group});
        if !excluded.is_null() {
            booking["excluded_tags"] = excluded;
        }
        let body = json!({"type": "billcraft-folder", "name": "Adviser", "booking": booking,
            "fields": {"directoryPath": folder}});
        let fixture = &self.world.fixture;
        fixture.call("POST", "/api/destinations", body).await
    }

    async fn adviser(&self) -> String {
        let (code, dest) = self.destination(&self.folder, Value::Null).await;
        assert_eq!(code, StatusCode::OK, "{dest}");
        assert_eq!(dest["manual_only"], true);
        dest["id"].as_str().unwrap().into()
    }

    async fn preview(&self, dest: &str, date: NaiveDate) -> Value {
        let body = json!({"destination_id": dest, "month": name(date)});
        let (code, reply) = self.world.fixture.call("POST", PREVIEW, body).await;
        assert_eq!(code, StatusCode::OK, "{reply}");
        reply
    }

    async fn save(&self, dest: &str, date: NaiveDate, token: &Value) -> (StatusCode, Value) {
        let body = json!({"destination_id": dest, "month": name(date), "output": "folder",
            "confirmation": token});
        self.world.fixture.call("POST", EXPORT, body).await
    }

    async fn saved(&self, dest: &str, date: NaiveDate) -> Value {
        let token = self.preview(dest, date).await["validation_token"].clone();
        let (code, reply) = self.save(dest, date, &token).await;
        assert_eq!(code, StatusCode::OK, "{reply}");
        reply["run"].clone()
    }

    async fn zip(&self, body: &Value) -> BTreeMap<String, Vec<u8>> {
        let request = Request::post(EXPORT)
            .header("X-Org", &self.world.fixture.org)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let router = self.world.fixture.router.clone();
        let response = router.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 24).await;
        let bytes = std::io::Cursor::new(bytes.unwrap().to_vec());
        let mut zip = zip::ZipArchive::new(bytes).unwrap();
        (0..zip.len())
            .map(|index| {
                let mut file = zip.by_index(index).unwrap();
                let mut content = Vec::new();
                file.read_to_end(&mut content).unwrap();
                (file.name().to_owned(), content)
            })
            .collect()
    }
}

/// Every file below a folder, by relative path.
fn files(root: &std::path::Path) -> BTreeMap<String, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut open = vec![root.to_path_buf()];
    while let Some(dir) = open.pop() {
        for entry in std::fs::read_dir(dir).into_iter().flatten() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                open.push(path);
            } else {
                let relative = path.strip_prefix(root).unwrap().to_str().unwrap();
                found.insert(relative.replace('\\', "/"), std::fs::read(&path).unwrap());
            }
        }
    }
    found
}

fn lines(file: &[u8]) -> Vec<String> {
    let text = std::str::from_utf8(file).unwrap();
    text.lines().skip(1).map(str::to_owned).collect()
}

fn rows(store: &Store) -> Vec<String> {
    let db = store.db.lock().unwrap();
    let mut query = db
        .prepare("SELECT data FROM booking_exports ORDER BY month, revision")
        .unwrap();
    let rows = query.query_map([], |row| row.get(0)).unwrap();
    rows.map(Result::unwrap).collect()
}

#[tokio::test]
async fn a_package_follows_booking_dates_and_keeps_its_history() {
    let office = Office::new().await;
    let world = &office.world;
    let late = office.invoice("late").await;
    let split = office.invoice("split").await;
    office.pay("p1", day(1, 3), &late, "-100.00");
    office.pay("p2", day(2, 25), &split, "-30.00");
    office.pay("p3", day(1, 5), &split, "-20.50");
    let last = office.pay("p4", day(1, 9), &split, "-49.50");
    world.refresh().await;
    world.paid("late", "paid").await;
    world.paid("split", "paid").await;
    let dest = office.adviser().await;
    let (before, after) = (name(day(2, 1)), name(day(1, 1)));

    // The invoice of the earlier month was paid later, so only the split one is here.
    let first = office.preview(&dest, day(2, 1)).await;
    assert_eq!(first["items"].as_array().unwrap().len(), 1, "{first}");
    assert_eq!(first["items"][0]["paid"]["amount"], "30.00");
    assert_eq!(first["gaps"], json!([]));
    let run = office.saved(&dest, day(2, 1)).await;
    let later = office.saved(&dest, day(1, 1)).await;
    let out = files(&office.folder);
    let mut expected = [
        format!("{before}/House 1/{}_Acme_30.00.pdf", day(2, 25)),
        format!("{before}/export_manifest.csv"),
        format!("{before}/reconciliation_report.pdf"),
        format!("{after}/House 1/{}_Acme_100.00.pdf", day(1, 3)),
        format!("{after}/House 1/{}_Acme_70.00.pdf", day(1, 5)),
        format!("{after}/export_manifest.csv"),
        format!("{after}/reconciliation_report.pdf"),
    ];
    assert_eq!(out[&expected[0]], b"%PDF-1.7 split");
    expected.sort_unstable();
    assert!(out.keys().eq(expected.iter()), "{:?}", out.keys());
    let manifest = lines(&out[&format!("{after}/export_manifest.csv")]);
    assert_eq!(manifest.len(), 3, "{manifest:?}");
    let parts: Vec<_> = manifest.iter().filter(|l| l.contains(",split,")).collect();
    let amounts = ",20.50,EUR,-20.50,EUR,100.00,";
    assert!(parts[0].contains(amounts), "{parts:?}");
    let other = format!(",{before},");
    assert!(parts.iter().all(|line| line.contains(&other)));

    // A repeat changes nothing, and the ZIP has the same files.
    assert_eq!(office.preview(&dest, day(2, 1)).await["change"], "none");
    assert_eq!(office.saved(&dest, day(2, 1)).await, run);
    assert_eq!(files(&office.folder), out);
    let query = json!({"destination_id": dest, "month": after, "output": "zip",
        "repeat": later["id"]});
    let zip = office.zip(&query).await;
    let of_month = out.iter().filter(|(path, _)| path.starts_with(&after));
    assert!(zip.iter().eq(of_month));

    // A new tag needs a new decision, and an old preview does not count.
    let stale = office.preview(&dest, day(1, 1)).await["validation_token"].clone();
    let garden = world.tag("Garden", Some(&office.group));
    world.edit("late", |doc| doc.tags.manual = vec![garden]);
    let (code, reply) = office.save(&dest, day(1, 1), &stale).await;
    assert_eq!(code, StatusCode::CONFLICT);
    assert_eq!(reply["preview"]["change"], "correction");
    assert_eq!(files(&office.folder), out);
    // Repeating still gives what the recipient already has.
    assert_eq!(office.zip(&query).await, zip);

    // The ERP also reverses a payment before the correction is made.
    office.undo(&last, day(1, 20));
    world.refresh().await;
    let run = office.saved(&dest, day(1, 1)).await;
    assert_eq!(run["revision"], 2);
    let corrected = files(&office.folder);
    // Nothing disappears, and the new manifest says what no longer counts.
    assert!(out.iter().all(|(path, file)| corrected[path] == *file));
    for path in [
        format!("{after}/Garden/{}_Acme_100.00.pdf", day(1, 3)),
        format!("{after}/House 1/{}_Acme_20.50.pdf", day(1, 5)),
    ] {
        assert!(corrected.contains_key(&path), "{path}");
    }
    let manifest = lines(&corrected[&format!("{after}/export_manifest_r2.csv")]);
    let replaced = manifest.iter().filter(|l| l.contains(",replaced,"));
    assert_eq!(replaced.count(), 2, "{manifest:?}");

    // A restored installation continues with the same revision.
    let contents = crate::archive::Contents {
        documents: true,
        settings: true,
        credentials: false,
    };
    let base = world.fixture.directory.path();
    let backup = crate::archive::backup_file(&world.fixture.store, base, contents).unwrap();
    let target = base.join("restored");
    crate::archive::restore(backup.path(), &target).unwrap();
    let restored = rows(&Store::open(&target).unwrap());
    assert_eq!(restored, rows(&world.fixture.store));
    assert_eq!(restored.len(), 3);
}

#[tokio::test]
async fn a_supplier_name_from_a_register_keeps_its_source() {
    let office = Office::new().await;
    let world = &office.world;
    let record = office.invoice("one").await;
    let secret = office.invoice("secret").await;
    office.pay("p1", day(2, 25), &record, "-100.00");
    office.pay("p2", day(2, 26), &secret, "-100.00");
    world.refresh().await;
    world.paid("one", "paid").await;
    let private = world.tag("Private", None);
    world.edit("secret", |doc| doc.tags.manual.push(private.clone()));
    let (_, dest) = office.destination(&office.folder, json!([private])).await;
    let dest = dest["id"].as_str().unwrap();
    let credit = |text: Option<&str>| {
        world.fixture.store.update(|state| {
            for vendor in &mut state.vendors {
                vendor.register_source = text.map(|text| {
                    serde_json::from_value(json!({
                        "source": text, "jurisdiction": "AT", "namespace": "firmenbuch",
                        "id": "123a", "retrieved_at": "2026-12-01T00:00:00Z", "name": vendor.name,
                    }))
                    .unwrap()
                });
            }
        });
    };
    credit(Some("Data: Register"));
    let run = office.saved(dest, day(2, 1)).await;
    let out = files(&office.folder);
    let manifest = lines(&out[&format!("{}/export_manifest.csv", name(day(2, 1)))]);
    assert!(manifest[0].contains(",Acme,"), "{manifest:?}");
    let end = ",Data: Register,firmenbuch 123a,2026-12-01,no,invoice";
    assert!(manifest[0].ends_with(end), "{manifest:?}");
    // The record of the package has nothing of an invoice that it leaves out.
    let row = &rows(&world.fixture.store)[0];
    assert!(!row.contains("\"secret\""), "{row}");

    // Another credit is no reason for a correction, and a repetition keeps the old one.
    for text in [None, Some("Other")] {
        credit(text);
        let preview = office.preview(dest, day(2, 1)).await;
        assert_eq!(preview["change"], "none", "{preview}");
        assert_eq!(preview["items"][0]["change"], "same");
        assert_eq!(office.saved(dest, day(2, 1)).await, run);
        assert_eq!(files(&office.folder), out);
    }
}

#[tokio::test]
async fn a_refunded_credit_note_is_part_of_its_booking_month() {
    let office = Office::new().await;
    let world = &office.world;
    let invoice = office.invoice("invoice").await;
    let credit = office.invoice("credit").await;
    world.edit("credit", |doc| doc.doc_type = "refund".into());
    world.in_erp("credit", |row| row.content.kind = InvoiceKind::CreditNote);
    office.pay("p1", day(1, 3), &invoice, "-100.00");
    world.refresh().await;
    world.recheck("credit").await;
    world.paid("invoice", "paid").await;
    let dest = office.adviser().await;
    assert_eq!(office.saved(&dest, day(1, 1)).await["revision"], 1);

    // The refund arrives after the month was delivered.
    let refund = office.pay("p2", day(1, 9), &credit, "100.00");
    office.pay("p3", day(1, 10), "foreign", "5.00");
    for item in &mut world.books().allocations {
        if item.version.record.id != "p1" {
            item.kind = InvoiceKind::CreditNote;
        }
    }
    world.refresh().await;
    world.paid("credit", "refunded").await;
    let view = office.preview(&dest, day(1, 1)).await;
    assert_eq!(view["change"], "correction", "{view}");
    let item = &view["items"][1];
    assert_eq!(item["document"], "credit");
    assert_eq!(item["kind"], "credit_note");
    assert_eq!(item["paid"]["amount"], "-100.00");
    assert_eq!(item["total"]["amount"], "-100.00");
    assert_eq!(view["totals"][0]["amount"], "0.00");
    let missing = json!(["1 refunded credit note of the ERP is not in BillCraft"]);
    assert_eq!(view["incomplete"], missing);

    assert_eq!(office.saved(&dest, day(1, 1)).await["revision"], 2);
    let (month, out) = (name(day(1, 1)), files(&office.folder));
    let file = format!("{month}/House 1/{}_Acme_refund-100.00.pdf", day(1, 9));
    assert_eq!(out[&file], b"%PDF-1.7 credit");
    let manifest = lines(&out[&format!("{month}/export_manifest_r2.csv")]);
    let of = |id: &str| {
        let part = format!(",{id},");
        manifest.iter().find(|line| line.contains(&part)).unwrap()
    };
    assert!(of("invoice").ends_with(",invoice"), "{manifest:?}");
    assert!(of("credit").ends_with(",credit_note"), "{manifest:?}");
    assert!(of("credit").contains(",-100.00,EUR,100.00,EUR,-100.00,"));

    // Without the refund, the credit note leaves the month again.
    let mut undone = refund;
    undone.kind = InvoiceKind::CreditNote;
    undone.status = BankStatus::Retracted;
    undone.provenance = provenance();
    world.books().allocations[1] = undone;
    world.refresh().await;
    let view = office.preview(&dest, day(1, 1)).await;
    assert_eq!(view["items"].as_array().unwrap().len(), 1, "{view}");
    let skipped = &view["skipped"][0];
    assert_eq!(skipped["kind"], "credit_note");
    assert_eq!(skipped["reason"], "The refund was reversed or withdrawn");
}

#[tokio::test]
async fn corrections_respect_what_recipients_already_have() {
    let office = Office::new().await;
    let world = &office.world;
    let split = office.invoice("split").await;
    let secret = office.invoice("secret").await;
    world.edit("secret", |doc| doc.vendor = "Hidden".into());
    office.pay("p1", day(2, 25), &split, "-30.00");
    office.pay("p2", day(2, 26), &secret, "-100.00");
    world.refresh().await;
    world.paid("secret", "paid").await;
    let private = world.tag("Private", None);
    let (code, dest) = office.destination(&office.folder, json!([private])).await;
    assert_eq!(code, StatusCode::OK, "{dest}");
    let dest = dest["id"].as_str().unwrap().to_owned();
    let month = name(day(2, 1));

    let token = office.preview(&dest, day(2, 1)).await["validation_token"].clone();
    let first = office
        .zip(
            &json!({"destination_id": dest, "month": month, "output": "zip",
            "confirmation": token}),
        )
        .await;
    let view = office.preview(&dest, day(2, 1)).await;
    let id = view["previous"]["id"].clone();
    let again = json!({"destination_id": dest, "month": month, "output": "zip", "repeat": id});

    // The ZIP already named the path, so the folder cannot use another one.
    let path = format!("{month}/House 1/{}_Acme_30.00.pdf", day(2, 25));
    let file = office.folder.join(&path);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, b"mine").unwrap();
    let token = &view["validation_token"];
    let (code, reply) = office.save(&dest, day(2, 1), token).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{reply}");
    assert!(reply["error"].as_str().unwrap().contains(&path), "{reply}");
    assert_eq!(files(&office.folder).len(), 1);
    assert_eq!(office.zip(&again).await, first);
    std::fs::remove_file(&file).unwrap();
    office.saved(&dest, day(2, 1)).await;
    assert_eq!(files(&office.folder), first);

    // A later payment changes what the manifest says about the other months.
    office.pay("p3", day(1, 5), &split, "-70.00");
    world.refresh().await;
    world.paid("split", "paid").await;
    let view = office.preview(&dest, day(2, 1)).await;
    assert_eq!(view["change"], "correction");
    assert_eq!(view["items"][0]["change"], "changed");
    assert_eq!(office.saved(&dest, day(2, 1)).await["revision"], 2);
    let out = files(&office.folder);
    let manifest = lines(&out[&format!("{month}/export_manifest_r2.csv")]);
    let other = format!(",{},", name(day(1, 1)));
    assert!(manifest[0].contains(&other), "{manifest:?}");
    assert_eq!(manifest.len(), 2);

    // An exported invoice becomes private. The person sees which one, the recipient does not.
    world.edit("secret", |doc| doc.tags.manual.push(private));
    let view = office.preview(&dest, day(2, 1)).await;
    assert_eq!(view["obsolete"][0]["document"], "secret");
    assert_eq!(view["obsolete"][0]["withheld"], true);
    assert_eq!(office.saved(&dest, day(2, 1)).await["revision"], 3);
    let out = files(&office.folder);
    let manifest = lines(&out[&format!("{month}/export_manifest_r3.csv")]);
    assert_eq!(manifest.len(), 2, "{manifest:?}");
    assert!(manifest[1].contains(",withdrawn,"));
    let text = manifest.join("").to_lowercase();
    for word in ["secret", "hidden", "private"] {
        assert!(!text.contains(word), "{text}");
    }
    // Even if the invoice is deleted for good.
    world
        .fixture
        .store
        .update(|state| state.documents.retain(|doc| doc.id != "secret"));
    let view = office.preview(&dest, day(2, 1)).await;
    assert_eq!(view["change"], "none", "{view}");

    // The first revision can still be repeated, and is not mistaken for the newest one.
    assert_eq!(office.zip(&again).await, first);
    let body = json!({"destination_id": dest, "month": month, "output": "zip", "repeat": "gone"});
    let (code, _) = world.fixture.call("POST", EXPORT, body).await;
    assert_eq!(code, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn exclusions_are_explicit_and_a_broken_package_writes_nothing() {
    let office = Office::new().await;
    let world = &office.world;
    let store = &world.fixture.store;
    let ids = [
        "good", "private", "untagged", "nofile", "reversed", "vague", "trash", "double",
    ];
    let mut paid = Vec::new();
    for (date, id) in (2..).zip(ids) {
        let record = office.invoice(id).await;
        paid.push(office.pay(id, day(1, date), &record, "-100.00"));
    }
    // The ERP has a paid invoice that BillCraft does not know.
    office.pay("elsewhere", day(1, 15), "foreign", "-5.00");
    office.undo(&paid[4], day(1, 20));
    world.refresh().await;
    // The ERP leaves one payment out without a word.
    let vague = |item: &Allocation| item.version.record.id == "vague";
    world.books().allocations.retain(|item| !vague(item));
    world.refresh().await;

    let secret = world.tag("Private", None);
    store.update(|state| {
        let tag = state.tags.iter_mut().find(|tag| tag.id == secret).unwrap();
        tag.exclude_from_erp = true;
    });
    let garden = world.tag("Garden", Some(&office.group));
    world.edit("private", |doc| doc.tags.manual.push(secret.clone()));
    world.edit("untagged", |doc| doc.tags.manual.clear());
    world.edit("trash", |doc| doc.deleted_at = Some(Utc::now()));
    world.edit("double", |doc| doc.tags.manual.push(garden));
    std::fs::remove_file(store.pdf_path("nofile.pdf")).unwrap();
    world.paid("good", "paid").await;
    let dest = office.adviser().await;
    // Nobody has said yet whether this one is a credit note.
    let ask = |check: Option<crate::type_check::TypeCheck>| {
        world.edit("good", |doc| doc.type_check = check);
    };
    let signs = Vec::new();
    ask(Some(crate::type_check::TypeCheck::Asked {
        signs,
        export: true,
    }));
    let view = office.preview(&dest, day(1, 1)).await;
    let blocked = view["blocked"].as_array().unwrap();
    assert!(blocked
        .iter()
        .any(|row| row["document"] == "good" && row["code"] == "document_type_open"));
    ask(None);
    let view = office.preview(&dest, day(1, 1)).await;
    let codes = |list: &str| -> BTreeMap<String, String> {
        let text = |value: &Value| value.as_str().unwrap().to_owned();
        let rows = view[list].as_array().unwrap().iter();
        rows.map(|row| (text(&row["document"]), text(&row["code"])))
            .collect()
    };
    assert_eq!(
        codes("blocked"),
        named(&[
            ("double", "ambiguous_tag"),
            ("nofile", "missing_pdf"),
            ("trash", "deleted"),
            ("untagged", "missing_tag"),
            ("vague", "unconfirmed"),
        ])
    );
    assert_eq!(codes("skipped"), named(&[("reversed", "reversed")]));
    assert_eq!(codes("left_out"), named(&[("private", "excluded_tag")]));
    assert_eq!(view["unknown_invoices"], 1);
    assert_eq!(view["items"].as_array().unwrap().len(), 1);

    // Without the token of this preview nothing leaves.
    let (code, _) = office.save(&dest, day(1, 1), &json!("")).await;
    assert_eq!(code, StatusCode::CONFLICT);
    // A file that is damaged after the preview stops the whole package.
    let pdf = std::fs::read(store.pdf_path("good.pdf")).unwrap();
    std::fs::write(store.pdf_path("good.pdf"), b"%PDF-1.7 other").unwrap();
    let token = &view["validation_token"];
    let (code, reply) = office.save(&dest, day(1, 1), token).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{reply}");
    assert!(files(&office.folder).is_empty());
    assert!(rows(store).is_empty());
    std::fs::write(store.pdf_path("good.pdf"), pdf).unwrap();

    // An unrelated file with the same name survives, and the manifest names the other one.
    let month = name(day(1, 1));
    let taken = office.folder.join(&month).join("House 1");
    let wanted = format!("{}_Acme_100.00", day(1, 2));
    std::fs::create_dir_all(&taken).unwrap();
    std::fs::write(taken.join(format!("{wanted}.pdf")), b"mine").unwrap();
    office.saved(&dest, day(1, 1)).await;
    let out = files(&office.folder);
    let file = |suffix: &str| &out[&format!("{month}/House 1/{wanted}{suffix}.pdf")];
    assert_eq!(file(""), b"mine");
    assert_eq!(file("-good"), b"%PDF-1.7 good");
    let manifest = out[&format!("{month}/export_manifest.csv")].clone();
    let text = String::from_utf8(manifest).unwrap();
    assert!(text.contains(&format!("{wanted}-good.pdf")));
    let stored = rows(store).join("");
    for text in [text, stored] {
        assert!(!text.to_lowercase().contains("private"), "{text}");
    }
    assert_eq!(office.preview(&dest, day(1, 1)).await["change"], "none");

    // The user's own archive can include private invoices, in its own folder.
    let (code, reply) = office.destination(&office.folder, json!([])).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{reply}");
    let own = office.folder.with_file_name("own");
    let (_, archive) = office.destination(&own, json!([])).await;
    let archive = archive["id"].as_str().unwrap();
    let view = office.preview(archive, day(1, 1)).await;
    assert_eq!(view["items"].as_array().unwrap().len(), 2, "{view}");
    // Deleting the tag must not put its invoices into the adviser's package.
    store.update(|state| state.tags.retain(|tag| tag.id != secret));
    let body = json!({"destination_id": dest, "month": month});
    let (code, reply) = world.fixture.call("POST", PREVIEW, body).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{reply}");
}

#[tokio::test]
async fn a_booking_destination_never_exports_by_invoice_date() {
    let office = Office::new().await;
    let world = &office.world;
    let fixture = &world.fixture;
    let record = office.invoice("first").await;
    office.pay("p1", day(1, 3), &record, "-100.00");
    // Only a part of the month is known to be complete.
    world.books().complete = Some(DateRange {
        from: day(3, 1),
        through: day(1, 10),
    });
    world.refresh().await;
    world.paid("first", "paid").await;
    let dest = office.adviser().await;
    let view = office.preview(&dest, day(1, 1)).await;
    assert_eq!(view["gaps"][0]["gap"], "incomplete");

    fixture.store.read(|state| {
        let dest = state.destinations.iter().find(|d| d.id == dest).unwrap();
        let doc = state.documents.iter().find(|d| d.id == "first").unwrap();
        assert!(!crate::export::applies(doc, dest, false));
        assert!(!crate::export::applies(doc, dest, true));
    });
    let body = json!({"ids": ["first"], "destination_id": dest});
    let (code, _) = fixture.call("POST", "/api/documents/export", body).await;
    assert_eq!(code, StatusCode::BAD_REQUEST);

    // Another organization sees neither the destination nor its months.
    let body = json!({"destination_id": dest, "month": name(day(1, 1))});
    let other = fixture.call_as("other-org", "POST", PREVIEW, body);
    assert_eq!(other.await.0, StatusCode::NOT_FOUND);
    for month in ["2026-1", "../..", "9999-01"] {
        let body = json!({"destination_id": dest, "month": month});
        let (code, _) = fixture.call("POST", PREVIEW, body).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{month}");
    }

    let settings = format!("/api/destinations/{dest}");
    let custom = json!({"patternMode": "custom", "subPathPattern": "{{bookingYear}}",
        "filePattern": "{{invoiceId}}_{{paidAmount}}"});
    let body = json!({"fields": custom});
    let (code, reply) = fixture.call("PATCH", &settings, body).await;
    assert_eq!(code, StatusCode::OK, "{reply}");
    let view = office.preview(&dest, day(1, 1)).await;
    let path = view["items"][0]["path"].as_str().unwrap();
    assert!(path.ends_with("/INV-first_100.00.pdf"), "{path}");
    // The same pattern has no meaning by invoice date, and a group must exist.
    for booking in [Value::Null, json!({"group": "foreign"})] {
        let body = json!({"booking": booking});
        let (code, reply) = fixture.call("PATCH", &settings, body).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{reply}");
    }
    let mail = json!({"type": "billcraft-email", "booking": {"group": office.group},
        "fields": {"recipientEmail": "a@example.com"}});
    let (code, _) = fixture.call("POST", "/api/destinations", mail).await;
    assert_eq!(code, StatusCode::BAD_REQUEST);

    // A failed export can be corrected before anybody saw a manifest, so it stays revision 1.
    std::fs::write(&office.folder, b"not a folder").unwrap();
    let (code, reply) = office
        .save(&dest, day(1, 1), &view["validation_token"])
        .await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{reply}");
    let view = office.preview(&dest, day(1, 1)).await;
    assert_eq!(view["change"], "unfinished");
    std::fs::remove_file(&office.folder).unwrap();
    world.edit("first", |doc| doc.invoice_id = "INV-9".into());
    let run = office.saved(&dest, day(1, 1)).await;
    assert_eq!(
        (&run["revision"], &run["complete"]),
        (&json!(1), &json!(true))
    );
    assert_eq!(files(&office.folder).len(), 3);
    assert_eq!(count(world, "booking_exports"), 1);
    fixture.call("DELETE", &settings, Value::Null).await;
    assert_eq!(count(world, "booking_exports"), 0);
}

impl Office {
    /// Turns the schedule on as if it had been on since the month of `since`.
    async fn schedule(&self, dest: &str, since: NaiveDate, grace: u8) {
        let mut booking = self.world.fixture.store.read(|state| {
            let dest = state.destinations.iter().find(|entry| entry.id == dest);
            json!(dest.unwrap().booking)
        });
        booking["schedule"] = json!({"day": 1, "grace_days": grace});
        let settings = format!("/api/destinations/{dest}");
        let body = json!({"booking": booking});
        let (code, reply) = self.world.fixture.call("PATCH", &settings, body).await;
        assert_eq!(code, StatusCode::OK, "{reply}");
        // Turning it on never exports old months, whatever the request says.
        let today = chrono::Local::now().date_naive();
        assert_eq!(reply["booking"]["schedule"]["since"], name(today));
        self.tick(0).await;
        assert_eq!(self.history(dest).await["months"], json!([]));
        self.edit(dest, |schedule| schedule.since = name(since));
    }

    fn edit(&self, dest: &str, change: impl FnOnce(&mut crate::model::BookingSchedule)) {
        self.world.fixture.store.update(|state| {
            let mut all = state.destinations.iter_mut();
            let dest = all.find(|entry| entry.id == dest).unwrap();
            change(dest.booking.as_mut().unwrap().schedule.as_mut().unwrap());
        });
    }

    async fn tick(&self, hours: i64) {
        let store = self.world.fixture.store.clone();
        let time = Utc::now() + chrono::Duration::hours(hours);
        tokio::task::spawn_blocking(move || crate::export::booking::schedule::tick(&store, time))
            .await
            .unwrap();
    }

    async fn history(&self, dest: &str) -> Value {
        let path = format!("{EXPORT}?destination_id={dest}");
        let (code, reply) = self.world.fixture.call("GET", &path, Value::Null).await;
        assert_eq!(code, StatusCode::OK, "{reply}");
        reply
    }

    async fn month(&self, dest: &str, date: NaiveDate) -> Value {
        let history = self.history(dest).await;
        let mut rows = history["months"].as_array().unwrap().iter();
        rows.find(|row| row["month"] == name(date)).unwrap().clone()
    }

    fn sql(&self, query: &str) {
        let db = self.world.fixture.store.db.lock().unwrap();
        db.execute_batch(query).unwrap();
    }
}

#[tokio::test]
async fn a_schedule_exports_complete_months_once() {
    let office = Office::new().await;
    let world = &office.world;
    let first = office.invoice("first").await;
    let second = office.invoice("second").await;
    office.pay("p1", day(2, 25), &first, "-100.00");
    let last = office.pay("p2", day(1, 3), &second, "-100.00");
    world.refresh().await;
    world.paid("first", "paid").await;
    world.paid("second", "paid").await;
    let dest = office.adviser().await;
    office.schedule(&dest, day(3, 1), 0).await;

    // Without the exporter, the months wait.
    let store = &world.fixture.store;
    let exporters = store.read(|state| state.included_plugins.clone());
    store.update(|state| state.included_plugins.clear());
    office.tick(0).await;
    store.update(|state| state.included_plugins = exporters);
    assert_eq!(office.history(&dest).await["months"], json!([]));

    // Several timers at the same time, after a pause over three months. One had no payment.
    tokio::join!(office.tick(0), office.tick(0), office.tick(0));
    let status = |row: &Value| row["job"]["status"].as_str().unwrap().to_owned();
    assert_eq!(status(&office.month(&dest, day(3, 1)).await), "empty");
    for months in [2, 1] {
        let row = office.month(&dest, day(months, 1)).await;
        assert_eq!(status(&row), "complete", "{row}");
        assert_eq!(row["revisions"].as_array().unwrap().len(), 1);
        assert_eq!(row["revisions"][0]["incomplete"], json!([]));
        assert_eq!(row["changed"], false);
    }
    let out = files(&office.folder);
    assert_eq!(out.len(), 6, "{:?}", out.keys());

    // A late reversal waits for a person, who exports the correction.
    office.undo(&last, day(1, 20));
    world.refresh().await;
    office.tick(100).await;
    assert_eq!(files(&office.folder), out);
    let row = office.month(&dest, day(1, 1)).await;
    assert_eq!(
        (&row["changed"], &row["job"]["status"]),
        (&json!(true), &json!("complete"))
    );
    assert_eq!(office.saved(&dest, day(1, 1)).await["revision"], 2);
    assert_eq!(office.month(&dest, day(1, 1)).await["changed"], false);
    assert!(out
        .iter()
        .all(|(path, file)| files(&office.folder)[path] == *file));

    // A restored copy keeps the history but does not write to the same folder by itself.
    let contents = crate::archive::Contents {
        documents: false,
        settings: true,
        credentials: true,
    };
    let base = world.fixture.directory.path();
    let backup = crate::archive::backup_file(&world.fixture.store, base, contents).unwrap();
    let target = base.join("restored");
    crate::archive::restore(backup.path(), &target).unwrap();
    let copy = Arc::new(Store::open(&target).unwrap());
    let before = files(&office.folder);
    crate::export::booking::schedule::tick(&copy, Utc::now());
    assert_eq!(files(&office.folder), before);
    let history =
        crate::export::booking::schedule::history(&copy, &world.fixture.org, &dest, Utc::now());
    let Ok(history) = history else {
        panic!("the history is readable")
    };
    assert_eq!(
        (&history["schedule"]["paused"], &history["next"]),
        (&json!(true), &Value::Null)
    );

    let (code, _) = world
        .fixture
        .call_as(
            "other-org",
            "GET",
            &format!("{EXPORT}?destination_id={dest}"),
            Value::Null,
        )
        .await;
    assert_eq!(code, StatusCode::NOT_FOUND);
    let settings = format!("/api/destinations/{dest}");
    for schedule in [
        json!({"day": 0}),
        json!({"day": 29}),
        json!({"day": 5, "grace_days": 61}),
    ] {
        let body = json!({"booking": {"group": office.group, "schedule": schedule}});
        assert_eq!(
            world.fixture.call("PATCH", &settings, body).await.0,
            StatusCode::BAD_REQUEST
        );
    }
    world.fixture.call("DELETE", &settings, Value::Null).await;
    assert_eq!(count(world, "booking_jobs"), 0);
}

#[tokio::test]
async fn an_incomplete_month_waits_for_a_person() {
    let office = Office::new().await;
    let world = &office.world;
    let good = office.invoice("good").await;
    let untagged = office.invoice("untagged").await;
    office.pay("p1", day(1, 3), &good, "-100.00");
    office.pay("p2", day(1, 4), &untagged, "-100.00");
    office.pay("p3", day(1, 5), "foreign", "-5.00");
    world.edit("untagged", |doc| doc.tags.manual.clear());
    world.books().complete = Some(DateRange {
        from: day(3, 1),
        through: day(1, 10),
    });
    world.refresh().await;
    world.paid("good", "paid").await;
    let dest = office.adviser().await;
    office.schedule(&dest, day(1, 1), 60).await;
    office.tick(0).await;
    let row = office.month(&dest, day(1, 1)).await;
    assert_eq!(row["job"]["status"], "waiting", "{row}");
    let problems = row["job"]["problems"].to_string();
    for part in [
        "Giro: The ERP does not confirm",
        "1 invoice is blocked",
        "1 paid invoice of the ERP",
    ] {
        assert!(problems.contains(part), "{problems}");
    }
    assert!(files(&office.folder).is_empty());

    // Nothing more can arrive after the grace period, so a person is asked.
    office.edit(&dest, |schedule| schedule.grace_days = 0);
    office.tick(2).await;
    assert_eq!(
        office.month(&dest, day(1, 1)).await["job"]["status"],
        "needs_review"
    );
    assert!(files(&office.folder).is_empty());

    // The person delivers it as it is. Everybody can see that it is incomplete.
    let run = office.saved(&dest, day(1, 1)).await;
    assert_eq!(run["incomplete"].as_array().unwrap().len(), 3);
    let month = name(day(1, 1));
    let manifest = lines(&files(&office.folder)[&format!("{month}/export_manifest.csv")]);
    let open = manifest.iter().filter(|line| line.contains(",incomplete,"));
    assert_eq!(open.count(), 3, "{manifest:?}");
    office.tick(4).await;
    let row = office.month(&dest, day(1, 1)).await;
    assert_eq!(
        (&row["job"]["status"], &row["changed"]),
        (&json!("complete"), &json!(false))
    );

    // What was missing arrives later. The first package stays, and a person sends a correction.
    world.edit("untagged", |doc| {
        doc.tags.manual = vec![office.house.clone()]
    });
    let before = files(&office.folder);
    office.tick(6).await;
    assert_eq!(files(&office.folder), before);
    assert_eq!(office.month(&dest, day(1, 1)).await["changed"], true);
}

#[tokio::test]
async fn an_interrupted_or_failed_export_continues_with_the_same_revision() {
    let office = Office::new().await;
    let world = &office.world;
    let first = office.invoice("first").await;
    office.pay("p1", day(1, 3), &first, "-100.00");
    world.refresh().await;
    world.paid("first", "paid").await;
    let dest = office.adviser().await;
    office.schedule(&dest, day(1, 1), 0).await;

    // The folder is not available. The next attempt waits, unless a person asks for it.
    std::fs::write(&office.folder, b"not a folder").unwrap();
    office.tick(0).await;
    let row = office.month(&dest, day(1, 1)).await;
    assert_eq!(
        (&row["job"]["status"], &row["job"]["attempts"]),
        (&json!("failed"), &json!(1))
    );
    std::fs::remove_file(&office.folder).unwrap();
    office.tick(0).await;
    assert!(files(&office.folder).is_empty());
    let retry = "/api/booking-exports/retry";
    let body = json!({"destination_id": dest, "month": name(day(1, 1))});
    let (code, reply) = world.fixture.call("POST", retry, body.clone()).await;
    assert_eq!(code, StatusCode::OK, "{reply}");
    assert_eq!(reply["months"][0]["job"]["status"], "complete", "{reply}");
    let (code, _) = world.fixture.call("POST", retry, body).await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    let out = files(&office.folder);
    assert_eq!(out.len(), 3);

    // BillCraft stops after the PDFs, before the manifest. A tag changes before it starts again.
    let month = name(day(1, 1));
    let interrupt = || {
        let _ = std::fs::remove_file(office.folder.join(format!("{month}/export_manifest.csv")));
        office.sql(
            "UPDATE booking_exports SET data=json_set(data, '$.complete', json('false'), '$.folder', NULL);
             UPDATE booking_jobs SET data=json_set(data, '$.status', 'running');",
        );
    };
    interrupt();
    let garden = world.tag("Garden", Some(&office.group));
    world.edit("first", |doc| doc.tags.manual = vec![garden]);
    office.tick(0).await;
    assert_eq!(files(&office.folder), out);
    let row = office.month(&dest, day(1, 1)).await;
    assert_eq!(row["revisions"].as_array().unwrap().len(), 1);
    assert_eq!(
        (&row["job"]["status"], &row["changed"]),
        (&json!("complete"), &json!(true))
    );

    // A person started the export that did not finish, so a person continues.
    interrupt();
    office.sql(
        "UPDATE booking_exports SET data=json_set(data, '$.attempt.scheduled', json('false'))",
    );
    office.tick(0).await;
    assert_eq!(files(&office.folder).len(), 2);
    let row = office.month(&dest, day(1, 1)).await;
    assert_eq!(row["job"]["status"], "needs_review", "{row}");

    // The invoice became private in the meantime, so nobody but a person continues.
    interrupt();
    let private = world.tag("Private", None);
    office.world.fixture.store.update(|state| {
        let dest = state
            .destinations
            .iter_mut()
            .find(|entry| entry.id == dest)
            .unwrap();
        dest.booking.as_mut().unwrap().excluded_tags = vec![private.clone()];
    });
    world.edit("first", |doc| doc.tags.manual.push(private));
    office.tick(0).await;
    assert_eq!(files(&office.folder).len(), 2);
    let row = office.month(&dest, day(1, 1)).await;
    assert_eq!(row["job"]["status"], "needs_review", "{row}");
}

#[tokio::test]
async fn a_correction_that_was_only_downloaded_waits_for_a_person() {
    let office = Office::new().await;
    let world = &office.world;
    let first = office.invoice("first").await;
    office.pay("p1", day(1, 3), &first, "-100.00");
    world.refresh().await;
    world.paid("first", "paid").await;
    let dest = office.adviser().await;
    office.schedule(&dest, day(1, 1), 0).await;
    office.saved(&dest, day(1, 1)).await;
    let garden = world.tag("Garden", Some(&office.group));
    world.edit("first", |doc| doc.tags.manual = vec![garden]);
    let token = office.preview(&dest, day(1, 1)).await["validation_token"].clone();
    let body = json!({"destination_id": dest, "month": name(day(1, 1)), "output": "zip",
        "confirmation": token});
    office.zip(&body).await;
    let before = files(&office.folder);
    office.tick(0).await;
    assert_eq!(files(&office.folder), before);
    let row = office.month(&dest, day(1, 1)).await;
    assert_eq!(row["job"]["status"], "needs_review", "{row}");
    // The person finishes it, and the schedule notices.
    assert_eq!(office.saved(&dest, day(1, 1)).await["revision"], 2);
    office.tick(2).await;
    let row = office.month(&dest, day(1, 1)).await;
    assert_eq!(row["job"]["status"], "complete", "{row}");
}

#[tokio::test]
async fn an_unread_page_that_could_make_an_invoice_private_keeps_it_out() {
    let office = Office::new().await;
    let world = &office.world;
    let first = office.invoice("first").await;
    office.pay("p1", day(1, 3), &first, "-100.00");
    world.refresh().await;
    world.paid("first", "paid").await;
    let private = world.tag("Private", None);
    let (_, dest) = office.destination(&office.folder, json!([private])).await;
    let dest = dest["id"].as_str().unwrap().to_owned();
    let rule = json!({"name": "Private", "tags": [private.clone()],
        "conditions": [{"field": "pdf_contains", "text": "Privat"}]});
    let (code, reply) = world.fixture.call("POST", "/api/tagging-rules", rule).await;
    assert_eq!(code, StatusCode::OK, "{reply}");
    let store = &world.fixture.store;
    // The read is over, so nothing waits any more, but the rule is still open.
    leave_a_rule_undecided(store, &world.fixture.org, "first");
    let view = office.preview(&dest, day(1, 1)).await;
    assert_eq!(view["items"], json!([]), "{view}");
    assert_eq!(view["left_out"][0]["code"], "awaiting_text");
    office.schedule(&dest, day(1, 1), 0).await;
    office.tick(0).await;
    let row = office.month(&dest, day(1, 1)).await;
    assert_eq!(row["job"]["status"], "needs_review");
    assert!(!row.to_string().contains("first"), "{row}");
    assert!(files(&office.folder).is_empty());

    // The same page could also put the invoice into another folder.
    let garden = world.tag("Garden", Some(&office.group));
    let house = office.house.clone();
    store.update(|state| {
        state.tagging_rules[0].tags = vec![garden];
        let doc = state.documents.iter_mut().find(|doc| doc.id == "first");
        let tags = &mut doc.unwrap().tags;
        (tags.manual, tags.automatic) = (vec![], vec![house.clone()]);
    });
    office.tick(2).await;
    let row = office.month(&dest, day(1, 1)).await;
    assert_eq!(row["job"]["status"], "needs_review", "{row}");
    assert!(files(&office.folder).is_empty());
    // The invoice is left out now, but the page could change that as well.
    let set = |excluded: Vec<String>| {
        office.world.fixture.store.update(|state| {
            let mut all = state.destinations.iter_mut();
            let dest = all.find(|entry| entry.id == dest).unwrap();
            dest.booking.as_mut().unwrap().excluded_tags = excluded;
        });
    };
    set(vec![house.clone()]);
    office.tick(3).await;
    let row = office.month(&dest, day(1, 1)).await;
    assert_eq!(row["job"]["status"], "needs_review", "{row}");
    set(vec![private]);
    // A person decides about the folder.
    world.edit("first", |doc| doc.tags.manual = vec![house]);
    office.tick(4).await;
    let row = office.month(&dest, day(1, 1)).await;
    assert_eq!(row["job"]["status"], "complete", "{row}");
}

#[tokio::test]
async fn a_new_text_counts_before_the_rules_run_again() {
    use crate::pdf_text::{Extraction, TextStatus};
    let office = Office::new().await;
    let world = &office.world;
    let first = office.invoice("first").await;
    office.pay("p1", day(1, 3), &first, "-100.00");
    world.refresh().await;
    world.paid("first", "paid").await;
    let private = world.tag("Private", None);
    let (_, dest) = office.destination(&office.folder, json!([private])).await;
    let dest = dest["id"].as_str().unwrap().to_owned();
    let rule = json!({"name": "Private", "tags": [private],
        "conditions": [{"field": "pdf_contains", "text": "Privat"}]});
    let (code, reply) = world.fixture.call("POST", "/api/tagging-rules", rule).await;
    assert_eq!(code, StatusCode::OK, "{reply}");
    let (store, org) = (&world.fixture.store, &world.fixture.org);
    leave_a_rule_undecided(store, org, "first");
    office.schedule(&dest, day(1, 1), 0).await;

    // The page can be read now and has the word, but the invoice does not have the tag yet.
    let find = |state: &crate::model::State| {
        let mut docs = state.documents.iter();
        docs.find(|doc| doc.id == "first").unwrap().clone()
    };
    let text = Extraction {
        status: TextStatus::Extracted,
        text: "Privat".into(),
        pages: 1,
        ocr_pages: 1,
        ocr_text_pages: vec![],
        e_invoice: None,
        unread_pages: 0,
        missing_tool: false,
        error: None,
    };
    let hash = store.read(find).pdf_sha256;
    store.save_text(org, &hash, &text).unwrap();
    assert!(store.read(find).tags.automatic.is_empty());
    let view = office.preview(&dest, day(1, 1)).await;
    assert_eq!(view["items"], json!([]), "{view}");
    assert_eq!(view["left_out"][0]["code"], "awaiting_text");
    office.tick(0).await;
    assert!(files(&office.folder).is_empty());
    let possible = store.read(|state| {
        crate::rules::possible_tags(state, &find(state), &|| {
            store.pdf_text(&find(state)).unwrap()
        })
    });
    assert_eq!(possible.len(), 1);

    store.update(|state| crate::rules::settle(state, &|doc| store.pdf_text(doc).unwrap()));
    let view = office.preview(&dest, day(1, 1)).await;
    assert_eq!(view["left_out"][0]["code"], "excluded_tag", "{view}");
}

#[tokio::test]
async fn a_failure_between_two_files_leaves_none_without_a_manifest() {
    for by_person in [false, true] {
        let office = Office::new().await;
        let world = &office.world;
        for (id, date) in [("first", day(1, 3)), ("second", day(1, 4))] {
            let record = office.invoice(id).await;
            office.pay(id, date, &record, "-100.00");
        }
        world.refresh().await;
        world.paid("first", "paid").await;
        world.paid("second", "paid").await;
        let garden = world.tag("Garden", Some(&office.group));
        let cellar = world.tag("Cellar", Some(&office.group));
        world.edit("second", |doc| doc.tags.manual = vec![garden]);
        let dest = office.adviser().await;
        office.schedule(&dest, day(1, 1), 0).await;

        // The folder of the second invoice cannot be created.
        let month = name(day(1, 1));
        let obstacle = office.folder.join(&month).join("Garden");
        std::fs::create_dir_all(obstacle.parent().unwrap()).unwrap();
        std::fs::write(&obstacle, b"not a folder").unwrap();
        if by_person {
            let token = office.preview(&dest, day(1, 1)).await["validation_token"].clone();
            let (code, _) = office.save(&dest, day(1, 1), &token).await;
            assert_eq!(code, StatusCode::BAD_REQUEST);
        } else {
            office.tick(0).await;
        }
        std::fs::remove_file(&obstacle).unwrap();
        let before = files(&office.folder);
        assert_eq!(before.len(), 1, "{:?}", before.keys());
        let written = before.keys().next().unwrap();

        // The invoice that is already there gets another folder before the next attempt.
        world.edit("first", |doc| doc.tags.manual = vec![cellar]);
        office.tick(2).await;
        let row = office.month(&dest, day(1, 1)).await;
        let manifest = if by_person {
            assert_eq!(row["job"]["status"], "needs_review", "{row}");
            assert_eq!(files(&office.folder), before);
            assert_eq!(office.saved(&dest, day(1, 1)).await["revision"], 2);
            "export_manifest_r2.csv"
        } else {
            assert_eq!(row["job"]["status"], "complete", "{row}");
            assert_eq!(row["revisions"].as_array().unwrap().len(), 1);
            assert_eq!(row["changed"], true);
            "export_manifest.csv"
        };
        let after = files(&office.folder);
        let manifest = lines(&after[&format!("{month}/{manifest}")]);
        let line = manifest.iter().find(|line| line.contains(written.as_str()));
        let status = if by_person { "replaced" } else { "exported" };
        assert!(line.unwrap().contains(status), "{manifest:?}");
    }
}

#[tokio::test]
async fn a_package_of_an_earlier_version_is_not_written_again_by_itself() {
    let office = Office::new().await;
    let world = &office.world;
    let first = office.invoice("first").await;
    office.pay("p1", day(1, 3), &first, "-100.00");
    world.refresh().await;
    world.paid("first", "paid").await;
    let dest = office.adviser().await;
    office.schedule(&dest, day(1, 1), 0).await;
    office.saved(&dest, day(1, 1)).await;
    office.sql(
        "UPDATE booking_exports SET data=json_remove(data, '$.folder', '$.attempt', '$.content.open')",
    );
    // The recipient moved the files away.
    std::fs::remove_dir_all(&office.folder).unwrap();
    office.tick(0).await;
    assert!(files(&office.folder).is_empty());
    let row = office.month(&dest, day(1, 1)).await;
    assert_eq!(row["job"]["status"], "needs_review", "{row}");
    assert_eq!(row["revisions"][0]["unknown_channel"], true);
    assert_eq!(office.saved(&dest, day(1, 1)).await["revision"], 1);
    office.tick(2).await;
    let row = office.month(&dest, day(1, 1)).await;
    assert_eq!(row["job"]["status"], "complete", "{row}");
    assert_eq!(row["revisions"][0]["unknown_channel"], false);
}

#[tokio::test]
async fn an_old_month_stays_in_the_history_while_it_waits() {
    let office = Office::new().await;
    let dest = office.adviser().await;
    let org = &office.world.fixture.org;
    for index in 0..30 {
        let month = format!("{}-{:02}", 2001 + index / 12, index % 12 + 1);
        let status = if index == 0 {
            "needs_review"
        } else {
            "complete"
        };
        let job = json!({"status": status, "attempts": 0, "updated_at": Utc::now(),
            "next_attempt": null, "problems": [], "run": null});
        office.sql(&format!(
            "INSERT INTO booking_jobs VALUES('{org}', '{dest}', '{month}', '{job}')"
        ));
    }
    let history = office.history(&dest).await;
    let months = history["months"].as_array().unwrap();
    assert_eq!(months.len(), 25);
    assert_eq!(months[24]["month"], "2001-01");
}

/// Two paid invoices, and a file in the way of the second one.
async fn half_a_month() -> (Office, String, std::path::PathBuf) {
    let office = Office::new().await;
    let world = &office.world;
    for (id, date) in [("first", day(1, 3)), ("second", day(1, 4))] {
        let record = office.invoice(id).await;
        office.pay(id, date, &record, "-100.00");
    }
    world.refresh().await;
    world.paid("first", "paid").await;
    world.paid("second", "paid").await;
    let garden = world.tag("Garden", Some(&office.group));
    world.edit("second", |doc| doc.tags.manual = vec![garden]);
    let dest = office.adviser().await;
    office.schedule(&dest, day(1, 1), 0).await;
    let obstacle = office.folder.join(name(day(1, 1))).join("Garden");
    std::fs::create_dir_all(obstacle.parent().unwrap()).unwrap();
    std::fs::write(&obstacle, b"not a folder").unwrap();
    (office, dest, obstacle)
}

#[tokio::test]
async fn a_zip_does_not_finish_an_export_to_the_folder() {
    for (zip_first, corrected) in [(false, false), (true, false), (false, true)] {
        let (office, dest, obstacle) = half_a_month().await;
        let download = || async {
            let token = office.preview(&dest, day(1, 1)).await["validation_token"].clone();
            let body = json!({"destination_id": dest, "month": name(day(1, 1)), "output": "zip",
                "confirmation": token});
            office.zip(&body).await;
        };
        if zip_first {
            download().await;
        }
        let token = office.preview(&dest, day(1, 1)).await["validation_token"].clone();
        let (code, _) = office.save(&dest, day(1, 1), &token).await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        if corrected {
            let cellar = office.world.tag("Cellar", Some(&office.group));
            office
                .world
                .edit("first", |doc| doc.tags.manual = vec![cellar]);
        }
        if !zip_first {
            download().await;
        }
        std::fs::remove_file(&obstacle).unwrap();
        let before = files(&office.folder);
        assert_eq!(before.len(), 1);
        office.tick(0).await;
        let row = office.month(&dest, day(1, 1)).await;
        assert_eq!(row["job"]["status"], "needs_review", "{row}");
        assert_eq!(files(&office.folder), before);
        // The person finishes it.
        office.saved(&dest, day(1, 1)).await;
        office.tick(2).await;
        let row = office.month(&dest, day(1, 1)).await;
        assert_eq!(row["job"]["status"], "complete", "{row}");
    }
}

#[tokio::test]
async fn an_interrupted_export_does_not_continue_in_another_folder() {
    let (office, dest, obstacle) = half_a_month().await;
    office.tick(0).await;
    std::fs::remove_file(&obstacle).unwrap();
    let before = files(&office.folder);
    assert_eq!(before.len(), 1);
    let other = office.world.fixture.directory.path().join("other");
    let set = |folder: std::path::PathBuf| {
        let fixture = &office.world.fixture;
        let path = format!("/api/destinations/{dest}");
        async move {
            let body = json!({"fields": {"directoryPath": folder}});
            let (code, reply) = fixture.call("PATCH", &path, body).await;
            assert_eq!(code, StatusCode::OK, "{reply}");
        }
    };
    set(other.clone()).await;
    office.tick(2).await;
    let row = office.month(&dest, day(1, 1)).await;
    assert_eq!(row["job"]["status"], "needs_review", "{row}");
    assert!(files(&other).is_empty());
    // With the first folder, the schedule finishes its own export.
    set(office.folder.clone()).await;
    office.tick(4).await;
    let row = office.month(&dest, day(1, 1)).await;
    assert_eq!(row["job"]["status"], "complete", "{row}");
    assert_eq!(files(&office.folder).len(), 4);
}
