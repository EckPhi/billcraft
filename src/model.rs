//! Data the app keeps: documents, vendors, integrations, plugins, export destinations, settings.
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// Document types, as in Invoice Radar's plugin schema (`invoice`, `refund`, `receipt`, `other`,
/// `outgoing_invoice`, `outgoing_credit_note`).
pub const DOC_TYPES: &[&str] = &[
    "invoice",
    "receipt",
    "refund",
    "outgoing_invoice",
    "outgoing_credit_note",
    "other",
];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum DocStatus {
    /// Shown in "All invoices".
    #[default]
    Accepted,
    /// Waiting in the Inbox for review (email documents from vendors in manual review).
    Pending,
    /// Ignored in the Inbox.
    Ignored,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct EmailMeta {
    pub from_name: String,
    pub from_address: String,
    pub to: String,
    pub subject: String,
    pub message_id: String,
    #[serde(default)]
    pub forwarded_by: Option<String>,
    /// A mail server reported that the sender address is probably forged.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub forged: bool,
    /// Whether the attachment is an invoice; `None` for emails from before this check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<crate::mail_check::MailCheck>,
}

/// Why an export failed. Exporters return these names in `code`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FailureCode {
    InvalidConfiguration,
    AuthenticationFailed,
    RateLimited,
    ServiceUnavailable,
    TemporaryFailure,
    /// The recipient has, or may have, a record of the document. Sending again can duplicate it.
    PartialDelivery,
    /// Also any code this version does not know.
    #[serde(other)]
    PermanentFailure,
}

/// Status of an export whose result is not saved yet.
pub const IN_PROGRESS: &str = "in-progress";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ExportRecord {
    /// pending | in-progress | completed | failed
    pub status: String,
    pub timestamp: DateTime<Utc>,
    #[serde(default)]
    pub error: Option<String>,
    /// Why the latest attempt failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<FailureCode>,
    /// The recipient's reference for a completed delivery.
    #[serde(default)]
    pub reference: Option<String>,
    /// What a completed delivery left out, for example tags that the recipient did not accept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Set once an attempt was a partial delivery, until a later one succeeds. Lists the records
    /// it left at the recipient, and is empty if their references are unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub existing: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<crate::classification::MissingGroup>,
}

impl ExportRecord {
    /// Sending again can create a second record at the recipient. An attempt without a result
    /// counts too: BillCraft may have stopped, or failed to save the result, after it was sent.
    pub fn is_partial(&self) -> bool {
        self.existing.is_some() || self.status == IN_PROGRESS
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Document {
    #[serde(
        default,
        skip_serializing_if = "crate::invoice_details::Details::is_empty"
    )]
    pub(crate) invoice_details: crate::invoice_details::Details<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payment_review: Option<crate::payment::Review>,
    pub id: String,
    #[serde(default)]
    pub org_id: String,
    #[serde(rename = "type")]
    pub doc_type: String,
    /// YYYY-MM-DD
    pub date: String,
    #[serde(default)]
    pub vendor: String,
    #[serde(default)]
    pub vendor_id: Option<String>,
    /// The invoice number as the vendor wrote it.
    #[serde(default)]
    pub invoice_id: String,
    #[serde(default)]
    pub amount: Option<f64>,
    #[serde(default)]
    pub currency: Option<String>,
    #[serde(default)]
    pub note: String,
    /// Where it came from: a plugin id, "email", "local", "scan" or "test".
    pub provider: String,
    #[serde(default)]
    pub integration_id: Option<String>,
    #[serde(default)]
    pub status: DocStatus,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub deleted_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub exported_at: Option<DateTime<Utc>>,
    /// The PDF file name inside the data folder's `documents/`.
    pub pdf_file: String,
    #[serde(default)]
    pub pdf_sha256: String,
    #[serde(default)]
    pub email: Option<EmailMeta>,
    #[serde(default)]
    pub metadata: BTreeMap<String, Value>,
    #[serde(default)]
    pub exports: BTreeMap<String, ExportRecord>,
    /// Which run collected it (for the "by session" view).
    #[serde(default)]
    pub run_id: Option<String>,
    /// Tag assignments; see `crate::tags::effective` for the tags that apply.
    #[serde(default, skip_serializing_if = "TagAssignments::is_empty")]
    pub tags: TagAssignments,
    /// Whether it is an invoice or a credit note; see `crate::type_check`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_check: Option<crate::type_check::TypeCheck>,
    /// Other documents that seem to be the same invoice; see `crate::same_invoice`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub same_invoice: Option<crate::same_invoice::SameInvoice>,
    /// A person accepted it in the Inbox and saw the notice about its price there, if it had one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub accepted_by_person: bool,
    /// Auto Accept took it from the Inbox, and no person decided about it since.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_accepted: bool,
}

