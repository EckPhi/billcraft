//! Writes backups of the whole installation to a folder on a schedule and removes the oldest ones
//! that it made.
use crate::archive::{write_backup, Contents};
use crate::model::State;
use crate::store::Store;
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Datelike, Duration, NaiveDateTime, NaiveTime, TimeZone, Utc};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub(crate) const SCHEMA: &str = "
    -- What was written, as JSON. A backup does not contain it, so a restored installation never
    -- removes the files of the original one.
    CREATE TABLE IF NOT EXISTS scheduled_backups (
        id INTEGER PRIMARY KEY CHECK (id = 1), data TEXT NOT NULL
    );
";

/// A backup that did not come this long after its time is overdue.
const OVERDUE_HOURS: i64 = 3;
/// The longest pause after a failure.
const LONGEST_PAUSE: Duration = Duration::hours(4);
/// The most backups that stay in a folder.
const MOST: u16 = 1000;
/// How many files BillCraft keeps in mind, including those on a disk that is not connected.
const REMEMBERED: usize = 2 * MOST as usize;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Every {
    #[default]
    Off,
    Daily,
    Weekly,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct Schedule {
    every: Every,
    /// For a weekly backup, from 0 for Monday to 6 for Sunday.
    weekday: u8,
    hour: u8,
    /// Such as "Europe/Vienna". Empty for the one of the server.
    timezone: String,
    folder: String,
    /// How many backups stay in the folder.
    keep: u16,
    credentials: bool,
    /// Only times after this one count, so that a new schedule does not start in the past.
    since: Option<DateTime<Utc>>,
    /// Set in a restored copy, so that only one installation writes to the folder.
    pub(crate) paused: bool,
}

impl Default for Schedule {
    fn default() -> Self {
        Self {
            every: Every::Off,
            weekday: 6,
            hour: 2,
            timezone: String::new(),
            folder: String::new(),
            keep: 7,
            credentials: false,
            since: None,
            paused: false,
        }
    }
}

impl Schedule {
    pub(crate) fn pause(&mut self) {
        self.paused = self.every != Every::Off;
    }

    fn active(&self) -> bool {
        self.every != Every::Off && !self.paused
    }

    fn local(&self, time: DateTime<Utc>) -> NaiveDateTime {
        match self.timezone.parse::<chrono_tz::Tz>() {
            Ok(zone) => time.with_timezone(&zone).naive_local(),
            Err(_) => time.with_timezone(&chrono::Local).naive_local(),
        }
    }

    fn utc(&self, local: NaiveDateTime) -> Option<DateTime<Utc>> {
        fn first<Z: TimeZone>(zone: &Z, local: NaiveDateTime) -> Option<DateTime<Utc>> {
            // When the clocks go forward, one hour does not exist.
            let found = zone.from_local_datetime(&local).earliest();
            let found = found.or_else(|| {
                zone.from_local_datetime(&(local + Duration::hours(1)))
                    .earliest()
            });
            found.map(|time| time.with_timezone(&Utc))
        }
        match self.timezone.parse::<chrono_tz::Tz>() {
            Ok(zone) => first(&zone, local),
            Err(_) => first(&chrono::Local, local),
        }
    }
}

/// What a person can choose.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Input {
    every: Every,
    weekday: u8,
    hour: u8,
    timezone: String,
    folder: String,
    keep: u16,
    credentials: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct Saved {
    at: DateTime<Utc>,
    /// Without links, so that another way to write the same folder does not matter.
    folder: PathBuf,
    pub(crate) name: String,
    size: u64,
}

impl Saved {
    fn path(&self) -> PathBuf {
        self.folder.join(&self.name)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Failed {
    at: DateTime<Utc>,
    error: String,
    attempts: u32,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct Record {
    last: Option<Saved>,
    /// Since the last successful backup.
    failed: Option<Failed>,
    /// The files that may be removed later, from the oldest to the newest.
    files: Vec<Saved>,
    /// The unfinished files of a backup that runs or was interrupted.
    partial: Vec<PathBuf>,
}

fn read_record(db: &Connection) -> Result<Record> {
    let query = "SELECT data FROM scheduled_backups WHERE id=1";
    let data: Option<String> = db.query_row(query, [], |row| row.get(0)).optional()?;
    Ok(match data {
        Some(data) => serde_json::from_str(&data)?,
        None => Record::default(),
    })
}

fn load(store: &Store) -> Result<Record> {
    store.with_db(read_record)
}

fn store_record(store: &Store, record: &Record) -> Result<()> {
    let data = serde_json::to_string(record)?;
    store.with_db(|db| {
        db.execute(
            "INSERT INTO scheduled_backups(id, data) VALUES(1, ?1)
             ON CONFLICT(id) DO UPDATE SET data=?1",
            [data],
        )
    })?;
    Ok(())
}

/// What happens at the moment.
#[derive(Default)]
pub(crate) struct Work {
    running: AtomicBool,
    /// Since when a backup is due.
    due_since: Mutex<Option<DateTime<Utc>>>,
    /// The next attempt. It also counts if the database cannot save that an attempt failed.
    not_before: Mutex<Option<DateTime<Utc>>>,
}

fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

/// The permission to write a backup. Only one runs at a time.
pub(crate) struct Running(Arc<Store>);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.backups.running.store(false, Ordering::SeqCst);
    }
}

impl Running {
    fn start(store: &Arc<Store>) -> Option<Self> {
        let before = store.backups.running.swap(true, Ordering::SeqCst);
        (!before).then(|| Self(store.clone()))
    }

    /// Writes a backup, saves the result and removes the oldest files.
    pub(crate) fn write(self, now: DateTime<Utc>) -> Result<Saved> {
        let store = &self.0;
        let attempts = load(store).ok().and_then(|record| record.failed);
        let attempts = attempts.map_or(0, |failed| failed.attempts) + 1;
        let pause = Duration::minutes(15) * (1 << (attempts - 1).min(4));
        let pause = pause.min(LONGEST_PAUSE);
        *locked(&store.backups.not_before) = Some(now + pause);
        let result = write_file(store, now);
        match &result {
            Ok(_) => {
                *locked(&store.backups.not_before) = None;
                *locked(&store.backups.due_since) = None;
                if let Err(error) = remove_old(store) {
                    eprintln!("Could not remove old backups: {error:#}");
                }
            }
            Err(error) => {
                eprintln!("The backup failed: {error:#}");
                let saved = load(store).and_then(|mut record| {
                    record.failed = Some(Failed {
                        at: now,
                        error: explain(error),
                        attempts,
                    });
                    store_record(store, &record)
                });
                if let Err(error) = saved {
                    eprintln!("Could not save that the backup failed: {error:#}");
                }
            }
        }
        result
    }
}

/// The reason as a person can understand it.
fn explain(error: &anyhow::Error) -> String {
    let full = error.chain().any(|cause| {
        let io = cause.downcast_ref::<std::io::Error>().map(|io| io.kind());
        let json = cause.downcast_ref::<serde_json::Error>();
        let kind = io.or_else(|| json?.io_error_kind());
        matches!(
            kind,
            Some(ErrorKind::StorageFull | ErrorKind::QuotaExceeded)
        )
    });
    match full {
        true => {
            "There is not enough free space for another backup. The existing ones are kept".into()
        }
        false => format!("{error:#}"),
    }
}

/// It is never created, because a missing folder can be a disk or a volume that is not connected.
fn check_folder(folder: &str) -> Result<&Path> {
    ensure!(!folder.is_empty(), "Enter the folder for the backups");
    let path = Path::new(folder);
    ensure!(
        path.is_absolute(),
        "Enter the full path of the backup folder"
    );
    match std::fs::metadata(path) {
        Ok(found) => ensure!(found.is_dir(), "The path for the backups is not a folder"),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            anyhow::bail!("The backup folder does not exist, or its disk is not connected")
        }
        Err(error) => return Err(error).context("BillCraft cannot open the backup folder"),
    }
    Ok(path)
}

fn new_file(folder: &Path) -> Result<tempfile::NamedTempFile> {
    tempfile::Builder::new()
        .prefix(".billcraft-backup-")
        .suffix(".partial")
        .tempfile_in(folder)
        // The original error has the random name of the file.
        .map_err(|error| std::io::Error::from(error.kind()))
        .context("BillCraft cannot write to the backup folder")
}

/// Removes files that BillCraft did not finish because it stopped. It keeps those in mind whose
/// folder is not connected.
fn remove_partial(record: &mut Record) {
    record
        .partial
        .retain(|path| match std::fs::remove_file(path) {
            Ok(()) => false,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                !path.parent().is_some_and(Path::is_dir)
            }
            Err(_) => true,
        });
}

