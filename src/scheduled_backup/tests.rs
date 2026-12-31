use super::*;
use crate::attention::{self, Issue, Kind};
use serde_json::json;

struct World {
    scratch: tempfile::TempDir,
    store: Arc<Store>,
}

fn at(time: &str) -> DateTime<Utc> {
    time.parse().unwrap()
}

fn input(folder: &Path, change: Value) -> Input {
    let mut input = json!({"every": "daily", "weekday": 0, "hour": 2, "timezone": "Europe/Vienna",
        "folder": folder, "keep": 2, "credentials": false});
    for (field, value) in change.as_object().unwrap() {
        input[field] = value.clone();
    }
    serde_json::from_value(input).unwrap()
}

impl World {
    /// A daily backup at 02:00 in Vienna, which is 01:00 UTC. It is turned on at noon.
    fn new() -> Self {
        let scratch = tempfile::tempdir().unwrap();
        std::fs::create_dir(scratch.path().join("backups")).unwrap();
        let store = Arc::new(Store::open(&scratch.path().join("data")).unwrap());
        let world = Self { scratch, store };
        world.save(json!({}), "2026-12-01T12:00:00Z").unwrap();
        world
    }

    fn folder(&self) -> PathBuf {
        self.scratch.path().join("backups")
    }

    fn save(&self, change: Value, now: &str) -> Result<()> {
        save(&self.store, input(&self.folder(), change), at(now))
    }

    fn add_invoice(&self, id: &str) {
        let doc = json!({"id": id, "org_id": self.store.org("").id, "type": "invoice",
            "date": "2026-11-01", "provider": "local", "pdf_file": format!("{id}.pdf"),
            "created_at": "2026-11-01T00:00:00Z"});
        let doc = serde_json::from_value(doc).unwrap();
        let pdf = format!("%PDF-{id}");
        self.store.store_document(doc, pdf.as_bytes()).unwrap();
    }

    /// The worker wakes up at this time.
    fn tick(&self, now: &str) {
        tick(&self.store, at(now));
    }

    fn files(&self) -> Vec<String> {
        let entries = std::fs::read_dir(self.folder()).unwrap();
        let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
        let mut names: Vec<_> = names.collect();
        names.sort();
        names
    }

    fn view(&self, now: &str) -> Value {
        view(&self.store, at(now)).unwrap()
    }

    fn issues(&self, now: &str) -> Vec<Issue> {
        let org = self.store.org("").id;
        let found = attention::overview(&self.store, &org, at(now)).unwrap();
        let backups = |issue: &Issue| issue.kind == Kind::Backup;
        found.issues.into_iter().filter(backups).collect()
    }
}

fn name(day: &str) -> String {
    format!("billcraft-backup-{day}-0200.zip")
}

#[test]
fn a_backup_is_written_once_at_the_chosen_hour() {
    let world = World::new();
    world.add_invoice("a");
    world.tick("2026-12-01T12:01:00Z");
    world.tick("2026-12-02T00:59:00Z");
    assert!(world.files().is_empty(), "the next time is not here yet");
    world.tick("2026-12-02T01:00:10Z");
    world.tick("2026-12-02T01:01:10Z");
    assert_eq!(world.files(), [name("2026-12-02")]);
    let view = world.view("2026-12-02T08:00:00Z");
    let size = std::fs::metadata(world.folder().join(name("2026-12-02")));
    assert_eq!(view["last"]["size"], size.unwrap().len());
    assert_eq!(
        at(view["last"]["at"].as_str().unwrap()),
        at("2026-12-02T01:00:10Z")
    );
    assert_eq!(
        at(view["next"].as_str().unwrap()),
        at("2026-12-03T01:00:00Z")
    );
    assert!(world.issues("2026-12-02T08:00:00Z").is_empty());

    let target = world.scratch.path().join("restored");
    crate::archive::restore(&world.folder().join(name("2026-12-02")), &target).unwrap();
    assert_eq!(
        std::fs::read(target.join("documents/a.pdf")).unwrap(),
        b"%PDF-a"
    );
    // The original installation may still write to the same folder.
    let restored = Arc::new(Store::open(&target).unwrap());
    assert!(restored.read(|state| state.settings.backup.paused));
    tick(&restored, at("2026-12-05T08:00:00Z"));
    assert_eq!(world.files().len(), 1);
}

