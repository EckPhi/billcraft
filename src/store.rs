//! Stores application state in SQLite and original PDFs in the data folder.
use crate::database;
use crate::model::*;
use chrono::Utc;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

#[derive(Debug)]
pub enum IntakeError {
    Duplicate {
        id: String,
        status: DocStatus,
        /// The existing document is in the trash.
        deleted: bool,
    },
    Storage(std::io::Error),
}

pub struct Store {
    pub dir: PathBuf,
    pub(crate) official_plugins: crate::plugin_store::catalog_index::Official,
    state: Mutex<State>,
    pub(crate) db: Mutex<rusqlite::Connection>,
    /// Signals the PDF text worker that a new invoice may need its text read.
    pub text_wanted: tokio::sync::Notify,
    /// Signals the tagging rule worker that PDF text was read or rules changed.
    pub rules_wanted: tokio::sync::Notify,
    pub payment_wanted: tokio::sync::Notify,
    pub erp_wanted: tokio::sync::Notify,
    pub(crate) erp_worker: tokio::sync::Mutex<()>,
    pub(crate) erp_live_worker: tokio::sync::Mutex<()>,
    pub(crate) erp_live: crate::financial::live::Board,
    pub(crate) same_invoice: crate::same_invoice::Work,
    pub(crate) backups: crate::scheduled_backup::Work,
    pub(crate) supplier_fallbacks: crate::supplier::fallback::FallbackProofs,
    pub(crate) supplier_results: crate::supplier::cache::Results,
    /// A newer BillCraft than this one, for the notice about it.
    pub newer_release: crate::releases::Newer,
    _lock_file: std::fs::File,
}

impl Store {
    /// Opens a data folder without an encryption key.
    #[cfg(test)]
    pub fn open(dir: &Path) -> anyhow::Result<Store> {
        Self::open_with(dir, crate::secrets::Keys::None)
    }

