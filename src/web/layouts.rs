//! Where a vendor prints its values: suggested in the review, learned when a person accepts an
//! invoice, and removed at the vendor.
use super::*;
use crate::payment::invoice::remembered::{self, Fact, Layout, Name, Pick};
use crate::payment::invoice::{
    field_values, FieldSource, FieldSources, Suggestions, FIELD_SOURCES,
};
use crate::pdf_text::{Extraction, PdfText};

/// Metadata key with the places that a person clicked, until the invoice is accepted.
const PICKS: &str = "invoice_picks";

fn number(found: &Value) -> Option<f64> {
    found["value"].as_str()?.parse().ok()
}

/// What the review shows for a field. The total of the details comes first.
fn shown(name: Name, values: &Value, details: &Value) -> Value {
    let found = match name {
        Name::Amount => &details["fields"]["total"],
        _ if name.path().starts_with("fields.") => &details["fields"][name.key()],
        _ => &Value::Null,
    };
    if found.is_null() {
        values[name.key()].clone()
    } else {
        found.clone()
    }
}

fn set(name: Name, value: Value, values: &mut Value, details: &mut Value) {
    if name.path().starts_with("fields.") {
        details["fields"][name.key()] = value;
        return;
    }
    if name == Name::Amount {
        details["fields"]["total"] = value.clone();
    }
    values[name.key()] = value;
}

/// Adds what the layouts of the vendor say. Returns the fields where the page clearly says something
/// else, with both values. None of the two is suggested then. Also returns the fields with a value
/// from a place that too few invoices have confirmed.
pub(super) fn apply(
    layouts: &[Layout],
    doc: &Document,
    text: &Extraction,
    suggestions: &mut Suggestions,
    detailed: &mut Value,
) -> (Value, Vec<&'static str>) {
    let mut differing = json!({});
    let mut unproven = Vec::new();
    let found = remembered::suggest(layouts, text);
    if found.is_empty() || doc.doc_type != "invoice" {
        return (differing, unproven);
    }
    let proven: BTreeMap<Name, bool> = found
        .iter()
        .map(|(name, (_, known))| (*name, *known))
        .collect();
    let mut found: BTreeMap<_, _> = found
        .into_iter()
        .map(|(name, (found, _))| (name, found))
        .collect();
    if detailed.is_null() {
        *detailed = json!(crate::payment::invoice::DetailedSuggestions::default());
    }
    let several = detailed["several_periods"] == true;
    let mut values = json!(suggestions);
    let mut details = detailed["details"].take();
    // The two days belong together.
    let period = [Name::ServiceStart, Name::ServiceEnd];
    let days = period.map(|name| found.get(&name).map(|day| day.value.clone()));
    let valid = matches!(&days, [Some(start), Some(end)] if start <= end);
    if !valid || several {
        found.retain(|name, _| !period.contains(name));
    }
    let of = |name: Name, found: &BTreeMap<Name, crate::payment::invoice::Suggestion>| {
        let known = shown(name, &values, &details);
        match found.get(&name) {
            Some(found) if known.is_null() => json!(found),
            _ => known,
        }
    };
    // A total that does not fit the tax is another amount.
    let tax = details["tax_breakdown"].as_array().and_then(|rows| {
        let mut amounts = rows.iter().map(|row| number(&row["tax_amount"]));
        amounts.try_fold(0.0, |sum, amount| Some(sum + amount?))
    });
    let (total, net) = (of(Name::Amount, &found), of(Name::Subtotal, &found));
    if let (Some(total), Some(net), Some(tax)) = (number(&total), number(&net), tax) {
        if (net + tax - total).abs() > 0.05 {
            found.retain(|name, _| ![Name::Amount, Name::Subtotal].contains(name));
        }
    }
    let (day, due) = (of(Name::Date, &found), of(Name::DueDate, &found));
    if due["value"].as_str() < day["value"].as_str() {
        found.remove(&Name::DueDate);
    }
    let differs = |name: Name, value: &str, values: &Value, details: &Value| {
        let known = shown(name, values, details);
        let known = known["value"].as_str();
        known.is_some_and(|known| !name.same(known, value))
    };
    let other_period = period.iter().any(|name| {
        let value = found.get(name).map(|day| day.value.as_str());
        value.is_some_and(|value| differs(*name, value, &values, &details))
    });
    for (name, place) in found {
        let known = shown(name, &values, &details);
        if known["e_invoice"] == true {
            continue;
        }
        if known.is_null() {
            if !proven[&name] {
                unproven.push(name.path());
            }
            set(name, json!(place), &mut values, &mut details);
        } else if differs(name, &place.value, &values, &details)
            || other_period && period.contains(&name)
        {
            differing[name.path()] = json!([known, place]);
            set(name, Value::Null, &mut values, &mut details);
        }
    }
    if let Some(values) = values.as_object_mut() {
        values.retain(|_, value| !value.is_null());
    }
    if let Some(fields) = details["fields"].as_object_mut() {
        fields.retain(|_, value| !value.is_null());
    }
    detailed["details"] = details;
    if let Ok(values) = serde_json::from_value(values) {
        *suggestions = values;
    }
    (differing, unproven)
}

