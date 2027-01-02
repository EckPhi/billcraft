//! What Auto Accept does with an invoice in the Inbox: it saves what the review would fill in, and
//! accepts the invoice only if nothing about it is unusual. Everything else waits for a person.
use crate::invoice_details::{Details, PaymentMethod};
use crate::mail_check::Verdict;
use crate::missing_totals::agreed;
use crate::model::{DocStatus, Document, State, Vendor};
use crate::payment::invoice::{self, FieldSource, Suggestion};
use crate::pdf_text::{PdfText, TextStatus};
use crate::price_notice::StandsOut;
use crate::store::Store;
use chrono::{Days, NaiveDate};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

pub mod offer;

/// Why an invoice waits for a person.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hold {
    /// A page could not be read, so it can say something else.
    Unread,
    /// Text recognition is on, but the QR codes were not read.
    Codes,
    Number,
    Date,
    Total,
    Currency,
    Payment,
    /// A value is somewhere else than on the earlier invoices.
    Differs,
    /// A value comes from a place that a person did not confirm often enough.
    Unproven,
    /// The values can't be saved as they were read.
    Values,
    CreditNote,
    Iban,
    MuchHigher,
    HigherThanAll,
    OtherCurrency,
    OtherVatId,
    /// In the future, or too long ago.
    FarDate,
    Sender,
    Forged,
}

impl Hold {
    /// For people. The web interface translates these sentences.
    pub fn reason(self) -> &'static str {
        match self {
            Self::Unread => "A page could not be read completely.",
            Self::Codes => "The QR codes of this PDF could not be read.",
            Self::Number => "BillCraft found no invoice number.",
            Self::Date => "BillCraft found no invoice date.",
            Self::Total => "BillCraft found no clear total.",
            Self::Currency => "BillCraft found no currency.",
            Self::Payment => "It is not clear how this invoice is paid.",
            Self::Differs => {
                "It shows a value at another place than earlier invoices of this vendor."
            }
            Self::Unproven => {
                "It has a value from a remembered place that is not certain enough yet."
            }
            Self::Values => "BillCraft could not save the values that it read.",
            Self::CreditNote => "It may be a credit note.",
            Self::Iban => "It shows an IBAN that is not saved for the vendor.",
            Self::MuchHigher => "It is much higher than usual.",
            Self::HigherThanAll => {
                "It is higher than every invoice of this vendor that a person accepted."
            }
            Self::OtherCurrency => "It has another currency than the earlier invoices.",
            Self::OtherVatId => "It shows another VAT ID than the one saved for the vendor.",
            Self::FarDate => "Its date is in the future or more than a year ago.",
            Self::Sender => {
                "No invoice from this sender address was accepted for the vendor before."
            }
            Self::Forged => "The mail server says that the sender address may be forged.",
        }
    }

    /// The price is compared again later, for example once the service period is known or a person
    /// accepted other invoices. The QR codes can be read later too.
    fn passes(self) -> bool {
        matches!(self, Self::MuchHigher | Self::HigherThanAll | Self::Codes)
    }
}

/// What BillCraft read about a document. Reading takes time, so it happens before the change.
pub struct Found {
    /// What the review shows and suggests.
    data: Value,
    /// The text recognition is not done yet.
    reading: bool,
    unread: bool,
    codes_unread: bool,
    ibans: BTreeSet<String>,
}

/// `None` while the text is not read.
pub fn read(store: &Store, doc: &Document) -> anyhow::Result<Option<Found>> {
    read_with(store, doc, crate::web::payment::usual_payment(store, doc))
}

