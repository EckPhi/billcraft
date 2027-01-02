//! Versioned financial provider boundary. [`service`] owns the connection settings and
//! credentials, [`mapping`] the ERP records of vendors and tags, and [`preview`] what a sync would
//! do. [`transfer`] writes drafts, [`link`] remembers their ERP records, and [`sync`] checks and
//! updates them. [`bank`] reads booked transactions and confirmed payments.
pub(crate) mod backup;
pub mod bank;
pub mod contract;
pub mod credits;
pub(crate) mod expiry;
pub mod link;
pub mod live;
pub mod mapping;
pub mod notify;
pub mod overview;
pub mod preview;
pub mod service;
pub mod states;
pub mod storage;
pub mod sync;
pub mod transfer;
pub mod transport;
mod unlinked;
pub mod vendors;
pub(crate) mod wasm;

use self::contract::*;
use crate::{
    model::{DocStatus, Document, State},
    store::Store,
    tags::Catalog,
};
use std::collections::HashSet;
use std::sync::Arc;
use transport::Exchange;

#[cfg(test)]
mod tests;

pub struct ConnectionSettings {
    pub enabled: bool,
    pub scope: Scope,
    /// The ERP site. Requests and record links never leave it.
    pub origin: reqwest::Url,
    pub accounts: HashSet<String>,
    /// BillCraft's installed package entry ID.
    pub package: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HostError {
    Disabled,
    OutOfScope,
    InvalidRequest,
    InvalidResponse,
    PackageUnavailable,
    /// The invoice's PDF is missing or differs from the reviewed one.
    OriginalUnavailable,
    OriginalTooLarge,
}

pub type HostResult<T> = Result<T, HostError>;

/// Only returned by BillCraft, never decoded from guest output or supplied directly by a client.
#[derive(Clone, Debug)]
pub struct Cursor {
    scope: Scope,
    release: AdapterRelease,
    request: Request,
    value: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct AdapterRelease {
    package: String,
    version: String,
    /// Covers the module's digest and the endpoints it may call.
    definition: String,
}

/// The largest PDF that `attach_original` sends.
pub const MAX_ORIGINAL: u64 = 25 * 1024 * 1024;
const MAX_MATCHES: usize = 50;
const MAX_COMPANIES: usize = 500;
const MAX_CHANGES: usize = 500;
const MAX_VENDORS: usize = 50;

pub struct Connection {
    settings: ConnectionSettings,
    exchange: Arc<dyn Exchange>,
    adapter: wasmtime::Module,
    release: AdapterRelease,
}

impl Connection {
    fn open_https_with_checkpoint(
        store: &Store,
        settings: ConnectionSettings,
        authorize: transport::Authorize,
        observations: transport::Observations,
        checkpoint: Option<transport::WriteCheckpoint>,
        live: Option<(transport::Lifeline, transport::Received)>,
    ) -> HostResult<Self> {
        let origin = settings.origin.clone();
        Self::open(store, settings, |definition| {
            let endpoints = transport::granted(definition, &origin)?;
            let mut https = transport::Https::new(&origin, endpoints, authorize, observations)?
                .with_checkpoint(checkpoint);
            if let Some((lifeline, received)) = live {
                https = https.with_lifeline(lifeline, received);
            }
            Ok(Arc::new(https))
        })
    }

    pub fn open(
        store: &Store,
        settings: ConnectionSettings,
        exchange: impl FnOnce(&serde_json::Value) -> anyhow::Result<Arc<dyn Exchange>>,
    ) -> HostResult<Self> {
        if !settings.enabled {
            return Err(HostError::Disabled);
        }
        let scope = &settings.scope;
        require(
            [&scope.organization, &scope.connection, &scope.company]
                .into_iter()
                .chain(settings.accounts.iter())
                .all(|id| valid_id(id)),
            HostError::InvalidRequest,
        )?;
        let plugin = store.read(|state| {
            require(
                state
                    .organizations
                    .iter()
                    .any(|org| org.id == scope.organization),
                HostError::OutOfScope,
            )?;
            state
                .plugins
                .get(&scope.organization, &settings.package)
                .filter(|entry| {
                    entry.definition["kind"] == crate::plugin_store::package::FINANCIAL_INTEGRATION
                })
                .cloned()
                .ok_or(HostError::PackageUnavailable)
        })?;
        crate::plugin_store::package::validate(&plugin.definition, true)
            .map_err(|_| HostError::PackageUnavailable)?;
        let adapter = wasm::module(&plugin.definition, &plugin.wasm_module)
            .map_err(|_| HostError::PackageUnavailable)?;
        let exchange = exchange(&plugin.definition).map_err(|_| HostError::PackageUnavailable)?;
        let release = AdapterRelease {
            package: plugin.id,
            version: plugin.version,
            definition: definition_digest(&plugin.definition),
        };
        Ok(Self {
            settings,
            exchange,
            adapter,
            release,
        })
    }

