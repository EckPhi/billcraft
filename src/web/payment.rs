//! Narrow payment endpoints: do not call the general document patch/export pathways.
use super::*;
use crate::payment::key::{self, SavedKey};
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
fn config(web: &Web, org: &str) -> Result<OcrSettings, (StatusCode, Json<Value>)> {
    let settings = web.app.store.ocr_settings(org).map_err(storage_failure)?;
    Ok(settings.unwrap_or_default())
}

/// Why this installation cannot save keys, if so. Anyone who reaches a server without a password
/// could otherwise replace them, and a key must never be stored unencrypted.
fn key_problem(web: &Web) -> Option<String> {
    if let Err(problem) = password_problem(web) {
        return Some(problem.into());
    }
    web.app.store.read(|state| {
        let vault = &state.secrets.vault;
        if vault.encrypts() {
            return None;
        }
        let problem = vault.problem().unwrap_or_default();
        Some(format!("To save a key here, set up the encryption of saved credentials with {} first. {problem}", crate::secrets::FILE_VARIABLE).trim_end().into())
    })
}

/// Only the desktop app needs no password, as long as no other computer can reach it.
fn password_problem(web: &Web) -> Result<(), &'static str> {
    let window = web.app.store.read(|state| state.secrets.vault.in_window());
    let local = web
        .app
        .local_only
        .load(std::sync::atomic::Ordering::Relaxed);
    if web.password.is_some() || window && local {
        return Ok(());
    }
    Err("To manage keys here, protect the server with BC_PASSWORD or BC_PASSWORD_FILE first.")
}
pub(super) async fn get_settings(State(web): S, headers: HeaderMap) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let month = chrono::Utc::now().format("%Y-%m").to_string();
    let used = org.ocr_page_usage.get(&month).copied().unwrap_or(0);
    let settings = config(&web, &org.id)?;
    let keys = web.app.store.read(|state| {
        let db = web
            .app
            .store
            .db
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        key::overview(&db, &state.secrets.vault, &org.id)
    });
    let mut result = json!(&settings);
    result["key_configured"] = json!(settings.credentials_configured());
    result["key_source"] = match settings.saved_key {
        SavedKey::Usable(_) => json!("saved"),
        SavedKey::None if settings.key().is_some() => json!("server"),
        _ => Value::Null,
    };
    result["address"] = json!(settings.address());
    result["saved_keys"] = json!(keys.map_err(storage_failure)?);
    result["key_problem"] = json!(key_problem(&web));
    result["approval_required"] = json!(settings.approval_required());
    let google = ["eu", "us"].map(|region| (region, crate::payment::google::address(region)));
    result["addresses"] = json!({
        "mistral": crate::payment::plugin::mistral_addresses(),
        "google": BTreeMap::from(google),
    });
    result["usage_month"] = json!(month);
    result["pages_used"] = json!(used);
    result["pages_remaining"] = json!(settings
        .monthly_page_limit
        .map(|n| u64::from(n).saturating_sub(used)));
    result["model"] = json!(settings.model());
    result["mistral_template_fields"] = json!(crate::payment::mistral_template::catalog());
    Ok(Json(result))
}

/// Settings that no longer fit to what is stored.
#[derive(Debug)]
struct Refused(StatusCode, &'static str);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.1)
    }
}

impl std::error::Error for Refused {}

/// Whether a person allowed requests to this address. `settings` has the address that was allowed
/// before.
fn approve(settings: &OcrSettings, shown: Option<&Value>, address: &str) -> Result<(), Refused> {
    use crate::payment::Provider::{Google, Mistral};
    // The person enters the address of the other providers. These come from BillCraft, so a client
    // that does not send the address did not show it to anyone.
    let ours = matches!(settings.provider, Mistral | Google);
    let known = match shown {
        Some(shown) => shown == address,
        None => !ours || settings.approved_address == address,
    };
    let message =
        "The address of the provider is new. Check and approve it under Settings → Plugins";
    known
        .then_some(())
        .ok_or(Refused(StatusCode::CONFLICT, message))
}

