use super::{
    contract::{self, LookupContext, Settlement, SupplierProviderV1},
    contract_v2::*,
    host,
    query::{self, Approval, SellerEvidence},
    review, storage,
    synthetic::Adapter,
    wasm,
};
use crate::secrets::Vault;
use crate::{
    model::{new_id, PluginEntry, State},
    plugin_store::package,
    store::Store,
};
use anyhow::Result;
use chrono::{NaiveDate, Utc};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

#[derive(Serialize)]
pub struct Provider {
    id: String,
    name: String,
    package_revision: String,
    capabilities: Capabilities,
    host_capability: Option<wasm::Capability>,
    terms: Option<wasm::Terms>,
    /// When the organization accepted the terms of the installed revision.
    terms_accepted_at: Option<String>,
    /// Whether the organization can set a credential. The secret itself is never returned.
    accepts_credential: bool,
    credential_source: Option<host::CredentialSource>,
    /// A saved credential is unused because the package no longer sends it to its endpoints.
    credential_outdated: bool,
    pending_charge: bool,
    active: bool,
    monthly_limit: Option<i64>,
    /// The optional fields that the organization lets the provider send.
    approved_fields: Approval,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActivationInput {
    pub enabled: bool,
    pub package_revision: Option<String>,
    #[serde(default)]
    pub allow_transient_evidence: bool,
    /// The person confirmed the terms of the package revision in this request.
    #[serde(default)]
    pub accept_terms: bool,
    /// Optional fields that the provider may send. Leaving this out approves none.
    #[serde(default)]
    pub approved_fields: Approval,
    pub monthly_limit: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CredentialInput {
    pub package_revision: String,
    /// `null` removes the saved credential. A missing field is an error.
    #[serde(deserialize_with = "Option::deserialize")]
    pub credential: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LookupInput {
    pub provider_id: String,
    pub request_id: String,
    pub fallback_after: Option<String>,
    /// Ask the provider again instead of showing a recent result.
    #[serde(default)]
    pub refresh: bool,
    pub seller: SellerEvidence,
}

#[derive(Serialize)]
#[serde(untagged)]
pub enum LookupReply {
    Review(Box<review::Review>),
    Blocked {
        status: LookupStatus,
        reason: &'static str,
        submitted: bool,
    },
}

impl LookupReply {
    fn unavailable(reason: &'static str, submitted: bool) -> Self {
        Self::Blocked {
            status: LookupStatus::Unavailable,
            reason,
            submitted,
        }
    }
}

enum Runtime {
    Legacy(Adapter),
    Wasm(Box<wasm::Package>),
}

impl Runtime {
    fn capabilities(&self) -> Capabilities {
        match self {
            Self::Legacy(adapter) => adapter.capabilities().into(),
            Self::Wasm(package) => package.capabilities.clone(),
        }
    }

    fn contract_version(&self) -> u64 {
        match self {
            Self::Legacy(_) => contract::CONTRACT_VERSION,
            Self::Wasm(package) => package.contract_version,
        }
    }

    fn scope<'a>(&self, entry: &'a PluginEntry) -> &'a str {
        match self {
            Self::Legacy(adapter) => adapter.key(),
            Self::Wasm(_) => entry.definition["id"]
                .as_str()
                .expect("installed supplier package ID"),
        }
    }

    fn terms(&self) -> Option<&wasm::Terms> {
        match self {
            Self::Legacy(_) => None,
            Self::Wasm(package) => package.terms.as_ref(),
        }
    }

    fn credential_target(&self) -> Option<host::CredentialTarget<'_>> {
        match self {
            Self::Legacy(_) => None,
            Self::Wasm(package) => host::credential_target(
                &package.access,
                package.capabilities.policy.requires_credential,
            )
            .ok()
            .flatten(),
        }
    }

    fn credential_scope(
        &self,
        db: &Connection,
        vault: &Vault,
        entry: &PluginEntry,
        org: &str,
    ) -> Result<Option<String>, AccessError> {
        if !self.capabilities().policy.requires_credential {
            return Ok(None);
        }
        let scope = self.scope(entry);
        if let Some(target) = self.credential_target() {
            host::credential(db, vault, org, &entry.id, scope, &target)
                .map_err(|_| AccessError::Ineligible("credential_scope_required"))?;
        }
        Ok(Some(scope.to_owned()))
    }
}

