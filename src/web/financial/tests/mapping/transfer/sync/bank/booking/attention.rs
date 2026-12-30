//! The overview of open issues, made from what the mock ERP and BillCraft know.
use super::*;
use crate::invoice_details::Field;

const ISSUES: &str = "/api/attention";

impl Office {
    pub(super) async fn overview(&self) -> Value {
        let fixture = &self.world.fixture;
        let (code, reply) = fixture.call("GET", ISSUES, Value::Null).await;
        assert_eq!(code, StatusCode::OK, "{reply}");
        reply
    }

    /// The issue with an ID, which has the kind and the subject.
    pub(super) async fn issue(&self, id: &str) -> Option<Value> {
        let overview = self.overview().await;
        let mut issues = overview["issues"].as_array().unwrap().iter();
        issues.find(|issue| issue["id"] == id).cloned()
    }

    pub(super) async fn decide(
        &self,
        issue: &Value,
        action: &str,
        reason: &str,
    ) -> (StatusCode, Value) {
        let body = json!({"issue": issue["id"], "facts": issue["facts"], "action": action,
            "reason": reason});
        let path = format!("{ISSUES}/decisions");
        self.world.fixture.call("POST", &path, body).await
    }

    pub(super) fn due(&self, id: &str, date: NaiveDate) {
        self.world.edit(id, |doc| {
            let due = Some(date.to_string());
            doc.invoice_details.fields.insert(Field::DueDate, due);
        });
    }

    /// Reads every invoice in the ERP again.
    pub(super) async fn check(&self) {
        let fixture = &self.world.fixture;
        let body = json!({"revision": fixture.revision().await["revision"]});
        let (code, reply) = fixture.call("POST", "/api/erp-sync/check", body).await;
        assert_eq!(code, StatusCode::OK, "{reply}");
    }

    pub(super) async fn unpaid(&self, id: &str) -> String {
        let record = self.world.posted(id, "100.00", "0.00").await;
        self.world.edit(id, |doc| {
            doc.date = day(2, 20).to_string();
            doc.tags.manual = vec![self.house.clone()];
        });
        record
    }
}

