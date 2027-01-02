//! Notifications about open issues, received by a local webhook.
use super::*;
use crate::notifications::{recover, tick};
use std::sync::atomic::{AtomicU16, Ordering};

const PATH: &str = "/api/notifications";

/// Answers every message with the current status, and never answers status 0.
pub(super) struct Hook {
    url: String,
    status: Arc<AtomicU16>,
    messages: Arc<Mutex<Vec<(String, Value)>>>,
}

impl Hook {
    pub(super) async fn new() -> Self {
        let status = Arc::new(AtomicU16::new(200));
        let messages = Arc::new(Mutex::new(Vec::new()));
        let (code, seen) = (status.clone(), messages.clone());
        let answer = move |headers: axum::http::HeaderMap, Json(body): Json<Value>| async move {
            let id = headers["idempotency-key"].to_str().unwrap().to_owned();
            seen.lock().unwrap().push((id, body));
            StatusCode::from_u16(code.load(Ordering::SeqCst)).unwrap()
        };
        let router = axum::Router::new().route("/marker-secret", axum::routing::post(answer));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/marker-secret", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self {
            url,
            status,
            messages,
        }
    }

    fn answer(&self, status: u16) {
        self.status.store(status, Ordering::SeqCst);
    }

    /// The messages since the last call.
    pub(super) fn take(&self) -> Vec<(String, Value)> {
        std::mem::take(&mut self.messages.lock().unwrap())
    }
}

impl Office {
    pub(super) async fn notify(&self, hook: &Hook, extra: Value) {
        let mut body = json!({"channel": "webhook", "url": hook.url, "hour": 0});
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let (code, reply) = self.world.fixture.call("PUT", PATH, body).await;
        assert_eq!(code, StatusCode::OK, "{reply}");
        assert_eq!(reply["settings"]["url"], crate::web::MASK);
    }

    /// What happens at the same time some days and hours later.
    pub(super) async fn later(&self, days: i64, hours: i64) {
        let noon = Utc::now().date_naive().and_hms_opt(12, 0, 0).unwrap();
        let time = noon.and_utc() + chrono::Duration::days(days) + chrono::Duration::hours(hours);
        tick(&self.world.fixture.store, time).await;
    }

    async fn sent(&self) -> Vec<String> {
        let (_, view) = self.world.fixture.call("GET", PATH, Value::Null).await;
        let rows = view["history"].as_array().unwrap().iter();
        rows.map(|row| row["status"].as_str().unwrap().into())
            .collect()
    }

    /// Integrations that need a person.
    fn broken(&self, names: &[&str]) {
        let org = &self.world.fixture.org;
        self.world.fixture.store.update(|state| {
            state.integrations = names
                .iter()
                .map(|name| {
                    let entry = json!({"id": name, "org_id": org, "name": name, "kind": "plugin",
                        "last_run": {"status": "needs_sign_in", "new_documents": 0,
                            "found_documents": 0, "message": ""},
                        "created_at": "2026-12-01T00:00:00Z"});
                    serde_json::from_value(entry).unwrap()
                })
                .collect();
        });
    }
}