impl Provider {
    fn from_package(
        entry: &PluginEntry,
        runtime: &Runtime,
        org: &str,
        db: &Connection,
        vault: &Vault,
        activation: Option<storage::Activation>,
    ) -> Result<Self, AccessError> {
        let package_revision = fingerprint(entry, runtime);
        let terms = runtime.terms().cloned();
        let terms_accepted_at = match &terms {
            Some(_) => storage::terms_accepted_at(db, org, &entry.id, &package_revision)?,
            None => None,
        };
        let active = activation.as_ref().is_some_and(|a| {
            a.fingerprint == package_revision
                && (terms.is_none() || terms_accepted_at.is_some())
                && runtime
                    .credential_scope(db, vault, entry, org)
                    .is_ok_and(|scope| scope == a.credential_scope)
        });
        let pending_charge = storage::uncertain_operation(
            db,
            &storage::Scope {
                org,
                adapter: runtime.scope(entry),
            },
        )?
        .is_some();
        let target = runtime.credential_target();
        let accepts_credential = target.is_some();
        let credential_source = target.and_then(|target| {
            host::credential(db, vault, org, &entry.id, runtime.scope(entry), &target)
                .ok()
                .map(|(_, source)| source)
        });
        Ok(Self {
            id: entry.id.clone(),
            name: entry.name.clone(),
            package_revision,
            capabilities: runtime.capabilities(),
            host_capability: match runtime {
                Runtime::Legacy(_) => None,
                Runtime::Wasm(package) => Some(package.access.clone()),
            },
            terms,
            terms_accepted_at,
            accepts_credential,
            credential_source,
            credential_outdated: credential_source != Some(host::CredentialSource::Saved)
                && storage::has_credential(db, org, &entry.id)?,
            pending_charge,
            active,
            monthly_limit: activation.as_ref().and_then(|a| a.monthly_limit),
            approved_fields: if active {
                activation.map(|a| a.approval).unwrap_or_default()
            } else {
                Approval::default()
            },
        })
    }
}

fn runtime(entry: &PluginEntry) -> Option<Runtime> {
    let def = &entry.definition;
    if def["kind"].as_str() != Some(package::SUPPLIER_PROVIDER)
        || package::validate(def, true).is_err()
    {
        return None;
    }
    if package::is_wasm_supplier(def) {
        return wasm::Package::from_definition(def).ok().map(|package| {
            Runtime::Wasm(Box::new(package.bind_module(entry.wasm_module.clone())))
        });
    }
    Adapter::from_key(def["adapter"].as_str()?).map(Runtime::Legacy)
}

fn fingerprint(entry: &PluginEntry, runtime: &Runtime) -> String {
    let encoded = match runtime {
        Runtime::Legacy(adapter) => {
            serde_json::to_vec(&(entry.updated_at, &entry.definition, adapter.revision()))
        }
        Runtime::Wasm(_) => serde_json::to_vec(&(
            entry.updated_at,
            &entry.id,
            &entry.installed_revision,
            &entry.definition,
        )),
    }
    .expect("package is JSON");
    format!("{:x}", Sha256::digest(encoded))
}

pub fn revision(entry: &PluginEntry) -> Option<String> {
    runtime(entry).map(|runtime| fingerprint(entry, &runtime))
}

/// Whether a charge of the organization still waits for its settlement through this plugin.
pub fn has_pending_charge(
    db: &Connection,
    org: &str,
    entry: &PluginEntry,
) -> rusqlite::Result<bool> {
    runtime(entry).map_or(Ok(false), |runtime| {
        storage::has_pending_charge(db, org, runtime.scope(entry))
    })
}

pub fn ensure_replaceable(store: &Store, entry: &PluginEntry) -> anyhow::Result<()> {
    if let Some(runtime) = runtime(entry) {
        anyhow::ensure!(
            !storage::has_pending_charge(
                &store.db.lock().unwrap(),
                &entry.org_id,
                runtime.scope(entry)
            )?,
            "Reconcile pending supplier charges before changing the package"
        );
        store
            .supplier_results
            .forget_activation(&entry.org_id, &entry.id);
    }
    Ok(())
}

