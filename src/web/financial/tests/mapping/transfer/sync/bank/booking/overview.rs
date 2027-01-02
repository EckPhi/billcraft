//! The open work that BillCraft sends to the ERP.
use super::*;
use crate::financial::contract::{OpenSection, OpenWork, SectionId};

const ADDRESS: &str = "https://billcraft.example.com/app";

impl World {
    async fn share(&self, enabled: bool, address: Value) -> StatusCode {
        let mut body = self.fixture.revision().await;
        body["enabled"] = json!(enabled);
        body["address"] = address;
        let path = "/api/erp-connection/overview";
        self.fixture.call("PUT", path, body).await.0
    }

    fn overviews(&self) -> Vec<Option<OpenWork>> {
        self.books().feed.overviews.clone()
    }

    /// The last overview, once it looks as expected.
    async fn overview(&self, filter: impl Fn(&OpenWork) -> bool) -> OpenWork {
        wait_for(|| {
            let last = self.overviews().pop().flatten();
            last.filter(|work| filter(work))
        })
        .await
    }

    async fn turned_off(&self) {
        wait_for(|| (self.overviews().last() == Some(&None)).then_some(())).await;
    }

    fn pending(&self, id: &str) {
        self.invoice(id, &[]);
        self.edit(id, |doc| doc.status = DocStatus::Pending);
    }
}

fn section(work: &OpenWork, id: SectionId) -> OpenSection {
    let mut sections = work.sections.iter();
    sections.find(|section| section.id == id).unwrap().clone()
}

fn waiting(work: &OpenWork) -> u32 {
    section(work, SectionId::Inbox).count
}

#[tokio::test]
async fn nothing_is_sent_until_an_administrator_turns_it_on() {
    let world = World::new().await;
    world.pending("secret");
    let _live = world.open().await;
    // The ERP only learns that this BillCraft could send it.
    world.turned_off().await;
    world.pending("another");
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(world.overviews(), [None]);
    let live = world.live(|_| true).await;
    assert_eq!(live["overview"]["enabled"], false);
    assert_eq!(live["overview"]["delivery"]["on"], false);

    assert_eq!(world.share(true, json!(ADDRESS)).await, StatusCode::OK);
    let work = world.overview(|work| waiting(work) == 2).await;
    assert_eq!(work.version, 1);
    let live = world
        .live(|live| live["overview"]["delivery"]["condition"] == "sent")
        .await;
    assert_eq!(live["overview"]["address"], ADDRESS);

    // The ERP forgets it again.
    assert_eq!(world.share(false, json!(ADDRESS)).await, StatusCode::OK);
    world.turned_off().await;
}

#[tokio::test]
async fn it_names_and_links_everything_that_is_open() {
    let office = Office::new().await;
    let world = &office.world;
    office.unpaid("late").await;
    office.due("late", ago(10));
    office.unpaid("soon").await;
    let soon = Utc::now().date_naive() + chrono::Days::new(10);
    office.due("soon", soon);
    world.sent("edited", &[]).await;
    world.in_erp("edited", |row| row.content.due_date = Some(ago(1)));
    world.pending("new");
    world.edit("new", |doc| {
        doc.vendor = "Example\n\u{7}Energy".into();
        doc.currency = Some("EUR".into());
        doc.amount = Some(12.5);
    });
    world.refresh().await;
    office.check().await;
    wait_for_issue(&office, "erp_sync:edited").await;
    assert_eq!(world.share(true, json!(ADDRESS)).await, StatusCode::OK);
    let _live = world.open().await;
    let work = world.overview(|_| true).await;

    let org = &world.fixture.org;
    let link = |rest: &str| Some(format!("{ADDRESS}/#/open/{org}/{rest}"));
    let inbox = section(&work, SectionId::Inbox);
    assert_eq!((inbox.count, inbox.url), (1, link("inbox")));
    let [entry] = &inbox.entries[..] else {
        panic!("{:?}", inbox.entries)
    };
    assert_eq!((&*entry.id, &*entry.kind), ("new", "review"));
    assert_eq!(entry.title.as_deref(), Some("Example Energy"));
    assert_eq!(
        entry.amount,
        Some(money("12.5", "EUR")).map(|money| Money { scale: 1, ..money })
    );
    assert_eq!(entry.url, link("inbox/new"));

    // Editing the due dates here made the posted ones differ as well.
    let records = section(&work, SectionId::ErpRecords);
    assert_eq!(records.count as usize, records.entries.len());
    let record = records.entries.iter().find(|entry| entry.id == "edited");
    let record = record.unwrap();
    assert_eq!(record.kind, "erp_sync");
    assert_eq!(record.url, link("erp_records/edited"));

    let issues = section(&work, SectionId::Issues);
    let late = issues
        .entries
        .iter()
        .find(|entry| entry.id == "overdue:late");
    let late = late.unwrap();
    assert_eq!(late.due, Some(ago(10)));
    assert_eq!(late.amount.as_ref().unwrap().amount, "100.00");
    assert_eq!(late.url, link("issues/overdue%3Alate"));
    assert!(!issues
        .entries
        .iter()
        .any(|entry| entry.id.ends_with(":soon")));
    assert_eq!(issues.count as usize, issues.entries.len());

    // What a person has set aside is no longer open.
    let issue = office.issue("overdue:late").await.unwrap();
    assert_eq!(
        office.decide(&issue, "ignored", "Paid in cash").await.0,
        StatusCode::OK
    );
    world
        .overview(|work| section(work, SectionId::Issues).count == issues.count - 1)
        .await;
}