#[tokio::test]
async fn an_issue_is_told_once_until_it_changes() {
    let office = Office::new().await;
    let hook = Hook::new().await;
    office.broken(&["Portal"]);
    // Nothing is sent before a person turns it on.
    office.later(0, 0).await;
    office.notify(&hook, json!({})).await;
    office.later(0, 0).await;
    assert!(hook.take().is_empty() && office.sent().await.is_empty());

    office.notify(&hook, json!({"collection": true})).await;
    office.later(0, 0).await;
    let messages = hook.take();
    let [(id, body)] = &messages[..] else {
        panic!("{messages:?}")
    };
    assert_eq!(&body["id"], id);
    assert_eq!(body["counts"], json!([{"kind": "collection", "count": 1}]));
    assert!(!body.to_string().contains("Portal"), "{body}");
    assert_eq!(body.get("organization"), None);
    for days in 0..3 {
        office.later(days, 0).await;
    }
    assert!(hook.take().is_empty());

    // Another issue comes on another day. The old one is not repeated.
    office.broken(&["Portal", "Mail"]);
    office
        .notify(&hook, json!({"collection": true, "details": true}))
        .await;
    office.later(3, 0).await;
    let body = hook.take()[0].1.clone();
    assert_eq!(body["counts"][0]["count"], 1);
    assert_eq!(body["issues"][0]["detail"], "Mail: The sign-in expired");
    assert!(body["organization"].is_string());

    // It was solved and comes back.
    office.broken(&["Portal"]);
    office.later(4, 0).await;
    office.broken(&["Portal", "Mail"]);
    office.later(5, 0).await;
    assert_eq!(hook.take().len(), 1);

    // The same happens on a day whose message was sent already.
    office.broken(&["Portal"]);
    office.later(5, 1).await;
    office.broken(&["Portal", "Mail"]);
    office.later(5, 2).await;
    assert!(hook.take().is_empty());
    office.later(6, 0).await;
    assert_eq!(hook.take().len(), 1);

    // Somebody knows about it already.
    office.broken(&["Portal", "Mail", "Shop"]);
    let overview = office.overview().await;
    let mut issues = overview["issues"].as_array().unwrap().iter();
    let shop = issues.find(|issue| issue["id"] == "collection:Shop");
    let (code, _) = office.decide(shop.unwrap(), "acknowledged", "").await;
    assert_eq!(code, StatusCode::OK);
    office.later(7, 0).await;
    assert!(hook.take().is_empty());

    // A message that never arrived told nothing, even if its issue was set aside meanwhile.
    office.broken(&["Bank"]);
    hook.answer(429);
    office.later(8, 0).await;
    let overview = office.overview().await;
    let mut issues = overview["issues"].as_array().unwrap().iter();
    let issue = issues
        .find(|issue| issue["id"] == "collection:Bank")
        .unwrap()
        .clone();
    office.decide(&issue, "ignored", "Later").await;
    office.later(9, 0).await;
    office.decide(&issue, "open", "").await;
    hook.take();
    hook.answer(200);
    office.later(10, 0).await;
    assert_eq!(hook.take().len(), 1);
}