fn organization_exists(state: &State, org: &str) -> bool {
    state.organizations.iter().any(|entry| entry.id == org)
}

pub enum AccessError {
    Missing,
    PackageChanged,
    Ineligible(&'static str),
    Storage(anyhow::Error),
}

impl From<rusqlite::Error> for AccessError {
    fn from(value: rusqlite::Error) -> Self {
        Self::Storage(value.into())
    }
}

pub fn providers(store: &Store, org: &str) -> Result<Vec<Provider>, AccessError> {
    store.read(|state| {
        if !organization_exists(state, org) {
            return Err(AccessError::Missing);
        }
        let db = store.db.lock().unwrap();
        state
            .plugins
            .of(org)
            .filter_map(|entry| runtime(entry).map(|runtime| (entry, runtime)))
            .map(|(entry, runtime)| {
                let active = storage::activation(&db, org, &entry.id)?;
                Provider::from_package(entry, &runtime, org, &db, &state.secrets.vault, active)
            })
            .collect()
    })
}

pub fn configure(
    store: &Store,
    org: &str,
    plugin: &str,
    input: ActivationInput,
) -> Result<Provider, AccessError> {
    store.read(|state| {
        let (entry, runtime) = installed(state, org, plugin)?;
        let caps = runtime.capabilities();
        let mut db = store.db.lock().unwrap();
        let activation = if input.enabled {
            let package_revision = fingerprint(entry, &runtime);
            if input.package_revision.as_deref() != Some(package_revision.as_str()) {
                return Err(AccessError::PackageChanged);
            }
            if !input.allow_transient_evidence {
                return Err(AccessError::Ineligible(
                    "Approve transient supplier evidence display",
                ));
            }
            if !input.approved_fields.is_declared_by(&caps) {
                return Err(AccessError::Ineligible(
                    "This provider does not send one of the approved fields",
                ));
            }
            if input.approved_fields.requester_vat
                && query::requester_vat(organization_vat(state, org)).is_err()
            {
                return Err(AccessError::Ineligible(
                    "Enter your VAT number with its country prefix in the organization settings first",
                ));
            }
            match caps.policy.charge {
                Some(charge)
                    if !input
                        .monthly_limit
                        .is_some_and(|limit| limit >= charge.maximum_minor) =>
                {
                    return Err(AccessError::Ineligible(
                        "Enter a monthly limit in minor currency units that covers one lookup",
                    ))
                }
                None if input.monthly_limit.is_some() => {
                    return Err(AccessError::Ineligible(
                        "This provider has no billable operations",
                    ))
                }
                _ => {}
            }
            Some(storage::Activation {
                fingerprint: package_revision,
                revision: new_id(),
                credential_scope: match runtime.credential_scope(&db, &state.secrets.vault, entry, org) {
                    Err(AccessError::Ineligible(_)) if runtime.credential_target().is_some() => {
                        return Err(AccessError::Ineligible(
                            "Save the provider's API key or access token first",
                        ))
                    }
                    scope => scope?,
                },
                monthly_limit: input.monthly_limit,
                approval: input.approved_fields,
            })
        } else {
            None
        };
        let tx = db.transaction()?;
        if let (Some(activation), Some(terms)) = (&activation, runtime.terms()) {
            let revision = &activation.fingerprint;
            if input.accept_terms {
                let terms = serde_json::to_string(terms).expect("terms are serializable");
                storage::accept_terms(&tx, org, plugin, revision, &terms, Utc::now())?;
            } else {
                // Changing the settings of an active provider does not ask again.
                let active = storage::activation(&tx, org, plugin)?
                    .is_some_and(|current| current.fingerprint == *revision);
                if !active || storage::terms_accepted_at(&tx, org, plugin, revision)?.is_none() {
                    return Err(AccessError::Ineligible(
                        "Accept the provider's service terms to activate it",
                    ));
                }
            }
        }
        storage::set_activation(&tx, org, plugin, activation.as_ref())?;
        tx.commit()?;
        store.supplier_results.forget_activation(org, plugin);
        Provider::from_package(entry, &runtime, org, &db, &state.secrets.vault, activation)
    })
}

pub fn set_credential(
    store: &Store,
    org: &str,
    plugin: &str,
    input: CredentialInput,
) -> Result<Provider, AccessError> {
    store.read(|state| {
        let (entry, runtime) = installed(state, org, plugin)?;
        // The credential is bound to the endpoints of the package the person reviewed.
        if input.package_revision != fingerprint(entry, &runtime) {
            return Err(AccessError::PackageChanged);
        }
        let target = runtime.credential_target();
        let db = store.db.lock().unwrap();
        match input.credential.as_deref().map(str::trim) {
            Some(secret) => {
                let target =
                    target.ok_or(AccessError::Ineligible("This provider needs no credential"))?;
                target.header(secret).map_err(|_| {
                    AccessError::Ineligible("Enter a valid API key or access token")
                })?;
                storage::set_credential(&db, org, plugin, &target, &state.secrets.vault, secret)
                    .map_err(AccessError::Storage)?;
            }
            None => {
                let scope = storage::Scope {
                    org,
                    adapter: runtime.scope(entry),
                };
                if storage::uncertain_operation(&db, &scope)?.is_some() {
                    return Err(AccessError::Ineligible(
                        "Reconcile the pending charge before removing the credential",
                    ));
                }
                storage::remove_credential(&db, org, plugin)?;
            }
        }
        let activation = storage::activation(&db, org, plugin)?;
        Provider::from_package(entry, &runtime, org, &db, &state.secrets.vault, activation)
    })
}

fn organization_vat<'a>(state: &'a State, org: &str) -> &'a str {
    state
        .organizations
        .iter()
        .find(|entry| entry.id == org)
        .map_or("", |entry| &entry.vat_number)
}

