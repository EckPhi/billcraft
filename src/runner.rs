//! "Collect all": runs integrations one after another, keeps their status for the Collect view,
//! runs on a schedule so a server keeps collecting, and sends new documents to exports.
use crate::cdp::Browser;
use crate::export::runtime::{Failure, Report};
use crate::model::*;
use crate::plugin_store::package::is_collector;
use crate::store::Store;
use anyhow::Result;
use chrono::{DateTime, Utc};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};

/// "Smart" runs skip integrations that collected within this many hours.
pub const SMART_SKIP_HOURS: i64 = 24;
pub const RUN_HISTORY: usize = 50;
/// Export status of an automatic export held back because a required tag is missing.
pub const BLOCKED: &str = "blocked";
/// Why an automatic export of a new invoice waits for its tagging rules.
pub const WAITING_FOR_TEXT: &str = "Waiting for the PDF text for tagging rules";

pub struct App {
    pub mcp: tokio::sync::Mutex<crate::mcp::Control>,
    pub store: Arc<Store>,
    pub headless: bool,
    pub live: Mutex<HashMap<String, Arc<Browser>>>,
    pub current: Mutex<Option<RunRecord>>,
    stop: AtomicBool,
    hints: Mutex<HashSet<String>>,
    /// Plugins waiting for the person to choose a config value, by integration id.
    choices: Mutex<HashMap<String, oneshot::Sender<Option<String>>>>,
    viewers: Mutex<HashMap<String, Instant>>,
    export_tx: mpsc::UnboundedSender<ExportJob>,
    pub web_url: Mutex<String>,
    /// Whether only this computer can reach the web interface.
    pub local_only: AtomicBool,
    /// The live browser screen (noVNC), when the server runs one.
    pub vnc: std::sync::OnceLock<crate::vnc::Vnc>,
}

pub enum ExportJob {
    /// One invoice, to all destinations that still need it. With `dest_id`, continues only the
    /// export there that waited.
    Auto {
        doc_id: String,
        dest_id: Option<String>,
    },
    Manual {
        doc_ids: Vec<String>,
        dest_id: Option<String>,
        partial: Vec<PartialDelivery>,
        send_partial: bool,
    },
}

/// One recorded partial delivery. The time tells it apart from a later one to the same place.
#[derive(Clone, Debug, PartialEq)]
pub struct PartialDelivery {
    pub doc_id: String,
    pub dest_id: String,
    pub timestamp: DateTime<Utc>,
}

impl PartialDelivery {
    pub fn of(doc: &Document, dest_id: &str, record: &ExportRecord) -> Self {
        Self {
            doc_id: doc.id.clone(),
            dest_id: dest_id.to_owned(),
            timestamp: record.timestamp,
        }
    }
}

/// `start_run` failed because another collection holds the single worker.
#[derive(Debug)]
pub struct RunBusy;
impl std::fmt::Display for RunBusy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("A collection is already running")
    }
}
impl std::error::Error for RunBusy {}

const LOG_SHORTENED: &str = "Earlier lines are only in the server log";

impl App {
    pub fn new(
        store: Arc<Store>,
        headless: bool,
    ) -> (Arc<App>, mpsc::UnboundedReceiver<ExportJob>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let app = Arc::new(App {
            mcp: tokio::sync::Mutex::new(crate::mcp::Control::default()),
            store,
            headless,
            live: Mutex::new(HashMap::new()),
            current: Mutex::new(None),
            stop: AtomicBool::new(false),
            hints: Mutex::new(HashSet::new()),
            choices: Mutex::new(HashMap::new()),
            viewers: Mutex::new(HashMap::new()),
            export_tx: tx,
            web_url: Mutex::new(String::new()),
            local_only: AtomicBool::new(false),
            vnc: std::sync::OnceLock::new(),
        });
        (app, rx)
    }

