use super::{contract::Settlement, contract_v2::Policy, host::CredentialTarget, query::Approval};
use crate::secrets::{supplier_place, Vault};
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension, Transaction};

pub const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS supplier_activations (
        org_id TEXT NOT NULL, plugin_id TEXT NOT NULL, fingerprint TEXT NOT NULL,
        revision TEXT NOT NULL, credential_scope TEXT, monthly_limit INTEGER,
        PRIMARY KEY (org_id, plugin_id)
    );
    -- A separate table, because older releases cannot write activations with another column.
    CREATE TABLE IF NOT EXISTS supplier_field_approvals (
        org_id TEXT NOT NULL, plugin_id TEXT NOT NULL, activation_revision TEXT NOT NULL,
        fields TEXT NOT NULL,
        PRIMARY KEY (org_id, plugin_id)
    );
    -- Requests to each service in the last minute. Deleting an organization must not free
    -- capacity, so this does not say who sent them.
    CREATE TABLE IF NOT EXISTS supplier_server_usage (
        adapter TEXT NOT NULL, started_at INTEGER NOT NULL, requests INTEGER NOT NULL,
        PRIMARY KEY (adapter, started_at)
    );
    -- Pauses requested by a service. An empty jurisdiction covers the whole service.
    CREATE TABLE IF NOT EXISTS supplier_cooldowns (
        adapter TEXT NOT NULL, jurisdiction TEXT NOT NULL, until INTEGER NOT NULL,
        PRIMARY KEY (adapter, jurisdiction)
    );
    CREATE TABLE IF NOT EXISTS supplier_credentials (
        org_id TEXT NOT NULL, plugin_id TEXT NOT NULL, lookup TEXT NOT NULL,
        reconcile TEXT, secret TEXT NOT NULL,
        PRIMARY KEY (org_id, plugin_id)
    );
    CREATE TABLE IF NOT EXISTS supplier_terms_acceptances (
        org_id TEXT NOT NULL, plugin_id TEXT NOT NULL, package_revision TEXT NOT NULL,
        accepted_at TEXT NOT NULL, terms TEXT NOT NULL,
        PRIMARY KEY (org_id, plugin_id, package_revision)
    );
    CREATE TABLE IF NOT EXISTS supplier_operations (
        org_id TEXT NOT NULL, adapter TEXT NOT NULL, request_id TEXT NOT NULL,
        operation_key TEXT NOT NULL UNIQUE, started_at INTEGER NOT NULL, period TEXT NOT NULL,
        currency TEXT, reserved INTEGER NOT NULL, charged INTEGER NOT NULL DEFAULT 0,
        state TEXT NOT NULL, retry_until INTEGER,
        PRIMARY KEY (org_id, adapter, request_id)
    );
    CREATE INDEX IF NOT EXISTS supplier_operations_usage
        ON supplier_operations (org_id, adapter, started_at);
    CREATE TABLE IF NOT EXISTS synthetic_supplier_receipts (
        operation_key TEXT PRIMARY KEY NOT NULL, charged INTEGER NOT NULL
    );
    CREATE TRIGGER IF NOT EXISTS supplier_receipt_after_settlement
        AFTER UPDATE OF state ON supplier_operations WHEN new.state = 'settled'
        BEGIN DELETE FROM synthetic_supplier_receipts WHERE operation_key = new.operation_key; END;
    CREATE TRIGGER IF NOT EXISTS supplier_receipt_after_deletion
        AFTER DELETE ON supplier_operations
        BEGIN DELETE FROM synthetic_supplier_receipts WHERE operation_key = old.operation_key; END;
    UPDATE supplier_operations SET state = 'uncertain' WHERE state = 'in_flight' AND currency IS NOT NULL;
    UPDATE supplier_operations SET state = 'settled' WHERE state = 'in_flight' AND currency IS NULL;
";

/// How long unanswered lookups count. An outage should not block a number for a whole day.
const RETRY_SECONDS: i64 = 60 * 60;

#[derive(Debug)]
pub struct Activation {
    pub fingerprint: String,
    pub revision: String,
    pub credential_scope: Option<String>,
    pub monthly_limit: Option<i64>,
    pub approval: Approval,
}

