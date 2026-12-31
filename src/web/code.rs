//! The QR code to pay an invoice, or why there is none.
use super::*;
use crate::financial::{bank::due, vendors};
use crate::payment::{code, normalize};

pub(super) async fn get(State(web): S, headers: HeaderMap, Path(id): Path<String>) -> ApiResult {
    let doc = payment::document(&web, &headers, &id)?;
    let store = &web.app.store;
    let none = |problems: Vec<String>| Ok(Json(json!({"problems": problems})));
    let due = due::due(store, &doc.org_id, &doc).map_err(financial::refused)?;
    if let Some(problem) = unsuitable(&doc).or(due.stop.map(str::to_owned)) {
        return none(vec![problem]);
    }
    let empty = BTreeMap::new();
    let review = doc.payment_review.as_ref();
    let fields = review.map_or(&empty, |review| &review.fields);
    let open = due.open.as_ref();
    let mut problems = Vec::new();
    if let Some(open) = open.filter(|open| open.currency != "EUR") {
        problems.push(format!(
            "The open amount in the ERP is in {}, and the code can only have euros.",
            open.currency
        ));
    }
    let open = open.map(|open| open.amount.as_str());
    let transfer = match code::transfer(fields, doc.currency.as_deref(), open) {
        Ok(transfer) => transfer,
        Err(more) => {
            problems.extend(more);
            return none(problems);
        }
    };
    if let Some(vendor) = &doc.vendor_id {
        let saved = store.read(|state| {
            let mut vendors = state.vendors.iter();
            let vendor = vendors.find(|known| known.id == *vendor && known.org_id == doc.org_id)?;
            Some((vendor.name.clone(), vendor.profile.iban.clone()))
        });
        let saved = saved.filter(|(_, iban)| !iban.trim().is_empty());
        if let Some((name, iban)) = saved {
            if normalize("iban", &iban).as_ref() != Some(&transfer.iban) {
                problems.push(format!(
                    "The IBAN is not the one saved for {name}. Check with the vendor which one is right."
                ));
            }
        }
        if vendors::bank_waits(store, &doc.org_id, vendor).map_err(financial::refused)? {
            problems.push(
                "The vendor has other bank details in the ERP. Decide which ones are right first."
                    .into(),
            );
        }
    }
    if !problems.is_empty() {
        return none(problems);
    }
    let saved = |name: &str| fields.get(name).is_some_and(Option::is_some);
    let mut notes = Vec::new();
    if open.is_some() {
        notes.push("The amount is what is still open in the ERP.");
    }
    if let Ok(crate::pdf_text::PdfText::Read(text)) = store.pdf_text(&doc) {
        if crate::payment::invoice::mentions_collection(&text.text) {
            notes.push("The invoice mentions direct debit or prior payment. Check whether a transfer is required.");
        }
    }
    if transfer.reference.is_some() && saved("remittance") {
        notes.push("The remittance text is left out, because a code can have only one of text and reference.");
    }
    if transfer.reference.is_none() && transfer.remittance.is_none() {
        notes.push("No reference is saved, so the code has none.");
    }
    let svg = transfer.svg().map_err(|error| {
        eprintln!("Could not draw a payment code: {error:#}");
        err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "The code could not be drawn",
        )
    })?;
    let image = data_encoding::BASE64.encode(svg.as_bytes());
    Ok(Json(json!({
        "problems": [],
        "transfer": transfer,
        "image": format!("data:image/svg+xml;base64,{image}"),
        "status": due.status.map_or(json!("unknown"), |status| json!(status)),
        "doubt": due.doubt,
        "notes": notes,
    })))
}

/// Why nobody should pay the document, whatever its payment details are.
fn unsuitable(doc: &Document) -> Option<String> {
    match &*doc.doc_type {
        "invoice" => {}
        "refund" => return Some("This is a credit note, so there is nothing to pay.".into()),
        _ => return Some("The document is not an invoice.".into()),
    }
    if doc.status == DocStatus::Ignored {
        return Some("The document is ignored.".into());
    }
    let open = crate::type_check::open(doc)?;
    Some(format!("{}.", open.reason()))
}

#[cfg(test)]
mod tests;
