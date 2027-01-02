//! SQLite storage for invoice records and the application configuration.
use crate::model::{DocStatus, Document, State};
use crate::pdf_text::{Extraction, PdfText, TextStatus, EXTRACTOR_VERSION};
use crate::secrets::{Keys, Secrets};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;
use std::path::Path;

const SCHEMA_VERSION: u32 = 15;
/// The tables of this version. Since the next one, plugins belong to organizations, and only
/// [`finish_upgrade`] sets it.
const TABLES_VERSION: u32 = 14;
/// Plugin modules by SHA-256, so saving the state does not rewrite them.
const WASM_MODULES: &str = "CREATE TABLE IF NOT EXISTS wasm_modules (
    sha256 TEXT PRIMARY KEY NOT NULL, data BLOB NOT NULL
 );";

pub fn open(dir: &Path, keys: Keys) -> Result<(Connection, State)> {
    let path = dir.join("billcraft.sqlite3");
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&path)?;
    }
    let mut db = Connection::open(path)?;
    db.execute_batch(
        "PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL; PRAGMA secure_delete = ON;",
    )?;
    let version: u32 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    ensure!(
        version <= SCHEMA_VERSION,
        "This database requires a newer version of BillCraft"
    );
    if version == 0 {
        let path = dir.join("state.json");
        crate::secrets::create_table(&db)?;
        let vault = crate::secrets::unlock(&db, dir, keys)?;
        let mut state = match std::fs::read(&path) {
            Ok(bytes) => {
                let read = || {
                    let mut data = serde_json::from_slice(&bytes)?;
                    let secrets = Secrets::open(vault, &mut data)?;
                    let mut state: State = serde_json::from_value(data)?;
                    state.secrets = secrets;
                    anyhow::Ok(state)
                };
                read().context("Could not import state.json")?
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => State {
                secrets: Secrets::new(vault),
                ..Default::default()
            },
            Err(error) => return Err(error.into()),
        };
        crate::store::migrate(&mut state);
        crate::secrets::keep_existing(&mut state)?;
        let tx = db.transaction()?;
        tx.execute_batch(
            "CREATE TABLE app_state (id INTEGER PRIMARY KEY CHECK (id = 1), data TEXT NOT NULL);
             CREATE TABLE documents (
                id TEXT PRIMARY KEY NOT NULL,
                data TEXT NOT NULL,
                org_id TEXT GENERATED ALWAYS AS (json_extract(data, '$.org_id')) VIRTUAL,
                status TEXT GENERATED ALWAYS AS (json_extract(data, '$.status')) VIRTUAL,
                deleted_at TEXT GENERATED ALWAYS AS (json_extract(data, '$.deleted_at')) VIRTUAL,
                date TEXT GENERATED ALWAYS AS (json_extract(data, '$.date')) VIRTUAL,
                period TEXT GENERATED ALWAYS AS (substr(date, 1, 7)) VIRTUAL,
                session_day TEXT GENERATED ALWAYS AS (substr(json_extract(data, '$.created_at'), 1, 10)) VIRTUAL,
                vendor_id TEXT GENERATED ALWAYS AS (json_extract(data, '$.vendor_id')) VIRTUAL,
                integration_id TEXT GENERATED ALWAYS AS (json_extract(data, '$.integration_id')) VIRTUAL,
                pdf_hash TEXT GENERATED ALWAYS AS (json_extract(data, '$.pdf_sha256')) VIRTUAL,
                invoice_id TEXT GENERATED ALWAYS AS (json_extract(data, '$.invoice_id')) VIRTUAL,
                search_fields TEXT NOT NULL
             );
             CREATE INDEX docs_date ON documents(org_id, date DESC, id DESC)
                WHERE status = 'accepted' AND deleted_at IS NULL;
             CREATE INDEX docs_session ON documents(org_id, session_day DESC, date DESC, id DESC)
                WHERE status = 'accepted' AND deleted_at IS NULL;
             CREATE INDEX docs_period ON documents(org_id, period DESC)
                WHERE status = 'accepted' AND deleted_at IS NULL;
             CREATE INDEX docs_vendor ON documents(org_id, vendor_id, date DESC, id DESC)
                WHERE status = 'accepted' AND deleted_at IS NULL;
             CREATE INDEX docs_integration ON documents(org_id, integration_id, date DESC, id DESC)
                WHERE status = 'accepted' AND deleted_at IS NULL;
             CREATE INDEX docs_hash ON documents(org_id, pdf_hash);
             CREATE INDEX docs_invoice ON documents(integration_id, invoice_id);
             CREATE INDEX docs_duplicate ON documents(org_id, invoice_id, integration_id);
             PRAGMA user_version = 1;",
        )?;
        tx.execute_batch(WASM_MODULES)?;
        save_state(&tx, &mut state)?;
        crate::secrets::mark(&tx, &state.secrets.vault)?;
        for doc in &mut state.documents {
            crate::store::validate_pdf_name(&doc.pdf_file)?;
            ensure!(
                dir.join("documents").join(&doc.pdf_file).is_file(),
                "Cannot migrate invoice {}: PDF {} is missing",
                doc.id,
                doc.pdf_file
            );
            fill_checksum(dir, doc);
            write_document(&tx, doc, false)?;
        }
        let count: i64 = tx.query_row("SELECT count(*) FROM documents", [], |row| row.get(0))?;
        ensure!(
            usize::try_from(count)? == state.documents.len(),
            "Invoice import count mismatch"
        );
        tx.commit()?;
        migrate(&mut db)?;
        return Ok((db, state));
    }

    if version < 5 {
        fill_checksums(&mut db, dir)?;
    }
    migrate(&mut db)?;
    let data: String = db.query_row("SELECT data FROM app_state WHERE id = 1", [], |r| r.get(0))?;
    let mut data: serde_json::Value = serde_json::from_str(&data)?;
    let vault = crate::secrets::unlock(&db, dir, keys)?;
    let secrets = Secrets::open(vault, &mut data)?;
    let mut state: State = serde_json::from_value(data)?;
    state.secrets = secrets;
    crate::secrets::classify(&mut state);
    // Organizations often have the same plugin, and a module can be large.
    let mut modules = std::collections::HashMap::<String, std::sync::Arc<Vec<u8>>>::new();
    for plugin in state.plugins.every_mut() {
        let Some(hash) = module_hash(plugin) else {
            continue;
        };
        if !modules.contains_key(&hash) {
            let mut query = db.prepare("SELECT data FROM wasm_modules WHERE sha256 = ?1")?;
            let module: Option<Vec<u8>> = query.query_row([&hash], |row| row.get(0)).optional()?;
            modules.insert(hash.clone(), module.unwrap_or_default().into());
        }
        plugin.wasm_module = modules[&hash].clone();
    }
    {
        let mut stmt = db.prepare("SELECT data FROM documents ORDER BY rowid")?;
        for row in stmt.query_map([], |row| row.get::<_, String>(0))? {
            state.documents.push(serde_json::from_str(&row?)?);
        }
    }
    Ok((db, state))
}