fn clean_up(store: &Arc<Store>) {
    let Some(_running) = Running::start(store) else {
        return;
    };
    let cleaned = load(store).and_then(|mut record| {
        if record.partial.is_empty() {
            return Ok(());
        }
        remove_partial(&mut record);
        store_record(store, &record)
    });
    if let Err(error) = cleaned {
        eprintln!("Could not remove an unfinished backup: {error:#}");
    }
}

fn write_file(store: &Store, now: DateTime<Utc>) -> Result<Saved> {
    let schedule = store.read(|state| state.settings.backup.clone());
    let mut record = load(store)?;
    remove_partial(&mut record);
    let folder = check_folder(&schedule.folder)?;
    let mut file = new_file(folder)?;
    let partial = file.path().to_path_buf();
    record.partial.push(partial.clone());
    store_record(store, &record)?;
    let contents = Contents {
        documents: true,
        settings: true,
        credentials: schedule.credentials,
    };
    write_backup(store, file.as_file_mut(), contents)?;
    let name = schedule.local(now).format("billcraft-backup-%Y-%m-%d-%H%M");
    let name = finish(file, folder, &name.to_string())?;
    let path = folder.join(&name);
    let saved = Saved {
        at: now,
        size: std::fs::metadata(&path)?.len(),
        folder: full(folder),
        name,
    };
    record.partial.retain(|path| *path != partial);
    record.failed = None;
    record.last = Some(saved.clone());
    // Somebody may have deleted a file with the same name.
    record.files.retain(|file| file.path() != saved.path());
    record.files.push(saved.clone());
    if let Err(error) = store_record(store, &record) {
        // Nobody would ever remove a file that is not in the list.
        let _ = std::fs::remove_file(&path);
        return Err(error);
    }
    Ok(saved)
}

