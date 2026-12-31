//! The versioned read API for invoices and payments. See `docs/automation.md`.
use super::*;
use crate::financial::bank::records::{self, InvoiceQuery, PaymentQuery};
use crate::store::Store;
use axum::extract::rejection::QueryRejection;

/// A wrong filter is an error, because an ignored one would return too much.
async fn page<Q: Send + 'static, T: serde::Serialize + Send + 'static>(
    web: Arc<Web>,
    headers: HeaderMap,
    query: Result<Query<Q>, QueryRejection>,
    read: fn(&Store, &str, Q) -> Result<T, Error>,
) -> Response {
    let result = async {
        // An unknown organization never falls back to another one here.
        let org = org_for_write(&web, &headers)?;
        let Query(query) = query.map_err(|error| bad(error.body_text()))?;
        // This walks many invoices, so it runs off the async workers.
        let store = web.app.store.clone();
        let page = tokio::task::spawn_blocking(move || read(&store, &org.id, query)).await;
        reply(page.map_err(|error| storage_failure(error.into()))?)
    };
    ([(header::CACHE_CONTROL, "no-store")], result.await).into_response()
}

pub(in crate::web) async fn invoices(
    State(web): S,
    headers: HeaderMap,
    query: Result<Query<InvoiceQuery>, QueryRejection>,
) -> Response {
    page(web, headers, query, records::invoices).await
}

pub(in crate::web) async fn payments(
    State(web): S,
    headers: HeaderMap,
    query: Result<Query<PaymentQuery>, QueryRejection>,
) -> Response {
    page(web, headers, query, records::payments).await
}