fn installed<'a>(
    state: &'a State,
    org: &str,
    plugin: &str,
) -> Result<(&'a PluginEntry, Runtime), AccessError> {
    if !organization_exists(state, org) {
        return Err(AccessError::Missing);
    }
    state
        .plugins
        .get(org, plugin)
        .and_then(|entry| runtime(entry).map(|runtime| (entry, runtime)))
        .ok_or(AccessError::Ineligible("provider_unavailable"))
}

fn approved(
    db: &Connection,
    vault: &Vault,
    org: &str,
    entry: &PluginEntry,
    runtime: &Runtime,
) -> Result<storage::Activation, AccessError> {
    let activation = storage::activation(db, org, &entry.id)?
        .filter(|a| a.fingerprint == fingerprint(entry, runtime))
        .ok_or(AccessError::Ineligible("provider_inactive"))?;
    // A matching revision is not enough: releases before 2.9.0 ignore terms, so they could have
    // activated this package without showing them.
    if runtime.terms().is_some()
        && storage::terms_accepted_at(db, org, &entry.id, &activation.fingerprint)?.is_none()
    {
        return Err(AccessError::Ineligible("provider_inactive"));
    }
    if runtime.credential_scope(db, vault, entry, org)? != activation.credential_scope {
        return Err(AccessError::Ineligible("credential_scope_required"));
    }
    Ok(activation)
}

fn invoice_date(
    state: &State,
    org: &str,
    doc: Option<&str>,
) -> Result<Option<NaiveDate>, AccessError> {
    let Some(doc) = doc else {
        return Ok(None);
    };
    let invoice = state
        .documents
        .iter()
        .find(|d| d.id == doc && d.org_id == org && d.deleted_at.is_none())
        .ok_or(AccessError::Missing)?;
    Ok(NaiveDate::parse_from_str(&invoice.date, "%Y-%m-%d").ok())
}

struct Ready {
    date: Option<NaiveDate>,
    entry: PluginEntry,
    runtime: Runtime,
    query: SupplierQuery,
    activation: storage::Activation,
    request_id: String,
    recent: Option<ProviderResult>,
}