#[tokio::test]
async fn failures_are_repeated_but_uncertain_messages_are_not() {
    let office = Office::new().await;
    let hook = Hook::new().await;
    let store = &office.world.fixture.store;
    office.broken(&["Portal", "Mail"]);
    office.notify(&hook, json!({"collection": true})).await;
    hook.answer(429);
    office.later(0, 0).await;
    let first = hook.take()[0].0.clone();
    assert_eq!(office.sent().await, ["waiting"]);
    office.later(0, 0).await;
    assert!(hook.take().is_empty(), "the next attempt waits");
    // The same content keeps its ID.
    office.later(0, 1).await;
    assert_eq!(hook.take()[0].0, first);
    // One issue is solved before the message arrives, so the content and the ID change. A new issue
    // waits for the next message, because the receiver may know this one already.
    office.broken(&["Mail", "Shop"]);
    hook.answer(504);
    office.later(1, 0).await;
    let messages = hook.take();
    assert_ne!(messages[0].0, first);
    let first = messages[0].0.clone();
    assert_eq!(messages[0].1["counts"][0]["count"], 1);
    assert_eq!(office.sent().await, ["uncertain", "obsolete"]);
    office.sql("DELETE FROM notifications WHERE status='obsolete'");
    // Many later messages do not hide the one that a person has to send again.
    office.sql(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<12)
         INSERT INTO notifications(id, org, day, status, updated_at)
         SELECT 'later-'||i, org, '2026-01-01', 'sent', '' FROM n, notifications",
    );
    let sent = office.sent().await;
    assert_eq!((sent.len(), sent[10].as_str()), (11, "uncertain"));
    office.sql("DELETE FROM notifications WHERE id LIKE 'later-%'");
    hook.answer(200);
    office.later(1, 1).await;
    assert!(hook.take().is_empty());

    // Only a person sends it again, with the same ID. Another message that waits stays as it is.
    office.sql(
        "INSERT INTO notifications(rowid, id, org, day, status, next_attempt, updated_at)
         SELECT 0, 'older', org, '2026-01-01', 'waiting', 9e15, '' FROM notifications",
    );
    let again = format!("{PATH}/again");
    let body = json!({"id": first});
    let fixture = &office.world.fixture;
    let other = fixture.call_as("other-org", "POST", &again, body.clone());
    assert_eq!(other.await.0, StatusCode::BAD_REQUEST);
    let (code, reply) = fixture.call("POST", &again, body.clone()).await;
    assert_eq!(code, StatusCode::OK, "{reply}");
    assert_eq!(hook.take()[0].0, first);
    assert_eq!(office.sent().await, ["sent", "waiting"]);
    office.sql("DELETE FROM notifications WHERE id='older'");
    let (code, _) = fixture.call("POST", &again, body).await;
    assert_eq!(code, StatusCode::BAD_REQUEST);

    // The new issue follows, but not on the day of the last attempt.
    office.later(0, 1).await;
    assert!(hook.take().is_empty());
    office.later(3, 0).await;
    assert_eq!(hook.take()[0].1["counts"][0]["count"], 1);
    office.sql("DELETE FROM notifications WHERE id=(SELECT id FROM notifications ORDER BY rowid DESC LIMIT 1)");

    // BillCraft stops during a delivery.
    office.sql("UPDATE notifications SET status='sending'");
    recover(&store.db.lock().unwrap()).unwrap();
    office.later(4, 0).await;
    assert_eq!(office.sent().await, ["uncertain"]);

    // Everything is solved before the next attempt.
    office.broken(&["Mail", "Bank"]);
    hook.answer(429);
    office.later(5, 0).await;
    hook.take();
    office.broken(&[]);
    office.later(7, 0).await;
    assert!(hook.take().is_empty());
    assert_eq!(office.sent().await, ["obsolete", "uncertain"]);
}

#[tokio::test]
async fn payment_reminders_need_recent_bank_data() {
    let office = Office::new().await;
    let world = &office.world;
    let hook = Hook::new().await;
    for id in ["late", "soon", "far"] {
        office.unpaid(id).await;
    }
    let today = ago(0);
    office.due("late", ago(3));
    office.due("soon", today + chrono::Duration::days(3));
    office.due("far", today + chrono::Duration::days(4));
    // The ERP does not say how much of this one is open, so the rest can be a discount.
    let part = office.unpaid("part").await;
    office.pay("p1", day(1, 3), &part, "-60.00");
    world.in_erp("part", |row| row.settlement = None);
    office.due("part", today + chrono::Duration::days(2));
    world.refresh().await;
    office.check().await;
    for id in ["late", "soon", "far"] {
        world.paid(id, "unpaid").await;
    }
    world.paid("part", "partial").await;
    let on = json!({"overdue": true, "before_due": 3});
    office.sql("UPDATE erp_bank_windows SET refreshed=refreshed-2592000, due=9e15");
    office.notify(&hook, on.clone()).await;
    office.later(0, 0).await;
    let body = hook.take()[0].1.clone();
    assert_eq!(body["counts"], json!([{"kind": "bank_data", "count": 1}]));
    assert_eq!(body["payments_on_hold"], true);

    world.refresh().await;
    world.paid("late", "unpaid").await;
    office.sql("DELETE FROM notifications; DELETE FROM notification_checks");
    office.later(0, 0).await;
    let body = hook.take()[0].1.clone();
    assert_eq!(
        body["counts"],
        json!([{"kind": "overdue", "count": 1}, {"kind": "not_due", "count": 1}])
    );
    assert_eq!(body["payments_on_hold"], false);
    assert!(!body.to_string().contains("Acme"));
}