pub fn activation(
    db: &Connection,
    org: &str,
    plugin: &str,
) -> rusqlite::Result<Option<Activation>> {
    db.query_row(
        "SELECT a.fingerprint, a.revision, a.credential_scope, a.monthly_limit, f.fields
         FROM supplier_activations a LEFT JOIN supplier_field_approvals f
             ON f.org_id = a.org_id AND f.plugin_id = a.plugin_id
             AND f.activation_revision = a.revision
         WHERE a.org_id = ?1 AND a.plugin_id = ?2",
        params![org, plugin],
        |r| {
            Ok(Activation {
                fingerprint: r.get(0)?,
                revision: r.get(1)?,
                credential_scope: r.get(2)?,
                monthly_limit: r.get(3)?,
                // Without a readable approval, nothing optional is sent.
                approval: r
                    .get::<_, Option<String>>(4)?
                    .and_then(|fields| serde_json::from_str(&fields).ok())
                    .unwrap_or_default(),
            })
        },
    )
    .optional()
}

/// Whether the organization ever set the plugin up.
pub fn known(db: &Connection, org: &str, plugin: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM supplier_activations WHERE org_id = ?1 AND plugin_id = ?2)
             OR EXISTS(SELECT 1 FROM supplier_credentials WHERE org_id = ?1 AND plugin_id = ?2)
             OR EXISTS(SELECT 1 FROM supplier_terms_acceptances WHERE org_id = ?1 AND plugin_id = ?2)",
        [org, plugin],
        |row| row.get(0),
    )
}

/// The plugins that the organization turned on.
pub fn activated(db: &Connection, org: &str) -> rusqlite::Result<Vec<String>> {
    let mut query = db.prepare(
        "SELECT plugin_id FROM supplier_activations WHERE org_id = ?1 AND fingerprint <> ''",
    )?;
    let rows = query.query_map([org], |row| row.get(0))?;
    rows.collect()
}

/// Turns a deleted plugin off for its organization. The monthly limits stay.
pub fn turn_off(db: &Connection, org: &str, plugin: &str) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE supplier_activations SET fingerprint = '' WHERE org_id = ?1 AND plugin_id = ?2",
        [org, plugin],
    )?;
    Ok(())
}

pub fn set_activation(
    db: &Connection,
    org: &str,
    plugin: &str,
    activation: Option<&Activation>,
) -> rusqlite::Result<()> {
    db.execute(
        "DELETE FROM supplier_field_approvals WHERE org_id = ?1 AND plugin_id = ?2",
        params![org, plugin],
    )?;
    if let Some(a) = activation.filter(|a| a.approval != Approval::default()) {
        db.execute(
            "INSERT INTO supplier_field_approvals (org_id, plugin_id, activation_revision, fields)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                org,
                plugin,
                a.revision,
                serde_json::to_string(&a.approval).expect("approval is serializable")
            ],
        )?;
    }
    match activation {
        Some(a) => db.execute(
            "INSERT INTO supplier_activations VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(org_id, plugin_id) DO UPDATE SET fingerprint=excluded.fingerprint,
                 revision=excluded.revision, credential_scope=excluded.credential_scope,
                 monthly_limit=excluded.monthly_limit",
            params![
                org,
                plugin,
                a.fingerprint,
                a.revision,
                a.credential_scope,
                a.monthly_limit
            ],
        )?,
        None => db.execute(
            "DELETE FROM supplier_activations WHERE org_id = ?1 AND plugin_id = ?2",
            params![org, plugin],
        )?,
    };
    Ok(())
}

/// The saved credential, unless the package now sends it to other endpoints or its encryption key
/// is missing.
pub fn credential(
    db: &Connection,
    vault: &Vault,
    org: &str,
    plugin: &str,
    target: &CredentialTarget<'_>,
) -> rusqlite::Result<Option<String>> {
    db.query_row(
        "SELECT secret, key_id FROM supplier_credentials
         WHERE org_id = ?1 AND plugin_id = ?2 AND lookup = ?3 AND reconcile IS ?4",
        params![org, plugin, target.lookup, target.reconcile],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
    )
    .optional()
    .map(|saved| {
        let (secret, key) = saved?;
        let place = supplier_place(org, plugin, target.lookup, target.reconcile);
        vault.open(&place, &secret, key.as_deref())
    })
}

/// Whether a credential is saved, for whichever endpoints.
pub fn has_credential(db: &Connection, org: &str, plugin: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM supplier_credentials WHERE org_id = ?1 AND plugin_id = ?2)",
        params![org, plugin],
        |r| r.get(0),
    )
}

