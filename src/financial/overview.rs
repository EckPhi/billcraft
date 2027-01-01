//! What is open in BillCraft, for the BillCraft page in the ERP. BillCraft sends it over the live
//! connection, so the ERP needs no access to BillCraft. An administrator turns it on.
//!
//! The ERP shows it to everybody who can read supplier invoices of the company. So it contains only
//! the fields below: no texts of errors, no bank details and nothing about credentials.
use super::contract::{Money, OpenEntry, OpenSection, OpenWork, Request, Scope, SectionId};
use super::live::seconds;
use super::service::{self, with_org, Error, Outcome, Session};
use super::{preview, transport};
use crate::attention::{self, Action, Issue, Kind};
use crate::model::{DocStatus, Document, State};
use crate::store::{hex, Store};
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Raised with every change that an ERP module could misunderstand.
const VERSION: u32 = 1;
/// The entries in each section. The count is always complete.
const MAX_ENTRIES: usize = 50;
const MAX_TEXT: usize = 140;
/// How often to look for changes. This only asks SQLite for a number.
const LOOK: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 2000 });
/// Collecting everything takes a moment, so it does not follow each change at once.
const COLLECT: Duration = seconds(5);
/// Many changes in a short time go out together.
const SEND: Duration = seconds(30);
/// Invoices also become overdue without a change in BillCraft.
const AGAIN: Duration = Duration::from_secs(3600);