    pub async fn invoke(
        &self,
        store: &Store,
        request: Request,
        cursor: Option<&Cursor>,
    ) -> HostResult<(Reply, Option<Cursor>)> {
        let scope = &self.settings.scope;
        store.read(|state| {
            self.validate_current(state)?;
            self.validate_request(state, &request)
        })?;
        if let Some(cursor) = cursor {
            require(
                request.paginated()
                    && cursor.scope == *scope
                    && cursor.release == self.release
                    && cursor.request == request,
                HostError::OutOfScope,
            )?;
        }
        let invocation = Invocation {
            contract_version: VERSION,
            scope: scope.clone(),
            request,
            cursor: cursor.map(|cursor| cursor.value.clone()),
        };
        let request = invocation.request.clone();
        let runs = match request.operation() {
            Operation::ReadChanges | Operation::ReadUpload => &wasm::WAITING_RUNS,
            _ => &wasm::RUNS,
        };
        let Ok(permit) = runs.acquire().await else {
            return Ok((Reply::Error(ProviderError::Unavailable), None));
        };
        let original = match &request {
            Request::AttachOriginal {
                document,
                document_sha256,
                ..
            } => Some(read_original(store, document, document_sha256).await?),
            _ => None,
        };
        // The wait can be long, and the invoice or package may have changed in the meantime.
        store.read(|state| {
            self.validate_current(state)?;
            self.validate_request(state, &request)
        })?;
        let reply = wasm::execute(
            permit,
            self.adapter.clone(),
            self.exchange.clone(),
            invocation,
            original,
        )
        .await;
        let next = match store.read(|state| {
            self.validate_current(state)?;
            if matches!(request, Request::LookupInvoiceWrite { .. }) {
                self.validate_request(state, &request)?;
            }
            self.validate_response(&request, &reply)
        }) {
            Ok(next) => next,
            Err(_) if request.operation().is_write() => {
                return Ok((Reply::Error(ProviderError::UncertainWrite), None));
            }
            Err(error) => return Err(error),
        };
        require(
            !matches!((&next, cursor), (Some(next), Some(current)) if next.value == current.value),
            HostError::InvalidResponse,
        )?;
        Ok((reply, next))
    }

    fn validate_current(&self, state: &State) -> HostResult<()> {
        require(
            state
                .organizations
                .iter()
                .any(|org| org.id == self.settings.scope.organization),
            HostError::OutOfScope,
        )?;
        require(
            state
                .plugins
                .get(&self.settings.scope.organization, &self.release.package)
                .is_some_and(|entry| {
                    entry.version == self.release.version
                        && definition_digest(&entry.definition) == self.release.definition
                        && entry.definition["kind"]
                            == crate::plugin_store::package::FINANCIAL_INTEGRATION
                        && !entry.wasm_module.is_empty()
                }),
            HostError::PackageUnavailable,
        )
    }