/// Keeps which of several equal values a person clicked.
pub(super) fn keep_picks(
    doc: &mut Document,
    picks: &Value,
    sources: &BTreeMap<String, Option<FieldSource>>,
) {
    let known = doc.metadata.remove(PICKS);
    let mut known: BTreeMap<String, Pick> = known
        .and_then(|known| serde_json::from_value(known).ok())
        .unwrap_or_default();
    for name in Name::ALL {
        let path = name.path();
        if sources.contains_key(path) {
            known.remove(path);
        }
        if let Ok(pick) = serde_json::from_value(picks[path].clone()) {
            known.insert(path.into(), pick);
        }
    }
    if !known.is_empty() {
        doc.metadata.insert(PICKS.into(), json!(known));
    }
}

/// Whether a person filled in a value that has a place.
pub(super) fn teaches(sources: &BTreeMap<String, Option<FieldSource>>) -> bool {
    let typed = |name: &Name| sources.get(name.path()) == Some(&Some(FieldSource::Manual));
    Name::ALL.iter().any(typed)
}

/// The values of an invoice, and what BillCraft finds without a layout.
fn facts(doc: &Document, data: &Value) -> BTreeMap<Name, Fact> {
    let saved = field_values(doc);
    let sources = doc.metadata.get(FIELD_SOURCES).cloned();
    let sources: FieldSources = sources
        .and_then(|sources| serde_json::from_value(sources).ok())
        .unwrap_or_default();
    let details = &data["invoice_detail_suggestions"]["details"];
    let fact = |name: Name| {
        let both = &data["differing_places"][name.path()];
        let found = match both.get(0) {
            Some(read) => read.clone(),
            None => shown(name, &data["invoice_suggestions"], details),
        };
        let read = found["value"]
            .as_str()
            .filter(|_| found["remembered"] != true);
        let pick = doc
            .metadata
            .get(PICKS)
            .map(|picks| picks[name.path()].clone());
        let fact = Fact {
            value: saved.get(name.path()).cloned().unwrap_or_default(),
            typed: sources.get(name.path()) == Some(&FieldSource::Manual),
            read: read.map(str::to_owned),
            pick: pick.and_then(|pick| serde_json::from_value(pick).ok()),
        };
        (name, fact)
    };
    Name::ALL.into_iter().map(fact).collect()
}

/// Learns from invoices that a person accepted or corrected. A failure only means that BillCraft
/// learns nothing.
pub(super) async fn remember(web: &Web, ids: Vec<String>) {
    let store = web.app.store.clone();
    let learn = move || -> anyhow::Result<()> {
        let docs: Vec<Document> = store.read(|state| {
            let docs = state.documents.iter().filter(|doc| {
                ids.contains(&doc.id)
                    && doc.status == DocStatus::Accepted
                    && doc.vendor_id.is_some()
                    && doc.doc_type == "invoice"
            });
            docs.cloned().collect()
        });
        let mut lessons = Vec::new();
        for doc in docs {
            let PdfText::Read(text) = store.pdf_text(&doc)? else {
                continue;
            };
            // Invoice data has no place on a page.
            if text
                .e_invoice
                .as_ref()
                .is_some_and(|read| read.data().is_some())
            {
                continue;
            }
            let facts = facts(&doc, &payment::review_data(&store, &doc)?);
            lessons.push((doc, text, facts));
        }
        let teaches =
            |state: &crate::model::State, doc: &Document, facts: &BTreeMap<Name, Fact>| {
                let mut vendors = state.vendors.iter();
                let vendor = vendors.find(|vendor| doc.vendor_id.as_ref() == Some(&vendor.id));
                facts.values().any(|fact| fact.typed)
                    || vendor.is_some_and(|vendor| !vendor.layouts.is_empty())
            };
        lessons.retain(|(doc, _, facts)| store.read(|state| teaches(state, doc, facts)));
        if lessons.is_empty() {
            return Ok(());
        }
        store.update_documents(|state| {
            for (doc, text, facts) in &lessons {
                let mut vendors = state.vendors.iter_mut();
                let vendor = vendors.find(|vendor| doc.vendor_id.as_ref() == Some(&vendor.id));
                if let Some(vendor) = vendor {
                    remembered::learn(&mut vendor.layouts, text, (&doc.id, doc.file_name()), facts);
                }
                let mut docs = state.documents.iter_mut();
                if let Some(doc) = docs.find(|known| known.id == doc.id) {
                    doc.metadata.remove(PICKS);
                }
            }
        })
    };
    match tokio::task::spawn_blocking(learn).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => eprintln!("Could not learn from an accepted invoice: {error:#}"),
        Err(error) => eprintln!("Could not learn from an accepted invoice: {error}"),
    }
}

/// The next invoices are read without this place.
pub(super) async fn forget(
    State(web): S,
    headers: HeaderMap,
    Path((id, layout, field)): Path<(String, String, String)>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let known = web.app.store.update_documents(|state| {
        let mut vendors = state.vendors.iter_mut();
        let vendor = vendors.find(|vendor| vendor.id == id && vendor.org_id == org.id)?;
        let mut layouts = vendor.layouts.iter_mut();
        let known = layouts.find(|known| known.id == layout)?;
        let before = known.rules.len();
        known.rules.retain(|rule| rule.field.key() != field);
        let removed = known.rules.len() < before;
        vendor.layouts.retain(|layout| !layout.rules.is_empty());
        removed.then_some(())
    });
    known
        .map_err(storage_failure)?
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "This place is not saved any more"))?;
    ok()
}

#[cfg(test)]
mod tests;
