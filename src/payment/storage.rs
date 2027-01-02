//! Machine results are a rebuildable cache; human choices live in document JSON/portable backups.
use super::*;
use crate::store::Store;
use anyhow::{ensure, Result};
use rusqlite::{params, OptionalExtension};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Job {
    pub status: String,
    pub analysis: Option<Analysis>,
    pub error: Option<String>,
}
#[derive(Debug)]
pub struct PendingJob {
    pub org: String,
    pub hash: String,
    pub file: String,
    pub fingerprint: String,
    pub operation: Option<String>,
}
const INTERRUPTED: &str =
    "Interrupted analysis; request outcome unknown. Retry manually to avoid duplicate charges.";

/// Moves the PDFs that wait for text recognition to the identity of changed settings, because
/// nothing was sent for them. An entry that is already there only waits again when certainly
/// nothing was ever sent for it. Everything else is left to a person, because the provider may
/// have charged for it.
pub fn carry_payments(db: &rusqlite::Connection, org: &str, old: &str, new: &str) -> Result<()> {
    const WAITING: &str =
        "org_id = ?1 AND fingerprint = ?2 AND status = 'queued' AND operation IS NULL";
    if old == new {
        return Ok(());
    }
    db.execute(
        &format!(
            "INSERT INTO payment_analysis (org_id, pdf_sha256, fingerprint, status, unsent, updated_at)
             SELECT org_id, pdf_sha256, ?3, 'queued', 1, datetime('now') FROM payment_analysis WHERE {WAITING}
             ON CONFLICT DO UPDATE SET status = 'queued', error = NULL, updated_at = excluded.updated_at
             WHERE status IN ('failed', 'completed') AND unsent"
        ),
        params![org, old, new],
    )?;
    // A repeated analysis keeps the result of the one before, or that it may have been sent.
    db.execute(
        &format!("DELETE FROM payment_analysis WHERE {WAITING} AND result IS NULL AND unsent"),
        params![org, old],
    )?;
    db.execute(
        &format!(
            "UPDATE payment_analysis SET status = iif(result IS NULL, 'failed', 'completed'),
                 error = iif(result IS NULL, ?3, NULL)
             WHERE {WAITING}"
        ),
        params![org, old, INTERRUPTED],
    )?;
    Ok(())
}

/// Right before a PDF is sent. From then on, only a person repeats the request.
pub fn mark_sent(db: &rusqlite::Connection, job: &PendingJob) -> Result<()> {
    db.execute(
        "UPDATE payment_analysis SET unsent = 0
         WHERE org_id = ?1 AND pdf_sha256 = ?2 AND fingerprint = ?3",
        params![job.org, job.hash, job.fingerprint],
    )?;
    Ok(())
}

