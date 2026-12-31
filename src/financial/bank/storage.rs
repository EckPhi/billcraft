//! Bank accounts that a person selected, and what the ERP reported about them. The reported facts
//! are a copy that can be read again. Confirmations come from people.
use super::Coverage;
use crate::financial::contract::{
    Allocation, BankStatus, BankTransaction, DateRange, RecordVersion, Scope,
};
use crate::financial::notify::SPACING;
use chrono::{DateTime, Datelike, Days, Months, NaiveDate, Utc};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::collections::HashSet;

pub const SCHEMA: &str = "
    -- Builds before 2.11.0 stored reasons for bookings without an invoice.
    DROP TABLE IF EXISTS erp_bank_reviews;
    CREATE TABLE IF NOT EXISTS erp_bank_accounts (
        org TEXT NOT NULL, connection TEXT NOT NULL, company TEXT NOT NULL,
        account TEXT NOT NULL, label TEXT NOT NULL, detail TEXT,
        -- Earlier bookings are not read.
        start TEXT NOT NULL,
        PRIMARY KEY (org, connection, company, account)
    );
    -- Each month is read as a whole, again and again, because old bookings can change.
    CREATE TABLE IF NOT EXISTS erp_bank_windows (
        org TEXT NOT NULL, connection TEXT NOT NULL, company TEXT NOT NULL,
        account TEXT NOT NULL, month TEXT NOT NULL,
        due INTEGER NOT NULL,
        -- Counts the ERP's notifications while the month was due.
        changes INTEGER NOT NULL DEFAULT 0,
        -- The last complete read, and what it covered.
        refreshed INTEGER, coverage TEXT,
        problem TEXT,
        PRIMARY KEY (org, connection, company, account, month)
    );
    CREATE TABLE IF NOT EXISTS erp_bank_transactions (
        org TEXT NOT NULL, connection TEXT NOT NULL, company TEXT NOT NULL,
        account TEXT NOT NULL, id TEXT NOT NULL,
        date TEXT NOT NULL, status TEXT NOT NULL, reverses TEXT, data TEXT NOT NULL,
        -- Since when the ERP leaves the record out without an explanation.
        missing INTEGER,
        PRIMARY KEY (org, connection, company, account, id)
    );
    CREATE INDEX IF NOT EXISTS erp_bank_transaction_date
        ON erp_bank_transactions(org, connection, company, account, date);
    CREATE INDEX IF NOT EXISTS erp_bank_transaction_reversal
        ON erp_bank_transactions(org, connection, company, account, reverses)
        WHERE reverses IS NOT NULL;
    CREATE TABLE IF NOT EXISTS erp_bank_allocations (
        org TEXT NOT NULL, connection TEXT NOT NULL, company TEXT NOT NULL,
        account TEXT NOT NULL, id TEXT NOT NULL,
        date TEXT NOT NULL, status TEXT NOT NULL, reverses TEXT, data TEXT NOT NULL,
        missing INTEGER,
        invoice TEXT NOT NULL, transaction_id TEXT NOT NULL,
        PRIMARY KEY (org, connection, company, account, id)
    );
    CREATE INDEX IF NOT EXISTS erp_bank_allocation_date
        ON erp_bank_allocations(org, connection, company, account, date);
    CREATE INDEX IF NOT EXISTS erp_bank_allocation_reversal
        ON erp_bank_allocations(org, connection, company, account, reverses)
        WHERE reverses IS NOT NULL;
    CREATE INDEX IF NOT EXISTS erp_bank_allocation_invoice
        ON erp_bank_allocations(org, connection, company, invoice);
    CREATE INDEX IF NOT EXISTS erp_bank_allocation_transaction
        ON erp_bank_allocations(org, connection, company, account, transaction_id);
    -- Periods that a person declared complete, because the ERP cannot tell.
    CREATE TABLE IF NOT EXISTS erp_bank_confirmations (
        id TEXT PRIMARY KEY NOT NULL,
        org TEXT NOT NULL, connection TEXT NOT NULL, company TEXT NOT NULL,
        account TEXT NOT NULL, data TEXT NOT NULL
    );
";

const TABLES: [&str; 5] = [
    "erp_bank_accounts",
    "erp_bank_windows",
    "erp_bank_transactions",
    "erp_bank_allocations",
    "erp_bank_confirmations",
];

