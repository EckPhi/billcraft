use super::contract::*;
use rusqlite::{params, Connection, OptionalExtension};
use std::sync::Mutex;

#[derive(Clone, Copy)]
pub enum Adapter {
    Trade,
    Company,
}

impl Adapter {
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "synthetic-trade" => Some(Self::Trade),
            "synthetic-company" => Some(Self::Company),
            _ => None,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Trade => "synthetic-trade",
            Self::Company => "synthetic-company",
        }
    }

    pub fn revision(self) -> u64 {
        1
    }

    pub fn bind(self, receipts: &Mutex<Connection>) -> SyntheticProvider<'_> {
        SyntheticProvider {
            adapter: self,
            receipts,
        }
    }

    pub fn capabilities(&self) -> Capabilities {
        match self {
            Self::Trade => Capabilities {
                jurisdiction: "AT",
                identifiers: &[IdentifierCapability {
                    namespace: "synthetic-trade",
                    requires_holder: true,
                }],
                name_and_locality: false,
                policy: Policy {
                    timeout_ms: 100,
                    requests_per_minute: 10,
                    retention: Retention::Transient,
                    charge: None,
                    requires_credential: false,
                },
            },
            Self::Company => Capabilities {
                jurisdiction: "AT",
                identifiers: &[
                    IdentifierCapability {
                        namespace: "synthetic-company",
                        requires_holder: false,
                    },
                    IdentifierCapability {
                        namespace: "synthetic-vat",
                        requires_holder: false,
                    },
                ],
                name_and_locality: true,
                policy: Policy {
                    timeout_ms: 100,
                    requests_per_minute: 10,
                    retention: Retention::Transient,
                    charge: Some(Charge {
                        currency: "EUR",
                        maximum_minor: 2,
                    }),
                    requires_credential: true,
                },
            },
        }
    }

    pub(super) fn response(
        &self,
        query: &SupplierQuery<'_>,
        context: &LookupContext<'_>,
        settlement: Settlement,
    ) -> ProviderResult {
        use LookupStatus::*;
        let mut result = ProviderResult::empty(NoResult, settlement);
        let mut add = |id, name| result.candidates.push(self.candidate(context, id, name));
        match (*self, query) {
            (
                Self::Trade,
                SupplierQuery::Identifier {
                    value: "0012",
                    holder: Some(holder),
                    ..
                },
            ) if holder.eq_ignore_ascii_case("Example Trade GmbH") => {
                add("0012", "Example Trade GmbH");
            }
            (
                Self::Company,
                SupplierQuery::Identifier {
                    namespace: "synthetic-company",
                    value: "0017",
                    ..
                },
            ) => {
                add("0017", "Example Register GmbH");
            }
            (Self::Company, SupplierQuery::NameLocation { name, locality, .. })
                if name.eq_ignore_ascii_case("Example Register GmbH")
                    && locality.eq_ignore_ascii_case("Linz") =>
            {
                add("0017", "Example Register GmbH");
                add("0018", "Example Register Services GmbH");
            }
            (
                Self::Company,
                SupplierQuery::Identifier {
                    namespace: "synthetic-vat",
                    value,
                    ..
                },
            ) => {
                let registration = Record {
                    source: "Synthetic company register",
                    jurisdiction: "AT",
                    namespace: "synthetic-vat",
                    id: (*value).to_owned(),
                    kind: RecordKind::VatRegistration,
                };
                result.vat = Some(VatCheck {
                    validity: if *value == "ATU00000017" {
                        VatValidity::Valid
                    } else {
                        VatValidity::Invalid
                    },
                    respondent_observations: vec![Observation {
                        field: Field::Identifier,
                        value: (*value).to_owned(),
                        origin: Origin::Echoed,
                        provenance: registration.clone(),
                        retrieved_at: context.retrieved_at,
                        effective_from: None,
                        effective_to: None,
                        retention: Retention::Transient,
                    }],
                    registration,
                    checked_at: context.retrieved_at,
                    request_reference: Some(context.operation_key.to_owned()),
                    retention: Retention::Transient,
                });
            }
            _ => {}
        }
        result.status = match result.candidates.len() {
            0 if result.vat.is_some() => Checked,
            0 => NoResult,
            1 => Candidates,
            _ => Ambiguous,
        };
        result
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

    async fn lookup(
        &self,
        query: &SupplierQuery<'_>,
        context: &LookupContext<'_>,
    ) -> ProviderResult {
        use LookupStatus::*;
        use Settlement::*;
        let value = match query {
            SupplierQuery::Identifier { value, .. } => *value,
            SupplierQuery::NameLocation { name, .. } => *name,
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

impl Adapter {
    fn candidate(self, context: &LookupContext<'_>, id: &str, legal_name: &str) -> Candidate {
        let (source, kind, location, location_value) = match self {
            Self::Trade => (
                "Synthetic trade register",
                RecordKind::TradeRegistration,
                Field::TradeLocation,
                "Workshop Lane 3, Linz",
            ),
            Self::Company => (
                "Synthetic company register",
                RecordKind::LegalEntity,
                Field::Branch,
                "Branch Street 2, Linz",
            ),
        };
        let record = Record {
            source,
            namespace: self.key(),
            jurisdiction: "AT",
            id: id.into(),
            kind,
        };
        let observation = |field, value: &str, origin| Observation {
            field,
            value: value.into(),
            origin,
            provenance: record.clone(),
            retrieved_at: context.retrieved_at,
            effective_from: None,
            effective_to: None,
            retention: Retention::Transient,
        };
        let mut observations = vec![
            observation(Field::LegalName, legal_name, Origin::Returned),
            observation(location, location_value, Origin::Returned),
            observation(Field::Identifier, id, Origin::Returned),
        ];
        if matches!(self, Self::Company) {
            observations.push(observation(
                Field::RegisteredOffice,
                "Example Street 1",
                Origin::Returned,
            ));
            observations.push(observation(Field::TradingName, "Example", Origin::Returned));
        }
        Candidate {
            observations,
            record,
        }
    }
}