pub fn set_credential(
    db: &Connection,
    org: &str,
    plugin: &str,
    target: &CredentialTarget<'_>,
    vault: &Vault,
    secret: &str,
) -> anyhow::Result<()> {
    let place = supplier_place(org, plugin, target.lookup, target.reconcile);
    let (secret, key) = vault.seal(&place, secret)?;
    db.execute(
        "INSERT OR REPLACE INTO supplier_credentials (org_id, plugin_id, lookup, reconcile, secret, key_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![org, plugin, target.lookup, target.reconcile, secret, key],
    )?;
    Ok(())
}

pub fn remove_credential(db: &Connection, org: &str, plugin: &str) -> rusqlite::Result<()> {
    db.execute(
        "DELETE FROM supplier_credentials WHERE org_id = ?1 AND plugin_id = ?2",
        params![org, plugin],
    )?;
    Ok(())
}

/// Remove the credentials of every organization with the plugin.
pub fn remove_credentials(db: &Connection, org: &str, plugin: &str) -> rusqlite::Result<()> {
    db.execute(
        "DELETE FROM supplier_credentials WHERE org_id = ?1 AND plugin_id = ?2",
        [org, plugin],
    )?;
    Ok(())
}

/// When the organization last accepted the terms of this package revision.
pub fn terms_accepted_at(
    db: &Connection,
    org: &str,
    plugin: &str,
    revision: &str,
) -> rusqlite::Result<Option<String>> {
    db.query_row(
        "SELECT accepted_at FROM supplier_terms_acceptances
         WHERE org_id = ?1 AND plugin_id = ?2 AND package_revision = ?3",
        params![org, plugin, revision],
        |r| r.get(0),
    )
    .optional()
}

/// Keeps a copy of the terms, because a package update replaces the manifest.
pub fn accept_terms(
    db: &Connection,
    org: &str,
    plugin: &str,
    revision: &str,
    terms: &str,
    now: DateTime<Utc>,
) -> rusqlite::Result<()> {
    db.execute(
        "INSERT OR REPLACE INTO supplier_terms_acceptances
         (org_id, plugin_id, package_revision, accepted_at, terms) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![org, plugin, revision, now.to_rfc3339(), terms],
    )?;
    Ok(())
}

/// Remove the acceptances of the organization with its plugin.
pub fn remove_terms_acceptances(db: &Connection, org: &str, plugin: &str) -> rusqlite::Result<()> {
    db.execute(
        "DELETE FROM supplier_terms_acceptances WHERE org_id = ?1 AND plugin_id = ?2",
        [org, plugin],
    )?;
    Ok(())
}

/// Remove the field approvals of the organization with its plugin.
pub fn remove_field_approvals(db: &Connection, org: &str, plugin: &str) -> rusqlite::Result<()> {
    db.execute(
        "DELETE FROM supplier_field_approvals WHERE org_id = ?1 AND plugin_id = ?2",
        [org, plugin],
    )?;
    Ok(())
}

pub struct Scope<'a> {
    pub org: &'a str,
    pub adapter: &'a str,
}

/// What a lookup asks for, as far as the limits need to know.
#[derive(Default)]
pub struct Target<'a> {
    pub jurisdiction: &'a str,
    pub repeat_key: Option<&'a str>,
}

pub enum Reservation {
    Ready(String),
    Blocked(&'static str),
}

pub fn existing_request(
    db: &Connection,
    scope: &Scope<'_>,
    request: &str,
) -> rusqlite::Result<Option<&'static str>> {
    db.query_row(
        "SELECT currency IS NOT NULL AND state != 'settled' FROM supplier_operations
         WHERE org_id=?1 AND adapter=?2 AND request_id=?3",
        params![scope.org, scope.adapter, request],
        |r| {
            Ok(if r.get::<_, bool>(0)? {
                "charge_pending"
            } else {
                "duplicate_request"
            })
        },
    )
    .optional()
}