fn encode<T: Serialize>(value: &T) -> rusqlite::Result<String> {
    serde_json::to_string(value)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))
}

fn decode<T: DeserializeOwned>(row: &Row<'_>, column: usize) -> rusqlite::Result<T> {
    parse(column, row.get_ref(column)?.as_str()?)
}

fn parse<T: DeserializeOwned>(column: usize, text: &str) -> rusqlite::Result<T> {
    serde_json::from_str(text).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(column, rusqlite::types::Type::Text, error.into())
    })
}

fn date(row: &Row<'_>, column: usize) -> rusqlite::Result<NaiveDate> {
    row.get_ref(column)?.as_str()?.parse().map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            column,
            rusqlite::types::Type::Text,
            Box::<chrono::ParseError>::new(error),
        )
    })
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(in crate::financial) struct Account {
    pub id: String,
    pub label: String,
    pub detail: Option<String>,
    pub start: NaiveDate,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(in crate::financial) struct Confirmation {
    pub id: String,
    pub account: String,
    pub period: DateRange,
    pub note: String,
    pub confirmed_at: DateTime<Utc>,
}

pub(in crate::financial) fn accounts(
    db: &Connection,
    scope: &Scope,
) -> rusqlite::Result<Vec<Account>> {
    db.prepare(
        "SELECT account, label, detail, start FROM erp_bank_accounts
         WHERE org=?1 AND connection=?2 AND company=?3 ORDER BY label, account",
    )?
    .query_map(
        params![scope.organization, scope.connection, scope.company],
        |row| {
            Ok(Account {
                id: row.get(0)?,
                label: row.get(1)?,
                detail: row.get(2)?,
                start: date(row, 3)?,
            })
        },
    )?
    .collect()
}

/// Saves the account. Bookings before its start are forgotten, and the first month is read again.
pub(in crate::financial) fn save_account(
    db: &Connection,
    scope: &Scope,
    account: &Account,
) -> rusqlite::Result<()> {
    db.execute(
        "INSERT OR REPLACE INTO erp_bank_accounts(org, connection, company, account, label, detail, start)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            scope.organization,
            scope.connection,
            scope.company,
            account.id,
            account.label,
            account.detail,
            account.start.to_string()
        ],
    )?;
    let start = account.start.to_string();
    for (table, column, limit) in [
        ("erp_bank_transactions", "date", &start),
        ("erp_bank_allocations", "date", &start),
        (
            "erp_bank_windows",
            "month",
            &first_day(account.start).to_string(),
        ),
    ] {
        db.execute(
            &format!(
                "DELETE FROM {table}
                 WHERE org=?1 AND connection=?2 AND company=?3 AND account=?4 AND {column}<?5"
            ),
            params![
                scope.organization,
                scope.connection,
                scope.company,
                account.id,
                limit
            ],
        )?;
    }
    request(db, scope, Some(&account.id))
}

/// Forgets the account with everything that is known about it.
pub(in crate::financial) fn remove_account(
    db: &Connection,
    scope: &Scope,
    account: &str,
) -> rusqlite::Result<()> {
    for table in TABLES {
        db.execute(
            &format!(
                "DELETE FROM {table} WHERE org=?1 AND connection=?2 AND company=?3 AND account=?4"
            ),
            params![scope.organization, scope.connection, scope.company, account],
        )?;
    }
    Ok(())
}

/// Forgets the bank data of every connection of the organization except `keep`.
pub(in crate::financial) fn forget(
    db: &Connection,
    org: &str,
    keep: Option<&str>,
) -> rusqlite::Result<()> {
    for table in TABLES {
        db.execute(
            &format!("DELETE FROM {table} WHERE org=?1 AND (?2 IS NULL OR connection<>?2)"),
            params![org, keep],
        )?;
    }
    Ok(())
}

fn first_day(date: NaiveDate) -> NaiveDate {
    date.with_day(1).expect("every month has a first day")
}

fn last_day(month: NaiveDate) -> NaiveDate {
    first_day(month)
        .checked_add_months(Months::new(1))
        .and_then(|next| next.checked_sub_days(Days::new(1)))
        .unwrap_or(NaiveDate::MAX)
}

