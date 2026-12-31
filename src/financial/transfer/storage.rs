use super::{Candidate, Job, Phase};
use crate::financial::storage::USED;
use rusqlite::{params, Connection, OptionalExtension, Row};

pub const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS erp_transfer_previews (
        token TEXT PRIMARY KEY NOT NULL, org TEXT NOT NULL, document TEXT NOT NULL, expires INTEGER NOT NULL,
        candidate TEXT NOT NULL, job TEXT
    );
    CREATE INDEX IF NOT EXISTS erp_preview_expiry ON erp_transfer_previews(expires);
    CREATE TABLE IF NOT EXISTS erp_transfers (
        id TEXT PRIMARY KEY NOT NULL, org TEXT NOT NULL, document TEXT NOT NULL,
        connection TEXT NOT NULL, company TEXT NOT NULL, data TEXT NOT NULL,
        active INTEGER NOT NULL, protected INTEGER NOT NULL,
        due INTEGER, in_flight INTEGER NOT NULL DEFAULT 0,
        -- Lower numbers go first.
        priority INTEGER NOT NULL DEFAULT 0
    );
    CREATE UNIQUE INDEX IF NOT EXISTS erp_active_document
        ON erp_transfers(org, document, connection) WHERE active = 1;
    CREATE INDEX IF NOT EXISTS erp_transfer_document ON erp_transfers(org, document, connection);
    CREATE INDEX IF NOT EXISTS erp_transfer_due ON erp_transfers(due) WHERE due IS NOT NULL;
    CREATE TABLE IF NOT EXISTS erp_transfer_cooldowns (
        connection TEXT PRIMARY KEY NOT NULL, org TEXT NOT NULL, until INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS erp_transfer_requests (
        job TEXT NOT NULL REFERENCES erp_transfers(id) ON DELETE CASCADE,
        step TEXT NOT NULL, request TEXT NOT NULL, PRIMARY KEY(job, step)
    );
";

fn encode<T: serde::Serialize>(value: &T) -> rusqlite::Result<String> {
    serde_json::to_string(value)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))
}

fn decode<T: serde::de::DeserializeOwned>(row: &Row<'_>, column: usize) -> rusqlite::Result<T> {
    serde_json::from_str(row.get_ref(column)?.as_str()?).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(column, rusqlite::types::Type::Text, error.into())
    })
}

pub(in crate::financial) fn save_preview(
    db: &Connection,
    org: &str,
    token: &str,
    expires: i64,
    data: &Candidate,
) -> rusqlite::Result<()> {
    db.execute(
        "INSERT INTO erp_transfer_previews(token, org, document, expires, candidate) VALUES(?1, ?2, ?3, ?4, ?5)",
        params![token, org, data.draft.document, expires, encode(data)?],
    )?;
    Ok(())
}

pub(in crate::financial) fn expire_previews(db: &Connection, now: i64) -> rusqlite::Result<()> {
    db.execute(
        "DELETE FROM erp_transfer_previews WHERE expires <= ?1",
        [now],
    )?;
    Ok(())
}

pub(super) fn preview(
    db: &Connection,
    org: &str,
    token: &str,
    now: i64,
) -> rusqlite::Result<Option<(Candidate, Option<String>)>> {
    db.query_row(
        "SELECT candidate, job FROM erp_transfer_previews
         WHERE org=?1 AND token=?2 AND expires>?3",
        params![org, token, now],
        |row| Ok((decode(row, 0)?, row.get(1)?)),
    )
    .optional()
}

pub(super) fn accept_preview(db: &Connection, token: &str, job: &str) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE erp_transfer_previews SET job=?1 WHERE token=?2",
        params![job, token],
    )?;
    Ok(())
}

fn read_job(row: &Row<'_>) -> rusqlite::Result<Job> {
    let mut job: Job = decode(row, 0)?;
    job.due = row.get(2)?;
    if row.get::<_, bool>(1)? {
        job.uncertain = true;
    }
    Ok(job)
}

pub(super) fn by_id(db: &Connection, org: &str, id: &str) -> rusqlite::Result<Option<Job>> {
    db.query_row(
        "SELECT data, in_flight, due FROM erp_transfers WHERE org=?1 AND id=?2",
        params![org, id],
        read_job,
    )
    .optional()
}

pub(super) fn for_document(
    db: &Connection,
    org: &str,
    document: &str,
    connection: Option<&str>,
    company: Option<&str>,
) -> rusqlite::Result<Option<Job>> {
    db.query_row(
        "SELECT data, in_flight, due FROM erp_transfers
         WHERE org=?1 AND document=?2
           AND (?3 IS NULL OR connection=?3) AND (active OR ?4 IS NULL OR company=?4)
         ORDER BY active DESC, rowid DESC LIMIT 1",
        params![org, document, connection, company],
        read_job,
    )
    .optional()
}

