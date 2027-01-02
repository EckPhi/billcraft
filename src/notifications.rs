//! Tells people about open issues once a day, by email, webhook or a service such as
//! ntfy. A message is saved before it is
//! sent. After a definite failure it is sent again. If nobody knows whether it arrived, only a
//! person sends it again.
use crate::attention::{self, Action, Issue, Kind, Overview};
use crate::export::package::http_url;
use crate::export::{host, runtime::Failure};
use crate::language::{self, translate};
use crate::model::{new_id, FailureCode, Organization, SmtpSettings};
use crate::store::Store;
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Duration, NaiveDate, Timelike, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

mod service;

pub(crate) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS notifications (
        id TEXT PRIMARY KEY, org TEXT NOT NULL,
        -- The local date of the last attempt. There is one for each day at most.
        day TEXT NOT NULL,
        -- waiting | sending | sent | uncertain | obsolete
        status TEXT NOT NULL,
        attempts INTEGER NOT NULL DEFAULT 0, next_attempt INTEGER NOT NULL DEFAULT 0,
        error TEXT, updated_at TEXT NOT NULL,
        -- Of the content. Another content gets another ID.
        digest TEXT NOT NULL DEFAULT ''
    );
    CREATE INDEX IF NOT EXISTS notification_org ON notifications(org, day);
    -- The last hour in which the open issues of an organization were read.
    CREATE TABLE IF NOT EXISTS notification_checks (org TEXT PRIMARY KEY, hour INTEGER NOT NULL);
    -- What a notification told about each open issue. A solved issue is removed here.
    CREATE TABLE IF NOT EXISTS notified_issues (
        org TEXT NOT NULL, issue TEXT NOT NULL, facts TEXT NOT NULL,
        notification TEXT NOT NULL, PRIMARY KEY(org, issue)
    );
";

/// Longest list of issues in one message.
const LISTED: usize = 100;
const HISTORY: usize = 10;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    #[default]
    Email,
    Webhook,
    /// A chat or push service.
    Service,
}

/// Everything is off until a person turns it on.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub channel: Channel,
    #[serde(default)]
    pub recipient: String,
    /// Can contain a secret.
    #[serde(default)]
    pub url: String,
    /// The address of a chat or push service. It usually contains a secret.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub service: String,
    /// The hour of the day in the time zone of the organization.
    #[serde(default)]
    pub hour: u8,
    /// Remind about unpaid invoices this many days before they are due.
    #[serde(default)]
    pub before_due: Option<u8>,
    #[serde(default)]
    pub overdue: bool,
    /// A monthly export is incomplete, failed or out of date.
    #[serde(default)]
    pub monthly_export: bool,
    /// Invoices could not be collected, for example because a sign-in expired.
    #[serde(default)]
    pub collection: bool,
    /// A regular invoice of a vendor did not arrive.
    #[serde(default)]
    pub missing_invoices: bool,
    /// A vendor sent a payment reminder.
    #[serde(default)]
    pub payment_reminders: bool,
    /// The scheduled backup failed or is overdue.
    #[serde(default)]
    pub backup: bool,
    /// Missing tags and PDFs, failed exports, ERP records, keys and bank data.
    #[serde(default)]
    pub other: bool,
    /// Also names vendors, invoices, amounts and accounts, instead of only numbers.
    #[serde(default)]
    pub details: bool,
    /// The language of emails and of messages to a service, such as `de`. Empty: English.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub language: String,
    /// Set in a restored copy, so that only one installation sends messages.
    #[serde(default)]
    pub paused: bool,
}

impl Settings {
    fn payments(&self) -> bool {
        self.before_due.is_some() || self.overdue
    }

    fn active(&self) -> bool {
        !self.paused
            && (self.payments()
                || self.monthly_export
                || self.collection
                || self.missing_invoices
                || self.payment_reminders
                || self.backup
                || self.other)
    }