/// The whole month around a day.
pub(in crate::financial) fn month_of(date: NaiveDate) -> DateRange {
    DateRange {
        from: first_day(date),
        through: last_day(date),
    }
}

/// The months in which a booking of the account can be, up to today.
fn months(account: &Account, today: NaiveDate) -> impl Iterator<Item = NaiveDate> {
    std::iter::successors(Some(first_day(account.start)), |month| {
        month.checked_add_months(Months::new(1))
    })
    .take_while(move |month| *month <= today)
}

/// One month of an account that is due.
#[derive(Clone, Debug)]
pub(in crate::financial) struct Window {
    pub account: String,
    pub month: NaiveDate,
    pub dates: DateRange,
    /// Tells this read apart from one that a person requests in the meantime.
    pub due: i64,
    /// Tells whether the ERP reported a change in the meantime.
    changes: i64,
}

fn dates(account: &Account, month: NaiveDate, today: NaiveDate) -> DateRange {
    DateRange {
        from: account.start.max(month),
        through: last_day(month).min(today),
    }
}

/// The next month to read. Recent months go first.
pub(in crate::financial) fn due_window(
    db: &Connection,
    scope: &Scope,
    now: i64,
    today: NaiveDate,
) -> rusqlite::Result<Option<Window>> {
    let accounts = accounts(db, scope)?;
    for account in &accounts {
        let missing = months(account, today).count() > windows(db, scope, &account.id)?.len();
        for month in months(account, today).filter(|_| missing) {
            db.execute(
                "INSERT OR IGNORE INTO erp_bank_windows(org, connection, company, account, month, due)
                 VALUES(?1, ?2, ?3, ?4, ?5, 0)",
                params![
                    scope.organization,
                    scope.connection,
                    scope.company,
                    account.id,
                    month.to_string()
                ],
            )?;
        }
    }
    let found = db
        .query_row(
            "SELECT account, month, due, changes FROM erp_bank_windows
             WHERE org=?1 AND connection=?2 AND company=?3 AND due<=?4 AND month<=?5
             ORDER BY month DESC, due, account LIMIT 1",
            params![
                scope.organization,
                scope.connection,
                scope.company,
                now,
                today.to_string()
            ],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    date(row, 1)?,
                    row.get(2)?,
                    row.get(3)?,
                ))
            },
        )
        .optional()?;
    Ok(found.and_then(|(id, month, due, changes)| {
        let account = accounts.iter().find(|account| account.id == id)?;
        Some(Window {
            dates: dates(account, month, today),
            account: id,
            month,
            due,
            changes,
        })
    }))
}

/// What is known about one month.
#[derive(Clone, Debug)]
pub(in crate::financial) struct Read {
    pub month: NaiveDate,
    pub refreshed: Option<i64>,
    pub coverage: Option<Coverage>,
    pub problem: Option<String>,
}

impl Read {
    /// When the data was current. The ERP can answer with data that its own source delivered earlier.
    pub fn observed(&self) -> Option<i64> {
        let source = self
            .coverage
            .as_ref()
            .and_then(|coverage| coverage.last_successful_at);
        let refreshed = self.refreshed?;
        Some(source.map_or(refreshed, |at| refreshed.min(at.timestamp())))
    }
}

pub(in crate::financial) fn windows(
    db: &Connection,
    scope: &Scope,
    account: &str,
) -> rusqlite::Result<Vec<Read>> {
    db.prepare(
        "SELECT month, refreshed, coverage, problem FROM erp_bank_windows
         WHERE org=?1 AND connection=?2 AND company=?3 AND account=?4 ORDER BY month",
    )?
    .query_map(
        params![scope.organization, scope.connection, scope.company, account],
        |row| {
            let coverage: Option<String> = row.get(2)?;
            Ok(Read {
                month: date(row, 0)?,
                refreshed: row.get(1)?,
                coverage: coverage.map(|text| parse(2, &text)).transpose()?,
                problem: row.get(3)?,
            })
        },
    )?
    .collect()
}

