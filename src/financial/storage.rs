//! ERP connections and their credentials. They stay out of the application state, so listings
//! and portable backups never contain them.
use crate::secrets::{erp_place, Vault};
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

pub const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS erp_connections (
        org_id TEXT PRIMARY KEY NOT NULL,
        -- Identifies one ERP instance. Record IDs are only valid within it.
        id TEXT UNIQUE NOT NULL,
        package TEXT NOT NULL, origin TEXT NOT NULL, company TEXT NOT NULL,
        -- The approved package revision. Without one, the connection is disabled.
        approval TEXT,
        -- Changes with every setting and credential, so stale work can be detected.
        revision TEXT NOT NULL,
        last_test TEXT,
        -- Send accepted invoices and changes without a person.
        unattended INTEGER NOT NULL DEFAULT 0
    );
    -- Connections of the organization's other ERP plugins. One with `copies` also gets drafts of accepted
    -- invoices, but BillCraft reads no payments, vendors or requests from it. The others are off and
    -- nothing uses them, but they keep everything saved under their ID for a switch back.
    CREATE TABLE IF NOT EXISTS erp_parked_connections (
        id TEXT PRIMARY KEY NOT NULL, org_id TEXT NOT NULL,
        package TEXT NOT NULL, origin TEXT NOT NULL, company TEXT NOT NULL,
        approval TEXT, revision TEXT NOT NULL, last_test TEXT,
        unattended INTEGER NOT NULL DEFAULT 0, copies INTEGER NOT NULL DEFAULT 0,
        UNIQUE (org_id, package)
    );
    CREATE TABLE IF NOT EXISTS erp_credentials (
        connection_id TEXT PRIMARY KEY NOT NULL, secret TEXT NOT NULL
    );
    -- When the saved credential expires, as the ERP last said. Without a date, it does not expire or the
    -- ERP does not tell. Only connections that are on, or that stopped by themselves, have an entry.
    CREATE TABLE IF NOT EXISTS erp_credential_expiry (
        connection_id TEXT PRIMARY KEY NOT NULL,
        -- Seconds since 1970.
        expires_at INTEGER, checked_at INTEGER NOT NULL
    );
    -- The ERP record of a vendor or tag. The label is only for display.
    CREATE TABLE IF NOT EXISTS erp_mappings (
        connection_id TEXT NOT NULL, company TEXT NOT NULL,
        kind TEXT NOT NULL, local_id TEXT NOT NULL,
        -- The tag's group when the mapping was saved.
        group_id TEXT,
        target_id TEXT NOT NULL, label TEXT NOT NULL, detail TEXT,
        PRIMARY KEY (connection_id, company, kind, local_id)
    );
";

#[derive(Clone, Debug)]
pub struct Record {
    pub id: String,
    /// The ID in the adapter's manifest.
    pub package: String,
    pub origin: String,
    pub company: String,
    pub approval: Option<String>,
    pub revision: String,
    pub last_test: Option<String>,
    pub unattended: bool,
    /// Gets copies next to the current connection, which is the main one.
    pub copies: bool,
}

/// Adds columns that older installations do not have.
pub fn migrate(db: &Connection) -> rusqlite::Result<()> {
    for (table, column) in [
        ("erp_connections", "unattended"),
        ("erp_parked_connections", "copies"),
        ("erp_transfers", "priority"),
        ("erp_bank_windows", "changes"),
        ("erp_links", "changes"),
        ("erp_links", "seen"),
    ] {
        let exists: bool = db.query_row(
            "SELECT count(*) > 0 FROM pragma_table_info(?1) WHERE name = ?2",
            [table, column],
            |row| row.get(0),
        )?;
        if !exists {
            db.execute_batch(&format!(
                "ALTER TABLE {table} ADD COLUMN {column} INTEGER NOT NULL DEFAULT 0;"
            ))?;
        }
    }
    Ok(())
}

/// The connections that can send invoices, as a table for queries.
pub(super) const USED: &str = "
    (SELECT org_id, id, company, approval, unattended FROM erp_connections
     UNION ALL
     SELECT org_id, id, company, approval, unattended FROM erp_parked_connections WHERE copies)";

pub(super) const TABLES: [&str; 2] = ["erp_connections", "erp_parked_connections"];
const COLUMNS: &str = "id, package, origin, company, approval, revision, last_test, unattended";

fn record(row: &Row<'_>) -> rusqlite::Result<Record> {
    Ok(Record {
        id: row.get(0)?,
        package: row.get(1)?,
        origin: row.get(2)?,
        company: row.get(3)?,
        approval: row.get(4)?,
        revision: row.get(5)?,
        last_test: row.get(6)?,
        unattended: row.get(7)?,
        copies: row.get(8)?,
    })
}

