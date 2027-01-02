//! Payment files: one SEPA credit transfer for several invoices, to upload to a bank.
use super::*;
use crate::invoice_details::{Discount, Field, PaymentMethod};
use crate::model::State as Saved;
use crate::payment::code::Transfer;
use crate::payment_file::{self as file, Account, Payment, PaymentFile};
use chrono::NaiveDate;

/// The transfer of an invoice as an entry of a file.
pub(super) fn payment(doc: &Document, transfer: Transfer) -> Payment {
    Payment {
        document: doc.id.clone(),
        vendor: doc.vendor.clone(),
        number: doc.invoice_id.clone(),
        transfer,
        discount: false,
    }
}

/// The files that can already pay the same invoice, the oldest first.
pub(super) fn containing<'a>(
    state: &'a Saved,
    org: &str,
    payment: &Payment,
) -> Vec<&'a PaymentFile> {
    let files = state.payment_files.iter();
    files
        .filter(|made| made.org_id == org && made.counts())
        .filter(|made| made.payments.iter().any(|other| file::same(other, payment)))
        .collect()
}

/// An invoice that can go into a file.
struct Ready {
    payment: Payment,
    notes: Vec<code::Note>,
    due: crate::financial::bank::due::Due,
    /// The reduced amount and the last day for it.
    discount: Option<(u64, NaiveDate)>,
    /// A cash discount that cannot be used.
    lost: Option<&'static str>,
}

fn ready(
    web: &Web,
    doc: &Document,
) -> Result<Result<Ready, Vec<String>>, (StatusCode, Json<Value>)> {
    if doc.invoice_details.payment_method().is_none() {
        let problem = "Nobody has chosen how this invoice is paid. Choose it in the invoice.";
        return Ok(Err(vec![problem.into()]));
    }
    let offer = match code::offer(web, doc)? {
        Ok(offer) => offer,
        Err(problems) => return Ok(Err(problems)),
    };
    let transfer = match file::prepare(offer.transfer, &doc.invoice_id) {
        Ok(transfer) => transfer,
        Err(problem) => return Ok(Err(vec![problem])),
    };
    let (mut discount, mut lost) = (None, None);
    if let Some((value, until)) = doc.invoice_details.discount() {
        match reduced(doc, &transfer, value, offer.due.part) {
            Ok(amount) => discount = Some((amount, until)),
            Err(reason) => lost = Some(reason),
        }
    }
    let mut notes = offer.notes;
    // Invoices that nobody opened, such as those from earlier versions, have no saved discount.
    if !doc.invoice_details.fields.contains_key(&Field::Discount) {
        let read = &payment::review_data(&web.app.store, doc).map_err(storage_failure)?
            ["invoice_detail_suggestions"];
        if !read["details"]["fields"]["discount"].is_null() || read["unclear_discount"] == true {
            notes.push(code::Note::info("The invoice mentions a cash discount that is not saved. Open the invoice to check it."));
        }
    }
    Ok(Ok(Ready {
        payment: payment(doc, transfer),
        notes,
        due: offer.due,
        discount,
        lost,
    }))
}

/// The amount less the cash discount, which only counts for the whole invoice.
fn reduced(
    doc: &Document,
    transfer: &Transfer,
    value: Discount,
    part: bool,
) -> Result<u64, &'static str> {
    let total = doc.amount.map(|total| (total * 100.0).round());
    let asked = file::cents(&transfer.amount);
    let whole = total
        .zip(asked)
        .filter(|(total, asked)| *total == *asked as f64);
    let Some((_, total)) = whole.filter(|_| !part) else {
        return Err(
            "The cash discount is not offered, because the amount to pay is not the invoice total.",
        );
    };
    value
        .reduced(total)
        .ok_or("The cash discount is not less than the amount to pay.")
}

fn listed(doc: &Document, org: &str) -> bool {
    doc.org_id == org
        && doc.status == DocStatus::Accepted
        && doc.deleted_at.is_none()
        && doc.doc_type == "invoice"
}