    pub fn check(&self) -> Result<()> {
        ensure!(
            self.language.is_empty() || language::CODES.contains(&self.language.as_str()),
            "Choose a language that BillCraft has"
        );
        ensure!(self.hour < 24, "Choose an hour from 0 to 23");
        ensure!(
            self.before_due.is_none_or(|days| days <= 60),
            "Remind at most 60 days before the due date"
        );
        // Settings can be saved before the channel is ready, as long as nothing is turned on.
        let empty = match self.channel {
            Channel::Email => &self.recipient,
            Channel::Webhook => &self.url,
            Channel::Service => &self.service,
        };
        if !self.active() && empty.is_empty() {
            return Ok(());
        }
        match self.channel {
            Channel::Email => ensure!(
                self.recipient.parse::<lettre::message::Mailbox>().is_ok(),
                "Enter the email address for notifications"
            ),
            Channel::Webhook => {
                http_url(&self.url)?;
            }
            Channel::Service => {
                service::target(&self.service)?;
            }
        }
        Ok(())
    }

    fn wants(&self, issue: &Issue, today: NaiveDate, old: bool) -> bool {
        // Without recent bank data, the invoice may be paid already.
        let payment = |on: bool| on && !old;
        issue.state == Action::Open
            && match issue.kind {
                Kind::Overdue => payment(self.overdue && !issue.maybe_paid),
                Kind::NotDue | Kind::PartlyPaid => {
                    payment(!issue.maybe_paid)
                        && self.before_due.zip(issue.due).is_some_and(|(days, due)| {
                            due >= today && due - Duration::days(days.into()) <= today
                        })
                }
                Kind::MonthlyExport => self.monthly_export,
                Kind::Collection => self.collection,
                Kind::MissingInvoice => self.missing_invoices,
                Kind::PaymentReminder => self.payment_reminders,
                Kind::Backup => self.backup,
                // It also tells why there are no reminders about payments.
                Kind::BankData => self.other || self.payments(),
                Kind::NoDueDate
                | Kind::TypeQuestion
                | Kind::SameInvoice
                | Kind::HigherPrice
                | Kind::MissingTag
                | Kind::MissingPdf
                | Kind::MissingTotal
                | Kind::ExportFailed
                | Kind::ErpSync
                | Kind::VendorSync
                | Kind::ErpKey
                | Kind::PluginMissing => self.other,
                Kind::Overpaid | Kind::PaymentUnknown => false,
            }
    }
}

/// How a message calls the issues.
fn label(kind: Kind) -> &'static str {
    match kind {
        Kind::Overdue => "Overdue invoices",
        Kind::PartlyPaid => "Partly paid invoices that are due soon",
        Kind::NotDue => "Unpaid invoices that are due soon",
        Kind::NoDueDate => "Unpaid invoices without a due date",
        Kind::Overpaid => "Overpaid invoices",
        Kind::PaymentReminder => "Payment reminders from vendors",
        Kind::PaymentUnknown => "Invoices with an unknown payment",
        Kind::TypeQuestion => "Documents that may be credit notes",
        Kind::SameInvoice => "Invoices that may have arrived twice",
        Kind::HigherPrice => "Invoices that are much higher than usual",
        Kind::MissingTag => "Invoices without a needed tag",
        Kind::MissingPdf => "Invoices without a PDF",
        Kind::MissingTotal => "Invoices without a total",
        Kind::MissingInvoice => "Regular invoices that did not arrive",
        Kind::ExportFailed => "Failed exports",
        Kind::MonthlyExport => "Monthly exports that need a review",
        Kind::ErpSync => "ERP records that need a decision",
        Kind::VendorSync => "Vendors that need a decision about the ERP",
        Kind::ErpKey => "ERP keys that expire soon or have expired",
        Kind::BankData => "Bank accounts without recent data",
        Kind::PluginMissing => "Plugins that are not installed",
        Kind::Collection => "Integrations that could not collect invoices",
        Kind::Backup => "Backups that failed or are overdue",
    }
}

/// The name of the organization can be the name of a customer, so it needs the details as well.
fn subject(what: &str, org: &Organization, settings: &Settings) -> String {
    let what = translate(&settings.language, what);
    match settings.details {
        true => format!("BillCraft: {what} ({})", org.name),
        false => format!("BillCraft: {what}"),
    }
}