/// Checks the seller of an invoice. Without an invoice, searches companies for a new vendor.
pub async fn lookup(
    store: &Arc<Store>,
    org: &str,
    doc: Option<&str>,
    input: LookupInput,
) -> Result<LookupReply, AccessError> {
    let ready = store.read(|state| {
        let date = invoice_date(state, org, doc)?;
        let (entry, runtime) = installed(state, org, &input.provider_id)?;
        let caps = runtime.capabilities();
        let db = store.db.lock().unwrap();
        let request_id = uuid::Uuid::parse_str(&input.request_id)
            .map_err(|_| AccessError::Ineligible("invalid_request_id"))?
            .to_string();
        let scope = storage::Scope {
            org,
            adapter: runtime.scope(entry),
        };
        if let Some(reason) = storage::existing_request(&db, &scope, &request_id)? {
            return Err(AccessError::Ineligible(reason));
        }
        let activation = approved(&db, &state.secrets.vault, org, entry, &runtime)?;
        let select = match doc {
            Some(_) => query::select,
            None => query::select_company,
        };
        let exact_or_name = select(
            &input.seller,
            &caps,
            &activation.approval,
            organization_vat(state, org),
        )
        .map_err(AccessError::Ineligible)?;
        let query = if let Some(proof) = &input.fallback_after {
            let doc = doc.ok_or(AccessError::Ineligible("identifier_lookup_required"))?;
            if !matches!(exact_or_name, SupplierQuery::Identifier { .. })
                || !store.supplier_fallbacks.verify(
                    proof,
                    Utc::now(),
                    [org, doc, &entry.id, &activation.revision],
                    &exact_or_name,
                )
            {
                return Err(AccessError::Ineligible("identifier_lookup_required"));
            }
            query::select_name(&input.seller, &caps).map_err(AccessError::Ineligible)?
        } else {
            exact_or_name
        };
        let recent = caps
            .policy
            .reuse_seconds
            .filter(|_| !input.refresh)
            .and_then(|_| {
                let scope = [org, &entry.id, &activation.revision];
                store.supplier_results.find(scope, &query, Utc::now())
            });
        Ok(Ready {
            recent,
            date,
            entry: entry.clone(),
            runtime,
            query,
            activation,
            request_id,
        })
    });
    let Ready {
        date,
        entry,
        runtime,
        query,
        activation,
        request_id,
        recent,
    } = match ready {
        Ok(ready) => ready,
        Err(AccessError::Ineligible(reason)) => return Ok(LookupReply::unavailable(reason, false)),
        Err(error) => return Err(error),
    };
    let shared_service = runtime.contract_version() > contract::CONTRACT_VERSION;
    let assess = |result| {
        let mut review = review::assess(&input.seller, date, &query, shared_service, result);
        review.submitted_vat_number = submitted_vat_number(&runtime, &input.seller, &query);
        review
    };
    if let Some(result) = recent {
        let mut review = assess(result);
        review.reused = true;
        return Ok(LookupReply::Review(Box::new(review)));
    }
    // Module loading can wait for a worker or be canceled. Keep that wait outside
    // the lifetime of a charge reservation.
    let module = if let Runtime::Wasm(package) = &runtime {
        let deadline = Instant::now() + Duration::from_secs(5);
        let Some(module) = load_guest(package, &entry.definition, deadline).await else {
            return Ok(LookupReply::unavailable("provider_unavailable", false));
        };
        Some(module)
    } else {
        None
    };
    let repeat_key = store
        .supplier_fallbacks
        .repeat_key(org, runtime.scope(&entry), &query);
    let operation = store.read(|state| {
        if date != invoice_date(state, org, doc)? {
            return Err(AccessError::Ineligible("invoice_changed"));
        }
        let (entry, runtime) = installed(state, org, &input.provider_id)?;
        let scope = storage::Scope {
            org,
            adapter: runtime.scope(entry),
        };
        let mut db = store.db.lock().unwrap();
        let tx = db.transaction()?;
        let current = approved(&tx, &state.secrets.vault, org, entry, &runtime)?;
        if current.revision != activation.revision || current.fingerprint != activation.fingerprint
        {
            return Err(AccessError::Ineligible("activation_changed"));
        }
        let reserved = storage::reserve(
            &tx,
            &scope,
            &request_id,
            runtime.capabilities().policy,
            &storage::Target {
                jurisdiction: query.jurisdiction(),
                repeat_key: Some(&repeat_key),
            },
            current.monthly_limit,
            Utc::now(),
        )?;
        let operation = match reserved {
            storage::Reservation::Ready(operation) => operation,
            storage::Reservation::Blocked(reason) => return Err(AccessError::Ineligible(reason)),
        };
        storage::set_operation_revision(&tx, &operation, &current.fingerprint)?;
        tx.commit()?;
        Ok(operation)
    });
    let operation = match operation {
        Ok(operation) => operation,
        Err(AccessError::Ineligible(reason)) => return Ok(LookupReply::unavailable(reason, false)),
        Err(error) => return Err(error),
    };
    let caps = runtime.capabilities();
    let policy = &caps.policy;
    let retrieved_at = Utc::now();
    let revision = activation.revision;
    let submitted = Arc::new(AtomicBool::new(false));
    let (result, settlement) = match &runtime {
        Runtime::Legacy(adapter) => {
            let context = LookupContext {
                operation_key: &operation,
                retrieved_at,
                credential: activation.credential_scope.as_deref(),
            };
            // Without version 2 fields, the query has the version 1 format.
            let query = serde_json::to_value(&query)
                .and_then(serde_json::from_value)
                .expect("a version 1 capability selects a version 1 query");
            let result = tokio::time::timeout(
                Duration::from_millis(policy.timeout_ms),
                adapter.bind(&store.db).lookup(&query, &context),
            )
            .await
            .unwrap_or_else(|_| {
                contract::ProviderResult::empty(
                    contract::LookupStatus::ServiceError,
                    Settlement::Unknown,
                )
            });
            let settlement = result.settlement;
            (result.into(), settlement)
        }
        Runtime::Wasm(package) => {
            let deadline = Instant::now() + Duration::from_millis(policy.timeout_ms);
            let input = serde_json::to_value(&query).expect("supplier query is serializable");
            let guest_input = serde_json::to_vec(
                &serde_json::json!({"query": input, "retrieved_at": retrieved_at}),
            )
            .expect("supplier query is serializable");
            let exchange = host::Call {
                store: Arc::clone(store),
                org: org.to_owned(),
                installed: entry.id.clone(),
                package: runtime.scope(&entry).to_owned(),
                package_revision: activation.fingerprint,
                activation_revision: Some(revision.clone()),
                access: package.access.clone(),
                requires_credential: policy.requires_credential,
                operation: operation.clone(),
                charge: policy.charge.as_ref().map(|charge| charge.maximum_minor),
                input: Some(input),
                deadline,
                slow: policy.is_slow(),
                submitted: Arc::clone(&submitted),
            }
            .exchange();
            let module = module.expect("approved Wasm lookup has a loaded module");
            let outcome = wasm::run(
                module,
                wasm::LOOKUP,
                guest_input,
                exchange,
                deadline,
                policy.is_slow(),
            )
            .await;
            // Local packages send nothing. Their module stands in for the service.
            if matches!(package.access, wasm::Capability::Local {}) && outcome.output.is_ok() {
                submitted.store(true, Ordering::Release);
            }
            let evidence = outcome.output.and_then(|bytes| {
                wasm::evidence(&bytes, package.contract_version, &query, retrieved_at)
            });
            let (result, fulfilled) = match evidence {
                Ok(result) => (result, true),
                // A service that is too slow is unavailable, not broken.
                Err(error) if shared_service && Instant::now() >= deadline => {
                    let mut result = guest_failure(&error);
                    result.status = LookupStatus::Unavailable;
                    (result, false)
                }
                Err(error) => (guest_failure(&error), false),
            };
            let settlement = if !outcome.called || policy.charge.is_none() {
                Settlement::Uncharged
            } else if fulfilled
                || matches!(package.access, wasm::Capability::Https { .. })
                || outcome.settlement == Settlement::Uncharged
            {
                outcome.settlement
            } else {
                Settlement::Unknown
            };
            (result, settlement)
        }
    };
    let retry_until = result.retry_after_seconds.map(|seconds| {
        Utc::now()
            .timestamp()
            .saturating_add(i64::try_from(seconds).unwrap_or(i64::MAX))
    });
    let settled = {
        let db = store.db.lock().unwrap();
        // The service counts requests from every organization together, and a version 2 package
        // says which part of it needs the pause.
        let shared = match retry_until.filter(|_| shared_service) {
            Some(until) => storage::pause(
                &db,
                runtime.scope(&entry),
                match result.retry_scope {
                    RetryScope::Jurisdiction => query.jurisdiction(),
                    RetryScope::Service => "",
                },
                until,
                Utc::now().timestamp(),
            ),
            None => Ok(()),
        };
        let counted = if result.status.is_conclusive() {
            Ok(())
        } else if submitted.load(Ordering::Acquire) {
            storage::mark_unanswered(&db, &operation)
        } else {
            storage::release_repeat(&db, &operation)
        };
        let retry_until = retry_until.filter(|_| !shared_service);
        // Settle the charge even if a limit could not be saved.
        let settled = storage::settle(&db, &operation, settlement, retry_until);
        shared.and(counted).and(settled)
    };
    let response = store.read(|state| {
        let current_date = invoice_date(state, org, doc)?;
        if date != current_date {
            return Err(AccessError::Ineligible("invoice_changed"));
        }
        let (entry, runtime) = installed(state, org, &input.provider_id)?;
        let activation = approved(
            &store.db.lock().unwrap(),
            &state.secrets.vault,
            org,
            entry,
            &runtime,
        )?;
        if activation.revision != revision {
            return Err(AccessError::Ineligible("activation_changed"));
        }
        if !settled? {
            return Ok(LookupReply::Blocked {
                status: result.status,
                reason: "charge_pending",
                submitted: true,
            });
        }
        let name_fallback = doc
            .filter(|_| {
                result.status == LookupStatus::NoResult
                    && matches!(query, SupplierQuery::Identifier { .. })
                    && caps.name_and_locality
            })
            .map(|doc| {
                store
                    .supplier_fallbacks
                    .issue(Utc::now(), [org, doc, &entry.id, &revision], &query)
            });
        if let Some(seconds) = policy.reuse_seconds {
            let scope = [org, entry.id.as_str(), revision.as_str()];
            let now = Utc::now();
            if store
                .supplier_results
                .keep(scope, &query, &result, seconds, now)
            {
                forget_later(store, seconds);
            }
        }
        let mut review = assess(result);
        review.name_fallback = name_fallback;
        Ok(LookupReply::Review(Box::new(review)))
    });
    match response {
        Err(AccessError::Ineligible(reason)) => Ok(LookupReply::unavailable(reason, true)),
        other => other,
    }
}