fn summary(made: &PaymentFile) -> Value {
    json!({
        "id": made.id,
        "created_on": made.written_at.date(),
        "created_at": made.created_at,
        "created_by": made.created_by,
        "account": made.account,
        "execute_on": made.execute_on,
        "total": file::amount(made.total()),
        "taken_back_at": made.taken_back_at,
        "payments": made.payments,
    })
}

/// Reading the texts of many invoices must not block other requests.
pub(super) async fn list(State(web): S, headers: HeaderMap) -> ApiResult {
    let org = org_of(&web, &headers)?;
    tokio::task::spawn_blocking(move || overview(&web, &org))
        .await
        .map_err(bad)?
}

fn overview(web: &Web, org: &Organization) -> ApiResult {
    let today = org.date(Utc::now());
    let earliest = file::next_banking_day(today);
    let docs: Vec<_> = web.app.store.read(|state| {
        let docs = state.documents.iter();
        docs.filter(|doc| listed(doc, &org.id)).cloned().collect()
    });
    let (mut rows, mut undecided) = (Vec::new(), 0);
    for doc in &docs {
        let confirmed = doc.payment_review.as_ref();
        let confirmed = confirmed.and_then(|review| review.fields.get("iban"));
        match doc.invoice_details.payment_method() {
            Some(PaymentMethod::Transfer) => {}
            Some(PaymentMethod::DirectDebit | PaymentMethod::Paid) => continue,
            // Most of them are from before anybody could say how an invoice is paid.
            None if !confirmed.is_some_and(Option::is_some) => {
                undecided += 1;
                continue;
            }
            None => {}
        }
        let due = doc.invoice_details.fields.get(&Field::DueDate);
        let due: Option<NaiveDate> = due.and_then(|due| due.as_ref()?.parse().ok());
        let mut row = json!({
            "id": doc.id, "vendor": doc.vendor, "number": doc.number_or_file(), "date": doc.date,
            "total": doc.amount, "currency": doc.currency, "due": due,
            "problems": [], "notes": [], "files": [],
        });
        let mut deadline = due;
        match ready(web, doc)? {
            Ok(found) => {
                if let Some((amount, until)) = found.discount {
                    row["discount"] = json!({"amount": file::amount(amount), "until": until,
                        "text": doc.invoice_details.discount().map(|(value, _)| value.text())});
                    if until >= earliest {
                        deadline = Some(due.map_or(until, |due| due.min(until)));
                    }
                }
                let lost = found.lost.map(|text| json!({"text": text, "check": false}));
                let notes = found.notes.iter().map(|note| json!(note)).chain(lost);
                row["notes"] = notes.collect();
                row["transfer"] = json!(found.payment.transfer);
                row["status"] = found
                    .due
                    .status
                    .map_or(json!("unknown"), |status| json!(status));
                row["files"] = web.app.store.read(|state| {
                    let files = containing(state, &org.id, &found.payment).into_iter();
                    files
                        .map(|made| json!({"id": made.id, "created_on": made.written_at.date()}))
                        .collect()
                });
            }
            Err(problems) => {
                // The payment is known or not wanted, so the invoice is no open one.
                let settled = crate::financial::bank::due::due(&web.app.store, &org.id, doc)
                    .map_err(financial::refused)?
                    .settled;
                if settled {
                    continue;
                }
                row["problems"] = json!(problems);
            }
        }
        row["deadline"] = json!(deadline);
        rows.push((deadline.is_none(), deadline, doc.date.clone(), row));
    }
    rows.sort_by(|a, b| (a.0, a.1, &a.2).cmp(&(b.0, b.1, &b.2)));
    let rows: Vec<_> = rows.into_iter().map(|(.., row)| row).collect();
    let files: Vec<_> = web.app.store.read(|state| {
        let files = state.payment_files.iter().rev();
        files
            .filter(|made| made.org_id == org.id)
            .take(50)
            .map(summary)
            .collect()
    });
    Ok(Json(json!({
        "accounts": org.payment_accounts,
        "holder": org.name,
        "today": today,
        "earliest": earliest,
        "latest": today + chrono::Days::new(file::MAX_DAYS_AHEAD),
        "rows": rows,
        "undecided": undecided,
        "files": files,
    })))
}