struct Message {
    id: String,
    subject: String,
    text: String,
    body: Value,
}

impl Message {
    fn digest(&self) -> String {
        let content = json!([self.subject, self.text, self.body]).to_string();
        crate::store::hex(&Sha256::digest(content.as_bytes()))
    }
}

fn message(
    id: &str,
    org: &Organization,
    issues: &[&Issue],
    hold: bool,
    settings: &Settings,
) -> Message {
    // Programs read the JSON of a webhook, so only the text has another language.
    let text = |message: &str| translate(&settings.language, message);
    let mut counts: BTreeMap<Kind, usize> = BTreeMap::new();
    for issue in issues {
        *counts.entry(issue.kind).or_default() += 1;
    }
    let mut lines: Vec<_> = counts
        .iter()
        .map(|(kind, count)| format!("{}: {count}", text(label(*kind))))
        .collect();
    if hold {
        lines.push(String::new());
        lines.push(text(
            "Reminders about payments wait, because the bank data is not recent or not complete.",
        ));
    }
    let mut body = json!({
        "type": "open_issues", "id": id,
        "counts": counts.iter().map(|(kind, count)| json!({"kind": kind, "count": count}))
            .collect::<Vec<_>>(),
        "payments_on_hold": hold,
    });
    if settings.details {
        body["organization"] = json!(org.name);
        let listed = &issues[..issues.len().min(LISTED)];
        lines.push(String::new());
        for issue in listed {
            let mut parts = vec![issue.vendor.clone(), issue.invoice_number.clone()];
            parts.retain(|part| !part.is_empty());
            parts.push(text(&issue.detail));
            if let Some(payment) = &issue.payment {
                parts.push(text(payment));
            }
            if let Some(amount) = &issue.amount {
                parts.push(format!("{} {}", amount.amount, amount.currency));
            }
            if let Some(due) = issue.due {
                parts.push(text(&format!("due {due}")));
            }
            lines.push(format!("- {}", parts.join(", ")));
        }
        if listed.len() < issues.len() {
            lines.push(text(&format!("and {} more", issues.len() - listed.len())));
        }
        body["issues"] = listed
            .iter()
            .map(|issue| {
                json!({"kind": issue.kind, "document": issue.document, "vendor": issue.vendor,
                    "invoice_number": issue.invoice_number, "detail": issue.detail,
                    "payment": issue.payment,
                    "amount": issue.amount, "due": issue.due})
            })
            .collect();
    }
    lines.push(String::new());
    lines.push(text("Open BillCraft to see everything under Open Issues."));
    let what = match issues.len() {
        1 => "1 open issue".to_owned(),
        count => format!("{count} open issues"),
    };
    Message {
        id: id.into(),
        subject: subject(&what, org, settings),
        text: lines.join("\n"),
        body,
    }
}

async fn send(settings: &Settings, smtp: &SmtpSettings, message: &Message) -> Result<()> {
    match settings.channel {
        Channel::Email => {
            host::send_text(smtp, &settings.recipient, &message.subject, &message.text).await
        }
        Channel::Webhook => {
            let url = http_url(&settings.url)
                .map_err(Failure::with_code(FailureCode::InvalidConfiguration))?;
            host::post_json(url, &message.id, &message.body).await
        }
        Channel::Service => service::send(&settings.service, &message.subject, &message.text).await,
    }
}

#[derive(Debug, Serialize)]
struct Sent {
    id: String,
    day: String,
    status: String,
    attempts: u32,
    error: Option<String>,
    updated_at: String,
}

fn settings(state: &crate::model::State, org: &str) -> Settings {
    let saved = state.notifications.get(org).cloned();
    saved.unwrap_or_else(|| Settings {
        hour: 8,
        ..Settings::default()
    })
}