/// Reads every month again as soon as possible.
pub(in crate::financial) fn request(
    db: &Connection,
    scope: &Scope,
    account: Option<&str>,
) -> rusqlite::Result<()> {
    db.execute(
        // A new value each time, so a read that is already running notices the request.
        "UPDATE erp_bank_windows SET due=min(due, 0)-1
         WHERE org=?1 AND connection=?2 AND company=?3 AND (?4 IS NULL OR account=?4)",
        params![scope.organization, scope.connection, scope.company, account],
    )?;
    Ok(())
}

/// The ERP said that bookings or matches of these days changed. Returns how many months are due.
/// A month that waits after an unusable answer keeps waiting.
pub(in crate::financial) fn changed(
    db: &Connection,
    scope: &Scope,
    account: &str,
    dates: DateRange,
    now: i64,
) -> rusqlite::Result<usize> {
    db.execute(
        // A month that is due may already be read right now. The counter causes another read.
        "UPDATE erp_bank_windows
         SET changes=changes+(due<=?7),
             due=CASE WHEN due<=?7 THEN due
                      ELSE min(due, max(?7, coalesce(refreshed, 0)+?8)) END
         WHERE org=?1 AND connection=?2 AND company=?3 AND account=?4
             AND month BETWEEN ?5 AND ?6 AND (due<=?7 OR problem IS NULL)",
        params![
            scope.organization,
            scope.connection,
            scope.company,
            account,
            first_day(dates.from).to_string(),
            dates.through.to_string(),
            now,
            SPACING
        ],
    )
}

/// Records why a month could not be read. The earlier facts stay.
pub(in crate::financial) fn failed(
    db: &Connection,
    scope: &Scope,
    window: &Window,
    problem: &str,
    retry_at: Option<i64>,
) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE erp_bank_windows SET problem=?6, due=CASE WHEN due=?7 THEN coalesce(?8, due) ELSE due END
         WHERE org=?1 AND connection=?2 AND company=?3 AND account=?4 AND month=?5",
        params![
            scope.organization,
            scope.connection,
            scope.company,
            window.account,
            window.month.to_string(),
            problem,
            window.due,
            retry_at
        ],
    )?;
    Ok(())
}

/// A transaction or an allocation, which are stored alike.
pub(in crate::financial) trait Fact:
    Clone + DeserializeOwned + PartialEq + Serialize
{
    const TABLE: &'static str;
    fn version(&self) -> &RecordVersion;
    fn date(&self) -> NaiveDate;
    fn status(&self) -> BankStatus;
    fn reverses(&self) -> Option<&str>;
    fn observed(&mut self) -> &mut DateTime<Utc>;
    /// The invoice and the transaction of an allocation.
    fn links(&self) -> Option<(&str, &str)>;
}

impl Fact for BankTransaction {
    const TABLE: &'static str = "erp_bank_transactions";
    fn version(&self) -> &RecordVersion {
        &self.version
    }
    fn date(&self) -> NaiveDate {
        self.booking_date
    }
    fn status(&self) -> BankStatus {
        self.status
    }
    fn reverses(&self) -> Option<&str> {
        self.reverses.as_ref().map(|record| record.id.as_str())
    }
    fn observed(&mut self) -> &mut DateTime<Utc> {
        &mut self.provenance.observed_at
    }
    fn links(&self) -> Option<(&str, &str)> {
        None
    }
}

impl Fact for Allocation {
    const TABLE: &'static str = "erp_bank_allocations";
    fn version(&self) -> &RecordVersion {
        &self.version
    }
    fn date(&self) -> NaiveDate {
        self.booking_date
    }
    fn status(&self) -> BankStatus {
        self.status
    }
    fn reverses(&self) -> Option<&str> {
        self.reverses.as_ref().map(|record| record.id.as_str())
    }
    fn observed(&mut self) -> &mut DateTime<Utc> {
        &mut self.provenance.observed_at
    }
    fn links(&self) -> Option<(&str, &str)> {
        Some((&self.invoice.id, &self.transaction.id))
    }
}

/// A fact together with what other records say about it.
#[derive(Clone, Debug)]
pub(in crate::financial) struct Known<T> {
    pub item: T,
    /// The ERP stopped reporting it without saying why.
    pub missing: bool,
    /// Another record reverses it.
    pub reversed: bool,
}

