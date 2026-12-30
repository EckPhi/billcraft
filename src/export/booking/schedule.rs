//! Exports each finished month by itself, if everything is there. A month that stays incomplete
//! waits for a person, and so does every correction.
use super::*;
use chrono::Duration;
use rusqlite::{params, Connection, OptionalExtension};
use std::sync::Arc;

pub(crate) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS booking_jobs (
        org TEXT NOT NULL, destination TEXT NOT NULL, month TEXT NOT NULL,
        data TEXT NOT NULL,
        PRIMARY KEY (org, destination, month)
    );
";

/// Missing data arrives over hours or days, not minutes.
const RECHECK: Duration = Duration::hours(1);
/// Finished months in the history.
const HISTORY: usize = 24;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    /// Something is missing that can still arrive.
    Waiting,
    Running,
    Failed,
    /// Still missing after the grace period, or a person has to decide.
    NeedsReview,
    Complete,
    /// Complete, and nothing was paid.
    Empty,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Job {
    status: Status,
    /// Failures in a row.
    attempts: u32,
    updated_at: DateTime<Utc>,
    next_attempt: Option<DateTime<Utc>>,
    problems: Vec<String>,
    /// The ID of the latest revision that this job wrote.
    run: Option<String>,
}

fn job(db: &Connection, org: &str, dest: &str, month: &str) -> rusqlite::Result<Option<Job>> {
    db.query_row(
        "SELECT data FROM booking_jobs WHERE org=?1 AND destination=?2 AND month=?3",
        [org, dest, month],
        |row| {
            serde_json::from_str(row.get_ref(0)?.as_str()?).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    0,
                    rusqlite::types::Type::Text,
                    error.into(),
                )
            })
        },
    )
    .optional()
}

fn save(store: &Store, org: &str, input: &Input, job: &Job) -> Result<(), Failure> {
    let data = serde_json::to_string(job).map_err(anyhow::Error::from)?;
    with_db(store, |state, db| {
        // The destination can be deleted during an export.
        if state
            .destinations
            .iter()
            .any(|dest| dest.id == input.destination_id)
        {
            db.execute(
                "INSERT OR REPLACE INTO booking_jobs(org, destination, month, data)
                 VALUES(?1, ?2, ?3, ?4)",
                params![org, input.destination_id, input.month, data],
            )?;
        }
        Ok(())
    })
}

/// When the month is exported.
fn close(month: DateRange, schedule: &BookingSchedule) -> NaiveDate {
    month.through + Duration::days(schedule.day.into())
}

/// The finished months since the schedule was turned on, the oldest first. After a longer pause
/// these can be several.
fn finished(schedule: &BookingSchedule, today: NaiveDate) -> Vec<DateRange> {
    let mut found = Vec::new();
    let mut next = month(&schedule.since).filter(|_| !schedule.paused);
    while let Some(dates) = next.filter(|dates| close(*dates, schedule) <= today) {
        found.push(dates);
        next = dates
            .through
            .succ_opt()
            .and_then(|day| month(&day.format("%Y-%m").to_string()));
    }
    found
}

struct Due {
    org: String,
    input: Input,
    /// The person has waited long enough.
    overdue: bool,
}

fn due(
    state: &State,
    db: &Connection,
    now: DateTime<Utc>,
    forced: Option<(&str, &Input)>,
) -> rusqlite::Result<Vec<Due>> {
    let mut found = Vec::new();
    let ready = |dest: &&Destination| {
        // Without its exporter, the months wait instead of failing again and again.
        dest.enabled && crate::plugin_store::missing::exporter_missing(state, &dest.kind).is_none()
    };
    for dest in state.destinations.iter().filter(ready) {
        let schedule = dest.booking.as_ref().and_then(|b| b.schedule.as_ref());
        let org = state.organizations.iter().find(|org| org.id == dest.org_id);
        let (Some(schedule), Some(org)) = (schedule, org) else {
            continue;
        };
        let today = org.date(now);
        for dates in finished(schedule, today) {
            let month = dates.from.format("%Y-%m").to_string();
            if forced.is_some_and(|(id, input)| {
                id != org.id || input.destination_id != dest.id || input.month != month
            }) {
                continue;
            }
            let waits = job(db, &org.id, &dest.id, &month)?.is_some_and(|job| match job.status {
                Status::Complete | Status::Empty => true,
                // BillCraft stopped during the export.
                Status::Running => false,
                _ => forced.is_none() && job.next_attempt.is_some_and(|time| time > now),
            });
            if !waits {
                found.push(Due {
                    org: org.id.clone(),
                    input: Input {
                        destination_id: dest.id.clone(),
                        month,
                    },
                    overdue: close(dates, schedule) + Duration::days(schedule.grace_days.into())
                        <= today,
                });
            }
        }
    }
    Ok(found)
}