/// Adds the settings to the table of the live connection.
pub(crate) fn migrate(db: &Connection) -> rusqlite::Result<()> {
    for column in [
        "overview INTEGER NOT NULL DEFAULT 0",
        "address TEXT",
        // Whether people in the ERP may link invoices.
        "links INTEGER NOT NULL DEFAULT 0",
        // Whether vendors are kept in sync.
        "vendors INTEGER NOT NULL DEFAULT 0",
    ] {
        let name = column.split(' ').next().unwrap_or_default();
        let exists: bool = db.query_row(
            "SELECT count(*) > 0 FROM pragma_table_info('erp_live') WHERE name=?1",
            [name],
            |row| row.get(0),
        )?;
        if !exists {
            db.execute_batch(&format!("ALTER TABLE erp_live ADD COLUMN {column}"))?;
        }
    }
    Ok(())
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct Setting {
    on: bool,
    /// Where people open BillCraft, for the links in the ERP.
    address: Option<String>,
}

fn setting(db: &Connection, connection: &str, company: &str) -> rusqlite::Result<Setting> {
    let found = db
        .query_row(
            "SELECT overview, address FROM erp_live WHERE connection=?1 AND company=?2",
            [connection, company],
            |row| {
                Ok(Setting {
                    on: row.get(0)?,
                    address: row.get(1)?,
                })
            },
        )
        .optional()?;
    Ok(found.unwrap_or_default())
}

/// Where people open BillCraft, if an administrator has said so.
pub(super) fn address(db: &Connection, scope: &Scope) -> rusqlite::Result<Option<String>> {
    Ok(setting(db, &scope.connection, &scope.company)?.address)
}

fn setting_of(db: &Connection, org: &str, revision: &str) -> Result<Setting, Error> {
    let record = service::seen(db, org, revision)?;
    Ok(setting(db, &record.id, &record.company)?)
}

/// Whether the ERP got the last overview.
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case", tag = "condition")]
pub(super) enum Delivery {
    Sent {
        at: i64,
        /// Otherwise the ERP was told to delete the previous one.
        on: bool,
    },
    /// The module in the ERP has no page yet.
    ModuleOutdated,
    Failed {
        outcome: Outcome,
        http_status: Option<u16>,
    },
}

#[derive(Serialize)]
pub(super) struct View {
    enabled: bool,
    /// `null` until somebody decides about it, and empty for no links.
    address: Option<String>,
    /// Missing until the first attempt with this setting.
    delivery: Option<Delivery>,
}

/// Whether the adapter can send the overview.
pub(super) fn supported(definition: &serde_json::Value) -> bool {
    transport::offers(definition, super::contract::Operation::SendOverview)
}

pub(super) fn view(
    db: &Connection,
    record: &super::storage::Record,
    delivery: Option<Delivery>,
) -> rusqlite::Result<View> {
    let setting = setting(db, &record.id, &record.company)?;
    Ok(View {
        enabled: setting.on,
        address: setting.address,
        delivery: delivery
            .filter(|delivery| !matches!(delivery, Delivery::Sent { on, .. } if *on != setting.on)),
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub revision: String,
    pub enabled: bool,
    /// If it is empty, the entries in the ERP have no links.
    pub address: Option<String>,
}

/// The address without a slash at the end. It is only opened by people, so HTTP is possible.
fn clean_address(address: &str) -> Option<String> {
    let url = reqwest::Url::parse(address.trim()).ok()?;
    let plain = matches!(url.scheme(), "http" | "https")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none();
    let address = url.as_str().trim_end_matches('/');
    (plain && address.len() <= 500).then(|| address.to_owned())
}

pub fn configure(store: &Store, org: &str, input: &Input) -> Result<service::Overview, Error> {
    let address = input.address.as_deref().map(str::trim);
    let address = address
        .map(|address| {
            if address.is_empty() {
                return Ok(String::new());
            }
            clean_address(address).ok_or(Error::Invalid(
                "Enter the address where people open BillCraft, starting with https:// or http://",
            ))
        })
        .transpose()?;
    with_org(store, org, |_, db| {
        let record = service::seen(db, org, &input.revision)?;
        db.execute(
            "INSERT INTO erp_live(connection, company, overview, address) VALUES(?1, ?2, ?3, ?4)
             ON CONFLICT(connection, company) DO UPDATE
             SET overview=excluded.overview, address=excluded.address",
            params![record.id, record.company, input.enabled, address],
        )?;
        Ok(())
    })?;
    service::overview(store, org)
}

/// Builds the links that `openFromErp` in the web interface understands.
pub(super) struct Links<'a> {
    address: Option<&'a str>,
    org: &'a str,
    /// The ERP never gets it, so an ID that is hashed with it cannot be guessed.
    secret: &'a str,
}

impl<'a> Links<'a> {
    /// Links to invoices need no secret, because their ID is the one in the web interface.
    pub(super) fn of(address: Option<&'a str>, org: &'a str) -> Self {
        Self {
            address,
            org,
            secret: "",
        }
    }

    pub(super) fn invoice(&self, id: &str) -> Option<String> {
        self.build("invoices", Some(id))
    }

    /// Where people decide about vendors.
    pub(super) fn vendors(&self) -> Option<String> {
        self.build("vendors", None)
    }

    fn to(&self, section: SectionId, id: Option<&str>) -> Option<String> {
        self.build(section.name(), id)
    }

    fn build(&self, section: &str, id: Option<&str>) -> Option<String> {
        let part = |text: &str| -> String {
            text.bytes()
                .map(|byte| match byte {
                    b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z' | b'-' | b'_' => {
                        char::from(byte).to_string()
                    }
                    _ => format!("%{byte:02X}"),
                })
                .collect()
        };
        let address = self.address.filter(|address| !address.is_empty())?;
        let mut url = format!("{address}/#/open/{}/{}", part(self.org), section);
        if let Some(id) = id {
            url = format!("{url}/{}", part(id));
        }
        Some(url)
    }

    fn section(&self, id: SectionId, count: usize, entries: Vec<OpenEntry>) -> OpenSection {
        OpenSection {
            id,
            count: u32::try_from(count).unwrap_or(u32::MAX),
            url: self.to(id, None),
            entries,
        }
    }
}

/// One line without control characters, or nothing.
pub(super) fn short(text: &str) -> Option<String> {
    let text = text.split(|c: char| c.is_control() || c.is_whitespace());
    let text = text.filter(|word| !word.is_empty()).collect::<Vec<_>>();
    let text: String = text.join(" ").chars().take(MAX_TEXT).collect();
    (!text.is_empty()).then_some(text)
}

pub(super) fn total(doc: &Document) -> Option<Money> {
    let amount = preview::total(doc)?;
    let decimals = amount.split_once('.').map_or(0, |(_, digits)| digits.len());
    let money = Money {
        scale: u8::try_from(decimals).ok()?,
        currency: doc.currency.as_deref()?.trim().to_uppercase(),
        amount,
    };
    money.is_valid().then_some(money)
}

fn waiting(links: &Links<'_>, doc: &Document) -> OpenEntry {
    OpenEntry {
        id: doc.id.clone(),
        kind: "review".into(),
        title: short(&doc.vendor),
        invoice_number: short(doc.number_or_file()),
        invoice_date: doc.date.parse().ok(),
        month: None,
        amount: total(doc),
        due: None,
        url: links.to(SectionId::Inbox, Some(&doc.id)),
    }
}

fn issue(links: &Links<'_>, state: &State, issue: &Issue) -> OpenEntry {
    let kind = json!(issue.kind).as_str().unwrap_or_default().to_owned();
    let section = section_of(issue);
    let id = match (section, &issue.document) {
        // The page about ERP records knows them by their invoice.
        (SectionId::ErpRecords, _) => issue.id.split_once(':').map_or("", |(_, id)| id),
        _ => &issue.id,
    };
    // This ID contains the one of a bank account, which can even be its number.
    let (id, linked) = match issue.kind {
        Kind::BankData => {
            let digest = hex(&Sha256::digest(format!("{}:{id}", links.secret)));
            (format!("bank_data:{}", &digest[..16]), None)
        }
        _ => (id.to_owned(), Some(id)),
    };
    // What the issue is about, if not an invoice. `issue.detail` can contain texts of other services.
    let title = short(&issue.vendor).or_else(|| {
        let destination = issue.destination.as_ref().and_then(|id| {
            let mut known = state.destinations.iter();
            known.find(|entry| entry.id == *id).map(|entry| &entry.name)
        });
        let integration = issue.integration.as_ref().and_then(|id| {
            let mut known = state.integrations.iter();
            known.find(|entry| entry.id == *id).map(|entry| &entry.name)
        });
        let plugin = issue.plugin.as_ref().map(|(_, id)| id);
        short(destination.or(integration).or(plugin)?)
    });
    OpenEntry {
        id,
        title,
        invoice_number: short(&issue.invoice_number),
        invoice_date: issue.invoice_date.parse().ok(),
        month: issue
            .months
            .first()
            .filter(|_| issue.kind == Kind::MonthlyExport)
            .cloned(),
        amount: issue.amount.clone(),
        due: issue.due,
        url: links.to(section, linked),
        kind,
    }
}

const fn section_of(issue: &Issue) -> SectionId {
    match issue.kind {
        Kind::ErpSync => SectionId::ErpRecords,
        _ => SectionId::Issues,
    }
}

/// Everything that is open at this moment.
fn collect(
    store: &Store,
    org: &str,
    address: Option<&str>,
    secret: &str,
    now: DateTime<Utc>,
) -> anyhow::Result<OpenWork> {
    let links = Links {
        address,
        org,
        secret,
    };
    let mut open = attention::outside(store, org, now)?.issues;
    // Nobody has to do anything about an invoice before it is due. A backup is not about the ERP,
    // and the key of the ERP connection is replaced in BillCraft.
    open.retain(|issue| {
        issue.state == Action::Open
            && !matches!(issue.kind, Kind::NotDue | Kind::Backup | Kind::ErpKey)
    });
    // The kinds are in the order of their importance.
    open.sort_by(|a, b| {
        let key = |issue: &Issue| (issue.kind, issue.due.is_none(), issue.due);
        key(a).cmp(&key(b)).then_with(|| a.id.cmp(&b.id))
    });
    Ok(store.read(|state| {
        let mut inbox: Vec<_> = state
            .documents
            .iter()
            .filter(|doc| {
                doc.org_id == org
                    && doc.deleted_at.is_none()
                    && doc.status == DocStatus::Pending
                    && !crate::test_invoices::held(doc)
            })
            .collect();
        inbox.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        let entries = inbox.iter().take(MAX_ENTRIES);
        let entries = entries.map(|doc| waiting(&links, doc)).collect();
        let mut sections = vec![links.section(SectionId::Inbox, inbox.len(), entries)];
        for id in [SectionId::ErpRecords, SectionId::Issues] {
            let found: Vec<_> = open
                .iter()
                .filter(|issue| section_of(issue) == id)
                .collect();
            let entries = found.iter().take(MAX_ENTRIES);
            let entries = entries.map(|entry| issue(&links, state, entry)).collect();
            sections.push(links.section(id, found.len(), entries));
        }
        OpenWork {
            version: VERSION,
            made_at: now.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
            sections,
        }
    }))
}

/// A number that changes with everything that BillCraft saves.
pub(super) fn saved_changes(store: &Store) -> Option<i64> {
    let db = match store.db.try_lock() {
        Ok(db) => db,
        Err(std::sync::TryLockError::Poisoned(error)) => error.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return None,
    };
    db.query_row("SELECT total_changes()", [], |row| row.get(0))
        .ok()
}

/// What the ERP has, and when to look again.
#[derive(Default)]
struct Sent {
    /// The connection that got it. After an interruption, the ERP may have lost it.
    contact: u32,
    setting: Setting,
    digest: String,
    at: Option<Instant>,
    /// The state of the data when it was last collected.
    changes: i64,
    collected: Option<Instant>,
}

impl Sent {
    fn is_current(&self, contact: u32, setting: &Setting) -> bool {
        self.at.is_some() && self.contact == contact && self.setting == *setting
    }

    /// Whether to collect everything again, although the ERP has an overview.
    fn is_due(&self, changes: i64) -> bool {
        let passed = |since: Option<Instant>, time| since.is_none_or(|at| at.elapsed() >= time);
        (changes != self.changes || passed(self.collected, AGAIN))
            && passed(self.collected, COLLECT)
            && passed(self.at, SEND)
    }
}

/// The setting and the contact that an attempt used.
type Basis = (Option<Setting>, Option<u32>);

/// Sends the overview while the live connection works. Ends if the adapter cannot.
pub(super) async fn keep_sent(store: Arc<Store>, org: String, revision: String, reader: String) {
    let mut failures = 0_u32;
    loop {
        let mut tried = None;
        let error =
            match converse(&store, &org, &revision, &reader, &mut failures, &mut tried).await {
                Ok(()) => return,
                Err(error) => error,
            };
        failures += 1;
        let mut least = Duration::ZERO;
        let mut pause = seconds((1_u64 << failures.min(9)).min(300));
        let delivery = match error {
            // The settings changed, or the live connection reports it.
            Error::Missing
            | Error::Changed(_)
            | Error::Invalid(_)
            | Error::NotFound(_)
            | Error::Erp(_, Some(401 | 409)) => None,
            Error::Erp(Outcome::EndpointMissing, _) | Error::Erp(_, Some(417)) => {
                pause = seconds(300);
                Some(Delivery::ModuleOutdated)
            }
            Error::RateLimited(wait) => {
                pause = pause.max(wait);
                least = wait;
                Some(Delivery::Failed {
                    outcome: Outcome::RateLimited,
                    http_status: Some(429),
                })
            }
            Error::Erp(outcome, http_status) => Some(Delivery::Failed {
                outcome,
                http_status,
            }),
            Error::Storage(error) => {
                eprintln!("Could not collect the open work for the ERP: {error:#}");
                None
            }
        };
        store.erp_live.deliver(&org, &revision, delivery);
        let start = Instant::now();
        let now = || {
            let setting = with_org(&store, &org, |_, db| setting_of(db, &org, &revision)).ok();
            (setting, store.erp_live.contact(&org, &revision))
        };
        // The attempt can have taken long, so compare with what it used.
        let before = tried.unwrap_or_else(now);
        // A person who changes the setting does not have to wait, and the ERP may have been updated.
        while start.elapsed() < pause && (start.elapsed() < least || now() == before) {
            tokio::time::sleep(LOOK).await;
        }
    }
}

async fn converse(
    store: &Arc<Store>,
    org: &str,
    revision: &str,
    reader: &str,
    failures: &mut u32,
    tried: &mut Option<Basis>,
) -> Result<(), Error> {
    let able = with_org(store, org, |state, db| {
        Ok(service::usable(state, db, org)?.is_some_and(|(_, entry)| supported(&entry.definition)))
    })?;
    if !able {
        return Ok(());
    }
    let (_alive, lifeline) = tokio::sync::watch::channel(());
    let session = Session::open_live(store, org, revision, lifeline).await?;
    let connection = with_org(store, org, |_, db| Ok(service::seen(db, org, revision)?.id))?;
    let mut sent = Sent::default();
    loop {
        tokio::time::sleep(LOOK).await;
        let Some(contact) = store.erp_live.contact(org, revision) else {
            continue;
        };
        let Some(changes) = saved_changes(store) else {
            continue;
        };
        let setting = with_org(store, org, |_, db| setting_of(db, org, revision))?;
        let on = setting.on;
        let current = sent.is_current(contact, &setting);
        if current && !(setting.on && sent.is_due(changes)) {
            continue;
        }
        *tried = Some((Some(setting.clone()), Some(contact)));
        let work = if setting.on {
            let (store, org, address) = (store.clone(), org.to_owned(), setting.address.clone());
            let secret = connection.clone();
            // Reading every invoice must not block other tasks.
            let work = tokio::task::spawn_blocking(move || {
                collect(&store, &org, address.as_deref(), &secret, Utc::now())
            });
            let work = work.await.map_err(|error| Error::Storage(error.into()))?;
            Some(work.map_err(Error::Storage)?)
        } else {
            // Also tells the ERP that this BillCraft could send it.
            None
        };
        // An administrator can have changed it meanwhile.
        if with_org(store, org, |_, db| setting_of(db, org, revision))? != setting {
            continue;
        }
        sent.collected = Some(Instant::now());
        sent.changes = changes;
        let digest = hex(&Sha256::digest(
            json!(work.as_ref().map(|work| &work.sections)).to_string(),
        ));
        if current && digest == sent.digest {
            continue;
        }
        let request = Request::SendOverview {
            reader: reader.to_owned(),
            overview: work,
        };
        let Some((super::contract::Data::SendOverview(()), _)) = session.ask(request, None).await?
        else {
            return Err(Error::Erp(Outcome::AdapterError, None));
        };
        *failures = 0;
        sent = Sent {
            contact,
            setting,
            digest,
            at: Some(Instant::now()),
            ..sent
        };
        let at = super::transfer::now();
        store
            .erp_live
            .deliver(org, revision, Some(Delivery::Sent { at, on }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table_from_before_the_overview_gets_its_columns_once() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(super::super::live::SCHEMA).unwrap();
        let old = "INSERT INTO erp_live(connection, company, position, uploads) VALUES('c', 'x', 'e:1', 1)";
        db.execute(old, []).unwrap();
        for _ in 0..2 {
            migrate(&db).unwrap();
        }
        assert_eq!(setting(&db, "c", "x").unwrap(), Setting::default());
        let kept = "SELECT position || uploads FROM erp_live";
        let kept: String = db.query_row(kept, [], |row| row.get(0)).unwrap();
        assert_eq!(kept, "e:11");
    }

    #[test]
    fn the_erp_does_not_hear_about_test_invoices() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let org = store.org("").id;
        for (id, provider) in [("real", "local"), ("made", "test")] {
            let doc = serde_json::json!({
                "id": id, "org_id": org, "type": "invoice", "date": "2026-12-01",
                "provider": provider, "status": "pending", "pdf_file": "",
                "created_at": "2026-12-01T00:00:00Z",
                "metadata": {"test_invoice": {"export": false, "expected": {}}}
            });
            let doc = serde_json::from_value(doc).unwrap();
            assert!(store.store_document(doc, id.as_bytes()).is_ok());
        }
        let open = collect(&store, &org, None, "", Utc::now()).unwrap();
        let inbox = serde_json::to_value(&open.sections[0]).unwrap();
        assert_eq!(inbox["count"], 1, "{inbox}");
        assert_eq!(inbox["entries"].as_array().unwrap().len(), 1);
    }
}