fn module_hash(plugin: &crate::model::PluginEntry) -> Option<String> {
    plugin.definition["wasm"]["sha256"]
        .as_str()
        .map(str::to_owned)
}

pub fn save_state(db: &Connection, state: &mut State) -> Result<()> {
    crate::secrets::classify(state);
    let mut hashes = Vec::new();
    // Add modules before the state that refers to them, and drop unused ones after it.
    for plugin in state
        .plugins
        .every()
        .iter()
        .filter(|p| !p.wasm_module.is_empty())
    {
        let hash = module_hash(plugin).context("The plugin module has no digest")?;
        let known: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM wasm_modules WHERE sha256 = ?1)",
            [&hash],
            |row| row.get(0),
        )?;
        if !known {
            db.execute(
                "INSERT INTO wasm_modules VALUES (?1, ?2)",
                params![hash, plugin.wasm_module.as_slice()],
            )?;
        }
        hashes.push(hash);
    }
    let documents = std::mem::take(&mut state.documents);
    let modules: Vec<_> = state
        .plugins
        .every_mut()
        .iter_mut()
        .map(|plugin| std::mem::take(&mut plugin.wasm_module))
        .collect();
    let encoded = serde_json::to_value(&*state).map_err(anyhow::Error::from);
    for (plugin, module) in state.plugins.every_mut().iter_mut().zip(modules) {
        plugin.wasm_module = module;
    }
    state.documents = documents;
    let mut encoded = encoded?;
    let secrets = state.secrets.seal(&mut encoded)?;
    db.execute(
        "INSERT INTO app_state VALUES (1, ?1) ON CONFLICT(id) DO UPDATE SET data = excluded.data",
        [encoded.to_string()],
    )?;
    state.secrets = secrets;
    if let Err(error) = db.execute(
        "DELETE FROM wasm_modules WHERE sha256 NOT IN (SELECT value FROM json_each(?1))",
        [serde_json::to_string(&hashes)?],
    ) {
        eprintln!("Could not remove unused plugin modules: {error}");
    }
    Ok(())
}

