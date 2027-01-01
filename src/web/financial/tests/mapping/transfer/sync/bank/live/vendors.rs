//! Vendors that stay the same in BillCraft and the ERP.
use super::*;
use crate::financial::contract::{PostalAddress, VendorSnapshot, VendorValues};

const VENDORS: &str = "/api/erp-vendors";
const IBAN: &str = "AT611904300234573201";
const OTHER_IBAN: &str = "DE89370400440532013000";

fn text(value: &str) -> Option<String> {
    Some(value.into())
}

/// The details of Acme that both sides have at first.
fn values() -> VendorValues {
    VendorValues {
        name: text("Acme"),
        address: Some(PostalAddress {
            street: "Hauptstraße 1".into(),
            postal_code: "4020".into(),
            city: "Linz".into(),
            country: "AT".into(),
            ..Default::default()
        }),
        vat_id: text("ATU12345678"),
        // This ERP has no place for a tax ID.
        tax_id: None,
        email: text("office@acme.example"),
        website: text(""),
        iban: text(IBAN),
        bic: text(""),
        // Like an adapter that only knows the primary account.
        other_accounts: None,
    }
}

impl World {
    async fn in_vendor_books(&self, id: &str, values: VendorValues) {
        let scope = self.scope().await;
        let vendor = VendorSnapshot {
            version: RecordVersion {
                record: RecordId {
                    scope,
                    account: None,
                    kind: RecordKind::Vendor,
                    id: id.into(),
                },
                revision: "1".into(),
            },
            active: true,
            values,
            changed_at: None,
            changed_by: None,
            url: None,
        };
        self.books().suppliers.insert(id.into(), vendor);
    }

    /// Somebody edits the vendor in the ERP, which tells BillCraft.
    fn edits(&self, id: &str, change: impl FnOnce(&mut VendorSnapshot)) {
        self.edits_quietly(id, change);
        self.tells(id);
    }

    fn edits_quietly(&self, id: &str, change: impl FnOnce(&mut VendorSnapshot)) {
        let mut books = self.books();
        let vendor = books.suppliers.get_mut(id).unwrap();
        change(vendor);
        vendor.version.revision = crate::model::new_id();
        vendor.changed_by = text("Ada");
    }

    fn tells(&self, id: &str) {
        let mut books = self.books();
        let mut record = books
            .suppliers
            .values()
            .next()
            .unwrap()
            .version
            .record
            .clone();
        record.id = id.into();
        let change = contract::ChangeBatch {
            vendors: vec![record],
            ..batch(&[], &[], &[])
        };
        books.feed.batches.push(change);
    }

    fn supplier(&self, id: &str) -> VendorValues {
        self.books().suppliers[id].values.clone()
    }

    fn own(&self, id: &str) -> Vendor {
        let find = |state: &crate::model::State| {
            let found = state.vendors.iter().find(|vendor| vendor.id == id);
            found.cloned().unwrap()
        };
        self.fixture.store.read(find)
    }

    async fn saves(&self, id: &str, change: Value) {
        let path = format!("/api/vendors/{id}");
        let (code, reply) = self.fixture.call("PATCH", &path, change).await;
        assert_eq!(code, StatusCode::OK, "{reply}");
    }

    async fn sync_vendors(&self, on: bool) {
        let mut body = self.fixture.revision().await;
        body["vendors"] = json!(on);
        let path = "/api/erp-connection/requests";
        assert_eq!(self.fixture.call("PUT", path, body).await.0, StatusCode::OK);
    }

    async fn vendors(&self) -> Value {
        let (code, reply) = self.fixture.call("GET", VENDORS, Value::Null).await;
        assert_eq!(code, StatusCode::OK, "{reply}");
        reply
    }

    /// The vendor's entry, once it is in this condition.
    async fn synced(&self, id: &str, condition: &str) -> Value {
        let mut last = Value::Null;
        for _ in 0..500 {
            last = self.vendors().await;
            let mut rows = last["vendors"].as_array().unwrap().iter();
            let row = rows.find(|row| row["vendor"] == id && row["condition"] == condition);
            if let Some(row) = row {
                return row.clone();
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        panic!("{id} never was {condition}: {last}");
    }

    async fn vendor_call(&self, path: &str, mut body: Value) -> (StatusCode, Value) {
        body["revision"] = self.fixture.revision().await["revision"].clone();
        let path = format!("{VENDORS}/{path}");
        self.fixture.call("POST", &path, body).await
    }

    async fn starts(&self, id: &str) {
        let row = self.synced(id, "start").await;
        let vendors = json!([{"vendor": id, "version": row["version"]}]);
        let (code, reply) = self.vendor_call("start", json!({"vendors": vendors})).await;
        assert_eq!((code, &reply["changed"]), (StatusCode::OK, &json!(0)));
    }

    async fn decides(&self, row: &Value, field: &str, side: &str) -> StatusCode {
        let detail = detail(row, field);
        let body = json!({"vendor": row["vendor"], "field": field, "use": side,
            "billcraft": detail["billcraft"], "erp": detail["erp"]});
        self.vendor_call("decide", body).await.0
    }

    /// The BillCraft side of Acme, written in another way than in the ERP.
    async fn same_acme(&self) {
        let change = json!({"postal_address": "Hauptstrasse 1\nA-4020 Linz", "vat_id": "atu 12345678",
            "contact_email": "Office@acme.example", "iban": IBAN, "bic": "BKAUATWW", "tax_id": "12 345/6789"});
        self.saves(&self.vendor.clone(), change).await;
    }

    /// Lets the sync do what it would do now.
    async fn settles(&self) {
        tokio::time::sleep(Duration::from_millis(400)).await;
    }

    fn writes(&self) -> usize {
        self.count(Operation::UpdateVendor)
    }
}

fn detail<'a>(row: &'a Value, field: &str) -> &'a Value {
    let mut details = row["details"].as_array().unwrap().iter();
    let found = details.find(|detail| detail["field"] == field);
    found.unwrap_or_else(|| panic!("no {field} in {row}"))
}

/// Acme on both sides, linked and in sync.
async fn synced_world() -> (World, Live) {
    let world = World::new().await;
    world.in_vendor_books("V1", values()).await;
    world.same_acme().await;
    world.map_vendor().await;
    let live = world.open().await;
    world.sync_vendors(true).await;
    world.starts(&world.vendor).await;
    world.synced(&world.vendor, "synced").await;
    (world, live)
}

