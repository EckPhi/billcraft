//! Credentials that expire: the daily question, the plugin page and the open issue.
use super::*;
use crate::financial::expiry::check_due;
use chrono::{DateTime, Duration, Utc};
use std::collections::HashMap;

/// An adapter that says when the credential expires.
fn expiring(at: Option<DateTime<Utc>>) -> (Value, Vec<u8>) {
    let extra = at.map_or("null".to_owned(), |at| format!("\"{}\"", at.to_rfc3339()));
    let health = HEALTH.replace(
        r#""observed_at""#,
        &format!(r#""credential_expires_at":{extra},"observed_at""#),
    );
    adapter("1.0.0", &health, "health")
}

async fn connected(at: Option<DateTime<Utc>>, erp: &Erp) -> Fixture {
    let fixture = Fixture::without_adapter().await;
    fixture.publish(&expiring(at));
    fixture.install().await;
    fixture.connect(&erp.origin).await;
    fixture
}

impl Fixture {
    async fn shown(&self) -> Value {
        self.overview().await["connection"]["credential_expires_at"].clone()
    }

    fn key_issues(&self, now: DateTime<Utc>) -> Vec<Value> {
        let found = crate::attention::overview(&self.store, &self.org, now).unwrap();
        let issues = json!(found.issues).as_array().unwrap().clone();
        let mut issues = issues.into_iter();
        issues.by_ref().filter(|i| i["kind"] == "erp_key").collect()
    }
}

#[tokio::test]
async fn the_date_is_read_once_a_day_and_a_failure_is_repeated_after_an_hour() {
    let erp = Erp::answering(200).await;
    let now = Utc::now();
    let fixture = connected(Some(now + Duration::days(300)), &erp).await;
    assert_eq!(fixture.shown().await, Value::Null);
    let mut asked = HashMap::new();
    for (hours, requests) in [(0, 1), (2, 1), (25, 2)] {
        let now = now + Duration::hours(hours);
        check_due(&fixture.store, &mut asked, now).await;
        assert_eq!(erp.requests(), requests, "after {hours} hours");
    }
    let shown: DateTime<Utc> = fixture.shown().await.as_str().unwrap().parse().unwrap();
    assert_eq!(shown.timestamp(), (now + Duration::days(300)).timestamp());
    assert!(fixture.key_issues(now).is_empty());

    let broken = Erp::answering(503).await;
    let fixture = connected(Some(now), &broken).await;
    let mut asked = HashMap::new();
    for (minutes, tries) in [(0, 1), (30, 1), (61, 2)] {
        check_due(&fixture.store, &mut asked, now + Duration::minutes(minutes)).await;
        let seen = broken.requests();
        assert!((seen > 0) && (tries == 1 || seen > 1), "{minutes}: {seen}");
    }
    assert_eq!(fixture.shown().await, Value::Null);
}

#[tokio::test]
async fn a_key_without_an_end_is_not_mentioned_or_asked_for_again() {
    let erp = Erp::answering(200).await;
    let fixture = connected(None, &erp).await;
    let mut asked = HashMap::new();
    check_due(&fixture.store, &mut asked, Utc::now()).await;
    check_due(
        &fixture.store,
        &mut HashMap::new(),
        Utc::now() + Duration::hours(2),
    )
    .await;
    assert_eq!(erp.requests(), 1);
    assert_eq!(fixture.shown().await, Value::Null);
    assert!(fixture
        .key_issues(Utc::now() + Duration::days(9999))
        .is_empty());
}

#[tokio::test]
async fn an_open_issue_asks_for_a_new_key_until_it_is_saved() {
    let erp = Erp::answering(200).await;
    let end = Utc::now() + Duration::days(100);
    let fixture = connected(Some(end), &erp).await;
    assert_eq!(fixture.test().await.0, StatusCode::OK);
    assert!(fixture.key_issues(end - Duration::days(22)).is_empty());
    let soon = fixture.key_issues(end - Duration::days(20));
    assert_eq!(soon.len(), 1);
    assert_eq!(soon[0]["plugin"], json!(["erp", "mock-erp"]));
    let detail = soon[0]["detail"].as_str().unwrap();
    assert!(
        detail.starts_with("The key for Mock ERP expires on "),
        "{detail}"
    );
    // The ERP rejects the key after its end, which turns the connection off by itself.
    let revision = fixture.revision().await["revision"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        crate::financial::service::pause_unauthorized(&fixture.store, &fixture.org, &revision)
            .is_ok()
    );
    let late = fixture.key_issues(end + Duration::days(1));
    assert!(late[0]["detail"].as_str().unwrap().contains("expired on"));
    assert_eq!(late[0]["id"], soon[0]["id"]);
    assert_ne!(late[0]["facts"], soon[0]["facts"]);

    fixture.save_credential(json!(SECRET)).await;
    assert!(fixture.key_issues(end + Duration::days(1)).is_empty());
    assert_eq!(fixture.shown().await, Value::Null);
}

#[tokio::test]
async fn a_connection_that_a_person_turned_off_needs_no_warning() {
    let erp = Erp::answering(200).await;
    let end = Utc::now() + Duration::days(5);
    let fixture = connected(Some(end), &erp).await;
    fixture.test().await;
    assert_eq!(fixture.key_issues(Utc::now()).len(), 1);
    fixture.disable().await;
    assert!(fixture.key_issues(end + Duration::days(1)).is_empty());
    let asked = erp.requests();
    check_due(&fixture.store, &mut HashMap::new(), Utc::now()).await;
    assert_eq!(erp.requests(), asked);
    fixture.enable().await;
    check_due(&fixture.store, &mut HashMap::new(), Utc::now()).await;
    assert_eq!(fixture.key_issues(Utc::now()).len(), 1);
}

#[tokio::test]
async fn a_switch_to_another_erp_ends_the_warning() {
    let erp = Erp::answering(200).await;
    let fixture = connected(Some(Utc::now() + Duration::days(5)), &erp).await;
    fixture.test().await;
    assert_eq!(fixture.key_issues(Utc::now()).len(), 1);
    fixture.add_other_erp(&erp.origin).await;
    let first = fixture.overview().await["connection"]["id"].clone();
    assert_eq!(fixture.turn_on("other-erp", first).await.0, StatusCode::OK);
    // Without the other one, the first is the main ERP again, but still off.
    let other = fixture.revision().await;
    let (_, left) = fixture.call("DELETE", PATH, other).await;
    assert_eq!(left["connection"]["package"], "mock-erp");
    assert_eq!(left["connection"]["status"], "disabled");
    assert!(fixture.key_issues(Utc::now()).is_empty());
}

#[tokio::test]
async fn an_impossible_date_does_not_stop_the_open_issues() {
    let erp = Erp::answering(200).await;
    for at in [DateTime::<Utc>::MIN_UTC, DateTime::<Utc>::MAX_UTC] {
        let fixture = connected(None, &erp).await;
        let id = fixture.overview().await["connection"]["id"].clone();
        let expiry = crate::financial::storage::Expiry {
            expires_at: Some(at),
            checked_at: Utc::now(),
        };
        {
            let db = fixture.store.db.lock().unwrap();
            crate::financial::storage::set_expiry(&db, id.as_str().unwrap(), &expiry).unwrap();
        }
        let warned = fixture.key_issues(Utc::now()).len();
        assert_eq!(warned, usize::from(at < Utc::now()));
    }
}
