//! Payment reminders that arrive by email: as a PDF, or as the text of the email. A reminder is no
//! invoice, so it is never accepted or exported. It is linked to the invoices that it names, and a
//! person hears about it under "Open Issues". The links are worked out from current facts each time,
//! because the invoice can also arrive after its reminder. Only what people decide is stored.
use crate::mail_check::Verdict;
use crate::model::{Acceptance, DocStatus, Document, State};
use crate::same_invoice::{key, numbers};
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

mod mail;
mod read;

pub use mail::{asks_again, recognize, reminds};
pub use read::{headed, read, starts};

/// How many reminders without a PDF an organization keeps.
const KEPT: usize = 500;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    First,
    Second,
    Third,
    Fourth,
    Last,
}

impl Level {
    /// For people, as a sentence.
    fn text(self) -> &'static str {
        match self {
            Self::First => "It is the first reminder",
            Self::Second => "It is the second reminder",
            Self::Third => "It is the third reminder",
            Self::Fourth => "It is the fourth reminder",
            Self::Last => "It is the last reminder",
        }
    }
}

/// What a reminder says. A value that is not clear stays empty.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct Reminder {
    /// It only may be a reminder, so a person has to say it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub unsure: bool,
    /// The numbers that it calls invoices.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub numbers: Vec<String>,
    /// Everything else in it that can be the number of an invoice. It only counts if the sender has
    /// an invoice with this number.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mentioned: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<Level>,
    /// What the vendor charges for the reminder.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fee: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deadline: Option<NaiveDate>,
    /// The documents that a person chose.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub invoices: Vec<String>,
    /// A person said that it is no reminder.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub rejected: bool,
}

impl Reminder {
    /// Keeps what a person decided when the text is read again.
    pub fn with_decisions(mut self, earlier: Option<Self>) -> Self {
        if let Some(earlier) = earlier {
            (self.invoices, self.rejected) = (earlier.invoices, earlier.rejected);
        }
        self
    }
}

/// An email that is a reminder itself. Its PDFs, if it has any, can be copies of the invoices.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MailReminder {
    pub id: String,
    pub org_id: String,
    pub integration_id: String,
    pub message_id: String,
    pub from_name: String,
    pub from_address: String,
    pub subject: String,
    pub date: String,
    /// The documents from this email, also those that were here before.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub documents: Vec<String>,
    pub reminder: Reminder,
    pub created_at: DateTime<Utc>,
}