#[tokio::test]
async fn payments_are_sorted_by_what_is_known() {
    let office = Office::new().await;
    let world = &office.world;
    for id in ["late", "today", "undated"] {
        office.unpaid(id).await;
    }
    let part = office.unpaid("part").await;
    let done = office.invoice("done").await;
    world.settle_in_erp("part", "40.00", "0.00");
    office.pay("p1", day(1, 3), &part, "-60.00");
    office.pay("p2", day(1, 4), &done, "-100.00");
    office.due("late", ago(3));
    office.due("today", ago(0));
    office.due("part", ago(0));
    world.invoice("local", &[]);
    world.refresh().await;
    office.check().await;
    for (id, status) in [
        ("late", "unpaid"),
        ("today", "unpaid"),
        ("undated", "unpaid"),
        ("part", "partial"),
        ("done", "paid"),
    ] {
        world.paid(id, status).await;
    }
    let overview = office.overview().await;
    assert_eq!(
        overview["payments"],
        json!({"settled": 1, "open": 4, "unknown": 0, "not_in_erp": 1})
    );
    let late = office.issue("overdue:late").await.unwrap();
    assert_eq!(late["amount"]["amount"], "100.00", "{late}");
    assert_eq!(late["tags"][0]["name"], "House 1");
    for id in ["not_due:today", "no_due_date:undated"] {
        assert!(office.issue(id).await.is_some(), "{id}: {overview}");
    }
    let partly = office.issue("partly_paid:part").await.unwrap();
    assert_eq!(partly["amount"]["amount"], "40.00");
    assert_eq!(partly["months"], json!([name(day(1, 1))]));
    let totals = overview["totals"].as_array().unwrap();
    assert!(totals.iter().any(|row| row["kind"] == "overdue"
        && row["count"] == 1
        && row["amount"]["amount"] == "100.00"));

    // The bookings are only known up to a day before the due date, so it can be paid by now.
    let complete = world.books().complete;
    world.books().complete = Some(DateRange {
        from: day(4, 1),
        through: ago(5),
    });
    world.refresh().await;
    assert!(office.issue("overdue:late").await.is_none());
    let unknown = office.issue("payment_unknown:late").await.unwrap();
    assert_eq!(
        (&unknown["doubt"], &unknown["amount"]),
        (&json!("coverage"), &Value::Null)
    );
    assert_eq!(office.overview().await["payments"]["unknown"], 1);
    // Bookings of the last week can be missing for the others as well, with or without a due date.
    world.books().complete = Some(DateRange {
        from: day(4, 1),
        through: ago(8),
    });
    world.refresh().await;
    for id in ["today", "undated"] {
        let unknown = office.issue(&format!("payment_unknown:{id}")).await;
        let unknown = unknown.unwrap();
        assert_eq!(
            (&unknown["doubt"], &unknown["amount"]),
            (&json!("coverage"), &Value::Null)
        );
    }
    let overview = office.overview().await;
    assert_eq!(overview["payments"]["unknown"], 3, "{overview}");
    assert_eq!(overview["totals"], json!([]));
    // It is overdue since the day after the due date, so the bookings of that day count as well.
    for (through, kind) in [(3, "payment_unknown:late"), (2, "overdue:late")] {
        world.books().complete = Some(DateRange {
            from: day(4, 1),
            through: ago(through),
        });
        world.refresh().await;
        assert!(office.issue(kind).await.is_some(), "{kind}");
    }
    world.books().complete = complete;
    world.refresh().await;

    // The ERP already counts a payment that the bank did not book yet, so nothing may be open.
    world.settle_in_erp("part", "0.00", "0.00");
    office.check().await;
    let pending = |issue: &Value| {
        issue["detail"]
            .as_str()
            .unwrap()
            .contains("another payment")
    };
    let mut partly = Value::Null;
    for _ in 0..500 {
        partly = office.issue("partly_paid:part").await.unwrap();
        if pending(&partly) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    }
    assert!(pending(&partly), "{partly}");
    assert_eq!(partly["amount"], Value::Null);
    let overview = office.overview().await;
    let mut totals = overview["totals"].as_array().unwrap().iter();
    assert!(totals.all(|row| row["kind"] != "partly_paid"), "{overview}");

    // An organization can wait some days after the due date.
    let path = format!("/api/orgs/{}", world.fixture.org);
    for (days, code) in [(366, StatusCode::BAD_REQUEST), (3, StatusCode::OK)] {
        let body = json!({"overdue_after_days": days});
        assert_eq!(world.fixture.call("PATCH", &path, body).await.0, code);
    }
    assert!(office.issue("overdue:late").await.is_none());
    assert!(office.issue("not_due:late").await.is_some());

    // Old bank data never says that something is unpaid.
    office.sql("UPDATE erp_bank_windows SET refreshed=refreshed-2592000, due=9e15");
    let overview = office.overview().await;
    assert_eq!(overview["bank_data_old"], true, "{overview}");
    assert_eq!(overview["payments"]["unknown"], 5);
    assert_eq!(overview["totals"], json!([]));
    let issues = overview["issues"].as_array().unwrap();
    assert!(issues.iter().any(|issue| issue["kind"] == "bank_data"));
    assert!(issues.iter().all(|issue| issue["amount"].is_null()));

    // Another organization sees nothing of this.
    let other = world
        .fixture
        .call_as("other-org", "GET", ISSUES, Value::Null);
    assert_eq!(other.await.1["issues"], json!([]));
}