/// What the settings page shows.
pub(crate) fn view(store: &Store, org: &str) -> Result<Value> {
    store.read(|state| {
        let mut settings = settings(state, org);
        for (field, value) in [
            ("url", &mut settings.url),
            ("service", &mut settings.service),
        ] {
            let place = crate::secrets::notification_place(org, field);
            if !value.is_empty() || state.secrets.is_unreadable(&place) {
                *value = crate::web::MASK.into();
            }
        }
        let db = store.db.lock().unwrap_or_else(|error| error.into_inner());
        let mut query = db.prepare(
            "SELECT id, day, status, attempts, error, updated_at FROM notifications
             WHERE org=?1 AND (rowid IN (SELECT rowid FROM notifications WHERE org=?1
                     ORDER BY rowid DESC LIMIT ?2)
                 -- Only a person can send these again, as long as their issues are open.
                 OR status='uncertain' AND id IN (SELECT notification FROM notified_issues))
             ORDER BY rowid DESC",
        )?;
        let rows = query.query_map(params![org, HISTORY as i64], |row| {
            Ok(Sent {
                id: row.get(0)?,
                day: row.get(1)?,
                status: row.get(2)?,
                attempts: row.get(3)?,
                error: row.get(4)?,
                updated_at: row.get(5)?,
            })
        })?;
        let history = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(json!({"settings": settings, "history": history,
            "services": service::names()}))
    })
}

/// The settings of the shared mail server that a person changed.
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MailServer {
    host: Option<String>,
    port: Option<u16>,
    username: Option<String>,
    password: Option<String>,
    from: Option<String>,
    security: Option<String>,
}

impl MailServer {
    /// Returns whether there is a new password. A saved one that cannot be read now is `unreadable`.
    pub(crate) fn apply(self, smtp: &mut SmtpSettings, unreadable: bool) -> Result<bool> {
        // Other organizations use this server, even if this one gets no notifications.
        let host = self.host.as_deref().unwrap_or_default();
        if !host.is_empty() && host != smtp.host {
            host::check_mail_host(host)?;
        }
        let server = |smtp: &SmtpSettings| (smtp.host.clone(), smtp.port, smtp.security.clone());
        let before = server(smtp);
        smtp.port = self.port.unwrap_or(smtp.port);
        let password = self.password.filter(|value| value != crate::web::MASK);
        let replaced = password.is_some();
        for (value, new) in [
            (&mut smtp.host, self.host),
            (&mut smtp.username, self.username),
            (&mut smtp.password, password),
            (&mut smtp.from, self.from),
            (&mut smtp.security, self.security),
        ] {
            if let Some(new) = new {
                *value = new;
            }
        }
        // Another server must not get the saved password.
        let saved = unreadable || !smtp.password.is_empty();
        let kept = !replaced && saved && !smtp.host.is_empty();
        ensure!(
            !kept || server(smtp) == before,
            "The mail server changed, so enter its password again or clear it"
        );
        Ok(replaced)
    }
}

/// Fills in the saved addresses that a person did not replace. Returns the fields that they did.
fn complete(new: &mut Settings, old: Settings) -> Vec<&'static str> {
    let mut replaced = vec![];
    for (field, value, saved) in [
        ("url", &mut new.url, old.url),
        ("service", &mut new.service, old.service),
    ] {
        if value == crate::web::MASK {
            *value = saved;
        } else {
            *value = value.trim().into();
            replaced.push(field);
        }
    }
    new.recipient = new.recipient.trim().into();
    replaced
}

pub(crate) fn save(store: &Store, org: &str, mut new: Settings) -> Result<()> {
    let change = |state: &mut crate::model::State| {
        for field in complete(&mut new, settings(state, org)) {
            let place = crate::secrets::notification_place(org, field);
            state.secrets.forget(&place);
        }
        new.paused = false;
        new.check()?;
        if new.channel == Channel::Email && new.active() {
            host::mail_sender(&state.settings.smtp)?;
        }
        state.notifications.insert(org.into(), new);
        Ok(())
    };
    store.try_update_with(change, |db, _| {
        db.execute("DELETE FROM notification_checks WHERE org=?1", [org])?;
        Ok(())
    })
}