/// Gives a complete file its final name and never replaces another file.
fn finish(mut file: tempfile::NamedTempFile, folder: &Path, name: &str) -> Result<String> {
    for number in 1..100 {
        let name = match number {
            1 => format!("{name}.zip"),
            number => format!("{name}-{number}.zip"),
        };
        let path = folder.join(&name);
        file = match file.persist_noclobber(&path) {
            Ok(_) => {
                // The new name is on the disk as well.
                #[cfg(unix)]
                let _ = std::fs::File::open(folder).and_then(|folder| folder.sync_all());
                return Ok(name);
            }
            Err(error) if error.error.kind() == ErrorKind::AlreadyExists => error.file,
            // Some network shares and USB drives cannot check and rename in one step.
            Err(error) => match path.symlink_metadata() {
                Ok(_) => error.file,
                Err(missing) if missing.kind() == ErrorKind::NotFound => {
                    error.file.persist(&path)?;
                    return Ok(name);
                }
                Err(_) => return Err(error.error.into()),
            },
        };
    }
    anyhow::bail!("The backup folder has too many files with this name")
}

/// Removes the oldest files in the current folder, but only those that are still as BillCraft
/// wrote them.
fn remove_old(store: &Store) -> Result<()> {
    let (folder, keep) = store.read(|state| {
        let backup = &state.settings.backup;
        (backup.folder.clone(), usize::from(backup.keep.max(1)))
    });
    let folder = full(Path::new(&folder));
    let mut record = load(store)?;
    let (mut kept, mut files) = (0, Vec::new());
    // From the newest to the oldest.
    for file in record.files.into_iter().rev() {
        if file.folder != folder {
            files.push(file);
            continue;
        }
        match file.path().symlink_metadata() {
            // Somebody else wrote this one.
            Ok(found) if !found.is_file() || found.len() != file.size => {}
            Ok(_) if kept < keep => {
                kept += 1;
                files.push(file);
            }
            Ok(_) => {
                if let Err(error) = std::fs::remove_file(file.path()) {
                    eprintln!("Could not remove the old backup {}: {error}", file.name);
                    files.push(file);
                }
            }
            // Its disk may come back.
            Err(_) => files.push(file),
        }
    }
    files.truncate(REMEMBERED);
    files.reverse();
    record.files = files;
    store_record(store, &record)
}