#[tokio::test]
async fn nothing_changes_before_a_person_starts_it() {
    let world = World::new().await;
    let mut other = values();
    other.website = text("acme.example");
    other.email = text("");
    other.vat_id = text("ATU87654321");
    world.in_vendor_books("V1", other).await;
    world.same_acme().await;
    world.map_vendor().await;
    let _live = world.open().await;
    let off = world.vendors().await;
    assert_eq!(
        (&off["supported"], &off["enabled"]),
        (&json!(true), &json!(false))
    );
    world.settles().await;
    assert_eq!(world.count(Operation::ReadVendors), 0);

    world.sync_vendors(true).await;
    let row = world.synced(&world.vendor, "start").await;
    for (field, step) in [
        ("website", "from_erp"),
        ("contact_email", "to_erp"),
        ("vat_id", "conflict"),
    ] {
        assert_eq!(detail(&row, field)["step"], step);
    }
    assert_eq!(row["details"].as_array().unwrap().len(), 3, "{row}");
    world.settles().await;
    assert_eq!(world.writes(), 0);
    assert_eq!(world.own(&world.vendor).profile.website, "");

    // Something else than the person saw.
    let old = json!([{"vendor": world.vendor, "version": "old"}]);
    let (_, reply) = world.vendor_call("start", json!({"vendors": old})).await;
    assert_eq!(reply["changed"], 1);
    world.starts(&world.vendor).await;
    let row = world.synced(&world.vendor, "decide").await;
    wait_for(|| (world.supplier("V1").email == text("Office@acme.example")).then_some(())).await;
    wait_for(|| (world.own(&world.vendor).profile.website == "acme.example").then_some(())).await;
    assert_eq!(world.supplier("V1").vat_id, text("ATU87654321"));
    assert_eq!(
        world.decides(&row, "vat_id", "billcraft").await,
        StatusCode::OK
    );
    world.synced(&world.vendor, "synced").await;
    assert_eq!(world.supplier("V1").vat_id, text("atu 12345678"));
}

#[tokio::test]
async fn changes_go_to_the_other_side_once_and_never_come_back() {
    let (world, _live) = synced_world().await;
    let id = world.vendor.clone();
    assert_eq!(world.writes(), 0, "both sides only write it differently");
    let doc = world.invoice("waiting", &[]);
    world
        .saves(
            &id,
            json!({"website": "https://acme.example", "postal_address": "Ring 2, 1010 Wien"}),
        )
        .await;
    world.edits("V1", |vendor| {
        vendor.values.name = text("Acme GmbH");
        vendor.values.email = text("");
    });
    wait_for(|| {
        let own = world.own(&id);
        (own.name == "Acme GmbH" && own.profile.contact_email.is_empty()).then_some(())
    })
    .await;
    world.synced(&id, "synced").await;
    let there = world.supplier("V1");
    assert_eq!(there.website, text("https://acme.example"));
    let address = there.address.unwrap();
    assert_eq!(
        (&*address.street, &*address.postal_code, &*address.city),
        ("Ring 2", "1010", "Wien")
    );
    assert_eq!(there.iban, text(IBAN), "bank details stay out of updates");
    let own = world.own(&id);
    assert_eq!(
        own.other_names,
        ["Acme"],
        "new invoices with the old name still belong to it"
    );
    assert_eq!(
        own.profile.tax_id, "12 345/6789",
        "the ERP has no place for it"
    );
    let name = |state: &crate::model::State| {
        let found = state.documents.iter().find(|entry| entry.id == doc);
        found.unwrap().vendor.clone()
    };
    assert_eq!(world.fixture.store.read(name), "Acme GmbH");

    let writes = world.writes();
    world.tells("V1");
    world.settles().await;
    assert_eq!(world.writes(), writes);
    let history = world.vendors().await["history"].clone();
    let entry = |field: &str| {
        let mut rows = history.as_array().unwrap().iter();
        rows.find(|row| row["field"] == field).unwrap().clone()
    };
    assert_eq!(
        (&entry("name")["source"], &entry("name")["person"]),
        (&json!("erp"), &json!("Ada"))
    );
    assert_eq!(
        (&entry("name")["before"], &entry("name")["after"]),
        (&json!("Acme"), &json!("Acme GmbH"))
    );
    assert_eq!(entry("website")["source"], "billcraft");
    assert_eq!(history.as_array().unwrap().len(), 4, "{history}");
}

#[tokio::test]
async fn both_sides_change_while_billcraft_is_closed() {
    let (world, live) = synced_world().await;
    let id = world.vendor.clone();
    drop(live);
    world.saves(&id, json!({"website": "here.example", "vat_id": "ATU11111111", "contact_email": "new@acme.example"})).await;
    world.edits("V1", |vendor| {
        vendor.values.name = text("Acme AG");
        vendor.values.vat_id = text("ATU22222222");
        vendor.values.email = text("new@acme.example");
    });
    let _live = world.open().await;
    let row = world.synced(&id, "decide").await;
    wait_for(|| (world.supplier("V1").website == text("here.example")).then_some(())).await;
    assert_eq!(world.own(&id).name, "Acme AG");
    assert_eq!(
        row["details"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["step"] == "conflict")
            .count(),
        1
    );
    let issues = world
        .fixture
        .call("GET", "/api/attention", Value::Null)
        .await
        .1;
    let mut found = issues["issues"].as_array().unwrap().iter();
    assert!(
        found.any(|issue| issue["kind"] == "vendor_sync" && issue["vendor"] == "Acme AG"),
        "{issues}"
    );

    // The values changed since the person saw them.
    world.saves(&id, json!({"vat_id": "ATU33333333"})).await;
    assert_eq!(
        world.decides(&row, "vat_id", "erp").await,
        StatusCode::CONFLICT
    );
    let row = world.synced(&id, "decide").await;
    assert_eq!(world.decides(&row, "vat_id", "erp").await, StatusCode::OK);
    world.synced(&id, "synced").await;
    assert_eq!(world.own(&id).profile.vat_id, "ATU22222222");
}

