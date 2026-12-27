//! Recent conclusive VAT results, so another invoice from the same supplier needs no new request.
//! They stay in memory and belong to one activation of one organization.
use super::contract_v2::{LookupStatus, ProviderResult, SupplierQuery};
use chrono::{DateTime, TimeDelta, Utc};
use std::sync::Mutex;

const MAX_ENTRIES: usize = 1000;

struct Entry {
    org: String,
    plugin: String,
    activation: String,
    query: SupplierQuery,
    expires_at: DateTime<Utc>,
    result: ProviderResult,
}

#[derive(Default)]
pub(crate) struct Results(Mutex<Vec<Entry>>);

impl Results {
    /// `scope` is the organization, the installed plugin and its activation revision.
    pub fn find(
        &self,
        scope: [&str; 3],
        query: &SupplierQuery,
        now: DateTime<Utc>,
    ) -> Option<ProviderResult> {
        self.purge(now);
        self.0
            .lock()
            .unwrap()
            .iter()
            .find(|entry| entry.belongs_to(scope, query))
            .map(|entry| entry.result.clone())
    }

    /// Keeps a conclusive VAT result and reports whether it did. Responses can arrive out of
    /// order, so an older lookup never replaces a newer one.
    pub fn keep(
        &self,
        scope: [&str; 3],
        query: &SupplierQuery,
        result: &ProviderResult,
        seconds: u64,
        now: DateTime<Utc>,
    ) -> bool {
        let Some(vat) = result
            .vat
            .as_ref()
            .filter(|_| result.status == LookupStatus::Checked)
        else {
            return false;
        };
        let expires_at = vat.checked_at + TimeDelta::seconds(seconds as i64);
        if expires_at <= now {
            return false;
        }
        let mut entries = self.0.lock().unwrap();
        let newer = |entry: &Entry| {
            let kept = entry.result.vat.as_ref();
            kept.is_some_and(|kept| kept.checked_at > vat.checked_at)
        };
        if entries
            .iter()
            .any(|entry| entry.belongs_to(scope, query) && newer(entry))
        {
            return false;
        }
        entries.retain(|entry| !entry.belongs_to(scope, query));
        if entries.len() >= MAX_ENTRIES {
            entries.remove(0);
        }
        let [org, plugin, activation] = scope.map(str::to_owned);
        entries.push(Entry {
            org,
            plugin,
            activation,
            query: query.clone(),
            expires_at,
            result: result.clone(),
        });
        true
    }

    pub fn purge(&self, now: DateTime<Utc>) {
        self.retain(|entry| entry.expires_at > now);
    }

    pub fn forget_organization(&self, org: &str) {
        self.retain(|entry| entry.org != org);
    }

    pub fn forget_plugin(&self, plugin: &str) {
        self.retain(|entry| entry.plugin != plugin);
    }

    pub fn forget_activation(&self, org: &str, plugin: &str) {
        self.retain(|entry| entry.org != org || entry.plugin != plugin);
    }

    fn retain(&self, keep: impl FnMut(&Entry) -> bool) {
        self.0.lock().unwrap().retain(keep);
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.0.lock().unwrap().len()
    }
}

impl Entry {
    fn belongs_to(&self, [org, plugin, activation]: [&str; 3], query: &SupplierQuery) -> bool {
        self.org == org
            && self.plugin == plugin
            && self.activation == activation
            && self.query == *query
    }
}
