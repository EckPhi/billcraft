use super::*;
use crate::auto_accept::{self, Hold, Outcome};
use crate::financial::MAX_OTHER_ACCOUNTS;
use crate::invoice_details::PaymentMethod;
use crate::mail_check::remembered::check_again;
use crate::missing_invoices::Rhythm;
use crate::model::{BankAccount, RegisterSource};
use crate::price_notice::PriceNotice;

pub(super) mod merge;

/// A vendor as the API returns it. `register_source.changed` names the details that were edited
/// after the lookup.
fn view(vendor: &Vendor) -> Value {
    let mut value = json!(vendor);
    if vendor.register_source.is_some() {
        value["register_source"]["changed"] = json!(vendor.changed_register_fields());
    }
    let layouts = value.get_mut("layouts").and_then(Value::as_array_mut);
    for layout in layouts.into_iter().flatten() {
        // Only needed to recognize the next invoice.
        layout.as_object_mut().map(|layout| layout.remove("fixed"));
    }
    value
}

pub(super) async fn list(
    State(web): S,
    headers: HeaderMap,
    credential: Option<Extension<Credential>>,
) -> ApiResult {
    let org = org_of(&web, &headers)?;
    Ok(Json(web.app.store.read(|s| {
        // Programs can't turn Auto Accept on, so they get no offer.
        let offers = match &credential {
            Some(_) => Default::default(),
            None => auto_accept::offer::offers(s, &org.id),
        };
        json!(s
            .vendors
            .iter()
            .filter(|vendor| vendor.org_id == org.id)
            .map(|vendor| {
                let mut value = view_for(&credential, vendor);
                if offers.contains_key(vendor.id.as_str()) {
                    value["auto_accept_offer"] = true.into();
                }
                value
            })
            .collect::<Vec<_>>())
    })))
}

#[derive(Deserialize, Default)]
pub(super) struct VendorInput {
    name: Option<String>,
    other_names: Option<Vec<String>>,
    contact_email: Option<String>,
    website: Option<String>,
    postal_address: Option<String>,
    tax_id: Option<String>,
    vat_id: Option<String>,
    iban: Option<String>,
    bic: Option<String>,
    other_accounts: Option<Vec<BankAccount>>,
    domains: Option<Vec<String>>,
    sender_addresses: Option<Vec<String>>,
    rhythm: Option<Rhythm>,
    price_notice: Option<PriceNotice>,
    /// Empty for none.
    usual_payment: Option<String>,
    /// "Not now" in the offer to turn on Auto Accept.
    auto_accept_declined: Option<bool>,
}

