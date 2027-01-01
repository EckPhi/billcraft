//! What BillCraft knows about each linked vendor in the ERP, and what the sync changed.
use super::plan::{self, Base, Common, Field, Step};
use crate::financial::contract::{Scope, VendorSnapshot};
use crate::financial::overview::short;
use crate::financial::service::Error;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub(crate) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS erp_vendor_sync (
        connection TEXT NOT NULL, company TEXT NOT NULL, vendor TEXT NOT NULL,
        -- The ERP record that the data is about. Another mapping starts again.
        record TEXT NOT NULL,
        data TEXT NOT NULL,
        due INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (connection, company, vendor)
    );
    CREATE TABLE IF NOT EXISTS erp_vendor_log (
        id INTEGER PRIMARY KEY,
        connection TEXT NOT NULL, company TEXT NOT NULL, vendor TEXT NOT NULL,
        field TEXT NOT NULL,
        -- The side that had the new value first: billcraft or erp.
        source TEXT NOT NULL,
        before TEXT NOT NULL, after TEXT NOT NULL,
        at INTEGER NOT NULL, person TEXT
    );
    CREATE INDEX IF NOT EXISTS erp_vendor_history ON erp_vendor_log(connection, company, id);
";

/// The entries for each company, so that the list cannot grow for ever.
const LOG: i64 = 5000;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Billcraft,
    Erp,
}

/// The vendor in the ERP, as BillCraft last read it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Remote {
    pub revision: String,
    pub active: bool,
    /// A detail is missing if the ERP has no place for it.
    pub values: BTreeMap<Field, String>,
    pub changed_at: Option<i64>,
    pub changed_by: Option<String>,
    pub url: Option<String>,
    pub read_at: i64,
}

impl Remote {
    pub fn of(vendor: &VendorSnapshot, time: i64) -> Self {
        let value = |field: Field| Some((field, field.in_erp(&vendor.values)?));
        Self {
            revision: vendor.version.revision.clone(),
            active: vendor.active,
            values: Field::ALL.into_iter().filter_map(value).collect(),
            changed_at: vendor.changed_at.map(|at| at.timestamp()),
            changed_by: vendor.changed_by.as_deref().and_then(short),
            url: vendor.url.clone(),
            read_at: time,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Problem {
    /// The ERP deleted the vendor.
    Missing,
    /// The ERP account of BillCraft may not change vendors.
    NotAllowed,
    /// The ERP does not accept the change.
    Refused,
    /// The ERP or the network failed. BillCraft tries again.
    Failed,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct Row {
    /// A person saw the differences and started the sync of this vendor.
    pub started: bool,
    pub base: Base,
    pub remote: Option<Remote>,
    pub problem: Option<Problem>,
    /// Values that the ERP may have got, although BillCraft does not know the result.
    pub sent: BTreeMap<Field, String>,
    /// When the same values may go to an ERP again that did not accept them.
    pub retry_at: i64,
    /// The revision that the ERP called outdated. If it still has it, that is not the reason.
    pub outdated: Option<String>,
}

impl Row {
    /// What has to happen with each detail that both sides have. The other accounts depend on which one
    /// is the main one, so they come after both sides agree about that.
    pub fn steps<'a>(
        &'a self,
        vendor: &'a crate::model::Vendor,
    ) -> impl Iterator<Item = (Field, Step, String, &'a String)> {
        let mut main_differs = false;
        self.all_steps(vendor).filter(move |(field, step, ..)| {
            main_differs |= *field == Field::Bank && *step != Step::Same;
            *field != Field::OtherBanks || !main_differs
        })
    }

    pub fn all_steps<'a>(
        &'a self,
        vendor: &'a crate::model::Vendor,
    ) -> impl Iterator<Item = (Field, Step, String, &'a String)> {
        let values = self.remote.iter().flat_map(|remote| &remote.values);
        values.map(|(field, erp)| {
            let own = field.of(vendor);
            let step = plan::step(*field, self.base.get(field), &own, erp);
            (*field, step, own, erp)
        })
    }

    /// Whether the ERP had another account of the vendor with this IBAN and no longer has it.
    pub fn account_gone(&self, vendor: &crate::model::Vendor, iban: &str) -> bool {
        let has = |banks: &str| plan::split_all(banks).any(|(known, _)| known == iban);
        let values = self.remote.as_ref().map(|remote| &remote.values);
        let main = values.and_then(|values| values.get(&Field::Bank));
        !main.is_some_and(|main| has(main))
            && self.all_steps(vendor).any(|(field, step, own, erp)| {
                field == Field::OtherBanks
                    && !matches!(step, Step::Same | Step::ToErp)
                    && has(&own)
                    && !has(erp)
            })
    }

    /// Whether the ERP would refuse the same values again: nothing about them changed there, and the
    /// time for another attempt has not come.
    pub fn still_refused(&self, now: &Remote, time: i64) -> bool {
        let same = |field| {
            let before = self.remote.as_ref().and_then(|old| old.values.get(field));
            before == now.values.get(field)
        };
        matches!(self.problem, Some(Problem::NotAllowed | Problem::Refused))
            && time < self.retry_at
            && self.sent.keys().all(same)
    }

    pub fn agree(&mut self, field: Field, billcraft: String, erp: String) {
        self.sent.remove(&field);
        let common = Common {
            billcraft: Some(billcraft),
            erp: Some(erp),
        };
        self.base.insert(field, common);
    }
}

pub struct Saved {
    pub vendor: String,
    pub record: String,
    pub row: Row,
}

fn encode(row: &Row) -> Result<String, Error> {
    serde_json::to_string(row).map_err(|error| Error::Storage(error.into()))
}

fn decode(text: &str) -> Result<Row, Error> {
    serde_json::from_str(text).map_err(|error| Error::Storage(error.into()))
}

pub fn all(db: &Connection, scope: &Scope) -> Result<Vec<Saved>, Error> {
    let mut query = db.prepare(
        "SELECT vendor, record, data FROM erp_vendor_sync WHERE connection=?1 AND company=?2",
    )?;
    let rows = query.query_map([&scope.connection, &scope.company], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get::<_, String>(2)?))
    })?;
    rows.map(|row| {
        let (vendor, record, data) = row?;
        Ok(Saved {
            vendor,
            record,
            row: decode(&data)?,
        })
    })
    .collect()
}