/// The latest time of the schedule until now, and the next one.
fn times(schedule: &Schedule, now: DateTime<Utc>) -> Option<(DateTime<Utc>, DateTime<Utc>)> {
    let today = schedule.local(now).date();
    let hour = NaiveTime::from_hms_opt(schedule.hour.into(), 0, 0)?;
    let mut last = None;
    for days in -8..=8 {
        let day = today + Duration::days(days);
        let weekday = day.weekday().num_days_from_monday();
        if schedule.every == Every::Weekly && weekday != u32::from(schedule.weekday) {
            continue;
        }
        let Some(time) = schedule.utc(day.and_time(hour)) else {
            continue;
        };
        if time > now {
            return Some((last?, time));
        }
        last = Some(time);
    }
    None
}

fn due(schedule: &Schedule, record: &Record, now: DateTime<Utc>) -> bool {
    let Some((time, _)) = times(schedule, now).filter(|_| schedule.active()) else {
        return false;
    };
    let last = record.last.as_ref().map(|last| last.at);
    // If the clock was wrong before, these can be in the future.
    let known = [last, schedule.since].into_iter().flatten();
    let done = known
        .filter(|done| *done <= now + Duration::minutes(10))
        .max();
    done.is_none_or(|done| time > done)
}

/// Writes a backup if it is time for one.
fn tick(store: &Arc<Store>, now: DateTime<Utc>) {
    let schedule = store.read(|state| state.settings.backup.clone());
    let record = match load(store) {
        Ok(record) => record,
        Err(error) => {
            eprintln!("Could not read the last backups: {error:#}");
            return;
        }
    };
    if !due(&schedule, &record, now) {
        *locked(&store.backups.due_since) = None;
        return;
    }
    locked(&store.backups.due_since).get_or_insert(now);
    let wait = *locked(&store.backups.not_before);
    if wait.is_some_and(|wait| now < wait && wait - now <= LONGEST_PAUSE) {
        return;
    }
    if let Some(running) = Running::start(store) {
        // The result is saved for the page and the open issues.
        let _ = running.write(now);
    }
}

pub(crate) async fn worker(store: Arc<Store>) {
    let shared = store.clone();
    std::thread::spawn(move || clean_up(&shared));
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        let store = store.clone();
        let (done, finished) = tokio::sync::oneshot::channel::<()>();
        // Unlike a task of Tokio, a thread does not hold up the end of BillCraft.
        std::thread::spawn(move || {
            tick(&store, Utc::now());
            drop(done);
        });
        let _ = finished.await;
    }
}