    pub fn stopping(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    pub fn request_stop(&self) {
        if self.current.lock().unwrap().is_some() {
            self.stop.store(true, Ordering::SeqCst);
        }
    }

    pub fn request_stop_for_org(&self, org: &str) -> bool {
        let current = self.current.lock().unwrap();
        if current.as_ref().is_some_and(|r| r.org_id == org) {
            self.stop.store(true, Ordering::SeqCst);
            true
        } else {
            false
        }
    }

    pub fn latest_run_for_org(&self, org: &str) -> Option<(RunRecord, bool)> {
        if let Some(r) = self
            .current
            .lock()
            .unwrap()
            .as_ref()
            .filter(|r| r.org_id == org)
            .cloned()
        {
            return Some((r, true));
        }
        self.store
            .read(|s| s.runs.iter().find(|r| r.org_id == org).cloned())
            .map(|r| (r, false))
    }

    pub fn is_running(&self) -> bool {
        self.current.lock().unwrap().is_some()
    }

    pub fn item_update(&self, integration_id: &str, f: impl FnOnce(&mut RunItem)) {
        if let Some(run) = self.current.lock().unwrap().as_mut() {
            if let Some(i) = run
                .items
                .iter_mut()
                .find(|i| i.integration_id == integration_id)
            {
                f(i);
            }
        }
    }

    pub fn item_log(&self, integration_id: &str, msg: String) {
        eprintln!("[{integration_id}] {msg}");
        self.item_update(integration_id, |i| {
            i.log
                .push(format!("{} {}", Utc::now().format("%H:%M:%S"), msg));
            if i.log.len() > 300 {
                i.log.remove(0);
                i.log[0] = LOG_SHORTENED.into();
            }
        });
    }

    /// The person pressed "I'm signed in" in the live browser view.
    pub fn hint_signed_in(&self, integration_id: &str) {
        self.hints
            .lock()
            .unwrap()
            .insert(integration_id.to_string());
    }

    pub fn take_signed_in_hint(&self, integration_id: &str) -> bool {
        self.hints.lock().unwrap().remove(integration_id)
    }

    /// Show `prompt` on the integration's run item and wait for `answer_choice`.
    /// The receiver gives `None` when the person cancels.
    pub fn ask_choice(
        &self,
        integration_id: &str,
        prompt: OptionPrompt,
    ) -> oneshot::Receiver<Option<String>> {
        let (tx, rx) = oneshot::channel();
        self.choices
            .lock()
            .unwrap()
            .insert(integration_id.to_string(), tx);
        self.item_update(integration_id, |i| {
            i.status = "choosing".into();
            i.prompt = Some(prompt);
        });
        rx
    }

    /// The prompt is over (answered, cancelled or the run stopped).
    pub fn end_choice(&self, integration_id: &str) {
        self.choices.lock().unwrap().remove(integration_id);
        self.item_update(integration_id, |i| i.prompt = None);
    }

    /// The person chose `value` (or cancelled with `None`) for the prompt `prompt_id`.
    pub fn answer_choice(
        &self,
        integration_id: &str,
        prompt_id: &str,
        value: Option<String>,
    ) -> std::result::Result<(), String> {
        let prompt = self
            .current
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|r| r.items.iter().find(|i| i.integration_id == integration_id))
            .and_then(|i| i.prompt.clone())
            .filter(|p| p.id == prompt_id)
            .ok_or("Nothing is waiting for this choice any more")?;
        if let Some(v) = &value {
            if !prompt.options.iter().any(|o| &o.value == v) {
                return Err("Choose one of the listed values".into());
            }
        }
        let tx = self
            .choices
            .lock()
            .unwrap()
            .remove(integration_id)
            .ok_or("Nothing is waiting for this choice any more")?;
        tx.send(value)
            .map_err(|_| "Nothing is waiting for this choice any more".to_string())
    }

    pub fn touch_viewer(&self, integration_id: &str) {
        self.viewers
            .lock()
            .unwrap()
            .insert(integration_id.to_string(), Instant::now());
    }

    pub fn has_viewer(&self, integration_id: &str) -> bool {
        self.viewers
            .lock()
            .unwrap()
            .get(integration_id)
            .map(|t| t.elapsed() < Duration::from_secs(10))
            .unwrap_or(false)
    }

    pub fn auto_export(&self, doc_id: String) {
        let dest_id = None;
        let _ = self.export_tx.send(ExportJob::Auto { doc_id, dest_id });
    }

    /// Continues an automatic export that waited. Failures at other destinations stay as they are.
    pub fn resume_export(&self, doc_id: String, dest_id: String) {
        let dest_id = Some(dest_id);
        let _ = self.export_tx.send(ExportJob::Auto { doc_id, dest_id });
    }

    /// `partial` lists the partial deliveries the person saw, and `send_partial` whether to send
    /// them again. Any that are not listed are left out.
    pub fn manual_export(
        &self,
        doc_ids: Vec<String>,
        dest_id: Option<String>,
        partial: Vec<PartialDelivery>,
        send_partial: bool,
    ) {
        let _ = self.export_tx.send(ExportJob::Manual {
            doc_ids,
            dest_id,
            partial,
            send_partial,
        });
    }

    /// Start "Collect all" (or the given integrations) in the background.
    /// mode: smart | ready | force, or sign-in (stop once signed in) | options (load the plugin's
    /// config choices). `interactive`: wait for the person to sign in.
    pub fn start_run(
        self: &Arc<Self>,
        mode: &str,
        trigger: &str,
        only: Option<Vec<String>>,
        interactive: bool,
        org: Option<String>,
    ) -> Result<String> {
        let mut cur = self.current.lock().unwrap();
        if cur.is_some() {
            return Err(RunBusy.into());
        }
        let (integrations, plugins, orgs) = self.store.read(|s| {
            (
                s.integrations.clone(),
                s.plugins.clone(),
                s.organizations.clone(),
            )
        });
        let now = Utc::now();
        let items: Vec<RunItem> = integrations
            .iter()
            .filter(|i| only.as_ref().map(|o| o.contains(&i.id)).unwrap_or(true))
            .filter(|i| org.as_ref().map(|o| &i.org_id == o).unwrap_or(true))
            .map(|i| {
                let mut reason = String::new();
                if only.is_none() && !i.in_run_all {
                    reason = "Not part of this run".into();
                } else if mode == "options" && i.kind != "plugin" {
                    reason = "Only website integrations have choices to load".into();
                } else if i.kind == "plugin"
                    && !crate::plugin_store::missing::collector_installed(
                        &plugins,
                        &i.org_id,
                        &i.plugin_id,
                    )
                {
                    reason = "The plugin is not installed".into();
                } else if i.kind == "email"
                    && i.email
                        .as_ref()
                        .map(|e| e.imap_server.is_empty())
                        .unwrap_or(true)
                {
                    reason = "Needs setup".into();
                } else if mode == "smart"
                    && i.last_run.status == "success"
                    && i.last_run
                        .at
                        .map(|t| (now - t).num_hours() < SMART_SKIP_HOURS)
                        .unwrap_or(false)
                {
                    reason = "Up to date".into();
                }
                RunItem {
                    integration_id: i.id.clone(),
                    org_name: orgs
                        .iter()
                        .find(|o| o.id == i.org_id)
                        .map(|o| o.name.clone())
                        .unwrap_or_default(),
                    name: i.name.clone(),
                    status: if reason.is_empty() {
                        "queued".into()
                    } else {
                        "skipped".into()
                    },
                    reason,
                    found: 0,
                    new: 0,
                    log: vec![],
                    started_at: None,
                    finished_at: None,
                    prompt: None,
                }
            })
            .collect();
        let run = RunRecord {
            id: new_id(),
            org_id: org.clone().unwrap_or_default(),
            started_at: now,
            finished_at: None,
            mode: mode.into(),
            trigger: trigger.into(),
            new_documents: 0,
            items,
        };
        let id = run.id.clone();
        self.stop.store(false, Ordering::SeqCst);
        *cur = Some(run);
        drop(cur);
        let app = self.clone();
        tokio::spawn(async move { app.execute(interactive).await });
        Ok(id)
    }