#[test]
fn a_time_that_passed_while_billcraft_was_closed_is_made_up_for() {
    let world = World::new();
    world.tick("2026-12-04T16:30:00Z");
    world.tick("2026-12-04T17:30:00Z");
    assert_eq!(world.files(), ["billcraft-backup-2026-12-04-1730.zip"]);
}

#[test]
fn a_weekly_backup_waits_for_its_day() {
    let world = World::new();
    // 2026-12-01 is a Tuesday.
    world
        .save(
            json!({"every": "weekly", "weekday": 6}),
            "2026-12-01T12:00:00Z",
        )
        .unwrap();
    world.tick("2026-12-06T00:59:00Z");
    assert!(world.files().is_empty());
    world.tick("2026-12-06T01:00:00Z");
    world.tick("2026-12-12T23:00:00Z");
    assert_eq!(world.files(), [name("2026-12-06")]);
    let next = world.view("2026-12-12T23:00:00Z")["next"].clone();
    assert_eq!(at(next.as_str().unwrap()), at("2026-12-13T01:00:00Z"));
}

#[test]
fn an_hour_that_the_clocks_skip_or_repeat_has_one_backup() {
    let times = |now: &str| {
        let schedule = Schedule {
            every: Every::Daily,
            hour: 2,
            timezone: "Europe/Vienna".into(),
            ..Schedule::default()
        };
        times(&schedule, at(now)).unwrap()
    };
    // On 2026-03-29, 02:00 does not exist.
    let (last, next) = times("2026-03-29T00:30:00Z");
    assert_eq!(last, at("2026-03-28T01:00:00Z"));
    assert_eq!(next, at("2026-03-29T01:00:00Z"));
    // On 2026-10-25, 02:00 exists twice.
    assert_eq!(times("2026-10-25T00:00:00Z").0, at("2026-10-25T00:00:00Z"));
    assert_eq!(times("2026-10-25T01:30:00Z").0, at("2026-10-25T00:00:00Z"));
}

#[test]
fn only_old_files_of_the_schedule_are_removed() {
    let world = World::new();
    let folder = world.folder();
    std::fs::write(folder.join("billcraft-backup.zip"), "by hand").unwrap();
    std::fs::write(folder.join(name("2026-11-01")), "of another installation").unwrap();
    for day in 2..=3 {
        world.tick(&format!("2026-12-0{day}T01:00:00Z"));
    }
    // Somebody put another file in its place.
    std::fs::write(folder.join(name("2026-12-02")), "mine").unwrap();
    for day in 4..=6 {
        world.tick(&format!("2026-12-0{day}T01:00:00Z"));
    }
    let expected = [
        name("2026-11-01"),
        name("2026-12-02"),
        name("2026-12-05"),
        name("2026-12-06"),
        "billcraft-backup.zip".into(),
    ];
    assert_eq!(world.files(), expected);
}

#[test]
fn a_file_with_the_same_name_is_never_replaced() {
    let world = World::new();
    std::fs::write(world.folder().join(name("2026-12-02")), "other").unwrap();
    world.tick("2026-12-02T01:00:00Z");
    let second = "billcraft-backup-2026-12-02-0200-2.zip".to_owned();
    assert_eq!(world.files(), [second, name("2026-12-02")]);
    let first = std::fs::read(world.folder().join(name("2026-12-02")));
    assert_eq!(first.unwrap(), b"other");
}

#[test]
fn a_failed_backup_keeps_the_others_and_is_told_until_one_succeeds() {
    let world = World::new();
    world
        .save(json!({"keep": 1}), "2026-12-01T12:00:00Z")
        .unwrap();
    world.add_invoice("a");
    world.tick("2026-12-02T01:00:00Z");
    let pdf = world.store.pdf_path("a.pdf");
    std::fs::write(&pdf, "damaged").unwrap();
    world.tick("2026-12-03T01:00:00Z");
    assert_eq!(world.files(), [name("2026-12-02")], "nothing is left over");
    let view = world.view("2026-12-03T01:01:00Z");
    assert!(view["failed"]["error"].as_str().unwrap().contains("a.pdf"));
    assert_eq!(
        at(view["last"]["at"].as_str().unwrap()),
        at("2026-12-02T01:00:00Z")
    );
    let issues = world.issues("2026-12-03T01:01:00Z");
    assert_eq!(issues.len(), 1);
    assert!(issues[0].detail.contains("failed"), "{}", issues[0].detail);
    // The invoice can be of another organization.
    assert!(!issues[0].detail.contains("a.pdf"));

    std::fs::write(&pdf, "%PDF-a").unwrap();
    world.tick("2026-12-03T01:14:00Z");
    assert_eq!(
        world.issues("2026-12-03T01:14:00Z").len(),
        1,
        "it waits before it tries again"
    );
    world.tick("2026-12-03T01:15:00Z");
    assert!(world.issues("2026-12-03T01:16:00Z").is_empty());
    assert_eq!(world.files(), ["billcraft-backup-2026-12-03-0215.zip"]);
}

