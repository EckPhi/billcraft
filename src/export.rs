//! BillCraft's export selection, naming and exporter dispatch.
use crate::classification::ExportContext;
use crate::model::*;
use crate::store::Store;
use crate::template::export_path;
use anyhow::{ensure, Context, Result};
use serde_json::json;
use std::collections::HashMap;
use std::io::Write;

pub mod booking;
pub(crate) mod host;
pub mod package;
pub mod runtime;
#[cfg(test)]
pub(crate) mod tests;

fn f(dest: &Destination, key: &str) -> String {
    dest.fields
        .get(key)
        .map(crate::template::value_to_text)
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// Why an invoice may not leave BillCraft yet, whatever the destination.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Hold {
    Deleted,
    NotAccepted,
    /// A test invoice, which stays in BillCraft.
    Test,
    NoDate,
}

pub fn hold(doc: &Document) -> Option<Hold> {
    if doc.deleted_at.is_some() {
        Some(Hold::Deleted)
    } else if doc.status != DocStatus::Accepted {
        Some(Hold::NotAccepted)
    } else if crate::test_invoices::held(doc) {
        Some(Hold::Test)
    } else if doc.date.is_empty() {
        Some(Hold::NoDate)
    } else {
        None
    }
}

/// Whether documents of this type go to the destination without a person.
pub fn takes(dest: &Destination, doc_type: &str) -> bool {
    let types = &dest.document_types;
    doc_type != "other" && (types.is_empty() || types.iter().any(|known| known == doc_type))
}

/// Does this destination take this document automatically?
pub fn applies(doc: &Document, dest: &Destination, manual: bool) -> bool {
    // A monthly package has its own export, because the booking date is not known here.
    if dest.booking.is_some() || !dest.enabled || doc.org_id != dest.org_id || hold(doc).is_some() {
        return false;
    }
    if !manual
        && (dest.manual_only
            || (doc.provider == "scan"
                && (doc.vendor.is_empty()
                    || doc.invoice_id.is_empty()
                    || doc.amount.is_none()
                    || doc.currency.as_deref().is_none_or(str::is_empty))))
    {
        return false;
    }
    if !dest.document_types.is_empty()
        && !dest.document_types.contains(&doc.doc_type)
        && !(manual && dest.manual_only)
    {
        return false;
    }
    if doc.doc_type == "other" && !manual {
        return false;
    }
    if !manual && !dest.start_date.is_empty() && doc.date < dest.start_date {
        return false;
    }
    true
}

/// The folder of a folder destination.
fn folder_root(data_dir: &std::path::Path, dest: &Destination, key: &str) -> std::path::PathBuf {
    let path = f(dest, key);
    if path.is_empty() {
        data_dir.join("exports")
    } else {
        path.into()
    }
}

/// The pattern a folder destination uses: its own, or the organization's.
pub fn pattern_for(dest: &Destination, org: &Organization) -> ExportPattern {
    if f(dest, "patternMode") == "custom" {
        ExportPattern {
            sub_path_pattern: f(dest, "subPathPattern"),
            file_pattern: f(dest, "filePattern"),
        }
    } else {
        org.export_pattern.clone()
    }
}

pub fn file_name(doc: &Document, ctx: &ExportContext) -> String {
    export_path(doc, &ctx.org.export_pattern, &ctx.classification)
        .ok()
        .and_then(|p| p.rsplit('/').next().map(String::from))
        .unwrap_or_else(|| format!("{}.pdf", doc.id))
}

/// `stem-suffix.extension`, with the stem shortened to fit a 255-byte path component.
fn suffixed(stem: &str, suffix: &str, extension: &str) -> String {
    let tail = format!("-{suffix}.{extension}");
    let mut end = stem.len().min(255usize.saturating_sub(tail.len()));
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{tail}", &stem[..end])
}

/// A name that is not in the archive yet. A taken name gets the document ID and a counter.
pub(crate) fn unique_name(
    used: &mut std::collections::HashSet<String>,
    name: String,
    id: &str,
) -> String {
    let (folder, file) = name.rsplit_once('/').unwrap_or(("", &name));
    let stem = file.trim_end_matches(".pdf");
    let mut candidate = name.clone();
    let mut n = 0;
    while !used.insert(candidate.clone()) {
        n += 1;
        candidate = suffixed(stem, &format!("{id}-{n}"), "pdf");
        if !folder.is_empty() {
            candidate = format!("{folder}/{candidate}");
        }
    }
    candidate
}