#[tokio::test]
async fn settings_stay_private_and_a_restored_copy_is_silent() {
    let office = Office::new().await;
    let hook = Hook::new().await;
    let fixture = &office.world.fixture;
    for body in [
        json!({"channel": "email", "recipient": "nobody", "overdue": true}),
        json!({"channel": "webhook", "url": "ftp://example.com", "overdue": true}),
        json!({"channel": "webhook", "url": hook.url, "hour": 24}),
        json!({"channel": "service", "service": "file:///marker-secret", "overdue": true}),
        json!({"channel": "service", "service": "", "overdue": true}),
        json!({"channel": "webhook", "url": hook.url, "before_due": 61}),
    ] {
        let (code, _) = fixture.call("PUT", PATH, body).await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
    }
    office.broken(&["Portal"]);
    office.notify(&hook, json!({"collection": true})).await;
    // `call` also checks that no reply contains the address.
    fixture.call("GET", "/api/orgs", Value::Null).await;
    fixture.call("GET", "/api/state", Value::Null).await;
    let (_, other) = fixture.call_as("other-org", "GET", PATH, Value::Null).await;
    assert_eq!(other["settings"]["url"], "");
    // The masked address keeps the saved one.
    let masked = json!({"channel": "webhook", "url": crate::web::MASK, "collection": true});
    assert_eq!(fixture.call("PUT", PATH, masked).await.0, StatusCode::OK);
    let test = format!("{PATH}/test");
    assert_eq!(
        fixture.call("POST", &test, Value::Null).await.0,
        StatusCode::OK
    );
    assert_eq!(hook.take()[0].1["type"], "test");
    hook.answer(401);
    let (code, reply) = fixture.call("POST", &test, Value::Null).await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    assert_eq!(reply["error"], "The webhook answered with status 401");
    hook.take();
    hook.answer(200);

    let base = fixture.directory.path();
    for credentials in [true, false] {
        let contents = crate::archive::Contents {
            documents: false,
            settings: true,
            credentials,
        };
        let backup = crate::archive::backup_file(&fixture.store, base, contents).unwrap();
        let target = base.join(format!("restored-{credentials}"));
        crate::archive::restore(backup.path(), &target).unwrap();
        let copy = Arc::new(Store::open(&target).unwrap());
        copy.read(|state| {
            let settings = &state.notifications[&fixture.org];
            assert_eq!(
                (settings.paused, settings.url.is_empty()),
                (true, !credentials)
            );
        });
        tick(&copy, Utc::now()).await;
        assert!(hook.take().is_empty());
    }
}

#[tokio::test]
async fn a_webhook_that_fails_after_its_work_gets_no_second_message() {
    let office = Office::new().await;
    let hook = Hook::new().await;
    office.broken(&["Portal"]);
    office.notify(&hook, json!({"collection": true})).await;
    for status in [500, 502, 504, 524] {
        hook.answer(status);
        office.later(0, 0).await;
        assert_eq!(hook.take().len(), 1, "{status}");
        assert_eq!(office.sent().await, ["uncertain"], "{status}");
        office.later(1, 0).await;
        assert!(hook.take().is_empty(), "{status}");
        office.sql(
            "DELETE FROM notifications; DELETE FROM notified_issues;
             DELETE FROM notification_checks",
        );
    }
}

#[tokio::test]
async fn an_incomplete_package_stays_an_open_issue() {
    let office = Office::new().await;
    let world = &office.world;
    let good = office.invoice("good").await;
    office.pay("p1", day(1, 3), &good, "-100.00");
    office.pay("p2", day(1, 5), "foreign", "-5.00");
    world.refresh().await;
    world.paid("good", "paid").await;
    let dest = office.adviser().await;
    // A person exports it without a schedule, although something is missing.
    let run = office.saved(&dest, day(1, 1)).await;
    assert_eq!(run["incomplete"].as_array().unwrap().len(), 1, "{run}");
    let id = format!("monthly_export:{dest}:{}", name(day(1, 1)));
    let issue = office.issue(&id).await.unwrap();
    let detail = issue["detail"].as_str().unwrap();
    assert!(detail.contains("1 paid invoice of the ERP"), "{detail}");
    let (code, _) = office.decide(&issue, "acknowledged", "").await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(office.issue(&id).await.unwrap()["state"], "acknowledged");
}

