//! ERP connections and their credentials. They stay out of the application state, so listings
//! and portable backups never contain them.
use crate::secrets::{erp_place, Vault};
use rusqlite::{params, Connection, OptionalExtension};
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
    super::live::forget(&tx, org, Some(&record.id))?;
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
    tx.execute(
        "UPDATE erp_connections SET approval = ?2, revision = ?3, last_test = ?4 WHERE org_id = ?1",
        params![org, record.approval, record.revision, record.last_test],
    )?;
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

/// Removes the organization's connection, credential, mappings and bank data. The caller provides the transaction.
pub fn remove(tx: &rusqlite::Transaction<'_>, org: &str) -> rusqlite::Result<()> {
    super::bank::storage::forget(tx, org, None)?;
    super::live::forget(tx, org, None)?;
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

/// The ERP record of a vendor in each company that the organization's connection was used for.
pub fn vendor_targets(
    db: &Connection,
    org: &str,
    vendor: &str,
) -> rusqlite::Result<BTreeMap<String, Target>> {
    db.prepare(
        "SELECT company, target_id, label, detail FROM erp_mappings
         WHERE connection_id IN (SELECT id FROM erp_connections WHERE org_id = ?1)
             AND kind = 'vendor' AND local_id = ?2",
    )?
    .query_map([org, vendor], |row| {
        Ok((
            row.get(0)?,
            Target {
                id: row.get(1)?,
                label: row.get(2)?,
                detail: row.get(3)?,
                group: None,
            },
        ))
    })?
    .collect()
}

/// Moves the mappings of a merged vendor. If both vendors have one for a company, the duplicate's only
/// counts for the companies in `replace`. Call it in a transaction.
pub fn move_vendor(
    db: &Connection,
    org: &str,
    from: &str,
    to: &str,
    replace: &[String],
) -> rusqlite::Result<()> {
    const MINE: &str = "connection_id IN (SELECT id FROM erp_connections WHERE org_id = ?1)
         AND kind = 'vendor' AND local_id = ?2";
    for company in replace {
        db.execute(
            &format!("DELETE FROM erp_mappings WHERE {MINE} AND company = ?3"),
            [org, to, company],
        )?;
    }
    db.execute(
        &format!("UPDATE OR IGNORE erp_mappings SET local_id = ?3 WHERE {MINE}"),
        [org, from, to],
    )?;
    db.execute(
        &format!("DELETE FROM erp_mappings WHERE {MINE}"),
        [org, from],
    )?;
    Ok(())
}

/// Disables every connection of an uninstalled adapter and deletes the credentials. The
/// connection ID and mappings stay, because the ERP is still the same one if the adapter returns.
/// Call it in a transaction.
pub fn forget_package(db: &Connection, package: &str) -> rusqlite::Result<()> {
    db.execute(
        "DELETE FROM erp_credentials WHERE connection_id IN
         (SELECT id FROM erp_connections WHERE package = ?1)",
        [package],
    )?;
    db.execute(
        "UPDATE erp_connections SET approval = NULL, last_test = NULL,
             revision = lower(hex(randomblob(16)))
         WHERE package = ?1",
        [package],
    )?;
    Ok(())
}
