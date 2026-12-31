//! A second ERP that gets copies next to the main one.
use super::*;

/// An organization with a main ERP and another one for copies.
struct Two {
    main: World,
    /// Only the mock service of the second ERP is used.
    second: World,
    id: String,
}

impl Two {
    async fn new() -> Self {
        let (main, second) = tokio::join!(World::new(), World::new());
        let mut two = Self {
            id: String::new(),
            main,
            second,
        };
        let fixture = &two.main.fixture;
        let origin = address(&two.second.service);
        fixture.add_erp(&origin, relay(&OPERATIONS)).await;
        let (code, reply) = two.copy(true).await;
        assert_eq!(code, StatusCode::OK, "{reply}");
        two.id = two.connection().await["id"].as_str().unwrap().into();
        two.main.map_vendor().await;
        let body = json!({"revision": two.connection().await["revision"], "subject": "vendor",
                          "id": two.main.vendor, "target": "V4"});
        let (code, reply) = (two.main.fixture)
            .call("PUT", "/api/erp-mappings", body)
            .await;
        assert_eq!(code, StatusCode::OK, "{reply}");
        two
    }

    async fn connection(&self) -> Value {
        connection_of(&self.main.fixture.overview().await, "other-erp").1
    }

    async fn copy(&self, enabled: bool) -> (StatusCode, Value) {
        let overview = self.main.fixture.overview().await;
        let mut adapters = overview["adapters"].as_array().unwrap().iter();
        let adapter = adapters.find(|entry| entry["id"] == "other-erp").unwrap();
        let body = json!({
            "enabled": enabled, "revision": connection_of(&overview, "other-erp").1["revision"],
            "package_revision": adapter["package_revision"], "copies": true,
        });
        let path = &format!("{PATH}/enabled");
        self.main.fixture.call("PUT", path, body).await
    }

    async fn unattended(&self) {
        self.main.unattended(true).await;
        let body = json!({"revision": self.connection().await["revision"], "unattended": true});
        let path = "/api/erp-connection/unattended";
        let (code, reply) = self.main.fixture.call("PUT", path, body).await;
        assert_eq!(code, StatusCode::OK, "{reply}");
        assert_eq!(self.connection().await["unattended"], true);
    }

    fn accept(&self, id: &str) {
        self.main.invoice(id, &[]);
        save_pdf(&self.main.fixture, id, b"%PDF-1.7 for both");
        for status in [DocStatus::Pending, DocStatus::Accepted] {
            self.main.edit(id, |doc| doc.status = status);
        }
    }

    async fn get(&self, path: &str) -> Value {
        let path = format!("{path}?connection={}", self.id);
        let (code, reply) = self.main.fixture.call("GET", &path, Value::Null).await;
        assert_eq!(code, StatusCode::OK, "{reply}");
        reply
    }

