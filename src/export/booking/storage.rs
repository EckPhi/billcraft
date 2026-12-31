//! The packages that were exported, with everything needed to repeat or correct them.
use super::Run;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

pub(crate) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS booking_exports (
        org TEXT NOT NULL, destination TEXT NOT NULL, month TEXT NOT NULL,
        revision INTEGER NOT NULL, data TEXT NOT NULL,
        PRIMARY KEY (org, destination, month, revision)
    );
";

/// A package in a backup.
#[derive(Deserialize, Serialize)]
pub(crate) struct Saved {
    org: String,
    destination: String,
    run: Run,
}

fn encode(run: &Run) -> rusqlite::Result<String> {
    serde_json::to_string(run)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))
}

fn decode(text: &str) -> rusqlite::Result<Run> {
    serde_json::from_str(text).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, error.into())
    })
}

/// All packages of the month, the newest last.
pub(super) fn revisions(
    db: &Connection,
    org: &str,
    destination: &str,
    month: &str,
) -> rusqlite::Result<Vec<Run>> {
    db.prepare(
        "SELECT data FROM booking_exports WHERE org=?1 AND destination=?2 AND month=?3
         ORDER BY revision",
    )?
    .query_map([org, destination, month], |row| {
        decode(row.get_ref(0)?.as_str()?)
    })?
    .collect()
}

/// The months with a package, the newest first.
pub(super) fn months(
    db: &Connection,
    org: &str,
    destination: &str,
) -> rusqlite::Result<Vec<String>> {
    db.prepare(
        "SELECT DISTINCT month FROM booking_exports WHERE org=?1 AND destination=?2
         ORDER BY month DESC",
    )?
    .query_map([org, destination], |row| row.get(0))?
    .collect()
}

pub(super) fn save(
    db: &Connection,
    org: &str,
    destination: &str,
    run: &Run,
) -> rusqlite::Result<()> {
    db.execute(
        "INSERT OR REPLACE INTO booking_exports(org, destination, month, revision, data)
         VALUES(?1, ?2, ?3, ?4, ?5)",
        params![
            org,
            destination,
            run.content.month,
            run.revision,
            encode(run)?
        ],
    )?;
    Ok(())
}

/// The destinations that received a package with this document.
pub(crate) fn destinations_with(
    db: &Connection,
    org: &str,
    document: &str,
) -> anyhow::Result<Vec<String>> {
    // The first condition is only faster. The ID can also be in another place.
    let mut found = Vec::new();
    let mut rows = db.prepare(
        "SELECT destination, data FROM booking_exports WHERE org=?1 AND instr(data, ?2)
         ORDER BY destination, month, revision",
    )?;
    let runs = rows.query_map([org, document], |row| {
        Ok((row.get::<_, String>(0)?, decode(row.get_ref(1)?.as_str()?)?))
    })?;
    for run in runs {
        let (destination, run) = run?;
        if run.visible() && run.content.has(document) && !found.contains(&destination) {
            found.push(destination);
        }
    }
    Ok(found)
}

pub(crate) fn remove_org(db: &Connection, org: &str) -> rusqlite::Result<()> {
    db.execute("DELETE FROM booking_exports WHERE org=?1", [org])?;
    db.execute("DELETE FROM booking_jobs WHERE org=?1", [org])?;
    Ok(())
}

pub(crate) fn remove_destination(
    db: &Connection,
    org: &str,
    destination: &str,
) -> rusqlite::Result<()> {
    for table in ["booking_exports", "booking_jobs"] {
        db.execute(
            &format!("DELETE FROM {table} WHERE org=?1 AND destination=?2"),
            [org, destination],
        )?;
    }
    Ok(())
}

pub(crate) fn all(db: &Connection) -> rusqlite::Result<Vec<Saved>> {
    db.prepare(
        "SELECT data, org, destination FROM booking_exports
         ORDER BY org, destination, month, revision",
    )?
    .query_map([], |row| {
        Ok(Saved {
            run: decode(row.get_ref(0)?.as_str()?)?,
            org: row.get(1)?,
            destination: row.get(2)?,
        })
    })?
    .collect()
}

pub(crate) fn restore(db: &Connection, saved: &[Saved]) -> anyhow::Result<()> {
    for entry in saved {
        anyhow::ensure!(
            entry.run.has_safe_paths(),
            "The backup contains an invalid export path"
        );
        save(db, &entry.org, &entry.destination, &entry.run)?;
    }
    Ok(())
}
