//! Links between invoices and ERP records, invoices that wait for an unattended sync, and the
//! review of a backfill. A link outlives its invoice, so the ERP record stays known.
use super::{Link, State};
use crate::financial::contract::Scope;
use crate::financial::notify::SPACING;
use crate::financial::storage::USED;
use crate::financial::transfer::now;
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde_json::Value;

const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS erp_links (
        org TEXT NOT NULL, document TEXT NOT NULL,
        connection TEXT NOT NULL, company TEXT NOT NULL,
        record TEXT NOT NULL, data TEXT NOT NULL,
        -- An untouched draft, which an unattended sync may update.
        open INTEGER NOT NULL,
        next_check INTEGER,
        -- Counts the ERP's notifications, and which of them a check has answered.
        changes INTEGER NOT NULL DEFAULT 0,
        seen INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (org, document, connection, company)
    );
    CREATE INDEX IF NOT EXISTS erp_link_record ON erp_links(connection, company, record);
    CREATE INDEX IF NOT EXISTS erp_link_check ON erp_links(connection, next_check);
    CREATE TABLE IF NOT EXISTS erp_queue (
        connection TEXT NOT NULL, org TEXT NOT NULL, document TEXT NOT NULL,
        ready INTEGER NOT NULL DEFAULT 0,
        -- The state of the invoice that a person has to look at first, and the reason.
        hold_stamp TEXT, hold TEXT,
        PRIMARY KEY (connection, document)
    );
    CREATE TABLE IF NOT EXISTS erp_backfills (
        connection TEXT PRIMARY KEY NOT NULL, org TEXT NOT NULL, id TEXT NOT NULL,
        company TEXT NOT NULL,
        start TEXT, sent INTEGER NOT NULL DEFAULT 0
    );
    CREATE TABLE IF NOT EXISTS erp_backfill_rows (
        connection TEXT NOT NULL, org TEXT NOT NULL, document TEXT NOT NULL,
        -- Identifies the result that a person saw. Missing until the invoice is checked.
        token TEXT, data TEXT,
        PRIMARY KEY (connection, document)
    );
";

/// What waits for a connection.
const WORK: [&str; 3] = ["erp_queue", "erp_backfill_rows", "erp_backfills"];

/// Creates the tables, and links the invoices that earlier versions already sent.
pub(crate) fn migrate(db: &Connection) -> anyhow::Result<()> {
    let exists: bool = db.query_row(
        "SELECT count(*) > 0 FROM sqlite_master WHERE type = 'table' AND name = 'erp_links'",
        [],
        |row| row.get(0),
    )?;
    // Earlier versions had one queue and one review for each organization.
    let shared: bool = db.query_row(
        "SELECT count(*) > 0 FROM sqlite_master WHERE type = 'table' AND name = 'erp_queue'
         AND NOT EXISTS (SELECT 1 FROM pragma_table_info('erp_queue') WHERE name = 'connection')",
        [],
        |row| row.get(0),
    )?;
    if shared {
        for table in WORK {
            db.execute_batch(&format!("ALTER TABLE {table} RENAME TO old_{table};"))?;
        }
    }
    db.execute_batch(SCHEMA)?;
    if shared {
        db.execute_batch(
            "INSERT INTO erp_queue(connection, org, document, ready, hold_stamp, hold)
                 SELECT c.id, w.org, w.document, w.ready, w.hold_stamp, w.hold
                 FROM old_erp_queue w JOIN erp_connections c ON c.org_id=w.org ORDER BY w.rowid;
             INSERT INTO erp_backfills(connection, org, id, company, start, sent)
                 SELECT connection, org, id, company, start, sent FROM old_erp_backfills;
             INSERT INTO erp_backfill_rows(connection, org, document, token, data)
                 SELECT b.connection, w.org, w.document, w.token, w.data
                 FROM old_erp_backfill_rows w JOIN old_erp_backfills b ON b.org=w.org ORDER BY w.rowid;",
        )?;
        for table in WORK {
            db.execute_batch(&format!("DROP TABLE old_{table};"))?;
        }
    }
    if !exists {
        for job in super::super::transfer::storage::with_record(db)? {
            if let Some(link) = Link::sent(&job) {
                save(db, job.scope(), &link, Some(0))?;
            }
        }
    }
    Ok(())
}

fn encode<T: serde::Serialize>(value: &T) -> rusqlite::Result<String> {
    serde_json::to_string(value)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))
}

fn decode<T: serde::de::DeserializeOwned>(row: &Row<'_>, column: usize) -> rusqlite::Result<T> {
    serde_json::from_str(row.get_ref(column)?.as_str()?).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(column, rusqlite::types::Type::Text, error.into())
    })
}

