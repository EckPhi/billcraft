//! What BillCraft read in the invoices of a test integration, and removing them.
use super::*;
use crate::pdf_text::PdfText;
use crate::test_invoices as invoices;

/// The newest invoices whose values are compared.
const SHOWN: usize = 100;

fn check(
    web: &Web,
    headers: &HeaderMap,
    id: &str,
) -> Result<Organization, (StatusCode, Json<Value>)> {
    let org = check_integration(web, headers, id)?;
    let test = web.app.store.read(|state| {
        let mut integrations = state.integrations.iter();
        integrations.any(|found| found.id == id && found.kind == invoices::KIND)
    });
    if !test {
        return Err(err(
            StatusCode::NOT_FOUND,
            "This integration makes no test invoices",
        ));
    }
    Ok(org)
}

pub(super) async fn results(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    let org = check(&web, &headers, &id)?;
    // This reads the text of many documents, so it runs off the async workers.
    let compared = tokio::task::spawn_blocking(move || compared(&web, &org.id, &id)).await;
    compared.map_err(|error| storage_failure(error.into()))?
}

fn compared(web: &Web, org: &str, id: &str) -> ApiResult {
    let (docs, total) = web.app.store.read(|state| {
        let docs = state.documents.iter();
        let mut docs: Vec<_> = docs
            .filter(|doc| doc.org_id == org && invoices::made_by(doc, id))
            .collect();
        let total = docs.len();
        docs.sort_by_key(|doc| std::cmp::Reverse(doc.created_at));
        let docs = docs.into_iter().take(SHOWN).cloned();
        (docs.collect::<Vec<_>>(), total)
    });
    let mut list = Vec::new();
    for doc in docs {
        let Some(known) = invoices::expected(&doc) else {
            continue;
        };
        let text = web.app.store.pdf_text(&doc).map_err(storage_failure)?;
        let found = payment::review_data(&web.app.store, &doc).map_err(storage_failure)?;
        let analyzed = !found["analysis"].is_null();
        let (state, fields) = match &text {
            PdfText::Pending if !analyzed => ("waiting", Vec::new()),
            PdfText::Read(read) if read.missing_tool && !analyzed => ("no_tool", Vec::new()),
            _ => (
                "read",
                invoices::compare(known, |field| read(&found, field)),
            ),
        };
        list.push(json!({
            "id": doc.id, "deleted": doc.deleted_at.is_some(), "status": doc.status,
            "vendor": known["vendor"], "number": known["invoice_id"],
            "layout": doc.metadata["test_invoice"]["layout"],
            "format": doc.metadata["test_invoice"]["format"],
            "state": state, "fields": fields,
        }));
    }
    Ok(Json(json!({"invoices": list, "total": total})))
}

/// The value that the review of the document suggests for a field.
pub(crate) fn read(found: &Value, field: &str) -> Option<String> {
    let value = |suggestion: &Value| suggestion["value"].as_str().map(str::to_owned);
    let suggested = |name: &str| value(&found["invoice_suggestions"][name]);
    let details = &found["invoice_detail_suggestions"];
    let detail = |name: &str| value(&details["details"]["fields"][name]);
    match field {
        "type" => {
            let credit = !details["credit_note"].is_null();
            Some(if credit { "credit_note" } else { "invoice" }.into())
        }
        "amount" => suggested("amount").or_else(|| detail("total")),
        "iban" => {
            let ibans = found["found_ibans"].as_array()?;
            let ibans: Vec<_> = ibans
                .iter()
                .filter_map(|row| row["iban"].as_str())
                .collect();
            Some(ibans.join(", "))
        }
        "vendor" | "invoice_id" | "date" | "currency" => suggested(field),
        _ => detail(field),
    }
}

pub(super) async fn delete(State(web): S, headers: HeaderMap, Path(id): Path<String>) -> ApiResult {
    check(&web, &headers, &id)?;
    let running = web.app.current.lock().unwrap().as_ref().is_some_and(|run| {
        let mut items = run.items.iter();
        items.any(|item| {
            item.integration_id == id && item.finished_at.is_none() && item.status != "skipped"
        })
    });
    if running {
        return Err(bad("Wait until this integration has finished running"));
    }
    let deleted = invoices::delete_all(&web.app.store, &id).map_err(storage_failure)?;
    Ok(Json(json!({"deleted": deleted})))
}

#[cfg(test)]
mod tests;
