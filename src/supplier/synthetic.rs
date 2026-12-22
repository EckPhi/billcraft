use super::contract::*;
use rusqlite::{params, Connection, OptionalExtension};
use std::sync::Mutex;

pub use super::synthetic_data::Adapter;

impl Adapter {
    pub fn bind(self, receipts: &Mutex<Connection>) -> SyntheticProvider<'_> {
        SyntheticProvider {
            adapter: self,
            receipts,
        }
    }
}

pub struct SyntheticProvider<'a> {
    adapter: Adapter,
    receipts: &'a Mutex<Connection>,
}

impl SupplierProviderV1 for SyntheticProvider<'_> {
    fn capabilities(&self) -> Capabilities {
        self.adapter.capabilities()
    }

    async fn lookup(&self, query: &SupplierQuery, context: &LookupContext<'_>) -> ProviderResult {
        use LookupStatus::*;
        use Settlement::*;
        let value = match query {
            SupplierQuery::Identifier { value, .. } => value.as_str(),
            SupplierQuery::NameLocation { name, .. } => name.as_str(),
        };
        let charge = self.capabilities().policy.charge;
        if charge.is_some() && context.credential != Some(self.adapter.key()) {
            return ProviderResult::empty(Unavailable, Uncharged);
        }
        match value {
            "OUTAGE" => {
                let mut result = ProviderResult::empty(Unavailable, Uncharged);
                result.retry_after_seconds = Some(60);
                return result;
            }
            "ERROR" => return ProviderResult::empty(ServiceError, Uncharged),
            _ => {}
        }
        let settlement = if let Some(charge) = charge {
            // Records the simulated provider's actual decision before it responds (or times out).
            let recorded = self.receipts.lock().unwrap().execute(
                "INSERT INTO synthetic_supplier_receipts
                 SELECT ?1, ?2 WHERE EXISTS(SELECT 1 FROM supplier_operations
                 WHERE operation_key=?1 AND state='in_flight')",
                params![context.operation_key, charge.maximum_minor],
            );
            if !matches!(recorded, Ok(1)) {
                return ProviderResult::empty(ServiceError, Unknown);
            }
            Charged(charge.maximum_minor)
        } else {
            Uncharged
        };
        if value == "TIMEOUT" {
            return std::future::pending().await;
        }
        self.adapter.response(query, context, settlement)
    }

    async fn reconcile(&self, operation_key: &str, credential: Option<&str>) -> Settlement {
        if credential != Some(self.adapter.key()) {
            return Settlement::Unknown;
        }
        let receipt = self
            .receipts
            .lock()
            .unwrap()
            .query_row(
                "SELECT charged FROM synthetic_supplier_receipts WHERE operation_key=?1",
                [operation_key],
                |r| r.get(0),
            )
            .optional();
        match receipt {
            Ok(Some(amount)) => Settlement::Charged(amount),
            Ok(None) => Settlement::Uncharged,
            Err(_) => Settlement::Unknown,
        }
    }
}
