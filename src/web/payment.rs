//! Narrow payment endpoints: do not call the general document patch/export pathways.
use super::*;
use crate::payment::{storage::Job, Settings as OcrSettings};

fn document(
    web: &Web,
    headers: &HeaderMap,
    id: &str,
) -> Result<Document, (StatusCode, Json<Value>)> {
    let org = org_for_write(web, headers)?;
    web.app
        .store
        .read(|s| {
            s.documents
                .iter()
                .find(|d| d.id == id && d.org_id == org.id && d.deleted_at.is_none())
                .cloned()
        })
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "Unknown document"))
}
fn config(web: &Web, org: &str) -> OcrSettings {
    web.app.store.read(|s| {
        s.organizations
            .iter()
            .find(|o| o.id == org)
            .map(|o| o.payment_ocr.clone())
            .unwrap_or_default()
    })
}
pub(super) async fn get_settings(State(web): S, headers: HeaderMap) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let month = chrono::Utc::now().format("%Y-%m").to_string();
    let used = org.ocr_page_usage.get(&month).copied().unwrap_or(0);
    let settings = org.payment_ocr;
    let mut result = json!(&settings);
    result["key_configured"] = json!(settings.credentials_configured());
    result["usage_month"] = json!(month);
    result["pages_used"] = json!(used);
    result["pages_remaining"] = json!(settings
        .monthly_page_limit
        .map(|n| u64::from(n).saturating_sub(used)));
    result["model"] = json!(settings.model());
    result["mistral_template_fields"] = json!(crate::payment::mistral_template::catalog());
    Ok(Json(result))
}
pub(super) async fn put_settings(
    State(web): S,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let limit_present = payload.get("monthly_page_limit").is_some();
    let template_present = payload.get("mistral_template").is_some();
    let mut settings: OcrSettings = serde_json::from_value(payload)
        .map_err(|_| err(StatusCode::UNPROCESSABLE_ENTITY, "Invalid OCR settings"))?;
    settings.retain_active().map_err(bad)?;
    web.app
        .store
        .update_documents(|s| {
            if let Some(org) = s.organizations.iter_mut().find(|o| o.id == org.id) {
                if !limit_present {
                    settings.monthly_page_limit = org.payment_ocr.monthly_page_limit;
                }
                if !template_present {
                    settings
                        .mistral_template
                        .clone_from(&org.payment_ocr.mistral_template);
                }
                org.payment_ocr = settings;
            }
        })
        .map_err(storage_failure)?;
    get_settings(State(web), headers).await
}
pub(super) async fn template_schema(
    State(web): S,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> ApiResult {
    org_for_write(&web, &headers)?;
    let fields = serde_json::from_value::<Option<Vec<String>>>(payload["mistral_template"].clone())
        .map_err(bad)?;
    if let Some(fields) = fields.as_deref() {
        crate::payment::mistral_template::validate(fields).map_err(bad)?;
    }
    let schema = tokio::task::spawn_blocking(move || {
        crate::payment::mistral_template::response_schema(fields.as_deref())
    });
    Ok(Json(schema.await.map_err(bad)?.map_err(bad)?))
}

pub(super) async fn get(State(web): S, headers: HeaderMap, Path(id): Path<String>) -> ApiResult {
    let doc = document(&web, &headers, &id)?;
    Ok(Json(review_data(&web, &doc)?))
}

pub(super) fn review_data(web: &Web, doc: &Document) -> Result<Value, (StatusCode, Json<Value>)> {
    let settings = config(web, &doc.org_id);
    let fingerprint = settings.fingerprint();
    let job = web
        .app
        .store
        .payment_job(&doc.org_id, &doc.pdf_sha256, &fingerprint)
        .map_err(storage_failure)?;
    let mut job = job.unwrap_or_else(|| Job {
        status: if !settings.enabled {
            "disabled"
        } else if !settings.credentials_configured() {
            "unavailable"
        } else {
            "not_analyzed"
        }
        .into(),
        analysis: None,
        error: None,
    });
    let local_text = web.app.store.pdf_text(doc);
    if let Ok(crate::pdf_text::PdfText::Read(text)) = &local_text {
        crate::payment::invoice::include_local_payments(&mut job.analysis, text);
    }
    if let Some(analysis) = &mut job.analysis {
        crate::payment::invoice::enforce_invoice_transfer_amounts(analysis);
    }
    let review = doc.payment_review.clone().unwrap_or_default();
    let source_stale = review
        .sources
        .values()
        .chain(review.source.iter())
        .any(|source| {
            review.fingerprint != fingerprint
                || job
                    .analysis
                    .as_ref()
                    .is_none_or(|a| !a.instructions.iter().any(|i| i.id == source.id))
        });
    // Refresh cached suggestions for display while preserving the identities and
    // stored records used to match adoptions and saved source snapshots.
    if let Some(analysis) = &mut job.analysis {
        for instruction in &mut analysis.instructions {
            for (field, candidate) in instruction.printed.iter_mut().chain(&mut instruction.qr) {
                if candidate.state == "value" {
                    candidate.value = candidate.normalized(field);
                    if candidate.value.is_none() {
                        candidate.state = "invalid".into();
                    }
                }
            }
        }
    }
    let mut invoice_suggestions = job
        .analysis
        .as_ref()
        .map(|analysis| analysis.invoice.clone())
        .unwrap_or_default();
    if let Some(mut candidate) = invoice_suggestions.remove("amount") {
        if let Some(value) =
            crate::payment::invoice::invoice_total_from_quote(&candidate.evidence.quote)
        {
            candidate.value = value;
            invoice_suggestions.insert("amount".into(), candidate);
        }
    }
    let mut invoice_text_pending = false;
    if job
        .analysis
        .as_ref()
        .is_none_or(|analysis| analysis.classification != "standalone_slip")
        && invoice_suggestions.len() < crate::payment::invoice::FIELDS.len()
    {
        match local_text {
            Ok(crate::pdf_text::PdfText::Read(text)) => {
                for (field, suggestion) in crate::payment::invoice::from_pdf_text(&text) {
                    invoice_suggestions.entry(field).or_insert(suggestion);
                }
            }
            Ok(crate::pdf_text::PdfText::Pending) => invoice_text_pending = true,
            Err(_) => {}
        }
    }
    let comparisons: BTreeMap<_, _> = job
        .analysis
        .iter()
        .flat_map(|a| a.instructions.iter())
        .map(|i| {
            (
                i.id.clone(),
                crate::payment::FIELDS
                    .iter()
                    .map(|f| (*f, i.comparison(f)))
                    .collect::<BTreeMap<_, _>>(),
            )
        })
        .collect();
    Ok(
        json!({"invoice_field_sources":doc.metadata.get(crate::payment::invoice::FIELD_SOURCES),"status":job.status,"error":job.error,"analysis":job.analysis,"invoice_suggestions":invoice_suggestions,"invoice_details":doc.invoice_details,"mistral_template":if settings.provider == crate::payment::Provider::Mistral { &settings.mistral_template } else { &None },"invoice_detail_suggestions":job.analysis.as_ref().map(|analysis| &analysis.detailed_invoice),"invoice_text_pending":invoice_text_pending,"review":review,"source_stale":source_stale,"comparisons":comparisons,"enabled":settings.enabled,"key_configured":settings.credentials_configured(),"model":settings.model(),"provider":settings.provider}),
    )
}
pub(super) async fn analyze(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    let doc = document(&web, &headers, &id)?;
    let settings = config(&web, &doc.org_id);
    web.app
        .store
        .queue_payment(&doc.org_id, &doc.pdf_sha256, &settings.fingerprint(), true)
        .map_err(storage_failure)?;
    Ok(Json(json!({"status":"queued"})))
}
pub(super) async fn patch_review(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(patch): Json<Value>,
) -> ApiResult {
    let doc = document(&web, &headers, &id)?;
    let revision = patch["revision"]
        .as_u64()
        .ok_or_else(|| bad("Send current review revision"))?;
    let result = web
        .app
        .store
        .patch_payment_review(&doc.org_id, &doc.id, revision, &patch)
        .map_err(|error| {
            let msg = error.to_string();
            if msg == "Review changed; reload before saving"
                || msg == "Source instruction is no longer available"
            {
                err(StatusCode::CONFLICT, msg)
            } else {
                bad(msg)
            }
        })?;
    Ok(Json(json!(result)))
}
pub(super) async fn source(
    State(web): S,
    headers: HeaderMap,
    Path((id, page)): Path<(String, u32)>,
) -> Result<Response, (StatusCode, Json<Value>)> {
    let doc = document(&web, &headers, &id)?;
    let settings = config(&web, &doc.org_id);
    let job = web
        .app
        .store
        .payment_job(&doc.org_id, &doc.pdf_sha256, &settings.fingerprint())
        .map_err(storage_failure)?;
    let saved_payment_pages = doc
        .payment_review
        .iter()
        .flat_map(|review| review.sources.values().chain(review.source.iter()))
        .map(|source| {
            source
                .printed
                .values()
                .chain(source.qr.values())
                .map(|candidate| candidate.evidence.page)
                .chain(source.qr_code.iter().map(|code| code.evidence.page))
                .chain([source.evidence.page])
                .max()
                .unwrap_or_default()
        });
    let saved_invoice_pages = doc
        .metadata
        .get(crate::payment::invoice::FIELD_SOURCES)
        .and_then(|value| {
            serde_json::from_value::<crate::payment::invoice::FieldSources>(value.clone()).ok()
        })
        .into_iter()
        .flat_map(|sources| sources.into_values())
        .filter_map(|source| source.page());
    let pages = job
        .and_then(|job| job.analysis)
        .map(|analysis| analysis.pages)
        .into_iter()
        .chain(saved_payment_pages)
        .chain(saved_invoice_pages)
        .max()
        .unwrap_or_default();
    let local_pages = match web.app.store.pdf_text(&doc) {
        Ok(crate::pdf_text::PdfText::Read(text))
            if matches!(
                text.status,
                crate::pdf_text::TextStatus::Extracted | crate::pdf_text::TextStatus::Partial
            ) =>
        {
            text.pages
        }
        _ => 0,
    };
    if page == 0 || page > pages.max(local_pages) || page > 20 {
        return Err(err(StatusCode::NOT_FOUND, "Unknown source page"));
    }
    // Rendering has its own global bound; no unbounded concurrent Poppler subprocesses.
    static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    let _slot = SLOTS.try_acquire().map_err(|_| {
        err(
            StatusCode::TOO_MANY_REQUESTS,
            "Source viewer busy; try again",
        )
    })?;
    let path = web.app.store.pdf_path(&doc.pdf_file);
    let length = tokio::fs::metadata(&path)
        .await
        .map_err(|_| bad("Original PDF unavailable"))?
        .len();
    if length > 20 << 20 {
        return Err(bad("PDF exceeds source preview limit"));
    }
    let pdf = tokio::fs::read(path)
        .await
        .map_err(|_| bad("Original PDF unavailable"))?;
    let bytes = crate::payment::qr::render_page(&pdf, page)
        .await
        .map_err(|_| bad("Cannot render source page; install Poppler"))?;
    Ok((
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        bytes,
    )
        .into_response())
}