    fn validate_request(&self, state: &State, request: &Request) -> HostResult<()> {
        let organization = &self.settings.scope.organization;
        let catalog = Catalog::of(state);
        if let Some(query) = request.query() {
            require(
                self.settings.accounts.contains(&query.account),
                HostError::OutOfScope,
            )?;
            require(
                query.dates.from <= query.dates.through,
                HostError::InvalidRequest,
            )?;
        }
        match request {
            Request::UpsertInvoice(draft)
            | Request::UpsertCreditNote(draft)
            | Request::UpsertDividedInvoice(draft) => {
                let doc = self.accepted_invoice(state, &draft.document, &draft.document_sha256)?;
                let credit_note = draft.kind == InvoiceKind::CreditNote;
                require(
                    InvoiceKind::of(&doc.doc_type) == Some(draft.kind)
                        && match request.operation() {
                            Operation::UpsertDividedInvoice => !draft.shares.is_empty(),
                            Operation::UpsertCreditNote => credit_note && draft.shares.is_empty(),
                            _ => !credit_note && draft.shares.is_empty(),
                        }
                        // A negative credit would reach the ERP as a debt.
                        && !(credit_note && draft.total.amount.starts_with('-'))
                        && draft
                            .credited_invoice
                            .as_deref()
                            .is_none_or(|number| credit_note && valid_id(number)),
                    HostError::InvalidRequest,
                )?;
                let tags = catalog.effective(organization, &doc.tags);
                let same_currency = |money: &Money| {
                    money.currency == draft.total.currency && money.scale == draft.total.scale
                };
                require(
                    valid_key(&draft.idempotency_key)
                        && valid_id(&draft.invoice_number)
                        && draft.total.is_valid()
                        && draft
                            .subtotal
                            .iter()
                            .all(|money| money.is_valid() && same_currency(money))
                        && draft.taxes.iter().all(|tax| {
                            tax.is_valid()
                                && tax.taxable.iter().chain(&tax.amount).all(same_currency)
                        })
                        && draft
                            .payment
                            .iter()
                            .flat_map(PaymentDetails::values)
                            .all(|value| valid_id(value))
                        && draft
                            .payment
                            .iter()
                            .flat_map(|payment| &payment.iban)
                            .all(|iban| {
                                crate::payment::normalize("iban", iban).as_ref() == Some(iban)
                            })
                        && draft
                            .service_period
                            .is_none_or(|period| period.from <= period.through),
                    HostError::InvalidRequest,
                )?;
                require(
                    self.record(&draft.vendor, RecordKind::Vendor, None),
                    HostError::OutOfScope,
                )?;
                if let Some(expected) = &draft.expected {
                    require(
                        self.version(expected, RecordKind::Invoice, None),
                        HostError::OutOfScope,
                    )?;
                }
                let requested = tags.iter().map(|tag| tag.id.as_str()).collect();
                let divided = draft.shares.iter().map(|share| share.tag.clone());
                let mappings: Vec<_> = draft.tags.iter().cloned().chain(divided).collect();
                require(
                    self.mappings(catalog, &requested, &mappings),
                    HostError::OutOfScope,
                )?;
                // Whatever the caller sends, the ERP gets the shares of the invoice as it is now.
                let expected = catalog
                    .shares(organization, &doc.tags)
                    .map(|shares| shares.amounts(&draft.total, &draft.taxes));
                let same = match expected {
                    None => draft.shares.is_empty(),
                    Some(None) => false,
                    Some(Some(parts)) => {
                        parts.len() == draft.shares.len()
                            && parts.iter().zip(&draft.shares).all(|(part, share)| {
                                part.tag == share.tag.tag
                                    && part.percent == share.percent
                                    && part.total == share.total
                                    && part.taxes == share.taxes
                            })
                    }
                };
                require(same, HostError::InvalidRequest)?;
            }
            Request::LookupInvoiceWrite {
                document,
                idempotency_key,
            } => {
                require(valid_key(idempotency_key), HostError::InvalidRequest)?;
                require(self.owns(state, document), HostError::OutOfScope)?;
            }
            Request::AttachOriginal {
                document,
                document_sha256,
                idempotency_key,
                invoice,
                file_name,
            } => {
                self.accepted_invoice(state, document, document_sha256)?;
                require(
                    valid_key(idempotency_key) && valid_file_name(file_name),
                    HostError::InvalidRequest,
                )?;
                require(
                    self.record(invoice, RecordKind::Invoice, None),
                    HostError::OutOfScope,
                )?;
            }
            Request::FindInvoices {
                document,
                vendor,
                invoice_number,
            } => {
                require(valid_id(invoice_number), HostError::InvalidRequest)?;
                require(
                    self.owns(state, document)
                        && vendor
                            .as_ref()
                            .is_none_or(|record| self.record(record, RecordKind::Vendor, None)),
                    HostError::OutOfScope,
                )?;
            }
            // The BillCraft document may be gone, and its ERP record can still be checked.
            Request::ReadInvoice { invoice } => require(
                self.record(invoice, RecordKind::Invoice, None),
                HostError::OutOfScope,
            )?,
            Request::SearchRecords { kind, text } => require(
                matches!(
                    kind,
                    RecordKind::Vendor | RecordKind::TagTarget | RecordKind::BankAccount
                ) && text.len() <= 200
                    && !text.chars().any(char::is_control),
                HostError::InvalidRequest,
            )?,
            Request::ResolveVendor { vendor, candidate } => require(
                state
                    .vendors
                    .iter()
                    .any(|entry| entry.org_id == *organization && entry.id == *vendor)
                    && candidate
                        .as_ref()
                        .is_none_or(|record| self.record(record, RecordKind::Vendor, None)),
                HostError::OutOfScope,
            )?,
            Request::ResolveTags { tags, candidates } => require(
                tags.iter()
                    .all(|tag| catalog.tag(organization, tag).is_some())
                    && self.mappings(
                        catalog,
                        &tags.iter().map(String::as_str).collect(),
                        candidates,
                    ),
                HostError::OutOfScope,
            )?,
            Request::ReadChanges {
                reader, position, ..
            } => require(
                valid_id(reader) && position.as_deref().is_none_or(valid_id),
                HostError::InvalidRequest,
            )?,
            Request::ReadUpload { request, sha256 } => require(
                valid_id(request) && valid_digest(sha256),
                HostError::InvalidRequest,
            )?,
            Request::AnswerRequests { results } => require(
                results.iter().all(|result| valid_id(&result.request)),
                HostError::InvalidRequest,
            )?,
            Request::SendOverview { reader, .. } => {
                require(valid_id(reader), HostError::InvalidRequest)?;
            }
            Request::ReadVendors { vendors } => require(
                vendors.len() <= MAX_VENDORS
                    && unique(vendors.iter().map(|vendor| &vendor.id))
                    && vendors
                        .iter()
                        .all(|vendor| self.record(vendor, RecordKind::Vendor, None)),
                HostError::OutOfScope,
            )?,
            Request::UpdateVendor { expected, values } => {
                require(
                    self.version(expected, RecordKind::Vendor, None),
                    HostError::OutOfScope,
                )?;
                // Only a person in the ERP can change these there.
                require(
                    values.iban.is_none()
                        && values.bic.is_none()
                        && values.other_accounts.is_none()
                        && vendor_values(values),
                    HostError::InvalidRequest,
                )?;
            }
            _ => {}
        }
        Ok(())
    }