/// Starts a backup outside of the schedule.
pub(crate) fn by_hand(store: &Arc<Store>) -> Result<Running> {
    let schedule = store.read(|state| state.settings.backup.clone());
    ensure!(
        !schedule.paused,
        "The backups are paused. Save the settings to turn them on again"
    );
    ensure!(!schedule.folder.is_empty(), "Save a backup folder first");
    Running::start(store).context("A backup is already running")
}

pub(crate) fn save(store: &Store, input: Input, now: DateTime<Utc>) -> Result<()> {
    ensure!(input.hour < 24, "Choose an hour from 0 to 23");
    ensure!(input.weekday < 7, "Choose a day of the week");
    ensure!(
        (1..=MOST).contains(&input.keep),
        "Keep between 1 and 1000 backups"
    );
    let timezone = input.timezone.trim();
    ensure!(
        timezone.is_empty() || timezone.parse::<chrono_tz::Tz>().is_ok(),
        "Enter a time zone such as Europe/Vienna"
    );
    let folder = input.folder.trim();
    if input.every != Every::Off {
        // Finds out now whether BillCraft can write there, not at night.
        new_file(check_folder(folder)?)?;
    }
    let new = Schedule {
        every: input.every,
        weekday: input.weekday,
        hour: input.hour,
        timezone: timezone.into(),
        folder: folder.into(),
        keep: input.keep,
        credentials: input.credentials,
        since: Some(now),
        paused: false,
    };
    store.try_update(|state| {
        let old = std::mem::replace(&mut state.settings.backup, new);
        let new = &mut state.settings.backup;
        let same = |a: &Schedule, b: &Schedule| {
            (a.every, a.hour, &a.timezone) == (b.every, b.hour, &b.timezone)
                && (a.weekday == b.weekday || a.every != Every::Weekly)
        };
        if old.active() && same(&old, new) {
            new.since = old.since;
        }
        Ok(())
    })?;
    *locked(&store.backups.not_before) = None;
    if !store.backups.running.load(Ordering::SeqCst) {
        let mut record = load(store)?;
        if record.failed.take().is_some() {
            store_record(store, &record)?;
        }
    }
    Ok(())
}

/// The path without links, or as it is if the folder is missing.
fn full(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.into())
}

fn inside(data: &Path, folder: &str) -> bool {
    !folder.is_empty() && full(Path::new(folder)).starts_with(full(data))
}

/// What the settings page shows.
pub(crate) fn view(store: &Store, now: DateTime<Utc>) -> Result<Value> {
    let schedule = store.read(|state| state.settings.backup.clone());
    // First, so that a backup that is over is also in the record.
    let running = store.backups.running.load(Ordering::SeqCst);
    let record = load(store)?;
    let next = times(&schedule, now).filter(|_| schedule.active());
    Ok(json!({
        "inside_data": inside(&store.dir, &schedule.folder),
        "running": running,
        "next": next.map(|(_, next)| next),
        "last": record.last,
        "failed": record.failed,
        "settings": schedule,
    }))
}

/// Why somebody has to look at the backups: a text for everybody, and the reason, which only
/// administrators may see. It can name an invoice of another organization.
pub(crate) fn problem(
    state: &State,
    db: &Connection,
    work: &Work,
    now: DateTime<Utc>,
) -> Result<Option<(&'static str, String)>> {
    let schedule = &state.settings.backup;
    let record = read_record(db)?;
    if !due(schedule, &record, now) {
        return Ok(None);
    }
    if let Some(failed) = record.failed {
        let text = "The scheduled backup failed. An administrator finds the reason under Settings → Backup & Restore";
        return Ok(Some((text, failed.error)));
    }
    let since = *locked(&work.due_since);
    let overdue = since.is_some_and(|since| now - since >= Duration::hours(OVERDUE_HOURS));
    Ok(overdue.then(|| ("The scheduled backup is overdue", String::new())))
}

#[cfg(test)]
mod tests;