pub(super) async fn put_settings(
    State(web): S,
    headers: HeaderMap,
    Json(mut payload): Json<Value>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let mut take = |name| {
        payload
            .as_object_mut()
            .and_then(|payload| payload.remove(name))
    };
    let entered = take("key").filter(|key| !key.is_null());
    // The address that the person saw when they allowed the requests.
    let shown = take("address").filter(|address| !address.is_null());
    // Only a draft, so it must not turn off what somebody else turned on meanwhile.
    let draft = take("draft") == Some(json!(true));
    let limit_present = payload.get("monthly_page_limit").is_some();
    let template_present = payload.get("mistral_template").is_some();
    let mut settings: OcrSettings = serde_json::from_value(payload)
        .map_err(|_| err(StatusCode::UNPROCESSABLE_ENTITY, "Invalid OCR settings"))?;
    settings.approved_address.clear();
    settings.retain_active().map_err(bad)?;
    let address = settings.address();
    let allowed = address.clone();
    let entered = match entered {
        None => None,
        Some(entered) => {
            if uses_bearer(&headers) {
                return Err(err(StatusCode::FORBIDDEN, "Sign in to save a key"));
            }
            if let Some(problem) = key_problem(&web) {
                return Err(err(StatusCode::FORBIDDEN, problem));
            }
            let address = address.ok_or_else(|| bad("Enter the address of the provider first"))?;
            let entered = entered.as_str().unwrap_or_default();
            let entered = key::check(settings.provider, entered).map_err(bad)?;
            Some((settings.provider, address, entered.to_owned()))
        }
    };
    // Together, so that nothing is ever sent with the new settings but another key.
    web.app
        .store
        .try_update_with(
            |s| {
                let org = s.organizations.iter_mut().find(|o| o.id == org.id);
                let org = org.ok_or(Refused(StatusCode::NOT_FOUND, "Unknown organization"))?;
                let before = &org.payment_ocr;
                if draft && before.enabled {
                    return Err(Refused(
                        StatusCode::CONFLICT,
                        "Text recognition was turned on meanwhile. Reload the page",
                    )
                    .into());
                }
                settings
                    .approved_address
                    .clone_from(&before.approved_address);
                if settings.enabled {
                    let allowed = allowed.unwrap_or_default();
                    approve(&settings, shown.as_ref(), &allowed)?;
                    settings.approved_address = allowed;
                }
                if !limit_present {
                    settings.monthly_page_limit = before.monthly_page_limit;
                }
                if !template_present {
                    settings
                        .mistral_template
                        .clone_from(&before.mistral_template);
                }
                org.payment_ocr = settings;
                Ok(())
            },
            |db, state| match &entered {
                None => Ok(()),
                Some((provider, address, entered)) => {
                    let vault = &state.secrets.vault;
                    key::save(db, vault, &org.id, *provider, address, entered)
                }
            },
        )
        .map_err(|error| match error.downcast_ref::<Refused>() {
            Some(Refused(status, message)) => err(*status, *message),
            None => storage_failure(error),
        })?;
    get_settings(State(web), headers).await
}

pub(super) async fn remove_key(
    State(web): S,
    headers: HeaderMap,
    Path(provider): Path<crate::payment::Provider>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    password_problem(&web).map_err(|problem| err(StatusCode::FORBIDDEN, problem))?;
    // With the state locked as well, like the last check before an upload.
    let removed = web.app.store.read(|_| {
        let db = web.app.store.db.lock();
        let db = db.unwrap_or_else(|error| error.into_inner());
        key::remove(&db, &org.id, provider)
    });
    removed.map_err(|error| storage_failure(error.into()))?;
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
    let settings = config(web, &doc.org_id)?;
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
    let settings = config(&web, &doc.org_id)?;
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
    let settings = config(&web, &doc.org_id)?;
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
