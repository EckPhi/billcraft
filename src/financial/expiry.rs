//! Credentials of ERP connections that expire. The ERP says when, once a day, so that a person can
//! save a new one before the connection stops.
use super::contract::{Data, Reply, Request};
use super::service::{self, Error, Session};
use super::storage::{self, Expiry};
use crate::model::State;
use crate::store::Store;
use chrono::{DateTime, Duration, Utc};
use rusqlite::Connection;
use std::collections::HashMap;
use std::sync::Arc;

/// How long before the end a person is warned. The page in `web/app.js` uses the same time.
const WARNING: Duration = Duration::days(21);

/// A credential that expires soon, or has expired.
pub(crate) struct Ending {
    pub connection: String,
    pub package: String,
    /// The name of the plugin.
    pub name: String,
    pub expires_at: DateTime<Utc>,
}

/// Also covers a connection that stopped because its credential expired.
pub(crate) fn ending(
    state: &State,
    db: &Connection,
    org: &str,
    now: DateTime<Utc>,
) -> rusqlite::Result<Vec<Ending>> {
    let mut found = Vec::new();
    for record in storage::used(db, org)? {
        let expiry = storage::expiry(db, &record.id)?;
        if let Some(expires_at) = expiry.and_then(|expiry| expiry.expires_at) {
            if expires_at <= now + WARNING {
                found.push(Ending {
                    name: service::plugin_name(state, org, &record.package),
                    connection: record.id,
                    package: record.package,
                    expires_at,
                });
            }
        }
    }
    Ok(found)
}

/// The organization and revision of each connection that was not asked within a day.
fn due(store: &Store, now: DateTime<Utc>) -> Result<Vec<(String, String)>, Error> {
    store.read(|state| {
        let db = store.db.lock().unwrap_or_else(|e| e.into_inner());
        let mut found = Vec::new();
        for org in &state.organizations {
            for (record, _) in service::sending(state, &db, &org.id)? {
                let known = storage::expiry(&db, &record.id)?;
                if known.is_none_or(|known| (now - known.checked_at).abs() >= Duration::days(1)) {
                    found.push((org.id.clone(), record.revision));
                }
            }
        }
        Ok(found)
    })
}

/// Asks the ERP. A failure changes nothing, because the last answer is still the best one.
async fn check(store: &Arc<Store>, org: &str, revision: &str) -> Result<(), Error> {
    let session = Session::open(store, org, revision).await?;
    let expires_at = match session.transfer(Request::Health).await.0 {
        Ok(Reply::Ok(Data::Health(health))) => health.credential_expires_at,
        Ok(Reply::Unsupported) => None,
        _ => return Ok(()),
    };
    service::with_org(store, org, |_, db| {
        // The answer is about the credential that was saved when the question was asked.
        let record = service::seen_used(db, org, revision)?;
        let expiry = Expiry {
            expires_at,
            checked_at: Utc::now(),
        };
        Ok(storage::set_expiry(db, &record.id, &expiry)?)
    })
}

/// Asks each ERP that is due, unless the same question failed within the last hour.
pub(crate) async fn check_due(
    store: &Arc<Store>,
    asked: &mut HashMap<String, DateTime<Utc>>,
    now: DateTime<Utc>,
) {
    asked.retain(|_, at| (now - *at).abs() < Duration::hours(1));
    let Ok(due) = due(store, now) else {
        eprintln!("Could not read the ERP connections");
        return;
    };
    for (org, revision) in due {
        if !asked.contains_key(&revision) {
            asked.insert(revision.clone(), now);
            // The page and the open work already tell about an ERP that does not answer.
            let _ = check(store, &org, &revision).await;
        }
    }
}

pub async fn run(store: Arc<Store>) {
    let mut asked = HashMap::new();
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        check_due(&store, &mut asked, Utc::now()).await;
    }
}