#[tokio::test]
async fn decisions_apply_to_the_facts_that_a_person_saw() {
    let office = Office::new().await;
    let world = &office.world;
    let late = office.unpaid("late").await;
    office.due("late", ago(3));
    world.refresh().await;
    office.check().await;
    world.paid("late", "unpaid").await;
    let issue = office.issue("overdue:late").await.unwrap();
    assert_eq!(issue["state"], "open");
    let (code, _) = office.decide(&issue, "ignored", " ").await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    let body = json!({"issue": issue["id"], "facts": issue["facts"], "action": "acknowledged"});
    let path = format!("{ISSUES}/decisions");
    let other = world.fixture.call_as("other-org", "POST", &path, body);
    assert_eq!(other.await.0, StatusCode::CONFLICT);
    let (code, reply) = office.decide(&issue, "ignored", "Disputed").await;
    assert_eq!(code, StatusCode::OK, "{reply}");
    assert_eq!(reply["totals"], json!([]));
    let ignored = office.issue("overdue:late").await.unwrap();
    assert_eq!(ignored["state"], "ignored");
    assert_eq!(ignored["decisions"][0]["reason"], "Disputed");

    // Old bank data hides the issue without solving it.
    office.sql("UPDATE erp_bank_windows SET refreshed=refreshed-2592000, due=9e15");
    assert!(office.issue("overdue:late").await.is_none());
    world.refresh().await;
    world.paid("late", "unpaid").await;
    assert_eq!(
        office.issue("overdue:late").await.unwrap()["state"],
        "ignored"
    );

    // A backup keeps the decision. An organization without invoices is not part of it.
    office.sql(
        "INSERT INTO issue_decisions(org, issue, facts, action, reason, at)
         VALUES('other-org', 'collection:x', 'f', 'ignored', 'Other', '')",
    );
    let contents = crate::archive::Contents {
        documents: true,
        settings: false,
        credentials: false,
    };
    let base = world.fixture.directory.path();
    let backup = crate::archive::backup_file(&world.fixture.store, base, contents).unwrap();
    let target = base.join("restored");
    crate::archive::restore(backup.path(), &target).unwrap();
    let copy = Store::open(&target).unwrap();
    let kept: String = copy
        .db
        .lock()
        .unwrap()
        .query_row("SELECT reason FROM issue_decisions", [], |row| row.get(0))
        .unwrap();
    assert_eq!(kept, "Disputed");

    // A payment changes the facts, so the old decision no longer applies.
    world.settle_in_erp("late", "40.00", "0.00");
    office.pay("p1", day(1, 3), &late, "-60.00");
    world.refresh().await;
    world.paid("late", "partial").await;
    let changed = office.issue("overdue:late").await.unwrap();
    assert_eq!(changed["state"], "open");
    assert_eq!(changed["decisions"][0]["applies"], false);
    let (code, _) = office.decide(&issue, "acknowledged", "").await;
    assert_eq!(code, StatusCode::CONFLICT);
    let (code, _) = office.decide(&changed, "acknowledged", "").await;
    assert_eq!(code, StatusCode::OK);

    // The old facts come back, but the old decision stays over.
    office.due("late", ago(4));
    assert_eq!(office.issue("overdue:late").await.unwrap()["state"], "open");
    office.due("late", ago(3));
    let changed = office.issue("overdue:late").await.unwrap();
    assert_eq!(changed["state"], "open");
    let (code, _) = office.decide(&changed, "acknowledged", "").await;
    assert_eq!(code, StatusCode::OK);

    // A decision ends when the issue is solved, even if the same issue comes back.
    office.due("late", ago(0));
    assert!(office.issue("overdue:late").await.is_none());
    office.due("late", ago(3));
    let back = office.issue("overdue:late").await.unwrap();
    assert_eq!(
        (&back["state"], &back["facts"]),
        (&json!("open"), &changed["facts"])
    );
    assert_eq!(back["decisions"].as_array().unwrap().len(), 3);
    // The same without anybody who looks at the overview in between.
    let (code, _) = office.decide(&back, "acknowledged", "").await;
    assert_eq!(code, StatusCode::OK);
    office.due("late", ago(0));
    crate::attention::refresh(&world.fixture.store, Utc::now()).unwrap();
    office.due("late", ago(3));
    assert_eq!(office.issue("overdue:late").await.unwrap()["state"], "open");
    world.fixture.store.update(|state| {
        let doc = state.documents.iter_mut().find(|doc| doc.id == "late");
        doc.unwrap().deleted_at = Some(Utc::now());
    });
    assert!(office.issue("overdue:late").await.is_none());
}

#[tokio::test]
async fn missing_data_and_failures_are_listed() {
    let office = Office::new().await;
    let world = &office.world;
    let first = office.invoice("first").await;
    office.pay("p1", day(1, 3), &first, "-100.00");
    world.refresh().await;
    world.paid("first", "paid").await;
    // Its values in the ERP differ, so it needs a decision there.
    let overview = office.overview().await;
    let issues = overview["issues"].as_array().unwrap();
    let ids: Vec<_> = issues.iter().map(|issue| &issue["id"]).collect();
    assert_eq!(ids, ["erp_sync:first"], "{overview}");

    let dest = office.adviser().await;
    office.schedule(&dest, day(1, 1), 0).await;
    world.edit("first", |doc| doc.tags.manual.clear());
    office.tick(0).await;
    let group = office.group.clone();
    world.fixture.store.update(|state| {
        let mut groups = state.tag_groups.iter_mut();
        let group = groups.find(|entry| entry.id == group).unwrap();
        group.requirement = crate::model::Requirement::Error;
        let doc = state.documents.iter_mut().find(|doc| doc.id == "first");
        let failed = json!({"status": "failed", "timestamp": "2026-12-01T00:00:00Z"});
        let failed = serde_json::from_value(failed).unwrap();
        doc.unwrap().exports.insert(dest.clone(), failed);
        let integration = json!({"id": "portal", "org_id": world.fixture.org, "name": "Portal",
            "kind": "plugin", "last_run": {"status": "needs_sign_in", "new_documents": 0,
                "found_documents": 0, "message": ""},
            "created_at": "2026-12-01T00:00:00Z"});
        let integration = serde_json::from_value(integration).unwrap();
        state.integrations.push(integration);
    });
    let store = &world.fixture.store;
    let pdf = store.read(|state| {
        let doc = state.documents.iter().find(|doc| doc.id == "first");
        store.pdf_path(&doc.unwrap().pdf_file)
    });
    std::fs::remove_file(pdf).unwrap();
    let month = name(day(1, 1));
    for id in [
        "missing_tag:first".to_owned(),
        "missing_pdf:first".into(),
        format!("export_failed:first:{dest}"),
        format!("monthly_export:{dest}:{month}"),
        "collection:portal".into(),
    ] {
        let overview = office.overview().await;
        assert!(office.issue(&id).await.is_some(), "{id}: {overview}");
    }
}