#[tokio::test]
async fn old_bank_data_counts_only_if_it_was_old_during_the_export() {
    let office = Office::new().await;
    let world = &office.world;
    let good = office.invoice("good").await;
    office.pay("p1", day(1, 3), &good, "-100.00");
    world.refresh().await;
    world.paid("good", "paid").await;
    let dest = office.adviser().await;
    let id = format!("monthly_export:{dest}:{}", name(day(1, 1)));
    let old = "UPDATE erp_bank_windows SET refreshed=refreshed-2592000, due=9e15";

    // Months without a payment are checked as well, also long ago ones.
    office.schedule(&dest, day(3, 1), 0).await;
    office.tick(0).await;
    let empty = format!("monthly_export:{dest}:{}", name(day(3, 1)));
    assert_eq!(
        office.month(&dest, day(3, 1)).await["job"]["status"],
        "empty"
    );
    office.edit(&dest, |schedule| schedule.paused = true);

    // The package was complete, so newer bank data is not needed for it.
    office.sql(old);
    for id in [&id, &empty] {
        let overview = office.overview().await;
        assert!(office.issue(id).await.is_none(), "{overview}");
    }
    office.sql(&format!(
        "DELETE FROM booking_exports WHERE month='{}'",
        name(day(1, 1))
    ));

    // This one was exported although nobody knew whether the bookings are complete.
    let run = office.saved(&dest, day(1, 1)).await;
    assert_eq!(run["incomplete"].as_array().unwrap().len(), 1, "{run}");
    let issue = office.issue(&id).await.unwrap();
    let detail = issue["detail"].as_str().unwrap();
    assert!(detail.contains("not recent"), "{detail}");
}

#[test]
fn an_older_table_gets_the_new_column() {
    let base = tempfile::tempdir().unwrap();
    let drop = "ALTER TABLE notifications DROP COLUMN digest";
    let store = Store::open(base.path()).unwrap();
    store.db.lock().unwrap().execute_batch(drop).unwrap();
    std::mem::drop(store);
    let store = Store::open(base.path()).unwrap();
    let count =
        store
            .db
            .lock()
            .unwrap()
            .query_row("SELECT count(digest) FROM notifications", [], |row| {
                row.get::<_, u32>(0)
            });
    assert_eq!(count.unwrap(), 0);
}

#[tokio::test]
async fn a_service_gets_one_message_and_keeps_its_address_private() {
    let office = Office::new().await;
    let hook = Hook::new().await;
    let fixture = &office.world.fixture;
    let host = hook.url.strip_prefix("http://").unwrap();
    // This service posts to `/message` of the address, which the hook does not know.
    let address = format!(
        "gotify://{}",
        host.replace("marker-secret", "marker-secret/token")
    );
    let body = json!({"channel": "service", "service": address, "hour": 0, "collection": true});
    let (code, reply) = fixture.call("PUT", PATH, body).await;
    assert_eq!(code, StatusCode::OK, "{reply}");
    assert_eq!(reply["settings"]["service"], crate::web::MASK);
    let masked = json!({"channel": "service", "service": crate::web::MASK, "hour": 0,
        "collection": true});
    assert_eq!(fixture.call("PUT", PATH, masked).await.0, StatusCode::OK);
    fixture.store.read(|state| {
        assert_eq!(state.notifications[&fixture.org].service, address);
    });
    office.broken(&["Portal"]);
    office.later(0, 0).await;
    let (_, view) = fixture.call("GET", PATH, Value::Null).await;
    let entry = &view["history"][0];
    assert_eq!(entry["status"], "waiting", "{entry}");
    assert_eq!(entry["error"], "Gotify answered with status 404");

    let base = fixture.directory.path();
    let contents = crate::archive::Contents {
        documents: false,
        settings: true,
        credentials: false,
    };
    let backup = crate::archive::backup_file(&fixture.store, base, contents).unwrap();
    let target = base.join("restored");
    crate::archive::restore(backup.path(), &target).unwrap();
    let copy = Store::open(&target).unwrap();
    copy.read(|state| assert_eq!(state.notifications[&fixture.org].service, ""));
}

