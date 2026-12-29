//! ERP connections and their credentials. They stay out of the application state, so listings
//! and portable backups never contain them.
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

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
    CREATE TABLE IF NOT EXISTS erp_credentials (
        connection_id TEXT PRIMARY KEY NOT NULL, secret TEXT NOT NULL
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
}

/// Adds columns that older installations do not have.
pub fn migrate(db: &Connection) -> rusqlite::Result<()> {
    for (table, column) in [
        ("erp_connections", "unattended"),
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

pub fn connection(db: &Connection, org: &str) -> rusqlite::Result<Option<Record>> {
    db.query_row(
        "SELECT id, package, origin, company, approval, revision, last_test, unattended
         FROM erp_connections WHERE org_id = ?1",
        [org],
        |row| {
            Ok(Record {
                id: row.get(0)?,
                package: row.get(1)?,
                origin: row.get(2)?,
                company: row.get(3)?,
                approval: row.get(4)?,
                revision: row.get(5)?,
                last_test: row.get(6)?,
                unattended: row.get(7)?,
            })
        },
    )
    .optional()
}

/// Saves the organization's connection. The credential, mappings and bank data of another connection
/// ID are deleted.
pub fn save(db: &mut Connection, org: &str, record: &Record) -> rusqlite::Result<()> {
    let tx = db.transaction()?;
    super::bank::storage::forget(&tx, org, Some(&record.id))?;
    tx.execute(
        "DELETE FROM erp_credentials WHERE connection_id IN
         (SELECT id FROM erp_connections WHERE org_id = ?1 AND id <> ?2)",
        params![org, record.id],
    )?;
    tx.execute(
        "DELETE FROM erp_mappings WHERE connection_id IN
         (SELECT id FROM erp_connections WHERE org_id = ?1 AND id <> ?2)",
        params![org, record.id],
    )?;
    tx.execute(
        "INSERT OR REPLACE INTO erp_connections
         (org_id, id, package, origin, company, approval, revision, last_test, unattended)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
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
    tx.commit()
}

/// Saves a changed credential together with the connection.
pub fn save_credential(
    db: &mut Connection,
    org: &str,
    record: &Record,
    secret: Option<&str>,
) -> rusqlite::Result<()> {
    let tx = db.transaction()?;
    match secret {
        Some(secret) => tx.execute(
            "INSERT OR REPLACE INTO erp_credentials (connection_id, secret) VALUES (?1, ?2)",
            params![record.id, secret],
        )?,
        None => tx.execute(
            "DELETE FROM erp_credentials WHERE connection_id = ?1",
            [&record.id],
        )?,
    };
    tx.execute(
        "UPDATE erp_connections SET approval = ?2, revision = ?3, last_test = ?4 WHERE org_id = ?1",
        params![org, record.approval, record.revision, record.last_test],
    )?;
    tx.commit()
}

pub fn credential(db: &Connection, connection: &str) -> rusqlite::Result<Option<String>> {
    db.query_row(
        "SELECT secret FROM erp_credentials WHERE connection_id = ?1",
        [connection],
        |row| row.get(0),
    )
    .optional()
}

/// Whether a credential is saved, without reading it.
pub fn has_credential(db: &Connection, connection: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM erp_credentials WHERE connection_id = ?1)",
        [connection],
        |row| row.get(0),
    )
}

/// Removes the organization's connection, credential, mappings and bank data. The caller provides the transaction.
pub fn remove(tx: &rusqlite::Transaction<'_>, org: &str) -> rusqlite::Result<()> {
    super::bank::storage::forget(tx, org, None)?;
    tx.execute(
        "DELETE FROM erp_credentials WHERE connection_id IN
         (SELECT id FROM erp_connections WHERE org_id = ?1)",
        [org],
    )?;
    tx.execute(
        "DELETE FROM erp_mappings WHERE connection_id IN
         (SELECT id FROM erp_connections WHERE org_id = ?1)",
        [org],
    )?;
    tx.execute("DELETE FROM erp_connections WHERE org_id = ?1", [org])?;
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

/// Disables every connection of an uninstalled adapter and deletes the credentials. The
/// connection ID and mappings stay, because the ERP is still the same one if the adapter returns.
pub fn forget_package(db: &mut Connection, package: &str) -> rusqlite::Result<()> {
    let tx = db.transaction()?;
    tx.execute(
        "DELETE FROM erp_credentials WHERE connection_id IN
         (SELECT id FROM erp_connections WHERE package = ?1)",
        [package],
    )?;
    tx.execute(
        "UPDATE erp_connections SET approval = NULL, last_test = NULL,
             revision = lower(hex(randomblob(16)))
         WHERE package = ?1",
        [package],
    )?;
    tx.commit()
}