/// Metadata key for the name of a mailed or uploaded file. It is not an invoice number.
pub const FILE_NAME: &str = "file_name";

impl Document {
    /// The name of the mailed or uploaded file, or an empty string.
    pub fn file_name(&self) -> &str {
        self.metadata
            .get(FILE_NAME)
            .and_then(Value::as_str)
            .unwrap_or_default()
    }

    /// What people know the document by: its number, else its file name, else its id.
    pub fn label(&self) -> &str {
        Some(self.number_or_file())
            .filter(|name| !name.is_empty())
            .unwrap_or(&self.id)
    }

    /// The invoice number for lists, or the file name while there is none. Never send it to the ERP.
    pub fn number_or_file(&self) -> &str {
        if self.invoice_id.is_empty() {
            self.file_name()
        } else {
            &self.invoice_id
        }
    }
}

/// The metadata of a file that came without an invoice number.
pub fn file_metadata(name: &str) -> BTreeMap<String, Value> {
    let name = Some(name.trim()).filter(|name| !name.is_empty());
    name.map(|name| (FILE_NAME.into(), name.into()))
        .into_iter()
        .collect()
}

/// The tag layers of one invoice. Rules fill `automatic`; people change the other fields.
/// Overrides are kept by tag id, so a tag that moves to another group takes them along.
#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default)]
pub struct TagAssignments {
    /// Tags from tagging rules.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub automatic: Vec<String>,
    /// Tags chosen by a person; a grouped one replaces the automatic choice in its group.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub manual: Vec<String>,
    /// Groups a person deliberately left empty.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cleared_groups: Vec<String>,
    /// Ungrouped automatic tags a person removed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub excluded: Vec<String>,
    /// The rule that chose each automatic tag (tag id to rule id).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub automatic_sources: BTreeMap<String, String>,
    /// A new invoice whose tagging rules wait for its PDF text: automatic export holds it
    /// back until the text is read and the rules have run again.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub awaiting_text: bool,
    /// Last PDF text seen by an undecided rule. Revisit it when extraction changes, even
    /// after a missing-tool or partial result has released the automatic export hold.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_text: Option<String>,
    /// A person divided the invoice among tags of a group.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shares: Option<Shares>,
    /// A tagging rule did. A person's choice in the group, or other shares, take precedence.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub automatic_shares: Option<Shares>,
}

impl TagAssignments {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ShareBasis {
    #[default]
    Percent,
    /// Parts of the total, without a sign.
    Amount,
}

/// The part of an invoice that one tag gets.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Share {
    pub tag: String,
    /// An exact decimal.
    pub share: String,
}

/// How one invoice is divided, see `crate::shares`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Shares {
    pub group: String,
    pub basis: ShareBasis,
    pub parts: Vec<Share>,
    /// The saved shares that these are a copy of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved: Option<String>,
    /// The tagging rule that chose them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<String>,
}

/// Percentages under a name, for people and tagging rules.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SavedShares {
    pub id: String,
    pub org_id: String,
    pub name: String,
    pub group: String,
    pub parts: Vec<Share>,
    pub created_at: DateTime<Utc>,
}

/// What happens when an invoice has no tag from a group.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Requirement {
    /// A tag is not needed.
    #[default]
    Optional,
    /// Exports go ahead and report the missing group.
    Warning,
    /// The invoice is not exported until it has a tag from the group.
    Error,
}

/// A set of tags of which an invoice has at most one (for example cost centers).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TagGroup {
    pub id: String,
    pub org_id: String,
    pub name: String,
    #[serde(default)]
    pub requirement: Requirement,
    pub created_at: DateTime<Utc>,
}

/// A label for invoices, in a group or ungrouped.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Tag {
    pub id: String,
    pub org_id: String,
    pub name: String,
    #[serde(default)]
    pub group_id: Option<String>,
    /// Invoices with this tag are never sent to the ERP. Exports ignore this.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub exclude_from_erp: bool,
    pub created_at: DateTime<Utc>,
}