impl VendorInput {
    fn apply(
        self,
        vendor: &mut Vendor,
        others: &[Vendor],
    ) -> Result<(), (StatusCode, Json<Value>)> {
        if let Some(name) = self.name {
            vendor.name = name.trim().into();
        }
        if vendor.name.is_empty() {
            return Err(bad("Enter a vendor name"));
        }
        let other_names = self.other_names;
        let other_names = other_names.unwrap_or_else(|| std::mem::take(&mut vendor.other_names));
        vendor.set_other_names(other_names);
        for (field, input) in [
            (&mut vendor.profile.contact_email, self.contact_email),
            (&mut vendor.profile.website, self.website),
            (&mut vendor.profile.postal_address, self.postal_address),
            (&mut vendor.profile.tax_id, self.tax_id),
            (&mut vendor.profile.vat_id, self.vat_id),
            (&mut vendor.profile.bic, self.bic),
        ] {
            if let Some(input) = input {
                *field = input.trim().into();
            }
        }
        if let Some(iban) = self.iban {
            vendor.profile.iban = if iban.trim().is_empty() {
                String::new()
            } else {
                crate::payment::normalize("iban", &iban).ok_or_else(|| bad("Enter a valid IBAN"))?
            };
        }
        if let Some(accounts) = self.other_accounts {
            if accounts.len() > MAX_OTHER_ACCOUNTS {
                return Err(bad(format!(
                    "A vendor can have up to {MAX_OTHER_ACCOUNTS} other bank accounts"
                )));
            }
            vendor.profile.other_accounts = accounts
                .into_iter()
                .map(|BankAccount { iban, bic }| {
                    let valid = crate::payment::normalize("iban", &iban)
                        .ok_or_else(|| bad(format!("{} is not a valid IBAN", iban.trim())))?;
                    let bic = bic.trim().to_ascii_uppercase();
                    if !bic.is_empty() && crate::payment::normalize("bic", &bic).is_none() {
                        return Err(bad(format!("{bic} is not a valid BIC")));
                    }
                    Ok(BankAccount { iban: valid, bic })
                })
                .collect::<Result<_, _>>()?;
        }
        vendor.profile.settle_accounts();
        if let Some(domains) = self.domains {
            vendor.domains = domains
                .iter()
                .map(|domain| domain.trim().to_ascii_lowercase())
                .filter(|domain| !domain.is_empty())
                .collect();
        }
        if let Some(addresses) = self.sender_addresses {
            let mut normalized = Vec::new();
            for entry in addresses {
                let address = crate::email::sender_address(&entry)
                    .ok_or_else(|| bad("Enter a valid sender email address"))?;
                if !vendor.sender_addresses.contains(&address)
                    && others.iter().any(|other| {
                        other.org_id == vendor.org_id
                            && other.id != vendor.id
                            && other
                                .sender_addresses
                                .iter()
                                .any(|entry| entry.eq_ignore_ascii_case(&address))
                    })
                {
                    return Err(err(
                        StatusCode::CONFLICT,
                        format!("{address} is already assigned to another vendor"),
                    ));
                }
                if !normalized.contains(&address) {
                    normalized.push(address);
                }
            }
            vendor.sender_addresses = normalized;
        }
        if let Some(rhythm) = self.rhythm {
            vendor.rhythm = rhythm;
        }
        if let Some(notice) = self.price_notice {
            vendor.price_notice = notice;
        }
        if let Some(usual) = self.usual_payment {
            vendor.usual_payment = match usual.trim() {
                "" => None,
                usual => {
                    Some(PaymentMethod::of(usual).ok_or_else(|| bad("Unknown payment method"))?)
                }
            };
        }
        if let Some(declined) = self.auto_accept_declined {
            vendor.auto_accept_declined = declined;
        }
        vendor.settle_register_source();
        Ok(())
    }

    fn create(
        self,
        org_id: &str,
        register_source: Option<RegisterSource>,
        state: &mut crate::model::State,
    ) -> Result<Vendor, (StatusCode, Json<Value>)> {
        if !state.organizations.iter().any(|org| org.id == org_id) {
            return Err(err(StatusCode::NOT_FOUND, "Unknown organization"));
        }
        let mut vendor = Vendor::new(org_id, "");
        vendor.register_source = register_source;
        self.apply(&mut vendor, &state.vendors)?;
        state.vendors.push(vendor.clone());
        Ok(vendor)
    }
}

/// Someone who could change an account or what is accepted without review could redirect payments,
/// so automation never may.
fn automation_may(
    credential: &Option<Extension<Credential>>,
    input: &VendorInput,
) -> Result<(), (StatusCode, Json<Value>)> {
    if credential.is_none() {
        return Ok(());
    }
    if input.iban.is_some() || input.bic.is_some() || input.other_accounts.is_some() {
        return Err(people_only("bank details"));
    }
    if input.domains.is_some()
        || input.sender_addresses.is_some()
        || input.rhythm.is_some()
        || input.price_notice.is_some()
        || input.auto_accept_declined.is_some()
    {
        return Err(people_only("how invoices of a vendor are checked"));
    }
    Ok(())
}

/// Automation does not see the accounts of a vendor.
fn view_for(credential: &Option<Extension<Credential>>, vendor: &Vendor) -> Value {
    let mut value = view(vendor);
    if let (Some(_), Some(fields)) = (credential, value.as_object_mut()) {
        fields.remove("iban");
        fields.remove("bic");
        fields.remove("other_accounts");
        fields.remove("layouts");
    }
    value
}

#[derive(Deserialize)]
pub(super) struct NewVendor {
    #[serde(flatten)]
    profile: VendorInput,
    register_source: Option<RegisterSource>,
}

/// Applies the limits for provider results, because the source comes back through the client.
fn valid_source(source: &RegisterSource) -> bool {
    let within = |text: &str, limit: usize| !text.trim().is_empty() && text.len() <= limit;
    [
        &source.source,
        &source.jurisdiction,
        &source.namespace,
        &source.id,
    ]
    .into_iter()
    .all(|text| within(text, 300))
        && [&source.name, &source.postal_address]
            .into_iter()
            .flatten()
            .all(|text| within(text, 1024))
}