/// Sends a message without any issue, to try the entered settings, or the saved ones. It saves
/// nothing.
pub(crate) async fn test(
    store: &Store,
    org: &Organization,
    entered: Option<Settings>,
) -> Result<()> {
    let (saved, smtp) = store.read(|state| (settings(state, &org.id), state.settings.smtp.clone()));
    let settings = match entered {
        None => saved,
        Some(mut new) => {
            complete(&mut new, saved);
            new
        }
    };
    let id = new_id();
    let mut body = json!({"type": "test", "id": id, "counts": [], "payments_on_hold": false});
    if settings.details {
        body["organization"] = json!(org.name);
    }
    let message = Message {
        subject: subject("test notification", org, &settings),
        text: translate(
            &settings.language,
            "Notifications from BillCraft arrive here.",
        ),
        body,
        id,
    };
    send(&settings, &smtp, &message).await
}

/// Allows one more attempt for a message that may not have arrived.
pub(crate) fn again(store: &Store, org: &str, id: &str) -> Result<bool> {
    let db = store.db.lock().unwrap_or_else(|error| error.into_inner());
    let changed = db.execute(
        "UPDATE notifications SET status='waiting', next_attempt=0
         WHERE org=?1 AND id=?2 AND status IN ('uncertain', 'waiting')",
        [org, id],
    )?;
    Ok(changed > 0)
}

type Ready = (Settings, SmtpSettings, Message);

/// Decides what to tell now and saves it.
fn prepare(
    store: &Store,
    org: &str,
    only: Option<&str>,
    now: DateTime<Utc>,
) -> Result<Option<Ready>> {
    let known = store.read(|state| {
        let entry = state.organizations.iter().find(|entry| entry.id == org);
        let smtp = state.settings.smtp.clone();
        entry.map(|entry| (entry.clone(), settings(state, org), smtp))
    });
    let Some((entry, settings, smtp)) = known.filter(|(_, settings, _)| settings.active()) else {
        return Ok(None);
    };
    let local = entry.local(now);
    let today = local.date();
    let (waiting, due) = {
        let db = store.db.lock().unwrap_or_else(|error| error.into_inner());
        let waiting = waiting(&db, org, only)?;
        let due = match &waiting {
            Some((_, next)) => *next <= now.timestamp(),
            None if only.is_some() => return Ok(None),
            None => local.hour() >= settings.hour.into() && !told(&db, org, today)?,
        };
        let again = due && waiting.is_some();
        // Reading every invoice takes time, so most calls end here. Once an hour it also shows
        // which issues were solved, even if nothing can be sent.
        let first = db.execute(
            "INSERT INTO notification_checks(org, hour) VALUES(?1, ?2)
             ON CONFLICT(org) DO UPDATE SET hour=?2 WHERE hour<>?2",
            params![org, local.and_utc().timestamp() / 3600],
        )? > 0;
        if !first && !again {
            return Ok(None);
        }
        (waiting.map(|(id, _)| id), due)
    };
    let overview = attention::outside(store, org, now)?;
    let mut db = store.db.lock().unwrap_or_else(|error| error.into_inner());
    let tx = db.transaction()?;
    forget_solved(&tx, org, &overview)?;
    let ready = if due {
        choose(&tx, &entry, &settings, &overview, waiting, now)?
    } else {
        None
    };
    tx.commit()?;
    Ok(ready.map(|message| (settings, smtp, message)))
}

/// The oldest message that waits for another attempt, or a selected one.
fn waiting(
    db: &Connection,
    org: &str,
    only: Option<&str>,
) -> rusqlite::Result<Option<(String, i64)>> {
    db.query_row(
        "SELECT id, next_attempt FROM notifications WHERE org=?1 AND status='waiting'
             AND (?2 IS NULL OR id=?2)
         ORDER BY rowid LIMIT 1",
        params![org, only],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .optional()
}

fn told(db: &Connection, org: &str, day: NaiveDate) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM notifications WHERE org=?1 AND day=?2 AND status<>'obsolete')",
        params![org, day.to_string()],
        |row| row.get(0),
    )
}

