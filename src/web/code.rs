//! The QR code to pay an invoice, or why there is none.
use super::*;
use crate::financial::{bank::due, vendors};
use crate::invoice_details::PaymentMethod;
use crate::payment::{code, normalize};

/// Something a person should know about a transfer.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub(super) struct Note {
    pub text: String,
    /// It can speak against the payment, so a person has to look at this invoice.
    pub check: bool,
}

impl Note {
    pub(super) fn info(text: impl Into<String>) -> Self {
        let (text, check) = (text.into(), false);
        Self { text, check }
    }
    fn check(text: impl Into<String>) -> Self {
        let (text, check) = (text.into(), true);
        Self { text, check }
    }
}

/// A transfer that nothing speaks against.
pub(super) struct Offer {
    pub transfer: code::Transfer,
    pub due: due::Due,
    pub notes: Vec<Note>,
}

/// The transfer to pay an invoice, or the reasons why there is none.
pub(super) fn offer(
    web: &Web,
    doc: &Document,
) -> Result<Result<Offer, Vec<String>>, (StatusCode, Json<Value>)> {
    let store = &web.app.store;
    let due = due::due(store, &doc.org_id, doc).map_err(financial::refused)?;
    if let Some(problem) = unsuitable(store, doc).or(due.stop.map(str::to_owned)) {
        return Ok(Err(vec![problem]));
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
        && only_the_vendor(
            &payment::review_data(store, doc).map_err(storage_failure)?,
            &names(store, doc),
        )
    {
        fields.insert("payee".into(), Some(doc.vendor.clone()));
        from_vendor = true;
    }
    let fields = &fields;
    let open = due.open.as_ref();
    let mut problems = Vec::new();
    if let Some(open) = open.filter(|open| open.currency != "EUR") {
        problems.push(format!(
            "The open amount in the ERP is in {}, and only euros can be transferred this way.",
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
            return Ok(Err(problems));
        }
    };
    let mut notes = Vec::new();
    let mut compared = false;
    if let Some(vendor) = &doc.vendor_id {
        let saved = store.read(|state| {
            let mut vendors = state.vendors.iter();
            let vendor = vendors.find(|known| known.id == *vendor && known.org_id == doc.org_id)?;
            let ibans: Vec<_> = vendor.profile.ibans().map(str::to_owned).collect();
            Some((vendor.name.clone(), ibans))
        });
        let saved = saved.filter(|(_, ibans)| !ibans.is_empty());
        if let Some((name, ibans)) = saved {
            compared = true;
            let same = |iban: &String| normalize("iban", iban).as_ref() == Some(&transfer.iban);
            if !ibans.iter().any(same) {
                problems.push(format!(
                    "The IBAN is not one of those saved for {name}. Check with the vendor which one is right."
                ));
            }
        }
        if vendors::bank_waits(store, &doc.org_id, vendor, &transfer.iban)
            .map_err(financial::refused)?
        {
            problems.push(
                "The vendor has other bank details in the ERP. Decide which ones are right first."
                    .into(),
            );
        }
    }
    if !problems.is_empty() {
        return Ok(Err(problems));
    }
    if !compared {
        notes.push(Note::check("No IBAN is saved for the vendor, so BillCraft could not compare it. Check it before you pay."));
    }
    let confirmed = fields.get("amount").and_then(Option::as_deref);
    let confirmed = confirmed.and_then(|amount| normalize("amount", amount));
    let total = due.total.as_ref();
    let total = total.and_then(|total| code::cents(&total.amount));
    // A deposit was settled, or the saved amount itself. BillCraft cannot tell which one.
    let below = confirmed.as_ref().zip(total.as_ref());
    if due.part && below.is_some_and(|(confirmed, total)| code::above(total, confirmed)) {
        notes.push(Note::check("A part of the invoice is settled in the ERP, and the saved amount is less than the invoice total. Check whether the saved amount was already paid."));
    }
    if let Some(open) = open.and_then(|open| code::cents(open.amount)) {
        match confirmed {
            _ if open != transfer.amount => notes.push(Note::info(format!(
                "The ERP has {open} EUR open for this invoice. The transfer has the saved amount."
            ))),
            Some(confirmed) if confirmed == open => {}
            Some(confirmed) => notes.push(Note::info(format!(
                "The ERP has only {open} EUR open, so the transfer has that instead of the saved {confirmed} EUR."
            ))),
            None => notes.push(Note::info("The amount is what the ERP has open.")),
        }
    }
    if from_vendor {
        notes.push(Note::info(
            "No payee is saved, so the transfer has the name of the vendor.",
        ));
    }
    let method = doc.invoice_details.payment_method();
    if method.is_none() && collected(web, doc)? {
        notes.push(Note::check("The invoice mentions direct debit or prior payment. Check whether a transfer is required."));
    }
    if transfer.reference.is_some() && fields.get("remittance").is_some_and(Option::is_some) {
        notes.push(Note::info("The remittance text is left out, because a transfer can have only one of text and reference."));
    }
    Ok(Ok(Offer {
        transfer,
        due,
        notes,
    }))
}

pub(super) async fn get(State(web): S, headers: HeaderMap, Path(id): Path<String>) -> ApiResult {
    let doc = payment::document(&web, &headers, &id)?;
    let Offer {
        transfer,
        due,
        mut notes,
    } = match offer(&web, &doc)? {
        Ok(offer) => offer,
        Err(problems) => return Ok(Json(json!({ "problems": problems }))),
    };
    if transfer.reference.is_none() && transfer.remittance.is_none() {
        notes.push(Note::info("No reference is saved, so the code has none."));
    }
    let payment = payment_files::payment(&doc, transfer.clone());
    let day = web.app.store.read(|state| {
        let files = payment_files::containing(state, &doc.org_id, &payment);
        files.last().map(|file| file.written_at.date())
    });
    if let Some(day) = day {
        notes.insert(
            0,
            Note::check(format!(
                "This invoice is in a payment file from {day}. Pay it only once."
            )),
        );
    }
    let notes: Vec<_> = notes.into_iter().map(|note| note.text).collect();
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

/// The names of the vendor of a document.
fn names(store: &crate::store::Store, doc: &Document) -> Vec<String> {
    let mut names = store.read(|state| {
        let mut vendors = state.vendors.iter();
        let known = |vendor: &&Vendor| {
            vendor.org_id == doc.org_id && doc.vendor_id.as_ref() == Some(&vendor.id)
        };
        vendors.find(known).map(|vendor| vendor.other_names.clone())
    });
    let names = names.get_or_insert_default();
    names.push(doc.vendor.clone());
    std::mem::take(names)
}

/// A company name without its case, punctuation and legal form, as `companyKey` in the web page.
fn company(name: &str) -> String {
    static FORM: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        let forms = "gmbh|mbh|ag|kg|og|ohg|ug|se|e u|eu|co|ltd|limited|inc|llc|plc|haftungsbeschränkt|ges m b h|gesmbh|g m b h";
        regex::Regex::new(&format!("(?: (?:{forms}))+$")).expect("legal forms")
    });
    let name = name.to_lowercase();
    let words = name.split(|c: char| !c.is_alphanumeric());
    let words: Vec<_> = words.filter(|word| !word.is_empty()).collect();
    FORM.replace(&words.join(" "), "").into_owned()
}

/// Whether the document names nobody else than the vendor who gets the money.
fn only_the_vendor(read: &Value, vendor: &[String]) -> bool {
    let vendor: Vec<_> = vendor.iter().map(|name| company(name)).collect();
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
    named.all(|name| name.trim().is_empty() || vendor.contains(&company(name)))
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