impl Store {
    pub fn payment_job(&self, org: &str, hash: &str, fingerprint: &str) -> Result<Option<Job>> {
        let db = self.db.lock().unwrap();
        let row: Option<(String,Option<String>,Option<String>)> = db.query_row("SELECT status,result,error FROM payment_analysis WHERE org_id=?1 AND pdf_sha256=?2 AND fingerprint=?3",params![org,hash,fingerprint],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        row.map(|(status, result, error)| {
            Ok(Job {
                status,
                analysis: result
                    .map(|s| serde_json::from_str::<Analysis>(&s))
                    .transpose()?
                    .map(|mut analysis| {
                        // Cached remote analysis predates per-candidate provenance. Local text is merged later.
                        if !matches!(
                            analysis.model.as_str(),
                            worker::LOCAL_MODEL | "local-pdf-text"
                        ) {
                            analysis
                                .invoice
                                .values_mut()
                                .for_each(|field| field.ocr = true);
                            analysis.detailed_invoice.mark_ocr(|_| true);
                            analysis.instructions.iter_mut().for_each(|instruction| {
                                instruction.printed_ocr = !instruction.printed.is_empty()
                            });
                        }
                        analysis
                    }),
                error,
            })
        })
        .transpose()
    }
    /// The cached analysis, combined with payment details in the PDF's own text.
    pub fn payment_evidence(
        &self,
        doc: &crate::model::Document,
        fingerprint: &str,
    ) -> Result<Option<Analysis>> {
        let mut analysis = self
            .payment_job(&doc.org_id, &doc.pdf_sha256, fingerprint)?
            .and_then(|job| job.analysis);
        if let crate::pdf_text::PdfText::Read(text) = self.pdf_text(doc)? {
            invoice::include_local_payments(&mut analysis, &text);
        }
        Ok(analysis)
    }
    pub fn queue_payment(
        &self,
        org: &str,
        hash: &str,
        fingerprint: &str,
        retry: bool,
    ) -> Result<()> {
        let db = self.db.lock().unwrap();
        let sql = if retry {
            "INSERT INTO payment_analysis (org_id,pdf_sha256,fingerprint,status,result,error,unsent,updated_at) VALUES (?1,?2,?3,'queued',NULL,NULL,1,datetime('now'))
             ON CONFLICT(org_id,pdf_sha256,fingerprint) DO UPDATE SET status='queued',error=NULL,updated_at=datetime('now') WHERE status NOT IN ('queued','processing')"
        } else {
            "INSERT OR IGNORE INTO payment_analysis (org_id,pdf_sha256,fingerprint,status,result,error,unsent,updated_at) VALUES (?1,?2,?3,'queued',NULL,NULL,1,datetime('now'))"
        };
        db.execute(sql, params![org, hash, fingerprint])?;
        drop(db);
        self.payment_wanted.notify_one();
        Ok(())
    }
    pub fn save_payment_analysis(
        &self,
        org: &str,
        hash: &str,
        fingerprint: &str,
        analysis: &Analysis,
    ) -> Result<()> {
        let db = self.db.lock().unwrap();
        let local_only = analysis.model == worker::LOCAL_MODEL;
        let cached = if local_only {
            db.query_row(
                "SELECT result FROM payment_analysis WHERE org_id=?1 AND pdf_sha256=?2 AND fingerprint=?3",
                params![org, hash, fingerprint],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten()
            .and_then(|json| serde_json::from_str::<Analysis>(&json).ok())
            .filter(|prior| prior.model != worker::LOCAL_MODEL && prior.pages == analysis.pages)
            .map(|prior| worker::with_cached_printed(analysis, prior))
        } else {
            None
        };
        let result = serde_json::to_string(cached.as_ref().unwrap_or(analysis))?;
        db.execute("INSERT INTO payment_analysis (org_id,pdf_sha256,fingerprint,status,result,error,updated_at) SELECT ?1,?2,?3,'completed',?4,NULL,datetime('now') WHERE EXISTS (SELECT 1 FROM documents WHERE org_id=?1 AND pdf_hash=?2)
            ON CONFLICT(org_id,pdf_sha256,fingerprint) DO UPDATE SET status='completed',operation=CASE WHEN ?5 THEN payment_analysis.operation ELSE NULL END,result=excluded.result,error=NULL,updated_at=excluded.updated_at",params![org,hash,fingerprint,result,local_only])?;
        self.same_invoice.read_again(org, hash);
        self.rules_wanted.notify_one();
        Ok(())
    }
    pub fn patch_payment_review(
        &self,
        org: &str,
        id: &str,
        revision: u64,
        patch: &Value,
    ) -> Result<Review> {
        // Resolve source evidence from our cache; never trust a client-supplied snapshot.
        let context = self
            .read(|s| {
                let doc = s
                    .documents
                    .iter()
                    .find(|d| d.org_id == org && d.id == id && d.deleted_at.is_none())?;
                let config = &s.organizations.iter().find(|o| o.id == org)?.payment_ocr;
                Some((doc.pdf_sha256.clone(), config.fingerprint()))
            })
            .ok_or_else(|| anyhow::anyhow!("Unknown document"))?;
        let mut sources = BTreeMap::new();
        let mut source_kinds = BTreeMap::new();
        if let Some(adoptions) = patch
            .get("adoptions")
            .filter(|v| v.as_object().is_none_or(|o| !o.is_empty()))
        {
            let adoptions = adoptions
                .as_object()
                .ok_or_else(|| anyhow::anyhow!("Invalid source selection"))?;
            let mut analysis = self
                .payment_job(org, &context.0, &context.1)?
                .and_then(|job| job.analysis);
            if let crate::pdf_text::PdfText::Read(text) =
                crate::database::pdf_text(&self.db.lock().unwrap(), org, &context.0)?
            {
                invoice::include_local_payments(&mut analysis, &text);
            }
            let mut analysis = analysis
                .ok_or_else(|| anyhow::anyhow!("Source instruction is no longer available"))?;
            invoice::enforce_invoice_transfer_amounts(&mut analysis);
            for (field, id) in adoptions {
                ensure!(
                    FIELDS.contains(&field.as_str()) && patch["fields"].get(field).is_some(),
                    "Source must belong to a changed field"
                );
                let selected = id
                    .as_str()
                    .or_else(|| id["instruction_id"].as_str())
                    .ok_or_else(|| anyhow::anyhow!("Invalid source selection"))?;
                let source = analysis
                    .instructions
                    .iter()
                    .find(|i| i.id == selected)
                    .ok_or_else(|| anyhow::anyhow!("Source instruction is no longer available"))?;
                let value = patch["fields"][field]
                    .as_str()
                    .and_then(|s| normalize(field, s));
                ensure!(
                    value.is_some()
                        && [source.printed.get(field), source.qr.get(field)]
                            .into_iter()
                            .flatten()
                            .any(|c| c.normalized(field) == value),
                    "Adopted value differs from source evidence"
                );
                let matches_printed = source
                    .printed
                    .get(field)
                    .is_some_and(|c| c.normalized(field) == value);
                let kind = id
                    .get("source")
                    .and_then(Value::as_str)
                    .unwrap_or(if matches_printed { "printed" } else { "qr" });
                ensure!(["printed", "qr"].contains(&kind), "Invalid evidence kind");
                let candidates = if kind == "printed" {
                    &source.printed
                } else {
                    &source.qr
                };
                ensure!(
                    candidates
                        .get(field)
                        .is_some_and(|c| c.normalized(field) == value),
                    "Adopted value differs from selected source"
                );
                let mut source = source.clone();
                source.printed_ocr &= kind == "printed";
                source_kinds.insert(field.clone(), kind.to_owned());
                sources.insert(field.clone(), source);
            }
        }
        self.update_documents(|s| -> Result<Review> {
            let doc = s
                .documents
                .iter_mut()
                .find(|d| d.org_id == org && d.id == id && d.deleted_at.is_none())
                .ok_or_else(|| anyhow::anyhow!("Unknown document"))?;
            let mut review = doc.payment_review.clone().unwrap_or_default();
            review.apply(revision, patch)?;
            if !sources.is_empty() {
                for field in sources.keys() {
                    review.manual_fields.remove(field);
                }
                review.sources.extend(sources);
                review.source_kinds.extend(source_kinds);
                review.fingerprint = context.1;
            }
            doc.payment_review = Some(review.clone());
            Ok(review)
        })?
    }
    /// The next jobs. Those of an organization whose OCR provider needs a person first wait.
    pub fn pending_payments(&self) -> Result<Vec<PendingJob>> {
        let waiting: Vec<String> = self.read(|state| {
            let orgs = state.organizations.iter();
            orgs.map(|org| &org.id)
                .filter(|org| {
                    let setup = self.ocr_setup_in(state, org).ok().flatten();
                    setup.is_some_and(|setup| setup.waits())
                })
                .cloned()
                .collect()
        });
        let waiting = serde_json::to_string(&waiting)?;
        let db = self.db.lock().unwrap();
        let mut stmt = db.prepare("SELECT p.org_id,p.pdf_sha256,min(json_extract(d.data,'$.pdf_file')),p.fingerprint,p.operation FROM payment_analysis p JOIN documents d ON d.org_id=p.org_id AND d.pdf_hash=p.pdf_sha256 WHERE p.status='queued' AND d.deleted_at IS NULL AND p.org_id NOT IN (SELECT value FROM json_each(?1)) GROUP BY p.org_id,p.pdf_sha256,p.fingerprint LIMIT 10")?;
        let jobs = stmt
            .query_map([waiting], |r| {
                Ok(PendingJob {
                    org: r.get(0)?,
                    hash: r.get(1)?,
                    file: r.get(2)?,
                    fingerprint: r.get(3)?,
                    operation: r.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(jobs)
    }
    /// Saves the outcome of a job, unless it only has local results and should start again with
    /// another setup. No setup can change in between.
    pub fn finish_payment(
        &self,
        job: &PendingJob,
        used: &Option<Setup>,
        sent: bool,
        result: Result<Analysis>,
    ) -> Result<()> {
        self.read(|state| {
            let entry = state.organizations.iter().find(|org| org.id == job.org);
            let current = entry.map(|org| org.payment_ocr.fingerprint());
            let local = !result
                .as_ref()
                .is_ok_and(|analysis| analysis.model != worker::LOCAL_MODEL);
            if local && !sent && self.payment_setup_changed(state, job, used) {
                self.unclaim_payment(job)?;
                let db = self.db.lock().unwrap();
                let current = current.unwrap_or_default();
                return carry_payments(&db, &job.org, &job.fingerprint, &current);
            }
            let analysis = match result {
                Ok(analysis) => analysis,
                Err(error) => return self.fail_payment(job, &error.to_string()),
            };
            // A disabled/deleted organization or changed configuration discards in-flight output.
            let enabled = used.as_ref().is_some_and(|used| used.settings.enabled);
            let valid = entry.is_some_and(|org| org.payment_ocr.enabled == enabled)
                && current.as_ref() == Some(&job.fingerprint)
                && state.documents.iter().any(|d| {
                    d.org_id == job.org && d.pdf_sha256 == job.hash && d.deleted_at.is_none()
                });
            if !valid {
                let reason = "Payment OCR configuration changed while processing";
                return self.fail_payment(job, reason);
            }
            self.save_payment_analysis(&job.org, &job.hash, &job.fingerprint, &analysis)
        })
    }
    fn payment_setup_changed(
        &self,
        state: &crate::model::State,
        job: &PendingJob,
        used: &Option<Setup>,
    ) -> bool {
        let current = self.ocr_setup_in(state, &job.org).ok().flatten();
        let (Some(used), Some(current)) = (used, current) else {
            return false;
        };
        let same_settings = current.settings.fingerprint() == job.fingerprint;
        used.settings.enabled
            && current.settings.enabled
            // A request that the provider still works on belongs to the old settings.
            && (same_settings || job.operation.is_none())
            && (!same_settings
                || current.waits()
                || current.saved_key != used.saved_key
                || current.plugin != used.plugin
                || current.settings.approved_address != used.settings.approved_address)
    }
    pub fn claim_payment(&self, job: &PendingJob) -> Result<bool> {
        Ok(self.db.lock().unwrap().execute("UPDATE payment_analysis SET status='processing',updated_at=datetime('now') WHERE org_id=?1 AND pdf_sha256=?2 AND fingerprint=?3 AND status='queued' AND EXISTS (SELECT 1 FROM documents d WHERE d.org_id=?1 AND d.pdf_hash=?2 AND d.deleted_at IS NULL)",params![job.org,job.hash,job.fingerprint])? == 1)
    }
    pub fn unclaim_payment(&self, job: &PendingJob) -> Result<()> {
        self.db.lock().unwrap().execute("UPDATE payment_analysis SET status='queued' WHERE org_id=?1 AND pdf_sha256=?2 AND fingerprint=?3 AND status='processing'",params![job.org,job.hash,job.fingerprint])?;
        Ok(())
    }
    pub fn fail_payment(&self, job: &PendingJob, error: &str) -> Result<()> {
        self.db.lock().unwrap().execute("UPDATE payment_analysis SET status='failed',error=?4,updated_at=datetime('now') WHERE org_id=?1 AND pdf_sha256=?2 AND fingerprint=?3",params![job.org,job.hash,job.fingerprint,error])?;
        // Auto Accept waited for the result.
        self.rules_wanted.notify_one();
        Ok(())
    }
    pub fn set_payment_operation(&self, job: &PendingJob, operation: &str) -> Result<()> {
        let count = self.db.lock().unwrap().execute("UPDATE payment_analysis SET operation=?4,updated_at=datetime('now') WHERE org_id=?1 AND pdf_sha256=?2 AND fingerprint=?3 AND status='processing'",params![job.org,job.hash,job.fingerprint,if operation.is_empty(){None}else{Some(operation)}])?;
        ensure!(
            count == 1,
            "Payment operation could not be persisted; polling stopped"
        );
        Ok(())
    }
    pub fn recover_payments(&self) -> Result<()> {
        self.db.lock().unwrap().execute("UPDATE payment_analysis SET status='queued',error=NULL WHERE status='processing' AND operation IS NOT NULL",[])?;
        self.db.lock().unwrap().execute(
            "UPDATE payment_analysis SET status='failed',error=?1 WHERE status='processing'",
            [INTERRUPTED],
        )?;
        Ok(())
    }
    pub fn payment_permitted(&self, job: &PendingJob) -> Result<()> {
        let allowed = self.read(|s| {
            s.organizations.iter().any(|o| {
                o.id == job.org
                    && o.payment_ocr.enabled
                    && o.payment_ocr.fingerprint() == job.fingerprint
            }) && s
                .documents
                .iter()
                .any(|d| d.org_id == job.org && d.pdf_sha256 == job.hash && d.deleted_at.is_none())
        });
        ensure!(
            allowed,
            "OCR was disabled, reconfigured or its document removed before upload"
        );
        Ok(())
    }
    pub fn schedule_payment_intake(&self, doc: &crate::model::Document) -> Result<()> {
        let config = self.read(|s| {
            s.organizations
                .iter()
                .find(|o| o.id == doc.org_id)
                .map(|o| o.payment_ocr.clone())
        });
        if let Some(config) = config.filter(|c| c.enabled) {
            ensure!(!doc.pdf_sha256.is_empty(), "Missing document checksum");
            self.queue_payment(&doc.org_id, &doc.pdf_sha256, &config.fingerprint(), false)?;
        }
        Ok(())
    }
}