pub(in crate::financial) fn get(
    db: &Connection,
    scope: &Scope,
    document: &str,
) -> rusqlite::Result<Option<Link>> {
    db.query_row(
        "SELECT data FROM erp_links WHERE org=?1 AND document=?2 AND connection=?3 AND company=?4",
        params![
            scope.organization,
            document,
            scope.connection,
            scope.company
        ],
        |row| decode(row, 0),
    )
    .optional()
}

/// Another invoice that already has this ERP record.
pub(in crate::financial) fn owner(
    db: &Connection,
    scope: &Scope,
    record: &str,
    document: &str,
) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM erp_links
         WHERE connection=?1 AND company=?2 AND record=?3 AND document<>?4)",
        params![scope.connection, scope.company, record, document],
        |row| row.get(0),
    )
}

/// The invoice in BillCraft that has this ERP record.
pub(in crate::financial) fn document(
    db: &Connection,
    scope: &Scope,
    record: &str,
) -> rusqlite::Result<Option<String>> {
    db.query_row(
        "SELECT document FROM erp_links
         WHERE org=?1 AND connection=?2 AND company=?3 AND record=?4",
        params![scope.organization, scope.connection, scope.company, record],
        |row| row.get(0),
    )
    .optional()
}

pub(in crate::financial) fn all(
    db: &Connection,
    scope: &Scope,
    only_open: bool,
) -> rusqlite::Result<Vec<Link>> {
    db.prepare(
        "SELECT data FROM erp_links
         WHERE org=?1 AND connection=?2 AND company=?3 AND (open OR NOT ?4) ORDER BY rowid",
    )?
    .query_map(
        params![
            scope.organization,
            scope.connection,
            scope.company,
            only_open
        ],
        |row| decode(row, 0),
    )?
    .collect()
}

/// Saves the link and when to check it next. A notification that no check has answered yet makes
/// that sooner, because what a transfer read can be older.
pub(in crate::financial) fn save(
    db: &Connection,
    scope: &Scope,
    link: &Link,
    next_check: Option<i64>,
) -> rusqlite::Result<()> {
    db.execute(
        "INSERT INTO erp_links(org, document, connection, company, record, data, open, next_check)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT DO UPDATE SET record=excluded.record, data=excluded.data,
             open=excluded.open,
             next_check=CASE WHEN excluded.next_check IS NULL THEN next_check
                 WHEN changes<>seen THEN min(excluded.next_check, ?9)
                 ELSE excluded.next_check END",
        params![
            scope.organization,
            link.document,
            scope.connection,
            scope.company,
            link.record,
            encode(link)?,
            link.state == State::Draft && !link.kept && link.edit.is_none(),
            next_check,
            now() + SPACING
        ],
    )?;
    Ok(())
}

/// Every company with links, mappings or bank accounts that the connection knows.
pub(in crate::financial) fn companies(
    db: &Connection,
    org: &str,
    connection: &str,
) -> rusqlite::Result<Vec<String>> {
    db.prepare(
        "SELECT company FROM erp_links WHERE org=?1 AND connection=?2
         UNION SELECT company FROM erp_mappings WHERE connection_id=?2
         UNION SELECT company FROM erp_bank_accounts WHERE org=?1 AND connection=?2",
    )?
    .query_map([org, connection], |row| row.get(0))?
    .collect()
}

/// Checks these linked records as soon as possible. Also looks again at invoices that were held.
pub(in crate::financial) fn request_checks(
    db: &Connection,
    scope: &Scope,
    document: Option<&str>,
) -> rusqlite::Result<()> {
    db.execute(
        // A new value each time, so a check that is already running notices the request.
        "UPDATE erp_links SET next_check=coalesce(min(next_check, 0), 0)-1
         WHERE org=?1 AND connection=?2 AND company=?3 AND (?4 IS NULL OR document=?4)",
        params![
            scope.organization,
            scope.connection,
            scope.company,
            document
        ],
    )?;
    db.execute(
        "UPDATE erp_queue SET hold_stamp=NULL, hold=NULL
         WHERE connection=?1 AND (?2 IS NULL OR document=?2)",
        params![scope.connection, document],
    )?;
    Ok(())
}

/// Reads all linked invoices again. Unlike a person's request, this does not
/// release anything that was held.
pub(in crate::financial) fn recheck_all(db: &Connection, scope: &Scope) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE erp_links SET next_check=coalesce(min(next_check, 0), 0)-1
         WHERE org=?1 AND connection=?2 AND company=?3",
        params![scope.organization, scope.connection, scope.company],
    )?;
    Ok(())
}

