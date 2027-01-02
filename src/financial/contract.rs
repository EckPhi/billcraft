use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

pub const VERSION: u32 = 1;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub organization: String,
    pub connection: String,
    pub company: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordKind {
    Invoice,
    Vendor,
    TagTarget,
    BankTransaction,
    Allocation,
    Attachment,
    BankAccount,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RecordId {
    pub scope: Scope,
    pub account: Option<String>,
    pub kind: RecordKind,
    pub id: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RecordVersion {
    pub record: RecordId,
    /// Opaque provider revision. Callers must never sort or increment it.
    pub revision: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Money {
    /// Signed decimal string in major currency units.
    pub amount: String,
    pub currency: String,
    pub scale: u8,
}

impl Money {
    pub fn is_valid(&self) -> bool {
        let unsigned = self.amount.strip_prefix('-').unwrap_or(&self.amount);
        self.currency.len() == 3
            && self.currency.bytes().all(|c| c.is_ascii_uppercase())
            && self.scale <= 18
            && is_unsigned_decimal(unsigned, self.scale)
    }
}

/// Digits with at most `scale` decimal places, and no sign or exponent.
fn is_unsigned_decimal(text: &str, scale: u8) -> bool {
    let (whole, fraction) = match text.split_once('.') {
        Some((whole, fraction)) if !fraction.is_empty() => (whole, fraction),
        Some(_) => return false,
        None => (text, ""),
    };
    !whole.is_empty()
        && whole.len() + fraction.len() <= 38
        && fraction.len() <= usize::from(scale)
        && whole
            .bytes()
            .chain(fraction.bytes())
            .all(|c| c.is_ascii_digit())
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DateRange {
    pub from: NaiveDate,
    pub through: NaiveDate,
}

impl DateRange {
    pub fn contains(&self, date: NaiveDate) -> bool {
        (self.from..=self.through).contains(&date)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TagMapping {
    pub tag: String,
    pub group: Option<String>,
    pub target: RecordId,
}

/// A tag's provider record, with the label that BillCraft shows for it. The tag's group is left out,
/// because BillCraft knows it and a request without a candidate does not contain it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MappedTag {
    pub tag: String,
    pub target: RecordSummary,
}

/// The outcome for one requested tag. Tags, groups and targets are identified by ID, never by name.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(
    tag = "status",
    content = "data",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum TagResolution {
    Mapped(MappedTag),
    /// The provider has no record for this tag.
    Unknown {
        tag: String,
    },
    /// Several provider records match, and the adapter must not choose between them.
    Ambiguous {
        tag: String,
        targets: Vec<RecordSummary>,
    },
}

impl TagResolution {
    pub fn tag(&self) -> &str {
        match self {
            Self::Mapped(mapped) => &mapped.tag,
            Self::Unknown { tag } | Self::Ambiguous { tag, .. } => tag,
        }
    }
}

/// One line of an invoice's tax summary.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TaxLine {
    /// Percentage as an exact decimal string, such as "20" or "5.5".
    pub rate: Option<String>,
    pub taxable: Option<Money>,
    pub amount: Option<Money>,
}

impl TaxLine {
    pub fn is_valid(&self) -> bool {
        self.rate
            .as_deref()
            .is_none_or(|rate| is_unsigned_decimal(rate, 18))
            && self.taxable.iter().chain(&self.amount).all(Money::is_valid)
            && (self.rate.is_some() || self.taxable.is_some() || self.amount.is_some())
    }
}

/// An address in parts, as ERPs save it. A part that is not known is empty.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PostalAddress {
    pub street: String,
    #[serde(default)]
    pub street2: String,
    pub postal_code: String,
    pub city: String,
    #[serde(default)]
    pub region: String,
    /// ISO 3166-1 alpha-2. If it is empty in an update, the ERP keeps the country or uses its default.
    pub country: String,
}

/// The vendor details that both sides have. Empty text means that there is no value.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields, default)]
pub struct VendorValues {
    /// In a snapshot, `None` means that the ERP has no place for the detail. In an update, it means
    /// that the detail stays as it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<PostalAddress>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vat_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tax_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub website: Option<String>,
    /// Never part of an update, because a person has to confirm bank details in the ERP.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub iban: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bic: Option<String>,
    /// All bank accounts but the primary one. Like that one, never part of an update.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub other_accounts: Option<Vec<VendorAccount>>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VendorAccount {
    pub iban: String,
    pub bic: String,
}

impl VendorValues {
    pub(super) fn texts(&self) -> impl Iterator<Item = &String> {
        let address = self.address.iter().flat_map(|address| {
            [
                &address.street,
                &address.street2,
                &address.postal_code,
                &address.city,
                &address.region,
                &address.country,
            ]
        });
        let others = [
            &self.name,
            &self.vat_id,
            &self.tax_id,
            &self.email,
            &self.website,
            &self.iban,
            &self.bic,
        ];
        let accounts = self.other_accounts.iter().flatten();
        let accounts = accounts.flat_map(|account| [&account.iban, &account.bic]);
        others.into_iter().flatten().chain(address).chain(accounts)
    }
}

/// A vendor as the ERP has it now.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VendorSnapshot {
    /// The revision changes with every value below.
    pub version: RecordVersion,
    /// `false` if the ERP keeps the vendor, but nobody should use it any more.
    pub active: bool,
    pub values: VendorValues,
    /// The last edit in the ERP, if it is known.
    pub changed_at: Option<DateTime<Utc>>,
    pub changed_by: Option<String>,
    /// Opens the record in the ERP. Must be on the connection's own origin.
    pub url: Option<String>,
}

/// The answer about one requested vendor.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VendorLookup {
    pub requested: RecordId,
    /// `None` if the ERP deleted it. The record has another ID if the ERP renamed the requested one or
    /// merged it into another vendor.
    pub vendor: Option<VendorSnapshot>,
}

/// Where the supplier wants to be paid. Evidence for the ERP, never a payment instruction.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PaymentDetails {
    pub payee: Option<String>,
    pub iban: Option<String>,
    pub bic: Option<String>,
    /// Structured payment reference.
    pub reference: Option<String>,
    /// Unstructured remittance text.
    pub remittance: Option<String>,
}