    pub fn open_with(dir: &Path, keys: crate::secrets::Keys) -> anyhow::Result<Store> {
        std::fs::create_dir_all(dir.join("documents"))?;
        std::fs::create_dir_all(dir.join("profiles"))?;
        std::fs::create_dir_all(dir.join("exports"))?;
        let lock_file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join(".billcraft.lock"))?;
        // A child process this process just started (PDF tools, the browser) shares the lock
        // until it has started its program; wait that moment out before giving up.
        let mut attempts = 0;
        while let Err(error) = lock_file.try_lock() {
            attempts += 1;
            if attempts == 20 {
                anyhow::bail!(
                    "Cannot lock the data folder (close any running BillCraft instance): {error}"
                );
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        let (mut db, mut state) = database::open(dir, keys)?;
        let assigned = crate::plugin_store::assign::assign(&mut state, &db)?;
        let migrated = crate::export::package::migrate_legacy_destinations(&mut state);
        let cleaned = crate::export::package::remove_saved_copies(&mut state);
        state.included_plugins = crate::plugin_store::included::entries()?;
        crate::secrets::keep_existing(&mut state)?;
        let mut approved = false;
        for org in &mut state.organizations {
            approved |= org.payment_ocr.approve_existing();
        }
        let changed = assigned || migrated || cleaned || approved;
        database::finish_upgrade(&mut db, &mut state, changed)?;
        crate::secrets::secure(&mut db, dir, &mut state)?;
        Ok(Self {
            dir: dir.to_path_buf(),
            official_plugins: Default::default(),
            state: Mutex::new(state),
            db: Mutex::new(db),
            text_wanted: tokio::sync::Notify::new(),
            rules_wanted: tokio::sync::Notify::new(),
            payment_wanted: tokio::sync::Notify::new(),
            erp_wanted: tokio::sync::Notify::new(),
            erp_worker: tokio::sync::Mutex::new(()),
            erp_live_worker: tokio::sync::Mutex::new(()),
            erp_live: Default::default(),
            same_invoice: Default::default(),
            backups: Default::default(),
            supplier_fallbacks: crate::supplier::fallback::FallbackProofs::new()?,
            supplier_results: Default::default(),
            newer_release: Default::default(),
            _lock_file: lock_file,
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn read<T>(&self, f: impl FnOnce(&State) -> T) -> T {
        f(&self.lock())
    }

    /// Whether saved credentials are encrypted, and which ones cannot be read.
    pub fn credential_storage(&self) -> anyhow::Result<serde_json::Value> {
        self.read(|state| {
            let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
            crate::secrets::status(state, &db)
        })
    }

    pub fn try_read<T>(&self, f: impl FnOnce(&State) -> T) -> Option<T> {
        self.state.try_lock().ok().map(|state| f(&state))
    }

    // Configuration updates do not scan or serialize the invoice archive.
    pub fn update<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        let mut state = self.lock();
        let documents = std::mem::take(&mut state.documents);
        let before = state.clone();
        state.documents = documents;
        let out = f(&mut state);
        if let Err(error) = database::save_state(&self.db.lock().unwrap(), &mut state) {
            let documents = std::mem::take(&mut state.documents);
            *state = before;
            state.documents = documents;
            eprintln!("Could not save BillCraft settings: {error:#}");
        }
        self.erp_wanted.notify_one();
        out
    }

    pub fn try_update<T>(
        &self,
        f: impl FnOnce(&mut State) -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        self.try_update_with(f, |_, _| Ok(()))
    }

    /// Saves the state and other rows in one transaction.
    pub fn try_update_with<T>(
        &self,
        f: impl FnOnce(&mut State) -> anyhow::Result<T>,
        save: impl FnOnce(&rusqlite::Connection, &State) -> anyhow::Result<()>,
    ) -> anyhow::Result<T> {
        let mut state = self.lock();
        let documents = std::mem::take(&mut state.documents);
        let before = state.clone();
        state.documents = documents;
        let result = f(&mut state).and_then(|value| {
            let mut db = self.db.lock().unwrap();
            let tx = db.transaction()?;
            save(&tx, &state)?;
            database::save_state(&tx, &mut state)?;
            tx.commit()?;
            Ok(value)
        });
        if result.is_err() {
            let documents = std::mem::take(&mut state.documents);
            *state = before;
            state.documents = documents;
        }
        self.erp_wanted.notify_one();
        result
    }

    pub fn update_documents<T>(&self, f: impl FnOnce(&mut State) -> T) -> anyhow::Result<T> {
        let mut state = self.lock();
        let before = state.clone();
        let out = f(&mut state);
        let saved = database::save_changes(
            &mut self.db.lock().unwrap(),
            &before,
            &mut state,
            |_| Ok(()),
        );
        match saved {
            Ok(released) => self.same_invoice_released(released),
            Err(error) => {
                *state = before;
                return Err(error);
            }
        }
        // A change can make an invoice need its text, such as restoring it from the trash.
        self.text_wanted.notify_one();
        self.erp_wanted.notify_one();
        Ok(out)
    }

    /// Changes documents and other rows in one transaction. Nothing is changed if `f` refuses.
    pub fn update_documents_with<T, E>(
        &self,
        f: impl FnOnce(&mut State, &rusqlite::Connection) -> Result<T, E>,
        save: impl FnOnce(&rusqlite::Connection, &T) -> anyhow::Result<()>,
    ) -> anyhow::Result<Result<T, E>> {
        let mut state = self.lock();
        let before = state.clone();
        let mut db = self.db.lock().unwrap();
        let out = match f(&mut state, &db) {
            Ok(out) => out,
            Err(refused) => {
                *state = before;
                return Ok(Err(refused));
            }
        };
        match database::save_changes(&mut db, &before, &mut state, |tx| save(tx, &out)) {
            Ok(released) => self.same_invoice_released(released),
            Err(error) => {
                *state = before;
                return Err(error);
            }
        }
        self.text_wanted.notify_one();
        self.erp_wanted.notify_one();
        Ok(Ok(out))
    }

    /// Reserve before submission; persist before allowing network I/O. Unknown outcomes are not refunded.
    /// The last step before an upload. It checks the document, the settings, the key and the plugin, and counts
    /// the pages, without a gap in which any of them could change.
    pub fn reserve_payment_pages(
        &self,
        job: &crate::payment::storage::PendingJob,
        pages: u32,
        used: &crate::payment::Setup,
    ) -> anyhow::Result<()> {
        let month = Utc::now().format("%Y-%m").to_string();
        self.reserve_payment_pages_if(job, pages, &month, |state| {
            self.ocr_setup_unchanged_in(state, &job.org, used)
        })
    }
    /// Counts the page of a test. A limit that is not saved yet can only lower the saved one.
    pub fn count_ocr_test(&self, org: &str, limit: Option<u32>) -> anyhow::Result<()> {
        let month = Utc::now().format("%Y-%m").to_string();
        self.try_update(|state| {
            let org = state.organizations.iter_mut().find(|entry| entry.id == org);
            let org = org.ok_or_else(|| anyhow::anyhow!("Unknown organization"))?;
            let used = org.ocr_page_usage.entry(month).or_default();
            let mut limits = limit.iter().chain(&org.payment_ocr.monthly_page_limit);
            anyhow::ensure!(
                limits.all(|limit| *used < u64::from(*limit)),
                "The monthly page limit is reached, so BillCraft cannot send the sample"
            );
            *used += 1;
            Ok(())
        })
    }
    #[cfg(test)]
    pub(crate) fn reserve_payment_pages_at(
        &self,
        job: &crate::payment::storage::PendingJob,
        pages: u32,
        month: &str,
    ) -> anyhow::Result<()> {
        self.reserve_payment_pages_if(job, pages, month, |_| Ok(()))
    }
    fn reserve_payment_pages_if(
        &self,
        job: &crate::payment::storage::PendingJob,
        pages: u32,
        month: &str,
        allowed: impl FnOnce(&State) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        anyhow::ensure!((1..=20).contains(&pages), "Invalid OCR page count");
        let mut state = self.lock();
        anyhow::ensure!(
            state
                .documents
                .iter()
                .any(|d| d.org_id == job.org && d.pdf_sha256 == job.hash && d.deleted_at.is_none()),
            "Original document is no longer available"
        );
        let index = state
            .organizations
            .iter()
            .position(|o| o.id == job.org)
            .ok_or_else(|| anyhow::anyhow!("Unknown organization"))?;
        let org = &state.organizations[index];
        anyhow::ensure!(
            org.payment_ocr.enabled && org.payment_ocr.fingerprint() == job.fingerprint,
            "Payment OCR is disabled or configuration changed"
        );
        allowed(&state)?;
        let used = org.ocr_page_usage.get(month).copied().unwrap_or(0);
        let next = used
            .checked_add(u64::from(pages))
            .ok_or_else(|| anyhow::anyhow!("OCR page counter overflow"))?;
        if let Some(limit) = org.payment_ocr.monthly_page_limit {
            anyhow::ensure!(next <= u64::from(limit), "Monthly OCR page limit reached ({used}/{limit} pages used); increase the limit or retry next UTC month");
        }
        let before = state.organizations.clone();
        state.organizations[index]
            .ocr_page_usage
            .insert(month.into(), next);
        let db = self.db.lock().unwrap();
        let saved = crate::payment::storage::mark_sent(&db, job)
            .and_then(|()| database::save_state(&db, &mut state));
        if let Err(error) = saved {
            state.organizations = before;
            return Err(error);
        }
        Ok(())
    }

    pub fn invoices(
        &self,
        org: &str,
        query: &database::InvoiceQuery,
    ) -> anyhow::Result<serde_json::Value> {
        database::invoices(&self.db.lock().unwrap(), org, query)
    }

    pub fn pdf_path(&self, file: &str) -> PathBuf {
        self.dir.join("documents").join(file)
    }

    /// Where the e-invoice is that came beside a PDF.
    pub fn xml_path(&self, pdf_file: &str) -> PathBuf {
        self.pdf_path(pdf_file).with_extension("xml")
    }

    /// Removes the files of a document that is gone.
    pub fn remove_files(&self, pdf_file: &str) {
        let _ = std::fs::remove_file(self.pdf_path(pdf_file));
        let _ = std::fs::remove_file(self.xml_path(pdf_file));
    }

    pub fn profile_dir(&self, integration_id: &str) -> PathBuf {
        self.dir.join("profiles").join(integration_id)
    }

    /// Removes the browser data of an integration, with its sign-in.
    pub async fn remove_profile(&self, integration_id: &str) -> std::io::Result<()> {
        let dir = self.profile_dir(integration_id);
        // A browser that is just closing can still write files, and on Windows it locks them.
        let mut attempts = if cfg!(windows) { 40 } else { 8 };
        loop {
            attempts -= 1;
            match std::fs::remove_dir_all(&dir) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(_) if attempts > 0 => {
                    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                }
                result => return result,
            }
        }
    }

    pub fn read_pdf(&self, doc: &Document) -> std::io::Result<Vec<u8>> {
        std::fs::read(self.pdf_path(&doc.pdf_file))
    }

    /// `store_document` for tests that don't look at the reason of a failure.
    #[cfg(test)]
    pub fn add_document(&self, doc: Document, pdf: &[u8]) -> Option<Document> {
        self.store_document(doc, pdf).ok()
    }

    /// Store a new document with its PDF. It fails when the same document is already there (same
    /// integration and invoice id, or the same PDF bytes).
    pub fn store_document(&self, doc: Document, pdf: &[u8]) -> Result<Document, IntakeError> {
        self.store_with_xml(doc, pdf, None)
    }

    /// Also keeps the e-invoice that came beside the PDF.
    pub fn store_with_xml(
        &self,
        mut doc: Document,
        pdf: &[u8],
        xml: Option<&[u8]>,
    ) -> Result<Document, IntakeError> {
        let hash = hex(&Sha256::digest(pdf));
        {
            let mut state = self.lock();
            let mut db = self.db.lock().unwrap();
            if let Some(prior) = database::duplicate(&db, &doc, &hash).map_err(storage_error)? {
                return Err(IntakeError::Duplicate {
                    id: prior.id,
                    status: prior.status,
                    deleted: prior.deleted_at.is_some(),
                });
            }
            // Resolve against the same vendor snapshot used to save and tag the invoice.
            if doc.email.is_some() {
                crate::email::assign_vendor(&state, &mut doc);
            }
            // The vendor may have been merged into another one since it was looked up.
            let gone = |id: &String| !state.vendors.iter().any(|vendor| vendor.id == *id);
            if doc.vendor_id.as_ref().is_some_and(gone) {
                if let Ok(Some(vendor)) = known_vendor(&state, &doc.org_id, &doc.vendor, None) {
                    (doc.vendor_id, doc.vendor) = (Some(vendor.id), vendor.name);
                }
            }
            doc.pdf_sha256 = hash;
            if doc.pdf_file.is_empty() {
                doc.pdf_file = format!("{}.pdf", doc.id);
            }
            validate_pdf_name(&doc.pdf_file).map_err(storage_error)?;
            crate::type_check::at_intake(&mut doc);
            crate::same_invoice::at_intake(&state, &db, &mut doc).map_err(storage_error)?;
            // Tagging rules run before the invoice is saved, so its tags are there before any
            // automatic export looks at it.
            let (org, sha) = (doc.org_id.clone(), doc.pdf_sha256.clone());
            crate::rules::at_intake(&state, &mut doc, &|| {
                database::pdf_text(&db, &org, &sha).unwrap_or(crate::pdf_text::PdfText::Pending)
            });
            let path = self.pdf_path(&doc.pdf_file);
            use std::io::Write;
            let write = |path: &std::path::Path, bytes: &[u8]| {
                let mut file = tempfile::NamedTempFile::new_in(self.dir.join("documents"))?;
                file.write_all(bytes)?;
                file.as_file().sync_all()?;
                file.persist_noclobber(path).map_err(|e| e.error)?;
                Ok(())
            };
            write(&path, pdf).map_err(IntakeError::Storage)?;
            let saved = xml
                .map_or(Ok(()), |xml| write(&self.xml_path(&doc.pdf_file), xml))
                .map_err(IntakeError::Storage)
                .and_then(|()| database::add_document(&mut db, &doc).map_err(storage_error));
            if let Err(error) = saved {
                self.remove_files(&doc.pdf_file);
                return Err(error);
            }
            state.documents.push(doc.clone());
        }
        self.text_wanted.notify_one();
        self.erp_wanted.notify_one();
        if doc.type_check.is_some() || crate::same_invoice::unread(&doc) {
            // The text can be there already, from the same PDF at another place.
            self.rules_wanted.notify_one();
        }
        if let Err(error) = self.schedule_payment_intake(&doc) {
            eprintln!("Could not schedule payment analysis: {error}");
        }
        Ok(doc)
    }

    /// The extracted text of an invoice's PDF, scoped to the invoice's organization.
    pub fn pdf_text(&self, doc: &Document) -> anyhow::Result<crate::pdf_text::PdfText> {
        database::pdf_text(&self.db.lock().unwrap(), &doc.org_id, &doc.pdf_sha256)
    }

    pub fn save_text(
        &self,
        org_id: &str,
        hash: &str,
        text: &crate::pdf_text::Extraction,
    ) -> anyhow::Result<()> {
        database::save_text(&self.db.lock().unwrap(), org_id, hash, text)?;
        self.same_invoice.read_again(org_id, hash);
        self.rules_wanted.notify_one();
        self.erp_wanted.notify_one();
        Ok(())
    }

    /// The worker sends these documents on.
    fn same_invoice_released(&self, released: Vec<crate::same_invoice::Released>) {
        if !released.is_empty() {
            self.same_invoice.release(released);
            self.rules_wanted.notify_one();
        }
    }

    pub(crate) fn with_db<T>(&self, f: impl FnOnce(&rusqlite::Connection) -> T) -> T {
        f(&self.db.lock().unwrap_or_else(|p| p.into_inner()))
    }

    pub fn missing_texts(&self, limit: usize) -> anyhow::Result<Vec<database::TextJob>> {
        database::missing_texts(&self.db.lock().unwrap(), limit)
    }

    pub fn text_counts(&self, org: &str) -> anyhow::Result<serde_json::Value> {
        database::text_counts(&self.db.lock().unwrap(), org)
    }

    pub fn retry_missing_tools(&self) -> anyhow::Result<usize> {
        database::retry_missing_tools(&self.db.lock().unwrap())
    }

    #[cfg(test)]
    pub fn text_rows(&self) -> anyhow::Result<usize> {
        let rows: i64 =
            self.db
                .lock()
                .unwrap()
                .query_row("SELECT count(*) FROM document_text", [], |row| row.get(0))?;
        Ok(rows as usize)
    }

    /// Is a document with this invoice id already collected by this integration?
    pub fn knows(&self, integration_id: &str, invoice_id: &str) -> bool {
        if invoice_id.is_empty() {
            return false;
        }
        self.db.lock().unwrap().query_row(
            "SELECT EXISTS(SELECT 1 FROM documents WHERE integration_id = ?1 AND invoice_id = ?2)",
            rusqlite::params![integration_id, invoice_id],
            |row| row.get(0),
        ).unwrap_or_else(|error| {
            eprintln!("Could not look up invoice: {error}");
            false
        })
    }

    /// The organization with this id (the first one when unknown).
    pub fn org(&self, id: &str) -> Organization {
        self.read(|s| {
            s.organizations
                .iter()
                .find(|o| o.id == id)
                .or(s.organizations.first())
                .cloned()
        })
        .expect("at least one organization")
    }

    /// Find or create a vendor in this organization. An ambiguous match returns None.
    pub fn vendor_for(&self, org_id: &str, name: &str, domain: Option<&str>) -> Option<Vendor> {
        let name = name.trim();
        let find = |state: &State| known_vendor(state, org_id, name, domain);
        match self.read(find) {
            Ok(Some(vendor)) => Some(vendor),
            Err(()) => None,
            Ok(None) => self.update(|state| match find(state) {
                Ok(Some(vendor)) => Some(vendor),
                Err(()) => None,
                Ok(None) => {
                    let mut vendor = Vendor::new(
                        org_id,
                        if name.is_empty() {
                            domain.unwrap_or("Unknown Vendor")
                        } else {
                            name
                        },
                    );
                    vendor.domains = domain
                        .map(|domain| vec![domain.to_ascii_lowercase()])
                        .unwrap_or_default();
                    state.vendors.push(vendor.clone());
                    Some(vendor)
                }
            }),
        }
    }
}

/// The vendor with this domain or name. Several matches are an error.
fn known_vendor(
    state: &State,
    org_id: &str,
    name: &str,
    domain: Option<&str>,
) -> Result<Option<Vendor>, ()> {
    fn unique<'a>(mut matches: impl Iterator<Item = &'a Vendor>) -> Result<Option<&'a Vendor>, ()> {
        let first = matches.next();
        if matches.next().is_some() {
            Err(())
        } else {
            Ok(first)
        }
    }
    let vendors = state.vendors.iter().filter(|v| v.org_id == org_id);
    if let Some(domain) = domain {
        if let Some(vendor) = unique(vendors.clone().filter(|v| {
            v.domains
                .iter()
                .any(|entry| entry.eq_ignore_ascii_case(domain))
        }))? {
            return Ok(Some(vendor.clone()));
        }
    }
    if name.is_empty() {
        return Ok(None);
    }
    // A vendor's own name counts more than another spelling of a merged one. Vendors whose names only
    // differ in the case of an umlaut stay apart until a person merges them.
    let named = unique(
        vendors
            .clone()
            .filter(|v| v.name.eq_ignore_ascii_case(name)),
    )?;
    let name = name.to_lowercase();
    let named = match named {
        None => unique(vendors.clone().filter(|v| v.name.to_lowercase() == name))?,
        named => named,
    };
    if named.is_some() {
        return Ok(named.cloned());
    }
    let other = |v: &&Vendor| v.other_names.iter().any(|n| n.to_lowercase() == name);
    unique(vendors.filter(other)).map(|vendor| vendor.cloned())
}