#[test]
fn a_folder_that_is_gone_is_not_created() {
    let world = World::new();
    let away = world.scratch.path().join("away");
    std::fs::rename(world.folder(), &away).unwrap();
    world.tick("2026-12-02T01:00:00Z");
    assert!(!world.folder().exists());
    let error = world.view("2026-12-02T01:01:00Z")["failed"]["error"].clone();
    assert!(
        error.as_str().unwrap().contains("does not exist"),
        "{error}"
    );
    // Saving again tries again at once.
    std::fs::rename(&away, world.folder()).unwrap();
    world.save(json!({}), "2026-12-02T01:02:00Z").unwrap();
    world.tick("2026-12-02T01:03:00Z");
    assert_eq!(world.files().len(), 1);
}

#[test]
fn an_interrupted_backup_is_cleaned_up() {
    let world = World::new();
    let partial = world.folder().join(".billcraft-backup-abc.partial");
    let other = world.folder().join(".billcraft-backup-other.partial");
    std::fs::write(&partial, "half").unwrap();
    std::fs::write(&other, "of another installation").unwrap();
    let mut record = load(&world.store).unwrap();
    let unplugged = world
        .scratch
        .path()
        .join("unplugged/.billcraft-backup-x.partial");
    record.partial = vec![partial.clone(), unplugged.clone()];
    store_record(&world.store, &record).unwrap();
    // Also if the schedule is off by now.
    world
        .save(json!({"every": "off"}), "2026-12-01T12:00:00Z")
        .unwrap();
    clean_up(&world.store);
    assert!(!partial.exists());
    assert!(other.exists());
    assert_eq!(load(&world.store).unwrap().partial, [unplugged]);
}

#[test]
fn a_clock_that_was_wrong_does_not_stop_the_backups() {
    let world = World::new();
    world
        .save(json!({"hour": 3}), "2030-01-01T12:00:00Z")
        .unwrap();
    world.tick("2030-01-02T03:00:00Z");
    assert_eq!(world.files().len(), 1);
    world.tick("2026-12-05T03:00:00Z");
    world.tick("2026-12-05T03:01:00Z");
    assert_eq!(world.files().len(), 2);
    // A small correction does not cause a second backup.
    world.tick("2026-12-06T02:00:01Z");
    world.tick("2026-12-06T01:59:59Z");
    world.tick("2026-12-06T02:00:02Z");
    assert_eq!(world.files().len(), 2, "two are kept");
    let last = world.view("2026-12-06T02:01:00Z")["last"]["at"].clone();
    assert_eq!(at(last.as_str().unwrap()), at("2026-12-06T02:00:01Z"));

    std::fs::remove_dir_all(world.folder()).unwrap();
    world.tick("2030-01-02T03:00:00Z");
    std::fs::create_dir(world.folder()).unwrap();
    world.tick("2026-12-07T02:00:00Z");
    assert_eq!(
        world.files().len(),
        1,
        "the next attempt does not wait until 2030"
    );
}

#[test]
fn files_on_a_disk_that_comes_back_are_removed_later() {
    let world = World::new();
    world.tick("2026-12-02T01:00:00Z");
    world.tick("2026-12-03T01:00:00Z");
    // Only the empty mount point is left.
    let away = world.scratch.path().join("away");
    std::fs::rename(world.folder(), &away).unwrap();
    std::fs::create_dir(world.folder()).unwrap();
    world.tick("2026-12-04T01:00:00Z");
    std::fs::remove_dir_all(world.folder()).unwrap();
    std::fs::rename(&away, world.folder()).unwrap();
    world.tick("2026-12-05T01:00:00Z");
    assert_eq!(world.files(), [name("2026-12-03"), name("2026-12-05")]);
}

#[test]
fn the_same_folder_can_be_written_in_another_way() {
    let world = World::new();
    world.tick("2026-12-02T01:00:00Z");
    let same = world.folder().join("../backups/");
    world
        .save(json!({"folder": same, "keep": 1}), "2026-12-02T12:00:00Z")
        .unwrap();
    world.tick("2026-12-03T01:00:00Z");
    assert_eq!(world.files(), [name("2026-12-03")]);
}

