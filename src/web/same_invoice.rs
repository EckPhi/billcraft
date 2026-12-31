//! Two documents that seem to be the same invoice, and the answer of a person.
use super::*;
use crate::same_invoice::{differ, exported, in_erp, keep, monthly_exports, others, shown_number};

/// The document and those to compare it with, as far as they differ.
pub(super) async fn compare(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    let org = org_of(&web, &headers)?;
    let store = &web.app.store;
    let (docs, names) = store.read(|state| {
        let docs = || state.documents.iter().filter(|doc| doc.org_id == org.id);
        let this = docs().find(|doc| doc.id == id);
        let asks = |doc: &Document, other: &str| {
            others(doc).is_some_and(|with| with.iter().any(|known| known == other))
        };
        let related = this.map(|this| {
            let found = docs().filter(|doc| asks(this, &doc.id) || asks(doc, &this.id));
            let mut list = vec![this.clone()];
            list.extend(found.filter(|doc| doc.deleted_at.is_none()).cloned());
            list
        });
        let names: std::collections::HashMap<String, String> = state
            .destinations
            .iter()
            .map(|dest| (dest.id.clone(), dest.name.clone()))
            .collect();
        (related, names)
    });
    let docs = docs.ok_or_else(|| err(StatusCode::NOT_FOUND, "Not found"))?;
    let mut list = Vec::new();
    for (index, doc) in docs.iter().enumerate() {
        // Each of the others is compared with the first one.
        let compared: Vec<&Document> = match index {
            0 => docs[1..].iter().collect(),
            _ => vec![&docs[0]],
        };
        let (erp, monthly) = store
            .with_db(|db| anyhow::Ok((in_erp(db, doc)?, monthly_exports(db, doc)?)))
            .map_err(storage_failure)?;
        let mut sent: Vec<String> = Vec::new();
        for id in exported(doc).chain(&monthly) {
            let name = names.get(id).filter(|name| !name.is_empty());
            let name = name.map_or("a destination", String::as_str).to_owned();
            if !sent.contains(&name) {
                sent.push(name);
            }
        }
        if erp {
            sent.push("the ERP".into());
        }
        // Without a saved number, these are the values that the review suggests.
        let read = doc
            .same_invoice
            .as_ref()
            .and_then(|same| same.read.as_ref());
        let read = read.filter(|_| doc.invoice_id.trim().is_empty());
        let text = |saved: &str, read: Option<&String>| {
            let read = read.filter(|value| !value.is_empty());
            read.map_or(saved, String::as_str).to_owned()
        };
        list.push(json!({
            "id": doc.id, "vendor": doc.vendor, "type": doc.doc_type,
            "number": shown_number(doc, &compared),
            "date": text(&doc.date, read.map(|read| &read.date)),
            "total": doc.amount.or(read.and_then(|read| read.total)),
            "currency": text(doc.currency.as_deref().unwrap_or_default(), read.map(|read| &read.currency)),
            "file": doc.file_name(), "provider": doc.provider, "integration_id": doc.integration_id,
            "status": doc.status, "created_at": doc.created_at, "sent": sent,
        }));
    }
    let mut list = list.into_iter();
    Ok(Json(
        json!({"document": list.next(), "others": list.collect::<Vec<_>>()}),
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Answer {
    KeepThis,
    KeepOther,
    Different,
}

#[derive(Deserialize)]
pub(super) struct AnswerBody {
    other: String,
    answer: Answer,
}

pub(super) async fn answer(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<AnswerBody>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let other = body.other.as_str();
    let answered = web
        .app
        .store
        .update_documents(|state| match body.answer {
            Answer::KeepThis => keep(state, &org.id, &id, other),
            Answer::KeepOther => keep(state, &org.id, other, &id),
            Answer::Different => differ(state, &org.id, &id, other),
        })
        .map_err(storage_failure)?;
    if !answered {
        return Err(err(
            StatusCode::CONFLICT,
            "This question is already answered. Reload the page.",
        ));
    }
    crate::same_invoice::settle_now(&web.app);
    ok()
}