enum Outcome {
    Done(String),
    Empty,
    /// The month is not complete yet.
    Wait(Vec<String>),
    /// Waiting does not help.
    Review(&'static str),
}

/// Exports the month if nobody has to decide anything.
fn attempt(store: &Store, org: &str, input: &Input, job: &mut Job) -> Result<Outcome, Failure> {
    let found = with_db(store, |state, db| {
        let plan = plan(state, db, store, org, input)?;
        let (dest, _, directory) = destination(state, org, &input.destination_id)?;
        let root = crate::export::folder_root(&store.dir, dest, &directory);
        let unchanged = plan.unchanged();
        let reasons = plan.content.reasons();
        let revisions = storage::revisions(db, org, &dest.id, &input.month)?;
        let run = match &plan.previous {
            Some(run) if run.complete && run.folder.is_some() => {
                return Ok(Err(Outcome::Done(run.id.clone())))
            }
            // The current revision was never written to the folder, or not completely.
            Some(last)
                if revisions.iter().any(|run| {
                    run.folder.is_some() || (run.attempt.is_some() && run.id != last.id)
                }) =>
            {
                return Ok(Err(Outcome::Review(
                    "The folder has an earlier export of this month. Export the correction to the folder",
                )))
            }
            Some(_) if revisions.iter().any(Run::unknown_channel) => {
                return Ok(Err(Outcome::Review(
                    "An earlier version exported this month and did not record where. Check the \
                     folder, then export the month to the folder once",
                )))
            }
            Some(run) if run.visible() && !plan.withheld.is_empty() => {
                return Ok(Err(Outcome::Review(
                    "An invoice of the last export is private or deleted by now. Export a correction",
                )))
            }
            // An interrupted export. Its paths and amounts may be in the folder already, so exactly
            // this revision is finished. Later changes need a correction.
            // A ZIP of it says nothing about the folder.
            Some(run) if run.attempt.is_some() || (run.published && !run.complete) => {
                let Some(attempt) = run.attempt.as_ref().filter(|attempt| attempt.scheduled) else {
                    return Ok(Err(Outcome::Review(
                        "An export that a person started did not finish. Export the month again",
                    )));
                };
                if attempt.root != root.to_string_lossy() {
                    return Ok(Err(Outcome::Review(
                        "An export to another folder did not finish. Check the files there, then \
                         export the month to the folder again",
                    )));
                }
                let run = run.clone();
                return Delivery::of(state, db, org, dest, run, false).map(Ok);
            }
            Some(run) if run.visible() && !unchanged => {
                return Ok(Err(Outcome::Review(
                    "The month changed since its ZIP was downloaded. Export a correction",
                )))
            }
            _ if !reasons.is_empty() => return Ok(Err(Outcome::Wait(reasons))),
            _ if plan.content.items.is_empty() => return Ok(Err(Outcome::Empty)),
            Some(run) if unchanged => run.clone(),
            _ => plan.next(org, &dest.id),
        };
        Delivery::of(state, db, org, dest, run, !unchanged).map(Ok)
    })?;
    match found {
        Err(outcome) => Ok(outcome),
        Ok(delivery) => {
            job.run = Some(delivery.run.id.clone());
            save(store, org, input, job)?;
            let (run, _) = delivery.write(store, org, Output::Folder, true)?;
            Ok(Outcome::Done(run.id))
        }
    }
}

fn run(store: &Store, due: &Due, now: DateTime<Utc>) -> Result<(), Failure> {
    let _running = RUNNING.lock().unwrap_or_else(|error| error.into_inner());
    let before = with_db(store, |state, db| {
        // Another request may have finished it, or a person may have turned it off.
        let still = self::due(state, db, now, Some((&due.org, &due.input)))?;
        let known = job(db, &due.org, &due.input.destination_id, &due.input.month)?;
        Ok((!still.is_empty()).then_some(known))
    })?;
    let Some(before) = before else { return Ok(()) };
    let mut job = Job {
        status: Status::Running,
        attempts: before.as_ref().map_or(0, |job| job.attempts),
        updated_at: now,
        next_attempt: None,
        problems: Vec::new(),
        run: before.and_then(|job| job.run),
    };
    save(store, &due.org, &due.input, &job)?;
    let result = attempt(store, &due.org, &due.input, &mut job);
    let failed = result.is_err();
    job.next_attempt = Some(now + RECHECK);
    match result {
        Ok(Outcome::Done(id)) => {
            (job.status, job.next_attempt) = (Status::Complete, None);
            job.run = Some(id);
        }
        Ok(Outcome::Empty) => (job.status, job.next_attempt) = (Status::Empty, None),
        Ok(Outcome::Wait(reasons)) => {
            job.status = match due.overdue {
                true => Status::NeedsReview,
                false => Status::Waiting,
            };
            job.problems = reasons;
        }
        Ok(Outcome::Review(reason)) => {
            job.status = Status::NeedsReview;
            job.problems = vec![reason.into()];
        }
        Err(failure) => {
            job.status = Status::Failed;
            job.problems = vec![match failure {
                Failure::NotFound(text) => text.into(),
                Failure::Invalid(text) => text,
                Failure::Changed(_) => "The month changed during the export".into(),
                Failure::Storage(error) => {
                    eprintln!("Scheduled export by booking month failed: {error:#}");
                    "The export failed. See the server log".into()
                }
            }];
            let pause = Duration::minutes(5) * (1 << job.attempts.min(6));
            job.next_attempt = Some(now + pause);
        }
    }
    job.attempts = if failed { job.attempts + 1 } else { 0 };
    save(store, &due.org, &due.input, &job)
}

/// Exports what is due.
pub(crate) fn tick(store: &Store, now: DateTime<Utc>) {
    let found = with_db(store, |state, db| Ok(due(state, db, now, None)?));
    for due in found.unwrap_or_default() {
        if run(store, &due, now).is_err() {
            eprintln!("Could not save the state of a scheduled export");
        }
    }
}

pub(crate) async fn worker(store: Arc<Store>) {
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        let store = store.clone();
        // Reading and hashing the PDFs of a month must not block other tasks.
        if let Err(error) = tokio::task::spawn_blocking(move || tick(&store, Utc::now())).await {
            eprintln!("Scheduled export by booking month failed: {error}");
        }
    }
}