pub(super) async fn create(
    State(web): S,
    headers: HeaderMap,
    credential: Option<Extension<Credential>>,
    Json(input): Json<NewVendor>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    automation_may(&credential, &input.profile)?;
    if credential.is_some() && input.register_source.is_some() {
        return Err(people_only("the register source"));
    }
    if input
        .register_source
        .as_ref()
        .is_some_and(|source| !valid_source(source))
    {
        return Err(bad("The register source is not valid"));
    }
    let vendor = web
        .app
        .store
        .update_documents(|state| input.profile.create(&org.id, input.register_source, state))
        .map_err(storage_failure)??;
    Ok(Json(view_for(&credential, &vendor)))
}

#[derive(Deserialize)]
pub(super) struct VendorEdit {
    #[serde(flatten)]
    profile: VendorInput,
    acceptance: Option<Acceptance>,
    /// The details that the person saw as saved. If one of them changed since, nothing is saved.
    #[serde(default)]
    expected: std::collections::BTreeMap<String, Value>,
    #[serde(default)]
    remove_register_source: bool,
}

/// What Auto Accept did with the invoices that waited in the Inbox when it was turned on.
#[derive(Default)]
struct Taken {
    accepted: Vec<String>,
    waiting: usize,
    other_iban: usize,
    same_invoice: usize,
    higher_price: usize,
    /// Anything else unusual, such as a missing value.
    held: usize,
}

impl Taken {
    fn add(&mut self, id: String, outcome: Outcome) {
        let has = |holds: &[Hold], wanted: &[Hold]| holds.iter().any(|h| wanted.contains(h));
        let count = match &outcome {
            Outcome::Accepted => return self.accepted.push(id),
            Outcome::Waits => &mut self.waiting,
            Outcome::SameInvoice => &mut self.same_invoice,
            Outcome::Held(holds) if has(holds, &[Hold::Iban]) => &mut self.other_iban,
            Outcome::Held(holds) if has(holds, &[Hold::MuchHigher, Hold::HigherThanAll]) => {
                &mut self.higher_price
            }
            Outcome::Held(_) => &mut self.held,
        };
        *count += 1;
    }
}

/// What a person sees before they turn on Auto Accept for a vendor that gets the offer.
pub(super) async fn offer(State(web): S, headers: HeaderMap, Path(id): Path<String>) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let store = web.app.store.clone();
    let read = move || auto_accept::offer::of(&store, &org.id, &id);
    let offer = tokio::task::spawn_blocking(read).await.map_err(bad)?;
    let offer = offer.map_err(storage_failure)?;
    let offer = offer.ok_or_else(|| {
        err(
            StatusCode::NOT_FOUND,
            "The invoices of this vendor changed. Check them in the Inbox",
        )
    })?;
    Ok(Json(json!(offer)))
}

