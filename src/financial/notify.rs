//! The ERP's hint that something changed. It carries no accounting data: BillCraft marks what it
//! already follows as due and reads it through the adapter, so checks and scoping stay in one place.
use super::contract::{DateRange, Scope};
use super::service::{scope, with_org, Error};
use super::{bank, link, storage, transfer, valid_id};
use crate::store::Store;
use chrono::NaiveDate;
use serde::Deserialize;

const MAX_ITEMS: usize = 100;
/// The shortest time between two reads that notifications cause for the same month or record, so
/// that a bulk reconciliation does not cause one read per match.
pub(super) const SPACING: i64 = if cfg!(test) { 1 } else { 30 };

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Changes {
    /// The ERP's own ID of the company.
    company: String,
    bank_periods: Vec<Period>,
    /// The ERP's own IDs of invoices.
    invoices: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Period {
    bank_account: String,
    from: NaiveDate,
    through: NaiveDate,
}

impl Changes {
    fn valid(&self) -> bool {
        valid_id(&self.company)
            && self.bank_periods.len() <= MAX_ITEMS
            && self.invoices.len() <= MAX_ITEMS
            && self.invoices.iter().all(|id| valid_id(id))
            && self
                .bank_periods
                .iter()
                .all(|period| valid_id(&period.bank_account) && period.from <= period.through)
    }
}

/// Marks what changed as due. What the organization does not follow is ignored without saying so.
pub fn receive(store: &Store, org: &str, changes: &Changes) -> Result<(), Error> {
    if !changes.valid() {
        return Err(Error::Invalid(
            "Send a company, at most 100 bank periods and at most 100 invoices",
        ));
    }
    let marked = with_org(store, org, |_, db| {
        let Some(record) =
            storage::connection(db, org)?.filter(|record| record.company == changes.company)
        else {
            return Ok(false);
        };
        let scope = scope(org, &record);
        let time = transfer::now();
        let tx = db.transaction()?;
        let periods = changes.bank_periods.iter().map(|period| {
            let dates = DateRange {
                from: period.from,
                through: period.through,
            };
            (period.bank_account.as_str(), dates)
        });
        let invoices = changes.invoices.iter().map(String::as_str);
        let marked = mark(&tx, &scope, periods, invoices, time)?;
        tx.commit()?;
        Ok(marked > 0)
    })?;
    if marked {
        store.erp_wanted.notify_one();
    }
    Ok(())
}

/// Marks followed months and invoices as due. Returns how many there were.
pub(super) fn mark<'a>(
    db: &rusqlite::Connection,
    scope: &Scope,
    periods: impl Iterator<Item = (&'a str, DateRange)>,
    invoices: impl Iterator<Item = &'a str>,
    time: i64,
) -> rusqlite::Result<usize> {
    let mut marked = 0;
    for (account, dates) in periods {
        marked += bank::storage::changed(db, scope, account, dates, time)?;
    }
    for invoice in invoices {
        marked += link::storage::changed(db, scope, invoice, time)?;
    }
    Ok(marked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::financial::bank::storage::{self as months, Account, Batch, Window};

    #[test]
    fn a_change_during_a_read_causes_another_one() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch(months::SCHEMA).unwrap();
        let scope = Scope {
            organization: "org".into(),
            connection: "erp".into(),
            company: "Company".into(),
        };
        let today: NaiveDate = "2026-12-20".parse().unwrap();
        let dates = DateRange {
            from: today,
            through: today,
        };
        let account = Account {
            id: "giro".into(),
            label: "Giro".into(),
            detail: None,
            start: "2026-12-01".parse().unwrap(),
        };
        months::save_account(&db, &scope, &account).unwrap();
        let pick = |time| months::due_window(&db, &scope, time, today).unwrap();
        let tell = |time| months::changed(&db, &scope, "giro", dates, time).unwrap();
        let finish = |window: &Window, time| {
            let batch = Batch {
                transactions: vec![],
                allocations: vec![],
                coverage: serde_json::from_value(serde_json::json!({
                    "dates": window.dates, "state": "unknown", "intervals": [],
                    "source": null, "last_successful_at": null,
                }))
                .unwrap(),
            };
            months::apply(&db, &scope, window, batch, time, time + 3600).unwrap();
        };
        let start = 1_000_000;
        // Also during the first read of a month, which is due since time 0.
        let window = pick(start).unwrap();
        assert_eq!(tell(start), 1);
        finish(&window, start);
        assert!(pick(start).is_none(), "the next read waits a moment");
        finish(&pick(start + SPACING).unwrap(), start + SPACING);
        assert!(pick(start + 3000).is_none());

        // Without another change, the month rests until its scheduled read.
        assert_eq!(tell(start + 10), 1);
        finish(&pick(start + 10).unwrap(), start + 10);
        assert!(pick(start + 3000).is_none());

        // A person does not wait, even if the ERP reports something at the same time.
        months::request(&db, &scope, None).unwrap();
        let window = pick(start + 20).unwrap();
        tell(start + 20);
        months::request(&db, &scope, None).unwrap();
        finish(&window, start + 20);
        let window = pick(start + 20).unwrap();

        // An unusable answer needs its pause, whatever the ERP says.
        tell(start + 20);
        months::failed(&db, &scope, &window, "Unusable", Some(start + 9000)).unwrap();
        assert_eq!(tell(start + 40), 0);
        assert!(pick(start + 40).is_none());
    }
    #[test]
    fn a_transfer_does_not_hide_a_change_of_the_invoice() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch(transfer::storage::SCHEMA).unwrap();
        link::storage::migrate(&db).unwrap();
        let scope = Scope {
            organization: "org".into(),
            connection: "erp".into(),
            company: "Company".into(),
        };
        let mut link: link::Link = serde_json::from_value(serde_json::json!({
            "document": "doc", "record": "R", "number": "1", "url": null, "state": "draft",
            "revision": "1", "baseline": null, "basis": null, "edit": null, "kept": false,
            "hold": null, "checked_at": null, "problem": null, "dismissed": null,
        }))
        .unwrap();
        let time = transfer::now();
        let late = time + 3600;
        let save = |link: &link::Link| {
            link::storage::save(&db, &scope, link, Some(late)).unwrap();
        };
        let pick = |time| link::storage::due_check(&db, &scope, time).unwrap();
        let tell = || link::storage::changed(&db, &scope, "R", time).unwrap();
        save(&link);
        assert!(pick(late - 1).is_none());
        // The transfer read the invoice before the notification, and saves afterwards.
        assert_eq!(tell(), 1);
        save(&link);
        let (_, due) = pick(time + SPACING + 5).unwrap();
        // The same happens while a check runs, whose own answer is older as well.
        tell();
        save(&link);
        link::storage::save_checked(&db, &scope, &link, due, late).unwrap();
        let (_, due) = pick(time + SPACING + 5).unwrap();
        link::storage::save_checked(&db, &scope, &link, due, late).unwrap();
        save(&link);
        assert!(pick(late - 1).is_none(), "every change was read");

        // An unusable answer needs its pause.
        tell();
        let (_, due) = pick(time + SPACING + 5).unwrap();
        tell();
        link.problem = Some("Unusable".into());
        link::storage::save_checked(&db, &scope, &link, due, late).unwrap();
        assert_eq!(tell(), 0);
        assert!(pick(late - 1).is_none());
        // A person who asks for new bank data does not wait.
        link::storage::recheck_failed(&db, &scope, time).unwrap();
        assert!(pick(time).is_none(), "the bookings come first");
        let (_, due) = pick(time + 2 * SPACING).unwrap();
        link.problem = None;
        link::storage::save_checked(&db, &scope, &link, due, late).unwrap();
        link::storage::recheck_failed(&db, &scope, time).unwrap();
        assert!(pick(late - 1).is_none(), "only failed checks are repeated");
    }

    #[test]
    fn older_databases_get_the_counters() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch(storage::SCHEMA).unwrap();
        db.execute_batch(transfer::storage::SCHEMA).unwrap();
        db.execute_batch(months::SCHEMA).unwrap();
        link::storage::migrate(&db).unwrap();
        db.execute_batch(
            "ALTER TABLE erp_bank_windows DROP COLUMN changes;
             ALTER TABLE erp_links DROP COLUMN changes;
             ALTER TABLE erp_links DROP COLUMN seen;",
        )
        .unwrap();
        for _ in 0..2 {
            storage::migrate(&db).unwrap();
            db.prepare("SELECT w.changes, l.changes, l.seen FROM erp_bank_windows w, erp_links l")
                .unwrap();
        }
    }
}