impl PaymentDetails {
    pub(super) fn values(&self) -> impl Iterator<Item = &String> {
        [
            &self.payee,
            &self.iban,
            &self.bic,
            &self.reference,
            &self.remittance,
        ]
        .into_iter()
        .flatten()
    }
}

/// What a supplier's document is. Adapters that only know invoices never see a credit note.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InvoiceKind {
    #[default]
    Invoice,
    CreditNote,
}

impl InvoiceKind {
    /// The kind of an accepted document, or `None` if it never goes to an ERP.
    pub(super) fn of(document_type: &str) -> Option<Self> {
        match document_type {
            "invoice" => Some(Self::Invoice),
            "refund" => Some(Self::CreditNote),
            _ => None,
        }
    }

    /// Invoices leave the field out, as adapters without credit notes refuse unknown fields.
    pub(crate) fn is_invoice(&self) -> bool {
        *self == Self::Invoice
    }
}

/// The part of a divided invoice that falls on one tag. All parts together are exactly the invoice.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DraftShare {
    pub tag: TagMapping,
    /// At most two decimal places. All parts add up to 100.
    pub percent: String,
    pub total: Money,
    /// One entry for each line of `taxes`, or `None` if that one has no amount. The net amount is the
    /// total without them.
    pub taxes: Vec<Option<Money>>,
}

/// The part of an invoice that the ERP has on one record.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ShareContent {
    pub target: RecordId,
    pub total: Money,
}

/// The amounts of a credit note are what the supplier credits, so they are positive like those of
/// an invoice. Only a part in the opposite direction is negative.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InvoiceDraft {
    #[serde(default, skip_serializing_if = "InvoiceKind::is_invoice")]
    pub kind: InvoiceKind,
    /// The number of the invoice that a credit note names. Never guessed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credited_invoice: Option<String>,
    pub document: String,
    pub document_sha256: String,
    pub idempotency_key: String,
    pub expected: Option<RecordVersion>,
    pub vendor: RecordId,
    /// Without those in `shares`.
    pub tags: Vec<TagMapping>,
    /// What falls on each tag of a divided invoice. Empty for all others.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shares: Vec<DraftShare>,
    pub invoice_number: String,
    pub invoice_date: NaiveDate,
    pub posting_date: Option<NaiveDate>,
    pub due_date: Option<NaiveDate>,
    pub service_period: Option<DateRange>,
    pub total: Money,
    pub subtotal: Option<Money>,
    pub taxes: Vec<TaxLine>,
    pub payment: Option<PaymentDetails>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InvoiceState {
    Draft,
    Posted,
    Cancelled,
}