/// Tries a scheduled month again without waiting.
pub fn retry(store: &Store, org: &str, input: &Input, now: DateTime<Utc>) -> Result<(), Failure> {
    let found = with_db(store, |state, db| {
        destination(state, org, &input.destination_id)?;
        Ok(due(state, db, now, Some((org, input)))?)
    })?;
    let due = found
        .first()
        .ok_or_else(|| invalid("This month is not waiting for a scheduled export"))?;
    run(store, due, now)
}

/// The latest months of a destination and all that still wait for something, with every revision and what happens next.
pub fn history(store: &Store, org: &str, id: &str, now: DateTime<Utc>) -> Result<Value, Failure> {
    with_db(store, |state, db| {
        let known = |dest: &&Destination| dest.id == id && dest.org_id == org;
        let dest = state.destinations.iter().find(known);
        let dest = dest.ok_or(Failure::NotFound("Unknown destination"))?;
        let schedule = dest.booking.as_ref().and_then(|b| b.schedule.as_ref());
        let today = state.organizations.iter().find(|entry| entry.id == org);
        let today = today.map(|org| org.date(now)).unwrap_or_default();
        let next = schedule.filter(|schedule| !schedule.paused && dest.enabled);
        let next = next.and_then(|schedule| {
            let mut dates = month(&schedule.since)?;
            while close(dates, schedule) <= today {
                let next = dates.through.succ_opt()?;
                dates = month(&next.format("%Y-%m").to_string())?;
            }
            Some(json!({"month": dates.from.format("%Y-%m").to_string(),
                "date": close(dates, schedule)}))
        });
        let mut rows = Vec::new();
        let books = bank::books(db, org)?;
        for entry in entries(state, db, store, dest, books.as_ref(), false)? {
            let revisions: Vec<_> = entry.revisions.iter().rev().map(summary).collect();
            rows.push(
                json!({"month": entry.month, "job": entry.job, "changed": entry.changed,
                "revisions": revisions}),
            );
        }
        Ok(json!({"schedule": schedule, "next": next, "months": rows}))
    })
}

