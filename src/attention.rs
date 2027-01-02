//! Everything that needs a person: unpaid invoices, missing data and failures. The issues are
//! calculated from current facts each time, so nothing here can be out of date. Only what people
//! decide about them is stored.
use crate::classification::{Classification, EffectiveTag};
use crate::export::booking::schedule;
use crate::financial::bank::{self, Doubt, Payments, Status};
use crate::financial::contract::Money;
use crate::financial::sync;
use crate::invoice_details::{Field, PaymentMethod};
use crate::mail_check::Verdict;
use crate::missing_invoices::{self, Entry, Late, Rhythm};
use crate::model::*;
use crate::payment_reminder;
use crate::plugin_store::missing::{self, Missing};
use crate::price_notice;
use crate::store::{hex, Store};
use crate::tags::Catalog;
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Duration, NaiveDate, Utc};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

pub(crate) const SCHEMA: &str = "
    -- Decisions are only added, so they show who decided what and when it stopped to apply.
    CREATE TABLE IF NOT EXISTS issue_decisions (
        id INTEGER PRIMARY KEY, org TEXT NOT NULL, issue TEXT NOT NULL,
        -- The facts that the person saw.
        facts TEXT NOT NULL,
        action TEXT NOT NULL, reason TEXT NOT NULL, at TEXT NOT NULL,
        -- The issue was solved, so the decision does not apply if it comes back.
        ended TEXT
    );
    CREATE INDEX IF NOT EXISTS issue_decision ON issue_decisions(org, issue);
";

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Kind {
    Overdue,
    PartlyPaid,
    NotDue,
    NoDueDate,
    Overpaid,
    /// The vendor sent a payment reminder.
    PaymentReminder,
    /// Neither paid nor unpaid can be said.
    PaymentUnknown,
    /// The document may be a credit note.
    TypeQuestion,
    /// Another document seems to be the same invoice.
    SameInvoice,
    /// It costs much more than usual, and nobody looked at it in the Inbox.
    HigherPrice,
    MissingTag,
    MissingPdf,
    /// Nobody knows how much the invoice is, so it cannot go to the ERP.
    MissingTotal,
    /// A regular invoice of a vendor did not arrive.
    MissingInvoice,
    ExportFailed,
    MonthlyExport,
    ErpSync,
    /// A linked vendor differs in the ERP, or its link is broken.
    VendorSync,
    /// The credential of an ERP connection expires soon, or has expired.
    ErpKey,
    BankData,
    Collection,
    /// Settings need a plugin that is not installed.
    PluginMissing,
    /// The scheduled backup of the whole installation failed or did not come.
    Backup,
}