#[tokio::test]
async fn another_reason_reopens_a_failed_collection() {
    let office = Office::new().await;
    let world = &office.world;
    let store = &world.fixture.store;
    let fail = |message: &str| {
        store.update(|state| {
            let integration = json!({"id": "portal", "org_id": world.fixture.org, "name": "Portal",
                "kind": "plugin", "last_run": {"status": "failed", "new_documents": 0,
                    "found_documents": 0, "message": message},
                "created_at": "2026-12-01T00:00:00Z"});
            state.integrations = vec![serde_json::from_value(integration).unwrap()];
        });
    };
    fail("Timed out after 30s");
    let issue = office.issue("collection:portal").await.unwrap();
    assert!(issue["detail"].as_str().unwrap().contains("Timed out"));
    let (code, _) = office.decide(&issue, "acknowledged", "").await;
    assert_eq!(code, StatusCode::OK);
    fail("Timed out after 31s");
    let issue = office.issue("collection:portal").await.unwrap();
    assert_eq!(issue["state"], "acknowledged");

    // An expired password is not an outage of the provider.
    fail("The provider answered HTTP 401 (request 501)");
    let issue = office.issue("collection:portal").await.unwrap();
    let (code, _) = office.decide(&issue, "acknowledged", "").await;
    assert_eq!(code, StatusCode::OK);
    fail("The provider answered HTTP 401 (request 502)");
    let issue = office.issue("collection:portal").await.unwrap();
    assert_eq!(issue["state"], "acknowledged");
    fail("The provider answered HTTP 503 (request 502)");
    let issue = office.issue("collection:portal").await.unwrap();
    assert_eq!(issue["state"], "open");
    let (code, _) = office.decide(&issue, "acknowledged", "").await;
    assert_eq!(code, StatusCode::OK);

    // A full backup keeps the decisions, even if no invoice was ever collected, and also those
    // about what was deleted.
    office.sql(&format!(
        "INSERT INTO issue_decisions(org, issue, facts, action, reason, at, ended)
         VALUES('{}', 'overdue:deleted', 'f', 'ignored', 'Old', '', '2026-12-01T00:00:00Z')",
        world.fixture.org
    ));
    assert!(store.read(|state| state.documents.is_empty()));
    let contents = crate::archive::Contents {
        documents: true,
        settings: true,
        credentials: false,
    };
    let base = world.fixture.directory.path();
    let backup = crate::archive::backup_file(store, base, contents).unwrap();
    let target = base.join("restored");
    crate::archive::restore(backup.path(), &target).unwrap();
    let copy = Store::open(&target).unwrap();
    let kept = copy.db.lock().unwrap().query_row(
        "SELECT issue FROM issue_decisions WHERE ended IS NULL",
        [],
        |row| row.get::<_, String>(0),
    );
    assert_eq!(kept.unwrap(), "collection:portal");
    let ended = copy.db.lock().unwrap().query_row(
        "SELECT COUNT(*) FROM issue_decisions WHERE issue='overdue:deleted'",
        [],
        |row| row.get::<_, u32>(0),
    );
    assert_eq!(ended.unwrap(), 1);

    fail("The layout of the page changed");
    let issue = office.issue("collection:portal").await.unwrap();
    assert_eq!(issue["state"], "open");
}