/// The same for a vendor that is usually paid like this, which is not saved yet.
pub fn read_with(
    store: &Store,
    doc: &Document,
    usual: Option<PaymentMethod>,
) -> anyhow::Result<Option<Found>> {
    let PdfText::Read(text) = store.pdf_text(doc)? else {
        return Ok(None);
    };
    let data = crate::web::payment::review_data_with(store, doc, usual)?;
    let printed = crate::iban_check::found(&text).into_iter();
    let mut ibans: BTreeSet<_> = printed.map(|(iban, _)| iban).collect();
    // The text recognition can read more than the text has, and a QR code is no text at all.
    let instructions = data["analysis"]["instructions"].as_array();
    for instruction in instructions.into_iter().flatten() {
        for kind in ["qr", "printed"] {
            let value = instruction[kind]["iban"]["value"].as_str();
            ibans.extend(value.and_then(|iban| crate::payment::normalize("iban", iban)));
        }
    }
    let accounts = data["invoice_detail_suggestions"]["details"]["accounts"].as_array();
    for account in accounts.into_iter().flatten() {
        let value = account["iban"]["value"].as_str();
        ibans.extend(value.and_then(|iban| crate::payment::normalize("iban", iban)));
    }
    let mut warnings = data["analysis"]["warnings"]
        .as_array()
        .into_iter()
        .flatten();
    let codes_unread = data["enabled"] == true
        && (data["status"] != "completed"
            || warnings.any(|text| {
                text.as_str()
                    .is_some_and(crate::payment::worker::codes_unread)
            }));
    Ok(Some(Found {
        codes_unread,
        reading: matches!(data["status"].as_str(), Some("queued" | "processing")),
        unread: text.unread_pages > 0 || text.status != TextStatus::Extracted,
        ibans,
        data,
    }))
}

/// Where the fields of the review are in a template for the text recognition. The form has the same
/// list.
fn template_path(field: &str) -> Option<&'static str> {
    Some(match field {
        "vendor_address" => "issuer.address",
        "vendor_vat_id" => "issuer.vat_number",
        "vendor_tax_id" => "issuer.tax_number",
        "vendor_email" => "issuer.email",
        "vendor_phone" => "issuer.phone",
        "vendor_website" => "issuer.website",
        "due_date" => "invoice_details.due_date",
        "payment_terms" => "invoice_details.payment_terms",
        "po_number" => "invoice_details.po_number",
        "project" => "invoice_details.project",
        "recipient_name" => "recipient.name",
        "attention" => "recipient.attention",
        "billing_address" => "recipient.address",
        "subtotal" => "totals.subtotal",
        "outstanding_balance" => "totals.total_due",
        _ => return None,
    })
}

fn source(found: &Value) -> Option<FieldSource> {
    if found["vendor"] == true {
        return Some(FieldSource::Vendor);
    }
    let page = u32::try_from(found["evidence"]["page"].as_u64()?).ok()?;
    Some(if found["e_invoice"] == true {
        FieldSource::EInvoice { page }
    } else if found["remembered"] == true {
        FieldSource::Remembered { page }
    } else if found["ocr"] == true {
        FieldSource::Ocr { page }
    } else {
        FieldSource::PdfText { page }
    })
}