/// Older data had one organization in the settings; give everything an organization.
pub(crate) fn migrate(s: &mut State) {
    if s.organizations.is_empty() {
        s.organizations.push(Organization {
            payment_ocr: Default::default(),
            ocr_page_usage: Default::default(),
            id: new_id(),
            name: s.settings.organization_name.clone(),
            vat_number: s.settings.vat_number.clone(),
            skip_before: s.settings.skip_before.clone(),
            timezone: String::new(),
            overdue_after_days: 0,
            price_notice_percent: crate::price_notice::PERCENT,
            price_notice_holds: false,
            export_pattern: s.settings.export_pattern.clone(),
            payment_accounts: Vec::new(),
            created_at: Utc::now(),
        });
    }
    let first = s.organizations[0].id.clone();
    for d in s.documents.iter_mut().filter(|d| d.org_id.is_empty()) {
        d.org_id = first.clone();
    }
    for v in s.vendors.iter_mut().filter(|v| v.org_id.is_empty()) {
        v.org_id = first.clone();
    }
    for i in s.integrations.iter_mut().filter(|i| i.org_id.is_empty()) {
        i.org_id = first.clone();
    }
    for d in s.destinations.iter_mut().filter(|d| d.org_id.is_empty()) {
        d.org_id = first.clone();
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn storage_error(error: anyhow::Error) -> IntakeError {
    IntakeError::Storage(std::io::Error::other(error))
}

pub(crate) fn validate_pdf_name(name: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', ':', '\0']),
        "Invalid PDF filename in invoice record"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_collector_never_saves_an_invoice_number_twice() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path()).unwrap();
        let save = |id: &str, provider: &str| {
            let doc = serde_json::from_value(serde_json::json!({
                "id": id, "org_id": "org", "type": "invoice", "date": "2026-12-01",
                "invoice_id": "R-1", "provider": provider, "integration_id": provider,
                "pdf_file": "", "created_at": "2026-12-01T00:00:00Z"
            }))
            .unwrap();
            store.add_document(doc, id.as_bytes()).is_some()
        };
        assert!(save("a", "portal"));
        assert!(!save("b", "portal"), "The portal changed its PDF");
        // A corrected number does not hide a new file.
        assert!(save("c", "email") && save("d", "email"));
        assert!(save("e", "local") && save("f", "local"));
    }
}