async fn wait_for_issue(office: &Office, id: &str) {
    for _ in 0..500 {
        if office.issue(id).await.is_some() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{id} never came up");
}

#[tokio::test]
async fn texts_of_other_services_stay_in_billcraft() {
    let world = World::new().await;
    let org = world.fixture.org.clone();
    world.fixture.store.update(|state| {
        let mut entry: Integration = serde_json::from_value(json!({
            "id": "portal", "kind": "plugin", "org_id": org, "plugin_id": "portal", "name": "Example Portal",
            "created_at": "2026-12-01T00:00:00Z",
        }))
        .unwrap();
        entry.last_run.status = "failed".into();
        entry.last_run.message = "password hunter2 was refused".into();
        state.integrations.push(entry);
    });
    assert_eq!(world.share(true, Value::Null).await, StatusCode::OK);
    let _live = world.open().await;
    let work = world.overview(|_| true).await;
    let issues = section(&work, SectionId::Issues);
    let entry = issues
        .entries
        .iter()
        .find(|entry| entry.kind == "collection");
    let entry = entry.unwrap();
    assert_eq!(entry.title.as_deref(), Some("Example Portal"));
    assert_eq!(entry.url, None, "without an address there is no link");
    assert!(!json!(work).to_string().contains("hunter2"));
}

#[tokio::test]
async fn many_changes_cause_few_messages_and_a_complete_count() {
    let world = World::new().await;
    assert_eq!(world.share(true, json!(ADDRESS)).await, StatusCode::OK);
    let _live = world.open().await;
    world.overview(|_| true).await;
    let start = Instant::now();
    for number in 0..60 {
        world.pending(&format!("d{number}"));
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let work = world.overview(|work| waiting(work) == 60).await;
    let inbox = section(&work, SectionId::Inbox);
    assert_eq!(inbox.entries.len(), 50);
    let sent = world.overviews().len() as u128;
    assert!(sent <= 3 + start.elapsed().as_millis() / 600, "{sent}");

    // Nothing changed, so nothing is sent, although BillCraft saves other things meanwhile.
    let sent = world.overviews().len();
    world.fixture.store.update(|_| ());
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert_eq!(world.overviews().len(), sent);
}

#[tokio::test]
async fn it_is_sent_again_after_an_interruption() {
    let world = World::new().await;
    world.pending("one");
    assert_eq!(world.share(true, json!(ADDRESS)).await, StatusCode::OK);
    let _live = world.open().await;
    world.overview(|_| true).await;
    let sent = world.overviews().len();
    // The ERP was restored, so it no longer knows the position or the overview.
    world.books().feed.epoch = "restored".into();
    wait_for(|| (world.overviews().len() > sent).then_some(())).await;

    let sent = world.overviews().len();
    world.books().status = Some(503);
    world
        .live(|live| live["status"]["condition"] == "interrupted")
        .await;
    world.books().status = None;
    wait_for(|| (world.overviews().len() > sent).then_some(())).await;
}

#[tokio::test]
async fn it_belongs_to_one_company_and_ends_with_the_connection() {
    let world = World::new().await;
    world.pending("one");
    assert_eq!(world.share(true, json!(ADDRESS)).await, StatusCode::OK);
    let _live = world.open().await;
    world.overview(|_| true).await;

    // Another organization's invoices are not in it.
    let other = world.fixture.store.update(|state| {
        let mut org = state.organizations[0].clone();
        org.id = "other".into();
        state.organizations.push(org);
        "other".to_owned()
    });
    world.pending("foreign");
    world.edit("foreign", |doc| doc.org_id = other);
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert_eq!(waiting(&world.overview(|_| true).await), 1);

    assert_eq!(world.fixture.disable().await.0, StatusCode::OK);
    wait_for(|| (Arc::strong_count(&world.books().feed.waiting) == 1).then_some(())).await;
    let sent = world.overviews().len();
    world.pending("two");
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert_eq!(world.overviews().len(), sent);

    // The permission belongs to this ERP and company.
    let origin = world.books().origins[&world.fixture.org].clone();
    world.fixture.save(&origin, "Another GmbH").await;
    let live = world.live(|_| true).await;
    assert_eq!(live["overview"]["enabled"], false);
    assert_eq!(live["overview"]["address"], Value::Null);
}

#[tokio::test]
async fn a_rejected_credential_ends_it() {
    let world = World::new().await;
    assert_eq!(world.share(true, json!(ADDRESS)).await, StatusCode::OK);
    let _live = world.open().await;
    world.overview(|_| true).await;
    world.books().status = Some(401);
    for _ in 0..500 {
        if world.fixture.overview().await["connection"]["status"] == "disabled" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    world.books().status = None;
    let sent = world.overviews().len();
    world.pending("late");
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert_eq!(world.overviews().len(), sent);
}

#[tokio::test]
async fn an_erp_without_the_page_is_reported() {
    let world = World::new().await;
    assert_eq!(world.share(true, json!(ADDRESS)).await, StatusCode::OK);
    let old = plan(Operation::SendOverview, 404, false);
    world.books().plans.push(old);
    let _live = world.open().await;
    let live = world
        .live(|live| !live["overview"]["delivery"].is_null())
        .await;
    assert_eq!(live["overview"]["delivery"]["condition"], "module_outdated");
    // Everything else goes on.
    assert_eq!(live["status"]["condition"], "connected");
}

#[tokio::test]
async fn the_address_must_be_one_that_people_can_open() {
    let world = World::new().await;
    for address in [
        "javascript:alert(1)",
        "https://user:secret@example.com",
        "https://example.com/?a=b",
        "https://example.com/#/inbox",
        "example.com",
    ] {
        let status = world.share(true, json!(address)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{address}");
    }
    for (address, saved) in [
        ("http://127.0.0.1:8080/", json!("http://127.0.0.1:8080")),
        (" https://example.com/a/ ", json!("https://example.com/a")),
        ("  ", json!("")),
    ] {
        assert_eq!(world.share(true, json!(address)).await, StatusCode::OK);
        assert_eq!(world.live(|_| true).await["overview"]["address"], saved);
    }
}

#[tokio::test]
async fn a_failed_removal_is_shown_and_repeated_at_once_after_a_change() {
    let world = World::new().await;
    assert_eq!(world.share(true, json!(ADDRESS)).await, StatusCode::OK);
    let _live = world.open().await;
    world.overview(|_| true).await;
    // Each attempt repeats a failed request, and the pauses between the attempts grow.
    let down = (0..90).map(|_| plan(Operation::SendOverview, 503, false));
    world.books().plans.extend(down);
    assert_eq!(world.share(false, Value::Null).await, StatusCode::OK);
    let failed = |live: &Value| live["overview"]["delivery"]["condition"] == "failed";
    let live = world.live(failed).await;
    assert_eq!(live["overview"]["enabled"], false);
    wait_for(|| (world.count(Operation::SendOverview) > 12).then_some(())).await;
    world.books().plans.clear();
    let start = Instant::now();
    assert_eq!(world.share(true, json!("")).await, StatusCode::OK);
    let sent = world.overviews().len();
    wait_for(|| (world.overviews().len() > sent).then_some(())).await;
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[tokio::test]
async fn bank_accounts_stay_unnamed() {
    let (world, _worker, _) = bank_world().await;
    assert_eq!(world.share(true, json!(ADDRESS)).await, StatusCode::OK);
    let _live = world.open().await;
    let bank = |work: &OpenWork| {
        let issues = section(work, SectionId::Issues).entries;
        issues.into_iter().find(|entry| entry.kind == "bank_data")
    };
    world.books().status = None;
    world
        .books()
        .plans
        .extend((0..60).map(|_| plan(Operation::BookedTransactions, 503, false)));
    let request = "UPDATE erp_bank_windows SET due=0";
    world
        .fixture
        .store
        .db
        .lock()
        .unwrap()
        .execute(request, [])
        .unwrap();
    world.fixture.store.erp_wanted.notify_one();
    let work = world.overview(|work| bank(work).is_some()).await;
    let entry = bank(&work).unwrap();
    assert!(!json!(entry).to_string().contains(ACCOUNT), "{entry:?}");
    assert_eq!(entry.title, None);
    assert!(entry.url.unwrap().ends_with("/issues"), "only the list");
}

#[tokio::test]
async fn an_older_adapter_gets_nothing() {
    let world = World::new().await;
    world.fixture.store.update(|state| {
        for plugin in state.plugins.every_mut() {
            if let Some(endpoints) = plugin.definition["endpoints"].as_array_mut() {
                endpoints.retain(|endpoint| endpoint["operation"] != "send_overview");
            }
        }
    });
    world.fixture.enable().await;
    let _live = world.open().await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(world.count(Operation::SendOverview), 0);
    assert_eq!(world.live(|_| true).await["overview"], Value::Null);
}