/// Without further lookups, nothing else would remove an expired result from memory.
fn forget_later(store: &Arc<Store>, seconds: u64) {
    let store = Arc::downgrade(store);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(seconds)).await;
        if let Some(store) = store.upgrade() {
            store.supplier_results.purge(Utc::now());
        }
    });
}

/// The printed VAT number next to the one that was sent.
fn submitted_vat_number(
    runtime: &Runtime,
    seller: &SellerEvidence,
    query: &SupplierQuery,
) -> Option<review::SubmittedVatNumber> {
    let SupplierQuery::Identifier {
        namespace, value, ..
    } = query
    else {
        return None;
    };
    let caps = runtime.capabilities();
    let is_vat = caps
        .identifiers
        .iter()
        .any(|item| item.namespace == *namespace && item.format == IdentifierFormat::Vat);
    let printed = seller.identifier.as_ref().filter(|_| is_vat)?;
    Some(review::SubmittedVatNumber {
        printed: printed.value.clone(),
        submitted: value.clone(),
    })
}

pub(super) fn guest_failure(error: &anyhow::Error) -> ProviderResult {
    if let Some(throttle) = error
        .chain()
        .find_map(|cause| cause.downcast_ref::<host::Throttled>())
    {
        let mut result = ProviderResult::empty(LookupStatus::Unavailable);
        result.retry_scope = RetryScope::Service;
        result.retry_after_seconds = Some(throttle.retry_after_seconds);
        return result;
    }
    ProviderResult::empty(LookupStatus::ServiceError)
}