#[test]
fn a_backup_that_does_not_come_is_overdue() {
    let world = World::new();
    // Something else holds up the worker.
    let _running = Running::start(&world.store).unwrap();
    world.tick("2026-12-02T01:00:00Z");
    assert!(world.issues("2026-12-02T03:59:00Z").is_empty());
    let issues = world.issues("2026-12-02T04:01:00Z");
    assert_eq!(issues.len(), 1);
    assert!(issues[0].detail.contains("overdue"), "{}", issues[0].detail);
    world
        .save(json!({"every": "off"}), "2026-12-02T05:00:00Z")
        .unwrap();
    assert!(world.issues("2026-12-02T05:00:00Z").is_empty());
}

#[test]
fn a_person_can_start_a_backup() {
    let world = World::new();
    world
        .save(json!({"every": "off"}), "2026-12-01T12:00:00Z")
        .unwrap();
    let saved = by_hand(&world.store)
        .unwrap()
        .write(at("2026-12-01T14:00:00Z"))
        .unwrap();
    assert_eq!(world.files(), [saved.name]);
    assert_eq!(world.view("2026-12-01T14:01:00Z")["next"], Value::Null);
    let _running = Running::start(&world.store).unwrap();
    assert!(by_hand(&world.store).is_err());
    assert_eq!(world.view("2026-12-01T14:01:00Z")["running"], true);
}

#[test]
fn a_deleted_backup_can_be_written_again_in_the_same_minute() {
    let world = World::new();
    let change = json!({"every": "off", "keep": 1});
    world.save(change, "2026-12-01T12:00:00Z").unwrap();
    let write = || {
        by_hand(&world.store)
            .unwrap()
            .write(at("2026-12-01T14:00:00Z"))
    };
    let first = write().unwrap();
    std::fs::remove_file(world.folder().join(&first.name)).unwrap();
    assert_eq!(write().unwrap().name, first.name);
    assert_eq!(world.files(), [first.name]);
}

#[test]
fn settings_are_checked() {
    let world = World::new();
    let file = world.folder().join("file");
    std::fs::write(&file, "").unwrap();
    for wrong in [
        json!({"hour": 24}),
        json!({"weekday": 7}),
        json!({"keep": 0}),
        json!({"timezone": "Vienna"}),
        json!({"folder": ""}),
        json!({"folder": "relative/folder"}),
        json!({"folder": world.scratch.path().join("missing")}),
        json!({"folder": file}),
    ] {
        assert!(
            world.save(wrong.clone(), "2026-12-01T12:00:00Z").is_err(),
            "{wrong}"
        );
    }
    // A folder that is not connected must not stop anybody from turning the backups off.
    let missing = world.scratch.path().join("missing");
    let off = json!({"every": "off", "folder": missing});
    world.save(off, "2026-12-01T12:00:00Z").unwrap();
    assert_eq!(world.files(), ["file"], "the check leaves nothing behind");
}

#[test]
fn a_folder_inside_the_data_folder_is_pointed_out() {
    let world = World::new();
    assert_eq!(world.view("2026-12-01T12:00:00Z")["inside_data"], false);
    let inside = world.store.dir.join("documents/../exports");
    world
        .save(json!({"folder": inside}), "2026-12-01T12:00:00Z")
        .unwrap();
    assert_eq!(world.view("2026-12-01T12:00:00Z")["inside_data"], true);
}

#[test]
fn credentials_are_only_included_on_request() {
    let world = World::new();
    world
        .store
        .update(|state| state.settings.smtp.password = "secret-password".into());
    let includes = |file: &str| {
        let file = std::fs::File::open(world.folder().join(file)).unwrap();
        let mut zip = zip::ZipArchive::new(file).unwrap();
        let mut entry = zip.by_name("billcraft-backup.json").unwrap();
        let mut text = String::new();
        std::io::Read::read_to_string(&mut entry, &mut text).unwrap();
        text.contains("secret-password")
    };
    world.tick("2026-12-02T01:00:00Z");
    assert!(!includes(&name("2026-12-02")));
    world
        .save(json!({"credentials": true}), "2026-12-02T12:00:00Z")
        .unwrap();
    world.tick("2026-12-03T01:00:00Z");
    assert!(includes(&name("2026-12-03")));
}