    async fn copied(&self, id: &str, filter: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..500 {
            let link = self.get(&format!("/api/erp-links/{id}")).await;
            if filter(&link) {
                return link;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        panic!("the copy never got there: {}", self.get(SYNC).await);
    }
}

#[tokio::test]
async fn both_erps_get_the_draft_its_updates_and_the_original() {
    let two = Two::new().await;
    let overview = two.main.fixture.overview().await;
    assert_eq!(overview["connection"]["status"], "enabled");
    let copies = two.connection().await;
    assert_eq!(
        (&copies["status"], &copies["copies"], &copies["live"]),
        (&json!("enabled"), &json!(true), &Value::Null)
    );
    // Each ERP has its own mappings.
    let vendor = &two.get("/api/erp-mappings").await["vendors"][0]["target"]["id"];
    assert_eq!(vendor, "V4");
    let vendor = &two.main.listing().await["vendors"][0]["target"]["id"];
    assert_eq!(vendor, "V1");

    let _worker = worker(&two.main.fixture);
    two.unattended().await;
    two.accept("both");
    let first = two.main.is("both", "in_sync").await;
    let second = two.copied("both", |link| link["status"] == "in_sync").await;
    assert!(first["record"].is_string() && second["record"].is_string());
    for world in [&two.main, &two.second] {
        wait_for(|| (world.books().uploads.len() == 1).then_some(())).await;
    }
    two.main.edit("both", |doc| doc.amount = Some(20.0));
    for world in [&two.main, &two.second] {
        wait_for(|| (world.erp_total("both") == "20").then_some(())).await;
        assert_eq!(world.books().drafts.len(), 1);
    }
    let transfer = two.get(&format!("{TRANSFERS}/both")).await;
    assert_eq!(transfer["other_erp"], Value::Null);

    // An edit in the second ERP needs a decision only there.
    two.copied("both", |link| link["status"] == "in_sync").await;
    two.second.in_erp("both", total("3.00"));
    let path = format!("/api/erp-links/both?connection={}", two.id);
    let check = json!({"action": "check", "version": ""});
    let (code, reply) = two.main.fixture.call("POST", &path, check).await;
    assert_eq!(code, StatusCode::OK, "{reply}");
    two.copied("both", |link| link["status"] == "edited").await;
    two.main.recheck("both").await;
    two.main.is("both", "in_sync").await;

    // Only the main ERP answers for payments, vendors and the live connection.
    settle().await;
    let asked = |world: &World| {
        let books = world.books();
        let asked = books.seen.iter().map(|call| call.request.operation());
        asked.collect::<Vec<_>>()
    };
    let never = [
        Operation::Coverage,
        Operation::BookedTransactions,
        Operation::ConfirmedAllocations,
        Operation::ReadChanges,
        Operation::SendOverview,
        Operation::ReadVendors,
        Operation::ListVendors,
        Operation::UpdateVendor,
    ];
    let of_second = asked(&two.second);
    assert!(!of_second.iter().any(|entry| never.contains(entry)));
    let path = format!("{SYNC}?connection=unknown");
    let (_, unknown) = two.main.fixture.call("GET", &path, Value::Null).await;
    assert_eq!(unknown["revision"], Value::Null);
}

#[tokio::test]
async fn a_failing_second_erp_does_not_hold_up_the_main_one() {
    let two = Two::new().await;
    two.unattended().await;
    two.second.books().status = Some(401);
    let _worker = worker(&two.main.fixture);
    two.accept("first");
    two.main.is("first", "in_sync").await;
    let mut paused = Value::Null;
    for _ in 0..300 {
        paused = two.connection().await;
        if paused["status"] == "disabled" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(
        (&paused["status"], &paused["copies"]),
        (&json!("disabled"), &json!(true))
    );
    two.accept("second");
    two.main.is("second", "in_sync").await;
    assert_eq!(
        two.main.fixture.overview().await["connection"]["status"],
        "enabled"
    );

    // Once it works again, it gets everything from the time between.
    two.second.books().status = None;
    let credential = json!({"revision": two.connection().await["revision"], "credential": SECRET});
    let path = &format!("{PATH}/credential");
    let (code, _) = two.main.fixture.call("PUT", path, credential).await;
    assert_eq!(code, StatusCode::OK);
    let (code, reply) = two.copy(true).await;
    assert_eq!(code, StatusCode::OK, "{reply}");
    clear_cooldown(&two.main);
    for id in ["first", "second"] {
        two.copied(id, |link| link["status"] == "in_sync").await;
    }
    assert_eq!(two.second.books().drafts.len(), 2);
}

#[tokio::test]
async fn the_second_erp_can_become_the_main_one() {
    let two = Two::new().await;
    let sender = worker(&two.main.fixture);
    two.unattended().await;
    two.accept("kept");
    two.main.is("kept", "in_sync").await;
    let copy = two.copied("kept", |link| link["status"] == "in_sync").await;
    sender.abort();
    let _ = sender.await;

    // A backup keeps the role.
    let restored = restored_overview(&two.main);
    assert_eq!(restored["connection"]["package"], "mock-erp");
    assert_eq!(restored["parked"][0]["copies"], true);

    let main = two.main.fixture.overview().await["connection"].clone();
    let (code, _) = two.main.fixture.turn_on("other-erp", Value::Null).await;
    assert_eq!(code, StatusCode::CONFLICT);
    let (code, reply) = two
        .main
        .fixture
        .turn_on("other-erp", main["id"].clone())
        .await;
    assert_eq!(code, StatusCode::OK, "{reply}");
    let (current, now) = connection_of(&reply, "other-erp");
    assert_eq!(
        (current, &now["id"], &now["copies"]),
        (true, &json!(two.id), &json!(false))
    );
    let (_, former) = connection_of(&reply, "mock-erp");
    assert_eq!(
        (&former["status"], &former["copies"]),
        (&json!("disabled"), &json!(false))
    );
    let link = two.main.link("kept", |_| true).await;
    assert_eq!(link["record"], copy["record"]);

    // The former main ERP can get copies, but sends nothing by itself.
    assert_eq!(former["unattended"], true);
    let fixture = &two.main.fixture;
    let mut body = json!({"enabled": true, "revision": former["revision"], "copies": true});
    let mut adapters = reply["adapters"].as_array().unwrap().iter();
    let adapter = adapters.find(|entry| entry["id"] == "mock-erp").unwrap();
    body["package_revision"] = adapter["package_revision"].clone();
    let path = &format!("{PATH}/enabled");
    let (code, reply) = fixture.call("PUT", path, body).await;
    assert_eq!(code, StatusCode::OK, "{reply}");
    let (_, former) = connection_of(&reply, "mock-erp");
    assert_eq!(
        (&former["status"], &former["unattended"]),
        (&json!("enabled"), &json!(false))
    );

    // Without a main ERP there is nothing to copy.
    let body = json!({"revision": former["revision"]});
    let (code, _) = fixture.call("DELETE", PATH, body).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(two.copy(true).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn removing_the_main_erp_leaves_the_second_one_off() {
    let two = Two::new().await;
    let revision = two.main.fixture.revision().await;
    let (code, left) = two.main.fixture.call("DELETE", PATH, revision).await;
    assert_eq!(code, StatusCode::OK, "{left}");
    let left = &left["connection"];
    assert_eq!(
        (&left["id"], &left["status"], &left["copies"]),
        (&json!(two.id), &json!("disabled"), &json!(false))
    );
}

#[tokio::test]
async fn a_queue_from_an_earlier_version_belongs_to_the_main_erp() {
    let world = World::new().await;
    world.map_vendor().await;
    world.unattended(true).await;
    let connection = world.fixture.overview().await["connection"].clone();
    for id in ["queued", "reviewed"] {
        world.invoice(id, &[]);
        save_pdf(&world.fixture, id, format!("%PDF-1.7 {id}").as_bytes());
    }
    {
        let db = world.fixture.store.db.lock().unwrap();
        db.execute_batch(
            "DROP TABLE erp_queue; DROP TABLE erp_backfills; DROP TABLE erp_backfill_rows;
             CREATE TABLE erp_queue (org TEXT NOT NULL, document TEXT NOT NULL,
                 ready INTEGER NOT NULL DEFAULT 0, hold_stamp TEXT, hold TEXT, PRIMARY KEY (org, document));
             CREATE TABLE erp_backfills (org TEXT PRIMARY KEY NOT NULL, id TEXT NOT NULL,
                 connection TEXT NOT NULL, company TEXT NOT NULL, start TEXT, sent INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE erp_backfill_rows (org TEXT NOT NULL, document TEXT NOT NULL,
                 token TEXT, data TEXT, PRIMARY KEY (org, document));
             ALTER TABLE erp_parked_connections DROP COLUMN copies;",
        )
        .unwrap();
        let org = &world.fixture.org;
        db.execute(
            "INSERT INTO erp_queue(org, document) VALUES(?1, 'queued')",
            [org],
        )
        .unwrap();
        db.execute(
            "INSERT INTO erp_backfills(org, id, connection, company, sent) VALUES(?1, 'b1', ?2, 'Example GmbH', 4)",
            [org, connection["id"].as_str().unwrap()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO erp_backfill_rows(org, document) VALUES(?1, 'reviewed')",
            [org],
        )
        .unwrap();
    }
    let world = world.restart().await.restart().await;
    let view = world.sync(|_| true).await;
    assert_eq!(view["waiting"][0]["document"], "queued");
    assert_eq!(
        (&view["backfill"]["id"], &view["backfill"]["sent"]),
        (&json!("b1"), &json!(4))
    );
    let _worker = worker(&world.fixture);
    world.is("queued", "in_sync").await;
    let view = world.sync(|view| view["backfill"]["pending"] == 0).await;
    assert_eq!(view["backfill"]["rows"][0]["document"], "reviewed");
}

#[tokio::test]
async fn turning_the_second_erp_off_ends_the_copies() {
    let two = Two::new().await;
    let failure = plan(Operation::UpsertInvoice, 500, false);
    two.second.books().plans.push(failure);
    let sender = worker(&two.main.fixture);
    two.unattended().await;
    two.accept("open");
    two.main.is("open", "in_sync").await;
    let sent = || two.second.count(Operation::UpsertInvoice);
    wait_for(|| (sent() == 1).then_some(())).await;
    settle().await;
    sender.abort();
    let _ = sender.await;
    // The failed request may have created a draft, so a person must still be able to see it.
    let (code, reply) = two.copy(false).await;
    assert_eq!(code, StatusCode::OK, "{reply}");
    let paused = two.connection().await;
    assert_eq!(
        (&paused["status"], &paused["copies"], &paused["unattended"]),
        (&json!("disabled"), &json!(true), &json!(false))
    );
    assert_eq!(two.copy(true).await.0, StatusCode::OK);
    make_due(&two.main.fixture, "open");
    let _worker = worker(&two.main.fixture);
    // Unattended sync is off now, so BillCraft only looks for the draft, and a person decides.
    let path = format!("{TRANSFERS}/open");
    let mut transfer = Value::Null;
    for _ in 0..300 {
        transfer = two.get(&path).await;
        if transfer["can_confirm_absent"] == true {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    let body = json!({"transfer": transfer["id"], "action": "confirm_absent"});
    let path = format!("{path}?connection={}", two.id);
    let (code, reply) = two.main.fixture.call("POST", &path, body).await;
    assert_eq!(code, StatusCode::OK, "{reply}");
    settle().await;
    let (code, reply) = two.copy(false).await;
    assert_eq!(code, StatusCode::OK, "{reply}");
    assert_eq!(two.connection().await["copies"], false);
    let calls = two.second.books().seen.len();
    two.main.edit("open", |doc| doc.amount = Some(7.0));
    two.accept("later");
    two.main.is("later", "in_sync").await;
    settle().await;
    assert_eq!(two.second.books().seen.len(), calls);
}

#[tokio::test]
async fn a_test_of_the_copies_keeps_their_role() {
    let two = Two::new().await;
    let body = json!({"revision": two.connection().await["revision"]});
    let path = &format!("{PATH}/test");
    let (code, reply) = two.main.fixture.call("POST", path, body).await;
    assert_eq!(code, StatusCode::OK, "{reply}");
    let (current, tested) = connection_of(&reply, "other-erp");
    assert_eq!((current, &tested["copies"]), (false, &json!(true)));
    assert!(tested["last_test"]["outcome"].is_string());
}