#[tokio::test]
async fn bank_details_wait_for_a_person_on_the_receiving_side() {
    let (world, _live) = synced_world().await;
    let id = world.vendor.clone();
    let accept = json!({"acceptance": "auto_accepted"});
    world.saves(&id, accept).await;
    world.edits("V1", |vendor| {
        vendor.values.iban = text("DE89 3704 0044 0532 0130 00")
    });
    let row = world.synced(&id, "decide").await;
    let bank = detail(&row, "bank");
    assert_eq!(bank["billcraft"], format!("{IBAN} BKAUATWW"));
    assert_eq!(
        (&bank["erp"], &bank["step"]),
        (&json!(OTHER_IBAN), &json!("from_erp"))
    );
    assert_eq!(world.own(&id).profile.iban, IBAN);
    world.invoice("waits", &[]);
    world.confirm_account("waits");
    world
        .no_code("waits", "other bank details in the ERP")
        .await;
    assert_eq!(world.decides(&row, "bank", "erp").await, StatusCode::OK);
    world.synced(&id, "synced").await;
    let own = world.own(&id);
    assert_eq!((&*own.profile.iban, &*own.profile.bic), (OTHER_IBAN, ""));
    assert_eq!(
        own.acceptance,
        Acceptance::AutoAccepted,
        "sync never changes it"
    );

    world.no_code("waits", "saved for").await;

    // The other way round, only a person in the ERP can do it.
    world.saves(&id, json!({"iban": IBAN})).await;
    assert!(world.code("waits").await["image"].is_string());
    let row = world.synced(&id, "waiting").await;
    assert_eq!(detail(&row, "bank")["by_hand"], true);
    world.settles().await;
    assert_eq!(world.writes(), 0);
    world.edits("V1", |vendor| vendor.values.iban = text(IBAN));
    world.synced(&id, "synced").await;

    // Rejecting a new account does not change the ERP either.
    world.edits("V1", |vendor| vendor.values.iban = text(OTHER_IBAN));
    let row = world.synced(&id, "decide").await;
    assert_eq!(
        world.decides(&row, "bank", "billcraft").await,
        StatusCode::OK
    );
    world.synced(&id, "waiting").await;
    assert_eq!(
        (world.writes(), world.supplier("V1").iban),
        (0, text(OTHER_IBAN))
    );
    // An account number that is not valid cannot come here.
    world.edits("V1", |vendor| vendor.values.iban = text("AT00"));
    let row = world.synced(&id, "decide").await;
    assert_eq!(
        world.decides(&row, "bank", "erp").await,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn other_accounts_wait_for_a_person_on_the_receiving_side() {
    use crate::financial::contract::VendorAccount;
    let (world, _live) = synced_world().await;
    let id = world.vendor.clone();
    let account = |iban: &str, bic: &str| VendorAccount {
        iban: iban.into(),
        bic: bic.into(),
    };
    // An adapter that only knows the primary account says nothing about others.
    let other = json!({"other_accounts": [{"iban": OTHER_IBAN, "bic": "COBADEFF"}]});
    world.saves(&id, other).await;
    world.synced(&id, "synced").await;
    world.edits("V1", |vendor| vendor.values.other_accounts = Some(vec![]));
    let row = world.synced(&id, "waiting").await;
    let detail_of = |row: &Value| detail(row, "other_banks").clone();
    let waits = detail_of(&row);
    assert_eq!(
        (&waits["billcraft"], &waits["step"], &waits["by_hand"]),
        (
            &json!(format!("{OTHER_IBAN} COBADEFF")),
            &json!("to_erp"),
            &json!(true)
        )
    );
    world.settles().await;
    assert_eq!(world.writes(), 0);
    world.edits("V1", |vendor| {
        vendor.values.other_accounts = Some(vec![account(OTHER_IBAN, "")])
    });
    world.synced(&id, "synced").await;

    // A new one from the ERP does not count before a person in BillCraft says so.
    const THIRD: &str = "GB82WEST12345698765432";
    world.edits("V1", |vendor| {
        vendor.values.other_accounts = Some(vec![account(THIRD, ""), account(OTHER_IBAN, "")])
    });
    let row = world.synced(&id, "decide").await;
    assert_eq!(detail_of(&row)["erp"], format!("{OTHER_IBAN}, {THIRD}"));
    assert_eq!(world.own(&id).profile.ibans().count(), 2);
    // The payment code only asks about the main account.
    world.invoice("waits", &[]);
    world.confirm_account("waits");
    assert!(world.code("waits").await["image"].is_string());
    assert_eq!(
        world.decides(&row, "other_banks", "erp").await,
        StatusCode::OK
    );
    world.synced(&id, "synced").await;
    let own = world.own(&id).profile;
    assert!(own.ibans().eq([IBAN, OTHER_IBAN, THIRD]));
    assert_eq!(world.writes(), 0);

    // An account that the ERP no longer has gets no code.
    world.edits("V1", |vendor| {
        vendor.values.other_accounts = Some(vec![account(THIRD, "")])
    });
    world.synced(&id, "decide").await;
    let waits = |iban| {
        let fixture = &world.fixture;
        crate::financial::vendors::bank_waits(&fixture.store, &fixture.org, &id, iban).ok()
    };
    assert_eq!((waits(OTHER_IBAN), waits(IBAN)), (Some(true), Some(false)));

    // That is still so while the ERP has not confirmed a new main account.
    let fourth = "FR1420041010050500013M02606";
    world.saves(&id, json!({"iban": fourth})).await;
    let row = world.synced(&id, "waiting").await;
    assert_eq!(detail(&row, "bank")["step"], "to_erp");
    assert_eq!(
        (waits(OTHER_IBAN), waits(fourth)),
        (Some(true), Some(false))
    );
}

#[tokio::test]
async fn the_main_account_is_decided_before_the_others() {
    use crate::financial::contract::VendorAccount;
    let (world, _live) = synced_world().await;
    let id = world.vendor.clone();
    // Somebody adds a new default account in the ERP, and the previous one stays there.
    world.edits("V1", |vendor| {
        vendor.values.iban = text(OTHER_IBAN);
        vendor.values.other_accounts = Some(vec![VendorAccount {
            iban: IBAN.into(),
            bic: String::new(),
        }]);
    });
    let row = world.synced(&id, "decide").await;
    assert_eq!(row["details"].as_array().unwrap().len(), 1, "{row}");
    assert_eq!(world.decides(&row, "bank", "erp").await, StatusCode::OK);
    let row = world.synced(&id, "decide").await;
    assert_eq!(
        world.decides(&row, "other_banks", "erp").await,
        StatusCode::OK
    );
    world.synced(&id, "synced").await;
    let own = world.own(&id).profile;
    assert!(own.ibans().eq([OTHER_IBAN, IBAN]), "{own:?}");

    // The ERP has no account any more. The one that is left here still has to go there.
    world.edits("V1", |vendor| {
        vendor.values.iban = text("");
        vendor.values.other_accounts = Some(vec![]);
    });
    let row = world.synced(&id, "decide").await;
    assert_eq!(world.decides(&row, "bank", "erp").await, StatusCode::OK);
    let row = world.synced(&id, "waiting").await;
    assert_eq!(detail(&row, "bank")["step"], "to_erp");
    assert!(world.own(&id).profile.ibans().eq([IBAN]));
}

#[tokio::test]
async fn a_refused_or_lost_change_is_not_repeated_blindly() {
    let (world, _live) = synced_world().await;
    let id = world.vendor.clone();
    let plan = |status, commit| ResponsePlan {
        refusal: None,
        operation: Operation::UpdateVendor,
        status,
        commit,
        retry_after: None,
        gate: None,
    };
    world.books().plans.push(plan(403, false));
    world.saves(&id, json!({"website": "one.example"})).await;
    let mut row = world.synced(&id, "waiting").await;
    for _ in 0..200 {
        if row["problem"] == "not_allowed" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
        row = world.synced(&id, "waiting").await;
    }
    assert_eq!(row["problem"], "not_allowed");
    let writes = world.writes();
    world.settles().await;
    assert_eq!(world.writes(), writes);
    // Another value, or news from the ERP, is worth another attempt.
    world.saves(&id, json!({"website": "two.example"})).await;
    world.synced(&id, "synced").await;
    assert_eq!(world.supplier("V1").website, text("two.example"));

    // The ERP saved it, but the answer got lost.
    for _ in 0..3 {
        world.books().plans.push(plan(500, true));
    }
    world.saves(&id, json!({"website": "three.example"})).await;
    world.synced(&id, "synced").await;
    assert_eq!(world.supplier("V1").website, text("three.example"));
    let history = world.vendors().await["history"].clone();
    assert_eq!(history[0]["after"], "three.example");
    assert_eq!(history.as_array().unwrap().len(), 2, "{history}");

    // Somebody was faster in the ERP, and it has not told BillCraft yet.
    world.edits_quietly("V1", |vendor| vendor.values.website = text("four.example"));
    world.saves(&id, json!({"website": "five.example"})).await;
    let row = world.synced(&id, "decide").await;
    assert_eq!(detail(&row, "website")["erp"], "four.example");
}

#[tokio::test]
async fn an_unclear_address_is_left_to_a_person() {
    let (world, _live) = synced_world().await;
    let id = world.vendor.clone();
    world
        .saves(&id, json!({"postal_address": "Linz, near the river"}))
        .await;
    let row = world.synced(&id, "waiting").await;
    assert_eq!(detail(&row, "postal_address")["by_hand"], true);
    world.settles().await;
    assert_eq!(world.writes(), 0);
}

#[tokio::test]
async fn broken_and_shared_links_stop_the_sync_and_delete_nothing() {
    let (world, _live) = synced_world().await;
    let id = world.vendor.clone();
    let mut second = Vendor::new(&world.fixture.org, "Acme Zwei");
    second.profile.website = "zwei.example".into();
    let twin = second.id.clone();
    world
        .fixture
        .store
        .update(|state| state.vendors.push(second));
    let map = |vendor: String, target: Value| {
        let world = &world;
        async move {
            let mut body = world.fixture.revision().await;
            body["subject"] = json!("vendor");
            body["id"] = json!(vendor);
            body["target"] = target;
            let reply = world.fixture.call("PUT", "/api/erp-mappings", body).await;
            assert_eq!(reply.0, StatusCode::OK, "{}", reply.1);
        }
    };
    map(twin.clone(), json!("V1")).await;
    world.synced(&id, "shared").await;
    world.synced(&twin, "shared").await;
    world.saves(&id, json!({"website": "one.example"})).await;
    world.settles().await;
    assert_eq!(world.writes(), 0);
    map(twin.clone(), Value::Null).await;
    world.synced(&id, "synced").await;
    assert_eq!(world.supplier("V1").website, text("one.example"));

    world.edits("V1", |vendor| vendor.active = false);
    world.synced(&id, "inactive").await;
    world.edits("V1", |vendor| {
        vendor.active = true;
        vendor.values.website = text("back.example");
    });
    world.synced(&id, "synced").await;
    assert_eq!(world.own(&id).profile.website, "back.example");

    // Some ERPs identify a vendor by its name.
    world
        .books()
        .suppliers
        .get_mut("V1")
        .unwrap()
        .version
        .record
        .id = "V9".into();
    world.books().vendors.insert("V9".into(), "Acme".into());
    world.tells("V1");
    for _ in 0..300 {
        if world.synced(&id, "synced").await["record"] == "V9" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(world.synced(&id, "synced").await["record"], "V9");

    let gone = world.books().suppliers.remove("V1").unwrap();
    world.books().suppliers.insert("kept".into(), gone);
    world
        .books()
        .suppliers
        .get_mut("kept")
        .unwrap()
        .version
        .record
        .id = "other".into();
    world.tells("V9");
    world.synced(&id, "missing").await;
    assert_eq!(world.own(&id).profile.website, "back.example");
}

#[tokio::test]
async fn vendors_without_a_link_are_suggested_and_created_on_request() {
    let world = World::new().await;
    let named = |name: &str, vat: &str, iban: &str| VendorValues {
        name: text(name),
        vat_id: text(vat),
        iban: text(iban),
        ..values()
    };
    world
        .in_vendor_books("V1", named("ACME Handel", "ATU12345678", ""))
        .await;
    world
        .in_vendor_books("V2", named("Bank only", "", IBAN))
        .await;
    world.in_vendor_books("V3", named("Acme", "", "")).await;
    world
        .in_vendor_books("V4", named("Bolt", "DE123456789", OTHER_IBAN))
        .await;
    world.same_acme().await;
    let _live = world.open().await;
    let (code, _) = world.vendor_call("unlinked", json!({})).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "it is off");
    world.sync_vendors(true).await;
    let (code, found) = world.vendor_call("unlinked", json!({})).await;
    assert_eq!(code, StatusCode::OK, "{found}");
    let matches = &found["billcraft"][0]["matches"];
    assert_eq!(
        matches.as_array().unwrap().len(),
        2,
        "never by name: {found}"
    );
    assert_eq!(
        (&matches[0]["id"], &matches[0]["reason"]),
        (&json!("V1"), &json!("vat_id"))
    );
    assert_eq!(
        (&matches[1]["id"], &matches[1]["reason"]),
        (&json!("V2"), &json!("iban"))
    );
    assert_eq!(found["erp"].as_array().unwrap().len(), 4);
    assert!(world.vendors().await["vendors"]
        .as_array()
        .unwrap()
        .is_empty());

    let create = |record: &str, version: &str| json!({"record": record, "version": version});
    let (code, _) = world.vendor_call("create", create("V4", "0")).await;
    assert_eq!(code, StatusCode::CONFLICT);
    let (code, _) = world.vendor_call("create", create("V3", "1")).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "a vendor has this name");
    let (code, reply) = world.vendor_call("create", create("V4", "1")).await;
    assert_eq!(code, StatusCode::OK, "{reply}");
    let id = reply["vendors"][0]["vendor"].as_str().unwrap().to_owned();
    let own = world.own(&id);
    assert_eq!((&*own.name, &*own.profile.iban), ("Bolt", OTHER_IBAN));
    assert_eq!(own.profile.postal_address, "Hauptstraße 1, 4020 Linz, AT");
    assert_eq!(own.acceptance, Acceptance::ManualReview);
    world.synced(&id, "synced").await;
    let (code, _) = world.vendor_call("create", create("V4", "1")).await;
    assert_eq!(code, StatusCode::CONFLICT);
}

#[tokio::test]
async fn people_in_the_erp_link_start_and_decide() {
    let world = World::new().await;
    world
        .in_vendor_books(
            "V1",
            VendorValues {
                vat_id: text("ATU87654321"),
                ..values()
            },
        )
        .await;
    world
        .in_vendor_books(
            "V4",
            VendorValues {
                name: text("Bolt"),
                vat_id: text(""),
                iban: text(OTHER_IBAN),
                ..values()
            },
        )
        .await;
    world.same_acme().await;
    let id = world.vendor.clone();
    let _live = world.open().await;
    assert_eq!(
        world
            .request("early", "find_vendors", json!({}))
            .await
            .outcome,
        RequestOutcome::NotAllowed
    );
    world.sync_vendors(true).await;
    wait_for(|| {
        world
            .books()
            .feed
            .accepts
            .contains(&"find_vendors".into())
            .then_some(())
    })
    .await;
    let find = |name: &'static str| {
        let world = &world;
        async move {
            let result = world.request(name, "find_vendors", json!({})).await;
            assert_eq!(result.outcome, RequestOutcome::Done, "{result:?}");
            result.data.unwrap()
        }
    };
    let found = find("first").await;
    let own = &found["billcraft"][0];
    assert_eq!(
        (&own["id"], &own["matches"][0]["id"]),
        (&json!(id), &json!("V1"))
    );
    assert_eq!(own["address"]["city"], "Linz");
    let stale = json!({"vendor": id, "version": "old", "record": "V1"});
    let result = world.request("stale", "link_vendor", stale).await;
    assert_eq!(
        (result.outcome, result.reason.as_deref()),
        (RequestOutcome::Refused, Some("changed"))
    );
    let link = json!({"vendor": id, "version": own["version"], "record": "V1"});
    assert_eq!(
        world
            .request("link", "link_vendor", link.clone())
            .await
            .outcome,
        RequestOutcome::Done
    );
    assert_eq!(
        world.request("again", "link_vendor", link).await.outcome,
        RequestOutcome::Known
    );

    // The ERP asks for the next list at once. It already has what the request before it changed.
    let found = find("second").await;
    assert_eq!(found["linked"], json!(["V1"]));
    let row = &found["waiting"][0];
    let start = json!({"vendors": [{"vendor": id, "version": row["version"]}]});
    assert_eq!(
        world.request("start", "start_vendors", start).await.outcome,
        RequestOutcome::Done
    );
    let row = world.synced(&id, "decide").await;
    let vat = detail(&row, "vat_id");
    let keep =
        json!({"vendor": id, "field": "vat_id", "billcraft": vat["billcraft"], "erp": vat["erp"]});
    assert_eq!(
        world.request("keep", "keep_erp_value", keep).await.outcome,
        RequestOutcome::Done
    );
    world.synced(&id, "synced").await;
    assert_eq!(world.own(&id).profile.vat_id, "ATU87654321");
    world.edits("V1", |vendor| {
        vendor.values.iban = text(OTHER_IBAN);
    });
    let found = find("third").await;
    assert_eq!(found["waiting"][0]["details"][0]["erp"], OTHER_IBAN);

    // Nobody in BillCraft has seen the account of a vendor that was created from the ERP.
    let create = json!({"record": "V4", "version": "1", "person": "Ada"});
    assert_eq!(
        world
            .request("create", "create_vendor", create)
            .await
            .outcome,
        RequestOutcome::Done
    );
    let bolt = world.fixture.store.read(|state| {
        let found = state.vendors.iter().find(|vendor| vendor.name == "Bolt");
        found.unwrap().clone()
    });
    assert_eq!(bolt.profile.iban, "");
    let row = world.synced(&bolt.id, "decide").await;
    assert_eq!(detail(&row, "bank")["step"], "from_erp");

    world.sync_vendors(false).await;
    assert_eq!(
        world
            .request("late", "find_vendors", json!({}))
            .await
            .outcome,
        RequestOutcome::NotAllowed
    );
    // Turned on again, a person looks at it first.
    world.sync_vendors(true).await;
    world.synced(&id, "start").await;
}

