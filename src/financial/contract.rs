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
        let (whole, fraction) = match unsigned.split_once('.') {
            Some((whole, fraction)) if !fraction.is_empty() => (whole, fraction),
            Some(_) => return false,
            None => (unsigned, ""),
        };
        self.currency.len() == 3
            && self.currency.bytes().all(|c| c.is_ascii_uppercase())
            && self.scale <= 18
            && !whole.is_empty()
            && whole.len() + fraction.len() <= 38
            && fraction.len() <= usize::from(self.scale)
            && whole
                .bytes()
                .chain(fraction.bytes())
                .all(|c| c.is_ascii_digit())
    }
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

/// The outcome for one requested tag. Tags, groups and targets are identified by ID, never by name.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(
    tag = "status",
    content = "data",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum TagResolution {
    Mapped(TagMapping),
    /// The provider has no record for this tag.
    Unknown {
        tag: String,
    },
    /// Several provider records match, and the adapter must not choose between them.
    Ambiguous {
        tag: String,
        targets: Vec<RecordId>,
    },
}

impl TagResolution {
    pub fn tag(&self) -> &str {
        match self {
            Self::Mapped(mapping) => &mapping.tag,
            Self::Unknown { tag } | Self::Ambiguous { tag, .. } => tag,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InvoiceDraft {
    pub document: String,
    pub document_sha256: String,
    pub idempotency_key: String,
    pub expected: Option<RecordVersion>,
    pub vendor: RecordId,
    pub tags: Vec<TagMapping>,
    pub invoice_number: String,
    pub invoice_date: NaiveDate,
    pub posting_date: Option<NaiveDate>,
    pub due_date: Option<NaiveDate>,
    pub service_period: Option<DateRange>,
    pub total: Money,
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
    LookupInvoiceWrite,
    ResolveVendor,
    ResolveTags,
    BookedTransactions,
    ConfirmedAllocations,
    Coverage,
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
    LookupInvoiceWrite {
        document: String,
        idempotency_key: String,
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
}

impl Request {
    pub fn operation(&self) -> Operation {
        match self {
            Self::Capabilities => Operation::Capabilities,
            Self::Health => Operation::Health,
            Self::UpsertInvoice(_) => Operation::UpsertInvoice,
            Self::LookupInvoiceWrite { .. } => Operation::LookupInvoiceWrite,
            Self::ResolveVendor { .. } => Operation::ResolveVendor,
            Self::ResolveTags { .. } => Operation::ResolveTags,
            Self::BookedTransactions(_) => Operation::BookedTransactions,
            Self::ConfirmedAllocations(_) => Operation::ConfirmedAllocations,
            Self::Coverage(_) => Operation::Coverage,
        }
    }

    pub(super) fn write_identity(&self) -> Option<(&str, &str)> {
        match self {
            Self::UpsertInvoice(draft) => Some((&draft.document, &draft.idempotency_key)),
            Self::LookupInvoiceWrite {
                document,
                idempotency_key,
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
            Self::BookedTransactions(_) | Self::ConfirmedAllocations(_)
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
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Allocation {
    pub version: RecordVersion,
    pub invoice: RecordId,
    pub transaction: RecordId,
    pub booking_date: NaiveDate,
    pub bank_amount: Money,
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
    /// The original write result, if retained by the provider for this key.
    LookupInvoiceWrite(Option<RecordVersion>),
    /// A successful lookup may return no mapping.
    ResolveVendor(Option<RecordId>),
    /// Exactly one resolution for each requested tag.
    ResolveTags(Vec<TagResolution>),
    BookedTransactions(Page<BankTransaction>),
    ConfirmedAllocations(Page<Allocation>),
    Coverage(Coverage),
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