pub fn reserve(
    tx: &Transaction<'_>,
    scope: &Scope<'_>,
    request: &str,
    policy: Policy,
    target: &Target<'_>,
    monthly_limit: Option<i64>,
    now: DateTime<Utc>,
) -> rusqlite::Result<Reservation> {
    let blocked = |reason| Ok(Reservation::Blocked(reason));
    let active_charge: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM supplier_operations
         WHERE org_id=?1 AND adapter=?2 AND currency IS NOT NULL AND state != 'settled')",
        params![scope.org, scope.adapter],
        |r| r.get(0),
    )?;
    if active_charge {
        return blocked("charge_pending");
    }
    if let Some(reason) = existing_request(tx, scope, request)? {
        return blocked(reason);
    }
    let timestamp = now.timestamp();
    let (recent, retry_until): (i64, Option<i64>) = tx.query_row(
        "SELECT count(*), max(retry_until) FROM supplier_operations
         WHERE org_id=?1 AND adapter=?2 AND (started_at > ?3 OR retry_until > ?4)",
        params![scope.org, scope.adapter, timestamp - 60, timestamp],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if retry_until.is_some_and(|until| until > timestamp) {
        return blocked("provider_cooldown");
    }
    let paused: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM supplier_cooldowns
         WHERE adapter=?1 AND jurisdiction IN ('', ?2) AND until > ?3)",
        params![scope.adapter, target.jurisdiction, timestamp],
        |r| r.get(0),
    )?;
    if paused {
        return blocked("provider_cooldown");
    }
    if recent >= policy.requests_per_minute {
        return blocked("quota_reached");
    }
    if let Some(limit) = policy.server_requests_per_minute {
        let recent: i64 = tx.query_row(
            "SELECT coalesce(sum(requests), 0) FROM supplier_server_usage
             WHERE adapter=?1 AND started_at > ?2",
            params![scope.adapter, timestamp - 60],
            |r| r.get(0),
        )?;
        // The same reason as above, so it does not point to another organization.
        if recent >= limit {
            return blocked("quota_reached");
        }
    }
    if let Some((limit, key)) = policy.repeat_limit.zip(target.repeat_key) {
        let repeats: i64 = tx.query_row(
            "SELECT count(*) FROM supplier_operations
             WHERE org_id=?1 AND adapter=?2 AND repeat_key=?3 AND started_at > ?4
                 AND NOT unanswered",
            params![scope.org, scope.adapter, key, timestamp - limit.seconds],
            |r| r.get(0),
        )?;
        if repeats >= limit.lookups {
            return blocked("repeat_limit");
        }
        // Lookups in progress count here too, because they may also end without an answer.
        let retries: i64 = tx.query_row(
            "SELECT count(*) FROM supplier_operations
             WHERE org_id=?1 AND adapter=?2 AND repeat_key=?3 AND started_at > ?4
                 AND (unanswered OR state='in_flight')",
            params![
                scope.org,
                scope.adapter,
                key,
                timestamp - limit.seconds.min(RETRY_SECONDS)
            ],
            |r| r.get(0),
        )?;
        if retries >= limit.lookups {
            return blocked("retry_limit");
        }
    }

    let period = now.format("%Y-%m").to_string();
    let (currency, reserved) = match policy.charge {
        Some(charge) => {
            let spent: i64 = tx.query_row(
                "SELECT coalesce(sum(charged), 0) FROM supplier_operations
                 WHERE org_id=?1 AND adapter=?2 AND period=?3 AND currency=?4",
                params![scope.org, scope.adapter, period, charge.currency],
                |r| r.get(0),
            )?;
            if !monthly_limit.is_some_and(|limit| {
                charge.maximum_minor > 0
                    && spent
                        .checked_add(charge.maximum_minor)
                        .is_some_and(|next| next <= limit)
            }) {
                return blocked("spend_limit");
            }
            (Some(charge.currency), charge.maximum_minor)
        }
        None => (None, 0),
    };
    if policy.server_requests_per_minute.is_some() {
        tx.execute(
            "DELETE FROM supplier_server_usage WHERE started_at <= ?1",
            [timestamp - 60],
        )?;
        tx.execute(
            "INSERT INTO supplier_server_usage (adapter, started_at, requests) VALUES (?1, ?2, 1)
             ON CONFLICT(adapter, started_at) DO UPDATE SET requests=requests+1",
            params![scope.adapter, timestamp],
        )?;
    }
    let operation = crate::model::new_id();
    tx.execute(
        "INSERT INTO supplier_operations
         (org_id, adapter, request_id, operation_key, started_at, period, currency, reserved, state,
          repeat_key)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'in_flight', ?9)",
        params![
            scope.org,
            scope.adapter,
            request,
            operation,
            timestamp,
            period,
            currency,
            reserved,
            policy.repeat_limit.and(target.repeat_key)
        ],
    )?;
    Ok(Reservation::Ready(operation))
}