pub(super) async fn edit(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    credential: Option<Extension<Credential>>,
    Json(input): Json<VendorEdit>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    automation_may(&credential, &input.profile)?;
    // The answer would tell whether a guess is right.
    let accounts = ["iban", "bic", "other_accounts"];
    if credential.is_some()
        && accounts
            .iter()
            .any(|name| input.expected.contains_key(*name))
    {
        return Err(people_only("bank details"));
    }
    if credential.is_some() && (input.acceptance.is_some() || input.remove_register_source) {
        return Err(people_only("how invoices of a vendor are accepted"));
    }
    // Read before the change, because reading texts would hold up everyone else.
    let found: std::collections::HashMap<String, auto_accept::Found> =
        if input.acceptance == Some(Acceptance::AutoAccepted) {
            let store = web.app.store.clone();
            let (org, id) = (org.id.clone(), id.clone());
            // The same change can save how the vendor is paid.
            let usual = input
                .profile
                .usual_payment
                .as_deref()
                .map(PaymentMethod::of);
            let read = move || {
                let pending: Vec<Document> = store.read(|state| {
                    let docs = state.documents.iter().filter(|doc| {
                        doc.org_id == org
                            && doc.vendor_id.as_deref() == Some(id.as_str())
                            && doc.status == DocStatus::Pending
                            && doc.deleted_at.is_none()
                    });
                    docs.cloned().collect()
                });
                let read = |doc: Document| match usual.map_or_else(
                    || auto_accept::read(&store, &doc),
                    |usual| auto_accept::read_with(&store, &doc, usual),
                ) {
                    Ok(found) => Some((doc.id, found?)),
                    Err(error) => {
                        eprintln!("Could not read the values for Auto Accept: {error:#}");
                        None
                    }
                };
                pending.into_iter().filter_map(read).collect()
            };
            tokio::task::spawn_blocking(read).await.map_err(bad)?
        } else {
            Default::default()
        };
    let mut rechecked = false;
    // Auto Accept can wait because of the price.
    let price_changed = input.profile.price_notice.is_some();
    let Taken {
        accepted,
        waiting,
        other_iban,
        same_invoice,
        higher_price,
        held,
    } = web
        .app
        .store
        .update_documents(|state| {
            let index = state
                .vendors
                .iter()
                .position(|v| v.id == id && v.org_id == org.id)
                .ok_or_else(|| err(StatusCode::NOT_FOUND, "Vendor not found"))?;
            let mut vendor = state.vendors[index].clone();
            let saved = json!(vendor);
            // A list is missing if it is empty.
            let empty = |value: &Value| {
                value.is_null()
                    || *value == json!("")
                    || value.as_array().is_some_and(Vec::is_empty)
            };
            let mut expected = input.expected.iter();
            if expected.any(|(field, value)| {
                saved[field] != *value && !(empty(&saved[field]) && empty(value))
            }) {
                return Err(err(
                    StatusCode::CONFLICT,
                    "The vendor changed in the meantime. Reload it and try again.",
                ));
            }
            if input.remove_register_source {
                vendor.register_source = None;
            }
            let automatic = vendor.acceptance == Acceptance::AutoAccepted;
            let usual = vendor.usual_payment;
            input.profile.apply(&mut vendor, &state.vendors)?;
            // IBANs are only compared for transfers.
            if credential.is_some() && automatic && vendor.usual_payment != usual {
                return Err(people_only("how a vendor with Auto Accept is paid"));
            }
            let name_changed = vendor.name != state.vendors[index].name;
            if let Some(acceptance) = &input.acceptance {
                vendor.acceptance = acceptance.clone();
            }
            state.vendors[index] = vendor.clone();
            let mut taken = Taken::default();
            // A change of the vendor can end the reason why Auto Accept left an invoice alone.
            let again = input.acceptance.is_none() && automatic;
            if name_changed || input.acceptance.is_some() || again {
                for index in 0..state.documents.len() {
                    let doc = &mut state.documents[index];
                    if doc.org_id != org.id || doc.vendor_id.as_deref() != Some(id.as_str()) {
                        continue;
                    }
                    if name_changed {
                        doc.vendor.clone_from(&vendor.name);
                    }
                    if doc.status != DocStatus::Pending {
                        continue;
                    }
                    let check = doc.email.as_mut().and_then(|email| email.check.as_mut());
                    if let Some(check) = check.filter(|check| !check.hold.is_empty()) {
                        if again {
                            check.auto_accept = true;
                            rechecked = true;
                        } else {
                            check.hold.clear();
                        }
                    }
                    match input.acceptance {
                        Some(Acceptance::AutoAccepted)
                            if doc.deleted_at.is_none() && doc.email.is_some() =>
                        {
                            let doc = doc.id.clone();
                            let outcome = auto_accept::take(state, index, found.get(&doc));
                            taken.add(doc, outcome);
                        }
                        Some(Acceptance::Ignored) => doc.status = DocStatus::Ignored,
                        _ => {}
                    }
                }
            }
            Ok(taken)
        })
        .map_err(storage_failure)??;
    let count = accepted.len();
    for id in accepted {
        web.app.auto_export(id);
    }
    if waiting > 0 || price_changed || rechecked {
        web.app.store.rules_wanted.notify_one();
    }
    Ok(Json(
        json!({"ok": true, "accepted": count, "waiting": waiting, "other_iban": other_iban, "same_invoice": same_invoice, "higher_price": higher_price, "held": held}),
    ))
}

