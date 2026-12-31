use super::*;
use crate::attention::{overview, Kind};
use crate::store::Store;
use serde_json::{json, Value};

struct World {
    _directory: tempfile::TempDir,
    store: Store,
}

impl World {
    /// Vendor "v" has these accepted invoices, one a month since January 5, 2026.
    fn new(amounts: &[f64]) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let org = store.org("").id;
        let mut vendor = crate::model::Vendor::new(&org, "Example Energy");
        vendor.id = "v".into();
        store.update(|state| state.vendors.push(vendor));
        let world = Self {
            _directory: directory,
            store,
        };
        for (index, amount) in amounts.iter().enumerate() {
            world.add(index as u32 + 1, *amount, json!({}));
        }
        world
    }

    fn add(&self, month: u32, amount: f64, change: Value) {
        let (year, month) = (2026 + (month - 1) / 12, (month - 1) % 12 + 1);
        let id = self.store.read(|state| state.documents.len());
        let mut doc = json!({
            "id": format!("d{id}"), "org_id": self.store.org("").id, "type": "invoice",
            "date": format!("{year}-{month:02}-05"), "vendor": "Example Energy", "vendor_id": "v",
            "invoice_id": format!("R-{id}"), "amount": amount, "currency": "EUR",
            "provider": "shop", "integration_id": "i", "status": "accepted", "pdf_file": "",
            "created_at": format!("{year}-{month:02}-06T00:00:00Z"), "same_invoice": {},
        });
        for (field, value) in change.as_object().unwrap() {
            doc[field] = value.clone();
        }
        let doc = serde_json::from_value(doc).unwrap();
        self.store
            .update_documents(|state| state.documents.push(doc))
            .unwrap();
    }

    /// The notice of the document that arrived last.
    fn last(&self) -> Option<Notice> {
        self.store.read(|state| {
            let id = state.documents.last().unwrap().id.clone();
            notices(state, &state.organizations[0], |doc| doc.id == id).remove(&id)
        })
    }

    fn org(&self, change: impl FnOnce(&mut Organization)) {
        self.store
            .update(|state| change(&mut state.organizations[0]));
    }
}

/// The percent of the notice for the last amount.
fn percent(amounts: &[f64]) -> Option<u64> {
    World::new(amounts).last().map(|notice| notice.percent)
}

#[test]
fn a_much_higher_invoice_is_compared_with_the_last_ones() {
    let world = World::new(&[40.0, 50.0, 50.0, 50.0, 49.0, 50.0, 51.0, 69.0]);
    let notice = world.last().unwrap();
    assert_eq!((notice.percent, notice.count), (38, 6));
    assert_eq!((notice.usual, notice.difference), (50.0, 19.0));
    assert_eq!(notice.currency, "EUR");
    assert_eq!(percent(&[50.0, 50.0, 50.0, 65.0]), Some(30));
    assert_eq!(percent(&[50.0, 50.0, 50.0, 64.0]), None);
    assert_eq!(percent(&[50.0, 50.0, 50.0, 20.0]), None);
}

#[test]
fn too_few_or_irregular_invoices_say_nothing() {
    assert_eq!(percent(&[50.0, 50.0, 200.0]), None);
    assert_eq!(percent(&[20.0, 310.0, 75.0, 9.0, 140.0, 33.0, 900.0]), None);
    // One other invoice in between does not make a vendor irregular.
    assert_eq!(percent(&[50.0, 50.0, 400.0, 50.0, 50.0, 80.0]), Some(60));
}

#[test]
fn an_accepted_price_is_not_pointed_out_again() {
    assert_eq!(percent(&[50.0, 50.0, 50.0, 50.0, 70.0]), Some(40));
    assert_eq!(percent(&[50.0, 50.0, 50.0, 50.0, 70.0, 71.0]), None);
    let increased = [50.0, 50.0, 50.0, 50.0, 70.0, 70.0, 70.0, 100.0];
    assert_eq!(percent(&increased), Some(43));
    // An unusual one that was accepted does not hide a smaller increase.
    assert_eq!(percent(&[50.0, 50.0, 50.0, 300.0, 50.0, 80.0]), Some(60));
}

#[test]
fn contracts_with_their_own_price_are_told_apart() {
    let two = [50.0, 200.0, 50.0, 200.0, 50.0, 200.0];
    let with = |amount: f64| percent(&[&two[..], &[amount]].concat());
    assert_eq!(with(200.0), None);
    assert_eq!(with(280.0), Some(40));
    assert_eq!(with(80.0), Some(60));
    // Five buildings with four invoices each.
    let five: Vec<f64> = (0..20)
        .map(|index| [50.0, 90.0, 150.0, 260.0, 450.0][index % 5])
        .collect();
    let world = World::new(&[]);
    for (index, amount) in five.iter().enumerate() {
        world.add(index as u32 / 5 + 1, *amount, json!({}));
    }
    world.add(5, 700.0, json!({}));
    assert_eq!(world.last().unwrap().percent, 56);
}

#[test]
fn a_new_contract_is_not_compared_with_the_other_one() {
    let mut amounts = vec![50.0; 10];
    amounts.extend([200.0, 200.0, 250.0]);
    assert_eq!(percent(&amounts), None);
}

#[test]
fn a_period_is_compared_with_the_dates_of_each_contract() {
    let period = |start: &str, end: &str| json!({"invoice_details": {"fields": {"service_start": start, "service_end": end}}});
    // Two contracts are invoiced on the same day.
    let world = World::new(&[]);
    for month in 1..=6 {
        world.add(month, 50.0, json!({}));
        world.add(month, 50.0, json!({}));
    }
    world.add(7, 600.0, period("2026-01-01", "2026-12-31"));
    assert_eq!(world.last(), None);
    world.add(7, 80.0, period("2026-07-01", "2026-07-31"));
    assert_eq!(world.last().unwrap().percent, 60);
    // Quarterly invoices of one contract between monthly ones of another.
    let world = World::new(&[]);
    for month in 1..=12 {
        world.add(month, 20.0, json!({}));
        if month % 3 == 0 {
            world.add(month, 300.0, json!({}));
        }
    }
    world.add(15, 450.0, period("2027-01-01", "2027-03-31"));
    assert_eq!(world.last().unwrap().percent, 50);
}