/// The document with everything that the review would fill in and save. Values that are already saved
/// stay.
fn filled(doc: &Document, data: &Value) -> Result<Document, Hold> {
    let template = data["template"].as_array();
    let shown = |path: &str| {
        template.is_none_or(|paths| paths.iter().any(|known| known.as_str() == Some(path)))
    };
    let details = &data["invoice_detail_suggestions"]["details"];
    let suggested = &data["invoice_suggestions"];
    let mut result = doc.clone();
    let mut sources: BTreeMap<String, Option<FieldSource>> = BTreeMap::new();
    let mut fill = |field: &str, found: &Value| {
        let value = found["value"].as_str()?.to_owned();
        sources.insert(field.to_owned(), source(found));
        Some(value)
    };
    // Until the first save, the date is the day of the email.
    let arrival = doc.invoice_id.trim().is_empty();
    if arrival {
        result.invoice_id = fill("invoice_id", &suggested["invoice_id"]).unwrap_or_default();
    }
    if arrival || doc.date.is_empty() {
        result.date = fill("date", &suggested["date"]).unwrap_or_default();
    }
    if doc.currency.as_deref().unwrap_or_default().is_empty() {
        result.currency = fill("currency", &suggested["currency"]);
    }
    let mut patch = json!({"fields": {}});
    if doc.amount.is_none() {
        let total: Option<Suggestion> = serde_json::from_value(details["fields"]["total"].clone())
            .ok()
            .flatten();
        let amount = serde_json::from_value(suggested["amount"].clone())
            .ok()
            .flatten();
        let balance = !details["fields"]["outstanding_balance"].is_null();
        let amount: Option<Suggestion> = amount;
        // Two readings that differ prove neither.
        let agreed = agreed(amount, total.clone()).filter(|_| total.is_some() || !balance);
        if let Some(found) = agreed {
            // The review shows the total of the details.
            let found = json!(total.unwrap_or(found));
            let value = fill("amount", &found).unwrap_or_default();
            result.amount = value.parse().ok();
            patch["fields"]["total"] = value.into();
        }
    }
    let saved_details = json!(doc.invoice_details);
    for (field, found) in details["fields"].as_object().into_iter().flatten() {
        let pointless = match field.as_str() {
            "total" => true,
            // Nobody pays a credit note, and only a credit note names another invoice.
            "payment_method" | "discount" | "discount_date" => doc.doc_type == "refund",
            "credited_invoice" => doc.doc_type != "refund",
            _ => false,
        };
        let saved = saved_details["fields"].get(field).is_some();
        if pointless || saved || !template_path(field).is_none_or(shown) {
            continue;
        }
        if let Some(value) = fill(&format!("fields.{field}"), found) {
            patch["fields"][field] = value.into();
        }
    }
    for group in ["items", "tax_breakdown", "accounts"] {
        let Some(rows) = details[group].as_array() else {
            continue;
        };
        if saved_details[group].is_array() {
            continue;
        }
        let path = if group == "accounts" {
            "payment_details"
        } else {
            group
        };
        let mut kept: Vec<Value> = Vec::new();
        for row in rows {
            let mut cells = json!({});
            for (column, found) in row.as_object().into_iter().flatten() {
                let period = group == "items" && column.starts_with("service_");
                if !period && !shown(&format!("{path}.{column}")) {
                    continue;
                }
                let index = kept.len();
                if let Some(value) = fill(&format!("{group}.{index}.{column}"), found) {
                    cells[column] = value.into();
                }
            }
            if cells.as_object().is_some_and(|cells| !cells.is_empty()) {
                kept.push(cells);
            }
        }
        if !kept.is_empty() {
            patch[group] = kept.into();
        }
    }
    let mut about_vendor = json!({});
    let saved = doc.metadata.get("invoice_vendor_details");
    for field in invoice::FIELDS.iter().filter(|f| f.starts_with("vendor_")) {
        let saved = saved.is_some_and(|saved| !saved[*field].is_null());
        if !saved && template_path(field).is_none_or(shown) {
            if let Some(value) = fill(field, &suggested[*field]) {
                about_vendor[*field] = value.into();
            }
        }
    }
    let previous = invoice::field_values(doc);
    result
        .invoice_details
        .apply(Details::parse_patch(&patch).map_err(|_| Hold::Values)?);
    let period = result.invoice_details.service_period();
    period.map_err(|_| Hold::Values)?;
    invoice::record_vendor_details(&mut result.metadata, &about_vendor);
    invoice::record_field_sources(&mut result, &previous, sources, data)
        .map_err(|_| Hold::Values)?;
    Ok(result)
}