/// The organization's current connection, which is the main ERP. Payments, vendors and requests come
/// only from this one.
pub fn connection(db: &Connection, org: &str) -> rusqlite::Result<Option<Record>> {
    db.query_row(
        &format!("SELECT {COLUMNS}, 0 FROM erp_connections WHERE org_id = ?1"),
        [org],
        record,
    )
    .optional()
}

/// The connections of the organization's other ERP plugins.
pub fn parked(db: &Connection, org: &str) -> rusqlite::Result<Vec<Record>> {
    db.prepare(&format!(
        "SELECT {COLUMNS}, copies FROM erp_parked_connections WHERE org_id = ?1 ORDER BY package"
    ))?
    .query_map([org], record)?
    .collect()
}

/// The connections that can send invoices, on or off. The main one comes first.
pub fn used(db: &Connection, org: &str) -> rusqlite::Result<Vec<Record>> {
    let mut all: Vec<_> = connection(db, org)?.into_iter().collect();
    all.extend(parked(db, org)?.into_iter().filter(|record| record.copies));
    Ok(all)
}

/// The connection with this ID if it can send invoices, or the main one without an ID.
pub fn used_as(db: &Connection, org: &str, id: Option<&str>) -> rusqlite::Result<Option<Record>> {
    match id {
        None => connection(db, org),
        Some(id) => Ok(used(db, org)?.into_iter().find(|record| record.id == id)),
    }
}

/// The current connection and the parked ones.
pub fn connections(db: &Connection, org: &str) -> rusqlite::Result<Vec<Record>> {
    let mut all = parked(db, org)?;
    all.extend(connection(db, org)?);
    Ok(all)
}

pub fn is_current(db: &Connection, org: &str, id: &str) -> rusqlite::Result<bool> {
    Ok(connection(db, org)?.is_some_and(|current| current.id == id))
}

fn insert(db: &Connection, table: &str, org: &str, record: &Record) -> rusqlite::Result<()> {
    db.execute(
        &format!(
            "INSERT OR REPLACE INTO {table} (org_id, {COLUMNS})
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)"
        ),
        params![
            org,
            record.id,
            record.package,
            record.origin,
            record.company,
            record.approval,
            record.revision,
            record.last_test,
            record.unattended
        ],
    )?;
    if table == "erp_parked_connections" {
        db.execute(
            "UPDATE erp_parked_connections SET copies = ?2 WHERE id = ?1",
            params![record.id, record.copies],
        )?;
    }
    Ok(())
}

/// Saves the connection of an ERP plugin. Another connection of the same plugin is deleted with
/// everything saved under its ID. Connections of other plugins stay as they are, so a new one is only
/// current if there is none yet. Call it in a transaction.
pub fn save(db: &Connection, org: &str, record: &Record) -> rusqlite::Result<()> {
    let current = connection(db, org)?;
    for old in connections(db, org)? {
        if old.package == record.package && old.id != record.id {
            remove_connection(db, org, &old.id)?;
        }
    }
    let other = current.is_some_and(|current| current.package != record.package);
    if other {
        return park(db, org, record);
    }
    db.execute(
        "DELETE FROM erp_parked_connections WHERE id = ?1",
        [&record.id],
    )?;
    insert(db, "erp_connections", org, record)
}

/// Saves a connection that is not the current one. Unless it gets copies, it is off. Call it in a
/// transaction.
pub fn park(db: &Connection, org: &str, record: &Record) -> rusqlite::Result<()> {
    let off = Record {
        approval: record.approval.clone().filter(|_| record.copies),
        ..record.clone()
    };
    insert(db, "erp_parked_connections", org, &off)
}

/// Makes this connection the current one, and parks the one that was. Call it in a transaction.
pub fn switch(db: &Connection, org: &str, record: &Record) -> rusqlite::Result<()> {
    if let Some(mut before) = connection(db, org)?.filter(|before| before.id != record.id) {
        // Work that still runs for it must notice that it is off.
        before.revision = crate::model::new_id();
        db.execute("DELETE FROM erp_connections WHERE org_id = ?1", [org])?;
        park(db, org, &before)?;
    }
    db.execute(
        "DELETE FROM erp_parked_connections WHERE id = ?1",
        [&record.id],
    )?;
    insert(db, "erp_connections", org, record)
}

/// Saves a changed credential together with the connection.
pub fn save_credential(
    db: &mut Connection,
    record: &Record,
    vault: &Vault,
    secret: Option<&str>,
) -> anyhow::Result<()> {
    let tx = db.transaction()?;
    match secret {
        Some(secret) => {
            let (secret, key) = vault.seal(&erp_place(&record.id), secret)?;
            tx.execute(
                "INSERT OR REPLACE INTO erp_credentials (connection_id, secret, key_id)
                 VALUES (?1, ?2, ?3)",
                params![record.id, secret, key],
            )?
        }
        None => tx.execute(
            "DELETE FROM erp_credentials WHERE connection_id = ?1",
            [&record.id],
        )?,
    };
    forget_expiry(&tx, &record.id)?;
    for table in TABLES {
        tx.execute(
            &format!(
                "UPDATE {table} SET approval = ?2, revision = ?3, last_test = ?4 WHERE id = ?1"
            ),
            params![
                record.id,
                record.approval,
                record.revision,
                record.last_test
            ],
        )?;
    }
    Ok(tx.commit()?)
}

