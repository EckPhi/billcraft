use super::contract::*;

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

    pub fn capabilities(&self) -> Capabilities {
        match self {
            Self::Trade => Capabilities {
                jurisdiction: "AT".into(),
                identifiers: vec![IdentifierCapability {
                    namespace: "synthetic-trade".into(),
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
                jurisdiction: "AT".into(),
                identifiers: vec![
                    IdentifierCapability {
                        namespace: "synthetic-company".into(),
                        requires_holder: false,
                    },
                    IdentifierCapability {
                        namespace: "synthetic-vat".into(),
                        requires_holder: false,
                    },
                ],
                name_and_locality: true,
                policy: Policy {
                    timeout_ms: 100,
                    requests_per_minute: 10,
                    retention: Retention::Transient,
                    charge: Some(Charge {
                        currency: "EUR".into(),
                        maximum_minor: 2,
                    }),
                    requires_credential: true,
                },
            },
        }
    }

    pub(super) fn response(
        &self,
        query: &SupplierQuery,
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
                    value,
                    holder: Some(holder),
                    ..
                },
            ) if value == "0012" && holder.eq_ignore_ascii_case("Example Trade GmbH") => {
                add("0012", "Example Trade GmbH");
            }
            (
                Self::Company,
                SupplierQuery::Identifier {
                    namespace, value, ..
                },
            ) if namespace == "synthetic-company" && value == "0017" => {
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
                    namespace, value, ..
                },
            ) if namespace == "synthetic-vat" => {
                let registration = Record {
                    source: "Synthetic company register".into(),
                    jurisdiction: "AT".into(),
                    namespace: "synthetic-vat".into(),
                    id: value.clone(),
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
                        value: value.clone(),
                        origin: Origin::Echoed,
                        provenance: registration.clone(),
                        retrieved_at: context.retrieved_at,
                        effective_from: None,
                        effective_to: None,
                        retention: Retention::Transient,
                    }],
                    registration,
                    checked_at: context.retrieved_at,
                    request_reference: (!context.operation_key.is_empty())
                        .then(|| context.operation_key.to_owned()),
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
            source: source.into(),
            namespace: self.key().into(),
            jurisdiction: "AT".into(),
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
            registered_holder: None,
            observations,
            record,
        }
    }
}