/// Whether an issue depends on the payments of an invoice.
pub(crate) fn about_payment(id: &str) -> bool {
    [
        Kind::Overdue,
        Kind::PartlyPaid,
        Kind::NotDue,
        Kind::NoDueDate,
        Kind::Overpaid,
        Kind::PaymentUnknown,
    ]
    .iter()
    .any(|kind| id.split(':').next() == json!(kind).as_str())
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct Issue {
    /// Stays the same as long as the issue exists.
    pub id: String,
    pub kind: Kind,
    /// Changes when a fact changes that a person decided about, but not with the time of a check.
    pub facts: String,
    pub detail: String,
    pub document: Option<String>,
    pub vendor: String,
    pub invoice_number: String,
    pub invoice_date: String,
    pub destination: Option<String>,
    pub integration: Option<String>,
    /// The type and ID of a missing plugin, or of the one whose key expires.
    pub plugin: Option<(missing::Kind, String)>,
    pub tags: Vec<EffectiveTag>,
    /// Booking months of the invoice or the export (YYYY-MM).
    pub months: Vec<String>,
    pub amount: Option<Money>,
    pub due: Option<NaiveDate>,
    /// Only for an invoice that did not arrive.
    pub vendor_id: Option<String>,
    /// Why nobody can say whether the invoice is paid.
    pub doubt: Option<Doubt>,
    /// The rest may be paid already, so nobody should be asked to pay it.
    #[serde(skip)]
    pub maybe_paid: bool,
    /// About a test invoice that stays in BillCraft.
    #[serde(skip)]
    pub test: bool,
    /// The record in the ERP.
    pub url: Option<String>,
    pub reminder: Option<payment_reminder::View>,
    /// What the ERP says about the payment of the invoices in a reminder.
    pub payment: Option<String>,
    pub decisions: Vec<Decision>,
    /// The decision that applies now.
    pub state: Action,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Action {
    /// Nobody decided yet, or a person took the decision back.
    Open,
    /// A person knows about it.
    Acknowledged,
    /// It does not matter.
    Ignored,
}

impl Action {
    fn name(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Acknowledged => "acknowledged",
            Self::Ignored => "ignored",
        }
    }

    fn of(name: &str) -> Self {
        match name {
            "acknowledged" => Self::Acknowledged,
            "ignored" => Self::Ignored,
            _ => Self::Open,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct Decision {
    pub action: Action,
    pub reason: String,
    pub at: String,
    /// The facts are still the same.
    pub applies: bool,
    #[serde(skip)]
    facts: String,
}

#[derive(Serialize)]
struct Total {
    kind: Kind,
    currency: String,
    count: usize,
    amount: Money,
}

/// How many accepted invoices are in which state according to the bank.
#[derive(Default, Serialize)]
struct Counts {
    settled: usize,
    open: usize,
    unknown: usize,
    /// Without a record in the ERP, so nothing is known about a payment.
    not_in_erp: usize,
}

impl Overview {
    /// Leaves out everything that comes from bank data.
    pub fn without_payments(mut self) -> Self {
        self.issues
            .retain(|issue| issue.kind != Kind::BankData && !about_payment(&issue.id));
        for issue in &mut self.issues {
            issue.payment = None;
        }
        self.totals.clear();
        self.payments = None;
        self.bank_data_old = false;
        self
    }
}

#[derive(Serialize)]
pub(crate) struct Overview {
    pub issues: Vec<Issue>,
    totals: Vec<Total>,
    /// Missing without bank data from an ERP.
    payments: Option<Counts>,
    overdue_after_days: u16,
    /// Payments are not known well enough at the moment to remind anybody.
    pub bank_data_old: bool,
}

struct Builder<'a> {
    state: &'a State,
    org: &'a Organization,
    issues: Vec<Issue>,
}

/// Whether an open invoice is late.
pub(crate) struct Lateness {
    pub late: bool,
    /// The bookings are known for long enough to say that it is still open.
    pub proven: bool,
}

/// `covered` is the last day up to which all bookings since the invoice date are known.
pub(crate) fn lateness(
    org: &Organization,
    due: Option<NaiveDate>,
    covered: Option<NaiveDate>,
    today: NaiveDate,
) -> Lateness {
    let grace = Duration::days(org.overdue_after_days.into());
    let late = due.map(|due| due + grace).filter(|last| *last < today);
    // It may have been paid on a day whose bookings are not known yet, or later. Banks and imports
    // need some days.
    let recent = today - Duration::days(7);
    let needed = late.map_or(recent, |last| recent.max(last + Duration::days(1)));
    Lateness {
        late: late.is_some(),
        proven: covered >= Some(needed),
    }
}

impl Builder<'_> {
    fn add(&mut self, kind: Kind, subject: &str, facts: Value, detail: String) -> &mut Issue {
        let kind_name = json!(kind);
        self.issues.push(Issue {
            id: format!("{}:{subject}", kind_name.as_str().unwrap_or_default()),
            kind,
            facts: hex(&Sha256::digest(facts.to_string().as_bytes()))[..16].to_owned(),
            detail,
            document: None,
            vendor: String::new(),
            invoice_number: String::new(),
            invoice_date: String::new(),
            destination: None,
            integration: None,
            plugin: None,
            tags: Vec::new(),
            months: Vec::new(),
            amount: None,
            due: None,
            vendor_id: None,
            doubt: None,
            maybe_paid: false,
            test: false,
            url: None,
            reminder: None,
            payment: None,
            decisions: Vec::new(),
            state: Action::Open,
        });
        self.issues.last_mut().expect("it was just added")
    }

    fn invoice(
        &mut self,
        kind: Kind,
        doc: &Document,
        part: &str,
        facts: Value,
        detail: String,
    ) -> &mut Issue {
        let tags = Classification::of(Catalog::of(self.state), doc).tags;
        let issue = self.add(kind, &format!("{}{part}", doc.id), facts, detail);
        issue.document = Some(doc.id.clone());
        issue.test = crate::test_invoices::held(doc);
        issue.vendor = doc.vendor.clone();
        issue.invoice_number = doc.number_or_file().into();
        issue.invoice_date = doc.date.clone();
        issue.tags = tags;
        issue
    }

    fn plugins(&mut self, plugins: &[Missing]) {
        for plugin in plugins.iter().filter(|plugin| plugin.needed) {
            let uses = |part: fn(&missing::Use) -> &str| {
                plugin.used_by.iter().map(part).collect::<Vec<_>>()
            };
            let mut detail = format!("The {} {} is not installed", plugin.kind.name(), plugin.id);
            let names = uses(|entry| &entry.name);
            if !names.is_empty() {
                detail = format!("{detail}. Used by {}", names.join(", "));
            }
            let subject = format!(
                "{}/{}",
                json!(plugin.kind).as_str().unwrap_or_default(),
                plugin.id
            );
            let issue = self.add(
                Kind::PluginMissing,
                &subject,
                json!(uses(|entry| &entry.id)),
                detail,
            );
            issue.plugin = Some((plugin.kind, plugin.id.clone()));
        }
    }

    fn payments(
        &mut self,
        docs: &[&Document],
        payments: &Payments,
        today: NaiveDate,
        erp: bool,
    ) -> Counts {
        let known: HashMap<_, _> = payments
            .invoices
            .iter()
            .map(|invoice| (invoice.document.as_str(), invoice))
            .collect();
        let mut counts = Counts::default();
        for doc in docs {
            // Nobody pays a credit note. Its own page shows whether the supplier refunded it.
            if doc.doc_type == "refund" {
                continue;
            }
            let Some(found) = known.get(doc.id.as_str()) else {
                counts.not_in_erp += 1;
                continue;
            };
            let due = doc.invoice_details.fields.get(&Field::DueDate);
            let due = due.and_then(|due| due.as_ref()?.parse::<NaiveDate>().ok());
            let mut doubt = found.doubt;
            // The amount that is still open is known.
            let mut certain = true;
            let (kind, detail) = match found.status {
                Status::Paid | Status::Credited => {
                    counts.settled += 1;
                    continue;
                }
                Status::Overpaid => {
                    counts.settled += 1;
                    (
                        Kind::Overpaid,
                        "More was paid than the invoice asks for".into(),
                    )
                }
                Status::Unknown => {
                    counts.unknown += 1;
                    // The issue about the bank data covers these for all invoices.
                    if matches!(found.doubt, Some(Doubt::Stale | Doubt::NotImported) | None) {
                        continue;
                    }
                    (
                        Kind::PaymentUnknown,
                        "It is not clear whether this invoice is paid".into(),
                    )
                }
                Status::Open | Status::PartlyRefunded | Status::Refunded | Status::Assigned => {
                    counts.unknown += 1;
                    (
                        Kind::PaymentUnknown,
                        "The ERP has this invoice as a credit note".into(),
                    )
                }
                Status::Unpaid | Status::Partial => {
                    counts.open += 1;
                    let Lateness { late, proven } = lateness(self.org, due, found.covered, today);
                    let partial = found.status == Status::Partial;
                    let note = match doc.invoice_details.payment_method() {
                        _ if partial => "Partly paid",
                        Some(PaymentMethod::DirectDebit) => "Not collected by the vendor yet",
                        Some(PaymentMethod::Paid) => {
                            "Marked as already paid, but the ERP has no payment"
                        }
                        Some(PaymentMethod::Transfer) | None => "Unpaid",
                    };
                    certain = !found.pending && proven && !(partial && found.covered.is_none());
                    match due {
                        // The rest may be on its way, so nobody should pay it again.
                        _ if found.pending => (
                            Kind::PartlyPaid,
                            "Partly paid. The ERP has another payment that no booking confirms yet"
                                .into(),
                        ),
                        // A gap in the bookings can hide the payment of the rest.
                        _ if partial && (found.covered.is_none() || !proven) => (
                            Kind::PartlyPaid,
                            "Partly paid. Bookings can be missing, so the rest may be paid as well"
                                .into(),
                        ),
                        _ if !proven => {
                            counts.open -= 1;
                            counts.unknown += 1;
                            doubt = Some(Doubt::Coverage);
                            (Kind::PaymentUnknown, "It may be paid by now".into())
                        }
                        _ if late => (Kind::Overdue, note.into()),
                        _ if partial => (Kind::PartlyPaid, note.into()),
                        Some(_) => (Kind::NotDue, note.into()),
                        None => (Kind::NoDueDate, format!("{note}, without a due date")),
                    }
                }
            };
            // The ERP may not say how much of a partly paid invoice is still open.
            let facts = json!([
                found.status,
                doubt,
                found.remaining,
                found.pending,
                kind,
                due
            ]);
            let issue = self.invoice(kind, doc, "", facts, detail);
            if kind != Kind::PaymentUnknown && certain {
                issue.amount = found.remaining.clone();
            }
            issue.due = due;
            issue.doubt = doubt;
            let partial = found.status == Status::Partial;
            // Without an open amount, a credit or a discount may have settled the rest.
            issue.maybe_paid =
                found.pending || found.covered.is_none() || (partial && found.remaining.is_none());
            issue.months = found.months.clone();
            issue.url = found.url.clone();
        }
        for (id, label, reason) in &payments.accounts {
            self.add(
                Kind::BankData,
                id,
                json!(reason),
                format!("{label}: {reason}"),
            );
        }
        // Another issue tells about a missing plugin.
        if !payments.enabled && erp {
            let reason = "The ERP connection is off, so no payments are read".to_owned();
            self.add(Kind::BankData, "", json!(reason), reason);
        }
        counts
    }

    fn invoices(&mut self, store: &Store, docs: &[&Document]) {
        for doc in docs {
            if crate::type_check::open(doc) == Some(crate::type_check::Open::Question) {
                let detail =
                    "It may be a credit note. It is not exported or sent to the ERP until \
                              you answer";
                let facts = json!(doc.type_check);
                self.invoice(Kind::TypeQuestion, doc, "", facts, detail.into());
            }
            if let Some(others) = crate::same_invoice::others(doc) {
                let detail = "Another document seems to be the same invoice. It is not exported \
                              or sent to the ERP until you answer";
                self.invoice(Kind::SameInvoice, doc, "", json!(others), detail.into());
            }
            let missing = Classification::of(Catalog::of(self.state), doc).missing_groups;
            let missing: Vec<_> = missing
                .into_iter()
                .filter(|group| group.requirement != Requirement::Optional)
                .collect();
            if !missing.is_empty() {
                let names: Vec<_> = missing.iter().map(|group| group.name.as_str()).collect();
                let ids: Vec<_> = missing.iter().map(|group| &group.id).collect();
                let detail = format!("Missing tag: {}", names.join(", "));
                self.invoice(Kind::MissingTag, doc, "", json!(ids), detail);
            }
            if crate::missing_totals::missing(doc) {
                let detail = "It has no total, so it cannot be sent to the ERP".into();
                self.invoice(Kind::MissingTotal, doc, "", Value::Null, detail);
            }
            let readable = crate::store::validate_pdf_name(&doc.pdf_file).is_ok()
                && std::fs::metadata(store.pdf_path(&doc.pdf_file))
                    .is_ok_and(|file| file.is_file() && file.len() > 0);
            if !readable {
                let detail = "The PDF file is missing".into();
                self.invoice(Kind::MissingPdf, doc, "", Value::Null, detail);
            }
            for (id, export) in &doc.exports {
                let dest = self.state.destinations.iter();
                let dest = dest.clone().find(|dest| dest.id == *id && dest.enabled);
                let Some(dest) = dest.filter(|_| export.status == "failed") else {
                    continue;
                };
                let detail = format!("The export to {} failed", dest.name);
                // The text of an error can contain changing values, such as a request ID.
                let facts = json!([export.code, export.existing]);
                let part = format!(":{id}");
                let issue = self.invoice(Kind::ExportFailed, doc, &part, facts, detail);
                issue.destination = Some(id.clone());
            }
        }
    }

    /// `paid` has the settled invoices, with the date of the last booking.
    fn payment_reminders(&mut self, paid: &HashMap<String, Option<NaiveDate>>) {
        let state = self.state;
        for view in payment_reminder::list(state, &self.org.id) {
            // Another link or answer is no news about the reminder itself.
            let facts = json!([view.numbers, view.level, view.fee, view.deadline]);
            let doc = match view.invoices.as_slice() {
                [one] => state.documents.iter().find(|doc| doc.id == one.id),
                _ => None,
            };
            let mut payment = Vec::new();
            for invoice in &view.invoices {
                let Some(date) = paid.get(&invoice.id) else {
                    continue;
                };
                payment.push(match (view.invoices.len(), date) {
                    (1, Some(date)) => format!("It was paid on {date} according to the ERP"),
                    (1, None) => "It is settled according to the ERP".into(),
                    (_, Some(date)) => {
                        format!("{} was paid on {date} according to the ERP", invoice.number)
                    }
                    (_, None) => format!("{} is settled according to the ERP", invoice.number),
                });
            }
            if !payment.is_empty() {
                payment.push("The reminder can have crossed with the payment".into());
            }
            let detail = view.detail();
            let tags = doc.map(|doc| Classification::of(Catalog::of(state), doc).tags);
            let issue = self.add(Kind::PaymentReminder, &view.id, facts, detail);
            issue.vendor = match doc {
                Some(doc) if !doc.vendor.is_empty() => doc.vendor.clone(),
                _ if !view.vendor.is_empty() => view.vendor.clone(),
                _ => view.from.clone(),
            };
            issue.vendor_id.clone_from(&view.vendor_id);
            if let (Some(doc), [one]) = (doc, view.invoices.as_slice()) {
                issue.document = Some(doc.id.clone());
                issue.invoice_number.clone_from(&one.number);
                issue.invoice_date.clone_from(&doc.date);
                issue.test = crate::test_invoices::held(doc);
            }
            issue.tags = tags.unwrap_or_default();
            issue.due = view.deadline;
            issue.payment = (!payment.is_empty()).then(|| payment.join(". "));
            issue.reminder = Some(view);
        }
    }

    fn higher_prices(&mut self, today: NaiveDate) {
        let unseen = |doc: &Document| price_notice::unseen(doc, today);
        let state = self.state;
        let notices = price_notice::notices(state, self.org, unseen);
        for doc in &state.documents {
            let Some(found) = notices.get(&doc.id) else {
                continue;
            };
            let detail = format!(
                "The total of {:.2} {} is {} % higher than the last {} invoices, usually {:.2} {}",
                found.total,
                found.currency,
                found.percent,
                found.count,
                found.usual,
                found.currency
            );
            // What is usual can change with older invoices that arrive later.
            let facts = json!([format!("{:.2}", found.total), found.currency]);
            self.invoice(Kind::HigherPrice, doc, "", facts, detail);
        }
    }

    fn missing_invoices(&mut self, today: NaiveDate) {
        let state = self.state;
        // On request, BillCraft also waits for the invoices of an ignored vendor.
        let ignored: HashSet<_> = state
            .vendors
            .iter()
            .filter(|vendor| vendor.acceptance == Acceptance::Ignored)
            .map(|vendor| vendor.id.as_str())
            .collect();
        let mut arrived: HashMap<&str, Vec<&Document>> = HashMap::new();
        for doc in &state.documents {
            let check = doc.email.as_ref().and_then(|email| email.check.as_ref());
            let other = doc.status == DocStatus::Pending
                && check.is_some_and(|check| check.verdict == Verdict::NotInvoice);
            if let Some(vendor) = doc.vendor_id.as_deref().filter(|vendor| {
                doc.org_id == self.org.id
                    && doc.deleted_at.is_none()
                    && doc.doc_type == "invoice"
                    && (doc.status != DocStatus::Ignored || ignored.contains(vendor))
                    && !other
            }) {
                arrived.entry(vendor).or_default().push(doc);
            }
        }
        let vendors = state.vendors.iter().filter(|vendor| {
            let unwanted = vendor.acceptance == Acceptance::Ignored;
            vendor.org_id == self.org.id && !(unwanted && vendor.rhythm == Rhythm::Automatic)
        });
        for vendor in vendors {
            let Some(mut docs) = arrived.remove(vendor.id.as_str()) else {
                continue;
            };
            docs.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
            let entries = docs.iter().filter_map(|doc| self.entry(doc)).collect();
            for late in missing_invoices::missing(entries, vendor.rhythm, today) {
                if let Some(last) = docs.iter().find(|doc| doc.id == late.last) {
                    self.missing_invoice(vendor, last, &late);
                }
            }
        }
    }

    fn entry(&self, doc: &Document) -> Option<Entry> {
        let tags = Catalog::of(self.state).effective(&doc.org_id, &doc.tags);
        let mut tags: Vec<_> = tags.into_iter().map(|tag| tag.id.clone()).collect();
        tags.sort();
        Some(Entry {
            id: doc.id.clone(),
            date: doc.date.parse().ok()?,
            number: doc.invoice_id.clone(),
            amount: doc.amount,
            currency: doc.currency.clone().unwrap_or_default(),
            tags,
            source: doc.integration_id.as_ref().unwrap_or(&doc.provider).clone(),
        })
    }

    fn missing_invoice(&mut self, vendor: &Vendor, last: &Document, late: &Late) {
        let number = match last.number_or_file() {
            "" => String::new(),
            number => format!(", {number},"),
        };
        let mut detail = format!(
            "The {} invoice expected around {} did not arrive. The last one{number} is from {}",
            late.rhythm.name(),
            late.expected,
            last.date
        );
        let mut sources = self.state.integrations.iter();
        if let Some(reason) = sources
            .find(|entry| Some(&entry.id) == last.integration_id.as_ref())
            .and_then(|entry| self.not_collected(entry, late.expected))
        {
            detail = format!("{detail}. {reason}");
        }
        let tags = Classification::of(Catalog::of(self.state), last).tags;
        // The reason can change, but the invoice is missing either way.
        let issue = self.add(Kind::MissingInvoice, &last.id, json!(late.expected), detail);
        issue.vendor = vendor.name.clone();
        issue.vendor_id = Some(vendor.id.clone());
        issue.test = crate::test_invoices::held(last);
        issue.tags = tags;
    }

    /// Why an integration may not have the invoice from this day.
    fn not_collected(&self, entry: &Integration, expected: NaiveDate) -> Option<String> {
        let name = &entry.name;
        match entry.last_run.status.as_str() {
            "failed" => return Some(format!("Collecting from {name} failed")),
            "needs_sign_in" => return Some(format!("The sign-in for {name} expired")),
            "needs_choice" => return Some(format!("{name} needs a choice before it can collect")),
            _ => {}
        }
        let last = self.org.date(entry.last_run.at?);
        (last < expected).then(|| format!("{name} has not collected invoices since {last}"))
    }

    fn collection(&mut self, plugins: &[Missing]) {
        let known = self.state.integrations.iter();
        for entry in known.filter(|entry| entry.org_id == self.org.id) {
            let status = entry.last_run.status.as_str();
            let what = match status {
                "failed" => "Collecting invoices failed",
                "needs_sign_in" => "The sign-in expired",
                "needs_choice" => "A choice is needed before invoices can be collected",
                _ => continue,
            };
            let message = entry.last_run.message.trim();
            // Another issue tells about it.
            if plugins.iter().any(|plugin| {
                plugin.kind == missing::Kind::Collector && plugin.id == entry.plugin_id
            }) && matches!(message, "Plugin not found" | "The plugin is not installed")
            {
                continue;
            }
            let mut detail = format!("{}: {what}", entry.name);
            if !message.is_empty() {
                detail = format!("{detail}. {message}");
            }
            // Another reason is another issue, but a new time or request number is not.
            let facts = json!([status, stable(message)]);
            let issue = self.add(Kind::Collection, &entry.id, facts, detail);
            issue.integration = Some(entry.id.clone());
        }
    }
}

/// The words of a failure without times, request numbers and the like. The status code of an HTTP
/// error stays, because it tells an expired password from an outage.
fn stable(message: &str) -> Vec<&str> {
    let plain = |word: &str| {
        word.trim_matches(|c: char| c.is_ascii_punctuation())
            .to_lowercase()
    };
    let (mut first, mut second) = (String::new(), String::new());
    let mut found = Vec::new();
    for word in message.split_whitespace() {
        let next = plain(word);
        let (marker, code) = next.split_once(['/', ':', '=']).unwrap_or(("", &next));
        let code = code.len() == 3
            && matches!(code.as_bytes()[0], b'4' | b'5')
            && code.bytes().all(|byte| byte.is_ascii_digit());
        let named = matches!(marker, "http" | "status" | "code")
            || matches!(second.as_str(), "http" | "status" | "code")
            || second.starts_with("http/")
            || (first == "status" && second == "of");
        if (code && named) || !next.contains(|c: char| c.is_ascii_digit()) {
            found.push(word);
        }
        (first, second) = (second, next);
    }
    found
}

fn evaluate(
    state: &State,
    db: &Connection,
    store: &Store,
    org: &str,
    now: DateTime<Utc>,
) -> Result<Overview> {
    let org = state.organizations.iter().find(|entry| entry.id == org);
    let org = org.context("Unknown organization")?;
    let docs: Vec<_> = state
        .documents
        .iter()
        .filter(|doc| {
            doc.org_id == org.id && doc.deleted_at.is_none() && doc.status == DocStatus::Accepted
        })
        .collect();
    let mut build = Builder {
        state,
        org,
        issues: Vec::new(),
    };
    let plugins = missing::missing(state, db, &org.id).map_err(|_| read_failed("the plugins"))?;
    let erp = !plugins
        .iter()
        .any(|plugin| plugin.kind == missing::Kind::Erp);
    let payments = bank::payments(state, db, &org.id).map_err(|_| read_failed("the bank data"))?;
    // Nobody knows about these at the moment, so decisions about their payment stay.
    let mut uncertain = HashSet::new();
    let mut old = false;
    let mut paid = HashMap::new();
    let counts = payments.map(|payments| {
        old = !payments.enabled || !payments.accounts.is_empty();
        let settled = payments.invoices.iter().filter(|invoice| {
            matches!(
                invoice.status,
                Status::Paid | Status::Credited | Status::Overpaid
            )
        });
        paid.extend(settled.map(|invoice| (invoice.document.clone(), invoice.last)));
        let unknown = payments.invoices.iter();
        let unknown = unknown.filter(|invoice| invoice.status == Status::Unknown);
        uncertain.extend(unknown.map(|invoice| invoice.document.clone()));
        let counts = build.payments(&docs, &payments, org.date(now), erp);
        let doubtful = build.issues.iter();
        let doubtful = doubtful.filter(|issue| issue.kind == Kind::PaymentUnknown);
        uncertain.extend(doubtful.filter_map(|issue| issue.document.clone()));
        counts
    });
    build.invoices(store, &docs);
    for (id, facts) in
        sync::attention(state, db, &org.id).map_err(|_| read_failed("the ERP records"))?
    {
        let detail = "The ERP record needs a decision".to_owned();
        match state.documents.iter().find(|doc| doc.id == id) {
            Some(doc) => build.invoice(Kind::ErpSync, doc, "", json!(facts), detail),
            None => build.add(Kind::ErpSync, &id, json!(facts), detail),
        };
    }
    let vendors = crate::financial::vendors::attention(state, db, &org.id);
    for (id, name, detail, facts, url) in vendors.map_err(|_| read_failed("the ERP vendors"))? {
        let issue = build.add(Kind::VendorSync, &id, json!(facts), detail.into());
        issue.vendor = name;
        issue.url = url;
    }
    let keys = crate::financial::expiry::ending(state, db, &org.id, now);
    for key in keys.map_err(|_| read_failed("the ERP connections"))? {
        let (day, name) = (org.date(key.expires_at), &key.name);
        let detail = match key.expires_at <= now {
            true => format!("The key for {name} expired on {day}. Save a new one to connect again"),
            false => format!(
                "The key for {name} expires on {day}. Create a new one in the ERP and save it before then"
            ),
        };
        // It opens again once the key has expired, even if somebody knew that it would.
        let facts = json!([key.expires_at, key.expires_at <= now]);
        let issue = build.add(Kind::ErpKey, &key.connection, facts, detail);
        issue.plugin = Some((missing::Kind::Erp, key.package));
    }
    let months = schedule::open(state, db, store, &org.id);
    for month in months.map_err(|_| read_failed("the monthly exports"))? {
        let subject = format!("{}:{}", month.destination, month.month);
        let reasons = month.reasons.iter().map(|text| text.trim_end_matches('.'));
        let reasons = reasons.collect::<Vec<_>>().join(". ");
        let detail = format!("{}, {}: {reasons}", month.name, month.month);
        let facts = json!([month.reasons, month.changed, month.facts]);
        let issue = build.add(Kind::MonthlyExport, &subject, facts, detail);
        issue.destination = Some(month.destination);
        issue.months = vec![month.month];
    }
    build.payment_reminders(&paid);
    build.higher_prices(org.date(now));
    build.missing_invoices(org.date(now));
    build.collection(&plugins);
    build.plugins(&plugins);
    let backup = crate::scheduled_backup::problem(state, db, &store.backups, now);
    if let Some((detail, reason)) = backup.map_err(|_| read_failed("the backups"))? {
        build.add(
            Kind::Backup,
            "",
            json!([detail, stable(&reason)]),
            detail.into(),
        );
    }
    let mut issues = build.issues;
    decide_all(db, &org.id, &mut issues, &uncertain, now)?;
    let mut sums: BTreeMap<_, Vec<&Money>> = BTreeMap::new();
    for issue in issues.iter().filter(|issue| issue.state != Action::Ignored) {
        if let Some(amount) = &issue.amount {
            let key = (issue.kind, amount.currency.clone());
            sums.entry(key).or_default().push(amount);
        }
    }
    let totals = sums.into_iter().filter_map(|((kind, currency), amounts)| {
        Some(Total {
            kind,
            currency,
            count: amounts.len(),
            amount: bank::sum(amounts)?,
        })
    });
    Ok(Overview {
        totals: totals.collect(),
        issues,
        payments: counts,
        overdue_after_days: org.overdue_after_days,
        bank_data_old: old,
    })
}

fn read_failed(what: &str) -> anyhow::Error {
    anyhow::anyhow!("Could not read {what}")
}

/// Adds what people decided, and ends the decisions about issues that are solved.
fn decide_all(
    db: &Connection,
    org: &str,
    issues: &mut [Issue],
    uncertain: &HashSet<String>,
    now: DateTime<Utc>,
) -> Result<()> {
    let mut known: HashMap<String, Vec<Decision>> = HashMap::new();
    let mut query = db.prepare(
        "SELECT issue, facts, action, reason, at, ended IS NULL FROM issue_decisions
         WHERE org=?1 ORDER BY id",
    )?;
    let rows = query.query_map([org], |row| {
        let action: String = row.get(2)?;
        Ok((
            row.get::<_, String>(0)?,
            Decision {
                facts: row.get(1)?,
                action: Action::of(&action),
                reason: row.get(3)?,
                at: row.get(4)?,
                applies: row.get(5)?,
            },
        ))
    })?;
    for row in rows {
        let (issue, decision) = row?;
        known.entry(issue).or_default().push(decision);
    }
    for issue in issues.iter_mut() {
        let mut decisions = known.remove(&issue.id).unwrap_or_default();
        // It stays over, even if the old facts come back.
        if decisions
            .iter()
            .any(|decision| decision.applies && decision.facts != issue.facts)
        {
            db.execute(
                "UPDATE issue_decisions SET ended=?4
                 WHERE org=?1 AND issue=?2 AND facts<>?3 AND ended IS NULL",
                params![org, issue.id, issue.facts, now.to_rfc3339()],
            )?;
        }
        let last = decisions.len().saturating_sub(1);
        for (index, decision) in decisions.iter_mut().enumerate() {
            decision.applies &= index == last && decision.facts == issue.facts;
            if decision.applies {
                issue.state = decision.action;
            }
        }
        issue.decisions = decisions;
    }
    // Payment issues of an invoice disappear while the bank data is old, without being solved.
    let payment = |id: &str| {
        let document = id.split_once(':').map(|(_, document)| document);
        about_payment(id) && document.is_some_and(|document| uncertain.contains(document))
    };
    for (id, decisions) in known {
        if decisions.iter().any(|decision| decision.applies) && !payment(&id) {
            db.execute(
                "UPDATE issue_decisions SET ended=?3 WHERE org=?1 AND issue=?2 AND ended IS NULL",
                params![org, id, now.to_rfc3339()],
            )?;
        }
    }
    Ok(())
}

pub(crate) fn overview(store: &Store, org: &str, now: DateTime<Utc>) -> Result<Overview> {
    store.read(|state| {
        let db = store.db.lock().unwrap_or_else(|error| error.into_inner());
        evaluate(state, &db, store, org, now)
    })
}

/// What other services may hear about, such as the ERP or a notification service.
pub(crate) fn outside(store: &Store, org: &str, now: DateTime<Utc>) -> Result<Overview> {
    let mut overview = overview(store, org, now)?;
    overview.issues.retain(|issue| !issue.test);
    Ok(overview)
}

/// Ends the decisions about solved issues, even if nobody opens the overview. Otherwise a decision
/// would also apply to the same issue when it comes back much later.
pub(crate) fn refresh(store: &Store, now: DateTime<Utc>) -> Result<()> {
    let orgs: Vec<String> = {
        let db = store.db.lock().unwrap_or_else(|error| error.into_inner());
        let mut query =
            db.prepare("SELECT DISTINCT org FROM issue_decisions WHERE ended IS NULL")?;
        let rows = query.query_map([], |row| row.get(0))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for org in orgs {
        overview(store, &org, now)?;
    }
    Ok(())
}

pub(crate) async fn worker(store: Arc<Store>) {
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
        let store = store.clone();
        // Reading every invoice must not block other tasks.
        let done = tokio::task::spawn_blocking(move || refresh(&store, Utc::now())).await;
        if let Err(error) = done.context("The check stopped").and_then(|done| done) {
            eprintln!("Could not check the open issues: {error:#}");
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    issue: String,
    /// What the person saw.
    facts: String,
    action: Action,
    #[serde(default)]
    reason: String,
}

impl Input {
    pub fn about_payment(&self) -> bool {
        about_payment(&self.issue) || self.issue.split(':').next() == Some("bank_data")
    }
}

pub(crate) enum Refused {
    Invalid(&'static str),
    /// The issue changed or is solved.
    Changed,
    Failed(anyhow::Error),
}

/// Stores a decision about exactly the facts that the person saw.
pub(crate) fn decide(
    store: &Store,
    org: &str,
    input: &Input,
    now: DateTime<Utc>,
) -> std::result::Result<Overview, Refused> {
    let reason = input.reason.trim();
    if input.action == Action::Ignored && reason.is_empty() {
        return Err(Refused::Invalid("Say why this can be ignored"));
    }
    if reason.len() > 500 || reason.chars().any(char::is_control) {
        return Err(Refused::Invalid("Enter one line of at most 500 characters"));
    }
    store.read(|state| {
        let db = store.db.lock().unwrap_or_else(|error| error.into_inner());
        let before = evaluate(state, &db, store, org, now).map_err(Refused::Failed)?;
        let same = |issue: &Issue| issue.id == input.issue && issue.facts == input.facts;
        if !before.issues.iter().any(same) {
            return Err(Refused::Changed);
        }
        db.execute(
            "INSERT INTO issue_decisions(org, issue, facts, action, reason, at)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                org,
                input.issue,
                input.facts,
                input.action.name(),
                reason,
                now.to_rfc3339()
            ],
        )
        .map_err(|error| Refused::Failed(error.into()))?;
        evaluate(state, &db, store, org, now).map_err(Refused::Failed)
    })
}

/// A decision in a backup.
#[derive(Deserialize, Serialize)]
pub(crate) struct Saved {
    org: String,
    issue: String,
    facts: String,
    action: String,
    reason: String,
    at: String,
    ended: Option<String>,
}

/// All decisions of the organizations in a full backup, also about what was deleted since.
/// Otherwise only those about what the backup contains.
pub(crate) fn saved(db: &Connection, state: &State, full: bool) -> rusqlite::Result<Vec<Saved>> {
    let known = |saved: &Saved| {
        let (kind, subject) = saved.issue.split_once(':').unwrap_or_default();
        let id = subject.split(':').next().unwrap_or_default();
        // A backup without invoices has no exported months and no ERP connection.
        let invoices = !state.documents.is_empty();
        state.organizations.iter().any(|org| org.id == saved.org)
            && (full
                || match kind {
                    "collection" => state
                        .integrations
                        .iter()
                        .any(|entry| entry.id == id && !entry.last_run.status.is_empty()),
                    "monthly_export" => {
                        invoices && state.destinations.iter().any(|dest| dest.id == id)
                    }
                    "bank_data" => invoices,
                    "payment_reminder" if state.mail_reminders.iter().any(|mail| mail.id == id) => {
                        true
                    }
                    _ => state.documents.iter().any(|doc| doc.id == id),
                })
    };
    let mut query = db.prepare(
        "SELECT org, issue, facts, action, reason, at, ended FROM issue_decisions ORDER BY id",
    )?;
    let rows = query.query_map([], |row| {
        Ok(Saved {
            org: row.get(0)?,
            issue: row.get(1)?,
            facts: row.get(2)?,
            action: row.get(3)?,
            reason: row.get(4)?,
            at: row.get(5)?,
            ended: row.get(6)?,
        })
    })?;
    rows.filter(|entry| entry.as_ref().map_or(true, known))
        .collect()
}

pub(crate) fn restore(db: &Connection, state: &State, saved: &[Saved]) -> Result<()> {
    for entry in saved {
        ensure!(
            state.organizations.iter().any(|org| org.id == entry.org),
            "The backup contains a decision of an unknown organization"
        );
        db.execute(
            "INSERT INTO issue_decisions(org, issue, facts, action, reason, at, ended)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                entry.org,
                entry.issue,
                entry.facts,
                Action::of(&entry.action).name(),
                entry.reason,
                entry.at,
                entry.ended
            ],
        )?;
    }
    Ok(())
}

pub(crate) fn remove_org(db: &Connection, org: &str) -> rusqlite::Result<()> {
    db.execute("DELETE FROM issue_decisions WHERE org=?1", [org])?;
    Ok(())
}

#[cfg(test)]
mod missing_invoice_tests;

#[cfg(test)]
mod tests {
    use super::stable;

    #[test]
    fn only_the_status_of_an_http_error_counts() {
        for (one, other) in [
            ("HTTP 503 (request 501)", "HTTP 503 (request 502)"),
            ("Timed out after 500 ms", "Timed out after 501 ms"),
            ("HTTP/1.1 401 at 10:15", "HTTP/1.1 401 at 11:20"),
        ] {
            assert_eq!(stable(one), stable(other));
        }
        for text in [
            "Failed (HTTP ?)",
            "HTTP/1.1 ? Error",
            "status: ?",
            "status=?",
            "a status of ?",
            "status code ?.",
        ] {
            let with = |code: &str| text.replace('?', code);
            assert_ne!(stable(&with("401")), stable(&with("503")), "{text}");
        }
    }
}