    fn vendor(&self, vendor: &VendorSnapshot) -> bool {
        self.version(&vendor.version, RecordKind::Vendor, None)
            && self.link(&vendor.url)
            && vendor.changed_by.as_deref().is_none_or(valid_id)
            && vendor_values(&vendor.values)
    }

    fn owns(&self, state: &State, document: &str) -> bool {
        state
            .documents
            .iter()
            .any(|doc| doc.id == document && doc.org_id == self.settings.scope.organization)
    }

    fn accepted_invoice<'a>(
        &self,
        state: &'a State,
        document: &str,
        sha256: &str,
    ) -> HostResult<&'a Document> {
        let doc = state
            .documents
            .iter()
            .find(|doc| {
                doc.id == document
                    && doc.org_id == self.settings.scope.organization
                    && doc.deleted_at.is_none()
            })
            .ok_or(HostError::OutOfScope)?;
        require(
            doc.status == DocStatus::Accepted
                && InvoiceKind::of(&doc.doc_type).is_some()
                && doc.pdf_sha256 == sha256
                && valid_digest(sha256),
            HostError::InvalidRequest,
        )?;
        Ok(doc)
    }

    /// A link that BillCraft may show. It cannot lead away from the ERP.
    fn link(&self, url: &Option<String>) -> bool {
        url.as_ref().is_none_or(|text| {
            text.len() <= 2048
                && reqwest::Url::parse(text).is_ok_and(|url| {
                    url.scheme() == "https"
                        && url.origin() == self.settings.origin.origin()
                        && url.username().is_empty()
                        && url.password().is_none()
                })
        })
    }

    fn attachment(&self, attachment: &Attachment) -> bool {
        self.record(&attachment.record, RecordKind::Attachment, None)
            && valid_digest(&attachment.sha256)
    }