#[tokio::test]
async fn another_company_and_another_organization_have_their_own_sync() {
    let (world, _live) = synced_world().await;
    let id = world.vendor.clone();
    let (code, other) = world
        .fixture
        .call_as("other-org", "GET", VENDORS, Value::Null)
        .await;
    assert_eq!((code, &other["vendors"]), (StatusCode::OK, &json!([])));
    let mut body = world.fixture.revision().await;
    body["vendor"] = json!(id);
    for (key, value) in [
        ("field", "website"),
        ("use", "erp"),
        ("billcraft", ""),
        ("erp", ""),
    ] {
        body[key] = json!(value);
    }
    let path = format!("{VENDORS}/decide");
    let (code, _) = world
        .fixture
        .call_as("other-org", "POST", &path, body)
        .await;
    assert_eq!(code, StatusCode::CONFLICT);

    let connection = world.fixture.overview().await["connection"].clone();
    let company = connection["company"].as_str().unwrap().to_owned();
    let change = |company: &str, revision: &Value| json!({"revision": revision, "package": "mock-erp", "origin": connection["origin"], "company": company});
    let path = "/api/erp-connection";
    let (code, reply) = world
        .fixture
        .call("PUT", path, change("Other", &connection["revision"]))
        .await;
    assert_eq!(code, StatusCode::OK, "{reply}");
    let moved = world.vendors().await;
    assert_eq!(
        (&moved["enabled"], &moved["vendors"]),
        (&json!(false), &json!([]))
    );
    let revision = &reply["connection"]["revision"];
    world
        .fixture
        .call("PUT", path, change(&company, revision))
        .await;
    let back = world.vendors().await;
    assert_eq!(back["enabled"], false);
    assert_eq!(back["vendors"][0]["condition"], "start", "{back}");
}