pub fn write_document(db: &Connection, doc: &Document, replace: bool) -> Result<()> {
    let search = serde_json::to_string(&[
        doc.vendor.to_lowercase(),
        doc.invoice_id.to_lowercase(),
        doc.file_name().to_lowercase(),
        doc.note.to_lowercase(),
        doc.email
            .as_ref()
            .map(|e| e.subject.to_lowercase())
            .unwrap_or_default(),
        doc.amount.map(|a| a.to_string()).unwrap_or_default(),
    ])?;
    let sql = if replace {
        "INSERT INTO documents(id, data, search_fields) VALUES (?1, ?2, ?3)
         ON CONFLICT(id) DO UPDATE SET data = excluded.data, search_fields = excluded.search_fields"
    } else {
        "INSERT INTO documents(id, data, search_fields) VALUES (?1, ?2, ?3)"
    };
    db.execute(sql, params![doc.id, serde_json::to_string(doc)?, search])?;
    Ok(())
}

/// Saves a new invoice, and queues it for an unattended ERP sync if it is already accepted.
pub fn add_document(db: &mut Connection, doc: &Document) -> Result<()> {
    let tx = db.transaction()?;
    write_document(&tx, doc, false)?;
    if doc.status == DocStatus::Accepted {
        crate::financial::link::storage::enqueue(&tx, &doc.org_id, &doc.id)?;
    }
    tx.commit()?;
    Ok(())
}

pub fn save_changes(
    db: &mut Connection,
    before: &State,
    after: &mut State,
    more: impl FnOnce(&Connection) -> Result<()>,
) -> Result<Vec<crate::same_invoice::Released>> {
    let tx = db.transaction()?;
    more(&tx)?;
    let released = crate::same_invoice::refresh(&tx, &before.documents, &mut after.documents)?;
    save_state(&tx, after)?;
    let mut old: HashMap<_, _> = before.documents.iter().map(|doc| (&doc.id, doc)).collect();
    for doc in &after.documents {
        let previous = old.remove(&doc.id);
        if previous != Some(doc) {
            write_document(&tx, doc, true)?;
            // Only newly accepted invoices. Older ones need the backfill, where a person sees them.
            if doc.status == DocStatus::Accepted
                && previous.is_none_or(|previous| previous.status != DocStatus::Accepted)
            {
                crate::financial::link::storage::enqueue(&tx, &doc.org_id, &doc.id)?;
            }
        }
    }
    for (id, doc) in &old {
        crate::financial::transfer::storage::remove_document(&tx, &doc.org_id, id)?;
        tx.execute("DELETE FROM documents WHERE id = ?1", [id])?;
    }
    for org in before.organizations.iter().filter(|org| {
        !after
            .organizations
            .iter()
            .any(|current| current.id == org.id)
    }) {
        let pending: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM supplier_operations
             WHERE org_id=?1 AND currency IS NOT NULL AND state!='settled')",
            [&org.id],
            |row| row.get(0),
        )?;
        anyhow::ensure!(
            !pending,
            "Reconcile pending supplier charges before deleting this organization"
        );
        tx.execute(
            "DELETE FROM supplier_activations WHERE org_id = ?1",
            [&org.id],
        )?;
        tx.execute(
            "DELETE FROM supplier_field_approvals WHERE org_id = ?1",
            [&org.id],
        )?;
        tx.execute(
            "DELETE FROM supplier_credentials WHERE org_id = ?1",
            [&org.id],
        )?;
        tx.execute(
            "DELETE FROM supplier_terms_acceptances WHERE org_id = ?1",
            [&org.id],
        )?;
        tx.execute(
            "DELETE FROM supplier_operations WHERE org_id = ?1",
            [&org.id],
        )?;
        crate::export::booking::storage::remove_org(&tx, &org.id)?;
        crate::attention::remove_org(&tx, &org.id)?;
        crate::notifications::remove_org(&tx, &org.id)?;
        crate::payment::key::remove_org(&tx, &org.id)?;
        crate::financial::transfer::storage::remove_org(&tx, &org.id)?;
        crate::financial::storage::remove(&tx, &org.id)?;
    }
    if !old.is_empty() {
        drop_unused_texts(&tx)?;
    }
    tx.commit()?;
    Ok(released)
}