    fn snapshot(&self, invoice: &InvoiceSnapshot) -> bool {
        let content = &invoice.content;
        self.version(&invoice.version, RecordKind::Invoice, None)
            && invoice.document.as_deref().is_none_or(valid_id)
            && self.link(&invoice.url)
            && invoice.attachments.iter().all(|file| self.attachment(file))
            && unique(invoice.attachments.iter().map(|file| &file.record.id))
            && content
                .vendor
                .as_ref()
                .is_none_or(|record| self.record(record, RecordKind::Vendor, None))
            && content
                .tags
                .iter()
                .all(|record| self.record(record, RecordKind::TagTarget, None))
            && unique(content.tags.iter().map(|record| &record.id))
            && content.shares.iter().all(|share| {
                share.total.is_valid() && self.record(&share.target, RecordKind::TagTarget, None)
            })
            && content.invoice_number.as_deref().is_none_or(valid_id)
            && content.credited_invoice.as_deref().is_none_or(valid_id)
            && content
                .service_period
                .is_none_or(|period| period.from <= period.through)
            && content
                .total
                .iter()
                .chain(&content.subtotal)
                .all(Money::is_valid)
            && content.taxes.iter().all(TaxLine::is_valid)
            && invoice.settlement.as_ref().is_none_or(|settlement| {
                settlement.open.is_valid()
                    && settlement.credited.is_valid()
                    && !settlement.credited.amount.starts_with('-')
                    && settlement.open.currency == settlement.credited.currency
                    && content
                        .total
                        .as_ref()
                        .is_none_or(|total| total.currency == settlement.open.currency)
            })
            && invoice.assignments.as_ref().is_none_or(|rows| {
                let own = &invoice.version.record.id;
                unique(rows.iter().map(|row| &row.record.id).chain([own]))
                    && rows.iter().all(|row| {
                        self.record(&row.record, RecordKind::Invoice, None)
                            && row.number.as_deref().is_none_or(valid_id)
                            && row.amount.is_valid()
                            && !row.amount.amount.starts_with('-')
                            && self.link(&row.url)
                            && content
                                .total
                                .as_ref()
                                .is_none_or(|total| total.currency == row.amount.currency)
                    })
            })
    }

    fn record(&self, record: &RecordId, kind: RecordKind, account: Option<&str>) -> bool {
        record.scope == self.settings.scope
            && record.kind == kind
            && record.account.as_deref() == account
            && valid_id(&record.id)
    }

    fn summary(&self, summary: &RecordSummary, kind: RecordKind) -> bool {
        self.record(&summary.record, kind, None)
            && valid_id(&summary.label)
            && summary.detail.as_deref().is_none_or(valid_id)
            && self.link(&summary.url)
    }

    fn version(&self, version: &RecordVersion, kind: RecordKind, account: Option<&str>) -> bool {
        self.record(&version.record, kind, account) && valid_id(&version.revision)
    }

    fn mappings(
        &self,
        catalog: Catalog<'_>,
        requested: &HashSet<&str>,
        mappings: &[TagMapping],
    ) -> bool {
        let mut seen = HashSet::new();
        mappings.iter().all(|mapping| {
            requested.contains(mapping.tag.as_str())
                && seen.insert(&mapping.tag)
                && self.record(&mapping.target, RecordKind::TagTarget, None)
                && catalog
                    .tag(&self.settings.scope.organization, &mapping.tag)
                    .is_some_and(|tag| {
                        catalog.group_of(tag).map(|group| &group.id) == mapping.group.as_ref()
                    })
        })
    }

    fn resolutions(
        &self,
        tags: &[String],
        candidates: &[TagMapping],
        resolutions: &[TagResolution],
    ) -> bool {
        let requested: HashSet<&str> = tags.iter().map(String::as_str).collect();
        let mut seen = HashSet::new();
        resolutions.iter().all(|resolution| {
            requested.contains(resolution.tag())
                && seen.insert(resolution.tag())
                && match resolution {
                    TagResolution::Mapped(mapped) => {
                        self.summary(&mapped.target, RecordKind::TagTarget)
                            && candidates
                                .iter()
                                .find(|candidate| candidate.tag == mapped.tag)
                                .is_none_or(|candidate| candidate.target == mapped.target.record)
                    }
                    TagResolution::Unknown { .. } => true,
                    TagResolution::Ambiguous { targets, .. } => {
                        targets.len() > 1
                            && unique(targets.iter().map(|target| &target.record.id))
                            && targets
                                .iter()
                                .all(|target| self.summary(target, RecordKind::TagTarget))
                    }
                }
        }) && seen.len() == requested.len()
    }