/// Whether a person removed a row that the review shows. `before` is the document without the change.
pub fn removed_rows(before: &Document, after: &Document, data: &Value) -> bool {
    let Ok(shown) = filled(before, data) else {
        return false;
    };
    let (shown, kept) = (json!(shown.invoice_details), json!(after.invoice_details));
    let rows = |details: &Value, group: &str| details[group].as_array().map_or(0, Vec::len);
    let mut groups = ["items", "tax_breakdown", "accounts"].into_iter();
    groups.any(|group| rows(&kept, group) < rows(&shown, group))
}

/// Marks a document where a person removed something that BillCraft read.
pub const ROWS_REMOVED: &str = "invoice_rows_removed";

fn missing(doc: &Document) -> impl Iterator<Item = Hold> {
    let missing = crate::required::missing(doc).into_iter();
    missing.filter_map(|name| {
        Some(match name {
            "number" => Hold::Number,
            "date" => Hold::Date,
            "total" => Hold::Total,
            "currency" => Hold::Currency,
            "payment" => Hold::Payment,
            _ => return None,
        })
    })
}

/// The IBANs of an invoice that somebody would transfer money to, and that the vendor does not have.
fn unsaved_ibans(vendor: &Vendor, doc: &Document, found: &Found) -> Vec<String> {
    let transfer = doc.invoice_details.payment_method() == Some(PaymentMethod::Transfer);
    let new = |iban: &&String| !vendor.profile.ibans().any(|saved| saved == iban.as_str());
    let ibans = found.ibans.iter().filter(|_| transfer);
    ibans.filter(new).cloned().collect()
}

/// Only letters and digits, because spaces and dots are written in different ways.
fn plain(text: &str) -> String {
    let known = text.chars().filter(|c| c.is_alphanumeric());
    known.flat_map(char::to_uppercase).collect()
}

/// An invoice can have the date of the next days, for example if somebody prepared it.
const AHEAD: Days = Days::new(7);
const YEAR: Days = Days::new(366);

/// Everything unusual about `new`, which is the document `old` with its values filled in.
fn holds(
    state: &State,
    vendor: &Vendor,
    old: &Document,
    new: &Document,
    found: &Found,
) -> Vec<Hold> {
    let mut holds = Vec::new();
    let mut check = |wrong: bool, hold: Hold| {
        if wrong {
            holds.push(hold);
        }
    };
    check(found.unread, Hold::Unread);
    for hold in missing(new) {
        check(true, hold);
    }
    let differing = found.data["differing_places"].as_object();
    check(
        differing.is_some_and(|fields| !fields.is_empty()),
        Hold::Differs,
    );
    let unproven = found.data["unproven_places"].as_array();
    check(
        unproven.is_some_and(|fields| !fields.is_empty()),
        Hold::Unproven,
    );
    let question = crate::type_check::open(old) == Some(crate::type_check::Open::Question);
    let heading = !found.data["invoice_detail_suggestions"]["credit_note"].is_null();
    let settled = matches!(
        old.type_check,
        Some(crate::type_check::TypeCheck::Answered { .. })
    );
    let negative = new.amount.is_some_and(|amount| amount < 0.0);
    let credit = new.doc_type == "invoice" && !settled && (heading || negative);
    check(question || credit, Hold::CreditNote);
    let transfer = new.invoice_details.payment_method() == Some(PaymentMethod::Transfer);
    check(found.codes_unread && transfer, Hold::Codes);
    check(!unsaved_ibans(vendor, new, found).is_empty(), Hold::Iban);
    let price = crate::price_notice::stands_out(state, vendor, new);
    check(price == Some(StandsOut::MuchHigher), Hold::MuchHigher);
    check(price == Some(StandsOut::HigherThanAll), Hold::HigherThanAll);

    let accepted = || {
        state.documents.iter().filter(|doc| {
            doc.org_id == new.org_id
                && doc.id != new.id
                && doc.vendor_id.as_ref() == Some(&vendor.id)
                && doc.status == DocStatus::Accepted
                && doc.deleted_at.is_none()
        })
    };
    let mut currencies = accepted().filter_map(|doc| doc.currency.as_deref());
    let currency = new.currency.as_deref().unwrap_or_default();
    let known = currencies.any(|known| known == currency);
    let mut currencies = accepted().filter_map(|doc| doc.currency.as_deref());
    let any = currencies.any(|known| !known.is_empty());
    check(!currency.is_empty() && any && !known, Hold::OtherCurrency);
    let vat = plain(&vendor.profile.vat_id);
    let details = new.metadata.get("invoice_vendor_details");
    let printed = details.and_then(|details| details["vendor_vat_id"].as_str());
    let printed = plain(printed.unwrap_or_default());
    let differs = !vat.is_empty() && !printed.is_empty() && vat != printed;
    check(differs, Hold::OtherVatId);

    if let Some(email) = &new.email {
        // The day of the email, because the check can come much later.
        let arrived = if old.invoice_id.trim().is_empty() {
            old.date.parse().ok()
        } else {
            Some(old.created_at.date_naive())
        };
        let dates = new.date.parse::<NaiveDate>().ok().zip(arrived);
        check(
            dates.is_some_and(|(date, arrived)| date > arrived + AHEAD || date < arrived - YEAR),
            Hold::FarDate,
        );
        let address = email.from_address.as_str();
        let same = |known: &str| known.eq_ignore_ascii_case(address);
        let named = vendor.sender_addresses.iter().any(|known| same(known));
        let before = || {
            let mut docs = accepted().filter_map(|doc| doc.email.as_ref());
            docs.any(|email| same(&email.from_address))
        };
        check(!named && !before(), Hold::Sender);
        check(email.forged, Hold::Forged);
    }
    holds
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Accepted,
    /// It is not clear yet that it is an invoice, or BillCraft still reads it.
    Waits,
    /// A person has to compare it with another document first.
    SameInvoice,
    Held(Vec<Hold>),
}