/// Selects facts. The variants name the columns that have an index.
#[derive(Clone, Copy)]
pub(in crate::financial) enum Filter<'a> {
    All,
    Dates(DateRange),
    Record(&'a str, &'a str),
    Invoice(&'a str),
    Transaction(&'a str, &'a str),
}

pub(in crate::financial) fn facts<T: Fact>(
    db: &Connection,
    scope: &Scope,
    filter: Filter<'_>,
) -> rusqlite::Result<Vec<Known<T>>> {
    let (condition, first, second) = match filter {
        Filter::All => ("?4=?5", String::new(), String::new()),
        Filter::Dates(dates) => (
            "f.date BETWEEN ?4 AND ?5",
            dates.from.to_string(),
            dates.through.to_string(),
        ),
        Filter::Record(account, id) => ("f.account=?4 AND f.id=?5", account.into(), id.into()),
        Filter::Invoice(id) => ("f.invoice=?4 AND ?5=''", id.into(), String::new()),
        Filter::Transaction(account, id) => (
            "f.account=?4 AND f.transaction_id=?5",
            account.into(),
            id.into(),
        ),
    };
    db.prepare(&select(T::TABLE, condition))?
        .query_map(
            params![
                scope.organization,
                scope.connection,
                scope.company,
                first,
                second
            ],
            |row| {
                Ok(Known {
                    item: decode(row, 0)?,
                    missing: row.get(1)?,
                    reversed: row.get(2)?,
                })
            },
        )?
        .collect()
}

fn select(table: &str, condition: &str) -> String {
    // The plus keeps SQLite from reading everything in the order of the date index, instead of the
    // few rows that the condition finds.
    format!(
        "SELECT f.data, f.missing IS NOT NULL, EXISTS(
             SELECT 1 FROM {table} r WHERE r.org=f.org AND r.connection=f.connection
                 AND r.company=f.company AND r.account=f.account
                 AND r.reverses=f.id AND r.status='reversed')
         FROM {table} f WHERE f.org=?1 AND f.connection=?2 AND f.company=?3 AND {condition}
         ORDER BY +f.date, f.account, f.id"
    )
}

/// Everything that the ERP reported for one month.
pub(in crate::financial) struct Batch {
    pub transactions: Vec<BankTransaction>,
    pub allocations: Vec<Allocation>,
    pub coverage: Coverage,
}

/// Replaces what is known about the month, and returns the ERP invoices whose payments changed.
/// The caller provides the transaction.
pub(in crate::financial) fn apply(
    db: &Connection,
    scope: &Scope,
    window: &Window,
    batch: Batch,
    now: i64,
    next: i64,
) -> rusqlite::Result<HashSet<String>> {
    merge(db, scope, window, batch.transactions, now)?;
    let changed = merge(db, scope, window, batch.allocations, now)?;
    db.execute(
        "UPDATE erp_bank_windows SET refreshed=?6, coverage=?7, problem=NULL,
             -- A person's request changed the value and goes first. A notification can wait a little.
             due=CASE WHEN due<>?8 THEN due WHEN changes<>?11 THEN ?6+?10 ELSE ?9 END
         WHERE org=?1 AND connection=?2 AND company=?3 AND account=?4 AND month=?5",
        params![
            scope.organization,
            scope.connection,
            scope.company,
            window.account,
            window.month.to_string(),
            now,
            encode(&batch.coverage)?,
            window.due,
            next,
            SPACING,
            window.changes
        ],
    )?;
    Ok(changed)
}