#[tokio::test]
async fn an_older_adapter_cannot_sync_vendors() {
    let operations: Vec<_> = OPERATIONS
        .into_iter()
        .filter(|name| !name.ends_with("vendors"))
        .collect();
    let world = World::with(&operations).await;
    assert_eq!(world.vendors().await["supported"], false);
    let mut body = world.fixture.revision().await;
    body["vendors"] = json!(true);
    let (code, _) = world
        .fixture
        .call("PUT", "/api/erp-connection/requests", body)
        .await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
}

/// Waits until the vendor has this problem.
async fn problem(world: &World, id: &str, problem: &str) {
    for _ in 0..300 {
        if world.synced(id, "waiting").await["problem"] == problem {
            return;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    panic!("{id} never was {problem}");
}

#[tokio::test]
async fn an_erp_that_keeps_its_value_is_not_asked_again_and_again() {
    let (world, _live) = synced_world().await;
    let id = world.vendor.clone();
    world.books().fixed_website = true;
    world.saves(&id, json!({"website": "one.example"})).await;
    problem(&world, &id, "refused").await;
    // The ERP reports the update as a change.
    for _ in 0..3 {
        world.tells("V1");
        world.settles().await;
    }
    assert_eq!(world.writes(), 1);
    world.books().fixed_website = false;
    world.saves(&id, json!({"website": "two.example"})).await;
    world.synced(&id, "synced").await;

    // The revision is current, so the ERP has another reason.
    for _ in 0..3 {
        world.books().plans.push(ResponsePlan {
            refusal: None,
            operation: Operation::UpdateVendor,
            status: 409,
            commit: false,
            retry_after: None,
            gate: None,
        });
    }
    let writes = world.writes();
    world.saves(&id, json!({"website": "three.example"})).await;
    problem(&world, &id, "refused").await;
    world.tells("V1");
    world.settles().await;
    assert_eq!(world.writes(), writes + 2);
}

#[tokio::test]
async fn vendors_that_the_erp_cannot_read_do_not_hold_up_the_others() {
    let (world, _live) = synced_world().await;
    let id = world.vendor.clone();
    for number in 0..5 {
        let record = format!("B{number}");
        let bad = Vendor::new(&world.fixture.org, &record);
        let mut body = world.fixture.revision().await;
        body["subject"] = json!("vendor");
        body["id"] = json!(bad.id);
        body["target"] = json!(record);
        world.fixture.store.update(|state| state.vendors.push(bad));
        {
            let mut books = world.books();
            books.vendors.insert(record.clone(), record.clone());
            books.unreadable.push(record);
        }
        let (code, reply) = world.fixture.call("PUT", "/api/erp-mappings", body).await;
        assert_eq!(code, StatusCode::OK, "{reply}");
    }
    world.saves(&id, json!({"website": "one.example"})).await;
    world.synced(&id, "synced").await;
    assert_eq!(world.supplier("V1").website, text("one.example"));
}

#[tokio::test]
async fn a_link_that_a_person_removes_stops_the_sync_at_once() {
    let (world, _live) = synced_world().await;
    let id = world.vendor.clone();
    let target = |target: Value| {
        let (world, id) = (&world, id.clone());
        async move {
            let mut body = world.fixture.revision().await;
            body["subject"] = json!("vendor");
            body["id"] = json!(id);
            body["target"] = target;
            world.fixture.call("PUT", "/api/erp-mappings", body).await
        }
    };
    world.edits_quietly("V1", |vendor| vendor.values.website = text("wrong.example"));
    let (code, _) = target(Value::Null).await;
    assert_eq!(code, StatusCode::OK);
    let (code, _) = target(json!("V1")).await;
    assert_eq!(code, StatusCode::OK);
    world.synced(&id, "start").await;
    world.settles().await;
    assert_eq!(world.own(&id).profile.website, "");
}

#[tokio::test]
async fn a_name_that_another_vendor_has_needs_a_person() {
    let (world, _live) = synced_world().await;
    let id = world.vendor.clone();
    let twin = Vendor::new(&world.fixture.org, "Bolt");
    world.fixture.store.update(|state| state.vendors.push(twin));
    world.edits("V1", |vendor| vendor.values.name = text("BOLT"));
    let row = world.synced(&id, "decide").await;
    assert_eq!(detail(&row, "name")["name_taken"], true);
    assert_eq!(
        world.decides(&row, "name", "erp").await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(world.own(&id).name, "Acme");
    assert_eq!(
        world.decides(&row, "name", "billcraft").await,
        StatusCode::OK
    );
    world.synced(&id, "synced").await;
    assert_eq!(world.supplier("V1").name, text("Acme"));
}

#[tokio::test]
async fn a_very_long_value_waits_alone() {
    let (world, _live) = synced_world().await;
    let id = world.vendor.clone();
    let long =
        json!({"tax_id": "", "website": "x".repeat(3000), "contact_email": "new@acme.example"});
    world.saves(&id, long).await;
    wait_for(|| (world.supplier("V1").email == text("new@acme.example")).then_some(())).await;
    let row = world.synced(&id, "waiting").await;
    assert_eq!(detail(&row, "website")["by_hand"], true);
}

#[tokio::test]
async fn an_open_form_does_not_undo_what_the_erp_changed() {
    let (world, _live) = synced_world().await;
    let path = format!("/api/vendors/{}", world.vendor);
    for (field, seen, code) in [
        ("name", json!("Acme"), StatusCode::OK),
        ("name", json!("Old"), StatusCode::CONFLICT),
        ("other_names", json!([]), StatusCode::OK),
        ("domains", json!(["old.example"]), StatusCode::CONFLICT),
    ] {
        let expected = json!({"expected": {field: seen}});
        assert_eq!(
            world.fixture.call("PATCH", &path, expected).await.0,
            code,
            "{field}"
        );
    }
}

#[tokio::test]
async fn a_list_from_before_a_restart_is_made_again() {
    let (world, live) = synced_world().await;
    world.request("list", "find_vendors", json!({})).await;
    drop(live);
    // BillCraft stopped before it sent the list, and the bank account has changed since.
    let old = json!({"request": "list", "outcome": "done", "document": null, "reason": null, "data": {"waiting_count": 99}});
    {
        let db = world.fixture.store.db.lock().unwrap();
        let kept = "UPDATE erp_requests SET answered=0, result=?1 WHERE id='list'";
        assert_eq!(db.execute(kept, [old.to_string()]).unwrap(), 1);
    }
    world.books().feed.results.clear();
    let _live = world.open().await;
    let list = world.result("list").await.data.unwrap();
    assert_ne!(list["waiting_count"], 99);
}

impl World {
    /// A request with a key that may change mappings.
    async fn by_key(&self, key: &str, method: &str, path: &str, mut body: Value) -> (u16, Value) {
        if path.starts_with(&format!("{VENDORS}/")) {
            body["revision"] = self.fixture.revision().await["revision"].clone();
        }
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::AUTHORIZATION, format!("Bearer {key}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = self.fixture.router.clone().oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 22).await;
        let text = String::from_utf8(bytes.unwrap().to_vec()).unwrap();
        for iban in [IBAN, OTHER_IBAN] {
            assert!(!text.contains(iban), "{method} {path}: {text}");
        }
        (status, serde_json::from_str(&text).unwrap())
    }
}

#[tokio::test]
async fn programs_manage_vendors_without_their_bank_details() {
    let (world, _live) = synced_world().await;
    let id = world.vendor.clone();
    let store = &world.fixture.store;
    store.update(|state| state.settings.programs_manage_settings = true);
    let scopes = vec!["mappings:change".into()];
    let created = store.create_api_credential("key", &world.fixture.org, scopes);
    let key = created.unwrap().1.expose().to_owned();
    let bolt = VendorValues {
        name: text("Bolt"),
        vat_id: text("DE123456789"),
        iban: text(OTHER_IBAN),
        ..values()
    };
    world.in_vendor_books("V4", bolt).await;
    world.edits("V1", |vendor| {
        vendor.values.name = text("Acme GmbH");
        vendor.values.iban = text(OTHER_IBAN);
    });
    world.saves(&id, json!({"name": "Acme AG"})).await;
    world.synced(&id, "decide").await;

    let (code, seen) = world.by_key(&key, "GET", VENDORS, Value::Null).await;
    assert_eq!(code, 200, "{seen}");
    assert!(seen.get("erp").is_none());
    let row = &seen["vendors"][0];
    assert!(row["version"].is_string());
    assert_eq!(detail(row, "bank")["erp"], Value::Null);
    assert_eq!(detail(row, "bank")["step"], "from_erp");
    let name = detail(row, "name");
    assert_eq!(
        (&name["billcraft"], &name["erp"]),
        (&json!("Acme AG"), &json!("Acme GmbH"))
    );

    let decide = |field: &str, billcraft: &str, erp: &str| json!({"vendor": id, "field": field, "use": "erp", "billcraft": billcraft, "erp": erp});
    let path = format!("{VENDORS}/decide");
    let bank = decide("bank", &format!("{IBAN} BKAUATWW"), OTHER_IBAN);
    assert_eq!(world.by_key(&key, "POST", &path, bank).await.0, 403);
    let name = decide("name", "Acme AG", "Acme GmbH");
    assert_eq!(world.by_key(&key, "POST", &path, name).await.0, 200);
    assert_eq!(world.own(&id).name, "Acme GmbH");
    assert_eq!(world.own(&id).profile.iban, IBAN);

    let path = format!("{VENDORS}/unlinked");
    let (code, found) = world.by_key(&key, "POST", &path, json!({})).await;
    assert_eq!(
        (code, &found["erp"][0]["id"]),
        (200, &json!("V4")),
        "{found}"
    );
    // Neither do the findings of invoices contain them.
    let worker = worker(&world.fixture);
    world.invoice("two", &[]);
    world.edit("two", |doc| {
        let accounts = [IBAN, OTHER_IBAN].map(|iban| json!({"iban": iban}));
        doc.invoice_details = serde_json::from_value(json!({"accounts": accounts})).unwrap();
    });
    let revision = world.fixture.revision().await["revision"].clone();
    let start = json!({"revision": revision, "start": null});
    let (code, reply) = world.by_key(&key, "POST", "/api/erp-backfill", start).await;
    assert_eq!(code, 200, "{reply}");
    let all = world.sync(|view| view["backfill"]["pending"] == 0).await;
    assert!(all.to_string().contains(OTHER_IBAN), "{all}");
    let (code, seen) = world
        .by_key(&key, "GET", "/api/erp-sync", Value::Null)
        .await;
    assert_eq!(code, 200, "{seen}");
    worker.abort();

    // A person confirms the bank details of a vendor that a program adds.
    let create = json!({"record": "V4", "version": found["erp"][0]["version"]});
    let path = format!("{VENDORS}/create");
    let (code, reply) = world.by_key(&key, "POST", &path, create).await;
    assert_eq!(code, 200, "{reply}");
    let mut rows = reply["vendors"].as_array().unwrap().iter();
    let bolt = rows.find(|row| row["name"] == "Bolt").unwrap();
    assert_eq!(bolt["condition"], "decide");
    let bolt = world.own(bolt["vendor"].as_str().unwrap());
    assert_eq!(bolt.profile.iban, "");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_command_line_manages_mappings_and_sync() {
    use crate::cli_commands::run_settings;
    use crate::cli_error::{kind_of, ErrorKind};

    let (world, _live) = synced_world().await;
    let id = world.vendor.clone();
    let store = world.fixture.store.clone();
    store.update(|state| state.settings.programs_manage_settings = true);
    let scopes = vec!["mappings:change".into(), "server:read".into()];
    let created = store.create_api_credential("key", &world.fixture.org, scopes);
    let secret = created.unwrap().1;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = world.fixture.router.clone();
    let server = tokio::spawn(async move { axum::serve(listener, router).await });
    let profile = json!({"url": format!("http://{address}"), "org": world.fixture.org});
    let profile = serde_json::from_value(profile).unwrap();
    let client = crate::api_client::ApiClient::new(&profile, secret).unwrap();
    let run = async |words: &[&str]| {
        let done = run_settings(&client, words).await;
        let (value, text) = done.unwrap_or_else(|error| panic!("{words:?}: {error}"));
        assert!(!text.contains(IBAN) && !value.to_string().contains(IBAN));
        value
    };
    let refused = async |words: &[&str]| {
        let error = run_settings(&client, words).await.err();
        let error = error.unwrap_or_else(|| panic!("{words:?} worked"));
        kind_of(&error)
    };

    let shown = run(&["server", "show"]).await;
    assert_eq!(shown["settings"]["programs_manage_settings"], true);

    // Mappings.
    let private = world.tag("Private", None);
    let found = run(&["erp", "search", "vendor", "Acme"]).await;
    assert_eq!(found["records"][0]["id"], "V1", "{found}");
    let checked = run(&["erp", "check"]).await;
    assert_eq!(checked["mappings"][0]["status"], "mapped", "{checked}");
    run(&["erp", "exclude", "private"]).await;
    let excluded = |state: &crate::model::State| {
        let mut tags = state.tags.iter();
        tags.find(|tag| tag.id == private).unwrap().exclude_from_erp
    };
    assert!(store.read(excluded));
    run(&["erp", "include", "Private"]).await;
    assert!(!store.read(excluded));
    let missing = refused(&["erp", "map", "vendor", "Nobody", "V1"]).await;
    assert_eq!(missing, ErrorKind::NotFound);
    let wrong = refused(&["erp", "map", "vendor", "Acme", "missing"]).await;
    assert_eq!(wrong, ErrorKind::Rejected);

    // Vendors.
    world.edits("V1", |vendor| {
        vendor.values.name = text("Acme GmbH");
        vendor.values.iban = text(OTHER_IBAN);
    });
    world.saves(&id, json!({"name": "Acme AG"})).await;
    world.synced(&id, "decide").await;
    let list = run(&["erp", "vendors"]).await;
    let code = list["vendors"][0]["code"].as_str().unwrap();
    let bank = ["erp", "vendors", "use", "erp", code, "--field", "bank"];
    assert_eq!(refused(&bank).await, ErrorKind::Auth);
    let name = ["erp", "vendors", "use", "erp", code, "--field", "name"];
    run(&name).await;
    assert_eq!(world.own(&id).name, "Acme GmbH");
    assert_eq!(refused(&name).await, ErrorKind::Conflict);
    let bolt = VendorValues {
        name: text("Bolt"),
        iban: text(OTHER_IBAN),
        ..values()
    };
    world.in_vendor_books("V4", bolt).await;
    let found = run(&["erp", "vendors", "unlinked"]).await;
    let code = found["erp"][0]["code"].as_str().unwrap();
    assert_eq!(run(&["erp", "vendors", "add", code]).await["added"], "Bolt");

    // A program cannot make the open question about the bank details disappear.
    let unmap = ["erp", "unmap", "vendor", "Acme GmbH"];
    assert_eq!(refused(&unmap).await, ErrorKind::Conflict);
    let row = world.synced(&id, "decide").await;
    assert_eq!(world.decides(&row, "bank", "erp").await, StatusCode::OK);
    let unmapped = run(&unmap).await;
    assert_eq!(unmapped["target"], Value::Null);
    let mapped = run(&["erp", "map", "vendor", "Acme GmbH", "V1"]).await;
    assert_eq!(mapped["target"]["id"], "V1");
    world.synced(&id, "start").await;
    let list = run(&["erp", "vendors"]).await;
    let mut rows = list["vendors"].as_array().unwrap().iter();
    let row = rows.find(|row| row["condition"] == "start").unwrap();
    let code = row["code"].as_str().unwrap();
    let early = ["erp", "vendors", "use", "erp", code, "--field", "name"];
    assert_eq!(refused(&early).await, ErrorKind::Rejected);
    let started = run(&["erp", "vendors", "start", code]).await;
    assert_eq!(started["changed"], 0);
    let waits = started["vendors"].as_array().unwrap().iter();
    assert_eq!(waits.filter(|row| row["condition"] == "start").count(), 0);

    // Existing invoices.
    let worker = worker(&world.fixture);
    world.invoice("old", &[]);
    save_pdf(&world.fixture, "old", b"%PDF-1.7 old");
    assert_eq!(
        run(&["erp", "backfill", "show"]).await["backfill"],
        Value::Null
    );
    let wrong = ["erp", "backfill", "start", "--since", "1.1.2026"];
    assert!(run_settings(&client, &wrong).await.is_err());
    run(&["erp", "backfill", "start", "--since", "2020-01-01"]).await;
    world.sync(|view| view["backfill"]["pending"] == 0).await;
    let checked = run(&["erp", "backfill", "show"]).await;
    let code = checked["backfill"]["rows"][0]["code"].as_str().unwrap();
    assert_eq!(run(&["erp", "backfill", "send", code]).await["queued"], 1);
    world.is("old", "in_sync").await;
    let again = ["erp", "backfill", "send", code];
    assert_eq!(refused(&again).await, ErrorKind::Conflict);
    run(&["erp", "backfill", "close"]).await;
    let closed = refused(&["erp", "backfill", "close"]).await;
    assert_eq!(closed, ErrorKind::NotFound);
    run(&["erp", "refresh"]).await;
    worker.abort();
    server.abort();
}
