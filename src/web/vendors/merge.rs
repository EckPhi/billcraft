//! Merges a duplicate into the vendor that stays. A person selects both vendors, reviews what
//! differs, and confirms. Nothing in the Inbox is accepted or exported by it.
use super::*;
use crate::financial::service;
use crate::financial::storage::{self, Place, Target};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

type Refusal = (StatusCode, Json<Value>);

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::web) enum Side {
    Keep,
    Duplicate,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::web) enum Field {
    Name,
    ContactEmail,
    Website,
    PostalAddress,
    TaxId,
    VatId,
    /// IBAN and BIC, because one without the other can be another account.
    Bank,
    Acceptance,
    /// How often invoices should arrive.
    Rhythm,
    /// Whether much higher invoices are pointed out.
    PriceNotice,
    /// How new invoices are paid if they don't say it.
    UsualPayment,
}

impl Field {
    const ALL: [Self; 11] = [
        Self::Name,
        Self::ContactEmail,
        Self::Website,
        Self::PostalAddress,
        Self::TaxId,
        Self::VatId,
        Self::Bank,
        Self::Acceptance,
        Self::Rhythm,
        Self::PriceNotice,
        Self::UsualPayment,
    ];

    fn values(self, vendor: &Vendor) -> Vec<String> {
        let profile = &vendor.profile;
        let value = match self {
            Self::Name => &vendor.name,
            Self::ContactEmail => &profile.contact_email,
            Self::Website => &profile.website,
            Self::PostalAddress => &profile.postal_address,
            Self::TaxId => &profile.tax_id,
            Self::VatId => &profile.vat_id,
            Self::Bank => return vec![profile.iban.clone(), profile.bic.clone()],
            // A choice of a person has more in it than none.
            Self::Rhythm if vendor.rhythm == Rhythm::Automatic => return vec![String::new()],
            Self::Rhythm => {
                let value = json!(vendor.rhythm);
                return vec![value.as_str().unwrap_or_default().into()];
            }
            Self::PriceNotice => {
                let off = vendor.price_notice == PriceNotice::Off;
                return vec![if off { "off".into() } else { String::new() }];
            }
            Self::UsualPayment => {
                let usual = vendor.usual_payment.map(PaymentMethod::key);
                return vec![usual.unwrap_or_default().into()];
            }
            Self::Acceptance => {
                let value = json!(vendor.acceptance);
                return vec![value.as_str().unwrap_or_default().into()];
            }
        };
        vec![value.clone()]
    }

    fn set(self, vendor: &mut Vendor, from: &Vendor) {
        let (profile, other) = (&mut vendor.profile, &from.profile);
        match self {
            Self::Name => vendor.name.clone_from(&from.name),
            Self::ContactEmail => profile.contact_email.clone_from(&other.contact_email),
            Self::Website => profile.website.clone_from(&other.website),
            Self::PostalAddress => profile.postal_address.clone_from(&other.postal_address),
            Self::TaxId => profile.tax_id.clone_from(&other.tax_id),
            Self::VatId => profile.vat_id.clone_from(&other.vat_id),
            Self::Bank => {
                profile.set_main_account(other.iban.clone(), other.bic.clone());
            }
            Self::Acceptance => vendor.acceptance = from.acceptance.clone(),
            Self::Rhythm => vendor.rhythm = from.rhythm,
            Self::PriceNotice => vendor.price_notice = from.price_notice,
            Self::UsualPayment => vendor.usual_payment = from.usual_payment,
        }
    }
}

/// A detail that differs between the vendors.
#[derive(Serialize)]
struct Difference {
    field: Field,
    keep: Vec<String>,
    duplicate: Vec<String>,
    /// The side that has everything the other one has, and more.
    fuller: Option<Side>,
}