/// The data about this vendor, if it is still linked to this record.
pub fn get(
    db: &Connection,
    scope: &Scope,
    vendor: &str,
    record: &str,
) -> Result<Option<Row>, Error> {
    let data: Option<String> = db
        .query_row(
            "SELECT data FROM erp_vendor_sync
             WHERE connection=?1 AND company=?2 AND vendor=?3 AND record=?4",
            [&*scope.connection, &*scope.company, vendor, record],
            |row| row.get(0),
        )
        .optional()?;
    data.as_deref().map(decode).transpose()
}

/// Starts to follow a link. It is read at once.
pub fn add(db: &Connection, scope: &Scope, vendor: &str, record: &str) -> Result<(), Error> {
    db.execute(
        "INSERT OR REPLACE INTO erp_vendor_sync(connection, company, vendor, record, data)
         VALUES(?1, ?2, ?3, ?4, ?5)",
        [
            &*scope.connection,
            &*scope.company,
            vendor,
            record,
            &encode(&Row::default())?,
        ],
    )?;
    Ok(())
}

pub fn remove(db: &Connection, scope: &Scope, vendor: &str) -> Result<(), Error> {
    db.execute(
        "DELETE FROM erp_vendor_sync WHERE connection=?1 AND company=?2 AND vendor=?3",
        [&*scope.connection, &*scope.company, vendor],
    )?;
    Ok(())
}

/// Saves the data without a change of when it is read again.
pub fn save(
    db: &Connection,
    scope: &Scope,
    vendor: &str,
    record: &str,
    row: &Row,
) -> Result<(), Error> {
    db.execute(
        "UPDATE erp_vendor_sync SET data=?4, record=?5
         WHERE connection=?1 AND company=?2 AND vendor=?3",
        [
            &*scope.connection,
            &*scope.company,
            vendor,
            &encode(row)?,
            record,
        ],
    )?;
    Ok(())
}