fn merge<T: Fact>(
    db: &Connection,
    scope: &Scope,
    window: &Window,
    items: Vec<T>,
    now: i64,
) -> rusqlite::Result<HashSet<String>> {
    let table = T::TABLE;
    let mut changed = HashSet::new();
    let mut note = |item: &T| {
        if let Some((invoice, _)) = item.links() {
            changed.insert(invoice.to_owned());
        }
    };
    let mut seen = HashSet::new();
    for mut item in items {
        let id = item.version().record.id.clone();
        let known: Option<Known<T>> = facts(db, scope, Filter::Record(&window.account, &id))?.pop();
        seen.insert(id.clone());
        if let Some(mut known) = known {
            let (before, after) = (*known.item.observed(), *item.observed());
            // An answer that the ERP prepared earlier, such as from a replica, arrived late.
            if before > after {
                continue;
            }
            *known.item.observed() = after;
            if known.item != item || known.missing {
                note(&known.item);
                note(&item);
            }
        } else {
            note(&item);
        }
        let status = match item.status() {
            BankStatus::Confirmed => "confirmed",
            BankStatus::Reversed => "reversed",
            BankStatus::Retracted => "retracted",
        };
        let (columns, values) = match item.links() {
            Some(_) => (", invoice, transaction_id", ", ?10, ?11"),
            None => ("", ""),
        };
        let mut fields: Vec<Option<String>> = vec![
            Some(scope.organization.clone()),
            Some(scope.connection.clone()),
            Some(scope.company.clone()),
            Some(window.account.clone()),
            Some(id),
            Some(item.date().to_string()),
            Some(status.into()),
            item.reverses().map(str::to_owned),
            Some(encode(&item)?),
        ];
        if let Some((invoice, transaction)) = item.links() {
            fields.extend([Some(invoice.to_owned()), Some(transaction.to_owned())]);
        }
        db.execute(
            &format!(
                "INSERT OR REPLACE INTO {table}
                 (org, connection, company, account, id, date, status, reverses, data{columns})
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9{values})"
            ),
            rusqlite::params_from_iter(fields),
        )?;
    }
    // An omission proves nothing, so the record only stops to count.
    for known in facts::<T>(db, scope, Filter::Dates(window.dates))? {
        let record = &known.item.version().record;
        if record.account.as_ref() != Some(&window.account)
            || known.missing
            || seen.contains(&record.id)
        {
            continue;
        }
        note(&known.item);
        db.execute(
            &format!(
                "UPDATE {table} SET missing=?6
                 WHERE org=?1 AND connection=?2 AND company=?3 AND account=?4 AND id=?5"
            ),
            params![
                scope.organization,
                scope.connection,
                scope.company,
                window.account,
                record.id,
                now
            ],
        )?;
    }
    Ok(changed)
}

pub(in crate::financial) fn confirmations(
    db: &Connection,
    scope: &Scope,
) -> rusqlite::Result<Vec<Confirmation>> {
    rows(db, scope, "erp_bank_confirmations")
}

fn rows<T: DeserializeOwned>(
    db: &Connection,
    scope: &Scope,
    table: &str,
) -> rusqlite::Result<Vec<T>> {
    db.prepare(&format!(
        "SELECT data FROM {table} WHERE org=?1 AND connection=?2 AND company=?3 ORDER BY rowid"
    ))?
    .query_map(
        params![scope.organization, scope.connection, scope.company],
        |row| decode(row, 0),
    )?
    .collect()
}

pub(in crate::financial) fn save_confirmation(
    db: &Connection,
    scope: &Scope,
    confirmation: &Confirmation,
) -> rusqlite::Result<()> {
    db.execute(
        "INSERT OR REPLACE INTO erp_bank_confirmations(id, org, connection, company, account, data)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            confirmation.id,
            scope.organization,
            scope.connection,
            scope.company,
            confirmation.account,
            encode(confirmation)?
        ],
    )?;
    Ok(())
}

pub(in crate::financial) fn remove_confirmation(
    db: &Connection,
    scope: &Scope,
    id: &str,
) -> rusqlite::Result<bool> {
    Ok(db.execute(
        "DELETE FROM erp_bank_confirmations WHERE org=?1 AND connection=?2 AND company=?3 AND id=?4",
        params![scope.organization, scope.connection, scope.company, id],
    )? > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_filter_uses_its_index() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(SCHEMA).unwrap();
        for (condition, index) in [
            ("f.invoice=?4 AND ?5=''", "erp_bank_allocation_invoice"),
            (
                "f.account=?4 AND f.transaction_id=?5",
                "erp_bank_allocation_transaction",
            ),
            (
                "f.account=?4 AND f.id=?5",
                "sqlite_autoindex_erp_bank_allocations_1",
            ),
        ] {
            let query = select("erp_bank_allocations", condition);
            let plan: Vec<String> = db
                .prepare(&format!("EXPLAIN QUERY PLAN {query}"))
                .unwrap()
                .query_map(["", "", "", "", ""], |row| row.get(3))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            assert!(plan[0].contains(index), "{condition}: {plan:?}");
        }
    }
}