    async fn execute(self: Arc<Self>, interactive: bool) {
        let (run_id, queue, goal): (String, Vec<String>, crate::plugin::Goal) = {
            let cur = self.current.lock().unwrap();
            let run = cur.as_ref().unwrap();
            (
                run.id.clone(),
                run.items
                    .iter()
                    .filter(|i| i.status == "queued")
                    .map(|i| i.integration_id.clone())
                    .collect(),
                match run.mode.as_str() {
                    "sign-in" => crate::plugin::Goal::SignIn,
                    "options" => crate::plugin::Goal::LoadOptions,
                    _ => crate::plugin::Goal::Collect,
                },
            )
        };
        let sign_in_only = goal == crate::plugin::Goal::SignIn;
        // Test runs aren't collections: they don't change the integration's last run.
        let test_only = goal != crate::plugin::Goal::Collect;
        for id in queue {
            if self.stopping() {
                self.item_update(&id, |i| {
                    i.status = "stopped".into();
                    i.reason = "Stopped".into();
                });
                continue;
            }
            let Some(integration) = self
                .store
                .read(|s| s.integrations.iter().find(|i| i.id == id).cloned())
            else {
                continue;
            };
            self.item_update(&id, |i| {
                i.status = "checking".into();
                i.started_at = Some(Utc::now());
            });
            let outcome = if integration.kind == "email" && sign_in_only {
                // Testing an email integration: sign in to the mailbox only.
                match integration.email.as_ref().map(crate::email::test) {
                    Some(f) => match f.await {
                        Ok(boxes) => crate::plugin::Outcome {
                            status: "signed_in".into(),
                            message: format!("Signed in to the mailbox ({} folders)", boxes.len()),
                            found: 0,
                            new: 0,
                        },
                        Err(e) => crate::plugin::Outcome {
                            status: "failed".into(),
                            message: format!("{e:#}"),
                            found: 0,
                            new: 0,
                        },
                    },
                    None => crate::plugin::Outcome {
                        status: "failed".into(),
                        message: "No mailbox settings".into(),
                        found: 0,
                        new: 0,
                    },
                }
            } else if integration.kind == crate::test_invoices::KIND {
                if sign_in_only {
                    crate::plugin::Outcome {
                        status: "signed_in".into(),
                        message: "Test invoices need no sign-in".into(),
                        found: 0,
                        new: 0,
                    }
                } else {
                    let app = self.clone();
                    let (integration, run_id) = (integration.clone(), run_id.clone());
                    let made = tokio::task::spawn_blocking(move || {
                        crate::test_invoices::run(&app, &integration, &run_id)
                    });
                    made.await.unwrap_or_else(|error| crate::plugin::Outcome {
                        status: "failed".into(),
                        message: format!("Could not make test invoices: {error}"),
                        found: 0,
                        new: 0,
                    })
                }
            } else if integration.kind == "email" {
                crate::email::run(self.clone(), integration.clone(), run_id.clone()).await
            } else {
                let plugin = self.store.read(|s| {
                    s.plugins
                        .get(&integration.org_id, &integration.plugin_id)
                        .filter(|p| is_collector(&p.definition))
                        .map(|p| p.definition.clone())
                });
                match plugin {
                    None => crate::plugin::Outcome {
                        status: "failed".into(),
                        message: "The plugin is not installed".into(),
                        found: 0,
                        new: 0,
                    },
                    Some(def) => match crate::plugin::PluginRun::start(
                        self.clone(),
                        integration.clone(),
                        def,
                        run_id.clone(),
                    )
                    .await
                    {
                        Ok(r) => r.run(interactive || test_only, goal).await,
                        Err(e) => crate::plugin::Outcome {
                            status: "failed".into(),
                            message: e.to_string(),
                            found: 0,
                            new: 0,
                        },
                    },
                }
            };
            if !outcome.message.is_empty() {
                self.item_log(&id, outcome.message.clone());
            }
            self.item_update(&id, |i| {
                i.finished_at = Some(Utc::now());
                i.found = i.found.max(outcome.found);
                i.new = i.new.max(outcome.new);
                match outcome.status.as_str() {
                    "success" => i.status = "done".into(),
                    "signed_in" | "finished" => {
                        i.status = "done".into();
                        i.reason = outcome.message.clone();
                    }
                    "needs_sign_in" => {
                        i.status = "skipped".into();
                        i.reason = "Needs sign-in".into();
                    }
                    "needs_choice" => {
                        i.status = "skipped".into();
                        i.reason = outcome.message.clone();
                    }
                    "stopped" => {
                        i.status = "stopped".into();
                        i.reason = outcome.message.clone();
                    }
                    _ => {
                        i.status = "failed".into();
                        i.reason = outcome.message.clone();
                    }
                }
            });
            self.end_choice(&id);
            if test_only {
                // The old result no longer says what is wrong. The next run collects as usual.
                if matches!(outcome.status.as_str(), "success" | "signed_in") {
                    self.store.update(|s| {
                        let mut known = s.integrations.iter_mut();
                        if let Some(i) =
                            known.find(|i| i.id == id && i.last_run.status == "needs_sign_in")
                        {
                            i.last_run.status = "signed_in".into();
                            i.last_run.message.clear();
                        }
                    });
                }
                continue;
            }
            let last = LastRun {
                at: Some(Utc::now()),
                status: outcome.status.clone(),
                new_documents: outcome.new,
                found_documents: outcome.found,
                message: outcome.message.clone(),
            };
            self.store.update(|s| {
                if let Some(i) = s.integrations.iter_mut().find(|i| i.id == id) {
                    i.last_run = last;
                }
            });
        }
        let finished = {
            let mut cur = self.current.lock().unwrap();
            cur.take().map(|mut r| {
                r.finished_at = Some(Utc::now());
                r.new_documents = r.items.iter().map(|i| i.new).sum();
                r
            })
        };
        if let Some(run) = finished {
            self.store.update(|s| {
                s.runs.insert(0, run);
                s.runs.truncate(RUN_HISTORY);
            });
        }
    }