pub fn settle(
    db: &Connection,
    operation: &str,
    settlement: Settlement,
    retry_until: Option<i64>,
) -> rusqlite::Result<bool> {
    let reserved: i64 = db.query_row(
        "SELECT reserved FROM supplier_operations WHERE operation_key=?1",
        [operation],
        |r| r.get(0),
    )?;
    let charge = match settlement {
        Settlement::Uncharged => Some(0),
        Settlement::Charged(amount) if (0..=reserved).contains(&amount) => Some(amount),
        _ if reserved == 0 => Some(0),
        _ => None,
    };
    db.execute(
        "UPDATE supplier_operations SET state=?2, charged=?3, retry_until=coalesce(?4, retry_until)
         WHERE operation_key=?1 AND state != 'settled'",
        params![
            operation,
            if charge.is_some() {
                "settled"
            } else {
                "uncertain"
            },
            charge.unwrap_or(0),
            retry_until
        ],
    )?;
    Ok(charge.is_some())
}

/// Pause lookups for every organization, because the service counts them together.
pub fn pause(
    db: &Connection,
    adapter: &str,
    jurisdiction: &str,
    until: i64,
    now: i64,
) -> rusqlite::Result<()> {
    db.execute("DELETE FROM supplier_cooldowns WHERE until <= ?1", [now])?;
    db.execute(
        "INSERT INTO supplier_cooldowns (adapter, jurisdiction, until) VALUES (?1, ?2, ?3)
         ON CONFLICT(adapter, jurisdiction) DO UPDATE SET until=max(until, excluded.until)",
        params![adapter, jurisdiction, until],
    )?;
    Ok(())
}

/// A lookup that the service received but did not answer counts toward the retry limit instead.
pub fn mark_unanswered(db: &Connection, operation: &str) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE supplier_operations SET unanswered=1 WHERE operation_key=?1",
        [operation],
    )?;
    Ok(())
}

/// A lookup that never reached the service counts toward neither limit.
pub fn release_repeat(db: &Connection, operation: &str) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE supplier_operations SET repeat_key=NULL WHERE operation_key=?1",
        [operation],
    )?;
    Ok(())
}

pub fn uncertain_operation(db: &Connection, scope: &Scope<'_>) -> rusqlite::Result<Option<String>> {
    db.query_row(
        "SELECT operation_key FROM supplier_operations WHERE org_id=?1 AND adapter=?2 AND state='uncertain'",
        params![scope.org, scope.adapter], |r| r.get(0),
    ).optional()
}

pub fn migrate(db: &Connection) -> rusqlite::Result<()> {
    for (column, schema) in [
        (
            "package_revision",
            "ALTER TABLE supplier_operations ADD COLUMN package_revision TEXT",
        ),
        (
            "reconcile_after",
            "ALTER TABLE supplier_operations ADD COLUMN reconcile_after INTEGER NOT NULL DEFAULT 0",
        ),
        (
            "repeat_key",
            "ALTER TABLE supplier_operations ADD COLUMN repeat_key TEXT",
        ),
        (
            "unanswered",
            "ALTER TABLE supplier_operations ADD COLUMN unanswered INTEGER NOT NULL DEFAULT 0",
        ),
    ] {
        let exists: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('supplier_operations') WHERE name=?1)",
            [column],
            |row| row.get(0),
        )?;
        if !exists {
            db.execute_batch(schema)?;
        }
    }
    Ok(())
}

pub fn set_operation_revision(
    db: &Connection,
    operation: &str,
    revision: &str,
) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE supplier_operations SET package_revision=?2 WHERE operation_key=?1",
        params![operation, revision],
    )?;
    Ok(())
}

pub fn has_pending_charge(db: &Connection, org: &str, scope: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM supplier_operations
        WHERE org_id=?1 AND adapter=?2 AND currency IS NOT NULL AND state!='settled')",
        [org, scope],
        |row| row.get(0),
    )
}

pub fn claim_reconciliation(
    db: &Connection,
    scope: &Scope<'_>,
    revision: &str,
    now: i64,
    interval: i64,
) -> rusqlite::Result<Option<String>> {
    db.query_row(
        "UPDATE supplier_operations SET reconcile_after=?5
        WHERE org_id=?1 AND adapter=?2 AND state='uncertain'
         AND (package_revision=?3 OR package_revision IS NULL) AND reconcile_after<=?4
        RETURNING operation_key",
        params![scope.org, scope.adapter, revision, now, now + interval],
        |row| row.get(0),
    )
    .optional()
}