pub(super) async fn remove(State(web): S, headers: HeaderMap, Path(id): Path<String>) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let disabled =
        web.app
            .store
            .update_documents(|state| {
                let index = state
                    .vendors
                    .iter()
                    .position(|v| v.id == id && v.org_id == org.id)
                    .ok_or_else(|| err(StatusCode::NOT_FOUND, "Vendor not found"))?;
                state.vendors.remove(index);
                for doc in state.documents.iter_mut().filter(|doc| {
                    doc.org_id == org.id && doc.vendor_id.as_deref() == Some(id.as_str())
                }) {
                    doc.vendor_id = None;
                    check_again(doc);
                }
                Ok::<_, (StatusCode, Json<Value>)>(crate::rules::disable_for_vendor(state, &id))
            })
            .map_err(storage_failure)??;
    web.app.store.rules_wanted.notify_one();
    Ok(Json(json!({"ok": true, "disabled_rules": disabled})))
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Assignment {
    Select { vendor_id: String },
    Create { vendor: Box<VendorInput> },
    Clear,
}

#[derive(Deserialize)]
pub(super) struct AssignmentInput {
    previous_vendor_id: Option<String>,
    #[serde(flatten)]
    assignment: Assignment,
}

pub(super) async fn assign(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<AssignmentInput>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let vendor = web
        .app
        .store
        .update_documents(|state| {
            let index = state
                .documents
                .iter()
                .position(|doc| doc.id == id && doc.org_id == org.id && doc.deleted_at.is_none())
                .ok_or_else(|| err(StatusCode::NOT_FOUND, "Invoice not found"))?;
            let doc = &state.documents[index];
            if doc.status == DocStatus::Ignored || doc.vendor_id != input.previous_vendor_id {
                return Err(err(
                    StatusCode::CONFLICT,
                    "The invoice changed. Reload it and try again.",
                ));
            }
            let vendor = match input.assignment {
                Assignment::Select { vendor_id } => Some(
                    state
                        .vendors
                        .iter()
                        .find(|vendor| vendor.id == vendor_id && vendor.org_id == org.id)
                        .cloned()
                        .ok_or_else(|| err(StatusCode::NOT_FOUND, "Vendor not found"))?,
                ),
                Assignment::Create { vendor } => Some(vendor.create(&org.id, None, state)?),
                Assignment::Clear => None,
            };
            let doc = &mut state.documents[index];
            use crate::payment::invoice::{field_values, record_field_sources, FieldSource};
            let previous_fields = field_values(doc);
            doc.vendor_id = vendor.as_ref().map(|vendor| vendor.id.clone());
            doc.vendor = vendor
                .as_ref()
                .map(|vendor| vendor.name.clone())
                .unwrap_or_default();
            doc.metadata.remove("vendor_match_ambiguous");
            if doc.vendor_id != input.previous_vendor_id {
                crate::payment::invoice::forget_usual_payment(doc);
            }
            crate::mail_check::stop_auto_accept(doc);
            check_again(doc);
            record_field_sources(
                doc,
                &previous_fields,
                [("vendor".into(), Some(FieldSource::Manual))].into(),
                &Value::Null,
            )
            .expect("manual source requires no extraction evidence");
            let doc = doc.clone();
            crate::rules::refresh(state, index, &|| pdf_text_for_rules(&web.app.store, &doc));
            Ok(vendor)
        })
        .map_err(storage_failure)??;
    web.app.store.rules_wanted.notify_one();
    // Exports of an accepted invoice can wait for a tag that depends on the vendor.
    requeue_unblocked(&web.app);
    Ok(Json(json!({"vendor": vendor.as_ref().map(view)})))
}

/// The next documents of this kind are checked without the decision.
pub(super) async fn forget_decision(
    State(web): S,
    headers: HeaderMap,
    Path((id, decision)): Path<(String, String)>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let known = web.app.store.update_documents(|state| {
        let mut vendors = state.vendors.iter_mut();
        let vendor = vendors.find(|vendor| vendor.id == id && vendor.org_id == org.id)?;
        let before = vendor.mail_decisions.len();
        vendor.mail_decisions.retain(|known| known.id != decision);
        if vendor.mail_decisions.len() == before {
            return None;
        }
        // The Inbox is checked again without it.
        for doc in &mut state.documents {
            if doc.vendor_id.as_deref() == Some(&id) {
                check_again(doc);
            }
        }
        Some(())
    });
    known
        .map_err(storage_failure)?
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "Decision not found"))?;
    web.app.store.rules_wanted.notify_one();
    ok()
}
