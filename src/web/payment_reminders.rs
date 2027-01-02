//! The payment reminders of an invoice, and what people say about them.
use super::*;
use crate::payment_reminder::{self, View};
use crate::pdf_text::PdfText;

/// The reminder that a document is itself, and those about it.
#[derive(serde::Serialize)]
struct OfDocument {
    own: Option<View>,
    about: Vec<View>,
}

pub(super) async fn of_document(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    let doc = payment::document(&web, &headers, &id)?;
    let list = web
        .app
        .store
        .read(|state| payment_reminder::list(state, &doc.org_id));
    let (own, others): (Vec<_>, Vec<_>) = list.into_iter().partition(|view| view.id == id);
    let about = others.into_iter();
    let about = about.filter(|view| view.invoices.iter().any(|invoice| invoice.id == id));
    Ok(Json(json!(OfDocument {
        own: own.into_iter().next(),
        about: about.collect(),
    })))
}

#[derive(Deserialize)]
pub(super) struct Search {
    #[serde(default)]
    search: String,
}

fn unknown() -> (StatusCode, Json<Value>) {
    err(StatusCode::NOT_FOUND, "This payment reminder is gone")
}

pub(super) async fn choices(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<Search>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let store = &web.app.store;
    let found =
        store.read(|state| payment_reminder::choices(state, &org.id, &id, query.search.as_str()));
    found.map(|found| Json(json!(found))).ok_or_else(unknown)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Answer {
    /// Whether it is a payment reminder.
    is_reminder: Option<bool>,
    /// The invoices that it is about. Without any, BillCraft looks for them again.
    invoices: Option<Vec<String>>,
}

pub(super) async fn answer(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(answer): Json<Answer>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let store = &web.app.store;
    let doc = store.read(|state| {
        let mut docs = state.documents.iter();
        docs.find(|doc| doc.id == id && doc.org_id == org.id)
            .cloned()
    });
    // A PDF that BillCraft took for something else.
    let read = doc.filter(|_| answer.is_reminder == Some(true)).map(|doc| {
        let text = match store.pdf_text(&doc) {
            Ok(PdfText::Read(text)) => text.text,
            Ok(PdfText::Pending) | Err(_) => String::new(),
        };
        let subject = doc.email.as_ref().map_or("", |email| &email.subject);
        payment_reminder::read(subject, &text, &doc.date)
    });
    let known = store
        .update_documents(|state| {
            answer
                .is_reminder
                .is_none_or(|yes| payment_reminder::answer(state, &org.id, &id, yes, read))
                && answer
                    .invoices
                    .is_none_or(|invoices| payment_reminder::choose(state, &org.id, &id, &invoices))
        })
        .map_err(storage_failure)?;
    if !known {
        return Err(unknown());
    }
    // A PDF that is no reminder is checked again.
    store.rules_wanted.notify_one();
    ok()
}
