//! Narrow payment endpoints: do not call the general document patch/export pathways.
use super::*;
use crate::invoice_details::Field;
use crate::payment::invoice::UsualState;
use crate::payment::key::{self, SavedKey};
use crate::payment::{plugin, storage::Job, Settings as OcrSettings, Setup};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::sync::Mutex;

pub(super) fn document(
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
pub(super) fn config(web: &Web, org: &str) -> Result<Setup, (StatusCode, Json<Value>)> {
    let setup = web.app.store.ocr_setup(org).map_err(storage_failure)?;
    setup.ok_or_else(|| err(StatusCode::NOT_FOUND, "Unknown organization"))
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
    if access::protected(web).unwrap_or(false) || window && local {
        return Ok(());
    }
    Err("To manage keys here, protect the server with BC_PASSWORD or BC_PASSWORD_FILE first.")
}

/// Changes with every change of the settings.
fn revision_of(settings: &OcrSettings) -> String {
    use sha2::{Digest, Sha256};
    crate::store::hex(&Sha256::digest(json!(settings).to_string()))
}

pub(super) async fn get_settings(State(web): S, headers: HeaderMap) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let month = chrono::Utc::now().format("%Y-%m").to_string();
    let used = org.ocr_page_usage.get(&month).copied().unwrap_or(0);
    let setup = config(&web, &org.id)?;
    let (plugins, keys) = web.app.store.read(|state| {
        let db = web
            .app
            .store
            .db
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let keys = key::overview(&db, &state.secrets.vault, &org.id);
        (plugin::all(state.plugins.of(&org.id)), keys)
    });
    let local_problem = crate::payment::local::problem(&crate::pdf_text::Tools::from_env()).await;
    let mut result = json!(&setup.settings);
    result["revision"] = json!(revision_of(&setup.settings));
    result["local_problem"] = json!(local_problem);
    result["key_configured"] = json!(setup.credentials_configured());
    result["key_source"] = match setup.saved_key {
        SavedKey::Usable(_) => json!("saved"),
        SavedKey::None if setup.key().is_some() => json!("server"),
        _ => Value::Null,
    };
    result["plugin_missing"] = json!(setup.plugin_missing());
    result["address"] = json!(setup.address());
    result["saved_keys"] = json!(keys.map_err(storage_failure)?);
    result["key_problem"] = json!(key_problem(&web));
    result["approval_required"] = json!(setup.approval_required());
    // An updated plugin can need more than the saved settings have.
    let problem = setup.clone().check().err();
    let problem = problem.filter(|_| setup.settings.enabled && setup.plugin.is_some());
    result["problem"] = json!(problem.map(|problem| problem.to_string()));
    let plugins = plugins.into_iter().map(|plugin| {
        let id = plugin.definition.id.clone();
        let mut definition = json!(plugin.definition);
        definition["keyVariable"] = json!(crate::payment::default_variable(&id));
        (id, definition)
    });
    result["plugins"] = json!(plugins.collect::<BTreeMap<_, _>>());
    result["usage_month"] = json!(month);
    result["pages_used"] = json!(used);
    result["pages_remaining"] = json!(setup
        .settings
        .monthly_page_limit
        .map(|n| u64::from(n).saturating_sub(used)));
    result["template_fields"] = json!(crate::payment::mistral_template::catalog());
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

/// Whether a person allowed requests to this address. `setup` has the address that was allowed
/// before.
fn approve(setup: &Setup, shown: Option<&Value>, address: &str) -> Result<(), Refused> {
    // Some addresses come from the plugin. A client that does not send such an address did not
    // show it to anyone.
    let definition = setup.plugin.as_ref().map(|plugin| &plugin.definition);
    let entered = definition.is_some_and(|definition| definition.addresses().is_empty());
    let known = match shown {
        Some(shown) => shown == address,
        None => entered || setup.settings.approved_address == address,
    };
    let message =
        "The address of the provider is new. Check and approve it under Settings → Plugins";
    known
        .then_some(())
        .ok_or(Refused(StatusCode::CONFLICT, message))
}

/// A variable of the server can hold the key of another organization, so only an administrator
/// chooses one. The usual variable of the provider is there for everybody.
fn check_variable(
    caller: &Option<Extension<Caller>>,
    saved: &OcrSettings,
    settings: &OcrSettings,
) -> Result<(), (StatusCode, Json<Value>)> {
    let name = settings.key_env.as_str();
    let usual = crate::payment::default_variable(&settings.plugin);
    if is_admin(caller) || name.is_empty() || name == saved.key_env || usual == Some(name) {
        return Ok(());
    }
    Err(err(
        StatusCode::FORBIDDEN,
        "Only an administrator can choose another environment variable for the key",
    ))
}

pub(super) async fn put_settings(
    State(web): S,
    headers: HeaderMap,
    caller: Option<Extension<Caller>>,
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
    // The settings that the page showed. It sends all of them, so it must not undo later changes.
    let revision = take("revision").filter(|revision| !revision.is_null());
    let limit_present = payload.get("monthly_page_limit").is_some();
    let template_present = ["template", "mistral_template"]
        .iter()
        .any(|name| payload.get(name).is_some());
    let only_state = payload.as_object().is_some_and(|payload| {
        let mut names = payload.keys();
        !draft && names.all(|name| ["enabled", "plugin"].contains(&name.as_str()))
    });
    let mut settings: OcrSettings = serde_json::from_value(payload)
        .map_err(|_| err(StatusCode::UNPROCESSABLE_ENTITY, "Invalid OCR settings"))?;
    let outdated = |revision: &Value| *revision != revision_of(&org.payment_ocr);
    if revision.as_ref().is_some_and(outdated) {
        return Err(err(
            StatusCode::CONFLICT,
            "Somebody else changed these settings meanwhile. Reload the page",
        ));
    }
    check_variable(&caller, &org.payment_ocr, &settings)?;
    settings.approved_address.clear();
    settings.key_removed = false;
    let mut setup = web
        .app
        .store
        .read(|s| Setup::new(settings, s.plugins.of(&org.id)));
    // Turning text recognition off must work without the plugin or with settings that it does not
    // accept any more, and changes nothing else.
    let only_off =
        (only_state || setup.plugin.is_none()) && !setup.settings.enabled && entered.is_none();
    if !only_off {
        setup.check().map_err(bad)?;
    }
    let address = setup.address();
    let allowed = address.clone();
    let entered = entered
        .map(|entered| check_entered_key(&web, &headers, &setup, &entered))
        .transpose()?;
    let key_entered = entered.is_some();
    let key_optional = setup
        .plugin
        .as_ref()
        .and_then(|plugin| plugin.definition.key.as_ref())
        .is_some_and(|key| key.optional);
    // The identities of the settings before and after, if PDFs can wait for them.
    let carried = std::cell::RefCell::new(None);
    let plugin = setup.settings.plugin.clone();
    // Together, so that nothing is ever sent with the new settings but another key.
    web.app
        .store
        .try_update_with(
            |s| {
                let current = plugin::installed(s.plugins.of(&org.id), &plugin);
                if current.as_ref() != setup.plugin.as_deref() {
                    return Err(Refused(
                        StatusCode::CONFLICT,
                        "The plugin changed meanwhile. Reload the page",
                    )
                    .into());
                }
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
                if revision.is_some_and(|revision| revision != revision_of(before)) {
                    return Err(Refused(
                        StatusCode::CONFLICT,
                        "Somebody else changed these settings meanwhile. Reload the page",
                    )
                    .into());
                }
                if only_off {
                    if before.plugin != plugin {
                        let message = if setup.plugin.is_none() {
                            "The plugin for these settings is not installed"
                        } else {
                            "Another plugin is in use meanwhile. Reload the page"
                        };
                        return Err(Refused(StatusCode::CONFLICT, message).into());
                    }
                    org.payment_ocr.enabled = false;
                    return Ok(());
                }
                setup
                    .settings
                    .approved_address
                    .clone_from(&before.approved_address);
                setup.settings.key_removed =
                    before.key_removed && before.plugin == plugin && !key_entered && !key_optional;
                if setup.settings.enabled {
                    let allowed = allowed.unwrap_or_default();
                    approve(&setup, shown.as_ref(), &allowed)?;
                    setup.settings.approved_address = allowed;
                }
                let mut settings = setup.settings;
                if !limit_present {
                    settings.monthly_page_limit = before.monthly_page_limit;
                }
                if !template_present {
                    settings.template.clone_from(&before.template);
                }
                if before.enabled && settings.enabled {
                    let identities = (before.fingerprint(), settings.fingerprint());
                    *carried.borrow_mut() = Some(identities);
                }
                org.payment_ocr = settings;
                Ok(())
            },
            |db, state| {
                if let Some((old, new)) = &*carried.borrow() {
                    crate::payment::storage::carry_payments(db, &org.id, old, new)?;
                }
                let Some((address, entered)) = &entered else {
                    return Ok(());
                };
                let vault = &state.secrets.vault;
                key::save(db, vault, &org.id, &plugin, address, entered)
            },
        )
        .map_err(|error| match error.downcast_ref::<Refused>() {
            Some(Refused(status, message)) => err(*status, *message),
            None => storage_failure(error),
        })?;
    // PDFs may have waited for these settings or the key.
    web.app.store.payment_wanted.notify_one();
    get_settings(State(web), headers).await
}

/// The address and the key that a person entered for it.
fn check_entered_key(
    web: &Web,
    headers: &HeaderMap,
    setup: &Setup,
    entered: &Value,
) -> Result<(String, String), (StatusCode, Json<Value>)> {
    if uses_bearer(headers) {
        return Err(err(StatusCode::FORBIDDEN, "Sign in to save a key"));
    }
    if let Some(problem) = key_problem(web) {
        return Err(err(StatusCode::FORBIDDEN, problem));
    }
    let address = setup
        .address()
        .ok_or_else(|| bad("Enter the address of the provider first"))?;
    let used = setup.installed().map_err(bad)?.definition.key.as_ref();
    let kind = used
        .ok_or_else(|| bad("This plugin does not use a key"))?
        .kind;
    let entered = key::check(kind, entered.as_str().unwrap_or_default()).map_err(bad)?;
    Ok((address, entered.to_owned()))
}

/// Sends the included sample invoice with the entered settings, before they are saved. It counts
/// as one page.
pub(super) async fn test_settings(
    State(web): S,
    headers: HeaderMap,
    caller: Option<Extension<Caller>>,
    Json(mut payload): Json<Value>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    let mut take = |name| {
        let removed = payload
            .as_object_mut()
            .and_then(|payload| payload.remove(name));
        removed.filter(|value| !value.is_null())
    };
    let (entered, shown) = (take("key"), take("address"));
    let mut settings: OcrSettings = serde_json::from_value(payload)
        .map_err(|_| err(StatusCode::UNPROCESSABLE_ENTITY, "Invalid OCR settings"))?;
    check_variable(&caller, &org.payment_ocr, &settings)?;
    settings.enabled = true;
    settings.key_removed = false;
    settings
        .approved_address
        .clone_from(&org.payment_ocr.approved_address);
    let limit = settings.monthly_page_limit;
    let store = &web.app.store;
    let mut setup = store.read(|s| Setup::new(settings, s.plugins.of(&org.id)));
    setup.check().map_err(bad)?;
    let address = setup
        .address()
        .ok_or_else(|| bad("This plugin sends nothing, so there is nothing to test"))?;
    approve(&setup, shown.as_ref(), &address).map_err(|Refused(status, why)| err(status, why))?;
    setup.settings.approved_address = address;
    match entered {
        Some(entered) => {
            let (_, key) = check_entered_key(&web, &headers, &setup, &entered)?;
            setup.saved_key = SavedKey::Usable(key);
        }
        None => store
            .read(|state| {
                let db = store.db.lock().unwrap_or_else(|error| error.into_inner());
                key::load(&db, &state.secrets.vault, &org.id, &mut setup)
            })
            .map_err(storage_failure)?,
    }
    crate::payment::worker::test(&setup, &|| store.count_ocr_test(&org.id, limit))
        .await
        .map_err(|error| bad(format!("{error:#}")))?;
    ok()
}

pub(super) async fn remove_key(
    State(web): S,
    headers: HeaderMap,
    Path(plugin): Path<String>,
) -> ApiResult {
    let org = org_for_write(&web, &headers)?;
    password_problem(&web).map_err(|problem| err(StatusCode::FORBIDDEN, problem))?;
    // With the state locked as well, like the last check before an upload.
    let removed = web.app.store.read(|_| {
        let db = web.app.store.db.lock();
        let db = db.unwrap_or_else(|error| error.into_inner());
        key::remove(&db, &org.id, &plugin)
    });
    removed.map_err(|error| storage_failure(error.into()))?;
    // Without a key that does not fit any more, PDFs may continue.
    web.app.store.payment_wanted.notify_one();
    get_settings(State(web), headers).await
}

pub(super) async fn template_schema(
    State(web): S,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> ApiResult {
    #[derive(Deserialize)]
    struct Input {
        plugin: String,
        #[serde(default)]
        values: BTreeMap<String, String>,
        template: Option<Vec<String>>,
    }
    let org = org_for_write(&web, &headers)?;
    let input: Input = serde_json::from_value(payload).map_err(bad)?;
    if let Some(fields) = input.template.as_deref() {
        crate::payment::mistral_template::validate(fields).map_err(bad)?;
    }
    let plugin = web
        .app
        .store
        .read(|state| plugin::installed(state.plugins.of(&org.id), &input.plugin));
    let plugin = plugin.ok_or_else(|| bad("The plugin is not installed"))?;
    let schema = tokio::task::spawn_blocking(move || {
        let settings = json!(input.values);
        crate::payment::mistral_template::response_schema(
            &plugin,
            &settings,
            input.template.as_deref(),
        )
    });
    Ok(Json(schema.await.map_err(bad)?.map_err(bad)?))
}

pub(super) async fn get(State(web): S, headers: HeaderMap, Path(id): Path<String>) -> ApiResult {
    let doc = document(&web, &headers, &id)?;
    let data = review_data(&web.app.store, &doc);
    Ok(Json(data.map_err(storage_failure)?))
}

/// Everything that the review of a document shows and suggests. Auto Accept saves the same values.
pub(crate) fn review_data(store: &crate::store::Store, doc: &Document) -> anyhow::Result<Value> {
    review_data_with(store, doc, usual_payment(store, doc))
}

/// How the vendor of the document is usually paid.
pub(crate) fn usual_payment(
    store: &crate::store::Store,
    doc: &Document,
) -> Option<crate::invoice_details::PaymentMethod> {
    store.read(|state| {
        let mut vendors = state.vendors.iter();
        let vendor = vendors.find(|vendor| doc.vendor_id.as_ref() == Some(&vendor.id))?;
        vendor.usual_payment
    })
}

/// The same for a vendor that is usually paid like this.
pub(crate) fn review_data_with(
    store: &crate::store::Store,
    doc: &Document,
    usual: Option<crate::invoice_details::PaymentMethod>,
) -> anyhow::Result<Value> {
    let setup = store.ocr_setup(&doc.org_id)?;
    let setup = setup.ok_or_else(|| anyhow::anyhow!("Unknown organization"))?;
    let fingerprint = setup.settings.fingerprint();
    let job = store.payment_job(&doc.org_id, &doc.pdf_sha256, &fingerprint)?;
    let mut job = job.unwrap_or_else(|| Job {
        status: if !setup.settings.enabled {
            "disabled"
        } else if setup.plugin_missing() {
            "plugin_missing"
        } else if !setup.credentials_configured() {
            "unavailable"
        } else {
            "not_analyzed"
        }
        .into(),
        analysis: None,
        error: None,
    });
    if job.status == "queued" && setup.waits() {
        let missing = setup.plugin_missing();
        job.status = if missing {
            "plugin_missing"
        } else {
            "setup_needed"
        }
        .into();
    }
    let local_text = store.pdf_text(doc);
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
    let own = store.org(&doc.org_id).name;
    let read = match &local_text {
        Ok(crate::pdf_text::PdfText::Read(text)) => Some(text),
        _ => None,
    };
    let found = crate::payment::invoice::suggestions(job.analysis.as_ref(), read, &own);
    let mut invoice_suggestions = found.values;
    let invoice_text_pending =
        !found.complete && matches!(local_text, Ok(crate::pdf_text::PdfText::Pending));
    let mut detail_suggestions = job
        .analysis
        .as_ref()
        .map(|analysis| analysis.detailed_invoice.clone());
    let (mut e_invoice, mut ibans, mut collection) = (None, Vec::new(), false);
    let mut method = crate::payment::invoice::PaymentData::default();
    if let Ok(crate::pdf_text::PdfText::Read(text)) = &local_text {
        collection = crate::payment::invoice::mentions_collection(&text.text);
        ibans = crate::iban_check::found(text)
            .into_iter()
            .map(|(iban, page)| json!({"iban": iban, "page": page}))
            .collect();
        e_invoice = match &text.e_invoice {
            Some(crate::einvoice::Reading::Data(data)) => {
                data.complete(detail_suggestions.get_or_insert_default());
                method = data.payment_method();
                let shown = data.matches(&text.text);
                Some(json!({"format": data.format, "kind": data.kind, "matches": shown}))
            }
            Some(crate::einvoice::Reading::Error(error)) => Some(json!({"error": error})),
            None => None,
        };
    }
    if let Some(found) = &mut detail_suggestions {
        let (text, scanned) = read.map_or(("", &[][..]), |read| (&read.text, &read.ocr_text_pages));
        let ocr = |page| scanned.contains(&page);
        crate::payment::invoice::suggest_method(found, text, ocr, method.clone());
    }
    // What a person saved stays. Before the text is read, nobody knows whether the document says
    // something else.
    let text_pending = matches!(local_text, Ok(crate::pdf_text::PdfText::Pending));
    let complete = read.is_some_and(|read| {
        read.unread_pages == 0 && read.status != crate::pdf_text::TextStatus::Partial
    });
    let saved = doc.invoice_details.fields.get(&Field::PaymentMethod);
    let open = doc.status == DocStatus::Pending && !matches!(saved, Some(Some(_))) && !text_pending;
    let usual = usual.filter(|_| open).and_then(|usual| {
        let mut found = detail_suggestions.clone().unwrap_or_default();
        let text = read.map_or("", |read| &read.text);
        let usual =
            crate::payment::invoice::weigh_usual(&mut found, text, complete, &method, usual)?;
        // So does an empty choice. It can still say why it is open.
        if saved.is_some() && usual.state == UsualState::Used {
            return None;
        }
        detail_suggestions = Some(found);
        Some(usual)
    });
    let mut detail_suggestions = json!(detail_suggestions);
    if let Some(usual) = usual
        .as_ref()
        .filter(|usual| usual.state == UsualState::Used)
    {
        // No page shows it, so it has no evidence.
        detail_suggestions["details"]["fields"]["payment_method"] =
            json!({"value": usual.method, "vendor": true});
    }
    let layouts = store.read(|state| {
        let mut vendors = state.vendors.iter();
        let vendor = vendors.find(|vendor| doc.vendor_id.as_ref() == Some(&vendor.id));
        vendor.map(|vendor| vendor.layouts.clone())
    });
    let (differing, unproven) = match (layouts, read) {
        (Some(layouts), Some(text)) => super::layouts::apply(
            &layouts,
            doc,
            text,
            &mut invoice_suggestions,
            &mut detail_suggestions,
        ),
        _ => (json!({}), Vec::new()),
    };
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
    // Without the plugin, only the former settings say whether it recognizes fields.
    let definition = setup.plugin.as_ref().map(|plugin| &plugin.definition);
    let recognizes = definition.map_or_else(
        || crate::payment::key_place(&setup.settings.plugin) == "mistral",
        |definition| definition.recognizes_fields,
    );
    let template = setup.settings.template.as_ref().filter(|_| recognizes);
    Ok(
        json!({"invoice_field_sources":doc.metadata.get(crate::payment::invoice::FIELD_SOURCES),"status":job.status,"error":job.error,"analysis":job.analysis,"invoice_suggestions":invoice_suggestions,"invoice_details":doc.invoice_details,"template":template,"e_invoice":e_invoice,"found_ibans":ibans,"collection":collection,"invoice_detail_suggestions":detail_suggestions,"differing_places":differing,"unproven_places":unproven,"usual_payment":usual,"text_pending":text_pending,"invoice_text_pending":invoice_text_pending,"review":review,"source_stale":source_stale,"comparisons":comparisons,"enabled":setup.settings.enabled,"key_configured":setup.credentials_configured(),"plugin":setup.settings.plugin}),
    )
}
pub(super) async fn analyze(
    State(web): S,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult {
    let doc = document(&web, &headers, &id)?;
    let setup = config(&web, &doc.org_id)?;
    web.app
        .store
        .queue_payment(
            &doc.org_id,
            &doc.pdf_sha256,
            &setup.settings.fingerprint(),
            true,
        )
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
/// The PDF, if a person may see this page of it as evidence.
async fn source_pdf(
    web: &Web,
    headers: &HeaderMap,
    id: &str,
    page: u32,
) -> Result<(Vec<u8>, u32), (StatusCode, Json<Value>)> {
    let doc = document(web, headers, id)?;
    let setup = config(web, &doc.org_id)?;
    let job = web
        .app
        .store
        .payment_job(&doc.org_id, &doc.pdf_sha256, &setup.settings.fingerprint())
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
    let pages = pages.max(local_pages).min(20);
    if page == 0 || page > pages {
        return Err(err(StatusCode::NOT_FOUND, "Unknown source page"));
    }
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
    Ok((pdf, pages))
}

const PAGES: header::HeaderName = header::HeaderName::from_static("x-document-pages");

/// Rendering has its own global bound; no unbounded concurrent Poppler subprocesses.
fn viewer_slot() -> Result<tokio::sync::SemaphorePermit<'static>, (StatusCode, Json<Value>)> {
    static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    SLOTS.try_acquire().map_err(|_| {
        err(
            StatusCode::TOO_MANY_REQUESTS,
            "Source viewer busy; try again",
        )
    })
}

pub(super) async fn source(
    State(web): S,
    headers: HeaderMap,
    Path((id, page)): Path<(String, u32)>,
) -> Result<Response, (StatusCode, Json<Value>)> {
    let (pdf, pages) = source_pdf(&web, &headers, &id, page).await?;
    let _slot = viewer_slot()?;
    let bytes = crate::payment::qr::render_page(&pdf, page)
        .await
        .map_err(|_| bad("Cannot render source page; install Poppler"))?;
    Ok((
        [
            (header::CONTENT_TYPE, "image/png".to_owned()),
            (header::CACHE_CONTROL, "no-store".to_owned()),
            // How many pages can be shown.
            (PAGES, pages.to_string()),
        ],
        bytes,
    )
        .into_response())
}

/// The boxes around the values of a page, to pick a value for a field.
pub(super) async fn boxes(
    State(web): S,
    headers: HeaderMap,
    Path((id, page)): Path<(String, u32)>,
) -> Result<Response, (StatusCode, Json<Value>)> {
    let (pdf, _) = source_pdf(&web, &headers, &id, page).await?;
    // Saving opens the document again, and a scan takes seconds to read.
    type Read = ((Vec<u8>, u32), Value);
    static KNOWN: Mutex<VecDeque<Read>> = Mutex::new(VecDeque::new());
    let key = (Sha256::digest(&pdf).to_vec(), page);
    let known = || {
        let known = KNOWN.lock().unwrap_or_else(|error| error.into_inner());
        let found = known.iter().find(|(known, _)| *known == key);
        found.map(|(_, boxes)| boxes.clone())
    };
    let answer =
        |boxes: Value| Ok(([(header::CACHE_CONTROL, "no-store")], Json(boxes)).into_response());
    if let Some(boxes) = known() {
        return answer(boxes);
    }
    // Tesseract can need all processors for a page, so the next page waits.
    static SLOT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
    let _slot = SLOT.acquire().await;
    if let Some(boxes) = known() {
        return answer(boxes);
    }
    let boxes = crate::payment::boxes::read(&pdf, page)
        .await
        .map_err(|error| bad(error.to_string()))?;
    let readable = boxes.problem.is_none();
    let boxes = json!(boxes);
    if readable {
        let mut known = KNOWN.lock().unwrap_or_else(|error| error.into_inner());
        known.push_back((key, boxes.clone()));
        if known.len() > 40 {
            known.pop_front();
        }
    }
    answer(boxes)
}

#[derive(Deserialize)]
pub(super) struct Quote {
    quote: String,
}

/// Where a printed line is on its page. Values from the text of a PDF have no place of their own.
pub(super) async fn place(
    State(web): S,
    headers: HeaderMap,
    Path((id, page)): Path<(String, u32)>,
    Query(Quote { quote }): Query<Quote>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let (pdf, _) = source_pdf(&web, &headers, &id, page).await?;
    let _slot = viewer_slot()?;
    Ok(Json(
        json!({ "region": crate::payment::local::place(&pdf, page, &quote).await }),
    ))
}