/// The saved credential, unless its encryption key is missing.
pub fn credential(
    db: &Connection,
    vault: &Vault,
    connection: &str,
) -> rusqlite::Result<Option<String>> {
    let saved: Option<(String, Option<String>)> = db
        .query_row(
            "SELECT secret, key_id FROM erp_credentials WHERE connection_id = ?1",
            [connection],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    Ok(saved.and_then(|(secret, key)| vault.open(&erp_place(connection), &secret, key.as_deref())))
}

/// Whether a usable credential is saved.
pub fn has_credential(db: &Connection, vault: &Vault, connection: &str) -> rusqlite::Result<bool> {
    Ok(credential(db, vault, connection)?.is_some())
}

/// What the ERP said about the end of the saved credential.
pub struct Expiry {
    pub expires_at: Option<DateTime<Utc>>,
    pub checked_at: DateTime<Utc>,
}

/// The end of the year 9999.
const LAST_DAY: i64 = 253_402_300_799;

pub fn expiry(db: &Connection, id: &str) -> rusqlite::Result<Option<Expiry>> {
    let at = |seconds| DateTime::from_timestamp(seconds, 0);
    db.query_row(
        "SELECT expires_at, checked_at FROM erp_credential_expiry WHERE connection_id = ?1",
        [id],
        |row| {
            Ok(Expiry {
                expires_at: row.get::<_, Option<i64>>(0)?.and_then(at),
                checked_at: at(row.get(1)?).unwrap_or_default(),
            })
        },
    )
    .optional()
}

pub fn set_expiry(db: &Connection, id: &str, expiry: &Expiry) -> rusqlite::Result<()> {
    db.execute(
        "INSERT OR REPLACE INTO erp_credential_expiry (connection_id, expires_at, checked_at)
         VALUES (?1, ?2, ?3)",
        params![
            id,
            // A date that no calendar shows would stop the open issues.
            expiry
                .expires_at
                .map(|at| at.timestamp().clamp(0, LAST_DAY)),
            expiry.checked_at.timestamp()
        ],
    )?;
    Ok(())
}

pub fn forget_expiry(db: &Connection, id: &str) -> rusqlite::Result<()> {
    db.execute(
        "DELETE FROM erp_credential_expiry WHERE connection_id = ?1",
        [id],
    )?;
    Ok(())
}

pub fn set_last_test(db: &Connection, id: &str, result: &str) -> rusqlite::Result<()> {
    for table in TABLES {
        db.execute(
            &format!("UPDATE {table} SET last_test = ?2 WHERE id = ?1"),
            params![id, result],
        )?;
    }
    Ok(())
}

pub fn set_unattended(db: &Connection, id: &str, unattended: bool) -> rusqlite::Result<()> {
    for table in TABLES {
        db.execute(
            &format!("UPDATE {table} SET unattended = ?2 WHERE id = ?1"),
            params![id, unattended],
        )?;
    }
    Ok(())
}

/// Removes one connection with its credential, mappings, bank data and requests. Call it in a
/// transaction.
pub fn remove_connection(db: &Connection, org: &str, id: &str) -> rusqlite::Result<()> {
    super::bank::storage::forget(db, org, id)?;
    super::live::forget(db, id)?;
    super::link::storage::clear_work(db, id)?;
    for table in ["erp_credentials", "erp_credential_expiry", "erp_mappings"] {
        db.execute(
            &format!("DELETE FROM {table} WHERE connection_id = ?1"),
            [id],
        )?;
    }
    for table in TABLES {
        db.execute(&format!("DELETE FROM {table} WHERE id = ?1"), [id])?;
    }
    Ok(())
}

/// Removes all connections of the organization. The caller provides the transaction.
pub fn remove(tx: &rusqlite::Transaction<'_>, org: &str) -> rusqlite::Result<()> {
    for record in connections(tx, org)? {
        remove_connection(tx, org, &record.id)?;
    }
    Ok(())
}

/// What a mapping belongs to.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Subject {
    Vendor,
    Tag,
}

