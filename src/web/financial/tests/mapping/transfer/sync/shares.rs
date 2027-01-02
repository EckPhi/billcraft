//! Invoices that are divided among several tags.
use super::*;

struct Houses {
    world: World,
    tags: [String; 2],
    _worker: tokio::task::JoinHandle<()>,
}

impl Houses {
    async fn with(operations: &[&str]) -> Self {
        let world = World::with(operations).await;
        world.map_vendor().await;
        let group = world.group("House", crate::model::Requirement::Optional);
        let tags = ["A", "B"].map(|name| world.tag(name, Some(&group)));
        let _worker = worker(&world.fixture);
        Self {
            world,
            tags,
            _worker,
        }
    }

    async fn map(&self, index: usize, target: &str) {
        let (code, reply) = self
            .world
            .map("tag", &self.tags[index], json!(target))
            .await;
        assert_eq!(code, StatusCode::OK, "{reply}");
    }

    async fn divide(&self, id: &str, basis: &str, parts: [&str; 2]) {
        let parts = self.tags.iter().zip(parts);
        let parts: Vec<_> = parts
            .map(|(tag, share)| json!({"tag": tag, "share": share}))
            .collect();
        let body = json!({"basis": basis, "parts": parts});
        let path = format!("/api/documents/{id}/shares");
        let (code, reply) = self.world.fixture.call("POST", &path, body).await;
        assert_eq!(code, StatusCode::OK, "{reply}");
    }

    fn document(&self, id: &str, kind: &str, total: f64) {
        self.world.invoice(id, &[]);
        save_pdf(&self.world.fixture, id, format!("%PDF-1.7 {id}").as_bytes());
        self.world.edit(id, |doc| {
            doc.doc_type = kind.into();
            doc.amount = Some(total);
        });
    }

    /// What the ERP has for each record.
    fn stored(&self, id: &str) -> Vec<(String, String)> {
        let books = self.world.books();
        let mut rows = books.drafts.values();
        let row = rows
            .find(|row| row.document.as_deref() == Some(id))
            .unwrap();
        let shares = row.content.shares.iter();
        shares
            .map(|share| (share.target.id.clone(), share.total.amount.clone()))
            .collect()
    }
}

fn pairs(parts: [(&str, &str); 2]) -> Vec<(String, String)> {
    parts.map(|(a, b)| (a.to_owned(), b.to_owned())).into()
}

#[tokio::test]
async fn a_divided_invoice_is_shown_sent_and_changed() {
    let houses = Houses::with(&OPERATIONS).await;
    let world = &houses.world;
    let id = "insurance";
    houses.document(id, "invoice", 100.01);
    houses.divide(id, "percent", ["60", "40"]).await;
    houses.map(0, "T1").await;
    // Without a record, a part of the costs would be missing. The requirement of the group is no
    // excuse.
    let (status, codes, _) = world.preview(id).await;
    assert_eq!(status, "blocked");
    assert!(codes.contains(&"blocked:tag".into()), "{codes:?}");
    houses.map(1, "T2").await;
    let (status, codes, findings) = world.preview(id).await;
    assert_eq!(
        (&*status, &codes[..]),
        ("ready", &["ready:shares".to_owned()][..])
    );
    assert_eq!(findings[0]["group"], "House");
    let part = &findings[0]["parts"][0];
    assert_eq!(part["tag"], "A");
    assert_eq!(part["record"], "House A");
    assert_eq!(part["percent"], "60");
    assert_eq!(part["total"]["amount"], "60.01");

    enqueue(&world.fixture, &token(world, id).await).await;
    world.is(id, "in_sync").await;
    assert_eq!(houses.stored(id), pairs([("T1", "60.01"), ("T2", "40.00")]));
    assert_eq!(world.count(Operation::UpsertDividedInvoice), 1);
    assert_eq!(world.count(Operation::UpsertInvoice), 0);

    houses.divide(id, "percent", ["50", "50"]).await;
    let changed = world.is(id, "changes_not_sent").await;
    let shares = field(&changed["changes"], "shares");
    assert_eq!(
        shares["before"],
        "House A (T1): 60.01 EUR, House B (T2): 40.00 EUR"
    );
    assert_eq!(
        shares["after"],
        "House A (T1): 50.01 EUR, House B (T2): 50.00 EUR"
    );
    let (code, _) = world.act_on(id, "send", &changed["version"]).await;
    assert_eq!(code, StatusCode::OK);
    world.is(id, "in_sync").await;
    assert_eq!(houses.stored(id), pairs([("T1", "50.01"), ("T2", "50.00")]));

    // Somebody moves the costs in the ERP.
    world.in_erp(id, |row| {
        row.content.shares[0].total.amount = "70.01".into();
        row.content.shares[1].total.amount = "30.00".into();
    });
    world.recheck(id).await;
    let edited = world.is(id, "edited").await;
    let shares = field(&edited["edits"], "shares");
    assert_eq!(
        shares["after"],
        "House A (T1): 70.01 EUR, House B (T2): 30.00 EUR"
    );
}

#[tokio::test]
async fn credit_notes_are_divided_and_changed_totals_need_a_decision() {
    let houses = Houses::with(&OPERATIONS).await;
    let world = &houses.world;
    houses.map(0, "T1").await;
    houses.map(1, "T2").await;
    let id = "credit";
    houses.document(id, "refund", -50.0);
    houses.divide(id, "amount", ["20", "30"]).await;
    enqueue(&world.fixture, &token(world, id).await).await;
    world.is(id, "in_sync").await;
    assert_eq!(houses.stored(id), pairs([("T1", "20.00"), ("T2", "30.00")]));

    let id = "changed";
    houses.document(id, "invoice", 50.0);
    houses.divide(id, "amount", ["20", "30"]).await;
    world.edit(id, |doc| doc.amount = Some(60.0));
    let (status, codes, _) = world.preview(id).await;
    assert_eq!(
        (&*status, &*codes[0]),
        ("blocked", "blocked:shares_mismatch")
    );
}

#[tokio::test]
async fn an_adapter_without_shares_gets_nothing() {
    let older: Vec<_> = OPERATIONS
        .into_iter()
        .filter(|operation| *operation != "upsert_divided_invoice")
        .collect();
    let houses = Houses::with(&older).await;
    let world = &houses.world;
    houses.map(0, "T1").await;
    houses.map(1, "T2").await;
    world.unattended(true).await;
    houses.document("whole", "invoice", 10.0);
    world.is("whole", "in_sync").await;
    let writes = world.count(Operation::UpsertInvoice);
    world.unattended(false).await;
    houses.document("divided", "invoice", 10.0);
    houses.divide("divided", "percent", ["50", "50"]).await;
    let (status, codes, _) = world.preview("divided").await;
    assert_eq!(status, "blocked");
    assert!(codes.contains(&"blocked:shares_unsupported".into()));
    world.unattended(true).await;
    settle().await;
    assert_eq!(world.count(Operation::UpsertInvoice), writes);
    assert_eq!(world.books().drafts.len(), 1);
}