/// Compare only regular files of the expected length using bounded memory and nonblocking opens.
fn same_pdf(path: &std::path::Path, pdf: &[u8]) -> bool {
    use std::io::Read;
    let compare = || -> std::io::Result<bool> {
        let metadata = std::fs::symlink_metadata(path)?;
        if !metadata.is_file() || metadata.len() != pdf.len() as u64 {
            return Ok(false);
        }
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            // A candidate can be replaced between metadata and open; never follow a link or block on a FIFO.
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let mut file = options.open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.len() != pdf.len() as u64 {
            return Ok(false);
        }
        let mut buffer = [0u8; 16 * 1024];
        for expected in pdf.chunks(buffer.len()) {
            file.read_exact(&mut buffer[..expected.len()])?;
            if buffer[..expected.len()] != *expected {
                return Ok(false);
            }
        }
        // Catch files that grew after their length was checked, without reading the extra content.
        Ok(file.read(&mut buffer[..1])? == 0)
    };
    compare().unwrap_or(false)
}

/// Publish a complete PDF without replacing a different file that shares its rendered name.
/// Identical retries reuse the existing path; collisions get an invoice ID and then a counter.
fn write_folder_pdf(path: &std::path::Path, document_id: &str, pdf: &[u8]) -> Result<String> {
    write_folder_file(path, document_id, pdf).map(|path| path.display().to_string())
}

/// The same for any file. Returns the path that has the content.
fn write_folder_file(
    path: &std::path::Path,
    document_id: &str,
    pdf: &[u8],
) -> Result<std::path::PathBuf> {
    let parent = path.parent().context("Export path has no parent folder")?;
    std::fs::create_dir_all(parent)?;
    // Only this form of a path can be longer than 260 characters on Windows. People see the usual one.
    #[cfg(windows)]
    let long = parent.canonicalize().ok();
    #[cfg(windows)]
    let parent = long.as_deref().unwrap_or(parent);
    let shown = |file: &std::path::Path| match file.file_name() {
        Some(name) if cfg!(windows) => path.with_file_name(name),
        _ => file.to_path_buf(),
    };
    #[cfg(unix)]
    let mut pending = {
        use std::os::unix::fs::PermissionsExt;
        // Keep ordinary file creation permissions, subject to the process umask.
        tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o666))
            .tempfile_in(parent)?
    };
    // Windows takes them from the folder.
    #[cfg(not(unix))]
    let mut pending = tempfile::NamedTempFile::new_in(parent)?;
    pending.write_all(pdf)?;
    pending.as_file().sync_all()?;
    let stem = path
        .file_stem()
        .context("Export path has no filename")?
        .to_string_lossy();
    let extension = path
        .extension()
        .context("Export path has no extension")?
        .to_string_lossy();
    let id = crate::template::safe_name(document_id);
    let mut candidate = parent.join(path.file_name().context("Export path has no filename")?);
    let mut collision = 0u64;
    loop {
        match pending.persist_noclobber(&candidate) {
            Ok(_) => return Ok(shown(&candidate)),
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
                pending = error.file;
                if same_pdf(&candidate, pdf) {
                    return Ok(shown(&candidate));
                }
                collision += 1;
                let suffix = if collision == 1 {
                    id.clone()
                } else {
                    format!("{id}-{collision}")
                };
                candidate = parent.join(suffixed(&stem, &suffix, &extension));
            }
            Err(error) => return Err(error.error.into()),
        }
    }
}

pub fn plan(store: &Store, dest: &Destination) -> Result<(PluginEntry, package::Manifest)> {
    store.read(|state| package::resolve(state, dest))
}