impl Subject {
    fn key(self) -> &'static str {
        match self {
            Self::Vendor => "vendor",
            Self::Tag => "tag",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Target {
    pub id: String,
    pub label: String,
    pub detail: Option<String>,
    /// The tag's group when the mapping was saved.
    #[serde(skip)]
    pub group: Option<String>,
}

/// The mappings of a connection for its current company, by vendor or tag ID.
pub fn mappings(
    db: &Connection,
    connection: &Record,
    subject: Subject,
) -> rusqlite::Result<HashMap<String, Target>> {
    db.prepare(
        "SELECT local_id, target_id, label, detail, group_id FROM erp_mappings
         WHERE connection_id = ?1 AND company = ?2 AND kind = ?3",
    )?
    .query_map(
        params![connection.id, connection.company, subject.key()],
        |row| {
            Ok((
                row.get(0)?,
                Target {
                    id: row.get(1)?,
                    label: row.get(2)?,
                    detail: row.get(3)?,
                    group: row.get(4)?,
                },
            ))
        },
    )?
    .collect()
}

pub fn save_mapping(
    db: &Connection,
    connection: &Record,
    subject: Subject,
    local: &str,
    target: Option<&Target>,
) -> rusqlite::Result<()> {
    let key = subject.key();
    if matches!(subject, Subject::Vendor) {
        // Another link starts its sync again.
        db.execute(
            "DELETE FROM erp_vendor_sync WHERE connection = ?1 AND company = ?2 AND vendor = ?3
             AND (?4 IS NULL OR record <> ?4)",
            params![
                connection.id,
                connection.company,
                local,
                target.map(|target| &target.id)
            ],
        )?;
    }
    match target {
        Some(target) => db.execute(
            "INSERT OR REPLACE INTO erp_mappings
             (connection_id, company, kind, local_id, group_id, target_id, label, detail)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                connection.id,
                connection.company,
                key,
                local,
                target.group,
                target.id,
                target.label,
                target.detail
            ],
        )?,
        None => db.execute(
            "DELETE FROM erp_mappings
             WHERE connection_id = ?1 AND company = ?2 AND kind = ?3 AND local_id = ?4",
            params![connection.id, connection.company, key, local],
        )?,
    };
    Ok(())
}

/// A company in the ERP of one connection.
pub type Place = (String, String);

/// The ERP record of a vendor in each company that one of the organization's connections was used for.
pub fn vendor_targets(
    db: &Connection,
    org: &str,
    vendor: &str,
) -> rusqlite::Result<BTreeMap<Place, Target>> {
    let mut found = BTreeMap::new();
    for connection in connections(db, org)? {
        let mut query = db.prepare(
            "SELECT company, target_id, label, detail FROM erp_mappings
             WHERE connection_id = ?1 AND kind = 'vendor' AND local_id = ?2",
        )?;
        let rows = query.query_map([&connection.id, vendor], |row| {
            Ok((
                (connection.id.clone(), row.get(0)?),
                Target {
                    id: row.get(1)?,
                    label: row.get(2)?,
                    detail: row.get(3)?,
                    group: None,
                },
            ))
        })?;
        for row in rows {
            let (place, target) = row?;
            found.insert(place, target);
        }
    }
    Ok(found)
}

/// Moves the mappings of a merged vendor. If both vendors have one for a company, the duplicate's only
/// counts for the places in `replace`. Call it in a transaction.
pub fn move_vendor(
    db: &Connection,
    org: &str,
    from: &str,
    to: &str,
    replace: &[Place],
) -> rusqlite::Result<()> {
    const MINE: &str = "connection_id = ?1 AND kind = 'vendor' AND local_id = ?2";
    for (connection, company) in replace {
        db.execute(
            &format!("DELETE FROM erp_mappings WHERE {MINE} AND company = ?3"),
            [connection, to, company],
        )?;
    }
    for connection in connections(db, org)? {
        db.execute(
            &format!("UPDATE OR IGNORE erp_mappings SET local_id = ?3 WHERE {MINE}"),
            [&connection.id, from, to],
        )?;
        db.execute(
            &format!("DELETE FROM erp_mappings WHERE {MINE}"),
            [&connection.id, from],
        )?;
    }
    Ok(())
}

/// Disables every connection of an adapter that an organization uninstalled and deletes the credentials. The
/// connection ID and mappings stay, because the ERP is still the same one if the adapter returns.
/// Call it in a transaction.
pub fn forget_package(db: &Connection, org: &str, package: &str) -> rusqlite::Result<()> {
    for table in TABLES {
        for saved in ["erp_credentials", "erp_credential_expiry"] {
            db.execute(
                &format!(
                    "DELETE FROM {saved} WHERE connection_id IN
                     (SELECT id FROM {table} WHERE org_id = ?1 AND package = ?2)"
                ),
                [org, package],
            )?;
        }
        db.execute(
            &format!(
                "UPDATE {table} SET approval = NULL, last_test = NULL,
                     revision = lower(hex(randomblob(16)))
                 WHERE org_id = ?1 AND package = ?2"
            ),
            [org, package],
        )?;
    }
    Ok(())
}