#[tokio::test]
async fn a_late_change_of_an_old_month_is_listed() {
    let office = Office::new().await;
    let world = &office.world;
    let first = office.invoice("first").await;
    office.pay("p1", day(1, 3), &first, "-100.00");
    world.refresh().await;
    world.paid("first", "paid").await;
    let dest = office.adviser().await;
    office.saved(&dest, day(1, 1)).await;
    let org = &world.fixture.org;
    for index in 0..30 {
        let month = format!("{}-{:02}", 2090 + index / 12, index % 12 + 1);
        let job = json!({"status": "complete", "attempts": 0, "updated_at": Utc::now(),
            "next_attempt": null, "problems": [], "run": null});
        office.sql(&format!(
            "INSERT INTO booking_jobs VALUES('{org}', '{dest}', '{month}', '{job}')"
        ));
    }
    let id = format!("monthly_export:{dest}:{}", name(day(1, 1)));
    assert!(office.issue(&id).await.is_none());
    let garden = world.tag("Garden", Some(&office.group));
    world.edit("first", |doc| doc.tags.manual = vec![garden]);
    assert!(office.issue(&id).await.is_some());
}

#[tokio::test]
async fn plugins_that_are_not_installed_are_listed_once() {
    let office = Office::new().await;
    let world = &office.world;
    let (store, org) = (&world.fixture.store, &world.fixture.org);
    let missing = || async {
        let (code, state) = world.fixture.call("GET", "/api/state", Value::Null).await;
        assert_eq!(code, StatusCode::OK);
        state["missingPlugins"].clone()
    };
    assert_eq!(missing().await, json!([]));
    store.update(|state| {
        state.plugins.clear();
        for (id, name) in [("one", "Portal"), ("two", "Portal 2")] {
            let integration = json!({"id": id, "org_id": org, "name": name, "kind": "plugin",
                "plugin_id": "portal", "last_run": {"status": "failed", "new_documents": 0,
                    "found_documents": 0, "message": "Plugin not found"},
                "created_at": "2026-12-01T00:00:00Z"});
            let integration = serde_json::from_value(integration).unwrap();
            state.integrations.push(integration);
        }
        for (id, enabled) in [("used", true), ("off", false)] {
            let dest = json!({"id": id, "org_id": org, "type": format!("{id}-exporter"),
                "name": "Archive", "enabled": enabled, "created_at": "2026-12-01T00:00:00Z"});
            state
                .destinations
                .push(serde_json::from_value(dest).unwrap());
        }
    });
    office.sql(&format!(
        "INSERT INTO supplier_activations VALUES('{org}', 'register', 'f', 'r', NULL, 4),
            ('{org}', 'deleted', '', 'r', NULL, 4), ('other-org', 'elsewhere', 'f', 'r', NULL, 4)"
    ));
    let listed = missing().await;
    let ids = listed.as_array().unwrap().iter();
    let ids: Vec<_> = ids.map(|p| (&p["kind"], &p["id"], &p["needed"])).collect();
    let expected = [
        ("collector", "portal", true),
        ("provider", "register", true),
        ("erp", "mock-erp", true),
        ("exporter", "off-exporter", false),
        ("exporter", "used-exporter", true),
    ];
    let expected = expected.map(|(kind, id, needed)| (json!(kind), json!(id), json!(needed)));
    let expected: Vec<_> = expected.iter().map(|(a, b, c)| (a, b, c)).collect();
    assert_eq!(ids, expected);

    let overview = office.overview().await;
    let issues = overview["issues"].as_array().unwrap();
    // Nothing was read from the bank yet, which is another issue. That the connection is off is not.
    let ids: Vec<_> = issues.iter().map(|issue| &issue["id"]).collect();
    let expected = [
        "bank_data:bank-a",
        "plugin_missing:collector/portal",
        "plugin_missing:provider/register",
        "plugin_missing:erp/mock-erp",
        "plugin_missing:exporter/used-exporter",
    ];
    assert_eq!(ids, expected, "{overview}");
    assert_eq!(
        issues[1]["detail"],
        "The collector portal is not installed. Used by Portal, Portal 2"
    );
    assert_eq!(issues[1]["plugin"], json!(["collector", "portal"]));

    // A decision holds until the integrations that need the plugin change.
    let (code, _) = office.decide(&issues[1], "acknowledged", "").await;
    assert_eq!(code, StatusCode::OK);
    let id = "plugin_missing:collector/portal";
    assert_eq!(office.issue(id).await.unwrap()["state"], "acknowledged");
    store.update(|state| {
        state.integrations.pop();
    });
    assert_eq!(office.issue(id).await.unwrap()["state"], "open");
}