/// One test of a tagging rule. Text tests ignore case and differences in spacing; text that
/// is not there (no email subject, unread PDF) never contains anything.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "field", rename_all = "snake_case")]
pub enum Condition {
    /// The invoice belongs to this vendor.
    Vendor { vendor_id: String },
    /// The subject of the email the invoice came with contains the text.
    SubjectContains { text: String },
    /// The text read from the invoice PDF contains the text.
    PdfContains { text: String },
}

/// Gives invoices tags when all its conditions hold. An organization's rules are ordered:
/// an earlier rule wins a group over a later one.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct TaggingRule {
    pub id: String,
    pub org_id: String,
    pub name: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    pub conditions: Vec<Condition>,
    /// Tags to assign, at most one per group.
    pub tags: Vec<String>,
    /// The ID of saved shares to divide the invoice by.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shares: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Acceptance {
    #[default]
    ManualReview,
    AutoAccepted,
    Ignored,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Vendor {
    pub id: String,
    #[serde(default)]
    pub org_id: String,
    pub name: String,
    /// Other spellings, such as the name of a merged duplicate. New invoices with one of them belong
    /// to this vendor.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub other_names: Vec<String>,
    /// Email domains whose invoices belong to this vendor.
    #[serde(default)]
    pub domains: Vec<String>,
    /// Exact From addresses used by email intake.
    #[serde(default)]
    pub sender_addresses: Vec<String>,
    #[serde(flatten)]
    pub profile: VendorProfile,
    /// Where the name or address came from, if a company register filled them in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub register_source: Option<RegisterSource>,
    #[serde(default)]
    pub acceptance: Acceptance,
    /// What a person said about PDFs from emails.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mail_decisions: Vec<crate::mail_check::remembered::Decision>,
    /// Where its invoices print values that BillCraft does not find by itself.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layouts: Vec<crate::payment::invoice::remembered::Layout>,
    /// How often invoices should arrive. A person can change it.
    #[serde(default)]
    pub rhythm: crate::missing_invoices::Rhythm,
    /// Whether BillCraft points out invoices that cost much more than usual.
    #[serde(default)]
    pub price_notice: crate::price_notice::PriceNotice,
    /// How the vendor is usually paid, as a person said. New invoices start with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usual_payment: Option<crate::invoice_details::PaymentMethod>,
    /// A person does not want the offer to turn on Auto Accept.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_accept_declined: bool,
    pub created_at: DateTime<Utc>,
}

impl Vendor {
    pub fn new(org_id: &str, name: &str) -> Self {
        Self {
            id: new_id(),
            org_id: org_id.into(),
            name: name.into(),
            other_names: Vec::new(),
            domains: Vec::new(),
            sender_addresses: Vec::new(),
            profile: VendorProfile::default(),
            register_source: None,
            acceptance: Acceptance::ManualReview,
            mail_decisions: Vec::new(),
            layouts: Vec::new(),
            rhythm: Default::default(),
            price_notice: Default::default(),
            usual_payment: None,
            auto_accept_declined: false,
            created_at: Utc::now(),
        }
    }
}

/// The credit for vendor details from a company register. Registers can require that it stays with
/// the data and that changes to the data are visible.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RegisterSource {
    /// The provider's text, which also names what the provider changed.
    pub source: String,
    pub jurisdiction: String,
    pub namespace: String,
    pub id: String,
    pub retrieved_at: DateTime<Utc>,
    /// The values as the register gave them. A detail that was replaced completely has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub postal_address: Option<String>,
}

/// The credit that goes with a vendor's name in an export, for a name from a company register.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VendorSource {
    pub source: String,
    pub jurisdiction: String,
    pub namespace: String,
    pub id: String,
    pub retrieved_at: DateTime<Utc>,
    /// The export has another name than the register.
    pub name_changed: bool,
}

impl VendorSource {
    /// None if the name of the document does not come from a register.
    pub fn of(state: &State, doc: &Document) -> Option<Self> {
        let id = doc.vendor_id.as_ref()?;
        let mut vendors = state.vendors.iter();
        let vendor = vendors.find(|vendor| vendor.id == *id && vendor.org_id == doc.org_id)?;
        // A document can have its vendor's name in another case.
        if doc.vendor.to_lowercase() != vendor.name.to_lowercase() {
            return None;
        }
        let register = vendor.register_source.as_ref()?;
        let original = register.name.as_ref()?;
        Some(Self {
            source: register.source.clone(),
            jurisdiction: register.jurisdiction.clone(),
            namespace: register.namespace.clone(),
            id: register.id.clone(),
            retrieved_at: register.retrieved_at,
            name_changed: doc.vendor != *original,
        })
    }