/// Adds the reminder of an email, unless it is known. The oldest ones go.
pub fn add(list: &mut Vec<MailReminder>, mail: MailReminder) -> bool {
    let same = |known: &MailReminder| {
        known.org_id == mail.org_id
            && known.message_id == mail.message_id
            && (!mail.message_id.is_empty()
                || (&known.from_address, &known.subject, &known.date)
                    == (&mail.from_address, &mail.subject, &mail.date))
    };
    if list.iter().any(same) {
        return false;
    }
    let org = mail.org_id.clone();
    list.push(mail);
    let mut extra = list.iter().filter(|mail| mail.org_id == org).count();
    list.retain(|mail| {
        let old = mail.org_id == org && extra > KEPT;
        extra -= usize::from(old);
        !old
    });
    true
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Certainty {
    Certain,
    /// A person has to say whether it is a reminder.
    Question,
}

/// Whether a PDF from an email is a reminder. Once it is accepted, it is an invoice.
pub fn of_document(doc: &Document) -> Option<(Certainty, &Reminder)> {
    let check = doc.email.as_ref()?.check.as_ref()?;
    let reminder = check.reminder.as_ref().filter(|found| !found.rejected)?;
    if doc.deleted_at.is_some() || doc.status == DocStatus::Accepted {
        return None;
    }
    match check.verdict {
        Verdict::NotInvoice if !reminder.unsure => Some((Certainty::Certain, reminder)),
        // Who ignored it has seen it.
        Verdict::NotInvoice | Verdict::Uncertain if doc.status == DocStatus::Pending => {
            Some((Certainty::Question, reminder))
        }
        _ => None,
    }
}

/// A reminder never becomes an invoice by accepting it.
pub fn refuses_accept(doc: &Document) -> bool {
    matches!(of_document(doc), Some((Certainty::Certain, _)))
}

/// Whether the reminder of an email is not told by one of its PDFs.
fn speaks(mail: &MailReminder, docs: &HashMap<&str, &Document>) -> bool {
    let told = |doc: &&Document| {
        let Some(check) = doc.email.as_ref().and_then(|email| email.check.as_ref()) else {
            return false;
        };
        // The PDF may still turn out to be the reminder.
        let waits = check.verdict == Verdict::Waiting
            && doc.status == DocStatus::Pending
            && doc.deleted_at.is_none();
        let certain = check.reminder.as_ref().is_some_and(|found| {
            !found.unsure && !found.rejected && check.verdict == Verdict::NotInvoice
        });
        // One question is enough. Terms about late payments come with every new invoice.
        let asked = mail.reminder.unsure
            && (check.reminder.is_some()
                || check.verdict == Verdict::Invoice
                    && !crate::same_invoice::open(doc)
                    && (doc.email.as_ref())
                        .is_some_and(|email| email.message_id == mail.message_id)
                    && !reminds(&mail.subject));
        waits || certain || asked
    };
    let mut files = mail.documents.iter().filter_map(|id| docs.get(id.as_str()));
    !mail.reminder.rejected && !files.any(told)
}

/// What an email says together with its PDFs. They count if the email names no invoice, such as
/// "see attachment".
fn with_files(mail: &MailReminder, docs: &HashMap<&str, &Document>) -> Reminder {
    let mut all = mail.reminder.clone();
    if all.unsure || !all.numbers.is_empty() {
        return all;
    }
    let files = mail.documents.iter().filter_map(|id| docs.get(id.as_str()));
    for (_, file) in files.filter_map(|doc| of_document(doc)) {
        all.numbers.extend(file.numbers.iter().cloned());
        all.mentioned.extend(file.mentioned.iter().cloned());
        all.level = all.level.or(file.level);
        all.deadline = all.deadline.or(file.deadline);
        if all.fee.is_none() {
            (all.fee, all.currency) = (file.fee.clone(), file.currency.clone());
        }
    }
    all
}

/// The subject without its numbers, to find the same kind of email of a sender.
fn kind_of(mail: &MailReminder) -> (String, String) {
    let words = mail.subject.split_whitespace();
    let words = words.filter(|word| !word.contains(|c: char| c.is_ascii_digit()));
    let subject = words.collect::<Vec<_>>().join(" ").to_lowercase();
    (mail.from_address.to_lowercase(), subject)
}

/// Whether Open Issues tell about an email, so that it does not need another list.
pub fn tells(state: &State, missed: &crate::missed_mail::MissedMail) -> bool {
    state.mail_reminders.iter().any(|mail| {
        mail.org_id == missed.org_id
            && !mail.reminder.rejected
            && !mail.reminder.unsure
            && mail.message_id == missed.message_id
            && (&mail.from_address, &mail.subject, &mail.date)
                == (&missed.from_address, &missed.subject, &missed.date)
    })
}

/// An invoice as the lists show it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Named {
    pub id: String,
    pub vendor: String,
    pub number: String,
    pub date: String,
    pub amount: Option<f64>,
    pub currency: Option<String>,
}

impl Named {
    fn of(doc: &Document) -> Self {
        let number = numbers(doc).next().unwrap_or_default();
        let number = if number.is_empty() {
            doc.number_or_file()
        } else {
            number
        };
        Self {
            id: doc.id.clone(),
            vendor: seller(doc).into(),
            number: number.into(),
            date: doc.date.clone(),
            amount: doc.amount,
            currency: doc.currency.clone(),
        }
    }
}

/// A reminder with its invoices.
#[derive(Clone, Debug, Serialize)]
pub struct View {
    /// The ID of the PDF or of the email.
    pub id: String,
    pub certainty: Certainty,
    /// The PDF, if the reminder is one.
    pub document: Option<String>,
    pub vendor: String,
    pub vendor_id: Option<String>,
    pub from: String,
    pub subject: String,
    pub date: String,
    pub level: Option<Level>,
    pub fee: Option<String>,
    pub currency: Option<String>,
    pub deadline: Option<NaiveDate>,
    pub invoices: Vec<Named>,
    /// A person chose these invoices.
    pub chosen: bool,
    /// Numbers of invoices that BillCraft does not have.
    pub missing: Vec<String>,
    /// Numbers that several invoices have, or an invoice of another vendor.
    pub unclear: Vec<String>,
    #[serde(skip)]
    pub numbers: Vec<String>,
}

/// Who sent a reminder.
struct Sender<'a> {
    vendor: Option<&'a str>,
    address: &'a str,
}