/// Ends the wait of invoices whose last answer was unusable, because a person asked for new data.
/// The bookings are read first, so that a failing invoice cannot hold them up.
pub(in crate::financial) fn recheck_failed(
    db: &Connection,
    scope: &Scope,
    now: i64,
) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE erp_links SET next_check=min(coalesce(next_check, ?4), ?4)
         WHERE org=?1 AND connection=?2 AND company=?3
             AND json_extract(data, '$.problem') IS NOT NULL",
        params![
            scope.organization,
            scope.connection,
            scope.company,
            now + 2 * SPACING
        ],
    )?;
    Ok(())
}

/// The ERP said that this record changed, or its payments did. Like `recheck_all`, but several
/// changes share one read, and a check that waits after an unusable answer keeps waiting. Returns how many invoices are due.
pub(in crate::financial) fn changed(
    db: &Connection,
    scope: &Scope,
    record: &str,
    now: i64,
) -> rusqlite::Result<usize> {
    db.execute(
        // A check that is due may already run. The counter causes another one.
        "UPDATE erp_links
         SET changes=changes+1,
             next_check=CASE WHEN next_check<=?5 THEN next_check
             ELSE min(coalesce(next_check, ?5+?6),
                      max(?5, coalesce(json_extract(data, '$.checked_at'), 0)+?6)) END
         WHERE org=?1 AND connection=?2 AND company=?3 AND record=?4
             AND (next_check<=?5 OR json_extract(data, '$.problem') IS NULL)",
        params![
            scope.organization,
            scope.connection,
            scope.company,
            record,
            now,
            SPACING
        ],
    )
}

/// Tells a check apart from what was requested or reported while it ran.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::financial) struct Due {
    at: i64,
    changes: i64,
}

fn due(row: &Row<'_>) -> rusqlite::Result<Due> {
    Ok(Due {
        at: row.get("next_check")?,
        changes: row.get("changes")?,
    })
}

pub(in crate::financial) fn due_check(
    db: &Connection,
    scope: &Scope,
    now: i64,
) -> rusqlite::Result<Option<(String, Due)>> {
    db.query_row(
        "SELECT document, next_check, changes FROM erp_links
         WHERE org=?1 AND connection=?2 AND company=?3 AND next_check<=?4
         ORDER BY next_check LIMIT 1",
        params![scope.organization, scope.connection, scope.company, now],
        |row| Ok((row.get(0)?, due(row)?)),
    )
    .optional()
}

/// Saves the result of the check that was `due`. If a person asked for another one in the
/// meantime, it stays due, because this answer may be older than the request.
pub(in crate::financial) fn save_checked(
    db: &Connection,
    scope: &Scope,
    link: &Link,
    before: Due,
    next_check: i64,
) -> rusqlite::Result<()> {
    let current: Due = db.query_row(
        "SELECT coalesce(next_check, 0) AS next_check, changes FROM erp_links WHERE org=?1 AND document=?2 AND connection=?3 AND company=?4",
        params![
            scope.organization,
            link.document,
            scope.connection,
            scope.company
        ],
        due,
    )?;
    // An unusable answer needs its pause, whatever the ERP says.
    let seen = match link.problem {
        Some(_) => current.changes,
        None => before.changes,
    };
    db.execute(
        "UPDATE erp_links SET seen=?5 WHERE org=?1 AND document=?2 AND connection=?3 AND company=?4",
        params![
            scope.organization,
            link.document,
            scope.connection,
            scope.company,
            seen
        ],
    )?;
    save(
        db,
        scope,
        link,
        (current.at == before.at).then_some(next_check),
    )
}

/// Queues a newly accepted invoice for every connection of the organization that syncs unattended.
pub(crate) fn enqueue(db: &Connection, org: &str, document: &str) -> rusqlite::Result<()> {
    db.execute(
        &format!(
            "INSERT INTO erp_queue(connection, org, document)
         SELECT id, org_id, ?2 FROM {USED} WHERE org_id=?1 AND unattended
         ON CONFLICT DO UPDATE SET hold_stamp=NULL, hold=NULL"
        ),
        params![org, document],
    )?;
    Ok(())
}

/// Queues an invoice again for the connection that did not get it.
pub(in crate::financial) fn requeue(
    db: &Connection,
    connection: &str,
    document: &str,
) -> rusqlite::Result<()> {
    db.execute(
        &format!(
            "INSERT INTO erp_queue(connection, org, document)
         SELECT id, org_id, ?2 FROM {USED} WHERE id=?1 AND unattended
         ON CONFLICT DO UPDATE SET hold_stamp=NULL, hold=NULL"
        ),
        params![connection, document],
    )?;
    Ok(())
}

