use super::*;
use crate::missing_invoices::Rhythm;

struct World {
    _directory: tempfile::TempDir,
    store: Store,
    org: String,
    now: DateTime<Utc>,
}

impl World {
    /// Vendor "v" sent an invoice on the 5th of every month from January to June. It is July 28.
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let org = store.org("").id;
        let world = Self {
            _directory: directory,
            store,
            org,
            now: "2026-07-28T10:00:00Z".parse().unwrap(),
        };
        let mut vendor = Vendor::new(&world.org, "Example Energy");
        vendor.id = "v".into();
        world.store.update(|state| state.vendors.push(vendor));
        for month in 1..=6 {
            world.add(month, json!({}));
        }
        world
    }

    fn add(&self, month: u32, change: Value) {
        let mut doc = json!({
            "id": format!("d{month}"), "org_id": self.org, "type": "invoice",
            "date": format!("2026-{month:02}-05"), "vendor": "Example Energy", "vendor_id": "v",
            "invoice_id": format!("R-{month}"), "amount": 50.0, "currency": "EUR",
            "provider": "shop", "integration_id": "i", "status": "accepted", "pdf_file": "",
            "created_at": format!("2026-{month:02}-06T00:00:00Z"),
        });
        for (field, value) in change.as_object().unwrap() {
            doc[field] = value.clone();
        }
        let doc = serde_json::from_value(doc).unwrap();
        self.store
            .update_documents(|state| state.documents.push(doc))
            .unwrap();
    }

    fn collected(&self, at: &str, status: &str) {
        let entry = json!({
            "id": "i", "org_id": self.org, "name": "Shop", "kind": "plugin", "plugin_id": "shop",
            "last_run": {"at": at, "status": status, "new_documents": 0, "found_documents": 0,
                         "message": ""},
            "created_at": "2026-01-01T00:00:00Z",
        });
        self.store
            .update(|state| state.integrations = vec![serde_json::from_value(entry).unwrap()]);
    }

    fn vendor(&self, change: impl FnOnce(&mut Vendor)) {
        self.store.update(|state| change(&mut state.vendors[0]));
    }

    fn found(&self) -> Vec<Issue> {
        let overview = overview(&self.store, &self.org, self.now).unwrap();
        let missing = |issue: &Issue| issue.kind == Kind::MissingInvoice;
        overview.issues.into_iter().filter(missing).collect()
    }
}

#[test]
fn a_late_invoice_is_listed_until_it_arrives() {
    let world = World::new();
    world.collected("2026-07-28T06:00:00Z", "success");
    let found = world.found();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, "missing_invoice:d6");
    assert_eq!(found[0].vendor, "Example Energy");
    assert_eq!(found[0].vendor_id.as_deref(), Some("v"));
    assert_eq!(
        found[0].detail,
        "The monthly invoice expected around 2026-07-05 did not arrive. The last one, R-6, is from \
         2026-06-05"
    );
    // It is not about the last invoice, so nobody should take its values for the missing one.
    assert_eq!((&found[0].document, &*found[0].invoice_number), (&None, ""));
    // Waiting for a review is enough.
    world.add(7, json!({"status": "pending"}));
    assert!(world.found().is_empty());
}

#[test]
fn only_invoices_count() {
    for change in [
        json!({"type": "refund"}),
        json!({"type": "other"}),
        json!({"deleted_at": "2026-07-06T00:00:00Z"}),
        json!({"status": "ignored"}),
        json!({"vendor_id": "other"}),
        json!({"status": "pending", "email": {
            "from_name": "", "from_address": "", "to": "", "subject": "", "message_id": "m",
            "check": {"verdict": "not_invoice"}}}),
    ] {
        let world = World::new();
        world.add(7, change.clone());
        assert_eq!(world.found().len(), 1, "{change}");
    }
}

#[test]
fn the_likely_reason_is_named() {
    let world = World::new();
    let reason = || {
        world.found()[0]
            .detail
            .split_once("2026-06-05. ")
            .map(|(_, end)| end.to_owned())
    };
    world.collected("2026-07-28T06:00:00Z", "failed");
    assert_eq!(reason().unwrap(), "Collecting from Shop failed");
    let facts = world.found()[0].facts.clone();
    world.collected("2026-07-28T06:00:00Z", "needs_sign_in");
    assert_eq!(reason().unwrap(), "The sign-in for Shop expired");
    world.collected("2026-07-04T06:00:00Z", "success");
    assert_eq!(
        reason().unwrap(),
        "Shop has not collected invoices since 2026-07-04"
    );
    world.collected("2026-07-28T06:00:00Z", "success");
    assert_eq!(reason(), None);
    // The invoice is missing either way, so a decision stays.
    assert_eq!(world.found()[0].facts, facts);
}

#[test]
fn a_person_decides_about_the_vendor_or_the_invoice() {
    let world = World::new();
    let issue = world.found().remove(0);
    let input = Input {
        issue: issue.id,
        facts: issue.facts,
        action: Action::Ignored,
        reason: "The contract ended".into(),
    };
    assert!(decide(&world.store, &world.org, &input, world.now).is_ok());
    assert_eq!(world.found()[0].state, Action::Ignored);
    world.vendor(|vendor| vendor.rhythm = Rhythm::Off);
    assert!(world.found().is_empty());
    world.vendor(|vendor| vendor.rhythm = Rhythm::Yearly);
    assert!(world.found().is_empty());
    world.vendor(|vendor| vendor.rhythm = Rhythm::Automatic);
    assert_eq!(world.found().len(), 1);
    // Nobody waits for the invoices of an ignored vendor, except on request.
    world.vendor(|vendor| vendor.acceptance = Acceptance::Ignored);
    assert!(world.found().is_empty());
    world.vendor(|vendor| vendor.rhythm = Rhythm::Monthly);
    assert_eq!(world.found().len(), 1);
    world.add(7, json!({"status": "ignored"}));
    assert!(world.found().is_empty());
}

#[test]
fn a_copy_of_the_last_invoice_keeps_the_decision() {
    let world = World::new();
    let before = world.found().remove(0);
    let copy = json!({"id": "a", "provider": "email", "integration_id": "mail",
                      "created_at": "2026-07-20T00:00:00Z"});
    world.add(6, copy);
    let after = world.found().remove(0);
    assert_eq!((before.id, before.facts), (after.id, after.facts));
}