    pub fn reference(&self) -> String {
        format!("{} {}", self.namespace, self.id)
    }

    pub fn date(&self) -> String {
        self.retrieved_at.format("%Y-%m-%d").to_string()
    }
}

/// A value still comes from the register while it shares a word or number with the original, or has
/// a similar word, such as a corrected spelling. In doubt the source stays, and the user can remove it.
///
/// `allowed_edits` is how many characters of a word can always differ. Names need one, because
/// `ÖB` and `OB` are half different. Addresses have too many short words for that.
fn from_register(value: &str, original: &str, allowed_edits: usize) -> bool {
    // This runs while the store is locked, so the limit bounds the work for all words together.
    let words = |text: &str| -> Vec<String> {
        let text: String = text.chars().take(1024).collect();
        text.split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .map(str::to_lowercase)
            .collect()
    };
    let has_letter = |word: &str| word.chars().any(char::is_alphabetic);
    let mut original = words(original);
    // Many addresses have the same house number, so a short number says nothing next to other words.
    if original.iter().any(|word| has_letter(word)) {
        original.retain(|word| has_letter(word) || word.len() > 3);
    }
    words(value).iter().any(|word| {
        original
            .iter()
            .any(|other| word == other || (has_letter(word) && similar(word, other, allowed_edits)))
    })
}

/// Whether at most a third of the characters, or `allowed_edits` of them, differ (Levenshtein
/// distance). Words without a common character are never similar.
fn similar(a: &str, b: &str, allowed_edits: usize) -> bool {
    let b: Vec<char> = b.chars().collect();
    let length = a.chars().count();
    let longest = length.max(b.len());
    let allowed = (longest / 3).max(allowed_edits.min(longest - 1));
    if length.abs_diff(b.len()) > allowed {
        return false;
    }
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, from) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, to) in b.iter().enumerate() {
            let substituted = diagonal + usize::from(from != *to);
            diagonal = row[j + 1];
            row[j + 1] = substituted.min(diagonal + 1).min(row[j] + 1);
        }
    }
    row[b.len()] <= allowed
}

impl Vendor {
    /// Saves other spellings, each once and without the name itself.
    pub fn set_other_names(&mut self, names: impl IntoIterator<Item = String>) {
        let mut seen = std::collections::HashSet::from([self.name.to_lowercase()]);
        let names = names.into_iter().map(|name| name.trim().to_owned());
        self.other_names = names
            .filter(|name| !name.is_empty() && seen.insert(name.to_lowercase()))
            .collect();
    }

    /// Forgets register values that were replaced completely, and the source once none is left.
    pub fn settle_register_source(&mut self) {
        let Some(source) = &mut self.register_source else {
            return;
        };
        source
            .name
            .take_if(|original| !from_register(&self.name, original, 1));
        source
            .postal_address
            .take_if(|original| !from_register(&self.profile.postal_address, original, 0));
        if source.name.is_none() && source.postal_address.is_none() {
            self.register_source = None;
        }
    }

    /// The register details that were edited after the lookup.
    pub fn changed_register_fields(&self) -> Vec<&'static str> {
        let Some(source) = &self.register_source else {
            return Vec::new();
        };
        [
            ("name", &source.name, &self.name),
            (
                "postal_address",
                &source.postal_address,
                &self.profile.postal_address,
            ),
        ]
        .into_iter()
        .filter(|(_, original, value)| original.as_ref().is_some_and(|text| text != *value))
        .map(|(field, ..)| field)
        .collect()
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct VendorProfile {
    pub contact_email: String,
    pub website: String,
    pub postal_address: String,
    pub tax_id: String,
    pub vat_id: String,
    /// The main bank account.
    pub iban: String,
    pub bic: String,
    /// More bank accounts that a person confirmed. They never contain the main one.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub other_accounts: Vec<BankAccount>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct BankAccount {
    pub iban: String,
    pub bic: String,
}

impl VendorProfile {
    /// The IBANs of all accounts, the main one first.
    pub fn ibans(&self) -> impl Iterator<Item = &str> {
        let others = self.other_accounts.iter().map(|account| &*account.iban);
        let all = std::iter::once(&*self.iban).chain(others);
        all.filter(|iban| !iban.is_empty())
    }

    /// Adds an account that the vendor does not have yet.
    pub fn add_account(&mut self, account: BankAccount) {
        self.other_accounts.push(account);
        self.settle_accounts();
    }