/// Auto Accept reaches the pending document at `index`. `found` is what was read about it.
pub fn take(state: &mut State, index: usize, found: Option<&Found>) -> Outcome {
    let doc = &mut state.documents[index];
    if doc.status != DocStatus::Pending || doc.deleted_at.is_some() {
        return Outcome::Waits;
    }
    // A person looks at everything that they upload or scan.
    let Some(email) = &mut doc.email else {
        return Outcome::Waits;
    };
    // An email attachment has to be an invoice. The check goes on once that is known.
    let check = email.check.get_or_insert_default();
    check.auto_accept = true;
    check.hold.clear();
    if check.verdict != Verdict::Invoice {
        return Outcome::Waits;
    }
    let Some(found) = found.filter(|found| !found.reading) else {
        return Outcome::Waits;
    };
    let doc = &state.documents[index];
    let mut vendors = state.vendors.iter();
    let Some(vendor) = vendors.find(|vendor| doc.vendor_id.as_ref() == Some(&vendor.id)) else {
        return Outcome::Waits;
    };
    let result = filled(doc, &found.data).map_err(|hold| vec![hold]);
    let result = result.and_then(|new| {
        let holds = holds(state, vendor, doc, &new, found);
        holds.is_empty().then_some(new).ok_or(holds)
    });
    let doc = &mut state.documents[index];
    let check = doc.email.as_mut().and_then(|email| email.check.as_mut());
    match result {
        Err(holds) => {
            if let Some(check) = check {
                check.auto_accept = holds.iter().all(|hold| hold.passes());
                let reasons = holds.iter().map(|hold| hold.reason().to_owned());
                check.hold = reasons.collect();
            }
            Outcome::Held(holds)
        }
        Ok(mut new) => {
            if let Some(check) = check {
                check.auto_accept = false;
            }
            if crate::same_invoice::accept_later(doc) {
                return Outcome::SameInvoice;
            }
            new.email.clone_from(&doc.email);
            new.status = DocStatus::Accepted;
            new.auto_accepted = true;
            *doc = new;
            Outcome::Accepted
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