struct Entry {
    month: String,
    job: Option<Job>,
    revisions: Vec<Run>,
    /// Whether the latest package is out of date. Missing if nobody can tell.
    changed: Option<bool>,
    /// What an export would contain now.
    facts: Value,
    /// Why the exported package is incomplete, if it still is. Data that only became old does not
    /// count.
    incomplete: Vec<String>,
}

fn entries(
    state: &State,
    db: &Connection,
    store: &Store,
    dest: &Destination,
    books: Option<&bank::Books>,
    open: bool,
) -> Result<Vec<Entry>, Failure> {
    let (org, id) = (dest.org_id.as_str(), dest.id.as_str());
    let mut months = storage::months(db, org, id)?;
    let mut query = db.prepare("SELECT month FROM booking_jobs WHERE org=?1 AND destination=?2")?;
    for month in query.query_map([org, id], |row| row.get(0))? {
        months.push(month?);
    }
    months.sort_unstable_by(|a, b| b.cmp(a));
    months.dedup();
    let mut found = Vec::new();
    for (index, month) in months.into_iter().enumerate() {
        let job = job(db, org, id, &month)?;
        let waits = open
            && job
                .as_ref()
                .is_some_and(|job| matches!(job.status, Status::NeedsReview | Status::Failed));
        let unfinished = |job: &Job| !matches!(job.status, Status::Complete | Status::Empty);
        // The history leaves out old months, but a late reversal in one still needs a person.
        if !open && index >= HISTORY && !job.as_ref().is_some_and(unfinished) {
            continue;
        }
        let revisions = storage::revisions(db, org, id, &month)?;
        let finished = revisions.last().is_some_and(|run| run.complete)
            || job.as_ref().is_some_and(|job| job.status == Status::Empty);
        let input = Input {
            destination_id: id.into(),
            month,
        };
        // Settings that no longer fit do not hide the history.
        let plan = (finished || waits).then(|| plan_from(state, db, store, org, &input, books));
        let plan = plan.and_then(Result::ok);
        // Data that only became old does not change what is missing. If it was old during the export
        // already, the package may not have everything.
        let missing = |plan: &Plan| {
            let mut content = plan.content.clone();
            let before = plan.previous.as_ref().map(|run| &run.content.covered);
            content.gaps.retain(|gap| {
                gap.gap != super::Gap::Stale
                    || before.is_some_and(|covered| !covered.contains(&gap.id))
            });
            content
        };
        let facts = plan.as_ref().map(|plan| {
            let content = missing(plan);
            let gaps = content.gaps.iter();
            let gaps: Vec<_> = gaps.map(|gap| json!([gap.id, gap.gap])).collect();
            json!([
                content.items,
                content.excluded,
                content.open,
                gaps,
                plan.obsolete()
            ])
        });
        let exported = revisions.last().is_some_and(|run| run.complete);
        let incomplete = plan
            .as_ref()
            .filter(|_| exported)
            .map(|plan| missing(plan).reasons());
        let changed = plan.filter(|_| finished).map(|plan| match &plan.previous {
            Some(_) => !plan.unchanged(),
            None => !plan.content.items.is_empty() || !missing(&plan).reasons().is_empty(),
        });
        found.push(Entry {
            month: input.month,
            job,
            revisions,
            changed,
            facts: facts.unwrap_or_default(),
            incomplete: incomplete.unwrap_or_default(),
        });
    }
    Ok(found)
}