pub async fn dispatch(
    store: &Store,
    dest: &Destination,
    manifest: package::Manifest,
    operation: runtime::Operation,
    docs: &[Document],
    contexts: &HashMap<String, ExportContext>,
) -> Result<runtime::Report> {
    use runtime::{Failure, Operation::*};
    let invalid = Failure::with_code(FailureCode::InvalidConfiguration);
    if operation != Validate {
        package::approved(&manifest, dest).map_err(&invalid)?;
    }
    manifest
        .config(dest, operation != Validate)
        .map_err(&invalid)?;
    ensure!(
        matches!((operation, docs.len()), (Validate | Test, 0) | (One, 1))
            || (operation == Batch && docs.len() > 1 && manifest.batches(dest)),
        "Invalid exporter invocation"
    );
    ensure!(
        docs.iter().all(|d| d.org_id == dest.org_id
            && contexts.get(&d.id).is_some_and(|c| c.org.id == dest.org_id)),
        "Document is outside the export destination organization"
    );
    let documents: Vec<_> = docs
        .iter()
        .map(|d| {
            let context = &contexts[&d.id];
            let mut document = json!({
                "id": d.id, "invoiceId": d.invoice_id, "type": d.doc_type,
                "vendor": d.vendor, "date": d.date, "amount": d.amount, "currency": d.currency,
                "taxAmount": d.metadata.get("taxAmount"), "filename": file_name(d, context),
                "classification": context.classification,
            });
            if let Some(source) = &context.vendor_source {
                document["vendorSource"] = json!(source);
            }
            document
        })
        .collect();
    let input = json!({"settings": manifest.public_settings(dest), "documents": documents});
    let permit = runtime::acquire().await?;
    let (smtp, bytes) = store
        .read(|state| -> Result<_> {
            // A person can test a destination before they save it.
            if !matches!(operation, Validate | Test) {
                ensure!(
                    state.destinations.iter().any(|current| current == dest),
                    "Destination changed before export began"
                );
            }
            let id = package::legacy_id(&dest.kind);
            let current = package::find(state, &dest.org_id, id)?;
            ensure!(
                current.definition["version"] == manifest.version
                    && current.definition["wasm"]["sha256"] == manifest.wasm.sha256,
                "Exporter changed before export began"
            );
            Ok((state.settings.smtp.clone(), current.wasm_module.clone()))
        })
        .map_err(Failure::with_code(FailureCode::TemporaryFailure))?;
    let host = host::Invocation::new(
        &manifest,
        operation,
        dest.clone(),
        store.dir.clone(),
        smtp,
        docs.to_vec(),
        docs.iter()
            .map(|d| (d.id.clone(), contexts[&d.id].clone()))
            .collect(),
    );
    runtime::run(permit, manifest, bytes, host, operation, input).await
}