    fn validate_response(&self, request: &Request, reply: &Reply) -> HostResult<Option<Cursor>> {
        let Reply::Ok(data) = reply else {
            require(
                !matches!(
                    (request, reply),
                    (Request::Capabilities, Reply::Unsupported)
                ),
                HostError::InvalidResponse,
            )?;
            return Ok(None);
        };
        let mut next = None;
        let valid = match (request, data) {
            // Without lookup, an uncertain write cannot be resolved once the invoice changes.
            (Request::Capabilities, Data::Capabilities(operations)) => {
                operations.contains(&Operation::LookupInvoiceWrite)
                    || ![
                        Operation::UpsertInvoice,
                        Operation::UpsertCreditNote,
                        Operation::UpsertDividedInvoice,
                    ]
                    .iter()
                    .any(|write| operations.contains(write))
            }
            (Request::Health, Data::Health(health)) => valid_id(&health.provider_version),
            (Request::UpsertInvoice(draft), Data::UpsertInvoice(version))
            | (Request::UpsertCreditNote(draft), Data::UpsertCreditNote(version))
            | (Request::UpsertDividedInvoice(draft), Data::UpsertDividedInvoice(version)) => {
                self.version(version, RecordKind::Invoice, None)
                    && draft
                        .expected
                        .as_ref()
                        .is_none_or(|expected| expected.record == version.record)
            }
            (Request::LookupInvoiceWrite { .. }, Data::LookupInvoiceWrite(version)) => version
                .as_ref()
                .is_none_or(|version| self.version(version, RecordKind::Invoice, None)),
            (
                Request::AttachOriginal {
                    document_sha256, ..
                },
                Data::AttachOriginal(attachment),
            ) => {
                self.attachment(attachment)
                    && attachment.sha256.eq_ignore_ascii_case(document_sha256)
            }
            (
                Request::FindInvoices {
                    document,
                    vendor,
                    invoice_number,
                },
                Data::FindInvoices(matches),
            ) => {
                matches.len() <= MAX_MATCHES
                    && matches.iter().all(|found| {
                        self.snapshot(&found.invoice)
                            && match found.basis {
                                MatchBasis::Document => {
                                    found.invoice.document.as_ref() == Some(document)
                                }
                                MatchBasis::InvoiceNumber => {
                                    let content = &found.invoice.content;
                                    content.invoice_number.as_ref().is_some_and(|number| {
                                        same_invoice_number(number, invoice_number)
                                    }) && (vendor.is_none() || content.vendor == *vendor)
                                }
                            }
                    })
                    && unique(matches.iter().map(|found| &found.invoice.version.record.id))
            }
            (Request::ReadInvoice { invoice }, Data::ReadInvoice(snapshot)) => snapshot
                .as_ref()
                .is_none_or(|found| found.version.record == *invoice && self.snapshot(found)),
            (Request::SearchRecords { kind, .. }, Data::SearchRecords(page)) => {
                next = self.cursor(request, &page.next_cursor)?;
                page.items.iter().all(|item| self.summary(item, *kind))
                    && unique(page.items.iter().map(|item| &item.record.id))
            }
            (Request::ResolveVendor { candidate, .. }, Data::ResolveVendor(mapping)) => {
                mapping.as_ref().is_none_or(|found| {
                    self.summary(found, RecordKind::Vendor)
                        && candidate
                            .as_ref()
                            .is_none_or(|candidate| *candidate == found.record)
                })
            }
            (Request::ResolveTags { tags, candidates }, Data::ResolveTags(resolutions)) => {
                self.resolutions(tags, candidates, resolutions)
            }
            (Request::BookedTransactions(query), Data::BookedTransactions(page)) => {
                next = self.cursor(request, &page.next_cursor)?;
                page.items.iter().all(|item| {
                    self.bank_evidence(
                        query,
                        BankEvidence {
                            version: &item.version,
                            kind: RecordKind::BankTransaction,
                            date: item.booking_date,
                            money: &item.amount,
                            status: item.status,
                            reverses: item.reverses.as_ref(),
                            provenance: &item.provenance,
                        },
                    ) && [
                        &item.counterparty,
                        &item.counterparty_iban,
                        &item.description,
                    ]
                    .into_iter()
                    .all(|text| text.as_deref().is_none_or(valid_id))
                        && self.link(&item.url)
                }) && unique(page.items.iter().map(|item| &item.version.record.id))
            }
            (Request::ConfirmedAllocations(query), Data::ConfirmedAllocations(page)) => {
                next = self.cursor(request, &page.next_cursor)?;
                page.items.iter().all(|item| {
                    self.bank_evidence(
                        query,
                        BankEvidence {
                            version: &item.version,
                            kind: RecordKind::Allocation,
                            date: item.booking_date,
                            money: &item.bank_amount,
                            status: item.status,
                            reverses: item.reverses.as_ref(),
                            provenance: &item.provenance,
                        },
                    ) && item.invoice_amount.as_ref().is_none_or(|money| {
                        money.is_valid()
                            && money.amount.starts_with('-')
                                == item.bank_amount.amount.starts_with('-')
                    }) && self.record(&item.invoice, RecordKind::Invoice, None)
                        && self.record(
                            &item.transaction,
                            RecordKind::BankTransaction,
                            Some(&query.account),
                        )
                }) && unique(page.items.iter().map(|item| &item.version.record.id))
            }
            (Request::Coverage(query), Data::Coverage(coverage)) => self.coverage(query, coverage),
            (Request::ReadChanges { .. }, Data::ReadChanges(batch)) => self.changes(batch),
            (Request::ReadUpload { sha256, .. }, Data::ReadUpload(received)) => {
                received.eq_ignore_ascii_case(sha256)
            }
            (Request::AnswerRequests { .. }, Data::AnswerRequests(()))
            | (Request::SendOverview { .. }, Data::SendOverview(())) => true,
            (Request::ReadVendors { vendors }, Data::ReadVendors(found)) => {
                found.len() == vendors.len()
                    && unique(found.iter().map(|lookup| &lookup.requested.id))
                    && found.iter().all(|lookup| {
                        vendors.contains(&lookup.requested)
                            && lookup
                                .vendor
                                .as_ref()
                                .is_none_or(|vendor| self.vendor(vendor))
                    })
            }
            (Request::ListVendors, Data::ListVendors(page)) => {
                next = self.cursor(request, &page.next_cursor)?;
                page.items.iter().all(|vendor| self.vendor(vendor))
                    && unique(page.items.iter().map(|vendor| &vendor.version.record.id))
            }
            // The record can have another ID, because some ERPs identify a vendor by its name.
            (Request::UpdateVendor { .. }, Data::UpdateVendor(vendor)) => self.vendor(vendor),
            (Request::ListCompanies, Data::ListCompanies(found)) => {
                found.len() <= MAX_COMPANIES
                    && unique(found.iter().map(|company| &company.id))
                    && found
                        .iter()
                        .all(|company| valid_id(&company.id) && valid_id(&company.label))
            }
            _ => false,
        };
        require(valid, HostError::InvalidResponse)?;
        Ok(next)
    }