    /// The run in progress, or the latest finished one.
    pub fn latest_run(&self) -> Option<(RunRecord, bool)> {
        if let Some(r) = self.current.lock().unwrap().clone() {
            return Some((r, true));
        }
        self.store
            .read(|s| s.runs.first().cloned())
            .map(|r| (r, false))
    }
}

/// Every minute: start a scheduled collection when it's due.
pub async fn scheduler(app: Arc<App>) {
    tokio::time::sleep(Duration::from_secs(20)).await;
    loop {
        let (schedule, last) = app
            .store
            .read(|s| (s.settings.schedule.clone(), s.last_scheduled_run));
        let due = schedule.enabled
            && schedule.every_hours > 0
            && last
                .map(|t| (Utc::now() - t).num_minutes() >= schedule.every_hours as i64 * 60)
                .unwrap_or(true);
        if due && !app.is_running() {
            let mode = if schedule.mode.is_empty() {
                "smart".to_string()
            } else {
                schedule.mode.clone()
            };
            if app.start_run(&mode, "schedule", None, false, None).is_ok() {
                app.store
                    .update(|s| s.last_scheduled_run = Some(Utc::now()));
            }
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
}

/// Sends documents to export destinations, one job at a time.
pub async fn export_worker(app: Arc<App>, mut rx: mpsc::UnboundedReceiver<ExportJob>) {
    settle_interrupted(&app);
    while let Some(job) = rx.recv().await {
        let resumed = matches!(&job, ExportJob::Auto { dest_id, .. } if dest_id.is_some());
        let (doc_ids, dest_filter, manual, partial, send_partial) = match job {
            ExportJob::Auto { doc_id, dest_id } => {
                if dest_id.is_none() {
                    crate::type_check::export_waits(&app.store, &doc_id);
                }
                (vec![doc_id], dest_id, false, vec![], false)
            }
            ExportJob::Manual {
                doc_ids,
                dest_id,
                partial,
                send_partial,
            } => (doc_ids, dest_id, true, partial, send_partial),
        };
        let (docs, dests, blocked, contexts) = app.store.read(|s| {
            let catalog = crate::tags::Catalog::of(s);
            let docs: Vec<Document> = s
                .documents
                .iter()
                .filter(|d| doc_ids.contains(&d.id))
                .cloned()
                .collect();
            // A required group set to "error" without a tag keeps the invoice back.
            let blocked: HashMap<String, String> = docs
                .iter()
                .filter_map(|d| {
                    let names: Vec<&str> = catalog
                        .blocking(d)
                        .iter()
                        .map(|g| g.name.as_str())
                        .collect();
                    if !names.is_empty() {
                        Some((d.id.clone(), format!("Missing tag: {}", names.join(", "))))
                    } else if d.tags.awaiting_text && !manual {
                        // A tagging rule waits for the PDF text; `crate::rules::worker` sends it
                        // on once the rules have run with it.
                        Some((d.id.clone(), WAITING_FOR_TEXT.to_string()))
                    } else {
                        let question =
                            crate::type_check::open(d).map(crate::type_check::Open::reason);
                        question
                            .or(crate::same_invoice::hold(d))
                            .map(|reason| (d.id.clone(), reason.to_string()))
                    }
                })
                .collect();
            let dests: Vec<Destination> = s
                .destinations
                .iter()
                .filter(|d| dest_filter.as_ref().map(|f| &d.id == f).unwrap_or(true))
                .cloned()
                .collect();
            let contexts: HashMap<_, _> = docs
                .iter()
                .map(|d| (d.id.clone(), crate::classification::ExportContext::of(s, d)))
                .collect();
            (docs, dests, blocked, contexts)
        });
        for dest in dests {
            let todo: Vec<Document> = docs
                .iter()
                .filter(|d| crate::export::applies(d, &dest, manual))
                .filter(|d| {
                    let record = d.exports.get(&dest.id);
                    // Two jobs can continue the same export. The second must not send it again.
                    if resumed && record.is_none_or(|e| e.status != BLOCKED) {
                        return false;
                    }
                    let seen = partial
                        .iter()
                        .find(|p| p.doc_id == d.id && p.dest_id == dest.id);
                    // Sending again can duplicate the record, so a person decides about this exact
                    // state first. An earlier job may have changed it, or even completed it.
                    if let Some(seen) = seen {
                        return send_partial
                            && record
                                .is_some_and(|e| PartialDelivery::of(d, &dest.id, e) == *seen);
                    }
                    record.is_none_or(|e| !e.is_partial() && (manual || e.status != "completed"))
                })
                .cloned()
                .collect();
            // Without its exporter, the destination cannot send anything for now.
            let missing = app
                .store
                .read(|s| crate::plugin_store::missing::exporter_missing(s, &dest));
            // A manual export reports that as a failure, unless an automatic one already waits.
            let waits = |d: &Document| {
                let record = d.exports.get(&dest.id);
                missing.is_some() && (!manual || record.is_some_and(|e| e.status == BLOCKED))
            };
            let (held, mut todo): (Vec<Document>, Vec<Document>) = todo
                .into_iter()
                .partition(|d| blocked.contains_key(&d.id) || waits(d));
            // Automatic exports that wait for a tag or the exporter stay visible and are sent later
            // (see `crate::web::requeue_unblocked`); manual exports report missing tags to the person.
            for d in held.iter().filter(|d| !manual || waits(d)) {
                let reason = blocked.get(&d.id).or(missing.as_ref());
                let Some(reason) = reason.cloned() else {
                    continue;
                };
                let same = d
                    .exports
                    .get(&dest.id)
                    .is_some_and(|e| e.status == BLOCKED && e.error.as_ref() == Some(&reason));
                if !same {
                    mark(
                        &app,
                        &contexts,
                        std::slice::from_ref(&d.id),
                        &dest.id,
                        Progress::Blocked(reason),
                    );
                    // What it waits for may have arrived just before the record was saved, when
                    // nothing could see yet that this invoice waits.
                    crate::web::requeue_document(&app, &d.id);
                }
            }
            while !todo.is_empty() {
                // The destination or its exporter can change while a long job runs. Use the
                // current settings for each delivery, and stop once the destination is gone.
                let current = app
                    .store
                    .read(|s| s.destinations.iter().find(|d| d.id == dest.id).cloned());
                let Some(dest) = current else { break };
                todo.retain(|d| crate::export::applies(d, &dest, manual));
                // Someone can delete a document or stop the export of test invoices in the
                // meantime, and another document can turn out to be the same invoice.
                let (held, asked): (HashSet<String>, Vec<String>) = app.store.read(|s| {
                    let docs = s.documents.iter();
                    let docs = docs.filter(|d| todo.iter().any(|todo| todo.id == d.id));
                    let held = |d: &&Document| {
                        crate::same_invoice::open(d) || crate::export::hold(d).is_some()
                    };
                    let held: Vec<_> = docs.filter(held).collect();
                    let asked = held.iter().filter(|d| crate::same_invoice::open(d));
                    let asked = asked.map(|d| d.id.clone()).collect();
                    (held.iter().map(|d| d.id.clone()).collect(), asked)
                });
                todo.retain(|d| !held.contains(&d.id));
                for id in asked.iter().filter(|_| !manual) {
                    let reason = Progress::Blocked(crate::same_invoice::REASON.into());
                    mark(&app, &contexts, std::slice::from_ref(id), &dest.id, reason);
                    // The answer may have come just before the record was saved.
                    crate::web::requeue_document(&app, id);
                }
                let plugin = crate::export::plan(&app.store, &dest).map(|(_, manifest)| manifest);
                let batch = todo.len() > 1
                    && plugin
                        .as_ref()
                        .is_ok_and(|manifest| manifest.batches(&dest));
                let rest = todo.split_off(if batch { todo.len() } else { todo.len().min(1) });
                let docs = std::mem::replace(&mut todo, rest);
                if docs.is_empty() {
                    break;
                }
                let ids: Vec<_> = docs.iter().map(|d| d.id.clone()).collect();
                // Without this record, a crash after sending would leave no trace of the attempt.
                if !mark(&app, &contexts, &ids, &dest.id, Progress::Started) {
                    continue;
                }
                let result = match &plugin {
                    Ok(manifest) => {
                        let operation = if batch {
                            crate::export::runtime::Operation::Batch
                        } else {
                            crate::export::runtime::Operation::One
                        };
                        crate::export::dispatch(
                            &app.store,
                            &dest,
                            manifest.clone(),
                            operation,
                            &docs,
                            &contexts,
                        )
                        .await
                    }
                    Err(error) => Err(Failure::new(
                        FailureCode::InvalidConfiguration,
                        format!("{error:#}"),
                    )
                    .into()),
                };
                match result {
                    Ok(Report::Shared(reference, note)) => {
                        mark(
                            &app,
                            &contexts,
                            &ids,
                            &dest.id,
                            Progress::Completed(reference, note),
                        );
                    }
                    Ok(Report::Documents(reports)) => {
                        for (id, report) in reports {
                            let progress = match report {
                                Ok(reference) => Progress::Completed(reference, None),
                                Err(failure) => Progress::Failed(failure),
                            };
                            mark(&app, &contexts, &[id], &dest.id, progress);
                        }
                    }
                    Err(error) => {
                        mark(
                            &app,
                            &contexts,
                            &ids,
                            &dest.id,
                            Progress::Failed(Failure::from_error(error)),
                        );
                    }
                }
            }
        }
    }
}

/// Attempts without a result when the worker starts were interrupted. Show them as failed.
fn settle_interrupted(app: &App) {
    let interrupted = |s: &State| {
        let mut records = s.documents.iter().flat_map(|d| d.exports.values());
        records.any(|e| e.status == IN_PROGRESS)
    };
    if !app.store.read(interrupted) {
        return;
    }
    if let Err(error) = app.store.update_documents(|s| {
        let records = s.documents.iter_mut().flat_map(|d| d.exports.values_mut());
        for e in records.filter(|e| e.status == IN_PROGRESS) {
            e.status = "failed".into();
            e.code = Some(FailureCode::PartialDelivery);
            e.error = Some("BillCraft stopped before the result was known".into());
            e.existing.get_or_insert_default();
        }
    }) {
        eprintln!("Could not save interrupted exports: {error:#}");
    }
}

enum Progress {
    Started,
    Blocked(String),
    /// The reference, and what the delivery left out.
    Completed(String, Option<String>),
    Failed(Failure),
}

/// Returns whether the progress was saved.
fn mark(
    app: &App,
    contexts: &HashMap<String, crate::classification::ExportContext>,
    ids: &[String],
    dest: &str,
    progress: Progress,
) -> bool {
    let (status, failure, reference, note) = match progress {
        Progress::Started => (IN_PROGRESS, None, None, None),
        Progress::Blocked(reason) => (BLOCKED, Some((None, reason, None)), None, None),
        Progress::Completed(reference, note) => ("completed", None, Some(reference), note),
        Progress::Failed(f) => ("failed", Some((f.code, f.message, f.reference)), None, None),
    };
    let (code, error, created) = failure.map_or((None, None, None), |(code, error, reference)| {
        (code, Some(error), reference)
    });
    let saved = app.store.update_documents(|s| {
        for d in s.documents.iter_mut().filter(|d| ids.contains(&d.id)) {
            // The records of partial deliveries exist until a later delivery succeeds, whatever
            // else goes wrong in between. Each attempt can add one.
            let previous = d.exports.get(dest).filter(|_| status != "completed");
            let mut existing = previous.and_then(|e| e.existing.clone());
            let unresolved = status == IN_PROGRESS && previous.is_some_and(|e| e.is_partial());
            if unresolved || code == Some(FailureCode::PartialDelivery) {
                let references = existing.get_or_insert_default();
                references.extend(created.clone().filter(|r| !references.contains(r)));
            }
            d.exports.insert(
                dest.to_string(),
                ExportRecord {
                    status: status.into(),
                    timestamp: Utc::now(),
                    error: error.clone(),
                    code,
                    reference: reference.clone(),
                    note: note.clone(),
                    existing,
                    warnings: contexts
                        .get(&d.id)
                        .map(|c| c.classification.warnings())
                        .unwrap_or_default(),
                },
            );
            if status == "completed" {
                d.exported_at = Some(Utc::now());
            }
        }
    });
    if let Err(error) = &saved {
        eprintln!("Could not save export status: {error:#}");
    }
    saved.is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_shortened_log_says_so() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (app, _rx) = App::new(Arc::new(Store::open(dir.path())?), true);
        *app.current.lock().unwrap() = Some(serde_json::from_value(json!({
            "id": "run", "started_at": "2026-12-03T00:00:00Z", "finished_at": null,
            "mode": "force", "trigger": "manual", "new_documents": 0,
            "items": [{"integration_id": "i1", "name": "Mail", "status": "collecting",
                       "found": 0, "new": 0}]
        }))?);
        let log = || {
            app.current.lock().unwrap().as_ref().unwrap().items[0]
                .log
                .clone()
        };
        for n in 0..300 {
            app.item_log("i1", format!("line {n}"));
        }
        assert_eq!(log().len(), 300);
        assert!(log()[0].ends_with("line 0"));
        for n in 300..305 {
            app.item_log("i1", format!("line {n}"));
        }
        assert_eq!(log().len(), 300);
        assert_eq!(log()[0], LOG_SHORTENED);
        assert!(log()[1].ends_with("line 6") && log()[299].ends_with("line 304"));
        Ok(())
    }

    #[tokio::test]
    async fn choices_are_answered_once_and_only_with_offered_values() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Arc::new(Store::open(dir.path())?);
        let (app, _rx) = App::new(store, true);
        *app.current.lock().unwrap() = Some(serde_json::from_value(json!({
            "id": "run", "started_at": "2026-12-03T00:00:00Z", "finished_at": null,
            "mode": "options", "trigger": "manual", "new_documents": 0,
            "items": [{"integration_id": "i1", "name": "Portal", "status": "options",
                       "found": 0, "new": 0}]
        }))?);
        let prompt = |id: &str| OptionPrompt {
            id: id.into(),
            config: "teamId".into(),
            title: "Team".into(),
            options: ["a", "b"]
                .map(|v| ConfigOption {
                    value: v.into(),
                    label: v.into(),
                })
                .into(),
        };
        let item = |app: &App| app.current.lock().unwrap().as_ref().unwrap().items[0].clone();

        // Several accounts: only an offered value for the current question is accepted.
        let rx = app.ask_choice("i1", prompt("p1"));
        assert_eq!(item(&app).status, "choosing");
        assert_eq!(item(&app).prompt, Some(prompt("p1")));
        assert!(app.answer_choice("i1", "old", Some("a".into())).is_err());
        assert!(app.answer_choice("i1", "p1", Some("zzz".into())).is_err());
        assert!(app.answer_choice("other", "p1", Some("a".into())).is_err());
        app.answer_choice("i1", "p1", Some("b".into())).unwrap();
        assert_eq!(rx.await?, Some("b".into()));
        assert!(app.answer_choice("i1", "p1", Some("a".into())).is_err());
        app.end_choice("i1");
        assert_eq!(item(&app).prompt, None);

        // Cancellation reaches the waiting plugin as no value.
        let rx = app.ask_choice("i1", prompt("p2"));
        app.answer_choice("i1", "p2", None).unwrap();
        assert_eq!(rx.await?, None);
        app.end_choice("i1");

        // A question that is over can't be answered.
        let _rx = app.ask_choice("i1", prompt("p3"));
        app.end_choice("i1");
        assert!(app.answer_choice("i1", "p3", None).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn a_second_collection_reports_busy_as_a_typed_error() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Arc::new(Store::open(dir.path())?);
        let (app, _rx) = App::new(store, true);
        // No await in between, so the spawned first run cannot have finished yet.
        app.start_run("ready", "manual", None, false, None)?;
        let error = app
            .start_run("ready", "manual", None, false, None)
            .unwrap_err();
        assert!(error.is::<RunBusy>());
        assert_eq!(error.to_string(), "A collection is already running");
        Ok(())
    }

    #[tokio::test]
    async fn classified_folders_retry_only_pending_destinations_and_keep_old_files() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Arc::new(Store::open(dir.path())?);
        let org = store.org("").id;
        let doc: Document = serde_json::from_value(json!({
            "id":"inv", "org_id":org, "type":"invoice", "date":"2026-12-01",
            "vendor":"Acme", "invoice_id":"42", "provider":"local", "pdf_file":"", "type_check": {"state": "answered"}, "created_at":"2026-12-01T00:00:00Z"
        }))?;
        store.store_document(doc, b"%PDF-1.7\nunique").ok().unwrap();
        let (group, tag) = store.update_documents(|s| {
            let g = crate::tags::create_group(s, &org, "Cost center", Requirement::Error).unwrap();
            let a = crate::tags::create_tag(s, &org, "Automatic", Some(&g.id)).unwrap();
            let b = crate::tags::create_tag(s, &org, "Manual", Some(&g.id)).unwrap();
            crate::tags::create_group(s, &org, "Project", Requirement::Warning).unwrap();
            s.documents[0].tags.automatic = vec![a.id];
            s.documents[0].tags.manual = vec![b.id.clone()];
            s.organizations[0].export_pattern.sub_path_pattern = format!("{{{{groups.{}}}}}",g.id);
            for id in ["one","two"] {
                crate::export::package::add_test_destination(s, json!({
                    "id":id,"org_id":org,"type":"filesystem","enabled":id=="one",
                    "fields":{"directoryPath":dir.path().join(id)},"created_at":"2026-12-01T00:00:00Z"
                }));
            }
            (g.id,b.id)
        })?;
        let (app, rx) = App::new(store.clone(), true);
        app.auto_export("inv".into());
        drop(app);
        export_worker_until_closed(store.clone(), rx).await;
        assert!(dir.path().join("one/Manual/42.pdf").is_file());
        store.read(|s| {
            let record = &s.documents[0].exports["one"];
            assert_eq!(record.status, "completed");
            assert_eq!(record.warnings[0].name, "Project");
            let old: ExportRecord = serde_json::from_value(
                json!({"status":"completed","timestamp":"2026-12-01T00:00:00Z"}),
            )
            .unwrap();
            assert!(old.warnings.is_empty());
        });
        store.update_documents(|s| {
            s.destinations[1].enabled = true;
            s.documents[0].tags.manual.clear();
            s.documents[0].tags.cleared_groups.push(group.clone());
        })?;
        let (app, rx) = App::new(store.clone(), true);
        app.auto_export("inv".into());
        drop(app);
        export_worker_until_closed(store.clone(), rx).await;
        store.read(|s| {
            assert_eq!(s.documents[0].exports["one"].status, "completed");
            assert_eq!(s.documents[0].exports["two"].status, BLOCKED);
        });
        store.update_documents(|s| {
            s.tags.iter_mut().find(|t| t.id == tag).unwrap().name = "Renamed".into();
            s.tag_groups
                .iter_mut()
                .find(|g| g.id == group)
                .unwrap()
                .name = "New group name".into();
            s.documents[0].tags.manual.push(tag);
        })?;
        let (app, rx) = App::new(store.clone(), true);
        assert_eq!(crate::web::requeue_unblocked(&app), 1);
        drop(app);
        export_worker_until_closed(store.clone(), rx).await;
        assert!(dir.path().join("one/Manual/42.pdf").is_file());
        assert!(!dir.path().join("one/Renamed").exists());
        assert!(dir.path().join("two/Renamed/42.pdf").is_file());
        Ok(())
    }

    /// Invoices missing a tag from an "error" group are held back; "warning" groups are not.
    #[tokio::test]
    async fn export_skips_invoices_missing_a_blocking_tag_group() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Arc::new(Store::open(dir.path())?);
        let org = store.org("").id;
        let docs = ["blocked", "warned", "tagged"].map(|id| {
            let doc: Document = serde_json::from_value(json!({
                "id": id, "org_id": org, "type": "invoice", "date": "2026-12-01",
                "vendor": "Acme", "invoice_id": id, "provider": "local", "pdf_file": "", "type_check": {"state": "answered"},
                "created_at": "2026-12-01T00:00:00Z"
            }))
            .unwrap();
            store.store_document(doc, id.as_bytes()).ok().unwrap()
        });
        store
            .update_documents(|s| {
                let cc = crate::tags::create_group(s, &org, "Cost center", Requirement::Error)?;
                let warn = crate::tags::create_group(s, &org, "Project", Requirement::Warning)?;
                let tag = crate::tags::create_tag(s, &org, "CC-1", Some(&cc.id))?;
                crate::tags::create_tag(s, &org, "P-1", Some(&warn.id))?;
                let catalog = crate::tags::Catalog {
                    tags: &s.tags,
                    groups: &s.tag_groups,
                };
                for d in s.documents.iter_mut().filter(|d| d.id != "blocked") {
                    catalog.assign(d, &tag.id)?;
                }
                crate::export::package::add_test_destination(
                    s,
                    json!({
                        "id": "folder", "org_id": org, "type": "filesystem", "enabled": true,
                        "fields": {"directoryPath": dir.path().join("out")},
                        "created_at": "2026-12-01T00:00:00Z"
                    }),
                );
                Ok::<_, String>(())
            })?
            .map_err(anyhow::Error::msg)?;
        let (app, rx) = App::new(store.clone(), true);
        let ids: Vec<String> = docs.iter().map(|d| d.id.clone()).collect();
        app.manual_export(ids, None, vec![], false);
        drop(app);
        export_worker_until_closed(store.clone(), rx).await;
        store.read(|s| {
            let status = |id: &str| {
                s.documents
                    .iter()
                    .find(|d| d.id == id)
                    .and_then(|d| d.exports.get("folder"))
                    .map(|e| e.status.clone())
            };
            assert_eq!(status("blocked"), None);
            assert_eq!(status("warned").as_deref(), Some("completed"));
            assert_eq!(status("tagged").as_deref(), Some("completed"));
        });

        // An automatic export records the hold-up, then goes out once the tag is there.
        let (app, rx) = App::new(store.clone(), true);
        app.auto_export("blocked".into());
        drop(app);
        export_worker_until_closed(store.clone(), rx).await;
        let record = store.read(|s| s.documents[0].exports["folder"].clone());
        assert_eq!(record.status, BLOCKED);
        assert_eq!(record.error.as_deref(), Some("Missing tag: Cost center"));
        store
            .update_documents(|s| {
                let catalog = crate::tags::Catalog {
                    tags: &s.tags,
                    groups: &s.tag_groups,
                };
                let tag = s.tags[0].id.clone();
                catalog.assign(&mut s.documents[0], &tag)
            })?
            .map_err(anyhow::Error::msg)?;
        let (app, rx) = App::new(store.clone(), true);
        assert_eq!(crate::web::requeue_unblocked(&app), 1);
        drop(app);
        export_worker_until_closed(store.clone(), rx).await;
        let record = store.read(|s| s.documents[0].exports["folder"].clone());
        assert_eq!(record.status, "completed");
        Ok(())
    }

    #[tokio::test]
    async fn automatic_export_waits_for_pdf_rules_then_sends_the_tagged_invoice() -> Result<()> {
        use crate::pdf_text::{Extraction, TextStatus};
        let dir = tempfile::tempdir()?;
        let store = Arc::new(Store::open(dir.path())?);
        let org = store.org("").id;
        let out = dir.path().join("out");
        store
            .update(|s| -> std::result::Result<(), String> {
                let tag = crate::tags::create_tag(s, &org, "Apollo", None)?;
                crate::rules::create_rule(
                    s,
                    &org,
                    serde_json::from_value(json!({
                        "name": "Apollo", "tags": [tag.id],
                        "conditions": [{"field": "pdf_contains", "text": "projekt apollo"}],
                    }))
                    .unwrap(),
                )?;
                crate::export::package::add_test_destination(
                    s,
                    json!({
                        "id": "folder", "org_id": org, "type": "filesystem", "enabled": true,
                        "fields": {"directoryPath": out},
                        "created_at": "2026-12-01T00:00:00Z"
                    }),
                );
                Ok(())
            })
            .map_err(anyhow::Error::msg)?;
        let doc: Document = serde_json::from_value(json!({
            "id": "inv", "org_id": org, "type": "invoice", "date": "2026-12-01",
            "vendor": "Acme", "invoice_id": "A-1", "provider": "local", "pdf_file": "", "type_check": {"state": "answered"},
            "created_at": "2026-12-01T00:00:00Z"
        }))?;
        let saved = store.store_document(doc, b"%PDF-1.7 apollo").ok().unwrap();
        assert!(saved.tags.awaiting_text);

        let (app, rx) = App::new(store.clone(), true);
        app.auto_export("inv".into());
        drop(app);
        export_worker_until_closed(store.clone(), rx).await;
        let record = store.read(|s| s.documents[0].exports["folder"].clone());
        assert_eq!(record.status, BLOCKED);
        assert_eq!(record.error.as_deref(), Some(WAITING_FOR_TEXT));

        // Nothing changes while the text is still missing.
        let (app, rx) = App::new(store.clone(), true);
        assert_eq!(crate::rules::settle_now(&app), 0);
        store.save_text(
            &org,
            &saved.pdf_sha256,
            &Extraction {
                status: TextStatus::Extracted,
                text: "Rechnung\nProjekt  Apollo".into(),
                pages: 1,
                ocr_pages: 0,
                ocr_text_pages: Vec::new(),
                e_invoice: None,
                unread_pages: 0,
                missing_tool: false,
                error: None,
            },
        )?;
        assert_eq!(crate::rules::settle_now(&app), 1);
        drop(app);
        export_worker_until_closed(store.clone(), rx).await;
        store.read(|s| {
            let d = &s.documents[0];
            assert!(!d.tags.awaiting_text);
            assert_eq!(d.tags.automatic, [s.tags[0].id.clone()]);
            assert_eq!(d.exports["folder"].status, "completed");
        });
        Ok(())
    }

    /// Runs the export worker until every job sent so far is done.
    async fn export_worker_until_closed(store: Arc<Store>, rx: mpsc::UnboundedReceiver<ExportJob>) {
        let (app, _unused) = App::new(store, true);
        export_worker(app, rx).await;
    }
}