pub(in crate::financial) struct Waiting {
    pub document: String,
    pub ready: bool,
    pub hold_stamp: Option<String>,
    pub hold: Option<Value>,
}

pub(in crate::financial) fn waiting(
    db: &Connection,
    connection: &str,
) -> rusqlite::Result<Vec<Waiting>> {
    db.prepare(
        "SELECT document, ready, hold_stamp, hold FROM erp_queue WHERE connection=?1 ORDER BY rowid",
    )?
    .query_map([connection], |row| {
        Ok(Waiting {
            document: row.get(0)?,
            ready: row.get(1)?,
            hold_stamp: row.get(2)?,
            hold: match row.get_ref(3)? {
                rusqlite::types::ValueRef::Null => None,
                _ => Some(decode(row, 3)?),
            },
        })
    })?
    .collect()
}

pub(in crate::financial) fn set_ready(
    db: &Connection,
    connection: &str,
    document: &str,
    ready: bool,
) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE erp_queue SET ready=?3 WHERE connection=?1 AND document=?2",
        params![connection, document, ready],
    )?;
    Ok(())
}

pub(in crate::financial) fn next_ready(
    db: &Connection,
    connection: &str,
) -> rusqlite::Result<Option<String>> {
    db.query_row(
        "SELECT document FROM erp_queue WHERE connection=?1 AND ready ORDER BY rowid LIMIT 1",
        [connection],
        |row| row.get(0),
    )
    .optional()
}

/// Keeps an invoice back until it changes or a person decides.
pub(in crate::financial) fn hold(
    db: &Connection,
    connection: &str,
    document: &str,
    stamp: &str,
    reason: &Value,
) -> rusqlite::Result<()> {
    db.execute(
        &format!(
            "INSERT INTO erp_queue(connection, org, document, ready, hold_stamp, hold)
         SELECT id, org_id, ?2, 0, ?3, ?4 FROM {USED} WHERE id=?1 AND unattended
         ON CONFLICT DO UPDATE SET ready=0, hold_stamp=excluded.hold_stamp, hold=excluded.hold"
        ),
        params![connection, document, stamp, encode(reason)?],
    )?;
    Ok(())
}

/// Earlier versions queued credit notes that no adapter could send. Like other documents from before
/// the opt-in, they need the backfill, where a person sees them.
pub(crate) fn dequeue_credit_notes(db: &Connection) -> rusqlite::Result<()> {
    db.execute(
        "DELETE FROM erp_queue WHERE document IN
         (SELECT id FROM documents WHERE json_extract(data, '$.type') = 'refund')",
        [],
    )?;
    Ok(())
}

/// Takes a document out of the unattended sync. The backfill still offers it.
pub(in crate::financial) fn dequeue(
    db: &Connection,
    connection: &str,
    document: &str,
) -> rusqlite::Result<()> {
    db.execute(
        "DELETE FROM erp_queue WHERE connection=?1 AND document=?2",
        params![connection, document],
    )?;
    Ok(())
}

/// An invoice with a transfer or link needs neither the queue nor the backfill.
pub(in crate::financial) fn settle(
    db: &Connection,
    connection: &str,
    document: &str,
) -> rusqlite::Result<()> {
    for table in ["erp_queue", "erp_backfill_rows"] {
        db.execute(
            &format!("DELETE FROM {table} WHERE connection=?1 AND document=?2"),
            params![connection, document],
        )?;
    }
    Ok(())
}

/// Forgets waiting invoices and the backfill review, which belong to the connection's ERP company.
pub(in crate::financial) fn clear_work(db: &Connection, connection: &str) -> rusqlite::Result<()> {
    for table in WORK {
        db.execute(
            &format!("DELETE FROM {table} WHERE connection=?1"),
            [connection],
        )?;
    }
    Ok(())
}

pub(in crate::financial) fn clear_queue(db: &Connection, connection: &str) -> rusqlite::Result<()> {
    db.execute("DELETE FROM erp_queue WHERE connection=?1", [connection])?;
    Ok(())
}

/// Keeps the ERP record of a permanently deleted invoice, without the invoice's values.
pub(in crate::financial) fn remove_document(
    db: &Connection,
    org: &str,
    document: &str,
) -> rusqlite::Result<()> {
    for table in ["erp_queue", "erp_backfill_rows"] {
        db.execute(
            &format!("DELETE FROM {table} WHERE org=?1 AND document=?2"),
            params![org, document],
        )?;
    }
    let links: Vec<(String, String, Link)> = db
        .prepare("SELECT connection, company, data FROM erp_links WHERE org=?1 AND document=?2")?
        .query_map(params![org, document], |row| {
            Ok((row.get(0)?, row.get(1)?, decode(row, 2)?))
        })?
        .collect::<Result<_, _>>()?;
    for (connection, company, mut link) in links {
        link.forget_values();
        let scope = Scope {
            organization: org.to_owned(),
            connection,
            company,
        };
        save(db, &scope, &link, None)?;
    }
    Ok(())
}