    fn changes(&self, batch: &ChangeBatch) -> bool {
        valid_id(&batch.position)
            && batch.bank_periods.len() <= MAX_CHANGES
            && batch.invoices.len() <= MAX_CHANGES
            && batch.vendors.len() <= MAX_CHANGES
            && batch.requests.len() <= MAX_CHANGES
            // An account that BillCraft does not follow is no error, and is ignored later.
            && batch
                .bank_periods
                .iter()
                .all(|period| valid_id(&period.account) && period.dates.from <= period.dates.through)
            && batch
                .invoices
                .iter()
                .all(|invoice| self.record(invoice, RecordKind::Invoice, None))
            && batch
                .vendors
                .iter()
                .all(|vendor| self.record(vendor, RecordKind::Vendor, None))
            && batch
                .requests
                .iter()
                .all(|request| valid_id(&request.id) && valid_id(&request.kind))
            && unique(batch.requests.iter().map(|request| &request.id))
    }

    fn cursor(&self, request: &Request, value: &Option<String>) -> HostResult<Option<Cursor>> {
        value
            .as_ref()
            .map(|value| {
                require(valid_id(value), HostError::InvalidResponse)?;
                Ok(Cursor {
                    scope: self.settings.scope.clone(),
                    release: self.release.clone(),
                    request: request.clone(),
                    value: value.clone(),
                })
            })
            .transpose()
    }