/// An issue that is solved and comes back is told again.
fn forget_solved(db: &Connection, org: &str, overview: &Overview) -> Result<()> {
    let ids: HashSet<_> = overview.issues.iter().map(|issue| &issue.id).collect();
    for issue in seen(db, org)?.keys() {
        let open = ids.contains(issue);
        // Old bank data hides these without solving them.
        if !open && !(overview.bank_data_old && attention::about_payment(issue)) {
            db.execute(
                "DELETE FROM notified_issues WHERE org=?1 AND issue=?2",
                [org, issue],
            )?;
        }
    }
    Ok(())
}

/// The facts of each issue that was told, and the notification that did it.
fn seen(db: &Connection, org: &str) -> rusqlite::Result<BTreeMap<String, (String, String)>> {
    let mut query =
        db.prepare("SELECT issue, facts, notification FROM notified_issues WHERE org=?1")?;
    let rows = query.query_map([org], |row| Ok((row.get(0)?, (row.get(1)?, row.get(2)?))))?;
    rows.collect()
}

fn choose(
    db: &Connection,
    org: &Organization,
    settings: &Settings,
    overview: &Overview,
    waiting: Option<String>,
    now: DateTime<Utc>,
) -> Result<Option<Message>> {
    let today = org.local(now).date();
    let old = overview.bank_data_old;
    let seen = seen(db, &org.id)?;
    let mut id = waiting.clone().unwrap_or_else(new_id);
    let new = |issue: &&Issue| match seen.get(&issue.id) {
        // The receiver may know this message already, so it only gets shorter. Changes and new
        // issues are for the next one.
        Some((facts, message)) if waiting.is_some() => *message == id && *facts == issue.facts,
        Some((facts, _)) => *facts != issue.facts,
        None => waiting.is_none(),
    };
    let issues: Vec<_> = overview
        .issues
        .iter()
        .filter(|issue| settings.wants(issue, today, old))
        .filter(new)
        .collect();
    // An issue that this message no longer mentions was not told.
    db.execute(
        "DELETE FROM notified_issues WHERE org=?1 AND notification=?2",
        [&org.id, &id],
    )?;
    if issues.is_empty() {
        if waiting.is_some() {
            db.execute(
                "UPDATE notifications SET status='obsolete', updated_at=?2 WHERE id=?1",
                [&id, &now.to_rfc3339()],
            )?;
        }
        return Ok(None);
    }
    let hold = old && settings.payments();
    let mut message = message(&id, org, &issues, hold, settings);
    let mut attempts = 1;
    if waiting.is_some() {
        let (digest, before): (String, u32) = db.query_row(
            "SELECT digest, attempts FROM notifications WHERE id=?1",
            [&id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        attempts = before + 1;
        // The recipient may refuse another content under a known ID, or take it for a repetition.
        if digest != message.digest() {
            db.execute(
                "UPDATE notifications SET status='obsolete', updated_at=?2 WHERE id=?1",
                [&id, &now.to_rfc3339()],
            )?;
            id = new_id();
            message = self::message(&id, org, &issues, hold, settings);
        }
    }
    for issue in &issues {
        db.execute(
            "INSERT OR REPLACE INTO notified_issues(org, issue, facts, notification)
             VALUES(?1, ?2, ?3, ?4)",
            [&org.id, &issue.id, &issue.facts, &id],
        )?;
    }
    db.execute(
        "INSERT INTO notifications(id, org, day, status, attempts, updated_at, digest)
         VALUES(?1, ?2, ?3, 'sending', ?5, ?4, ?6)
         ON CONFLICT(id) DO UPDATE SET status='sending', day=?3, attempts=?5, updated_at=?4",
        params![
            id,
            org.id,
            today.to_string(),
            now.to_rfc3339(),
            attempts,
            message.digest()
        ],
    )?;
    Ok(Some(message))
}

fn finish(store: &Store, id: &str, result: Result<()>, now: DateTime<Utc>) -> Result<()> {
    let (status, error) = match result {
        Ok(()) => ("sent", None),
        Err(error) => {
            let failure = Failure::from_error(error);
            match failure.code {
                Some(FailureCode::PartialDelivery) => ("uncertain", Some(failure.message)),
                _ => ("waiting", Some(failure.message)),
            }
        }
    };
    let db = store.db.lock().unwrap_or_else(|error| error.into_inner());
    let attempts: u32 = db
        .query_row(
            "SELECT attempts FROM notifications WHERE id=?1",
            [id],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or_default();
    // From 5 minutes to about a day.
    let pause = Duration::minutes(5) * (1 << attempts.saturating_sub(1).min(8));
    db.execute(
        "UPDATE notifications SET status=?2, error=?3, next_attempt=?4, updated_at=?5 WHERE id=?1",
        params![
            id,
            status,
            error,
            (now + pause).timestamp(),
            now.to_rfc3339()
        ],
    )?;
    Ok(())
}

/// BillCraft stopped while it sent these, so nobody knows whether they arrived.
pub(crate) fn recover(db: &Connection) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE notifications SET status='uncertain',
             error='BillCraft stopped while it sent this notification'
         WHERE status='sending'",
        [],
    )?;
    Ok(())
}

/// Sends what is due.
pub(crate) async fn tick(store: &Arc<Store>, now: DateTime<Utc>) {
    let orgs = store.read(|state| state.notifications.keys().cloned().collect::<Vec<_>>());
    for org in orgs {
        deliver(store.clone(), org, None, now).await;
    }
}

/// Sends what is due for an organization, or only one message that waits. Only one call runs at a
/// time.
pub(crate) async fn deliver(
    store: Arc<Store>,
    org: String,
    only: Option<String>,
    now: DateTime<Utc>,
) {
    static RUNNING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _running = RUNNING.lock().await;
    let shared = store.clone();
    // Reading every invoice must not block other tasks.
    let ready = tokio::task::spawn_blocking(move || prepare(&shared, &org, only.as_deref(), now))
        .await
        .context("The notification stopped")
        .and_then(|ready| ready);
    let result = match ready {
        Ok(None) => Ok(()),
        Ok(Some((settings, smtp, message))) => {
            let result = send(&settings, &smtp, &message).await;
            finish(&store, &message.id, result, now)
        }
        Err(error) => Err(error),
    };
    if let Err(error) = result {
        eprintln!("Could not prepare a notification: {error:#}");
    }
}

pub(crate) async fn worker(store: Arc<Store>) {
    {
        let db = store.db.lock().unwrap_or_else(|error| error.into_inner());
        if let Err(error) = recover(&db) {
            eprintln!("Could not read notifications: {error}");
        }
    }
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        tick(&store, Utc::now()).await;
    }
}