/// The ERP's current values for the fields that BillCraft can send.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InvoiceContent {
    #[serde(default, skip_serializing_if = "InvoiceKind::is_invoice")]
    pub kind: InvoiceKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credited_invoice: Option<String>,
    pub vendor: Option<RecordId>,
    /// All records, also those in `shares`.
    pub tags: Vec<RecordId>,
    /// Only for an invoice that BillCraft sent with shares.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shares: Vec<ShareContent>,
    pub invoice_number: Option<String>,
    pub invoice_date: Option<NaiveDate>,
    pub posting_date: Option<NaiveDate>,
    pub due_date: Option<NaiveDate>,
    pub service_period: Option<DateRange>,
    pub total: Option<Money>,
    pub subtotal: Option<Money>,
    pub taxes: Vec<TaxLine>,
    pub payment: Option<PaymentDetails>,
}

/// The ERP's own view of a posted invoice or credit note. It never proves a bank payment, because a
/// credit note or a payment without a bank booking lowers the open amount as well.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Settlement {
    /// Still open after all payments and credits. Negative if too much was paid. For a credit note,
    /// what the supplier still owes.
    pub open: Money,
    /// Settled by credit notes, write-offs and discounts instead of payments. Never negative. For a
    /// credit note, what is assigned to invoices.
    pub credited: Money,
}

/// A credit note that somebody assigned to an invoice in the ERP, seen from one of the two.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Assignment {
    /// The invoice of a credit note, or the credit note of an invoice.
    pub record: RecordId,
    /// Its number, because BillCraft may not have the document.
    pub number: Option<String>,
    /// How much of the credit note the ERP has assigned. Always positive.
    pub amount: Money,
    pub url: Option<String>,
}

