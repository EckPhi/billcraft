//! ERP connections and their credentials. They stay out of the application state, so listings
//! and portable backups never contain them.
use rusqlite::{params, Connection, OptionalExtension};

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
        last_test TEXT
    );
    CREATE TABLE IF NOT EXISTS erp_credentials (
        connection_id TEXT PRIMARY KEY NOT NULL, secret TEXT NOT NULL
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
}

pub fn connection(db: &Connection, org: &str) -> rusqlite::Result<Option<Record>> {
    db.query_row(
        "SELECT id, package, origin, company, approval, revision, last_test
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
            })
        },
    )
    .optional()
}

/// Saves the organization's connection. The credential of another connection ID is deleted.
pub fn save(db: &mut Connection, org: &str, record: &Record) -> rusqlite::Result<()> {
    let tx = db.transaction()?;
    tx.execute(
        "DELETE FROM erp_credentials WHERE connection_id IN
         (SELECT id FROM erp_connections WHERE org_id = ?1 AND id <> ?2)",
        params![org, record.id],
    )?;
    tx.execute(
        "INSERT OR REPLACE INTO erp_connections
         (org_id, id, package, origin, company, approval, revision, last_test)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            org,
            record.id,
            record.package,
            record.origin,
            record.company,
            record.approval,
            record.revision,
            record.last_test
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

/// Removes the organization's connection and credential. The caller provides the transaction.
pub fn remove(tx: &rusqlite::Transaction<'_>, org: &str) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM erp_credentials WHERE connection_id IN
         (SELECT id FROM erp_connections WHERE org_id = ?1)",
        [org],
    )?;
    tx.execute("DELETE FROM erp_connections WHERE org_id = ?1", [org])?;
    Ok(())
}

/// Disables every connection of an uninstalled adapter and deletes the credentials. The
/// connection ID stays, because the ERP is still the same one if the adapter returns.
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