async fn load_guest(
    package: &wasm::Package,
    definition: &serde_json::Value,
    deadline: Instant,
) -> Option<wasmtime::Module> {
    if let Some(module) = package.cached_module() {
        return Some(module);
    }
    let package = package.clone();
    let definition = definition.clone();
    let loaded = async move {
        let permit = wasm::VALIDATIONS.acquire().await?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            package.module(&definition)
        })
        .await?
    };
    tokio::time::timeout_at(deadline.into(), loaded)
        .await
        .ok()?
        .ok()
}

fn unloaded_guest() -> wasm::Outcome {
    wasm::Outcome {
        output: Err(anyhow::anyhow!(
            "Supplier Wasm module unavailable within deadline"
        )),
        called: false,
        settlement: Settlement::Unknown,
    }
}

pub async fn reconcile(store: &Arc<Store>, org: &str, plugin: &str) -> Result<bool, AccessError> {
    let pending = store.read(|state| {
        let (entry, runtime) = installed(state, org, plugin)?;
        let mut db = store.db.lock().unwrap();
        let tx = db.transaction()?;
        let scope = storage::Scope {
            org,
            adapter: runtime.scope(entry),
        };
        let package_revision = fingerprint(entry, &runtime);
        let policy = runtime.capabilities().policy;
        let credential = runtime.credential_scope(&tx, &state.secrets.vault, entry, org)?;
        // An explicit reconciliation authorizes a status request for an already
        // submitted operation, even if the organization deactivated lookups.
        let operation = storage::claim_reconciliation(
            &tx,
            &scope,
            &package_revision,
            Utc::now().timestamp(),
            (60 + policy.requests_per_minute - 1) / policy.requests_per_minute,
        )?;
        tx.commit()?;
        Ok::<_, AccessError>(operation.map(|operation| {
            (
                entry.clone(),
                runtime,
                credential,
                policy,
                package_revision,
                operation,
            )
        }))
    })?;
    let Some((entry, runtime, credential, policy, package_revision, operation)) = pending else {
        return Ok(false);
    };
    let settlement = match &runtime {
        Runtime::Legacy(adapter) => tokio::time::timeout(
            Duration::from_millis(policy.timeout_ms),
            adapter
                .bind(&store.db)
                .reconcile(&operation, credential.as_deref()),
        )
        .await
        .unwrap_or(Settlement::Unknown),
        Runtime::Wasm(package) => {
            let deadline = Instant::now() + Duration::from_millis(policy.timeout_ms);
            let call = host::Call {
                store: Arc::clone(store),
                org: org.to_owned(),
                installed: entry.id.clone(),
                package: runtime.scope(&entry).to_owned(),
                package_revision,
                activation_revision: None,
                access: package.access.clone(),
                requires_credential: policy.requires_credential,
                operation: operation.clone(),
                charge: policy.charge.as_ref().map(|charge| charge.maximum_minor),
                input: None,
                deadline,
                slow: policy.is_slow(),
                submitted: Default::default(),
            };
            let outcome = match load_guest(package, &entry.definition, deadline).await {
                Some(module) => {
                    wasm::run(
                        module,
                        wasm::RECONCILE,
                        b"{}".to_vec(),
                        call.clone().exchange(),
                        deadline,
                        policy.is_slow(),
                    )
                    .await
                }
                None => unloaded_guest(),
            };
            if outcome.called {
                // A failed status request can be retried on the next claim.
                outcome.settlement
            } else {
                // The guest never requested status. Give the pinned host action its
                // own budget so a missing entry point or exhausted guest cannot strand it.
                host::Call {
                    deadline: Instant::now() + Duration::from_millis(policy.timeout_ms),
                    ..call
                }
                .recover()
                .await
            }
        }
    };
    Ok(storage::settle(
        &store.db.lock().unwrap(),
        &operation,
        settlement,
        None,
    )?)
}