/// One invoice as the person saw it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Item {
    document: String,
    iban: String,
    payee: String,
    amount: String,
    /// With the cash discount.
    #[serde(default)]
    discount: bool,
    /// The files with this invoice that the person knows of, and still wants to pay it again.
    #[serde(default)]
    files: Vec<String>,
    /// The warnings that the person has checked.
    #[serde(default)]
    checked: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Order {
    /// The IBAN of the account that pays.
    account: String,
    execute_on: NaiveDate,
    items: Vec<Item>,
}

const CHANGED: &str = "An invoice changed in the meantime. Check the list again";

pub(super) async fn create(
    State(web): S,
    caller: Option<Extension<Caller>>,
    headers: HeaderMap,
    Json(order): Json<Order>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let person = match caller {
        Some(Extension(Caller::Person(person))) => person.name,
        Some(_) => String::new(),
        None => return Err(people_only("payment files")),
    };
    tokio::task::spawn_blocking(move || make(&web, &org, person, order))
        .await
        .map_err(bad)?
}

fn make(web: &Web, org: &Organization, person: String, order: Order) -> ApiResult {
    let conflict = |text: String| err(StatusCode::CONFLICT, text);
    let now = Utc::now();
    file::check_day(order.execute_on, org.date(now)).map_err(bad)?;
    if order.items.is_empty() {
        return Err(bad("Choose at least one invoice"));
    }
    if order.items.len() > file::MAX_PAYMENTS {
        return Err(bad(format!(
            "A file can have up to {} invoices",
            file::MAX_PAYMENTS
        )));
    }
    let mut accounts = org.payment_accounts.iter();
    let account = accounts.find(|account| account.iban == order.account);
    let account = account.ok_or_else(|| bad("Choose the account that pays"))?;
    let store = &web.app.store;
    // The vendors first, so that a later change of one is noticed below.
    let known_accounts = |state: &Saved| -> Vec<(String, String, Vec<String>)> {
        let vendors = state.vendors.iter().filter(|v| v.org_id == org.id);
        let ibans = |vendor: &Vendor| vendor.profile.ibans().map(str::to_owned).collect();
        vendors
            .map(|v| (v.id.clone(), v.name.clone(), ibans(v)))
            .collect()
    };
    let vendors = store.read(|state| known_accounts(state));
    let mut docs = Vec::new();
    let mut payments: Vec<Payment> = Vec::new();
    let mut read = Vec::new();
    for item in &order.items {
        let doc = store.read(|state| {
            let mut docs = state.documents.iter();
            docs.find(|doc| doc.id == item.document && listed(doc, &org.id))
                .cloned()
        });
        let doc = doc.ok_or_else(|| conflict(CHANGED.into()))?;
        let found = ready(web, &doc)?
            .map_err(|problems| conflict(format!("{}: {}", doc.label(), problems.join(" "))))?;
        let mut warnings = found.notes.iter().filter(|note| note.check);
        if !warnings.all(|note| item.checked.contains(&note.text)) {
            return Err(conflict(CHANGED.into()));
        }
        read.push((found.payment.clone(), found.notes));
        let mut payment = found.payment;
        if item.discount {
            let usable = found
                .discount
                .filter(|(_, until)| order.execute_on <= *until);
            let Some((amount, _)) = usable else {
                return Err(conflict(format!(
                    "{}: The cash discount is not possible on this execution date.",
                    doc.label()
                )));
            };
            payment.transfer.amount = file::amount(amount);
            payment.discount = true;
        }
        let transfer = &payment.transfer;
        if (&transfer.iban, &transfer.payee, &transfer.amount)
            != (&item.iban, &item.payee, &item.amount)
        {
            return Err(conflict(CHANGED.into()));
        }
        if transfer.iban == account.iban {
            return Err(conflict(format!(
                "{}: The payee has the same account as the one that pays.",
                doc.label()
            )));
        }
        if payments.iter().any(|other| file::same(other, &payment)) {
            return Err(conflict(format!(
                "{}: Another invoice in this file has the same number and the same IBAN.",
                doc.label()
            )));
        }
        payments.push(payment);
        docs.push(doc);
    }
    let made = PaymentFile {
        id: uuid::Uuid::new_v4().simple().to_string(),
        org_id: org.id.clone(),
        created_at: now,
        written_at: org.local(now),
        created_by: person,
        account: account.clone(),
        execute_on: order.execute_on,
        payments,
        taken_back_at: None,
    };
    let reply = summary(&made);
    // Reading many invoices takes a while, and the ERP can report a payment in the meantime.
    for (doc, before) in docs.iter().zip(&read) {
        let now = ready(web, doc)?.map(|found| (found.payment, found.notes));
        if now.as_ref() != Ok(before) {
            return Err(conflict(CHANGED.into()));
        }
    }
    // Two people can do this at the same time, so everything is compared again while nobody else writes.
    let refused = store.try_update(|state| {
        let saved = state.documents.iter().filter(|doc| doc.org_id == org.id);
        let known: HashMap<_, _> = saved.map(|doc| (&doc.id, doc)).collect();
        let same = |doc: &Document| known.get(&doc.id) == Some(&doc);
        if !docs.iter().all(same) || known_accounts(state) != vendors {
            return Ok(Some(CHANGED.to_owned()));
        }
        for ((item, payment), doc) in order.items.iter().zip(&made.payments).zip(&docs) {
            let files = containing(state, &org.id, payment);
            if let Some(earlier) = files.iter().rfind(|made| !item.files.contains(&made.id)) {
                return Ok(Some(format!(
                    "{} is already in the payment file from {}.",
                    doc.label(),
                    earlier.written_at.date()
                )));
            }
        }
        state.payment_files.push(made.clone());
        Ok(None)
    });
    match refused.map_err(storage_failure)? {
        Some(reason) => Err(conflict(reason)),
        None => Ok(Json(reply)),
    }
}