/// A month that needs a person.
pub(crate) struct Open {
    pub destination: String,
    pub name: String,
    pub month: String,
    pub reasons: Vec<String>,
    /// Exported before, and out of date by now.
    pub changed: bool,
    pub facts: Value,
}

pub(crate) fn open(
    state: &State,
    db: &Connection,
    store: &Store,
    org: &str,
) -> Result<Vec<Open>, Failure> {
    let mut found = Vec::new();
    let dests = state.destinations.iter();
    let dests = dests.filter(|dest| dest.org_id == org && dest.enabled && dest.booking.is_some());
    let mut dests = dests.peekable();
    if dests.peek().is_none() {
        return Ok(found);
    }
    let books = bank::books(db, org)?;
    for dest in dests {
        for entry in entries(state, db, store, dest, books.as_ref(), true)? {
            let changed = entry.changed == Some(true);
            let job = entry
                .job
                .filter(|job| matches!(job.status, Status::NeedsReview | Status::Failed));
            let reasons = match job {
                Some(job) => job.problems,
                None if changed => vec!["Something changed since the export".into()],
                // The files are delivered, but something is still missing in them.
                None if !entry.incomplete.is_empty() => entry.incomplete,
                None => continue,
            };
            found.push(Open {
                destination: dest.id.clone(),
                name: dest.name.clone(),
                month: entry.month,
                reasons,
                changed,
                facts: entry.facts,
            });
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schedule(since: &str, day: u8) -> BookingSchedule {
        BookingSchedule {
            day,
            grace_days: 0,
            since: since.into(),
            paused: false,
        }
    }

    #[test]
    fn months_close_on_their_day_and_catch_up() {
        let names = |schedule: &BookingSchedule, today: &str| -> Vec<String> {
            let found = finished(schedule, today.parse().unwrap()).into_iter();
            found.map(|m| m.from.format("%Y-%m").to_string()).collect()
        };
        let fifth = schedule("2026-12", 5);
        assert!(names(&fifth, "2026-12-31").is_empty());
        assert!(names(&fifth, "2027-01-04").is_empty());
        assert_eq!(names(&fifth, "2027-01-05"), ["2026-12"]);
        assert_eq!(names(&fifth, "2027-03-04"), ["2026-12", "2027-01"]);
        assert_eq!(names(&schedule("2028-02", 1), "2028-03-01"), ["2028-02"]);
        assert_eq!(names(&schedule("2026-01", 28), "2026-02-28"), ["2026-01"]);
        for bad in [schedule("", 5), schedule("2026-1", 5)] {
            assert!(names(&bad, "2027-01-05").is_empty());
        }
        let paused = BookingSchedule {
            paused: true,
            ..fifth
        };
        assert!(names(&paused, "2027-03-04").is_empty());
    }

    #[test]
    fn the_day_begins_in_the_time_zone_of_the_organization() {
        let org = |zone: &str| -> Organization {
            serde_json::from_value(json!({"id": "a", "name": "A", "timezone": zone,
                "created_at": "2026-01-01T00:00:00Z"}))
            .unwrap()
        };
        let day = |zone: &str, time: &str| org(zone).date(time.parse().unwrap()).to_string();
        // Before and after the change to summer time on 28 March 2027.
        assert_eq!(day("Europe/Vienna", "2027-01-04T22:59:59Z"), "2027-01-04");
        assert_eq!(day("Europe/Vienna", "2027-01-04T23:00:00Z"), "2027-01-05");
        assert_eq!(day("Europe/Vienna", "2027-04-04T21:59:59Z"), "2027-04-04");
        assert_eq!(day("Europe/Vienna", "2027-04-04T22:00:00Z"), "2027-04-05");
        assert_eq!(
            day("America/New_York", "2027-01-01T04:59:59Z"),
            "2026-12-31"
        );
    }
}
