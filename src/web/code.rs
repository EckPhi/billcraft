//! The QR code to pay an invoice, or why there is none.
use super::*;
use crate::financial::{bank::due, vendors};
use crate::invoice_details::PaymentMethod;
use crate::payment::{code, normalize};

pub(super) async fn get(State(web): S, headers: HeaderMap, Path(id): Path<String>) -> ApiResult {
    let doc = payment::document(&web, &headers, &id)?;
    let store = &web.app.store;
    let none = |problems: Vec<String>| Ok(Json(json!({"problems": problems})));
    let due = due::due(store, &doc.org_id, &doc).map_err(financial::refused)?;
    if let Some(problem) = unsuitable(store, &doc).or(due.stop.map(str::to_owned)) {
        return none(vec![problem]);
    }
    let review = doc.payment_review.as_ref();
    let mut fields = review.map_or_else(BTreeMap::new, |review| review.fields.clone());
    let saved = |name: &str| fields.get(name).is_some_and(Option::is_some);
    let mut from_vendor = false;
    // The vendor gets the money, unless the invoice names somebody else or a person left it empty.
    if !fields.contains_key("payee")
        && saved("iban")
        && doc.vendor_id.is_some()
        && !doc.vendor.is_empty()
        && only_the_vendor(&payment::review_data(&web, &doc)?, &doc.vendor)
    {
        fields.insert("payee".into(), Some(doc.vendor.clone()));
        from_vendor = true;
    }
    let fields = &fields;
    let open = due.open.as_ref();
    let mut problems = Vec::new();
    if let Some(open) = open.filter(|open| open.currency != "EUR") {
        problems.push(format!(
            "The open amount in the ERP is in {}, and the code can only have euros.",
            open.currency
        ));
    }
    let open = open.map(|open| code::Open {
        amount: &open.amount,
        part: due.part,
    });
    let transfer = match code::transfer(fields, doc.currency.as_deref(), open) {
        Ok(transfer) => transfer,
        Err(more) => {
            problems.extend(more);
            return none(problems);
        }
    };
    let mut notes = Vec::new();
    let mut compared = false;
    if let Some(vendor) = &doc.vendor_id {
        let saved = store.read(|state| {
            let mut vendors = state.vendors.iter();
            let vendor = vendors.find(|known| known.id == *vendor && known.org_id == doc.org_id)?;
            Some((vendor.name.clone(), vendor.profile.iban.clone()))
        });
        let saved = saved.filter(|(_, iban)| !iban.trim().is_empty());
        if let Some((name, iban)) = saved {
            compared = true;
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
    if !compared {
        notes.push("No IBAN is saved for the vendor, so BillCraft could not compare it. Check it before you pay.".into());
    }
    let confirmed = fields.get("amount").and_then(Option::as_deref);
    let confirmed = confirmed.and_then(|amount| normalize("amount", amount));
    let total = due.total.and_then(|total| code::cents(&total.amount));
    // A deposit was settled, or the saved amount itself. BillCraft cannot tell which one.
    let below = confirmed.as_ref().zip(total.as_ref());
    if due.part && below.is_some_and(|(confirmed, total)| code::above(total, confirmed)) {
        notes.push("A part of the invoice is settled in the ERP, and the saved amount is less than the invoice total. Check whether the saved amount was already paid.".into());
    }
    if let Some(open) = open.and_then(|open| code::cents(open.amount)) {
        match confirmed {
            _ if open != transfer.amount => notes.push(format!(
                "The ERP has {open} EUR open for this invoice. The code asks for the saved amount."
            )),
            Some(confirmed) if confirmed == open => {}
            Some(confirmed) => notes.push(format!(
                "The ERP has only {open} EUR open, so the code asks for that instead of the saved {confirmed} EUR."
            )),
            None => notes.push("The amount is what the ERP has open.".into()),
        }
    }
    if from_vendor {
        notes.push("No payee is saved, so the code has the name of the vendor.".into());
    }
    let method = doc.invoice_details.payment_method();
    if method.is_none() && collected(&web, &doc)? {
        notes.push("The invoice mentions direct debit or prior payment. Check whether a transfer is required.".into());
    }
    if transfer.reference.is_some() && saved("remittance") {
        notes.push("The remittance text is left out, because a code can have only one of text and reference.".into());
    }
    if transfer.reference.is_none() && transfer.remittance.is_none() {
        notes.push("No reference is saved, so the code has none.".into());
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

/// Whether the document names nobody else than the vendor who gets the money.
fn only_the_vendor(read: &Value, vendor: &str) -> bool {
    let key = |name: &str| {
        let letters = name.chars().filter(|c| c.is_alphanumeric());
        letters.flat_map(char::to_lowercase).collect::<String>()
    };
    let rows = |rows: &Value| rows.as_array().cloned().unwrap_or_default();
    let mut named: Vec<Value> = Vec::new();
    for account in rows(&read["invoice_details"]["accounts"]) {
        named.push(account["payee"].clone());
    }
    for account in rows(&read["invoice_detail_suggestions"]["details"]["accounts"]) {
        named.push(account["payee"]["value"].clone());
    }
    for instruction in rows(&read["analysis"]["instructions"]) {
        for source in ["printed", "qr"] {
            let payee = &instruction[source]["payee"];
            named.push(payee["value"].clone());
            named.push(payee["raw"].clone());
        }
    }
    let mut named = named.iter().filter_map(Value::as_str);
    named.all(|name| key(name).is_empty() || key(name) == key(vendor))
}

/// Whether the text or the text recognition mentions direct debit or an earlier payment.
fn collected(web: &Web, doc: &Document) -> Result<bool, (StatusCode, Json<Value>)> {
    let store = &web.app.store;
    if let Ok(crate::pdf_text::PdfText::Read(text)) = store.pdf_text(doc) {
        if crate::payment::invoice::mentions_collection(&text.text) {
            return Ok(true);
        }
    }
    let fingerprint = payment::config(web, &doc.org_id)?.settings.fingerprint();
    let job = store.payment_job(&doc.org_id, &doc.pdf_sha256, &fingerprint);
    let analysis = job.map_err(storage_failure)?.and_then(|job| job.analysis);
    Ok(analysis.is_some_and(|read| !read.detailed_invoice.collection_notices.is_empty()))
}

/// Why nobody should pay the document, whatever its payment details are.
fn unsuitable(store: &crate::store::Store, doc: &Document) -> Option<String> {
    match &*doc.doc_type {
        "invoice" => {}
        "refund" => return Some("This is a credit note, so there is nothing to pay.".into()),
        _ => return Some("The document is not an invoice.".into()),
    }
    if doc.status == DocStatus::Ignored {
        return Some("The document is ignored.".into());
    }
    match doc.invoice_details.payment_method() {
        Some(PaymentMethod::DirectDebit) => {
            return Some("The vendor collects the amount by direct debit.".into())
        }
        Some(PaymentMethod::Paid) => return Some("The invoice is already paid.".into()),
        Some(PaymentMethod::Transfer) | None => {}
    }
    let question = crate::type_check::open(doc).map(|open| open.reason());
    // The question is saved in one of the documents, but the other one could be paid already.
    let named = || {
        let asks = |other: &Document| {
            other.org_id == doc.org_id
                && other.deleted_at.is_none()
                && crate::same_invoice::others(other).is_some_and(|with| with.contains(&doc.id))
        };
        store
            .read(|state| state.documents.iter().any(asks))
            .then_some(crate::same_invoice::REASON)
    };
    let reason = question
        .or_else(|| crate::same_invoice::hold(doc))
        .or_else(named)?;
    Some(format!("{}.", reason.trim_end_matches('.')))
}

#[cfg(test)]
mod tests;