impl Sender<'_> {
    fn sent(&self, doc: &Document) -> bool {
        match (self.vendor, doc.vendor_id.as_deref()) {
            (Some(vendor), Some(other)) => vendor == other,
            _ => {
                let email = doc.email.as_ref();
                let address = email.map_or("", |email| email.from_address.trim());
                !self.address.is_empty() && self.address.eq_ignore_ascii_case(address)
            }
        }
    }
}

/// Whether a reminder can be about the document.
fn is_invoice(doc: &Document) -> bool {
    let check = doc.email.as_ref().and_then(|email| email.check.as_ref());
    doc.deleted_at.is_none()
        && doc.doc_type == "invoice"
        && !(doc.status != DocStatus::Accepted
            && check.is_some_and(|check| check.verdict == Verdict::NotInvoice))
        && of_document(doc).is_none()
}

/// The invoices of an organization by their numbers.
struct Invoices<'a> {
    docs: HashMap<&'a str, &'a Document>,
    numbers: HashMap<String, Vec<&'a Document>>,
}

impl<'a> Invoices<'a> {
    fn of(state: &'a State, org: &str) -> Self {
        let docs = state.documents.iter().filter(|doc| doc.org_id == org);
        let docs: HashMap<_, _> = docs.map(|doc| (doc.id.as_str(), doc)).collect();
        let mut known: HashMap<String, Vec<&Document>> = HashMap::new();
        for doc in docs.values().filter(|doc| is_invoice(doc)) {
            let mut keys: Vec<_> = numbers(doc).map(key).collect();
            keys.dedup();
            for number in keys {
                known.entry(number).or_default().push(doc);
            }
        }
        Self {
            docs,
            numbers: known,
        }
    }

    /// The one invoice of the sender with this number. `Err` says whether others have it.
    fn find(&self, number: &str, sender: &Sender) -> Result<&'a Document, bool> {
        let found = self.numbers.get(number).map_or(&[][..], Vec::as_slice);
        let own: Vec<_> = found.iter().filter(|doc| sender.sent(doc)).collect();
        // A copy of the invoice often comes with the reminder and waits in the Inbox.
        for status in [DocStatus::Accepted, DocStatus::Pending, DocStatus::Ignored] {
            let mut same = own.iter().filter(|doc| doc.status == status);
            match (same.next(), same.next()) {
                (Some(doc), None) => return Ok(doc),
                (Some(_), Some(_)) => return Err(true),
                _ => {}
            }
        }
        Err(!found.is_empty())
    }

    fn complete(&self, view: &mut View, reminder: &Reminder, sender: &Sender) {
        let chosen = reminder.invoices.iter();
        let chosen: Vec<_> = chosen
            .filter_map(|id| self.docs.get(id.as_str()))
            .filter(|doc| doc.deleted_at.is_none())
            .map(|doc| Named::of(doc))
            .collect();
        if !chosen.is_empty() {
            (view.invoices, view.chosen) = (chosen, true);
            return;
        }
        let mut found: Vec<&Document> = Vec::new();
        let mut take = |doc: &'a Document| {
            if doc.id != view.id && !found.iter().any(|known| known.id == doc.id) {
                found.push(doc);
            }
        };
        for number in &reminder.numbers {
            match self.find(&key(number), sender) {
                Ok(doc) => take(doc),
                Err(true) => view.unclear.push(number.clone()),
                Err(false) => view.missing.push(number.clone()),
            }
        }
        for number in &reminder.mentioned {
            if let Ok(doc) = self.find(&key(number), sender) {
                take(doc);
            }
        }
        view.invoices = found.into_iter().map(Named::of).collect();
    }
}