/// An original file that the ERP has stored with an invoice.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Attachment {
    pub record: RecordId,
    pub sha256: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InvoiceSnapshot {
    pub version: RecordVersion,
    pub state: InvoiceState,
    /// The BillCraft document ID stored on the ERP record, if any.
    pub document: Option<String>,
    pub content: InvoiceContent,
    pub attachments: Vec<Attachment>,
    /// What is left to pay. It changes without a new revision, because a payment is not an edit.
    pub settlement: Option<Settlement>,
    /// The other side of each assignment of a posted record. Only what the ERP itself records, so a
    /// number that the document names is no assignment. Missing if the adapter does not know.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignments: Option<Vec<Assignment>>,
    /// Opens the record in the ERP. Must be on the connection's own origin.
    pub url: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchBasis {
    /// The ERP record carries the requested BillCraft document ID.
    Document,
    /// Same invoice number, from the requested vendor if one was given.
    InvoiceNumber,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InvoiceMatch {
    pub basis: MatchBasis,
    pub invoice: InvoiceSnapshot,
}

/// A vendor, tag target or bank account that a person can choose, or that is already mapped.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RecordSummary {
    pub record: RecordId,
    /// Shown to the person. Never used as an identity.
    pub label: String,
    /// Distinguishes records with the same label, such as a tax number or parent.
    pub detail: Option<String>,
    pub url: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BankQuery {
    pub account: String,
    pub dates: DateRange,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    Capabilities,
    Health,
    UpsertInvoice,
    /// Separate from invoices, so that an adapter or ERP module that only knows invoices refuses a
    /// credit note instead of storing it as an invoice.
    UpsertCreditNote,
    /// An invoice or credit note that is divided among several tags. Separate as well, so that an adapter
    /// or ERP module that does not know shares refuses it instead of leaving them out.
    UpsertDividedInvoice,
    LookupInvoiceWrite,
    AttachOriginal,
    FindInvoices,
    ReadInvoice,
    SearchRecords,
    ResolveVendor,
    ResolveTags,
    BookedTransactions,
    ConfirmedAllocations,
    Coverage,
    /// Waits until the ERP has something new. See [`super::live`].
    ReadChanges,
    ReadUpload,
    AnswerRequests,
    /// Tells the ERP what is open in BillCraft. See [`super::overview`].
    SendOverview,
    /// The details of vendors that BillCraft keeps in sync. See [`super::vendors`].
    ReadVendors,
    ListVendors,
    UpdateVendor,
    /// For the setup, before a company is known.
    ListCompanies,
}

impl Operation {
    /// Writes get a single attempt, and their outcome can be uncertain.
    pub(super) fn is_write(self) -> bool {
        matches!(
            self,
            Self::UpsertInvoice
                | Self::UpsertCreditNote
                | Self::UpsertDividedInvoice
                | Self::AttachOriginal
        )
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(
    tag = "operation",
    content = "input",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Request {
    Capabilities,
    Health,
    UpsertInvoice(Box<InvoiceDraft>),
    UpsertCreditNote(Box<InvoiceDraft>),
    UpsertDividedInvoice(Box<InvoiceDraft>),
    LookupInvoiceWrite {
        document: String,
        idempotency_key: String,
    },
    /// The host sends the PDF itself. The adapter only addresses the request.
    AttachOriginal {
        document: String,
        document_sha256: String,
        idempotency_key: String,
        invoice: RecordId,
        file_name: String,
    },
    /// Existing invoices that may already represent this document.
    FindInvoices {
        document: String,
        vendor: Option<RecordId>,
        invoice_number: String,
    },
    ReadInvoice {
        invoice: RecordId,
    },
    /// Vendors, tag targets or bank accounts to choose from. Empty text lists all of them.
    SearchRecords {
        kind: RecordKind,
        text: String,
    },
    ResolveVendor {
        vendor: String,
        candidate: Option<RecordId>,
    },
    ResolveTags {
        tags: Vec<String>,
        #[serde(default)]
        candidates: Vec<TagMapping>,
    },
    BookedTransactions(BankQuery),
    ConfirmedAllocations(BankQuery),
    Coverage(BankQuery),
    /// What is new since `position`. Asking also confirms everything up to it.
    ReadChanges {
        /// Identifies this running BillCraft, because only one at a time can read the list.
        reader: String,
        /// From the previous batch, or `None` if BillCraft has none.
        position: Option<String>,
        /// How long the ERP may hold the request while nothing is new.
        wait_seconds: u16,
        /// The kinds of requests that an administrator allows.
        accepts: Vec<String>,
    },
    /// The PDF of an upload request. The host keeps the file, and the adapter only sees its digest.
    ReadUpload {
        request: String,
        sha256: String,
    },
    /// Repeating a result changes nothing in the ERP.
    AnswerRequests {
        results: Vec<RequestResult>,
    },
    /// Replaces the previous overview. Repeating it changes nothing.
    SendOverview {
        /// The same as for `ReadChanges`.
        reader: String,
        /// `None` if an administrator has not turned it on. The ERP then forgets the previous one.
        overview: Option<OpenWork>,
    },
    ReadVendors {
        vendors: Vec<RecordId>,
    },
    /// All vendors that the company can use, for people who link them.
    ListVendors,
    /// Changes the given details, unless the vendor has another revision by now. A repeated request
    /// is therefore refused, and never overwrites anything.
    UpdateVendor {
        expected: RecordVersion,
        values: Box<VendorValues>,
    },
    /// The companies that the account can use. The company in the scope means nothing here.
    ListCompanies,
}

/// What is open in BillCraft. People in the ERP see it, so it names every field that they get.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OpenWork {
    pub version: u32,
    /// UTC, RFC 3339.
    pub made_at: String,
    pub sections: Vec<OpenSection>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SectionId {
    /// Invoices that wait for their review.
    Inbox,
    /// ERP records that need a decision in BillCraft.
    ErpRecords,
    /// Everything else that needs a person.
    Issues,
}

impl SectionId {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Inbox => "inbox",
            Self::ErpRecords => "erp_records",
            Self::Issues => "issues",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OpenSection {
    pub id: SectionId,
    /// All of them, although `entries` is limited.
    pub count: u32,
    pub url: Option<String>,
    pub entries: Vec<OpenEntry>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OpenEntry {
    /// Unique in its section, and the same as long as the entry is open.
    pub id: String,
    /// A code that the ERP translates. An ERP must expect new ones.
    pub kind: String,
    /// The vendor of an invoice, or else the name of the destination, integration or plugin.
    pub title: Option<String>,
    /// The file name if the number is not known yet.
    pub invoice_number: Option<String>,
    pub invoice_date: Option<NaiveDate>,
    /// The month of an export (YYYY-MM).
    pub month: Option<String>,
    /// The total of an invoice in the Inbox, or else what the issue is about, such as the open amount.
    pub amount: Option<Money>,
    pub due: Option<NaiveDate>,
    /// Opens the entry in BillCraft.
    pub url: Option<String>,
}

/// What a person in the ERP wants from BillCraft.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ErpRequest {
    /// Stays the same if the ERP sends the request again.
    pub id: String,
    /// Text instead of an enum, so that BillCraft can refuse a kind that it does not know.
    pub kind: String,
    pub input: serde_json::Value,
}

/// Everything new since a position, in one step.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ChangeBatch {
    /// Opaque. Send it with the next `ReadChanges`, once this batch is saved.
    pub position: String,
    /// The ERP does not know the requested position, so changes may be missing. Read everything.
    pub reset: bool,
    pub bank_periods: Vec<BankQuery>,
    pub invoices: Vec<RecordId>,
    /// Changed, renamed or deleted vendors. The ERP only sends them if `accepts` contains
    /// `find_vendors`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vendors: Vec<RecordId>,
    pub requests: Vec<ErpRequest>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestOutcome {
    Done,
    /// BillCraft already had it.
    Known,
    /// It cannot succeed as it is.
    Refused,
    /// An administrator has not allowed this kind of request.
    NotAllowed,
    /// This BillCraft does not know this kind of request.
    Unsupported,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RequestResult {
    pub request: String,
    pub outcome: RequestOutcome,
    /// The BillCraft document that the request created or found.
    pub document: Option<String>,
    /// A code for more detail, such as where a known document is.
    pub reason: Option<String>,
    /// What the request asked for, if it is more than a document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
}

impl Request {
    /// The write for a draft of either kind.
    pub(super) fn upsert(draft: InvoiceDraft) -> Self {
        if !draft.shares.is_empty() {
            return Self::UpsertDividedInvoice(Box::new(draft));
        }
        match draft.kind {
            InvoiceKind::Invoice => Self::UpsertInvoice(Box::new(draft)),
            InvoiceKind::CreditNote => Self::UpsertCreditNote(Box::new(draft)),
        }
    }

    pub fn operation(&self) -> Operation {
        match self {
            Self::Capabilities => Operation::Capabilities,
            Self::Health => Operation::Health,
            Self::UpsertInvoice(_) => Operation::UpsertInvoice,
            Self::UpsertCreditNote(_) => Operation::UpsertCreditNote,
            Self::UpsertDividedInvoice(_) => Operation::UpsertDividedInvoice,
            Self::LookupInvoiceWrite { .. } => Operation::LookupInvoiceWrite,
            Self::AttachOriginal { .. } => Operation::AttachOriginal,
            Self::FindInvoices { .. } => Operation::FindInvoices,
            Self::ReadInvoice { .. } => Operation::ReadInvoice,
            Self::SearchRecords { .. } => Operation::SearchRecords,
            Self::ResolveVendor { .. } => Operation::ResolveVendor,
            Self::ResolveTags { .. } => Operation::ResolveTags,
            Self::BookedTransactions(_) => Operation::BookedTransactions,
            Self::ConfirmedAllocations(_) => Operation::ConfirmedAllocations,
            Self::Coverage(_) => Operation::Coverage,
            Self::ReadChanges { .. } => Operation::ReadChanges,
            Self::ReadUpload { .. } => Operation::ReadUpload,
            Self::AnswerRequests { .. } => Operation::AnswerRequests,
            Self::SendOverview { .. } => Operation::SendOverview,
            Self::ReadVendors { .. } => Operation::ReadVendors,
            Self::ListVendors => Operation::ListVendors,
            Self::UpdateVendor { .. } => Operation::UpdateVendor,
            Self::ListCompanies => Operation::ListCompanies,
        }
    }

    pub(super) fn write_identity(&self) -> Option<(&str, &str)> {
        match self {
            Self::UpsertInvoice(draft)
            | Self::UpsertCreditNote(draft)
            | Self::UpsertDividedInvoice(draft) => Some((&draft.document, &draft.idempotency_key)),
            Self::LookupInvoiceWrite {
                document,
                idempotency_key,
            }
            | Self::AttachOriginal {
                document,
                idempotency_key,
                ..
            } => Some((document, idempotency_key)),
            _ => None,
        }
    }

    pub(super) fn query(&self) -> Option<&BankQuery> {
        match self {
            Self::BookedTransactions(query)
            | Self::ConfirmedAllocations(query)
            | Self::Coverage(query) => Some(query),
            _ => None,
        }
    }

    pub(super) fn paginated(&self) -> bool {
        matches!(
            self,
            Self::BookedTransactions(_)
                | Self::ConfirmedAllocations(_)
                | Self::SearchRecords { .. }
                | Self::ListVendors
        )
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Invocation {
    pub contract_version: u32,
    pub scope: Scope,
    pub request: Request,
    pub cursor: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthState {
    Ready,
    Degraded,
    Unavailable,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Health {
    pub state: HealthState,
    pub provider_version: String,
    pub observed_at: DateTime<Utc>,
    /// Missing if the credential never expires, or if the ERP does not tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_expires_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Provenance {
    pub provider_status: String,
    pub observed_at: DateTime<Utc>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BankStatus {
    Confirmed,
    Reversed,
    Retracted,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BankTransaction {
    pub version: RecordVersion,
    pub booking_date: NaiveDate,
    pub value_date: Option<NaiveDate>,
    pub amount: Money,
    pub status: BankStatus,
    pub reverses: Option<RecordId>,
    pub provenance: Provenance,
    /// Shown to the person, as the bank reported them. Never used to match an invoice.
    pub counterparty: Option<String>,
    pub counterparty_iban: Option<String>,
    pub description: Option<String>,
    /// Opens the record in the ERP. Must be on the connection's own origin.
    pub url: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Allocation {
    pub version: RecordVersion,
    /// The kind of the record in `invoice`. A bank refund of a credit note is an incoming booking.
    #[serde(default, skip_serializing_if = "InvoiceKind::is_invoice")]
    pub kind: InvoiceKind,
    pub invoice: RecordId,
    pub transaction: RecordId,
    pub booking_date: NaiveDate,
    /// In the account's currency, with the direction of the transaction.
    pub bank_amount: Money,
    /// In the invoice's currency, with the same sign as `bank_amount`.
    pub invoice_amount: Option<Money>,
    pub status: BankStatus,
    pub reverses: Option<RecordId>,
    pub provenance: Provenance,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CoverageState {
    Complete,
    Partial,
    Unknown,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Coverage {
    pub scope: Scope,
    pub account: String,
    pub state: CoverageState,
    pub intervals: Vec<DateRange>,
    pub source: Option<String>,
    pub last_successful_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub next_cursor: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(
    tag = "operation",
    content = "data",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Data {
    /// List only supported operations. The Capabilities operation itself is always available.
    Capabilities(Vec<Operation>),
    Health(Health),
    UpsertInvoice(RecordVersion),
    UpsertCreditNote(RecordVersion),
    UpsertDividedInvoice(RecordVersion),
    /// The original write result, if retained by the provider for this key.
    LookupInvoiceWrite(Option<RecordVersion>),
    AttachOriginal(Attachment),
    FindInvoices(Vec<InvoiceMatch>),
    /// Empty if the invoice no longer exists.
    ReadInvoice(Option<Box<InvoiceSnapshot>>),
    SearchRecords(Page<RecordSummary>),
    /// A successful lookup may return no mapping.
    ResolveVendor(Option<RecordSummary>),
    /// Exactly one resolution for each requested tag.
    ResolveTags(Vec<TagResolution>),
    BookedTransactions(Page<BankTransaction>),
    ConfirmedAllocations(Page<Allocation>),
    Coverage(Coverage),
    ReadChanges(ChangeBatch),
    /// The digest of the file that the host received.
    ReadUpload(String),
    AnswerRequests(()),
    SendOverview(()),
    /// Exactly one answer for each requested vendor.
    ReadVendors(Vec<VendorLookup>),
    ListVendors(Page<VendorSnapshot>),
    /// The vendor after the change, as the ERP saved it.
    UpdateVendor(Box<VendorSnapshot>),
    ListCompanies(Vec<Company>),
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Company {
    /// What the connection saves.
    pub id: String,
    pub label: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderError {
    Unauthorized,
    RateLimited,
    Unavailable,
    InvalidRequest,
    Conflict,
    UncertainWrite,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(
    tag = "status",
    content = "data",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Reply {
    Ok(Data),
    Unsupported,
    Error(ProviderError),
}