fn differences(keep: &Vendor, duplicate: &Vendor) -> Vec<Difference> {
    let within = |some: &[String], all: &[String]| {
        let mut pairs = some.iter().zip(all);
        pairs.all(|(some, all)| some.is_empty() || some == all)
    };
    Field::ALL
        .into_iter()
        .filter_map(|field| {
            let (keep, duplicate) = (field.values(keep), field.values(duplicate));
            let fuller = match (within(&duplicate, &keep), within(&keep, &duplicate)) {
                (true, true) => return None,
                (true, false) => Some(Side::Keep),
                (false, true) => Some(Side::Duplicate),
                (false, false) => None,
            };
            Some(Difference {
                field,
                keep,
                duplicate,
                fuller,
            })
        })
        .collect()
}

/// The credit for the kept name and address. A detail that is the same at both vendors can keep the
/// credit of either. A vendor has one source, so two different ones cannot be combined.
fn register_source(
    keep: &Vendor,
    duplicate: &Vendor,
    sides: &BTreeMap<Field, Side>,
) -> Result<Option<RegisterSource>, Refusal> {
    let credits = |field, original: fn(&RegisterSource) -> &Option<String>| {
        let vendors = match sides.get(&field) {
            Some(Side::Keep) => vec![keep],
            Some(Side::Duplicate) => vec![duplicate],
            None => vec![keep, duplicate],
        };
        let sources = vendors
            .into_iter()
            .filter_map(|v| v.register_source.clone());
        sources
            .filter(|source| original(source).is_some())
            .collect::<Vec<_>>()
    };
    let mut names = credits(Field::Name, |source| &source.name);
    let mut addresses = credits(Field::PostalAddress, |source| &source.postal_address);
    if names.is_empty() || addresses.is_empty() {
        return Ok(match (names.pop(), addresses.pop()) {
            (Some(source), _) => Some(RegisterSource {
                postal_address: None,
                ..source
            }),
            (_, Some(source)) => Some(RegisterSource {
                name: None,
                ..source
            }),
            _ => None,
        });
    }
    let entry = |source: &RegisterSource| {
        let RegisterSource {
            source,
            jurisdiction,
            namespace,
            id,
            ..
        } = source.clone();
        (source, jurisdiction, namespace, id)
    };
    for name in &names {
        if let Some(address) = addresses.iter().find(|other| entry(other) == entry(name)) {
            return Ok(Some(RegisterSource {
                postal_address: address.postal_address.clone(),
                retrieved_at: name.retrieved_at.min(address.retrieved_at),
                ..name.clone()
            }));
        }
    }
    Err(bad(
        "The name and the address come from different company register entries. Keep both from the same vendor.",
    ))
}

/// Names the place in requests. Companies of different ERPs can have the same ID.
fn place_key((connection, company): &Place) -> String {
    format!("{connection}/{company}")
}

/// The vendors with their ERP records, as the person reviews them.
struct Pair {
    keep: Vendor,
    duplicate: Vendor,
    records: [BTreeMap<Place, Target>; 2],
}

impl Pair {
    fn load(
        state: &crate::model::State,
        db: &rusqlite::Connection,
        org: &str,
        keep: &str,
        duplicate: &str,
    ) -> Result<Self, Refusal> {
        if keep == duplicate {
            return Err(bad("Choose two different vendors"));
        }
        let find = |id: &str| {
            let mut vendors = state.vendors.iter();
            vendors
                .find(|vendor| vendor.id == id && vendor.org_id == org)
                .cloned()
                .ok_or_else(|| err(StatusCode::NOT_FOUND, "Vendor not found"))
        };
        let records = |id: &str| {
            storage::vendor_targets(db, org, id).map_err(|error| storage_failure(error.into()))
        };
        Ok(Self {
            keep: find(keep)?,
            duplicate: find(duplicate)?,
            records: [records(keep)?, records(duplicate)?],
        })
    }