/// All reminders of an organization, the newest first.
pub fn list(state: &State, org: &str) -> Vec<View> {
    let own = state.documents.iter().filter(|doc| doc.org_id == org);
    let mut files: Vec<_> = own
        .filter_map(|doc| Some((doc, of_document(doc)?)))
        .collect();
    let mut mails = state
        .mail_reminders
        .iter()
        .filter(|mail| mail.org_id == org);
    // The email itself says it, or a person answered for it.
    let clear = mails.clone().filter(|mail| !mail.reminder.unsure);
    let clear: HashSet<_> = clear.flat_map(|mail| &mail.documents).collect();
    files.retain(|(doc, (certainty, _))| {
        *certainty == Certainty::Certain || !clear.contains(&doc.id)
    });
    let rejected = mails.clone().filter(|mail| mail.reminder.rejected);
    let rejected: HashSet<_> = rejected.map(kind_of).collect();
    if files.is_empty() && mails.clone().next().is_none() {
        return Vec::new();
    }
    let invoices = Invoices::of(state, org);
    let view = |id: &str, certainty, reminder: &Reminder| View {
        id: id.into(),
        certainty,
        document: None,
        vendor: String::new(),
        vendor_id: None,
        from: String::new(),
        subject: String::new(),
        date: String::new(),
        level: reminder.level,
        fee: reminder.fee.clone(),
        currency: reminder.currency.clone(),
        deadline: reminder.deadline,
        invoices: Vec::new(),
        chosen: false,
        missing: Vec::new(),
        unclear: Vec::new(),
        numbers: reminder.numbers.clone(),
    };
    let mut found = Vec::new();
    for (doc, (certainty, reminder)) in files {
        let Some(email) = &doc.email else { continue };
        let mut view = View {
            document: Some(doc.id.clone()),
            vendor: doc.vendor.clone(),
            vendor_id: doc.vendor_id.clone(),
            from: sender_name(&email.from_name, &email.from_address),
            subject: email.subject.clone(),
            date: doc.date.clone(),
            ..view(&doc.id, certainty, reminder)
        };
        let sender = Sender {
            vendor: doc.vendor_id.as_deref(),
            address: &email.from_address,
        };
        invoices.complete(&mut view, reminder, &sender);
        found.push(view);
    }
    for mail in mails.by_ref().filter(|mail| speaks(mail, &invoices.docs)) {
        let vendor = crate::email::vendor_of(state, org, &mail.from_address).ok();
        let vendor = vendor.flatten();
        if vendor.is_some_and(|vendor| vendor.acceptance == Acceptance::Ignored) {
            continue;
        }
        if mail.reminder.unsure && rejected.contains(&kind_of(mail)) {
            continue;
        }
        let reminder = with_files(mail, &invoices.docs);
        let certainty = match mail.reminder.unsure {
            true => Certainty::Question,
            false => Certainty::Certain,
        };
        let mut view = View {
            vendor: vendor.map_or_else(String::new, |vendor| vendor.name.clone()),
            vendor_id: vendor.map(|vendor| vendor.id.clone()),
            from: sender_name(&mail.from_name, &mail.from_address),
            subject: mail.subject.clone(),
            date: mail.date.clone(),
            ..view(&mail.id, certainty, &reminder)
        };
        let sender = Sender {
            vendor: vendor.map(|vendor| vendor.id.as_str()),
            address: &mail.from_address,
        };
        invoices.complete(&mut view, &reminder, &sender);
        found.push(view);
    }
    found.sort_by(|a, b| b.date.cmp(&a.date).then_with(|| a.id.cmp(&b.id)));
    found
}

fn sender_name(name: &str, address: &str) -> String {
    let name = name.trim();
    if name.is_empty() { address } else { name }.into()
}

impl View {
    /// What the list of open issues says about it.
    pub fn detail(&self) -> String {
        let file = self.document.is_some();
        let date = &self.date;
        let missing = self.missing.join(", ");
        let one = self.missing.len() == 1;
        let mut text = match (self.certainty, self.invoices.as_slice()) {
            (Certainty::Question, _) if file => {
                format!("A PDF from an email of {date} may be a payment reminder")
            }
            (Certainty::Question, _) => format!("An email of {date} may be a payment reminder"),
            (_, [_]) => format!("On {date} the vendor sent a payment reminder"),
            (_, []) if !self.unclear.is_empty() || self.missing.is_empty() => format!(
                "On {date} a payment reminder arrived, but it is not clear which invoice it is about"
            ),
            (_, []) if one => format!(
                "On {date} a payment reminder arrived, but the invoice {missing} is not in BillCraft"
            ),
            (_, []) => format!(
                "On {date} a payment reminder arrived, but these invoices are not in BillCraft: {missing}"
            ),
            (_, several) => {
                let names: Vec<_> = several.iter().map(|named| named.number.as_str()).collect();
                format!(
                    "On {date} the vendor sent a payment reminder for these invoices: {}",
                    names.join(", ")
                )
            }
        };
        if !self.missing.is_empty()
            && !(self.invoices.is_empty()
                && self.unclear.is_empty()
                && self.certainty == Certainty::Certain)
        {
            text += &if one {
                format!(". The invoice {missing} is not in BillCraft")
            } else {
                format!(". These invoices are not in BillCraft: {missing}")
            };
        }
        if !self.unclear.is_empty() && !self.invoices.is_empty() {
            let unclear = self.unclear.join(", ");
            text += &format!(". The number {unclear} fits more than one invoice");
        }
        if let Some(level) = self.level {
            text += ". ";
            text += level.text();
        }
        if let Some(fee) = &self.fee {
            let currency = self.currency.as_deref().unwrap_or_default();
            text += &format!(
                ". A fee of {} was added",
                format!("{fee} {currency}").trim()
            );
        }
        text
    }
}