pub(super) async fn xml(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, (StatusCode, Json<Value>)> {
    let org = org_of(&web, &headers)?;
    let made = web.app.store.read(|state| {
        let mut files = state.payment_files.iter();
        files
            .find(|made| made.id == id && made.org_id == org.id)
            .cloned()
    });
    let made = made.ok_or_else(|| err(StatusCode::NOT_FOUND, "Payment file not found"))?;
    if !made.counts() {
        return Err(err(
            StatusCode::CONFLICT,
            "This payment file was taken back. Create a new one",
        ));
    }
    let headers = [
        (header::CONTENT_TYPE, "application/xml".to_owned()),
        (
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{}\"", made.file_name()),
        ),
        (header::CACHE_CONTROL, "no-store".to_owned()),
    ];
    Ok((headers, made.xml()).into_response())
}

pub(super) async fn take_back(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let found = web.app.store.try_update(|state| {
        let mut files = state.payment_files.iter_mut();
        let made = files.find(|made| made.id == id && made.org_id == org.id);
        Ok(made.map(|made| {
            made.taken_back_at.get_or_insert_with(Utc::now);
        }))
    });
    found
        .map_err(storage_failure)?
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "Payment file not found"))?;
    ok()
}

#[derive(Deserialize)]
pub(super) struct Accounts {
    accounts: Vec<Account>,
}

pub(super) async fn save_accounts(
    State(web): S,
    headers: HeaderMap,
    Json(body): Json<Accounts>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let accounts = file::accounts(body.accounts).map_err(bad)?;
    let saved = web.app.store.try_update(|state| {
        let mut orgs = state.organizations.iter_mut();
        let found = orgs.find(|known| known.id == org.id);
        let found = found.ok_or_else(|| anyhow::anyhow!("Unknown organization"))?;
        found.payment_accounts = accounts.clone();
        Ok(())
    });
    saved.map_err(storage_failure)?;
    Ok(Json(json!({ "accounts": accounts })))
}

#[cfg(test)]
mod tests;
