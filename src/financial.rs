//! Versioned financial provider boundary. Connection settings and credentials are owned by
//! the caller. The invoice transfer and booking import workflows will use this host.
pub mod contract;
pub mod transport;
pub(crate) mod wasm;

use self::contract::*;
use crate::{
    model::{DocStatus, State},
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
}

pub type HostResult<T> = Result<T, HostError>;

/// Only returned by BillCraft, never decoded from guest output or supplied directly by a client.
#[derive(Clone, Debug)]
pub struct Cursor {
    scope: Scope,
    release: AdapterRelease,
    operation: Operation,
    query: BankQuery,
    value: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct AdapterRelease {
    package: String,
    version: String,
    digest: String,
}

pub struct Connection {
    settings: ConnectionSettings,
    exchange: Arc<dyn Exchange>,
    adapter: wasmtime::Module,
    release: AdapterRelease,
}

impl Connection {
    pub fn open_https(
        store: &Store,
        settings: ConnectionSettings,
        origin: &reqwest::Url,
        endpoints: Vec<transport::Endpoint>,
    ) -> HostResult<Self> {
        Self::open(store, settings, || {
            Ok(Arc::new(transport::Https::new(origin, endpoints)?))
        })
    }

    pub fn open(
        store: &Store,
        settings: ConnectionSettings,
        exchange: impl FnOnce() -> anyhow::Result<Arc<dyn Exchange>>,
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
                .iter()
                .find(|entry| {
                    entry.id == settings.package
                        && entry.definition["kind"]
                            == crate::plugin_store::package::FINANCIAL_INTEGRATION
                })
                .cloned()
                .ok_or(HostError::PackageUnavailable)
        })?;
        crate::plugin_store::package::validate(&plugin.definition, true)
            .map_err(|_| HostError::PackageUnavailable)?;
        let adapter = wasm::module(&plugin.definition, &plugin.wasm_module)
            .map_err(|_| HostError::PackageUnavailable)?;
        let installed_digest =
            crate::plugin_store::wasm_archive::manifest_digest(&plugin.definition)
                .map_err(|_| HostError::PackageUnavailable)?
                .to_owned();
        let release = AdapterRelease {
            package: plugin.id,
            version: plugin.version,
            digest: installed_digest,
        };
        Ok(Self {
            settings,
            exchange: exchange().map_err(|_| HostError::PackageUnavailable)?,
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
                    && cursor.operation == request.operation()
                    && request.query() == Some(&cursor.query),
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
        let reply = wasm::execute(self.adapter.clone(), self.exchange.clone(), invocation).await;
        let next = match store.read(|state| {
            self.validate_current(state)?;
            if matches!(request, Request::LookupInvoiceWrite { .. }) {
                self.validate_request(state, &request)?;
            }
            self.validate_response(state, &request, &reply)
        }) {
            Ok(next) => next,
            Err(_) if request.operation() == Operation::UpsertInvoice => {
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
            state.plugins.iter().any(|entry| {
                entry.id == self.release.package
                    && entry.version == self.release.version
                    && entry.definition["wasm"]["sha256"] == self.release.digest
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
            Request::UpsertInvoice(draft) => {
                let doc = state
                    .documents
                    .iter()
                    .find(|doc| {
                        doc.id == draft.document
                            && doc.org_id == *organization
                            && doc.deleted_at.is_none()
                    })
                    .ok_or(HostError::OutOfScope)?;
                let tags = catalog.effective(organization, &doc.tags);
                require(
                    doc.status == DocStatus::Accepted
                        && doc.doc_type == "invoice"
                        && doc.pdf_sha256 == draft.document_sha256
                        && valid_digest(&draft.document_sha256)
                        && valid_key(&draft.idempotency_key)
                        && valid_id(&draft.invoice_number)
                        && draft.total.is_valid()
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
                require(
                    self.mappings(catalog, &requested, &draft.tags),
                    HostError::OutOfScope,
                )?;
            }
            Request::LookupInvoiceWrite {
                document,
                idempotency_key,
            } => {
                require(valid_key(idempotency_key), HostError::InvalidRequest)?;
                require(
                    state
                        .documents
                        .iter()
                        .any(|doc| doc.id == *document && doc.org_id == *organization),
                    HostError::OutOfScope,
                )?;
            }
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
            _ => {}
        }
        Ok(())
    }

    fn record(&self, record: &RecordId, kind: RecordKind, account: Option<&str>) -> bool {
        record.scope == self.settings.scope
            && record.kind == kind
            && record.account.as_deref() == account
            && valid_id(&record.id)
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
        catalog: Catalog<'_>,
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
                    TagResolution::Mapped(mapping) => {
                        self.mappings(catalog, &requested, std::slice::from_ref(mapping))
                            && candidates
                                .iter()
                                .find(|candidate| candidate.tag == mapping.tag)
                                .is_none_or(|candidate| candidate == mapping)
                    }
                    TagResolution::Unknown { .. } => true,
                    TagResolution::Ambiguous { targets, .. } => {
                        targets.len() > 1
                            && unique(targets.iter().map(|target| &target.id))
                            && targets
                                .iter()
                                .all(|target| self.record(target, RecordKind::TagTarget, None))
                    }
                }
        }) && seen.len() == requested.len()
    }

    fn validate_response(
        &self,
        state: &State,
        request: &Request,
        reply: &Reply,
    ) -> HostResult<Option<Cursor>> {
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
                !operations.contains(&Operation::UpsertInvoice)
                    || operations.contains(&Operation::LookupInvoiceWrite)
            }
            (Request::Health, Data::Health(health)) => valid_id(&health.provider_version),
            (Request::UpsertInvoice(draft), Data::UpsertInvoice(version)) => {
                self.version(version, RecordKind::Invoice, None)
                    && draft
                        .expected
                        .as_ref()
                        .is_none_or(|expected| expected.record == version.record)
            }
            (Request::LookupInvoiceWrite { .. }, Data::LookupInvoiceWrite(version)) => version
                .as_ref()
                .is_none_or(|version| self.version(version, RecordKind::Invoice, None)),
            (Request::ResolveVendor { candidate, .. }, Data::ResolveVendor(mapping)) => {
                mapping.as_ref().is_none_or(|record| {
                    self.record(record, RecordKind::Vendor, None)
                        && candidate
                            .as_ref()
                            .is_none_or(|candidate| candidate == record)
                })
            }
            (Request::ResolveTags { tags, candidates }, Data::ResolveTags(resolutions)) => {
                self.resolutions(Catalog::of(state), tags, candidates, resolutions)
            }
            (Request::BookedTransactions(query), Data::BookedTransactions(page)) => {
                next = self.cursor(request, query, &page.next_cursor)?;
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
                    )
                }) && unique(page.items.iter().map(|item| &item.version.record.id))
            }
            (Request::ConfirmedAllocations(query), Data::ConfirmedAllocations(page)) => {
                next = self.cursor(request, query, &page.next_cursor)?;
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
                    ) && item.invoice_amount.as_ref().is_none_or(Money::is_valid)
                        && self.record(&item.invoice, RecordKind::Invoice, None)
                        && self.record(
                            &item.transaction,
                            RecordKind::BankTransaction,
                            Some(&query.account),
                        )
                }) && unique(page.items.iter().map(|item| &item.version.record.id))
            }
            (Request::Coverage(query), Data::Coverage(coverage)) => self.coverage(query, coverage),
            _ => false,
        };
        require(valid, HostError::InvalidResponse)?;
        Ok(next)
    }

    fn cursor(
        &self,
        request: &Request,
        query: &BankQuery,
        value: &Option<String>,
    ) -> HostResult<Option<Cursor>> {
        value
            .as_ref()
            .map(|value| {
                require(valid_id(value), HostError::InvalidResponse)?;
                Ok(Cursor {
                    scope: self.settings.scope.clone(),
                    release: self.release.clone(),
                    operation: request.operation(),
                    query: query.clone(),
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

fn valid_id(id: &str) -> bool {
    !id.trim().is_empty() && id.len() <= 2048 && !id.chars().any(char::is_control)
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