/// Finds the reminder in a PDF or an email.
fn find<'a>(state: &'a mut State, org: &str, id: &str) -> Option<&'a mut Reminder> {
    let mut mails = state.mail_reminders.iter_mut();
    if let Some(mail) = mails.find(|mail| mail.id == id && mail.org_id == org) {
        return Some(&mut mail.reminder);
    }
    let mut docs = state.documents.iter_mut();
    let doc = docs.find(|doc| doc.id == id && doc.org_id == org && doc.deleted_at.is_none())?;
    doc.email.as_mut()?.check.as_mut()?.reminder.as_mut()
}

/// A person chooses the invoices of a reminder. Without any, BillCraft looks for them again.
pub fn choose(state: &mut State, org: &str, id: &str, invoices: &[String]) -> bool {
    let known = |id: &String| {
        let mut docs = state.documents.iter();
        docs.any(|doc| doc.id == *id && doc.org_id == org && is_invoice(doc))
    };
    if !invoices.iter().all(known) {
        return false;
    }
    find(state, org, id)
        .map(|reminder| reminder.invoices = invoices.to_vec())
        .is_some()
}

/// A person says whether it is a reminder. `read` is what a PDF says that had none so far.
pub fn answer(state: &mut State, org: &str, id: &str, yes: bool, read: Option<Reminder>) -> bool {
    let mut docs = state.documents.iter_mut();
    let Some(doc) = docs.find(|doc| doc.id == id && doc.org_id == org) else {
        let found = find(state, org, id);
        return found
            .map(|reminder| (reminder.rejected, reminder.unsure) = (!yes, false))
            .is_some();
    };
    if doc.deleted_at.is_some() || doc.status == DocStatus::Accepted {
        return false;
    }
    crate::mail_check::stop_auto_accept(doc);
    let Some(email) = &mut doc.email else {
        return false;
    };
    let check = email.check.get_or_insert_default();
    let known = check.reminder.take().or(read.filter(|_| yes));
    let Some(mut reminder) = known else {
        return false;
    };
    (reminder.rejected, reminder.unsure) = (!yes, false);
    check.reminder = Some(reminder);
    if yes {
        check.verdict = Verdict::NotInvoice;
        check.reason = "You said that it is a payment reminder.".into();
        (check.by_person, check.text, check.remembered) = (true, None, None);
    } else if check.by_person {
        // Only the answer is taken back, so the check runs again.
        (check.verdict, check.by_person, check.text) = (Verdict::Waiting, false, None);
    }
    true
}

/// The vendor, or who sent the invoice while it has none.
fn seller(doc: &Document) -> &str {
    match &doc.email {
        Some(email) if doc.vendor.is_empty() => &email.from_name,
        _ => &doc.vendor,
    }
}

/// The invoices that a person can choose for a reminder. The likely ones are first.
pub fn choices(state: &State, org: &str, id: &str, search: &str) -> Option<Vec<Named>> {
    const SHOWN: usize = 50;
    let view = list(state, org).into_iter().find(|view| view.id == id)?;
    let sender = Sender {
        vendor: view.vendor_id.as_deref(),
        address: "",
    };
    let wanted = search.trim().to_lowercase();
    let named: Vec<_> = view.numbers.iter().map(|number| key(number)).collect();
    let matches = |doc: &&Document| {
        wanted.is_empty()
            || seller(doc).to_lowercase().contains(&wanted)
            || doc.number_or_file().to_lowercase().contains(&wanted)
            || numbers(doc).any(|number| number.to_lowercase().contains(&wanted))
    };
    let docs = state.documents.iter();
    let mut found: Vec<_> = docs
        .filter(|doc| doc.org_id == org && doc.id != view.id && is_invoice(doc))
        .filter(matches)
        .map(|doc| {
            let linked = view.invoices.iter().any(|known| known.id == doc.id);
            let number = numbers(doc).any(|number| named.contains(&key(number)));
            ((linked, number, sender.sent(doc), &doc.date), doc)
        })
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0));
    let found = found.into_iter().take(SHOWN);
    Some(found.map(|(_, doc)| Named::of(doc)).collect())
}

#[cfg(test)]
mod tests;