#[test]
fn contracts_with_tags_are_told_apart() {
    let world = World::new(&[]);
    world.store.update(|state| {
        let org = state.organizations[0].id.clone();
        for id in ["a", "b", "c"] {
            let tag = json!({"id": id, "org_id": org, "name": id,
                             "created_at": "2026-01-01T00:00:00Z"});
            state.tags.push(serde_json::from_value(tag).unwrap());
        }
    });
    let tagged = |tag: &str| json!({"tags": {"manual": [tag]}});
    for month in 1..=4 {
        world.add(month, 50.0, tagged("a"));
        world.add(month, 60.0, tagged("b"));
    }
    world.add(5, 72.0, tagged("a"));
    assert_eq!(world.last().unwrap().percent, 44);
    world.add(5, 72.0, tagged("b"));
    assert_eq!(world.last(), None);
    // Nobody knows yet what is usual for this one.
    world.add(5, 300.0, tagged("c"));
    assert_eq!(world.last(), None);
}

#[test]
fn a_longer_service_period_is_not_compared() {
    let year = json!({"invoice_details": {"fields": {
        "service_start": "2026-01-01", "service_end": "2026-12-31"}}});
    let world = World::new(&[50.0; 6]);
    world.add(7, 600.0, year.clone());
    assert_eq!(world.last(), None);
    // It counts as well when BillCraft only read the period in the PDF.
    let read = json!({"amount": null, "invoice_id": "", "same_invoice": {"read": {
        "number": "J-1", "date": "2026-07-05", "total": 600.0, "currency": "EUR",
        "period": ["2026-01-01", "2026-12-31"]}}});
    world.add(7, 0.0, read);
    assert_eq!(world.last(), None);

    let world = World::new(&[]);
    for month in [1, 13, 25] {
        world.add(month, 600.0, year.clone());
        world.add(month + 1, 50.0, json!({}));
    }
    world.add(37, 900.0, year);
    assert_eq!(world.last().unwrap().percent, 50);
}

#[test]
fn only_accepted_invoices_of_the_vendor_count() {
    for change in [
        json!({"type": "refund"}),
        json!({"type": "other"}),
        json!({"deleted_at": "2026-07-06T00:00:00Z"}),
        json!({"status": "ignored"}),
        json!({"status": "pending"}),
        json!({"vendor_id": "other"}),
        json!({"currency": "USD"}),
        json!({"amount": null}),
    ] {
        let world = World::new(&[50.0, 50.0]);
        world.add(3, 50.0, change.clone());
        world.add(4, 90.0, json!({}));
        assert_eq!(world.last(), None, "{change}");
        if change != json!({"status": "pending"}) {
            let world = World::new(&[50.0; 5]);
            world.add(6, 90.0, change.clone());
            assert_eq!(world.last(), None, "{change}");
        }
    }
    // A copy from another source is not another invoice.
    let world = World::new(&[50.0, 50.0]);
    world.add(
        2,
        50.0,
        json!({"invoice_id": "R-1", "integration_id": "mail"}),
    );
    world.add(4, 90.0, json!({}));
    assert_eq!(world.last(), None);
}

#[test]
fn values_that_were_only_read_count() {
    let world = World::new(&[50.0; 4]);
    let read = json!({"status": "pending", "amount": null, "invoice_id": "", "currency": null,
        "same_invoice": {"read": {"number": "9", "date": "2026-05-05", "total": 90.0,
                                  "currency": "EUR"}}});
    world.add(5, 0.0, read);
    assert_eq!(world.last().unwrap().percent, 80);
}

#[test]
fn people_choose_the_threshold_and_the_vendors() {
    let world = World::new(&[50.0, 50.0, 50.0, 60.0]);
    assert_eq!(world.last(), None);
    world.org(|org| org.price_notice_percent = 10);
    assert_eq!(world.last().unwrap().percent, 20);
    world.org(|org| org.price_notice_percent = 0);
    assert_eq!(world.last(), None);
    world.org(|org| org.price_notice_percent = 10);
    world
        .store
        .update(|state| state.vendors[0].price_notice = PriceNotice::Off);
    assert_eq!(world.last(), None);
}

#[test]
fn an_accepted_invoice_is_listed_unless_a_person_accepted_it() {
    let listed = |change: Value, now: &str| {
        let world = World::new(&[50.0; 5]);
        world.add(6, 90.0, change);
        let org = world.store.org("").id;
        let issues = overview(&world.store, &org, now.parse().unwrap()).unwrap();
        let mut issues = issues.issues.into_iter();
        issues.find(|issue| issue.kind == Kind::HigherPrice)
    };
    let june = "2026-06-20T10:00:00Z";
    let issue = listed(json!({}), june).unwrap();
    assert_eq!(issue.id, "higher_price:d5");
    assert_eq!(
        issue.detail,
        "The total of 90.00 EUR is 80 % higher than the last 5 invoices, usually 50.00 EUR"
    );
    assert!(listed(json!({"accepted_by_person": true}), june).is_none());
    assert!(listed(json!({"status": "pending"}), june).is_none());
    assert!(listed(json!({"same_invoice": null}), june).is_none());
    assert!(listed(json!({}), "2026-10-20T10:00:00Z").is_none());
}