#[tokio::test]
async fn email_needs_a_mail_server() {
    let office = Office::new().await;
    let fixture = &office.world.fixture;
    let body = json!({"channel": "email", "recipient": "me@example.com", "overdue": true});
    let (code, _) = fixture.call("PUT", PATH, body.clone()).await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    fixture.store.update(|state| {
        state.settings.smtp.host = "smtp.example.com".into();
        state.settings.smtp.from = "billcraft@example.com".into();
    });
    let (code, _) = fixture.call("PUT", PATH, body).await;
    assert_eq!(code, StatusCode::OK);
}

#[tokio::test]
async fn entered_settings_are_tested_without_saving_them() {
    let office = Office::new().await;
    let (saved, entered) = (Hook::new().await, Hook::new().await);
    let fixture = &office.world.fixture;
    office.notify(&saved, json!({"collection": true})).await;
    let before = fixture.store.read(|state| json!(state));
    let path = format!("{PATH}/test");
    let test = |url: &str| {
        let body = json!({"channel": "webhook", "url": url, "hour": 0});
        fixture.call("POST", &path, body)
    };
    assert_eq!(test(&entered.url).await.0, StatusCode::OK);
    assert_eq!((saved.take().len(), entered.take().len()), (0, 1));
    // The page never has the saved address.
    assert_eq!(test(crate::web::MASK).await.0, StatusCode::OK);
    assert_eq!((saved.take().len(), entered.take().len()), (1, 0));
    // Other programs can still test what is saved.
    let (code, _) = fixture.call("POST", &path, Value::Null).await;
    assert_eq!((code, saved.take().len()), (StatusCode::OK, 1));
    entered.answer(403);
    assert_eq!(test(&entered.url).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(fixture.store.read(|state| json!(state)), before);
}

#[tokio::test]
async fn a_missing_invoice_is_only_told_on_request() {
    let office = Office::new().await;
    let hook = Hook::new().await;
    let fixture = &office.world.fixture;
    let mut vendor = crate::model::Vendor::new(&fixture.org, "Example Energy");
    vendor.id = "energy".into();
    fixture.store.update(|state| state.vendors.push(vendor));
    let today = Utc::now().date_naive();
    for months in 2..=6 {
        let doc = json!({
            "id": format!("energy {months}"), "org_id": fixture.org, "type": "invoice",
            "date": today - chrono::Months::new(months), "vendor_id": "energy",
            "provider": "local", "status": "pending", "pdf_file": "",
            "created_at": "2026-12-01T00:00:00Z",
        });
        let doc = serde_json::from_value(doc).unwrap();
        let add = |state: &mut crate::model::State| state.documents.push(doc);
        fixture.store.update_documents(add).unwrap();
    }
    let others = json!({"collection": true, "other": false, "overdue": true});
    office.notify(&hook, others).await;
    office.later(0, 0).await;
    let told = |body: &Value| body.to_string().contains("missing_invoice");
    assert!(!hook.take().iter().any(|(_, body)| told(body)));
    office
        .notify(&hook, json!({"missing_invoices": true}))
        .await;
    office.later(1, 0).await;
    let messages = hook.take();
    assert_eq!(messages.len(), 1);
    let count = json!([{"kind": "missing_invoice", "count": 1}]);
    assert_eq!(messages[0].1["counts"], count);
}

#[tokio::test]
async fn a_payment_reminder_is_told_on_request_and_says_what_is_paid() {
    let office = Office::new().await;
    let hook = Hook::new().await;
    let fixture = &office.world.fixture;
    let done = office.invoice("done").await;
    office.pay("p1", day(1, 4), &done, "-100.00");
    office.world.refresh().await;
    office.check().await;
    office.world.paid("done", "paid").await;
    let mail = json!({
        "id": "r1", "org_id": fixture.org, "integration_id": "m1", "message_id": "a@b",
        "from_name": "Example Energy", "from_address": "billing@example.com",
        "subject": "Zahlungserinnerung", "date": "2026-12-01", "created_at": "2026-12-01T00:00:00Z",
        "reminder": {"level": "second", "fee": "5.00", "currency": "EUR", "invoices": ["done"]},
    });
    let mail = serde_json::from_value(mail).unwrap();
    fixture
        .store
        .update(|state| state.mail_reminders.push(mail));
    let issue = office.issue("payment_reminder:r1").await.unwrap();
    let paid = format!("It was paid on {} according to the ERP", day(1, 4));
    let paid = format!("{paid}. The reminder can have crossed with the payment");
    assert_eq!(issue["payment"], paid, "{issue}");
    assert_eq!(issue["document"], "done");

    let others = json!({"collection": true, "other": true, "overdue": true});
    office.notify(&hook, others).await;
    office.later(0, 0).await;
    let told = |body: &Value| body.to_string().contains("payment_reminder");
    assert!(!hook.take().iter().any(|(_, body)| told(body)));
    let on = json!({"payment_reminders": true, "details": true});
    office.notify(&hook, on).await;
    office.later(1, 0).await;
    let messages = hook.take();
    assert_eq!(messages.len(), 1);
    let count = json!([{"kind": "payment_reminder", "count": 1}]);
    assert_eq!(messages[0].1["counts"], count);
    assert!(messages[0].1["issues"].to_string().contains(&paid));
}

#[tokio::test]
async fn a_failed_backup_is_only_told_on_request() {
    let office = Office::new().await;
    let hook = Hook::new().await;
    let fixture = &office.world.fixture;
    let folder = tempfile::tempdir().unwrap();
    let path = "/api/backup/schedule";
    let schedule = json!({"every": "daily", "weekday": 0, "hour": 0, "timezone": "",
        "folder": folder.path(), "keep": 3, "credentials": false});
    let (code, view) = fixture.call("PUT", path, schedule.clone()).await;
    assert_eq!((code, &view["last"]), (StatusCode::OK, &Value::Null));
    // Nobody can change it, or turn it on again, with the other settings.
    let backup = json!({"backup": {"folder": "/elsewhere"}});
    fixture.call("PUT", "/api/settings", backup).await;
    let (_, view) = fixture.call("GET", path, Value::Null).await;
    assert_eq!(view["settings"]["folder"], json!(folder.path()));

    let finished = || async {
        fixture
            .call("POST", "/api/backup/schedule/run", Value::Null)
            .await;
        loop {
            let (_, view) = fixture.call("GET", path, Value::Null).await;
            if view["running"] == false {
                break view;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    };
    let view = finished().await;
    assert_eq!(view["failed"], Value::Null);
    assert!(view["last"]["size"].as_u64() > Some(0));
    folder.close().unwrap();
    let view = finished().await;
    let error = view["failed"]["error"].as_str().unwrap();
    assert!(error.contains("does not exist"), "{error}");

    let told = |body: &Value| body.to_string().contains("\"backup\"");
    office.notify(&hook, json!({"other": true})).await;
    office.later(1, 0).await;
    assert!(!hook.take().iter().any(|(_, body)| told(body)));
    let only = json!({"other": false, "backup": true});
    office.notify(&hook, only).await;
    office.later(2, 0).await;
    let messages = hook.take();
    assert_eq!(messages.len(), 1);
    let count = json!([{"kind": "backup", "count": 1}]);
    assert_eq!(messages[0].1["counts"], count);
}
