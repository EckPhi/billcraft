use super::{contract::*, review, storage, synthetic::Adapter};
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
use std::time::Duration;

#[derive(Serialize)]
pub struct Provider {
    id: String,
    name: String,
    package_revision: String,
    capabilities: Capabilities,
    active: bool,
    monthly_limit: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActivationInput {
    pub enabled: bool,
    pub package_revision: Option<String>,
    #[serde(default)]
    pub allow_transient_evidence: bool,
    pub monthly_limit: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LookupInput {
    pub provider_id: String,
    pub request_id: String,
    pub fallback_after: Option<String>,
    pub seller: SellerEvidence,
}

#[derive(Serialize)]
#[serde(untagged)]
pub enum LookupReply {
    Review(review::Review),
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

impl Provider {
    fn from_package(
        entry: &PluginEntry,
        adapter: Adapter,
        activation: Option<storage::Activation>,
    ) -> Self {
        let package_revision = fingerprint(entry, adapter);
        let active = activation
            .as_ref()
            .is_some_and(|a| a.fingerprint == package_revision && credential(adapter, a).is_ok());
        Self {
            id: entry.id.clone(),
            name: entry.name.clone(),
            package_revision,
            capabilities: adapter.capabilities(),
            active,
            monthly_limit: activation.and_then(|a| a.monthly_limit),
        }
    }
}

fn adapter(entry: &PluginEntry) -> Option<Adapter> {
    let def = &entry.definition;
    if def["kind"].as_str() != Some(package::SUPPLIER_PROVIDER)
        || def["contractVersion"].as_u64() != Some(CONTRACT_VERSION)
        || package::validate(def, true).is_err()
    {
        return None;
    }
    Adapter::from_key(def["adapter"].as_str()?)
}

fn fingerprint(entry: &PluginEntry, adapter: Adapter) -> String {
    format!(
        "{:x}",
        Sha256::digest(
            serde_json::to_vec(&(entry.updated_at, &entry.definition, adapter.revision(),))
                .expect("package is JSON")
        )
    )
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
            .iter()
            .filter_map(|entry| adapter(entry).map(|adapter| (entry, adapter)))
            .map(|(entry, adapter)| {
                let active = storage::activation(&db, org, &entry.id)?;
                Ok(Provider::from_package(entry, adapter, active))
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
        let (entry, adapter) = installed(state, org, plugin)?;
        let policy = adapter.capabilities().policy;
        let activation = if input.enabled {
            let package_revision = fingerprint(entry, adapter);
            if input.package_revision.as_deref() != Some(package_revision.as_str()) {
                return Err(AccessError::PackageChanged);
            }
            if !input.allow_transient_evidence {
                return Err(AccessError::Ineligible(
                    "Approve transient supplier evidence display",
                ));
            }
            match policy.charge {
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
                // A synthetic grant is issued by the host for this organization and adapter.
                credential_scope: policy.requires_credential.then(|| adapter.key().to_owned()),
                monthly_limit: input.monthly_limit,
            })
        } else {
            None
        };
        let db = store.db.lock().unwrap();
        storage::set_activation(&db, org, plugin, activation.as_ref())?;
        Ok(Provider::from_package(entry, adapter, activation))
    })
}

fn installed<'a>(
    state: &'a State,
    org: &str,
    plugin: &str,
) -> Result<(&'a PluginEntry, Adapter), AccessError> {
    if !organization_exists(state, org) {
        return Err(AccessError::Missing);
    }
    state
        .plugins
        .iter()
        .find(|entry| entry.id == plugin)
        .and_then(|entry| adapter(entry).map(|adapter| (entry, adapter)))
        .ok_or(AccessError::Ineligible("provider_unavailable"))
}

fn credential(
    adapter: Adapter,
    activation: &storage::Activation,
) -> Result<Option<&'static str>, AccessError> {
    if !adapter.capabilities().policy.requires_credential {
        return Ok(None);
    }
    if activation.credential_scope.as_deref() == Some(adapter.key()) {
        return Ok(Some(adapter.key()));
    }
    Err(AccessError::Ineligible("credential_scope_required"))
}

fn approved(
    db: &Connection,
    org: &str,
    entry: &PluginEntry,
    adapter: Adapter,
) -> Result<(storage::Activation, Option<&'static str>), AccessError> {
    let activation = storage::activation(db, org, &entry.id)?
        .filter(|a| a.fingerprint == fingerprint(entry, adapter))
        .ok_or(AccessError::Ineligible("provider_inactive"))?;
    let credential = credential(adapter, &activation)?;
    Ok((activation, credential))
}

fn invoice_date(state: &State, org: &str, doc: &str) -> Result<Option<NaiveDate>, AccessError> {
    let invoice = state
        .documents
        .iter()
        .find(|d| d.id == doc && d.org_id == org && d.deleted_at.is_none())
        .ok_or(AccessError::Missing)?;
    Ok(NaiveDate::parse_from_str(&invoice.date, "%Y-%m-%d").ok())
}