/// The saved document with the same PDF, or with the same invoice number from the same collector.
/// Mailed, uploaded and scanned files only count as the same if their content is.
pub fn duplicate(db: &Connection, doc: &Document, hash: &str) -> Result<Option<Document>> {
    let found: Option<String> = db
        .query_row(
            "SELECT data FROM documents WHERE rowid = (
               SELECT min(candidate) FROM (
                 SELECT rowid AS candidate FROM documents WHERE org_id = ?1 AND pdf_hash = ?2
                 UNION ALL
                 SELECT rowid FROM documents WHERE org_id = ?1 AND ?3 <> '' AND ?4 NOT IN ('scan', 'email', 'local')
                   AND invoice_id = ?3 AND integration_id IS ?5 AND json_extract(data, '$.provider') = ?4
               )
             )",
            params![
                doc.org_id,
                hash,
                doc.invoice_id,
                doc.provider,
                doc.integration_id
            ],
            |row| row.get(0),
        )
        .optional()?;
    Ok(found.map(|data| serde_json::from_str(&data)).transpose()?)
}

#[derive(serde::Deserialize, Default)]
#[serde(default)]
pub struct InvoiceQuery {
    pub search: String,
    pub period: String,
    pub vendor: String,
    pub integration: String,
    /// Match any selected vendor or integration. Legacy singular filters remain conjunctive.
    #[serde(deserialize_with = "list")]
    pub vendors: Vec<String>,
    #[serde(deserialize_with = "list")]
    pub integrations: Vec<String>,
    pub session: bool,
    pub offset: usize,
    pub ids_only: bool,
    pub group: Option<String>,
    /// Effective tags to filter by: a comma-separated list or, in a JSON body, an array.
    #[serde(deserialize_with = "list")]
    pub tags: Vec<String>,
    pub tag_mode: crate::tags::TagMode,
    /// A tag group the invoices have no effective tag from.
    pub missing: String,
    /// Invoices without any effective tag.
    pub untagged: bool,
    /// Only invoices that Auto Accept took.
    pub auto_accepted: bool,
    /// Only these invoices: a comma-separated list or an array.
    #[serde(deserialize_with = "optional_list")]
    pub ids: Option<Vec<String>>,
    /// The invoices the tag filter allows, worked out from the in-memory state by the caller.
    #[serde(skip)]
    pub restrict: Option<Vec<String>>,
}