#[cfg(test)]
async fn export_one(
    store: &Store,
    doc: &Document,
    dest: &Destination,
    context: &ExportContext,
) -> Result<String> {
    store.update(|state| {
        package::install_test_fixture(state, &dest.org_id, package::legacy_id(&dest.kind))
    });
    let (_, manifest) = plan(store, dest)?;
    let mut dest = dest.clone();
    dest.exporter_grant = Some(manifest.grant(&dest));
    store.try_update(|state| {
        state.destinations.retain(|d| d.id != dest.id);
        state.destinations.push(dest.clone());
        Ok(())
    })?;
    dispatch(
        store,
        &dest,
        manifest,
        runtime::Operation::One,
        std::slice::from_ref(doc),
        &HashMap::from([(doc.id.clone(), context.clone())]),
    )
    .await?
    .shared()
}
#[cfg(test)]
mod classification_tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn archive_collision_names_fit_component_limits_and_preserve_utf8() {
        let mut used = Default::default();
        let name = format!("2026/{}.pdf", "ü".repeat(122));
        assert_eq!(unique_name(&mut used, name.clone(), "a"), name);
        for id in ["0123456789abcdef", "0123456789abcdef", "fedcba9876543210"] {
            let other = unique_name(&mut used, name.clone(), id);
            let part = other.strip_prefix("2026/ü").unwrap();
            assert!(part.len() <= 253 && part.contains(id) && part.ends_with(".pdf"));
        }
        assert_eq!(used.len(), 4);
    }

    #[test]
    fn folder_collision_names_fit_component_limits_and_preserve_utf8() -> Result<()> {
        let id = "a123456712345678";
        for stem in ["a".repeat(240), "界".repeat(80)] {
            let dir = tempfile::tempdir()?;
            let path = dir.path().join(format!("{stem}.pdf"));
            let first = write_folder_pdf(&path, id, b"first")?;
            let second = write_folder_pdf(&path, id, b"second")?;
            let second_name = std::path::Path::new(&second)
                .file_name()
                .unwrap()
                .to_str()
                .unwrap();
            assert!(second_name.len() <= 255);
            assert!(second_name.ends_with(&format!("-{id}.pdf")));
            assert_eq!(std::fs::read(&first)?, b"first");
            assert_eq!(std::fs::read(&second)?, b"second");
            assert_eq!(write_folder_pdf(&path, id, b"second")?, second);
            // Counter growth also reserves enough space at every step.
            let mut last = String::new();
            for n in 2..=10 {
                last = write_folder_pdf(&path, id, format!("content-{n}").as_bytes())?;
                let name = std::path::Path::new(&last)
                    .file_name()
                    .unwrap()
                    .to_str()
                    .unwrap();
                assert!(name.len() <= 255);
                assert!(name.ends_with(&format!("-{id}-{n}.pdf")));
            }
            assert_eq!(write_folder_pdf(&path, id, b"content-10")?, last);
            assert_eq!(std::fs::read(first)?, b"first");
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn collision_comparison_skips_large_and_special_files() -> Result<()> {
        use std::os::unix::ffi::OsStrExt;
        let dir = tempfile::tempdir()?;
        let sparse = dir.path().join("large.pdf");
        std::fs::File::create(&sparse)?.set_len(1u64 << 32)?;
        assert!(!same_pdf(&sparse, b"small pdf"));
        assert!(!same_pdf(dir.path(), b""));
        let fifo = dir.path().join("pipe.pdf");
        let name = std::ffi::CString::new(fifo.as_os_str().as_bytes())?;
        // SAFETY: name is a valid NUL-terminated path for the duration of this syscall.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        assert!(!same_pdf(&fifo, b""));
        let exported = write_folder_pdf(&fifo, "invoice", b"pdf")?;
        assert_ne!(std::path::Path::new(&exported), fifo);
        assert_eq!(std::fs::read(exported)?, b"pdf");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn folder_exports_preserve_normal_creation_permissions() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir()?;
        let reference = dir.path().join("reference.pdf");
        std::fs::write(&reference, b"reference")?;
        let exported = dir.path().join("invoice.pdf");
        write_folder_pdf(&exported, "invoice", b"pdf")?;
        assert_eq!(
            std::fs::metadata(exported)?.permissions().mode(),
            std::fs::metadata(reference)?.permissions().mode()
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn folder_export_never_reuses_symbolic_links() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let original = dir.path().join("original.pdf");
        std::fs::write(&original, b"identical pdf")?;
        let target = dir.path().join("invoice.pdf");
        std::os::unix::fs::symlink(&original, &target)?;
        let exported = write_folder_pdf(&target, "invoice-id", b"identical pdf")?;
        assert_ne!(std::path::Path::new(&exported), target);
        assert!(std::fs::symlink_metadata(target)?.file_type().is_symlink());
        assert_eq!(std::fs::read(original)?, b"identical pdf");
        Ok(())
    }

    #[tokio::test]
    async fn classified_folder_collisions_preserve_both_invoices_and_reuse_retries() -> Result<()> {
        for (first_tag, second_tag) in [("Ops/West", Some("Ops_West")), ("Unassigned", None)] {
            let dir = tempfile::tempdir()?;
            let store = Store::open(dir.path())?;
            let org = store.org("").id;
            for id in ["first", "second"] {
                let doc: Document = serde_json::from_value(json!({
                    "id":id,"org_id":org,"type":"invoice","date":"2026-12-01",
                    "invoice_id":"42","provider":"scan","pdf_file":"","created_at":"2026-12-01T00:00:00Z"
                }))?;
                store
                    .store_document(doc, format!("%PDF-1.7\n{id}").as_bytes())
                    .ok()
                    .unwrap();
            }
            store.update_documents(|s| {
                let group =
                    crate::tags::create_group(s, &org, "Cost center", Requirement::Optional)
                        .unwrap();
                let first = crate::tags::create_tag(s, &org, first_tag, Some(&group.id)).unwrap();
                s.documents[0].tags.manual.push(first.id);
                if let Some(name) = second_tag {
                    let second = crate::tags::create_tag(s, &org, name, Some(&group.id)).unwrap();
                    s.documents[1].tags.manual.push(second.id);
                }
                s.organizations[0].export_pattern.sub_path_pattern =
                    format!("{{{{groups.{}}}}}", group.id);
            })?;
            let dest: Destination = serde_json::from_value(json!({
                "id":"folder","org_id":org,"type":"filesystem","enabled":true,
                "created_at":"2026-12-01T00:00:00Z"
            }))?;
            let docs = store.read(|s| {
                s.documents
                    .iter()
                    .map(|d| (d.clone(), ExportContext::of(s, d)))
                    .collect::<Vec<_>>()
            });
            let first = export_one(&store, &docs[0].0, &dest, &docs[0].1).await?;
            let occupied_suffix = std::path::Path::new(&first).with_file_name("42-second.pdf");
            std::fs::write(&occupied_suffix, b"unrelated file")?;
            let second = export_one(&store, &docs[1].0, &dest, &docs[1].1).await?;
            assert_eq!(std::fs::read(&occupied_suffix)?, b"unrelated file");
            assert!(second.ends_with("42-second-2.pdf"));
            assert_ne!(
                first, second,
                "different invoice content must never share an output path"
            );
            assert_eq!(std::fs::read(&first)?, b"%PDF-1.7\nfirst");
            assert_eq!(std::fs::read(&second)?, b"%PDF-1.7\nsecond");
            assert_eq!(
                export_one(&store, &docs[1].0, &dest, &docs[1].1).await?,
                second
            );
            assert_eq!(
                export_one(&store, &docs[0].0, &dest, &docs[0].1).await?,
                first
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn webhook_sends_effective_classification_without_hidden_rule_results() -> Result<()> {
        use axum::{routing::post, Json, Router};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/", listener.local_addr()?);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let router = Router::new().route(
            "/",
            post(move |Json(body): Json<Value>| async move {
                tx.send(body).unwrap();
                "received"
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let org = store.org("").id;
        let doc: Document = serde_json::from_value(json!({
            "id":"inv", "org_id":org, "type":"invoice", "date":"2026-12-01",
            "vendor":"Acme", "invoice_id":"42", "provider":"local", "pdf_file":"", "created_at":"2026-12-01T00:00:00Z"
        }))?;
        store.store_document(doc, b"%PDF-1.7\nunique").ok().unwrap();
        store.update_documents(|s| {
            let g = crate::tags::create_group(s, &org, "Cost center", Requirement::Error).unwrap();
            crate::tags::create_group(s, &org, "Project", Requirement::Warning).unwrap();
            let a = crate::tags::create_tag(s, &org, "Hidden rule", Some(&g.id)).unwrap();
            let b = crate::tags::create_tag(s, &org, "Manual", Some(&g.id)).unwrap();
            s.documents[0].tags.automatic.push(a.id);
            s.documents[0].tags.manual.push(b.id);
        })?;
        let (doc, ctx) = store.read(|s| {
            (
                s.documents[0].clone(),
                ExportContext::of(s, &s.documents[0]),
            )
        });
        let dest: Destination = serde_json::from_value(
            json!({"id":"hook","org_id":org,"type":"webhook","enabled":true,"fields":{"url":url},"created_at":"2026-12-01T00:00:00Z"}),
        )?;
        assert_eq!(export_one(&store, &doc, &dest, &ctx).await?, "received");
        let body = rx.recv().await.unwrap();
        assert_eq!(body["documentId"], "42");
        assert!(body["pdfBase64"].is_string());
        assert_eq!(body["classification"]["version"], 1);
        assert_eq!(body["classification"]["tags"][0]["name"], "Manual");
        assert_eq!(body["classification"]["groups"][1]["tag"], Value::Null);
        assert_eq!(
            body["classification"]["missing_groups"][0]["name"],
            "Project"
        );
        assert!(!body.to_string().contains("Hidden rule"));
        server.abort();
        Ok(())
    }
}