struct Ready<'a> {
    date: Option<NaiveDate>,
    adapter: Adapter,
    query: SupplierQuery<'a>,
    revision: String,
    credential: Option<&'static str>,
    operation: String,
}

pub async fn lookup(
    store: &Store,
    org: &str,
    doc: &str,
    input: LookupInput,
) -> Result<LookupReply, AccessError> {
    let ready = store.read(|state| {
        let date = invoice_date(state, org, doc)?;
        let (entry, adapter) = installed(state, org, &input.provider_id)?;
        let caps = adapter.capabilities();
        let mut db = store.db.lock().unwrap();
        let tx = db.transaction()?;
        let request_id = uuid::Uuid::parse_str(&input.request_id)
            .map_err(|_| AccessError::Ineligible("invalid_request_id"))?
            .to_string();
        let scope = storage::Scope {
            org,
            adapter: adapter.key(),
        };
        if let Some(reason) = storage::existing_request(&tx, &scope, &request_id)? {
            return Err(AccessError::Ineligible(reason));
        }
        let (activation, credential) = approved(&tx, org, entry, adapter)?;
        let exact_or_name = select_query(&input.seller, &caps).map_err(AccessError::Ineligible)?;
        let query = if let Some(proof) = &input.fallback_after {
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
            select_name_query(&input.seller, &caps).map_err(AccessError::Ineligible)?
        } else {
            exact_or_name
        };
        let reserved = storage::reserve(
            &tx,
            &scope,
            &request_id,
            caps.policy,
            activation.monthly_limit,
            Utc::now(),
        )?;
        let operation = match reserved {
            storage::Reservation::Ready(operation) => operation,
            storage::Reservation::Blocked(reason) => return Err(AccessError::Ineligible(reason)),
        };
        tx.commit()?;
        Ok(Ready {
            date,
            adapter,
            query,
            revision: activation.revision,
            credential,
            operation,
        })
    });
    let Ready {
        date,
        adapter,
        query,
        revision,
        credential,
        operation,
    } = match ready {
        Ok(ready) => ready,
        Err(AccessError::Ineligible(reason)) => return Ok(LookupReply::unavailable(reason, false)),
        Err(error) => return Err(error),
    };
    let policy = adapter.capabilities().policy;
    let context = LookupContext {
        operation_key: &operation,
        retrieved_at: Utc::now(),
        credential,
    };
    let result = tokio::time::timeout(
        Duration::from_millis(policy.timeout_ms),
        adapter.bind(&store.db).lookup(&query, &context),
    )
    .await
    .unwrap_or_else(|_| ProviderResult::empty(LookupStatus::ServiceError, Settlement::Unknown));
    let retry_until = result.retry_after_seconds.map(|seconds| {
        Utc::now()
            .timestamp()
            .saturating_add(i64::try_from(seconds).unwrap_or(i64::MAX))
    });
    let settled = storage::settle(
        &store.db.lock().unwrap(),
        &operation,
        result.settlement,
        retry_until,
    );
    let response = store.read(|state| {
        let current_date = invoice_date(state, org, doc)?;
        if date != current_date {
            return Err(AccessError::Ineligible("invoice_changed"));
        }
        let (entry, adapter) = installed(state, org, &input.provider_id)?;
        let (activation, _) = approved(&store.db.lock().unwrap(), org, entry, adapter)?;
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
        let name_fallback = (result.status == LookupStatus::NoResult
            && matches!(query, SupplierQuery::Identifier { .. })
            && adapter.capabilities().name_and_locality)
            .then(|| {
                store
                    .supplier_fallbacks
                    .issue(Utc::now(), [org, doc, &entry.id, &revision], &query)
            });
        let mut review = review::assess(&input.seller, date, result);
        review.name_fallback = name_fallback;
        Ok(LookupReply::Review(review))
    });
    match response {
        Err(AccessError::Ineligible(reason)) => Ok(LookupReply::unavailable(reason, true)),
        other => other,
    }
}

pub async fn reconcile(store: &Store, org: &str, plugin: &str) -> Result<bool, AccessError> {
    let (adapter, credential, operation) = store.read(|state| {
        let (entry, adapter) = installed(state, org, plugin)?;
        let db = store.db.lock().unwrap();
        let (_, credential) = approved(&db, org, entry, adapter)?;
        let scope = storage::Scope {
            org,
            adapter: adapter.key(),
        };
        let operation = storage::uncertain_operation(&db, &scope)?;
        Ok::<_, AccessError>((adapter, credential, operation))
    })?;
    let Some(operation) = operation else {
        return Ok(false);
    };
    let settlement = tokio::time::timeout(
        Duration::from_millis(adapter.capabilities().policy.timeout_ms),
        adapter.bind(&store.db).reconcile(&operation, credential),
    )
    .await
    .unwrap_or(Settlement::Unknown);
    Ok(storage::settle(
        &store.db.lock().unwrap(),
        &operation,
        settlement,
        None,
    )?)
}