/// The vendors to read, longest due first. They count as read until `next`, so a change that arrives
/// during the read makes them due again.
pub fn claim(
    db: &Connection,
    scope: &Scope,
    time: i64,
    next: i64,
    limit: usize,
) -> Result<Vec<(String, String)>, Error> {
    let mut query = db.prepare(
        "SELECT vendor, record FROM erp_vendor_sync
         WHERE connection=?1 AND company=?2 AND due<=?3 ORDER BY due, vendor LIMIT ?4",
    )?;
    let rows = query.query_map(
        params![scope.connection, scope.company, time, limit as i64],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let found = rows.collect::<rusqlite::Result<Vec<(String, String)>>>()?;
    for (vendor, _) in &found {
        read_at(db, scope, vendor, next)?;
    }
    Ok(found)
}

pub fn is_due(db: &Connection, scope: &Scope, time: i64) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM erp_vendor_sync WHERE connection=?1 AND company=?2 AND due<=?3)",
        params![scope.connection, scope.company, time],
        |row| row.get(0),
    )
}

pub fn read_at(db: &Connection, scope: &Scope, vendor: &str, due: i64) -> Result<(), Error> {
    db.execute(
        "UPDATE erp_vendor_sync SET due=?4 WHERE connection=?1 AND company=?2 AND vendor=?3",
        params![scope.connection, scope.company, vendor, due],
    )?;
    Ok(())
}

/// The ERP says that a vendor changed, or that any could have.
pub fn changed(db: &Connection, scope: &Scope, record: Option<&str>) -> rusqlite::Result<usize> {
    db.execute(
        "UPDATE erp_vendor_sync SET due=0
         WHERE connection=?1 AND company=?2 AND (?3 IS NULL OR record=?3)",
        params![scope.connection, scope.company, record],
    )
}

/// Nothing is synced until a person starts it again. The common values stay, so BillCraft still knows
/// which side changed something meanwhile.
pub fn stop(db: &Connection, connection: &str) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE erp_vendor_sync SET due=0, data=json_set(data, '$.started', json('false'))
         WHERE connection=?1",
        [connection],
    )?;
    Ok(())
}

pub struct Entry<'a> {
    pub vendor: &'a str,
    pub field: Field,
    pub source: Side,
    pub before: &'a str,
    pub after: &'a str,
    pub at: i64,
    pub person: Option<&'a str>,
}

fn name(value: impl Serialize) -> String {
    let value = serde_json::json!(value);
    value.as_str().unwrap_or_default().to_owned()
}

pub fn log(db: &Connection, scope: &Scope, entry: &Entry<'_>) -> Result<(), Error> {
    db.execute(
        "INSERT INTO erp_vendor_log(connection, company, vendor, field, source, before, after, at, person)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            scope.connection,
            scope.company,
            entry.vendor,
            name(entry.field),
            name(entry.source),
            entry.before,
            entry.after,
            entry.at,
            entry.person,
        ],
    )?;
    db.execute(
        "DELETE FROM erp_vendor_log WHERE connection=?1 AND company=?2 AND id <= (
             SELECT id FROM erp_vendor_log WHERE connection=?1 AND company=?2
             ORDER BY id DESC LIMIT 1 OFFSET ?3)",
        params![scope.connection, scope.company, LOG],
    )?;
    Ok(())
}

#[derive(Serialize)]
pub struct Logged {
    vendor: String,
    field: String,
    source: String,
    before: String,
    after: String,
    at: i64,
    person: Option<String>,
}

/// The last changes, newest first.
pub fn history(db: &Connection, scope: &Scope, limit: usize) -> Result<Vec<Logged>, Error> {
    let mut query = db.prepare(
        "SELECT vendor, field, source, before, after, at, person FROM erp_vendor_log
         WHERE connection=?1 AND company=?2 ORDER BY id DESC LIMIT ?3",
    )?;
    let rows = query.query_map(
        params![scope.connection, scope.company, limit as i64],
        |row| {
            Ok(Logged {
                vendor: row.get(0)?,
                field: row.get(1)?,
                source: row.get(2)?,
                before: row.get(3)?,
                after: row.get(4)?,
                at: row.get(5)?,
                person: row.get(6)?,
            })
        },
    )?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}