/// The last transfer of the invoice that went through none of these connections.
pub(super) fn previous(
    db: &Connection,
    org: &str,
    document: &str,
    without: &[&str],
) -> rusqlite::Result<Option<Job>> {
    db.query_row(
        "SELECT data, in_flight, due FROM erp_transfers
         WHERE org=?1 AND document=?2 AND connection NOT IN (SELECT value FROM json_each(?3))
         ORDER BY active DESC, rowid DESC LIMIT 1",
        params![org, document, serde_json::json!(without).to_string()],
        read_job,
    )
    .optional()
}

fn jobs(
    db: &Connection,
    filter: &str,
    params: impl rusqlite::Params,
) -> rusqlite::Result<Vec<Job>> {
    db.prepare(&format!(
        "SELECT data, in_flight, due FROM erp_transfers t WHERE {filter} ORDER BY rowid"
    ))?
    .query_map(params, read_job)?
    .collect()
}

pub(super) fn active_jobs(db: &Connection, org: &str) -> rusqlite::Result<Vec<Job>> {
    jobs(db, "org=?1 AND active", [org])
}

pub(in crate::financial) fn active(
    db: &Connection,
    scope: &super::Scope,
    document: &str,
) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM erp_transfers
         WHERE org=?1 AND document=?2 AND connection=?3 AND active)",
        params![scope.organization, document, scope.connection],
        |row| row.get(0),
    )
}

/// The latest transfer of each invoice to this ERP company.
pub(in crate::financial) fn latest(
    db: &Connection,
    scope: &super::Scope,
) -> rusqlite::Result<Vec<Job>> {
    jobs(
        db,
        "org=?1 AND connection=?2 AND company=?3 AND rowid IN
         (SELECT max(rowid) FROM erp_transfers WHERE org=?1 AND connection=?2 AND company=?3
          GROUP BY document)",
        params![scope.organization, scope.connection, scope.company],
    )
}

/// Every transfer that created an ERP record, oldest first.
pub(in crate::financial) fn with_record(db: &Connection) -> rusqlite::Result<Vec<Job>> {
    jobs(
        db,
        "json_extract(data, '$.version') IS NOT NULL AND json_extract(data, '$.phase') <> 'stopped'",
        [],
    )
}

pub(super) fn requests(db: &Connection, job: &str) -> rusqlite::Result<Vec<(String, String)>> {
    db.prepare("SELECT step, request FROM erp_transfer_requests WHERE job=?1")?
        .query_map([job], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect()
}

pub(super) fn save_request(
    db: &Connection,
    job: &str,
    step: &str,
    request: &str,
) -> rusqlite::Result<()> {
    db.execute(
        "INSERT INTO erp_transfer_requests(job, step, request) VALUES(?1, ?2, ?3)",
        params![job, step, request],
    )?;
    Ok(())
}

pub(in crate::financial) fn insert(db: &Connection, job: &Job) -> rusqlite::Result<()> {
    let scope = job.scope();
    db.execute(
        "INSERT INTO erp_transfers(id, org, document, connection, company, data, active, protected, due, priority)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, ?7, ?8, ?9)",
        params![
            job.id,
            scope.organization,
            job.document(),
            scope.connection,
            scope.company,
            encode(job)?,
            job.protects_removal(),
            job.due,
            job.origin as i64
        ],
    )?;
    crate::financial::link::storage::settle(db, &scope.connection, job.document())?;
    Ok(())
}

pub(super) fn update(db: &Connection, job: &Job) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE erp_transfers SET data=?2, active=?3, protected=?4, due=?5, in_flight=0 WHERE id=?1 AND active",
        params![job.id, encode(job)?, job.phase.active(), job.protects_removal(), job.due],
    )?;
    Ok(())
}

pub(super) fn has_draft_request(db: &Connection, job: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM erp_transfer_requests WHERE job=?1 AND step='draft')",
        [job],
        |row| row.get(0),
    )
}

pub(super) fn finish(
    db: &mut Connection,
    job: &mut Job,
    cooldown: Option<i64>,
    wrote: bool,
) -> rusqlite::Result<()> {
    let tx = db.transaction()?;
    if let Some(until) = cooldown {
        cool_down(&tx, job.scope(), until)?;
    }
    update(&tx, job)?;
    crate::financial::link::after_step(&tx, job, wrote)?;
    tx.commit()
}

pub(in crate::financial) fn cool_down(
    db: &Connection,
    scope: &super::Scope,
    until: i64,
) -> rusqlite::Result<()> {
    db.execute(
        "INSERT INTO erp_transfer_cooldowns(connection, org, until) VALUES(?1, ?2, ?3)
         ON CONFLICT(connection) DO UPDATE SET until=max(until, excluded.until)",
        params![scope.connection, scope.organization, until],
    )?;
    Ok(())
}

/// Enabled connections that may contact the ERP now, each with its organization.
pub(in crate::financial) fn idle(
    db: &Connection,
    now: i64,
) -> rusqlite::Result<Vec<(String, String)>> {
    db.prepare(&format!(
        "SELECT c.org_id, c.id FROM {USED} c WHERE c.approval IS NOT NULL
           AND NOT EXISTS (SELECT 1 FROM erp_transfer_cooldowns wait
                           WHERE wait.connection=c.id AND wait.until>?1)
         ORDER BY c.org_id"
    ))?
    .query_map([now], |row| Ok((row.get(0)?, row.get(1)?)))?
    .collect()
}