    /// Companies in which the vendors belong to different ERP records.
    fn conflicts(&self) -> impl Iterator<Item = (&Place, &Target, &Target)> {
        let [keep, duplicate] = &self.records;
        keep.iter().filter_map(|(place, target)| {
            let other = duplicate.get(place)?;
            (other.id != target.id).then_some((place, target, other))
        })
    }

    /// Whether a company has an ERP record for only one of the vendors.
    fn completes_mapping(&self) -> bool {
        let [keep, duplicate] = &self.records;
        keep.keys().any(|place| !duplicate.contains_key(place))
            || duplicate.keys().any(|place| !keep.contains_key(place))
    }

    /// Changes with everything that the person reviews.
    fn version(&self) -> String {
        let records = self
            .records
            .each_ref()
            .map(|records| records.iter().collect::<Vec<_>>());
        let reviewed = json!([self.keep, self.duplicate, records]);
        crate::store::hex(&Sha256::digest(reviewed.to_string()))
    }
}

pub(in crate::web) async fn review(
    State(web): S,
    headers: HeaderMap,
    Path((id, duplicate)): Path<(String, String)>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    web.app.store.read(|state| {
        let db = web.app.store.db.lock().unwrap_or_else(|e| e.into_inner());
        let pair = Pair::load(state, &db, &org.id, &id, &duplicate)?;
        let docs = state.documents.iter().filter(|doc| {
            doc.org_id == org.id
                && doc.vendor_id.as_ref() == Some(&duplicate)
                && doc.deleted_at.is_none()
        });
        let pending = docs.clone().filter(|doc| doc.status == DocStatus::Pending);
        let (rules, disabled) =
            crate::rules::move_vendor(&mut state.tagging_rules.clone(), &duplicate, &id);
        let connections =
            storage::connections(&db, &org.id).map_err(|error| storage_failure(error.into()))?;
        let erp: Vec<_> = pair
            .conflicts()
            .map(|(place, keep, duplicate)| {
                let mut all = connections.iter();
                let record = all.find(|record| record.id == place.0);
                let name =
                    record.map(|record| service::plugin_name(state, &org.id, &record.package));
                json!({"key": place_key(place), "erp": name, "company": place.1,
                       "keep": keep, "duplicate": duplicate})
            })
            .collect();
        Ok(Json(json!({
            "version": pair.version(),
            "keep": view(&pair.keep), "duplicate": view(&pair.duplicate),
            "differences": differences(&pair.keep, &pair.duplicate),
            "erp": erp, "completes_mapping": pair.completes_mapping(),
            "invoices": docs.count(), "pending": pending.count(),
            "rules": rules, "disabled_rules": disabled,
        })))
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::web) struct MergeInput {
    /// From the review. If anything in it changed since, nothing is merged.
    version: String,
    #[serde(default)]
    choices: BTreeMap<Field, Side>,
    /// Which vendor's ERP record to keep, by the key from the review.
    #[serde(default)]
    erp: BTreeMap<String, Side>,
}

struct Merged {
    vendor: Vendor,
    replace: Vec<Place>,
    invoices: usize,
    rules: Vec<String>,
    disabled_rules: Vec<String>,
}

fn combined(pair: &Pair, choices: &BTreeMap<Field, Side>) -> Result<Vendor, Refusal> {
    let (keep, duplicate) = (&pair.keep, &pair.duplicate);
    let mut sides = BTreeMap::new();
    for difference in differences(keep, duplicate) {
        let field = difference.field;
        let side = choices.get(&field).copied().or(difference.fuller);
        let side = side.ok_or_else(|| bad("Choose which details to keep where the two differ"))?;
        sides.insert(field, side);
    }
    let mut vendor = keep.clone();
    for (field, side) in &sides {
        if *side == Side::Duplicate {
            field.set(&mut vendor, duplicate);
        }
    }
    // Both vendors are the same company, so all their accounts stay known for matching payments.
    for profile in [&keep.profile, &duplicate.profile] {
        let main = BankAccount {
            iban: profile.iban.clone(),
            bic: profile.bic.clone(),
        };
        for account in std::iter::once(&main).chain(&profile.other_accounts) {
            vendor.profile.add_account(account.clone());
        }
    }
    vendor.register_source = register_source(keep, duplicate, &sides)?;
    let own = [&keep.name, &duplicate.name];
    let others = own
        .into_iter()
        .chain(&keep.other_names)
        .chain(&duplicate.other_names);
    vendor.set_other_names(others.cloned().collect::<Vec<_>>());
    for (list, more) in [
        (&mut vendor.domains, &duplicate.domains),
        (&mut vendor.sender_addresses, &duplicate.sender_addresses),
    ] {
        for entry in more {
            if !list.iter().any(|known| known.eq_ignore_ascii_case(entry)) {
                list.push(entry.clone());
            }
        }
    }
    vendor.auto_accept_declined |= duplicate.auto_accept_declined;
    crate::payment::invoice::remembered::combine(&mut vendor.layouts, duplicate.layouts.clone());
    crate::mail_check::remembered::combine(
        &mut vendor.mail_decisions,
        duplicate.mail_decisions.clone(),
    );
    Ok(vendor)
}

pub(in crate::web) async fn merge(
    State(web): S,
    headers: HeaderMap,
    Path((id, duplicate)): Path<(String, String)>,
    Json(input): Json<MergeInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let change = |state: &mut crate::model::State, db: &rusqlite::Connection| {
        let pair = Pair::load(state, db, &org.id, &id, &duplicate)?;
        if pair.version() != input.version {
            return Err(err(
                StatusCode::CONFLICT,
                "The vendors changed in the meantime. Review them again.",
            ));
        }
        let mut replace = Vec::new();
        for (place, ..) in pair.conflicts() {
            match input.erp.get(&place_key(place)) {
                Some(Side::Keep) => {}
                Some(Side::Duplicate) => replace.push(place.clone()),
                None => return Err(bad("Choose which ERP record to keep")),
            }
        }
        let vendor = combined(&pair, &input.choices)?;
        let other_terms = vendor.acceptance != pair.keep.acceptance
            || !vendor.profile.ibans().eq(pair.keep.profile.ibans());
        let mut invoices = 0;
        for doc in state
            .documents
            .iter_mut()
            .filter(|doc| doc.org_id == org.id)
        {
            let moved = doc.vendor_id.as_ref() == Some(&duplicate);
            if !moved && doc.vendor_id.as_ref() != Some(&id) {
                continue;
            }
            // Auto Accept can still wait for the text of a PDF. The merge must not trigger it.
            if doc.status == DocStatus::Pending && (moved || other_terms) {
                crate::mail_check::stop_auto_accept(doc);
            }
            doc.vendor.clone_from(&vendor.name);
            if moved {
                doc.vendor_id = Some(id.clone());
                invoices += usize::from(doc.deleted_at.is_none());
            }
        }
        let (rules, disabled_rules) =
            crate::rules::move_vendor(&mut state.tagging_rules, &duplicate, &id);
        state.vendors.retain(|vendor| vendor.id != duplicate);
        if let Some(kept) = state.vendors.iter_mut().find(|vendor| vendor.id == id) {
            *kept = vendor.clone();
        }
        Ok(Merged {
            vendor,
            replace,
            invoices,
            rules,
            disabled_rules,
        })
    };
    let merged = web
        .app
        .store
        .update_documents_with(change, |db, merged| {
            storage::move_vendor(db, &org.id, &duplicate, &id, &merged.replace)?;
            Ok(())
        })
        .map_err(storage_failure)??;
    Ok(Json(json!({
        "vendor": view(&merged.vendor), "invoices": merged.invoices,
        "rules": merged.rules, "disabled_rules": merged.disabled_rules,
    })))
}

#[cfg(test)]
mod tests;