    fn bank_evidence(&self, query: &BankQuery, evidence: BankEvidence<'_>) -> bool {
        let account = Some(query.account.as_str());
        self.version(evidence.version, evidence.kind, account)
            && query.dates.contains(evidence.date)
            && evidence.money.is_valid()
            && valid_id(&evidence.provenance.provider_status)
            && evidence.reverses.is_none_or(|record| {
                evidence.status != BankStatus::Confirmed
                    && *record != evidence.version.record
                    && self.record(record, evidence.kind, account)
            })
    }

    fn coverage(&self, query: &BankQuery, coverage: &Coverage) -> bool {
        coverage.scope == self.settings.scope
            && coverage.account == query.account
            && coverage.intervals.iter().all(|range| {
                range.from <= range.through
                    && query.dates.contains(range.from)
                    && query.dates.contains(range.through)
            })
            && match coverage.state {
                CoverageState::Unknown => coverage.intervals.is_empty(),
                CoverageState::Partial | CoverageState::Complete => {
                    coverage.source.as_deref().is_some_and(valid_id)
                        && coverage.last_successful_at.is_some()
                        && !coverage.intervals.is_empty()
                        && (coverage.state != CoverageState::Complete
                            || coverage.intervals == [query.dates])
                }
            }
    }
}

struct BankEvidence<'a> {
    version: &'a RecordVersion,
    kind: RecordKind,
    date: chrono::NaiveDate,
    money: &'a Money,
    status: BankStatus,
    reverses: Option<&'a RecordId>,
    provenance: &'a Provenance,
}

fn unique<'a>(mut ids: impl Iterator<Item = &'a String>) -> bool {
    let mut seen = HashSet::new();
    ids.all(|id| seen.insert(id))
}

fn require(condition: bool, error: HostError) -> HostResult<()> {
    condition.then_some(()).ok_or(error)
}

/// The longest vendor detail in bytes.
const MAX_VENDOR_VALUE: usize = 2048;
/// The bank accounts of a vendor besides the main one. Together, they are one vendor detail.
pub const MAX_OTHER_ACCOUNTS: usize = 40;

/// Details without an extreme length. Everything else about them is only text.
fn vendor_values(values: &VendorValues) -> bool {
    let others = values.other_accounts.as_ref().map_or(0, Vec::len);
    others <= MAX_OTHER_ACCOUNTS && values.texts().all(|text| text.len() <= MAX_VENDOR_VALUE)
}

fn valid_id(id: &str) -> bool {
    !id.trim().is_empty() && id.len() <= 2048 && !id.chars().any(char::is_control)
}

/// Identifies the package content, because an adapter's version alone does not.
fn definition_digest(definition: &serde_json::Value) -> String {
    use sha2::{Digest, Sha256};
    crate::store::hex(&Sha256::digest(definition.to_string()))
}

/// The document's PDF, only if it is still the file that was reviewed.
async fn read_original(
    store: &Store,
    document: &str,
    sha256: &str,
) -> HostResult<transport::Original> {
    use sha2::{Digest, Sha256};
    use tokio::io::AsyncReadExt;
    let name = store
        .read(|state| {
            state
                .documents
                .iter()
                .find(|doc| doc.id == document)
                .map(|doc| doc.pdf_file.clone())
        })
        .ok_or(HostError::OutOfScope)?;
    crate::store::validate_pdf_name(&name).map_err(|_| HostError::OriginalUnavailable)?;
    let file = tokio::fs::File::open(store.pdf_path(&name))
        .await
        .map_err(|_| HostError::OriginalUnavailable)?;
    let mut bytes = Vec::new();
    file.take(MAX_ORIGINAL + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| HostError::OriginalUnavailable)?;
    require(
        bytes.len() as u64 <= MAX_ORIGINAL,
        HostError::OriginalTooLarge,
    )?;
    let digest: [u8; 32] = Sha256::digest(&bytes).into();
    require(
        crate::store::hex(&digest).eq_ignore_ascii_case(sha256),
        HostError::OriginalUnavailable,
    )?;
    Ok(transport::Original {
        bytes: bytes.into(),
        sha256: digest,
    })
}

/// Ignores only case and surrounding spaces. Punctuation can distinguish two invoices.
fn same_invoice_number(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

fn valid_file_name(name: &str) -> bool {
    valid_id(name)
        && name.len() <= 255
        && name.to_ascii_lowercase().ends_with(".pdf")
        && !name.contains(['/', '\\'])
}

fn valid_digest(digest: &str) -> bool {
    digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 128
        && key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b':' | b'.'))
}