pub(crate) fn remove_org(db: &Connection, org: &str) -> rusqlite::Result<()> {
    db.execute("DELETE FROM notifications WHERE org=?1", [org])?;
    db.execute("DELETE FROM notified_issues WHERE org=?1", [org])?;
    db.execute("DELETE FROM notification_checks WHERE org=?1", [org])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_text_of_a_message_has_the_chosen_language() {
        let org = json!({"id": "a", "name": "Example", "created_at": "2026-12-01T00:00:00Z"});
        let org: Organization = serde_json::from_value(org).unwrap();
        let settings = |language: &str| -> Settings {
            let value = json!({"channel": "email", "details": true, "language": language});
            serde_json::from_value(value).unwrap()
        };
        let german = message("id", &org, &[], true, &settings("de"));
        assert_eq!(german.subject, "BillCraft: 0 offene Probleme (Example)");
        assert!(german
            .text
            .contains("Erinnerungen an Zahlungen warten, weil"));
        let english = message("id", &org, &[], true, &settings(""));
        assert_eq!(english.subject, "BillCraft: 0 open issues (Example)");
        assert_eq!(english.body, german.body);
        for kind in [Kind::Overdue, Kind::MissingTotal, Kind::Backup] {
            assert_ne!(translate("de", label(kind)), label(kind));
        }
        assert_eq!(translate("de", "due 2026-12-24"), "fällig am 24.12.2026");
        assert!(settings("de").check().is_ok() && settings("xx").check().is_err());
    }
}