impl InvoiceQuery {
    pub fn tag_filter(&self) -> crate::tags::TagFilter {
        crate::tags::TagFilter {
            tags: self.tags.clone(),
            mode: self.tag_mode,
            missing_group: Some(self.missing.clone()).filter(|g| !g.is_empty()),
            untagged: self.untagged,
            ids: self.ids.clone(),
            auto_accepted: self.auto_accepted,
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum List {
    Joined(String),
    Items(Vec<String>),
}

impl From<List> for Vec<String> {
    fn from(list: List) -> Self {
        match list {
            List::Joined(s) => s
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect(),
            List::Items(items) => items,
        }
    }
}

fn list<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    Ok(<List as serde::Deserialize>::deserialize(d)?.into())
}

fn optional_list<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Vec<String>>, D::Error> {
    Ok(<Option<List> as serde::Deserialize>::deserialize(d)?.map(Into::into))
}

pub fn invoices(db: &Connection, org: &str, query: &InvoiceQuery) -> Result<serde_json::Value> {
    let mut filters = String::from("org_id = ? AND status = 'accepted' AND deleted_at IS NULL");
    let mut values = vec![org];
    for (value, condition) in [
        (query.period.as_str(), "period = ?"),
        (query.vendor.as_str(), "vendor_id = ?"),
        (query.integration.as_str(), "integration_id = ?"),
    ] {
        if !value.is_empty() {
            filters.push_str(" AND ");
            filters.push_str(condition);
            values.push(value);
        }
    }
    let vendors = serde_json::to_string(&query.vendors)?;
    let integrations = serde_json::to_string(&query.integrations)?;
    if !query.vendors.is_empty() || !query.integrations.is_empty() {
        filters.push_str(" AND (vendor_id IN (SELECT value FROM json_each(?)) OR integration_id IN (SELECT value FROM json_each(?)))");
        values.push(&vendors);
        values.push(&integrations);
    }
    let restrict = query
        .restrict
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    if let Some(ids) = &restrict {
        filters.push_str(" AND id IN (SELECT value FROM json_each(?))");
        values.push(ids);
    }
    if let Some(group) = &query.group {
        filters.push_str(if query.session {
            " AND session_day = ?"
        } else {
            " AND period = ?"
        });
        values.push(group);
    }
    let found = if query.search.is_empty() {
        None
    } else {
        // Once, because the queries below would each search all the texts again.
        Some(crate::invoice_search::find(
            db,
            &filters,
            &values,
            &query.search,
        )?)
    };
    let found_ids = found
        .as_ref()
        .map(|found| serde_json::to_string(&found.ids))
        .transpose()?;
    if let Some(ids) = &found_ids {
        filters.push_str(" AND id IN (SELECT value FROM json_each(?))");
        values.push(ids);
    }
    let order = if query.session {
        "session_day DESC, date DESC, id DESC"
    } else {
        "date DESC, id DESC"
    };
    if query.ids_only {
        let mut stmt = db.prepare(&format!(
            "SELECT id FROM documents WHERE {filters} ORDER BY {order}"
        ))?;
        let ids = stmt
            .query_map(rusqlite::params_from_iter(values), |row| {
                row.get::<_, String>(0)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        return Ok(serde_json::json!(ids));
    }

    const PAGE_SIZE: usize = 100;
    let total: i64 = db.query_row(
        &format!("SELECT count(*) FROM documents WHERE {filters}"),
        rusqlite::params_from_iter(&values),
        |row| row.get(0),
    )?;
    let total = usize::try_from(total)?;
    let offset = query
        .offset
        .min(total.saturating_sub(1) / PAGE_SIZE * PAGE_SIZE);
    let mut stmt = db.prepare(&format!(
        "SELECT data FROM documents WHERE {filters} ORDER BY {order} LIMIT {PAGE_SIZE} OFFSET {offset}"
    ))?;
    let mut rows = stmt.query(rusqlite::params_from_iter(values))?;
    let mut docs = Vec::new();
    while let Some(row) = rows.next()? {
        docs.push(serde_json::from_str::<Document>(&row.get::<_, String>(0)?)?);
    }
    let mut stmt = db.prepare(
        "SELECT DISTINCT period FROM documents
         WHERE org_id = ?1 AND status = 'accepted' AND deleted_at IS NULL AND period <> ''
         ORDER BY period DESC",
    )?;
    let periods = stmt
        .query_map([org], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut page = serde_json::json!({ "docs": docs, "total": total, "offset": offset, "limit": PAGE_SIZE, "periods": periods });
    if let Some(mut found) = found {
        let shown = docs.iter().map(|doc| &doc.id);
        let excerpts: HashMap<_, _> = shown
            .filter_map(|id| Some((id, found.excerpts.remove(id)?)))
            .collect();
        page["pdf_search"] = serde_json::json!({
            "excerpts": excerpts, "fields_only": found.fields_only,
            "waiting": found.waiting, "unread": found.unread,
        });
    }
    Ok(page)
}

/// Older records may lack the PDF checksum, which PDF text and duplicate detection are keyed
/// by. A PDF that can't be read keeps the record as it is.
fn fill_checksum(dir: &Path, doc: &mut Document) {
    use sha2::{Digest, Sha256};
    if !doc.pdf_sha256.is_empty() || crate::store::validate_pdf_name(&doc.pdf_file).is_err() {
        return;
    }
    if let Ok(pdf) = std::fs::read(dir.join("documents").join(&doc.pdf_file)) {
        doc.pdf_sha256 = crate::store::hex(&Sha256::digest(&pdf));
    }
}

fn fill_checksums(db: &mut Connection, dir: &Path) -> Result<()> {
    let tx = db.transaction()?;
    let records: Vec<String> = tx
        .prepare("SELECT data FROM documents WHERE coalesce(pdf_hash, '') = ''")?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for data in records {
        let mut doc: Document = serde_json::from_str(&data)?;
        fill_checksum(dir, &mut doc);
        if !doc.pdf_sha256.is_empty() {
            write_document(&tx, &doc, true)?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// Saves the state that was adapted to this version, together with the version number. If this
/// fails, the data stays as it was, and the older BillCraft can still open it.
pub fn finish_upgrade(db: &mut Connection, state: &mut State, changed: bool) -> Result<()> {
    let version: u32 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if !changed && version == SCHEMA_VERSION {
        return Ok(());
    }
    let tx = db.transaction()?;
    save_state(&tx, state)?;
    tx.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};"))?;
    tx.commit()?;
    Ok(())
}

/// Tables added after the first version. Each step is idempotent.
fn migrate(db: &mut Connection) -> Result<()> {
    let version: u32 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    let tx = db.transaction()?;
    tx.execute_batch(&format!(
        "CREATE TABLE IF NOT EXISTS api_credentials (
            id TEXT PRIMARY KEY NOT NULL, label TEXT NOT NULL, org_id TEXT NOT NULL,
            scopes TEXT NOT NULL, digest TEXT UNIQUE NOT NULL, created_at TEXT NOT NULL,
            revoked_at TEXT
         );
         CREATE TABLE IF NOT EXISTS document_text (
            org_id TEXT NOT NULL, pdf_sha256 TEXT NOT NULL, status TEXT NOT NULL,
            text TEXT NOT NULL, pages INTEGER NOT NULL, ocr_pages INTEGER NOT NULL,
            unread_pages INTEGER NOT NULL, missing_tool INTEGER NOT NULL, error TEXT,
            version INTEGER NOT NULL, updated_at TEXT NOT NULL,
            PRIMARY KEY (org_id, pdf_sha256)
         );
         CREATE TABLE IF NOT EXISTS payment_analysis (
            org_id TEXT NOT NULL, pdf_sha256 TEXT NOT NULL, fingerprint TEXT NOT NULL,
            status TEXT NOT NULL, result TEXT, error TEXT, updated_at TEXT NOT NULL,
            PRIMARY KEY (org_id, pdf_sha256, fingerprint)
         );
         PRAGMA user_version = {};",
        version.max(TABLES_VERSION)
    ))?;
    crate::api_auth::migrate(&tx)?;
    tx.execute_batch(WASM_MODULES)?;
    tx.execute_batch(crate::supplier::storage::SCHEMA)?;
    crate::supplier::storage::migrate(&tx)?;
    tx.execute_batch(crate::financial::storage::SCHEMA)?;
    tx.execute_batch(crate::financial::transfer::storage::SCHEMA)?;
    tx.execute_batch(crate::financial::bank::storage::SCHEMA)?;
    tx.execute_batch(crate::financial::live::SCHEMA)?;
    crate::financial::overview::migrate(&tx)?;
    tx.execute_batch(crate::financial::vendors::storage::SCHEMA)?;
    tx.execute_batch(crate::export::booking::storage::SCHEMA)?;
    tx.execute_batch(crate::export::booking::schedule::SCHEMA)?;
    tx.execute_batch(crate::attention::SCHEMA)?;
    tx.execute_batch(crate::notifications::SCHEMA)?;
    tx.execute_batch(crate::scheduled_backup::SCHEMA)?;
    tx.execute_batch(crate::people::SCHEMA)?;
    crate::people::migrate(&tx)?;
    tx.execute_batch(crate::people::devices::SCHEMA)?;
    tx.execute_batch(crate::people::sign_ins::SCHEMA)?;
    tx.execute_batch(crate::payment::key::SCHEMA)?;
    crate::financial::link::storage::migrate(&tx)?;
    if version < 10 {
        crate::financial::link::storage::dequeue_credit_notes(&tx)?;
    }
    crate::financial::storage::migrate(&tx)?;
    crate::secrets::migrate(&tx)?;
    let has_operation: bool = tx.query_row(
        "SELECT count(*) > 0 FROM pragma_table_info('payment_analysis') WHERE name = 'operation'",
        [],
        |row| row.get(0),
    )?;
    if !has_operation {
        tx.execute_batch("ALTER TABLE payment_analysis ADD COLUMN operation TEXT;")?;
    }
    let has_unsent: bool = tx.query_row(
        "SELECT count(*) > 0 FROM pragma_table_info('payment_analysis') WHERE name = 'unsent'",
        [],
        |row| row.get(0),
    )?;
    if !has_unsent {
        // Set while certainly nothing was sent to the provider with these settings. For earlier
        // entries nobody knows.
        tx.execute_batch(
            "ALTER TABLE payment_analysis ADD COLUMN unsent INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    let has_ocr_text_pages: bool = tx.query_row(
        "SELECT count(*) > 0 FROM pragma_table_info('document_text') WHERE name = 'ocr_text_pages'",
        [],
        |row| row.get(0),
    )?;
    if !has_ocr_text_pages {
        tx.execute_batch(
            "ALTER TABLE document_text ADD COLUMN ocr_text_pages TEXT NOT NULL DEFAULT '[]';",
        )?;
    }
    let has_e_invoice: bool = tx.query_row(
        "SELECT count(*) > 0 FROM pragma_table_info('document_text') WHERE name = 'e_invoice'",
        [],
        |row| row.get(0),
    )?;
    if !has_e_invoice {
        tx.execute_batch("ALTER TABLE document_text ADD COLUMN e_invoice TEXT;")?;
    }
    // Version 2 only changed the text of scanned pages, so other PDFs need not be read again.
    tx.execute(
        "UPDATE document_text SET version = 2
         WHERE version = 1 AND ocr_pages = 0 AND unread_pages = 0",
        [],
    )?;
    let has_digest: bool = tx.query_row(
        "SELECT count(*) > 0 FROM pragma_table_info('notifications') WHERE name = 'digest'",
        [],
        |row| row.get(0),
    )?;
    if !has_digest {
        tx.execute_batch("ALTER TABLE notifications ADD COLUMN digest TEXT NOT NULL DEFAULT '';")?;
    }
    let has_language: bool = tx.query_row(
        "SELECT count(*) > 0 FROM pragma_table_info('people') WHERE name = 'language'",
        [],
        |row| row.get(0),
    )?;
    if !has_language {
        tx.execute_batch("ALTER TABLE people ADD COLUMN language TEXT NOT NULL DEFAULT '';")?;
    }
    tx.commit()?;
    Ok(())
}

/// A PDF whose text is missing or was read by an older extractor.
#[derive(Debug, PartialEq)]
pub struct TextJob {
    pub org_id: String,
    pub pdf_sha256: String,
    pub pdf_file: String,
}

/// PDFs of invoices outside the trash that need text, newest invoice first.
pub fn missing_texts(db: &Connection, limit: usize) -> Result<Vec<TextJob>> {
    let mut stmt = db.prepare(
        "SELECT org_id, pdf_hash, json_extract(data, '$.pdf_file') FROM documents d
         WHERE deleted_at IS NULL AND coalesce(pdf_hash, '') <> ''
           AND NOT EXISTS (SELECT 1 FROM document_text t
                           WHERE t.org_id = d.org_id AND t.pdf_sha256 = d.pdf_hash AND t.version >= ?1)
         GROUP BY org_id, pdf_hash
         ORDER BY max(d.rowid) DESC LIMIT ?2",
    )?;
    let jobs = stmt
        .query_map(params![EXTRACTOR_VERSION, limit as i64], |row| {
            Ok(TextJob {
                org_id: row.get(0)?,
                pdf_sha256: row.get(1)?,
                pdf_file: row.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(jobs)
}

/// Store the text of a PDF while an invoice of the organization still uses it.
pub fn save_text(db: &Connection, org_id: &str, hash: &str, text: &Extraction) -> Result<()> {
    db.execute(
        "INSERT INTO document_text
           (org_id, pdf_sha256, status, text, pages, ocr_pages, unread_pages, missing_tool,
            error, version, updated_at, ocr_text_pages, e_invoice)
         SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13
         WHERE EXISTS (SELECT 1 FROM documents WHERE org_id = ?1 AND pdf_hash = ?2)
         ON CONFLICT(org_id, pdf_sha256) DO UPDATE SET
           status = excluded.status, text = excluded.text, pages = excluded.pages,
           ocr_pages = excluded.ocr_pages, unread_pages = excluded.unread_pages,
           missing_tool = excluded.missing_tool, error = excluded.error,
           version = excluded.version, updated_at = excluded.updated_at,
           ocr_text_pages = excluded.ocr_text_pages, e_invoice = excluded.e_invoice",
        params![
            org_id,
            hash,
            text.status.as_str(),
            text.text,
            text.pages,
            text.ocr_pages,
            text.unread_pages,
            text.missing_tool,
            text.error,
            EXTRACTOR_VERSION,
            chrono::Utc::now().to_rfc3339(),
            serde_json::to_string(&text.ocr_text_pages)?,
            text.e_invoice
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?,
        ],
    )?;
    Ok(())
}

pub fn pdf_text(db: &Connection, org_id: &str, hash: &str) -> Result<PdfText> {
    let row = db
        .query_row(
            "SELECT status, text, pages, ocr_pages, unread_pages, missing_tool, error, ocr_text_pages, e_invoice
             FROM document_text WHERE org_id = ?1 AND pdf_sha256 = ?2 AND version >= ?3",
            params![org_id, hash, EXTRACTOR_VERSION],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, Option<String>>(8)?,
                    Extraction {
                        status: TextStatus::Failed,
                        text: crate::pdf_text::printable(row.get(1)?),
                        pages: row.get(2)?,
                        ocr_pages: row.get(3)?,
                        ocr_text_pages: Vec::new(),
                        e_invoice: None,
                        unread_pages: row.get(4)?,
                        missing_tool: row.get(5)?,
                        error: row.get(6)?,
                    },
                ))
            },
        )
        .optional()?;
    let Some((status, ocr_text_pages, e_invoice, mut extraction)) = row else {
        return Ok(PdfText::Pending);
    };
    extraction.status =
        TextStatus::parse(&status).with_context(|| format!("Unknown PDF text status {status}"))?;
    extraction.ocr_text_pages = serde_json::from_str(&ocr_text_pages)?;
    extraction.e_invoice = e_invoice
        .map(|json| serde_json::from_str(&json))
        .transpose()?;
    Ok(PdfText::Read(extraction))
}

/// How many invoices outside the trash have each text status, "pending" for none yet.
pub fn text_counts(db: &Connection, org: &str) -> Result<serde_json::Value> {
    let mut stmt = db.prepare(
        "SELECT coalesce(t.status, 'pending'), count(*) FROM documents d
         LEFT JOIN document_text t
           ON t.org_id = d.org_id AND t.pdf_sha256 = d.pdf_hash AND t.version >= ?2
         WHERE d.org_id = ?1 AND d.deleted_at IS NULL
         GROUP BY 1",
    )?;
    let counts = stmt
        .query_map(params![org, EXTRACTOR_VERSION], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?.into()))
        })?
        .collect::<rusqlite::Result<serde_json::Map<_, _>>>()?;
    Ok(counts.into())
}

/// Forget results that a missing tool caused, so they are extracted again.
pub fn retry_missing_tools(db: &Connection) -> Result<usize> {
    Ok(db.execute("DELETE FROM document_text WHERE missing_tool", [])?)
}

/// Drop text no invoice of its organization uses any more.
fn drop_unused_texts(db: &Connection) -> Result<()> {
    db.execute("DELETE FROM payment_analysis WHERE NOT EXISTS (
        SELECT 1 FROM documents d WHERE d.org_id = payment_analysis.org_id AND d.pdf_hash = payment_analysis.pdf_sha256)", [])?;
    db.execute(
        "DELETE FROM document_text WHERE NOT EXISTS (
           SELECT 1 FROM documents d
           WHERE d.org_id = document_text.org_id AND d.pdf_hash = document_text.pdf_sha256)",
        [],
    )?;
    Ok(())
}

#[cfg(test)]
mod invoice_source_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn selected_sources_union_for_counts_and_id_selection() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (db, _) = open(dir.path(), crate::secrets::Keys::None)?;
        for (id, integration, vendor, org, status) in [
            ("portal", "i1", "v1", "org", "accepted"),
            ("email", "i2", "v2", "org", "accepted"),
            ("import", "", "v2", "org", "accepted"),
            ("other", "i3", "v3", "org", "accepted"),
            ("foreign", "i1", "v2", "other-org", "accepted"),
            ("pending", "i1", "v2", "org", "pending"),
        ] {
            let doc: Document = serde_json::from_value(json!({
                "id": id, "type": "invoice", "org_id": org, "integration_id": integration, "vendor_id": vendor,
                "vendor": "Hosting", "status": status, "date": "2026-12-01",
                "provider": "plugin", "pdf_file": "test.pdf", "created_at": "2026-12-01T12:00:00Z"
            }))?;
            write_document(&db, &doc, false)?;
        }
        let mut query: InvoiceQuery = serde_json::from_value(json!({
            "integrations": ["i1"], "vendors": ["v2"], "search": "hosting"
        }))?;
        assert_eq!(invoices(&db, "org", &query)?["total"], 3);
        query.ids_only = true;
        assert_eq!(
            invoices(&db, "org", &query)?,
            json!(["portal", "import", "email"])
        );
        query.restrict = Some(vec!["email".into(), "other".into()]);
        assert_eq!(invoices(&db, "org", &query)?, json!(["email"]));
        query.restrict = None;
        query.search = "no match".into();
        assert_eq!(invoices(&db, "org", &query)?, json!([]));
        let legacy: InvoiceQuery =
            serde_json::from_value(json!({"integration":"i2", "vendor":"v2"}))?;
        assert_eq!(invoices(&db, "org", &legacy)?["total"], 1);
        let multiple: InvoiceQuery = serde_json::from_value(json!({"integrations":"i1,i2"}))?;
        assert_eq!(invoices(&db, "org", &multiple)?["total"], 2);
        assert_eq!(invoices(&db, "org", &InvoiceQuery::default())?["total"], 4);
        Ok(())
    }
}