pub(in crate::financial) fn remove_org(db: &Connection, org: &str) -> rusqlite::Result<()> {
    for table in WORK {
        db.execute(&format!("DELETE FROM {table} WHERE org=?1"), [org])?;
    }
    db.execute("DELETE FROM erp_links WHERE org=?1", [org])?;
    Ok(())
}

pub(in crate::financial) struct Backfill {
    pub id: String,
    pub start: Option<String>,
    pub sent: u32,
}

pub(in crate::financial) fn backfill(
    db: &Connection,
    scope: &Scope,
) -> rusqlite::Result<Option<Backfill>> {
    db.query_row(
        "SELECT id, start, sent FROM erp_backfills WHERE connection=?1 AND company=?2",
        params![scope.connection, scope.company],
        |row| {
            Ok(Backfill {
                id: row.get(0)?,
                start: row.get(1)?,
                sent: row.get(2)?,
            })
        },
    )
    .optional()
}

pub(in crate::financial) fn create_backfill(
    db: &Connection,
    scope: &Scope,
    id: &str,
    start: Option<&str>,
    documents: &[&str],
) -> rusqlite::Result<()> {
    remove_backfill(db, &scope.connection)?;
    db.execute(
        "INSERT INTO erp_backfills(org, id, connection, company, start) VALUES(?1, ?2, ?3, ?4, ?5)",
        params![
            scope.organization,
            id,
            scope.connection,
            scope.company,
            start
        ],
    )?;
    let mut insert =
        db.prepare("INSERT INTO erp_backfill_rows(connection, org, document) VALUES(?1, ?2, ?3)")?;
    for document in documents {
        insert.execute(params![scope.connection, scope.organization, document])?;
    }
    Ok(())
}

pub(in crate::financial) fn remove_backfill(
    db: &Connection,
    connection: &str,
) -> rusqlite::Result<()> {
    db.execute(
        "DELETE FROM erp_backfill_rows WHERE connection=?1",
        [connection],
    )?;
    db.execute(
        "DELETE FROM erp_backfills WHERE connection=?1",
        [connection],
    )?;
    Ok(())
}

pub(in crate::financial) fn backfill_sent(
    db: &Connection,
    connection: &str,
    count: u32,
) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE erp_backfills SET sent=sent+?2 WHERE connection=?1",
        params![connection, count],
    )?;
    Ok(())
}

pub(in crate::financial) fn unchecked(
    db: &Connection,
    connection: &str,
    limit: u32,
) -> rusqlite::Result<Vec<String>> {
    db.prepare(
        "SELECT document FROM erp_backfill_rows WHERE connection=?1 AND token IS NULL
         ORDER BY rowid LIMIT ?2",
    )?
    .query_map(params![connection, limit], |row| row.get(0))?
    .collect()
}

/// An invoice of the backfill, with the token and data of its result once it is checked.
pub(in crate::financial) type BackfillRow<T> = (String, Option<(String, T)>);

/// Every row of the backfill.
pub(in crate::financial) fn backfill_rows<T: serde::de::DeserializeOwned>(
    db: &Connection,
    connection: &str,
) -> rusqlite::Result<Vec<BackfillRow<T>>> {
    db.prepare(
        "SELECT document, token, data FROM erp_backfill_rows WHERE connection=?1 ORDER BY rowid",
    )?
    .query_map([connection], |row| {
        let token: Option<String> = row.get(1)?;
        let result = token
            .map(|token| Ok::<_, rusqlite::Error>((token, decode(row, 2)?)))
            .transpose()?;
        Ok((row.get(0)?, result))
    })?
    .collect()
}

/// Saves a result, or `None` to check the invoice again.
pub(in crate::financial) fn save_backfill_row<T: serde::Serialize>(
    db: &Connection,
    connection: &str,
    document: &str,
    result: Option<&T>,
) -> rusqlite::Result<()> {
    let token = result.map(|_| uuid::Uuid::new_v4().to_string());
    db.execute(
        "UPDATE erp_backfill_rows SET token=?3, data=?4 WHERE connection=?1 AND document=?2",
        params![connection, document, token, result.map(encode).transpose()?],
    )?;
    Ok(())
}