pub(super) fn retry_original(db: &mut Connection, job: &mut Job) -> rusqlite::Result<()> {
    let tx = db.transaction()?;
    if !job.uncertain {
        if let Some(super::Request::AttachOriginal {
            idempotency_key, ..
        }) = &mut job.original
        {
            tx.execute(
                "DELETE FROM erp_transfer_requests WHERE job=?1 AND step='original'",
                [&job.id],
            )?;
            *idempotency_key = uuid::Uuid::new_v4().to_string();
        }
    }
    update(&tx, job)?;
    tx.commit()
}

pub(super) fn schedule(db: &Connection, job: &Job) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE erp_transfers SET due=?2 WHERE id=?1",
        params![job.id, job.due],
    )?;
    Ok(())
}

pub(super) fn due(db: &Connection, now: i64) -> rusqlite::Result<Vec<Job>> {
    let mut statement = db.prepare(
        &format!("SELECT data, in_flight, due FROM (
           SELECT t.data, t.in_flight, t.due, t.rowid AS position,
                  row_number() OVER (PARTITION BY t.connection ORDER BY t.priority, t.due, t.rowid) AS turn
           FROM erp_transfers t
           JOIN {USED} c ON c.org_id=t.org AND c.id=t.connection AND c.company=t.company
           WHERE t.due<=?1 AND c.approval IS NOT NULL
             AND NOT EXISTS (SELECT 1 FROM erp_transfer_cooldowns wait
                             WHERE wait.connection=t.connection AND wait.until>?1)
         ) WHERE turn=1 ORDER BY due, position"),
    )?;
    let rows = statement.query_map([now], read_job)?;
    rows.collect()
}

#[derive(Debug)]
pub(super) struct ChangedRequest;

impl std::fmt::Display for ChangedRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("The ERP adapter changed the saved request")
    }
}

impl std::error::Error for ChangedRequest {}

/// Save the exact approved wire request and mark the outcome unknown before sending.
pub(super) fn dispatch(
    db: &mut Connection,
    job: &str,
    phase: Phase,
    request: &super::super::transport::WriteRequest<'_>,
) -> anyhow::Result<()> {
    let tx = db.transaction()?;
    let step = phase.step();
    let data = encode(request)?;
    let saved: Option<String> = tx
        .query_row(
            "SELECT request FROM erp_transfer_requests WHERE job=?1 AND step=?2",
            params![job, step],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(saved) = saved {
        if saved != data {
            return Err(ChangedRequest.into());
        }
    } else {
        tx.execute(
            "INSERT INTO erp_transfer_requests(job, step, request) VALUES(?1, ?2, ?3)",
            params![job, step, data],
        )?;
    }
    anyhow::ensure!(
        tx.execute(
            "UPDATE erp_transfers SET in_flight=1 WHERE id=?1 AND active",
            [job]
        )? == 1
    );
    tx.commit()?;
    Ok(())
}

/// Fails while a transfer of this connection is not finished.
pub(in crate::financial) fn guard_connection(
    db: &Connection,
    connection: &str,
) -> anyhow::Result<()> {
    let active: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM erp_transfers WHERE connection=?1 AND active)",
        [connection],
        |row| row.get(0),
    )?;
    if active {
        return Err(super::PendingTransfer.into());
    }
    Ok(())
}

/// Fails while the ERP may still get this invoice.
fn guard_removal(db: &Connection, org: &str, document: &str) -> anyhow::Result<()> {
    let active: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM erp_transfers WHERE org=?1
         AND document=?2 AND (protected OR in_flight))",
        params![org, document],
        |row| row.get(0),
    )?;
    if active {
        return Err(super::PendingTransfer.into());
    }
    Ok(())
}

pub(crate) fn remove_document(db: &Connection, org: &str, document: &str) -> anyhow::Result<()> {
    guard_removal(db, org, document)?;
    db.execute(
        "DELETE FROM erp_transfer_requests WHERE job IN
         (SELECT id FROM erp_transfers WHERE org=?1 AND document=?2)",
        params![org, document],
    )?;
    db.execute(
        "DELETE FROM erp_transfer_previews WHERE org=?1 AND document=?2",
        params![org, document],
    )?;
    db.execute(
        "DELETE FROM erp_transfers WHERE org=?1 AND document=?2",
        params![org, document],
    )?;
    crate::financial::link::storage::remove_document(db, org, document)?;
    crate::financial::live::forget_found_in(db, org)?;
    Ok(())
}

pub(crate) fn remove_org(db: &Connection, org: &str) -> rusqlite::Result<()> {
    db.execute("DELETE FROM erp_transfer_cooldowns WHERE org=?1", [org])?;
    db.execute("DELETE FROM erp_transfer_previews WHERE org=?1", [org])?;
    db.execute("DELETE FROM erp_transfer_requests WHERE job IN (SELECT id FROM erp_transfers WHERE org=?1)", [org])?;
    db.execute("DELETE FROM erp_transfers WHERE org=?1", [org])?;
    crate::financial::link::storage::remove_org(db, org)
}