    /// Replaces the main account. If the new one was already known, both stay and only change places.
    pub fn set_main_account(&mut self, iban: String, bic: String) {
        let before = BankAccount {
            iban: std::mem::replace(&mut self.iban, iban),
            bic: std::mem::replace(&mut self.bic, bic),
        };
        let mut others = self.other_accounts.iter();
        if let Some(known) = others.find(|known| known.iban == self.iban).cloned() {
            if self.bic.is_empty() {
                self.bic = known.bic;
            }
            self.other_accounts.insert(0, before);
        }
        self.settle_accounts();
    }

    /// Keeps each account once. Without a main account, the first other one takes its place.
    pub fn settle_accounts(&mut self) {
        let mut known = std::collections::HashSet::new();
        self.other_accounts
            .retain(|account| !account.iban.is_empty() && known.insert(account.iban.clone()));
        if self.iban.is_empty() && !self.other_accounts.is_empty() {
            let first = self.other_accounts.remove(0);
            (self.iban, self.bic) = (first.iban, first.bic);
        }
        let main = &self.iban;
        self.other_accounts.retain(|account| account.iban != *main);
        // The main account can have text here that is no BIC. An edit of the others would refuse it.
        for account in &mut self.other_accounts {
            account.bic = crate::payment::normalize("bic", &account.bic).unwrap_or_default();
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Credentials {
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    /// TOTP secret (base32), not the 6-digit code.
    #[serde(default)]
    pub otp_secret: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct EmailSettings {
    pub imap_server: String,
    pub imap_port: u16,
    pub username: String,
    pub password: String,
    #[serde(default = "default_tls")]
    pub tls: bool,
    #[serde(default = "default_mailboxes")]
    pub mailboxes: Vec<String>,
    /// Only messages since this date (YYYY-MM-DD).
    #[serde(default)]
    pub start_date: String,
    /// Only messages addressed to these recipients (empty: all).
    #[serde(default)]
    pub recipients: Vec<String>,
}
fn default_tls() -> bool {
    true
}
fn default_mailboxes() -> Vec<String> {
    vec!["INBOX".into()]
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct LastRun {
    pub at: Option<DateTime<Utc>>,
    /// success | failed | stopped | needs_sign_in | needs_choice
    pub status: String,
    pub new_documents: usize,
    pub found_documents: usize,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Integration {
    pub id: String,
    #[serde(default)]
    pub org_id: String,
    pub name: String,
    /// "plugin", "email" or "test"
    pub kind: String,
    #[serde(default)]
    pub plugin_id: String,
    #[serde(default)]
    pub config: BTreeMap<String, Value>,
    /// Keys in `config` with a password, even if a plugin update changed the type of the setting.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub secret_config: BTreeSet<String>,
    /// Choices the plugin's "getConfigOptions" steps found, by config key (empty list: none found).
    #[serde(default)]
    pub config_options: BTreeMap<String, Vec<ConfigOption>>,
    /// When the choices were last loaded.
    #[serde(default)]
    pub config_options_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub credentials: Credentials,
    #[serde(default)]
    pub email: Option<EmailSettings>,
    #[serde(default = "yes")]
    pub in_run_all: bool,
    /// Start every run with a fresh browser (no saved cookies or sign-in).
    #[serde(default)]
    pub fresh_session: bool,
    #[serde(default)]
    pub last_run: LastRun,
    /// Email: message keys already looked at, so they are not read again.
    #[serde(default)]
    pub processed: Vec<String>,
    /// Email: older emails that the next run reads again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_again: Option<crate::email::ReadAgain>,
    pub created_at: DateTime<Utc>,
}
fn yes() -> bool {
    true
}

/// One choice for a config value, found on the site by "exposeOption".
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConfigOption {
    pub value: String,
    pub label: String,
}

/// A running plugin asks the person to choose a config value ("promptOptionSelection").
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct OptionPrompt {
    pub id: String,
    pub config: String,
    pub title: String,
    pub options: Vec<ConfigOption>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PluginSource {
    pub id: String,
    pub name: String,
    /// "git", "local", "http" (HTTP/HTTPS directory), or the first-party "index".
    pub source_type: String,
    pub location: String,
}

fn module_is_empty(module: &std::sync::Arc<Vec<u8>>) -> bool {
    module.is_empty()
}

mod module_base64 {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use serde::{de::Error, Deserialize, Deserializer, Serializer};
    use std::sync::Arc;

    pub fn serialize<S: Serializer>(module: &Arc<Vec<u8>>, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(module.as_slice()))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Arc<Vec<u8>>, D::Error> {
        let text = String::deserialize(d)?;
        STANDARD
            .decode(text)
            .map(Arc::new)
            .map_err(D::Error::custom)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginEntry {
    /// Unique within the organization. Entries of other organizations can have the same ID.
    pub id: String,
    /// Empty only in data from before plugins belonged to organizations, until it is opened.
    #[serde(default)]
    pub org_id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub homepage: String,
    /// The plugin definition (JSON plugin format).
    pub definition: Value,
    /// Verified module bytes, shared between copies of the state. The database keeps them in
    /// `wasm_modules`; only backups serialize them here.
    #[serde(
        default,
        skip_serializing_if = "module_is_empty",
        with = "module_base64"
    )]
    pub wasm_module: std::sync::Arc<Vec<u8>>,
    /// Declared version or fingerprint of the last installed source definition.
    #[serde(default)]
    pub version: String,
    /// Latest available version (checked on plugin source).
    #[serde(default)]
    pub latest_version: Option<String>,
    /// Filesystem path or location where this plugin is stored.
    #[serde(default)]
    pub file_path: String,
    /// Whether this plugin is locally modified vs. the source version.
    #[serde(default)]
    pub is_modified: bool,
    pub updated_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_revision: Option<String>,
    /// Built-in marker or original URL for direct imports.
    #[serde(default)]
    pub source_url: String,
    /// Stable store identifier.
    #[serde(default)]
    pub source_category: String,
    #[serde(default)]
    pub source_file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_definition: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Destination {
    pub id: String,
    #[serde(default)]
    pub org_id: String,
    /// Exporter package ID or a legacy first-party destination type.
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub name: String,
    pub enabled: bool,
    /// Only export when asked.
    #[serde(default)]
    pub manual_only: bool,
    /// Only documents on or after this date (YYYY-MM-DD).
    #[serde(default)]
    pub start_date: String,
    /// Only these document types (empty: all but "other").
    #[serde(default)]
    pub document_types: Vec<String>,
    /// Kind-specific fields (apiKey, url, headers, directoryPath, recipientEmail...).
    #[serde(default)]
    pub fields: BTreeMap<String, Value>,
    #[serde(default)]
    pub secret_fields: std::collections::BTreeSet<String>,
    #[serde(default)]
    pub exporter_grant: Option<String>,
    /// Set for a folder that receives monthly packages by bank booking date instead of invoices.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub booking: Option<BookingExport>,
    pub created_at: DateTime<Utc>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct BookingExport {
    /// The tag group of the folders and totals, such as the cost center.
    pub group: String,
    /// Invoices with one of these tags are left out.
    #[serde(default)]
    pub excluded_tags: Vec<String>,
    /// Exports each month by itself. Without it, only a person starts an export.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<BookingSchedule>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct BookingSchedule {
    /// The day of the next month on which a month is exported, from 1 to 28.
    pub day: u8,
    /// How many days BillCraft waits for missing data before a person has to look.
    #[serde(default)]
    pub grace_days: u8,
    /// The first month to export (YYYY-MM), so that turning it on never exports old months.
    #[serde(default)]
    pub since: String,
    /// A restored backup keeps the settings, but must not write to the same folder by itself.
    #[serde(default)]
    pub paused: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ExportPattern {
    #[serde(default)]
    pub sub_path_pattern: String,
    #[serde(default)]
    pub file_pattern: String,
}
impl Default for ExportPattern {
    fn default() -> Self {
        // Same default as Invoice Radar: "{{vendor}}/{{invoiceId}}".
        Self {
            sub_path_pattern: "{{vendor}}".into(),
            file_pattern: "{{invoiceId}}".into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct SmtpSettings {
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub port: u16,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub from: String,
    /// "tls" (implicit, 465), "starttls" (587) or "none".
    #[serde(default)]
    pub security: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Schedule {
    pub enabled: bool,
    /// Run every this many hours.
    pub every_hours: u32,
    /// smart | ready | force
    pub mode: String,
}
impl Default for Schedule {
    fn default() -> Self {
        Self {
            enabled: true,
            every_hours: 24,
            mode: "smart".into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InstanceProfile {
    pub id: String,
    pub name: String,
    pub url: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Settings {
    /// Plugin development MCP endpoint on the main web server; opt in explicitly.
    #[serde(default)]
    pub mcp_enabled: bool,
    /// Whether keys may read and change settings, as far as their own permissions go.
    #[serde(default)]
    pub programs_manage_settings: bool,
    pub organization_name: String,
    #[serde(default)]
    pub vat_number: String,
    /// Skip documents before this date (YYYY-MM-DD).
    #[serde(default)]
    pub skip_before: String,
    #[serde(default)]
    pub export_pattern: ExportPattern,
    #[serde(default)]
    pub schedule: Schedule,
    #[serde(default)]
    pub smtp: SmtpSettings,
    #[serde(default = "default_theme")]
    pub theme: String,
    /// Show vendor invoice filters in the sidebar.
    #[serde(default = "default_show_vendor_filters")]
    pub show_vendor_filters: bool,
    /// App icon: green (default), grey or purple; grey and purple follow the light/dark theme.
    #[serde(default = "default_icon")]
    pub app_icon: String,
    /// GitHub plugin collection: owner/repo (default invoiceradar/plugins).
    #[serde(default = "default_plugin_repo")]
    pub plugin_repo: String,
    /// Configured plugin sources (git repos, local folders).
    #[serde(default)]
    pub plugin_sources: Vec<PluginSource>,
    /// Whether to use local web browser for desktop app UI (default true).
    #[serde(default = "default_use_local_browser")]
    pub use_local_browser: bool,
    /// Remote instance URL for desktop app (empty: use local web server).
    #[serde(default)]
    pub remote_instance_url: String,
    #[serde(default)]
    pub desktop_instances: Vec<InstanceProfile>,
    #[serde(default)]
    pub desktop_default_instance: Option<String>,
    /// Whether the desktop app asks who opens it. None until someone chose.
    #[serde(default)]
    pub desktop_lock: Option<bool>,
    /// Look for a new BillCraft release on GitHub once a day.
    #[serde(default = "default_check_for_updates")]
    pub check_for_updates: bool,
    /// Backups of the whole installation.
    #[serde(default)]
    pub backup: crate::scheduled_backup::Schedule,
}

fn default_check_for_updates() -> bool {
    true
}
fn default_plugin_repo() -> String {
    "invoiceradar/plugins".into()
}
fn default_theme() -> String {
    "system".into()
}
fn default_show_vendor_filters() -> bool {
    true
}
fn default_icon() -> String {
    "green".into()
}
fn default_use_local_browser() -> bool {
    true
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            mcp_enabled: false,
            programs_manage_settings: false,
            organization_name: "My Company".into(),
            vat_number: String::new(),
            skip_before: String::new(),
            export_pattern: ExportPattern::default(),
            schedule: Schedule::default(),
            smtp: SmtpSettings::default(),
            theme: default_theme(),
            show_vendor_filters: default_show_vendor_filters(),
            app_icon: default_icon(),
            plugin_repo: default_plugin_repo(),
            plugin_sources: vec![],
            use_local_browser: default_use_local_browser(),
            remote_instance_url: String::new(),
            desktop_instances: vec![],
            desktop_default_instance: None,
            desktop_lock: None,
            check_for_updates: default_check_for_updates(),
            backup: Default::default(),
        }
    }
}

/// An organization: its own invoices, vendors, integrations and export destinations.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Organization {
    #[serde(default)]
    pub payment_ocr: crate::payment::Settings,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub ocr_page_usage: BTreeMap<String, u64>,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub vat_number: String,
    /// Skip documents before this date (YYYY-MM-DD).
    #[serde(default)]
    pub skip_before: String,
    /// An IANA name such as `Europe/Vienna`. Empty: the time zone of the server.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub timezone: String,
    /// Days after the due date before an unpaid invoice counts as overdue.
    #[serde(default)]
    pub overdue_after_days: u16,
    /// From how many percent above the usual amount BillCraft points out an invoice. 0: never.
    #[serde(default = "default_price_notice_percent")]
    pub price_notice_percent: u16,
    #[serde(default)]
    pub export_pattern: ExportPattern,
    /// The accounts that pay, for payment files.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub payment_accounts: Vec<crate::payment_file::Account>,
    pub created_at: DateTime<Utc>,
}

fn default_price_notice_percent() -> u16 {
    crate::price_notice::PERCENT
}

impl Organization {
    /// The date in the time zone of the organization.
    pub fn date(&self, time: DateTime<Utc>) -> chrono::NaiveDate {
        self.local(time).date()
    }

    pub fn local(&self, time: DateTime<Utc>) -> chrono::NaiveDateTime {
        match self.timezone.parse::<chrono_tz::Tz>() {
            Ok(zone) => time.with_timezone(&zone).naive_local(),
            Err(_) => time.with_timezone(&chrono::Local).naive_local(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct State {
    #[serde(default)]
    pub settings: Settings,
    #[serde(default)]
    pub organizations: Vec<Organization>,
    #[serde(default)]
    pub documents: Vec<Document>,
    #[serde(default)]
    pub vendors: Vec<Vendor>,
    #[serde(default)]
    pub integrations: Vec<Integration>,
    /// Emails that point to an invoice, but have no file with it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missed_mails: Vec<crate::missed_mail::MissedMail>,
    /// Emails that are payment reminders. A PDF has its reminder in the check of its document.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mail_reminders: Vec<crate::payment_reminder::MailReminder>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub payment_files: Vec<crate::payment_file::PaymentFile>,
    #[serde(default)]
    pub plugins: crate::plugin_store::installed::Plugins,
    #[serde(default)]
    pub destinations: Vec<Destination>,
    /// The plugins in this binary. They are read on every start and never saved.
    #[serde(skip)]
    pub included_plugins: Vec<PluginEntry>,
    /// The key for the credentials in this state, and those that it cannot read.
    #[serde(skip)]
    pub secrets: crate::secrets::Secrets,
    #[serde(default)]
    pub tag_groups: Vec<TagGroup>,
    #[serde(default)]
    pub tags: Vec<Tag>,
    /// Tagging rules of every organization; per organization in priority order.
    #[serde(default)]
    pub tagging_rules: Vec<TaggingRule>,
    #[serde(default)]
    pub saved_shares: Vec<SavedShares>,
    #[serde(default)]
    pub runs: Vec<RunRecord>,
    #[serde(default)]
    pub last_scheduled_run: Option<DateTime<Utc>>,
    /// By organization ID. The webhook address can contain a secret, so this is not part of the
    /// organization, which the API returns.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub notifications: BTreeMap<String, crate::notifications::Settings>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RunRecord {
    pub id: String,
    /// The organization it ran for; empty: all of them.
    #[serde(default)]
    pub org_id: String,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub mode: String,
    pub trigger: String,
    pub new_documents: usize,
    pub items: Vec<RunItem>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RunItem {
    pub integration_id: String,
    #[serde(default)]
    pub org_name: String,
    pub name: String,
    /// queued | checking | sign_in | options | choosing | collecting | done | failed | stopped | skipped
    pub status: String,
    #[serde(default)]
    pub reason: String,
    pub found: usize,
    pub new: usize,
    #[serde(default)]
    pub log: Vec<String>,
    #[serde(default)]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub finished_at: Option<DateTime<Utc>>,
    /// Set while the plugin waits for the person to choose a config value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<OptionPrompt>,
}

pub fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..16].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_values_survive_corrections_but_not_replacements() {
        let address = "Hauptplatz 1, 4020 Linz";
        for (value, original, kept) in [
            ("Mueller", "Müller", true),
            ("Lins", "Linz", true),
            ("Exapmle", "Example", true),
            ("OB", "ÖB", true),
            ("ÖBB", "ÖB", true),
            ("B", "A", false),
            ("Beta GmbH", "Alpha GmbH", true),
            ("24/7 Shop", "24/7", true),
            ("Hauptplaz 2, 4020 Linz", address, true),
            ("Linz", address, true),
            ("Ring 5, Wien", address, false),
            // Many addresses have the same house number or a similar postal code.
            ("Ringstraße 1, 1010 Wien", address, false),
            ("Ring 1, 4030 Graz", address, false),
            ("Au 5, Wien", "Am 1, Linz", false),
            ("Other", "Example", false),
            ("", "Example", false),
        ] {
            // As in `settle_register_source`: one for names, none for addresses.
            let allowed_edits = usize::from(!original.contains(','));
            assert_eq!(
                from_register(value, original, allowed_edits),
                kept,
                "{value} / {original}"
            );
        }
    }

    #[test]
    fn a_huge_value_is_compared_quickly() {
        // This runs while the store is locked. Many words add up even if each one is short.
        let original = "a".repeat(1024);
        for value in [
            "b".repeat(2 << 20),
            format!("{} ", "b".repeat(1000)).repeat(2000),
        ] {
            let started = std::time::Instant::now();
            assert!(!from_register(&value, &original, 1));
            assert!(started.elapsed() < std::time::Duration::from_secs(1));
        }
    }
}
